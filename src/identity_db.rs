use crate::auth::now;
use anyhow::{Context, Result, anyhow, ensure};
use postgres::{
    Config, IsolationLevel, Socket,
    config::{SslMode, SslNegotiation},
    tls::{ChannelBinding, MakeTlsConnect, TlsConnect, TlsStream},
};
use rusqlite::{Connection, TransactionBehavior};
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::OnceLock,
    task::{Context as Task, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    time::{Instant, Sleep, sleep_until, timeout_at},
};
use tokio_postgres_rustls::MakeRustlsConnect;

const DIRECTORY: &str = "PIPELARK_AUTH_DIR";
const POSTGRES_FILE: &str = "PIPELARK_AUTH_POSTGRES_FILE";
const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS sessions(
        hash TEXT PRIMARY KEY, email TEXT NOT NULL, expires BIGINT NOT NULL, created BIGINT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS tokens(
        hash TEXT PRIMARY KEY, email TEXT NOT NULL, expires BIGINT NOT NULL, kind TEXT NOT NULL,
        label TEXT NOT NULL, created BIGINT NOT NULL, family TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS token_family ON tokens(email,family);
    CREATE TABLE IF NOT EXISTS passwords(email TEXT PRIMARY KEY, hash TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS login_codes(
        email TEXT PRIMARY KEY, hash TEXT NOT NULL, expires BIGINT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS login_limits(
        bucket TEXT PRIMARY KEY, until_ts BIGINT NOT NULL, attempts BIGINT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS oauth_grants(
        hash TEXT PRIMARY KEY, stage TEXT NOT NULL, email TEXT NOT NULL, audience TEXT NOT NULL,
        expires BIGINT NOT NULL, challenge TEXT NOT NULL, state TEXT NOT NULL,
        family TEXT NOT NULL, used BIGINT NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS oauth_expiration ON oauth_grants(expires);
    CREATE INDEX IF NOT EXISTS oauth_family ON oauth_grants(family,stage,used);";

// Must exceed the server-side statement and lock timeouts set below.
const DEADLINE: Duration = Duration::from_secs(10);
const SSL_REQUEST: [u8; 8] = [0, 0, 0, 8, 4, 210, 22, 47];

type RustlsConnect = <MakeRustlsConnect as MakeTlsConnect<Socket>>::TlsConnect;
type RustlsStream = <MakeRustlsConnect as MakeTlsConnect<Socket>>::Stream;

// The driver only limits the TCP connect. A server that accepts and then stalls
// would hold a sign-in forever, so everything after it shares one deadline.
#[derive(Clone)]
struct DeadlineTls(MakeRustlsConnect);
struct DeadlineConnect(RustlsConnect);
struct DeadlineStream {
    stream: RustlsStream,
    deadline: Pin<Box<Sleep>>,
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "identity database deadline")
}

impl MakeTlsConnect<Socket> for DeadlineTls {
    type Stream = DeadlineStream;
    type TlsConnect = DeadlineConnect;
    type Error = <MakeRustlsConnect as MakeTlsConnect<Socket>>::Error;

    fn make_tls_connect(&mut self, host: &str) -> Result<DeadlineConnect, Self::Error> {
        MakeTlsConnect::<Socket>::make_tls_connect(&mut self.0, host).map(DeadlineConnect)
    }
}

impl TlsConnect<Socket> for DeadlineConnect {
    type Stream = DeadlineStream;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = io::Result<DeadlineStream>> + Send>>;

    fn connect(self, mut socket: Socket) -> Self::Future {
        Box::pin(async move {
            let deadline = Instant::now() + DEADLINE;
            let handshake = async {
                // Standard TLS negotiation, done here so the deadline covers it.
                socket.write_all(&SSL_REQUEST).await?;
                if socket.read_u8().await? != b'S' {
                    return Err(io::Error::other("server does not support TLS"));
                }
                self.0.connect(socket).await
            };
            let stream = timeout_at(deadline, handshake)
                .await
                .map_err(|_| timed_out())??;
            Ok(DeadlineStream {
                stream,
                deadline: Box::pin(sleep_until(deadline)),
            })
        })
    }
}

impl DeadlineStream {
    fn poll_live<T>(
        &mut self,
        cx: &mut Task<'_>,
        poll: impl FnOnce(Pin<&mut RustlsStream>, &mut Task<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if self.deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(timed_out()));
        }
        poll(Pin::new(&mut self.stream), cx)
    }
}

impl AsyncRead for DeadlineStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Task<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.poll_live(cx, |stream, cx| stream.poll_read(cx, buf))
    }
}

impl AsyncWrite for DeadlineStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Task<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_live(cx, |stream, cx| stream.poll_write(cx, buf))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Task<'_>) -> Poll<io::Result<()>> {
        self.poll_live(cx, |stream, cx| stream.poll_flush(cx))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Task<'_>) -> Poll<io::Result<()>> {
        self.poll_live(cx, |stream, cx| stream.poll_shutdown(cx))
    }
}

impl TlsStream for DeadlineStream {
    fn channel_binding(&self) -> ChannelBinding {
        self.stream.channel_binding()
    }
}

enum Backend {
    Sqlite(PathBuf),
    Postgres(Box<Config>, DeadlineTls),
}

static BACKEND: OnceLock<Backend> = OnceLock::new();

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Postgres {
    host: String,
    port: Option<u16>,
    database: String,
    user: String,
    password: String,
    ca_file: Option<PathBuf>,
}

pub fn enabled() -> bool {
    env::var_os(DIRECTORY).is_some() || env::var_os(POSTGRES_FILE).is_some()
}

fn postgres(path: &Path, root: &Path) -> Result<Backend> {
    let settings: Postgres = serde_json::from_slice(&fs::read(path)?)
        .map_err(|_| anyhow!("Invalid JSON configuration in {POSTGRES_FILE}"))?;
    ensure!(
        !settings.host.trim().is_empty()
            && !settings.host.starts_with('/')
            && settings.port != Some(0)
            && !settings.user.trim().is_empty()
            && !settings.database.trim().is_empty()
            && !settings.password.is_empty(),
        "Expected PostgreSQL TCP host, database, user and password"
    );
    let roots = if let Some(ca) = settings.ca_file {
        ensure!(
            ca.is_absolute() && ca.is_file() && !ca.canonicalize()?.starts_with(root),
            "Keep the PostgreSQL CA file outside the project"
        );
        let mut roots = RootCertStore::empty();
        for cert in CertificateDer::pem_file_iter(ca)? {
            roots.add(cert?)?;
        }
        ensure!(!roots.is_empty(), "Empty PostgreSQL CA file");
        roots
    } else {
        RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned())
    };
    let tls =
        ClientConfig::builder_with_provider(rustls::crypto::aws_lc_rs::default_provider().into())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
    let mut config = Config::new();
    config
        .host(&settings.host)
        .port(settings.port.unwrap_or(5432))
        .dbname(&settings.database)
        .user(&settings.user)
        .password(settings.password)
        .ssl_mode(SslMode::Require)
        // Skips the driver's unbounded negotiation. DeadlineConnect performs it.
        .ssl_negotiation(SslNegotiation::Direct)
        .connect_timeout(Duration::from_secs(5))
        .options("-c search_path=pipelark_identity -c statement_timeout=5000 -c lock_timeout=3000 -c idle_in_transaction_session_timeout=10000");
    Ok(Backend::Postgres(
        Box::new(config),
        DeadlineTls(MakeRustlsConnect::new(tls)),
    ))
}

pub fn init(root: &Path) -> Result<()> {
    let (path, pg) = match (env::var_os(DIRECTORY), env::var_os(POSTGRES_FILE)) {
        (Some(path), None) => (PathBuf::from(path), false),
        (None, Some(path)) => (PathBuf::from(path), true),
        _ => anyhow::bail!("Choose exactly one of {DIRECTORY} and {POSTGRES_FILE}"),
    };
    let root = root.canonicalize()?;
    ensure!(
        path.is_absolute() && !path.canonicalize()?.starts_with(&root),
        "Use an absolute identity storage path outside the project"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            path.metadata()?.permissions().mode() & 0o077 == 0,
            "Require a private auth directory (0700) or PostgreSQL file (0600)"
        );
    }
    let backend = if pg {
        ensure!(path.is_file(), "Expected a PostgreSQL configuration file");
        postgres(&path, &root)?
    } else {
        let file = path.join("auth.sqlite3");
        ensure!(
            path.is_dir() && !file.is_symlink(),
            "Invalid authentication directory"
        );
        Backend::Sqlite(file)
    };
    backend.transaction(TransactionBehavior::Immediate, |tx| {
        tx.lock("pipelark_identity_schema")?;
        match tx {
            Transaction::Sqlite(c) => c.execute_batch(SCHEMA)?,
            Transaction::Postgres(c) => {
                c.batch_execute("CREATE SCHEMA IF NOT EXISTS pipelark_identity;")?;
                c.batch_execute(SCHEMA)?;
            }
        }
        Ok(())
    })?;
    BACKEND
        .set(backend)
        .map_err(|_| anyhow!("Identity storage is already initialized"))
}

pub enum Transaction<'a> {
    Sqlite(rusqlite::Transaction<'a>),
    Postgres(postgres::Transaction<'a>),
}

impl Backend {
    fn transaction<T>(
        &self,
        behavior: TransactionBehavior,
        f: impl FnOnce(&mut Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        // The synchronous PostgreSQL driver runs its own runtime, including on drop.
        tokio::task::block_in_place(|| {
            let mut sqlite;
            let mut postgres;
            let mut tx = match self {
                Self::Sqlite(path) => {
                    sqlite = Connection::open(path)?;
                    sqlite.busy_timeout(Duration::from_millis(800))?;
                    sqlite.execute_batch("PRAGMA foreign_keys=ON; PRAGMA synchronous=FULL;")?;
                    Transaction::Sqlite(sqlite.transaction_with_behavior(behavior)?)
                }
                Self::Postgres(config, tls) => {
                    postgres = config
                        .connect(tls.clone())
                        .context("Cannot connect to the identity database")?;
                    Transaction::Postgres(
                        postgres
                            .build_transaction()
                            .isolation_level(IsolationLevel::ReadCommitted)
                            .start()?,
                    )
                }
            };
            let result = f(&mut tx)?;
            match tx {
                Transaction::Sqlite(c) => c.commit()?,
                Transaction::Postgres(c) => c.commit()?,
            }
            Ok(result)
        })
    }
}

fn backend() -> Result<&'static Backend> {
    BACKEND.get().context("Identity storage is not initialized")
}

pub fn read<T>(f: impl FnOnce(&mut Transaction<'_>) -> Result<T>) -> Result<T> {
    backend()?.transaction(TransactionBehavior::Deferred, f)
}

pub fn write<T>(f: impl FnOnce(&mut Transaction<'_>) -> Result<T>) -> Result<T> {
    backend()?.transaction(TransactionBehavior::Immediate, f)
}

pub trait Param: rusqlite::ToSql + postgres::types::ToSql + Sync {}
impl<T: rusqlite::ToSql + postgres::types::ToSql + Sync> Param for T {}

// SQLite treats PostgreSQL's $1, $2, ... as names, even when repeated or reordered.
fn sqlite_statement<'a>(
    c: &'a Connection,
    sql: &str,
    params: &[&dyn Param],
) -> Result<rusqlite::Statement<'a>> {
    let mut stmt = c.prepare(sql)?;
    ensure!(
        stmt.parameter_count() == params.len(),
        "Wrong identity parameter count"
    );
    for (index, value) in params.iter().enumerate() {
        let name = format!("${}", index + 1);
        stmt.raw_bind_parameter(name.as_str(), *value as &dyn rusqlite::ToSql)?;
    }
    Ok(stmt)
}

fn pg_params<'a>(params: &[&'a dyn Param]) -> Vec<&'a (dyn postgres::types::ToSql + Sync)> {
    params
        .iter()
        .map(|p| *p as &(dyn postgres::types::ToSql + Sync))
        .collect()
}

pub enum Row<'a> {
    Sqlite(&'a rusqlite::Row<'a>),
    Postgres(&'a postgres::Row),
}

impl Row<'_> {
    pub fn get<T: rusqlite::types::FromSql + postgres::types::FromSqlOwned>(
        &self,
        index: usize,
    ) -> Result<T> {
        Ok(match self {
            Self::Sqlite(row) => row.get(index)?,
            Self::Postgres(row) => row.try_get(index)?,
        })
    }
}

impl Transaction<'_> {
    // BEGIN IMMEDIATE already excludes competing SQLite writers. PostgreSQL
    // takes the same user or grant-family lock before reading mutable state.
    pub fn lock(&mut self, key: &str) -> Result<()> {
        if let Self::Postgres(c) = self {
            c.query_one(
                "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
                &[&key],
            )?;
        }
        Ok(())
    }

    pub fn execute(&mut self, sql: &str, params: &[&dyn Param]) -> Result<u64> {
        Ok(match self {
            Self::Sqlite(c) => sqlite_statement(c, sql, params)?.raw_execute()? as u64,
            Self::Postgres(c) => c.execute(sql, &pg_params(params))?,
        })
    }

    fn query<T>(
        &mut self,
        sql: &str,
        params: &[&dyn Param],
        map: impl Fn(Row<'_>) -> Result<T>,
    ) -> Result<Vec<T>> {
        match self {
            Self::Sqlite(c) => {
                let mut statement = sqlite_statement(c, sql, params)?;
                let mut rows = statement.raw_query();
                let mut result = Vec::new();
                while let Some(row) = rows.next()? {
                    result.push(map(Row::Sqlite(row))?);
                }
                Ok(result)
            }
            Self::Postgres(c) => c
                .query(sql, &pg_params(params))?
                .iter()
                .map(|r| map(Row::Postgres(r)))
                .collect(),
        }
    }

    pub fn optional<T>(
        &mut self,
        sql: &str,
        params: &[&dyn Param],
        map: impl Fn(Row<'_>) -> Result<T>,
    ) -> Result<Option<T>> {
        let mut rows = self.query(sql, params, map)?;
        ensure!(rows.len() <= 1, "Expected one identity record");
        Ok(rows.pop())
    }
}

pub fn session(hash: &str) -> Result<Option<String>> {
    read(|tx| {
        tx.optional(
            "SELECT email FROM sessions WHERE hash=$1 AND expires>$2",
            &[&hash, &now()],
            |r| r.get(0),
        )
    })
}

pub fn token(hash: &str) -> Result<Option<(String, String)>> {
    read(|tx| {
        tx.optional(
            "SELECT email,family FROM tokens WHERE hash=$1 AND expires>$2",
            &[&hash, &now()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
    })
}

pub fn issue(hash: &str, email: &str, expires: i64, label: &str, family: &str) -> Result<bool> {
    write(|tx| {
        tx.lock(email)?;
        Ok(tx.execute(
            "INSERT INTO tokens(hash,email,expires,kind,label,created,family)
             SELECT $1,$2,CAST($3 AS BIGINT),'key',$4,$5,$6 WHERE
             (SELECT count(*) FROM tokens WHERE email=$2 AND kind='key' AND expires>$5)<20",
            &[&hash, &email, &expires, &label, &now(), &family],
        )? == 1)
    })
}

pub fn keys(email: &str) -> Result<Vec<Value>> {
    read(|tx| {
        tx.query(
            "SELECT family,kind,label,deadline FROM (
             SELECT family,kind,label,created,
             coalesce((SELECT max(g.expires) FROM oauth_grants g WHERE g.family=tokens.family
                       AND g.stage='refresh' AND g.used=0),expires) AS deadline
             FROM tokens WHERE email=$1
         ) AS active_keys WHERE deadline>$2 ORDER BY created DESC",
            &[&email, &now()],
            |r| {
                Ok(json!({"id":r.get::<String>(0)?, "kind":r.get::<String>(1)?,
                      "label":r.get::<String>(2)?, "expires":r.get::<i64>(3)?}))
            },
        )
    })
}

pub fn revoke(email: &str, family: &str) -> Result<()> {
    write(|tx| {
        tx.lock(family)?;
        tx.execute(
            "DELETE FROM tokens WHERE email=$1 AND family=$2",
            &[&email, &family],
        )?;
        Ok(())
    })
}
