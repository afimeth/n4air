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

    fn new_decoder() {
        let mut slot = DECODER.lock().unwrap();
        *slot = None; // drop old codec first
        let win = WINDOW.lock().unwrap();
        *slot = Decoder::new(win.as_ref(), W.load(Relaxed), H.load(Relaxed));
    }

    struct Sink;
    impl airplay::Sink for Sink {
        fn video(&self, data: &[u8], _n: i32, is_h265: bool, _t: u64) {
            if is_h265 { return; } // only H.264 advertised
            let mut slot = DECODER.lock().unwrap();
            if slot.is_none() {
                drop(slot);
                new_decoder();
                slot = DECODER.lock().unwrap();
            }
            if let Some(d) = slot.as_ref() { d.feed(data) }
            drop(slot);
            if WINDOW.lock().unwrap().is_none() && !ASKED.swap(true, Relaxed) { notify(1) }
        }
        fn audio(&self, data: &[u8], ct: u8, _t: u64) { audio::packet(data, ct) }
        fn volume(&self, db: f32) { audio::set_volume_db(db) }
        fn video_size(&self, _codec: i32, w: i32, h: i32) {
            if (w, h) != (W.load(Relaxed), H.load(Relaxed)) && w > 0 && h > 0 {
                W.store(w, Relaxed);
                H.store(h, Relaxed);
                if DECODER.lock().unwrap().is_some() { new_decoder() }
            }
        }
        fn conn(&self, ev: i32) {
            match ev {
                4 => if let Some(d) = DECODER.lock().unwrap().as_ref() { d.flush() },
                5 => audio::flush(),
                2 | 3 => {
                    audio::stop();
                    *DECODER.lock().unwrap() = None; // fresh codec for the next session
                    if ASKED.swap(false, Relaxed) { notify(0) }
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
        let dec = DECODER.lock().unwrap(); // lock order everywhere: DECODER, then WINDOW
        let mut slot = WINDOW.lock().unwrap();
        if let Some(d) = dec.as_ref() { d.attach(win.as_ref()) }
        *slot = win;
    }

    /// Status line every 5 s while video or audio flows.
    fn stats_loop() {
        let mut last = (0u64, 0u64, 0u64);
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
            log::info!("video {:.1} fps, dropped {}{a}", now.1.saturating_sub(last.1) as f32 / secs, now.2.saturating_sub(last.2));
            last = now;
        }
    }
}
