//! Command-line test build: protocol only, counts packets (no surface, no decoding).
use n4air::airplay;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

static PKTS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static AUDIO: AtomicU64 = AtomicU64::new(0);

struct Count;
impl airplay::Sink for Count {
    fn video(&self, d: &[u8], _: i32, _: bool, _: u64) { PKTS.fetch_add(1, Relaxed); BYTES.fetch_add(d.len() as u64, Relaxed); }
    fn audio(&self, _: &[u8], _: u8, _: u64) { AUDIO.fetch_add(1, Relaxed); }
}
static COUNT: Count = Count;

struct Stdout;
impl log::Log for Stdout {
    fn enabled(&self, _: &log::Metadata) -> bool { true }
    fn log(&self, r: &log::Record) { println!("{}", r.args()) }
    fn flush(&self) {}
}

fn main() {
    log::set_logger(&Stdout).map(|()| log::set_max_level(log::LevelFilter::Info)).ok();
    let name = std::env::args().nth(1).unwrap_or_else(airplay::device_name);
    let dir = std::env::var("N4AIR_DIR").unwrap_or_else(|_| "/data/local/tmp/n4air".into());
    match airplay::start(&name, &dir, true, &COUNT) {
        Ok(port) => println!("n4air: '{name}' advertising on port {port}"),
        Err(rc) => { eprintln!("n4_start failed: {rc}"); std::process::exit(1) }
    }
    let (mut lp, mut lb) = (0, 0);
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let (p, b) = (PKTS.load(Relaxed), BYTES.load(Relaxed));
        if p != lp {
            println!("video {:.1} pkt/s {:.2} Mbit/s | audio pkts {}", (p - lp) as f64 / 2.0, (b - lb) as f64 * 8.0 / 2e6, AUDIO.load(Relaxed));
        }
        (lp, lb) = (p, b);
    }
}
