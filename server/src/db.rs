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
    include_str!("../migrations/0008_stuck_downloads.sql"),
    include_str!("../migrations/0009_trackers.sql"),
    include_str!("../migrations/0010_passkeys.sql"),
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

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::services::torrent::hex;

    /// One line for each migration, in their order.
    const HASHES: &[&str] = &[
        "fcaf944354a38bf72e3107dd593dd941a27b4906f1b9b7632634f5e3198105fd",
        "65f6cbc8f3b1595e9c08560f009404629307b9db35c5cb2411c34b17c58f85e6",
        "59bb7592af32a9f4bb9374f176d8cf61a1830b3d68c3c87580c8b5e451aff0b3",
        "a5fa9e53bb76992af391938c3f6a0aeccd7c649786018cb42a1aec743f308d09",
        "ca764e6ceaa11be81dfe177f9726bd581964cc5b6dd4e7ac93117c55687163f0",
        "e9218f727f2cfa99cc3ed5a82d203a6d1ea8d7271e93dd6e5c261748f193cc7c",
        "046b7fb1ae6726aac134d2cd0258e23a2bf36c7ca093a251a98253b548f901de",
        "6fa447f32ed8471d69d70ea9839daa8db01be77de18a8b47af2a453106d53257",
        "da6be113596e6c5359b2d28d64000d0388339bddb477a201ae8629975f45883d",
        "b65a02195a4cae1c1c1e7400eaadf78dcaf2cf6a8c2d8aedb51d920fc8c491db",
    ];

    /// Somebody has a database made with it, and it never runs there again.
    #[test]
    fn a_published_migration_never_changes() {
        let hashes: Vec<_> = MIGRATIONS.iter().map(|sql| hex(&Sha256::digest(sql))).collect();
        assert_eq!(
            hashes, HASHES,
            "never change a migration that was published: add a new one, with its line here"
        );
    }

    /// A private torrent that a search found before is still one of its site.
    #[test]
    fn the_releases_of_before_have_their_site() -> Result<()> {
        let mut connection = Connection::open_in_memory()?;
        migrate(&mut connection, 8)?;
        connection.pragma_update(None, "foreign_keys", false)?;
        let found =
            "insert into found_release (request_id, release_key, rank, title, size, indexer,
                 indexer_id, private, link, verdict, reasons)
             values (3, 'a', 0, '', 0, 'Harbour', 2, 1, '', 'good', '')";
        connection.execute(found, [])?;
        migrate(&mut connection, 9)?;
        let site: (String, i64, String, bool) =
            connection.query_row("select * from torrent_site", [], |row| row.try_into())?;
        assert_eq!(site, ("a".to_owned(), 2, "Harbour".to_owned(), true));
        Ok(())
    }
}
