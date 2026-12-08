//! A hand-written, asset-free mock renderer for the UI display list.
//!
//! It maps a [`Scene`] onto a character grid at a fixed cell size, which makes
//! a layout inspectable in a test or a terminal without a GPU, a font or any
//! image. Nothing here is a real renderer and it draws no game assets: plates
//! become characters, glyphs are copied cell by cell, and a long label is cut
//! at the edge of its rectangle. It exists as the offline mock render input for
//! the UI slice.

use super::layout::Rect;
use super::scene::{Align, Scene, Style};

/// The character a plate outline is drawn with, or `None` for glyph-only
/// styles. The backdrop is left blank so the menu reads clearly.
fn plate_char(style: Style) -> Option<char> {
    match style {
        Style::Panel => Some(':'),
        Style::ButtonIdle => Some('.'),
        Style::ButtonHover => Some('-'),
        Style::ButtonPressed => Some('='),
        Style::Backdrop | Style::Heading | Style::Label | Style::Value => None,
    }
}

/// Inclusive cell bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cells {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Cells {
    fn width(&self) -> usize {
        self.right - self.left + 1
    }
}

/// Map a pixel rectangle onto the grid, clamped to it. `cols` and `rows` are
/// non-zero by construction.
fn cells_of(rect: Rect, cols: usize, rows: usize) -> Option<Cells> {
    let last_col = cols.saturating_sub(1) as f32;
    let last_row = rows.saturating_sub(1) as f32;
    let clamp = |value: f32, last: f32| -> usize {
        if value.is_finite() {
            value.clamp(0.0, last) as usize
        } else {
            0
        }
    };
    let cells = Cells {
        left: clamp(rect.x, last_col),
        top: clamp(rect.y, last_row),
        right: clamp(rect.right(), last_col),
        bottom: clamp(rect.bottom(), last_row),
    };
    (cells.right >= cells.left && cells.bottom >= cells.top).then_some(cells)
}

fn outline(grid: &mut [Vec<char>], cells: Cells, ch: char) {
    for (row, line) in grid
        .iter_mut()
        .enumerate()
        .take(cells.bottom + 1)
        .skip(cells.top)
    {
        let edge_row = row == cells.top || row == cells.bottom;
        for (col, cell) in line
            .iter_mut()
            .enumerate()
            .take(cells.right + 1)
            .skip(cells.left)
        {
            if edge_row || col == cells.left || col == cells.right {
                *cell = ch;
            }
        }
    }
}

fn place(grid: &mut [Vec<char>], cells: Cells, text: &str, align: Align) {
    let glyphs: Vec<char> = text.chars().take(cells.width()).collect();
    let start = match align {
        Align::Start => cells.left + 1,
        Align::Center => cells.left + cells.width().saturating_sub(glyphs.len()) / 2,
        Align::End => (cells.right + 1).saturating_sub(glyphs.len()),
    };
    let row = (cells.top + cells.bottom) / 2;
    for (offset, glyph) in glyphs.iter().enumerate() {
        let col = start.saturating_add(offset);
        if col >= cells.left && col <= cells.right {
            grid[row][col] = *glyph;
        }
    }
}

/// Draw `scene` into a `cols` by `rows` character grid.
///
/// Returns one string per grid row joined by newlines, or an empty string if
/// the grid is empty.
pub fn render_ascii(scene: &Scene, cols: usize, rows: usize) -> String {
    if cols == 0 || rows == 0 {
        return String::new();
    }
    let mut grid = vec![vec![' '; cols]; rows];
    let sx = cols as f32 / scene.size.width.max(1.0);
    let sy = rows as f32 / scene.size.height.max(1.0);

    for item in &scene.items {
        let Some(cells) = cells_of(item.rect.scaled(sx, sy), cols, rows) else {
            continue;
        };
        if let Some(ch) = plate_char(item.style) {
            outline(&mut grid, cells, ch);
        }
        if let Some(text) = item.text.as_deref() {
            place(&mut grid, cells, text, item.align);
        }
    }

    let mut out = String::new();
    for (index, row) in grid.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.extend(row.iter());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::{Action, Button, InputEvent, Key, Menu, MouseButton, Options, Size, Target};
    use super::*;

    fn menu() -> Menu {
        Menu::new(Size {
            width: 1280.0,
            height: 720.0,
        })
    }

    fn hover(menu: &mut Menu, target: Target) {
        let point = menu
            .layout()
            .rect_of(target)
            .expect("target is laid out")
            .center();
        menu.handle(InputEvent::PointerMoved {
            x: point.x,
            y: point.y,
        });
        assert_eq!(menu.hovered(), Some(target));
    }

    #[test]
    fn title_screen_renders_its_rows() {
        let text = render_ascii(&menu().scene(), 100, 40);
        for label in ["Lithicraft", "Play", "Settings", "Quit"] {
            assert!(text.contains(label), "missing {label:?} in:\n{text}");
        }
        assert!(text.contains(':'), "no panel plate in:\n{text}");
        // Focus starts on Play, so its plate is highlighted and the others are not.
        let play = text
            .lines()
            .find(|line| line.contains("Play"))
            .expect("play row is drawn");
        assert!(
            play.contains('-'),
            "focused row should be highlighted:\n{text}"
        );
        let settings = text
            .lines()
            .find(|line| line.contains("Settings"))
            .expect("settings row is drawn");
        assert!(
            !settings.contains('-'),
            "unfocused row should be plain:\n{text}"
        );
    }

    #[test]
    fn hover_and_press_show_in_the_mock() {
        let mut menu = menu();
        hover(&mut menu, Target::Button(Button::Play));
        assert!(
            render_ascii(&menu.scene(), 100, 40).contains('-'),
            "hover should draw a highlighted plate"
        );

        menu.handle(InputEvent::PointerButton {
            button: MouseButton::Primary,
            pressed: true,
        });
        assert!(
            render_ascii(&menu.scene(), 100, 40).contains('='),
            "holding a button should draw a pressed plate"
        );
    }

    #[test]
    fn options_render_their_values() {
        let mut menu = menu();
        menu.handle(InputEvent::Key {
            key: Key::Down,
            pressed: true,
        });
        menu.handle(InputEvent::Key {
            key: Key::Enter,
            pressed: true,
        });
        let text = render_ascii(&menu.scene(), 100, 40);
        assert!(text.contains("Fullscreen"), "missing option row:\n{text}");
        assert!(text.contains("Off"), "missing fullscreen value:\n{text}");
        assert!(text.contains("70"), "missing field of view value:\n{text}");

        assert_eq!(
            menu.handle(InputEvent::Key {
                key: Key::Enter,
                pressed: true
            }),
            Some(Action::OptionsChanged(Options {
                fullscreen: true,
                ..Options::default()
            }))
        );
        assert!(render_ascii(&menu.scene(), 100, 40).contains("On"));
    }

    #[test]
    fn empty_grid_is_empty_text() {
        assert_eq!(render_ascii(&menu().scene(), 0, 10), "");
        assert_eq!(render_ascii(&menu().scene(), 10, 0), "");
    }
}
