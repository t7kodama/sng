//! When to put the show on hold: behind a wall of cards nobody sees it, and on a machine
//! that is short of breath the agents need the time more.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    /// The cards cover it, or need its room.
    Crowded,
    /// The processors have no time to spare.
    Busy,
}

#[derive(Default)]
pub struct Calm {
    on: Option<Why>,
    /// How long things have pointed the other way, in seconds.
    held: f32,
}

/// Less than this share of the core in view is not worth its price.
const SEEN: f32 = 0.5;
/// From here on the processors are busy enough for everyone to wait.
const SHORT: f32 = 0.88;
/// Back only when things are clearly better than what stopped it, or it would flicker.
const MARGIN: f32 = 0.1;
const RELIEF: f32 = 0.65;

impl Calm {
    pub fn why(&self) -> Option<Why> {
        self.on
    }

    /// `visible`: share of the core that no card covers. `cpu`: load of the machine, 0 to 1.
    pub fn update(&mut self, dt: f32, visible: f32, cpu: f32) {
        let wish = match self.on {
            None if visible < SEEN => Some((Some(Why::Crowded), 0.5)),
            None if cpu >= SHORT => Some((Some(Why::Busy), 5.0)),
            Some(_) if visible >= SEEN + MARGIN && cpu < RELIEF => Some((None, 8.0)),
            _ => None,
        };
        match wish {
            Some((to, patience)) => {
                self.held += dt;
                if self.held >= patience {
                    (self.on, self.held) = (to, 0.0);
                }
            }
            None => self.held = 0.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds the same conditions for some seconds.
    fn feed(c: &mut Calm, secs: f32, visible: f32, cpu: f32) -> Option<Why> {
        for _ in 0..(secs / 0.05).round() as usize {
            c.update(0.05, visible, cpu);
        }
        c.why()
    }

    #[test]
    fn a_hidden_show_stops_and_comes_back() {
        let mut c = Calm::default();
        assert_eq!(feed(&mut c, 60.0, 0.8, 0.1), None);
        assert_eq!(feed(&mut c, 1.0, 0.4, 0.1), Some(Why::Crowded));
        assert_eq!(feed(&mut c, 3.0, 0.8, 0.1), Some(Why::Crowded), "not at once: agents come and go");
        assert_eq!(feed(&mut c, 6.0, 0.8, 0.1), None);
    }

    #[test]
    fn one_agent_more_or_less_makes_no_flicker() {
        let mut c = Calm::default();
        let mut changes = 0;
        let mut last = None;
        for i in 0..100 {
            let now = feed(&mut c, 2.0, if i % 2 == 0 { 0.48 } else { 0.52 }, 0.1);
            changes += (now != last) as u32;
            last = now;
        }
        assert_eq!(changes, 1);
    }

    #[test]
    fn a_breathless_machine_stops_it_too() {
        let mut c = Calm::default();
        assert_eq!(feed(&mut c, 2.0, 0.9, 0.97), None, "a short peak is no reason");
        assert_eq!(feed(&mut c, 0.5, 0.9, 0.3), None);
        assert_eq!(feed(&mut c, 2.5, 0.9, 0.97), None, "and peaks do not add up");
        assert_eq!(feed(&mut c, 3.0, 0.9, 0.97), Some(Why::Busy));
        assert_eq!(feed(&mut c, 60.0, 0.9, 0.75), Some(Why::Busy), "still not much to spare");
        assert_eq!(feed(&mut c, 9.0, 0.9, 0.4), None);
    }
}
