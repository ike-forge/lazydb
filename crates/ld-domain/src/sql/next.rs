//! Which keywords can follow the cursor, from the clause it sits in. A walk
//! over `lex`'s scan like `resolve`, but it tracks clauses, not names: it only
//! has to rank the popup, not colour anything.

use super::lex::{Kind, Piece};
use crate::engine::Engine;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Clause {
    #[default]
    Start,
    Select,
    From,
    Join,
    On,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Limit,
    Update,
    Set,
    Insert,
    Into,
    Values,
    Delete,
    /// A keyword this walk does not follow, or the inside of a `(` that is not
    /// a subquery.
    Other,
}

/// What the last significant piece left the position waiting for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Last {
    /// A clause keyword: its first operand comes next.
    #[default]
    Clause,
    /// An operand is complete: a name, a value, `*` or a `)`.
    Operand,
    /// `,`, `(`, an operator, `AND`: another operand comes next.
    Separator,
}

#[derive(Debug, Clone, Copy, Default)]
struct Walk {
    /// The statement's first clause, which decides what a later one leads to:
    /// `DELETE … WHERE` ends in `RETURNING`, `SELECT … WHERE` in `ORDER BY`.
    verb: Clause,
    clause: Clause,
    last: Last,
    /// The open condition has its operator, so `AND` rather than `IS` is next.
    compared: bool,
}

impl Walk {
    fn enter(&mut self, clause: Clause) {
        if self.verb == Clause::Start {
            self.verb = clause;
        }
        self.clause = clause;
        self.last = Last::Clause;
        self.compared = false;
    }

    fn keyword(&mut self, word: &str) {
        match word {
            "SELECT" => self.enter(Clause::Select),
            "FROM" => self.enter(Clause::From),
            "JOIN" => self.enter(Clause::Join),
            "ON" if self.clause == Clause::Join => self.enter(Clause::On),
            "WHERE" => self.enter(Clause::Where),
            "GROUP" => self.enter(Clause::GroupBy),
            "HAVING" => self.enter(Clause::Having),
            "ORDER" => self.enter(Clause::OrderBy),
            "LIMIT" => self.enter(Clause::Limit),
            "UPDATE" => self.enter(Clause::Update),
            "SET" => self.enter(Clause::Set),
            "INSERT" => self.enter(Clause::Insert),
            "INTO" if self.clause == Clause::Insert => self.enter(Clause::Into),
            "VALUES" => self.enter(Clause::Values),
            "DELETE" => self.enter(Clause::Delete),
            "AND" | "OR" => {
                self.last = Last::Separator;
                self.compared = false;
            }
            "IS" | "IN" | "LIKE" | "ILIKE" | "BETWEEN" | "NOT" | "CONTAINS" => {
                self.last = Last::Separator;
                self.compared = true;
            }
            // Ends an operand: `ORDER BY id DESC`, `CASE … END`.
            "ASC" | "DESC" | "END" => self.last = Last::Operand,
            // Lead into what follows without ending a clause: `GROUP BY`,
            // `LEFT JOIN`, `SELECT DISTINCT`.
            "BY" | "LEFT" | "RIGHT" | "INNER" | "FULL" | "OUTER" | "CROSS" | "DISTINCT" => {
                self.last = Last::Clause;
            }
            "AS" => self.last = Last::Separator,
            // Expressions, which stay inside the clause they appear in.
            "CASE" | "WHEN" | "THEN" | "ELSE" | "EXISTS" | "ANY" | "ALL" | "CAST" => {
                self.last = Last::Separator;
            }
            _ => {
                if self.verb == Clause::Start {
                    self.verb = Clause::Other;
                }
                self.clause = Clause::Other;
                self.last = Last::Clause;
            }
        }
    }
}

/// Most likely first. Empty where no keyword fits better than any other.
pub(crate) fn next(engine: Engine, scanned: &[Piece], before: usize) -> &'static [&'static str] {
    let walk = walk(scanned, before);

    match engine {
        Engine::Postgres => postgres(walk),
        Engine::Cassandra => cassandra(walk),
    }
}

/// Parentheses nest: a subquery is walked on its own and, once closed, is one
/// operand of the clause around it.
fn walk(scanned: &[Piece], before: usize) -> Walk {
    let mut stack: Vec<Walk> = Vec::new();
    let mut walk = Walk::default();
    let mut at = 0;

    for piece in scanned {
        if at >= before {
            break;
        }
        at += piece.text.chars().count();

        match piece.kind {
            Kind::Whitespace | Kind::Comment => {}
            Kind::Keyword => walk.keyword(&piece.text.to_ascii_uppercase()),
            Kind::Identifier | Kind::Literal => walk.last = Last::Operand,
            Kind::Punctuation => {
                for character in piece.text.chars() {
                    match character {
                        '(' => {
                            stack.push(walk);
                            walk = Walk {
                                clause: Clause::Other,
                                last: Last::Separator,
                                ..Walk::default()
                            };
                        }
                        ')' => {
                            walk = stack.pop().unwrap_or_default();
                            walk.last = Last::Operand;
                        }
                        ';' => {
                            stack.clear();
                            walk = Walk::default();
                        }
                        ',' => walk.last = Last::Separator,
                        '=' | '<' | '>' | '!' => {
                            walk.last = Last::Separator;
                            walk.compared = true;
                        }
                        '*' => walk.last = Last::Operand,
                        _ => {}
                    }
                }
            }
        }
    }

    walk
}

fn postgres(walk: Walk) -> &'static [&'static str] {
    const STATEMENTS: &[&str] = &[
        "SELECT",
        "INSERT INTO",
        "UPDATE",
        "DELETE FROM",
        "WITH",
        "EXPLAIN",
        "CREATE TABLE",
        "ALTER TABLE",
        "DROP TABLE",
        "BEGIN",
        "COMMIT",
        "ROLLBACK",
    ];
    const PREDICATES: &[&str] = &[
        "IS NULL",
        "IS NOT NULL",
        "IN",
        "LIKE",
        "ILIKE",
        "BETWEEN",
        "NOT",
    ];

    let mutates = matches!(walk.verb, Clause::Update | Clause::Delete);

    match (walk.clause, walk.last) {
        (Clause::Start, _) => STATEMENTS,
        (Clause::Select, Last::Clause) => &["DISTINCT", "CASE"],
        (Clause::Where | Clause::On | Clause::Having, Last::Clause | Last::Separator) => {
            &["NOT", "EXISTS", "CASE"]
        }
        (Clause::Select, Last::Operand) => &["FROM", "AS"],
        (Clause::From, Last::Operand) if walk.verb == Clause::Delete => {
            &["WHERE", "USING", "RETURNING"]
        }
        (Clause::From, Last::Operand) => &[
            "WHERE",
            "JOIN",
            "LEFT JOIN",
            "INNER JOIN",
            "GROUP BY",
            "ORDER BY",
            "LIMIT",
            "AS",
        ],
        (Clause::Join, Last::Operand) => &["ON", "USING", "AS"],
        (Clause::Where | Clause::On | Clause::Having, Last::Operand) if !walk.compared => {
            PREDICATES
        }
        (Clause::On, Last::Operand) => &[
            "AND",
            "OR",
            "JOIN",
            "LEFT JOIN",
            "INNER JOIN",
            "WHERE",
            "GROUP BY",
            "ORDER BY",
            "LIMIT",
        ],
        (Clause::Where, Last::Operand) if mutates => &["AND", "OR", "RETURNING"],
        (Clause::Where, Last::Operand) => &["AND", "OR", "GROUP BY", "ORDER BY", "LIMIT"],
        (Clause::Having, Last::Operand) => &["AND", "OR", "ORDER BY", "LIMIT"],
        (Clause::GroupBy, Last::Operand) => &["HAVING", "ORDER BY", "LIMIT"],
        (Clause::OrderBy, Last::Operand) => &["DESC", "ASC", "LIMIT", "OFFSET", "NULLS"],
        (Clause::Limit, Last::Operand) => &["OFFSET"],
        (Clause::Update, Last::Operand) => &["SET"],
        (Clause::Set, Last::Operand) => &["WHERE", "FROM", "RETURNING"],
        (Clause::Insert, _) => &["INTO"],
        (Clause::Into, Last::Operand) => &["VALUES", "SELECT", "DEFAULT VALUES"],
        (Clause::Values, Last::Operand) => &["RETURNING", "ON CONFLICT"],
        (Clause::Delete, _) => &["FROM"],
        _ => &[],
    }
}

/// CQL has no join and no `OR`; a read filters, a write is conditional.
fn cassandra(walk: Walk) -> &'static [&'static str] {
    const STATEMENTS: &[&str] = &[
        "SELECT",
        "INSERT INTO",
        "UPDATE",
        "DELETE FROM",
        "BEGIN BATCH",
        "USE",
        "CREATE TABLE",
        "ALTER TABLE",
        "DROP TABLE",
        "TRUNCATE",
    ];

    let reads = walk.verb == Clause::Select;

    match (walk.clause, walk.last) {
        (Clause::Start, _) => STATEMENTS,
        (Clause::Select, Last::Clause) => &["DISTINCT", "JSON"],
        (Clause::Select, Last::Operand) => &["FROM", "AS"],
        (Clause::From, Last::Operand) if reads => &[
            "WHERE",
            "LIMIT",
            "ALLOW FILTERING",
            "PER PARTITION LIMIT",
            "GROUP BY",
            "ORDER BY",
        ],
        (Clause::From, Last::Operand) => &["WHERE", "USING"],
        (Clause::Where, Last::Operand) if !walk.compared => &["IN", "CONTAINS", "CONTAINS KEY"],
        (Clause::Where, Last::Operand) if reads => {
            &["AND", "ORDER BY", "LIMIT", "ALLOW FILTERING", "GROUP BY"]
        }
        (Clause::Where, Last::Operand) => &["AND", "IF", "IF EXISTS"],
        (Clause::GroupBy, Last::Operand) => &["ORDER BY", "LIMIT", "ALLOW FILTERING"],
        (Clause::OrderBy, Last::Operand) => &["DESC", "ASC", "LIMIT", "ALLOW FILTERING"],
        (Clause::Limit, Last::Operand) => &["ALLOW FILTERING"],
        (Clause::Update, Last::Operand) => &["SET", "USING"],
        (Clause::Set, Last::Operand) => &["WHERE"],
        (Clause::Insert, _) => &["INTO"],
        (Clause::Into, Last::Operand) => &["VALUES", "JSON"],
        (Clause::Values, Last::Operand) => &["IF NOT EXISTS", "USING"],
        (Clause::Delete, _) => &["FROM"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::keywords;
    use crate::sql::lex::pieces;

    fn after(engine: Engine, text: &str) -> &'static [&'static str] {
        let scanned = pieces(engine, text);
        next(engine, &scanned, text.chars().count())
    }

    fn first(text: &str) -> Option<&'static str> {
        after(Engine::Postgres, text).first().copied()
    }

    #[test]
    fn each_clause_leads_to_the_one_that_usually_follows() {
        assert_eq!(first(""), Some("SELECT"));
        assert_eq!(first("SELECT id "), Some("FROM"));
        assert_eq!(first("SELECT * "), Some("FROM"));
        assert_eq!(first("SELECT id FROM shop.orders "), Some("WHERE"));
        assert_eq!(
            first("SELECT id FROM shop.orders o JOIN shop.items i "),
            Some("ON")
        );
        assert_eq!(first("SELECT 1 FROM t GROUP BY a "), Some("HAVING"));
        assert_eq!(first("SELECT 1 FROM t ORDER BY a "), Some("DESC"));
        assert_eq!(first("SELECT 1 FROM t LIMIT 10 "), Some("OFFSET"));
        assert_eq!(first("UPDATE t "), Some("SET"));
        assert_eq!(first("UPDATE t SET a = 1 "), Some("WHERE"));
        assert_eq!(first("INSERT "), Some("INTO"));
        assert_eq!(first("INSERT INTO t (a, b) "), Some("VALUES"));
        assert_eq!(first("DELETE "), Some("FROM"));
    }

    #[test]
    fn a_condition_wants_its_operator_before_it_wants_and() {
        assert_eq!(first("SELECT 1 FROM t WHERE a "), Some("IS NULL"));
        assert_eq!(first("SELECT 1 FROM t WHERE a = 1 "), Some("AND"));
        assert_eq!(first("SELECT 1 FROM t WHERE a IS NULL "), Some("AND"));
        assert_eq!(first("SELECT 1 FROM t WHERE a = 1 AND b "), Some("IS NULL"));
    }

    #[test]
    fn what_a_clause_ends_in_depends_on_the_statement() {
        assert!(after(Engine::Postgres, "DELETE FROM t WHERE a = 1 ").contains(&"RETURNING"));
        assert!(!after(Engine::Postgres, "SELECT 1 FROM t WHERE a = 1 ").contains(&"RETURNING"));
    }

    #[test]
    fn a_closed_subquery_is_one_operand_of_the_clause_around_it() {
        assert_eq!(
            first("SELECT 1 FROM t WHERE a IN (SELECT b FROM u WHERE c = 1) "),
            Some("AND")
        );
        assert_eq!(first("SELECT 1 FROM t WHERE a IN (SELECT b "), Some("FROM"));
    }

    #[test]
    fn a_semicolon_starts_over() {
        assert_eq!(first("SELECT 1 FROM t; "), Some("SELECT"));
    }

    #[test]
    fn an_expression_stays_inside_its_clause() {
        assert_eq!(first("SELECT CASE WHEN a THEN 1 END "), Some("FROM"));
    }

    #[test]
    fn cql_reads_filter_and_writes_are_conditional() {
        let read = after(Engine::Cassandra, "SELECT * FROM ks.t WHERE a = 1 ");
        let write = after(Engine::Cassandra, "DELETE FROM ks.t WHERE a = 1 ");

        assert!(read.contains(&"ALLOW FILTERING"));
        assert!(write.contains(&"IF EXISTS"));
        assert!(!read.contains(&"OR"), "CQL has no OR");
    }

    #[test]
    fn every_word_offered_is_one_the_engine_reads_as_grammar() {
        let walks = [
            Clause::Start,
            Clause::Select,
            Clause::From,
            Clause::Join,
            Clause::On,
            Clause::Where,
            Clause::GroupBy,
            Clause::Having,
            Clause::OrderBy,
            Clause::Limit,
            Clause::Update,
            Clause::Set,
            Clause::Insert,
            Clause::Into,
            Clause::Values,
            Clause::Delete,
            Clause::Other,
        ]
        .into_iter()
        .flat_map(|clause| {
            [Clause::Select, Clause::Delete, Clause::Update]
                .into_iter()
                .flat_map(move |verb| {
                    [Last::Clause, Last::Operand, Last::Separator]
                        .into_iter()
                        .flat_map(move |last| {
                            [false, true].map(|compared| Walk {
                                verb,
                                clause,
                                last,
                                compared,
                            })
                        })
                })
        });

        for walk in walks {
            for (engine, offered) in [
                (Engine::Postgres, postgres(walk)),
                (Engine::Cassandra, cassandra(walk)),
            ] {
                for word in offered.iter().flat_map(|phrase| phrase.split(' ')) {
                    assert!(
                        keywords::is_keyword(engine, word) || keywords::is_value_word(engine, word),
                        "{engine:?}: {word} would be offered but is not grammar"
                    );
                }
            }
        }
    }
}
