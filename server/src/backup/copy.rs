//! The files of the backups. Everything here blocks a thread.

use std::{
    ffi::OsString,
    fmt::Display,
    fs::{self, DirBuilder, File, Permissions},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, config::DbConfig, ffi};

use super::{DAILY, Name};
use crate::{Error, Result, accounts, app::now_ms, db, jobs::Stop, requests, scan};

const BROKEN: Error = Error::BadRequest("this file is not a whole backup of Chapiton");
/// More rows than the server adds to a table in a millisecond, on average since
/// its last restore. One large transaction may add more.
const NUMBERS_PER_MS: i64 = 16;
/// A web page reads no higher one exactly.
const MAX_NUMBER: i64 = (1 << 53) - 1;
/// No restore goes further. As many numbers are left after it, and they are given
/// one by one: a server never makes a backup that is refused for its numbers.
const MAX_START: i64 = 1 << 52;

/// A file that is being written. It disappears unless it is kept.
pub struct Part(PathBuf);

impl Part {
    /// Only its owner can read it: it will hold password hashes.
    pub fn new(folder: &Path) -> Result<Self> {
        if !folder.exists() {
            DirBuilder::new().recursive(true).mode(0o700).create(folder)?;
        }
        let mut random = [0; 8];
        getrandom::fill(&mut random).map_err(|_| Error::Interrupted)?;
        let part = Self(folder.join(format!("{:016x}.part", u64::from_le_bytes(random))));
        File::options().write(true).create_new(true).mode(0o600).open(&part.0)?;
        Ok(part)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Written on the disk before it gets its name, in the same folder: a file
    /// with the name of a backup is always whole.
    pub fn keep(self, target: &Path) -> Result<()> {
        File::open(&self.0)?.sync_all()?;
        fs::rename(&self.0, target)?;
        if let Some(folder) = self.0.parent() {
            // Some shares cannot do it. The file is there all the same.
            let _ = File::open(folder).and_then(|folder| folder.sync_all());
        }
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        for file in db::with_logs(&self.0) {
            let _ = fs::remove_file(file);
        }
    }
}

/// The name of a `Part`, or of a file that SQLite left beside it.
fn is_part(name: &str) -> bool {
    name.split_once(".part").is_some_and(|(random, end)| {
        random.len() == 16
            && random.bytes().all(|byte| byte.is_ascii_hexdigit())
            && matches!(end, "" | "-wal" | "-shm" | "-journal")
    })
}

/// Removes what a stop left half-written, and closes the folder of the backups
/// to the others.
pub fn clean(data_dir: &Path) -> Result<()> {
    let backups = super::folder(data_dir);
    match fs::set_permissions(&backups, Permissions::from_mode(0o700)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            // Some shares do not know permissions.
            tracing::warn!(%error, "other users of this machine may read the backups");
        }
        _ => {}
    }
    for folder in [data_dir, &backups].into_iter().filter(|folder| folder.exists()) {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            if path.file_name().and_then(|name| name.to_str()).is_some_and(is_part) {
                fs::remove_file(path)?;
            }
        }
    }
    Ok(())
}

/// Copies a database that may be in use.
///
/// `vacuum into` and the backup interface of SQLite need the same memory and
/// time. This one leaves out what was deleted, and reads one state of the
/// database without starting again when somebody writes.
pub fn save(database: &Path, folder: &Path, daily: bool, stop: &Stop) -> Result<Name> {
    let part = Part::new(folder)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let source = Connection::open_with_flags(database, flags)?;
    source.busy_timeout(Duration::from_secs(5))?;
    source.pragma_update(None, "cache_size", -db::CACHE_KIB)?;
    let target = part.path().to_str().ok_or(Error::BadRequest("the path is not in UTF-8"))?;
    source.execute("vacuum into ?1", [target])?;
    drop(source);
    stop.check()?;
    let copy = open(part.path())?;
    forget_open_doors(&copy)?;
    // This one is running, and would start again as soon as it is restored.
    forget_backups(&copy)?;
    quick_check(&copy)?;
    drop(copy);
    stop.check()?;
    let name = Name::new(folder, daily);
    part.keep(&folder.join(name.to_string()))?;
    Ok(name)
}

/// Opens a copy that this server made, never the database itself.
fn open(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    connection.pragma_update(None, "cache_size", -db::CACHE_KIB)?;
    // Writes zeros over what is deleted. Only a table that is emptied at once
    // leaves nothing at all, and foreign keys would do it row by row.
    connection.pragma_update(None, "secure_delete", true)?;
    connection.pragma_update(None, "foreign_keys", false)?;
    Ok(connection)
}

fn has_table(connection: &Connection, name: &str) -> Result<bool> {
    let sql = "select 1 from sqlite_schema where type = 'table' and name = ?1";
    Ok(connection.prepare(sql)?.exists([name])?)
}

/// What opens an account by itself: the devices that are signed in, and the
/// invitations, of which one may be used after the copy. The oldest versions did
/// not have these tables.
fn forget_open_doors(connection: &Connection) -> Result<()> {
    for table in ["session", "invitation"] {
        if has_table(connection, table)? {
            connection.execute(&format!("delete from {table}"), [])?;
        }
    }
    Ok(())
}

fn forget_backups(connection: &Connection) -> Result<()> {
    if has_table(connection, "job")? {
        connection.execute("delete from job where kind = ?1", [DAILY.name])?;
    }
    Ok(())
}

fn quick_check(connection: &Connection) -> Result<()> {
    let found: String = connection.query_row("pragma quick_check(1)", [], |row| row.get(0))?;
    if found == "ok" {
        return Ok(());
    }
    tracing::error!(found, "a copy of the database is damaged");
    let error = ffi::Error::new(ffi::SQLITE_CORRUPT);
    Err(rusqlite::Error::SqliteFailure(error, Some(found)).into())
}

/// Reads a database that may come from anywhere, and writes its rows in new
/// tables of this version. The rest of it, such as a trigger, is left behind, and
/// nothing in it can run.
pub fn rebuild(source: &Path, folder: &Path) -> Result<Part> {
    let part = Part::new(folder)?;
    copy_rows(source, part.path()).map_err(|error| match error {
        Error::NewerDatabase { .. } => {
            Error::BadRequest("this backup comes from a newer version of Chapiton")
        }
        Error::Database(cause) if !is_our_disk(&cause) => BROKEN,
        other => other,
    })?;
    Ok(part)
}

fn is_our_disk(error: &rusqlite::Error) -> bool {
    use ErrorCode::{CannotOpen, SystemIoFailure};
    matches!(error.sqlite_error_code(), Some(CannotOpen | SystemIoFailure))
}

fn copy_rows(source: &Path, target: &Path) -> Result<()> {
    use DbConfig::{
        SQLITE_DBCONFIG_DEFENSIVE as DEFENSIVE, SQLITE_DBCONFIG_ENABLE_TRIGGER as TRIGGERS,
        SQLITE_DBCONFIG_ENABLE_VIEW as VIEWS, SQLITE_DBCONFIG_TRUSTED_SCHEMA as TRUSTED,
    };
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let source = Connection::open_with_flags(source, flags)?;
    for (config, on) in [(DEFENSIVE, true), (TRUSTED, false), (TRIGGERS, false), (VIEWS, false)] {
        source.set_db_config(config, on)?;
    }
    source.pragma_update(None, "cache_size", -db::CACHE_KIB)?;
    let version = source.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > db::VERSION {
        return Err(Error::NewerDatabase { found: version, known: db::VERSION });
    }
    if version == 0 {
        return Err(BROKEN);
    }
    quick_check(&source)?;

    let mut target = open(target)?;
    // This file is thrown away if anything fails.
    target.pragma_update(None, "journal_mode", "off")?;
    target.pragma_update(None, "synchronous", "off")?;
    db::migrate(&mut target, version)?;
    // What they count is copied too.
    target.set_db_config(TRIGGERS, false)?;
    let t = target.transaction()?;
    // Which numbers were given. First, so that each row that follows can only
    // raise it. A database from before the numbers were kept does not have it.
    if has_table(&source, "sqlite_sequence")? {
        copy_table(&source, &t, "sqlite_sequence")?;
    }
    for table in names(
        &t,
        "select name from pragma_table_list where schema = 'main' and type in ('table', 'shadow')
             and name not glob 'sqlite_*' and name not in ('session', 'invitation')",
    )? {
        copy_table(&source, &t, &table)?;
    }
    t.commit()?;
    target.set_db_config(TRIGGERS, true)?;
    target.pragma_update(None, "foreign_keys", true)?;
    db::migrate(&mut target, db::VERSION)?;
    check_paths(&target)?;
    check_numbers(&target)?;
    quick_check(&target)
}

/// The names of the table and of its columns are ours, never those of the source.
fn copy_table(source: &Connection, t: &Transaction, table: &str) -> Result<()> {
    let columns = names(t, &format!("select name from pragma_table_info('{table}')"))?;
    let places = vec!["?"; columns.len()].join(", ");
    let columns = columns.iter().map(|name| format!("[{name}]")).collect::<Vec<_>>().join(", ");
    // The search starts with a few rows of its own.
    t.execute(&format!("delete from [{table}]"), [])?;
    let mut write = t.prepare(&format!("insert into [{table}] ({columns}) values ({places})"))?;
    let mut read = source.prepare(&format!("select {columns} from main.[{table}]"))?;
    let count = read.column_count();
    let mut rows = read.query([])?;
    while let Some(row) = rows.next()? {
        for index in 0..count {
            write.raw_bind_parameter(index + 1, row.get_ref(index)?)?;
        }
        write.raw_execute()?;
    }
    Ok(())
}

fn names(connection: &Connection, sql: &str) -> Result<Vec<String>> {
    let mut statement = connection.prepare(sql)?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The server sends these files to its users: they stay in the folders that the
/// administrator chose.
fn check_paths(connection: &Connection) -> Result<()> {
    let outside: bool = connection.query_row(
        "select exists (
             select 1 from (select path from item union all select path from file)
             where path like '/%' or '/' || path || '/' like '%/../%')",
        [],
        |row| row.get(0),
    )?;
    if outside {
        return Err(Error::BadRequest("a file of this backup is not in the folder of its library"));
    }
    Ok(())
}

/// After the highest number that exists SQLite gives none any more, and says that
/// the disk is full.
fn check_numbers(connection: &Connection) -> Result<()> {
    let sql = "select 1 from sqlite_sequence where (seq between 0 and ?1) is not true";
    if connection.prepare(sql)?.exists([MAX_NUMBER])? { Err(BROKEN) } else { Ok(()) }
}

/// A phone that was offline may still use a number that was given after this
/// backup. Nobody can tell which ones were, because the database that knows may
/// be lost. But numbers grow more slowly than the date: the next ones start there.
fn skip_given_numbers(t: &Transaction) -> Result<()> {
    // A table that never had a row is not counted yet.
    t.execute(
        "insert into sqlite_sequence (name, seq)
         select name, 0 from sqlite_schema as known
         where type = 'table' and sql like '%autoincrement%'
             and not exists (select 1 from sqlite_sequence where name = known.name)",
        [],
    )?;
    let date = now_ms() * NUMBERS_PER_MS;
    // One that is above the date already comes from a clock that was wrong once,
    // or is now, or from many rows just after a restore. It goes much further than
    // people fill a table, and each time by another distance: the same backup may
    // be restored again. After thousands of restores it is at the end, and there a
    // number may come back: this is better than a backup that is refused.
    let mut random = [0; 5];
    getrandom::fill(&mut random).map_err(|_| Error::Interrupted)?;
    let far = random.iter().fold(1, |far, &byte| far << 8 | i64::from(byte));
    let sql = "update sqlite_sequence
         set seq = max(seq, min(iif(seq < ?1, ?1, seq + ?2), ?3))";
    t.execute(sql, [date, far, MAX_START])?;
    Ok(())
}

/// The content is wrong, as opposed to a full disk or a file that is not there.
/// SQLite has no single code for it: `Unknown` is the one of a version of the
/// file format, or of the search, that does not exist.
pub fn is_broken(error: &Error) -> bool {
    use ErrorCode::{ConstraintViolation, DatabaseCorrupt, NotADatabase, Unknown};
    let Error::Database(error) = error else { return false };
    let code = error.sqlite_error_code();
    matches!(code, Some(NotADatabase | DatabaseCorrupt | ConstraintViolation | Unknown))
}

/// What SQLite says of a disk that loses its data, and of a file whose first
/// bytes are wrong in such a way that it can still be read. This is only enough
/// to move a database, never to call it damaged.
fn is_unusable(error: &Error) -> bool {
    let Error::Database(error) = error else { return false };
    let codes = [ffi::SQLITE_READONLY, ffi::SQLITE_IOERR_READ, ffi::SQLITE_IOERR_CORRUPTFS];
    error.sqlite_extended_error_code().is_some_and(|code| codes.contains(&code))
}

/// The version of the tables, read at its place in the file: opening each
/// backup of a list would be slow.
pub fn schema(path: &Path) -> Result<Option<u32>> {
    let mut start = [0; 64];
    match File::open(path)?.read_exact(&mut start) {
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    }
    let version = [start[60], start[61], start[62], start[63]];
    Ok(start.starts_with(b"SQLite format 3\0").then(|| u32::from_be_bytes(version)))
}

/// Makes a copy of a backup that can take the place of the database at once.
pub fn prepare(backup: &Path, folder: &Path) -> Result<Part> {
    // SQLite writes beside the file that it opens, so it opens a copy.
    let source = Part::new(folder)?;
    for (from, to) in db::with_logs(backup).iter().zip(db::with_logs(source.path())).take(2) {
        // A database copied by hand while it was used has its last changes in
        // the second file.
        if to == source.path() || from.exists() {
            let mut to = File::options().write(true).create(true).truncate(true).open(to)?;
            io::copy(&mut File::open(from)?, &mut to)?;
        }
    }
    let part = rebuild(source.path(), folder)?;
    drop(source);
    let mut copy = open(part.path())?;
    if !accounts::has_admin(&copy)? {
        return Err(Error::BadRequest("this backup has no administrator: nobody could sign in"));
    }
    forget_backups(&copy)?;
    let t = copy.transaction()?;
    skip_given_numbers(&t)?;
    requests::keep_what_was_leaving(&t)?;
    requests::take_permissions_back(&t)?;
    // The disk went on without this database, and its covers are not in it.
    scan::queue(&t, None, Duration::ZERO)?;
    t.commit()?;
    Ok(part)
}

/// Restores a file while the server is stopped, even if there is no database
/// any more. Returns where the content from before is, if there was some: a copy,
/// the damaged database, or both. An error says what has changed, if anything has.
pub fn restore_file(database: &Path, file: &Path) -> Result<Vec<PathBuf>> {
    let data_dir = database.parent().filter(|path| !path.as_os_str().is_empty());
    let data_dir = data_dir.unwrap_or(Path::new("."));
    let backups = super::folder(data_dir);
    let ready = prepare(file, &backups)?;
    let put = || Ok(put_in_place(database, data_dir, ready.path())?.into_iter().collect());
    if !database.exists() {
        return put();
    }
    carry_over_what_is_left(database, ready.path())?;
    let copy = match save(database, &backups, false, &Stop::default()) {
        Err(error) if is_broken(&error) || is_unusable(&error) => return put(),
        copy => backups.join(copy?.to_string()),
    };
    let moved = match replace(database, ready.path()) {
        Err(error) if is_broken(&error) || is_unusable(&error) => put(),
        replaced => replaced.map(|()| Vec::new()),
    };
    let moved = moved.map_err(|cause| half_done(cause, copy.display()))?;
    Ok([vec![copy], moved].concat())
}

/// Writes what only the content that is replaced knows in the one that takes its
/// place. A database of an older version does not know it.
pub fn carry_over(before: &Connection, ready: &Path) -> Result<()> {
    if !has_table(before, "torrent_site")? {
        return Ok(());
    }
    let mut ready = open(ready)?;
    let t = ready.transaction()?;
    requests::keep_the_sites(before, &t)?;
    Ok(t.commit()?)
}

/// A damaged database may not tell it. The restore goes on all the same.
fn carry_over_what_is_left(database: &Path, ready: &Path) -> Result<()> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let before = Connection::open_with_flags(database, flags).map_err(Error::from);
    match before.and_then(|before| carry_over(&before, ready)) {
        Err(error) if is_broken(&error) || is_unusable(&error) => {
            tracing::warn!(%error, "which torrents are private is only known as in the backup");
            Ok(())
        }
        carried => carried,
    }
}

fn replace(database: &Path, ready: &Path) -> Result<()> {
    db::protect(database)?;
    let mut live = Connection::open(database)?;
    // As in the server. By default the log is synced once the whole change is in
    // it: if that fails there is an error, and a change that comes back later.
    live.pragma_update(None, "synchronous", "normal")?;
    db::replace_content(&mut live, ready)
}

/// Once the replacement has begun, nothing deletes the copy of the content from
/// before. SQLite may give an error although the whole change is in its log, and
/// then whoever opens the database next applies it.
pub fn half_done(cause: Error, copy: impl Display) -> Error {
    let text = "The database may hold the old content or the new one. The old one is in the backup";
    Error::HalfDone(Box::new(cause), format!("{text} {copy}"))
}

/// Puts the file where there is no database, or in place of a damaged one. That
/// one moves with its logs: they belong together, and would damage the next one.
/// There may be only a log. Returns where the damaged one is.
fn put_in_place(database: &Path, data_dir: &Path, ready: &Path) -> Result<Option<PathBuf>> {
    // Written beside the database, because the backups may be on another disk.
    let new = Part::new(data_dir)?;
    fs::copy(ready, new.path())?;
    // The disk may be full, and says so now: nothing has moved yet.
    File::open(new.path())?.sync_all()?;
    let mut aside = OsString::from(database);
    aside.push(format!(".damaged-{}", now_ms()));
    let aside = PathBuf::from(aside);
    let mut files = Vec::from_iter(db::with_logs(database).into_iter().zip(db::with_logs(&aside)));
    files.retain(|(from, _)| from.exists());
    let put = || {
        for (from, to) in &files {
            fs::rename(from, to)?;
        }
        if aside.exists() {
            db::protect(&aside)?;
        }
        new.keep(database)
    };
    put().map_err(|cause| what_moved(cause, database, &files))?;
    Ok(aside.exists().then_some(aside))
}

fn what_moved(cause: Error, database: &Path, files: &[(PathBuf, PathBuf)]) -> Error {
    if files.is_empty() {
        return cause;
    }
    let places = files.iter().map(|(from, to)| match to.exists() {
        true => format!("{} is now {}", from.display(), to.display()),
        false => format!("{} did not move", from.display()),
    });
    let start = if database.exists() { "" } else { "There is no database now: " };
    let places = places.collect::<Vec<_>>().join(", ");
    Error::HalfDone(Box::new(cause), format!("{start}{places}"))
}
