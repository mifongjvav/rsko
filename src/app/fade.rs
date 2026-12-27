//! Fade-in tracking for newly displayed terminal text.
//!
//! The tracker keeps a snapshot of the currently visible active-grid rows
//! (keyed by absolute line number, so rows keep their identity while smooth
//! output scrolling shifts them). When a cell changes from blank to text (or
//! its text/attributes change), its birth time is recorded and the renderer
//! eases its alpha from 0 to 1 over `ui.text_fade_ms`. Cells that are erased
//! or that belong to scrollback history are never faded.
//!
//! SPDX-License-Identifier: MPL-2.0

use std::collections::HashMap;
use std::time::Instant;

use crate::term::cell::Cell;

struct FadeRow {
    cells: Vec<Cell>,
    /// `Some(t)` while the cell is fading in from `t`; `None` = fully visible.
    born: Vec<Option<Instant>>,
}

pub struct TextFade {
    rows: HashMap<usize, FadeRow>,
    primed: bool,
    last_change: Option<Instant>,
}

impl TextFade {
    pub fn new() -> Self {
        Self {
            rows: HashMap::new(),
            primed: false,
            last_change: None,
        }
    }

    /// Forget all snapshots. The next update primes without fading existing
    /// text (used after resizes, epoch switches, alternate screen, scrollback).
    pub fn reset(&mut self) {
        self.rows.clear();
        self.primed = false;
        self.last_change = None;
    }

    /// True while any recorded cell is still within the fade-in window.
    pub fn is_active(&self, now: Instant, fade_ms: u64) -> bool {
        if fade_ms == 0 {
            return false;
        }
        self.last_change
            .map(|t| now.saturating_duration_since(t).as_millis() < fade_ms as u128)
            .unwrap_or(false)
    }

    /// Snapshot the given active-grid rows `(abs_line, cells)` and record
    /// birth times for cells that changed to visible content.
    pub fn update<'a, I>(&mut self, active: I, now: Instant, fade_ms: u64)
    where
        I: IntoIterator<Item = (usize, &'a [Cell])>,
    {
        if fade_ms == 0 {
            self.reset();
            return;
        }
        let fade = self.primed;
        let mut seen: Vec<usize> = Vec::with_capacity(64);
        let mut changed = false;
        for (abs, cells) in active {
            seen.push(abs);
            let mut record = |row: &mut FadeRow, i: usize, new: Cell| {
                if row.cells[i] != new {
                    row.cells[i] = new;
                    if fade && !new.is_default_blank() {
                        row.born[i] = Some(now);
                        changed = true;
                    } else {
                        row.born[i] = None;
                    }
                }
            };
            match self.rows.get_mut(&abs) {
                Some(row) if row.cells.len() == cells.len() => {
                    for (i, &cell) in cells.iter().enumerate() {
                        record(row, i, cell);
                    }
                }
                _ => {
                    let mut born = Vec::with_capacity(cells.len());
                    for &cell in cells {
                        let b = if fade && !cell.is_default_blank() {
                            changed = true;
                            Some(now)
                        } else {
                            None
                        };
                        born.push(b);
                    }
                    self.rows.insert(
                        abs,
                        FadeRow {
                            cells: cells.to_vec(),
                            born,
                        },
                    );
                }
            }
        }
        self.rows.retain(|abs, _| seen.contains(abs));
        if changed {
            self.last_change = Some(now);
        }
        self.primed = true;
    }

    /// Fade-in alpha for a cell: 1.0 unless it was recently born.
    pub fn alpha(&self, abs: usize, col: usize, now: Instant, fade_ms: f32) -> f32 {
        if fade_ms <= 0.0 {
            return 1.0;
        }
        let Some(row) = self.rows.get(&abs) else {
            return 1.0;
        };
        let Some(Some(born)) = row.born.get(col) else {
            return 1.0;
        };
        let elapsed = now.saturating_duration_since(*born).as_secs_f32();
        let t = (elapsed / (fade_ms / 1000.0)).clamp(0.0, 1.0);
        if t >= 1.0 {
            1.0
        } else {
            1.0 - (1.0 - t).powi(3)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn new_cells_fade_in_and_erases_do_not() {
        let blank = Cell::blank();
        let mut text = Cell::blank();
        text.ch = 'x';
        let t0 = Instant::now();
        let mut fade = TextFade::new();
        // First snapshot primes without fading existing content.
        fade.update([(10usize, &[blank, blank][..])], t0, 70);
        assert!(!fade.is_active(t0, 70));
        assert_eq!(fade.alpha(10, 0, t0, 70.0), 1.0);

        // A cell changing from blank to text starts fading in.
        let t1 = t0 + Duration::from_millis(10);
        fade.update([(10usize, &[text, blank][..])], t1, 70);
        assert!(fade.is_active(t1, 70));
        assert_eq!(fade.alpha(10, 0, t1, 70.0), 0.0);
        let mid = fade.alpha(10, 0, t1 + Duration::from_millis(30), 70.0);
        assert!(mid > 0.5 && mid < 1.0, "mid={mid}");
        assert_eq!(fade.alpha(10, 0, t1 + Duration::from_millis(70), 70.0), 1.0);
        assert!(!fade.is_active(t1 + Duration::from_millis(80), 70));
        // Untouched neighbouring cell stays fully visible.
        assert_eq!(fade.alpha(10, 1, t1, 70.0), 1.0);

        // Erasing text back to blank is instant, not a fade-in.
        let t2 = t1 + Duration::from_millis(20);
        fade.update([(10usize, &[blank, blank][..])], t2, 70);
        assert_eq!(fade.alpha(10, 0, t2, 70.0), 1.0);
    }

    #[test]
    fn new_rows_fade_only_after_priming_and_reset_disables() {
        let blank = Cell::blank();
        let mut text = Cell::blank();
        text.ch = 'a';
        let t0 = Instant::now();
        let mut fade = TextFade::new();
        fade.update([(5usize, &[blank][..])], t0, 80);
        // A brand new visible line containing text fades in.
        let t1 = t0 + Duration::from_millis(5);
        fade.update([(5usize, &[blank][..]), (6usize, &[text][..])], t1, 80);
        assert_eq!(fade.alpha(6, 0, t1, 80.0), 0.0);
        assert!(fade.is_active(t1, 80));
        // Reset primes existing content again without fading.
        fade.reset();
        let t2 = t1 + Duration::from_millis(20);
        fade.update([(6usize, &[text][..])], t2, 80);
        assert_eq!(fade.alpha(6, 0, t2, 80.0), 1.0);
        assert!(!fade.is_active(t2, 80));
    }
}
