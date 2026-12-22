//! Starts the real server on a library of 10,000 books, walks through all of
//! it from several clients at once, and fails if it used too much memory.
//!
//! Only memory is a limit. The times are printed to be compared by hand: on a
//! shared machine they vary too much to accept or refuse a change.

use std::{
    error::Error,
    net::TcpListener,
    process::{Child, Command},
    time::{Duration, Instant},
};

use chapiton::{
    accounts::{self, Role},
    db::Db,
};
use rusqlite::params;
use serde_json::Value;

const BOOKS: i64 = 10_000;
const CLIENTS: usize = 16;
const IDLE_MIB: f64 = 8.0;
const PEAK_MIB: f64 = 16.0;

type Outcome<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// Stops the server whatever happens.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn main() -> Outcome<()> {
    let binary = std::env::args().nth(1).unwrap_or_else(|| "target/release/chapiton".to_owned());
    let data = tempfile::tempdir()?;
    let token = seed(data.path())?;

    let address = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let child = Command::new(&binary)
        .env("CHAPITON_LISTEN", address.to_string())
        .env("CHAPITON_DATA", data.path())
        .env("CHAPITON_LOG", "warn")
        .spawn()
        .map_err(|error| format!("{binary}: {error}"))?;
    let server = Server(child);
    let base = format!("http://{address}");
    wait_until_ready(&base)?;
    std::thread::sleep(Duration::from_secs(1));
    let (idle, mut peak) = memory(server.0.id())?;

    let clients: Vec<_> = (0..CLIENTS)
        .map(|_| {
            let (base, token) = (base.clone(), token.clone());
            std::thread::spawn(move || walk(&base, &token))
        })
        .collect();
    let mut times = Vec::new();
    while clients.iter().any(|client| !client.is_finished()) {
        peak = peak.max(memory(server.0.id())?.1);
        std::thread::sleep(Duration::from_millis(20));
    }
    for client in clients {
        times.extend(client.join().map_err(|_| "a client panicked")??);
    }
    peak = peak.max(memory(server.0.id())?.1);
    times.sort_unstable();
    let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];

    println!("{BOOKS} books, {CLIENTS} clients, {} pages read", times.len());
    println!("time per page   median {:.1?}, 99% under {:.1?}", at(0.5), at(0.99));
    println!("memory at rest  {idle:.1} MiB (limit {IDLE_MIB})");
    println!("memory at most  {peak:.1} MiB (limit {PEAK_MIB})");
    if idle > IDLE_MIB || peak > PEAK_MIB {
        return Err("the server uses more memory than its budget".into());
    }
    Ok(())
}

/// Returns the token of a listener.
fn seed(data: &std::path::Path) -> Outcome<String> {
    let (db, writer) = Db::open(&data.join("chapiton.db"))?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let token = runtime.block_on(db.write(|t| {
        t.execute("insert into library (id, name, created_at) values (1, 'Bench', 0)", [])?;
        let mut item = t.prepare(
            "insert into item (id, library_id, title, sort_title, author, added_at)
             values (?1, 1, ?2, ?2, ?3, 0)",
        )?;
        let mut detail =
            t.prepare("insert into item_detail (item_id, description) values (?1, ?2)")?;
        let description = "une longue description ".repeat(40);
        for id in 0..BOOKS {
            // Not in order of id, as in a real library.
            let title = format!("livre {:05}", id * 7919 % BOOKS);
            item.execute(params![id, title, format!("auteur {}", id % 500)])?;
            detail.execute(params![id, description])?;
        }
        let user = accounts::create_user(t, "bench", "", Role::Listener)?;
        accounts::create_session(t, user, "bench")
    }))?;
    drop(db);
    writer.join().map_err(|_| "the database thread panicked")?;
    Ok(token)
}

fn wait_until_ready(base: &str) -> Outcome<()> {
    let start = Instant::now();
    while ureq::get(format!("{base}/healthcheck")).call().is_err() {
        if start.elapsed() > Duration::from_secs(10) {
            return Err("the server did not start".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Reads the whole library page by page and returns the time of each page.
fn walk(base: &str, token: &str) -> Outcome<Vec<Duration>> {
    let agent = ureq::Agent::new_with_defaults();
    let (mut times, mut books, mut after) = (Vec::new(), 0, None::<String>);
    loop {
        let mut request = agent
            .get(format!("{base}/api/v1/libraries/1/items"))
            .header("authorization", format!("Bearer {token}"));
        if let Some(cursor) = &after {
            request = request.query("after", cursor);
        }
        let start = Instant::now();
        let body = request.call()?.body_mut().read_to_string()?;
        times.push(start.elapsed());
        let page: Value = serde_json::from_str(&body)?;
        books += page["items"].as_array().map_or(0, |items| items.len() as i64);
        match page["next"].as_str() {
            Some(next) => after = Some(next.to_owned()),
            None if books == BOOKS => return Ok(times),
            None => return Err(format!("read {books} books instead of {BOOKS}").into()),
        }
    }
}

/// Resident memory in MiB, now and at its highest so far.
#[cfg(target_os = "linux")]
fn memory(pid: u32) -> Outcome<(f64, f64)> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let field = |name: &str| -> Outcome<f64> {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        let kib: f64 =
            line.and_then(|line| line.split_whitespace().next()).ok_or("no figure")?.parse()?;
        Ok(kib / 1024.0)
    };
    Ok((field("VmRSS:")?, field("VmHWM:")?))
}

/// Other systems do not record the highest value: it is the current one, which
/// the caller reads often.
#[cfg(not(target_os = "linux"))]
fn memory(pid: u32) -> Outcome<(f64, f64)> {
    let output = Command::new("ps").args(["-o", "rss=", "-p", &pid.to_string()]).output()?;
    let kib: f64 = String::from_utf8(output.stdout)?.trim().parse()?;
    Ok((kib / 1024.0, kib / 1024.0))
}
