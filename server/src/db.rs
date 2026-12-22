//! SQLite access: a few read-only connections, and one thread that writes.
//!
//! SQLite allows one writer at a time. Sending every write to a single thread
//! turns "database is locked" errors into a queue.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    thread::JoinHandle,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, Transaction};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

use crate::{Error, Result};

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_item_by_added.sql"),
    include_str!("../migrations/0003_accounts.sql"),
    include_str!("../migrations/0004_books.sql"),
    include_str!("../migrations/0005_listening.sql"),
    include_str!("../migrations/0006_jobs.sql"),
];

/// Each connection keeps its own page cache: more readers cost more memory.
const READERS: usize = 4;
const CACHE_KIB: i64 = 2048;
const WRITE_QUEUE: usize = 256;

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

#[derive(Clone)]
pub struct Db {
    readers: Arc<Readers>,
    writer: mpsc::Sender<Job>,
}

struct Readers {
    idle: Mutex<Vec<Connection>>,
    permits: Arc<Semaphore>,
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
    /// once every clone of the returned `Db` is dropped.
    pub fn open(path: &Path) -> Result<(Self, JoinHandle<()>)> {
        let connection = Self::connect(path)?;

        let mut idle = Vec::with_capacity(READERS);
        for _ in 0..READERS {
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let reader = Connection::open_with_flags(path, flags)?;
            configure(&reader)?;
            idle.push(reader);
        }

        let (writer, jobs) = mpsc::channel(WRITE_QUEUE);
        let thread = std::thread::Builder::new()
            .name("db-writer".to_owned())
            .spawn(move || run_writer(connection, jobs))?;
        let readers = Arc::new(Readers {
            idle: Mutex::new(idle),
            permits: Arc::new(Semaphore::new(READERS)),
        });
        Ok((Self { readers, writer }, thread))
    }

    /// One connection that writes, for a command that runs beside the server.
    pub fn connect(path: &Path) -> Result<Connection> {
        let mut connection = Connection::open(path)?;
        configure(&connection)?;
        connection.pragma_update(None, "journal_mode", "wal")?;
        connection.pragma_update(None, "synchronous", "normal")?;
        migrate(&mut connection)?;
        Ok(connection)
    }

    pub async fn read<T, F>(&self, work: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Result<T> + Send + 'static,
    {
        let permit = Arc::clone(&self.readers.permits).acquire_owned().await;
        let permit = permit.map_err(|_| Error::Interrupted)?;
        let connection = {
            let mut idle = self.readers.idle.lock().unwrap_or_else(PoisonError::into_inner);
            idle.pop()
        };
        let lease = Lease { connection, readers: Arc::clone(&self.readers), _permit: permit };
        // The lease moves into the closure: if the client leaves, the reader
        // still returns to the pool when the query ends.
        tokio::task::spawn_blocking(move || {
            work(lease.connection.as_ref().ok_or(Error::Interrupted)?)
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
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |connection| {
            let _ = reply.send(in_transaction(connection, work));
        });
        self.writer.send(job).await.map_err(|_| Error::Interrupted)?;
        answer.await.map_err(|_| Error::Interrupted)?
    }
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
    let transaction = connection.transaction()?;
    let value = work(&transaction)?;
    transaction.commit()?;
    Ok(value)
}

fn run_writer(mut connection: Connection, mut jobs: mpsc::Receiver<Job>) {
    while let Some(job) = jobs.blocking_recv() {
        // A panic rolls its transaction back and must not stop the later writes.
        if catch_unwind(AssertUnwindSafe(|| job(&mut connection))).is_err() {
            tracing::error!("a write panicked and was rolled back");
        }
    }
}

fn migrate(connection: &mut Connection) -> Result<()> {
    let found: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let known = MIGRATIONS.len() as u32;
    if found > known {
        return Err(Error::NewerDatabase { found, known });
    }
    for (version, sql) in (1..=known).zip(MIGRATIONS).skip(found as usize) {
        in_transaction(connection, |transaction| {
            transaction.execute_batch(sql)?;
            transaction.pragma_update(None, "user_version", version)?;
            Ok(())
        })?;
    }
    Ok(())
}
