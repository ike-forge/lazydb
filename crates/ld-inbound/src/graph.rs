//! A plan's graph: the domain draws it whole, this crops it to the panel with
//! the selected node in view.

use ld_domain::plan::{BOX_H, Placed};
use ld_domain::style::Segment;
use ratatui::Frame;
use ratatui::layout::Rect;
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
    selected: Option<Placed>,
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
