//! A typed `SELECT` read closely enough to tell whether its rows are one
//! table's rows, each carrying its key as the table holds it.

use super::Name;
use super::lex::{self, Kind, Piece};
use super::resolve::fold;
use super::resolve::{Statement, resolve};
use crate::engine::Engine;

/// Why a typed statement's rows are not one table's rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotTableRows {
    NotOneTable,
    /// A group stands for several rows.
    Grouped,
    /// Each row is folded into one text column.
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRead {
    pub table: Name,
    selected: Vec<Selector>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Selector {
    /// `*` or `o.*`.
    Every,
    /// A bare column, under its alias or its own name.
    Column { name: String, heading: String },
    /// Without an alias, the heading is the engine's to derive: Postgres heads
    /// `id::text` as `id`. Every word in it is a heading it may get.
    Expression { headings: Vec<String> },
}

impl Selector {
    fn may_head(&self, column: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Column { heading, .. } => heading == column,
            Self::Expression { headings } => headings.iter().any(|heading| heading == column),
        }
    }

    fn passes(&self, column: &str) -> bool {
        match self {
            Self::Every => true,
            Self::Column { name, .. } => name == column,
            Self::Expression { .. } => false,
        }
    }
}

impl TableRead {
    /// `column`'s heading holds the column itself: exactly one selector may
    /// head it, and that one is the column unaliased or under its own name.
    #[must_use]
    pub fn passes_through(&self, column: &str) -> bool {
        let mut heading = self
            .selected
            .iter()
            .filter(|selector| selector.may_head(column));

        matches!(
            (heading.next(), heading.next()),
            (Some(selector), None) if selector.passes(column)
        )
    }
}

/// One `SELECT` over one table, not grouped.
///
/// # Errors
///
/// Which of those the statement is not.
pub fn table_read(engine: Engine, sql: &str) -> Result<TableRead, NotTableRows> {
    let scanned = lex::pieces(engine, sql);
    let analysis = resolve(engine, &scanned);

    if analysis.statements() != 1 || analysis.statement_at(0) != Statement::Select {
        return Err(NotTableRows::NotOneTable);
    }
    let [table] = analysis.tables_at(0) else {
        return Err(NotTableRows::NotOneTable);
    };

    let words: Vec<&Piece> = scanned
        .iter()
        .filter(|piece| !matches!(piece.kind, Kind::Whitespace | Kind::Comment))
        .collect();
    // `WITH` and `TABLE` also read as a `Select`.
    let Some((first, rest)) = words.split_first() else {
        return Err(NotTableRows::NotOneTable);
    };
    if !is_keyword(first, "SELECT") {
        return Err(NotTableRows::NotOneTable);
    }

    let (list, tail) = split_at_from(rest);
    for word in outside_parentheses(tail) {
        if ["UNION", "INTERSECT", "EXCEPT"]
            .iter()
            .any(|keyword| is_keyword(word, keyword))
        {
            return Err(NotTableRows::NotOneTable);
        }
        if is_keyword(word, "GROUP") || is_keyword(word, "HAVING") {
            return Err(NotTableRows::Grouped);
        }
    }

    let list = quantifier_skipped(engine, list)?;

    Ok(TableRead {
        table: table.clone(),
        selected: items(list).into_iter().map(selector).collect(),
    })
}

fn is_keyword(piece: &Piece, keyword: &str) -> bool {
    piece.kind == Kind::Keyword && piece.text.eq_ignore_ascii_case(keyword)
}

fn is_punctuation(piece: &Piece, text: &str) -> bool {
    piece.kind == Kind::Punctuation && piece.text == text
}

/// Depth after each word: a `FROM` inside `extract(year FROM t)` is not the
/// clause.
fn depths<'a>(words: &'a [&'a Piece]) -> impl Iterator<Item = (usize, &'a Piece)> {
    words.iter().scan(0_usize, |depth, word| {
        let at = *depth;
        for character in word.text.chars().filter(|_| word.kind == Kind::Punctuation) {
            match character {
                '(' | '[' => *depth += 1,
                ')' | ']' => *depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        Some((at.min(*depth), *word))
    })
}

fn outside_parentheses<'a>(words: &'a [&'a Piece]) -> impl Iterator<Item = &'a Piece> {
    depths(words)
        .filter(|(depth, _)| *depth == 0)
        .map(|(_, word)| word)
}

fn split_at_from<'a>(words: &'a [&'a Piece]) -> (&'a [&'a Piece], &'a [&'a Piece]) {
    let at = depths(words)
        .position(|(depth, word)| depth == 0 && is_keyword(word, "FROM"))
        .unwrap_or(words.len());

    words.split_at(at)
}

/// `DISTINCT` keeps rows whole when the key is selected, so it changes
/// nothing; `DISTINCT ON (…)` only picks which row stands.
fn quantifier_skipped<'a>(
    engine: Engine,
    list: &'a [&'a Piece],
) -> Result<&'a [&'a Piece], NotTableRows> {
    match list {
        [json, ..] if engine == Engine::Cassandra && is_keyword(json, "JSON") => {
            Err(NotTableRows::Json)
        }
        [all, rest @ ..] if is_keyword(all, "ALL") => Ok(rest),
        [distinct, on, rest @ ..] if is_keyword(distinct, "DISTINCT") && is_keyword(on, "ON") => {
            let close = depths(rest)
                .position(|(depth, word)| depth == 0 && is_punctuation(word, ")"))
                .map_or(rest.len(), |at| at + 1);
            Ok(&rest[close..])
        }
        [distinct, rest @ ..] if is_keyword(distinct, "DISTINCT") => Ok(rest),
        _ => Ok(list),
    }
}

fn items<'a>(list: &'a [&'a Piece]) -> Vec<&'a [&'a Piece]> {
    let mut items = Vec::new();
    let mut start = 0;

    for (at, (depth, word)) in depths(list).enumerate() {
        if depth == 0 && is_punctuation(word, ",") {
            items.push(&list[start..at]);
            start = at + 1;
        }
    }
    items.push(&list[start..]);

    items
}

fn selector(item: &[&Piece]) -> Selector {
    let (body, alias) = aliased(item);

    match body {
        [star] if is_punctuation(star, "*") => return Selector::Every,
        [qualifier, dot, star]
            if qualifier.kind == Kind::Identifier
                && is_punctuation(dot, ".")
                && is_punctuation(star, "*") =>
        {
            return Selector::Every;
        }
        _ => {}
    }

    if let Some(name) = column(body) {
        return Selector::Column {
            heading: alias.unwrap_or_else(|| name.clone()),
            name,
        };
    }

    Selector::Expression {
        headings: alias.map_or_else(
            || {
                body.iter()
                    .filter(|word| matches!(word.kind, Kind::Identifier | Kind::Keyword))
                    .map(|word| fold(&word.text))
                    .collect()
            },
            |alias| vec![alias],
        ),
    }
}

/// `x AS a`, or `x a` where `x` ends in a word or `)`: `x + a` is no alias.
fn aliased<'a, 'b>(item: &'a [&'b Piece]) -> (&'a [&'b Piece], Option<String>) {
    match item {
        [body @ .., as_, alias] if !body.is_empty() && is_keyword(as_, "AS") => (
            body,
            (alias.kind == Kind::Identifier).then(|| fold(&alias.text)),
        ),
        [body @ .., before, alias]
            if alias.kind == Kind::Identifier
                && (matches!(
                    before.kind,
                    Kind::Identifier | Kind::Keyword | Kind::Literal
                ) || is_punctuation(before, ")")) =>
        {
            (&item[..=body.len()], Some(fold(&alias.text)))
        }
        _ => (item, None),
    }
}

/// `c`, `t.c` or `s.t.c`.
fn column(body: &[&Piece]) -> Option<String> {
    let (last, qualifiers) = body.split_last()?;
    if last.kind != Kind::Identifier || qualifiers.len() > 4 {
        return None;
    }

    let mut pairs = qualifiers.chunks_exact(2);
    let qualified = pairs
        .by_ref()
        .all(|pair| pair[0].kind == Kind::Identifier && is_punctuation(pair[1], "."));

    (qualified && pairs.remainder().is_empty()).then(|| fold(&last.text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(engine: Engine, sql: &str) -> TableRead {
        table_read(engine, sql).expect("a read of one table")
    }

    fn passes(sql: &str, column: &str) -> bool {
        read(Engine::Postgres, sql).passes_through(column)
    }

    #[test]
    fn a_star_or_a_bare_column_passes_the_key_through() {
        assert!(passes("SELECT * FROM shop.orders", "id"));
        assert!(passes("SELECT o.* FROM shop.orders o", "id"));
        assert!(passes("SELECT id, note FROM shop.orders", "id"));
        assert!(passes("SELECT o.id FROM shop.orders o", "id"));
        assert!(passes("SELECT shop.orders.id FROM shop.orders", "id"));
        assert!(passes("SELECT \"id\" FROM shop.orders", "id"));
        assert!(passes("SELECT id AS id FROM shop.orders", "id"));
    }

    #[test]
    fn a_column_under_another_heading_does_not() {
        assert!(!passes("SELECT id AS order_id FROM shop.orders", "id"));
        assert!(!passes("SELECT id order_id FROM shop.orders", "id"));
        assert!(!passes("SELECT note FROM shop.orders", "id"));
    }

    #[test]
    fn another_column_or_expression_under_the_keys_heading_does_not() {
        assert!(!passes("SELECT note AS id FROM shop.orders", "id"));
        assert!(!passes("SELECT note id FROM shop.orders", "id"));
        assert!(!passes("SELECT id::text FROM shop.orders", "id"));
        assert!(!passes("SELECT lower(id) AS id FROM shop.orders", "id"));
        assert!(
            !passes("SELECT *, id::text FROM shop.orders", "id"),
            "two headings may be the key's"
        );
        assert!(!passes("SELECT id, id FROM shop.orders", "id"));
    }

    #[test]
    fn an_expression_heading_elsewhere_leaves_the_key_alone() {
        assert!(passes("SELECT id, lower(note) FROM shop.orders", "id"));
        assert!(passes(
            "SELECT id, note || 'x' AS label FROM shop.orders",
            "id"
        ));
        assert!(passes("SELECT id, total + vat FROM shop.orders", "id"));
    }

    #[test]
    fn a_filter_a_limit_or_a_distinct_keeps_rows_whole() {
        assert!(passes(
            "SELECT DISTINCT id FROM shop.orders WHERE id IN (SELECT 1) LIMIT 5;",
            "id"
        ));
        assert!(passes(
            "SELECT DISTINCT ON (note) id FROM shop.orders WHERE note = 'a' ORDER BY note",
            "id"
        ));
        assert!(
            read(
                Engine::Cassandra,
                "SELECT pk, ck FROM ks.t WHERE pk = 'a' LIMIT 5 ALLOW FILTERING"
            )
            .passes_through("ck")
        );
    }

    #[test]
    fn the_table_is_named_as_written() {
        let qualified = read(Engine::Cassandra, "select * from fleet.journeys");
        let bare = read(Engine::Cassandra, "SELECT * FROM journeys");

        assert_eq!(qualified.table.namespace.as_deref(), Some("fleet"));
        assert_eq!(qualified.table.table, "journeys");
        assert_eq!(bare.table.namespace, None);
    }

    #[test]
    fn what_is_not_one_tables_rows_says_why() {
        for (engine, sql, why) in [
            (
                Engine::Postgres,
                "SELECT * FROM a JOIN b ON a.id = b.id",
                NotTableRows::NotOneTable,
            ),
            (
                Engine::Postgres,
                "SELECT id FROM a UNION SELECT id FROM a",
                NotTableRows::NotOneTable,
            ),
            (
                Engine::Postgres,
                "WITH x AS (SELECT * FROM a) SELECT * FROM a",
                NotTableRows::NotOneTable,
            ),
            (
                Engine::Postgres,
                "SELECT * FROM a; SELECT * FROM a",
                NotTableRows::NotOneTable,
            ),
            (
                Engine::Postgres,
                "DELETE FROM a WHERE id = 1",
                NotTableRows::NotOneTable,
            ),
            (
                Engine::Postgres,
                "SELECT id FROM a GROUP BY id",
                NotTableRows::Grouped,
            ),
            (
                Engine::Cassandra,
                "SELECT pk, ck FROM ks.t GROUP BY pk",
                NotTableRows::Grouped,
            ),
            (
                Engine::Cassandra,
                "SELECT JSON * FROM ks.t",
                NotTableRows::Json,
            ),
        ] {
            assert_eq!(table_read(engine, sql), Err(why), "{sql}");
        }
    }
}
