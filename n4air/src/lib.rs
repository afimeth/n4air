//! n4air: native low-latency AirPlay mirroring receiver for Android TV boxes.
//! UxPlay's C core speaks the protocol; this crate owns the low-latency video path.
pub mod airplay;
pub mod audio;
pub mod decoder;

#[cfg(target_os = "android")]
mod app {
    use super::{airplay, audio, decoder::{Decoder, DECODER}};
    use android_activity::{AndroidApp, MainEvent, PollEvent, WindowManagerFlags};
    use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
    use std::sync::Mutex;
    use std::time::Duration;

    static W: AtomicI32 = AtomicI32::new(1920);
    static H: AtomicI32 = AtomicI32::new(1080);
    static WINDOW: Mutex<Option<ndk::native_window::NativeWindow>> = Mutex::new(None);

    fn rebuild_decoder() {
        let win = WINDOW.lock().unwrap().clone();
        let mut slot = DECODER.lock().unwrap();
        *slot = None; // drop old codec first (frees the surface)
        if let Some(w) = win { *slot = Decoder::new(&w, W.load(Relaxed), H.load(Relaxed)); }
    }

    struct Sink;
    impl airplay::Sink for Sink {
        fn video(&self, data: &[u8], _n: i32, is_h265: bool, _t: u64) {
            if is_h265 { return; } // only H.264 advertised
            if let Some(d) = DECODER.lock().unwrap().as_ref() { d.feed(data) }
        }
        fn audio(&self, data: &[u8], ct: u8, _t: u64) { audio::packet(data, ct) }
        fn volume(&self, db: f32) { audio::set_volume_db(db) }
        fn video_size(&self, _codec: i32, w: i32, h: i32) {
            if (w, h) != (W.load(Relaxed), H.load(Relaxed)) && w > 0 && h > 0 {
                W.store(w, Relaxed);
                H.store(h, Relaxed);
                rebuild_decoder();
            }
        }
        fn conn(&self, ev: i32) {
            match ev {
                4 => if let Some(d) = DECODER.lock().unwrap().as_ref() { d.flush() },
                5 => audio::flush(),
                2 | 3 => { audio::stop(); rebuild_decoder() } // fresh codecs for the next session
                _ => {}
            }
        }
    }
    static SINK: Sink = Sink;

    /// Wi-Fi drivers drop multicast for apps that do not hold a MulticastLock.
    fn multicast_lock() -> Result<(), jni::errors::Error> {
        let ctx = ndk_context::android_context();
        let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }?;
        let mut env = vm.attach_current_thread_permanently()?;
        let activity = unsafe { jni::objects::JObject::from_raw(ctx.context().cast()) };
        let name = env.new_string("wifi")?;
        let wifi = env.call_method(&activity, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;",
                                   &[(&name).into()])?.l()?;
        let tag = env.new_string("n4air")?;
        let lock = env.call_method(&wifi, "createMulticastLock",
                                   "(Ljava/lang/String;)Landroid/net/wifi/WifiManager$MulticastLock;",
                                   &[(&tag).into()])?.l()?;
        env.call_method(&lock, "setReferenceCounted", "(Z)V", &[false.into()])?;
        env.call_method(&lock, "acquire", "()V", &[])?;
        std::mem::forget(env.new_global_ref(&lock)?); // keep it held for the process lifetime
        Ok(())
    }

    /// Consume every pending input event; let the system keep BACK/HOME etc.
    fn drain_input(app: &AndroidApp) {
        use android_activity::input::{InputEvent, Keycode};
        use android_activity::InputStatus;
        if let Ok(mut it) = app.input_events_iter() {
            while it.next(|ev| match ev {
                InputEvent::KeyEvent(k) if k.key_code() == Keycode::Back => InputStatus::Unhandled,
                InputEvent::KeyEvent(_) => InputStatus::Unhandled,
                _ => InputStatus::Handled,
            }) {}
        }
    }

    /// Keep the Wi-Fi radio out of power save while we run: otherwise the AP buffers
    /// our packets and delivers them in ~100 ms bursts at each beacon (measured).
    fn wifi_low_latency_lock() -> Result<(), jni::errors::Error> {
        let ctx = ndk_context::android_context();
        let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }?;
        let mut env = vm.attach_current_thread_permanently()?;
        let activity = unsafe { jni::objects::JObject::from_raw(ctx.context().cast()) };
        let name = env.new_string("wifi")?;
        let wifi = env.call_method(&activity, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;",
                                   &[(&name).into()])?.l()?;
        let tag = env.new_string("n4air-lowlatency")?;
        const WIFI_MODE_FULL_LOW_LATENCY: i32 = 4;
        let lock = env.call_method(&wifi, "createWifiLock",
                                   "(ILjava/lang/String;)Landroid/net/wifi/WifiManager$WifiLock;",
                                   &[WIFI_MODE_FULL_LOW_LATENCY.into(), (&tag).into()])?.l()?;
        env.call_method(&lock, "setReferenceCounted", "(Z)V", &[false.into()])?;
        env.call_method(&lock, "acquire", "()V", &[])?;
        std::mem::forget(env.new_global_ref(&lock)?);
        Ok(())
    }

    #[no_mangle]
    fn android_main(app: AndroidApp) {
        android_logger::init_once(android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info).with_tag("n4air"));
        app.set_window_flags(WindowManagerFlags::KEEP_SCREEN_ON | WindowManagerFlags::FULLSCREEN,
                             WindowManagerFlags::empty());
        if let Err(e) = multicast_lock() { log::warn!("multicast lock: {e:?}") }
        match wifi_low_latency_lock() {
            Ok(()) => log::info!("wifi: low-latency lock held"),
            Err(e) => log::warn!("wifi low-latency lock: {e:?}"),
        }
        let dir = app.internal_data_path().map(|p| p.display().to_string())
            .unwrap_or_else(|| "/data/data/n4.air/files".into());
        let name = airplay::device_name();
        match airplay::start(&name, &dir, &SINK) {
            Ok(port) => log::info!("advertising '{name}' on port {port}"),
            Err(rc) => log::error!("n4_start failed: {rc}"),
        }
        let mut quit = false;
        let mut last = (0u64, 0u64, 0u64);
        let mut tick = std::time::Instant::now();
        while !quit {
            app.poll_events(Some(Duration::from_secs(2)), |ev| match ev {
                PollEvent::Main(MainEvent::InitWindow { .. }) => {
                    *WINDOW.lock().unwrap() = app.native_window();
                    rebuild_decoder();
                }
                PollEvent::Main(MainEvent::TerminateWindow { .. }) => {
                    *DECODER.lock().unwrap() = None;
                    *WINDOW.lock().unwrap() = None;
                }
                PollEvent::Main(MainEvent::Destroy) => quit = true,
                PollEvent::Main(MainEvent::InputAvailable) => drain_input(&app),
                _ => {}
            });
            drain_input(&app); // NativeActivity must consume input or Android raises an ANR
            // Status line every 5 s (time-based; the poll loop wakes on every input event).
            if tick.elapsed() >= Duration::from_secs(5) {
                let secs = tick.elapsed().as_secs_f32();
                tick = std::time::Instant::now();
                if let Some(d) = DECODER.lock().unwrap().as_ref() {
                    use std::sync::atomic::Ordering::Relaxed as R;
                    let now = (d.stats.fed.load(R), d.stats.rendered.load(R), d.stats.dropped.load(R));
                    if now != last {
                        let (pk, gi, dr, go) = audio::take_probe();
                        let a = audio::stats().map(|(ms, u, t)| format!(
                            " | audio ring {ms} ms, underruns {u}, trims {t} | in {:.0} pkt/s maxgap {gi} ms, in-drops {dr}, out maxgap {go} ms, lost-skipped {}",
                            pk as f32 / secs, audio::holes_skipped())).unwrap_or_default();
                        log::info!("video {:.1} fps, dropped {}{a}", (now.1 - last.1) as f32 / secs, now.2 - last.2);
                        last = now;
                    }
                }
            }
        }
    }
}
