//! FLOW: going through everyone who waits for the human, one real terminal after another.
//!
//! This is only the decision when to show whom; it never touches the screen or the
//! server, and it is told the time. The rule that matters most: a key must never end up
//! with an agent the human was not looking at.

use super::world::World;
use crate::proto::{PaneId, PaneInfo, Status};
use crate::server::detect::detect;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Without a key for this long, the human has finished answering.
pub const SILENCE: Duration = Duration::from_millis(500);
/// Nobody reads a new screen faster than this; such keys were meant for the last one.
pub const GUARD: Duration = Duration::from_millis(500);
/// A run of keys ends with a pause of this length.
const PAUSE: Duration = Duration::from_millis(250);
/// A request has to last this long before the screen changes for it.
const WAKE: Duration = Duration::from_millis(300);
/// How long hands have to be off the top screen before it may be replaced.
const CALM: Duration = Duration::from_millis(1000);
/// When everything that waits has been put off, ask again after this long.
const REMIND: Duration = Duration::from_secs(30);
/// Two reports of the same moment may differ by this much.
const JITTER: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Stay,
    Open(PaneId),
    /// Nobody waits: back to the top screen, ready for the next one.
    Rest,
}

#[derive(Default)]
pub struct Flow {
    on: bool,
    current: Option<PaneId>,
    last_key: Option<Instant>,
    /// Something was typed for the current question.
    answered: bool,
    switched: Option<Instant>,
    /// The last key that was kept from a pane it was not meant for.
    dropped: Option<Instant>,
    /// Put off: in which order, for the state since when, and at what time.
    later: HashMap<PaneId, (u64, Instant, Instant)>,
    rank: u64,
    history: Vec<PaneId>,
    /// Answers given.
    pub handled: u32,
}

/// Since when a pane has been in its state.
fn since(world: &World, pane: PaneId) -> Option<Instant> {
    let p = world.pane(pane)?;
    world.at.checked_sub(Duration::from_millis(p.since_ms))
}

/// Whether a pane that counts as working shows a question or the end of its work. The
/// server waits a little to be sure of that, but the human has seen it.
fn asks_already(world: &World, p: &PaneInfo) -> bool {
    let shows = world.screens.get(&p.id).and_then(|s| detect(&p.kind, &p.title, &s.text()));
    matches!(shows, Some(Status::Blocked | Status::Idle))
}

pub fn is_waiting(s: Status) -> bool {
    matches!(s, Status::Blocked | Status::Done)
}

impl Flow {
    pub fn on(&self) -> bool {
        self.on
    }

    /// When the screen last changed on its own or by request.
    pub fn switched(&self) -> Option<Instant> {
        self.switched.filter(|_| self.on)
    }

    pub fn current(&self) -> Option<PaneId> {
        self.current
    }

    /// The delay a pane was given, unless it has moved on since.
    fn put_off(&self, world: &World, pane: PaneId) -> Option<(u64, Instant)> {
        let (rank, state, at) = self.later.get(&pane)?;
        let same = since(world, pane).is_some_and(|s| s.saturating_duration_since(*state) < JITTER);
        same.then_some((*rank, *at))
    }

    /// Everyone who waits for the human, most urgent first: work that has stalled before
    /// work that has ended, long waits before short ones, and last what was put off.
    pub fn queue(&self, world: &World) -> Vec<PaneId> {
        let mut v: Vec<_> = world
            .state
            .panes
            .iter()
            .filter(|p| is_waiting(p.status))
            .map(|p| ((self.put_off(world, p.id).map_or(0, |l| l.0), p.status != Status::Blocked, std::cmp::Reverse(p.since_ms), p.id), p.id))
            .collect();
        v.sort();
        v.into_iter().map(|x| x.1).collect()
    }

    pub fn start(&mut self, now: Instant, world: &World) -> Step {
        *self = Flow { on: true, rank: 1, ..Flow::default() };
        self.go_on(now, world)
    }

    /// Takes a pane that is already open as the current one.
    pub fn start_with(&mut self, pane: PaneId) {
        *self = Flow { on: true, rank: 1, current: Some(pane), ..Flow::default() };
    }

    pub fn stop(&mut self) {
        *self = Flow::default();
    }

    /// Notes a key and says whether it may be delivered.
    pub fn key(&mut self, now: Instant) -> bool {
        if !self.on {
            return true;
        }
        // Who begins to type right after a switch still has the last screen in mind, and
        // that is true for all they type until they pause.
        let early = self.switched.is_some_and(|t| now.duration_since(t) < GUARD);
        let same_run = self.dropped.is_some_and(|t| now.duration_since(t) < PAUSE);
        if self.current.is_some() && (early || same_run) {
            self.dropped = Some(now);
            return false;
        }
        self.last_key = Some(now);
        self.answered = true;
        true
    }

    /// Looks whether it is time to change the screen. `busy`: the human is in a dialog.
    pub fn tick(&mut self, now: Instant, world: &World, busy: bool) -> Step {
        if !self.on || busy {
            return Step::Stay;
        }
        let silent = |d: Duration| self.last_key.is_none_or(|t| now.duration_since(t) >= d);
        let Some(current) = self.current else {
            let ready = |p: &PaneId| match self.put_off(world, *p) {
                Some((_, at)) => now.duration_since(at) >= REMIND,
                None => since(world, *p).is_some_and(|s| now.saturating_duration_since(s) >= WAKE),
            };
            let next = self.queue(world).into_iter().find(ready).filter(|_| silent(CALM));
            return next.map_or(Step::Stay, |p| self.open(p, now));
        };
        let Some(p) = world.pane(current) else { return self.go_on(now, world) };
        if is_waiting(p.status) {
            // A question that is newer than the last key has not been answered.
            let fresh = since(world, current).zip(self.last_key).is_some_and(|(s, k)| s > k);
            self.answered &= !fresh;
        }
        if self.answered && p.status == Status::Working && silent(SILENCE) && !asks_already(world, p) {
            self.handled += 1;
            return self.go_on(now, world);
        }
        Step::Stay
    }

    /// On to the next one by request. Returns the pane that is dealt with by this, if any.
    pub fn next(&mut self, now: Instant, world: &World) -> (Step, Option<PaneId>) {
        let settled = self.current.filter(|c| world.pane(*c).is_some_and(|p| p.status == Status::Done));
        if settled.is_none() {
            self.delay(now, world);
        }
        (self.go_on(now, world), settled)
    }

    /// On to the next one; this one stays in line, at the end.
    pub fn later(&mut self, now: Instant, world: &World) -> Step {
        self.delay(now, world);
        self.go_on(now, world)
    }

    fn delay(&mut self, now: Instant, world: &World) {
        if let Some((c, s)) = self.current.and_then(|c| Some((c, since(world, c)?))) {
            if world.pane(c).is_some_and(|p| is_waiting(p.status)) {
                self.rank += 1;
                self.later.insert(c, (self.rank, s, now));
            }
        }
    }

    pub fn back(&mut self, now: Instant, world: &World) -> Step {
        while let Some(p) = self.history.pop() {
            if world.pane(p).is_some() && Some(p) != self.current {
                return self.open(p, now);
            }
        }
        Step::Stay
    }

    /// The human went to a pane by themselves.
    pub fn moved_to(&mut self, pane: PaneId) {
        if self.on && self.current != Some(pane) {
            self.history.extend(self.current);
            (self.current, self.answered) = (Some(pane), false);
        }
    }

    fn go_on(&mut self, now: Instant, world: &World) -> Step {
        let next = self.queue(world).into_iter().find(|p| Some(*p) != self.current);
        self.history.extend(self.current);
        let extra = self.history.len().saturating_sub(100);
        self.history.drain(..extra);
        match next {
            Some(p) => self.open(p, now),
            None => {
                (self.current, self.answered) = (None, false);
                Step::Rest
            }
        }
    }

    fn open(&mut self, p: PaneId, now: Instant) -> Step {
        (self.current, self.answered, self.switched, self.dropped) = (Some(p), false, Some(now), None);
        Step::Open(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::world::fake_pane;
    use crate::layout::Node;
    use crate::proto::{State, TabInfo};
    use Status::*;

    struct Sim {
        flow: Flow,
        world: World,
        now: Instant,
    }

    impl Sim {
        /// Panes 1.. with a status and the seconds they have been in it.
        fn new(panes: &[(Status, u64)]) -> Sim {
            let mut world = World::default();
            let now = world.at;
            let infos: Vec<_> = panes
                .iter()
                .enumerate()
                .map(|(i, (s, secs))| {
                    let mut p = fake_pane(i as u32 + 1, 100 + i as u32, "claude:x", *s);
                    p.since_ms = secs * 1000;
                    p
                })
                .collect();
            world.state = State { tabs: infos.iter().map(|p| TabInfo { id: p.tab, root: Node::Leaf(p.id), focus: p.id, zoom: None }).collect(), panes: infos };
            Sim { flow: Flow::default(), world, now }
        }

        fn wait(&mut self, ms: u64) {
            let d = Duration::from_millis(ms);
            self.now += d;
            self.world.at += d;
            for p in &mut self.world.state.panes {
                p.since_ms += ms;
            }
        }

        fn becomes(&mut self, pane: PaneId, s: Status) {
            let p = self.world.state.panes.iter_mut().find(|p| p.id == pane).unwrap();
            (p.status, p.since_ms) = (s, 0);
        }

        fn tick(&mut self) -> Step {
            self.flow.tick(self.now, &self.world, false)
        }

        fn key(&mut self) -> bool {
            self.flow.key(self.now)
        }

        fn queue(&self) -> Vec<PaneId> {
            self.flow.queue(&self.world)
        }
    }

    #[test]
    fn stalled_work_comes_first_then_the_longest_wait() {
        let s = Sim::new(&[(Done, 90), (Working, 500), (Blocked, 10), (Done, 200), (Blocked, 60), (Idle, 900), (Shell, 5), (Exited, 5)]);
        assert_eq!(s.queue(), [5, 3, 4, 1]);
    }

    #[test]
    fn it_opens_the_first_and_goes_on_when_answered() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 20)]);
        assert_eq!(s.flow.start(s.now, &s.world), Step::Open(2));
        s.wait(2000);
        assert!(s.key());
        s.wait(100);
        assert_eq!(s.tick(), Step::Stay, "nothing has happened yet");
        s.becomes(2, Working);
        s.wait(100);
        assert_eq!(s.tick(), Step::Stay, "the human may still be typing");
        s.wait(400);
        assert_eq!(s.tick(), Step::Open(1));
        assert_eq!(s.flow.handled, 1);
    }

    #[test]
    fn it_never_moves_while_keys_keep_coming() {
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1000);
        s.key();
        s.becomes(1, Working);
        for _ in 0..30 {
            s.wait(200);
            assert_eq!(s.tick(), Step::Stay);
            assert!(s.key(), "and what is typed still arrives");
        }
        s.wait(500);
        assert_eq!(s.tick(), Step::Open(2));
    }

    #[test]
    fn it_stays_for_a_follow_up_question() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1000);
        s.key();
        s.becomes(1, Working);
        s.wait(300);
        s.becomes(1, Blocked);
        s.wait(3000);
        assert_eq!(s.tick(), Step::Stay, "the same agent asks again before we left");
        s.becomes(1, Working); // on its own, without an answer
        s.wait(3000);
        assert_eq!(s.tick(), Step::Stay, "only an answer sends us on");
    }

    #[test]
    fn looking_without_answering_stays() {
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(60_000);
        assert_eq!(s.tick(), Step::Stay);
    }

    #[test]
    fn typing_that_began_before_the_switch_is_dropped_as_a_whole() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        for _ in 0..12 {
            s.wait(100);
            assert!(!s.key(), "one run of keys, started too early to be an answer");
        }
        s.wait(260);
        assert!(s.key(), "after a pause it is a new thought");
        s.wait(50);
        assert!(s.key());
    }

    #[test]
    fn an_answer_after_the_guard_is_taken_at_once() {
        let mut s = Sim::new(&[(Blocked, 10)]);
        s.flow.start(s.now, &s.world);
        s.wait(501);
        assert!(s.key());
    }

    #[test]
    fn a_question_on_screen_counts_before_its_state_arrives() {
        // The server needs a moment to be sure; the human already reads.
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1000);
        s.key();
        s.becomes(1, Working);
        let dialog = ["────────────", " May I?", " ❯ 1. Yes", " Esc to cancel"];
        s.world.apply(&crate::client::world::fake_screen(1, 40, 10, &dialog));
        s.wait(600);
        assert_eq!(s.tick(), Step::Stay);
        s.world.apply(&crate::client::world::fake_screen(1, 40, 10, &["✻ Pondering…"]));
        assert_eq!(s.tick(), Step::Open(2));
    }

    #[test]
    fn next_settles_finished_ones_and_puts_questions_last() {
        let mut s = Sim::new(&[(Blocked, 30), (Done, 20), (Done, 10)]);
        s.flow.start(s.now, &s.world);
        assert_eq!(s.flow.next(s.now, &s.world), (Step::Open(2), None), "a question cannot be settled by leaving");
        assert_eq!(s.queue(), [2, 3, 1]);
        assert_eq!(s.flow.next(s.now, &s.world), (Step::Open(3), Some(2)), "a finished one is dealt with");
        s.becomes(2, Idle);
        assert_eq!(s.flow.next(s.now, &s.world), (Step::Open(1), Some(3)));
    }

    #[test]
    fn later_keeps_a_finished_one_in_line() {
        let mut s = Sim::new(&[(Done, 30), (Done, 20)]);
        s.flow.start(s.now, &s.world);
        assert_eq!(s.flow.later(s.now, &s.world), Step::Open(2));
        assert_eq!(s.queue(), [2, 1]);
    }

    #[test]
    fn a_new_question_is_not_held_back_by_an_old_delay() {
        let mut s = Sim::new(&[(Blocked, 30), (Blocked, 20)]);
        s.flow.start(s.now, &s.world);
        s.flow.next(s.now, &s.world);
        assert_eq!(s.queue(), [2, 1]);
        s.wait(5000);
        s.becomes(1, Working);
        s.wait(5000);
        s.becomes(1, Blocked);
        s.becomes(2, Done);
        assert_eq!(s.queue(), [1, 2]);
    }

    #[test]
    fn it_rests_when_nobody_waits_and_wakes_by_itself() {
        let mut s = Sim::new(&[(Blocked, 10), (Working, 50)]);
        s.flow.start(s.now, &s.world);
        s.wait(1000);
        s.key();
        s.becomes(1, Working);
        s.wait(600);
        assert_eq!(s.tick(), Step::Rest);
        s.wait(5000);
        assert_eq!(s.tick(), Step::Stay);
        s.becomes(2, Done);
        assert_eq!(s.tick(), Step::Stay, "not in the very same moment");
        s.wait(300);
        assert_eq!(s.tick(), Step::Open(2));
    }

    #[test]
    fn it_does_not_snatch_the_screen_from_busy_hands() {
        let mut s = Sim::new(&[(Working, 50)]);
        assert_eq!(s.flow.start(s.now, &s.world), Step::Rest);
        s.becomes(1, Done);
        s.wait(400);
        s.key(); // something on the top screen
        s.wait(500);
        assert_eq!(s.tick(), Step::Stay);
        assert_eq!(s.flow.tick(s.now + Duration::from_secs(9), &s.world, true), Step::Stay, "a dialog is open");
        s.wait(600);
        assert_eq!(s.tick(), Step::Open(1));
    }

    #[test]
    fn a_question_put_off_alone_does_not_come_back_at_once() {
        let mut s = Sim::new(&[(Blocked, 10)]);
        s.flow.start(s.now, &s.world);
        assert_eq!(s.flow.next(s.now, &s.world).0, Step::Rest);
        s.wait(5000);
        assert_eq!(s.tick(), Step::Stay);
        s.wait(30_000);
        assert_eq!(s.tick(), Step::Open(1), "but it is not forgotten");
    }

    #[test]
    fn it_moves_on_when_the_agent_is_gone() {
        let mut s = Sim::new(&[(Blocked, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1000);
        s.world.state.panes.remove(0);
        s.world.state.tabs.remove(0);
        assert_eq!(s.tick(), Step::Open(2));
        s.becomes(2, Exited);
        s.wait(1000);
        assert_eq!(s.tick(), Step::Stay, "a failure is worth reading");
    }

    #[test]
    fn back_returns_to_the_one_before() {
        let mut s = Sim::new(&[(Done, 30), (Done, 20), (Done, 10)]);
        s.flow.start(s.now, &s.world);
        s.flow.next(s.now, &s.world);
        s.flow.next(s.now, &s.world);
        assert_eq!(s.flow.back(s.now, &s.world), Step::Open(2));
        assert_eq!(s.flow.back(s.now, &s.world), Step::Open(1));
        assert_eq!(s.flow.back(s.now, &s.world), Step::Stay);
    }

    #[test]
    fn off_means_off() {
        let mut s = Sim::new(&[(Blocked, 10)]);
        s.wait(60_000);
        assert_eq!(s.tick(), Step::Stay);
        assert!(s.key());
        s.flow.start(s.now, &s.world);
        s.flow.stop();
        assert!(!s.flow.on() && s.key());
    }
}
