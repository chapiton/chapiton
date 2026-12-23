//! Runs the real server on a library of 10,000 books, and fails if it used too
//! much memory. It finds the books itself, starts again as after a night, then
//! several clients walk through all of the library at once.
//!
//! Only memory is a limit. The times are printed to be compared by hand: on a
//! shared machine they vary too much to accept or refuse a change.

use std::{
    error::Error,
    fs::{self, File},
    net::TcpListener,
    path::Path,
    process::{Child, Command},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime},
};

use chapiton::{
    accounts::{self, Role},
    db::Db,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tokio::signal::unix::{SignalKind, signal};

const BOOKS: usize = 10_000;
const AUTHORS: usize = 500;
/// One book in a hundred has a picture: making them smaller takes much longer
/// than all the rest.
const PICTURE_EVERY: usize = 100;
const CLIENTS: usize = 16;
const IDLE_MIB: f64 = 8.0;
const PEAK_MIB: f64 = 16.0;
const SOUND: &[u8] = include_bytes!("../../server/tests/fixtures/plain.mp3");

type Outcome<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// Somebody stops the bench. It then ends as after an error, and leaves neither
/// a server nor its folders.
static STOPPED: AtomicBool = AtomicBool::new(false);

/// Stops the server whatever happens.
struct Server {
    child: Child,
    base: String,
    /// The most memory it had when somebody looked, in MiB.
    peak: f64,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn main() -> Outcome<()> {
    let binary = std::env::args().nth(1).unwrap_or_else(|| "target/release/chapiton".to_owned());
    wait_for_a_stop()?;
    let (books, data) = (tempfile::tempdir()?, tempfile::tempdir()?);
    write_books(books.path())?;

    let mut server = Server::start(&binary, books.path(), data.path())?;
    let first = server.wait_for_jobs(data.path(), &["scan"])?;
    let first_peak = server.peak;
    drop(server);

    let token = next_day(data.path())?;
    let mut server = Server::start(&binary, books.path(), data.path())?;
    let start = server.wait_for_jobs(data.path(), &["backup", "scan"])?;
    std::thread::sleep(Duration::from_secs(1));
    let idle = server.memory()?;
    let start_peak = server.peak;

    let clients: Vec<_> = (0..CLIENTS)
        .map(|_| {
            let (base, token) = (server.base.clone(), token.clone());
            std::thread::spawn(move || walk(&base, &token))
        })
        .collect();
    while clients.iter().any(|client| !client.is_finished()) {
        server.memory()?;
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut times = Vec::new();
    for client in clients {
        times.extend(client.join().map_err(|_| "a client panicked")??);
    }
    std::thread::sleep(Duration::from_secs(1));
    let after = server.memory()?;
    times.sort_unstable();
    let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];

    println!("{BOOKS} books, {CLIENTS} clients, {} pages read", times.len());
    println!("time per page   median {:.1?}, 99% under {:.1?}", at(0.5), at(0.99));
    println!("first scan      {first:.1?}, at most {first_peak:.1} MiB (limit {PEAK_MIB})");
    println!("start           {start:.1?}, at most {start_peak:.1} MiB (limit {PEAK_MIB})");
    println!("memory at rest  {idle:.1} MiB (limit {IDLE_MIB}), {after:.1} MiB after the clients");
    println!("memory at most  {:.1} MiB (limit {PEAK_MIB})", server.peak);
    if idle > IDLE_MIB || first_peak.max(server.peak) > PEAK_MIB {
        return Err("the server uses more memory than its budget".into());
    }
    Ok(())
}

/// On a thread of its own.
fn wait_for_a_stop() -> Outcome<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build()?;
    let mut terminate = {
        let _inside = runtime.enter();
        signal(SignalKind::terminate())?
    };
    std::thread::spawn(move || {
        runtime.block_on(async {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        });
        STOPPED.store(true, Ordering::Relaxed);
    });
    Ok(())
}

/// Everything that lasts asks it again and again.
fn go_on() -> Outcome<()> {
    if STOPPED.load(Ordering::Relaxed) { Err("stopped".into()) } else { Ok(()) }
}

impl Server {
    fn start(binary: &str, books: &Path, data: &Path) -> Outcome<Self> {
        let address = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let child = Command::new(binary)
            .env("CHAPITON_LISTEN", address.to_string())
            .env("CHAPITON_DATA", data)
            .env("CHAPITON_BOOKS", books)
            .env("CHAPITON_LOG", "warn")
            .spawn()
            .map_err(|error| format!("{binary}: {error}"))?;
        let server = Self { child, base: format!("http://{address}"), peak: 0.0 };
        let start = Instant::now();
        while ureq::get(format!("{}/healthcheck", server.base)).call().is_err() {
            if start.elapsed() > Duration::from_secs(10) {
                return Err("the server did not start".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(server)
    }

    /// In MiB, now.
    fn memory(&mut self) -> Outcome<f64> {
        go_on()?;
        let (now, peak) = memory(self.child.id())?;
        self.peak = self.peak.max(peak);
        Ok(now)
    }

    /// Returns how long the first of each of these jobs took to end.
    fn wait_for_jobs(&mut self, data: &Path, kinds: &[&str]) -> Outcome<Duration> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY;
        let database = Connection::open_with_flags(data.join("chapiton.db"), flags)?;
        database.busy_timeout(Duration::from_secs(5))?;
        let mut statement =
            database.prepare("select kind, state from job where state <> 'queued'")?;
        let start = Instant::now();
        loop {
            self.memory()?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let jobs = rows.collect::<rusqlite::Result<Vec<(String, String)>>>()?;
            if kinds.iter().all(|kind| jobs.iter().any(|(k, s)| k == kind && s == "done")) {
                return Ok(start.elapsed());
            }
            if start.elapsed() > Duration::from_secs(300) {
                return Err(format!("the jobs did not end: {jobs:?}").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A folder for each author, and one in it for each book. Copied long ago: the
/// server leaves alone what changed a moment before.
fn write_books(root: &Path) -> Outcome<()> {
    let old = SystemTime::now() - Duration::from_secs(24 * 60 * 60);
    let write = |path: &Path, content: &[u8]| -> Outcome<()> {
        fs::write(path, content)?;
        Ok(File::options().write(true).open(path)?.set_modified(old)?)
    };
    let picture = picture()?;
    for number in 0..BOOKS {
        go_on()?;
        // Not in the order of their folders, as in a real library.
        let title = format!("livre {:05}", number * 7919 % BOOKS);
        let author = format!("auteur {}", number % AUTHORS);
        let folder = root.join(&author).join(format!("{number:05}"));
        fs::create_dir_all(&folder)?;
        let metadata = json!({
            "title": title,
            "authors": [author],
            "description": "une longue description ".repeat(40),
        });
        write(&folder.join("metadata.json"), metadata.to_string().as_bytes())?;
        write(&folder.join("livre.mp3"), &[SOUND, &number.to_le_bytes()].concat())?;
        if number % PICTURE_EVERY == 0 {
            write(&folder.join("cover.jpg"), &picture)?;
        }
        File::open(&folder)?.set_modified(old)?;
    }
    Ok(())
}

/// As large as those of the shops, with much to see.
fn picture() -> Outcome<Vec<u8>> {
    const SIDE: usize = 1500;
    let point = |place: usize| {
        let (x, y) = (place % SIDE, place / SIDE);
        [(x * y / 97) as u8, (x / 5 + y / 3) as u8, (y * y / 311) as u8]
    };
    let points: Vec<u8> = (0..SIDE * SIDE).flat_map(point).collect();
    let mut jpeg = Vec::new();
    let encoder = jpeg_encoder::Encoder::new(&mut jpeg, 85);
    encoder.encode(&points, SIDE as u16, SIDE as u16, jpeg_encoder::ColorType::Rgb)?;
    Ok(jpeg)
}

/// Makes all that comes back every day due, and an administrator, without whom
/// there is no backup. Returns the token of a listener.
fn next_day(data: &Path) -> Outcome<String> {
    let (db, writer) = Db::open(&data.join("chapiton.db"))?;
    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    let token = runtime.block_on(db.write(|t| {
        t.execute("delete from job where state <> 'queued'", [])?;
        t.execute("update job set run_at = 0", [])?;
        accounts::create_user(t, "admin", "", Role::Admin)?;
        let listener = accounts::create_user(t, "bench", "", Role::Listener)?;
        accounts::create_session(t, listener, "bench")
    }))?;
    drop(db);
    writer.join().map_err(|_| "the database thread panicked")?;
    Ok(token)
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
        books += page["items"].as_array().map_or(0, Vec::len);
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
