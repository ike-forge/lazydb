# LazyDB — Architecture

Companion to [vision.md](vision.md). The structure is LazyPg's, itself
LazyCassandra's; this document records what is shared, where an engine
differs, and how one is added.

**Last updated:** 2026-12-06

---

## 1. Decisions

| Decision | Choice | Why |
|---|---|---|
| Language | Rust | Latency floor, single static binary, type-safe long-lived state |
| TUI | `ratatui` + `crossterm` | Unopinionated about state, good test backend |
| State model | Elm-style (TEA) | Pure `update`, headless tests, async results as messages |
| Structure | Hexagonal — domain / inbound / outbound / app | Compiler-enforced boundaries |
| Engines | One `Engine` enum, matched exhaustively | A new engine fails to compile until every seam answers for it (§6) |
| Drivers | `tokio-postgres`, `scylla` | Pure Rust; LazyPg's and LazyCassandra's choices, kept |
| Base | LazyPg 0.2.1 | It was ahead of LazyCassandra in the shared shell |

## 2. Shape

```
crates/
  ld-domain/    # pure core. std, serde, thiserror, async-trait, unicode-*
  ld-inbound/   # TUI adapter. ld-domain, ratatui, crossterm
  ld-outbound/  # drivers, config, secrets, history store. ld-domain, tokio
  ld-app/       # binary `lazydb`: composition root, effect runtime, main loop
```

`ld-domain` lists no terminal, runtime or driver. `ld-inbound` and
`ld-outbound` never see each other.

## 3. The loop

`update(&mut State, Msg) -> Vec<Effect>`, effects interpreted by `ld-app`,
every async result re-entering as a `Msg`, frame geometry the one backwards
edge, messages batched per frame. Unchanged from LazyCassandra
architecture.md §3.

Queries slides to and from its focused height, and the results grid glides
to a new first column, over `transition_ms`, counted in
`Msg::Frame`s that `ld-app` sends every 16 ms only while `State::animating`
says something moves, so the domain still reads no clock. The plan graph
moves too while it is shown and no modal covers it, unless `animations =
false`.

## 4. The shared model

`ld_domain::model` is the vocabulary every panel speaks; adapters map onto
it and stop there.

| Type | Postgres | Cassandra |
|---|---|---|
| `Catalog { engine, server, schemas }` | `server` lists the databases | `server` is `None` |
| `Schema { name, kind, tables }` | schema | keyspace |
| `SchemaKind::of(engine, name)` | `pg_*`, `information_schema` | `system`, `system_*` |
| `RelationKind` | table (incl. partitioned, foreign), view, materialized view | table, materialized view |
| `PrimaryKey { name, columns: [KeyColumn { role }] }` | every role `Plain`, named | `Partition`, then `Clustering(order)`, unnamed |
| `Column { default, kind }` | `ColumnDefault`, always `Regular` | no default, `Static` or `Regular` |
| `Index { keys, method, predicate, definition }` | `pg_get_indexdef` | rebuilt `CREATE [CUSTOM] INDEX`, class as `method` |
| `ForeignKey`, `Constraint` | read | none |
| `Options` on `Table` and `Schema` | none | table options; keyspace durability and replication, spread one factor a row |
| `Value` | scalars, `Numeric`, `Array`, `Json` as text | scalars, `Numeric`, `List`, `Set`, `Map`; blobs as `0x…` text |
| `Statement { sql, kind, engine }` | SQL | CQL |
| `PagingState` | offset | driver bytes |
| `Transaction` | probed after writes | always `Idle` |

Dropped in the merge, as one engine's: sequences, functions, partitions;
table health, traces, the consistency picker.

The Structure panel's tabs are Columns, Indexes (the primary key — split into
partition and clustering for Cassandra — references, constraints, then the
other indexes: a key is an index too), Options where the table has any, and
DDL, highlighted as the editor highlights it. Clustering columns and static
columns have their own colours (`clustering` role, `accent`).

**Posture gates effects in the domain.** A statement classified as mutating
on a read-only connection never becomes an `Effect`. Postgres adds a server
rail: read-only sessions set `default_transaction_read_only = on`.
Classification differs per engine (`model/statement.rs`): Postgres reads
every word of every statement, so a data-modifying `WITH` or
`EXPLAIN ANALYZE UPDATE` is a write; CQL reads each statement's verb.

## 5. Ports

| Port | Responsibility |
|---|---|
| `Database` | connect, describe, transaction state, execute, execute paged |
| `ConfigSource` / `ConfigSink` | layered config; theme write-back |
| `SecretResolver` | literal / env / file; `~/.pgpass` and `cqlshrc` in their adapters |
| `Store` | query history and saved queries: statement, time, engine, database per entry, a name per saved one; the query buffer per connection |
| `Writer` | export sinks |

`ld_outbound::engines::Engines` implements `Database` over both adapters and
routes each `ConnId` to the adapter its entry's engine names. The app holds
one `Arc<dyn Database>`.

## 6. Where an engine differs

Every seam is a `match` on `Engine`, so a new variant is a compile error
until each is answered:

| Seam | Module |
|---|---|
| Config keys and validation | `ld-domain/config.rs` (`Target`), `ld-outbound/config/{wire,validate}.rs` |
| Catalog queries, as data | `ld-domain/introspection/` |
| Lexing (quotes, comments, literals, parameters) | `ld-domain/sql/lex.rs` |
| Keywords, types, templates | `ld-domain/sql/{keywords,templates}/` |
| Resolver, splitter, formatter quirks | `ld-domain/sql/{resolve,statements,format}.rs` |
| Classification and built statements | `ld-domain/model/statement.rs` |
| Asking for a plan and reading it | `ld-domain/plan.rs` |
| Literals, cell parsing, row keys | `ld-domain/{literal,edit,key}.rs` |
| DDL and identifier quoting | `ld-domain/create/` |
| Labels and capabilities | `ld-domain/engine.rs` |
| Driver adapter | `ld-outbound/{postgres,cassandra}.rs`, routed in `engines.rs` |

The Queries panel holds its buffer's engine, set when a connection is
chosen; everything else asks `State::engine()`. Each history entry records
its engine, so the picker's engine layer spans connections; an entry from a
file older than that takes its connection's engine from the config. Entries
fold as SQL for both engines, which fold names and keywords alike, so one
statement is one row across engines.

`ctrl-r` cycles five layers: default (the connection's saved queries, then
its history, a saved statement listed once), saved (every connection on the
engine), then the three history layers. A query hits a saved name before any
statement: the two scores do not compare. Saved queries sit in `saved.toml`
beside `history.toml`, keyed by connection, one name per connection, case
aside; the history limit does not bound them.

`alt-d` deletes the row under the cursor; the picker types its query, so the
key needs a modifier. A history row goes at once, with every run the layer
folded into it; a saved query goes on the second press, and any other key in
between takes the question back.

The buffer belongs to the connection last chosen, connected or not, and sits
in `buffers.toml`, text only. Choosing another connection writes the one left
and shows the one chosen; text typed before any choice goes to the first
connection that has none. A tick writes it at most every two seconds when it
changed, and quitting writes it before the app exits. An unparsable file is
reported and left alone, as `saved.toml` is.

`ctrl-p` asks for the plan of the statement under the cursor; Postgres
answers `EXPLAIN (FORMAT JSON)` without running it, and Results draws one
row per node, depth-first, with the planner's estimates. A statement that is
already an `EXPLAIN` runs as typed. Cassandra has no plans: the key is off
the bar and faint in the palette.

`t` draws the same plan as a graph (`plan/graph.rs`), root on the left as
SQL Server draws it, a parent level with its first child. Both views share
the grid's cursor, so a node stays selected across the switch. A node's
share is its cost beyond its children's, of the root's; from 20% it is
warning-coloured, from 50% danger. The domain draws the whole canvas; the
renderer crops it with the selected node in view.

`a` over a plan asks again with `ANALYZE`, which runs the statement. The
posture answers first: a write on a read-only connection is refused and
never asked about. Otherwise a modal asks every time, read or write, and an
analyzed write is not rolled back. `r` on an analyzed plan goes through the
same posture check and modal. Actual rows and time are summed over
loops; once analyzed, a node's share is of time rather than cost.

The graph counts its own frames from when it opened or a new plan landed
(`plan/flow.rs`, `Clock`). A soft front sweeps left to right over a second
per ten levels (one to five), eased out. The domain says where it is
(`Veil`); the renderer blends each cell behind it into the background, or,
over the terminal's own background, shows it once half there;
an edge is as heavy as the rows it carries (light under 100, heavy under
10 000, double past), and dots move along it from child to parent, denser
with more rows and absent where none flowed. A box of 20% or more pulses
once a second. Rows are what ran once analyzed, the estimate before.

While `a` runs, the estimate stays on screen as a graph, heat withheld and
every edge flowing alike, with the elapsed time and the statement's wait in
the title. Postgres has no per-node progress for a running query, so that
wait is all there is: `Database::wait` reads `pg_stat_activity` for the
session's backend over a second session, opened on the first question. The
domain asks once a second, one question at a time, and stops after the
first failure. The analyzed plan then reveals itself as a new one does.

`x` in Objects or Structure shows the DDL of the schema or table under the
tree cursor in Results as text, built from the catalog (`create/`), so `r`
rebuilds it without a query. A schema's script creates its tables, then its
views, then Postgres's foreign keys as `ALTER TABLE`s, so it runs in order;
a keyspace's opens with `CREATE KEYSPACE` from its replication options,
then its user-defined types, each after the types it embeds, and creates
materialized views after their base tables. The
text has a point cursor over the grid's line cursor: `h`/`l`, `w`/`b`,
`0`/`$` move it, `v` selects characters and `V` lines, `y` copies the
selection or the line, `Y` all of it.

## 7. Paging

Postgres has no resumable paging state: table browse is `LIMIT/OFFSET`
ordered by the primary key, and a read-only statement is wrapped as a
subquery; keyless tables page in heap order and say so. Cassandra pages by
the driver's state, and a table scan carries no `ORDER BY`, which Cassandra
refuses across partitions.

## 8. Configuration

Layered as LazyCassandra architecture.md §7. A connection is
`{ name, posture, target: Target }`; `Target::Postgres` holds libpq's keys,
resolved at connect time as libpq resolves them, `Target::Cassandra` holds
hosts, discovery, datacenter, credentials, TLS and consistency. Unstated,
`engine` is inferred from the keys, so both predecessors' files load.
Unqualified names resolve against Postgres's `search_path` (sent in the
startup `options`) or Cassandra's `keyspace` (the driver's `USE`), each in its
engine's terms. The session can still change them.

Postgres scopes a session to one database; opening another reconnects the
same entry with `database` replaced. Connecting anywhere empties the grid,
so its rows cannot be written to the new server.

## 9. Testing

Four tiers: domain unit, scenario (fake `Database`), render (`TestBackend`),
integration (`docker/compose.yaml`: Postgres 18 on 5433, Cassandra 5.0 on
9043, `--features integration`). The Cassandra tier rebuilds every seeded
table's DDL into a scratch keyspace and yanks rows back as a batch, so the
CQL the domain writes is checked by the server.

## 10. Conventions

`thiserror` in the domain, `anyhow` only in `ld-app`, no `unwrap` outside
tests and the composition root, public `ld-domain` items documented, zero
warnings. See [conventions.md](conventions.md).
