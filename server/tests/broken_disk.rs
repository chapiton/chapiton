//! A restore by the command line on a disk that breaks. SQLite is given files
//! whose sync fails: nothing else shows what it has already written by then.
#![allow(clippy::unwrap_used, unsafe_code)]

use std::{cell::Cell, ffi::c_int, fs, path::Path, ptr};

use chapiton::{backup::restore_file, db::Db};
use rusqlite::{Connection, ffi};

thread_local! {
    static SYNCS: Cell<usize> = const { Cell::new(0) };
    static BROKEN: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

/// The usual functions of a file, but for one.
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
            let ours = ffi::sqlite3_io_methods { xSync: Some(sync), ..*usual };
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

/// Whichever sync fails, an error means that the content from before is still
/// in place, and a success that there is a copy of it.
#[test]
fn a_restore_on_a_disk_that_breaks_loses_nothing() {
    use_a_disk_that_breaks();
    let dir = tempfile::TempDir::new().unwrap();
    let good = dir.path().join("good.db");
    with_library(&good, "good ").close().unwrap();
    // The server that used it was killed: its last changes are in the log.
    let killed = dir.path().join("killed.db");
    let _running = with_library(&killed, "killed ");
    let data = dir.path().join("data");
    let (database, log) = (data.join("chapiton.db"), data.join("chapiton.db-wal"));
    let mut errors = 0;
    // One sync fails, two, or all of them from there on.
    for count in [1, 2, 1000] {
        for first in 0.. {
            fs::create_dir(&data).unwrap();
            fs::copy(&killed, &database).unwrap();
            fs::copy(dir.path().join("killed.db-wal"), &log).unwrap();
            SYNCS.set(0);
            BROKEN.set((first, first + count));
            let outcome = restore_file(&database, &good);
            BROKEN.set((0, 0));
            match &outcome {
                Ok(before) => {
                    assert_eq!(library(&database), "good ok");
                    assert_eq!(library(before.as_ref().unwrap()), "killed ok");
                }
                Err(error) => {
                    errors += 1;
                    assert_eq!(library(&database), "killed ok", "{first} {count}: {error}");
                    assert_eq!(fs::read_dir(data.join("backups")).unwrap().count(), 0);
                }
            }
            fs::remove_dir_all(&data).unwrap();
            if SYNCS.get() <= first {
                break;
            }
        }
    }
    assert_ne!(errors, 0);
}
