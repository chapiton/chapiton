//! Goes through the folders of a library, one at a time, and says which files
//! are there. It opens none of them.

use std::{
    collections::HashSet,
    fs::{self, DirEntry, Metadata},
    io,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use sha2::{Digest, Sha256};

use super::{Problem, Reason, audio, names};
use crate::{Result, catalog::mime, jobs::Stop, text};

/// Not for people: thumbnails, bins and the like of file servers and systems.
const IGNORED: [&str; 7] = [
    "@eadir",
    "@recycle",
    "#recycle",
    "#snapshot",
    "$recycle.bin",
    "lost+found",
    "system volume information",
];
/// Files that another program is still writing.
const UNFINISHED: [&str; 6] = [".tmp", ".part", ".partial", ".!qb", ".crdownload", ".download"];
/// Watching a folder costs memory. If a library has more, those that only hold
/// one book are not watched: the regular scan is enough for them.
pub const MAX_WATCHED: usize = 2000;
/// A library that is all wrong must not fill the memory with reasons.
const MAX_PROBLEMS: usize = 1000;
/// The best one first.
const PICTURES: [&str; 3] = ["cover", "folder", "front"];
pub const PICTURE_TYPES: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

pub struct File {
    /// Relative to the library folder.
    pub path: String,
    pub size: i64,
    pub modified_at: i64,
    /// The number of the disc whose folder it is in.
    pub disc: Option<u16>,
}

/// The files that make one book, or nothing if there is no sound.
#[derive(Default)]
pub struct Book {
    /// Its folder, or its only file, relative to the library folder.
    pub path: String,
    /// In the order of their names, disc after disc.
    pub sounds: Vec<File>,
    pub json: Option<File>,
    pub picture: Option<File>,
    /// When a file last came or left, in its folder or in those of its discs.
    /// Programs that copy a book often keep the dates of the files.
    pub changed_at: i64,
}

impl Book {
    /// Each file as a book of its own.
    pub fn split(self) -> impl Iterator<Item = Self> {
        self.sounds.into_iter().map(move |file| Self {
            path: file.path.clone(),
            sounds: vec![file],
            changed_at: self.changed_at,
            ..Self::default()
        })
    }

    /// The one that must be read to find this book again.
    pub fn folder(&self) -> &str {
        match &self.sounds[..] {
            [only] if only.path == self.path => {
                self.path.rsplit_once('/').map_or("", |(folder, _)| folder)
            }
            _ => &self.path,
        }
    }

    fn files(&self) -> impl Iterator<Item = &File> {
        self.sounds.iter().chain(&self.json).chain(&self.picture)
    }

    pub fn size(&self) -> i64 {
        self.sounds.iter().map(|file| file.size).sum()
    }

    /// Something was written there a moment ago: more is probably coming.
    pub fn is_recent(&self, now: i64, quiet_ms: i64) -> bool {
        let mut dates = self.files().map(|file| file.modified_at).chain([self.changed_at]);
        dates.any(|date| (now - date).abs() < quiet_ms)
    }

    /// Names, sizes and dates. Names are relative to the book: moving it does
    /// not change it.
    pub fn fingerprint(&self) -> [u8; 32] {
        fingerprint(&self.path, self.files())
    }
}

impl File {
    /// As a book of its own.
    pub fn fingerprint(&self) -> [u8; 32] {
        fingerprint(&self.path, std::iter::once(self))
    }
}

fn fingerprint<'a>(book: &str, files: impl Iterator<Item = &'a File>) -> [u8; 32] {
    let mut hash = Sha256::new();
    for file in files {
        hash.update(file.path.strip_prefix(book).unwrap_or_default());
        hash.update([0]);
        hash.update(file.size.to_le_bytes());
        hash.update(file.modified_at.to_le_bytes());
    }
    hash.finalize().into()
}

pub struct Walk {
    root: PathBuf,
    /// The root without any link in its path.
    real: PathBuf,
    /// The folder where the server keeps its own files, without any link.
    data_dir: PathBuf,
    /// Folders that remain, the next one last.
    pending: Vec<String>,
    /// Where the links that were followed lead.
    followed: HashSet<PathBuf>,
    pub problems: Vec<Problem>,
    /// Folders that could not be read: nobody knows what is in them now.
    pub unreadable: Vec<String>,
    /// Folders that hold other folders: new books come there.
    pub shelves: Vec<PathBuf>,
    /// The other ones, as many as can be watched.
    pub leaves: Vec<PathBuf>,
    /// Nothing at all in the root.
    pub is_empty: bool,
}

impl Walk {
    /// Reads one more folder. `None` when there is none left.
    pub fn next(&mut self, stop: &Stop) -> Result<Option<Book>> {
        let Some(path) = self.pending.pop() else { return Ok(None) };
        let mut book = Book { path: path.clone(), ..Book::default() };
        let mut best = (u8::MAX, usize::MAX);
        let first = self.pending.len();
        let read = self.read(&path, None, &mut book, &mut best, stop);
        // Giving up says nothing about the folder.
        stop.check()?;
        if read.is_err() {
            // A folder read in part would look like a book that lost files.
            self.problem(&path, Reason::FolderUnreadable);
            self.unreadable.push(path.clone());
            book = Book { path, ..Book::default() };
        }
        // What is beside the books of the library has nothing to do with them.
        if book.path.is_empty() {
            book.changed_at = 0;
        }
        self.pending[first..].sort_unstable_by(|a, b| b.cmp(a));
        // "Le Phare.mp3" comes before "Le Phare 2.mp3".
        let name = |path: &str| text::natural(path.rsplit_once('.').map_or(path, |(name, _)| name));
        book.sounds.sort_by_cached_key(|file| (file.disc, name(&file.path)));
        Ok(Some(book))
    }

    /// `start` is the path of one book, empty for all of them.
    pub fn new(root: &Path, start: &str, data_dir: &Path) -> io::Result<Self> {
        let real = fs::canonicalize(root)?;
        let data_dir = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_owned());
        // It was elsewhere when it was added to the library.
        if real.starts_with(&data_dir) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let is_empty = !has_files(&real)?;
        let mut walk = Self {
            root: root.to_owned(),
            real,
            data_dir,
            pending: Vec::new(),
            followed: HashSet::new(),
            problems: Vec::new(),
            unreadable: Vec::new(),
            shelves: Vec::new(),
            leaves: Vec::new(),
            is_empty,
        };
        match fs::canonicalize(root.join(start)) {
            Ok(first) if first.starts_with(&walk.real) => {
                let folder = start.rsplit_once('/').map_or("", |(folder, _)| folder);
                walk.pending.push(if first.is_dir() { start } else { folder }.to_owned());
            }
            Ok(_) => walk.problem(start, Reason::LinkOutside),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        Ok(walk)
    }

    /// How many folders of the first level remain.
    pub fn remaining(&self) -> usize {
        self.pending.iter().filter(|path| !path.contains('/')).count()
    }

    fn read(
        &mut self,
        folder: &str,
        disc: Option<u16>,
        book: &mut Book,
        best: &mut (u8, usize),
        stop: &Stop,
    ) -> io::Result<()> {
        let place = self.root.join(folder);
        book.changed_at = book.changed_at.max(modified_at(&fs::metadata(&place)?));
        let pending = self.pending.len();
        let entries = fs::read_dir(&place)?.collect::<io::Result<Vec<_>>>()?;
        let mut entries: Vec<_> =
            entries.into_iter().map(|entry| (entry.file_name(), entry)).collect();
        // In order, so that two scans find the same thing.
        entries.sort_unstable_by(|(a, _), (b, _)| a.cmp(b));
        for (name, entry) in entries {
            // Thousands of books may be side by side on a slow share.
            stop.check().map_err(io::Error::other)?;
            let Some(name) = name.to_str() else {
                let path = Path::new(folder).join(&name);
                self.problem(&path.to_string_lossy(), Reason::NameNotUtf8);
                continue;
            };
            if is_ignored(name) {
                continue;
            }
            let path = if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") };
            let Some(is_folder) = self.is_folder(&entry, name, &path)? else { continue };
            if is_folder {
                match names::disc(name).filter(|_| !folder.is_empty()) {
                    Some(number) => self.read(&path, disc.or(Some(number)), book, best, stop)?,
                    None => self.pending.push(path),
                }
                continue;
            }
            let picture = picture_rank(name).map(|rank| (u8::from(disc.is_some()), rank));
            let is_json = name == "metadata.json" && disc.is_none();
            let is_sound = mime(name).is_some();
            if audio::is_unplayable(name) {
                self.problem(&path, Reason::FormatNotSupported);
            }
            if !is_sound && !is_json && picture.is_none_or(|picture| picture >= *best) {
                continue;
            }
            // Not `entry.metadata()`, which does not follow links.
            let metadata = match fs::metadata(self.root.join(&path)) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            if metadata.len() == 0 {
                continue;
            }
            let file = File {
                path,
                size: metadata.len() as i64,
                modified_at: modified_at(&metadata),
                disc,
            };
            if is_sound {
                book.sounds.push(file);
            } else if is_json {
                book.json = Some(file);
            } else if let Some(picture) = picture {
                *best = picture;
                book.picture = Some(file);
            }
        }
        let is_shelf = folder.is_empty() || self.pending.len() > pending;
        let folders = if is_shelf { &mut self.shelves } else { &mut self.leaves };
        if folders.len() <= MAX_WATCHED {
            folders.push(place);
        }
        Ok(())
    }

    /// `None` for what must be left alone. An error is about the whole folder:
    /// nobody knows what it holds.
    fn is_folder(&mut self, entry: &DirEntry, name: &str, path: &str) -> io::Result<Option<bool>> {
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            // It left a moment ago.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if !kind.is_symlink() {
            let is_book = !kind.is_dir() || !self.is_ours(entry, name);
            return Ok(is_book.then(|| kind.is_dir()));
        }
        let target = match fs::canonicalize(entry.path()) {
            Ok(target) => target,
            Err(error) if is_broken(&error) => {
                self.problem(path, Reason::BrokenLink);
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let is_folder = target.is_dir();
        let Ok(inside) = target.strip_prefix(&self.real) else {
            // Files are only sent from below the folders of the library.
            if is_folder || is_wanted(name) {
                self.problem(path, Reason::LinkOutside);
            }
            return Ok(None);
        };
        let is_ours = target.starts_with(&self.data_dir);
        if !is_folder {
            return Ok((!is_ours).then_some(false));
        }
        // What is in the library is found without the link, unless it is in a
        // folder that nobody looks into. Once: links may go round in circles.
        let is_hidden = inside.iter().any(|name| is_ignored(&name.to_string_lossy()));
        let is_known = self.followed.iter().any(|known| target.starts_with(known));
        Ok((is_hidden && !is_known && !is_ours && self.followed.insert(target)).then_some(true))
    }

    /// The covers and the backups of the server are not books.
    fn is_ours(&self, entry: &DirEntry, name: &str) -> bool {
        // Only a folder that has the right name is worth asking the disk.
        self.data_dir.file_name().is_some_and(|ours| ours.eq_ignore_ascii_case(name))
            && fs::canonicalize(entry.path()).is_ok_and(|real| real == self.data_dir)
    }

    fn problem(&mut self, path: &str, reason: Reason) {
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(Problem::new(&self.root, path, reason));
        }
    }
}

/// Whether a link leads nowhere, whoever asks and whenever. The other errors
/// come from the disk.
fn is_broken(error: &io::Error) -> bool {
    // ELOOP has no name in the standard library yet.
    let circle = if cfg!(target_os = "linux") { 40 } else { 62 };
    let kinds = [
        io::ErrorKind::NotFound,
        io::ErrorKind::NotADirectory,
        io::ErrorKind::PermissionDenied,
        io::ErrorKind::InvalidFilename,
    ];
    kinds.contains(&error.kind()) || error.raw_os_error() == Some(circle)
}

/// `false` when a disk is not mounted there.
pub fn has_files(folder: &Path) -> io::Result<bool> {
    Ok(fs::read_dir(folder)?
        .any(|entry| entry.is_ok_and(|e| !is_ignored(&e.file_name().to_string_lossy()))))
}

/// `None` if there is no such file.
pub fn size_and_date(file: &Path) -> io::Result<Option<(i64, i64)>> {
    match fs::metadata(file) {
        Ok(metadata) => Ok(Some((metadata.len() as i64, modified_at(&metadata)))),
        // The second one is a file that took the place of a folder.
        Err(error) => match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Ok(None),
            _ => Err(error),
        },
    }
}

/// Not `true` for a folder whose name only starts the same.
pub fn is_inside(path: &str, folder: &str) -> bool {
    folder.is_empty()
        || path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub fn is_ignored(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with('.')
        || IGNORED.contains(&lower.as_str())
        || UNFINISHED.iter().any(|end| lower.ends_with(end))
}

fn is_wanted(name: &str) -> bool {
    name == "metadata.json" || mime(name).is_some() || picture_rank(name).is_some()
}

pub fn picture_rank(name: &str) -> Option<usize> {
    let lower = name.to_ascii_lowercase();
    let (stem, extension) = lower.rsplit_once('.')?;
    PICTURE_TYPES.contains(&extension).then_some(())?;
    PICTURES.iter().position(|known| *known == stem)
}

pub fn modified_at(metadata: &Metadata) -> i64 {
    let Ok(date) = metadata.modified() else { return 0 };
    match date.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_millis() as i64,
        Err(before) => -(before.duration().as_millis() as i64),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_disk_that_fails_is_no_broken_link() {
        let home = tempfile::tempdir().unwrap();
        let at = |name: &str| home.path().join(name);
        fs::write(at("file"), "").unwrap();
        for to in ["nowhere", "file/inside", "link", &"a".repeat(300)] {
            symlink(at(to), at("link")).unwrap();
            assert!(is_broken(&fs::canonicalize(at("link")).unwrap_err()), "{to}");
            fs::remove_file(at("link")).unwrap();
        }
        // What a share answers when its server is away.
        for number in [5, 70, 116] {
            assert!(!is_broken(&io::Error::from_raw_os_error(number)), "{number}");
        }
    }
}
