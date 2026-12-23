//! Compares the folders of a library with the database, one book at a time.
//!
//! A book never disappears from the database: people listened to it. Without
//! its files it is missing, and it is the same book when they come back, even
//! somewhere else.

use std::{
    collections::{HashMap, HashSet},
    fs,
    mem::take,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    Problem, QUIET, Reason, blocking,
    book::{self, Content, Separate, Track},
    cover::{self, Cover},
    identity,
    store::{self, Known, Place},
    walk::{self, Book, MAX_WATCHED, Walk},
    watch,
};
use crate::{
    Error, Result, access,
    app::{App, now_ms},
    jobs::{self, Stop, Task},
    metadata::{self, Metadata},
    settings, text,
};

/// Many more than what an administrator sees: when they repair the first ones,
/// the others appear without reading every file again.
const MAX_PROBLEMS: usize = 1000;
const MAX_BROKEN: usize = 1000;
/// How often the progress is written down.
const REPORT: Duration = Duration::from_secs(1);

/// What the last scan of a library found.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Outcome {
    /// `None` before the first one.
    pub finished_at: Option<i64>,
    /// Those whose files are there.
    pub books: i64,
    pub added: i64,
    pub changed: i64,
    /// All those whose files are gone, since the first scan.
    pub missing: i64,
    /// Left alone because their files are still changing.
    pub waiting: i64,
    /// The first ones only.
    pub problems: Vec<Problem>,
}

/// All that a scan leaves for the next one.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Memory {
    #[serde(flatten)]
    outcome: Outcome,
    /// Folders where no file can be read, with what they looked like.
    /// No book in the database remembers them.
    broken: HashMap<String, i64>,
}

pub fn setting(library: i64) -> String {
    format!("scan.{library}")
}

/// Scans a whole library. Tells whether it must be looked at again soon.
pub async fn library(app: &App, task: &Task, library: i64) -> Result<bool> {
    let folders = "select id, path from library_folder where library_id = ?1 order by path";
    let folders: Vec<(i64, String)> = app
        .db
        .read(move |c| {
            let mut statement = c.prepare(folders)?;
            let rows = statement.query_map([library], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await?;
    forget_lost_covers(app, &task.stop, library).await?;
    let mut scan = Scan::new(app, &task.stop, library).await?;
    let count = folders.len();
    for (index, (id, path)) in folders.into_iter().enumerate() {
        scan.enter(id, &path);
        let progress = |part: f64| ((index as f64 + part) / count as f64 * 1000.0) as u16;
        scan.folder(task, progress).await?;
    }
    for (old, new) in app.db.read(store::twins).await? {
        task.stop.check()?;
        app.db.write(move |t| store::reunite(t, old, new)).await?;
    }
    let has_new = scan.watch().await?;
    scan.outcome.missing = app
        .db
        .read(move |c| {
            let sql = "select count(*) from item where library_id = ?1 and missing_at is not null";
            Ok(c.query_row(sql, [library], |row| row.get(0))?)
        })
        .await?;
    let again = has_new || scan.outcome.waiting > 0;
    scan.outcome.books = scan.seen.len() as i64;
    scan.outcome.finished_at = Some(now_ms());
    let memory = Memory { outcome: scan.outcome, broken: scan.broken };
    app.db
        .write(move |t| {
            metadata::clean(t)?;
            let sql = "update library set scanned_at = ?2 where id = ?1";
            if t.execute(sql, (library, memory.outcome.finished_at))? > 0 {
                settings::set(t, &setting(library), &memory)?;
            }
            Ok(())
        })
        .await?;
    remove_old_covers(app, &task.stop).await?;
    Ok(again)
}

/// Reads one book again. Tells whether it must be looked at later, because its
/// files are still changing.
pub async fn one_book(app: &App, task: &Task, item: i64) -> Result<bool> {
    let place = app
        .db
        .read(move |c| {
            let sql = "select item.library_id, folder_id, library_folder.path, item.path
                 from item join library_folder on library_folder.id = folder_id
                 where item.id = ?1";
            let read = |row: &rusqlite::Row| {
                Ok((row.get(0)?, row.get(1)?, row.get::<_, String>(2)?, row.get::<_, String>(3)?))
            };
            Ok(c.query_row(sql, [item], read).optional()?)
        })
        .await?;
    // Its folder left the library: there is nothing to read.
    let Some((library, folder, root, path)) = place else { return Ok(false) };
    let mut scan = Scan::new(app, &task.stop, library).await?;
    // Somebody repaired its files, or wants to know.
    scan.before.broken.clear();
    scan.enter(folder, &root);
    if let Some(walk) = scan.open(&path).await? {
        let (walk, found) = scan.next(walk).await?;
        if let Some(found) = found {
            scan.visit(found).await?;
        }
        let is_read = scan.outcome.waiting == 0 && walk.unreadable.is_empty();
        if is_read && !scan.seen.contains(&item) {
            app.db.write(move |t| store::set_missing(t, &[item])).await?;
        }
        walk.problems.into_iter().for_each(|problem| scan.outcome.add_problem(problem));
    }
    let waiting = scan.outcome.waiting > 0;
    let whole = Problem::new(&scan.root, &path, Reason::FileBroken).path;
    app.db
        .write(move |t| {
            metadata::clean(t)?;
            let mut memory: Memory = settings::get(t, &setting(library))?.unwrap_or_default();
            memory.outcome.problems.retain(|problem| !walk::is_inside(&problem.path, &whole));
            for problem in scan.outcome.problems {
                memory.outcome.add_problem(problem);
            }
            memory.broken.retain(|place, _| !walk::is_inside(place, &whole));
            memory.broken.extend(scan.broken);
            settings::set(t, &setting(library), &memory)
        })
        .await?;
    Ok(waiting)
}

/// Reads the folder of a book that was just put there whole, however recent it is. All its files are
/// one book. Gives its number, or `None` if it could not be read.
pub async fn new_book(app: &App, task: &Task, folder: i64, path: &str) -> Result<Option<i64>> {
    let sql = "select library_id, path from library_folder where id = ?1";
    let read = |row: &rusqlite::Row| Ok((row.get(0)?, row.get::<_, String>(1)?));
    let place = app.db.read(move |c| Ok(c.query_row(sql, [folder], read).optional()?)).await?;
    let (library, root) = place.ok_or(Error::NotFound)?;
    let mut scan = Scan::new(app, &task.stop, library).await?;
    scan.enter(folder, &root);
    let Some(walk) = scan.open(path).await? else { return Ok(None) };
    let (_, found) = scan.next(walk).await?;
    if let Some(book) = found.filter(|book| !book.sounds.is_empty()) {
        scan.book(book).await?;
    }
    Ok(scan.seen.into_iter().next())
}

/// The job has only ended when the last clone of its `Stop` is gone, so each
/// thread holds one.
async fn on_a_thread<T: Send + 'static>(
    stop: &Stop,
    work: impl FnOnce(&Stop) -> Result<T> + Send + 'static,
) -> Result<T> {
    let stop = stop.clone();
    blocking(move || work(&stop)).await
}

impl Outcome {
    fn add_problem(&mut self, problem: Problem) {
        if self.problems.len() < MAX_PROBLEMS && !self.problems.contains(&problem) {
            self.problems.push(problem);
        }
    }
}

/// After an old backup came back, the database may name pictures that are not
/// there any more. Their books are read again, and get those of their files.
async fn forget_lost_covers(app: &App, stop: &Stop, library: i64) -> Result<()> {
    let sql = "select id, cover from item where library_id = ?1 and cover <> 0";
    let covers: Vec<(i64, i64)> = app
        .db
        .read(move |c| {
            let mut statement = c.prepare(sql)?;
            let rows = statement.query_map([library], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await?;
    let data_dir = app.data_dir.clone();
    let lost = on_a_thread(stop, move |stop| {
        let mut lost = Vec::new();
        for (item, cover) in covers {
            stop.check()?;
            // An error does not say that it left.
            if matches!(cover::original(&data_dir, cover).try_exists(), Ok(false)) {
                lost.push((item, cover));
            }
        }
        Ok(lost)
    });
    for (item, cover) in lost.await? {
        stop.check()?;
        app.db
            .write(move |t| {
                let sql = "update item set cover = 0, color = '', fingerprint = null
                     where id = ?1 and cover = ?2";
                if t.execute(sql, [item, cover])? > 0 {
                    let mut edited = metadata::edited(t, item)?;
                    edited.remove("cover");
                    metadata::set_edited(t, item, &edited)?;
                }
                Ok(())
            })
            .await?;
    }
    Ok(())
}

async fn remove_old_covers(app: &App, stop: &Stop) -> Result<()> {
    let used: HashSet<i64> = app
        .db
        .read(|c| {
            let mut statement = c.prepare("select cover from item where cover <> 0")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await?;
    let data_dir = app.data_dir.clone();
    on_a_thread(stop, move |stop| cover::sweep(&data_dir, &used, stop)).await
}

struct Scan<'a> {
    app: &'a App,
    stop: &'a Stop,
    library: i64,
    /// The folder of the library that is being read.
    folder: i64,
    root: Arc<Path>,
    /// The books that were there before this scan go up to this one.
    last: i64,
    /// The size of each of them, in order. Read when a book may have moved.
    sizes: Option<Arc<[(i64, i64)]>>,
    seen: HashSet<i64>,
    before: Memory,
    broken: HashMap<String, i64>,
    /// Those to watch.
    roots: Vec<PathBuf>,
    shelves: Vec<PathBuf>,
    leaves: Vec<PathBuf>,
    outcome: Outcome,
    /// Folders where all the files are new, to read when the others have their
    /// books. `None` when nothing can wait any more.
    later: Option<Vec<String>>,
}

impl<'a> Scan<'a> {
    async fn new(app: &'a App, stop: &'a Stop, library: i64) -> Result<Self> {
        let (last, before) = app
            .db
            .read(move |c| {
                let last = "select coalesce(max(id), 0) from item";
                let before: Option<Memory> = settings::get(c, &setting(library))?;
                Ok((c.query_row(last, [], |row| row.get(0))?, before.unwrap_or_default()))
            })
            .await?;
        Ok(Self {
            app,
            stop,
            library,
            folder: 0,
            root: Path::new("").into(),
            last,
            sizes: None,
            seen: HashSet::new(),
            before,
            broken: HashMap::new(),
            roots: Vec::new(),
            shelves: Vec::new(),
            leaves: Vec::new(),
            outcome: Outcome::default(),
            later: None,
        })
    }

    fn enter(&mut self, folder: i64, path: &str) {
        self.folder = folder;
        self.root = Path::new(path).into();
        self.roots.push(path.into());
    }

    fn problem(&mut self, path: &str, reason: Reason) {
        self.outcome.add_problem(Problem::new(&self.root, path, reason));
    }

    async fn folder(&mut self, task: &Task, progress: impl Fn(f64) -> u16) -> Result<()> {
        let Some(mut walk) = self.open("").await? else { return Ok(()) };
        let (mut total, mut reported) = (0, Instant::now());
        self.later = Some(Vec::new());
        loop {
            self.stop.check()?;
            let (back, found) = self.next(walk).await?;
            walk = back;
            let Some(found) = found else { break };
            if reported.elapsed() >= REPORT {
                let remaining = walk.remaining();
                total = remaining.max(total);
                let done = 1.0 - remaining as f64 / total.max(1) as f64;
                jobs::report(self.app, task, progress(done)).await?;
                reported = Instant::now();
            }
            self.visit(found).await?;
        }
        for problem in walk.problems {
            self.outcome.add_problem(problem);
        }
        self.shelves.extend(walk.shelves);
        self.leaves.extend(walk.leaves);
        let waiting = self.outcome.waiting;
        for folder in self.later.take().unwrap_or_default() {
            self.stop.check()?;
            let Some(one) = self.open(&folder).await? else { return Ok(()) };
            let (one, found) = self.next(one).await?;
            walk.unreadable.extend(one.unreadable);
            if let Some(found) = found {
                self.visit(found).await?;
            }
        }
        if waiting > 0 {
            // Those beside them were counted already.
            self.outcome.waiting = waiting;
        }
        self.find_missing(&walk.unreadable).await
    }

    async fn next(&self, mut walk: Walk) -> Result<(Walk, Option<Book>)> {
        on_a_thread(self.stop, move |stop| {
            let found = walk.next(stop)?;
            Ok((walk, found))
        })
        .await
    }

    /// `None` if the folder cannot be read, or is not the one that is known: a
    /// disk that is not mounted must not empty the library.
    async fn open(&mut self, start: &str) -> Result<Option<Walk>> {
        let (folder, root, start) = (self.folder, self.root.clone(), start.to_owned());
        let data_dir = self.app.data_dir.clone();
        let known = self.app.db.read(move |c| identity::known(c, folder)).await?;
        let is_known = known.number.is_some();
        let opened = on_a_thread(self.stop, move |_| {
            // The walk only says it to the page, like for any folder.
            fs::read_dir(&root)?;
            Ok(match identity::look(&root, &known)? {
                Ok(number) => Ok((Walk::new(&root, &start, &data_dir)?, number)),
                Err(reason) => Err(reason),
            })
        });
        let opened = opened.await.unwrap_or_else(|error| {
            if let Error::Io(error) = error {
                tracing::warn!("{}", access::refused(&self.root, None, &error));
            }
            Err(Reason::FolderUnreadable)
        });
        let (walk, number) = match opened {
            Ok(opened) => opened,
            Err(reason) => {
                self.problem("", reason);
                return Ok(None);
            }
        };
        if !is_known && number.is_some() {
            self.app.db.write(move |t| identity::remember(t, folder, number)).await?;
        }
        Ok(Some(walk))
    }

    /// Asks the system to say what changes from now on. Tells whether some
    /// folders are new for it.
    async fn watch(&mut self) -> Result<bool> {
        let sql = "select id from library";
        let libraries: Vec<i64> = self
            .app
            .db
            .read(move |c| {
                let mut statement = c.prepare(sql)?;
                Ok(statement.query_map([], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
            })
            .await?;
        let mut folders = take(&mut self.roots);
        let mut is_whole = true;
        if !watch::RECURSIVE {
            is_whole = folders.len() + self.shelves.len() <= MAX_WATCHED;
            folders.append(&mut self.shelves);
            // All of them or none: each costs 700 bytes, and nobody can rely on some of them.
            if folders.len() + self.leaves.len() <= MAX_WATCHED {
                folders.append(&mut self.leaves);
            }
            folders.truncate(MAX_WATCHED);
        }
        let folders = folders.into_iter().collect();
        let (watch, library) = (Arc::clone(&self.app.watch), self.library);
        let has_new = on_a_thread(self.stop, move |_| {
            watch.keep(&libraries);
            Ok(watch.follow(library, folders))
        })
        .await?;
        if has_new.is_none() || !is_whole {
            self.problem("", Reason::NotWatched);
        }
        Ok(has_new.unwrap_or_default())
    }

    /// Looks at the files of one folder.
    async fn visit(&mut self, found: Book) -> Result<()> {
        // A file beside the folders of the library is a book.
        let found: Vec<_> =
            if found.path.is_empty() { found.split().collect() } else { vec![found] };
        for book in found.into_iter().filter(|book| !book.sounds.is_empty()) {
            self.stop.check()?;
            if book.is_recent(now_ms(), QUIET.as_millis() as i64) {
                self.outcome.waiting += 1;
                self.leave(&book).await?;
                continue;
            }
            if self.is_known_broken(&book) {
                continue;
            }
            let (book, is_separate) = self.is_separate(book).await?;
            let is_separate = match is_separate {
                Ok(is_separate) => is_separate,
                Err(problem) => {
                    self.outcome.add_problem(problem);
                    if self.leave(&book).await? {
                        continue;
                    }
                    false
                }
            };
            if !is_separate {
                self.book(book).await?;
                continue;
            }
            for book in book.split() {
                self.stop.check()?;
                if !self.is_known_broken(&book) {
                    self.book(book).await?;
                }
            }
        }
        Ok(())
    }

    /// Whatever is known there stays as it is. Tells whether something is.
    async fn leave(&mut self, book: &Book) -> Result<bool> {
        let folder = self.folder;
        let mut paths = vec![book.path.clone()];
        paths.extend(book.sounds.iter().map(|file| file.path.clone()));
        let known: Vec<i64> = self
            .app
            .db
            .read(move |c| {
                let known = paths.iter().map(|path| store::at(c, folder, path));
                Ok(known.collect::<Result<Vec<_>>>()?.into_iter().flatten().map(|k| k.id).collect())
            })
            .await?;
        let is_known = !known.is_empty();
        self.seen.extend(known);
        Ok(is_known)
    }

    /// No file of this folder could be read, and none of them changed.
    fn is_known_broken(&mut self, book: &Book) -> bool {
        let place = Problem::new(&self.root, &book.path, Reason::FileBroken).path;
        let known = self.before.broken.get(&place) == Some(&mark(book));
        if known {
            self.repeat_problems(book, Reason::is_in_a_file);
            self.remember_broken(book);
        }
        known
    }

    fn remember_broken(&mut self, book: &Book) {
        if self.broken.len() < MAX_BROKEN {
            let place = Problem::new(&self.root, &book.path, Reason::FileBroken).path;
            self.broken.insert(place, mark(book));
        }
    }

    /// Its files were not opened, so what was wrong with them still is.
    fn repeat_problems(&mut self, book: &Book, is_still_there: fn(Reason) -> bool) {
        let place = Problem::new(&self.root, &book.path, Reason::FileBroken).path;
        for problem in self.before.outcome.problems.iter().filter(|p| is_still_there(p.reason)) {
            if walk::is_inside(&problem.path, &place) {
                self.outcome.add_problem(problem.clone());
            }
        }
    }

    /// Whether the files of a folder are as many books.
    async fn is_separate(&self, book: Book) -> Result<(Book, Separate)> {
        if book.sounds.len() < 2 || book.sounds.iter().any(|file| file.disc.is_some()) {
            return Ok((book, Ok(false)));
        }
        let folder = self.folder;
        let place = |file: &walk::File| (file.path.clone(), file.fingerprint());
        let places: Vec<_> = book.sounds.iter().map(place).collect();
        let (path, fingerprint) = (book.path.clone(), book.fingerprint());
        // What is already decided, or the files that the folder had.
        let (decided, known) = self
            .app
            .db
            .read(move |c| {
                let whole = store::at(c, folder, &path)?;
                if whole.as_ref().is_some_and(|whole| whole.is(&fingerprint)) {
                    return Ok((Some(false), Vec::new()));
                }
                let known =
                    whole.map_or_else(|| Ok(Vec::new()), |whole| store::tracks(c, &whole))?;
                if places.iter().all(|(path, _)| known.iter().any(|track| track.path == *path)) {
                    return Ok((Some(false), Vec::new()));
                }
                // One of them did not change: it is still the book it was, and
                // the others are beside it.
                for (path, fingerprint) in places {
                    if store::at(c, folder, &path)?.is_some_and(|part| part.is(&fingerprint)) {
                        return Ok((Some(true), Vec::new()));
                    }
                }
                Ok((None, known))
            })
            .await?;
        if let Some(decided) = decided {
            return Ok((book, Ok(decided)));
        }
        let root = self.root.clone();
        on_a_thread(self.stop, move |stop| {
            let is_new = |file: &walk::File| !known.iter().any(|track| track.is(file));
            let is_separate = book::are_separate(&root, &book.sounds, is_new, stop)?;
            Ok((book, is_separate))
        })
        .await
    }

    async fn book(&mut self, book: Book) -> Result<()> {
        let (folder, fingerprint) = (self.folder, book.fingerprint());
        let (book, known) = self
            .app
            .db
            .read(move |c| {
                let known = match store::at(c, folder, &book.path)? {
                    Some(known) => Some(known),
                    None => store::at_other_name(c, folder, &book)?,
                };
                let Some(known) = known else { return Ok((book, None)) };
                let is_unchanged = known.is(&fingerprint) && known.is_current();
                let tracks = if is_unchanged { Vec::new() } else { store::tracks(c, &known)? };
                Ok((book, Some((known, tracks))))
            })
            .await?;
        if let Some((known, _)) = &known
            && known.is(&fingerprint)
        {
            if known.is_current() {
                return self.unchanged(known, &book).await;
            }
            // Everything else that was wrong is read again.
            self.repeat_problems(&book, |reason| reason == Reason::CoverBroken);
        }

        // The files say which book it is, more than their folder: two volumes
        // whose folders exchanged their names each keep their own positions.
        let is_same = known.as_ref().is_some_and(|(_, tracks)| {
            book.sounds.iter().any(|file| tracks.iter().any(|track| track.is(file)))
        });
        let moved = if is_same { None } else { self.moved(&book).await? };
        let is_replaced = known.is_some() && !is_same && moved.is_none();
        // The book that was here may be in a folder that comes later, with the
        // positions of people.
        if is_replaced && let Some(later) = &mut self.later {
            let folder = book.folder().to_owned();
            if later.last() != Some(&folder) {
                later.push(folder);
            }
            return Ok(());
        }
        let (known, tracks) = moved.or(known).unzip();
        let mut found = Found { known, tracks: tracks.unwrap_or_default(), replaced: None };
        if let Some(id) = found.known.as_ref().filter(|_| is_replaced).map(|known| known.id) {
            found.replaced = Some(self.app.db.read(move |c| metadata::read(c, id)).await?);
        }
        self.read(book, found).await
    }

    async fn read(&mut self, book: Book, found: Found) -> Result<()> {
        let known = found.known.as_ref().map(|known| known.id);
        let (root, data_dir) = (self.root.clone(), self.app.data_dir.clone());
        let (book, mut content, is_another, cover) = on_a_thread(self.stop, move |stop| {
            let (content, is_another, cover) = read_files(&root, &data_dir, &book, found, stop)?;
            Ok((book, content, is_another, cover))
        })
        .await?;
        for problem in content.problems.drain(..) {
            self.outcome.add_problem(problem);
        }
        if content.tracks.is_empty() {
            // Without any sound that can be read there is no book. If only the
            // system refused, what is known stays.
            if content.retry {
                self.seen.extend(known);
            } else {
                self.remember_broken(&book);
            }
            return Ok(());
        }

        let known = known.filter(|_| !is_another);
        let fingerprint = book.fingerprint();
        let place = Place { library: self.library, folder: self.folder, path: book.path };
        let written = self
            .app
            .db
            .write(move |t| store::write(t, &place, known, &fingerprint, &content, cover));
        // The books beside one that waited are looked at twice.
        if self.seen.insert(written.await?) {
            let count =
                if known.is_none() { &mut self.outcome.added } else { &mut self.outcome.changed };
            *count += 1;
        }
        Ok(())
    }

    async fn unchanged(&mut self, known: &Known, book: &Book) -> Result<()> {
        let id = known.id;
        self.seen.insert(id);
        if known.is_missing {
            let sql = "update item set missing_at = null where id = ?1";
            self.app.db.write(move |t| Ok(t.execute(sql, [id])?)).await?;
            self.outcome.changed += 1;
        }
        self.repeat_problems(book, Reason::is_in_a_file);
        Ok(())
    }

    /// Finds the book that had these very files somewhere else.
    async fn moved(&mut self, book: &Book) -> Result<Option<(Known, Vec<Track>)>> {
        let sizes = self.sizes().await?;
        let size = book.size();
        let first = sizes.partition_point(|(known, _)| *known < size);
        let same = sizes[first..].iter().take_while(|(known, _)| *known == size);
        let same: Vec<_> = same.map(|(_, id)| *id).filter(|id| !self.seen.contains(id)).collect();
        if same.is_empty() {
            return Ok(None);
        }
        let mut files: Vec<_> = book.sounds.iter().map(|f| (f.size, f.modified_at)).collect();
        files.sort_unstable();
        let candidates = self
            .app
            .db
            .read(move |c| {
                let mut candidates = Vec::new();
                for id in same {
                    let Some(candidate) = store::candidate(c, id)? else { continue };
                    let mut same: Vec<_> =
                        candidate.1.iter().map(|track| (track.size, track.modified_at)).collect();
                    same.sort_unstable();
                    if same == files {
                        candidates.push(candidate);
                    }
                }
                Ok(candidates)
            })
            .await?;
        let path = book.sounds.first().map(|file| self.root.join(&file.path)).unwrap_or_default();
        on_a_thread(self.stop, move |_| {
            let mut candidates = candidates.into_iter();
            let found =
                candidates.find(|(_, tracks, folder)| is_gone(folder.as_ref(), tracks, &path));
            Ok(found.map(|(known, tracks, _)| (known, tracks)))
        })
        .await
    }

    async fn sizes(&mut self) -> Result<Arc<[(i64, i64)]>> {
        if let Some(sizes) = &self.sizes {
            return Ok(Arc::clone(sizes));
        }
        let last = self.last;
        let sql = "select size, id from item where id <= ?1 order by size, id";
        let sizes: Vec<(i64, i64)> = self
            .app
            .db
            .read(move |c| {
                let mut statement = c.prepare(sql)?;
                let rows = statement.query_map([last], |row| Ok((row.get(0)?, row.get(1)?)))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .await?;
        Ok(Arc::clone(self.sizes.insert(sizes.into())))
    }

    async fn find_missing(&mut self, unreadable: &[String]) -> Result<()> {
        // The disk may have left while it was being read.
        if self.open("").await?.is_none() {
            return Ok(());
        }
        let (folder, mut after) = (self.folder, String::new());
        loop {
            let page = self.app.db.read(move |c| store::page(c, folder, &after)).await?;
            let Some((_, last)) = page.last() else { return Ok(()) };
            after = last.clone();
            let unknown = |path: &str| unreadable.iter().any(|f| walk::is_inside(path, f));
            let gone = page.iter().filter(|(id, path)| !self.seen.contains(id) && !unknown(path));
            let gone: Vec<_> = gone.map(|(id, _)| *id).collect();
            if !gone.is_empty() {
                self.app.db.write(move |t| store::set_missing(t, &gone)).await?;
            }
        }
    }
}

/// What the database knows about the files of a book.
struct Found {
    known: Option<Known>,
    tracks: Vec<Track>,
    /// What the known book is, when none of its files is there any more. The new
    /// ones may be a better copy, or another book.
    replaced: Option<Metadata>,
}

/// Tells also whether another book took the place of the known one, and gives
/// the cover to write.
fn read_files(
    root: &Path,
    data_dir: &Path,
    book: &Book,
    found: Found,
    stop: &Stop,
) -> Result<(Content, bool, Option<Cover>)> {
    let known = found.known.as_ref();
    let again = known.is_some_and(|known| known.fingerprint.is_none());
    // Only the rules are new, and the cover does not depend on them.
    let has_same_files = known.is_some_and(|known| known.is(&book.fingerprint()));
    let duration_ms = found.tracks.iter().map(|track| track.duration_ms).sum();
    let mut content = book::read(root, book, found.tracks, again, stop)?;
    let is_another = match found.replaced {
        // Nobody can tell yet which book it is: what is known stays.
        Some(_) if content.retry => {
            content.tracks.clear();
            false
        }
        Some(before) => content.is_another(&before, duration_ms),
        None => false,
    };
    let has_new_cover = !content.tracks.is_empty() && !has_same_files;
    let cover = if has_new_cover { store_cover(data_dir, &mut content, root) } else { None };
    Ok((content, is_another, cover))
}

/// Enough to know that nothing changed: neither the files, nor the server,
/// which may learn to read more of them.
fn mark(book: &Book) -> i64 {
    let mut hash = Sha256::new();
    hash.update(book.fingerprint());
    hash.update(env!("CARGO_PKG_VERSION"));
    let hash = hash.finalize();
    hash[..8].iter().fold(0, |mark, &byte| mark << 8 | i64::from(byte))
}

/// Whether a book left the place where it was. If its files are still there,
/// those found at `new` are a copy.
fn is_gone(folder: Option<&(PathBuf, identity::Known)>, tracks: &[Track], new: &Path) -> bool {
    let (Some((root, known)), Some(first)) = (folder, tracks.first()) else { return true };
    let old = root.join(&first.path);
    match walk::size_and_date(&old) {
        Ok(Some(now)) if now == (first.size, first.modified_at) => is_only_retyped(&old, new),
        // Another book took its place.
        Ok(Some(_)) => true,
        // A disk that is not mounted does not say that a book left.
        Ok(None) => identity::look(root, known).is_ok_and(|folder| folder.is_ok()),
        // Nobody knows now.
        Err(_) => false,
    }
}

/// On some disks "Émile" is still found after a change of case, or of the way
/// to write its accent.
fn is_only_retyped(old: &Path, new: &Path) -> bool {
    text::fold(&old.to_string_lossy()) == text::fold(&new.to_string_lossy())
}

/// The cover to write, or `None` to keep the one there is.
fn store_cover(data_dir: &Path, content: &mut Content, root: &Path) -> Option<Cover> {
    let nothing = || Cover { number: 0, color: String::new() };
    let Some(picture) = content.picture.take() else { return content.complete.then(nothing) };
    let path = match &picture {
        book::Picture::File(path) => path.clone(),
        book::Picture::Bytes(_) => root.join(content.tracks.first().map_or("", |t| &t.path)),
    };
    match cover::store(data_dir, picture) {
        Ok(cover) => Some(cover),
        Err(error) => {
            tracing::debug!(path = %path.display(), %error, "this cover cannot be read");
            let reason = content.refused(&error, Reason::CoverBroken);
            content.problems.push(Problem::new(root, &path.to_string_lossy(), reason));
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::{
        fs,
        sync::{Mutex, mpsc},
    };

    use serde_json::Value;

    use super::*;
    use crate::{
        Error,
        db::Db,
        jobs::{Kind, Rules},
    };

    /// A share that does not answer holds a thread for minutes. The job lasts as
    /// long as it does, or a restore would go on beside it.
    #[tokio::test]
    async fn a_thread_that_reads_is_a_part_of_the_job() {
        static SHARE: Mutex<Vec<mpsc::Sender<()>>> = Mutex::new(Vec::new());
        static KIND: Kind = Kind {
            name: "read",
            heavy: true,
            timeout: Duration::from_secs(60),
            attempts: 3,
            run: |_, task| {
                Box::pin(async move {
                    let (sender, answer) = mpsc::channel();
                    SHARE.lock().unwrap().push(sender);
                    let read = move |_: &Stop| {
                        let _ = answer.recv_timeout(Duration::from_secs(10));
                        Ok(())
                    };
                    on_a_thread(&task.stop, read).await
                })
            },
        };
        let is_asked = async || {
            while SHARE.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let home = tempfile::tempdir().unwrap();
        let app = App::new(Db::open(&home.path().join("test.db")).unwrap().0, home.path());
        let (kinds, grace) = (vec![&KIND].leak(), Duration::from_millis(10));
        jobs::start_with(&app, Rules { kinds, grace, ..Rules::default() });
        jobs::add(&app, &KIND, String::new(), Value::Null).await.unwrap();
        is_asked().await;
        assert!(!app.jobs.halt().await.ended);
        SHARE.lock().unwrap().clear();
        // Now it may start again.
        tokio::time::timeout(Duration::from_secs(5), is_asked()).await.unwrap();
        SHARE.lock().unwrap().clear();
    }

    /// There is a file for each book, and the disk may be slow.
    #[tokio::test]
    async fn looking_at_the_covers_stops_too() {
        let home = tempfile::tempdir().unwrap();
        let app = App::new(Db::open(&home.path().join("test.db")).unwrap().0, home.path());
        let book = "insert into library (id, name, created_at) values (1, 'Livres', 1);
             insert into item (library_id, title, sort_title, added_at, cover)
                 values (1, '', '', 1, 8)";
        app.db.write(|t| Ok(t.execute_batch(book)?)).await.unwrap();
        let (used, old) = (cover::original(home.path(), 8), cover::original(home.path(), 9));
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::write(used, "?").unwrap();
        fs::write(old, "?").unwrap();
        let stop = Stop::default();
        stop.now();
        let found = forget_lost_covers(&app, &stop, 1).await;
        assert!(matches!(found, Err(Error::Interrupted)));
        let removed = remove_old_covers(&app, &stop).await;
        assert!(matches!(removed, Err(Error::Interrupted)));

        // After a restore on a new machine, all of them are lost.
        let books =
            "with recursive n (i) as (select 100 union all select i + 1 from n where i < 3000)
             insert into item (library_id, title, sort_title, added_at, cover)
             select 1, '', '', 1, i from n";
        app.db.write(|t| Ok(t.execute_batch(books)?)).await.unwrap();
        let forgotten = async || -> i64 {
            let sql = "select count(*) from item where cover = 0";
            app.db.read(|c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap()
        };
        let stop = Stop::default();
        let tell = async {
            while forgotten().await == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            stop.now();
        };
        let (found, ()) = tokio::join!(forget_lost_covers(&app, &stop, 1), tell);
        assert!(matches!(found, Err(Error::Interrupted)));
        assert!(forgotten().await < 2900);
    }

    /// A share that leaves during a scan has no file any more, or no folder.
    #[tokio::test]
    async fn a_disk_that_leaves_takes_no_book_away() {
        let home = tempfile::tempdir().unwrap();
        let (root, away) = (home.path().join("books"), home.path().join("away"));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("other.mp3"), "?").unwrap();
        let db = Db::open(&home.path().join("test.db")).unwrap().0;
        let app = App::new(db, &home.path().join("data"));
        let books = "insert into library (id, name, created_at) values (1, 'Livres', 1);
             insert into library_folder (id, library_id, path) values (1, 1, '');
             insert into item (library_id, folder_id, path, title, sort_title, added_at)
                 values (1, 1, 'Le Phare', '', '', 1)";
        app.db.write(|t| Ok(t.execute_batch(books)?)).await.unwrap();
        let find_missing = async || {
            let stop = Stop::default();
            let mut scan = Scan::new(&app, &stop, 1).await.unwrap();
            scan.enter(1, root.to_str().unwrap());
            scan.find_missing(&[]).await.unwrap();
            let sql = "select count(*) from item where missing_at is not null";
            let missing: i64 =
                app.db.read(|c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap();
            (missing, scan.outcome.problems.first().map(|problem| problem.reason))
        };

        fs::rename(&root, &away).unwrap();
        assert_eq!(find_missing().await, (0, Some(Reason::FolderUnreadable)));
        fs::create_dir(&root).unwrap();
        assert_eq!(find_missing().await, (0, Some(Reason::FolderEmpty)));
        fs::remove_dir(&root).unwrap();
        fs::rename(&away, &root).unwrap();
        assert_eq!(find_missing().await, (1, None));
    }
}
