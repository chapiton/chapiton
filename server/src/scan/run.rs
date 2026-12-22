//! Compares the folders of a library with the database, one book at a time.
//!
//! A book never disappears from the database: people listened to it. Without
//! its files it is missing, and it is the same book when they come back, even
//! somewhere else.

use std::{
    collections::HashSet,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{
    Problem, Reason,
    book::{self, Content, Track},
    cover::{self, Cover},
    walk::{self, Book, File, Walk},
};
use crate::{
    Error, Result,
    app::{App, now_ms},
    jobs::{self, Stop, Task},
    metadata, settings, text,
};

/// A book that changed less than this ago is probably still being copied.
pub const QUIET: Duration = Duration::from_secs(60);
const MAX_PROBLEMS: usize = 100;
const PAGE: usize = 200;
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

pub fn setting(library: i64) -> String {
    format!("scan.{library}")
}

/// Scans a whole library. Returns how many books are to be looked at again.
pub async fn library(app: &App, task: &Task, library: i64) -> Result<i64> {
    let folders = "select id, path from library_folder where library_id = ?1 order by path";
    let folders: Vec<(i64, String)> = app
        .db
        .read(move |c| {
            let mut statement = c.prepare(folders)?;
            let rows = statement.query_map([library], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await?;
    let mut scan = Scan::new(app, &task.stop, library).await?;
    let count = folders.len();
    for (index, (id, path)) in folders.into_iter().enumerate() {
        scan.enter(id, &path);
        let progress = |part: f64| ((index as f64 + part) / count as f64 * 1000.0) as u16;
        scan.folder(task, progress).await?;
    }
    scan.outcome.missing = app
        .db
        .read(move |c| {
            let sql = "select count(*) from item where library_id = ?1 and missing_at is not null";
            Ok(c.query_row(sql, [library], |row| row.get(0))?)
        })
        .await?;
    let waiting = scan.outcome.waiting;
    let outcome = Outcome { finished_at: Some(now_ms()), ..scan.outcome };
    app.db
        .write(move |t| {
            metadata::clean(t)?;
            let sql = "update library set scanned_at = ?2 where id = ?1";
            if t.execute(sql, (library, outcome.finished_at))? > 0 {
                settings::set(t, &setting(library), &outcome)?;
            }
            Ok(())
        })
        .await?;
    remove_old_covers(app).await?;
    Ok(waiting)
}

/// Reads one book again. Returns whether it must be looked at later, because
/// its files are still changing.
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
    scan.enter(folder, &root);
    let root = scan.root.clone();
    let (start, data_dir) = (path.clone(), app.data_dir.clone());
    let (mut walk, found) = blocking(move || {
        let is_file = root.join(&start).is_file();
        let folder = if is_file { start.rsplit_once('/').map_or("", |(f, _)| f) } else { &start };
        let mut walk = Walk::new(&root, folder, &data_dir)?;
        let found = walk.next();
        Ok((walk, found))
    })
    .await?;
    if walk.is_empty {
        walk.problems.push(Problem::new(&scan.root, "", Reason::FolderEmpty));
    } else {
        if let Some(found) = found {
            scan.visit(found).await?;
        }
        let alone = scan.outcome.waiting == 0 && walk.unreadable.is_empty();
        if alone && !scan.seen.contains(&item) {
            scan.set_missing(vec![item]).await?;
        }
    }
    let waiting = scan.outcome.waiting > 0;
    let whole = Problem::new(&scan.root, &path, Reason::FileBroken).path;
    let found: Vec<_> = walk.problems.into_iter().chain(scan.outcome.problems).collect();
    app.db
        .write(move |t| {
            metadata::clean(t)?;
            let mut outcome: Outcome = settings::get(t, &setting(library))?.unwrap_or_default();
            outcome.problems.retain(|problem| !walk::is_inside(&problem.path, &whole));
            for problem in found {
                outcome.add_problem(problem);
            }
            settings::set(t, &setting(library), &outcome)
        })
        .await?;
    Ok(waiting)
}

impl Outcome {
    fn add_problem(&mut self, problem: Problem) {
        if self.problems.len() < MAX_PROBLEMS && !self.problems.contains(&problem) {
            self.problems.push(problem);
        }
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Error::Interrupted)?
}

async fn remove_old_covers(app: &App) -> Result<()> {
    let used: HashSet<i64> = app
        .db
        .read(|c| {
            let mut statement = c.prepare("select cover from item where cover <> 0")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await?;
    let data_dir = app.data_dir.clone();
    blocking(move || cover::sweep(&data_dir, &used)).await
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
    seen: HashSet<i64>,
    before: Vec<Problem>,
    outcome: Outcome,
}

/// A book of the database.
struct Known {
    id: i64,
    fingerprint: Option<Vec<u8>>,
    is_missing: bool,
    /// A person chose its cover.
    has_own_cover: bool,
}

impl Known {
    fn is(&self, fingerprint: &[u8; 32]) -> bool {
        self.fingerprint.as_deref().is_some_and(|known| known.starts_with(fingerprint))
    }
}

impl<'a> Scan<'a> {
    async fn new(app: &'a App, stop: &'a Stop, library: i64) -> Result<Self> {
        let (last, before) = app
            .db
            .read(move |c| {
                let last = "select coalesce(max(id), 0) from item";
                let before: Option<Outcome> = settings::get(c, &setting(library))?;
                Ok((c.query_row(last, [], |row| row.get(0))?, before.unwrap_or_default().problems))
            })
            .await?;
        let (folder, root) = (0, Path::new("").into());
        let (seen, outcome) = (HashSet::new(), Outcome::default());
        Ok(Self { app, stop, library, folder, root, last, seen, before, outcome })
    }

    fn enter(&mut self, folder: i64, path: &str) {
        self.folder = folder;
        self.root = Path::new(path).into();
    }

    fn problem(&mut self, path: &str, reason: Reason) {
        self.outcome.add_problem(Problem::new(&self.root, path, reason));
    }

    async fn folder(&mut self, task: &Task, progress: impl Fn(f64) -> u16) -> Result<()> {
        let Some(mut walk) = self.open().await? else { return Ok(()) };
        let (mut total, mut reported) = (0, Instant::now());
        loop {
            self.stop.check()?;
            let (back, found) = blocking(move || {
                let found = walk.next();
                Ok((walk, found))
            })
            .await?;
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
        // The disk may have left while it was being read.
        if self.open().await?.is_some() {
            self.find_missing(&walk.unreadable).await?;
        }
        Ok(())
    }

    /// `None` if the folder cannot be read, or lost everything at once: a disk
    /// that is not mounted must not empty the library.
    async fn open(&mut self) -> Result<Option<Walk>> {
        let (root, data_dir) = (self.root.clone(), self.app.data_dir.clone());
        let Ok(walk) = blocking(move || Ok(Walk::new(&root, "", &data_dir)?)).await else {
            self.problem("", Reason::FolderUnreadable);
            return Ok(None);
        };
        if walk.is_empty {
            let folder = self.folder;
            let sql = "select exists
                 (select 1 from item where folder_id = ?1 and missing_at is null)";
            let had_books =
                self.app.db.read(move |c| Ok(c.query_row(sql, [folder], |row| row.get(0))?));
            if had_books.await? {
                self.problem("", Reason::FolderEmpty);
                return Ok(None);
            }
        }
        Ok(Some(walk))
    }

    /// Looks at the files of one folder.
    async fn visit(&mut self, found: Book) -> Result<()> {
        // A file beside the folders of the library is a book.
        let found: Vec<_> =
            if found.path.is_empty() { found.split().collect() } else { vec![found] };
        for book in found.into_iter().filter(|book| !book.sounds.is_empty()) {
            if book.is_recent(now_ms(), QUIET.as_millis() as i64) {
                self.outcome.waiting += 1;
                self.leave(&book).await?;
                continue;
            }
            let (book, is_separate) = self.is_separate(book).await?;
            if is_separate {
                for book in book.split() {
                    self.book(book).await?;
                }
            } else {
                self.book(book).await?;
            }
        }
        Ok(())
    }

    /// Whatever is known there stays as it is.
    async fn leave(&mut self, book: &Book) -> Result<()> {
        let folder = self.folder;
        let mut paths = vec![book.path.clone()];
        paths.extend(book.sounds.iter().map(|file| file.path.clone()));
        let known: Vec<i64> = self
            .app
            .db
            .read(move |c| {
                let known = paths.iter().map(|path| at(c, folder, path));
                Ok(known.collect::<Result<Vec<_>>>()?.into_iter().flatten().map(|k| k.id).collect())
            })
            .await?;
        self.seen.extend(known);
        Ok(())
    }

    /// Whether the files of a folder are as many books.
    async fn is_separate(&self, book: Book) -> Result<(Book, bool)> {
        if book.sounds.len() < 2 || book.sounds.iter().any(|file| file.disc.is_some()) {
            return Ok((book, false));
        }
        let folder = self.folder;
        let place = |file: &File| (file.path.clone(), file.fingerprint());
        let places: Vec<_> = book.sounds.iter().map(place).collect();
        let (path, fingerprint) = (book.path.clone(), book.fingerprint());
        // What is already decided, or the files that the folder had.
        let (decided, known) = self
            .app
            .db
            .read(move |c| {
                let whole = at(c, folder, &path)?;
                if whole.as_ref().is_some_and(|whole| whole.is(&fingerprint)) {
                    return Ok((Some(false), Vec::new()));
                }
                let known = whole.map_or_else(|| Ok(Vec::new()), |whole| tracks(c, &whole))?;
                if places.iter().all(|(path, _)| known.iter().any(|track| track.path == *path)) {
                    return Ok((Some(false), Vec::new()));
                }
                // One of them did not change: it is still the book it was, and
                // the others are beside it.
                for (path, fingerprint) in places {
                    if at(c, folder, &path)?.is_some_and(|part| part.is(&fingerprint)) {
                        return Ok((Some(true), Vec::new()));
                    }
                }
                Ok((None, known))
            })
            .await?;
        if let Some(decided) = decided {
            return Ok((book, decided));
        }
        let (root, stop) = (self.root.clone(), self.stop.clone());
        blocking(move || {
            let is_new = |file: &File| !known.iter().any(|track| track.is(file));
            let is_separate = book::are_separate(&root, &book.sounds, is_new, &stop)?;
            Ok((book, is_separate))
        })
        .await
    }

    async fn book(&mut self, book: Book) -> Result<()> {
        let fingerprint = book.fingerprint();
        let (folder, path) = (self.folder, book.path.clone());
        let known = self
            .app
            .db
            .read(move |c| {
                let Some(known) = at(c, folder, &path)? else { return Ok(None) };
                let tracks = if known.is(&fingerprint) { Vec::new() } else { tracks(c, &known)? };
                Ok(Some((known, tracks)))
            })
            .await?;
        if let Some((known, _)) = &known
            && known.is(&fingerprint)
        {
            return self.unchanged(known, &book).await;
        }

        // None of the files that this path had: another book took its place,
        // and this one may come from somewhere else.
        let shares = |tracks: &[Track]| {
            let is_there = |file: &File| tracks.iter().any(|t| t.path == file.path || t.is(file));
            book.sounds.iter().any(is_there)
        };
        let is_same = known.as_ref().is_some_and(|(_, tracks)| shares(tracks));
        let known = if is_same {
            known
        } else {
            let dates = book.sounds.iter().map(|file| (file.size, file.modified_at)).collect();
            self.moved(&book, dates, |track| track.modified_at).await?.or(known)
        };
        let (known, tracks) = known.unzip();

        let (root, stop) = (self.root.clone(), self.stop.clone());
        let data_dir = self.app.data_dir.clone();
        let wants_cover = known.as_ref().is_none_or(|known| !known.has_own_cover);
        let (book, mut content, cover) = blocking(move || {
            let mut content = book::read(&root, &book, tracks.unwrap_or_default(), &stop)?;
            let cover =
                if wants_cover { store_cover(&data_dir, &mut content, &root) } else { None };
            Ok((book, content, cover))
        })
        .await?;
        for problem in content.problems.drain(..) {
            self.outcome.add_problem(problem);
        }
        if content.tracks.is_empty() {
            // Without any sound that can be read there is no book. If only the
            // system refused, what is known stays.
            self.seen.extend(known.filter(|_| content.retry).map(|known| known.id));
            return Ok(());
        }
        let known = match known {
            Some(known) => Some(known),
            None => {
                let files = content.tracks.iter().map(|t| (t.size, t.duration_ms)).collect();
                self.moved(&book, files, |track| track.duration_ms).await?.map(|(known, _)| known)
            }
        };

        let is_new = known.is_none();
        let place = Place { library: self.library, folder: self.folder, path: book.path };
        let known = known.map(|known| known.id);
        let written =
            self.app.db.write(move |t| write(t, &place, known, &fingerprint, &content, cover));
        self.seen.insert(written.await?);
        self.outcome.books += 1;
        if is_new {
            self.outcome.added += 1;
        } else {
            self.outcome.changed += 1;
        }
        Ok(())
    }

    async fn unchanged(&mut self, known: &Known, book: &Book) -> Result<()> {
        let id = known.id;
        self.seen.insert(id);
        self.outcome.books += 1;
        if known.is_missing {
            let sql = "update item set missing_at = null where id = ?1";
            self.app.db.write(move |t| Ok(t.execute(sql, [id])?)).await?;
            self.outcome.changed += 1;
        }
        // Its files were not opened, so what was wrong with them still is.
        let whole = Problem::new(&self.root, &book.path, Reason::FileBroken).path;
        for problem in self.before.iter().filter(|problem| problem.reason.is_in_a_file()) {
            if walk::is_inside(&problem.path, &whole) {
                self.outcome.add_problem(problem.clone());
            }
        }
        Ok(())
    }

    /// Finds the book that had these files somewhere else. `files` are their
    /// sizes with something that `value` gives for the files of a known book.
    async fn moved(
        &self,
        book: &Book,
        mut files: Vec<(i64, i64)>,
        value: fn(&Track) -> i64,
    ) -> Result<Option<(Known, Vec<Track>)>> {
        files.sort_unstable();
        let (library, last, size) = (self.library, self.last, book.size());
        let candidates = self
            .app
            .db
            .read(move |c| {
                let mut statement = c.prepare_cached(
                    "select item.id, fingerprint, missing_at is not null, edited,
                         library_folder.path
                     from item left join item_detail on item_id = item.id
                     left join library_folder on library_folder.id = folder_id
                     where item.library_id = ?1 and size = ?2 and item.id <= ?3",
                )?;
                let mut rows = statement.query([library, size, last])?;
                let mut candidates = Vec::new();
                while let Some(row) = rows.next()? {
                    let known = known(row)?;
                    let tracks = tracks(c, &known)?;
                    let mut same: Vec<_> = tracks.iter().map(|t| (t.size, value(t))).collect();
                    same.sort_unstable();
                    if same == files {
                        candidates.push((known, tracks, row.get::<_, Option<String>>(4)?));
                    }
                }
                Ok(candidates)
            })
            .await?;
        let candidates: Vec<_> =
            candidates.into_iter().filter(|(known, ..)| !self.seen.contains(&known.id)).collect();
        if candidates.is_empty() {
            return Ok(None);
        }
        let path = book.sounds.first().map(|file| self.root.join(&file.path)).unwrap_or_default();
        blocking(move || {
            // If its files are still there, this one is a copy.
            let is_gone = |tracks: &[Track], root: &Option<String>| {
                let (Some(root), Some(first)) = (root, tracks.first()) else { return true };
                let old = Path::new(root).join(&first.path);
                !old.exists() || is_only_retyped(&old, &path)
            };
            let mut candidates = candidates.into_iter();
            let found = candidates.find(|(_, tracks, root)| is_gone(tracks, root));
            Ok(found.map(|(known, tracks, _)| (known, tracks)))
        })
        .await
    }

    async fn find_missing(&mut self, unreadable: &[String]) -> Result<()> {
        let (folder, mut after) = (self.folder, String::new());
        loop {
            let page = self.app.db.read(move |c| page(c, folder, &after)).await?;
            let Some((_, last)) = page.last() else { return Ok(()) };
            after = last.clone();
            let unknown = |path: &str| unreadable.iter().any(|f| walk::is_inside(path, f));
            let gone = page.iter().filter(|(id, path)| !self.seen.contains(id) && !unknown(path));
            let gone: Vec<_> = gone.map(|(id, _)| *id).collect();
            if !gone.is_empty() {
                self.set_missing(gone).await?;
            }
        }
    }

    async fn set_missing(&self, items: Vec<i64>) -> Result<()> {
        let sql = "update item set missing_at = ?2 where id = ?1 and missing_at is null";
        let write = self.app.db.write(move |t| {
            for item in items {
                t.prepare_cached(sql)?.execute([item, now_ms()])?;
            }
            Ok(())
        });
        write.await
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
            content.problems.push(Problem::new(root, &path.to_string_lossy(), Reason::FileBroken));
            None
        }
    }
}

/// The books of a folder that are not missing yet, in the order of their paths.
pub const PRESENT: &str = "select id, path from item
     where folder_id = ?1 and path > ?2 and missing_at is null order by path limit ?3";

fn page(c: &Connection, folder: i64, after: &str) -> Result<Vec<(i64, String)>> {
    let mut statement = c.prepare_cached(PRESENT)?;
    let read = |row: &rusqlite::Row| Ok((row.get(0)?, row.get(1)?));
    let rows = statement.query_map(params![folder, after, PAGE as i64], read)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn known(row: &rusqlite::Row) -> rusqlite::Result<Known> {
    let edited: Option<String> = row.get(3)?;
    Ok(Known {
        id: row.get(0)?,
        fingerprint: row.get(1)?,
        is_missing: row.get(2)?,
        has_own_cover: edited.is_some_and(|fields| fields.contains("\"cover\"")),
    })
}

/// The book that has this path.
fn at(c: &Connection, folder: i64, path: &str) -> Result<Option<Known>> {
    let sql = "select id, fingerprint, missing_at is not null, edited
         from item left join item_detail on item_id = id where folder_id = ?1 and path = ?2";
    Ok(c.prepare_cached(sql)?.query_row(params![folder, path], known).optional()?)
}

/// The files of a book as they were read, with the chapters inside them.
fn tracks(c: &Connection, item: &Known) -> Result<Vec<Track>> {
    let mut chapters: Vec<(i64, String)> = c
        .prepare_cached("select start_ms, title from chapter where item_id = ?1 order by start_ms")?
        .query_map([item.id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut numbers = item.fingerprint.as_deref().unwrap_or_default().get(32..).unwrap_or_default();
    let mut tracks = Vec::new();
    let mut statement = c.prepare_cached(
        "select id, path, size, modified_at, start_ms, duration_ms, codec, channels, sample_rate,
             title
         from file where item_id = ?1 order by position",
    )?;
    let mut rows = statement.query([item.id])?;
    while let Some(row) = rows.next()? {
        let (start, duration_ms): (i64, i64) = (row.get(4)?, row.get(5)?);
        let inside = chapters.iter().take_while(|(at, _)| *at < start + duration_ms).count();
        let mut inside: Vec<_> = chapters.drain(..inside).collect();
        inside.iter_mut().for_each(|(at, _)| *at = (*at - start).max(0));
        if inside.len() < 2 {
            // It only stands for the file, and is made again from its title.
            inside.clear();
        }
        let (disc, track);
        (disc, numbers) = take_number(numbers);
        (track, numbers) = take_number(numbers);
        tracks.push(Track {
            id: Some(row.get(0)?),
            path: row.get(1)?,
            size: row.get(2)?,
            // Without a fingerprint somebody asked to read every file again.
            modified_at: if item.fingerprint.is_some() { row.get(3)? } else { i64::MIN },
            duration_ms,
            codec: row.get(6)?,
            channels: row.get(7)?,
            sample_rate: row.get(8)?,
            title: row.get(9)?,
            disc,
            track,
            chapters: inside,
        });
    }
    Ok(tracks)
}

/// The fingerprint in the database also holds the disc and the track of each
/// file, which nothing else needs: adding a file to a book puts it in its place
/// without opening the others.
fn add_numbers(fingerprint: &[u8; 32], tracks: &[Track]) -> Vec<u8> {
    let mut all = fingerprint.to_vec();
    for number in tracks.iter().flat_map(|track| [track.disc, track.track]) {
        all.extend(number.unwrap_or(u16::MAX).to_le_bytes());
    }
    all
}

fn take_number(numbers: &[u8]) -> (Option<u16>, &[u8]) {
    match numbers {
        [a, b, rest @ ..] => {
            (Some(u16::from_le_bytes([*a, *b])).filter(|number| *number != u16::MAX), rest)
        }
        _ => (None, numbers),
    }
}

struct Place {
    library: i64,
    folder: i64,
    path: String,
}

fn write(
    t: &Transaction,
    place: &Place,
    known: Option<i64>,
    fingerprint: &[u8; 32],
    content: &Content,
    cover: Option<Cover>,
) -> Result<i64> {
    let exists = |sql, id| t.prepare_cached(sql)?.exists([id]);
    // Changed or removed by somebody since the scan started.
    if !exists("select 1 from library_folder where id = ?1", place.folder)? {
        return Err(Error::NotFound);
    }
    let now = now_ms();
    let known = match known {
        Some(id) if exists("select 1 from item where id = ?1", id)? => id,
        _ => t
            .prepare_cached(
                "insert into item (library_id, title, sort_title, added_at)
                 values (?1, '', '', ?2) returning id",
            )?
            .query_row([place.library, now], |row| row.get(0))?,
    };
    // Another book was there. It waits for its files to be found elsewhere.
    t.prepare_cached(
        "update item set folder_id = null, missing_at = coalesce(missing_at, ?4)
         where folder_id = ?1 and path = ?2 and id <> ?3",
    )?
    .execute(params![place.folder, place.path, known, now])?;
    // Nothing equals no fingerprint at all: the book is read again next time.
    let mut fingerprint = add_numbers(fingerprint, &content.tracks);
    if content.retry {
        fingerprint[..32].fill(0);
    }
    t.prepare_cached(
        "update item set folder_id = ?2, path = ?3, fingerprint = ?4, missing_at = null,
             duration_ms = ?5, size = ?6, updated_at = ?7
         where id = ?1",
    )?
    .execute(params![
        known,
        place.folder,
        place.path,
        fingerprint,
        content.duration_ms(),
        content.tracks.iter().map(|track| track.size).sum::<i64>(),
        now
    ])?;
    if let Some(metadata) = &content.metadata {
        metadata::write_found(t, known, metadata)?;
    }
    write_files(t, known, &content.tracks)?;

    // Read here: a person may have changed them during the scan.
    let edited = metadata::edited(t, known)?;
    if let Some(cover) = cover.filter(|_| !edited.contains("cover")) {
        t.prepare_cached("update item set cover = ?2, color = ?3 where id = ?1")?
            .execute(params![known, cover.number, cover.color])?;
    }
    if !edited.contains("chapters") {
        t.prepare_cached("delete from chapter where item_id = ?1")?.execute([known])?;
        let mut insert = t.prepare_cached("insert into chapter values (?1, ?2, ?3)")?;
        for (start, title) in &content.chapters {
            insert.execute(params![known, start, title])?;
        }
    }
    Ok(known)
}

/// A file keeps its number as long as it is there: a player may be reading it.
fn write_files(t: &Transaction, item: i64, tracks: &[Track]) -> Result<()> {
    let kept: HashSet<_> = tracks.iter().filter_map(|track| track.id).collect();
    let before: Vec<i64> = t
        .prepare_cached("select id from file where item_id = ?1")?
        .query_map([item], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for gone in before.iter().filter(|id| !kept.contains(id)) {
        t.prepare_cached("delete from file where id = ?1")?.execute([gone])?;
    }
    let mut start = 0;
    for (position, track) in tracks.iter().enumerate() {
        let seconds = track.duration_ms.max(1) as f64 / 1000.0;
        t.prepare_cached(
            "insert or replace into file (id, item_id, position, path, size, modified_at,
                 start_ms, duration_ms, mime, codec, bitrate, channels, sample_rate, title)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )?
        .execute(params![
            track.id.filter(|id| before.contains(id)),
            item,
            position as i64,
            track.path,
            track.size,
            track.modified_at,
            start,
            track.duration_ms,
            super::audio::mime(&track.path).unwrap_or_default(),
            track.codec,
            (track.size as f64 * 8.0 / seconds) as i64,
            track.channels,
            track.sample_rate,
            track.title
        ])?;
        start += track.duration_ms;
    }
    Ok(())
}
