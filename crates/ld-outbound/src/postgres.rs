//! The `Database` port over `tokio-postgres`.
//!
//! Rows are read with the simple query protocol, so every value arrives as
//! Postgres's own text rendering and no type needs a decoder of ours. Column
//! types come from a `prepare` of the same text; a multi-statement string
//! cannot be prepared and reads as all text.

use std::collections::HashMap;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ld_domain::config::{
    ConnectionConfig, DriverConfig, PageSize, PostgresTarget, SslMode, Target,
};
use ld_domain::connection::Transaction;
use ld_domain::model::{
    Applied, Catalog, ConnId, DbError, Page, PagingState, Row, Statement, StatementKind, Value,
};
use ld_domain::plan::Wait;
use ld_domain::ports::{Database, SecretResolver as _};
use ld_domain::posture::Posture;
use tokio::sync::{Mutex, RwLock};
use tokio_postgres::config::SslMode as DriverSslMode;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::{Kind, Type};
use tokio_postgres::{CancelToken, Client, NoTls, SimpleQueryMessage};
use tokio_postgres_rustls::MakeRustlsConnect;

use crate::secret::{self, Secrets};
use crate::tls;

#[derive(Debug, Default)]
pub struct Postgres {
    open: RwLock<HashMap<ConnId, Arc<Open>>>,
}

struct Open {
    client: Client,
    cancel: CancelToken,
    tls: Option<MakeRustlsConnect>,
    request_timeout: Option<Duration>,
    /// `client`'s backend, as `pg_stat_activity` lists it.
    pid: i32,
    /// To open `watcher` with.
    config: tokio_postgres::Config,
    /// Opened on the first [`Database::wait`]: `client` is busy with the
    /// statement being watched.
    watcher: Mutex<Option<Client>>,
}

impl std::fmt::Debug for Open {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Open")
            .field("tls", &self.tls.is_some())
            .field("request_timeout", &self.request_timeout)
            .finish_non_exhaustive()
    }
}

impl Postgres {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    async fn session(&self, conn: ConnId) -> Result<Arc<Open>, DbError> {
        self.open
            .read()
            .await
            .get(&conn)
            .cloned()
            .ok_or_else(|| DbError::Unreachable("not connected".to_owned()))
    }
}

#[async_trait]
impl Database for Postgres {
    async fn connect(
        &self,
        conn: ConnId,
        entry: &ConnectionConfig,
        driver: &DriverConfig,
    ) -> Result<Posture, DbError> {
        let Target::Postgres(target) = &entry.target else {
            return Err(DbError::Unreachable(format!(
                "{} is not a Postgres connection",
                entry.name.as_str()
            )));
        };
        let resolved = Resolved::of(target, |key| std::env::var(key).ok());
        let mut config = tokio_postgres::Config::new();
        config
            .application_name("lazydb")
            .connect_timeout(millis(driver.connect_timeout.get()))
            .host(&resolved.host)
            .port(resolved.port)
            .user(&resolved.user);
        // Unset, the server takes the user's name, as `resolved.database` says.
        if let Some(database) = &target.database {
            config.dbname(database);
        } else if let Ok(database) = std::env::var("PGDATABASE") {
            config.dbname(database);
        }

        let password = match &target.password {
            // Resolved here so the plaintext never enters `ld-domain`.
            Some(credential) => Some(
                Secrets
                    .resolve(credential)
                    .await
                    .map_err(|error| DbError::Unreachable(error.to_string()))?,
            ),
            None => match std::env::var("PGPASSWORD") {
                Ok(password) => Some(password),
                Err(_) => secret::passfile(resolved.passfile_target()).await,
            },
        };
        if let Some(password) = password {
            config.password(password);
        }

        if let Some(options) = startup_options(entry.posture, &target.search_path) {
            config.options(&options);
        }

        let tls = match resolved.sslmode {
            SslMode::Disable => None,
            mode => {
                config.ssl_mode(if mode == SslMode::Prefer {
                    DriverSslMode::Prefer
                } else {
                    DriverSslMode::Require
                });
                Some(MakeRustlsConnect::new(
                    (*tls::client_config(&tls::postgres(mode, target)).await?).clone(),
                ))
            }
        };

        let client = session(&config, tls.as_ref()).await?;
        let pid = client
            .query_one("SELECT pg_backend_pid()", &[])
            .await
            .and_then(|row| row.try_get(0))
            .map_err(|error| db_error(&error))?;

        let open = Open {
            cancel: client.cancel_token(),
            client,
            tls,
            request_timeout: driver.request_timeout.map(|timeout| millis(timeout.get())),
            pid,
            config,
            watcher: Mutex::new(None),
        };
        self.open.write().await.insert(conn, Arc::new(open));

        Ok(entry.posture)
    }

    async fn describe(&self, conn: ConnId) -> Result<Catalog, DbError> {
        let open = self.session(conn).await?;
        crate::catalog::describe(&open.client).await
    }

    /// A failed question drops the watcher; the next opens a fresh one.
    async fn wait(&self, conn: ConnId) -> Result<Option<Wait>, DbError> {
        let open = self.session(conn).await?;
        let mut watcher = open.watcher.lock().await;
        let client = match watcher.take() {
            Some(client) => client,
            None => {
                within(
                    open.request_timeout,
                    session(&open.config, open.tls.as_ref()),
                )
                .await??
            }
        };

        let pid = [&open.pid as &(dyn tokio_postgres::types::ToSql + Sync)];
        let asked = client.query_opt(
            "SELECT wait_event_type, wait_event FROM pg_stat_activity WHERE pid = $1",
            &pid,
        );
        let row = within(open.request_timeout, asked)
            .await?
            .map_err(|error| db_error(&error))?;
        *watcher = Some(client);

        let named = |at| {
            row.as_ref()
                .and_then(|row| row.get::<_, Option<String>>(at))
        };
        Ok(named(0)
            .zip(named(1))
            .map(|(kind, event)| Wait { kind, event }))
    }

    /// Inside a block a later statement starts after the block did; an aborted
    /// block refuses the question outright.
    async fn transaction(&self, conn: ConnId) -> Result<Transaction, DbError> {
        let open = self.session(conn).await?;
        let asked = open
            .client
            .simple_query("SELECT transaction_timestamp() <> statement_timestamp()");

        match within(open.request_timeout, asked).await? {
            Ok(messages) => Ok(
                if messages.iter().any(|message| {
                    matches!(message, SimpleQueryMessage::Row(row) if row.get(0) == Some("t"))
                }) {
                    Transaction::Open
                } else {
                    Transaction::Idle
                },
            ),
            Err(error) if error.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => {
                Ok(Transaction::Failed)
            }
            Err(error) => Err(db_error(&error)),
        }
    }

    async fn execute(&self, conn: ConnId, stmt: &Statement) -> Result<Page, DbError> {
        let open = self.session(conn).await?;
        run(&open, &stmt.sql, stmt.kind).await
    }

    /// `LIMIT/OFFSET` around the statement (architecture.md §6). One row past
    /// the page tells whether there is another.
    async fn execute_paged(
        &self,
        conn: ConnId,
        stmt: &Statement,
        page_size: PageSize,
        cursor: Option<&PagingState>,
    ) -> Result<Page, DbError> {
        let open = self.session(conn).await?;

        let Some(inner) = pageable(stmt) else {
            return run(&open, &stmt.sql, stmt.kind).await;
        };

        let offset = cursor.map_or(0, offset_of);
        let size = u64::from(page_size.get());
        let sql = format!(
            "SELECT * FROM ({inner}) AS lazydb_page LIMIT {} OFFSET {offset}",
            size + 1
        );

        let mut page = run(&open, &sql, stmt.kind).await?;
        if page.rows.len() as u64 > size {
            page.rows.truncate(page_size.get() as usize);
            page.next = Some(PagingState((offset + size).to_be_bytes().to_vec()));
        }
        Ok(page)
    }
}

/// libpq's resolution for every field but the password, which may read a file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Resolved {
    host: String,
    port: u16,
    user: String,
    /// What the server will use: unset, the user's name.
    database: String,
    sslmode: SslMode,
}

impl Resolved {
    fn of(target: &PostgresTarget, env: impl Fn(&str) -> Option<String>) -> Self {
        let user = target
            .user
            .clone()
            .or_else(|| env("PGUSER"))
            .or_else(|| env("USER"))
            .unwrap_or_else(|| "postgres".to_owned());
        Self {
            host: target
                .host
                .clone()
                .or_else(|| env("PGHOST"))
                .unwrap_or_else(|| "localhost".to_owned()),
            port: target
                .port
                .map(NonZeroU16::get)
                .or_else(|| env("PGPORT").and_then(|port| port.parse().ok()))
                .unwrap_or(5432),
            database: target
                .database
                .clone()
                .or_else(|| env("PGDATABASE"))
                .unwrap_or_else(|| user.clone()),
            sslmode: target
                .sslmode
                .or_else(|| {
                    let word = env("PGSSLMODE")?;
                    SslMode::ALL.into_iter().find(|mode| mode.label() == word)
                })
                .unwrap_or_default(),
            user,
        }
    }

    fn passfile_target(&self) -> secret::Target<'_> {
        secret::Target {
            host: &self.host,
            port: self.port,
            database: &self.database,
            user: &self.user,
        }
    }
}

/// Sent at startup, so the watcher session and a reconnect carry them too.
fn startup_options(posture: Posture, search_path: &[String]) -> Option<String> {
    let mut options = Vec::new();
    // The server-side rail (architecture.md §4): a statement the domain
    // misclassifies is still refused.
    if posture == Posture::ReadOnly {
        options.push("-c default_transaction_read_only=on".to_owned());
    }
    if !search_path.is_empty() {
        // Quoted, so a name is the catalog's as written and not folded to
        // lower case. The server splits `options` at unescaped whitespace and
        // drops the backslash before any character.
        let path = search_path
            .iter()
            .map(|schema| format!("\"{}\"", schema.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(",");
        let mut escaped = String::with_capacity(path.len());
        for c in path.chars() {
            if c.is_whitespace() || c == '\\' {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        options.push(format!("-c search_path={escaped}"));
    }
    (!options.is_empty()).then(|| options.join(" "))
}

fn millis(value: u32) -> Duration {
    Duration::from_millis(value.into())
}

async fn session(
    config: &tokio_postgres::Config,
    tls: Option<&MakeRustlsConnect>,
) -> Result<Client, DbError> {
    match tls {
        None => {
            let (client, connection) = config
                .connect(NoTls)
                .await
                .map_err(|error| connect_error(&error))?;
            tokio::spawn(connection);
            Ok(client)
        }
        Some(tls) => {
            let (client, connection) = config
                .connect(tls.clone())
                .await
                .map_err(|error| connect_error(&error))?;
            tokio::spawn(connection);
            Ok(client)
        }
    }
}

async fn within<T>(limit: Option<Duration>, work: impl Future<Output = T>) -> Result<T, DbError> {
    match limit {
        Some(limit) => tokio::time::timeout(limit, work)
            .await
            .map_err(|_| DbError::Timeout),
        None => Ok(work.await),
    }
}

/// The statement without its trailing `;`, when wrapping it in a subquery is
/// valid; `None` runs it as written, unpaged.
fn pageable(stmt: &Statement) -> Option<&str> {
    if stmt.kind != StatementKind::Read {
        return None;
    }
    let inner = stmt.sql.trim().trim_end_matches(';').trim_end();
    let first = inner
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()?
        .to_ascii_uppercase();

    // A `;` left inside means several statements, or one in a literal; both
    // run unwrapped rather than risk a broken subquery.
    (matches!(first.as_str(), "SELECT" | "VALUES" | "TABLE" | "WITH") && !inner.contains(';'))
        .then_some(inner)
}

fn offset_of(PagingState(bytes): &PagingState) -> u64 {
    bytes.as_slice().try_into().map_or(0, u64::from_be_bytes)
}

/// Aborting the future that holds this — `Effect::Cancel` aborts the task —
/// sends a cancel request, so the server stops rather than finishing unseen.
struct CancelOnDrop {
    open: Option<Arc<Open>>,
}

impl CancelOnDrop {
    fn disarm(mut self) {
        self.open = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            let token = open.cancel.clone();
            // Best effort: a failed cancel leaves the query running server-side.
            let _ = match &open.tls {
                Some(tls) => token.cancel_query(tls.clone()).await,
                None => token.cancel_query(NoTls).await,
            };
        });
    }
}

async fn run(open: &Arc<Open>, sql: &str, kind: StatementKind) -> Result<Page, DbError> {
    let guard = CancelOnDrop {
        open: Some(Arc::clone(open)),
    };

    let read = async {
        let types: Option<Vec<Type>> = open.client.prepare(sql).await.ok().map(|prepared| {
            prepared
                .columns()
                .iter()
                .map(|c| c.type_().clone())
                .collect()
        });
        let messages = open
            .client
            .simple_query(sql)
            .await
            .map_err(|error| db_error(&error))?;
        Ok::<_, DbError>(page(messages, types.as_deref(), kind))
    };

    // An elapsed timeout drops the guard armed, which cancels server-side.
    let page = within(open.request_timeout, read).await??;
    guard.disarm();
    Ok(page)
}

/// The last result set wins, as in psql. Without one, the counts of every
/// command tag add up: a batch's `BEGIN` and `COMMIT` count none.
fn page(messages: Vec<SimpleQueryMessage>, types: Option<&[Type]>, kind: StatementKind) -> Page {
    let mut columns = Vec::new();
    let mut rows = Vec::new();
    let mut described = false;
    let mut affected = 0_u64;

    for message in messages {
        match message {
            SimpleQueryMessage::RowDescription(description) => {
                columns = description.iter().map(|c| c.name().to_owned()).collect();
                rows.clear();
                described = true;
            }
            SimpleQueryMessage::Row(row) => {
                let values = (0..row.len())
                    .map(|i| {
                        let ty = types.and_then(|t| t.get(i));
                        value(row.get(i), ty)
                    })
                    .collect();
                rows.push(Row { values });
            }
            SimpleQueryMessage::CommandComplete(count) => {
                affected = affected.saturating_add(count);
            }
            _ => {}
        }
    }

    // The driver reads a tag without a count, `CREATE TABLE` or `SET`, as 0,
    // so only DML's count means rows.
    let applied = (!described).then_some(match kind {
        StatementKind::Write => Applied::Counted(affected),
        StatementKind::Read | StatementKind::Destructive | StatementKind::Catalog => {
            Applied::Uncounted
        }
    });

    Page {
        columns,
        rows,
        next: None,
        applied,
    }
}

fn value(text: Option<&str>, ty: Option<&Type>) -> Value {
    let Some(text) = text else {
        return Value::Null;
    };
    let as_text = || Value::Text(text.to_owned());

    match ty {
        Some(&Type::BOOL) => Value::Boolean(text == "t"),
        Some(&Type::INT2 | &Type::INT4 | &Type::INT8 | &Type::OID) => {
            text.parse().map_or_else(|_| as_text(), Value::Int)
        }
        Some(&Type::FLOAT4 | &Type::FLOAT8) => {
            text.parse().map_or_else(|_| as_text(), Value::Float)
        }
        // Text: it is arbitrary precision.
        Some(&Type::NUMERIC) => Value::Numeric(text.to_owned()),
        Some(&Type::BYTEA) => hex(text).map_or_else(as_text, Value::Blob),
        Some(&Type::UUID) => Value::Uuid(text.to_owned()),
        Some(&Type::JSON | &Type::JSONB) => Value::Json(text.to_owned()),
        Some(ty) if matches!(ty.kind(), Kind::Array(_)) => Value::Array(text.to_owned()),
        _ => as_text(),
    }
}

/// `bytea_output = hex`, the default since 9.0.
fn hex(text: &str) -> Option<Vec<u8>> {
    let digits = text.strip_prefix("\\x")?;
    if digits.len() % 2 != 0 {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok())
        .collect()
}

fn connect_error(error: &tokio_postgres::Error) -> DbError {
    match error.as_db_error() {
        Some(db)
            if [
                SqlState::INVALID_PASSWORD,
                SqlState::INVALID_AUTHORIZATION_SPECIFICATION,
            ]
            .contains(db.code()) =>
        {
            DbError::Authentication(db.message().to_owned())
        }
        Some(_) => db_error(error),
        None => DbError::Unreachable(error.to_string()),
    }
}

pub(crate) fn db_error(error: &tokio_postgres::Error) -> DbError {
    let Some(db) = error.as_db_error() else {
        return if error.is_closed() {
            DbError::Unreachable(error.to_string())
        } else {
            DbError::Other(error.to_string())
        };
    };

    match *db.code() {
        SqlState::READ_ONLY_SQL_TRANSACTION => DbError::ReadOnly,
        SqlState::QUERY_CANCELED => DbError::Cancelled,
        _ => DbError::Invalid(match db.hint() {
            Some(hint) => format!("{} (hint: {hint})", db.message()),
            None => db.message().to_owned(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(sql: &str) -> Statement {
        Statement {
            sql: sql.to_owned(),
            kind: StatementKind::Read,
            engine: ld_domain::Engine::Postgres,
        }
    }

    fn env(vars: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        |key| {
            vars.iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    fn named() -> PostgresTarget {
        PostgresTarget::default()
    }

    #[test]
    fn startup_options_quote_each_schema_and_escape_what_the_server_splits_on() {
        assert_eq!(startup_options(Posture::Writable, &[]), None);
        assert_eq!(
            startup_options(Posture::ReadOnly, &[]).as_deref(),
            Some("-c default_transaction_read_only=on")
        );
        assert_eq!(
            startup_options(
                Posture::ReadOnly,
                &[
                    "Shop".to_owned(),
                    "my schema".to_owned(),
                    "a\"b\\c".to_owned()
                ]
            )
            .as_deref(),
            Some(
                "-c default_transaction_read_only=on \
                 -c search_path=\"Shop\",\"my\\ schema\",\"a\"\"b\\\\c\""
            )
        );
    }

    #[test]
    fn an_unstated_field_falls_back_to_its_pg_variable_then_libpq_default() {
        let bare = Resolved::of(&named(), env(&[("USER", "ana")]));
        assert_eq!(
            (
                bare.host.as_str(),
                bare.port,
                bare.user.as_str(),
                bare.database.as_str()
            ),
            ("localhost", 5432, "ana", "ana")
        );
        assert_eq!(bare.sslmode, SslMode::Prefer);

        let from_env = Resolved::of(
            &named(),
            env(&[
                ("PGHOST", "db"),
                ("PGPORT", "6543"),
                ("PGUSER", "svc"),
                ("USER", "ana"),
                ("PGDATABASE", "orders"),
                ("PGSSLMODE", "verify-full"),
            ]),
        );
        assert_eq!(
            (
                from_env.host.as_str(),
                from_env.port,
                from_env.user.as_str()
            ),
            ("db", 6543, "svc")
        );
        assert_eq!(from_env.database, "orders");
        assert_eq!(from_env.sslmode, SslMode::VerifyFull);
    }

    #[test]
    fn a_stated_field_outranks_the_environment() {
        let stated = PostgresTarget {
            host: Some("stated".to_owned()),
            port: NonZeroU16::new(7000),
            user: Some("u".to_owned()),
            database: Some("d".to_owned()),
            sslmode: Some(SslMode::Disable),
            ..named()
        };
        let resolved = Resolved::of(&stated, env(&[("PGHOST", "env"), ("PGSSLMODE", "require")]));

        assert_eq!(
            (
                resolved.host.as_str(),
                resolved.port,
                resolved.user.as_str()
            ),
            ("stated", 7000, "u")
        );
        assert_eq!(resolved.database, "d");
        assert_eq!(resolved.sslmode, SslMode::Disable);
    }

    #[test]
    fn only_a_single_read_is_wrapped_for_paging() {
        assert_eq!(pageable(&read("select 1;  ")), Some("select 1"));
        assert_eq!(
            pageable(&read("WITH x AS (SELECT 1) TABLE x")),
            Some("WITH x AS (SELECT 1) TABLE x")
        );
        assert_eq!(pageable(&read("(SELECT 1)")), None);
        assert_eq!(pageable(&read("SELECT 1; SELECT 2")), None);
        assert_eq!(pageable(&read("SHOW search_path")), None);
        assert_eq!(
            pageable(&Statement {
                sql: "SELECT 1".to_owned(),
                kind: StatementKind::Write,
                engine: ld_domain::Engine::Postgres,
            }),
            None
        );
    }

    #[test]
    fn values_take_their_column_type_and_fall_back_to_text() {
        assert_eq!(value(None, Some(&Type::INT4)), Value::Null);
        assert_eq!(value(Some("t"), Some(&Type::BOOL)), Value::Boolean(true));
        assert_eq!(value(Some("-7"), Some(&Type::INT8)), Value::Int(-7));
        assert_eq!(
            value(Some("\\xdeadbeef"), Some(&Type::BYTEA)),
            Value::Blob(vec![0xde, 0xad, 0xbe, 0xef])
        );
        assert_eq!(
            value(Some("\\x"), Some(&Type::BYTEA)),
            Value::Blob(Vec::new())
        );
        assert_eq!(
            value(Some("3.14159265358979323846"), Some(&Type::NUMERIC)),
            Value::Numeric("3.14159265358979323846".to_owned())
        );
        assert!(matches!(value(Some("NaN"), Some(&Type::FLOAT8)), Value::Float(f) if f.is_nan()));
        assert_eq!(
            value(Some("Infinity"), Some(&Type::FLOAT8)),
            Value::Float(f64::INFINITY)
        );
        assert_eq!(value(Some("{1,2}"), None), Value::Text("{1,2}".to_owned()));
        assert_eq!(
            value(Some("{1,2}"), Some(&Type::INT4_ARRAY)),
            Value::Array("{1,2}".to_owned()),
            "only the column's type says a brace is an array"
        );
    }

    #[test]
    fn the_offset_round_trips_through_the_cursor() {
        assert_eq!(offset_of(&PagingState(500_u64.to_be_bytes().to_vec())), 500);
        assert_eq!(offset_of(&PagingState(vec![1])), 0);
    }
}
