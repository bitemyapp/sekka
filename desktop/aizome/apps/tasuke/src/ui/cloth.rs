//! Tasuke's own marks: its icon drawn small, and the cloth its first page
//! opens on. The cloth is indigo, sewn in hitomezashi 一目刺し, where every
//! line of a grid is one running stitch that starts either on the front of
//! the cloth or on the back; which lines start where makes the figure.
//! Each weekday has a figure of its own.
//!
//! These keep their colours in every theme, as the icon does.

use aizome_kit::prelude::*;
use aizome_kit::sidestep_ui::Canvas;

/// Ai 藍, and the dye's lighter steps.
pub(super) const AI: u32 = 0x24346a;
pub(super) const KAMENOZOKI: u32 = 0xa9c4ff;
pub(super) const SNOW: u32 = 0xeef1ff;

/// The icon, `28 × 28`: a sheet of paper saying three squares, the middle
/// one amber. Drawn on whole points; the launcher's has finer steps.
pub(super) fn mark() -> Element<crate::app::Msg> {
    canvas((), |c: &mut Canvas, _, (), _| {
        let mut fill = |x0: f64, y0: f64, x1: f64, y1: f64, hex: u32| {
            c.fill_rect(Rect::new(x0, y0, x1, y1), Color::hex(hex));
        };
        fill(0.0, 0.0, 28.0, 28.0, 0x0b0c12);
        fill(1.0, 1.0, 27.0, 27.0, 0x3d59a1);
        fill(1.0, 1.0, 27.0, 2.0, 0x6480c4);
        fill(4.0, 6.0, 24.0, 19.0, 0xe6e9f7);
        fill(6.0, 19.0, 11.0, 20.0, 0xe6e9f7);
        fill(6.0, 20.0, 10.0, 21.0, 0xe6e9f7);
        fill(6.0, 21.0, 9.0, 22.0, 0xe6e9f7);
        fill(6.0, 22.0, 8.0, 23.0, 0xe6e9f7);
        fill(7.0, 11.0, 11.0, 15.0, 0x4a67b3);
        fill(12.0, 11.0, 16.0, 15.0, 0xe0af68);
        fill(17.0, 11.0, 21.0, 15.0, 0x4a67b3);
    })
    .width(28.0)
    .height(28.0)
    .into()
}

/// Where each line of the grid starts: on the front of the cloth (1) or on
/// the back (0), the lines down and then the lines across.
const FIGURES: [(&[u8], &[u8]); 7] = [
    // Persimmon flowers.
    (&[1, 0, 1, 1, 0, 1, 0, 0], &[1, 0, 1, 1, 0, 1, 0, 0]),
    // Steps.
    (&[1, 0], &[1, 1, 0, 0]),
    // Mountains.
    (&[1, 0, 0, 1], &[0, 1]),
    // Linked crosses.
    (&[1, 1, 0], &[1, 1, 0]),
    // Rice measures, one in another.
    (&[0, 1, 0, 1, 1, 0, 1, 0], &[0, 1, 0, 1, 1, 0, 1, 0]),
    // Lightning.
    (&[1, 1, 0, 0], &[1, 1, 0, 0]),
    // Ten crosses.
    (&[1, 0, 0], &[1, 0, 0]),
];

/// A stitch's length on the grid, and its thickness.
const CELL: f64 = 12.0;
const THREAD: f64 = 1.5;

/// The cloth on `day` (Monday 0), filling what it's given. The figure
/// comes up out of the plain cloth towards the right, clear of the words.
pub(super) fn cloth(day: usize) -> Element<crate::app::Msg> {
    canvas(day % FIGURES.len(), |c: &mut Canvas, r: Rect, day: &usize, _| {
        c.fill_rect(r, Color::hex(AI));
        let (down, across) = FIGURES[*day];
        let shade = |x: f64| {
            let along = ((x / r.width() - 0.18) / 0.82).clamp(0.0, 1.0);
            Color::hex(KAMENOZOKI).with_alpha((0.05 + 0.40 * along * along) as f32)
        };
        let (columns, rows) = ((r.width() / CELL) as usize + 1, (r.height() / CELL) as usize + 1);
        // From the right edge, so the figure there is whole at any width.
        let left = (r.width() % CELL) - CELL / 2.0;
        for i in 0..=columns {
            let from = r.width() - CELL / 2.0 - i as f64 * CELL;
            for j in 0..=rows {
                if (j + usize::from(down[i % down.len()])) % 2 == 0 {
                    let y = j as f64 * CELL;
                    c.fill_rect(
                        Rect::new(from - THREAD / 2.0, y + 1.5, from + THREAD / 2.0, y + CELL - 1.5),
                        shade(from),
                    );
                }
            }
        }
        for j in 0..=rows {
            let y = j as f64 * CELL;
            for i in 0..=columns {
                if (i + usize::from(across[j % across.len()])) % 2 == 0 {
                    let x = r.width() - CELL / 2.0 - (i + 1) as f64 * CELL;
                    if x + CELL > left {
                        c.fill_rect(
                            Rect::new(x + 1.5, y - THREAD / 2.0, x + CELL - 1.5, y + THREAD / 2.0),
                            shade(x + CELL / 2.0),
                        );
                    }
                }
            }
        }
    })
    .width(Fill)
    .height(Fill)
    .into()
}
