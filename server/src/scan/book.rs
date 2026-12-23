//! Reads the files of one book, and puts together what they say about it.

use std::{
    collections::{HashMap, HashSet},
    io::ErrorKind,
    path::{Path, PathBuf},
};

use super::{
    Problem, Reason,
    audio::{self, Sound},
    json::{self, Json},
    names,
    walk::{Book, File},
};
use crate::{
    Error, Result,
    catalog::mime,
    import::matching::{isbn, same_duration},
    jobs::Stop,
    metadata::Metadata,
    text::key,
};

/// One audio file, as the database keeps it.
#[derive(Default)]
pub struct Track {
    /// Known to the database already.
    pub id: Option<i64>,
    pub path: String,
    pub size: i64,
    pub modified_at: i64,
    pub duration_ms: i64,
    pub codec: String,
    pub channels: i64,
    pub sample_rate: i64,
    pub title: String,
    /// From the tags of the file.
    pub disc: Option<u16>,
    pub track: Option<u16>,
    /// Its tags are among those that say what the book is.
    pub describes: bool,
    /// Inside the file, when it has several. `None` if nobody remembers them:
    /// those of the book came from the file beside it.
    pub chapters: Option<Vec<(i64, String)>>,
}

impl Track {
    /// The same content, whatever its name.
    pub fn is(&self, file: &File) -> bool {
        (self.size, self.modified_at) == (file.size, file.modified_at)
    }
}

pub enum Picture {
    File(PathBuf),
    Bytes(Vec<u8>),
}

/// What there is to write about a book.
pub struct Content {
    /// In the order of listening.
    pub tracks: Vec<Track>,
    /// `None` if no file could be opened this time: what is known stays.
    pub metadata: Option<Metadata>,
    /// `None` in the same way.
    pub chapters: Option<Vec<(i64, String)>>,
    /// Whether they are not those inside the files, but those of the file beside
    /// the book.
    pub has_outer_chapters: bool,
    pub picture: Option<Picture>,
    /// Every file was read: a cover that was not found does not exist.
    pub complete: bool,
    /// The system refused to read a file, which may be fine the next time.
    pub retry: bool,
    pub problems: Vec<Problem>,
}

impl Content {
    pub fn duration_ms(&self) -> i64 {
        self.tracks.iter().map(|track| track.duration_ms).sum()
    }

    /// Whether these are clearly not the files of the book that was in this
    /// place. A better copy of it is still the same book.
    pub fn is_another(&self, book: &Book, before: &Metadata, duration_ms: i64) -> bool {
        let Some(now) = &self.metadata else { return false };
        let is_as_long = same_duration(duration_ms, self.duration_ms());
        let both = [before, now];
        let authors: Vec<_> =
            both.iter().flat_map(|book| &book.authors).map(|name| key(name)).collect();
        let series: Vec<_> =
            both.iter().flat_map(|book| &book.series).map(|series| key(&series.name)).collect();
        // The name of the folder says nothing: it did not change.
        let named = key(&named(book).0.title);
        let has_same_title = [&before.title, &now.title].map(|title| key(title)).contains(&named)
            || names::is_same_title(&before.title, &now.title, &authors, &series);
        let code = |code: &Option<String>| code.as_deref().unwrap_or_default().to_uppercase();
        let codes = [
            [&before.asin, &now.asin].map(code),
            [&before.isbn, &now.isbn].map(|number| isbn(&code(number))),
        ];
        let mut codes = codes.iter().filter(|[a, b]| !a.is_empty() && !b.is_empty()).peekable();
        if codes.peek().is_none() {
            return !has_same_title && !is_as_long;
        }
        // Each shop gives its own number to the same recording.
        codes.all(|[a, b]| a != b) && !(has_same_title && is_as_long)
    }

    /// Why a file was not read. What the system refused is read again by the
    /// next scan, what is `broken` is not.
    pub fn refused(&mut self, error: &Error, broken: Reason) -> Reason {
        self.retry |= is_refused(error);
        if is_refused(error) { Reason::FileUnreadable } else { broken }
    }
}

fn is_refused(error: &Error) -> bool {
    matches!(error, Error::Io(error)
        if !matches!(error.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof))
}

/// `known` are the files of this book that the database knows. They are not
/// opened again unless their size or their date changed, except the one that
/// describes the book: what its tags say is kept nowhere else. With `again`,
/// all of them are.
pub fn read(
    root: &Path,
    book: &Book,
    known: Vec<Track>,
    again: bool,
    stop: &Stop,
) -> Result<Content> {
    let mut content = Content {
        tracks: Vec::with_capacity(book.sounds.len()),
        metadata: None,
        chapters: None,
        has_outer_chapters: false,
        picture: book.picture.as_ref().map(|file| Picture::File(root.join(&file.path))),
        complete: true,
        retry: false,
        problems: Vec::new(),
    };
    let json = match &book.json {
        Some(file) => json::read(&root.join(&file.path)).unwrap_or_else(|error| {
            let reason = content.refused(&error, Reason::JsonBroken);
            content.problems.push(Problem::new(root, &file.path, reason));
            Json::default()
        }),
        None => Json::default(),
    };
    let is_there = |track: &Track| book.sounds.iter().any(|file| track.is(file));
    // What it said before stays until it can be read again.
    let is_waited_for = content.retry && known.iter().any(is_there);
    let has_outer_chapters = !json.chapters.is_empty()
        || is_waited_for && known.iter().any(|track| track.chapters.is_none());

    // One of those that said what the book is may be gone: others say it.
    let mut describing = known.iter().filter(|track| track.describes).peekable();
    let is_described = describing.peek().is_some() && describing.all(is_there);
    let mut dates = HashMap::new();
    for track in &known {
        *dates.entry((track.size, track.modified_at)).or_insert(0) += 1;
    }
    let mut lost_description = false;
    for (file, same) in book.sounds.iter().zip(find_known(known, &book.sounds)) {
        let is_named =
            is_waited_for || content.metadata.as_ref().is_some_and(|tags| !tags.title.is_empty());
        // Files of one size and one date may have changed places.
        let is_sure = dates.get(&(file.size, file.modified_at)) == Some(&1);
        let has_nothing_new = |track: &Track| {
            is_sure
                && track.is(file)
                && (is_named || is_described && !track.describes)
                && (has_outer_chapters || track.chapters.is_some())
        };
        if !again && same.as_ref().is_some_and(has_nothing_new) {
            content.complete = false;
            content.tracks.extend(same);
            continue;
        }
        match audio::read(&root.join(&file.path), content.picture.is_none(), stop) {
            Ok(mut sound) => {
                content.picture = content.picture.or(sound.picture.take().map(Picture::Bytes));
                let says_more = content.metadata.is_none() || !sound.tags.album().is_empty();
                let describes = !is_named && says_more;
                if describes {
                    fill(content.metadata.get_or_insert_default(), sound.tags.metadata());
                }
                let id = same.and_then(|track| track.id);
                content.tracks.push(Track { id, describes, ..track(file, sound) });
            }
            Err(Error::Interrupted) => return Err(Error::Interrupted),
            Err(error) => {
                let reason = content.refused(&error, Reason::FileBroken);
                content.complete &= reason == Reason::FileBroken;
                content.problems.push(Problem::new(root, &file.path, reason));
                let kept = same.filter(|_| reason == Reason::FileUnreadable);
                lost_description |= kept.as_ref().is_some_and(|track| track.describes);
                content.tracks.extend(kept);
            }
        }
    }
    order(&mut content.tracks, &book.sounds);
    if let Some(tags) = content.metadata.take().filter(|_| !lost_description) {
        let title =
            if let [only] = &content.tracks[..] { only.title.clone() } else { String::new() };
        content.metadata = Some(describe(book, json.metadata, tags, title));
    }
    let are_known = content.tracks.iter().all(|track| track.chapters.is_some());
    content.has_outer_chapters = has_outer_chapters || !are_known;
    if !content.has_outer_chapters || !json.chapters.is_empty() {
        let title = content.metadata.as_ref().map(|metadata| metadata.title.as_str());
        let chapters = chapters(&content.tracks, json.chapters, title.unwrap_or_default());
        content.chapters = Some(chapters);
    }
    Ok(content)
}

/// What is known of each file. First the same content in its place, then the
/// same one that was renamed, then another one that took its name.
fn find_known(known: Vec<Track>, files: &[File]) -> Vec<Option<Track>> {
    let mut known: Vec<_> = known.into_iter().map(Some).collect();
    let mut found: Vec<_> = files.iter().map(|_| None).collect();
    let rules: [fn(&Track, &File) -> bool; 3] = [
        |track, file| track.path == file.path && track.is(file),
        |track, file| track.is(file),
        |track, file| track.path == file.path,
    ];
    for is_same in rules {
        for (file, found) in files.iter().zip(&mut found).filter(|(_, found)| found.is_none()) {
            let mut left = known.iter_mut();
            let same = left.find(|track| track.as_ref().is_some_and(|track| is_same(track, file)));
            let same = same.and_then(Option::take);
            *found = same.map(|track| Track { path: file.path.clone(), ..track });
        }
    }
    found
}

/// Whether every file is a book of its own, or the file that the system refused
/// and that would tell.
pub type Separate = std::result::Result<bool, Problem>;

/// All their albums are known, and all different. It opens files until it knows,
/// `first` ones first.
pub fn are_separate(
    root: &Path,
    files: &[File],
    first: impl Fn(&File) -> bool,
    stop: &Stop,
) -> Result<Separate> {
    let (mut albums, mut refused) = (HashSet::new(), None);
    let (first, others): (Vec<_>, Vec<_>) = files.iter().partition(|file| first(file));
    for file in first.into_iter().chain(others) {
        let album = match audio::read(&root.join(&file.path), false, stop) {
            Ok(sound) => key(&names::without_part(&sound.tags.album())),
            Err(Error::Interrupted) => return Err(Error::Interrupted),
            Err(error) => {
                if is_refused(&error) {
                    refused = Some(Problem::new(root, &file.path, Reason::FileUnreadable));
                }
                continue;
            }
        };
        if album.is_empty() || !albums.insert(album) {
            return Ok(Ok(false));
        }
    }
    let are_several = albums.len() > 1;
    Ok(refused.filter(|_| !are_several).map_or(Ok(are_several), Err))
}

fn track(file: &File, sound: Sound) -> Track {
    Track {
        id: None,
        path: file.path.clone(),
        size: file.size,
        modified_at: file.modified_at,
        duration_ms: sound.duration_ms,
        codec: sound.codec.to_owned(),
        channels: sound.channels,
        sample_rate: sound.sample_rate,
        title: names::clip(sound.tags.title(), names::MAX_NAME),
        disc: sound.tags.disc(),
        track: sound.tags.track(),
        describes: false,
        chapters: Some(sound.chapters),
    }
}

/// By disc and by track if the tags give each file its own place. Otherwise the
/// files stay in the order of their names.
fn order(tracks: &mut [Track], files: &[File]) {
    let folders: HashMap<_, _> = files.iter().map(|file| (&file.path, file.disc)).collect();
    let place = |track: &Track| {
        let disc = track.disc.or_else(|| folders.get(&track.path).copied().flatten());
        (disc, track.track)
    };
    let places: HashSet<_> = tracks.iter().map(place).collect();
    let discs = places.iter().filter(|(disc, _)| disc.is_some()).count();
    let complete = places.iter().all(|(_, track)| track.is_some());
    let unique = places.len() == tracks.len();
    if unique && complete && (discs == 0 || discs == places.len()) {
        tracks.sort_by_key(place);
    }
}

/// What its folder says about a book, and the number of the volume.
fn named(book: &Book) -> (Metadata, String) {
    // The only file of the book gives it its name, without ".m4b".
    let path = match mime(&book.path).and_then(|_| book.path.rsplit_once('.')) {
        Some((path, _)) if book.sounds.iter().any(|file| file.path == book.path) => path,
        _ => &book.path,
    };
    names::read(path)
}

/// The best source first: the file beside the book, its tags, then its folders.
fn describe(book: &Book, mut metadata: Metadata, tags: Metadata, title: String) -> Metadata {
    fill(&mut metadata, tags);
    fill(&mut metadata, Metadata { title, ..Metadata::default() });
    let (mut named, number) = named(book);
    // "Genre/Author/Title" is not a series named after its author.
    named.series.retain(|series| !metadata.authors.iter().any(|a| key(a) == key(&series.name)));
    fill(&mut metadata, named);
    if let [series] = &mut metadata.series[..]
        && series.number.is_empty()
    {
        series.number = number;
    }
    if metadata.title.is_empty() {
        // Its folder is named with spaces only.
        metadata.title = "?".to_owned();
    }
    metadata
}

/// Completes what is not known yet.
fn fill(metadata: &mut Metadata, other: Metadata) {
    fn text(field: &mut String, other: String) {
        if field.is_empty() {
            *field = other;
        }
    }
    fn list<T>(field: &mut Vec<T>, other: Vec<T>) {
        if field.is_empty() {
            *field = other;
        }
    }
    text(&mut metadata.title, other.title);
    text(&mut metadata.subtitle, other.subtitle);
    text(&mut metadata.description, other.description);
    text(&mut metadata.publisher, other.publisher);
    text(&mut metadata.language, other.language);
    list(&mut metadata.authors, other.authors);
    list(&mut metadata.narrators, other.narrators);
    list(&mut metadata.series, other.series);
    list(&mut metadata.genres, other.genres);
    metadata.year = metadata.year.or(other.year);
    metadata.asin = metadata.asin.take().or(other.asin);
    metadata.isbn = metadata.isbn.take().or(other.isbn);
}

/// The chapters of the book. The first one starts with it, none after its end.
fn chapters(tracks: &[Track], known: Vec<(i64, String)>, book: &str) -> Vec<(i64, String)> {
    let end: i64 = tracks.iter().map(|track| track.duration_ms).sum();
    let mut chapters: Vec<_> = known.into_iter().filter(|(start, _)| *start < end).collect();
    if chapters.is_empty() {
        // A title that all the files share is the one of the book.
        let shared = tracks.iter().all(|track| key(&track.title) == key(&tracks[0].title));
        let mut start = 0;
        for track in tracks {
            let inside = track.chapters.as_deref().unwrap_or_default();
            if inside.is_empty() && tracks.len() > 1 {
                let real = !shared && key(&track.title) != key(book);
                chapters.push((start, if real { track.title.clone() } else { String::new() }));
            }
            let inside = inside.iter().filter(|(at, _)| *at < track.duration_ms);
            chapters.extend(inside.map(|(at, title)| (start + at, title.clone())));
            start += track.duration_ms;
        }
    }
    chapters.sort_by_key(|(start, _)| *start);
    if let Some(first) = chapters.first_mut() {
        first.0 = 0;
    }
    chapters.dedup_by_key(|(start, _)| *start);
    for (_, title) in &mut chapters {
        *title = names::clip(title, names::MAX_NAME);
        if names::is_only_a_number(title) {
            // The page counts them in the language of the person.
            title.clear();
        }
    }
    chapters
}
