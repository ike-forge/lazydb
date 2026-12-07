//! Laying a statement out without parsing it: whitespace is rebuilt and
//! keywords upper-cased, nothing reordered or dropped, so a misread buffer
//! comes back oddly laid out rather than changed.

use super::keywords;
use super::lex::{Kind, Piece, pieces};
use crate::engine::Engine;

/// Two: the panel is short and narrow.
const INDENT: &str = "  ";

/// Past this a line is broken at its commas, else around its widest brackets.
const WIDTH: usize = 80;

/// Idempotent.
#[must_use]
pub fn format(engine: Engine, text: &str) -> String {
    let mut out = Layout {
        engine,
        ..Layout::default()
    };

    for piece in pieces(engine, text).into_iter().filter(is_written) {
        out.push(&piece);
    }

    out.finish()
}

fn is_written(piece: &Piece) -> bool {
    piece.kind != Kind::Whitespace
}

#[derive(Default)]
struct Layout {
    engine: Engine,
    lines: Vec<Line>,
    line: Line,
    /// A clause keyword inside brackets is not a clause.
    depth: usize,
    /// A blank line between statements.
    separate: bool,
    /// CQL batch members are indented, so statement boundaries show without
    /// reading for `;`.
    batched: bool,
    previous: Option<Piece>,
}

impl Layout {
    fn push(&mut self, piece: &Piece) {
        // Rules read the piece as written: `from` opens a clause as `FROM`
        // does.
        let piece = &Piece {
            kind: piece.kind,
            text: self.written(piece),
        };

        if std::mem::take(&mut self.separate) {
            self.lines.push(Line::default());
        }

        // The indent was written when the last member's `;` wrapped; take it
        // back.
        if self.batched && piece.text == "APPLY" {
            self.batched = false;
            if self.blank() {
                self.line.indent = 0;
            }
        }

        if self.breaks_before(piece) {
            self.wrap(continues(&piece.text));
        }

        let spaced = self.spaces_before(piece);
        self.line.words.push(Word {
            piece: piece.clone(),
            spaced,
        });
        self.track(piece);

        if ends_a_line(piece) {
            self.wrap(false);
        }

        self.separate = piece.text == ";" && !self.batched;
    }

    /// A name's case is load-bearing, and a literal's case is its value.
    /// `key` is a name to the lexer, since columns are called that, but after
    /// `PRIMARY` or `FOREIGN` it is grammar.
    fn written(&self, piece: &Piece) -> String {
        let after_key_word = self
            .previous
            .as_ref()
            .is_some_and(|previous| matches!(previous.text.as_str(), "PRIMARY" | "FOREIGN"));

        if piece.kind == Kind::Keyword || (after_key_word && piece.text.eq_ignore_ascii_case("key"))
        {
            piece.text.to_ascii_uppercase()
        } else {
            piece.text.clone()
        }
    }

    fn blank(&self) -> bool {
        self.line.words.is_empty()
    }

    /// Compound clauses (`INSERT INTO`, `LEFT JOIN`) stay whole.
    fn breaks_before(&self, piece: &Piece) -> bool {
        if self.blank() || self.depth > 0 || piece.kind != Kind::Keyword {
            return false;
        }

        let compound = self.previous.as_ref().is_some_and(|previous| {
            previous.kind == Kind::Keyword
                && compound(self.engine).contains(&(previous.text.as_str(), piece.text.as_str()))
        });

        !compound && clauses(self.engine).contains(&piece.text.as_str())
    }

    fn spaces_before(&self, piece: &Piece) -> bool {
        if self.blank() {
            return false;
        }

        let Some(previous) = self.previous.as_ref() else {
            return false;
        };

        if piece.kind == Kind::Comment {
            return true;
        }

        // `:` binds left always; right only in a Postgres `::` cast, since
        // in CQL it separates a map's key from its value.
        let cast = self.engine == Engine::Postgres;
        if tight_after(&previous.text, cast) || tight_before(&piece.text) {
            return false;
        }

        // A type's modifier binds as a call's arguments do: `numeric(10, 2)`.
        let typed =
            previous.kind == Kind::Keyword && keywords::is_type(self.engine, &previous.text);

        !(piece.text == "("
            && (typed || (previous.kind == Kind::Identifier && self.binds_brackets())))
    }

    /// `count(id)` and `INSERT INTO orders (id)` are the same pieces; the
    /// line's opening clause tells them apart.
    fn binds_brackets(&self) -> bool {
        !self
            .line
            .words
            .first()
            .is_some_and(|first| DEFINES.contains(&first.piece.text.as_str()))
    }

    fn track(&mut self, piece: &Piece) {
        match piece.text.as_str() {
            "(" | "[" | "{" => self.depth += 1,
            ")" | "]" | "}" => self.depth = self.depth.saturating_sub(1),
            _ => {}
        }

        if self.engine == Engine::Cassandra
            && piece.text == "BATCH"
            && self
                .previous
                .as_ref()
                .is_some_and(|previous| previous.text == "BEGIN")
        {
            self.batched = true;
        }

        self.previous = Some(piece.clone());
    }

    /// A blank line is not closed, so consecutive clause keywords leave no gap.
    fn wrap(&mut self, indented: bool) {
        if self.blank() {
            self.line = Line::default();
            return;
        }

        self.lines.push(std::mem::take(&mut self.line));
        self.line.indent = usize::from(self.batched) + usize::from(indented);
    }

    fn finish(mut self) -> String {
        self.wrap(false);

        let engine = self.engine;
        self.lines
            .into_iter()
            .flat_map(|line| line.fit(engine))
            .map(|line| line.render())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A line comment is always a line's last word, so no split can put code
/// after one.
#[derive(Default, Clone)]
struct Line {
    indent: usize,
    words: Vec<Word>,
}

#[derive(Clone)]
struct Word {
    piece: Piece,
    spaced: bool,
}

impl Line {
    fn of(indent: usize, words: &[Word]) -> Self {
        Self {
            indent,
            words: words.to_vec(),
        }
    }

    fn render(&self) -> String {
        let mut out = INDENT.repeat(self.indent);
        for (at, word) in self.words.iter().enumerate() {
            if at > 0 && word.spaced {
                out.push(' ');
            }
            out.push_str(&word.piece.text);
        }

        out
    }

    /// A block comment or dollar-quoted body may span lines.
    fn width(&self) -> usize {
        self.render()
            .lines()
            .map(|line| line.chars().count())
            .max()
            .unwrap_or(0)
    }

    /// Every split leaves each line fewer words, so this terminates.
    fn fit(self, engine: Engine) -> Vec<Self> {
        if self.width() <= WIDTH {
            return vec![self];
        }

        match self.at_commas(engine).or_else(|| self.around_brackets()) {
            Some(lines) => lines
                .into_iter()
                .flat_map(|line| line.fit(engine))
                .collect(),
            None => vec![self],
        }
    }

    /// `SELECT a, b` becomes `SELECT` over one item per line.
    fn at_commas(&self, engine: Engine) -> Option<Vec<Self>> {
        let commas = commas(&self.words);
        let first_comma = *commas.first()?;

        let head = self.head(engine);
        let mut lines = Vec::new();
        let mut start = 0;
        if head > 0 && head < first_comma {
            lines.push(Self::of(self.indent, &self.words[..head]));
            start = head;
        }

        for end in commas
            .into_iter()
            .map(|comma| comma + 1)
            .chain([self.words.len()])
        {
            if start < end {
                let indent = self.indent + usize::from(!lines.is_empty());
                lines.push(Self::of(indent, &self.words[start..end]));
                start = end;
            }
        }

        (lines.len() > 1).then_some(lines)
    }

    /// The clause the items belong to: `SELECT`, `ORDER BY`, `SELECT DISTINCT`.
    fn head(&self, engine: Engine) -> usize {
        let opens = self.words.first().is_some_and(|first| {
            first.piece.kind == Kind::Keyword
                && clauses(engine).contains(&first.piece.text.as_str())
        });
        if !opens {
            return 0;
        }

        1 + self.words[1..]
            .iter()
            .take_while(|word| {
                word.piece.kind == Kind::Keyword
                    && matches!(word.piece.text.as_str(), "BY" | "DISTINCT" | "ALL")
            })
            .count()
    }

    /// `IN (a, b)` becomes `IN (`, one item per line, then `)`.
    fn around_brackets(&self) -> Option<Vec<Self>> {
        let (open, close) = groups(&self.words)
            .into_iter()
            .filter(|(open, close)| close - open > 1)
            .max_by_key(|&(open, close)| {
                // Ties go to the first.
                (
                    Self::of(0, &self.words[open + 1..close]).width(),
                    usize::MAX - open,
                )
            })?;

        let content = &self.words[open + 1..close];
        let mut lines = vec![Self::of(self.indent, &self.words[..=open])];
        let mut start = 0;
        for end in commas(content)
            .into_iter()
            .map(|comma| comma + 1)
            .chain([content.len()])
        {
            lines.push(Self::of(self.indent + 1, &content[start..end]));
            start = end;
        }
        lines.push(Self::of(self.indent, &self.words[close..]));

        Some(lines)
    }
}

/// A line may open inside brackets a line comment broke; its stray closers
/// are ignored.
fn commas(words: &[Word]) -> Vec<usize> {
    let mut depth = 0_usize;
    let mut found = Vec::new();
    for (at, word) in words.iter().enumerate() {
        match word.piece.text.as_str() {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth = depth.saturating_sub(1),
            "," if depth == 0 => found.push(at),
            _ => {}
        }
    }

    found
}

/// Outermost matched pairs, as opener and closer positions.
fn groups(words: &[Word]) -> Vec<(usize, usize)> {
    let mut open = Vec::new();
    let mut found = Vec::new();
    for (at, word) in words.iter().enumerate() {
        match word.piece.text.as_str() {
            "(" | "[" | "{" => open.push(at),
            ")" | "]" | "}" => {
                if let Some(start) = open.pop()
                    && open.is_empty()
                {
                    found.push((start, at));
                }
            }
            _ => {}
        }
    }

    found
}

const fn compound(engine: Engine) -> &'static [(&'static str, &'static str)] {
    match engine {
        Engine::Postgres => SQL_COMPOUND,
        Engine::Cassandra => CQL_COMPOUND,
    }
}

/// Only pairs whose second word would open a clause alone.
const SQL_COMPOUND: &[(&str, &str)] = &[
    ("CREATE", "OR"),
    ("CROSS", "JOIN"),
    ("DELETE", "FROM"),
    ("DO", "UPDATE"),
    ("EXCEPT", "ALL"),
    ("FOR", "UPDATE"),
    ("FULL", "JOIN"),
    ("FULL", "OUTER"),
    ("INNER", "JOIN"),
    ("INSERT", "INTO"),
    ("INTERSECT", "ALL"),
    ("LEFT", "JOIN"),
    ("LEFT", "OUTER"),
    ("NATURAL", "JOIN"),
    ("NATURAL", "LEFT"),
    ("OUTER", "JOIN"),
    ("RIGHT", "JOIN"),
    ("RIGHT", "OUTER"),
    ("UNION", "ALL"),
];

const CQL_COMPOUND: &[(&str, &str)] = &[
    ("AGGREGATE", "IF"),
    ("COLUMNFAMILY", "IF"),
    ("CREATE", "OR"),
    ("DELETE", "FROM"),
    ("FUNCTION", "IF"),
    ("INDEX", "IF"),
    ("INSERT", "INTO"),
    ("KEYSPACE", "IF"),
    ("PARTITION", "LIMIT"),
    ("ROLE", "IF"),
    ("TABLE", "IF"),
    ("TYPE", "IF"),
    ("USER", "IF"),
    ("VIEW", "IF"),
];

const DEFINES: &[&str] = &["ALTER", "CREATE", "DROP", "INSERT"];

fn continues(text: &str) -> bool {
    matches!(text, "AND" | "OR")
}

/// Anything after a line comment would be inside it.
fn ends_a_line(piece: &Piece) -> bool {
    piece.text == ";" || (piece.kind == Kind::Comment && !piece.text.starts_with("/*"))
}

fn tight_after(text: &str, cast: bool) -> bool {
    matches!(text, "(" | "[" | "{" | ".") || (cast && text == ":")
}

/// `[` for a subscript, an array type and `ARRAY[…]`.
fn tight_before(text: &str) -> bool {
    matches!(text, ")" | "[" | "]" | "}" | "." | "," | ";" | ":")
}

/// Their own lists: type names like `TEXT` are keywords that must never break
/// a line. `ON` stays with its join, `IF` with its `NOT EXISTS`.
const fn clauses(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Postgres => &[
            "ALTER",
            "AND",
            "CREATE",
            "CROSS",
            "DELETE",
            "DROP",
            "EXCEPT",
            "FROM",
            "FULL",
            "GRANT",
            "GROUP",
            "HAVING",
            "INNER",
            "INSERT",
            "INTERSECT",
            "JOIN",
            "LEFT",
            "LIMIT",
            "NATURAL",
            "OFFSET",
            "OR",
            "ORDER",
            "RETURNING",
            "REVOKE",
            "RIGHT",
            "SELECT",
            "SET",
            "TRUNCATE",
            "UNION",
            "UPDATE",
            "USING",
            "VALUES",
            "WHERE",
            "WINDOW",
            "WITH",
        ],
        Engine::Cassandra => &[
            "ALLOW", "ALTER", "AND", "APPLY", "BEGIN", "CREATE", "DELETE", "DROP", "FROM", "GRANT",
            "GROUP", "IF", "INSERT", "INTO", "LIMIT", "OR", "ORDER", "PER", "REVOKE", "SELECT",
            "SET", "TRUNCATE", "UPDATE", "USE", "USING", "VALUES", "WHERE", "WITH",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asserted twice, since formatting is idempotent.
    fn formatted(source: &str) -> String {
        formatted_in(Engine::Postgres, source)
    }

    fn formatted_in(engine: Engine, source: &str) -> String {
        let once = format(engine, source);
        assert_eq!(format(engine, &once), once, "formatting is idempotent");

        once
    }

    #[test]
    fn every_clause_opener_is_a_keyword_or_it_could_never_be_reached() {
        for engine in Engine::ALL {
            for clause in clauses(engine) {
                assert!(keywords::is_keyword(engine, clause), "{engine:?}: {clause}");
            }
        }
    }

    #[test]
    fn a_batch_indents_its_members_and_not_its_brackets() {
        assert_eq!(
            formatted_in(
                Engine::Cassandra,
                "BEGIN BATCH UPDATE t SET a = 1 WHERE id = 7 AND at = 8; DELETE FROM t WHERE id = 8; APPLY BATCH; SELECT 1"
            ),
            "BEGIN BATCH\n  UPDATE t\n  SET a = 1\n  WHERE id = 7\n    AND at = 8;\n  DELETE FROM t\n  WHERE id = 8;\nAPPLY BATCH;\n\nSELECT 1"
        );
    }

    #[test]
    fn a_cql_map_keeps_a_space_after_its_colons_and_a_cast_keeps_none() {
        assert_eq!(
            formatted_in(Engine::Cassandra, "UPDATE t SET m = {'a': 1} WHERE k = 1"),
            "UPDATE t\nSET m = {'a': 1}\nWHERE k = 1"
        );
        assert_eq!(formatted("SELECT 1::text"), "SELECT 1::TEXT");
    }

    #[test]
    fn an_empty_buffer_formats_to_nothing() {
        assert_eq!(formatted(""), "");
        assert_eq!(formatted("   \n  "), "");
    }

    #[test]
    fn a_select_breaks_at_each_clause() {
        assert_eq!(
            formatted("select * from shop.orders where id = 7 limit 10"),
            "SELECT *\nFROM shop.orders\nWHERE id = 7\nLIMIT 10"
        );
    }

    #[test]
    fn a_name_keeps_its_case_and_a_keyword_does_not() {
        assert_eq!(
            formatted("select Id from \"MyKs\".Orders"),
            "SELECT Id\nFROM \"MyKs\".Orders"
        );
    }

    #[test]
    fn a_conjunction_is_indented_under_the_clause_it_continues() {
        assert_eq!(
            formatted("SELECT * FROM t WHERE a = 1 AND b = 2 AND c = 3"),
            "SELECT *\nFROM t\nWHERE a = 1\n  AND b = 2\n  AND c = 3"
        );
    }

    #[test]
    fn a_compound_clause_stays_on_one_line() {
        assert_eq!(
            formatted(
                "select o.id from shop.orders o left outer join shop.customer c on c.id = o.customer_id union all select 1 for update"
            ),
            "SELECT o.id\nFROM shop.orders o\nLEFT OUTER JOIN shop.customer c ON c.id = o.customer_id\nUNION ALL\nSELECT 1 FOR UPDATE"
        );
    }

    #[test]
    fn an_insert_keeps_into_with_its_verb() {
        assert_eq!(
            formatted("insert into shop.orders (id, total) values (1, 2)"),
            "INSERT INTO shop.orders (id, total)\nVALUES (1, 2)"
        );
    }

    #[test]
    fn a_clause_keyword_inside_brackets_is_not_a_clause() {
        assert_eq!(
            formatted("SELECT id FROM t WHERE a IN (1, 2) AND b = token(c)"),
            "SELECT id\nFROM t\nWHERE a IN (1, 2)\n  AND b = token(c)"
        );
    }

    #[test]
    fn a_function_binds_its_brackets_and_a_keyword_does_not() {
        assert_eq!(
            formatted("SELECT count ( id ) FROM t WHERE a IN ( 1 )"),
            "SELECT count(id)\nFROM t\nWHERE a IN (1)"
        );
    }

    #[test]
    fn each_statement_gets_its_own_line() {
        assert_eq!(formatted("SELECT 1; SELECT 2;"), "SELECT 1;\n\nSELECT 2;");
    }

    #[test]
    fn a_trailing_separator_adds_no_blank_line() {
        assert_eq!(formatted("SELECT 1;\n\n\n"), "SELECT 1;");
    }

    #[test]
    fn a_line_comment_closes_its_line_and_keeps_what_follows_off_it() {
        assert_eq!(
            formatted("SELECT 1 -- why\nFROM t"),
            "SELECT 1 -- why\nFROM t"
        );
    }

    #[test]
    fn a_block_comment_stays_where_it_was_written() {
        assert_eq!(
            formatted("SELECT /* all */ * FROM t"),
            "SELECT /* all */ *\nFROM t"
        );
    }

    #[test]
    fn a_string_is_never_retyped() {
        assert_eq!(
            formatted("update t set name = 'From  Where' where id = 1"),
            "UPDATE t\nSET name = 'From  Where'\nWHERE id = 1"
        );
    }

    #[test]
    fn a_create_table_keeps_its_definition_together() {
        assert_eq!(
            formatted(
                "create table if not exists shop.orders (id uuid primary key, total int) with (fillfactor = 70)"
            ),
            "CREATE TABLE IF NOT EXISTS shop.orders (id UUID PRIMARY KEY, total INT)\nWITH (fillfactor = 70)"
        );
    }

    #[test]
    fn already_formatted_text_is_left_alone() {
        let laid_out = "SELECT *\nFROM shop.orders\nWHERE id = 7\n  AND total > 10\nLIMIT 200";

        assert_eq!(formatted(laid_out), laid_out);
    }

    #[test]
    fn a_cast_binds_tight_and_a_dollar_quoted_body_is_never_relaid() {
        assert_eq!(
            formatted("select a :: text from t"),
            "SELECT a::TEXT\nFROM t"
        );
        assert_eq!(
            formatted("do $$ begin  select 1; end $$"),
            "DO $$ begin  select 1; end $$"
        );
    }

    #[test]
    fn a_transaction_is_three_statements() {
        assert_eq!(
            formatted("begin; update t set a = 1 returning a; commit;"),
            "BEGIN;\n\nUPDATE t\nSET a = 1\nRETURNING a;\n\nCOMMIT;"
        );
    }

    #[test]
    fn a_comparison_keeps_its_characters_together() {
        assert_eq!(
            formatted("select * from t where a<>1 and b >= 2 and c!=3"),
            "SELECT *\nFROM t\nWHERE a <> 1\n  AND b >= 2\n  AND c != 3"
        );
        assert_eq!(
            formatted_in(Engine::Cassandra, "SELECT * FROM t WHERE k<=1"),
            "SELECT *\nFROM t\nWHERE k <= 1"
        );
    }

    #[test]
    fn a_bracket_hugs_what_it_subscripts_or_types() {
        assert_eq!(
            formatted("select a[1], '{x}'::text[] from t"),
            "SELECT a[1], '{x}'::TEXT[]\nFROM t"
        );
    }

    #[test]
    fn a_long_in_list_takes_one_item_per_line() {
        assert_eq!(
            formatted(
                "select * from t where status in ('pending', 'shipped', 'delivered', 'cancelled', 'refunded', 'lost') and id = 1"
            ),
            "SELECT *\nFROM t\nWHERE status IN (\n  'pending',\n  'shipped',\n  'delivered',\n  'cancelled',\n  'refunded',\n  'lost'\n)\n  AND id = 1"
        );
    }

    #[test]
    fn a_long_continuation_breaks_under_its_own_indent() {
        assert_eq!(
            formatted(
                "SELECT * FROM t WHERE a = 1 AND status IN ('pending', 'shipped', 'delivered', 'cancelled', 'lost', 'returned')"
            ),
            "SELECT *\nFROM t\nWHERE a = 1\n  AND status IN (\n    'pending',\n    'shipped',\n    'delivered',\n    'cancelled',\n    'lost',\n    'returned'\n  )"
        );
    }

    #[test]
    fn a_long_select_list_takes_one_column_per_line() {
        assert_eq!(
            formatted(
                "select distinct customer_id, order_total, shipping_address, billing_address, created_at from t"
            ),
            "SELECT DISTINCT\n  customer_id,\n  order_total,\n  shipping_address,\n  billing_address,\n  created_at\nFROM t"
        );
    }

    #[test]
    fn a_long_definition_breaks_inside_its_brackets_and_then_again_within() {
        assert_eq!(
            formatted(
                "create table shop.orders (id uuid primary key, customer_id uuid not null, status text check (status in ('pending', 'shipped', 'delivered', 'cancelled', 'refunded', 'lost')))"
            ),
            "CREATE TABLE shop.orders (\n  id UUID PRIMARY KEY,\n  customer_id UUID NOT null,\n  status TEXT CHECK (\n    status IN (\n      'pending',\n      'shipped',\n      'delivered',\n      'cancelled',\n      'refunded',\n      'lost'\n    )\n  )\n)"
        );
    }

    #[test]
    fn a_short_list_stays_on_its_line() {
        assert_eq!(
            formatted("SELECT a, b FROM t WHERE c IN (1, 2, 3)"),
            "SELECT a, b\nFROM t\nWHERE c IN (1, 2, 3)"
        );
    }

    #[test]
    fn a_line_comment_after_a_comma_never_swallows_the_next_item() {
        let source = "SELECT first_long_column_name, second_long_column_name, -- why\nthird_long_column_name FROM t";
        let laid_out = formatted(source);

        assert!(
            laid_out
                .lines()
                .all(|line| !line.contains("-- why") || line.trim_end().ends_with("-- why")),
            "{laid_out}"
        );
    }
}
