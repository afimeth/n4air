//! FFI to glue/n4glue.c (which wraps UxPlay's raop/dnssd).
use std::ffi::{c_char, c_int, c_void, CStr, CString};

#[repr(C)]
pub struct N4Callbacks {
    pub ctx: *mut c_void,
    pub video: extern "C" fn(*mut c_void, *const u8, c_int, c_int, bool, u64),
    pub audio: extern "C" fn(*mut c_void, *const u8, c_int, u8, u64),
    pub video_size: extern "C" fn(*mut c_void, c_int, c_int, c_int),
    pub conn: extern "C" fn(*mut c_void, c_int),
    pub log: extern "C" fn(*mut c_void, c_int, *const c_char),
    pub volume: extern "C" fn(*mut c_void, f32),
}

extern "C" {
    fn n4_start(name: *const c_char, hw: *const u8, keyfile: *const c_char, w: c_int, h: c_int,
                fps: c_int, cbs: *const N4Callbacks, port: *mut u16) -> c_int;
}

/// Plain-Rust event handler; the C side calls it from UxPlay's network threads.
pub trait Sink: Sync + 'static {
    fn video(&self, data: &[u8], nal_count: i32, is_h265: bool, ntp_local: u64);
    fn audio(&self, _data: &[u8], _ct: u8, _ntp_local: u64) {}
    fn video_size(&self, _codec: i32, _w: i32, _h: i32) {}
    fn conn(&self, _event: i32) {}
    fn volume(&self, _db: f32) {}
}

static mut SINK: Option<&'static dyn Sink> = None;
fn sink() -> Option<&'static dyn Sink> { unsafe { *std::ptr::addr_of!(SINK) } }

extern "C" fn on_video(_: *mut c_void, d: *const u8, len: c_int, n: c_int, h265: bool, t: u64) {
    if let (Some(s), true) = (sink(), len > 0 && !d.is_null()) {
        s.video(unsafe { std::slice::from_raw_parts(d, len as usize) }, n, h265, t);
    }
}
extern "C" fn on_audio(_: *mut c_void, d: *const u8, len: c_int, ct: u8, t: u64) {
    if let (Some(s), true) = (sink(), len > 0 && !d.is_null()) {
        s.audio(unsafe { std::slice::from_raw_parts(d, len as usize) }, ct, t);
    }
}
extern "C" fn on_size(_: *mut c_void, codec: c_int, w: c_int, h: c_int) {
    log::info!("video size: codec={codec} {w}x{h}");
    if let Some(s) = sink() { s.video_size(codec, w, h) }
}
extern "C" fn on_conn(_: *mut c_void, ev: c_int) {
    let name = match ev { 1 => "connect", 2 => "disconnect", 3 => "reset", 4 => "video flush", 5 => "audio flush", _ => "?" };
    log::info!("conn: {name}");
    if let Some(s) = sink() { s.conn(ev) }
}
extern "C" fn on_volume(_: *mut c_void, db: f32) {
    if let Some(s) = sink() { s.volume(db) }
}
extern "C" fn on_log(_: *mut c_void, _level: c_int, msg: *const c_char) {
    log::info!("raop: {}", unsafe { CStr::from_ptr(msg) }.to_string_lossy().trim_end());
}

/// Stable hardware id from the Wi-Fi MAC (AirPlay clients key pairing on it).
pub fn hw_addr() -> [u8; 6] {
    let s = std::fs::read_to_string("/sys/class/net/wlan0/address").unwrap_or_default();
    let v: Vec<u8> = s.trim().split(':').filter_map(|b| u8::from_str_radix(b, 16).ok()).collect();
    if v.len() == 6 { [v[0], v[1], v[2], v[3], v[4], v[5]] } else { [0x02, 0x4e, 0x34, 0x00, 0x00, 0x01] }
}

/// Receiver name shown on Apple devices: `N4AIR_NAME` env, else the device model.
pub fn device_name() -> String {
    if let Ok(n) = std::env::var("N4AIR_NAME") { if !n.is_empty() { return n } }
    let model = std::process::Command::new("getprop").arg("ro.product.model").output().ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    if model.is_empty() { "n4air".into() } else { model }
}

/// Start advertising + serving. Call once per process.
pub fn start(name: &str, state_dir: &str, sink_impl: &'static dyn Sink) -> Result<u16, i32> {
    unsafe { SINK = Some(sink_impl) };
    // Android: 224.0.0.251 routes via a VPN tun interface and gethostname() is "localhost".
    if std::env::var_os("N4_MDNS_IFACE").is_none() { std::env::set_var("N4_MDNS_IFACE", "wlan0") }
    if std::env::var_os("N4_MDNS_HOST").is_none() {
        let host: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        std::env::set_var("N4_MDNS_HOST", host.trim_matches('-'))
    }
    let _ = std::fs::create_dir_all(state_dir);
    let cname = CString::new(name).unwrap();
    let key = CString::new(format!("{state_dir}/airplay.pem")).unwrap();
    let hw = hw_addr();
    let cbs = N4Callbacks { ctx: std::ptr::null_mut(), video: on_video, audio: on_audio,
                            video_size: on_size, conn: on_conn, log: on_log, volume: on_volume };
    let mut port = 0u16;
    let rc = unsafe { n4_start(cname.as_ptr(), hw.as_ptr(), key.as_ptr(), 1920, 1080, 60, &cbs, &mut port) };
    if rc == 0 { Ok(port) } else { Err(rc) }
}
