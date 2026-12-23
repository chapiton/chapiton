//! Finds the right book in a download, or says why it is not there.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::File,
    mem::take,
    path::Path,
};

use super::{
    Checked,
    cut::is_cut,
    download::{self, Found, name, parent, without_disc, without_extension},
    titles::{Known, Says},
};
use crate::{
    Error, Result,
    jobs::Stop,
    requests::Wanted,
    scan::{
        audio,
        book::{self, Track},
        cover, names, walk,
    },
    text,
};

/// In parts of a hundred. A chapter that is missing makes a book shorter, and is worse than a slow
/// reader or a long presentation of the publisher.
const SHORTER: i64 = 3;
const LONGER: i64 = 5;
/// Catalogues count in minutes, and some copies have no credits.
const TOLERANCE_MS: i64 = 60 * 1000;

/// The files of one book, in the order of listening.
pub struct Files {
    pub sounds: Vec<Found>,
    pub cover: Option<Cover>,
}

/// Open since its first bytes said that it is a picture: nothing can take its place.
pub struct Cover {
    pub found: Found,
    pub file: File,
    /// Says what it is, whatever it was called.
    pub name: &'static str,
}

/// An audio file, and what it says.
struct Sound {
    found: Found,
    track: Track,
    album: String,
    authors: Vec<String>,
    asin: String,
    /// It can be read up to its end.
    is_whole: bool,
}

pub fn right_files(source: &Path, book: &Wanted, stop: &Stop) -> Result<Checked<Files>> {
    let Some(download) = download::read(source, stop)? else { return Ok(Err("several_books")) };
    if download.sounds.is_empty() {
        return Ok(Err(if download.has_unplayable { "format_not_supported" } else { "no_audio" }));
    }
    let sounds = download.sounds.into_iter().map(|found| read(found, stop));
    let sounds: Vec<Sound> = sounds.collect::<Result<_>>()?;
    let around = source.file_name().unwrap_or_default().to_string_lossy();
    let around = if source.is_dir() { &around } else { without_extension(&around) };
    let judge = Judge { known: Known::new(&book.metadata), wanted_ms: book.duration_ms, around };
    let chosen = match judge.choose(&sounds) {
        Ok(chosen) => chosen,
        Err(code) => return Ok(Err(code)),
    };
    let is_chosen: HashSet<_> =
        chosen.iter().map(|index| sounds[*index].path().to_owned()).collect();
    let folder = common_folder(is_chosen.iter().map(String::as_str)).to_owned();
    let (sounds, others): (Vec<_>, Vec<_>) =
        sounds.into_iter().partition(|sound| is_chosen.contains(sound.path()));
    // A picture beside several books may be the one of any of them.
    let is_alone = !others.iter().any(|other| walk::is_inside(other.path(), &folder));
    let mut pictures = download.pictures;
    pictures.retain(|picture| is_alone && walk::is_inside(&picture.file.path, &folder));
    let sounds = in_order(sounds);
    let cover = find_cover(pictures, &sounds, stop)?;
    Ok(Ok(Files { sounds, cover }))
}

fn read(found: Found, stop: &Stop) -> Result<Sound> {
    let file = found.open()?;
    let sound = match audio::read_file(file.try_clone()?, &found.file.path, false, stop) {
        Ok(sound) if is_cut(&file, &sound, stop)? => None,
        Ok(sound) => Some(sound),
        // Another error comes from the disk, and says nothing about the file.
        Err(Error::BadRequest(_)) => None,
        Err(error) => return Err(error),
    };
    let is_whole = sound.is_some();
    let sound = sound.unwrap_or_default();
    let (album, tags) = (sound.tags.album(), sound.tags.metadata());
    let track = Track { chapters: None, ..book::track(&found.file, sound) };
    let asin = tags.asin.unwrap_or_default();
    Ok(Sound { found, track, album, authors: tags.authors, asin, is_whole })
}

struct Judge<'a> {
    known: Known,
    /// 0 if nobody knows.
    wanted_ms: i64,
    /// The name of the download.
    around: &'a str,
}

impl Judge<'_> {
    /// All the files if they are the book, else the only ones among them that are it without any
    /// doubt.
    fn choose(&self, sounds: &[Sound]) -> Checked<BTreeSet<usize>> {
        let all: BTreeSet<_> = (0..sounds.len()).collect();
        let examine = |part: &BTreeSet<usize>| {
            let group: Vec<_> = part.iter().map(|index| &sounds[*index]).collect();
            self.examine(&group, sounds)
        };
        let Err(code) = examine(&all) else { return Ok(all) };
        if self.wanted_ms == 0 {
            // One chapter that names the book would look like the whole of it.
            return Err(code);
        }
        let mut right = parts(sounds);
        right.retain(|part| examine(part) == Ok(true));
        right.sort_by_key(BTreeSet::len);
        let Some(largest) = right.pop() else { return Err(code) };
        if !right.iter().all(|other| other.is_subset(&largest)) {
            return Err("several_books");
        }
        // What is left out may be the end of a longer edition, unless it is another book.
        let mut others = all.difference(&largest).map(|index| self.own_name(&sounds[*index]));
        let are_apart = others.all(|says| matches!(says, Says::Doubt | Says::AnotherBook));
        if are_apart { Ok(largest) } else { Err(code) }
    }

    /// The first thing that says which book this file is.
    fn own_name(&self, sound: &Sound) -> Says {
        let path = sound.path();
        let names = [without_extension(name(path)), name(without_disc(parent(path)))];
        let names = names.into_iter().filter(|name| !names::is_only_a_number(name));
        let mut says =
            std::iter::once(self.title(&[sound])).chain(names.map(|name| self.known.says(name)));
        says.find(|says| *says != Says::Nothing).unwrap_or(Says::Nothing)
    }

    /// Whether something names the book. If not, nothing says that it is another one.
    fn examine(&self, group: &[&Sound], all: &[Sound]) -> Checked<bool> {
        if group.iter().any(|sound| !sound.is_whole) {
            return Err("broken_file");
        }
        let has_asin = group.iter().all(|sound| self.known.is_asin(&sound.asin));
        let says = if has_asin { Says::ThisBook } else { self.title(group) };
        match says {
            Says::AnotherBook => return Err("other_title"),
            Says::Doubt => return Err("doubtful_title"),
            Says::ThisBook | Says::Nothing => {}
        }
        if !has_asin && group.iter().any(|sound| self.known.are_others(&sound.authors)) {
            return Err("other_author");
        }
        self.check_duration(group.iter().map(|sound| sound.track.duration_ms).sum())?;
        let formats: HashSet<_> = group.iter().map(|sound| &sound.track.codec).collect();
        if are_separate(group) || self.wanted_ms == 0 && formats.len() > 1 {
            return Err("several_books");
        }
        let is_named = says == Says::ThisBook || self.is_named_outside(group, all);
        if self.wanted_ms == 0 && !is_named {
            return Err("unknown_book");
        }
        Ok(is_named)
    }

    fn check_duration(&self, found: i64) -> Checked<()> {
        let wanted = self.wanted_ms;
        let tolerance = |part: i64| TOLERANCE_MS.max(wanted / 100 * part);
        if wanted > 0 && found < wanted - tolerance(SHORTER) {
            return Err("too_short");
        }
        if wanted > 0 && found > wanted + tolerance(LONGER) {
            return Err("too_long");
        }
        Ok(())
    }

    /// What the tags say. A title that all the files share is the one of the book.
    fn title(&self, group: &[&Sound]) -> Says {
        let title = group.first().map_or("", |sound| &sound.track.title);
        let is_shared = |sound: &&Sound| text::key(&sound.track.title) == text::key(title);
        let title = if group.iter().all(is_shared) { title } else { "" };
        if self.known.says(title) == Says::ThisBook {
            return Says::ThisBook;
        }
        let mut albums: BTreeSet<_> = group.iter().map(|sound| sound.album.clone()).collect();
        albums.remove("");
        let wholes: BTreeSet<_> = albums.iter().map(|album| names::without_part(album)).collect();
        if albums.len() > 1 && wholes.len() == 1 {
            // "Title, part 1" and "Title, part 2".
            albums = wholes;
        }
        if albums.is_empty() && !names::is_only_a_number(title) {
            albums.insert(title.to_owned());
        }
        let says: Vec<_> = albums.iter().map(|album| self.known.says(album)).collect();
        let answers = [Says::AnotherBook, Says::Doubt, Says::ThisBook];
        answers.into_iter().find(|answer| says.contains(answer)).unwrap_or(Says::Nothing)
    }

    /// Whether their only file has the name of the book, or the folder that holds these files and
    /// no other one.
    fn is_named_outside(&self, group: &[&Sound], all: &[Sound]) -> bool {
        let folder = common_folder(group.iter().map(|sound| sound.path()));
        let inside = all.iter().filter(|sound| walk::is_inside(sound.path(), folder));
        let folder = match folder {
            _ if inside.count() > group.len() => "",
            "" => self.around,
            folder => name(folder),
        };
        let file = match group {
            [only] => without_extension(name(only.path())),
            _ => "",
        };
        [folder, file].iter().any(|name| self.known.says(name) == Says::ThisBook)
    }
}

impl Sound {
    fn path(&self) -> &str {
        &self.found.file.path
    }
}

/// The books that there may be in a download: what is in one folder, what has one album in it, and
/// each file.
fn parts(sounds: &[Sound]) -> Vec<BTreeSet<usize>> {
    let mut groups: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for (index, sound) in sounds.iter().enumerate() {
        let folder = without_disc(parent(sound.path()));
        let album = Some(text::key(&sound.album));
        for group in [(folder, None), (folder, album), (sound.path(), None)] {
            groups.entry(group).or_default().insert(index);
        }
    }
    // Two of them may be the same files.
    groups.into_values().collect::<BTreeSet<_>>().into_iter().collect()
}

/// A scan would take these files for as many books.
fn are_separate(group: &[&Sound]) -> bool {
    let albums = group.iter().map(|sound| text::key(&names::without_part(&sound.album)));
    let albums: HashSet<_> = albums.filter(|album| !album.is_empty()).collect();
    group.len() > 1 && albums.len() == group.len()
}

/// The deepest folder that holds all these files, without the one of a disc.
fn common_folder<'a>(mut paths: impl Iterator<Item = &'a str>) -> &'a str {
    let first = paths.next().map_or("", parent);
    let common = paths.fold(first, |mut common, path| {
        while !walk::is_inside(path, common) {
            common = parent(common);
        }
        common
    });
    without_disc(common)
}

/// The order in which the scan would play them, if each folder were a disc.
fn in_order(mut sounds: Vec<Sound>) -> Vec<Found> {
    sounds.sort_by_cached_key(|sound| -> Vec<String> {
        without_extension(sound.path()).split('/').map(text::natural).collect()
    });
    let mut tracks: Vec<_> = sounds.iter_mut().map(|sound| take(&mut sound.track)).collect();
    let mut found: Vec<_> = sounds.into_iter().map(|sound| sound.found).collect();
    book::order(&mut tracks, found.iter().map(|found| &found.file));
    let places: HashMap<_, _> = tracks.into_iter().map(|track| track.path).zip(0..).collect();
    found.sort_by_key(|found| places.get(&found.file.path).copied());
    found
}

/// The picture that has the name of a cover, else the only one if the sound has none inside.
fn find_cover(mut pictures: Vec<Found>, sounds: &[Found], stop: &Stop) -> Result<Option<Cover>> {
    let rank = |picture: &Found| walk::picture_rank(name(&picture.file.path));
    pictures.retain(|picture| (1..=cover::MAX_SIZE as i64).contains(&picture.file.size));
    let is_only_one = pictures.len() == 1;
    pictures.sort_by_key(|picture| {
        (rank(picture).is_none(), picture.file.path.matches('/').count(), rank(picture))
    });
    let Some(found) = pictures.into_iter().next() else { return Ok(None) };
    if rank(&found).is_none() {
        let Some(first) = sounds.first().filter(|_| is_only_one) else { return Ok(None) };
        if audio::read_file(first.open()?, &first.file.path, true, stop)?.picture.is_some() {
            return Ok(None);
        }
    }
    let file = found.open()?;
    let name = match cover::kind(&file)? {
        Some("image/jpeg") => "cover.jpg",
        Some("image/png") => "cover.png",
        Some(_) => "cover.webp",
        None => return Ok(None),
    };
    Ok(Some(Cover { found, file, name }))
}
