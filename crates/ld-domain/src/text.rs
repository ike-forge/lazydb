//! Read-only text in Results, walked and selected as vim does: a point
//! cursor, `v` for characters, `V` for lines.

use crate::engine::Engine;
use crate::search::{Direction, Search};
use crate::selection::{Range, Ranges};
use crate::style::Segment;

/// Columns count characters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub line: usize,
    pub column: usize,
}

impl Point {
    #[must_use]
    pub const fn new(line: usize, column: usize) -> Self {
        Self { line, column }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Visual {
    #[default]
    Off,
    /// The anchor; the cursor is the other end.
    Chars(Point),
    Lines(usize),
}

/// A selection with its ends ordered, both inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stretch {
    Chars { first: Point, last: Point },
    Lines { first: usize, last: usize },
}

impl Stretch {
    /// The columns covered on `line`; `usize::MAX` ends a range at the line's
    /// end.
    #[must_use]
    pub fn on(self, line: usize) -> Option<std::ops::Range<usize>> {
        match self {
            Self::Lines { first, last } => (first..=last).contains(&line).then_some(0..usize::MAX),
            Self::Chars { first, last } if (first.line..=last.line).contains(&line) => {
                let start = if line == first.line { first.column } else { 0 };
                let end = if line == last.line {
                    last.column + 1
                } else {
                    usize::MAX
                };
                Some(start..end)
            }
            Self::Chars { .. } => None,
        }
    }

    #[must_use]
    pub fn ranges(self) -> Ranges {
        Ranges::of(self.lines())
    }

    #[must_use]
    pub const fn lines(self) -> Range {
        match self {
            Self::Chars { first, last } => Range::new(first.line, last.line),
            Self::Lines { first, last } => Range::new(first, last),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punctuation,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punctuation
    }
}

/// The line under the cursor is the panel's [`Cursor`](crate::viewport::Cursor),
/// so row motions, paging and scrolling are the grid's; this holds the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextPage {
    lines: Vec<String>,
    highlighted: Vec<Vec<Segment>>,
    /// Wanted, not clamped: `j` over a short line and on keeps it, as in vim.
    column: usize,
    visual: Visual,
}

impl TextPage {
    #[must_use]
    pub fn new(engine: Engine, lines: Vec<String>) -> Self {
        let highlighted = crate::sql::highlight(engine, &lines.join("\n"));
        Self {
            lines,
            highlighted,
            column: 0,
            visual: Visual::Off,
        }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.lines.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    #[must_use]
    pub fn highlighted(&self) -> &[Vec<Segment>] {
        &self.highlighted
    }

    fn width(&self, line: usize) -> usize {
        self.lines.get(line).map_or(0, |text| text.chars().count())
    }

    /// On a character, or column 0 of an empty line.
    #[must_use]
    pub fn point(&self, line: usize) -> Point {
        Point::new(line, self.column.min(self.width(line).saturating_sub(1)))
    }

    pub fn set_column(&mut self, column: usize) {
        self.column = column;
    }

    pub fn left(&mut self, line: usize) {
        self.column = self.point(line).column.saturating_sub(1);
    }

    pub fn right(&mut self, line: usize) {
        self.column = (self.point(line).column + 1).min(self.width(line).saturating_sub(1));
    }

    pub const fn line_start(&mut self) {
        self.column = 0;
    }

    /// Sticks to the end on every line after, as `$` does.
    pub const fn line_end(&mut self) {
        self.column = usize::MAX;
    }

    /// Each character from `from` on, with a space between lines.
    fn forwards(&self, from: Point) -> impl Iterator<Item = (Point, Class)> + '_ {
        (from.line..self.lines.len()).flat_map(move |line| {
            let skip = if line == from.line { from.column } else { 0 };
            self.lines[line]
                .chars()
                .enumerate()
                .skip(skip)
                .map(move |(column, c)| (Point::new(line, column), class(c)))
                .chain(std::iter::once((
                    Point::new(line, self.width(line)),
                    Class::Space,
                )))
        })
    }

    /// Each character before `from`, nearest first, with a space between lines.
    fn backwards(&self, from: Point) -> impl Iterator<Item = (Point, Class)> + '_ {
        (0..=from.line.min(self.lines.len().saturating_sub(1)))
            .rev()
            .flat_map(move |line| {
                let chars: Vec<char> = self.lines[line].chars().collect();
                let end = if line == from.line {
                    from.column.min(chars.len())
                } else {
                    chars.len()
                };
                (0..end)
                    .rev()
                    .map(move |column| (Point::new(line, column), class(chars[column])))
                    .chain((line > 0).then(|| (Point::new(line - 1, usize::MAX), Class::Space)))
            })
    }

    /// vim's `w`: `None` past the last word.
    #[must_use]
    pub fn next_word(&self, from: Point) -> Option<Point> {
        let mut walk = self.forwards(from).peekable();
        let (_, start) = walk.next()?;
        if start != Class::Space {
            while walk.next_if(|(_, class)| *class == start).is_some() {}
        }
        walk.find(|(_, class)| *class != Class::Space)
            .map(|(point, _)| point)
    }

    /// vim's `b`: `None` before the first word.
    #[must_use]
    pub fn previous_word(&self, from: Point) -> Option<Point> {
        let mut walk = self
            .backwards(from)
            .skip_while(|(_, class)| *class == Class::Space)
            .peekable();
        let (mut at, word) = walk.next()?;
        while let Some((point, _)) = walk.next_if(|(_, class)| *class == word) {
            at = point;
        }
        Some(at)
    }

    #[must_use]
    pub const fn visual(&self) -> Visual {
        self.visual
    }

    /// `v` over a character selection ends it, as does `V` over lines; the
    /// other key switches kind and keeps the anchor.
    pub fn toggle_chars(&mut self, at: Point) {
        self.visual = match self.visual {
            Visual::Chars(_) => Visual::Off,
            Visual::Lines(anchor) => Visual::Chars(Point::new(anchor, at.column)),
            Visual::Off => Visual::Chars(at),
        };
    }

    pub fn toggle_lines(&mut self, at: Point) {
        self.visual = match self.visual {
            Visual::Lines(_) => Visual::Off,
            Visual::Chars(anchor) => Visual::Lines(anchor.line),
            Visual::Off => Visual::Lines(at.line),
        };
    }

    /// `false` when there was none.
    pub fn end_visual(&mut self) -> bool {
        std::mem::take(&mut self.visual) != Visual::Off
    }

    /// The anchor may sit past a line's end after `$`: clamped here.
    #[must_use]
    pub fn stretch(&self, at: Point) -> Option<Stretch> {
        match self.visual {
            Visual::Off => None,
            Visual::Lines(anchor) => Some(Stretch::Lines {
                first: anchor.min(at.line),
                last: anchor.max(at.line),
            }),
            Visual::Chars(anchor) => {
                let anchor = Point::new(
                    anchor.line,
                    anchor.column.min(self.width(anchor.line).saturating_sub(1)),
                );
                Some(Stretch::Chars {
                    first: anchor.min(at),
                    last: anchor.max(at),
                })
            }
        }
    }

    /// The selection, or the cursor's line.
    #[must_use]
    pub fn yanked(&self, at: Point) -> (String, Stretch) {
        let stretch = self.stretch(at).unwrap_or(Stretch::Lines {
            first: at.line,
            last: at.line,
        });
        (self.text_of(stretch), stretch)
    }

    #[must_use]
    pub fn whole(&self) -> String {
        self.lines.join("\n")
    }

    fn text_of(&self, stretch: Stretch) -> String {
        let range = stretch.lines();
        (range.first()..=range.last())
            .filter_map(|line| {
                let text = self.lines.get(line)?;
                let columns = stretch.on(line)?;
                Some(
                    text.chars()
                        .skip(columns.start)
                        .take(columns.end.saturating_sub(columns.start))
                        .collect::<String>(),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The first character of the next hit past `from`, wrapping.
    #[must_use]
    pub fn next_match(&self, search: &Search, from: Point, direction: Direction) -> Option<Point> {
        let hits: Vec<Point> = self
            .lines
            .iter()
            .enumerate()
            .flat_map(|(line, text)| {
                search
                    .ranges(text)
                    .into_iter()
                    .map(move |range| Point::new(line, text[..range.start].chars().count()))
            })
            .collect();
        match direction {
            Direction::Forwards => hits.iter().find(|hit| **hit > from).or(hits.first()),
            Direction::Backwards => hits.iter().rev().find(|hit| **hit < from).or(hits.last()),
        }
        .copied()
    }

    /// Byte ranges of each hit on `line`, for the renderer.
    #[must_use]
    pub fn matches(&self, search: &Search, line: usize) -> Vec<std::ops::Range<usize>> {
        self.lines
            .get(line)
            .map(|text| {
                search
                    .ranges(text)
                    .into_iter()
                    .map(|range| {
                        text[..range.start].chars().count()..text[..range.end].chars().count()
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(lines: &[&str]) -> TextPage {
        TextPage::new(
            Engine::Postgres,
            lines.iter().map(|line| (*line).to_owned()).collect(),
        )
    }

    #[test]
    fn the_column_is_kept_over_a_shorter_line() {
        let mut text = page(&["CREATE TABLE", ");", "CREATE INDEX"]);
        text.set_column(7);

        assert_eq!(text.point(1), Point::new(1, 1));
        assert_eq!(text.point(2), Point::new(2, 7));
    }

    #[test]
    fn h_and_l_stop_at_the_line_ends() {
        let mut text = page(&["ab"]);
        text.left(0);
        assert_eq!(text.point(0).column, 0);
        text.right(0);
        text.right(0);
        assert_eq!(text.point(0).column, 1);
    }

    #[test]
    fn dollar_sticks_to_every_line_end() {
        let mut text = page(&["abc", "a", ""]);
        text.line_end();

        assert_eq!(text.point(0).column, 2);
        assert_eq!(text.point(1).column, 0);
        assert_eq!(text.point(2).column, 0);
    }

    #[test]
    fn w_steps_over_words_punctuation_and_line_breaks() {
        let text = page(&["id bigint,", "", "  name text"]);

        let walk: Vec<Point> =
            std::iter::successors(Some(Point::new(0, 0)), |at| text.next_word(*at)).collect();

        assert_eq!(
            walk,
            [
                Point::new(0, 0),
                Point::new(0, 3),
                Point::new(0, 9),
                Point::new(2, 2),
                Point::new(2, 7),
            ]
        );
    }

    #[test]
    fn b_walks_the_same_stops_back() {
        let text = page(&["id bigint,", "", "  name text"]);

        let walk: Vec<Point> =
            std::iter::successors(Some(Point::new(2, 7)), |at| text.previous_word(*at)).collect();

        assert_eq!(
            walk,
            [
                Point::new(2, 7),
                Point::new(2, 2),
                Point::new(0, 9),
                Point::new(0, 3),
                Point::new(0, 0),
            ]
        );
    }

    #[test]
    fn b_from_mid_word_goes_to_its_start() {
        let text = page(&["bigint"]);
        assert_eq!(text.previous_word(Point::new(0, 4)), Some(Point::new(0, 0)));
    }

    #[test]
    fn v_yanks_characters_inclusively_across_lines() {
        let mut text = page(&["CREATE TABLE shop.orders (", "    id bigint", ");"]);
        text.toggle_chars(Point::new(0, 13));

        let (yanked, stretch) = text.yanked(Point::new(1, 5));

        assert_eq!(yanked, "shop.orders (\n    id");
        assert_eq!(stretch.lines(), Range::new(0, 1));
    }

    #[test]
    fn a_selection_made_backwards_reads_forwards() {
        let mut text = page(&["abcdef"]);
        text.toggle_chars(Point::new(0, 4));

        assert_eq!(text.yanked(Point::new(0, 1)).0, "bcde");
    }

    #[test]
    fn big_v_yanks_whole_lines() {
        let mut text = page(&["a", "bc", "d"]);
        text.toggle_lines(Point::new(2, 0));

        assert_eq!(text.yanked(Point::new(1, 1)).0, "bc\nd");
    }

    #[test]
    fn without_a_selection_the_line_is_yanked() {
        let text = page(&["a", "bc"]);
        assert_eq!(text.yanked(Point::new(1, 1)).0, "bc");
    }

    #[test]
    fn v_and_big_v_switch_kind_and_end_their_own() {
        let mut text = page(&["abc", "def"]);
        text.toggle_chars(Point::new(0, 1));
        text.toggle_lines(Point::new(1, 2));
        assert_eq!(text.visual(), Visual::Lines(0));
        text.toggle_chars(Point::new(1, 2));
        assert_eq!(text.visual(), Visual::Chars(Point::new(0, 2)));
        text.toggle_chars(Point::new(1, 2));
        assert_eq!(text.visual(), Visual::Off);
    }

    #[test]
    fn a_match_is_found_by_its_first_character_and_wraps() {
        let text = page(&["CREATE TABLE ünï.orders", "REFERENCES ünï.orders"]);
        let search = Search::literal("orders").expect("a term");

        let first = text.next_match(&search, Point::new(0, 0), Direction::Forwards);
        assert_eq!(first, Some(Point::new(0, 17)));
        let second = text.next_match(&search, Point::new(0, 17), Direction::Forwards);
        assert_eq!(second, Some(Point::new(1, 15)));
        assert_eq!(
            text.next_match(&search, Point::new(1, 15), Direction::Forwards),
            first
        );
        assert_eq!(text.matches(&search, 1), vec![15..21]);
    }
}
