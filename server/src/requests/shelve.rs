//! From a folder of downloaded files to a book in the library.
//!
//! First everything is checked, and nothing is written. Then the book is made ready in a hidden
//! folder beside its place, and one rename shows it. Whatever cuts this, the next run removes the
//! hidden folder and starts again, or finds the book in its place and only reads it.

use std::path::{Path, PathBuf};

use rusqlite::OptionalExtension;

use super::Wanted;
use crate::{
    Error, Result,
    app::App,
    jobs::{Stop, Task},
    scan::{identity, run},
};

mod check;
mod cut;
mod download;
mod place;
mod titles;

use place::Place;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shelved {
    /// The number of the book in the library.
    Done(i64),
    /// Every file can be played, but it is not certain that they are this book. The download stays
    /// where it is, and a person decides.
    ///
    /// - `doubtful_title`: its tags have a word that nothing explains, or say another language, only
    ///   a part, only the series or several volumes. Or they have only the start of the title, and
    ///   nobody knows how long the book is.
    /// - `other_title`, `other_author`: its tags name another title or another author, and the
    ///   duration does not. A translation and another alphabet look like this.
    /// - `too_short`: a part of the book is missing, or it is another recording.
    /// - `too_long`: there is more than this book, or it is another recording.
    /// - `several_books`: nobody can tell for sure which files are the book.
    /// - `unknown_book`: neither the files nor the catalogue say enough to recognise the book.
    Doubtful(&'static str),
    /// The fault of the release, in a word that the page turns into a sentence. Everything else is
    /// an error, and is tried again.
    ///
    /// - `no_audio`: there is no audio file in it.
    /// - `format_not_supported`: there are only audio files that no browser plays.
    /// - `broken_file`: a file cannot be read, or its end is missing.
    /// - `other_title`: its tags name another title and the duration is wrong too, or they name
    ///   another volume of the series and not the title.
    /// - `other_author`: its tags name another author and the duration is wrong too.
    /// - `too_short`: the numbers of the files say that one is missing.
    /// - `several_books`: there are too many files to look at them all.
    Refused(&'static str),
}

/// Who says that a download is the book that was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// Its files have to say it.
    Nobody,
    /// An administrator, who knows better than the tags and the durations. Only what cannot be
    /// played is still refused.
    Person,
}

/// What there is, or why it does not go in the library: never `Done`.
type Checked<T> = std::result::Result<T, Shelved>;

/// `source` is a file or a folder that Chapiton can read, and `folder` a row of
/// `library_folder`.
///
/// Only for a heavy job: it copies whole books, and no scan may run beside it.
pub async fn shelve(
    app: &App,
    task: &Task,
    source: &Path,
    book: &Wanted,
    folder: i64,
    trust: Trust,
) -> Result<Shelved> {
    let place = Folder::read(app, folder).await?.ok_or(Error::NotFound)?;
    let is_known = place.known.number.is_some();
    let (source, book, stop) = (source.to_owned(), book.clone(), task.stop.clone());
    let (path, number) =
        match on_a_thread(move || put(&place, &source, &book, trust, &stop)).await? {
            Ok(put) => put,
            Err(answer) => return Ok(answer),
        };
    if !is_known && number.is_some() {
        app.db.write(move |t| identity::remember(t, folder, number)).await?;
    }
    let item = run::new_book(app, task, folder, &path).await?;
    item.map(Shelved::Done).ok_or(Error::Conflict("the book is in the library but cannot be read"))
}

/// Takes away what a run that was cut left of this book, when no other run will do it.
///
/// Only for a heavy job too: the folder of a run that still goes on would leave.
pub async fn clean(app: &App, book: &Wanted, folder: i64) -> Result<()> {
    let Some(folder) = Folder::read(app, folder).await? else { return Ok(()) };
    let book = book.metadata.clone();
    on_a_thread(move || Place::new(&folder.root, &book)?.clean()).await
}

/// Where the book goes.
struct Folder {
    /// Its name.
    library: String,
    root: PathBuf,
    known: identity::Known,
}

impl Folder {
    async fn read(app: &App, id: i64) -> Result<Option<Self>> {
        let sql = "select name, path from library_folder
             join library on library.id = library_id where library_folder.id = ?1";
        let read = app.db.read(move |c| {
            let names = c.query_row(sql, [id], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
            let Some((library, root)): Option<(String, String)> = names else { return Ok(None) };
            Ok(Some(Self { library, root: root.into(), known: identity::known(c, id)? }))
        });
        read.await
    }

    /// Gives its number. If it is another folder, the book would be hidden under the disk once it
    /// is back. The scan has the same rule.
    fn check(&self) -> Result<Option<u64>> {
        identity::look(&self.root, &self.known)?.map_err(|_| Error::OtherFolder {
            library: self.library.clone(),
            folder: self.root.display().to_string(),
        })
    }
}

async fn on_a_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Error::Interrupted)?
}

/// Gives the path of the book, relative to the folder of the library, and the number of this folder.
fn put(
    folder: &Folder,
    source: &Path,
    book: &Wanted,
    trust: Trust,
    stop: &Stop,
) -> Result<Checked<(String, Option<u64>)>> {
    let number = folder.check()?;
    let place = Place::new(&folder.root, &book.metadata)?;
    place.clean()?;
    let files = match check::right_files(source, book, trust, stop)? {
        Ok(files) => files,
        Err(answer) => return Ok(Err(answer)),
    };
    if let Some(path) = place.find(&files, &book.metadata)? {
        return Ok(Ok((path, number)));
    }
    // Reading the download may have taken minutes.
    let number = folder.check()?.or_else(|| {
        step();
        // Some shares only let one write further down, or there is a file that nobody can read:
        // such a library stays without a number.
        identity::write(&folder.root).ok()
    });
    let path = place.put(&files, &book.metadata, stop)?;
    Ok(Ok((path, number)))
}

/// Before and after each change of the disk. In a test, the server may die there.
#[cfg(not(test))]
fn step() {}

#[cfg(test)]
use tests::step;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::{
        cell::RefCell,
        collections::BTreeMap,
        env, fs,
        os::unix::fs::symlink,
        path::PathBuf,
        process::Command,
        sync::atomic::{AtomicUsize, Ordering},
        time::SystemTime,
    };

    use tempfile::TempDir;

    use super::*;
    use crate::metadata::{Metadata, Volume};

    const MP3: &[u8] = include_bytes!("../../tests/fixtures/plain.mp3");
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0 as good as a picture";
    /// What a process says when it died at the step that was asked.
    const DEAD: i32 = 99;

    static LEFT: AtomicUsize = AtomicUsize::new(usize::MAX);

    /// What somebody does to the download, and after how many steps.
    type Change = (usize, Box<dyn FnOnce()>);

    thread_local! {
        static MEANWHILE: RefCell<Option<Change>> = const { RefCell::new(None) };
    }

    /// Dies there without any cleaning, as after a power cut.
    pub fn step() {
        let now = MEANWHILE.with_borrow_mut(|meanwhile| match meanwhile {
            Some((steps @ 1.., _)) => {
                *steps -= 1;
                None
            }
            meanwhile => meanwhile.take(),
        });
        if let Some((_, change)) = now {
            change();
        }
        if LEFT.fetch_sub(1, Ordering::SeqCst) == 0 {
            std::process::exit(DEAD);
        }
    }

    fn book() -> Wanted {
        let metadata = Metadata {
            title: "Le Phare".to_owned(),
            authors: vec!["Zoé Durand".to_owned()],
            series: vec![Volume { name: "Les Marées".to_owned(), number: "2".to_owned() }],
            ..Metadata::default()
        };
        Wanted { metadata, duration_ms: 0 }
    }

    /// Two folders with the same files. Nothing can be linked from the second one.
    fn downloads(dir: &Path) -> [PathBuf; 2] {
        ["downloads", "other disk"].map(|disk| {
            let folder = dir.join(disk).join("Le Phare");
            fs::create_dir_all(&folder).unwrap();
            for name in ["1.mp3", "2.mp3"] {
                fs::write(folder.join(name), MP3).unwrap();
            }
            fs::write(folder.join("cover.jpg"), JPEG).unwrap();
            folder
        })
    }

    fn run(dir: &Path, source: &Path) -> Result<Checked<String>> {
        put_in(&dir.join("books"), identity::Known::default(), source)
    }

    fn put_in(root: &Path, known: identity::Known, source: &Path) -> Result<Checked<String>> {
        let folder = Folder { library: "Livres".to_owned(), root: root.to_owned(), known };
        let put = put(&folder, source, &book(), Trust::Nobody, &Stop::default())?;
        Ok(put.map(|(path, _)| path))
    }

    fn right_files(source: &Path) -> Result<Checked<check::Files>> {
        check::right_files(source, &book(), Trust::Nobody, &Stop::default())
    }

    /// The content and the date of each file, and the folders that are empty.
    fn files(folder: &Path) -> BTreeMap<String, (Vec<u8>, SystemTime)> {
        let mut files = BTreeMap::new();
        let mut folders = vec![folder.to_owned()];
        while let Some(next) = folders.pop() {
            let entries: Vec<_> = fs::read_dir(&next).unwrap().map(|e| e.unwrap()).collect();
            let path = |path: &Path| path.strip_prefix(folder).unwrap().display().to_string();
            if entries.is_empty() {
                files.insert(path(&next) + "/", (Vec::new(), SystemTime::UNIX_EPOCH));
            }
            for entry in entries {
                if entry.file_type().unwrap().is_dir() {
                    folders.push(entry.path());
                } else {
                    let date = entry.metadata().unwrap().modified().unwrap();
                    files.insert(path(&entry.path()), (fs::read(entry.path()).unwrap(), date));
                }
            }
        }
        files
    }

    fn names(files: &BTreeMap<String, (Vec<u8>, SystemTime)>) -> Vec<&str> {
        files.keys().map(String::as_str).collect()
    }

    const PLACE: &str = "Zoé Durand/Les Marées/02 - Le Phare";

    fn whole_book() -> Vec<String> {
        let files = ["1.mp3", "2.mp3", "cover.jpg", "metadata.json"];
        files.iter().map(|name| format!("{PLACE}/{name}")).collect()
    }

    /// Not a test by itself: the next one starts it in a process that dies.
    #[test]
    fn dies_at_a_step() {
        let Ok(step) = env::var("CHAPITON_TEST_STEP") else { return };
        let [dir, source] =
            ["CHAPITON_TEST_DIR", "CHAPITON_TEST_SOURCE"].map(|v| env::var(v).unwrap());
        LEFT.store(step.parse().unwrap(), Ordering::SeqCst);
        run(Path::new(&dir), Path::new(&source)).unwrap().unwrap();
    }

    #[test]
    fn a_run_that_dies_anywhere_leaves_nothing_half_done() {
        // Links, copies, and a copy after a link: it must not go through the link.
        for (first, second) in [(0, 0), (1, 1), (0, 1)] {
            let mut step = 0;
            loop {
                let dir = TempDir::new().unwrap();
                let library = dir.path().join("books");
                fs::create_dir(&library).unwrap();
                let sources = downloads(dir.path());
                let before = sources.each_ref().map(|source| files(source));

                let name = "requests::shelve::tests::dies_at_a_step";
                let child = Command::new(env::current_exe().unwrap())
                    .args(["--exact", name])
                    .env("CHAPITON_TEST_STEP", step.to_string())
                    .env("CHAPITON_TEST_DIR", dir.path())
                    .env("CHAPITON_TEST_SOURCE", &sources[first])
                    .output()
                    .unwrap();
                let has_died = child.status.code() == Some(DEAD);
                assert!(has_died || child.status.success(), "{child:?}");

                // Nothing that a scan sees is a part of a book.
                let left = files(&library);
                let seen: Vec<_> = names(&left)
                    .into_iter()
                    .filter(|path| !path.ends_with('/') && !format!("/{path}").contains("/."))
                    .collect();
                assert!(seen.is_empty() || seen == whole_book(), "step {step}: {seen:?}");

                assert_eq!(run(dir.path(), &sources[second]).unwrap(), Ok(PLACE.to_owned()));
                let mut expected = vec![identity::NAME.to_owned()];
                expected.extend(whole_book());
                assert_eq!(names(&files(&library)), expected, "step {step}");
                assert_eq!(sources.each_ref().map(|source| files(source)), before, "step {step}");
                if !has_died {
                    break;
                }
                step += 1;
            }
            assert!(step >= 9, "only {step} steps");
        }
    }

    /// The checks may take minutes, and a disk that leaves shows the empty folder under it.
    #[test]
    fn a_disk_that_leaves_during_the_checks_gets_nothing() {
        let dir = TempDir::new().unwrap();
        let library = dir.path().join("books");
        fs::create_dir(&library).unwrap();
        fs::write(library.join("notes.txt"), "").unwrap();
        let source = &downloads(dir.path())[0];
        let (folder, away) = (library.clone(), dir.path().join("away"));
        let leave = move || {
            fs::rename(&folder, away).unwrap();
            fs::create_dir(folder).unwrap();
        };
        MEANWHILE.set(Some((1, Box::new(leave))));
        let known = identity::Known { number: None, books: vec![("1.mp3".to_owned(), 1)] };
        let answer = put_in(&library, known, source);
        assert!(matches!(answer, Err(Error::OtherFolder { .. })), "{answer:?}");
        assert_eq!(names(&files(&library)), ["/"]);
    }

    #[test]
    fn a_run_that_fails_takes_its_folders_away() {
        let dir = TempDir::new().unwrap();
        let library = dir.path().join("books");
        fs::create_dir(&library).unwrap();
        for source in downloads(dir.path()) {
            let place = Place::new(&library, &book().metadata).unwrap();
            let right = right_files(&source).unwrap().unwrap();
            // It leaves after it was checked.
            fs::remove_file(source.join("2.mp3")).unwrap();
            let failed = place.put(&right, &book().metadata, &Stop::default());
            assert!(matches!(failed, Err(Error::Io(_))), "{failed:?}");
            assert_eq!(names(&files(&library)), ["/"]);

            fs::write(source.join("2.mp3"), [MP3, MP3].concat()).unwrap();
            let failed = place.put(&right, &book().metadata, &Stop::default());
            assert!(matches!(failed, Err(Error::Conflict(_))), "{failed:?}");
            assert_eq!(names(&files(&library)), ["/"]);
        }
    }

    /// Whoever shares the download may change it at any time.
    #[test]
    fn what_was_not_checked_never_comes_in() {
        let mut changes = 0;
        for (disk, name, is_link) in [
            (0, "cover.jpg", true),
            (0, "cover.jpg", false),
            (0, "2.mp3", true),
            (0, "2.mp3", false),
            (1, "2.mp3", true),
            (1, "2.mp3", false),
        ] {
            for step in 0.. {
                let dir = TempDir::new().unwrap();
                let library = dir.path().join("books");
                fs::create_dir(&library).unwrap();
                let source = &downloads(dir.path())[disk];
                let place = Place::new(&library, &book().metadata).unwrap();
                let stop = Stop::default();
                let right = right_files(source).unwrap().unwrap();

                // As large and as old as the one that was checked.
                let (file, secret) = (source.join(name), dir.path().join("secret"));
                let mut content = fs::read(&file).unwrap();
                content.reverse();
                fs::write(&secret, &content).unwrap();
                let date = fs::metadata(&file).unwrap().modified().unwrap();
                fs::File::open(&secret).unwrap().set_modified(date).unwrap();
                let change = move || {
                    fs::remove_file(&file).unwrap();
                    let change =
                        if is_link { symlink(&secret, &file) } else { fs::rename(&secret, &file) };
                    change.unwrap();
                };
                MEANWHILE.set(Some((step, Box::new(change))));
                let put = place.put(&right, &book().metadata, &stop);
                let is_over = MEANWHILE.take().is_some();

                let found = files(&library);
                assert!(!found.values().any(|(found, _)| *found == content), "{name}, step {step}");
                let expected = if put.is_ok() { whole_book() } else { vec!["/".to_owned()] };
                assert_eq!(names(&found), expected, "{name}, step {step}: {put:?}");
                if is_over {
                    break;
                }
                changes += 1;
            }
        }
        assert!(changes >= 40, "only {changes} changes");
    }

    /// A folder may be a link from the start, as some torrents make them, or become one meanwhile.
    #[test]
    fn a_folder_that_leads_outside_brings_nothing() {
        let secret = [MP3, MP3, MP3].concat();
        for step in std::iter::once(None).chain((0..).map(Some)) {
            let dir = TempDir::new().unwrap();
            let library = dir.path().join("books");
            fs::create_dir(&library).unwrap();
            let [source, outside] =
                ["downloads/Le Phare", "private"].map(|path| dir.path().join(path));
            for (folder, content) in [(source.join("CD1"), MP3), (outside.clone(), &secret)] {
                fs::create_dir_all(&folder).unwrap();
                fs::write(folder.join("1.mp3"), content).unwrap();
            }
            let folder = source.join("CD1");
            let change = move || {
                fs::remove_dir_all(&folder).unwrap();
                symlink(&outside, &folder).unwrap();
            };
            match step {
                Some(step) => MEANWHILE.set(Some((step, Box::new(change)))),
                None => change(),
            }
            let answer = run(dir.path(), &source);
            let is_over = step.is_some() && MEANWHILE.take().is_some();
            let came_in = files(&library).into_values().any(|(found, _)| found == secret);
            assert!(!came_in, "step {step:?}: {answer:?}");
            // Before the files are found, it is a link like any other.
            if matches!(step, None | Some(0..=2)) {
                assert_eq!(answer.unwrap(), Err(Shelved::Refused("no_audio")), "step {step:?}");
            }
            if is_over {
                break;
            }
        }
    }

    #[test]
    fn a_folder_that_leaves_with_its_files_is_not_followed() {
        for disk in [0, 1] {
            let dir = TempDir::new().unwrap();
            let library = dir.path().join("books");
            fs::create_dir(&library).unwrap();
            let source = &downloads(dir.path())[disk];
            let folder = source.join("CD1");
            fs::create_dir(&folder).unwrap();
            for name in ["1.mp3", "2.mp3"] {
                fs::rename(source.join(name), folder.join(name)).unwrap();
            }
            let place = Place::new(&library, &book().metadata).unwrap();
            let right = right_files(source).unwrap().unwrap();
            // The very same files, but outside.
            fs::rename(&folder, dir.path().join("private")).unwrap();
            symlink(dir.path().join("private"), &folder).unwrap();
            let failed = place.put(&right, &book().metadata, &Stop::default());
            assert!(matches!(failed, Err(Error::Conflict(_))), "{failed:?}");
            assert_eq!(names(&files(&library)), ["/"]);
        }
    }
}
