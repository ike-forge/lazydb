//! A plan's graph: the domain draws it whole, this crops it to the panel with
//! the selected node in view.

use ld_domain::plan::{BOX_H, Placed, Veil};
use ld_domain::style::Segment;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::body::Extent;
use crate::theme::Theme;

/// The fewest steps from the origin that bring `selected` fully in, or its
/// near edge where it is larger than the area.
fn offsets(selected: Option<Placed>, area: Rect) -> (usize, usize) {
    let Some(placed) = selected else {
        return (0, 0);
    };
    let along = |start: usize, length: usize, room: u16| {
        (start + length)
            .saturating_sub(usize::from(room))
            .min(start)
    };

    (
        along(placed.x, placed.width, area.width),
        along(placed.y, BOX_H, area.height),
    )
}

/// Vertical and horizontal extents, for the scrollbars.
pub(crate) fn render(
    frame: &mut Frame,
    area: Rect,
    lines: &[Vec<Segment>],
    (selected, veil): (Option<Placed>, Option<Veil>),
    theme: Theme,
) -> (Extent, Extent) {
    let (left, top) = offsets(selected, area);
    let shown: Vec<Line> = lines
        .iter()
        .skip(top)
        .take(usize::from(area.height))
        .map(|line| cropped(line, left, usize::from(area.width), theme))
        .collect();
    frame.render_widget(Paragraph::new(shown), area);
    if let Some(veil) = veil {
        veiled(frame, area, left, veil, theme);
    }

    let width = lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|segment| segment.text.chars().count())
                .sum()
        })
        .max()
        .unwrap_or(0);
    (
        Extent {
            position: top,
            total: lines.len(),
            visible: usize::from(area.height),
        },
        Extent {
            position: left,
            total: width,
            visible: usize::from(area.width),
        },
    )
}

/// Each cell's colour blended toward the background by how much of its
/// column the veil has lifted. Without colours to blend, as over a terminal's
/// own background, a cell shows once it is half there.
fn veiled(frame: &mut Frame, area: Rect, left: usize, veil: Veil, theme: Theme) {
    let palette = theme.palette();
    let buffer = frame.buffer_mut();

    for x in area.left()..area.right() {
        let opacity = veil.opacity(left + usize::from(x - area.x));
        if opacity == 100 {
            continue;
        }
        for y in area.top()..area.bottom() {
            let cell = &mut buffer[(x, y)];
            let fg = match cell.fg {
                Color::Reset => palette.text,
                fg => fg,
            };
            match (fg, palette.base) {
                _ if opacity == 0 => {
                    cell.set_symbol(" ");
                }
                (Color::Rgb(r, g, b), Color::Rgb(br, bg, bb)) => {
                    let mix = |to: u8, from: u8| {
                        let (to, from) = (u16::from(to), u16::from(from));
                        let opacity = u16::from(opacity);
                        u8::try_from((to * opacity + from * (100 - opacity)) / 100)
                            .unwrap_or(u8::MAX)
                    };
                    cell.fg = Color::Rgb(mix(r, br), mix(g, bg), mix(b, bb));
                }
                _ if opacity < 50 => {
                    cell.set_symbol(" ");
                }
                _ => {}
            }
        }
    }
}

fn cropped(line: &[Segment], left: usize, width: usize, theme: Theme) -> Line<'static> {
    let mut skip = left;
    let mut room = width;
    let mut spans = Vec::new();

    for segment in line {
        if room == 0 {
            break;
        }
        let length = segment.text.chars().count();
        if skip >= length {
            skip -= length;
            continue;
        }
        let text: String = segment.text.chars().skip(skip).take(room).collect();
        skip = 0;
        room -= text.chars().count();
        let style = segment
            .token
            .map(|token| theme.style(token))
            .unwrap_or_default();
        spans.push(Span::styled(text, style));
    }

    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn veiled_cells(veil: Veil) -> Vec<(String, Color)> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 1)).expect("a terminal");
        let line = vec![Segment::styled(
            "x".repeat(40),
            ld_domain::style::Token::Focused,
        )];
        terminal
            .draw(|frame| {
                render(
                    frame,
                    Rect::new(0, 0, 40, 1),
                    std::slice::from_ref(&line),
                    (None, Some(veil)),
                    Theme::default(),
                );
            })
            .expect("drawn");
        let buffer = terminal.backend().buffer();
        (0..40)
            .map(|x| (buffer[(x, 0)].symbol().to_owned(), buffer[(x, 0)].fg))
            .collect()
    }

    #[test]
    fn behind_the_front_cells_fade_into_the_background() {
        let cells = veiled_cells(Veil {
            front: 30,
            soft: 16,
        });
        let full = cells[0].1;

        assert_eq!(cells[13], ("x".to_owned(), full), "wholly drawn");
        assert_eq!(cells[22].0, "x");
        assert_ne!(cells[22].1, full, "blended");
        assert_eq!(cells[30].0, " ", "not reached");
        assert_eq!(cells[39].0, " ");
    }

    #[test]
    fn a_node_in_view_moves_nothing() {
        let placed = Placed {
            x: 10,
            y: 2,
            width: 16,
        };
        assert_eq!(offsets(Some(placed), Rect::new(0, 0, 40, 10)), (0, 0));
    }

    #[test]
    fn a_node_past_the_corner_is_scrolled_just_into_view() {
        let placed = Placed {
            x: 50,
            y: 12,
            width: 16,
        };
        assert_eq!(offsets(Some(placed), Rect::new(0, 0, 40, 10)), (26, 7));
    }

    #[test]
    fn a_node_wider_than_the_panel_shows_its_left_edge() {
        let placed = Placed {
            x: 50,
            y: 0,
            width: 34,
        };
        assert_eq!(offsets(Some(placed), Rect::new(0, 0, 20, 10)), (50, 0));
    }

    #[test]
    fn a_line_is_cropped_across_its_segments() {
        let line = [Segment::plain("abc"), Segment::plain("defg")];

        let cropped = cropped(&line, 2, 3, Theme::default());

        let text: String = cropped
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect();
        assert_eq!(text, "cde");
    }
}
