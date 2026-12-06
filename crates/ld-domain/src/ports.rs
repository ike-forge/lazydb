//! Ports: defined here, implemented in `ld-outbound`, driven by `ld-app`'s
//! effect runtime, so `update` stays synchronous (architecture.md §5).
//! `#[async_trait]` keeps them `dyn`-compatible for fakes.

use std::path::Path;

use async_trait::async_trait;

use crate::buffers::Buffers;
use crate::config::{
    ClipboardMb, Config, ConnectionConfig, ConnectionName, Credential, Diagnostic, DriverConfig,
    PageSize,
};
use crate::connection::Transaction;
use crate::history::{Entry, Histories};
use crate::model::{Catalog, ConnId, DbError, Page, PagingState, Statement};
use crate::posture::Posture;
use crate::saved::{Saved, SavedQuery};
use crate::theme::ThemeChoice;

/// Driver types stop at the adapter.
#[async_trait]
pub trait Database: Send + Sync {
    /// The address arrives here: connections are chosen at runtime. The posture
    /// returned is the connection's own.
    async fn connect(
        &self,
        conn: ConnId,
        target: &ConnectionConfig,
        driver: &DriverConfig,
    ) -> Result<Posture, DbError>;
    async fn describe(&self, conn: ConnId) -> Result<Catalog, DbError>;
    async fn transaction(&self, conn: ConnId) -> Result<Transaction, DbError>;
    async fn execute(&self, conn: ConnId, stmt: &Statement) -> Result<Page, DbError>;

    /// Needs the statement as well as the cursor: a paging state alone resumes
    /// nothing.
    async fn execute_paged(
        &self,
        conn: ConnId,
        stmt: &Statement,
        page_size: PageSize,
        cursor: Option<&PagingState>,
    ) -> Result<Page, DbError>;

    /// What the statement running on `conn` waits on. Asked beside it, so
    /// the adapter needs a second session.
    async fn wait(&self, conn: ConnId) -> Result<Option<crate::plan::Wait>, DbError> {
        let _ = conn;
        Err(DbError::Invalid("no activity to watch".to_owned()))
    }
}

#[async_trait]
pub trait ConfigSource: Send + Sync {
    /// Never fails: an unreadable file yields diagnostics and contributes
    /// nothing.
    async fn load(&self) -> (Config, Vec<Diagnostic>);
}

/// Separate from [`ConfigSource`]: a fake for one need not implement the other.
#[async_trait]
pub trait ConfigSink: Send + Sync {
    async fn save_theme(&self, theme: &ThemeChoice) -> Result<(), ConfigWriteError>;
}

#[async_trait]
pub trait SecretResolver: Send + Sync {
    async fn resolve(&self, credential: &Credential) -> Result<String, ConfigError>;
}

#[async_trait]
pub trait Store: Send + Sync {
    /// Never fails, as [`ConfigSource::load`]. `config` bounds each list and
    /// places an entry from an older file, which names no engine, on its
    /// connection's.
    async fn load(&self, config: &Config) -> (Histories, Vec<Diagnostic>);

    async fn save(&self, connection: &ConnectionName, entries: &[Entry]) -> Result<(), StoreError>;

    /// Never fails, as [`Store::load`]. Unbounded: the history limit is not
    /// theirs.
    async fn load_saved(&self, config: &Config) -> (Saved, Vec<Diagnostic>);

    async fn save_queries(
        &self,
        connection: &ConnectionName,
        queries: &[SavedQuery],
    ) -> Result<(), StoreError>;

    /// Never fails, as [`Store::load`].
    async fn load_buffers(&self) -> (Buffers, Vec<Diagnostic>);

    /// An empty `text` forgets the connection's buffer.
    async fn save_buffer(&self, connection: &ConnectionName, text: &str) -> Result<(), StoreError>;
}

/// Refusing to overwrite is this port's job: a separate `exists` call would
/// race.
#[async_trait]
pub trait Writer: Send + Sync {
    async fn open(&self, path: &Path, overwrite: bool) -> Result<Box<dyn Sink>, ExportError>;
}

#[async_trait]
pub trait Sink: Send {
    async fn write(&mut self, chunk: &str) -> Result<(), ExportError>;
    async fn finish(&mut self) -> Result<(), ExportError>;
    /// Infallible to the caller: a cleanup failure is not an error the user can
    /// act on.
    async fn abort(&mut self);
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("config is invalid: {0}")]
    Invalid(String),
    #[error("could not resolve credential: {0}")]
    Unresolvable(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigWriteError {
    #[error("could not write {0}")]
    Io(String),
    /// Splicing into a document we cannot parse would overwrite what the user
    /// wrote.
    #[error("{0} could not be parsed, so it was left alone: {1}")]
    Unparsable(String, String),
    #[error("nowhere to save it: neither XDG_CONFIG_HOME nor HOME is set")]
    NoPath,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// Shared by every file the store writes; the log line names which.
    #[error("not saved: {0}")]
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExportError {
    #[error("that file already exists")]
    Exists,
    #[error("could not write the file: {0}")]
    Io(String),
    #[error("the server stopped answering: {0}")]
    Server(DbError),
    #[error(
        "the result is over the {} MB clipboard limit (export.clipboard_mb); export it to a file instead",
        .0.get()
    )]
    TooLarge(ClipboardMb),
}
