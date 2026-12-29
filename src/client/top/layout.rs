//! Where the cards go: on both sides of the core, as large as the crowd allows.

use crate::layout::Rect;

pub struct Layout {
    pub cards: Vec<Rect>,
    pub per_page: usize,
    /// The cards fill the whole width.
    pub crowded: bool,
}

/// Rows kept free below a crowd.
pub const QUEUE_ROWS: u16 = 7;

/// Card sizes, best first.
const SIZES: [(u16, u16); 7] = [(52, 15), (44, 12), (36, 9), (30, 7), (26, 5), (22, 4), (18, 3)];

/// Places up to a page of `n` cards. While they fit, they stay at the sides and leave the
/// middle third to the core.
pub fn arrange(n: usize, area: Rect) -> Layout {
    let l = place(n, area);
    // Without a free middle, the queue gets the rows at the bottom.
    if l.crowded && area.h >= 20 {
        return place(n, Rect { h: area.h - QUEUE_ROWS, ..area });
    }
    l
}

fn place(n: usize, area: Rect) -> Layout {
    let side = (area.w - area.w / 3) / 2;
    for (w, h) in SIZES {
        let cols = (side.saturating_sub(1) / (w + 1)) as usize;
        let rows = ((area.h + 1) / (h + 1)) as usize;
        if cols * rows * 2 >= n {
            return beside(n, area, side, (w, h), cols);
        }
    }
    let (w, h) = SIZES[4..].iter().copied().find(|(w, h)| grid(area, (*w, *h)).0 * grid(area, (*w, *h)).1 >= n).unwrap_or((18.min(area.w), 3.min(area.h)));
    let (cols, rows) = grid(area, (w, h));
    let per_page = cols * rows;
    let free = area.w - (cols as u16 * w).min(area.w);
    let cards = (0..n.min(per_page))
        .map(|i| {
            let (c, r) = ((i % cols) as u16, (i / cols) as u16);
            Rect { x: area.x + c * w + free * (c + 1) / (cols as u16 + 1), y: area.y + r * h, w, h }
        })
        .collect();
    Layout { cards, per_page, crowded: true }
}

fn grid(area: Rect, (w, h): (u16, u16)) -> (usize, usize) {
    (area.w.checked_div(w).unwrap_or(0) as usize, area.h.checked_div(h).unwrap_or(0) as usize)
}

fn beside(n: usize, area: Rect, side: u16, (w, h): (u16, u16), cols: usize) -> Layout {
    let per_row = cols * 2;
    if n == 0 {
        return Layout { cards: Vec::new(), per_page: per_row.max(1), crowded: false };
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
    Layout { cards, per_page: per_row * ((area.h + 1) / (h + 1)) as usize, crowded: false }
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
    fn order_reads_left_to_right_then_down() {
        let l = arrange(4, Rect { x: 0, y: 2, w: 120, h: 40 }).cards;
        assert!(l[0].x < l[1].x && l[0].y == l[1].y && l[2].y > l[0].y && l[2].x < l[3].x);
    }
}
