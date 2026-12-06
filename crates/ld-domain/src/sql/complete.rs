//! What the word under the cursor could become, from SQL's grammar and the
//! loaded schema.

use super::keywords;
use super::lex::{Kind, Piece, pieces};
use super::next;
use super::resolve::{Context, Expect, Name, context_at};
use super::templates::{self, Template};
use crate::editor::Editor;
use crate::engine::Engine;
use crate::model::{Catalog, RelationRef, Table};

/// A cap, not a scroll: past this the prefix narrows the list.
const MOST: usize = 12;

/// Offer order comes from [`suggest`]'s chain, not this enum's `Ord`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CandidateKind {
    Keyword,
    Schema,
    Table,
    Column,
    Template,
    Property,
    /// A table and the `ON` a foreign key gives it, maybe with its `JOIN`.
    Join,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Then {
    Nothing,
    /// No SQL statement ends on a keyword, so the space is a keystroke saved.
    Space,
    /// A template's first hole.
    Caret(usize),
    /// The statement names no table, so the column's is written as a `FROM`.
    From(Name),
}

/// `label` and `text` differ for a column offered with no table in scope, shown
/// qualified but typed bare (`SELECT shop.orders.id` is not SQL), and for a
/// template, whose label draws its holes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub text: String,
    pub label: String,
    pub kind: CandidateKind,
    then: Then,
}

impl Candidate {
    #[must_use]
    pub fn plain(text: impl Into<String>, kind: CandidateKind) -> Self {
        let text = text.into();
        Self {
            label: text.clone(),
            text,
            kind,
            then: Then::Nothing,
        }
    }

    fn keyword(text: &'static str) -> Self {
        Self {
            then: Then::Space,
            ..Self::plain(text, CandidateKind::Keyword)
        }
    }

    fn template(template: Template) -> Self {
        Self {
            text: template.text(),
            label: template.label.to_owned(),
            kind: CandidateKind::Template,
            then: Then::Caret(template.caret()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The text changed. With no word begun, only the names the position takes
    /// are offered, and only after a space, `,` or `(`: `SELECT id, ` wants a
    /// column, while a keyword list there would be noise.
    Typed,
    /// `ctrl-space`, which offers against no word at all.
    Asked,
}

/// Never empty and never just what is typed: only [`suggest`] builds one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    candidates: Vec<Candidate>,
    selected: usize,
    replaced: usize,
    /// Measured against the text the offers were made against, so a `FROM` is
    /// written before the word is rewritten.
    statement_end: usize,
}

impl Completion {
    #[must_use]
    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    #[must_use]
    pub const fn selected(&self) -> usize {
        self.selected
    }

    /// Wraps: the list is short.
    pub const fn next(&mut self) {
        self.selected = (self.selected + 1) % self.candidates.len();
    }

    pub const fn previous(&mut self) {
        self.selected = match self.selected {
            0 => self.candidates.len() - 1,
            selected => selected - 1,
        };
    }

    /// Through the editor's own mutators, so its invariants hold.
    pub fn accept(&self, editor: &mut Editor) {
        let candidate = &self.candidates[self.selected];

        // First, while `statement_end` still describes the text it was measured
        // against.
        if let Then::From(table) = &candidate.then {
            editor.insert_at(self.statement_end, &format!(" FROM {}", qualify(table)));
        }

        for _ in 0..self.replaced {
            editor.backspace();
        }
        editor.write(&candidate.text);

        match &candidate.then {
            Then::Caret(caret) => {
                for _ in *caret..candidate.text.chars().count() {
                    editor.left();
                }
            }
            Then::Space if !on_space(editor) => editor.write(" "),
            Then::Nothing | Then::Space | Then::From(_) => {}
        }
    }
}

/// `namespace` is the one Tables shows; it makes unqualified table names
/// completable.
#[must_use]
pub fn suggest(
    engine: Engine,
    editor: &Editor,
    schema: Option<&Catalog>,
    namespace: Option<&str>,
    trigger: Trigger,
) -> Option<Completion> {
    let word = word_before(editor);
    let (qualifier, prefix) = split(&word);
    let unprompted = trigger == Trigger::Typed && prefix.is_empty();

    if unprompted && qualifier.is_none() && !after_separator(editor) {
        return None;
    }

    let text = editor.text();
    let scanned = pieces(engine, &text);
    let offset = editor.offset();
    let word_start = offset - word.chars().count();
    let slot = slot(&scanned, word_start);
    let mut context = context_at(engine, &scanned, offset);
    let past_table = context.expects == Expect::Table && slot == Slot::Closed;
    if past_table {
        context.expects = Expect::Alias;
    }
    let at = At {
        context,
        slot,
        past_table,
        word_start,
        next: next::next(engine, &scanned, word_start),
    };

    let names = if word.is_empty() && slot != Slot::Closed {
        names_at(schema, &at, namespace)
    } else {
        Vec::new()
    };

    let candidates = if !names.is_empty() || (word.is_empty() && unprompted) {
        names
    } else {
        grammar(
            engine,
            schema,
            namespace,
            &at,
            &scanned,
            (qualifier, prefix),
        )
    };

    // No popup offering only the word just typed, compared case-insensitively.
    if candidates.is_empty()
        || candidates
            .iter()
            .all(|candidate| candidate.text.eq_ignore_ascii_case(prefix))
    {
        return None;
    }

    Some(Completion {
        candidates,
        selected: 0,
        replaced: prefix.chars().count(),
        statement_end: statement_end(&scanned, offset),
    })
}

/// Where the word sits, beyond what the resolver says.
struct At {
    context: Context,
    slot: Slot,
    /// Right after a table and its alias, where a join can follow.
    past_table: bool,
    word_start: usize,
    /// The keywords the clause leads to, most likely first.
    next: &'static [&'static str],
}

/// Read off the piece before the word: the resolver keeps expecting a table
/// past `FROM shop.orders `, where the next word is an alias or a clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// After a keyword, `,` or `(`: a name can go here.
    Open,
    /// After `JOIN`, where a foreign key says which table and on what.
    Join,
    Closed,
}

/// What a bare position names, without the grammar: the columns of the tables
/// in scope, or the tables and namespaces a table position takes.
fn names_at(schema: Option<&Catalog>, at: &At, namespace: Option<&str>) -> Vec<Candidate> {
    let context = &at.context;

    match (context.expects, context.tables.as_slice()) {
        (Expect::Column, []) => Vec::new(),
        (Expect::Column, tables) => scoped_columns(schema, tables, namespace, ""),
        (Expect::Table, _) => joined(schema, at, namespace, "")
            .into_iter()
            .chain(tables_anywhere(schema, context, namespace, ""))
            .chain(schemas(schema, ""))
            .take(MOST)
            .collect(),
        (Expect::Schema, _) => schemas(schema, ""),
        _ => Vec::new(),
    }
}

fn grammar(
    engine: Engine,
    schema: Option<&Catalog>,
    namespace: Option<&str>,
    at: &At,
    scanned: &[Piece],
    (qualifier, prefix): (Option<&str>, &str),
) -> Vec<Candidate> {
    let context = &at.context;

    match (qualifier, context.expects) {
        (Some(qualifier), Expect::Column) => columns_of(
            schema,
            &resolved(&qualified(context, qualifier), namespace),
            prefix,
        ),
        // `WHERE id = shop.` is a value, not a table.
        (Some(qualifier), Expect::Keyword | Expect::Table) => tables_of(schema, qualifier, prefix),
        (Some(_), _) => Vec::new(),
        (None, Expect::Column) => columns(engine, schema, at, namespace, prefix),
        (None, Expect::Table) => joined(schema, at, namespace, prefix)
            .into_iter()
            .chain(names_first(engine, schema, at, namespace, prefix))
            .take(MOST)
            .collect(),
        (None, Expect::Schema) => schemas(schema, prefix),
        (None, Expect::Type) => types(engine, prefix),
        (None, Expect::Property) => properties(engine, prefix),
        // Keywords only: `LIMIT` and `ALLOW` follow a value, and `GRANT SEL`
        // types a permission.
        (None, Expect::Alias) if at.past_table => ahead(
            joins(schema, context, namespace)
                .iter()
                .flat_map(|join| join_clauses(join, prefix)),
            keywords(engine, prefix, at.next),
        ),
        (None, Expect::Alias | Expect::Value | Expect::Nothing) => {
            keywords(engine, prefix, at.next)
                .into_iter()
                .take(MOST)
                .collect()
        }
        (None, Expect::Keyword) => {
            let start = at_statement_start(scanned, at.word_start);
            unqualified(engine, schema, namespace, prefix, start, at.next)
        }
    }
}

/// Grammar first: short prefixes mostly reach for keywords, and keywords do not
/// depend on the panel.
fn unqualified(
    engine: Engine,
    schema: Option<&Catalog>,
    namespace: Option<&str>,
    prefix: &str,
    at_start: bool,
    next: &[&'static str],
) -> Vec<Candidate> {
    let templates = if at_start {
        templates(engine, prefix)
    } else {
        Vec::new()
    };

    let schemas = schemas(schema, prefix);
    let tables = namespace
        .into_iter()
        .flat_map(|namespace| tables_of(schema, namespace, prefix));

    ahead(keywords(engine, prefix, next).into_iter(), templates)
        .into_iter()
        .chain(schemas)
        .chain(tables)
        .take(MOST)
        .collect()
}

/// Half the popup is reserved: `a` alone matches twelve keywords and would hide
/// `ALTER TABLE <>`.
fn ahead(leading: impl Iterator<Item = Candidate>, trailing: Vec<Candidate>) -> Vec<Candidate> {
    let room = MOST - trailing.len().min(MOST / 2);

    leading.take(room).chain(trailing).take(MOST).collect()
}

/// None once the opening keyword is typed in full.
fn templates(engine: Engine, prefix: &str) -> Vec<Candidate> {
    templates::of(engine)
        .iter()
        .filter(|template| {
            template.keyword().len() > prefix.len() && matches(template.keyword(), prefix)
        })
        .map(|template| Candidate::template(*template))
        .collect()
}

/// `INSERT` and `INTO` share a prefix with `INT` but are not types.
fn types(engine: Engine, prefix: &str) -> Vec<Candidate> {
    keywords::of(engine)
        .types
        .iter()
        .filter(|word| matches(word, prefix))
        .map(|word| Candidate::plain(*word, CandidateKind::Keyword))
        .take(MOST)
        .collect()
}

/// Lower case, as Postgres spells them.
fn properties(engine: Engine, prefix: &str) -> Vec<Candidate> {
    keywords::of(engine)
        .properties
        .iter()
        .filter(|word| matches(word, prefix))
        .map(|word| Candidate::plain(*word, CandidateKind::Property))
        .take(MOST)
        .collect()
}

fn tables_of(schema: Option<&Catalog>, namespace: &str, prefix: &str) -> Vec<Candidate> {
    schema
        .and_then(|schema| schema.schemas.get(namespace))
        .into_iter()
        .flat_map(|namespace| namespace.tables.keys())
        .filter(|name| matches(name, prefix))
        .map(|name| Candidate::plain(name.clone(), CandidateKind::Table))
        .take(MOST)
        .collect()
}

fn names_first(
    engine: Engine,
    schema: Option<&Catalog>,
    at: &At,
    namespace: Option<&str>,
    prefix: &str,
) -> Vec<Candidate> {
    tables_anywhere(schema, &at.context, namespace, prefix)
        .into_iter()
        .chain(schemas(schema, prefix))
        .chain(keywords(engine, prefix, at.next))
        .take(MOST)
        .collect()
}

/// Every namespace's, nearest first: those the statement already names, then
/// the one Tables shows, then the rest in display order. Written qualified:
/// nothing sets a search path or keyspace, so a bare name would resolve against
/// the server's default rather than the panel's.
fn tables_anywhere(
    schema: Option<&Catalog>,
    context: &Context,
    namespace: Option<&str>,
    prefix: &str,
) -> Vec<Candidate> {
    let Some(schema) = schema else {
        return Vec::new();
    };

    let mut order: Vec<&str> = Vec::new();
    let named = context
        .tables
        .iter()
        .filter_map(|table| table.namespace.as_deref());
    let rest = schema
        .schemas_in_display_order()
        .map(|namespace| namespace.name.as_str());
    for name in named.chain(namespace).chain(rest) {
        if !order.contains(&name) {
            order.push(name);
        }
    }

    order
        .into_iter()
        .filter_map(|name| schema.schemas.get(name))
        .flat_map(|namespace| {
            namespace
                .tables
                .keys()
                .filter(|table| matches(table, prefix))
                .map(|table| {
                    Candidate::plain(format!("{}.{table}", namespace.name), CandidateKind::Table)
                })
        })
        .take(MOST)
        .collect()
}

/// A table a foreign key links to one in scope, with the condition it is
/// joined on.
struct Join {
    table: RelationRef,
    on: String,
}

impl Join {
    fn text(&self) -> String {
        format!("{}.{} ON {}", self.table.schema, self.table.table, self.on)
    }
}

/// Both directions, in scope order, keys out before keys in. A table already in
/// scope, or whose name a table in scope already answers to, is left out: a
/// second copy needs an alias only the user can choose.
fn joins(schema: Option<&Catalog>, context: &Context, namespace: Option<&str>) -> Vec<Join> {
    let Some(catalog) = schema else {
        return Vec::new();
    };

    let scope: Vec<(RelationRef, &str)> = context
        .tables
        .iter()
        .filter_map(|table| {
            let table_ref = relation(&resolved(table, namespace))?;
            Some((table_ref, table.qualifier()))
        })
        .collect();
    let taken = |candidate: &RelationRef| {
        scope.iter().any(|(table, qualifier)| {
            table == candidate || qualifier.eq_ignore_ascii_case(&candidate.table)
        })
    };

    let mut joins: Vec<Join> = Vec::new();
    for (table_ref, qualifier) in &scope {
        let Some(table) = catalog.table(table_ref) else {
            continue;
        };

        let out = table.foreign_keys.iter().map(|key| {
            let on = condition(
                &key.target.table,
                &key.target_columns,
                qualifier,
                &key.columns,
            );
            (key.target.clone(), on)
        });
        let into = catalog.referencing(table_ref).map(|(source, key)| {
            let on = condition(&source.table, &key.columns, qualifier, &key.target_columns);
            (source, on)
        });

        for (table, on) in out.chain(into) {
            let fresh = !joins
                .iter()
                .any(|join| join.table == table && join.on == on);
            if !taken(&table) && fresh {
                joins.push(Join { table, on });
            }
        }
    }

    joins
}

/// Paired by position, as the key declares them.
fn condition(joined: &str, theirs: &[String], qualifier: &str, ours: &[String]) -> String {
    theirs
        .iter()
        .zip(ours)
        .map(|(theirs, ours)| format!("{joined}.{theirs} = {qualifier}.{ours}"))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// After `JOIN `: the table and its `ON`, matched by the table's name.
fn joined(
    schema: Option<&Catalog>,
    at: &At,
    namespace: Option<&str>,
    prefix: &str,
) -> Vec<Candidate> {
    if at.slot != Slot::Join {
        return Vec::new();
    }

    joins(schema, &at.context, namespace)
        .iter()
        .filter(|join| matches(&join.table.table, prefix))
        .map(|join| Candidate::plain(join.text(), CandidateKind::Join))
        .collect()
}

/// Past a table, the whole clause, under whichever join the prefix spells. No
/// prefix means a plain `JOIN`, so one key is one row.
fn join_clauses(join: &Join, prefix: &str) -> Vec<Candidate> {
    const KINDS: [&str; 5] = ["JOIN", "LEFT JOIN", "INNER JOIN", "RIGHT JOIN", "FULL JOIN"];

    let kinds: &[&str] = if prefix.is_empty() {
        &KINDS[..1]
    } else {
        &KINDS
    };
    kinds
        .iter()
        .filter(|kind| matches(kind, prefix))
        .map(|kind| Candidate::plain(format!("{kind} {}", join.text()), CandidateKind::Join))
        .collect()
}

/// Several tables in scope: each one's, qualified by what the statement calls
/// it, since a bare name may be ambiguous.
fn scoped_columns(
    schema: Option<&Catalog>,
    tables: &[Name],
    namespace: Option<&str>,
    prefix: &str,
) -> Vec<Candidate> {
    if let [table] = tables {
        return columns_of(schema, &resolved(table, namespace), prefix);
    }

    tables
        .iter()
        .flat_map(|table| {
            lookup(schema, &resolved(table, namespace))
                .into_iter()
                .flat_map(column_names)
                .filter(|name| matches(name, prefix))
                .map(|name| {
                    Candidate::plain(
                        format!("{}.{name}", table.qualifier()),
                        CandidateKind::Column,
                    )
                })
        })
        .take(MOST)
        .collect()
}

fn relation(table: &Name) -> Option<RelationRef> {
    Some(RelationRef {
        schema: table.namespace.clone()?,
        table: table.table.clone(),
    })
}

/// Every position offers them: `SELECT id, fr` is how `FROM` gets typed.
fn keywords(engine: Engine, prefix: &str, next: &[&'static str]) -> Vec<Candidate> {
    ranked(engine, keywords::of(engine).keywords, prefix, next)
}

/// What the clause leads to, then the words queries use most, then the rest
/// alphabetically: `a` after a condition is `AND`, not `ABORT`. `next` is
/// already the position's, so it is not checked against `words`.
fn ranked(
    engine: Engine,
    words: &'static [&'static str],
    prefix: &str,
    next: &[&'static str],
) -> Vec<Candidate> {
    let common = keywords::of(engine)
        .common
        .iter()
        .filter(|word| words.binary_search(word).is_ok());
    let mut seen: Vec<&str> = Vec::new();

    next.iter()
        .chain(common)
        .chain(words)
        .filter(|word| matches(word, prefix))
        .filter(|word| {
            let fresh = !seen.contains(word);
            seen.push(word);
            fresh
        })
        .map(|word| Candidate::keyword(word))
        .collect()
}

/// `se| * FROM t` must not gain a second space.
fn on_space(editor: &Editor) -> bool {
    let cursor = editor.cursor();

    editor
        .lines()
        .get(cursor.line)
        .and_then(|line| line.chars().nth(cursor.column))
        .is_some_and(|character| character == ' ')
}

fn schemas(schema: Option<&Catalog>, prefix: &str) -> Vec<Candidate> {
    schema
        .into_iter()
        .flat_map(|schema| schema.schemas.keys())
        .filter(|name| matches(name, prefix))
        .map(|name| Candidate::plain(name.clone(), CandidateKind::Schema))
        .take(MOST)
        .collect()
}

/// Columns lead wherever the position takes one; the grammar behind them is
/// the column words, so `SELECT up` no longer offers `UPDATE`. Right after a
/// column, where only an alias could be another name, the clause's next words
/// lead instead.
fn columns(
    engine: Engine,
    schema: Option<&Catalog>,
    at: &At,
    namespace: Option<&str>,
    prefix: &str,
) -> Vec<Candidate> {
    let context = &at.context;
    let columns = match context.tables.as_slice() {
        // A standing but empty `FROM` (`SELECT <> FROM <>`) is not missing;
        // writing one would give two.
        [] => every_column(schema, prefix, !context.table_clause),
        tables => scoped_columns(schema, tables, namespace, prefix),
    };

    let words = ranked(engine, keywords::of(engine).column_words, prefix, at.next);

    if at.slot == Slot::Closed {
        ahead(words.into_iter(), columns)
    } else {
        ahead(columns.into_iter(), words)
    }
}

/// Physical layout order, as vision.md §2 reads it.
fn columns_of(schema: Option<&Catalog>, table: &Name, prefix: &str) -> Vec<Candidate> {
    let Some(found) = lookup(schema, table) else {
        return Vec::new();
    };

    column_names(found)
        .filter(|name| matches(name, prefix))
        .map(|name| Candidate::plain(name, CandidateKind::Column))
        .take(MOST)
        .collect()
}

/// Labelled by table; accepting types the bare name. `orphaned` also writes the
/// `FROM` that puts it in scope. Display order, not map order: `system*`
/// schemas sort early and would fill the cap.
fn every_column(schema: Option<&Catalog>, prefix: &str, orphaned: bool) -> Vec<Candidate> {
    schema
        .into_iter()
        .flat_map(Catalog::schemas_in_display_order)
        .flat_map(|namespace| {
            namespace
                .tables
                .values()
                .map(move |table| (namespace, table))
        })
        .flat_map(|(namespace, table)| {
            column_names(table).map(move |name| (namespace.name.clone(), table.name.clone(), name))
        })
        .filter(|(_, _, name)| matches(name, prefix))
        .map(|(namespace, table, name)| Candidate {
            label: format!("{namespace}.{table}.{name}"),
            text: name,
            kind: CandidateKind::Column,
            then: if orphaned {
                Then::From(Name {
                    namespace: Some(namespace),
                    table,
                    alias: None,
                })
            } else {
                Then::Nothing
            },
        })
        .take(MOST)
        .collect()
}

fn qualify(table: &Name) -> String {
    match &table.namespace {
        Some(namespace) => format!("{namespace}.{}", table.table),
        None => table.table.clone(),
    }
}

fn column_names(table: &Table) -> impl Iterator<Item = String> + '_ {
    table.columns().map(|column| column.name.clone())
}

/// Fills a missing namespace from the panel's.
fn resolved(table: &Name, namespace: Option<&str>) -> Name {
    Name {
        namespace: table
            .namespace
            .clone()
            .or_else(|| namespace.map(str::to_owned)),
        table: table.table.clone(),
        alias: None,
    }
}

fn lookup<'schema>(schema: Option<&'schema Catalog>, table: &Name) -> Option<&'schema Table> {
    schema?
        .schemas
        .get(table.namespace.as_deref()?)?
        .tables
        .get(&table.table)
}

/// `orders.` after `FROM shop.orders`, or `o.` after `FROM shop.orders o`,
/// means that table, not a namespace.
fn qualified(context: &Context, qualifier: &str) -> Name {
    context
        .tables
        .iter()
        .find(|table| table.qualifier().eq_ignore_ascii_case(qualifier))
        .cloned()
        .unwrap_or_else(|| Name {
            namespace: None,
            table: qualifier.to_owned(),
            alias: None,
        })
}

/// Case-insensitive: SQL folds unquoted names.
fn matches(candidate: &str, prefix: &str) -> bool {
    candidate.len() >= prefix.len()
        && candidate
            .chars()
            .zip(prefix.chars())
            .all(|(candidate, prefix)| candidate.eq_ignore_ascii_case(&prefix))
}

/// A name cannot span lines.
fn word_before(editor: &Editor) -> String {
    let cursor = editor.cursor();
    let line = editor.lines().get(cursor.line).map_or("", String::as_str);

    line.chars()
        .take(cursor.column)
        .collect::<String>()
        .chars()
        .rev()
        .take_while(|character| is_name(*character))
        .collect::<Vec<char>>()
        .into_iter()
        .rev()
        .collect()
}

/// Never before `offset` and never in trailing whitespace, so a `FROM` lands
/// against the text.
fn statement_end(scanned: &[Piece], offset: usize) -> usize {
    let mut at = 0;
    let mut end = offset;

    for piece in scanned {
        let after = at + piece.text.chars().count();

        if after > offset {
            match piece.kind {
                Kind::Whitespace | Kind::Comment => {}
                Kind::Punctuation => match piece.text.chars().position(|c| c == ';') {
                    Some(index) => return end.max(at + index),
                    None => end = after,
                },
                Kind::Keyword | Kind::Identifier | Kind::Literal => end = after,
            }
        }

        at = after;
    }

    end
}

/// A template replaces a whole statement, so it is offered only where none has
/// begun.
fn at_statement_start(scanned: &[Piece], word_start: usize) -> bool {
    let mut fresh = true;
    let mut at = 0;

    for piece in scanned {
        if at >= word_start {
            break;
        }

        match piece.kind {
            Kind::Whitespace | Kind::Comment => {}
            // A `;` starts over; anything beside it (`);`) belonged to the one
            // that ended.
            Kind::Punctuation => {
                for character in piece.text.chars() {
                    fresh = character == ';';
                }
            }
            Kind::Keyword | Kind::Identifier | Kind::Literal => fresh = false,
        }

        at += piece.text.chars().count();
    }

    fresh
}

fn slot(scanned: &[Piece], word_start: usize) -> Slot {
    let mut at = 0;
    let mut slot = Slot::Closed;

    for piece in scanned {
        if at >= word_start {
            break;
        }

        slot = match piece.kind {
            Kind::Whitespace | Kind::Comment => slot,
            Kind::Keyword if piece.text.eq_ignore_ascii_case("JOIN") => Slot::Join,
            Kind::Keyword => Slot::Open,
            Kind::Punctuation if piece.text.ends_with([',', '(']) => Slot::Open,
            Kind::Punctuation | Kind::Identifier | Kind::Literal => Slot::Closed,
        };

        at += piece.text.chars().count();
    }

    slot
}

fn after_separator(editor: &Editor) -> bool {
    let cursor = editor.cursor();

    cursor
        .column
        .checked_sub(1)
        .and_then(|before| editor.lines().get(cursor.line)?.chars().nth(before))
        .is_some_and(|character| matches!(character, ' ' | ',' | '('))
}

fn is_name(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == '.'
}

/// The last dot wins.
fn split(word: &str) -> (Option<&str>, &str) {
    match word.rsplit_once('.') {
        Some((qualifier, prefix)) if !qualifier.is_empty() => (Some(qualifier), prefix),
        _ => (None, word),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Column, ForeignKey, PrimaryKey};
    use crate::tree::tests_support::schema_of;

    fn typed(text: &str) -> Editor {
        let mut editor = Editor::default();
        editor.replace(text);
        editor
    }

    fn column(name: &str, data_type: &str) -> Column {
        Column {
            kind: crate::model::ColumnKind::Regular,
            name: name.to_owned(),
            data_type: data_type.to_owned(),
            nullable: true,
            default: None,
            comment: None,
        }
    }

    /// Column names avoid sharing first letters with other tables', so a
    /// one-character prefix points at `orders` alone. The first `key`
    /// columns are the primary key.
    fn schema() -> Catalog {
        let mut schema = schema_of(&[
            ("shop", &["orders", "order_items", "customers"]),
            ("secrets", &["keys"]),
        ]);

        for (namespace, table, columns, key) in [
            (
                "shop",
                "orders",
                &[
                    ("id", "uuid"),
                    ("line", "int"),
                    ("region", "text"),
                    ("total", "decimal"),
                ][..],
                2,
            ),
            (
                "shop",
                "order_items",
                &[("sku", "text"), ("created", "timestamp")][..],
                2,
            ),
            (
                "shop",
                "customers",
                &[("email", "text"), ("verified", "boolean")][..],
                1,
            ),
            ("secrets", "keys", &[("fingerprint", "text")][..], 1),
        ] {
            let table = schema
                .schemas
                .get_mut(namespace)
                .and_then(|namespace| namespace.tables.get_mut(table))
                .expect("fixture table");

            table.columns = columns.iter().map(|(name, ty)| column(name, ty)).collect();
            let names: Vec<&str> = columns[..key].iter().map(|(name, _)| *name).collect();
            table.primary_key = Some(PrimaryKey::plain(&format!("{}_pkey", table.name), &names));
        }

        schema
    }

    fn offers(text: &str, namespace: Option<&str>) -> Vec<String> {
        suggest(
            Engine::Postgres,
            &typed(text),
            Some(&schema()),
            namespace,
            Trigger::Typed,
        )
        .map(|completion| {
            completion
                .candidates()
                .iter()
                .map(|candidate| candidate.text.clone())
                .collect()
        })
        .unwrap_or_default()
    }

    #[test]
    fn a_name_or_a_keyword_labels_itself() {
        let schema = schema();
        let completion = suggest(
            Engine::Postgres,
            &typed("ord"),
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");

        for candidate in completion.candidates() {
            assert_eq!(
                candidate.label, candidate.text,
                "a name has nothing to add to itself"
            );
        }
    }

    #[test]
    fn a_plain_candidate_draws_what_it_types() {
        let candidate = Candidate::plain("SELECT", CandidateKind::Keyword);

        assert_eq!(candidate.label, "SELECT");
        assert_eq!(candidate.text, "SELECT");
    }

    #[test]
    fn a_prefix_reaches_the_keyword_it_starts() {
        assert_eq!(
            offers("se", None).first().map(String::as_str),
            Some("SELECT")
        );
    }

    #[test]
    fn the_prefix_is_matched_whatever_case_it_is_typed_in() {
        assert_eq!(offers("SE", None), offers("se", None));
    }

    #[test]
    fn nothing_is_offered_against_no_word_at_all() {
        assert!(
            suggest(
                Engine::Postgres,
                &typed("SELECT "),
                Some(&schema()),
                None,
                Trigger::Typed
            )
            .is_none()
        );
        assert!(
            suggest(
                Engine::Postgres,
                &typed(""),
                Some(&schema()),
                None,
                Trigger::Typed
            )
            .is_none()
        );
    }

    /// The cursor sits `tail` characters from the end of `text`.
    fn offers_at(text: &str, tail: &str, trigger: Trigger) -> Option<Completion> {
        let mut editor = typed(&format!("{text}{tail}"));
        for _ in 0..tail.chars().count() {
            editor.left();
        }

        suggest(
            Engine::Postgres,
            &editor,
            Some(&schema()),
            Some("shop"),
            trigger,
        )
    }

    fn texts(completion: Option<Completion>) -> Vec<String> {
        completion
            .map(|completion| {
                completion
                    .candidates()
                    .iter()
                    .map(|candidate| candidate.text.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_separator_in_a_select_list_offers_the_tables_columns_unasked() {
        let completion = offers_at("SELECT id, ", " FROM shop.orders", Trigger::Typed);

        assert_eq!(texts(completion), ["id", "line", "region", "total"]);
    }

    #[test]
    fn a_table_position_reaches_every_namespace_whatever_the_panel_shows() {
        assert_eq!(offers("SELECT * FROM ke", None), ["secrets.keys"]);
        assert_eq!(
            offers("SELECT * FROM ke", Some("shop")),
            ["secrets.keys"],
            "the panel orders the namespaces, it does not hide any"
        );
    }

    #[test]
    fn a_namespace_the_statement_names_comes_first() {
        let joined = offers("SELECT * FROM secrets.keys INNER JOIN k", None);
        let shown = offers("SELECT * FROM shop.orders JOIN ", Some("secrets"));

        assert_eq!(joined.first().map(String::as_str), Some("secrets.keys"));
        assert_eq!(shown.first().map(String::as_str), Some("shop.customers"));
    }

    #[test]
    fn a_table_position_offers_its_tables_unasked() {
        let offered = texts(offers_at("SELECT * FROM ", "", Trigger::Typed));

        assert!(offered.contains(&"shop.orders".to_owned()));
        assert!(
            offered.contains(&"secrets".to_owned()),
            "and the namespaces"
        );
        assert!(!offered.contains(&"WHERE".to_owned()), "but no keyword");
    }

    #[test]
    fn a_qualifier_and_its_dot_offer_what_is_inside_unasked() {
        assert_eq!(
            texts(offers_at("SELECT * FROM shop.", "", Trigger::Typed)),
            ["customers", "order_items", "orders"]
        );
    }

    #[test]
    fn nothing_is_offered_unasked_where_no_name_is_known() {
        assert!(
            offers_at("SELECT ", "", Trigger::Typed).is_none(),
            "no table yet"
        );
        assert!(
            offers_at("SELECT * FROM shop.orders WHERE id = ", "", Trigger::Typed).is_none(),
            "a value"
        );
        assert!(
            offers_at("SELECT id,\n", " FROM shop.orders", Trigger::Typed).is_none(),
            "a fresh line is where ⏎ landed, not where a name was asked for"
        );
    }

    #[test]
    fn asking_offers_against_no_word() {
        let completion = offers_at("SELECT ", " FROM shop.orders", Trigger::Asked);

        assert_eq!(texts(completion), ["id", "line", "region", "total"]);
    }

    #[test]
    fn asking_where_no_name_is_known_falls_back_to_the_grammar() {
        let completion =
            offers_at("SELECT * FROM shop.orders ", "", Trigger::Asked).expect("offers");

        assert_eq!(
            completion
                .candidates()
                .first()
                .map(|candidate| candidate.kind),
            Some(CandidateKind::Keyword)
        );
    }

    #[test]
    fn a_word_with_one_offer_that_is_itself_raises_no_popup() {
        assert!(
            suggest(
                Engine::Postgres,
                &typed("SELECT * FROM secrets.keys"),
                Some(&schema()),
                None,
                Trigger::Typed
            )
            .is_none()
        );
    }

    #[test]
    fn a_namespace_name_is_offered_beside_the_keywords() {
        assert!(offers("sh", None).contains(&"shop".to_owned()));
    }

    #[test]
    fn a_qualifier_narrows_the_offers_to_that_namespaces_tables() {
        assert_eq!(
            offers("SELECT * FROM shop.order", None),
            vec!["order_items".to_owned(), "orders".to_owned()],
            "the tables of shop, and no keyword or namespace"
        );
    }

    #[test]
    fn a_qualifier_the_schema_has_never_heard_of_offers_nothing() {
        assert!(offers("SELECT * FROM nowhere.o", None).is_empty());
    }

    #[test]
    fn an_unqualified_table_needs_the_namespace_the_tables_panel_is_on() {
        assert!(!offers("cust", None).contains(&"customers".to_owned()));
        assert!(offers("cust", Some("shop")).contains(&"customers".to_owned()));
    }

    #[test]
    fn accepting_writes_the_candidate_over_the_word_it_was_offered_against() {
        let mut editor = typed("SELECT * FROM shop.order");
        let completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema()),
            None,
            Trigger::Typed,
        )
        .expect("two tables match");

        completion.accept(&mut editor);

        assert_eq!(editor.text(), "SELECT * FROM shop.order_items");
        assert_eq!(
            editor.cursor().column,
            "SELECT * FROM shop.order_items".chars().count(),
            "the cursor lands after what was written"
        );
    }

    #[test]
    fn accepting_a_keyword_writes_it_in_the_case_cql_is_read_in() {
        let mut editor = typed("se");
        let completion =
            suggest(Engine::Postgres, &editor, None, None, Trigger::Typed).expect("SELECT matches");

        completion.accept(&mut editor);

        assert_eq!(editor.text(), "SELECT ");
    }

    #[test]
    fn accepting_a_keyword_writes_the_space_the_word_after_it_needs() {
        let mut editor = typed("SELECT * fr");
        let completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema()),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("FROM matches");

        completion.accept(&mut editor);

        assert_eq!(editor.text(), "SELECT * FROM ");
        assert_eq!(
            editor.cursor().column,
            "SELECT * FROM ".chars().count(),
            "the cursor lands past the space, on the word the clause wants next"
        );
    }

    #[test]
    fn a_keyword_accepted_before_a_space_does_not_write_a_second_one() {
        let mut editor = typed("se * FROM t");
        editor.line_start();
        editor.right();
        editor.right();
        let completion =
            suggest(Engine::Postgres, &editor, None, None, Trigger::Typed).expect("SELECT matches");

        completion.accept(&mut editor);

        assert_eq!(editor.text(), "SELECT * FROM t");
    }

    #[test]
    fn accepting_a_type_writes_no_space() {
        let mut editor = typed("CREATE TABLE shop.t (id uui");
        let completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema()),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("uuid matches");

        completion.accept(&mut editor);

        assert_eq!(
            editor.text(),
            "CREATE TABLE shop.t (id UUID",
            "a comma or a bracket comes after a type, not another word"
        );
    }

    #[test]
    fn accepting_leaves_the_rest_of_the_line_alone() {
        let mut editor = typed("se * FROM t");
        editor.line_start();
        editor.right();
        editor.right();
        let completion =
            suggest(Engine::Postgres, &editor, None, None, Trigger::Typed).expect("SELECT matches");

        completion.accept(&mut editor);

        assert_eq!(editor.text(), "SELECT * FROM t");
    }

    #[test]
    fn the_selection_is_a_ring() {
        let mut completion = suggest(Engine::Postgres, &typed("se"), None, None, Trigger::Typed)
            .expect("some keyword matches");
        let last = completion.candidates().len() - 1;

        completion.previous();
        assert_eq!(
            completion.selected(),
            last,
            "back from the first is the last"
        );

        completion.next();
        assert_eq!(completion.selected(), 0);
    }

    #[test]
    fn no_more_than_a_popups_worth_is_offered() {
        // The shortest prefix keywords, schemas and tables all share.
        let most = offers("s", Some("shop")).len();

        assert!(most <= MOST, "{most} candidates would not fit a popup");
    }

    #[test]
    fn a_select_list_over_one_table_offers_that_tables_columns_first() {
        let schema = schema();

        // Places the cursor after `i`.
        let mut editor = typed("SELECT i FROM shop.orders");
        for _ in 0.." FROM shop.orders".len() {
            editor.left();
        }
        let completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");

        assert_eq!(
            completion.candidates().first().map(|c| c.text.as_str()),
            Some("id"),
            "the fixture's only column starting with `i`"
        );
        assert_eq!(
            completion.candidates().first().map(|c| c.kind),
            Some(CandidateKind::Column),
            "a select list over a known table leads with its columns"
        );
    }

    #[test]
    fn a_column_position_still_reaches_the_keyword_that_ends_it() {
        assert!(
            offers("SELECT id, fr", Some("shop")).contains(&"FROM".to_owned()),
            "`fr` in a select list is how FROM gets typed"
        );
        assert!(
            offers("SELECT * fr", Some("shop")).contains(&"FROM".to_owned()),
            "`*` never leaves the column position, and FROM must survive it"
        );

        let after_where = offers("SELECT id FROM shop.orders WHERE li", Some("shop"));
        assert!(
            after_where.contains(&"line".to_owned()),
            "the table's own column leads"
        );
        assert!(
            after_where.contains(&"LIMIT".to_owned()),
            "and the keyword that ends the clause is still reachable"
        );
    }

    #[test]
    fn a_tables_columns_are_offered_in_physical_order() {
        // An empty prefix shows all four column kinds in sequence.
        let schema = schema();
        let orders = Name {
            namespace: Some("shop".to_owned()),
            table: "orders".to_owned(),
            alias: None,
        };

        let names: Vec<String> = columns_of(Some(&schema), &orders, "")
            .into_iter()
            .map(|candidate| candidate.text)
            .collect();

        assert_eq!(
            names,
            ["id", "line", "region", "total"],
            "in the order the table declares them"
        );
    }

    #[test]
    fn every_column_is_offered_in_table_order_whatever_its_part() {
        let schema = schema();

        let order_items = Name {
            namespace: Some("shop".to_owned()),
            table: "order_items".to_owned(),
            alias: None,
        };
        let names: Vec<String> = columns_of(Some(&schema), &order_items, "")
            .into_iter()
            .map(|candidate| candidate.text)
            .collect();
        assert_eq!(
            names,
            ["sku", "created"],
            "a table whose last columns are its key"
        );

        let customers = Name {
            namespace: Some("shop".to_owned()),
            table: "customers".to_owned(),
            alias: None,
        };
        let names: Vec<String> = columns_of(Some(&schema), &customers, "")
            .into_iter()
            .map(|candidate| candidate.text)
            .collect();
        assert_eq!(
            names,
            ["email", "verified"],
            "a table with one column past its key"
        );

        let keys = Name {
            namespace: Some("secrets".to_owned()),
            table: "keys".to_owned(),
            alias: None,
        };
        let names: Vec<String> = columns_of(Some(&schema), &keys, "")
            .into_iter()
            .map(|candidate| candidate.text)
            .collect();
        assert_eq!(names, ["fingerprint"], "a table that is all key");
    }

    #[test]
    fn a_system_schemas_columns_never_crowd_out_the_users_own() {
        // `pg_catalog` sorts first and could fill every slot.
        let mut names = Vec::new();
        for index in 0..=MOST {
            names.push(format!("t{index}"));
        }
        let system: Vec<&str> = names.iter().map(String::as_str).collect();
        let schema = schema_of(&[("pg_catalog", &system), ("zoo", &["visits"])]);

        let labels: Vec<String> = every_column(Some(&schema), "id", true)
            .into_iter()
            .map(|candidate| candidate.label)
            .collect();

        assert_eq!(
            labels.first().map(String::as_str),
            Some("zoo.visits.id"),
            "a user schema is offered before the system's"
        );
    }

    #[test]
    fn a_select_list_with_no_table_offers_every_column_qualified() {
        let schema = schema();
        let mut editor = typed("SELECT i");
        let mut completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");
        let at = completion
            .candidates()
            .iter()
            .position(|candidate| candidate.kind == CandidateKind::Column)
            .expect("columns are offered with no table in scope");
        let column = &completion.candidates()[at];

        assert_eq!(column.label, "shop.orders.id", "the label says which table");
        assert_eq!(column.text, "id", "accepting types SQL, not the label");

        for _ in 0..at {
            completion.next();
        }
        completion.accept(&mut editor);
        assert_eq!(editor.text(), "SELECT id FROM shop.orders");
    }

    #[test]
    fn more_than_one_table_in_scope_offers_their_columns_qualified() {
        let schema = schema();
        let text = "SELECT t FROM shop.orders, shop.order_items";
        let suffix = " FROM shop.orders, shop.order_items";
        let mut editor = typed(text);
        for _ in 0..suffix.len() {
            editor.left();
        }
        let completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");

        let column = completion
            .candidates()
            .iter()
            .find(|candidate| candidate.kind == CandidateKind::Column)
            .expect("columns are offered with more than one table in scope");

        assert_eq!(
            column.text, "orders.total",
            "a bare name may be ambiguous across the tables in scope"
        );
        assert!(
            completion
                .candidates()
                .iter()
                .all(|candidate| !candidate.label.starts_with("secrets")),
            "only the tables in scope"
        );
    }

    #[test]
    fn a_select_list_leads_with_the_columns_even_where_it_names_no_table() {
        let schema = schema();
        let completion = suggest(
            Engine::Postgres,
            &typed("SELECT i"),
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");

        assert_eq!(
            completion.candidates().first().map(|c| c.kind),
            Some(CandidateKind::Column),
            "a select list is a list of columns before it is anything else"
        );
        assert!(
            completion
                .candidates()
                .iter()
                .any(|candidate| candidate.text == "IS"),
            "and the grammar is still reachable behind them"
        );
    }

    #[test]
    fn a_column_position_offers_no_keyword_it_could_not_take() {
        let offered = offers("SELECT de", Some("shop"));

        for impossible in ["DECIMAL", "DELETE", "DESCRIBE"] {
            assert!(
                !offered.contains(&impossible.to_owned()),
                "{impossible} cannot appear in a select list"
            );
        }
        assert!(
            offered.contains(&"DESC".to_owned()),
            "the word an ORDER BY takes is one the position does take"
        );
    }

    #[test]
    fn a_value_position_still_offers_the_whole_grammar() {
        assert!(
            offers("SELECT * FROM shop.orders WHERE id = de", Some("shop"))
                .contains(&"DELETE".to_owned()),
            "only a column list is narrowed; a value takes the words the \
             statement machine stopped following"
        );
    }

    #[test]
    fn accepting_a_column_with_no_table_in_scope_writes_the_clause_that_puts_it_in_scope() {
        let schema = schema();
        let mut editor = typed("SELECT to");
        let mut completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");
        let at = completion
            .candidates()
            .iter()
            .position(|candidate| candidate.text == "total")
            .expect("total is offered");

        for _ in 0..at {
            completion.next();
        }
        completion.accept(&mut editor);

        assert_eq!(editor.text(), "SELECT total FROM shop.orders");
        assert_eq!(
            editor.cursor().column,
            "SELECT total".chars().count(),
            "the cursor stays on the select list, not on the clause it wrote"
        );
    }

    #[test]
    fn a_column_accepted_where_a_from_already_stands_writes_no_second_one() {
        let schema = schema();
        let tail = " FROM ;";
        let mut editor = typed(&format!("SELECT to{tail}"));
        for _ in 0..tail.chars().count() {
            editor.left();
        }
        let mut completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");
        let at = completion
            .candidates()
            .iter()
            .position(|candidate| candidate.text == "total")
            .expect("total is offered");

        for _ in 0..at {
            completion.next();
        }
        completion.accept(&mut editor);

        assert_eq!(editor.text(), "SELECT total FROM ;");
    }

    #[test]
    fn the_clause_lands_at_the_end_of_the_statement_the_cursor_is_in() {
        let schema = schema();
        let tail = "; TRUNCATE shop.customers";
        let mut editor = typed(&format!("SELECT to{tail}"));
        for _ in 0..tail.chars().count() {
            editor.left();
        }
        let mut completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");
        let at = completion
            .candidates()
            .iter()
            .position(|candidate| candidate.text == "total")
            .expect("total is offered");

        for _ in 0..at {
            completion.next();
        }
        completion.accept(&mut editor);

        assert_eq!(
            editor.text(),
            "SELECT total FROM shop.orders; TRUNCATE shop.customers"
        );
    }

    #[test]
    fn more_than_one_table_in_scope_writes_no_clause_because_none_is_missing() {
        let schema = schema();
        let text = "SELECT to FROM shop.orders, shop.order_items";
        let suffix = " FROM shop.orders, shop.order_items";
        let mut editor = typed(text);
        for _ in 0..suffix.chars().count() {
            editor.left();
        }
        let mut completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");
        let at = completion
            .candidates()
            .iter()
            .position(|candidate| candidate.text == "orders.total")
            .expect("total is offered");

        for _ in 0..at {
            completion.next();
        }
        completion.accept(&mut editor);

        assert_eq!(
            editor.text(),
            text.replace("SELECT to", "SELECT orders.total")
        );
    }

    /// `order_items` points at `orders`, and `orders` at `customers`.
    fn linked() -> Catalog {
        let mut schema = schema();
        let mut link = |table: &str, column_name: &str, target: &str, target_column: &str| {
            let table = schema
                .schemas
                .get_mut("shop")
                .and_then(|namespace| namespace.tables.get_mut(table))
                .expect("fixture table");
            table.columns.push(column(column_name, "text"));
            table.foreign_keys.push(ForeignKey {
                name: format!("{}_{column_name}_fkey", table.name),
                columns: vec![column_name.to_owned()],
                target: RelationRef {
                    schema: "shop".to_owned(),
                    table: target.to_owned(),
                },
                target_columns: vec![target_column.to_owned()],
                on_update: "NO ACTION".to_owned(),
                on_delete: "NO ACTION".to_owned(),
            });
        };
        link("order_items", "order_id", "orders", "id");
        link("orders", "customer_email", "customers", "email");
        schema
    }

    fn linked_offers(text: &str, tail: &str, trigger: Trigger) -> Vec<String> {
        let mut editor = typed(&format!("{text}{tail}"));
        for _ in 0..tail.chars().count() {
            editor.left();
        }

        texts(suggest(
            Engine::Postgres,
            &editor,
            Some(&linked()),
            None,
            trigger,
        ))
    }

    #[test]
    fn a_join_offers_the_tables_a_foreign_key_links_with_their_condition() {
        let offered = linked_offers("SELECT * FROM shop.orders o JOIN ", "", Trigger::Typed);

        assert_eq!(
            offered[..2],
            [
                "shop.customers ON customers.email = o.customer_email",
                "shop.order_items ON order_items.order_id = o.id",
            ],
            "keys out, then keys in"
        );
        assert!(
            offered.contains(&"shop.orders".to_owned()),
            "any other table is still typed by hand"
        );
    }

    #[test]
    fn a_join_prefix_narrows_by_the_linked_tables_name() {
        assert_eq!(
            linked_offers(
                "SELECT * FROM shop.orders INNER JOIN cu",
                "",
                Trigger::Typed
            )
            .first()
            .map(String::as_str),
            Some("shop.customers ON customers.email = orders.customer_email")
        );
    }

    #[test]
    fn a_table_already_joined_is_not_offered_again() {
        let offered = linked_offers(
            "SELECT * FROM shop.orders o JOIN shop.customers c ON c.email = o.customer_email JOIN ",
            "",
            Trigger::Typed,
        );

        assert_eq!(
            offered.first().map(String::as_str),
            Some("shop.order_items ON order_items.order_id = o.id")
        );
        assert!(!offered.iter().any(|offer| offer.contains("customers ON")));
    }

    #[test]
    fn past_a_table_the_prefix_picks_the_kind_of_join() {
        let offered = linked_offers("SELECT * FROM shop.orders o le", "", Trigger::Typed);

        assert_eq!(
            offered[..2],
            [
                "LEFT JOIN shop.customers ON customers.email = o.customer_email",
                "LEFT JOIN shop.order_items ON order_items.order_id = o.id",
            ]
        );
        assert!(
            linked_offers("SELECT * FROM shop.orders o ", "", Trigger::Asked)
                .contains(&"JOIN shop.order_items ON order_items.order_id = o.id".to_owned()),
            "asked with no word, a plain JOIN"
        );
    }

    #[test]
    fn without_a_foreign_key_a_join_offers_only_tables() {
        assert!(
            !linked_offers("SELECT * FROM secrets.keys JOIN ", "", Trigger::Typed)
                .iter()
                .any(|offer| offer.contains(" ON "))
        );
    }

    #[test]
    fn joined_tables_offer_their_columns_by_alias() {
        let offered = linked_offers(
            "SELECT o.id, ",
            " FROM shop.orders o JOIN shop.customers c ON c.email = o.customer_email",
            Trigger::Typed,
        );

        assert!(offered.contains(&"o.total".to_owned()));
        assert!(offered.contains(&"c.verified".to_owned()));
        assert!(!offered.iter().any(|offer| offer.contains("sku")));
    }

    #[test]
    fn an_alias_and_its_dot_offer_that_tables_columns() {
        assert_eq!(
            linked_offers(
                "SELECT c.",
                " FROM shop.orders o JOIN shop.customers c",
                Trigger::Typed
            ),
            ["email", "verified"]
        );
    }

    fn asked(text: &str) -> Vec<String> {
        texts(offers_at(text, "", Trigger::Asked))
    }

    #[test]
    fn asked_after_a_condition_the_clause_leads() {
        assert_eq!(
            asked("SELECT * FROM shop.orders WHERE id = 1 ")[..5],
            ["AND", "OR", "GROUP BY", "ORDER BY", "LIMIT"]
        );
    }

    #[test]
    fn a_prefix_reaches_the_common_word_before_the_alphabet() {
        let offered = offers("SELECT * FROM shop.orders WHERE id = 1 a", Some("shop"));

        assert_eq!(offered.first().map(String::as_str), Some("AND"));
        let and = offered.iter().position(|word| word == "AND");
        let analyze = offered.iter().position(|word| word == "ANALYZE");
        assert!(analyze.is_none_or(|analyze| and < Some(analyze)));
    }

    #[test]
    fn right_after_a_column_the_next_clause_comes_before_columns() {
        assert_eq!(
            offers("SELECT id f", Some("shop"))
                .first()
                .map(String::as_str),
            Some("FROM")
        );
        assert_eq!(
            asked("SELECT * FROM shop.orders WHERE id ")
                .first()
                .map(String::as_str),
            Some("IS NULL")
        );
    }

    #[test]
    fn asked_past_a_table_offers_the_clauses_beside_the_joins() {
        let offered = linked_offers("SELECT * FROM shop.orders o ", "", Trigger::Asked);

        assert!(
            offered
                .contains(&"JOIN shop.customers ON customers.email = o.customer_email".to_owned())
        );
        assert!(offered.contains(&"WHERE".to_owned()));
    }

    #[test]
    fn asked_on_an_empty_buffer_offers_statements() {
        assert_eq!(asked("").first().map(String::as_str), Some("SELECT"));
    }

    fn labels(text: &str, namespace: Option<&str>) -> Vec<String> {
        suggest(
            Engine::Postgres,
            &typed(text),
            Some(&schema()),
            namespace,
            Trigger::Typed,
        )
        .map(|completion| {
            completion
                .candidates()
                .iter()
                .map(|candidate| candidate.label.clone())
                .collect()
        })
        .unwrap_or_default()
    }

    #[test]
    fn a_statement_start_offers_the_shapes_its_prefix_opens() {
        assert!(labels("sel", Some("shop")).contains(&"SELECT <> FROM <>".to_owned()));
        assert!(labels("upd", Some("shop")).contains(&"UPDATE <> SET <> WHERE <>".to_owned()));
    }

    #[test]
    fn keywords_never_crowd_the_shapes_out_of_the_popup() {
        assert!(labels("a", Some("shop")).contains(&"ALTER TABLE <> ADD COLUMN <> <>".to_owned()));
    }

    #[test]
    fn a_shape_is_offered_only_where_there_is_no_statement_yet() {
        assert!(
            !labels("SELECT sel", Some("shop"))
                .iter()
                .any(|label| label.contains("<>")),
            "a shape replaces a statement, and this one has begun"
        );
        assert!(
            !labels("SELECT * FROM shop.orders; sel", Some("shop")).is_empty(),
            "the statement after a `;` is a fresh one"
        );
        assert!(
            labels("SELECT * FROM shop.orders; sel", Some("shop"))
                .contains(&"SELECT <> FROM <>".to_owned())
        );
    }

    #[test]
    fn a_prefix_spelling_the_whole_opening_keyword_offers_no_shape() {
        assert!(
            !labels("select", None)
                .iter()
                .any(|label| label.contains("<>")),
            "the word is typed; a popup over a finished word is the papercut"
        );
    }

    #[test]
    fn accepting_a_shape_types_it_whole_and_lands_on_its_first_hole() {
        let mut editor = typed("sel");
        let mut completion =
            suggest(Engine::Postgres, &editor, None, None, Trigger::Typed).expect("offers");
        let at = completion
            .candidates()
            .iter()
            .position(|candidate| candidate.kind == CandidateKind::Template)
            .expect("the SELECT shape is offered");

        for _ in 0..at {
            completion.next();
        }
        completion.accept(&mut editor);

        assert_eq!(editor.text(), "SELECT  FROM ;");
        assert_eq!(
            editor.cursor().column,
            "SELECT ".chars().count(),
            "the cursor waits where the select list goes"
        );
    }

    #[test]
    fn a_transaction_shape_is_written_across_the_lines_it_needs() {
        let mut editor = typed("beg");
        let mut completion =
            suggest(Engine::Postgres, &editor, None, None, Trigger::Typed).expect("offers");
        let at = completion
            .candidates()
            .iter()
            .position(|candidate| candidate.kind == CandidateKind::Template)
            .expect("the transaction shape is offered");

        for _ in 0..at {
            completion.next();
        }
        completion.accept(&mut editor);

        assert_eq!(editor.lines(), ["BEGIN;", "", "COMMIT;"]);
        assert_eq!(
            editor.cursor(),
            crate::editor::Position { line: 1, column: 0 }
        );
    }

    #[test]
    fn a_value_position_offers_grammar_and_no_names() {
        let offered = offers("SELECT * FROM shop.orders WHERE id = sh", Some("shop"));

        assert!(
            !offered.contains(&"shop".to_owned()),
            "a namespace is not a value"
        );
    }

    #[test]
    fn a_column_definition_offers_types_and_not_the_keywords_that_share_their_prefix() {
        let offered = offers("CREATE TABLE shop.t (id in", Some("shop"));

        assert!(offered.contains(&"INT".to_owned()));
        assert!(offered.contains(&"INET".to_owned()));
        assert!(
            !offered.contains(&"INSERT".to_owned()) && !offered.contains(&"INTO".to_owned()),
            "neither is a type, and this position takes nothing else"
        );
    }

    #[test]
    fn a_with_clause_offers_the_options_it_takes() {
        let offered = offers("CREATE TABLE shop.t (id uuid) WITH (fill", Some("shop"));

        assert_eq!(offered, ["fillfactor".to_owned()]);
    }

    #[test]
    fn a_cursor_after_from_offers_names_before_keywords() {
        let schema = schema();
        let completion = suggest(
            Engine::Postgres,
            &typed("SELECT * FROM ord"),
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");

        assert_eq!(
            completion.candidates().first().map(|c| c.kind),
            Some(CandidateKind::Table),
            "a FROM clause wants a table, and a keyword starting with `ord` is noise there"
        );
    }

    #[test]
    fn a_statement_the_resolver_does_not_follow_still_offers_what_it_always_did() {
        let schema = schema();
        let completion = suggest(
            Engine::Postgres,
            &typed("GRANT sel"),
            Some(&schema),
            Some("shop"),
            Trigger::Typed,
        )
        .expect("offers");

        assert_eq!(
            completion.candidates().first().map(|c| c.kind),
            Some(CandidateKind::Keyword)
        );
    }

    #[test]
    fn a_qualified_word_in_column_position_offers_that_tables_columns() {
        let schema = schema();
        let text = "SELECT orders.t FROM shop.orders";
        let suffix = " FROM shop.orders";
        let mut editor = typed(text);
        for _ in 0..suffix.len() {
            editor.left();
        }
        let completion = suggest(
            Engine::Postgres,
            &editor,
            Some(&schema),
            None,
            Trigger::Typed,
        )
        .expect("offers");

        assert_eq!(
            completion.candidates().first().map(|c| c.text.as_str()),
            Some("total"),
            "`orders.` in a column position offers that table's own columns"
        );
    }
}
