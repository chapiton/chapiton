//! What is in a downloaded folder. Strangers made it: only plain files count, and nothing is
//! opened here.

use std::{
    fs,
    path::{Path, PathBuf},
};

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

pub struct Found {
    pub source: PathBuf,
    /// Its path is relative to the downloaded folder.
    pub file: File,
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
    let kind = fs::symlink_metadata(source)?.file_type();
    if kind.is_file() {
        let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
        download.add(source.to_owned(), name)?;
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
            if kind.is_file() {
                download.add(entry.path(), path)?;
            } else if kind.is_dir() && !walk::is_ignored(self::name(&path)) {
                folders.push((entry.path(), path));
            }
        }
    }
    Ok(Some(download))
}

impl Download {
    fn add(&mut self, source: PathBuf, path: String) -> Result<()> {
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
        let disc = parent(&path).split('/').find_map(names::disc);
        let Some((size, modified_at)) = walk::size_and_date(&source)? else {
            return Err(CHANGED);
        };
        list.push(Found { source, file: File { path, size, modified_at, disc } });
        Ok(())
    }
}

pub const CHANGED: Error = Error::Conflict("the downloaded files changed while they were read");
