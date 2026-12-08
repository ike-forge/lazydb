//! The integration tier: the `docker/` fixture. `mise run db:up`, then
//! `mise run test:it`. `LD_PG_PORT` moves the port, as it does the fixture.
#![cfg(feature = "integration")]

use std::time::{Duration, Instant};

use ld_domain::config::{
    ConnectionConfig, ConnectionName, Credential, DriverConfig, Millis, PageSize, PostgresTarget,
    SslMode, Target,
};
use ld_domain::connection::Transaction;
use ld_domain::model::{
    Applied, ColumnDefault, ConnId, ConstraintKind, DbError, Page, RelationKind, RelationRef,
    Statement, StatementKind, Value,
};
use ld_domain::ports::Database;
use ld_domain::posture::Posture;
use ld_outbound::postgres::Postgres;

/// One id serves every test: each `Postgres` keeps its own connections.
fn conn() -> ConnId {
    static CONN: std::sync::OnceLock<ConnId> = std::sync::OnceLock::new();
    *CONN.get_or_init(ConnId::next)
}

#[allow(
    clippy::unwrap_used,
    reason = "allow-unwrap-in-tests only covers #[test]-attributed items, not helpers they call"
)]
fn target(posture: Posture) -> ConnectionConfig {
    fixture(posture, |_| {})
}

#[allow(
    clippy::unwrap_used,
    reason = "allow-unwrap-in-tests only covers #[test]-attributed items, not helpers they call"
)]
fn fixture(posture: Posture, edit: impl FnOnce(&mut PostgresTarget)) -> ConnectionConfig {
    let port = std::env::var("LD_PG_PORT").unwrap_or_else(|_| "5433".to_owned());
    let mut target = PostgresTarget {
        host: Some("127.0.0.1".to_owned()),
        port: Some(port.parse().unwrap()),
        user: Some("lazydb".to_owned()),
        password: Some(Credential::Literal("lazydb".to_owned())),
        sslmode: Some(SslMode::Disable),
        ..PostgresTarget::default()
    };
    edit(&mut target);
    ConnectionConfig {
        posture,
        target: Target::Postgres(target),
        ..ConnectionConfig::named(ConnectionName::try_new("fixture").unwrap())
    }
}

#[allow(
    clippy::unwrap_used,
    reason = "allow-unwrap-in-tests only covers #[test]-attributed items, not helpers they call"
)]
async fn connected(posture: Posture, driver: DriverConfig) -> Postgres {
    let db = Postgres::new();
    db.connect(conn(), &target(posture), &driver).await.unwrap();
    db
}

fn read(sql: &str) -> Statement {
    Statement {
        sql: sql.to_owned(),
        kind: StatementKind::Read,
        engine: ld_domain::Engine::Postgres,
    }
}

#[allow(
    clippy::unwrap_used,
    reason = "allow-unwrap-in-tests only covers #[test]-attributed items, not helpers they call"
)]
async fn query(db: &Postgres, sql: &str) -> Page {
    db.execute(conn(), &read(sql)).await.unwrap()
}

#[allow(
    clippy::unwrap_used,
    reason = "allow-unwrap-in-tests only covers #[test]-attributed items, not helpers they call"
)]
async fn catalog() -> ld_domain::model::Catalog {
    let db = connected(Posture::ReadOnly, DriverConfig::default()).await;
    db.describe(conn()).await.unwrap()
}

#[tokio::test]
async fn the_catalog_lists_user_schemas_and_relations_of_every_kind() {
    let catalog = catalog().await;

    // The yank test adds a `yank_<pid>` schema while it runs.
    let names: Vec<_> = catalog
        .schemas
        .keys()
        .map(String::as_str)
        .filter(|name| !name.starts_with("yank_"))
        .collect();
    assert_eq!(names, ["Edge Cases", "public", "shop", "zoo"]);

    let kind = |schema: &str, table: &str| catalog.schemas[schema].tables[table].kind;
    assert_eq!(kind("shop", "customer"), RelationKind::Table);
    assert_eq!(kind("shop", "customer_totals"), RelationKind::View);
    assert_eq!(
        kind("Edge Cases", "no_pk_summary"),
        RelationKind::MaterializedView
    );
    assert_eq!(
        kind("Edge Cases", "measurement"),
        RelationKind::Table,
        "a partitioned table is a table"
    );

    let edge = &catalog.schemas["Edge Cases"];
    assert!(
        !edge.tables.contains_key("measurement_2026"),
        "a partition is its parent's"
    );
    assert!(
        catalog.schemas["shop"].tables["customer_totals"]
            .definition
            .as_deref()
            .is_some_and(|sql| sql.contains("sum(")),
        "a view carries its query"
    );
}

#[tokio::test]
async fn the_catalog_places_itself_on_a_server_of_connectable_databases() {
    let server = catalog()
        .await
        .server
        .expect("a live catalog knows its server");

    assert_eq!(server.current, "lazydb");
    assert_eq!(
        server.databases,
        ["analytics", "lazydb", "postgres"],
        "templates take no sessions, so they are not listed"
    );
}

#[tokio::test]
async fn a_connection_naming_another_database_reads_that_one() {
    let db = Postgres::new();
    let target = fixture(Posture::ReadOnly, |target| {
        target.database = Some("analytics".to_owned());
    });
    db.connect(conn(), &target, &DriverConfig::default())
        .await
        .expect("analytics accepts the fixture user");

    let catalog = db.describe(conn()).await.expect("describes");

    assert_eq!(
        catalog.server.map(|server| server.current).as_deref(),
        Some("analytics")
    );
    assert!(catalog.schemas["metrics"].tables.contains_key("event"));
    assert!(!catalog.schemas.contains_key("shop"), "shop is lazydb's");
}

#[tokio::test]
async fn columns_carry_type_nullability_and_default_in_table_order() {
    let catalog = catalog().await;
    let customer = &catalog.schemas["shop"].tables["customer"];

    let names: Vec<_> = customer.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "email", "name", "created_at"]);
    let id = &customer.columns[0];
    assert_eq!(id.data_type, "bigint");
    assert!(!id.nullable);
    assert_eq!(id.default, Some(ColumnDefault::Identity { always: true }));
    assert_eq!(
        customer.columns[3].default,
        Some(ColumnDefault::Expression("now()".to_owned()))
    );
    assert_eq!(
        catalog.schemas["zoo"].tables["everything"].columns[7].data_type,
        "character varying(16)"
    );
}

#[tokio::test]
async fn keys_are_read_in_key_order_and_foreign_keys_from_both_ends() {
    let catalog = catalog().await;
    let shop = &catalog.schemas["shop"];
    let line = &shop.tables["order_line"];

    let key = line.primary_key.as_ref().expect("order_line has a key");
    assert_eq!(key.names().collect::<Vec<_>>(), ["order_id", "line_no"]);
    assert!(
        catalog.schemas["Edge Cases"].tables["no_pk"]
            .primary_key
            .is_none()
    );

    let targets: Vec<_> = line
        .foreign_keys
        .iter()
        .map(|key| {
            (
                key.columns.clone(),
                key.target.table.clone(),
                key.target_columns.clone(),
            )
        })
        .collect();
    assert_eq!(
        targets,
        [
            (
                vec!["customer_id".to_owned()],
                "customer".to_owned(),
                vec!["id".to_owned()]
            ),
            (
                vec!["sku".to_owned()],
                "product".to_owned(),
                vec!["sku".to_owned()]
            ),
        ]
    );
    assert_eq!(line.foreign_keys[0].on_delete, "NO ACTION");

    let customer = RelationRef {
        schema: "shop".to_owned(),
        table: "customer".to_owned(),
    };
    let incoming: Vec<_> = catalog
        .referencing(&customer)
        .map(|(from, _)| from.table)
        .collect();
    assert_eq!(incoming, ["order_line"]);
}

#[tokio::test]
async fn indexes_and_constraints_are_read_as_postgres_renders_them() {
    let catalog = catalog().await;
    let shop = &catalog.schemas["shop"];
    let line = &shop.tables["order_line"];

    let index = line
        .indexes
        .iter()
        .find(|index| index.name == "order_line_customer_idx")
        .expect("the seed creates it");
    assert_eq!(index.keys, ["customer_id"]);
    assert_eq!(index.method.as_deref(), Some("btree"));
    assert!(!index.unique && !index.primary);
    assert!(
        index
            .definition
            .starts_with("CREATE INDEX order_line_customer_idx")
    );
    assert!(line.indexes.iter().any(|index| index.primary));

    let unique: Vec<_> = shop.tables["customer"]
        .constraints
        .iter()
        .map(|c| (c.kind, c.definition.as_str()))
        .collect();
    assert_eq!(unique, [(ConstraintKind::Unique, "UNIQUE (email)")]);
    assert!(
        shop.tables["product"]
            .constraints
            .iter()
            .any(|c| c.kind == ConstraintKind::Check && c.definition.contains("price >="))
    );
}

#[tokio::test]
async fn every_type_in_the_zoo_reads_back() {
    let db = connected(Posture::ReadOnly, DriverConfig::default()).await;
    let page = query(&db, "SELECT * FROM zoo.everything ORDER BY id").await;

    assert_eq!(page.columns.len(), 23);
    let cell = |row: usize, name: &str| {
        let i = page.columns.iter().position(|c| c == name).unwrap();
        page.rows[row].values[i].clone()
    };

    assert_eq!(cell(0, "b"), Value::Boolean(true));
    assert_eq!(cell(0, "i8"), Value::Int(i64::MAX));
    assert_eq!(
        cell(0, "n"),
        Value::Numeric("3.14159265358979323846264338327950288".to_owned())
    );
    assert!(matches!(cell(0, "f8"), Value::Float(f) if f.is_nan()));
    assert_eq!(cell(0, "by"), Value::Blob(vec![0xde, 0xad, 0xbe, 0xef]));
    assert!(matches!(cell(0, "u"), Value::Uuid(u) if u.len() == 36));
    assert_eq!(cell(0, "md"), Value::Array("{{1,2},{3,4}}".to_owned()));
    assert_eq!(cell(0, "arr"), Value::Array("{1,2,3}".to_owned()));
    assert_eq!(cell(0, "p"), Value::Text("(1.5,2.5)".to_owned()));
    assert_eq!(cell(0, "jb"), Value::Json(r#"{"b": [1, 2]}"#.to_owned()));

    assert_eq!(cell(1, "b"), Value::Null);
    assert_eq!(cell(1, "by"), Value::Blob(Vec::new()));
    assert_eq!(cell(1, "t"), Value::Text("multi\nline\ttab".to_owned()));
    assert_eq!(cell(1, "f8"), Value::Float(f64::INFINITY));
    assert_eq!(cell(1, "d"), Value::Text("infinity".to_owned()));
}

#[tokio::test]
async fn reads_page_by_offset_until_the_last_row() {
    let db = connected(Posture::ReadOnly, DriverConfig::default()).await;
    let stmt = read("SELECT order_id, line_no FROM shop.order_line ORDER BY 1, 2;");
    let size = PageSize::try_new(7_000).unwrap();

    let mut cursor = None;
    let mut rows = 0;
    let mut pages = 0;
    loop {
        let page = db
            .execute_paged(conn(), &stmt, size, cursor.as_ref())
            .await
            .unwrap();
        rows += page.rows.len();
        pages += 1;
        if pages == 2 {
            assert_eq!(page.rows[0].values[0], Value::Int(7_001 / 3 + 1));
        }
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }

    assert_eq!((rows, pages), (19_998, 3));
}

#[tokio::test]
async fn a_statement_that_cannot_be_wrapped_runs_unpaged() {
    let db = connected(Posture::ReadOnly, DriverConfig::default()).await;
    let page = db
        .execute_paged(
            conn(),
            &read("SHOW server_version_num"),
            PageSize::try_new(1).unwrap(),
            None,
        )
        .await
        .unwrap();

    assert_eq!(page.rows.len(), 1);
    assert!(page.next.is_none());
}

#[tokio::test]
async fn a_search_path_resolves_unqualified_names_beside_the_read_only_rail() {
    let db = Postgres::new();
    // A space and capitals: what the startup `options` must escape and quote.
    let target = fixture(Posture::ReadOnly, |target| {
        target.search_path = vec!["Edge Cases".to_owned(), "shop".to_owned()];
    });
    db.connect(conn(), &target, &DriverConfig::default())
        .await
        .expect("the fixture accepts the options");

    let page = db
        .execute(
            conn(),
            &read("SELECT 1 FROM \"Mixed Case\" CROSS JOIN customer LIMIT 1"),
        )
        .await
        .expect("both schemas are on the path");
    assert_eq!(page.rows.len(), 1);

    let write = db
        .execute(
            conn(),
            &read("WITH gone AS (DELETE FROM order_line RETURNING 1) SELECT count(*) FROM gone"),
        )
        .await;
    assert_eq!(write, Err(DbError::ReadOnly));
}

#[tokio::test]
async fn a_read_only_connection_is_refused_writes_by_the_server() {
    let db = connected(Posture::ReadOnly, DriverConfig::default()).await;
    // Classified as a read so the domain's rail is not what stops it.
    let result = db
        .execute(
            conn(),
            &read(
                "WITH gone AS (DELETE FROM shop.order_line RETURNING 1) SELECT count(*) FROM gone",
            ),
        )
        .await;

    assert_eq!(result, Err(DbError::ReadOnly));
}

#[tokio::test]
async fn a_wrong_password_is_an_authentication_failure() {
    let target = fixture(Posture::ReadOnly, |target| {
        target.password = Some(Credential::Literal("wrong".to_owned()));
    });

    let result = Postgres::new()
        .connect(conn(), &target, &DriverConfig::default())
        .await;

    assert!(
        matches!(result, Err(DbError::Authentication(_))),
        "{result:?}"
    );
}

async fn sleeping(db: &Postgres) -> i64 {
    match query(
        db,
        "SELECT count(*) FROM pg_stat_activity WHERE query LIKE 'SELECT pg_sleep(30)%' AND state = 'active'",
    )
    .await
    .rows[0]
        .values[0]
    {
        Value::Int(n) => n,
        ref other => panic!("{other:?}"),
    }
}

/// Polls rather than sleeps a fixed time: the integration tier waits on the
/// condition (conventions.md §4).
async fn until_sleeping_is(db: &Postgres, wanted: i64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while sleeping(db).await != wanted {
        assert!(
            Instant::now() < deadline,
            "pg_sleep count never reached {wanted}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn aborting_a_query_cancels_it_on_the_server() {
    let db = std::sync::Arc::new(connected(Posture::ReadOnly, DriverConfig::default()).await);
    let observer = connected(Posture::ReadOnly, DriverConfig::default()).await;

    let running = {
        let db = std::sync::Arc::clone(&db);
        tokio::spawn(async move { db.execute(conn(), &read("SELECT pg_sleep(30)")).await })
    };

    until_sleeping_is(&observer, 1).await;
    running.abort();
    until_sleeping_is(&observer, 0).await;

    // The connection survives its cancelled query.
    assert_eq!(
        query(&db, "SELECT 1").await.rows[0].values[0],
        Value::Int(1)
    );
}

/// The old default cut every query off at five seconds.
#[tokio::test]
async fn by_default_a_long_query_runs_to_completion() {
    let db = connected(Posture::ReadOnly, DriverConfig::default()).await;

    let result = db
        .execute(conn(), &read("SELECT pg_sleep(6), 1 AS done"))
        .await
        .expect("no request timeout by default");

    assert_eq!(result.rows[0].values[1], Value::Int(1));
}

#[tokio::test]
async fn a_slow_query_times_out_and_is_cancelled() {
    let driver = DriverConfig {
        request_timeout: Some(Millis::try_new(200).unwrap()),
        ..DriverConfig::default()
    };
    let db = connected(Posture::ReadOnly, driver).await;
    let observer = connected(Posture::ReadOnly, DriverConfig::default()).await;

    let result = db.execute(conn(), &read("SELECT pg_sleep(30)")).await;

    assert_eq!(result, Err(DbError::Timeout));
    until_sleeping_is(&observer, 0).await;
}

#[tokio::test]
async fn every_value_read_back_spells_a_literal_postgres_finds_and_accepts() {
    let db = connected(Posture::Writable, DriverConfig::default()).await;
    let catalog = db.describe(conn()).await.expect("describes");
    let table = &catalog.schemas["zoo"].tables["everything"];
    let page = query(&db, "SELECT * FROM zoo.everything WHERE id = 1").await;

    for (at, column) in table.columns.iter().enumerate() {
        let value = &page.rows[0].values[at];
        let literal = ld_domain::literal::of(ld_domain::Engine::Postgres, &column.data_type, value);
        let name = ld_domain::create::ident(ld_domain::Engine::Postgres, &column.name);

        // json has no `=`; floats are compared by `literal::key`'s refusal.
        if column.data_type != "json"
            && ld_domain::literal::key(ld_domain::Engine::Postgres, &column.data_type, value)
                .is_some()
        {
            let found = query(
                &db,
                &format!("SELECT count(*) FROM zoo.everything WHERE {name} = {literal}"),
            )
            .await;
            assert_eq!(
                found.rows[0].values[0],
                Value::Int(1),
                "{} {literal} finds its own row",
                column.name
            );
        }

        let written = db
            .execute(
                conn(),
                &Statement {
                    sql: format!(
                        "BEGIN; UPDATE zoo.everything SET {name} = {literal} WHERE id = 1; ROLLBACK;"
                    ),
                    kind: StatementKind::Write,
                    engine: ld_domain::Engine::Postgres,
                },
            )
            .await;
        assert!(written.is_ok(), "{} = {literal}: {written:?}", column.name);
    }
}

#[tokio::test]
async fn rows_yanked_as_inserts_recreate_themselves_in_a_copy() {
    let db = connected(Posture::Writable, DriverConfig::default()).await;
    let catalog = db.describe(conn()).await.expect("describes");
    let table = &catalog.schemas["zoo"].tables["everything"];
    let page = query(&db, "SELECT * FROM zoo.everything ORDER BY id").await;
    assert!(!page.rows.is_empty(), "the zoo is seeded");
    let copy = format!("yank_{}", std::process::id());
    let inserts = ld_domain::yank::inserts(
        ld_domain::Engine::Postgres,
        &copy,
        table,
        &page.columns,
        &page.rows,
    )
    .expect("columns");
    let write = |sql: String| Statement {
        sql,
        kind: StatementKind::Write,
        engine: ld_domain::Engine::Postgres,
    };

    db.execute(
        conn(),
        &write(format!(
            "CREATE SCHEMA {copy}; \
             CREATE TABLE {copy}.everything (LIKE zoo.everything INCLUDING ALL); {inserts}"
        )),
    )
    .await
    .expect("the copy takes every insert");
    let matched = query(
        &db,
        &format!(
            "SELECT count(*) FROM zoo.everything AS z \
             JOIN {copy}.everything AS c ON z::text = c::text"
        ),
    )
    .await;
    db.execute(conn(), &write(format!("DROP SCHEMA {copy} CASCADE")))
        .await
        .expect("drops the copy");

    assert_eq!(
        matched.rows[0].values[0],
        Value::Int(i64::try_from(page.rows.len()).expect("fits"))
    );
}

#[tokio::test]
async fn a_statement_without_rows_reports_what_dml_counted_and_nothing_for_ddl() {
    let db = connected(Posture::Writable, DriverConfig::default()).await;
    let applied = async |sql: &str| {
        db.execute(conn(), &Statement::typed(ld_domain::Engine::Postgres, sql))
            .await
            .expect("runs")
            .applied
    };

    assert_eq!(
        applied("CREATE TEMP TABLE applied_count (id int)").await,
        Some(Applied::Uncounted)
    );
    assert_eq!(
        applied("INSERT INTO applied_count SELECT generate_series(1, 5)").await,
        Some(Applied::Counted(5))
    );
    assert_eq!(
        applied("BEGIN;\nDELETE FROM applied_count WHERE id IN (1, 2, 9);\nCOMMIT;").await,
        Some(Applied::Counted(2)),
        "a batch's BEGIN and COMMIT count nothing"
    );
    assert_eq!(
        applied("DELETE FROM applied_count WHERE id = 3 RETURNING id").await,
        None,
        "RETURNING is a result set"
    );
    assert_eq!(
        applied("DROP TABLE applied_count").await,
        Some(Applied::Uncounted)
    );
}

#[tokio::test]
async fn the_probe_follows_a_transaction_through_open_failed_and_rolled_back() {
    let db = connected(Posture::Writable, DriverConfig::default()).await;
    let run = |sql: &str| Statement {
        sql: sql.to_owned(),
        kind: StatementKind::Write,
        engine: ld_domain::Engine::Postgres,
    };
    let probed = async || db.transaction(conn()).await.expect("answers");

    assert_eq!(probed().await, Transaction::Idle);

    db.execute(conn(), &run("BEGIN")).await.expect("begins");
    assert_eq!(probed().await, Transaction::Open);

    let failed = db.execute(conn(), &run("SELECT 1 / 0")).await;
    assert!(failed.is_err());
    assert_eq!(probed().await, Transaction::Failed);

    db.execute(conn(), &run("ROLLBACK"))
        .await
        .expect("rolls back");
    assert_eq!(probed().await, Transaction::Idle);
}

#[tokio::test]
async fn a_plan_reads_back_as_a_tree_of_nodes() {
    let db = connected(Posture::ReadOnly, DriverConfig::default()).await;
    let stmt = ld_domain::plan::explaining(
        ld_domain::Engine::Postgres,
        "SELECT count(*) FROM shop.order_line",
        ld_domain::plan::Analysis::Estimated,
    )
    .unwrap();

    let page = db
        .execute_paged(conn(), &stmt, PageSize::try_new(200).unwrap(), None)
        .await
        .unwrap();
    let plan = ld_domain::plan::Plan::from_page(ld_domain::Engine::Postgres, &page).unwrap();

    let nodes = plan.page().rows;
    assert!(nodes.len() >= 2, "{nodes:?}");
    assert!(
        nodes.iter().any(|row| matches!(
            &row.values[0],
            Value::Text(label) if label.ends_with("on order_line")
        )),
        "{nodes:?}"
    );
}

#[tokio::test]
async fn a_running_statement_reports_what_it_waits_on() {
    let db = std::sync::Arc::new(connected(Posture::ReadOnly, DriverConfig::default()).await);
    let sleeper = {
        let db = std::sync::Arc::clone(&db);
        tokio::spawn(async move { db.execute(conn(), &read("SELECT pg_sleep(2)")).await })
    };

    let mut seen = None;
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        seen = db.wait(conn()).await.unwrap();
        if seen.is_some() {
            break;
        }
    }

    assert_eq!(
        seen,
        Some(ld_domain::plan::Wait {
            kind: "Timeout".to_owned(),
            event: "PgSleep".to_owned(),
        })
    );
    sleeper.await.unwrap().unwrap();
}
