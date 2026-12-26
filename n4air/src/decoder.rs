//! Low-latency H.264 & H.265 (HEVC) -> Surface decoder on AMediaCodec.
//! UxPlay's network thread queues access units (Annex-B, SPS/PPS in-band); a feeder thread
//! hands each one to the codec when `Pacer` says it is due, which evens out Wi-Fi bursts.
//! Pacing happens on the compressed side so no decoder output buffer is ever held back.
//! A separate thread renders every output buffer the moment it is ready.
use crate::pacer::Pacer;
use ndk::media::media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult,
                              MediaCodec, MediaCodecDirection, MediaFormat};
use ndk::native_window::NativeWindow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// `rendered` counts buffers handed to the display queue; the compositor may still replace one
/// with a newer frame in the same refresh. `delay_us` is the pacing delay in use.
pub struct Stats { pub fed: AtomicU64, pub dropped: AtomicU64, pub rendered: AtomicU64, pub delay_us: AtomicU64 }

#[derive(Default)]
struct Input { pacer: Pacer, frames: VecDeque<(i64, Vec<u8>)> }

/// Compressed frames held at most `MAX_DELAY_NS`, unless the codec itself stalls; past this
/// many bytes the queue is a stall, not jitter.
const MAX_QUEUED_BYTES: usize = 48 << 20;

struct Codec(MediaCodec);
unsafe impl Send for Codec {}
unsafe impl Sync for Codec {}

pub struct Decoder {
    codec: Arc<Codec>,
    run: Arc<AtomicBool>,
    out: Option<std::thread::JoinHandle<()>>,
    feeder: Option<std::thread::JoinHandle<()>>,
    input: Arc<(Mutex<Input>, Condvar)>,
    /// held while an input buffer is owned, so `flush` cannot invalidate it
    codec_in: Arc<Mutex<()>>,
    t0: Instant,
    pub is_h265: bool,
    pub stats: Arc<Stats>,
}

/// Probe whether this Android device exposes an HEVC (H.265) decoder.
pub fn supports_hevc() -> bool {
    MediaCodec::from_decoder_type("video/hevc").is_some()
}

impl Decoder {
    pub fn new(window: &NativeWindow, w: i32, h: i32, is_h265: bool) -> Option<Decoder> {
        let mime = if is_h265 { "video/hevc" } else { "video/avc" };
        let codec = MediaCodec::from_decoder_type(mime)?;
        let mut f = MediaFormat::new();
        f.set_str("mime", mime);
        f.set_i32("width", w);
        f.set_i32("height", h);
        f.set_i32("low-latency", 1);              // KEY_LOW_LATENCY (API 30)
        f.set_i32("priority", 0);                 // realtime
        f.set_i32("operating-rate", 60);
        f.set_i32("vendor.low-latency.enable", 1); // Amlogic/Qualcomm hint, ignored if unknown
        f.set_i32("max-input-size", 4 * 1024 * 1024);
        if let Err(e) = codec.configure(&f, Some(window), MediaCodecDirection::Decoder) {
            log::error!("codec configure ({mime}): {e:?}");
            return None;
        }
        if let Err(e) = codec.start() { log::error!("codec start ({mime}): {e:?}"); return None; }
        log::info!("decoder started {mime} {w}x{h}");
        let codec = Arc::new(Codec(codec));
        let run = Arc::new(AtomicBool::new(true));
        let stats = Arc::new(Stats { fed: 0.into(), dropped: 0.into(), rendered: 0.into(), delay_us: 0.into() });
        let (c, r, s) = (codec.clone(), run.clone(), stats.clone());
        let out = std::thread::Builder::new().name("n4air-out".into()).spawn(move || {
            while r.load(Relaxed) {
                match c.0.dequeue_output_buffer(Duration::from_millis(10)) {
                    Ok(DequeuedOutputBufferInfoResult::Buffer(b)) => {
                        // Render now; no presentation-time pacing (that is where receivers add lag).
                        let _ = c.0.release_output_buffer(b, true);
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
        let input = Arc::new((Mutex::new(Input::default()), Condvar::new()));
        let codec_in = Arc::new(Mutex::new(()));
        let t0 = Instant::now();
        let (c, r, s, q, g) = (codec.clone(), run.clone(), stats.clone(), input.clone(), codec_in.clone());
        let feeder = std::thread::Builder::new().name("n4air-feed".into()).spawn(move || {
            while let Some(f) = next_due(&q, &r, t0) { feed_codec(&c.0, &f, t0, &r, &s, &g); }
        }).ok();
        Some(Decoder { codec, run, out, feeder, input, codec_in, t0, is_h265, stats })
    }

    /// Queue one access unit; never blocks the network thread. `capture_ns` is the sender's
    /// timestamp; `None` (replayed frames) means decode as soon as possible.
    pub fn feed(&self, data: &[u8], capture_ns: Option<u64>) {
        let now = self.t0.elapsed().as_nanos() as i64;
        let (lock, wake) = &*self.input;
        let mut q = lock.lock().unwrap();
        let due = capture_ns.map_or(now, |c| q.pacer.due(c as i64, now));
        self.stats.delay_us.store(q.pacer.delay_ns() as u64 / 1000, Relaxed);
        if q.frames.iter().map(|f| f.1.len()).sum::<usize>() + data.len() > MAX_QUEUED_BYTES {
            log::warn!("decoder stalled, input queue full");
            self.stats.dropped.fetch_add(1, Relaxed);
            return;
        }
        q.frames.push_back((due, data.to_vec()));
        wake.notify_one();
    }

    pub fn flush(&self) {
        *self.input.0.lock().unwrap() = Input::default();
        let _owner = self.codec_in.lock().unwrap();
        let _ = self.codec.0.flush();
    }
}

/// Wait for the head of the queue to fall due. `None` once the decoder is stopping.
fn next_due(input: &(Mutex<Input>, Condvar), run: &AtomicBool, t0: Instant) -> Option<Vec<u8>> {
    let (lock, wake) = input;
    let mut q = lock.lock().unwrap();
    while run.load(Relaxed) {
        let wait = match q.frames.front() {
            Some((due, _)) => {
                let left = due - t0.elapsed().as_nanos() as i64;
                if left <= 0 { return q.frames.pop_front().map(|f| f.1); }
                Duration::from_nanos(left as u64)
            }
            None => Duration::from_millis(50),
        };
        q = wake.wait_timeout(q, wait).unwrap().0;
    }
    None
}

/// Hand one access unit to the codec. Dropping a frame damages the picture until the next
/// keyframe, so wait for a free input buffer and give up only when the codec looks stuck.
fn feed_codec(c: &MediaCodec, data: &[u8], t0: Instant, run: &AtomicBool, stats: &Stats, codec_in: &Mutex<()>) {
    let start = Instant::now();
    while run.load(Relaxed) && start.elapsed() < Duration::from_millis(500) {
        let _owner = codec_in.lock().unwrap();
        match c.dequeue_input_buffer(Duration::from_millis(5)) {
            Ok(DequeuedInputBufferResult::Buffer(mut ib)) => {
                let dst = ib.buffer_mut();
                if data.len() > dst.len() {
                    log::warn!("frame {} > input buffer {}", data.len(), dst.len());
                    stats.dropped.fetch_add(1, Relaxed);
                    let _ = c.queue_input_buffer(ib, 0, 0, 0, 0);
                    return;
                }
                for (d, s) in dst.iter_mut().zip(data) { d.write(*s); }
                let pts = t0.elapsed().as_micros() as u64;
                match c.queue_input_buffer(ib, 0, data.len(), pts, 0) {
                    Ok(()) => { stats.fed.fetch_add(1, Relaxed); }
                    Err(e) => log::warn!("queue input: {e:?}"),
                }
                return;
            }
            Ok(DequeuedInputBufferResult::TryAgainLater) => {}
            Err(e) => { log::warn!("dequeue input: {e:?}"); break; }
        }
    }
    stats.dropped.fetch_add(1, Relaxed);
}

impl Drop for Decoder {
    fn drop(&mut self) {
        self.run.store(false, Relaxed);
        self.input.1.notify_all();
        if let Some(t) = self.feeder.take() { let _ = t.join(); }
        if let Some(t) = self.out.take() { let _ = t.join(); }
        let _ = self.codec.0.stop();
        log::info!("decoder stopped");
    }
}

/// Shared slot: lives while a window is up during an active video session.
pub static DECODER: Mutex<Option<Decoder>> = Mutex::new(None);
