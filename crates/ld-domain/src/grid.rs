//! The grid's column arithmetic. Here rather than in the renderer: "how many
//! fit from offset N" depends on N, and no offset-dependent measurement may
//! cross back (architecture.md §3).

use std::borrow::Cow;

use unicode_width::UnicodeWidthStr as _;

use crate::cell;
use crate::config::{MaxColumnWidth, TransitionMs};
use crate::model::Page;
use crate::slide::Tween;

/// Two: an ellipsised value with one blank reads as one word with the next
/// column.
pub const COLUMN_SPACING: u16 = 2;

/// Shares the gutter's widget column. Drawn on every row, so [`available`]
/// subtracts it unconditionally.
pub const BAR: u16 = 1;

/// The blank before the marks and the one between them included. Domain-owned
/// so a heading never outgrows its column.
pub const MARKS: u16 = 4;

/// Headings count with the marks they always carry.
#[must_use]
pub fn natural_widths(page: &Page) -> Vec<u16> {
    page.columns
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let widest = page
                .rows
                .iter()
                .filter_map(|row| row.values.get(index))
                .map(|value| cell::display(value).width())
                .chain(std::iter::once(name.width() + usize::from(MARKS)))
                .max()
                .unwrap_or(1);

            u16::try_from(widest).unwrap_or(u16::MAX).max(1)
        })
        .collect()
}

/// Past `cap` a value is ellipsised; `Enter` reads it whole.
#[must_use]
pub fn capped(natural: &[u16], cap: MaxColumnWidth) -> Vec<u16> {
    natural
        .iter()
        .map(|width| (*width).min(cap.get()))
        .collect()
}

#[must_use]
pub fn widths(page: &Page, cap: MaxColumnWidth) -> Vec<u16> {
    capped(&natural_widths(page), cap)
}

/// Leftover room is shared equally among truncated columns, none past natural
/// width. Columns that do not all fit stay as they are.
#[must_use]
pub fn spread<'a>(widths: &'a [u16], natural: &[u16], available: u16) -> Cow<'a, [u16]> {
    let spacing = u16::try_from(widths.len().saturating_sub(1))
        .unwrap_or(u16::MAX)
        .saturating_mul(COLUMN_SPACING);
    let used = widths
        .iter()
        .fold(spacing, |used, width| used.saturating_add(*width));
    if used >= available {
        return Cow::Borrowed(widths);
    }
    let mut leftover = available - used;

    let mut truncated: Vec<usize> = (0..widths.len())
        .filter(|at| {
            natural
                .get(*at)
                .is_some_and(|natural| *natural > widths[*at])
        })
        .collect();
    if truncated.is_empty() {
        return Cow::Borrowed(widths);
    }

    let mut spread = widths.to_vec();
    while leftover > 0 && !truncated.is_empty() {
        let count = u16::try_from(truncated.len()).unwrap_or(u16::MAX);
        let share = (leftover / count).max(1);

        for at in &truncated {
            let grown = share.min(natural[*at] - spread[*at]).min(leftover);
            spread[*at] += grown;
            leftover -= grown;
        }
        truncated.retain(|at| spread[*at] < natural[*at]);
    }

    Cow::Owned(spread)
}

/// The domain and the renderer must agree exactly: a mismatch scrolls cursor
/// and window apart invisibly.
#[must_use]
pub const fn available(width: u16, gutter: u16) -> u16 {
    width
        .saturating_sub(BAR)
        .saturating_sub(gutter)
        .saturating_sub(COLUMN_SPACING)
}

/// At least one: a panel too narrow for a column still shows part of it.
#[must_use]
pub fn fitting(widths: &[u16], first: usize, available: u16) -> usize {
    let mut used: u16 = 0;
    let mut count = 0;

    for width in widths.iter().skip(first) {
        let spacing = if count == 0 { 0 } else { COLUMN_SPACING };
        let next = used.saturating_add(spacing).saturating_add(*width);

        if next > available && count > 0 {
            break;
        }

        used = next;
        count += 1;
    }

    count
}

#[must_use]
pub fn gutter(rows: usize) -> u16 {
    if rows == 0 {
        return 0;
    }

    let digits = rows.to_string().len();

    u16::try_from(digits).unwrap_or(u16::MAX)
}

/// Not [`crate::viewport::Scroll`]: how many columns fit depends on the offset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ColumnScroll {
    first: usize,
    glide: Option<Glide>,
}

/// The cells the drawn grid still stands left of `first`, or right when
/// negative, closing as the tween runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Glide {
    distance: i64,
    /// One past the last column drawn at either end, so a column entering or
    /// leaving on the right is drawn cut by the border, not whole or not at all.
    end: usize,
    /// Where the drawn cells end, from the first column's start. A narrower
    /// grid leaves dead space on the right, which would otherwise show the
    /// next column almost whole on the first frame.
    edge: (i64, i64),
    tween: Tween,
}

impl Glide {
    fn remaining(self, span: i64) -> i64 {
        span * i64::from(1000 - self.tween.progress()) / 1000
    }

    fn lag(self) -> i64 {
        self.remaining(self.distance)
    }

    fn edge(self) -> i64 {
        let (from, to) = self.edge;
        to + self.remaining(from - to)
    }
}

/// Part way through a glide: the grid drawn from column `from`, `skip` cells
/// into it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Panning {
    pub from: usize,
    pub skip: u16,
    /// One past the last column to draw, clipped at the border.
    pub end: usize,
    /// Cells past the first column's start left blank, as dead space.
    pub edge: u16,
}

/// Cells from the first column's start to `column`'s, as the renderer lays
/// them out.
fn origin(widths: &[u16], column: usize, available: u16) -> i64 {
    widths
        .iter()
        .take(column)
        .map(|width| i64::from((*width).min(available)) + i64::from(COLUMN_SPACING))
        .sum()
}

/// Cells from `first`'s start to the end of the last column drawn at rest.
fn extent(widths: &[u16], first: usize, available: u16) -> i64 {
    let last = first + fitting(widths, first, available);
    (origin(widths, last, available) - origin(widths, first, available) - i64::from(COLUMN_SPACING))
        .max(0)
}

impl ColumnScroll {
    #[must_use]
    pub const fn first(self) -> usize {
        self.first
    }

    /// [`Self::follow`] only moves toward the cursor, so without this a panel
    /// that shrank and grew draws dead space. Runs before `follow`.
    pub fn clamp_to(&mut self, widths: &[u16], available: u16) {
        while self.first > 0
            && (self.first - 1) + fitting(widths, self.first - 1, available) >= widths.len()
        {
            self.first -= 1;
        }
    }

    pub fn follow(&mut self, column: usize, widths: &[u16], available: u16) {
        self.first = self.first.min(column);

        while self.first < column && column >= self.first + fitting(widths, self.first, available) {
            self.first += 1;
        }
    }

    /// [`Self::follow`], gliding over `length` from where the grid stands
    /// drawn. A jump further than the panel starts a panel away.
    pub fn glide(&mut self, column: usize, widths: &[u16], available: u16, length: TransitionMs) {
        let before = self.first;
        let standing = origin(widths, before, available) - self.glide.map_or(0, Glide::lag);
        let standing_end = self.glide.map_or_else(
            || before + fitting(widths, before, available),
            |glide| glide.end,
        );
        let standing_edge = self
            .glide
            .map_or_else(|| extent(widths, before, available), Glide::edge);
        self.follow(column, widths, available);
        if self.first == before {
            return;
        }

        let reach = i64::from(available);
        let distance = (origin(widths, self.first, available) - standing).clamp(-reach, reach);
        let end = standing_end.max(self.first + fitting(widths, self.first, available));
        let edge = (standing_edge, extent(widths, self.first, available));
        self.glide = Tween::start(length)
            .filter(|_| distance != 0)
            .map(|tween| Glide {
                distance,
                end,
                edge,
                tween,
            });
    }

    #[must_use]
    pub const fn gliding(self) -> bool {
        self.glide.is_some()
    }

    pub fn advance(&mut self) {
        if self
            .glide
            .as_mut()
            .is_some_and(|glide| glide.tween.advance())
        {
            self.glide = None;
        }
    }

    /// `None` at rest.
    #[must_use]
    pub fn panning(self, widths: &[u16], available: u16) -> Option<Panning> {
        let glide = self.glide?;
        let lag = glide.lag();
        let edge = glide.edge();
        if lag == 0 && edge == glide.edge.1 {
            return None;
        }
        let end = glide.end.min(widths.len());
        let edge = u16::try_from(edge.max(0)).unwrap_or(u16::MAX);
        let mut x = (origin(widths, self.first, available) - lag).max(0);

        for (from, width) in widths.iter().enumerate() {
            let span = i64::from((*width).min(available)) + i64::from(COLUMN_SPACING);
            if x < span {
                let skip = u16::try_from(x).ok()?;
                return Some(Panning {
                    from,
                    skip,
                    end,
                    edge,
                });
            }
            x -= span;
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Row, Value};

    fn page(columns: &[&str], rows: &[&[Value]]) -> Page {
        Page {
            columns: columns.iter().map(|name| (*name).to_owned()).collect(),
            rows: rows
                .iter()
                .map(|values| Row {
                    values: values.to_vec(),
                })
                .collect(),
            next: None,
            applied: None,
        }
    }

    #[test]
    fn a_column_is_as_wide_as_the_widest_thing_in_it() {
        let page = page(
            &["id", "name"],
            &[
                &[Value::Int(1), Value::Text("alice".to_owned())],
                &[Value::Int(2), Value::Text("bartholomew".to_owned())],
            ],
        );

        assert_eq!(
            widths(&page, MaxColumnWidth::default()),
            vec![2 + MARKS, 11],
            "the heading counts, and so do the marks it carries"
        );
    }

    #[test]
    fn a_heading_wider_than_every_value_sets_the_width() {
        let page = page(&["description"], &[&[Value::Text("hi".to_owned())]]);

        assert_eq!(widths(&page, MaxColumnWidth::default()), vec![11 + MARKS]);
    }

    #[test]
    fn a_column_is_capped() {
        let page = page(&["blob"], &[&[Value::Text("x".repeat(100))]]);

        assert_eq!(widths(&page, MaxColumnWidth::default()), vec![30]);
    }

    #[test]
    fn the_cap_is_the_configured_one() {
        let page = page(&["blob"], &[&[Value::Text("x".repeat(100))]]);
        let cap = MaxColumnWidth::try_new(48).expect("in range");

        assert_eq!(widths(&page, cap), vec![48]);
    }

    #[test]
    fn a_column_with_no_rows_is_still_as_wide_as_its_heading() {
        let page = page(&["id"], &[]);

        assert_eq!(widths(&page, MaxColumnWidth::default()), vec![2 + MARKS]);
    }

    #[test]
    fn a_page_that_fits_gives_its_leftover_to_the_truncated_column() {
        assert_eq!(spread(&[6, 30], &[6, 100], 60).as_ref(), [6, 52]);
    }

    #[test]
    fn columns_the_cap_did_not_truncate_keep_their_widths() {
        assert_eq!(spread(&[6, 12], &[6, 12], 60).as_ref(), [6, 12]);
    }

    #[test]
    fn truncated_columns_share_the_leftover_equally() {
        assert_eq!(
            spread(&[30, 6, 30], &[100, 6, 100], 81).as_ref(),
            [36, 6, 35],
            "the odd column goes to the leftmost"
        );
    }

    #[test]
    fn a_column_that_reaches_its_natural_width_passes_the_rest_on() {
        assert_eq!(
            spread(&[30, 30, 30], &[33, 100, 100], 110).as_ref(),
            [33, 37, 36]
        );
    }

    #[test]
    fn columns_too_wide_for_the_panel_are_left_to_scroll() {
        assert_eq!(spread(&[30, 30], &[100, 100], 61).as_ref(), [30, 30]);
        assert_eq!(spread(&[30, 30], &[100, 100], 62).as_ref(), [30, 30]);
    }

    #[test]
    fn natural_widths_are_uncapped() {
        let page = page(&["blob"], &[&[Value::Text("x".repeat(100))]]);

        assert_eq!(natural_widths(&page), vec![100]);
    }

    #[test]
    fn the_bar_gutter_block_costs_its_own_width_and_one_spacing_column() {
        assert_eq!(available(22, 1), 22 - BAR - 1 - COLUMN_SPACING);
        assert_eq!(available(22, 4), 22 - BAR - 4 - COLUMN_SPACING);
        assert_eq!(
            available(22, 0),
            22 - BAR - COLUMN_SPACING,
            "the bar is unconditional, so it and its spacing still cost a column \
             even with no gutter beside it"
        );
        assert_eq!(available(1, 4), 0, "a body narrower than its own gutter");
    }

    #[test]
    fn only_the_columns_that_fit_are_counted() {
        // 5 + 2 + 5 + 2 + 5 = 19 for three, 12 for two.
        assert_eq!(fitting(&[5, 5, 5], 0, 19), 3);
        assert_eq!(fitting(&[5, 5, 5], 0, 18), 2);
        assert_eq!(fitting(&[5, 5, 5], 0, 12), 2);
        assert_eq!(fitting(&[5, 5, 5], 0, 11), 1);
    }

    #[test]
    fn fitting_counts_from_the_offset() {
        assert_eq!(
            fitting(&[20, 5, 5], 1, 12),
            2,
            "the wide first column is not drawn"
        );
    }

    #[test]
    fn a_panel_too_narrow_for_one_column_still_draws_it() {
        assert_eq!(
            fitting(&[20], 0, 3),
            1,
            "an ellipsised first column is more use than an empty panel"
        );
    }

    #[test]
    fn fitting_past_the_last_column_is_nothing() {
        assert_eq!(fitting(&[5, 5], 2, 40), 0);
    }

    #[test]
    fn the_gutter_is_as_wide_as_the_last_row_number() {
        assert_eq!(gutter(0), 0, "no rows, no gutter");
        assert_eq!(gutter(9), 1);
        assert_eq!(gutter(10), 2);
        assert_eq!(gutter(1000), 4);
    }

    #[test]
    fn a_visible_column_moves_the_viewport_nowhere() {
        let mut scroll = ColumnScroll::default();

        scroll.follow(1, &[5, 5, 5], 17);

        assert_eq!(scroll.first(), 0);
    }

    #[test]
    fn the_viewport_moves_the_shortest_distance_that_shows_a_column_to_the_right() {
        let mut scroll = ColumnScroll::default();

        scroll.follow(2, &[5, 5, 5], 12);

        assert_eq!(
            scroll.first(),
            1,
            "columns 1 and 2 fit in 12; the offset must not overshoot to 2"
        );
    }

    #[test]
    fn the_viewport_follows_a_column_to_the_left() {
        let mut scroll = ColumnScroll::default();
        scroll.follow(2, &[5, 5, 5], 12);

        scroll.follow(0, &[5, 5, 5], 12);

        assert_eq!(scroll.first(), 0);
    }

    #[test]
    fn a_column_too_wide_for_the_panel_is_shown_from_its_own_start() {
        let mut scroll = ColumnScroll::default();

        scroll.follow(1, &[5, 40], 10);

        assert_eq!(scroll.first(), 1);
    }

    /// Three fit in 19, one in 5, eleven in 75.
    const TWELVE: [u16; 12] = [5; 12];

    #[test]
    fn a_panel_that_grew_pulls_the_column_viewport_back() {
        let mut scroll = ColumnScroll::default();
        scroll.follow(11, &TWELVE, 5);
        assert_eq!(scroll.first(), 11, "only the last column fits in 5");

        scroll.clamp_to(&TWELVE, 75);

        assert_eq!(
            scroll.first(),
            1,
            "eleven columns fit in 75, so the window ends on the last one \
             rather than beside a screen of dead space"
        );
    }

    #[test]
    fn a_viewport_already_filling_the_panel_is_left_where_it_is() {
        let mut scroll = ColumnScroll::default();
        scroll.follow(11, &TWELVE, 19);
        assert_eq!(scroll.first(), 9);

        scroll.clamp_to(&TWELVE, 19);

        assert_eq!(scroll.first(), 9, "there is no dead space to reclaim");
    }

    #[test]
    fn clamping_over_a_page_that_lost_columns_returns_to_the_start() {
        let mut scroll = ColumnScroll::default();
        scroll.follow(11, &TWELVE, 5);

        scroll.clamp_to(&[5, 5], 17);

        assert_eq!(scroll.first(), 0);
    }

    #[test]
    fn clamping_over_a_page_with_no_columns_returns_to_the_start() {
        let mut scroll = ColumnScroll::default();
        scroll.follow(11, &TWELVE, 5);

        scroll.clamp_to(&[], 17);

        assert_eq!(scroll.first(), 0);
    }

    fn length(ms: u16) -> TransitionMs {
        TransitionMs::try_new(ms).unwrap()
    }

    fn arrive(scroll: &mut ColumnScroll) -> usize {
        let mut frames = 0;
        while scroll.gliding() {
            scroll.advance();
            frames += 1;
        }
        frames
    }

    #[test]
    fn a_glide_starts_where_the_grid_stood_and_arrives_at_rest() {
        let mut scroll = ColumnScroll::default();

        scroll.glide(3, &TWELVE, 19, length(200));

        assert_eq!(scroll.first(), 1);
        assert_eq!(
            scroll.panning(&TWELVE, 19),
            Some(Panning {
                from: 0,
                skip: 0,
                end: 4,
                edge: 19
            }),
            "drawn where it stood before the step"
        );
        scroll.advance();
        let Some(Panning { from, skip, .. }) = scroll.panning(&TWELVE, 19) else {
            panic!("still under way");
        };
        assert!(from == 0 && skip > 0, "on its way: {from} {skip}");
        assert_eq!(arrive(&mut scroll), 12, "200ms in 16ms frames");
        assert_eq!(scroll.panning(&TWELVE, 19), None);
    }

    #[test]
    fn a_glide_left_starts_right_of_the_new_first_column() {
        let mut scroll = ColumnScroll::default();
        scroll.follow(11, &TWELVE, 19);

        scroll.glide(8, &TWELVE, 19, length(200));

        assert_eq!(scroll.first(), 8);
        assert_eq!(
            scroll.panning(&TWELVE, 19),
            Some(Panning {
                from: 9,
                skip: 0,
                end: 12,
                edge: 19
            }),
            "the columns leaving on the right are still drawn"
        );
    }

    #[test]
    fn a_glide_that_does_not_move_the_viewport_starts_nothing() {
        let mut scroll = ColumnScroll::default();

        scroll.glide(2, &TWELVE, 19, length(200));

        assert!(!scroll.gliding());
    }

    #[test]
    fn a_glide_turned_mid_way_continues_from_where_it_is_drawn() {
        let mut scroll = ColumnScroll::default();
        scroll.glide(3, &TWELVE, 19, length(200));
        (0..3).for_each(|_| scroll.advance());
        let drawn = scroll.panning(&TWELVE, 19).unwrap();

        scroll.glide(4, &TWELVE, 19, length(200));

        assert_eq!(scroll.first(), 2);
        assert_eq!(
            scroll.panning(&TWELVE, 19),
            Some(Panning { end: 5, ..drawn }),
            "same place, the strip reaching the new last column"
        );
    }

    #[test]
    fn a_long_jump_glides_in_from_a_panel_away() {
        let mut scroll = ColumnScroll::default();

        scroll.glide(11, &TWELVE, 19, length(200));

        assert_eq!(scroll.first(), 9);
        assert_eq!(
            scroll.panning(&TWELVE, 19),
            Some(Panning {
                from: 6,
                skip: 2,
                end: 12,
                edge: 19
            }),
            "19 cells left of column 9, not from column 0"
        );
    }

    #[test]
    fn a_column_entering_past_dead_space_is_uncovered_as_the_edge_glides() {
        let widths = [8, 5, 5, 5];
        let mut scroll = ColumnScroll::default();

        scroll.glide(2, &widths, 19, length(200));

        assert_eq!(scroll.first(), 1);
        assert_eq!(
            scroll.panning(&widths, 19),
            Some(Panning {
                from: 0,
                skip: 0,
                end: 4,
                edge: 15
            }),
            "c2 stands at 17, behind where the grid ended at rest"
        );
        scroll.advance();
        let Some(Panning { edge, .. }) = scroll.panning(&widths, 19) else {
            panic!("still under way");
        };
        assert!(edge > 15, "the edge follows the grid out: {edge}");
    }

    #[test]
    fn no_transition_moves_at_once() {
        let mut scroll = ColumnScroll::default();

        scroll.glide(3, &TWELVE, 19, length(0));

        assert_eq!(scroll.first(), 1);
        assert!(!scroll.gliding());
    }

    #[test]
    fn following_a_column_that_is_gone_clamps_the_viewport() {
        let mut scroll = ColumnScroll::default();
        scroll.follow(5, &[5, 5, 5, 5, 5, 5], 11);

        scroll.follow(0, &[5], 11);

        assert_eq!(
            scroll.first(),
            0,
            "a narrower page must not strand the offset"
        );
    }
}
