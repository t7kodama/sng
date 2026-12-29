//! The split tree of a tab. Shared by the server (sizing PTYs) and the client (drawing).
use crate::proto::PaneId;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dir {
    /// Side by side.
    Right,
    /// One above the other.
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toward {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Leaf(PaneId),
    Split { dir: Dir, ratio: f32, a: Box<Node>, b: Box<Node> },
}

/// The one-cell line between two halves of a split. `path` leads to the split node
/// (`false` = first child).
#[derive(Clone, Debug, PartialEq)]
pub struct Border {
    pub rect: Rect,
    pub dir: Dir,
    pub path: Vec<bool>,
    /// The area the split covers, for turning a drag position back into a ratio.
    pub area: Rect,
}

impl Node {
    pub fn panes(&self) -> Vec<PaneId> {
        match self {
            Node::Leaf(id) => vec![*id],
            Node::Split { a, b, .. } => [a.panes(), b.panes()].concat(),
        }
    }

    pub fn contains(&self, id: PaneId) -> bool {
        self.panes().contains(&id)
    }

    /// Puts `new` beside `target`. Does nothing if `target` is not here.
    pub fn split(&mut self, target: PaneId, new: PaneId, dir: Dir) {
        match self {
            Node::Leaf(id) if *id == target => {
                *self = Node::Split { dir, ratio: 0.5, a: Box::new(Node::Leaf(target)), b: Box::new(Node::Leaf(new)) };
            }
            Node::Leaf(_) => {}
            Node::Split { a, b, .. } => {
                a.split(target, new, dir);
                b.split(target, new, dir);
            }
        }
    }

    /// The tree without `id`; its sibling takes over the space.
    pub fn remove(self, id: PaneId) -> Option<Node> {
        match self {
            Node::Leaf(x) => (x != id).then_some(Node::Leaf(x)),
            Node::Split { dir, ratio, a, b } => match (a.remove(id), b.remove(id)) {
                (Some(a), Some(b)) => Some(Node::Split { dir, ratio, a: Box::new(a), b: Box::new(b) }),
                (a, b) => a.or(b),
            },
        }
    }

    pub fn rects(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        match self {
            Node::Leaf(id) => vec![(*id, area)],
            Node::Split { dir, ratio, a, b } => {
                let (ra, _, rb) = cut(area, *dir, *ratio);
                [a.rects(ra), b.rects(rb)].concat()
            }
        }
    }

    pub fn borders(&self, area: Rect) -> Vec<Border> {
        let mut out = Vec::new();
        self.collect_borders(area, &mut Vec::new(), &mut out);
        out
    }

    fn collect_borders(&self, area: Rect, path: &mut Vec<bool>, out: &mut Vec<Border>) {
        if let Node::Split { dir, ratio, a, b } = self {
            let (ra, line, rb) = cut(area, *dir, *ratio);
            if line.w > 0 && line.h > 0 {
                out.push(Border { rect: line, dir: *dir, path: path.clone(), area });
            }
            for (side, node, r) in [(false, a, ra), (true, b, rb)] {
                path.push(side);
                node.collect_borders(r, path, out);
                path.pop();
            }
        }
    }

    pub fn set_ratio(&mut self, path: &[bool], new: f32) {
        if let Node::Split { ratio, a, b, .. } = self {
            match path.split_first() {
                None => *ratio = new.clamp(0.02, 0.98),
                Some((false, rest)) => a.set_ratio(rest, new),
                Some((true, rest)) => b.set_ratio(rest, new),
            }
        }
    }

    /// The pane you reach by going `toward` from the middle of `from`.
    pub fn neighbor(&self, from: PaneId, area: Rect, toward: Toward) -> Option<PaneId> {
        let rects = self.rects(area);
        let r = rects.iter().find(|x| x.0 == from)?.1;
        let (cx, cy) = ((r.x + r.w / 2) as i32, (r.y + r.h / 2) as i32);
        // One cell beyond the border line.
        let (x, y) = match toward {
            Toward::Left => (r.x as i32 - 2, cy),
            Toward::Right => ((r.x + r.w) as i32 + 1, cy),
            Toward::Up => (cx, r.y as i32 - 2),
            Toward::Down => (cx, (r.y + r.h) as i32 + 1),
        };
        rects
            .iter()
            .filter(|(id, q)| *id != from && q.near(x, y))
            .min_by_key(|(_, q)| q.distance(x, y))
            .map(|x| x.0)
    }
}

impl Rect {
    pub fn contains(&self, x: u16, y: u16) -> bool {
        self.distance(x as i32, y as i32) == 0
    }

    /// 0 inside, otherwise steps to the nearest cell.
    fn distance(&self, x: i32, y: i32) -> i32 {
        let gap = |p: i32, from: u16, len: u16| (from as i32 - p).max(p - (from as i32 + len as i32 - 1)).max(0);
        if self.w == 0 || self.h == 0 {
            return i32::MAX;
        }
        gap(x, self.x, self.w) + gap(y, self.y, self.h)
    }

    /// Inside, or on the border line right next to it.
    fn near(&self, x: i32, y: i32) -> bool {
        self.distance(x, y) <= 1
    }
}

impl Border {
    /// The ratio that puts this border under the pointer.
    pub fn ratio_at(&self, x: u16, y: u16) -> f32 {
        let (pos, from, len) = match self.dir {
            Dir::Right => (x, self.area.x, self.area.w),
            Dir::Down => (y, self.area.y, self.area.h),
        };
        pos.saturating_sub(from) as f32 / len.saturating_sub(1).max(1) as f32
    }
}

/// First half, one-cell line, second half. Both halves keep at least one cell while there
/// is room; below three cells the first half gets everything.
fn cut(area: Rect, dir: Dir, ratio: f32) -> (Rect, Rect, Rect) {
    let len = match dir {
        Dir::Right => area.w,
        Dir::Down => area.h,
    };
    let (a, line, b) = if len < 3 {
        (len, 0, 0)
    } else {
        let a = (((len - 1) as f32 * ratio).round() as u16).clamp(1, len - 2);
        (a, 1, len - 1 - a)
    };
    let part = |off: u16, n: u16| match dir {
        Dir::Right => Rect { x: area.x + off, w: n, ..area },
        Dir::Down => Rect { y: area.y + off, h: n, ..area },
    };
    (part(0, a), part(a, line), part(a + line, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect { x: 3, y: 1, w: 101, h: 40 };

    fn three() -> Node {
        // 1 | (2 / 3)
        let mut n = Node::Leaf(1);
        n.split(1, 2, Dir::Right);
        n.split(2, 3, Dir::Down);
        n
    }

    #[test]
    fn split_tiles_exactly() {
        let n = three();
        let mut hits = vec![0u8; AREA.w as usize * AREA.h as usize];
        let rects = n.rects(AREA).into_iter().map(|(_, r)| r);
        for r in rects.chain(n.borders(AREA).into_iter().map(|b| b.rect)) {
            for y in r.y..r.y + r.h {
                for x in r.x..r.x + r.w {
                    hits[(y - AREA.y) as usize * AREA.w as usize + (x - AREA.x) as usize] += 1;
                }
            }
        }
        assert!(hits.iter().all(|&h| h == 1), "every cell belongs to exactly one pane or border");
    }

    #[test]
    fn split_halves_the_target() {
        let r = three().rects(AREA);
        assert_eq!(r.iter().map(|x| x.0).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!((r[0].1.w, r[1].1.w), (50, 50));
        assert_eq!(r[1].1.h + r[2].1.h, 39);
    }

    #[test]
    fn remove_collapses_parent() {
        let n = three().remove(2).unwrap();
        assert_eq!(n.panes(), [1, 3]);
        assert_eq!(n.rects(AREA)[1].1.h, AREA.h, "3 takes over the space of 2");
        assert_eq!(Node::Leaf(9).remove(9), None);
    }

    #[test]
    fn neighbor_moves_across_borders() {
        let n = three();
        assert_eq!(n.neighbor(1, AREA, Toward::Right), Some(2));
        assert_eq!(n.neighbor(3, AREA, Toward::Up), Some(2));
        assert_eq!(n.neighbor(3, AREA, Toward::Left), Some(1));
        assert_eq!(n.neighbor(1, AREA, Toward::Left), None);
    }

    #[test]
    fn ratio_follows_a_dragged_border() {
        let mut n = three();
        let b = n.borders(AREA).into_iter().find(|b| b.dir == Dir::Right).unwrap();
        n.set_ratio(&b.path, b.ratio_at(AREA.x + 20, 0));
        assert_eq!(n.rects(AREA)[0].1.w, 20);
        n.set_ratio(&b.path, 0.0);
        assert!(n.rects(AREA)[0].1.w >= 1, "a pane can never be dragged to nothing");
        n.set_ratio(&[true, true, true], 0.5); // a path that no longer exists is ignored
    }

    #[test]
    fn tiny_areas_do_not_panic() {
        let n = three();
        for w in 0..6 {
            for h in 0..6 {
                let a = Rect { x: 0, y: 0, w, h };
                for (_, r) in n.rects(a) {
                    assert!(r.x + r.w <= w && r.y + r.h <= h);
                }
                n.borders(a);
            }
        }
    }
}
