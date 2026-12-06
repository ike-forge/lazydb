//! A plan's graph: the domain draws it whole, this crops it to the panel with
//! the selected node in view.

use ld_domain::plan::{BOX_H, Pan, Placed, Veil};
use ld_domain::style::Segment;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::body::Extent;
use crate::theme::Theme;

/// What was drawn: the extents for the scrollbars and where each box landed.
pub(crate) struct Drawn {
    pub(crate) rows: Extent,
    pub(crate) columns: Extent,
    pub(crate) nodes: Vec<NodeAt>,
}

/// A box in frame coordinates, cut to the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NodeAt {
    pub(crate) area: Rect,
    /// A [`ld_domain::plan::Plan::flat`] index.
    pub(crate) node: usize,
}

pub(crate) struct Canvas<'a> {
    pub(crate) lines: &'a [Vec<Segment>],
    pub(crate) boxes: &'a [Placed],
    pub(crate) pan: Pan,
    pub(crate) veil: Option<Veil>,
}

pub(crate) fn render(frame: &mut Frame, area: Rect, canvas: &Canvas, theme: Theme) -> Drawn {
    let lines = canvas.lines;
    let width = lines
        .iter()
        .map(|line| {
            line.iter()
                .map(|segment| segment.text.chars().count())
                .sum()
        })
        .max()
        .unwrap_or(0);
    // The domain clamps against the last frame's size; this one may be
    // smaller.
    let left = canvas
        .pan
        .left
        .min(width.saturating_sub(usize::from(area.width)));
    let top = canvas
        .pan
        .top
        .min(lines.len().saturating_sub(usize::from(area.height)));
    let shown: Vec<Line> = lines
        .iter()
        .skip(top)
        .take(usize::from(area.height))
        .map(|line| cropped(line, left, usize::from(area.width), theme))
        .collect();
    frame.render_widget(Paragraph::new(shown), area);
    if let Some(veil) = canvas.veil {
        veiled(frame, area, left, veil, theme);
    }

    Drawn {
        rows: Extent {
            position: top,
            total: lines.len(),
            visible: usize::from(area.height),
        },
        columns: Extent {
            position: left,
            total: width,
            visible: usize::from(area.width),
        },
        nodes: nodes(canvas.boxes, area, (left, top)),
    }
}

/// Only the boxes at least partly in view.
fn nodes(boxes: &[Placed], area: Rect, (left, top): (usize, usize)) -> Vec<NodeAt> {
    let view = |start: usize, origin: usize, along: u16| {
        u16::try_from(start.saturating_sub(origin))
            .unwrap_or(u16::MAX)
            .saturating_add(along)
    };

    boxes
        .iter()
        .enumerate()
        .filter_map(|(node, placed)| {
            let (right, bottom) = (placed.x + placed.width, placed.y + BOX_H);
            if right <= left || bottom <= top {
                return None;
            }
            let x = view(placed.x, left, area.x);
            let y = view(placed.y, top, area.y);
            let drawn = Rect::new(
                x,
                y,
                view(right, left, area.x).saturating_sub(x),
                view(bottom, top, area.y).saturating_sub(y),
            )
            .intersection(area);
            (!drawn.is_empty()).then_some(NodeAt { area: drawn, node })
        })
        .collect()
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
                    &Canvas {
                        lines: std::slice::from_ref(&line),
                        boxes: &[],
                        pan: Pan::ORIGIN,
                        veil: Some(veil),
                    },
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
    fn a_box_lands_where_the_pan_put_it_and_one_out_of_view_is_not_clickable() {
        let boxes = [
            Placed {
                x: 0,
                y: 0,
                width: 16,
            },
            Placed {
                x: 19,
                y: 6,
                width: 16,
            },
        ];

        let nodes = nodes(&boxes, Rect::new(10, 2, 20, 8), (20, 3));

        assert_eq!(
            nodes,
            [NodeAt {
                area: Rect::new(10, 5, 15, 5),
                node: 1
            }],
            "cut at the panel's left edge; the root sits wholly left of the view"
        );
        assert_eq!(
            super::nodes(&boxes, Rect::new(10, 2, 20, 8), (0, 0))[1].area,
            Rect::new(29, 8, 1, 2),
            "and at its right and bottom edges"
        );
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
