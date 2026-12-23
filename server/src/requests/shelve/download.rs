//! What is in a downloaded folder. Strangers made it: only plain files count, and nothing is
//! opened here.

use std::{
    fs, io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use super::step;
use crate::{
    Error, Result,
    catalog::{extension, mime},
    jobs::Stop,
    scan::{
        audio, names,
        walk::{self, File},
    },
};

/// Files and folders. More is not a book.
const MAX_ENTRIES: usize = 10_000;

#[derive(Default)]
pub struct Download {
    pub sounds: Vec<Found>,
    pub pictures: Vec<Found>,
    /// There is sound that no browser plays.
    pub has_unplayable: bool,
}

/// A file as it was when it was found. What is read, copied or linked later is this very file, and
/// not another one that took its place: whoever shares the folder could otherwise make the library
/// show any file of this machine.
///
/// What remains: somebody who changes a folder for a link and back, between two of these checks.
pub struct Found {
    pub source: PathBuf,
    /// The real path of the download, without any link. The one of the file is below it.
    root: Arc<Path>,
    /// Its path is relative to the downloaded folder.
    pub file: File,
    /// The number of its disk, and its number on this disk.
    place: (u64, u64),
}

/// Refuses a link, and does not wait for what a pipe may say.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const PLAIN: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK;
/// The same values, without the library that knows them.
#[cfg(target_os = "macos")]
const PLAIN: i32 = 0x100 | 0x4;
/// There, only the place of the file tells that it is another one.
#[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos")))]
const PLAIN: i32 = 0;

impl Found {
    pub fn new(source: PathBuf, path: String, root: Arc<Path>) -> Result<Self> {
        let metadata = fs::symlink_metadata(&source)?;
        let file = File {
            disc: parent(&path).split('/').find_map(names::disc),
            path,
            size: metadata.len() as i64,
            modified_at: walk::modified_at(&metadata),
        };
        let found = Self { source, root, file, place: (metadata.dev(), metadata.ino()) };
        if metadata.is_file() { Ok(found) } else { Err(CHANGED) }
    }

    pub fn is(&self, metadata: &fs::Metadata) -> bool {
        metadata.is_file()
            && self.place == (metadata.dev(), metadata.ino())
            && self.file.size == metadata.len() as i64
            && self.file.modified_at == walk::modified_at(metadata)
    }

    /// Not so if a folder of its path became a link to somewhere else.
    pub fn is_inside(&self) -> io::Result<bool> {
        Ok(fs::canonicalize(&self.source)?.starts_with(&self.root))
    }

    pub fn open(&self) -> Result<fs::File> {
        let file = fs::File::options().read(true).custom_flags(PLAIN).open(&self.source)?;
        if self.is(&file.metadata()?) && self.is_inside()? { Ok(file) } else { Err(CHANGED) }
    }
}

/// The last part of a path.
pub fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The folder itself, or the one of the whole book if it holds a disc.
pub fn without_disc(mut folder: &str) -> &str {
    while names::disc(name(folder)).is_some() {
        folder = parent(folder);
    }
    folder
}

pub fn without_extension(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// `None` if there are too many files for one book.
pub fn read(source: &Path, stop: &Stop) -> Result<Option<Download>> {
    let mut download = Download::default();
    let root: Arc<Path> = fs::canonicalize(source)?.into();
    let kind = fs::symlink_metadata(source)?.file_type();
    if kind.is_file() {
        let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
        download.add(source.to_owned(), name, &root)?;
    }
    let mut folders = Vec::new();
    if kind.is_dir() {
        folders.push((source.to_owned(), String::new()));
    }
    let mut entries = 0;
    while let Some((folder, path)) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            stop.check()?;
            entries += 1;
            if entries > MAX_ENTRIES {
                return Ok(None);
            }
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = if path.is_empty() { name } else { format!("{path}/{name}") };
            // Not followed: a link is neither of them.
            let kind = entry.file_type()?;
            step();
            if kind.is_file() {
                download.add(entry.path(), path, &root)?;
            } else if kind.is_dir() && !walk::is_ignored(self::name(&path)) {
                folders.push((entry.path(), path));
            }
        }
    }
    Ok(Some(download))
}

impl Download {
    fn add(&mut self, source: PathBuf, path: String, root: &Arc<Path>) -> Result<()> {
        let name = name(&path);
        if walk::is_ignored(name) {
            let is_sound = mime(without_extension(name)).is_some();
            if is_sound && !name.starts_with('.') {
                // "01.mp3.part": the program that downloads was not done.
                return Err(Error::Conflict("a downloaded file is not complete yet"));
            }
            return Ok(());
        }
        self.has_unplayable |= audio::is_unplayable(name);
        let list = if mime(name).is_some() {
            &mut self.sounds
        } else if walk::PICTURE_TYPES.contains(&extension(name).as_str()) {
            &mut self.pictures
        } else {
            return Ok(());
        };
        let found = Found::new(source, path, Arc::clone(root))?;
        // Left out like any other link.
        if found.is_inside()? {
            list.push(found);
        }
        Ok(())
    }
}

pub const CHANGED: Error = Error::Conflict("the downloaded files changed while they were read");

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::{os::unix::fs::symlink, process::Command};

    use tempfile::TempDir;

    use super::*;

    /// What takes the place of a file, or of its folder.
    type Change = fn(&Path);

    #[test]
    fn the_very_file_or_nothing() {
        let same: Change = |_| {};
        let written: Change = |dir| fs::write(dir.join("in/a/1.mp3"), "longer").unwrap();
        let other: Change = |dir| {
            let [old, new] = ["in/a/1.mp3", "in/new"].map(|path| dir.join(path));
            fs::write(&new, "wrong").unwrap();
            let date = fs::metadata(&old).unwrap().modified().unwrap();
            fs::File::open(&new).unwrap().set_modified(date).unwrap();
            fs::rename(new, old).unwrap();
        };
        let link: Change = |dir| {
            fs::rename(dir.join("in/a/1.mp3"), dir.join("in/a/2.mp3")).unwrap();
            symlink("2.mp3", dir.join("in/a/1.mp3")).unwrap();
        };
        let folder: Change = |dir| {
            fs::rename(dir.join("in/a"), dir.join("out")).unwrap();
            symlink("../out", dir.join("in/a")).unwrap();
        };
        // Opening it would wait for ever.
        let pipe: Change = |dir| {
            fs::remove_file(dir.join("in/a/1.mp3")).unwrap();
            assert!(Command::new("mkfifo").arg(dir.join("in/a/1.mp3")).status().unwrap().success());
        };
        for (index, change) in [same, written, other, link, folder, pipe].into_iter().enumerate() {
            let dir = TempDir::new().unwrap();
            let file = dir.path().join("in/a/1.mp3");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "right").unwrap();
            let found = read(&dir.path().join("in"), &Stop::default()).unwrap().unwrap().sounds;
            change(dir.path());
            assert_eq!(found[0].open().is_ok(), index == 0, "{index}");
        }
    }
}
