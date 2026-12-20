//! n4air: native low-latency AirPlay mirroring receiver for Android TV boxes.
//! UxPlay's C core speaks the protocol; this crate owns the low-latency video path.
pub mod airplay;
pub mod audio;
pub mod decoder;

#[cfg(target_os = "android")]
mod app {
    //! JNI side: `n4.air.N4Air` (Java) owns the service, activity and Wi-Fi locks;
    //! Rust owns AirPlay, decoding and audio. The receiver runs inside a foreground
    //! service, so it keeps advertising with no activity on screen.
    use super::{airplay, audio, decoder::{Decoder, DECODER}};
    use jni::objects::{GlobalRef, JClass, JObject, JString};
    use jni::JNIEnv;
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    static W: AtomicI32 = AtomicI32::new(1920);
    static H: AtomicI32 = AtomicI32::new(1080);
    static WINDOW: Mutex<Option<ndk::native_window::NativeWindow>> = Mutex::new(None);
    /// a show-video request was already sent for the current session
    static ASKED: AtomicBool = AtomicBool::new(false);
    /// video access units received from the sender (to tell "sender stopped" from "decoder stuck")
    static RX: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static JAVA: OnceLock<(jni::JavaVM, GlobalRef)> = OnceLock::new();

    /// Tell Java: 1 = mirroring video started (bring the activity up), 0 = session over.
    fn notify(state: i32) {
        let Some((vm, cls)) = JAVA.get() else { return };
        if let Ok(mut env) = vm.attach_current_thread_permanently() {
            let cls: &JClass = cls.as_obj().into();
            if env.call_static_method(cls, "onMirror", "(I)V", &[state.into()]).is_err() {
                let _ = env.exception_clear();
            }
        }
    }

    /// Frames since the last keyframe while no window is up: replayed into the decoder
    /// when the screen appears, so it never has to wait for the sender's next keyframe.
    /// (Switching a running Amlogic codec between surfaces froze the picture: we never do that.)
    static PENDING: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());
    const PENDING_MAX_BYTES: usize = 48 << 20;

    /// Annex-B access unit starts a decodable point (SPS or IDR slice)?
    fn is_key(data: &[u8]) -> bool {
        let mut i = 0;
        while i + 3 < data.len() {
            if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
                let t = data[i + 3] & 0x1f;
                if t == 7 || t == 5 { return true }
                if t == 1 { return false }
                i += 3;
            } else { i += 1 }
        }
        false
    }

    /// (Re)create the decoder on the current window and replay pending frames. Caller holds DECODER.
    fn open_decoder(slot: &mut Option<Decoder>, win: Option<&ndk::native_window::NativeWindow>) {
        *slot = None; // drop old codec first
        let Some(w) = win else { return };
        *slot = Decoder::new(w, W.load(Relaxed), H.load(Relaxed));
        if let Some(d) = slot.as_ref() {
            let q = std::mem::take(&mut *PENDING.lock().unwrap());
            if !q.is_empty() { log::info!("replaying {} frames since keyframe", q.len()) }
            for f in &q { d.feed(f) }
        }
    }

    struct Sink;
    impl airplay::Sink for Sink {
        fn video(&self, data: &[u8], _n: i32, is_h265: bool, _t: u64) {
            if is_h265 { return; } // only H.264 advertised
            RX.fetch_add(1, Relaxed);
            let slot = DECODER.lock().unwrap();
            if let Some(d) = slot.as_ref() { d.feed(data); return }
            drop(slot);
            {
                let mut q = PENDING.lock().unwrap();
                if is_key(data) { q.clear() }
                let bytes: usize = q.iter().map(|f| f.len()).sum();
                if (!q.is_empty() || is_key(data)) && bytes + data.len() <= PENDING_MAX_BYTES { q.push(data.to_vec()) }
            }
            if !ASKED.swap(true, Relaxed) { notify(1) }
        }
        fn audio(&self, data: &[u8], ct: u8, _t: u64) { audio::packet(data, ct) }
        fn volume(&self, db: f32) { audio::set_volume_db(db) }
        fn video_size(&self, _codec: i32, w: i32, h: i32) {
            if (w, h) != (W.load(Relaxed), H.load(Relaxed)) && w > 0 && h > 0 {
                W.store(w, Relaxed);
                H.store(h, Relaxed);
                let mut slot = DECODER.lock().unwrap();
                if slot.is_some() { let win = WINDOW.lock().unwrap(); open_decoder(&mut slot, win.as_ref()) }
            }
        }
        fn conn(&self, ev: i32) {
            match ev {
                4 => if let Some(d) = DECODER.lock().unwrap().as_ref() { d.flush() },
                5 => audio::flush(),
                2 | 3 => {
                    audio::stop();
                    *DECODER.lock().unwrap() = None; // fresh codec for the next session
                    PENDING.lock().unwrap().clear();
                    ASKED.store(false, Relaxed);
                    notify(0); // close the video screen; the next session starts off-screen
                }
                _ => {}
            }
        }
    }
    static SINK: Sink = Sink;

    /// N4Air.start(String dir, String name): start advertising (once per process).
    #[no_mangle]
    pub extern "system" fn Java_n4_air_N4Air_start(mut env: JNIEnv, cls: JClass, dir: JString, name: JString) {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if STARTED.swap(true, Relaxed) { return }
        android_logger::init_once(android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info).with_tag("n4air"));
        if let (Ok(vm), Ok(g)) = (env.get_java_vm(), env.new_global_ref(&cls)) { let _ = JAVA.set((vm, g)); }
        let dir: String = env.get_string(&dir).map(Into::into).unwrap_or_else(|_| "/data/data/n4.air/files".into());
        let mut name: String = env.get_string(&name).map(Into::into).unwrap_or_default();
        if name.is_empty() { name = airplay::device_name() }
        match airplay::start(&name, &dir, &SINK) {
            Ok(port) => log::info!("advertising '{name}' on port {port}"),
            Err(rc) => log::error!("n4_start failed: {rc}"),
        }
        std::thread::Builder::new().name("n4air-stats".into()).spawn(stats_loop).ok();
    }

    /// N4Air.setSurface(Surface or null): the activity's video surface came or went.
    #[no_mangle]
    pub extern "system" fn Java_n4_air_N4Air_setSurface(env: JNIEnv, _cls: JClass, surface: JObject) {
        let win = if surface.is_null() { None }
                  else { unsafe { ndk::native_window::NativeWindow::from_surface(env.get_raw().cast(), surface.as_raw().cast()) } };
        let mut dec = DECODER.lock().unwrap(); // lock order everywhere: DECODER, then WINDOW
        let mut slot = WINDOW.lock().unwrap();
        let same = matches!((slot.as_ref(), win.as_ref()), (Some(a), Some(b)) if a.ptr() == b.ptr());
        *slot = win;
        if !(same && dec.is_some()) { open_decoder(&mut dec, slot.as_ref()) }
    }

    /// Status line every 5 s while video or audio flows.
    fn stats_loop() {
        let mut last = (0u64, 0u64, 0u64);
        let mut last_rx = 0u64;
        loop {
            let t = std::time::Instant::now();
            std::thread::sleep(Duration::from_secs(5));
            let secs = t.elapsed().as_secs_f32();
            let v = DECODER.lock().unwrap().as_ref().map(|d| {
                use std::sync::atomic::Ordering::Relaxed as R;
                (d.stats.fed.load(R), d.stats.rendered.load(R), d.stats.dropped.load(R))
            });
            let (pk, gi, dr, go) = audio::take_probe();
            if v.is_none() && pk == 0 { last = (0, 0, 0); continue }
            let now = v.unwrap_or(last);
            let a = audio::stats().map(|(ms, u, t)| format!(
                " | audio ring {ms} ms, underruns {u}, trims {t} | in {:.0} pkt/s maxgap {gi} ms, in-drops {dr}, out maxgap {go} ms, lost-skipped {}",
                pk as f32 / secs, audio::holes_skipped())).unwrap_or_default();
            let rx = RX.load(Relaxed);
            log::info!("video rx {:.1}/s, shown {:.1} fps, dropped {}{a}", rx.saturating_sub(last_rx) as f32 / secs,
                       now.1.saturating_sub(last.1) as f32 / secs, now.2.saturating_sub(last.2));
            last_rx = rx;
            last = now;
        }
    }
}
