use std::{
    io::{IsTerminal, Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    process::ExitCode,
    time::Duration,
};

use chapiton::{accounts, app::App, config::Config, db::Db, http};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

type Outcome = Result<(), Box<dyn std::error::Error>>;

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
        Some(_) => Err("usage: chapiton [healthcheck | reset-password NAME | --version]".into()),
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
    std::fs::create_dir_all(&config.data_dir)?;

    // Two threads are enough to move bytes around; the work that blocks
    // (database, files) runs on the second pool, which shrinks when idle.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(16)
        .enable_all()
        .build()?;
    let writer = runtime.block_on(run(config))?;
    // Drops the last database handles, then lets the queued writes finish.
    runtime.shutdown_timeout(Duration::from_secs(5));
    writer.join().map_err(|_| "the database thread panicked")?;
    Ok(())
}

async fn run(config: Config) -> Result<std::thread::JoinHandle<()>, Box<dyn std::error::Error>> {
    let (db, writer) = Db::open(&config.data_dir.join("chapiton.db"))?;
    let app = App::new(db, &config.data_dir);
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    tracing::info!(address = %listener.local_addr()?, "listening");
    if let Some(code) = accounts::prepare_setup(&app).await? {
        tracing::info!("no account yet: open the page and enter this code: {code}");
    }

    let (stopping, stopped) = tokio::sync::oneshot::channel();
    let mut terminate = signal(SignalKind::terminate())?;
    let server =
        axum::serve(listener, http::router(app, config.hosts)).with_graceful_shutdown(async move {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            tracing::info!("stopping");
            let _ = stopping.send(());
        });
    // A client that keeps its connection open must not hold the shutdown.
    let deadline = async {
        if stopped.await.is_ok() {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    };
    tokio::select! {
        result = server => result?,
        () = deadline => tracing::warn!("closing the connections that are still open"),
    }
    Ok(writer)
}

/// For an administrator who lost their password. The server may be running.
fn reset_password(name: Option<String>) -> Outcome {
    let name = name.ok_or("usage: chapiton reset-password NAME")?;
    let path = Config::from_env()?.data_dir.join("chapiton.db");
    if !path.exists() {
        return Err(format!("there is no database at {}", path.display()).into());
    }
    let mut connection = Db::connect(&path)?;
    let password = accounts::reset_password(&mut connection, &name)
        .map_err(|error| format!("{name}: {error}"))?;
    println!("New password of {name}: {password}");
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
