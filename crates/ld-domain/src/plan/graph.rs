//! A plan drawn left to right, as SQL Server draws one: the root on the left,
//! each child a column further right, a parent level with its first child.
//! Rows flow right to left, so the arrows point at the parent.

use crate::style::{Segment, Severity, Token};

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
}

type Cell = (char, Option<Token>);

impl Graph {
    /// `selected` is a [`Plan::flat`] index; out of range selects nothing.
    #[must_use]
    pub fn draw(plan: &Plan, selected: usize) -> Self {
        let flat = plan.flat();
        let texts: Vec<Texts> = flat
            .iter()
            .map(|entry| Texts::of(plan, entry.node))
            .collect();

        let depth = flat.iter().map(|entry| entry.depth).max().unwrap_or(0) + 1;
        let mut columns = vec![0; depth];
        for (entry, text) in flat.iter().zip(&texts) {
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
        let boxes: Vec<Placed> = flat
            .iter()
            .zip(&tops)
            .map(|(entry, &y)| Placed {
                x: lefts[entry.depth],
                y,
                width: columns[entry.depth],
            })
            .collect();

        let width = lefts.last().copied().unwrap_or(0) + columns.last().copied().unwrap_or(0);
        let mut canvas = vec![vec![(' ', None); width]; bottom.saturating_sub(1)];

        for (index, entry) in flat.iter().enumerate() {
            let children: Vec<usize> = (index + 1..flat.len())
                .filter(|&child| flat[child].parent == Some(index))
                .collect();
            if !children.is_empty() {
                edges(
                    &mut canvas,
                    boxes[index],
                    &children,
                    &boxes,
                    lefts[entry.depth + 1],
                );
            }
            framed(&mut canvas, boxes[index], &texts[index], index == selected);
        }

        Self {
            lines: canvas.iter().map(|row| segments(row)).collect(),
            boxes,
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

fn framed(canvas: &mut [Vec<Cell>], at: Placed, texts: &Texts, selected: bool) {
    let border = Some(if selected {
        Token::Focused
    } else {
        Token::Muted
    });
    let (left, right) = (at.x, at.x + at.width - 1);
    let (top, bottom) = (at.y, at.y + BOX_H - 1);

    canvas[top][left + 1..right].fill(('─', border));
    canvas[bottom][left + 1..right].fill(('─', border));
    for line in &mut canvas[top + 1..bottom] {
        // An edge may already have marked where it meets the border.
        if line[left].0 != '┤' {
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
        texts.heat,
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
        texts.heat,
    );
}

/// From the parent's right border to each child's left one, through a trunk
/// just left of the children's column.
fn edges(
    canvas: &mut [Vec<Cell>],
    parent: Placed,
    children: &[usize],
    boxes: &[Placed],
    column: usize,
) {
    let edge = Some(Token::Muted);
    let trunk = column - 2;
    let rows: Vec<usize> = children.iter().map(|&child| boxes[child].y + 2).collect();
    let (first, last) = (rows[0], rows[rows.len() - 1]);

    canvas[first][parent.x + parent.width] = ('◄', edge);
    canvas[first][parent.x + parent.width + 1..column].fill(('─', edge));
    for line in canvas.iter_mut().take(last).skip(first + 1) {
        line[trunk] = ('│', edge);
    }
    for (at, &row) in rows.iter().enumerate() {
        let joint = match (at, at + 1 == rows.len()) {
            (0, true) => '─',
            (0, false) => '┬',
            (_, true) => '└',
            (_, false) => '├',
        };
        canvas[row][trunk] = (joint, edge);
        canvas[row][trunk + 1..column].fill(('─', edge));
        canvas[row][column] = ('┤', edge);
    }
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
        let graph = Graph::draw(&join(), 0);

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
        let graph = Graph::draw(&join(), 0);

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
        let graph = Graph::draw(&join(), 1);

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

        let graph = Graph::draw(&plan, 0);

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

        let graph = Graph::draw(&plan, 0);

        let third: String = graph.lines[3].iter().map(|s| s.text.as_str()).collect();
        assert_eq!(third, "│ 1204 rows · 12.3 ms 100% │");
    }
}
