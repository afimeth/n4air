//! Audio path: AAC-ELD (mirroring, ct=8) and AAC-LC (ct=4) via AMediaCodec, ALAC (ct=2)
//! via the pure-Rust `alac` crate, and raw L16 PCM (ct=1); all play through AAudio in
//! low-latency mode with an adaptive, click-free jitter ring resampled to 48 kHz.
use ndk::audio::{AudioDirection, AudioFormat, AudioPerformanceMode, AudioSharingMode, AudioStream,
                 AudioStreamBuilder, AudioUsage, AudioContentType};
use ndk::media::media_codec::{DequeuedInputBufferResult, DequeuedOutputBufferInfoResult,
                              MediaCodec, MediaCodecDirection, MediaFormat};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const RATE: i32 = 44100;
const CHANNELS: i32 = 2;
/// AudioSpecificConfig for AAC-ELD 44.1 kHz stereo, 480 samples/frame (same as UxPlay).
const ELD_ASC: [u8; 4] = [0xf8, 0xe8, 0x50, 0x00];
/// AudioSpecificConfig for AAC-LC 44.1 kHz stereo (objectType=2, freqIdx=4, ch=2).
const LC_ASC: [u8; 2] = [0x12, 0x10];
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
/// AudioFlinger keeps its FAST path) into an adaptive jitter ring drained by AAudio.
/// The target starts low (120 ms) and automatically expands up to 260 ms when Wi-Fi
/// bursts >160 ms are seen, avoiding the underrun-then-trim thrash loop.
const OUT_RATE: usize = 48000;
const MIN_TARGET_MS: usize = 120;
const MAX_TARGET_MS: usize = 260;
const FADE_FRAMES: usize = 64; // ~1.33 ms click-free ramp

#[inline]
fn ms_to_frames(ms: usize) -> usize { OUT_RATE * ms / 1000 }

struct Ring {
    buf: std::collections::VecDeque<i16>, // interleaved stereo @48 kHz
    playing: bool,
    fade_in: usize,       // remaining frames of fade-in ramp
    last_out: [i16; 2],   // last rendered stereo frame (for smooth underrun fade-out)
    target_ms: usize,     // adaptive prebuffer target (120..260 ms)
    underruns: u64,
    trims: u64,
    last_adapt: Instant,
}

impl Ring {
    #[inline]
    fn ceiling_frames(&self) -> usize {
        ms_to_frames((self.target_ms * 2 + 120).max(420))
    }

    /// Adapt target upward quickly on real Wi-Fi jitter bursts; decay slowly when calm.
    fn note_gap_ms(&mut self, gap_ms: u64) {
        if gap_ms >= 140 {
            let want = ((gap_ms as usize) + 30).clamp(MIN_TARGET_MS, MAX_TARGET_MS);
            if want > self.target_ms {
                self.target_ms = want;
                self.last_adapt = Instant::now();
            }
        } else if self.target_ms > MIN_TARGET_MS && self.last_adapt.elapsed() >= Duration::from_secs(12) {
            self.target_ms = (self.target_ms.saturating_sub(10)).max(MIN_TARGET_MS);
            self.last_adapt = Instant::now();
        }
    }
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
            buf: std::collections::VecDeque::with_capacity(ms_to_frames(640) * 2),
            playing: false,
            fade_in: 0,
            last_out: [0, 0],
            target_ms: MIN_TARGET_MS,
            underruns: 0,
            trims: 0,
            last_adapt: Instant::now(),
        }));
        let r = ring.clone();
        let cb: ndk::audio::AudioStreamDataCallback = Box::new(move |_s, data, frames| {
            let nframes = frames as usize;
            let out = unsafe { std::slice::from_raw_parts_mut(data as *mut i16, nframes * 2) };
            // Never block the real-time AAudio thread on a contested mutex.
            let Ok(mut g) = r.try_lock() else {
                out.fill(0);
                return ndk::audio::AudioCallbackResult::Continue;
            };
            let have = g.buf.len() / 2;
            let target = ms_to_frames(g.target_ms);
            if !g.playing && have >= target {
                g.playing = true;
                g.fade_in = FADE_FRAMES;
            }
            if g.playing && have >= nframes {
                for i in 0..nframes {
                    let l = g.buf.pop_front().unwrap_or(0);
                    let rr = g.buf.pop_front().unwrap_or(0);
                    if g.fade_in > 0 {
                        let k = (FADE_FRAMES - g.fade_in + 1) as f32 / FADE_FRAMES as f32;
                        out[i * 2] = (l as f32 * k) as i16;
                        out[i * 2 + 1] = (rr as f32 * k) as i16;
                        g.fade_in -= 1;
                    } else {
                        out[i * 2] = l;
                        out[i * 2 + 1] = rr;
                    }
                }
                if nframes > 0 {
                    g.last_out = [out[(nframes - 1) * 2], out[(nframes - 1) * 2 + 1]];
                }
            } else {
                if g.playing {
                    g.underruns += 1;
                    g.playing = false;
                    // Expand target gently on underrun so the next Wi-Fi nap is absorbed.
                    g.target_ms = (g.target_ms + 30).min(MAX_TARGET_MS);
                    g.last_adapt = Instant::now();
                    // Smooth fade-out from last_out to 0 (no pop).
                    let ramp = FADE_FRAMES.min(nframes);
                    let [ll, rr] = g.last_out;
                    for i in 0..ramp {
                        let k = 1.0 - (i + 1) as f32 / ramp as f32;
                        out[i * 2] = (ll as f32 * k) as i16;
                        out[i * 2 + 1] = (rr as f32 * k) as i16;
                    }
                    out[ramp * 2..].fill(0);
                    g.last_out = [0, 0];
                } else {
                    out.fill(0);
                }
            }
            ndk::audio::AudioCallbackResult::Continue
        });
        let s = AudioStreamBuilder::new().ok()?
            .direction(AudioDirection::Output)
            .format(AudioFormat::PCM_I16)
            .channel_count(CHANNELS)
            .sample_rate(OUT_RATE as i32)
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

    fn note_gap_ms(&self, gap_ms: u64) {
        if let Ok(mut g) = self.ring.lock() { g.note_gap_ms(gap_ms); }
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
        let ceiling = g.ceiling_frames();
        if g.buf.len() / 2 > ceiling {
            // Trim gently to target + 40 ms with a short crossfade so no click is heard.
            let keep = ms_to_frames(g.target_ms + 40) * 2;
            let excess = g.buf.len().saturating_sub(keep);
            if excess >= FADE_FRAMES * 2 && g.buf.len() > excess + FADE_FRAMES * 2 {
                let mut old = [0i16; FADE_FRAMES * 2];
                for x in &mut old { *x = g.buf.pop_front().unwrap_or(0); }
                g.buf.drain(..excess - FADE_FRAMES * 2);
                for i in 0..FADE_FRAMES {
                    let k = (i + 1) as f32 / FADE_FRAMES as f32;
                    let idx = i * 2;
                    g.buf[idx] = (old[idx] as f32 * (1.0 - k) + g.buf[idx] as f32 * k) as i16;
                    g.buf[idx + 1] = (old[idx + 1] as f32 * (1.0 - k) + g.buf[idx + 1] as f32 * k) as i16;
                }
            } else {
                g.buf.drain(..excess);
            }
            g.trims += 1;
        }
    }

    fn flush(&mut self) {
        self.rs_pos = 0.0;
        self.rs_last = [0, 0];
        let mut g = self.ring.lock().unwrap();
        g.buf.clear();
        g.playing = false;
        g.fade_in = 0;
        g.last_out = [0, 0];
    }

    pub fn stats(&self) -> (usize, usize, u64, u64) {
        let g = self.ring.lock().unwrap();
        (g.buf.len() / 2 * 1000 / OUT_RATE, g.target_ms, g.underruns, g.trims)
    }
}

struct Codec(MediaCodec);
unsafe impl Send for Codec {}
unsafe impl Sync for Codec {}

enum Kind {
    Aac { codec: Arc<Codec>, run: Arc<AtomicBool>, out: Option<std::thread::JoinHandle<()>>,
          pending: Arc<Mutex<std::collections::VecDeque<Vec<u8>>>> },
    Alac { dec: alac::Decoder, buf: Vec<i16> },
    Pcm { buf: Vec<i16> },
}

pub struct Audio { ct: u8, kind: Kind, out: Arc<Mutex<Out>> }

impl Audio {
    fn open_aac(out: Arc<Mutex<Out>>, profile: i32, asc: &[u8], label: &str) -> Option<Kind> {
        let codec = MediaCodec::from_decoder_type("audio/mp4a-latm")?;
        let mut f = MediaFormat::new();
        f.set_str("mime", "audio/mp4a-latm");
        f.set_i32("sample-rate", RATE);
        f.set_i32("channel-count", CHANNELS);
        f.set_i32("aac-profile", profile);
        f.set_i32("is-adts", 0);
        f.set_buffer("csd-0", asc);
        codec.configure(&f, None, MediaCodecDirection::Decoder)
            .map_err(|e| log::error!("{label} configure: {e:?}")).ok()?;
        codec.start().map_err(|e| log::error!("{label} start: {e:?}")).ok()?;
        let codec = Arc::new(Codec(codec));
        let run = Arc::new(AtomicBool::new(true));
        let pending = Arc::new(Mutex::new(std::collections::VecDeque::<Vec<u8>>::new()));
        let (c, r, o, q) = (codec.clone(), run.clone(), out, pending.clone());
        let t = std::thread::Builder::new().name("n4air-aout".into()).spawn(move || {
            let mut pcm: Vec<i16> = Vec::with_capacity(4096);
            while r.load(Relaxed) {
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
                        log::info!("aac output format: {}", c.0.output_format()),
                    Ok(_) => {}
                    Err(e) => { log::warn!("aac dequeue: {e:?}"); std::thread::sleep(Duration::from_millis(5)) }
                }
            }
        }).ok();
        log::info!("audio: {label} decoder started");
        Some(Kind::Aac { codec, run, out: t, pending })
    }

    fn new(ct: u8) -> Option<Audio> {
        let out = Arc::new(Mutex::new(Out::open()?));
        let kind = match ct {
            8 => Self::open_aac(out.clone(), 39, &ELD_ASC, "AAC-ELD")?,
            4 => Self::open_aac(out.clone(), 2, &LC_ASC, "AAC-LC")?,
            2 => {
                let info = alac::StreamInfo::from_cookie(&ALAC_COOKIE)
                    .map_err(|e| log::error!("alac cookie: {e:?}")).ok()?;
                let buf = vec![0i16; info.max_samples_per_packet() as usize];
                log::info!("audio: ALAC decoder started");
                Kind::Alac { dec: alac::Decoder::new(info), buf }
            }
            1 => {
                log::info!("audio: L16 PCM decoder started");
                Kind::Pcm { buf: Vec::with_capacity(2048) }
            }
            _ => { log::warn!("audio: unsupported ct={ct}"); return None; }
        };
        Some(Audio { ct, kind, out })
    }

    fn feed(&mut self, data: &[u8]) {
        match &mut self.kind {
            Kind::Aac { pending, .. } => {
                let mut q = pending.lock().unwrap();
                if q.len() > 96 { q.pop_front(); PROBE.lock().unwrap().in_drops += 1; }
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
            Kind::Pcm { buf } => {
                buf.clear();
                buf.extend(data.chunks_exact(2).map(|p| i16::from_be_bytes([p[0], p[1]])));
                probe_out();
                apply_gain(buf);
                self.out.lock().unwrap().write(buf);
            }
        }
    }

    fn flush(&mut self) {
        if let Kind::Aac { codec, pending, .. } = &self.kind {
            pending.lock().unwrap().clear();
            let _ = codec.0.flush();
        }
        self.out.lock().unwrap().flush();
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        if let Kind::Aac { codec, run, out, .. } = &mut self.kind {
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
                   last_in: Option<Instant>, last_out: Option<Instant> }
pub static PROBE: Mutex<Probe> = Mutex::new(Probe { pkts: 0, max_in_gap_us: 0, in_drops: 0, max_out_gap_us: 0,
                                                    last_in: None, last_out: None });
fn probe_out() {
    let mut p = PROBE.lock().unwrap();
    let now = Instant::now();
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
    let gap_ms = {
        let mut p = PROBE.lock().unwrap();
        let now = Instant::now();
        let g = p.last_in.map(|l| (now - l).as_micros() as u64).unwrap_or(0);
        p.max_in_gap_us = p.max_in_gap_us.max(g);
        p.last_in = Some(now);
        p.pkts += 1;
        g / 1000
    };
    let mut slot = AUDIO.lock().unwrap();
    if slot.as_ref().map(|a| a.ct) != Some(ct) {
        *slot = None;
        *slot = Audio::new(ct);
    }
    if let Some(a) = slot.as_mut() {
        a.out.lock().unwrap().note_gap_ms(gap_ms);
        a.feed(data);
    }
}

/// (ring fill ms, adaptive target ms, underruns, trims) for the status log.
pub fn stats() -> Option<(usize, usize, u64, u64)> {
    AUDIO.lock().unwrap().as_ref().map(|a| a.out.lock().unwrap().stats())
}

pub fn flush() { if let Some(a) = AUDIO.lock().unwrap().as_mut() { a.flush() } }
pub fn stop() {
    *AUDIO.lock().unwrap() = None;
    let mut p = PROBE.lock().unwrap();
    p.last_in = None;
    p.last_out = None;
}
