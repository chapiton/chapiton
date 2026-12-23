//! The small hidden file by which a folder of a library is recognised.
//!
//! A disk that left shows the empty folder under it, or another disk takes its place. Nothing may
//! be written there then, and no book is missing. The number in the file is also in the database.

use std::{
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    path::Path,
};

use rusqlite::{Connection, Transaction, params};

use super::{Reason, walk};
use crate::{Error, Result, settings};

pub const NAME: &str = ".chapiton-library";
const MAX_SIZE: u64 = 1024;
/// Enough to find one, even if somebody moved many of them.
const MAX_BOOKS: usize = 100;

/// What the database knows about a folder.
#[derive(Debug, Default)]
pub struct Known {
    /// `None` if Chapiton never wrote there.
    pub number: Option<u64>,
    /// The first file of some books that are not missing, and its size. Only read without a number.
    pub books: Vec<(String, i64)>,
}

fn setting(folder: i64) -> String {
    format!("folder.{folder}")
}

pub fn known(c: &Connection, folder: i64) -> Result<Known> {
    let number = settings::get(c, &setting(folder))?;
    if number.is_some() {
        return Ok(Known { number, books: Vec::new() });
    }
    let sql = "select coalesce(file.path, ''), coalesce(file.size, -1) from item
         left join file on file.item_id = item.id and file.position = 0
         where folder_id = ?1 and missing_at is null limit ?2";
    let mut statement = c.prepare_cached(sql)?;
    let books = statement
        .query_map(params![folder, MAX_BOOKS as i64], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(Known { number, books: books.collect::<rusqlite::Result<_>>()? })
}

/// Only after the file is written: a number without a file is a disk that left.
pub fn remember(t: &Transaction, folder: i64, number: Option<u64>) -> Result<()> {
    match number {
        Some(number) => settings::set(t, &setting(folder), &number),
        None => {
            t.execute("delete from setting where key = ?1", [setting(folder)])?;
            Ok(())
        }
    }
}

/// The number that is in this folder, or why it may not be the one that is known.
pub fn look(root: &Path, known: &Known) -> io::Result<std::result::Result<Option<u64>, Reason>> {
    let number = read(root)?;
    let is_there = |(path, size): &(String, i64)| {
        let found = walk::size_and_date(&root.join(path));
        found.is_ok_and(|found| found.is_some_and(|(found, _)| found == *size))
    };
    let is_right = match (known.number, number) {
        (Some(known), number) => number == Some(known),
        (None, _) if known.books.is_empty() => true,
        // It is learned beside a book that is known: an old backup of the database came back, or
        // the folder left its library and returned. Without one it may be the number of another
        // server, or be under a disk that left.
        (None, Some(_)) => known.books.iter().any(is_there),
        (None, None) => walk::has_files(root)?,
    };
    Ok(match is_right {
        true => Ok(number),
        false if number.is_none() && !walk::has_files(root)? => Err(Reason::FolderEmpty),
        false => Err(Reason::FolderUnknown),
    })
}

/// An administrator says that this is the right folder, whatever is in it now. Gives its number,
/// or `None` where nothing can be written: only an empty folder is a doubt there.
pub fn accept(root: &Path) -> Result<Option<u64>> {
    if let Some(number) = read(root)? {
        return Ok(Some(number));
    }
    let path = root.join(NAME);
    let written = match fs::remove_file(&path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
        _ => write(root),
    };
    match written {
        Err(Error::Io(error)) if is_refused(&error) => match walk::has_files(root)? {
            true => Ok(None),
            false if path.is_dir() => Err(Error::Conflict(
                "a folder has the name .chapiton-library here, which Chapiton needs for a file: \
                 remove it, then accept this folder again",
            )),
            false => Err(Error::Conflict(
                "this folder is empty and Chapiton cannot write in it, so its disk may be away: \
                 bring the disk back, or let Chapiton write in this folder and accept it again",
            )),
        },
        number => number.map(Some),
    }
}

/// `None` without a whole number: a power cut may have left the start of one.
fn read(root: &Path) -> io::Result<Option<u64>> {
    use ErrorKind::{InvalidData, NotADirectory, NotFound};
    let (path, mut text) = (root.join(NAME), String::new());
    // Not a link, nor a pipe: opening one may wait for ever.
    let file = fs::symlink_metadata(&path).and_then(|found| match found.is_file() {
        true => File::open(&path),
        false => Err(NotFound.into()),
    });
    match file.and_then(|file| file.take(MAX_SIZE).read_to_string(&mut text)) {
        Ok(_) => Ok(text.split_once('\n').and_then(|(number, _)| number.trim().parse().ok())),
        Err(error) if is_refused(&error) => Ok(None),
        Err(error) => match error.kind() {
            NotFound | NotADirectory | InvalidData => Ok(None),
            _ => Err(error),
        },
    }
}

/// Never in place of a file that is there.
pub fn write(root: &Path) -> Result<u64> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|_| Error::Interrupted)?;
    let number = u64::from_le_bytes(bytes);
    let path = root.join(NAME);
    let mut file = File::create_new(&path)?;
    let words = "Chapiton recognises this library by this file. Please leave it here.";
    let written = writeln!(file, "{number}\n{words}").and_then(|()| file.sync_all());
    if let Err(error) = written {
        // The start of a number would stay until somebody accepts the folder.
        let _ = fs::remove_file(path);
        return Err(error.into());
    }
    // Some shares cannot, and the name is there all the same.
    let _ = File::open(root).and_then(|folder| folder.sync_all());
    Ok(number)
}

/// Linux says the last one for a folder that has the name of the file.
fn is_refused(error: &io::Error) -> bool {
    use ErrorKind::{IsADirectory, PermissionDenied, ReadOnlyFilesystem};
    matches!(error.kind(), PermissionDenied | ReadOnlyFilesystem | IsADirectory)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::{os::unix::fs::symlink, process::Command};

    use super::*;

    #[test]
    fn which_folder_is_the_right_one() {
        let home = tempfile::tempdir().unwrap();
        let folder = |name: &str, number: &str, has_files: bool| {
            let root = home.path().join(name);
            fs::create_dir(&root).unwrap();
            // It says nothing about the disk.
            fs::write(root.join(".hidden"), "").unwrap();
            if !number.is_empty() {
                fs::write(root.join(NAME), number).unwrap();
            }
            if has_files {
                fs::create_dir(root.join("Le Phare")).unwrap();
            }
            root
        };
        let [empty, plain, ours, ours_empty, other, other_empty, cut, not_text] = [
            folder("empty", "", false),
            folder("plain", "", true),
            folder("ours", "7\n", true),
            folder("ours, empty", "7\nwords", false),
            folder("other", "8\n", true),
            folder("other, empty", "8\r\n", false),
            // The start of a number is another number.
            folder("cut", "7", true),
            folder("not text", "seven\n", false),
        ];
        let look = |root: &Path, number, has_books| {
            let books = if has_books { vec![("1.mp3".to_owned(), 3)] } else { Vec::new() };
            look(root, &Known { number, books }).unwrap()
        };
        for has_books in [false, true] {
            // Nothing but the number counts, once there is one.
            for (root, expected) in [
                (&ours, Ok(Some(7))),
                (&ours_empty, Ok(Some(7))),
                (&empty, Err(Reason::FolderEmpty)),
                (&not_text, Err(Reason::FolderEmpty)),
                (&plain, Err(Reason::FolderUnknown)),
                (&other, Err(Reason::FolderUnknown)),
                (&other_empty, Err(Reason::FolderUnknown)),
                (&cut, Err(Reason::FolderUnknown)),
            ] {
                assert_eq!(look(root, Some(7), has_books), expected, "{}", root.display());
            }
            for root in [&plain, &cut] {
                assert_eq!(look(root, None, has_books), Ok(None), "{}", root.display());
            }
        }
        // A number is learned beside a known book, or if there is none.
        for root in [&other, &other_empty] {
            assert_eq!(look(root, None, false), Ok(Some(8)));
            assert_eq!(look(root, None, true), Err(Reason::FolderUnknown));
        }
        fs::write(other.join("1.mp3"), "four").unwrap();
        assert_eq!(look(&other, None, true), Err(Reason::FolderUnknown));
        fs::write(other.join("1.mp3"), "two").unwrap();
        assert_eq!(look(&other, None, true), Ok(Some(8)));
        // Chapiton never wrote there: an empty folder is the only sign.
        assert_eq!(look(&empty, None, false), Ok(None));
        assert_eq!(look(&empty, None, true), Err(Reason::FolderEmpty));
        assert!(super::look(&home.path().join("nowhere"), &Known::default()).unwrap().is_ok());
        for known in [
            Known { number: Some(7), books: Vec::new() },
            Known { number: None, books: vec![("1.mp3".to_owned(), 3)] },
        ] {
            super::look(&home.path().join("nowhere"), &known).unwrap_err();
        }
    }

    #[test]
    fn a_folder_keeps_the_number_that_it_has() {
        let home = tempfile::tempdir().unwrap();
        let first = write(home.path()).unwrap();
        assert_eq!(read(home.path()).unwrap(), Some(first));
        assert_eq!(accept(home.path()).unwrap(), Some(first));
        assert!(write(home.path()).is_err());
        assert_eq!(read(home.path()).unwrap(), Some(first));
        // What a power cut left is replaced.
        for left in [&b""[..], b"12", b"\0\0\0\0", b"\n", b"\xff\xfe7\n"] {
            fs::write(home.path().join(NAME), left).unwrap();
            let next = accept(home.path()).unwrap();
            assert!(next.is_some() && next != Some(first), "{left:?}");
            assert_eq!(read(home.path()).unwrap(), next);
        }
        assert!(matches!(accept(&home.path().join("nowhere")), Err(Error::Io(_))));
    }

    #[test]
    fn only_a_file_has_a_number() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join(NAME);
        fs::write(home.path().join("number"), "7\n").unwrap();
        let link = |to: &str| symlink(to, &path).unwrap();
        let pipe = || assert!(Command::new("mkfifo").arg(&path).status().unwrap().success());
        let all: [&dyn Fn(); 3] = [&|| link(NAME), &|| link("number"), &pipe];
        for put in all {
            put();
            assert_eq!(read(home.path()).unwrap(), None);
            assert!(accept(home.path()).unwrap().is_some());
            fs::remove_file(&path).unwrap();
        }
        // Nobody takes it away, so the library stays without a number.
        fs::create_dir(&path).unwrap();
        assert_eq!(accept(home.path()).unwrap(), None);
        assert!(path.is_dir());
        // The disk is there: only this folder has to go.
        fs::remove_file(home.path().join("number")).unwrap();
        let error = accept(home.path()).unwrap_err().to_string();
        assert!(error.contains(NAME) && error.contains("remove"), "{error}");
        assert!(!error.contains("away"), "{error}");
        fs::remove_dir(&path).unwrap();
        assert!(accept(home.path()).unwrap().is_some());
    }
}
