//! The edges of a plan's graph: how heavy each is drawn, and the rows that
//! move along it from child to parent.

use crate::style::{Severity, Token};

use super::graph::{Cell, Clock, Placed};

/// Frames a dot takes to move one cell: about seven cells a second at 60 fps.
const FRAMES_PER_CELL: u32 = 9;

/// While it runs, rows are unknown: every edge flows at one sparse pace.
const RUNNING_SPACING: u32 = 16;

/// By the rows an edge carries, as SQL Server thickens its arrows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Weight {
    Light,
    Heavy,
    Double,
}

struct Glyphs {
    across: char,
    down: char,
    /// Where the first child meets a trunk that goes on down.
    fork: char,
    branch: char,
    last: char,
    /// Into a child's light left border.
    into: char,
}

impl Weight {
    pub(super) const fn of(rows: u64) -> Self {
        match rows {
            0..100 => Self::Light,
            100..10_000 => Self::Heavy,
            10_000.. => Self::Double,
        }
    }

    const fn glyphs(self) -> Glyphs {
        match self {
            Self::Light => Glyphs {
                across: '─',
                down: '│',
                fork: '┬',
                branch: '├',
                last: '└',
                into: '┤',
            },
            Self::Heavy => Glyphs {
                across: '━',
                down: '┃',
                fork: '┳',
                branch: '┣',
                last: '┗',
                into: '┥',
            },
            Self::Double => Glyphs {
                across: '═',
                down: '║',
                fork: '╦',
                branch: '╠',
                last: '╚',
                into: '╡',
            },
        }
    }
}

/// What a box's left border may already hold where an edge meets it.
pub(super) const fn is_entry(character: char) -> bool {
    matches!(character, '┤' | '┥' | '╡')
}

/// Fewer rows, sparser dots; none where nothing flowed.
const fn spacing(rows: u64) -> Option<u32> {
    match rows {
        0 => None,
        1..10 => Some(24),
        10..100 => Some(20),
        100..1_000 => Some(16),
        1_000..10_000 => Some(12),
        10_000..100_000 => Some(8),
        100_000.. => Some(6),
    }
}

/// A parent and its children, rows by child in the same order.
pub(super) struct Family<'a> {
    pub(super) parent: Placed,
    pub(super) children: &'a [Placed],
    pub(super) rows: &'a [u64],
    /// The children's column: the trunk runs two cells left of it.
    pub(super) column: usize,
}

/// From the parent's right border to each child's left one, through a trunk
/// just left of the children's column. The trunk carries every child's rows,
/// so it is as heavy as the heaviest.
pub(super) fn draw(canvas: &mut [Vec<Cell>], family: &Family, clock: Clock) {
    let edge = Some(Token::Muted);
    let trunk = family.column - 2;
    let lines: Vec<usize> = family.children.iter().map(|child| child.y + 2).collect();
    let (first, last) = (lines[0], lines[lines.len() - 1]);
    let heaviest = family
        .rows
        .iter()
        .map(|&rows| Weight::of(rows))
        .max()
        .unwrap_or(Weight::Light)
        .glyphs();
    let head = family.parent.x + family.parent.width;

    canvas[first][head] = ('◄', edge);
    canvas[first][head + 1..trunk].fill((heaviest.across, edge));
    for line in canvas.iter_mut().take(last).skip(first + 1) {
        line[trunk] = (heaviest.down, edge);
    }
    for (at, (&line, &rows)) in lines.iter().zip(family.rows).enumerate() {
        let own = Weight::of(rows).glyphs();
        let joint = match (at, at + 1 == lines.len()) {
            (0, true) => heaviest.across,
            (0, false) => heaviest.fork,
            (_, true) => heaviest.last,
            (_, false) => heaviest.branch,
        };
        canvas[line][trunk] = (joint, edge);
        canvas[line][trunk + 1..family.column].fill((own.across, edge));
        canvas[line][family.column] = (own.into, edge);
    }

    let (frame, running) = match clock {
        Clock::Still => return,
        Clock::At(frame) => (frame, false),
        Clock::Running(frame) => (frame, true),
    };
    for (&line, &rows) in lines.iter().zip(family.rows) {
        let spacing = if running {
            Some(RUNNING_SPACING)
        } else {
            spacing(rows)
        };
        dots(
            canvas,
            &path(line, first, trunk, head, family.column),
            spacing,
            frame,
        );
    }
}

/// Child to parent: along the child's line to the trunk, up it, then along
/// the first line to the arrow.
fn path(
    line: usize,
    first: usize,
    trunk: usize,
    head: usize,
    column: usize,
) -> Vec<(usize, usize)> {
    let along = (trunk..column).rev().map(|x| (line, x));
    let up = (first..line).rev().map(|y| (y, trunk));
    let home = (head + 1..trunk).rev().map(|x| (first, x));

    along.chain(up).chain(home).collect()
}

fn dots(canvas: &mut [Vec<Cell>], path: &[(usize, usize)], spacing: Option<u32>, frame: u32) {
    let Some(spacing) = spacing else {
        return;
    };
    let moved = frame / FRAMES_PER_CELL;
    let dot = Some(Token::Severity(Severity::Info));

    for (at, &(y, x)) in (0u32..).zip(path) {
        if (at + spacing - moved % spacing).is_multiple_of(spacing) {
            canvas[y][x] = ('•', dot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(width: usize, height: usize) -> Vec<Vec<Cell>> {
        vec![vec![(' ', None); width]; height]
    }

    fn text(canvas: &[Vec<Cell>]) -> Vec<String> {
        canvas
            .iter()
            .map(|line| line.iter().map(|cell| cell.0).collect::<String>())
            .map(|line| line.trim_end().to_owned())
            .collect()
    }

    fn family<'a>(children: &'a [Placed], rows: &'a [u64]) -> Family<'a> {
        Family {
            parent: Placed {
                x: 0,
                y: 0,
                width: 4,
            },
            children,
            rows,
            column: 9,
        }
    }

    const CHILDREN: [Placed; 2] = [
        Placed {
            x: 9,
            y: 0,
            width: 4,
        },
        Placed {
            x: 9,
            y: 6,
            width: 4,
        },
    ];

    #[test]
    fn each_edge_is_as_heavy_as_its_rows_and_the_trunk_as_the_heaviest() {
        let mut canvas = canvas(10, 9);

        draw(&mut canvas, &family(&CHILDREN, &[50, 5_000]), Clock::Still);

        assert_eq!(
            text(&canvas)[2..],
            [
                "    ◄━━┳─┤",
                "       ┃",
                "       ┃",
                "       ┃",
                "       ┃",
                "       ┃",
                "       ┗━┥",
            ]
        );
    }

    #[test]
    fn dots_move_from_child_to_parent() {
        let rows = [5_000];
        let children = &CHILDREN[..1];

        let at = |frame| {
            let mut canvas = canvas(10, 3);
            draw(&mut canvas, &family(children, &rows), Clock::At(frame));
            text(&canvas)[2].clone()
        };

        assert_eq!(at(0), "    ◄━━━•┥");
        assert_eq!(at(FRAMES_PER_CELL), "    ◄━━•━┥");
        assert_eq!(at(2 * FRAMES_PER_CELL), "    ◄━•━━┥");
    }

    #[test]
    fn an_edge_that_carried_nothing_stays_still() {
        let mut canvas = canvas(10, 3);

        draw(&mut canvas, &family(&CHILDREN[..1], &[0]), Clock::At(7));

        assert_eq!(text(&canvas)[2], "    ◄────┤");
    }

    #[test]
    fn while_running_even_an_empty_edge_flows() {
        let mut canvas = canvas(10, 3);

        draw(
            &mut canvas,
            &family(&CHILDREN[..1], &[0]),
            Clock::Running(0),
        );

        assert_eq!(text(&canvas)[2], "    ◄───•┤");
    }
}
