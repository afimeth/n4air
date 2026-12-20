//! Low-latency H.264 -> Surface decoder on AMediaCodec.
//! Input is fed straight from UxPlay's network thread (Annex-B, SPS/PPS in-band);
//! a separate thread renders every output buffer the moment it is ready.
//! The codec lives for the whole mirroring session: with no window on screen it decodes into
//! an off-screen ImageReader (frames discarded), and `attach` swaps in the real window without
//! waiting for a new keyframe.
use ndk::media::media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult,
                              MediaCodec, MediaCodecDirection, MediaFormat};
use ndk::media::image_reader::{ImageFormat, ImageReader};
use ndk::native_window::NativeWindow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Stats { pub fed: AtomicU64, pub dropped: AtomicU64, pub rendered: AtomicU64 }

struct Codec(MediaCodec);
unsafe impl Send for Codec {}
unsafe impl Sync for Codec {}

struct Reader(ImageReader, NativeWindow);
unsafe impl Send for Reader {}
unsafe impl Sync for Reader {}

pub struct Decoder {
    codec: Arc<Codec>,
    sink: Reader,
    show: Arc<AtomicBool>,
    run: Arc<AtomicBool>,
    out: Option<std::thread::JoinHandle<()>>,
    t0: Instant,
    pub stats: Arc<Stats>,
}

impl Decoder {
    pub fn new(window: Option<&NativeWindow>, w: i32, h: i32) -> Option<Decoder> {
        let reader = ImageReader::new(w, h, ImageFormat::PRIVATE, 2).map_err(|e| log::error!("image reader: {e:?}")).ok()?;
        let off = reader.window().ok()?;
        let codec = MediaCodec::from_decoder_type("video/avc")?;
        let mut f = MediaFormat::new();
        f.set_str("mime", "video/avc");
        f.set_i32("width", w);
        f.set_i32("height", h);
        f.set_i32("low-latency", 1);              // KEY_LOW_LATENCY (API 30)
        f.set_i32("priority", 0);                  // realtime
        f.set_i32("operating-rate", 60);
        f.set_i32("vendor.low-latency.enable", 1); // Amlogic/Qualcomm style hint, ignored if unknown
        f.set_i32("max-input-size", 2 * 1024 * 1024);
        if let Err(e) = codec.configure(&f, Some(window.unwrap_or(&off)), MediaCodecDirection::Decoder) {
            log::error!("codec configure: {e:?}");
            return None;
        }
        if let Err(e) = codec.start() { log::error!("codec start: {e:?}"); return None; }
        log::info!("decoder started {w}x{h}");
        let codec = Arc::new(Codec(codec));
        let run = Arc::new(AtomicBool::new(true));
        let show = Arc::new(AtomicBool::new(window.is_some()));
        let sh = show.clone();
        let stats = Arc::new(Stats { fed: 0.into(), dropped: 0.into(), rendered: 0.into() });
        let (c, r, s) = (codec.clone(), run.clone(), stats.clone());
        let out = std::thread::Builder::new().name("n4air-out".into()).spawn(move || {
            while r.load(Relaxed) {
                match c.0.dequeue_output_buffer(Duration::from_millis(10)) {
                    Ok(DequeuedOutputBufferInfoResult::Buffer(b)) => {
                        // Render now; no presentation-time pacing (that is where receivers add lag).
                        let _ = c.0.release_output_buffer(b, sh.load(Relaxed));
                        s.rendered.fetch_add(1, Relaxed);
                    }
                    Ok(DequeuedOutputBufferInfoResult::OutputFormatChanged) => {
                        log::info!("output format: {}", c.0.output_format());
                    }
                    Ok(_) => {}
                    Err(e) => { log::warn!("dequeue output: {e:?}"); std::thread::sleep(Duration::from_millis(5)) }
                }
            }
        }).ok();
        Some(Decoder { codec, sink: Reader(reader, off), show, run, out, t0: Instant::now(), stats })
    }

    /// Feed one access unit. Never blocks the network thread for long: if the codec
    /// has no free input buffer within 5 ms the frame is dropped (next keyframe resyncs).
    pub fn feed(&self, data: &[u8]) {
        let c = &self.codec.0;
        match c.dequeue_input_buffer(Duration::from_millis(5)) {
            Ok(DequeuedInputBufferResult::Buffer(mut ib)) => {
                let dst = ib.buffer_mut();
                if data.len() > dst.len() {
                    log::warn!("frame {} > input buffer {}", data.len(), dst.len());
                    self.stats.dropped.fetch_add(1, Relaxed);
                    let _ = c.queue_input_buffer(ib, 0, 0, 0, 0);
                    return;
                }
                for (d, s) in dst.iter_mut().zip(data) { d.write(*s); }
                let pts = self.t0.elapsed().as_micros() as u64;
                match c.queue_input_buffer(ib, 0, data.len(), pts, 0) {
                    Ok(()) => { self.stats.fed.fetch_add(1, Relaxed); }
                    Err(e) => log::warn!("queue input: {e:?}"),
                }
            }
            Ok(DequeuedInputBufferResult::TryAgainLater) => { self.stats.dropped.fetch_add(1, Relaxed); }
            Err(e) => { log::warn!("dequeue input: {e:?}"); self.stats.dropped.fetch_add(1, Relaxed); }
        }
    }

    pub fn flush(&self) { let _ = self.codec.0.flush(); }

    /// Show frames on `window` (Some) or decode off-screen (None).
    pub fn attach(&self, window: Option<&NativeWindow>) {
        let target = window.unwrap_or(&self.sink.1);
        match self.codec.0.set_output_surface(target) {
            Ok(()) => { self.show.store(window.is_some(), Relaxed); log::info!("output -> {}", if window.is_some() { "screen" } else { "off-screen" }) }
            Err(e) => log::warn!("set_output_surface: {e:?}"),
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.run.store(false, Relaxed);
        if let Some(t) = self.out.take() { let _ = t.join(); }
        let _ = self.codec.0.stop();
        log::info!("decoder stopped");
    }
}

/// Shared slot: one decoder per mirroring session.
pub static DECODER: Mutex<Option<Decoder>> = Mutex::new(None);
