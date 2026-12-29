//! Turning noisy observations into the one state a human sees.

use crate::proto::Status;
use std::time::{Duration, Instant};

/// Agents redraw in bursts; only a pause this long means they stopped.
const SETTLE: Duration = Duration::from_millis(700);
/// Dialogs flash by when permissions are granted automatically.
const BLOCK_SETTLE: Duration = Duration::from_millis(150);

pub struct Tracker {
    status: Status,
    since: Instant,
    candidate: Option<(Status, Instant)>,
}

impl Tracker {
    pub fn new(status: Status, now: Instant) -> Tracker {
        Tracker { status, since: now, candidate: None }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn since(&self) -> Instant {
        self.since
    }

    /// Takes in what the screen shows. `watched`: a human is looking at the pane.
    /// Returns true if the state changed.
    pub fn observe(&mut self, seen: Option<Status>, watched: bool, now: Instant) -> bool {
        let Some(seen) = seen else { return false };
        // Done is Idle that nobody has looked at yet.
        if seen == self.status || (seen == Status::Idle && self.status == Status::Done) {
            self.candidate = None;
            return false;
        }
        let wait = match (self.status, seen) {
            (Status::Working | Status::Blocked, Status::Idle) => SETTLE,
            (_, Status::Blocked) => BLOCK_SETTLE,
            _ => Duration::ZERO,
        };
        let first = match self.candidate {
            Some((s, t)) if s == seen => t,
            _ => {
                self.candidate = Some((seen, now));
                now
            }
        };
        if now.duration_since(first) < wait {
            return false;
        }
        let finished = seen == Status::Idle && self.status == Status::Working && !watched;
        self.set(if finished { Status::Done } else { seen }, now);
        true
    }

    /// Jumps to a state without waiting for it to settle.
    pub fn set(&mut self, status: Status, now: Instant) {
        if status != self.status {
            self.status = status;
            self.since = now;
        }
        self.candidate = None;
    }

    /// The human looked. Returns true if that changed the state.
    pub fn seen(&mut self, now: Instant) -> bool {
        let done = self.status == Status::Done;
        if done {
            self.set(Status::Idle, now);
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Status::*;
    use std::time::{Duration, Instant};

    struct Clock(Tracker, Instant);
    impl Clock {
        fn new() -> Clock {
            let t = Instant::now();
            Clock(Tracker::new(Idle, t), t)
        }
        fn see(&mut self, s: crate::proto::Status, ms: u64, watched: bool) -> crate::proto::Status {
            self.1 += Duration::from_millis(ms);
            self.0.observe(Some(s), watched, self.1);
            self.0.status()
        }
    }

    #[test]
    fn work_shows_at_once_and_ends_as_done() {
        let mut c = Clock::new();
        assert_eq!(c.see(Working, 10, false), Working);
        assert_eq!(c.see(Idle, 100, false), Working, "a gap between two spinner frames is not the end");
        assert_eq!(c.see(Working, 100, false), Working);
        assert_eq!(c.see(Idle, 100, false), Working);
        assert_eq!(c.see(Idle, 1000, false), Done);
        assert_eq!(c.see(Idle, 1000, false), Done, "stays until someone looks");
        c.0.seen(c.1);
        assert_eq!(c.see(Idle, 10, false), Idle);
    }

    #[test]
    fn watched_agents_go_straight_to_idle() {
        let mut c = Clock::new();
        c.see(Working, 10, true);
        c.see(Idle, 10, true);
        assert_eq!(c.see(Idle, 1000, true), Idle);
    }

    #[test]
    fn blocked_wins_quickly_and_clears_when_answered() {
        let mut c = Clock::new();
        c.see(Working, 10, false);
        c.see(Blocked, 10, false);
        assert_eq!(c.see(Blocked, 300, false), Blocked);
        assert_eq!(c.see(Working, 10, false), Working);
    }

    #[test]
    fn no_verdict_keeps_the_last_state() {
        let mut c = Clock::new();
        c.see(Working, 10, false);
        c.1 += Duration::from_secs(60);
        c.0.observe(None, false, c.1);
        assert_eq!(c.0.status(), Working);
    }

    #[test]
    fn since_restarts_only_on_change() {
        let mut c = Clock::new();
        c.see(Working, 10, false);
        let t = c.0.since();
        c.see(Working, 500, false);
        assert_eq!(c.0.since(), t);
    }
}
