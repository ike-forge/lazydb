//! A plan drawn left to right, as SQL Server draws one: the root on the left,
//! each child a column further right, a parent level with its first child.
//! Rows flow right to left, so the arrows point at the parent.

use crate::style::{Segment, Severity, Token};

use super::flow::{self, Family};
use super::{Node, Plan};

/// Borders and three lines: operation, detail, rows and cost share.
pub const BOX_H: usize = 5;
/// Room for the arrow and a trunk between a parent and its children's column.
const GAP: usize = 3;
const PITCH: usize = BOX_H + 1;
const MIN_INNER: usize = 12;
const MAX_INNER: usize = 30;

/// Where node `i` of [`Plan::flat`] was drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub x: usize,
    pub y: usize,
    pub width: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Graph {
    pub lines: Vec<Vec<Segment>>,
    /// In [`Plan::flat`] order.
    pub boxes: Vec<Placed>,
    /// While the graph reveals itself.
    pub veil: Option<Veil>,
}

pub(super) type Cell = (char, Option<Token>);

/// Frames since the graph opened; `Still` draws it settled and unmoving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clock {
    Still,
    At(u32),
    /// The statement runs: every edge flows alike and nothing is hot, since
    /// the estimate says neither what flows nor what costs.
    Running(u32),
}

const FRAMES_PER_SECOND: u32 = 1000 / crate::slide::FRAME_MS as u32;
/// A second per ten levels, from one to five.
const LEVELS_PER_SECOND: u32 = 10;
const MAX_REVEAL_SECONDS: u32 = 5;
/// Past this frame any plan is wholly revealed.
pub const SETTLED_FRAMES: u32 = MAX_REVEAL_SECONDS * FRAMES_PER_SECOND;
/// How many columns the reveal's front takes to go from unseen to whole.
const SOFT: usize = 16;
/// A hot box's border is lit for this many frames, then dark as long.
const PULSE_FRAMES: u32 = 30;

/// The reveal: a soft front sweeping left to right. Columns at or past
/// `front` are not drawn yet; the `soft` columns behind it are partly drawn.
/// The renderer blends them into the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Veil {
    pub front: usize,
    pub soft: usize,
}

impl Veil {
    /// How much of column `x` is drawn, in percent.
    #[must_use]
    pub fn opacity(self, x: usize) -> u8 {
        let behind = self.front.saturating_sub(x);
        if behind >= self.soft {
            return 100;
        }
        u8::try_from(behind * 100 / self.soft.max(1)).unwrap_or(100)
    }

    /// Eased out: quick to start, settling gently. `None` once it is past.
    fn at(frame: u32, width: usize, levels: usize) -> Option<Self> {
        let levels = u32::try_from(levels).unwrap_or(u32::MAX);
        let seconds = levels
            .div_ceil(LEVELS_PER_SECOND)
            .clamp(1, MAX_REVEAL_SECONDS);
        let total = u64::from(seconds * FRAMES_PER_SECOND);
        let left = total
            .checked_sub(u64::from(frame))
            .filter(|&left| left > 0)?;
        let travel = u64::try_from(width + SOFT).unwrap_or(u64::MAX);
        let front = travel - travel * left.pow(3) / total.pow(3);

        Some(Self {
            front: usize::try_from(front).unwrap_or(usize::MAX),
            soft: SOFT,
        })
    }
}

/// Where every box goes, without drawing them: enough to scroll and click by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// In [`Plan::flat`] order.
    pub boxes: Vec<Placed>,
    pub width: usize,
    pub height: usize,
}

impl Layout {
    #[must_use]
    pub fn of(plan: &Plan) -> Self {
        let flat = plan.flat();
        let texts: Vec<Texts> = flat
            .iter()
            .map(|entry| Texts::of(plan, entry.node))
            .collect();
        Measured::of(plan, &texts).layout
    }
}

struct Measured {
    layout: Layout,
    /// Each level's left edge.
    lefts: Vec<usize>,
}

impl Measured {
    fn of(plan: &Plan, texts: &[Texts]) -> Self {
        let flat = plan.flat();
        let depth = flat.iter().map(|entry| entry.depth).max().unwrap_or(0) + 1;
        let mut columns = vec![0; depth];
        for (entry, text) in flat.iter().zip(texts) {
            columns[entry.depth] = columns[entry.depth].max(text.width());
        }
        let lefts: Vec<usize> = columns
            .iter()
            .scan(0, |x, width| {
                let left = *x;
                *x += width + GAP;
                Some(left)
            })
            .collect();

        let mut tops = Vec::with_capacity(flat.len());
        let bottom = place(&plan.root, 0, &mut tops);
        let boxes = flat
            .iter()
            .zip(&tops)
            .map(|(entry, &y)| Placed {
                x: lefts[entry.depth],
                y,
                width: columns[entry.depth],
            })
            .collect();

        Self {
            layout: Layout {
                boxes,
                width: lefts.last().copied().unwrap_or(0) + columns.last().copied().unwrap_or(0),
                // The last leaf's gap below it is not drawn.
                height: bottom.saturating_sub(1),
            },
            lefts,
        }
    }
}

/// The canvas cell drawn at the panel's top-left corner.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pan {
    pub left: usize,
    pub top: usize,
}

/// How much of the canvas the panel shows, in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub width: usize,
    pub height: usize,
}

impl Pan {
    pub const ORIGIN: Self = Self { left: 0, top: 0 };

    /// The fewest steps that bring `placed` fully in, or its near edge where
    /// it is larger than the room.
    pub fn follow(&mut self, placed: Placed, room: Room) {
        let along = |offset: usize, start: usize, length: usize, room: usize| {
            offset.max((start + length).saturating_sub(room)).min(start)
        };
        self.left = along(self.left, placed.x, placed.width, room.width);
        self.top = along(self.top, placed.y, BOX_H, room.height);
    }

    /// A panel that grew would otherwise show blank past the canvas.
    pub fn clamp_to(&mut self, layout: &Layout, room: Room) {
        self.left = self.left.min(layout.width.saturating_sub(room.width));
        self.top = self.top.min(layout.height.saturating_sub(room.height));
    }

    pub fn shift(&mut self, columns: isize, rows: isize, layout: &Layout, room: Room) {
        self.left = self.left.saturating_add_signed(columns);
        self.top = self.top.saturating_add_signed(rows);
        self.clamp_to(layout, room);
    }
}

impl Graph {
    /// `selected` is a [`Plan::flat`] index; out of range selects nothing.
    #[must_use]
    pub fn draw(plan: &Plan, selected: usize, clock: Clock) -> Self {
        let flat = plan.flat();
        let texts: Vec<Texts> = flat
            .iter()
            .map(|entry| Texts::of(plan, entry.node))
            .collect();
        let Measured { layout, lefts } = Measured::of(plan, &texts);
        let Layout {
            boxes,
            width,
            height,
        } = layout;
        let mut canvas = vec![vec![(' ', None); width]; height];

        for (index, entry) in flat.iter().enumerate() {
            let children: Vec<usize> = (index + 1..flat.len())
                .filter(|&child| flat[child].parent == Some(index))
                .collect();
            if !children.is_empty() {
                let placed: Vec<Placed> = children.iter().map(|&child| boxes[child]).collect();
                let rows: Vec<u64> = children
                    .iter()
                    .map(|&child| flowed(flat[child].node))
                    .collect();
                flow::draw(
                    &mut canvas,
                    &Family {
                        parent: boxes[index],
                        children: &placed,
                        rows: &rows,
                        column: lefts[entry.depth + 1],
                    },
                    clock,
                );
            }
            let look = Look::of(&texts[index], index == selected, clock);
            framed(&mut canvas, boxes[index], &texts[index], look);
        }

        let veil = match clock {
            Clock::At(frame) => Veil::at(frame, width, lefts.len()),
            Clock::Still | Clock::Running(_) => None,
        };

        Self {
            lines: canvas.iter().map(|row| segments(row)).collect(),
            boxes,
            veil,
        }
    }
}

/// Depth-first, pushing each node's top; returns the next free top.
fn place(node: &Node, top: usize, tops: &mut Vec<usize>) -> usize {
    tops.push(top);
    if node.children.is_empty() {
        return top + PITCH;
    }

    node.children
        .iter()
        .fold(top, |next, child| place(child, next, tops))
}

struct Texts {
    operation: String,
    detail: String,
    rows: String,
    share: String,
    heat: Option<Token>,
}

impl Texts {
    fn of(plan: &Plan, node: &Node) -> Self {
        let share = plan.share(node);
        Self {
            operation: node.operation.clone(),
            detail: node.detail.clone().unwrap_or_default(),
            rows: match node.actual {
                Some(actual) => format!("{} · {}", rows(whole(actual.rows)), millis(actual.ms)),
                None => rows(node.rows),
            },
            share: format!("{share}%"),
            heat: match share {
                50.. => Some(Token::Severity(Severity::Danger)),
                20.. => Some(Token::Severity(Severity::Warning)),
                _ => None,
            },
        }
    }

    fn inner(&self) -> usize {
        let stats = self.rows.chars().count() + 1 + self.share.chars().count();
        [
            self.operation.chars().count(),
            self.detail.chars().count(),
            stats,
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
        .clamp(MIN_INNER, MAX_INNER)
    }

    /// A border and a space each side.
    fn width(&self) -> usize {
        self.inner() + 4
    }
}

/// What a node sent its parent: what ran, once analyzed.
fn flowed(node: &Node) -> u64 {
    node.actual.map_or(node.rows, |actual| whole(actual.rows))
}

/// A box's tokens at this frame.
#[derive(Clone, Copy)]
struct Look {
    border: Option<Token>,
    /// Heat withheld: the share is an estimate under a running statement.
    cool: bool,
}

impl Look {
    fn of(texts: &Texts, selected: bool, clock: Clock) -> Self {
        let (lit, heat) = match clock {
            Clock::Still => (false, texts.heat),
            Clock::At(frame) => ((frame / PULSE_FRAMES).is_multiple_of(2), texts.heat),
            Clock::Running(_) => (false, None),
        };
        let border = match (selected, heat) {
            (true, _) => Token::Focused,
            (false, Some(heat)) if lit => heat,
            (false, _) => Token::Muted,
        };

        Self {
            border: Some(border),
            cool: heat.is_none(),
        }
    }

    const fn hot(self, heat: Option<Token>) -> Option<Token> {
        if self.cool { None } else { heat }
    }
}

fn framed(canvas: &mut [Vec<Cell>], at: Placed, texts: &Texts, look: Look) {
    let border = look.border;
    let (left, right) = (at.x, at.x + at.width - 1);
    let (top, bottom) = (at.y, at.y + BOX_H - 1);

    canvas[top][left + 1..right].fill(('─', border));
    canvas[bottom][left + 1..right].fill(('─', border));
    for line in &mut canvas[top + 1..bottom] {
        // An edge may already have marked where it meets the border.
        if !flow::is_entry(line[left].0) {
            line[left] = ('│', border);
        }
        line[right] = ('│', border);
    }
    canvas[top][left] = ('╭', border);
    canvas[top][right] = ('╮', border);
    canvas[bottom][left] = ('╰', border);
    canvas[bottom][right] = ('╯', border);

    let inner = at.width - 4;
    write(
        canvas,
        top + 1,
        left + 2,
        &cut(&texts.operation, inner),
        look.hot(texts.heat),
    );
    write(
        canvas,
        top + 2,
        left + 2,
        &cut(&texts.detail, inner),
        Some(Token::Muted),
    );
    let rows = cut(&texts.rows, inner.saturating_sub(texts.share.len() + 1));
    write(canvas, top + 3, left + 2, &rows, Some(Token::Muted));
    write(
        canvas,
        top + 3,
        right - 1 - texts.share.len(),
        &texts.share,
        look.hot(texts.heat),
    );
}

fn rows(count: u64) -> String {
    match count {
        1 => "1 row".to_owned(),
        count => format!("{count} rows"),
    }
}

/// Postgres averages rows over loops; multiplied back, they are whole again.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a count of rows: whole, and never negative"
)]
const fn whole(rows: f64) -> u64 {
    rows.round() as u64
}

fn millis(ms: f64) -> String {
    match ms {
        ..10.0 => format!("{ms:.2} ms"),
        ..1000.0 => format!("{ms:.1} ms"),
        _ => format!("{:.1} s", ms / 1000.0),
    }
}

fn write(canvas: &mut [Vec<Cell>], y: usize, x: usize, text: &str, token: Option<Token>) {
    for (offset, character) in text.chars().enumerate() {
        canvas[y][x + offset] = (character, token);
    }
}

fn cut(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Runs of one token; trailing blanks dropped.
fn segments(row: &[Cell]) -> Vec<Segment> {
    let end = row
        .iter()
        .rposition(|&(character, _)| character != ' ')
        .map_or(0, |at| at + 1);
    let mut out: Vec<Segment> = Vec::new();

    for &(character, token) in &row[..end] {
        let token = if character == ' ' { None } else { token };
        match out.last_mut() {
            Some(last) if last.token == token => last.text.push(character),
            _ => out.push(Segment {
                text: character.to_string(),
                token,
            }),
        }
    }

    out
}

#[cfg(test)]
mod pan {
    use super::*;

    const ROOM: Room = Room {
        width: 40,
        height: 10,
    };

    fn layout() -> Layout {
        Layout {
            boxes: Vec::new(),
            width: 100,
            height: 30,
        }
    }

    #[test]
    fn following_a_box_in_view_moves_nothing() {
        let mut pan = Pan { left: 5, top: 2 };
        pan.follow(
            Placed {
                x: 10,
                y: 3,
                width: 16,
            },
            ROOM,
        );
        assert_eq!(pan, Pan { left: 5, top: 2 });
    }

    #[test]
    fn following_moves_the_fewest_steps_either_way() {
        let mut pan = Pan::ORIGIN;
        pan.follow(
            Placed {
                x: 50,
                y: 12,
                width: 16,
            },
            ROOM,
        );
        assert_eq!(pan, Pan { left: 26, top: 7 });

        pan.follow(
            Placed {
                x: 20,
                y: 6,
                width: 16,
            },
            ROOM,
        );
        assert_eq!(pan, Pan { left: 20, top: 6 });
    }

    #[test]
    fn a_box_wider_than_the_room_shows_its_left_edge() {
        let mut pan = Pan::ORIGIN;
        pan.follow(
            Placed {
                x: 50,
                y: 0,
                width: 34,
            },
            Room {
                width: 20,
                height: 10,
            },
        );
        assert_eq!(pan.left, 50);
    }

    #[test]
    fn a_shift_stops_at_both_edges() {
        let mut pan = Pan::ORIGIN;
        pan.shift(-6, -3, &layout(), ROOM);
        assert_eq!(pan, Pan::ORIGIN);

        pan.shift(500, 500, &layout(), ROOM);
        assert_eq!(pan, Pan { left: 60, top: 20 });
    }

    #[test]
    fn a_canvas_smaller_than_the_room_never_pans() {
        let mut pan = Pan { left: 3, top: 3 };
        pan.clamp_to(
            &Layout {
                boxes: Vec::new(),
                width: 30,
                height: 8,
            },
            ROOM,
        );
        assert_eq!(pan, Pan::ORIGIN);
    }

    #[test]
    fn the_layout_matches_what_is_drawn() {
        let plan = Plan {
            root: Node {
                operation: "Limit".to_owned(),
                detail: None,
                startup_cost: 0.0,
                total_cost: 1.0,
                rows: 1,
                width: 1,
                actual: None,
                children: Vec::new(),
            },
        };
        let graph = Graph::draw(&plan, 0, Clock::Still);
        let layout = Layout::of(&plan);

        assert_eq!(layout.boxes, graph.boxes);
        assert_eq!(layout.height, graph.lines.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(operation: &str, detail: Option<&str>, total: f64, children: Vec<Node>) -> Node {
        Node {
            operation: operation.to_owned(),
            detail: detail.map(str::to_owned),
            startup_cost: 0.0,
            total_cost: total,
            rows: 10,
            width: 4,
            actual: None,
            children,
        }
    }

    fn join() -> Plan {
        Plan {
            root: node(
                "Hash Join",
                None,
                100.0,
                vec![
                    node("Seq Scan", Some("on orders o"), 60.0, Vec::new()),
                    node(
                        "Hash",
                        None,
                        30.0,
                        vec![node("Seq Scan", Some("on customers c"), 30.0, Vec::new())],
                    ),
                ],
            ),
        }
    }

    fn text(graph: &Graph) -> Vec<String> {
        graph
            .lines
            .iter()
            .map(|line| line.iter().map(|segment| segment.text.as_str()).collect())
            .collect()
    }

    #[test]
    fn a_join_draws_left_to_right_with_its_first_child_level() {
        let graph = Graph::draw(&join(), 0, Clock::Still);

        assert_eq!(
            text(&graph),
            [
                "╭──────────────╮   ╭──────────────╮",
                "│ Hash Join    │   │ Seq Scan     │",
                "│              │◄┬─┤ on orders o  │",
                "│ 10 rows  10% │ │ │ 10 rows  60% │",
                "╰──────────────╯ │ ╰──────────────╯",
                "                 │",
                "                 │ ╭──────────────╮   ╭────────────────╮",
                "                 │ │ Hash         │   │ Seq Scan       │",
                "                 └─┤              │◄──┤ on customers c │",
                "                   │ 10 rows   0% │   │ 10 rows    30% │",
                "                   ╰──────────────╯   ╰────────────────╯",
            ]
        );
    }

    #[test]
    fn boxes_are_placed_in_depth_first_order() {
        let graph = Graph::draw(&join(), 0, Clock::Still);

        assert_eq!(
            graph.boxes,
            [
                Placed {
                    x: 0,
                    y: 0,
                    width: 16
                },
                Placed {
                    x: 19,
                    y: 0,
                    width: 16
                },
                Placed {
                    x: 19,
                    y: 6,
                    width: 16
                },
                Placed {
                    x: 38,
                    y: 6,
                    width: 18
                },
            ]
        );
    }

    #[test]
    fn the_costliest_node_runs_hot_and_the_selected_one_is_framed() {
        let graph = Graph::draw(&join(), 1, Clock::Still);

        let tokens_of = |text: &str| -> Vec<Option<Token>> {
            graph
                .lines
                .iter()
                .flatten()
                .filter(|segment| segment.text == text)
                .map(|segment| segment.token)
                .collect()
        };
        assert_eq!(tokens_of("60%"), [Some(Token::Severity(Severity::Danger))]);
        assert_eq!(tokens_of("30%"), [Some(Token::Severity(Severity::Warning))]);
        assert!(
            graph.lines[0]
                .iter()
                .any(|segment| segment.token == Some(Token::Focused)),
            "the selected box's border is focused"
        );
    }

    #[test]
    fn a_long_name_is_cut_to_the_widest_box() {
        let plan = Plan {
            root: node(
                "Index Only Scan",
                Some("using a_very_long_index_name_indeed on orders"),
                1.0,
                Vec::new(),
            ),
        };

        let graph = Graph::draw(&plan, 0, Clock::Still);

        assert_eq!(graph.boxes[0].width, MAX_INNER + 4);
        assert!(text(&graph)[2].contains("…"), "{:?}", text(&graph));
    }
}

#[cfg(test)]
mod analyzed {
    use super::super::Actual;
    use super::*;

    #[test]
    fn an_analyzed_node_shows_what_ran_and_how_long_it_took() {
        let plan = Plan {
            root: Node {
                operation: "Seq Scan".to_owned(),
                detail: Some("on orders".to_owned()),
                startup_cost: 0.0,
                total_cost: 10.0,
                rows: 3,
                width: 8,
                actual: Some(Actual {
                    rows: 1204.0,
                    loops: 1.0,
                    ms: 12.34,
                }),
                children: Vec::new(),
            },
        };

        let graph = Graph::draw(&plan, 0, Clock::Still);

        let third: String = graph.lines[3].iter().map(|s| s.text.as_str()).collect();
        assert_eq!(third, "│ 1204 rows · 12.3 ms 100% │");
    }
}

#[cfg(test)]
mod motion {
    use super::*;

    fn leaf(operation: &str, total: f64) -> Node {
        Node {
            operation: operation.to_owned(),
            detail: None,
            startup_cost: 0.0,
            total_cost: total,
            rows: 10,
            width: 4,
            actual: None,
            children: Vec::new(),
        }
    }

    fn chain() -> Plan {
        Plan {
            root: Node {
                children: vec![leaf("Seq Scan", 90.0)],
                ..leaf("Limit", 100.0)
            },
        }
    }

    fn drawn(graph: &Graph) -> String {
        graph
            .lines
            .iter()
            .flatten()
            .map(|segment| segment.text.as_str())
            .collect()
    }

    #[test]
    fn the_veil_sweeps_left_to_right_and_lifts() {
        let opening = Graph::draw(&chain(), 0, Clock::At(1))
            .veil
            .expect("revealing");
        let later = Graph::draw(&chain(), 0, Clock::At(20))
            .veil
            .expect("revealing");

        assert!(opening.front < later.front);
        assert_eq!(later.opacity(later.front), 0);
        assert_eq!(later.opacity(later.front.saturating_sub(SOFT)), 100);
        assert!((1..100).contains(&later.opacity(later.front - SOFT / 2)));
        assert_eq!(
            Graph::draw(&chain(), 0, Clock::At(SETTLED_FRAMES)).veil,
            None
        );
        assert_eq!(Graph::draw(&chain(), 0, Clock::Still).veil, None);
    }

    #[test]
    fn a_few_levels_take_a_second_and_many_take_at_most_five() {
        let fps = FRAMES_PER_SECOND;

        assert!(Veil::at(fps - 1, 40, 2).is_some());
        assert_eq!(Veil::at(fps, 40, 2), None);
        assert!(Veil::at(2 * fps - 1, 40, 15).is_some());
        assert_eq!(Veil::at(2 * fps, 40, 15), None);
        assert!(Veil::at(5 * fps - 1, 40, 80).is_some());
        assert_eq!(Veil::at(SETTLED_FRAMES, 40, 80), None);
    }

    #[test]
    fn a_hot_box_pulses_and_a_cool_one_does_not() {
        let border_of = |frame| {
            Graph::draw(&chain(), usize::MAX, Clock::At(frame)).lines[0]
                .iter()
                .map(|segment| segment.token)
                .collect::<Vec<_>>()
        };
        let lit_at = SETTLED_FRAMES.next_multiple_of(2 * PULSE_FRAMES);
        let lit = border_of(lit_at);
        let dark = border_of(lit_at + PULSE_FRAMES);

        assert!(
            lit.contains(&Some(Token::Severity(Severity::Danger))),
            "{lit:?}"
        );
        assert!(
            !dark.contains(&Some(Token::Severity(Severity::Danger))),
            "{dark:?}"
        );
        assert!(
            lit.contains(&Some(Token::Muted)) && dark.contains(&Some(Token::Muted)),
            "the 10% root stays muted throughout"
        );
    }

    #[test]
    fn still_draws_the_settled_graph_without_dots() {
        let still = drawn(&Graph::draw(&chain(), 0, Clock::Still));

        assert!(still.contains("Limit") && !still.contains('•'));
    }
}
