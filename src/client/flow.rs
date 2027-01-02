//! FLOW: going through everyone who waits for the human, one real terminal after another.
//!
//! This is only the decision when to show whom; it never touches the screen or the
//! server, and it is told the time. The rule that matters most: a key must never end up
//! with an agent the human was not looking at.

use super::world::World;
use crate::proto::{PaneId, PaneInfo, Status};
use crate::server::detect::{detect, takes_text};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Without a key for this long, the human has finished answering.
const SILENCE: Duration = Duration::from_millis(500);
/// With nobody else in line there is no hurry: the human may want to add something.
const LINGER: Duration = Duration::from_secs(4);
/// Nobody reads a new screen faster than this; such keys were meant for the last one.
const GUARD: Duration = Duration::from_millis(500);
/// The longest time to wait for a new screen to be painted.
const PAINT: Duration = Duration::from_secs(3);
/// A hasty key or two are over after a pause of this length...
const PAUSE: Duration = Duration::from_millis(400);
/// ...but who writes a whole text also stops to think.
const LONG_PAUSE: Duration = Duration::from_millis(1000);
const LONG_RUN: usize = 3;
/// The Enter that belongs to a dropped text may come this much later.
const TAIL: Duration = Duration::from_secs(3);
/// Input methods deliver a text at once; nobody composes a character faster than this.
const COMPOSE: Duration = Duration::from_millis(300);
/// Who has used the pane next door may still have something to do there.
const NEIGHBOR: Duration = Duration::from_secs(10);
/// What was on screen for less than this has not been read.
const SEEN: Duration = Duration::from_millis(1000);
/// A request has to last this long before the screen changes for it.
const WAKE: Duration = Duration::from_millis(300);
/// How long hands have to be off the top screen before it may be replaced.
const CALM: Duration = Duration::from_millis(1000);
/// When everything that waits has been put off, ask again after this long.
const REMIND: Duration = Duration::from_secs(30);
/// Two reports of the same moment may differ by this much.
const JITTER: Duration = Duration::from_millis(400);

/// What a key does to the text in an agent's input line, as far as we can tell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    /// So many characters.
    Text(usize),
    /// One character, but often a choice.
    Digit,
    Submit,
    Erase,
    Clear,
    Cancel,
    /// Brings back an older text.
    Recall,
    Other,
}

impl Key {
    pub fn of(k: &KeyEvent) -> Key {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Enter if k.modifiers.is_empty() => Key::Submit,
            KeyCode::Char('m') if ctrl => Key::Submit,
            KeyCode::Enter => Key::Text(1), // a line break
            KeyCode::Char('j' | 'v') if ctrl => Key::Text(1),
            KeyCode::Char('u' | 'c') if ctrl => Key::Clear,
            KeyCode::Char('p' | 'r' | 'y') if ctrl => Key::Recall,
            KeyCode::Char('h') if ctrl => Key::Erase,
            KeyCode::Char('0'..='9') if k.modifiers.is_empty() => Key::Digit,
            KeyCode::Char(_) if !ctrl && !k.modifiers.contains(KeyModifiers::ALT) => Key::Text(1),
            KeyCode::Backspace => Key::Erase,
            KeyCode::Up => Key::Recall,
            KeyCode::Esc => Key::Cancel,
            _ => Key::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Stay,
    Open(PaneId),
    /// Nobody waits: back to the top screen, ready for the next one.
    Rest,
}

/// What has been typed into an agent's input line and not been sent.
#[derive(Clone, Copy, Default)]
struct Draft {
    /// Characters, as far as keys tell.
    count: usize,
    /// Something was typed since the line was last seen empty.
    typed: bool,
}

#[derive(Default)]
pub struct Flow {
    on: bool,
    current: Option<PaneId>,
    /// The last sign of busy hands.
    last_key: Option<Instant>,
    /// The last key that was delivered.
    typed: Option<Instant>,
    /// The last key for a neighbor of the current pane.
    next_door: Option<Instant>,
    /// When something was sent for the current question.
    answered: Option<Instant>,
    drafts: HashMap<PaneId, Draft>,
    /// When the current one came on screen, by whatever way.
    opened: Option<Instant>,
    /// When the screen last changed without being asked to.
    moved: Option<Instant>,
    /// That change has not been painted yet.
    unseen: bool,
    /// The last key that was kept from a pane it was not meant for, and how many
    /// characters have been so in one run.
    dropped: Option<(Instant, usize)>,
    /// Letters are the first thing this dialog has got: so many.
    letters: usize,
    /// It may have texts, because a choice was made before, or because one was kept from
    /// it already: if another one comes, it is meant.
    texts: bool,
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

fn shows(world: &World, p: &PaneInfo) -> Option<Status> {
    world.screens.get(&p.id).and_then(|s| detect(&p.kind, &p.title, &s.text()))
}

/// Whether a pane that counts as working shows a question or the end of its work. The
/// server waits a little to be sure of that, but the human has seen it.
fn asks_already(world: &World, p: &PaneInfo) -> bool {
    matches!(shows(world, p), Some(Status::Blocked | Status::Idle))
}

/// Whether a pane wants a decision, by its state or by its looks. Who waits for a text is
/// not at a dialog.
fn asks(world: &World, p: &PaneInfo) -> bool {
    let blocked = p.status == Status::Blocked || shows(world, p) == Some(Status::Blocked);
    blocked && !world.screens.get(&p.id).is_some_and(|s| takes_text(&p.kind, &s.text()))
}

/// The pane that gets the keys while this one is on screen: maybe a neighbor in a split.
fn target(world: &World, p: &PaneInfo) -> PaneId {
    world.tab(p.tab).map_or(p.id, |t| t.zoom.unwrap_or(t.focus))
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
        self.opened.filter(|_| self.on)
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
        self.go_on(now, world, false)
    }

    /// Takes a pane that is already open as the current one.
    pub fn start_with(&mut self, pane: PaneId) {
        *self = Flow { on: true, rank: 1, current: Some(pane), ..Flow::default() };
    }

    pub fn stop(&mut self) {
        *self = Flow::default();
    }

    /// Hands are busy with something that is no answer.
    pub fn touch(&mut self, now: Instant) {
        self.last_key = Some(now);
    }

    /// The change that was decided last is about to be painted...
    pub fn painting(&mut self) {
        self.unseen = self.moved.is_some();
    }

    /// ...and now the human can see it.
    pub fn painted(&mut self, now: Instant) {
        if std::mem::take(&mut self.unseen) {
            (self.moved, self.opened) = (Some(now), self.opened.and(Some(now)));
        }
    }

    pub fn unseen(&self) -> bool {
        self.unseen
    }

    /// Whether the screen has just changed by itself, so that what the hands do now was
    /// meant for the last one.
    pub fn early(&self, now: Instant) -> bool {
        let limit = if self.unseen { PAINT } else { GUARD };
        self.on && self.moved.is_some_and(|t| now.saturating_duration_since(t) < limit)
    }

    /// Whether a key at this moment belongs to a run that began too early.
    fn same_run(&self, now: Instant, k: Key) -> bool {
        self.dropped.is_some_and(|(t, n)| {
            let gap = now.saturating_duration_since(t);
            gap < if n >= LONG_RUN { LONG_PAUSE } else { PAUSE } || (k == Key::Submit && n >= LONG_RUN && gap < TAIL)
        })
    }

    fn drop_key(&mut self, now: Instant, k: Key) -> bool {
        let (last, run) = self.dropped.unwrap_or((now, 0));
        self.dropped = Some(match k {
            Key::Text(n) => (now, run + n),
            Key::Digit => (now, run + 1),
            // The end of that text. The next Enter is a new one.
            Key::Submit => (last, 0),
            _ => (now, run),
        });
        false
    }

    /// Whether a text that arrives all at once, from an input method, was begun with this
    /// screen in view. Until then it was invisible to us.
    pub fn commit(&mut self, now: Instant, chars: usize, world: &World) -> bool {
        let Some(moved) = self.moved.filter(|t| self.on && self.typed.is_none_or(|k| k <= *t)) else { return true };
        let took = COMPOSE * chars as u32;
        let gap = |t: Instant| now.saturating_duration_since(t);
        let before = gap(moved) < took || self.dropped.is_some_and(|d| gap(d.0) < took + LONG_PAUSE);
        // The first thing a dialog gets is a choice, not a sentence.
        let astray = !self.texts && self.at_question(world);
        self.texts |= astray;
        if before || astray {
            return self.drop_key(now, Key::Text(chars.max(LONG_RUN)));
        }
        true
    }

    /// Whether keys go to a question right now, and not to a neighbor in a split.
    fn at_question(&self, world: &World) -> bool {
        self.current.and_then(|c| world.pane(c)).is_some_and(|p| target(world, p) == p.id && asks(world, p))
    }

    /// Whether a sentence is being typed at a dialog that came up by itself. Dialogs are
    /// answered with a key or two; the Enter at the end of a sentence would approve.
    fn is_astray(&mut self, k: Key, world: &World) -> bool {
        let asked = self.at_question(world);
        if self.moved.is_none() || self.texts || !asked {
            return false;
        }
        match k {
            Key::Text(n) => self.letters += n,
            Key::Submit if self.letters >= 2 => return true,
            _ => self.texts = true,
        }
        self.letters >= LONG_RUN
    }

    /// Whether a letter should be kept back for a moment: the first one for a dialog that
    /// came up by itself is either a choice or the beginning of a sentence.
    pub fn is_doubtful(&self, now: Instant, k: Key, world: &World) -> bool {
        let asked = self.at_question(world);
        let first = self.moved.is_some() && !self.texts && self.letters == 0;
        self.on && k == Key::Text(1) && first && asked && !self.early(now) && !self.same_run(now, k)
    }

    /// It was the beginning of a sentence.
    pub fn refuse(&mut self, now: Instant) {
        self.texts = true;
        self.drop_key(now, Key::Text(LONG_RUN));
    }

    /// Notes a key and says whether it may be delivered.
    pub fn key(&mut self, now: Instant, k: Key, world: &World) -> bool {
        if !self.on {
            return true;
        }
        // Who begins to type right after a switch still has the last screen in mind, and
        // that is true for all they type until they pause.
        if self.early(now) || self.same_run(now, k) {
            return self.drop_key(now, k);
        }
        if self.is_astray(k, world) {
            self.texts = true;
            return self.drop_key(now, Key::Text(LONG_RUN));
        }
        (self.last_key, self.typed, self.dropped) = (Some(now), Some(now), None);
        let Some(p) = self.current.and_then(|c| world.pane(c)) else { return true };
        if target(world, p) != p.id {
            self.next_door = Some(now);
            return true;
        }
        self.next_door = None;
        let choice = asks(world, p);
        let draft = self.drafts.entry(p.id).or_default();
        match k {
            _ if choice => {}
            Key::Text(n) => *draft = Draft { count: draft.count + n, typed: true },
            Key::Digit => *draft = Draft { count: draft.count + 1, typed: true },
            Key::Recall => *draft = Draft { count: draft.count.max(1), typed: true },
            Key::Erase => draft.count = draft.count.saturating_sub(1),
            Key::Submit | Key::Clear | Key::Cancel => draft.count = 0,
            Key::Other => {}
        }
        if choice || k == Key::Submit {
            self.answered = Some(now);
        }
        true
    }

    /// Whether a text that has not been sent holds FLOW here.
    pub fn drafting(&self, world: &World) -> bool {
        let Some((id, draft)) = self.current.and_then(|c| Some((c, self.drafts.get(&c)?))) else { return false };
        // Not every Enter sends, and not every way to empty the line can be counted. What
        // the line shows decides, if it can be read.
        match world.screens.get(&id).and_then(|s| s.unsent()) {
            Some(text) => text && draft.typed,
            None => draft.count > 0,
        }
    }

    /// Looks whether it is time to change the screen. `busy`: the human is in a dialog.
    pub fn tick(&mut self, now: Instant, world: &World, busy: bool) -> Step {
        if !self.on || busy {
            return Step::Stay;
        }
        let silent = |d: Duration| self.last_key.is_none_or(|t| now.saturating_duration_since(t) >= d);
        let Some(current) = self.current else {
            let ready = |p: &PaneId| match self.put_off(world, *p) {
                Some((_, at)) => now.saturating_duration_since(at) >= REMIND,
                None => since(world, *p).is_some_and(|s| now.saturating_duration_since(s) >= WAKE),
            };
            let next = self.queue(world).into_iter().filter(|p| self.is_free(world, *p)).find(ready).filter(|_| silent(CALM));
            return next.map_or(Step::Stay, |p| self.by_itself(now, |f| f.open(p, now)));
        };
        let Some(p) = world.pane(current) else {
            return if silent(SILENCE) { self.by_itself(now, |f| f.go_on(now, world, false)) } else { Step::Stay };
        };
        if is_waiting(p.status) {
            // A question that is newer than the last answer is still open.
            self.answered = self.answered.filter(|a| since(world, current).is_none_or(|s| s <= *a));
        }
        let settled = silent(SILENCE) && world.screens.get(&current).and_then(|s| s.unsent()) == Some(false);
        if settled {
            self.drafts.remove(&current);
        }
        let patience = match self.upcoming(world, false) {
            _ if self.next_door.is_some() => NEIGHBOR,
            Some(_) => SILENCE,
            None => LINGER,
        };
        if self.answered.is_some() && p.status == Status::Working && silent(patience) && !self.drafting(world) && !asks_already(world, p) {
            self.handled += 1;
            return self.by_itself(now, |f| f.go_on(now, world, false));
        }
        Step::Stay
    }

    /// A change that nobody asked for: hands may still be busy with the last screen.
    fn by_itself(&mut self, now: Instant, change: impl FnOnce(&mut Flow) -> Step) -> Step {
        let step = change(self);
        (self.moved, self.dropped) = (Some(now), None);
        step
    }

    /// Whether nobody else is looking at a pane right now. The focus in a tab is shared:
    /// taking such a pane would lead the other one's keys astray.
    fn is_free(&self, world: &World, pane: PaneId) -> bool {
        let tab = |p| world.pane(p).map(|p| p.tab);
        let ours = self.current.and_then(tab);
        tab(pane).is_some_and(|t| ours == Some(t) || world.tab(t).is_some_and(|t| t.viewers == 0))
    }

    /// Who comes after the current one. By request that may also be someone who is on
    /// screen in another window, for want of others.
    pub fn upcoming(&self, world: &World, by_request: bool) -> Option<PaneId> {
        let others: Vec<PaneId> = self.queue(world).into_iter().filter(|p| Some(*p) != self.current).collect();
        others.iter().find(|p| self.is_free(world, **p)).or(others.first().filter(|_| by_request)).copied()
    }

    /// On to the next one by request. Returns the pane that is dealt with by this, if any.
    pub fn next(&mut self, now: Instant, world: &World) -> (Step, Option<PaneId>) {
        if self.early(now) {
            return (Step::Stay, None); // it was meant for the one that has just gone
        }
        let seen = self.opened.is_none_or(|t| now.saturating_duration_since(t) >= SEEN);
        let settled = self.current.filter(|c| seen && world.pane(*c).is_some_and(|p| p.status == Status::Done));
        if settled.is_none() {
            self.delay(now, world);
        }
        if let Some(c) = self.current {
            self.drafts.remove(&c);
        }
        (self.go_on(now, world, true), settled)
    }

    /// On to the next one; this one stays in line, at the end.
    pub fn later(&mut self, now: Instant, world: &World) -> Step {
        self.delay(now, world);
        self.go_on(now, world, true)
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
    pub fn moved_to(&mut self, pane: PaneId, now: Instant) {
        if self.on && self.current != Some(pane) {
            self.history.extend(self.current);
            self.open(pane, now);
        }
    }

    fn go_on(&mut self, now: Instant, world: &World, by_request: bool) -> Step {
        let next = self.upcoming(world, by_request);
        self.history.extend(self.current);
        let extra = self.history.len().saturating_sub(100);
        self.history.drain(..extra);
        match next {
            Some(p) => self.open(p, now),
            None => {
                (self.current, self.answered, self.opened, self.moved, self.unseen, self.next_door) = (None, None, None, None, false, None);
                Step::Rest
            }
        }
    }

    fn open(&mut self, p: PaneId, now: Instant) -> Step {
        (self.current, self.answered, self.opened, self.moved, self.unseen, self.dropped) = (Some(p), None, Some(now), None, false, None);
        (self.letters, self.texts, self.next_door) = (0, false, None);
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
            world.state = State { tabs: infos.iter().map(|p| TabInfo { id: p.tab, root: Node::Leaf(p.id), focus: p.id, zoom: None, viewers: 0 }).collect(), panes: infos };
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

        /// Enter: whatever was typed is sent.
        fn key(&mut self) -> bool {
            self.press(Key::Submit)
        }

        fn press(&mut self, k: Key) -> bool {
            self.flow.key(self.now, k, &self.world)
        }

        /// Answers the current one, which goes to work; then FLOW moves by itself.
        fn answer(&mut self, pane: PaneId) -> Step {
            self.wait(1000);
            assert!(self.key());
            self.becomes(pane, Working);
            self.wait(600);
            self.tick()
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
            assert!(s.press(Key::Other), "and what is typed still arrives");
        }
        s.wait(500);
        assert_eq!(s.tick(), Step::Open(2));
    }

    #[test]
    fn it_waits_for_an_unsent_message() {
        // An input method sends nothing while the human composes: silence is not an end.
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1000);
        s.key();
        s.becomes(1, Working);
        s.wait(100);
        s.press(Key::Text(6));
        s.wait(20_000);
        assert_eq!(s.tick(), Step::Stay, "a follow-up is being written");
        s.key();
        s.wait(600);
        assert_eq!(s.tick(), Step::Open(2), "now it is sent");
    }

    #[test]
    fn a_draft_can_be_given_up() {
        for undo in [vec![Key::Cancel], vec![Key::Clear], vec![Key::Erase; 3]] {
            let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
            s.flow.start(s.now, &s.world);
            s.wait(1000);
            s.key();
            s.becomes(1, Working);
            s.press(Key::Text(3));
            undo.iter().for_each(|k| assert!(s.press(*k)));
            s.wait(600);
            assert_eq!(s.tick(), Step::Open(2), "{undo:?}");
        }
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1000);
        s.key();
        s.becomes(1, Working);
        s.press(Key::Recall); // an old message is back in the input line
        s.wait(5000);
        assert_eq!(s.tick(), Step::Stay);
    }

    /// Claude at work, with something in its input line.
    fn typed(text: &str) -> crate::proto::ServerMsg {
        let line = format!("❯ {text}");
        let mut m = crate::client::world::fake_screen(1, 40, 10, &["● Reading…", "✻ Pondering…", "────────────", &line, "────────────", "  ? for shortcuts"]);
        if let crate::proto::ServerMsg::Screen(u) = &mut m {
            (u.cursor.x, u.cursor.y) = (2 + text.chars().count() as u16, 3);
        }
        m
    }

    #[test]
    fn the_input_line_knows_better_than_the_count() {
        let start = |line: &str| {
            let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
            s.flow.start(s.now, &s.world);
            s.wait(1000);
            s.key();
            s.becomes(1, Working);
            s.press(Key::Text(6));
            s.world.apply(&typed(line));
            s
        };
        // An Enter that did not send anything: a line break, or a file picked from a list.
        let mut s = start("two things:");
        s.key();
        s.wait(20_000);
        assert_eq!(s.tick(), Step::Stay);
        s.world.apply(&typed(""));
        assert_eq!(s.tick(), Step::Open(2), "now it is gone");
        // Emptied in a way that cannot be counted: a word at a time, or a pasted block.
        let mut s = start("a word");
        s.press(Key::Other);
        s.world.apply(&typed(""));
        s.wait(600);
        assert_eq!(s.tick(), Step::Open(2));
        // Text we have not seen being typed is no reason to stay.
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.world.apply(&typed("Try \"fix the tests\""));
        assert_eq!(s.answer(1), Step::Open(2));
    }

    #[test]
    fn next_gives_up_a_draft() {
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1500);
        s.press(Key::Text(3));
        s.flow.next(s.now, &s.world);
        s.wait(1500);
        s.flow.back(s.now, &s.world);
        assert!(!s.flow.drafting(&s.world));
    }

    #[test]
    fn one_key_answers_a_question() {
        // With a dialog that is recognized on screen, and with one only a hook told us of.
        for lines in [&["────────────", " May I?", " ❯ 1. Yes", " Esc to cancel"][..], &["something new"][..]] {
            let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
            s.world.apply(&crate::client::world::fake_screen(1, 40, 10, lines));
            s.flow.start(s.now, &s.world);
            s.wait(1000);
            assert!(s.press(Key::Text(1)));
            s.becomes(1, Working);
            s.world.apply(&crate::client::world::fake_screen(1, 40, 10, &["✻ Pondering…"]));
            s.wait(600);
            assert_eq!(s.tick(), Step::Open(2), "{lines:?}");
        }
    }

    #[test]
    fn a_dot_gets_a_whole_sentence() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 20)]);
        for p in &mut s.world.state.panes {
            p.kind = crate::proto::Kind::Codex;
        }
        let dot = |text: &str, state: &str| {
            let (line, note) = (format!("› {text}"), format!("  Dot · {state} · ctrl+/ to switch · ctrl+c to close"));
            let mut m = crate::client::world::fake_screen(1, 80, 10, &["12:00 dot │ Which dates?", "", &line, "", "  Juniper", &note]);
            if let crate::proto::ServerMsg::Screen(u) = &mut m {
                (u.cursor.x, u.cursor.y) = (2 + text.chars().count() as u16, 2);
            }
            m
        };
        s.world.apply(&dot("", "waiting on you"));
        s.flow.start(s.now, &s.world);
        s.wait(2000);
        s.key();
        s.becomes(2, Working);
        s.wait(600);
        assert_eq!(s.tick(), Step::Open(1), "by itself");
        s.wait(1000);
        for _ in 0..8 {
            assert!(!s.flow.is_doubtful(s.now, Key::Text(1), &s.world));
            assert!(s.press(Key::Text(1)), "this is no dialog");
            s.wait(100);
        }
        // The Dot goes on by itself while the answer is being written.
        s.world.apply(&dot("the last", "working"));
        s.becomes(1, Working);
        s.becomes(2, Blocked);
        s.wait(20_000);
        assert_eq!(s.tick(), Step::Stay);
        assert!(s.key());
        s.world.apply(&dot("", "working"));
        s.wait(600);
        assert_eq!(s.tick(), Step::Open(2), "now it is sent");
    }

    #[test]
    fn scrolling_is_not_an_answer() {
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1000);
        s.press(Key::Other);
        s.flow.touch(s.now);
        s.becomes(1, Working); // woke up on its own
        s.wait(9000);
        assert_eq!(s.tick(), Step::Stay);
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
        assert_eq!(s.answer(1), Step::Open(2));
        for _ in 0..12 {
            s.wait(100);
            assert!(!s.press(Key::Text(1)), "one run of keys, started too early to be an answer");
        }
        s.wait(700);
        assert!(!s.press(Key::Text(1)), "whoever writes a whole text has not looked up yet");
        s.wait(1010);
        assert!(s.press(Key::Text(1)));
    }

    #[test]
    fn one_hasty_key_is_soon_forgiven() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        s.answer(1);
        s.wait(450);
        assert!(!s.press(Key::Text(1)));
        s.wait(410);
        assert!(s.press(Key::Text(1)));
        // Nor does it make Enter useless.
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        s.answer(1);
        s.wait(420);
        assert!(!s.press(Key::Text(1)));
        s.wait(900);
        assert!(s.key());
        // Of the Enters after a long text, only the first belongs to it.
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        s.answer(1);
        s.wait(300);
        assert!(!s.press(Key::Text(9)));
        s.wait(1500);
        assert!(!s.key());
        s.wait(200);
        assert!(s.key());
    }

    #[test]
    fn a_sentence_composed_before_the_switch_is_recognized() {
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.answer(1);
        // Ten characters at once, 0.9 s after the switch: nobody composes that fast.
        s.wait(900);
        assert!(!s.flow.commit(s.now, 10, &s.world));
        assert!(!s.press(Key::Text(1)));
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.answer(1);
        s.wait(3000);
        assert!(s.flow.commit(s.now, 10, &s.world) && s.press(Key::Text(1)));
    }

    #[test]
    fn a_sentence_is_no_answer_to_a_dialog() {
        // Composed for the last agent, for longer than we can guess. Its Enter would
        // approve whatever the next one asks.
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        s.wait(1500);
        s.flow.next(s.now, &s.world);
        assert!(s.flow.commit(s.now, 4, &s.world), "went there by hand");
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        assert_eq!(s.answer(1), Step::Open(2));
        s.wait(6000);
        assert!(!s.flow.commit(s.now, 4, &s.world));
        s.wait(2500);
        assert!(!s.key(), "the Enter that belongs to it");
        s.wait(500);
        assert!(s.key(), "a new one");
        assert!(s.flow.commit(s.now, 4, &s.world), "in a dialog that was touched before, it may be meant");
    }

    #[test]
    fn a_typed_sentence_is_no_answer_to_a_dialog_either() {
        // Long after the switch, by someone who looks at the keyboard.
        let fresh = || {
            let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
            s.flow.start(s.now, &s.world);
            s.answer(1);
            s.wait(2500);
            s
        };
        let mut s = fresh();
        let got: Vec<bool> = "- tests".chars().map(|_| s.press(Key::Text(1))).collect();
        assert!(got[2..].iter().all(|g| !g), "{got:?}");
        s.wait(700);
        assert!(!s.key(), "above all not the Enter: it would approve");
        s.wait(1500);
        assert!(s.press(Key::Text(1)) && s.press(Key::Text(1)) && s.press(Key::Text(1)) && s.key(), "a second try is meant");
        let mut s = fresh();
        assert!(s.press(Key::Text(1)) && s.press(Key::Text(1)) && !s.key(), "even a short one");
        // Choices are made with one key, and may be followed by a text.
        let mut s = fresh();
        assert!(s.press(Key::Text(1)) && s.key(), "y, Enter");
        for choice in [Key::Digit, Key::Other] {
            let mut s = fresh();
            assert!(s.press(choice) && (0..9).all(|_| s.press(Key::Text(1))) && s.key(), "{choice:?}");
        }
        // Whoever went there by hand knows where they are.
        let mut s = fresh();
        s.flow.back(s.now, &s.world);
        s.becomes(1, Blocked);
        assert!((0..9).all(|_| s.press(Key::Text(1))) && s.key());
    }

    #[test]
    fn only_the_first_letter_for_a_new_dialog_is_doubtful() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        let doubt = |s: &Sim, k| s.flow.is_doubtful(s.now, k, &s.world);
        assert!(!doubt(&s, Key::Text(1)), "went there by hand");
        s.answer(1);
        assert!(!doubt(&s, Key::Text(1)), "too early anyway");
        s.wait(2000);
        assert!(doubt(&s, Key::Text(1)));
        assert!(!doubt(&s, Key::Digit) && !doubt(&s, Key::Submit) && !doubt(&s, Key::Text(5)));
        s.press(Key::Text(1));
        assert!(!doubt(&s, Key::Text(1)));
        s.answer(2);
        s.wait(2000);
        assert!(!doubt(&s, Key::Text(1)), "not a dialog");
    }

    #[test]
    fn a_command_for_the_shell_next_door_is_no_answer_at_all() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5), (Shell, 5)]);
        s.world.state.tabs.pop();
        s.world.state.panes[2].tab = 101;
        s.world.state.tabs[1].root = Node::Split { dir: crate::layout::Dir::Right, ratio: 0.5, a: Box::new(Node::Leaf(2)), b: Box::new(Node::Leaf(3)) };
        s.flow.start(s.now, &s.world);
        assert_eq!(s.answer(1), Step::Open(2));
        s.world.state.tabs[1].focus = 3;
        s.wait(2000);
        assert!(!s.flow.is_doubtful(s.now, Key::Text(1), &s.world));
        assert!((0..9).all(|_| s.press(Key::Text(1))) && s.key());
        assert!(s.flow.commit(s.now, 1, &s.world));
    }

    #[test]
    fn a_second_try_is_meant() {
        // Some questions want a text.
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        s.answer(1);
        s.wait(6000);
        assert!(!s.flow.commit(s.now, 4, &s.world));
        s.wait(6000);
        assert!(s.flow.commit(s.now, 4, &s.world));
    }

    #[test]
    fn a_text_composed_in_phrases_is_dropped_as_a_whole() {
        let mut s = Sim::new(&[(Done, 10), (Done, 5)]);
        s.flow.start(s.now, &s.world);
        s.answer(1);
        s.wait(300);
        s.flow.touch(s.now); // brushing against the mouse proves nothing
        s.wait(900);
        assert!(!s.flow.commit(s.now, 9, &s.world));
        s.wait(1800);
        assert!(!s.flow.commit(s.now, 8, &s.world), "the hands have hardly paused");
        s.wait(900);
        assert!(!s.key(), "and the Enter at its end");
        s.wait(5000);
        assert!(s.flow.commit(s.now, 8, &s.world));
    }

    #[test]
    fn the_guard_begins_when_the_screen_is_there() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        s.answer(1);
        s.flow.painting();
        s.wait(900); // a slow line
        assert!(!s.press(Key::Text(1)));
        s.flow.painted(s.now);
        s.wait(450);
        assert!(!s.press(Key::Text(1)));
        s.wait(550);
        assert!(s.press(Key::Text(1)));
    }

    #[test]
    fn keys_for_a_neighbor_in_a_split_are_no_answer() {
        let mut s = Sim::new(&[(Done, 10), (Done, 5), (Shell, 5)]);
        s.world.state.tabs.pop();
        s.world.state.panes[2].tab = 100;
        s.world.state.tabs[0].root = Node::Split { dir: crate::layout::Dir::Right, ratio: 0.5, a: Box::new(Node::Leaf(1)), b: Box::new(Node::Leaf(3)) };
        s.world.state.tabs[0].focus = 3;
        s.flow.start_with(1);
        s.key();
        s.becomes(1, Working);
        s.wait(5000);
        assert_eq!(s.tick(), Step::Stay, "that Enter went to the shell");
        s.world.state.tabs[0].focus = 1;
        s.key();
        s.world.state.tabs[0].focus = 3;
        s.press(Key::Text(4));
        s.wait(5000);
        assert_eq!(s.tick(), Step::Stay, "someone works next door");
        s.wait(5000);
        assert_eq!(s.tick(), Step::Open(2), "but not any more");
    }

    #[test]
    fn keys_are_understood() {
        use KeyModifiers as M;
        let k = |code, m| Key::of(&KeyEvent::new(code, m));
        assert_eq!(k(KeyCode::Enter, M::NONE), Key::Submit);
        assert_eq!(k(KeyCode::Enter, M::SHIFT), Key::Text(1));
        assert_eq!(k(KeyCode::Char('あ'), M::NONE), Key::Text(1));
        assert_eq!(k(KeyCode::Char('A'), M::SHIFT), Key::Text(1));
        assert_eq!(k(KeyCode::Char('2'), M::NONE), Key::Digit);
        assert_eq!(k(KeyCode::Char('u'), M::CONTROL), Key::Clear);
        assert_eq!(k(KeyCode::Up, M::NONE), Key::Recall);
        assert_eq!(k(KeyCode::PageUp, M::SHIFT), Key::Other);
        assert_eq!(k(KeyCode::BackTab, M::SHIFT), Key::Other);
    }

    #[test]
    fn who_switches_by_hand_may_type_at_once() {
        let mut s = Sim::new(&[(Blocked, 10), (Blocked, 5)]);
        s.flow.start(s.now, &s.world);
        assert!(s.press(Key::Text(1)));
        s.wait(2000);
        s.flow.next(s.now, &s.world);
        assert!(s.press(Key::Text(1)));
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
        s.wait(1500);
        assert_eq!(s.flow.next(s.now, &s.world), (Step::Open(2), None), "a question cannot be settled by leaving");
        assert_eq!(s.queue(), [2, 3, 1]);
        s.wait(1500);
        assert_eq!(s.flow.next(s.now, &s.world), (Step::Open(3), Some(2)), "a finished one is dealt with");
        s.becomes(2, Idle);
        s.wait(1500);
        assert_eq!(s.flow.next(s.now, &s.world), (Step::Open(1), Some(3)));
    }

    #[test]
    fn nobody_is_dismissed_unseen() {
        // Three quick presses, or a held key: they pass by, but they stay in line.
        let mut s = Sim::new(&[(Done, 30), (Done, 20), (Done, 10)]);
        s.flow.start(s.now, &s.world);
        for _ in 0..7 {
            s.wait(120);
            assert_eq!(s.flow.next(s.now, &s.world).1, None);
        }
        assert_eq!(s.queue().len(), 3);
        // A press meant for the one before, just as FLOW moves by itself.
        let mut s = Sim::new(&[(Done, 30), (Done, 20), (Done, 10)]);
        s.flow.start(s.now, &s.world);
        assert_eq!(s.answer(1), Step::Open(2));
        s.wait(80);
        assert_eq!(s.flow.next(s.now, &s.world), (Step::Stay, None));
        s.wait(1500);
        assert_eq!(s.flow.next(s.now, &s.world), (Step::Open(3), Some(2)));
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
        assert_eq!(s.answer(1), Step::Stay, "nobody else waits, so there is no hurry to leave");
        s.wait(3500);
        assert_eq!(s.tick(), Step::Rest);
        s.wait(300);
        assert!(!s.press(Key::Text(1)), "still meant for the agent, not for the top screen");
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
        s.flow.touch(s.now); // something on the top screen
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
    fn what_someone_else_looks_at_is_left_to_them() {
        let mut s = Sim::new(&[(Blocked, 30), (Blocked, 20)]);
        s.world.state.tabs[0].viewers = 1;
        assert_eq!(s.flow.start(s.now, &s.world), Step::Open(2));
        s.world.state.tabs[1].viewers = 1; // that is us
        assert_eq!(s.answer(2), Step::Stay, "never on its own");
        s.becomes(2, Blocked);
        assert_eq!(s.queue().len(), 2, "but they are still in line");
        s.wait(1500);
        assert_eq!(s.flow.next(s.now, &s.world).0, Step::Open(1), "by request");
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
