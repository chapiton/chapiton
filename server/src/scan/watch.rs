//! Queues a scan when something changes in a library. It only makes the page
//! right sooner: network shares do not say what changes, and the system may
//! refuse to watch. So nothing depends on it.

use std::{
    collections::{HashMap, HashSet},
    fs,
    mem::replace,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use notify::{
    Config, ErrorKind, Event, EventKindMask, PathOp, RecommendedWatcher, RecursiveMode,
    WatchPathConfig, Watcher,
};
use tokio::runtime::Handle;

use super::{QUIET, queue, walk};
use crate::{Error, app::App, db::Db, jobs::Jobs};

/// Linux watches one folder at a time, so the scan says which ones matter. The
/// others watch all that is below a folder at once, and macOS would open several
/// files for each one that it is given.
pub const RECURSIVE: bool = !cfg!(target_os = "linux");
/// One copy makes a thousand events.
const PAUSE: Duration = Duration::from_secs(1);
/// When the system lost count of what changed, and where.
const ALL: u64 = 0;

/// The folders of all the libraries, as the last scan of each one found them.
#[derive(Default)]
pub struct Watch(Mutex<State>);

#[derive(Default)]
struct State {
    /// `None` until the server has started.
    watcher: Option<Box<dyn Watcher + Send>>,
    folders: HashMap<i64, HashSet<PathBuf>>,
    is_refused: bool,
}

impl State {
    fn refuse(&mut self, error: &notify::Error) {
        // Once, not at every scan.
        if !replace(&mut self.is_refused, true) {
            tracing::warn!(
                %error,
                "the system does not say what changes in the libraries: \
                 they are only scanned every few hours"
            );
        }
    }
}

impl Watch {
    pub fn start(&self, app: &App) {
        let config = Config::default().with_event_kinds(
            EventKindMask::CREATE
                | EventKindMask::REMOVE
                | EventKindMask::MODIFY_DATA
                | EventKindMask::MODIFY_NAME,
        );
        let changes = Changes {
            // Not the whole of `app`, which holds this watcher.
            db: app.db.clone(),
            jobs: app.jobs.clone(),
            data_dir: fs::canonicalize(&app.data_dir)
                .unwrap_or_else(|_| app.data_dir.to_path_buf()),
            runtime: Handle::current(),
            libraries: Arc::default(),
        };
        let heard = move |event| changes.hear(event);
        match RecommendedWatcher::new(heard, config) {
            Ok(watcher) => self.state().watcher = Some(Box::new(watcher)),
            Err(error) => self.state().refuse(&error),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Watches these folders for a library, and no other one. Tells whether
    /// some are new: something may have changed there since they were read.
    /// `None` if the system refuses.
    pub fn follow(&self, library: i64, mut folders: HashSet<PathBuf>) -> Option<bool> {
        if RECURSIVE {
            // To know the data folder, which may be below, by its real path.
            let real = |path: PathBuf| fs::canonicalize(&path).unwrap_or(path);
            folders = folders.into_iter().map(real).collect();
        }
        let mut state = self.state();
        if state.watcher.is_none() {
            return (!state.is_refused).then_some(false);
        }
        let before = state.folders.remove(&library).unwrap_or_default();
        let has_new = !folders.is_subset(&before);
        let mode = if RECURSIVE { RecursiveMode::Recursive } else { RecursiveMode::NonRecursive };
        let config = WatchPathConfig::new(mode).with_user_data(library.unsigned_abs());
        let gone = before.difference(&folders).cloned().map(PathOp::Unwatch);
        // Also those that are watched already: a folder that was removed and
        // made again is another one for the system. The system may refuse some of
        // them, and new books come in those at the top.
        let mut there: Vec<_> = folders.iter().cloned().collect();
        there.sort_unstable_by_key(|path| path.components().count());
        let there = there.into_iter().map(|path| PathOp::Watch(path, config.clone()));
        let mut remaining: Vec<_> = gone.chain(there).collect();
        state.folders.insert(library, folders);
        let watcher = state.watcher.as_mut()?;
        let refusal = loop {
            let Err(error) = watcher.update_paths(remaining) else { break None };
            let is_gone = matches!(error.origin, Some(PathOp::Unwatch(_)))
                || matches!(error.source.kind, ErrorKind::PathNotFound | ErrorKind::WatchNotFound);
            if !is_gone {
                break Some(error.source);
            }
            remaining = error.remaining;
        };
        if let Some(error) = refusal {
            state.refuse(&error);
            return None;
        }
        state.is_refused = false;
        Some(has_new)
    }

    /// Forgets the libraries that do not exist any more.
    pub fn keep(&self, libraries: &[i64]) {
        let gone: Vec<_> = {
            let state = self.state();
            state.folders.keys().filter(|id| !libraries.contains(id)).copied().collect()
        };
        for library in gone {
            self.follow(library, HashSet::new());
            self.state().folders.remove(&library);
        }
    }
}

/// Runs on the thread of the watcher.
struct Changes {
    db: Db,
    jobs: Jobs,
    /// The server writes there all the time, and it may be in a library.
    data_dir: PathBuf,
    runtime: Handle,
    /// Those that changed a moment ago.
    libraries: Arc<Mutex<HashSet<u64>>>,
}

impl Changes {
    fn hear(&self, event: notify::Result<Event>) {
        let library = match event {
            Ok(event) if event.need_rescan() => ALL,
            Ok(event) => {
                let is_ignored = |path: &PathBuf| {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    walk::is_ignored(&name) || path.starts_with(&self.data_dir)
                };
                if !event.paths.is_empty() && event.paths.iter().all(is_ignored) {
                    return;
                }
                event.user_data().unwrap_or(ALL)
            }
            Err(_) => ALL,
        };
        let libraries = Arc::clone(&self.libraries);
        if !libraries.lock().unwrap_or_else(PoisonError::into_inner).insert(library) {
            return;
        }
        let (db, jobs) = (self.db.clone(), self.jobs.clone());
        self.runtime.spawn(async move {
            tokio::time::sleep(PAUSE).await;
            libraries.lock().unwrap_or_else(PoisonError::into_inner).remove(&library);
            let library = i64::try_from(library).ok().filter(|_| library != ALL);
            match db.write(move |t| queue(t, library, QUIET)).await {
                Ok(()) => jobs.wake(),
                // The server stops.
                Err(Error::Interrupted) => {}
                Err(error) => tracing::warn!(%error, "a change in a library is forgotten"),
            }
        });
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::path::Path;

    use notify::event::{CreateKind, EventKind, Flag};
    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;
    use crate::{
        jobs::Task,
        scan::{self, run},
        settings,
    };

    /// A system that watches so many folders, and none that is called "gone".
    struct Small {
        limit: usize,
        watched: Arc<Mutex<HashSet<PathBuf>>>,
    }

    impl Watcher for Small {
        fn new<F: notify::EventHandler>(_: F, _: Config) -> notify::Result<Self> {
            unreachable!()
        }

        fn watch(&mut self, path: &Path, _: RecursiveMode) -> notify::Result<()> {
            let mut watched = self.watched.lock().unwrap();
            if path.ends_with("gone") {
                return Err(notify::Error::path_not_found());
            }
            if watched.len() == self.limit && !watched.contains(path) {
                return Err(notify::Error::new(ErrorKind::MaxFilesWatch));
            }
            watched.insert(path.to_owned());
            Ok(())
        }

        fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
            let was_there = self.watched.lock().unwrap().remove(path);
            was_there.then_some(()).ok_or_else(notify::Error::watch_not_found)
        }

        fn kind() -> notify::WatcherKind {
            notify::WatcherKind::NullWatcher
        }
    }

    #[tokio::test]
    async fn only_what_people_change_counts() {
        let data = TempDir::new().unwrap();
        let changes = Changes {
            db: Db::open(&data.path().join("test.db")).unwrap().0,
            jobs: Jobs::default(),
            data_dir: "/books/chapiton".into(),
            runtime: Handle::current(),
            libraries: Arc::default(),
        };
        let after = |event: Event| {
            changes.hear(Ok(event));
            std::mem::take(&mut *changes.libraries.lock().unwrap())
        };
        let created = |path: &str| {
            Event::new(EventKind::Create(CreateKind::File)).add_path(path.into()).set_user_data(7)
        };
        for path in ["/books/.hidden", "/books/a/1.mp3.part", "/books/chapiton/chapiton.db-wal"] {
            assert_eq!(after(created(path)), HashSet::new(), "{path}");
        }
        for path in ["/books/a", "/books/a/1.mp3", "/books/chapiton 2/1.mp3"] {
            assert_eq!(after(created(path)), HashSet::from([7]), "{path}");
        }
        // The system lost count: it may be anywhere.
        let lost = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert_eq!(after(lost), HashSet::from([ALL]));
    }

    fn folders(names: &[&str]) -> HashSet<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn it_follows_the_folders_of_the_last_scan() {
        let (watch, watched) = (Watch::default(), Arc::<Mutex<HashSet<PathBuf>>>::default());
        // Before the start there is nothing to follow, and nothing is wrong.
        assert_eq!(watch.follow(1, folders(&["a"])), Some(false));
        watch.state().watcher = Some(Box::new(Small { limit: 4, watched: Arc::clone(&watched) }));

        assert_eq!(watch.follow(1, folders(&["a", "gone", "b"])), Some(true));
        assert_eq!(watch.follow(1, folders(&["a", "gone", "b"])), Some(false));
        assert_eq!(watch.follow(2, folders(&["c"])), Some(true));
        assert_eq!(*watched.lock().unwrap(), folders(&["a", "b", "c"]));
        assert_eq!(watch.follow(1, folders(&["b", "d"])), Some(true));
        assert_eq!(*watched.lock().unwrap(), folders(&["b", "c", "d"]));

        // The system refuses, then there is room again.
        assert_eq!(watch.follow(1, folders(&["b", "d", "e", "f"])), None);
        watch.keep(&[1]);
        assert_eq!(watch.follow(1, folders(&["b", "d", "e", "f"])), Some(false));
        assert_eq!(*watched.lock().unwrap(), folders(&["b", "d", "e", "f"]));
        // Those at the top, where new books come, are never the ones that it refuses.
        for name in ["x", "y", "z"] {
            let all = ["1", "2", "3", "4", "5"].map(|book| format!("{name}/a/{book}"));
            let top = [name, &format!("{name}/a")];
            let all: Vec<_> = all.iter().map(String::as_str).chain(top).collect();
            assert_eq!(watch.follow(1, folders(&all)), None);
            assert!(folders(&top).is_subset(&watched.lock().unwrap()), "{name}");
        }
    }

    /// A server with a library, on a system that watches so many folders.
    async fn server(data: &Path, books: &Path, limit: usize) -> App {
        let app = App::new(Db::open(&data.join("test.db")).unwrap().0, data);
        app.watch.state().watcher = Some(Box::new(Small { limit, watched: Arc::default() }));
        let folder = books.to_str().unwrap().to_owned();
        let fill = app.db.write(move |t| {
            t.execute("insert into library (id, name, created_at) values (1, '', 0)", [])?;
            let sql = "insert into library_folder (library_id, path) values (1, ?1)";
            Ok(t.execute(sql, [folder])?)
        });
        fill.await.unwrap();
        app
    }

    async fn scan(app: &App) {
        let task = Task { id: 0, key: "1".into(), payload: Value::Null, stop: Default::default() };
        (scan::LIBRARY.run)(app.clone(), task).await.unwrap();
    }

    /// The other systems watch all that is below a folder at once.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_folders_of_single_books_are_all_watched_or_none() {
        let (data, books) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let app = server(data.path(), books.path(), usize::MAX).await;
        let add = |number: usize| {
            let book = books.path().join(number.to_string());
            fs::create_dir(&book).unwrap();
            fs::write(book.join("1.mp3"), "a").unwrap();
        };
        let many = walk::MAX_WATCHED - 10;
        (0..many).for_each(add);
        scan(&app).await;
        assert_eq!(app.watch.state().folders[&1].len(), many + 1);
        (many..walk::MAX_WATCHED).for_each(add);
        // Somebody made the folder of an author, and copies the books later.
        let author = books.path().join("Ada Marsh");
        fs::create_dir(&author).unwrap();
        fs::write(author.join(".hidden"), "").unwrap();
        scan(&app).await;
        // Those where a new book comes.
        let expected = HashSet::from([books.path().to_owned(), author]);
        assert_eq!(app.watch.state().folders[&1], expected);
    }

    #[tokio::test]
    async fn a_system_that_refuses_does_not_stop_the_scan() {
        let (data, books) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        fs::write(books.path().join("notes.txt"), "").unwrap();
        let app = server(data.path(), books.path(), 0).await;
        scan(&app).await;
        let path = books.path().to_str().unwrap();
        let read = app.db.read(|c| {
            let jobs = "select count(*) from job";
            let outcome: Option<Value> = settings::get(c, &run::setting(1))?;
            Ok((outcome.unwrap(), c.query_row(jobs, [], |row| row.get::<_, i64>(0))?))
        });
        let (outcome, jobs) = read.await.unwrap();
        assert_eq!(outcome["problems"], json!([{ "path": path, "reason": "not_watched" }]));
        // Looking again in a minute would change nothing.
        assert_eq!(jobs, 0);
    }
}
