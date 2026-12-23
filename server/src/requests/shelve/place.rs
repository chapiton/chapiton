//! Where a book goes in the library, and how it appears there at once.
//!
//! A file of the library may be the second name of a downloaded one, which somebody shares. So a
//! file that is there is never opened to be written, and never gets another date or other rights.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, ErrorKind, Read, Seek, Write},
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use super::{
    check::Files,
    download::{CHANGED, Found, name, without_extension},
    step,
};
use crate::{
    Error, Result,
    catalog::{extension, mime},
    jobs::Stop,
    metadata::Metadata,
    scan::{json, names, walk},
    text,
};

/// Of one name, in bytes. Some encrypted disks stop at 143, and a number may be added.
const MAX_NAME: usize = 110;
/// Folders that may have the name of the book already.
const MAX_SAME: usize = 9;
/// Copied between two looks at `Stop`.
const PIECE: u64 = 8 * 1024 * 1024;
/// Left free for the others: the database may be on the same disk.
const ROOM: u64 = 256 * 1024 * 1024;

pub struct Place {
    root: PathBuf,
    /// The one of the author, then the one of the series.
    folders: Vec<String>,
    /// Of the book.
    name: String,
    /// Where it is made ready, beside its place. No scan looks there.
    hidden: PathBuf,
}

impl Place {
    /// `Author/Series/02 - Title` or `Author/Title`, as `names::read` understands them.
    pub fn new(root: &Path, book: &Metadata) -> Result<Self> {
        let authors = names::writers(book.authors.clone());
        let author = authors.iter().find_map(|name| folder_name(name));
        let series = book.series.first().filter(|_| author.is_some());
        let series = series.and_then(|series| Some((folder_name(&series.name)?, &series.number)));
        let number = series.as_ref().and_then(|(_, number)| plain_number(number));

        let (mut parent, mut folders) = (root.to_owned(), Vec::new());
        for name in author.into_iter().chain(series.map(|(name, _)| name)) {
            if let Some(name) = shelf(&parent, name)? {
                parent.push(&name);
                folders.push(name);
            }
        }
        let asin = book.asin.as_deref().unwrap_or_default();
        let title = clean(&book.title).or_else(|| clean(asin)).unwrap_or_else(|| "_".to_owned());
        let name = visible(match number {
            Some(number) => format!("{number} - {title}"),
            None => title,
        });
        // Two books may have one name, and each has its own hidden folder.
        let hash = Sha256::digest(serde_json::to_vec(&(asin, &book.title, &book.authors))?);
        let hash = hash[..8].iter().fold(0_u64, |hash, &byte| hash << 8 | u64::from(byte));
        let hidden = parent.join(format!(".chapiton-{hash:016x}"));
        Ok(Self { root: root.to_owned(), folders, name, hidden })
    }

    /// Removes what a run that was cut left behind.
    pub fn clean(&self) -> Result<()> {
        step();
        match fs::remove_dir_all(&self.hidden) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// The names that the folder of the book may have.
    fn names(&self) -> impl Iterator<Item = String> {
        let others = (2..=MAX_SAME).map(|number| format!("{} ({number})", self.name));
        std::iter::once(self.name.clone()).chain(others)
    }

    /// Relative to the folder of the library.
    fn path(&self, name: &str) -> String {
        self.folders.iter().map(String::as_str).chain([name]).collect::<Vec<_>>().join("/")
    }

    /// The folder that this very book got already, by a run that was cut just after.
    pub fn find(&self, files: &Files, book: &Metadata) -> Result<Option<String>> {
        for name in self.names() {
            let path = self.path(&name);
            let folder = self.root.join(&path);
            let known = match json::read(&folder.join(METADATA)) {
                Ok(json) => json.metadata,
                Err(Error::Io(error)) if is_of_the_disk(&error) => return Err(error.into()),
                Err(_) => continue,
            };
            if !is_same_book(&known, book) {
                continue;
            }
            let mut is_whole = true;
            for (sound, name) in files.sounds.iter().zip(file_names(&files.sounds)) {
                let there = walk::size_and_date(&folder.join(name))?;
                is_whole &= there.is_some_and(|(size, _)| size == sound.file.size);
            }
            if is_whole {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    /// Puts the files there, and gives the path of their folder.
    pub fn put(&self, files: &Files, book: &Metadata, stop: &Stop) -> Result<String> {
        let mut made = Vec::new();
        let path = self
            .make_folders(&mut made)
            .and_then(|()| self.fill(files, book, stop))
            .and_then(|()| self.show());
        if path.is_err() {
            // The next run would do it, but there may be none, and the disk may be full.
            let _ = self.clean();
            for folder in made.iter().rev() {
                // Only if it is empty.
                let _ = fs::remove_dir(folder);
            }
        }
        path
    }

    fn make_folders(&self, made: &mut Vec<PathBuf>) -> Result<()> {
        let mut folder = self.root.clone();
        for name in &self.folders {
            folder.push(name);
            step();
            match fs::create_dir(&folder) {
                Ok(()) => made.push(folder.clone()),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        step();
        Ok(fs::create_dir(&self.hidden)?)
    }

    fn fill(&self, files: &Files, book: &Metadata, stop: &Stop) -> Result<()> {
        let mut left: i64 = files.sounds.iter().map(|sound| sound.file.size).sum();
        let mut has_room = false;
        for (sound, name) in files.sounds.iter().zip(file_names(&files.sounds)) {
            stop.check()?;
            let target = self.hidden.join(name);
            if !link(sound, &target)? {
                // It is another disk, or one that has no links.
                if !has_room {
                    check_room(&self.hidden, left.unsigned_abs())?;
                    has_room = true;
                }
                copy(sound, &sound.open()?, &target, stop)?;
            }
            left -= sound.file.size;
        }
        if let Some(cover) = &files.cover {
            // Never linked: a person may put another picture in its place.
            copy(&cover.found, &cover.file, &self.hidden.join(cover.name), stop)?;
        }
        step();
        let mut json = File::create_new(self.hidden.join(METADATA))?;
        json.write_all(&describe(book)?)?;
        json.sync_all()?;
        sync(&self.hidden);
        Ok(())
    }

    /// One rename makes the book appear, under a name that nothing has.
    fn show(&self) -> Result<String> {
        let parent = self.root.join(self.folders.join("/"));
        let mut taken = HashSet::new();
        for entry in fs::read_dir(&parent)? {
            // Many disks and shares see one name in "ÉTÉ" and "été".
            taken.insert(text::fold(&entry?.file_name().to_string_lossy()));
        }
        let mut names = self.names();
        let name = names
            .find(|name| !taken.contains(&text::fold(name)))
            .ok_or(Error::Conflict("too many folders of the library have the name of this book"))?;
        step();
        // It fails if a book came there meanwhile.
        fs::rename(&self.hidden, parent.join(&name))?;
        step();
        for folder in parent.ancestors().take_while(|folder| folder.starts_with(&self.root)) {
            sync(folder);
        }
        Ok(self.path(&name))
    }
}

const METADATA: &str = "metadata.json";

fn is_same_book(known: &Metadata, book: &Metadata) -> bool {
    let asin = |book: &Metadata| book.asin.as_deref().unwrap_or_default().trim().to_uppercase();
    let has_same_title = text::key(&known.title) == text::key(&book.title);
    asin(known) == asin(book) && (has_same_title || !asin(book).is_empty())
}

/// Not the ones that only say that there is no such file.
fn is_of_the_disk(error: &io::Error) -> bool {
    use ErrorKind::{InvalidData, IsADirectory, NotADirectory, NotFound};
    !matches!(error.kind(), NotFound | NotADirectory | IsADirectory | InvalidData)
}

/// Gives a second name to a file. `false` if the disk refuses, or if another file took its place.
fn link(sound: &Found, target: &Path) -> io::Result<bool> {
    step();
    #[cfg(test)]
    if sound.source.iter().any(|name| name == "other disk") {
        return Ok(false);
    }
    if fs::hard_link(&sound.source, target).is_err() {
        return Ok(false);
    }
    // What was linked is what was checked.
    if sound.is(&fs::symlink_metadata(target)?) && sound.is_inside()? {
        return Ok(true);
    }
    fs::remove_file(target)?;
    Ok(false)
}

/// `from` is this file, open.
fn copy(found: &Found, mut from: &File, target: &Path, stop: &Stop) -> Result<()> {
    from.rewind()?;
    // Refuses a file that is there: it may be the second name of a downloaded one.
    let mut to = File::create_new(target)?;
    let mut copied = 0;
    loop {
        stop.check()?;
        step();
        match io::copy(&mut from.take(PIECE), &mut to)? {
            0 => break,
            piece => copied += piece,
        }
    }
    // Nobody wrote in it meanwhile.
    if copied != found.file.size.unsigned_abs() || !found.is(&from.metadata()?) {
        return Err(CHANGED);
    }
    Ok(to.sync_all()?)
}

/// Writes the names of a folder on the disk. Some shares cannot, and the names are there all the
/// same.
fn sync(folder: &Path) {
    let _ = File::open(folder).and_then(|folder| folder.sync_all());
}

fn check_room(folder: &Path, needed: u64) -> Result<()> {
    match free_space(folder) {
        Some(free) if free < needed.saturating_add(ROOM) => Err(Error::DiskFull),
        _ => Ok(()),
    }
}

/// `None` if the system does not say it. The copy then fails by itself on a full disk.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn free_space(folder: &Path) -> Option<u64> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let folder = CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut disk = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: the path ends with a zero, and `disk` is only read if the call filled it.
    let disk = unsafe {
        if libc::statvfs(folder.as_ptr(), disk.as_mut_ptr()) != 0 {
            return None;
        }
        disk.assume_init()
    };
    disk.f_bavail.checked_mul(disk.f_frsize)
}

#[cfg(not(target_os = "linux"))]
fn free_space(_folder: &Path) -> Option<u64> {
    None
}

/// What the catalogue says, as `scan::json` reads it.
fn describe(book: &Metadata) -> Result<Vec<u8>> {
    let series = book
        .series
        .iter()
        .map(|volume| serde_json::json!({ "name": volume.name, "sequence": volume.number }));
    let all = serde_json::json!({
        "title": book.title,
        "subtitle": book.subtitle,
        "authors": book.authors,
        "narrators": book.narrators,
        "series": series.collect::<Vec<_>>(),
        "genres": book.genres,
        "publishedYear": book.year.map(|year| year.to_string()),
        "publisher": book.publisher,
        "description": book.description,
        "isbn": book.isbn,
        "asin": book.asin,
        "language": book.language,
    });
    Ok(serde_json::to_vec_pretty(&all)?)
}

/// The names of the audio files in the folder of the book. Those that they have, if the scan then
/// finds them in this order, else with a number in front.
fn file_names(sounds: &[Found]) -> Vec<String> {
    let stem = |sound: &Found| clean(without_extension(name(&sound.file.path)));
    let stems: Vec<_> = sounds.iter().map(stem).collect();
    let is_in_order = stems.windows(2).all(|pair| match pair {
        [Some(a), Some(b)] => text::natural(a) < text::natural(b),
        _ => false,
    });
    let digits = sounds.len().to_string().len().max(2);
    let named = stems.into_iter().enumerate().map(|(index, stem)| match stem {
        Some(stem) if is_in_order => stem,
        Some(stem) => format!("{:0digits$} - {stem}", index + 1),
        None => format!("{:0digits$}", index + 1),
    });
    let end = |sound: &Found| extension(&sound.file.path);
    named.zip(sounds).map(|(stem, sound)| format!("{stem}.{}", end(sound))).collect()
}

/// The folder of this person or of this series, which may be there under a name that is written in
/// another way. `None` if a link, a file or a book has this name: nothing goes inside a book.
fn shelf(parent: &Path, name: String) -> Result<Option<String>> {
    let entries = match fs::read_dir(parent) {
        // It will be made.
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Some(name)),
        entries => entries?,
    };
    let mut same = Vec::new();
    for entry in entries {
        let entry = entry?;
        let known = entry.file_name().to_string_lossy().into_owned();
        if text::key(&known) == text::key(&name) && !walk::is_ignored(&known) {
            // The very same name first.
            same.push((known != name, known, entry.file_type()?.is_dir()));
        }
    }
    let Some((_, known, is_folder)) = same.into_iter().min() else { return Ok(Some(name)) };
    Ok(if is_folder && !is_book(&parent.join(&known))? { Some(known) } else { None })
}

fn is_book(folder: &Path) -> Result<bool> {
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !walk::is_ignored(&name) && (mime(&name).is_some() || names::disc(&name).is_some()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Two digits, so that every program sorts the volumes. `None` if it is not only a number.
fn plain_number(number: &str) -> Option<String> {
    let (whole, rest) = number.split_once(['.', ',']).unwrap_or((number, "0"));
    let is_number = |part: &str| {
        (1..=4).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    let is_plain = is_number(whole) && is_number(rest);
    is_plain.then(|| format!("{}{number}", if whole.len() == 1 { "0" } else { "" }))
}

fn folder_name(text: &str) -> Option<String> {
    clean(text).map(visible)
}

/// Some names are a disc for the scan, or say that there is nothing to see.
fn visible(name: String) -> String {
    let is_special = walk::is_ignored(&name) || names::disc(&name).is_some();
    if is_special { format!("_{name}_") } else { name }
}

/// A name that every system and every share accepts. `None` if nothing is left of it.
fn clean(text: &str) -> Option<String> {
    let is_refused = |c: char| {
        // The last ones are not seen, or turn the rest of the name around.
        c.is_control()
            || "<>:\"/\\|?*".contains(c)
            || matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}')
            || matches!(c, '\u{2066}'..='\u{2069}' | '\u{feff}')
    };
    let text: String = text.nfc().map(|c| if is_refused(c) { ' ' } else { c }).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Hidden with a dot at the start. Windows removes those at the end.
    let ends = [' ', '.'];
    let text = text.trim_matches(ends);
    let mut name = &text[..text.floor_char_boundary(MAX_NAME)];
    if name.len() < text.len() {
        name = name.rsplit_once(' ').map_or(name, |(whole_words, _)| whole_words);
    }
    let name = name.trim_end_matches(ends);
    if is_device(name) {
        return Some(format!("_{name}_"));
    }
    (!name.is_empty()).then(|| name.to_owned())
}

/// Windows keeps these names for itself, whatever comes after a dot.
fn is_device(name: &str) -> bool {
    let name = name.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let is_port = |port: &str| {
        let number = name.strip_prefix(port).unwrap_or_default();
        number.chars().count() == 1 && number.contains(|c| "0123456789¹²³".contains(c))
    };
    matches!(&*name, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || is_port("COM")
        || is_port("LPT")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use tempfile::TempDir;

    use super::{super::download, *};
    use crate::metadata::Volume;

    /// Other systems find it out while they copy.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copy_that_has_no_room_does_not_begin() {
        let dir = TempDir::new().unwrap();
        assert!(free_space(dir.path()).is_some());
        assert!(matches!(check_room(dir.path(), u64::MAX), Err(Error::DiskFull)));
    }

    #[test]
    fn two_recordings_of_a_title_are_two_books() {
        let book = |title: &str, asin: Option<&str>| Metadata {
            title: title.to_owned(),
            asin: asin.map(str::to_owned),
            ..Metadata::default()
        };
        let one = Some("B0TEST0001");
        for (known, wanted, is_same) in [
            (book("Le Phare", one), book("Le Phare", one), true),
            (book("Le Phare", one), book("Le Phare", Some(" b0test0001 ")), true),
            // The shop may correct a title.
            (book("Le Phare", one), book("Le Phare !", one), true),
            (book("Le Phare", one), book("Phare, Le", one), true),
            (book("Le Phare", one), book("Le Phare", Some("B0TEST0002")), false),
            (book("Le Phare", one), book("Le Phare", None), false),
            (book("Le Phare", None), book("Le Phare", one), false),
            (book("Le Phare", None), book("LE PHARE", Some(" ")), true),
            (book("Le Phare", None), book("La Pluie", None), false),
        ] {
            let sides =
                format!("{:?} {:?}", (&known.title, &known.asin), (&wanted.title, &wanted.asin));
            assert_eq!(is_same_book(&known, &wanted), is_same, "{sides}");
        }
    }

    #[test]
    fn names_that_every_system_accepts() {
        for (text, name) in [
            ("Le Phare", Some("Le Phare")),
            ("AC/DC: où? \"ici\" <là>|*\\", Some("AC DC où ici là")),
            ("  Le \t Phare\n ", Some("Le Phare")),
            ("Le Phare...", Some("Le Phare")),
            ("Le Phare. . .", Some("Le Phare")),
            (".caché", Some("caché")),
            ("../../etc/passwd", Some("etc passwd")),
            ("Cafe\u{301}", Some("Café")),
            ("\u{202e}3pm.exe\0", Some("3pm.exe")),
            ("CON", Some("_CON_")),
            ("nul.txt", Some("_nul.txt_")),
            ("Com1", Some("_Com1_")),
            ("LPT²", Some("_LPT²_")),
            ("Concorde", Some("Concorde")),
            ("Com10", Some("Com10")),
            ("Л. Толстой", Some("Л. Толстой")),
            ("...", None),
            ("?", None),
            ("", None),
        ] {
            assert_eq!(clean(text).as_deref(), name, "{text:?}");
        }
        let long = clean(&"é".repeat(300)).unwrap();
        assert!(long.len() <= MAX_NAME && long.chars().all(|c| c == 'é'), "{long}");
        let long = clean(&"mot ".repeat(300)).unwrap();
        assert!(long.len() <= MAX_NAME && long.ends_with(" mot"), "{long}");
        for (text, name) in [
            ("CD 1", "_CD 1_"),
            ("lost+found", "_lost+found_"),
            ("Le Phare.part", "_Le Phare.part_"),
        ] {
            assert_eq!(folder_name(text).as_deref(), Some(name));
        }
    }

    fn book(author: &str, series: &str, number: &str, title: &str) -> Metadata {
        let volume = Volume { name: series.to_owned(), number: number.to_owned() };
        Metadata {
            title: title.to_owned(),
            authors: [author, "Luc Martin"].map(str::to_owned).to_vec(),
            series: if series.is_empty() { Vec::new() } else { vec![volume] },
            ..Metadata::default()
        }
    }

    fn add(root: &Path, path: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    fn path(root: &Path, book: &Metadata) -> String {
        let place = Place::new(root, book).unwrap();
        place.path(&place.name)
    }

    #[test]
    fn a_place_for_each_book() {
        let dir = TempDir::new().unwrap();
        for (author, series, number, title, expected) in [
            ("Zoé Durand", "", "", "Le Phare", "Zoé Durand/Le Phare"),
            ("Zoé Durand", "Les Marées", "2", "Le Phare", "Zoé Durand/Les Marées/02 - Le Phare"),
            ("Zoé Durand", "Les Marées", "12", "Le Phare", "Zoé Durand/Les Marées/12 - Le Phare"),
            (
                "Zoé Durand",
                "Les Marées",
                "2.5",
                "Le Phare",
                "Zoé Durand/Les Marées/02.5 - Le Phare",
            ),
            ("Zoé Durand", "Les Marées", "", "Le Phare", "Zoé Durand/Les Marées/Le Phare"),
            ("Zoé Durand", "Les Marées", "1-3", "Le Phare", "Zoé Durand/Les Marées/Le Phare"),
            ("Zoé Durand", "Les Marées", "../1", "Le Phare", "Zoé Durand/Les Marées/Le Phare"),
            ("Zoé Durand", "...", "2", "Le Phare", "Zoé Durand/Le Phare"),
            ("Zoé Durand", "", "", "CD1", "Zoé Durand/_CD1_"),
            ("Zoé Durand", "", "", "???", "Zoé Durand/_"),
            ("..", "", "", "..", "Luc Martin/_"),
            ("Zoé Petit - traductrice", "", "", "Le Phare", "Luc Martin/Le Phare"),
        ] {
            assert_eq!(path(dir.path(), &book(author, series, number, title)), expected);
        }
        let nobody = Metadata { authors: Vec::new(), ..book("", "Les Marées", "2", "Le Phare") };
        assert_eq!(path(dir.path(), &nobody), "Le Phare");
    }

    #[test]
    fn known_folders_are_used_but_not_those_of_a_book() {
        let dir = TempDir::new().unwrap();
        let add = |path: &str| add(dir.path(), path);
        add("zoe durand/Les Marees/01 - Le Vent/1.mp3");
        add("Luc Martin/Le Phare/1.mp3");
        add("Jean Petit/CD 1/1.mp3");
        add("Max Weber");
        std::os::unix::fs::symlink("zoe durand", dir.path().join("Ida Noir")).unwrap();
        for (author, series, expected) in [
            ("Zoé Durand", "Les Marées", "zoe durand/Les Marees/02 - La Mer"),
            ("Luc Martin", "Le Phare", "Luc Martin/02 - La Mer"),
            ("Jean Petit", "", "La Mer"),
            ("Max Weber", "", "La Mer"),
            ("Ida Noir", "", "La Mer"),
        ] {
            assert_eq!(path(dir.path(), &book(author, series, "2", "La Mer")), expected);
        }
    }

    #[test]
    fn files_keep_their_names_if_these_are_in_order() {
        let names = |paths: &[&str]| {
            let dir = TempDir::new().unwrap();
            let found = |path: &&str| {
                add(dir.path(), path);
                Found::new(dir.path().join(path), (*path).to_owned(), dir.path().into()).unwrap()
            };
            file_names(&paths.iter().map(found).collect::<Vec<_>>())
        };
        assert_eq!(names(&["a/1.MP3", "b/2.mp3", "b/10.mp3"]), ["1.mp3", "2.mp3", "10.mp3"]);
        assert_eq!(names(&["CD1/1.mp3", "CD2/1.mp3"]), ["01 - 1.mp3", "02 - 1.mp3"]);
        assert_eq!(names(&["b.mp3", "a.mp3"]), ["01 - b.mp3", "02 - a.mp3"]);
        assert_eq!(names(&["1.mp3", "...mp3"]), ["01 - 1.mp3", "02.mp3"]);
        assert_eq!(names(&["é.mp3", "E.m4b"]), ["01 - é.mp3", "02 - E.m4b"]);
        assert_eq!(names(&["con.mp3"]), ["_con_.mp3"]);
        assert_eq!(names(&["???.m4b"]), ["01.m4b"]);
    }

    /// What is in its way may be the second name of a downloaded file.
    #[test]
    fn a_copy_writes_over_nothing_and_is_the_file_that_was_found() {
        let dir = TempDir::new().unwrap();
        let [file, taken, whole, changed] =
            ["in/1.mp3", "taken", "whole", "changed"].map(|path| dir.path().join(path));
        add(dir.path(), "in/1.mp3");
        let stop = Stop::default();
        let mut download = download::read(&dir.path().join("in"), &stop).unwrap().unwrap();
        let found = download.sounds.remove(0);
        let from = found.open().unwrap();
        fs::hard_link(&file, &taken).unwrap();
        assert!(copy(&found, &from, &taken, &stop).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"x");
        copy(&found, &from, &whole, &stop).unwrap();
        assert_eq!(fs::read(&whole).unwrap(), b"x");
        // As long as before, with another content.
        fs::write(&file, "y").unwrap();
        File::open(&file).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        assert!(matches!(copy(&found, &from, &changed, &stop), Err(Error::Conflict(_))));
    }
}
