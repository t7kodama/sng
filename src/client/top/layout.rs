//! Where the cards go: on both sides of the core, as large as the crowd allows.

use crate::layout::Rect;

pub struct Layout {
    pub cards: Vec<Rect>,
    pub per_page: usize,
}

/// Rows kept free below the cards if the middle has no room for the queue.
pub const QUEUE_ROWS: u16 = 7;

/// Card sizes, best first.
const SIZES: [(u16, u16); 7] = [(52, 15), (44, 12), (36, 9), (30, 7), (26, 5), (22, 4), (18, 3)];

const SMALLEST: (u16, u16) = SIZES[6];

/// Up to so many, a card may be no more than a name: the queue tells the rest.
const CROWD: usize = 30;

/// Whether the cards at the sides have become too small to say anything, although there
/// would be room for more without the core.
pub fn is_cramped(n: usize, area: Rect) -> bool {
    let tall = |l: Layout| l.cards.first().map_or(0, |c| c.h);
    n > CROWD && tall(arrange(n, area)) <= SMALLEST.1 && tall(fill(n, area)) > SMALLEST.1
}

/// Places up to a page of `n` cards. While they fit, they stay at the sides and leave the
/// middle third to the core.
pub fn arrange(n: usize, area: Rect) -> Layout {
    let side = (area.w - area.w / 3) / 2;
    for (w, h) in SIZES {
        let cols = (side.saturating_sub(1) / (w + 1)) as usize;
        let rows = ((area.h + 1) / (h + 1)) as usize;
        if cols * rows * 2 >= n {
            return beside(n, area, side, (w, h), cols);
        }
    }
    fill(n, area)
}

/// Gives a crowd all the room there is, in cards of equal size.
pub fn fill(n: usize, area: Rect) -> Layout {
    let (w, h) = (1..=area.w / SMALLEST.0)
        .filter_map(|cols| {
            let rows = (n as u16).div_ceil(cols).max(1);
            let (w, h) = ((area.w / cols).min(SIZES[0].0), (area.h / rows).min(SIZES[2].1));
            (h >= SMALLEST.1).then_some((w, h))
        })
        // What is left inside the frame.
        .max_by_key(|(w, h)| ((w - 4) as u32 * (h - 2) as u32, *w))
        .unwrap_or((SMALLEST.0.min(area.w), SMALLEST.1.min(area.h)));
    let (cols, rows) = grid(area, (w, h));
    let per_page = cols * rows;
    let free = area.w - (cols as u16 * w).min(area.w);
    let cards = (0..n.min(per_page))
        .map(|i| {
            let (c, r) = ((i % cols) as u16, (i / cols) as u16);
            Rect { x: area.x + c * w + free * (c + 1) / (cols as u16 + 1), y: area.y + r * h, w, h }
        })
        .collect();
    Layout { cards, per_page }
}

fn grid(area: Rect, (w, h): (u16, u16)) -> (usize, usize) {
    (area.w.checked_div(w).unwrap_or(0) as usize, area.h.checked_div(h).unwrap_or(0) as usize)
}

fn beside(n: usize, area: Rect, side: u16, (w, h): (u16, u16), cols: usize) -> Layout {
    let per_row = cols * 2;
    if n == 0 {
        return Layout { cards: Vec::new(), per_page: per_row.max(1) };
    }
    let rows = n.div_ceil(per_row) as u16;
    let gap = ((area.h - rows * h) / (rows + 1)).min(5);
    let top = area.y + (area.h - rows * h - (rows - 1) * gap) / 2;
    let spare = side - 1 - (cols as u16 * (w + 1) - 1);
    let cards = (0..n)
        .map(|i| {
            let (row, col) = ((i / per_row) as u16, i % per_row);
            let y = top + row * (h + gap);
            // Follow the curve of the core: rows far from the middle move inward.
            let off = ((y + h / 2) as f32 - (area.y + area.h / 2) as f32).abs() / (area.h as f32 / 2.0).max(1.0);
            let inward = ((1.0 - (1.0 - off.min(1.0).powi(2)).sqrt()) * area.w as f32 * 0.16) as u16;
            let edge = 1 + inward.min(spare);
            let x = if col < cols {
                area.x + edge + col as u16 * (w + 1)
            } else {
                area.x + area.w - edge - (per_row - col) as u16 * (w + 1) + 1
            };
            Rect { x, y, w, h }
        })
        .collect();
    Layout { cards, per_page: per_row * ((area.h + 1) / (h + 1)) as usize }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_never_overlap_and_stay_inside() {
        for w in [10u16, 40, 60, 80, 100, 133, 200, 300] {
            for h in [4u16, 10, 16, 24, 40, 55, 90] {
                for n in 0..50 {
                    let area = Rect { x: 0, y: 2, w, h: h - 3 };
                    let l = arrange(n, area);
                    assert!(l.cards.len() == n.min(l.per_page));
                    for (i, a) in l.cards.iter().enumerate() {
                        assert!(a.x + a.w <= w && a.y >= area.y && a.y + a.h <= area.y + area.h, "{w}x{h} n{n}: {a:?}");
                        for b in &l.cards[..i] {
                            assert!(a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y, "{w}x{h} n{n}: {a:?} {b:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_few_agents_leave_the_core_in_view() {
        for (w, h, n) in [(200, 50, 8), (120, 36, 6), (80, 24, 4)] {
            let l = arrange(n, Rect { x: 0, y: 2, w, h: h - 3 });
            let mid = w / 2;
            assert!(l.cards.iter().all(|c| c.x + c.w < mid - w / 10 || c.x > mid + w / 10), "{w}x{h}: {:?}", l.cards);
        }
    }

    #[test]
    fn fewer_agents_get_larger_cards() {
        let size = |n| arrange(n, Rect { x: 0, y: 2, w: 200, h: 50 }).cards[0].w;
        assert!(size(2) > size(10) && size(10) >= size(20));
    }

    #[test]
    fn a_crowd_uses_all_the_room_there_is() {
        let l = fill(100, Rect { x: 0, y: 2, w: 200, h: 45 });
        assert_eq!(l.cards.len(), 100);
        assert!(l.cards.iter().all(|c| c.h >= 4 && c.w >= 18), "{:?}", l.cards[0]);
        let bottom = l.cards.iter().map(|c| c.y + c.h).max().unwrap();
        assert!(bottom >= 40, "{bottom}");
        // Too many even for the smallest: pages.
        let l = fill(500, Rect { x: 0, y: 2, w: 200, h: 45 });
        assert!(l.per_page == 11 * 15 && l.cards.len() == l.per_page && l.cards[0].h == 3);
    }

    #[test]
    fn order_reads_left_to_right_then_down() {
        let l = arrange(4, Rect { x: 0, y: 2, w: 120, h: 40 }).cards;
        assert!(l[0].x < l[1].x && l[0].y == l[1].y && l[2].y > l[0].y && l[2].x < l[3].x);
    }
}
