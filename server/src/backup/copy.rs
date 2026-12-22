//! The files of the backups. Everything here blocks a thread.

use std::{
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, DirBuilder, File, Permissions},
    io::{self, Read},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, ErrorCode, OpenFlags, ffi};

use super::{DAILY, Name, plan};
use crate::{Error, Result, db, jobs::Stop};

const BROKEN: Error = Error::BadRequest("this file is not a whole backup of Chapiton");
/// Two connections work together during a copy: a small cache is enough.
const CACHE_KIB: i64 = 512;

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

    /// Written on the disk before it gets its name: a file with the name of a
    /// backup is always whole.
    pub fn keep(self, target: &Path) -> Result<()> {
        File::open(&self.0)?.sync_all()?;
        fs::rename(&self.0, target)?;
        if let Some(folder) = target.parent() {
            File::open(folder)?.sync_all()?;
        }
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        for file in with_logs(&self.0) {
            let _ = fs::remove_file(file);
        }
    }
}

/// A database and the files that SQLite may leave beside it.
fn with_logs(path: &Path) -> [PathBuf; 4] {
    ["", "-wal", "-shm", "-journal"].map(|end| {
        let mut path = OsString::from(path);
        path.push(end);
        path.into()
    })
}

/// Removes what a stop left half-written, and closes the folder to the others.
pub fn clean(folder: &Path) -> Result<()> {
    if !folder.exists() {
        return Ok(());
    }
    if let Err(error) = fs::set_permissions(folder, Permissions::from_mode(0o700)) {
        // Some shares do not know permissions.
        tracing::warn!(%error, "other users of this machine may read the backups");
    }
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.file_name().and_then(|name| name.to_str()).is_some_and(|n| n.contains(".part")) {
            fs::remove_file(path)?;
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
    source.pragma_update(None, "cache_size", -CACHE_KIB)?;
    let target = part.path().to_str().ok_or(Error::BadRequest("the path is not in UTF-8"))?;
    source.execute("vacuum into ?1", [target])?;
    drop(source);
    stop.check()?;
    let copy = open(part.path())?;
    forget_devices(&copy)?;
    // This one is running, and would start again as soon as it is restored.
    forget_backups(&copy)?;
    quick_check(&copy)?;
    drop(copy);
    stop.check()?;
    let name = Name::new(folder, daily);
    part.keep(&folder.join(name.to_string()))?;
    Ok(name)
}

/// Opens a copy, never the database itself.
pub fn open(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    connection.pragma_update(None, "cache_size", -CACHE_KIB)?;
    // Writes zeros over what is deleted.
    connection.pragma_update(None, "secure_delete", true)?;
    Ok(connection)
}

fn has_table(connection: &Connection, name: &str) -> Result<bool> {
    let sql = "select 1 from sqlite_schema where type = 'table' and name = ?1";
    Ok(connection.prepare(sql)?.exists([name])?)
}

/// The oldest versions did not have these tables.
fn forget_devices(connection: &Connection) -> Result<()> {
    if has_table(connection, "session")? {
        connection.execute("delete from session", [])?;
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

/// Refuses a file that is not a whole database of Chapiton, or that is newer
/// than this server.
pub fn check(connection: &mut Connection) -> Result<()> {
    match check_all(connection) {
        Err(error) if is_broken(&error) => Err(BROKEN),
        Err(Error::NewerDatabase { .. }) => {
            Err(Error::BadRequest("this backup comes from a newer version of Chapiton"))
        }
        other => other,
    }
}

fn check_all(connection: &mut Connection) -> Result<()> {
    // The whole content in one file, even if it comes from a database in use.
    connection.pragma_update(None, "journal_mode", "delete")?;
    let number = |name| connection.pragma_query_value(None, name, |row| row.get::<_, u32>(0));
    let (version, page_size) = (number("user_version")?, number("page_size")?);
    if version > db::VERSION {
        return Err(Error::NewerDatabase { found: version, known: db::VERSION });
    }
    let mut model = Connection::open_in_memory()?;
    db::migrate(&mut model, version)?;
    let expected: u32 = model.pragma_query_value(None, "page_size", |row| row.get(0))?;
    if version == 0 || page_size != expected {
        return Err(BROKEN);
    }
    quick_check(connection)?;
    let (expected, found) = (shape(&model)?, shape(connection)?);
    // An index that an administrator added does no harm. A trigger runs code.
    let foreign = |part: &&String| part.starts_with("trigger") || part.starts_with("view");
    if !expected.is_subset(&found) || found.difference(&expected).any(|part| foreign(&part)) {
        return Err(BROKEN);
    }
    Ok(())
}

/// Tables by their columns, because each version of SQLite may write the text
/// of a changed table in its own way. The rest by its code.
fn shape(connection: &Connection) -> Result<BTreeSet<String>> {
    let mut statement = connection.prepare(
        "select 'column ' || t.name || ' ' || c.name || ' ' || c.type
             from sqlite_schema t join pragma_table_info(t.name) c where t.type = 'table'
         union all select type || ' ' || sql from sqlite_schema
             where type <> 'table' and sql is not null",
    )?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The content is wrong, as opposed to a full disk or a file that is not there.
pub fn is_broken(error: &Error) -> bool {
    let Error::Database(error) = error else { return false };
    let code = error.sqlite_error_code();
    matches!(code, Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt))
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
    let part = Part::new(folder)?;
    for (from, to) in with_logs(backup).iter().zip(with_logs(part.path())).take(2) {
        // A database copied by hand while it was used has its last changes in
        // the second file.
        if to == part.path() || from.exists() {
            let mut to = File::options().write(true).create(true).truncate(true).open(to)?;
            io::copy(&mut File::open(from)?, &mut to)?;
        }
    }
    let mut copy = open(part.path())?;
    check(&mut copy)?;
    db::migrate(&mut copy, db::VERSION)?;
    let t = copy.transaction()?;
    let sql = "select 1 from user where role = 'admin' and disabled = 0";
    if !t.prepare(sql)?.exists([])? {
        return Err(Error::BadRequest("this backup has no administrator: nobody could sign in"));
    }
    forget_devices(&t)?;
    forget_backups(&t)?;
    plan(&t)?;
    t.commit()?;
    Ok(part)
}

/// Restores a file while the server is stopped, even if there is no database
/// any more. Returns where the content from before is, if there was some.
pub fn restore_file(database: &Path, file: &Path) -> Result<Option<PathBuf>> {
    let folder = super::folder(database.parent().unwrap_or(Path::new("")));
    let ready = prepare(file, &folder)?;
    let before = if database.exists() {
        match save(database, &folder, false, &Stop::default()) {
            Ok(name) => Some(folder.join(name.to_string())),
            Err(error) if is_broken(&error) => Some(set_aside(database)?),
            Err(error) => return Err(error),
        }
    } else {
        None
    };
    let mut connection = Connection::open(database)?;
    connection.pragma_update(None, "journal_mode", "wal")?;
    db::replace_content(&mut connection, ready.path())?;
    Ok(before)
}

/// Moves a damaged database, with its logs: they belong together, and would
/// damage the next one.
fn set_aside(database: &Path) -> Result<PathBuf> {
    let mut target = OsString::from(database);
    target.push(format!(".damaged-{}", crate::app::now_ms()));
    let target = PathBuf::from(target);
    for (from, to) in with_logs(database).iter().zip(with_logs(&target)) {
        if from.exists() {
            fs::rename(from, to)?;
        }
    }
    Ok(target)
}
