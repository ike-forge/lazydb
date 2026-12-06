//! Read-only text in Results: highlighted lines, a point cursor, a `v`/`V`
//! selection. Lines do not wrap; the view scrolls sideways to the cursor.

use ld_domain::style::Token;
use ld_domain::text::Point;
use ld_domain::view::{PanelBody, TextLine, TextMark};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::body::{Body, Extent, Unit};
use crate::theme::Theme;

struct TextView<'a> {
    lines: &'a [TextLine],
    offset: usize,
    total: usize,
    cursor: Point,
    marked: Option<TextMark>,
    focused: bool,
}

/// The fewest columns scrolled that keep the cursor's in view.
const fn left(cursor: usize, width: usize) -> usize {
    (cursor + 1).saturating_sub(width)
}

/// `None` for any other body. A click names a line, as a row.
pub(crate) fn render(
    frame: &mut Frame,
    area: Rect,
    body: &PanelBody,
    focused: bool,
    theme: Theme,
) -> Option<Body> {
    let PanelBody::Text {
        lines,
        offset,
        total,
        cursor,
        marked,
    } = body
    else {
        return None;
    };
    let view = &TextView {
        lines,
        offset: *offset,
        total: *total,
        cursor: *cursor,
        marked: *marked,
        focused,
    };
    let width = usize::from(area.width);
    let left = left(view.cursor.column, width);
    let shown: Vec<Line> = view
        .lines
        .iter()
        .take(usize::from(area.height))
        .enumerate()
        .map(|(at, line)| styled(line, view.offset + at, left, width, view, theme))
        .collect();
    frame.render_widget(Paragraph::new(shown), area);

    let widest = view
        .lines
        .iter()
        .map(|line| {
            line.segments
                .iter()
                .map(|segment| segment.text.chars().count())
                .sum()
        })
        .max()
        .unwrap_or(0);
    Some(Body {
        extent: Extent {
            position: view.offset,
            total: view.total,
            visible: usize::from(area.height),
        },
        columns: Some(Extent {
            position: left,
            total: widest,
            visible: width,
        }),
        bands: Vec::new(),
        marks: Vec::new(),
        unit: Unit::Rows { header: 0 },
        selection: ld_domain::viewport::Span::default(),
    })
}

/// Per character, so the cursor, the selection and the matches can each
/// cut through a highlighted token.
fn styled(
    line: &TextLine,
    index: usize,
    left: usize,
    width: usize,
    view: &TextView,
    theme: Theme,
) -> Line<'static> {
    let mut cells: Vec<(char, Style)> = line
        .segments
        .iter()
        .flat_map(|segment| {
            let style = segment
                .token
                .map(|token| theme.style(token))
                .unwrap_or_default();
            segment.text.chars().map(move |c| (c, style))
        })
        .collect();
    let on_cursor = index == view.cursor.line;
    // A cursor on an empty line still shows.
    if on_cursor && view.focused && cells.len() <= view.cursor.column {
        cells.resize(view.cursor.column + 1, (' ', Style::default()));
    }

    let marked = view.marked.and_then(|mark| {
        let token = if mark.flash {
            Token::Flash
        } else {
            Token::Ranged
        };
        Some((mark.stretch.on(index)?, theme.style(token)))
    });
    let line_style = if on_cursor && view.focused {
        theme.style(Token::Selected)
    } else {
        Style::default()
    };

    for (column, (_, style)) in cells.iter_mut().enumerate() {
        *style = line_style.patch(*style);
        if line.matches.iter().any(|range| range.contains(&column)) {
            *style = style.patch(theme.style(Token::Match));
        }
        if let Some((range, mark)) = &marked
            && range.contains(&column)
        {
            *style = style.patch(*mark);
        }
        if on_cursor && view.focused && column == view.cursor.column {
            *style = style.patch(theme.style(Token::SelectedCell));
        }
    }

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut run = String::new();
    let mut run_style = None;
    for (c, style) in cells.into_iter().skip(left).take(width) {
        if run_style != Some(style) {
            if let Some(previous) = run_style {
                spans.push(Span::styled(std::mem::take(&mut run), previous));
            }
            run_style = Some(style);
        }
        run.push(c);
    }
    if let Some(style) = run_style {
        spans.push(Span::styled(run, style));
    }

    Line::from(spans).style(line_style)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_moves_only_once_the_cursor_would_leave_it() {
        assert_eq!(left(9, 10), 0);
        assert_eq!(left(10, 10), 1);
    }
}
