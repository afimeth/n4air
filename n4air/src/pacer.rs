//! Adaptive video pacing on the sender's clock. Pure logic, no Android types.
//! Host tests: `rustc --edition 2021 --test n4air/src/pacer.rs -o /tmp/pacer && /tmp/pacer`
//!
//! A Mac or iPhone on Wi-Fi can stop sending for ~100 ms at a regular beat (its radio visits
//! the AWDL/AirDrop channel) and then deliver the held frames in one burst. Rendering on
//! arrival freezes the picture, then lets several frames compete for one display refresh.
//! Each frame carries its capture time, so the original spacing can be restored by delaying
//! every frame just enough to cover the holes seen lately. On a clean link the delay is 0.

const MS: i64 = 1_000_000;
/// Upper bound on the added latency.
pub const MAX_DELAY_NS: i64 = 130 * MS;
/// Lateness below this is ordinary network/encoder noise and is not worth any latency.
const IGNORE_NS: i64 = 20 * MS;
const MARGIN_NS: i64 = 6 * MS;
/// Clock base and worst lateness are remembered for one to two windows.
const WINDOW_NS: i64 = 5_000 * MS;
/// A larger jump than this means a new timeline (sender restarted its clock).
const JUMP_NS: i64 = 1_000 * MS;
/// The delay shrinks at most this much per frame, so easing off is invisible.
const SHRINK_NS: i64 = MS / 2;

#[derive(Default)]
pub struct Pacer {
    started: bool,
    /// smallest (arrival - capture) in the previous and current window = the un-delayed path
    base: [i64; 2],
    /// largest lateness over that base in the previous and current window
    late: [i64; 2],
    window_start: i64,
    delay: i64,
    last_due: i64,
}

impl Pacer {
    pub fn delay_ns(&self) -> i64 { self.delay }

    /// `capture`: sender timestamp, `arrival`: local monotonic time, both in ns.
    /// Returns the local time at which the frame should go to the decoder (>= arrival).
    pub fn due(&mut self, capture: i64, arrival: i64) -> i64 {
        let off = arrival - capture;
        if !self.started || (off - self.base[0].min(self.base[1])).abs() > JUMP_NS {
            // Frames already held from the old timeline still go first.
            let last_due = if self.started { self.last_due.max(arrival) } else { arrival };
            *self = Pacer { started: true, base: [off; 2], window_start: arrival, last_due,
                            ..Default::default() };
            return last_due;
        }
        if arrival - self.window_start > WINDOW_NS {
            self.base = [self.base[1], off];
            self.late = [self.late[1], 0];
            self.window_start = arrival;
        }
        self.base[1] = self.base[1].min(off);
        let base = self.base[0].min(self.base[1]);
        self.late[1] = self.late[1].max(off - base);
        let worst = self.late[0].max(self.late[1]);
        let want = if worst < IGNORE_NS { 0 } else { (worst + MARGIN_NS).min(MAX_DELAY_NS) };
        self.delay = if want >= self.delay { want } else { want.max(self.delay - SHRINK_NS) };
        // Never early, never out of order; a frame later than the delay covers goes out at once.
        self.last_due = (capture + base + self.delay).max(arrival).max(self.last_due);
        self.last_due
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const EPOCH: i64 = 1_800_000_000_000 * MS; // sender clock is unrelated to ours

    /// Frames captured at `fps`; the link is shut for `hole` ms every 524.288 ms.
    fn arrivals(fps: i64, hole: i64, secs: i64) -> Vec<(i64, i64)> {
        let period = 524_288_000;
        (0..secs * fps).map(|i| {
            let t = i * 1_000 * MS / fps;
            let noise = (i * 7919 % 5) * MS / 2;
            let sent = t + 5 * MS + noise;
            let phase = sent % period;
            let arr = if phase < hole * MS { sent - phase + hole * MS + (i % 8) * MS / 4 } else { sent };
            (EPOCH + t, arr)
        }).collect()
    }

    /// (frames that never reach the screen, longest freeze in refreshes) at 60 Hz, latest wins.
    fn display(due: &[i64]) -> (usize, i64) {
        let v: Vec<i64> = due.iter().map(|t| t * 60 / (1_000 * MS)).collect();
        let lost = v.windows(2).filter(|w| w[0] == w[1]).count();
        (lost, v.windows(2).map(|w| w[1] - w[0]).max().unwrap())
    }

    #[test]
    fn restores_spacing_across_periodic_holes() {
        for fps in [30, 60] {
            let f = arrivals(fps, 105, 30);
            let raw: Vec<i64> = f.iter().map(|x| x.1).collect();
            let mut p = Pacer::default();
            let due: Vec<i64> = f.iter().map(|x| p.due(x.0, x.1)).collect();
            let skip = 2 * fps as usize; // first holes are how the delay is learned
            let (raw, paced) = (display(&raw[skip..]), display(&due[skip..]));
            println!("{fps} fps: on arrival lost/freeze {raw:?}, paced {paced:?}, delay {} ms", p.delay_ns() / MS);
            assert!(raw.0 > 20 && raw.1 >= 6);
            // a frame sitting exactly on a refresh edge may still double up while the delay settles
            assert!(paced.0 <= 1);
            assert!(paced.1 <= 60 / fps + 1);
            assert!(p.delay_ns() <= MAX_DELAY_NS);
        }
    }

    #[test]
    fn clean_link_adds_no_latency() {
        let mut p = Pacer::default();
        for (c, a) in arrivals(60, 0, 20) { assert_eq!(p.due(c, a), a); }
        assert_eq!(p.delay_ns(), 0);
    }

    #[test]
    fn delay_eases_off_after_the_link_recovers() {
        let mut p = Pacer::default();
        for (c, a) in arrivals(60, 105, 10) { p.due(c, a); }
        assert!(p.delay_ns() > 90 * MS);
        for (c, a) in arrivals(60, 0, 20) { p.due(c + 10_000 * MS, a + 10_000 * MS); }
        assert_eq!(p.delay_ns(), 0);
    }

    #[test]
    fn never_early_never_reordered_never_unbounded() {
        let mut p = Pacer::default();
        let mut last = 0;
        for (i, (c, a)) in arrivals(60, 400, 20).into_iter().enumerate() {
            // sender clock restarts half way
            let c = if i > 600 { c - EPOCH } else { c };
            let d = p.due(c, a);
            assert!(d >= a && d >= last && d - a <= MAX_DELAY_NS);
            last = d;
        }
    }

    #[test]
    fn clock_drift_does_not_accumulate() {
        let mut p = Pacer::default();
        // sender 200 ppm slow for 10 minutes = 120 ms of drift
        for i in 0..36_000i64 {
            let t = i * 1_000 * MS / 60;
            p.due(EPOCH + t, t + t / 5_000);
        }
        assert_eq!(p.delay_ns(), 0);
    }
}
