//! SQLite access: a few read-only connections, and one thread that writes.
//!
//! SQLite allows one writer at a time. Sending every write to a single thread
//! turns "database is locked" errors into a queue.

use std::{
    ffi::OsString,
    fs::{self, File, Permissions},
    io::ErrorKind,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    thread::{JoinHandle, sleep},
    time::{Duration, Instant},
};

use rusqlite::{
    Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior,
    backup::{Backup, StepResult},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

use crate::{Error, Result};

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_item_by_added.sql"),
    include_str!("../migrations/0003_accounts.sql"),
    include_str!("../migrations/0004_books.sql"),
    include_str!("../migrations/0005_listening.sql"),
    include_str!("../migrations/0006_jobs.sql"),
    include_str!("../migrations/0007_requests.sql"),
];
/// Of the tables, as this version of the server expects them.
pub const VERSION: u32 = MIGRATIONS.len() as u32;

/// Each connection keeps its own page cache: more readers cost more memory.
const READERS: usize = 4;
/// The system keeps the file in memory too, and gives a page back in a moment.
/// With 2048 a list or a search took up to 0.2 ms less, and the readers held 7 MiB
/// more.
pub const CACHE_KIB: i64 = 256;
/// How long a read waits for a reader of the others when the system has no file
/// left to open a new one. Most of them take a few milliseconds.
const NO_FILE_LEFT: Duration = Duration::from_millis(500);
const WRITE_QUEUE: usize = 256;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

#[derive(Clone)]
pub struct Db {
    readers: Arc<Readers>,
    /// `None` ends the thread.
    writer: mpsc::Sender<Option<Job>>,
    path: Arc<Path>,
}

struct Readers {
    /// A reader is opened when all the others work: a quiet server has only one.
    idle: Mutex<Vec<Connection>>,
    permits: Arc<Semaphore>,
}

impl Readers {
    /// One that waits, or a new one. Whoever calls has a permit, so there are
    /// never more than `READERS`.
    fn take(&self, path: &Path) -> Result<Connection> {
        let start = Instant::now();
        loop {
            let waiting = self.idle.lock().unwrap_or_else(PoisonError::into_inner).pop();
            match waiting.map_or_else(|| open_reader(path), Ok) {
                Err(Error::Database(error))
                    if error.sqlite_error_code() == Some(ErrorCode::CannotOpen)
                        && start.elapsed() < NO_FILE_LEFT =>
                {
                    sleep(Duration::from_millis(1));
                }
                reader => return reader,
            }
        }
    }
}

/// A borrowed reader. It goes back to the pool when dropped, even by a panic.
struct Lease {
    connection: Option<Connection>,
    readers: Arc<Readers>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            let mut idle = self.readers.idle.lock().unwrap_or_else(PoisonError::into_inner);
            idle.push(connection);
        }
    }
}

impl Db {
    /// Opens the database, creating or upgrading it if needed. The thread ends
    /// after `close`, or once every clone of the returned `Db` is dropped.
    pub fn open(path: &Path) -> Result<(Self, JoinHandle<()>)> {
        let connection = Self::connect(path)?;
        let (writer, jobs) = mpsc::channel(WRITE_QUEUE);
        let thread = std::thread::Builder::new()
            .name("db-writer".to_owned())
            .spawn(move || run_writer(connection, jobs))?;
        let readers = Arc::new(Readers {
            idle: Mutex::default(),
            permits: Arc::new(Semaphore::new(READERS)),
        });
        Ok((Self { readers, writer, path: path.into() }, thread))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Finishes the writes that wait, then closes. Later ones are refused.
    ///
    /// It does not wait for the other clones to be dropped: work that blocks a
    /// thread may hold one for ever.
    pub async fn close(&self) {
        // An error means that it is already closed.
        let _ = self.writer.send(None).await;
        self.writer.closed().await;
    }

    /// One connection that writes, for a command that runs beside the server.
    pub fn connect(path: &Path) -> Result<Connection> {
        protect(path)?;
        let mut connection = Connection::open(path)?;
        configure(&connection)?;
        connection.pragma_update(None, "journal_mode", "wal")?;
        connection.pragma_update(None, "synchronous", "normal")?;
        migrate(&mut connection, VERSION)?;
        Ok(connection)
    }

    /// Puts the content of another database in place of this one. See
    /// `replace_content`.
    pub async fn replace(&self, source: PathBuf) -> Result<()> {
        self.on_writer(move |connection| replace_content(connection, &source)).await
    }

    pub async fn read<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let permit = Arc::clone(&self.readers.permits).acquire_owned().await;
        let permit = permit.map_err(|_| Error::Interrupted)?;
        let readers = Arc::clone(&self.readers);
        let mut lease = Lease { connection: None, readers, _permit: permit };
        let path = Arc::clone(&self.path);
        // The lease moves into the closure: if the client leaves, the reader
        // still returns to the pool when the query ends.
        tokio::task::spawn_blocking(move || {
            let connection = lease.readers.take(&path)?;
            work(lease.connection.insert(connection))
        })
        .await
        .map_err(|_| Error::Interrupted)?
    }

    /// Runs `work` in one transaction, committed only if it returns `Ok`.
    pub async fn write<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Transaction) -> Result<T> + Send + 'static,
    {
        self.on_writer(move |connection| in_transaction(connection, work)).await
    }

    async fn on_writer<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |connection| {
            let _ = reply.send(work(connection));
        });
        self.writer.send(Some(job)).await.map_err(|_| Error::Interrupted)?;
        answer.await.map_err(|_| Error::Interrupted)?
    }
}

/// A database and the files that SQLite may leave beside it.
pub fn with_logs(path: &Path) -> [PathBuf; 4] {
    ["", "-wal", "-shm", "-journal"].map(|end| {
        let mut path = OsString::from(path);
        path.push(end);
        path.into()
    })
}

/// Creates the file if it is not there. It holds password hashes: only its owner
/// can read it. SQLite gives the same permissions to the files that it adds.
pub fn protect(path: &Path) -> Result<()> {
    // Never opens one that exists: closing it would end the locks that SQLite
    // may have on it in this process.
    match File::options().write(true).create_new(true).mode(0o600).open(path) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error.into()),
        _ => {}
    }
    for file in with_logs(path) {
        match fs::set_permissions(file, Permissions::from_mode(0o600)) {
            Err(error) if error.kind() != ErrorKind::NotFound => {
                // Some shares do not know permissions.
                tracing::warn!(%error, "other users of this machine may read the database");
            }
            _ => {}
        }
    }
    Ok(())
}

/// Replaces everything in one transaction: all or nothing, but an error does not
/// tell which. See `backup::copy::half_done`. `source` has the same version. Those
/// who read see the old content until the end, then the new one: SQLite prepares
/// their statements again by itself.
pub fn replace_content(connection: &mut Connection, source: &Path) -> Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let source = Connection::open_with_flags(source, flags)?;
    source.pragma_update(None, "cache_size", -CACHE_KIB)?;
    let step = Backup::new(&source, connection)?.step(-1);
    if step.as_ref().is_ok_and(|step| *step != StepResult::Done) {
        return Err(Error::Conflict("another program uses the database"));
    }
    // The log now holds a whole copy of the database, or a part of it if the disk
    // is full: give the place back. If this fails, a later one does it.
    let _ = connection.query_row("pragma wal_checkpoint(truncate)", [], |_| Ok(()));
    step?;
    Ok(())
}

fn open_reader(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    configure(&connection)?;
    Ok(connection)
}

fn configure(connection: &Connection) -> Result<()> {
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.pragma_update(None, "foreign_keys", true)?;
    connection.pragma_update(None, "cache_size", -CACHE_KIB)?;
    Ok(())
}

fn in_transaction<T>(
    connection: &mut Connection,
    work: impl FnOnce(&Transaction) -> Result<T>,
) -> Result<T> {
    // Takes its turn at once. One that reads first and only then asks to write
    // fails, instead of waiting, if anything else holds the file at that moment.
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let value = work(&transaction)?;
    transaction.commit()?;
    Ok(value)
}

fn run_writer(mut connection: Connection, mut jobs: mpsc::Receiver<Option<Job>>) {
    while let Some(Some(job)) = jobs.blocking_recv() {
        // A panic rolls its transaction back and must not stop the later writes.
        if catch_unwind(AssertUnwindSafe(|| job(&mut connection))).is_err() {
            tracing::error!("a write panicked and was rolled back");
        }
    }
    // SQLite empties the log into the file when the last connection closes, but
    // a reader may still be open. It must not make this one wait.
    let _ = connection.busy_timeout(Duration::ZERO);
    let _ = connection.query_row("pragma wal_checkpoint(truncate)", [], |_| Ok(()));
    // Before `jobs`, whose end tells that the database is closed.
    drop(connection);
}

/// Brings the tables to this version, which is `VERSION` except to compare.
pub fn migrate(connection: &mut Connection, to: u32) -> Result<()> {
    let found: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if found > to {
        return Err(Error::NewerDatabase { found, known: to });
    }
    for (version, sql) in (1..=to).zip(MIGRATIONS).skip(found as usize) {
        in_transaction(connection, |transaction| {
            transaction.execute_batch(sql)?;
            transaction.pragma_update(None, "user_version", version)?;
            Ok(())
        })?;
    }
    Ok(())
}
