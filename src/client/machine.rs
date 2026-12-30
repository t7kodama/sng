//! How busy this machine is.

use std::time::{Duration, Instant};
use sysinfo::System;

const EVERY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Machine {
    system: System,
    at: Option<Instant>,
    load: f32,
}

impl Machine {
    /// Load of all processors together, 0 to 1, over the last seconds.
    pub fn load(&mut self, now: Instant) -> f32 {
        if self.at.is_none_or(|t| now.saturating_duration_since(t) >= EVERY) {
            self.system.refresh_cpu_usage();
            // The first reading has nothing to compare with.
            if self.at.replace(now).is_some() {
                self.load = (self.system.global_cpu_usage() / 100.0).clamp(0.0, 1.0);
            }
        }
        self.load
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_shows() {
        let mut m = Machine::default();
        let start = Instant::now();
        assert_eq!(m.load(start), 0.0);
        let threads: Vec<_> = (0..std::thread::available_parallelism().map_or(2, |n| n.get()))
            .map(|_| std::thread::spawn(move || while start.elapsed() < Duration::from_millis(700) {}))
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
        assert_eq!(m.load(start + Duration::from_secs(1)), 0.0, "not before its time");
        let load = m.load(start + Duration::from_secs(3));
        assert!(load > 0.5 && load <= 1.0, "{load}");
    }
}
