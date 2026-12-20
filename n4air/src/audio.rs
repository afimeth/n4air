//! Audio path: AAC-ELD (mirroring, ct=8) via AMediaCodec, ALAC (audio-only, ct=2) via the
//! pure-Rust `alac` crate; both play through AAudio in low-latency mode as soon as they arrive.
use ndk::audio::{AudioDirection, AudioFormat, AudioPerformanceMode, AudioSharingMode, AudioStream,
                 AudioStreamBuilder, AudioUsage, AudioContentType};
use ndk::media::media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult,
                              MediaCodec, MediaCodecDirection, MediaFormat};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RATE: i32 = 44100;
const CHANNELS: i32 = 2;
/// AudioSpecificConfig for AAC-ELD 44.1 kHz stereo, 480 samples/frame (same as UxPlay).
const ELD_ASC: [u8; 4] = [0xf8, 0xe8, 0x50, 0x00];
/// ALAC magic cookie AirPlay uses: 352 frames/packet, 16 bit, 2 ch, 44.1 kHz (same as UxPlay).
const ALAC_COOKIE: [u8; 36] = [
    0x00, 0x00, 0x00, 0x24, 0x61, 0x6c, 0x61, 0x63, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x60, 0x00, 0x10, 0x28, 0x0a, 0x0e, 0x02, 0x00, 0xff,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xac, 0x44,
];

/// Linear gain as f32 bits, set from the sender's volume slider.
static GAIN: AtomicU32 = AtomicU32::new(0x3f80_0000); // 1.0

pub fn set_volume_db(db: f32) {
    let g = if db <= -144.0 { 0.0 } else { 10f32.powf(db.clamp(-30.0, 0.0) / 20.0) };
    GAIN.store(g.to_bits(), Relaxed);
}

fn apply_gain(s: &mut [i16]) {
    let g = f32::from_bits(GAIN.load(Relaxed));
    if g >= 0.999 { return; }
    for x in s { *x = (*x as f32 * g) as i16; }
}

/// Output side: decoded 44.1 kHz PCM is resampled to the device's native 48 kHz (so
/// AudioFlinger keeps its FAST path) into a small jitter ring that an AAudio data
/// callback drains. The ring absorbs Wi-Fi burstiness without letting latency grow.
const OUT_RATE: i32 = 48000;
const TARGET: usize = OUT_RATE as usize * 110 / 1000;  // 110 ms of frames to (re)start from
const CEILING: usize = OUT_RATE as usize * 220 / 1000; // above 220 ms, trim back to TARGET

struct Ring {
    buf: std::collections::VecDeque<i16>, // interleaved stereo @48 kHz
    playing: bool,
    underruns: u64,
    trims: u64,
}

pub struct Out {
    stream: AudioStream,
    ring: Arc<Mutex<Ring>>,
    rs_pos: f64,           // resampler phase (input frames)
    rs_last: [i16; 2],     // last input frame, for interpolation across packets
}
unsafe impl Send for Out {}
unsafe impl Sync for Out {}

impl Out {
    fn open() -> Option<Out> {
        let ring = Arc::new(Mutex::new(Ring {
            buf: std::collections::VecDeque::with_capacity(CEILING * 4),
            playing: false, underruns: 0, trims: 0,
        }));
        let r = ring.clone();
        let cb: ndk::audio::AudioStreamDataCallback = Box::new(move |_s, data, frames| {
            let out = unsafe { std::slice::from_raw_parts_mut(data as *mut i16, frames as usize * 2) };
            let mut g = r.lock().unwrap();
            let have = g.buf.len() / 2;
            if !g.playing && have >= TARGET { g.playing = true; }
            if g.playing && have >= frames as usize {
                for (o, x) in out.iter_mut().zip(g.buf.drain(..frames as usize * 2)) { *o = x; }
            } else {
                if g.playing { g.underruns += 1; g.playing = false; } // re-prebuffer: one clean gap
                out.fill(0);
            }
            ndk::audio::AudioCallbackResult::Continue
        });
        let s = AudioStreamBuilder::new().ok()?
            .direction(AudioDirection::Output)
            .format(AudioFormat::PCM_I16)
            .channel_count(CHANNELS)
            .sample_rate(OUT_RATE)
            .performance_mode(AudioPerformanceMode::LowLatency)
            .sharing_mode(AudioSharingMode::Shared)
            .usage(AudioUsage::Media)
            .content_type(AudioContentType::Music)
            .data_callback(cb)
            .open_stream().map_err(|e| log::error!("aaudio open: {e:?}")).ok()?;
        let burst = s.frames_per_burst();
        let _ = s.set_buffer_size_in_frames(burst * 2);
        s.request_start().map_err(|e| log::error!("aaudio start: {e:?}")).ok()?;
        log::info!("aaudio: {} Hz, burst {burst} frames, perf {:?}, sharing {:?}",
                   s.sample_rate(), s.performance_mode(), s.sharing_mode());
        Some(Out { stream: s, ring, rs_pos: 0.0, rs_last: [0, 0] })
    }

    /// Push decoded 44.1 kHz stereo; linear-interpolate to 48 kHz.
    fn write(&mut self, pcm: &[i16]) {
        let n = pcm.len() / 2;
        if n == 0 { return; }
        let step = RATE as f64 / OUT_RATE as f64;
        let frame = |i: isize| -> [i16; 2] {
            if i < 0 { self.rs_last } else { [pcm[i as usize * 2], pcm[i as usize * 2 + 1]] }
        };
        let mut tmp: Vec<i16> = Vec::with_capacity(n * 2 * 48 / 44 + 8);
        let mut pos = self.rs_pos;
        while pos < n as f64 {
            let i = pos.floor() as isize;
            let f = (pos - i as f64) as f32;
            let (a, b) = (frame(i - 1), frame(i));
            tmp.push((a[0] as f32 + (b[0] as f32 - a[0] as f32) * f) as i16);
            tmp.push((a[1] as f32 + (b[1] as f32 - a[1] as f32) * f) as i16);
            pos += step;
        }
        self.rs_pos = pos - n as f64;
        self.rs_last = frame(n as isize - 1);
        let mut g = self.ring.lock().unwrap();
        g.buf.extend(tmp);
        if g.buf.len() / 2 > CEILING {
            let excess = g.buf.len() - TARGET * 2;
            g.buf.drain(..excess);
            g.trims += 1;
        }
    }

    fn flush(&mut self) {
        let mut g = self.ring.lock().unwrap();
        g.buf.clear();
        g.playing = false;
    }

    pub fn stats(&self) -> (usize, u64, u64) {
        let g = self.ring.lock().unwrap();
        (g.buf.len() / 2 * 1000 / OUT_RATE as usize, g.underruns, g.trims)
    }
}

struct Codec(MediaCodec);
unsafe impl Send for Codec {}
unsafe impl Sync for Codec {}

enum Kind {
    Eld { codec: Arc<Codec>, run: Arc<AtomicBool>, out: Option<std::thread::JoinHandle<()>>,
          pending: Arc<Mutex<std::collections::VecDeque<Vec<u8>>>> },
    Alac { dec: alac::Decoder, buf: Vec<i16> },
}

pub struct Audio { ct: u8, kind: Kind, out: Arc<Mutex<Out>> }

impl Audio {
    fn new(ct: u8) -> Option<Audio> {
        let out = Arc::new(Mutex::new(Out::open()?));
        let kind = match ct {
            8 => {
                let codec = MediaCodec::from_decoder_type("audio/mp4a-latm")?;
                let mut f = MediaFormat::new();
                f.set_str("mime", "audio/mp4a-latm");
                f.set_i32("sample-rate", RATE);
                f.set_i32("channel-count", CHANNELS);
                f.set_i32("aac-profile", 39); // AAC-ELD
                f.set_i32("is-adts", 0);
                f.set_buffer("csd-0", &ELD_ASC);
                codec.configure(&f, None, MediaCodecDirection::Decoder)
                    .map_err(|e| log::error!("eld configure: {e:?}")).ok()?;
                codec.start().map_err(|e| log::error!("eld start: {e:?}")).ok()?;
                let codec = Arc::new(Codec(codec));
                let run = Arc::new(AtomicBool::new(true));
                let pending = Arc::new(Mutex::new(std::collections::VecDeque::<Vec<u8>>::new()));
                let (c, r, o, q) = (codec.clone(), run.clone(), out.clone(), pending.clone());
                let t = std::thread::Builder::new().name("n4air-aout".into()).spawn(move || {
                    let mut pcm: Vec<i16> = Vec::with_capacity(4096);
                    while r.load(Relaxed) {
                        // Push every queued packet the codec has room for (no drops on bursts).
                        loop {
                            let Some(pkt) = q.lock().unwrap().pop_front() else { break };
                            match c.0.dequeue_input_buffer(Duration::ZERO) {
                                Ok(DequeuedInputBufferResult::Buffer(mut ib)) => {
                                    let dst = ib.buffer_mut();
                                    let n = pkt.len().min(dst.len());
                                    for (d, s) in dst.iter_mut().zip(&pkt[..n]) { d.write(*s); }
                                    let _ = c.0.queue_input_buffer(ib, 0, n, 0, 0);
                                }
                                _ => { q.lock().unwrap().push_front(pkt); break; }
                            }
                        }
                        match c.0.dequeue_output_buffer(Duration::from_millis(2)) {
                            Ok(DequeuedOutputBufferInfoResult::Buffer(b)) => {
                                let (off, len) = (b.info().offset() as usize, b.info().size() as usize);
                                let bytes = &b.buffer()[off..off + len];
                                pcm.clear();
                                pcm.extend(bytes.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]])));
                                let _ = c.0.release_output_buffer(b, false);
                                probe_out();
                                apply_gain(&mut pcm);
                                o.lock().unwrap().write(&pcm);
                            }
                            Ok(DequeuedOutputBufferInfoResult::OutputFormatChanged) =>
                                log::info!("eld output format: {}", c.0.output_format()),
                            Ok(_) => {}
                            Err(e) => { log::warn!("eld dequeue: {e:?}"); std::thread::sleep(Duration::from_millis(5)) }
                        }
                    }
                }).ok();
                log::info!("audio: AAC-ELD decoder started");
                Kind::Eld { codec, run, out: t, pending }
            }
            2 => {
                let info = alac::StreamInfo::from_cookie(&ALAC_COOKIE)
                    .map_err(|e| log::error!("alac cookie: {e:?}")).ok()?;
                let buf = vec![0i16; info.max_samples_per_packet() as usize];
                log::info!("audio: ALAC decoder started");
                Kind::Alac { dec: alac::Decoder::new(info), buf }
            }
            _ => { log::warn!("audio: unsupported ct={ct}"); return None; }
        };
        Some(Audio { ct, kind, out })
    }

    fn feed(&mut self, data: &[u8]) {
        match &mut self.kind {
            Kind::Eld { pending, .. } => {
                let mut q = pending.lock().unwrap();
                if q.len() > 64 { q.pop_front(); PROBE.lock().unwrap().in_drops += 1; } // ~0.7 s safety cap
                q.push_back(data.to_vec());
            }
            Kind::Alac { dec, buf } => match dec.decode_packet(data, buf) {
                Ok(pcm) => {
                    let n = pcm.len();
                    probe_out();
                    apply_gain(&mut buf[..n]);
                    self.out.lock().unwrap().write(&buf[..n]);
                }
                Err(e) => log::warn!("alac decode: {e:?}"),
            },
        }
    }

    fn flush(&mut self) {
        if let Kind::Eld { codec, pending, .. } = &self.kind { pending.lock().unwrap().clear(); let _ = codec.0.flush(); }
        self.out.lock().unwrap().flush();
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        if let Kind::Eld { codec, run, out, .. } = &mut self.kind {
            run.store(false, Relaxed);
            if let Some(t) = out.take() { let _ = t.join(); }
            let _ = codec.0.stop();
        }
        let _ = self.out.lock().unwrap().stream.request_stop();
        log::info!("audio stopped (ct={})", self.ct);
    }
}

static AUDIO: Mutex<Option<Audio>> = Mutex::new(None);

/// Timing probes (reset by stats()): packets in, max gap between packets in,
/// packets dropped at decoder input, max gap between decoder outputs.
pub struct Probe { pub pkts: u64, pub max_in_gap_us: u64, pub in_drops: u64, pub max_out_gap_us: u64,
                   last_in: Option<std::time::Instant>, last_out: Option<std::time::Instant> }
pub static PROBE: Mutex<Probe> = Mutex::new(Probe { pkts: 0, max_in_gap_us: 0, in_drops: 0, max_out_gap_us: 0,
                                                    last_in: None, last_out: None });
fn probe_out() {
    let mut p = PROBE.lock().unwrap();
    let now = std::time::Instant::now();
    if let Some(l) = p.last_out { p.max_out_gap_us = p.max_out_gap_us.max((now - l).as_micros() as u64) }
    p.last_out = Some(now);
}
extern "C" { static n4_audio_holes_skipped: std::ffi::c_ulong; }
/// Lost audio packets skipped by the patched raop_buffer (instead of stalling for resend).
pub fn holes_skipped() -> u64 { unsafe { std::ptr::read_volatile(std::ptr::addr_of!(n4_audio_holes_skipped)) as u64 } }

pub fn take_probe() -> (u64, u64, u64, u64) {
    let mut p = PROBE.lock().unwrap();
    let r = (p.pkts, p.max_in_gap_us / 1000, p.in_drops, p.max_out_gap_us / 1000);
    p.pkts = 0; p.max_in_gap_us = 0; p.in_drops = 0; p.max_out_gap_us = 0;
    r
}

/// Called from UxPlay's audio thread for every decrypted packet.
pub fn packet(data: &[u8], ct: u8) {
    {
        let mut p = PROBE.lock().unwrap();
        let now = std::time::Instant::now();
        if let Some(l) = p.last_in { p.max_in_gap_us = p.max_in_gap_us.max((now - l).as_micros() as u64) }
        p.last_in = Some(now);
        p.pkts += 1;
    }
    let mut slot = AUDIO.lock().unwrap();
    if slot.as_ref().map(|a| a.ct) != Some(ct) {
        *slot = None;
        *slot = Audio::new(ct);
    }
    if let Some(a) = slot.as_mut() { a.feed(data) }
}

/// (ring fill ms, underruns, trims) for the status log.
pub fn stats() -> Option<(usize, u64, u64)> {
    AUDIO.lock().unwrap().as_ref().map(|a| a.out.lock().unwrap().stats())
}

pub fn flush() { if let Some(a) = AUDIO.lock().unwrap().as_mut() { a.flush() } }
pub fn stop() { *AUDIO.lock().unwrap() = None; }
