//! A restore by the command line on a disk that breaks or is full. SQLite is given
//! files that fail when asked: nothing else shows what it has written by then.
#![allow(clippy::unwrap_used, unsafe_code)]

use std::{
    cell::Cell,
    ffi::{c_int, c_void},
    fs,
    path::Path,
    ptr,
};

use chapiton::{Error, backup::restore_file, db::Db};
use rusqlite::{Connection, ffi};

thread_local! {
    static SYNCS: Cell<usize> = const { Cell::new(0) };
    static BROKEN: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    static FULL: Cell<bool> = const { Cell::new(false) };
}

/// The usual functions of a file, but for two.
#[repr(C)]
struct Methods {
    ours: ffi::sqlite3_io_methods,
    usual: *const ffi::sqlite3_io_methods,
}

unsafe extern "C" fn sync(file: *mut ffi::sqlite3_file, flags: c_int) -> c_int {
    let number = SYNCS.replace(SYNCS.get() + 1);
    let (start, end) = BROKEN.get();
    if (start..end).contains(&number) {
        return ffi::SQLITE_IOERR_FSYNC;
    }
    // SAFETY: `open` gave this file its `Methods`.
    unsafe {
        let usual = (*(*file).pMethods.cast::<Methods>()).usual;
        (*usual).xSync.unwrap()(file, flags)
    }
}

/// The index of the log grows after the end of the change is in the log. On a
/// full disk it cannot, and no sync works from there on.
unsafe extern "C" fn map(
    file: *mut ffi::sqlite3_file,
    region: c_int,
    size: c_int,
    grow: c_int,
    found: *mut *mut c_void,
) -> c_int {
    if FULL.get() && region > 0 && grow != 0 {
        BROKEN.set((0, usize::MAX));
        return ffi::SQLITE_IOERR_SHMSIZE;
    }
    // SAFETY: as in `sync`.
    unsafe {
        let usual = (*(*file).pMethods.cast::<Methods>()).usual;
        (*usual).xShmMap.unwrap()(file, region, size, grow, found)
    }
}

unsafe extern "C" fn open(
    disk: *mut ffi::sqlite3_vfs,
    name: ffi::sqlite3_filename,
    file: *mut ffi::sqlite3_file,
    flags: c_int,
    found: *mut c_int,
) -> c_int {
    // SAFETY: the arguments go to the function that they are meant for. The
    // memory of the methods is never given back.
    unsafe {
        let usual = ffi::sqlite3_vfs_find(c"unix".as_ptr());
        let code = (*usual).xOpen.unwrap()(disk, name, file, flags, found);
        if code == ffi::SQLITE_OK {
            let usual = (*file).pMethods;
            let ours = ffi::sqlite3_io_methods { xSync: Some(sync), xShmMap: Some(map), ..*usual };
            (*file).pMethods = ptr::from_ref(Box::leak(Box::new(Methods { ours, usual }))).cast();
        }
        code
    }
}

fn use_a_disk_that_breaks() {
    // SAFETY: the copy differs by its name and by one function.
    let code = unsafe {
        let usual = *ffi::sqlite3_vfs_find(ptr::null());
        let disk = ffi::sqlite3_vfs { zName: c"breaks".as_ptr(), xOpen: Some(open), ..usual };
        ffi::sqlite3_vfs_register(Box::leak(Box::new(disk)), 1)
    };
    assert_eq!(code, ffi::SQLITE_OK);
}

fn library(database: &Path) -> String {
    let database = Connection::open(database).unwrap();
    let sql = "select name || (select integrity_check from pragma_integrity_check) from library";
    database.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn with_library(database: &Path, name: &str) -> Connection {
    let database = Db::connect(database).unwrap();
    database
        .execute_batch(&format!(
            "insert into user values (1, 'admin', 'admin', '', 'admin', 0, 0);
             insert into library (name, created_at) values ('{name}', 0)"
        ))
        .unwrap();
    database
}

/// Restores `good.db` over `killed.db`, whose server was killed: its last changes
/// are in the log. Returns whether there was an error, and whether the new
/// content came all the same.
fn restore(dir: &Path, broken: (usize, usize), full: bool) -> (bool, bool) {
    let data = dir.join("data");
    let database = data.join("chapiton.db");
    fs::create_dir(&data).unwrap();
    fs::copy(dir.join("killed.db"), &database).unwrap();
    fs::copy(dir.join("killed.db-wal"), data.join("chapiton.db-wal")).unwrap();
    SYNCS.set(0);
    BROKEN.set(broken);
    FULL.set(full);
    let outcome = restore_file(&database, &dir.join("good.db"));
    BROKEN.set((0, 0));
    FULL.set(false);

    let copies = fs::read_dir(data.join("backups")).unwrap();
    let copies = copies.map(|copy| copy.unwrap().path()).collect::<Vec<_>>();
    let found = library(&database);
    match &outcome {
        Ok(places) => assert_eq!((places, found.as_str()), (&copies, "good ok")),
        Err(Error::HalfDone(_, places)) => {
            assert!(places.ends_with(copies[0].to_str().unwrap()), "{places}");
            assert!(["killed ok", "good ok"].contains(&found.as_str()), "{found}");
        }
        // Before the database is touched.
        Err(_) => assert_eq!((copies.len(), found.as_str()), (0, "killed ok")),
    }
    for copy in copies {
        assert_eq!(library(&copy), "killed ok", "{broken:?} {full}");
    }
    fs::remove_dir_all(&data).unwrap();
    (outcome.is_err(), found == "good ok")
}

#[test]
fn a_restore_on_a_disk_that_breaks_keeps_what_was_there() {
    use_a_disk_that_breaks();
    let dir = tempfile::TempDir::new().unwrap();
    let good = with_library(&dir.path().join("good.db"), "good ");
    let _killed = with_library(&dir.path().join("killed.db"), "killed ");
    // One sync fails, two, or all of them from there on. SQLite gives no error
    // once the change is in the log: see `synchronous` in `copy.rs`.
    for count in [1, 2, 1000] {
        for first in 0.. {
            let outcome = restore(dir.path(), (first, first + count), false);
            assert_ne!(outcome, (true, true), "{first} {count}");
            if SYNCS.get() <= first {
                break;
            }
        }
    }

    // The index of the log grows after 4062 pages. With a few more, the whole
    // change is in the log by then: SQLite gives an error, and the change comes
    // when the database is opened again.
    let sql = "insert into setting values ('size', hex(randomblob(8400000)))";
    good.execute(sql, []).unwrap();
    good.close().unwrap();
    assert_eq!(restore(dir.path(), (0, 0), true), (true, true));
}
