use std::{
    ffi::OsString,
    fs::{self, File, TryLockError},
    io::{self, IsTerminal, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    path::Path,
    process::ExitCode,
    time::Duration,
};

use chapiton::{
    access::refused,
    accounts,
    app::App,
    backup,
    config::Config,
    db::{self, Db},
    http, jobs, scan,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    time::timeout,
};
use tracing_subscriber::EnvFilter;

type Outcome = Result<(), Box<dyn std::error::Error>>;

const DATABASE: &str = "chapiton.db";
/// Docker kills a container 10 seconds after it asked it to stop. All that the
/// server waits for, one after the other, stays below.
const CONNECTIONS_AND_JOBS: Duration = Duration::from_secs(5);
const LAST_WRITES: Duration = Duration::from_secs(3);
const THREADS: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    limit_allocator();
    let outcome = match std::env::args().nth(1).as_deref() {
        None => serve(),
        Some("healthcheck") => healthcheck(),
        Some("--version") => {
            println!("chapiton {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("reset-password") => reset_password(std::env::args().nth(2)),
        Some("restore") => restore(std::env::args_os().nth(2)),
        Some(_) => Err("usage: chapiton [healthcheck | reset-password NAME | restore FILE | \
                        --version]"
            .into()),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("chapiton: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> Outcome {
    let filter = EnvFilter::try_from_env("CHAPITON_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::stdout().is_terminal())
        .init();
    let config = Config::from_env()?;
    let _lock = lock(&config.data_dir)?;

    // Two threads are enough to move bytes around; the work that blocks
    // (database, files) runs on the second pool, which shrinks when idle.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(16)
        .enable_all()
        .build()?;
    let outcome = runtime.block_on(run(config));
    // Work that blocks a thread cannot be stopped, only left there: it writes
    // its files under another name until they are whole.
    runtime.shutdown_timeout(THREADS);
    outcome
}

/// Two servers in one folder would do every job twice. The system takes the lock
/// back when the process ends, however it ends.
fn lock(data_dir: &Path) -> Result<File, Box<dyn std::error::Error>> {
    let why = |path: &Path, error: &io::Error| refused(path, Some(data_dir), error);
    fs::create_dir_all(data_dir).map_err(|error| why(data_dir, &error))?;
    let path = data_dir.join("chapiton.lock");
    let file = File::options().write(true).create(true).truncate(false).open(&path);
    let file = file.map_err(|error| why(&path, &error))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return Err(format!("a server uses {}: stop it first", data_dir.display()).into());
        }
        Err(TryLockError::Error(error)) => {
            tracing::warn!(%error, "this disk has no locks: never start two servers on it");
        }
    }
    // Another user may have written them, for example root. SQLite would only say that it cannot
    // open the database. Nothing else has them open: that would lose its locks.
    for path in db::with_logs(&data_dir.join(DATABASE)) {
        match File::options().write(true).open(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(why(&path, &error).into());
            }
            _ => {}
        }
    }
    Ok(file)
}

async fn run(config: Config) -> Outcome {
    // First, so that a stop is not lost while the database is upgraded.
    let mut terminate = signal(SignalKind::terminate())?;
    let (db, _) = Db::open(&config.data_dir.join(DATABASE))?;
    let app = App::new(db, &config.data_dir);
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    tracing::info!(address = %listener.local_addr()?, "listening");
    if let Some(code) = accounts::prepare_setup(&app).await? {
        tracing::info!("no account yet: open the page and enter this code: {code}");
    }
    backup::clean(&app).await;
    scan::start(&app, config.books).await;
    jobs::start(&app);

    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, http::router(app.clone(), config.hosts))
        .with_graceful_shutdown(async { _ = stopped.await });
    let server = tokio::spawn(server.into_future());
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    tracing::info!("stopping");
    let _ = stop.send(());

    // A client that keeps its connection open, or a job that does not stop,
    // must not hold the server.
    let limit = CONNECTIONS_AND_JOBS;
    let (jobs, server) = tokio::join!(timeout(limit, app.jobs.halt()), timeout(limit, server));
    if server.is_err() {
        tracing::warn!("closing the connections that are still open");
    }
    if !jobs.as_ref().is_ok_and(|halt| halt.ended) {
        tracing::warn!("leaving a job that does not stop: it goes back to the queue");
    }
    if timeout(LAST_WRITES, app.db.close()).await.is_err() {
        // Not an error: each write is done whole or not at all.
        tracing::warn!("leaving a write that takes long: it may be done or not");
    }
    // Never given back: the runner would look for work in a closed database.
    std::mem::forget(jobs);
    Ok(())
}

/// For an administrator who lost their password. The server may be running.
fn reset_password(name: Option<String>) -> Outcome {
    let name = name.ok_or("usage: chapiton reset-password NAME")?;
    let path = Config::from_env()?.data_dir.join(DATABASE);
    if !path.exists() {
        return Err(format!("there is no database at {}", path.display()).into());
    }
    let mut connection = Db::connect(&path)?;
    let accounts::Reset { password, passkeys } = accounts::reset_password(&mut connection, &name)
        .map_err(|error| format!("{name}: {error}"))?;
    println!("New password of {name}: {password}");
    if passkeys > 0 {
        println!("Passkeys removed: {passkeys}. Make new ones after signing in.");
    }
    Ok(())
}

/// For a server that lost its database, or that cannot start with it.
fn restore(file: Option<OsString>) -> Outcome {
    let file = file.ok_or("usage: chapiton restore FILE")?;
    tracing_subscriber::fmt().with_writer(std::io::stderr).with_ansi(false).init();
    let data_dir = Config::from_env()?.data_dir;
    let _lock = lock(&data_dir)?;
    let places = backup::restore_file(&data_dir.join(DATABASE), Path::new(&file))
        .map_err(|error| format!("{}: {error}", file.display()))?;
    println!("Restored. Every device has to sign in again.");
    for place in places {
        println!("What was there before is in {}", place.display());
    }
    Ok(())
}

/// Asks the running server, for container images that have no HTTP client.
fn healthcheck() -> Outcome {
    let mut address: SocketAddr = Config::from_env()?.listen;
    if address.ip().is_unspecified() {
        address.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    let timeout = Duration::from_secs(3);
    let mut stream = TcpStream::connect_timeout(&address, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream
        .write_all(b"GET /healthcheck HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    if answer.starts_with("HTTP/1.1 200 ") {
        Ok(())
    } else {
        Err("the server is not healthy".into())
    }
}

/// By default glibc keeps up to eight heaps per core and rarely gives memory
/// back. Two heaps, and large blocks returned as soon as they are freed.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[allow(unsafe_code)]
fn limit_allocator() {
    // SAFETY: called first in main, before any other thread exists.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 128 * 1024);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn limit_allocator() {}
