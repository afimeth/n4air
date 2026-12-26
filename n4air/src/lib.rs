//! n4air: native low-latency AirPlay receiver for Android TV boxes.
//! UxPlay's C core speaks the protocol; this crate owns the low-latency video, HLS & audio path.
pub mod airplay;
pub mod audio;
pub mod decoder;
pub mod pacer;

#[cfg(target_os = "android")]
mod app {
    //! JNI side: `n4.air.N4Air` (Java) owns the service, activity, MediaPlayer (HLS), AudioFocus
    //! and Wi-Fi locks; Rust owns AirPlay, H.264/HEVC hardware mirroring and adaptive AAudio output.
    use super::{airplay, audio, decoder::{self, Decoder, DECODER}};
    use jni::objects::{GlobalRef, JClass, JObject, JString};
    use jni::sys::jboolean;
    use jni::JNIEnv;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    static W: AtomicI32 = AtomicI32::new(1920);
    static H: AtomicI32 = AtomicI32::new(1080);
    static IS_H265: AtomicBool = AtomicBool::new(false);
    static WINDOW: Mutex<Option<ndk::native_window::NativeWindow>> = Mutex::new(None);
    /// true while mirroring video is active (used for lazy decoder creation)
    static MIRROR_ACTIVE: AtomicBool = AtomicBool::new(false);
    /// true while any AirPlay session (audio, mirroring, or HLS) holds AudioFocus + WakeLock
    static SESSION_ACTIVE: AtomicBool = AtomicBool::new(false);
    /// video access units received from the sender
    static RX: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    /// video pacing delay for the status line
    static PACE_US: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static JAVA: OnceLock<(jni::JavaVM, GlobalRef)> = OnceLock::new();

    #[derive(Clone, Copy)]
    struct HlsState {
        duration: f64,
        position: f64,
        rate: f32,
        ready: bool,
        playing: bool,
    }
    static HLS: Mutex<HlsState> = Mutex::new(HlsState {
        duration: 0.0, position: 0.0, rate: 0.0, ready: false, playing: false,
    });

    fn notify_mirror(state: i32) {
        let Some((vm, cls)) = JAVA.get() else { return };
        if let Ok(mut env) = vm.attach_current_thread_permanently() {
            let cls: &JClass = cls.as_obj().into();
            if env.call_static_method(cls, "onMirror", "(I)V", &[state.into()]).is_err() {
                let _ = env.exception_clear();
            }
        }
    }

    fn notify_video_size(w: i32, h: i32) {
        let Some((vm, cls)) = JAVA.get() else { return };
        if let Ok(mut env) = vm.attach_current_thread_permanently() {
            let cls: &JClass = cls.as_obj().into();
            if env.call_static_method(cls, "onVideoSize", "(II)V", &[w.into(), h.into()]).is_err() {
                let _ = env.exception_clear();
            }
        }
    }

    fn notify_session(active: i32, label: &str) {
        let Some((vm, cls)) = JAVA.get() else { return };
        if let Ok(mut env) = vm.attach_current_thread_permanently() {
            let cls: &JClass = cls.as_obj().into();
            if let Ok(jstr) = env.new_string(label) {
                let obj: JObject = jstr.into();
                if env.call_static_method(cls, "onSession", "(ILjava/lang/String;)V",
                                          &[active.into(), (&obj).into()]).is_err() {
                    let _ = env.exception_clear();
                }
            }
        }
    }

    fn notify_video_play(url: &str, start_pos: f32) {
        let Some((vm, cls)) = JAVA.get() else { return };
        if let Ok(mut env) = vm.attach_current_thread_permanently() {
            let cls: &JClass = cls.as_obj().into();
            if let Ok(jstr) = env.new_string(url) {
                let obj: JObject = jstr.into();
                if env.call_static_method(cls, "onVideoPlay", "(Ljava/lang/String;F)V",
                                          &[(&obj).into(), start_pos.into()]).is_err() {
                    let _ = env.exception_clear();
                }
            }
        }
    }

    fn notify_video_float(method: &str, val: f32) {
        let Some((vm, cls)) = JAVA.get() else { return };
        if let Ok(mut env) = vm.attach_current_thread_permanently() {
            let cls: &JClass = cls.as_obj().into();
            if env.call_static_method(cls, method, "(F)V", &[val.into()]).is_err() {
                let _ = env.exception_clear();
            }
        }
    }

    fn notify_video_stop() {
        let Some((vm, cls)) = JAVA.get() else { return };
        if let Ok(mut env) = vm.attach_current_thread_permanently() {
            let cls: &JClass = cls.as_obj().into();
            if env.call_static_method(cls, "onVideoStop", "()V", &[]).is_err() {
                let _ = env.exception_clear();
            }
        }
    }

    static PENDING: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
    const PENDING_MAX_BYTES: usize = 48 << 20;

    fn is_key(data: &[u8], is_h265: bool) -> bool {
        let mut i = 0;
        while i + 3 < data.len() {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                let b = data[i + 3];
                if is_h265 {
                    let t = (b >> 1) & 0x3f;
                    if matches!(t, 19 | 20 | 21 | 32 | 33 | 34) { return true; }
                    if t <= 9 { return false; }
                } else {
                    let t = b & 0x1f;
                    if t == 7 || t == 5 { return true; }
                    if t == 1 { return false; }
                }
                i += 3;
            } else { i += 1; }
        }
        false
    }

    fn open_decoder(slot: &mut Option<Decoder>, win: Option<&ndk::native_window::NativeWindow>) {
        *slot = None;
        let Some(w) = win else { return };
        if !MIRROR_ACTIVE.load(Relaxed) { return; }
        let (width, height, h265) = (W.load(Relaxed), H.load(Relaxed), IS_H265.load(Relaxed));
        *slot = Decoder::new(w, width, height, h265);
        if let Some(d) = slot.as_ref() {
            let q = std::mem::take(&mut *PENDING.lock().unwrap());
            if !q.is_empty() { log::info!("replaying {} frames since keyframe", q.len()); }
            for f in &q { d.feed(f, None); }
        }
    }

    struct Sink;
    impl airplay::Sink for Sink {
        fn video(&self, data: &[u8], _n: i32, is_h265: bool, capture_ns: u64) {
            RX.fetch_add(1, Relaxed);
            if !SESSION_ACTIVE.swap(true, Relaxed) { notify_session(1, "AirPlay Mirroring"); }
            let was_active = MIRROR_ACTIVE.swap(true, Relaxed);
            let codec_changed = IS_H265.swap(is_h265, Relaxed) != is_h265;
            if !was_active {
                notify_mirror(1);
                notify_video_size(W.load(Relaxed), H.load(Relaxed));
            }

            let mut slot = DECODER.lock().unwrap();
            if codec_changed && slot.is_some() {
                let win = WINDOW.lock().unwrap();
                open_decoder(&mut slot, win.as_ref());
            }
            if slot.is_none() {
                let win = WINDOW.lock().unwrap();
                if win.is_some() { open_decoder(&mut slot, win.as_ref()); }
            }
            if let Some(d) = slot.as_ref() {
                d.feed(data, Some(capture_ns));
                return;
            }
            drop(slot);
            let mut q = PENDING.lock().unwrap();
            let key = is_key(data, is_h265);
            if key { q.clear(); }
            let bytes: usize = q.iter().map(|f| f.len()).sum();
            if (!q.is_empty() || key) && bytes + data.len() <= PENDING_MAX_BYTES {
                q.push(data.to_vec());
            }
        }

        fn audio(&self, data: &[u8], ct: u8, _t: u64) {
            if !SESSION_ACTIVE.swap(true, Relaxed) { notify_session(1, "AirPlay Audio"); }
            audio::packet(data, ct);
        }

        fn volume(&self, db: f32) {
            audio::set_volume_db(db);
            let g = if db <= -144.0 { 0.0 } else { 10f32.powf(db.clamp(-30.0, 0.0) / 20.0) };
            notify_video_float("onVolume", g);
        }

        fn client(&self, name: &str, model: &str) {
            let label = if !name.is_empty() { name.to_string() }
                        else if !model.is_empty() { model.to_string() }
                        else { "Apple device".to_string() };
            SESSION_ACTIVE.store(true, Relaxed);
            notify_session(1, &label);
        }

        fn video_size(&self, _codec: i32, w: i32, h: i32) {
            if w > 0 && h > 0 {
                let changed = (w, h) != (W.load(Relaxed), H.load(Relaxed));
                W.store(w, Relaxed);
                H.store(h, Relaxed);
                notify_video_size(w, h);
                if changed {
                    let mut slot = DECODER.lock().unwrap();
                    if slot.is_some() {
                        let win = WINDOW.lock().unwrap();
                        open_decoder(&mut slot, win.as_ref());
                    }
                }
            }
        }

        fn video_play(&self, url: &str, start_pos: f32) {
            audio::stop();
            *DECODER.lock().unwrap() = None;
            PENDING.lock().unwrap().clear();
            MIRROR_ACTIVE.store(false, Relaxed);
            {
                let mut h = HLS.lock().unwrap();
                *h = HlsState { duration: 0.0, position: 0.0, rate: 1.0, ready: false, playing: true };
            }
            SESSION_ACTIVE.store(true, Relaxed);
            notify_session(1, "AirPlay Video");
            notify_video_play(url, start_pos);
        }

        fn video_scrub(&self, pos: f32) { notify_video_float("onVideoScrub", pos); }
        fn video_rate(&self, rate: f32) { notify_video_float("onVideoRate", rate); }

        fn video_stop(&self) {
            HLS.lock().unwrap().playing = false;
            notify_video_stop();
            if !MIRROR_ACTIVE.load(Relaxed) && SESSION_ACTIVE.swap(false, Relaxed) {
                notify_session(0, "");
            }
        }

        fn video_playback_info(&self) -> (f64, f64, f32, bool, bool) {
            let h = *HLS.lock().unwrap();
            (h.duration, h.position, h.rate, h.ready, h.playing)
        }

        fn conn(&self, ev: i32) {
            match ev {
                4 => if let Some(d) = DECODER.lock().unwrap().as_ref() { d.flush(); },
                5 => audio::flush(),
                6 => {
                    let slot = DECODER.lock().unwrap();
                    if let Some(d) = slot.as_ref() { d.flush(); }
                    PENDING.lock().unwrap().clear();
                }
                2 | 3 => {
                    audio::stop();
                    *DECODER.lock().unwrap() = None;
                    PENDING.lock().unwrap().clear();
                    MIRROR_ACTIVE.store(false, Relaxed);
                    // Only close VideoActivity if HLS playback isn't currently active
                    if !HLS.lock().unwrap().playing {
                        notify_mirror(0);
                        if SESSION_ACTIVE.swap(false, Relaxed) { notify_session(0, ""); }
                    }
                }
                _ => {}
            }
        }
    }
    static SINK: Sink = Sink;

    #[no_mangle]
    pub extern "system" fn Java_n4_air_N4Air_start(mut env: JNIEnv, cls: JClass, dir: JString, name: JString) {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if STARTED.swap(true, Relaxed) { return; }
        android_logger::init_once(android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info).with_tag("n4air"));
        if let (Ok(vm), Ok(g)) = (env.get_java_vm(), env.new_global_ref(&cls)) { let _ = JAVA.set((vm, g)); }
        let dir: String = env.get_string(&dir).map(Into::into).unwrap_or_else(|_| "/data/data/n4.air/files".into());
        let mut name: String = env.get_string(&name).map(Into::into).unwrap_or_default();
        if name.is_empty() { name = airplay::device_name(); }
        let hevc = decoder::supports_hevc();
        log::info!("capabilities: hevc={hevc} hls=true");
        match airplay::start(&name, &dir, hevc, &SINK) {
            Ok(port) => log::info!("advertising '{name}' on port {port} (hevc={hevc}, hls=true)"),
            Err(rc) => log::error!("n4_start failed: {rc}"),
        }
        std::thread::Builder::new().name("n4air-stats".into()).spawn(stats_loop).ok();
    }

    #[no_mangle]
    pub extern "system" fn Java_n4_air_N4Air_setSurface(env: JNIEnv, _cls: JClass, surface: JObject) {
        let win = if surface.is_null() { None }
                  else { unsafe { ndk::native_window::NativeWindow::from_surface(env.get_raw().cast(), surface.as_raw().cast()) } };
        let mut dec = DECODER.lock().unwrap();
        let mut slot = WINDOW.lock().unwrap();
        let same = matches!((slot.as_ref(), win.as_ref()), (Some(a), Some(b)) if a.ptr() == b.ptr());
        *slot = win;
        if !(same && dec.is_some()) { open_decoder(&mut dec, slot.as_ref()); }
    }

    #[no_mangle]
    pub extern "system" fn Java_n4_air_N4Air_setPlaybackInfo(
        _env: JNIEnv, _cls: JClass, duration: f64, position: f64, rate: f32, ready: jboolean, playing: jboolean,
    ) {
        let mut h = HLS.lock().unwrap();
        h.duration = duration;
        h.position = position;
        h.rate = rate;
        h.ready = ready != 0;
        h.playing = playing != 0;
    }

    fn stats_loop() {
        let mut last = (0u64, 0u64, 0u64);
        let mut last_rx = 0u64;
        loop {
            let t = std::time::Instant::now();
            std::thread::sleep(Duration::from_secs(5));
            let secs = t.elapsed().as_secs_f32();
            let v = DECODER.lock().unwrap().as_ref().map(|d| {
                use std::sync::atomic::Ordering::Relaxed as R;
                PACE_US.store(d.stats.delay_us.load(R), R);
                (d.stats.fed.load(R), d.stats.rendered.load(R), d.stats.dropped.load(R))
            });
            let (pk, gi, dr, go) = audio::take_probe();
            if v.is_none() && pk == 0 { last = (0, 0, 0); continue; }
            let now = v.unwrap_or(last);
            let a = audio::stats().map(|(ms, tgt, u, t)| format!(
                " | audio ring {ms}/{tgt} ms, underruns {u}, trims {t} | in {:.0} pkt/s maxgap {gi} ms, in-drops {dr}, out maxgap {go} ms, lost-skipped {}",
                pk as f32 / secs, audio::holes_skipped())).unwrap_or_default();
            let rx = RX.load(Relaxed);
            log::info!("video rx {:.1}/s, decoded {:.1} fps, dropped {}, pacing {} ms{a}", rx.saturating_sub(last_rx) as f32 / secs,
                       now.1.saturating_sub(last.1) as f32 / secs, now.2.saturating_sub(last.2), PACE_US.load(Relaxed) / 1000);
            last_rx = rx;
            last = now;
        }
    }
}
