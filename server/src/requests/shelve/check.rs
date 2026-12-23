//! Finds the right book in a download, or says why it is not there.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::File,
    mem::take,
    path::Path,
};

use super::{
    Checked,
    Shelved::{self, Doubtful, Refused},
    Trust,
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

pub fn right_files(
    source: &Path,
    book: &Wanted,
    trust: Trust,
    stop: &Stop,
) -> Result<Checked<Files>> {
    let Some(download) = download::read(source, stop)? else {
        return Ok(Err(Refused("several_books")));
    };
    if download.sounds.is_empty() {
        let code = if download.has_unplayable { "format_not_supported" } else { "no_audio" };
        return Ok(Err(Refused(code)));
    }
    let sounds = download.sounds.into_iter().map(|found| read(found, stop));
    let sounds: Vec<Sound> = sounds.collect::<Result<_>>()?;
    let around = source.file_name().unwrap_or_default().to_string_lossy();
    let around = if source.is_dir() { &around } else { without_extension(&around) };
    let judge = Judge { known: Known::new(&book.metadata), wanted_ms: book.duration_ms, around };
    let chosen = match judge.choose(&sounds, trust) {
        Ok(chosen) => chosen,
        Err(answer) => return Ok(Err(answer)),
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
    fn choose(&self, sounds: &[Sound], trust: Trust) -> Checked<BTreeSet<usize>> {
        let all: BTreeSet<_> = (0..sounds.len()).collect();
        let Err(answer) = self.examine(&all, sounds) else { return Ok(all) };
        let mut right = self.right_parts(sounds);
        let largest = right.pop().unwrap_or_default();
        let is_only_one = right.iter().all(|other| other.is_subset(&largest));
        // What is left out may be the end of a longer edition, unless it is another book.
        let mut others = all.difference(&largest).map(|index| self.own_name(&sounds[*index]));
        let are_apart = others.all(|says| !matches!(says, Says::ThisBook | Says::Nothing));
        if !largest.is_empty() && is_only_one && are_apart {
            return Ok(largest);
        }
        if sounds.iter().any(|sound| !sound.is_whole) {
            return Err(Refused("broken_file"));
        }
        if trust == Trust::Person {
            return Ok(all);
        }
        // Another title or another author, but not everywhere: only a person can tell.
        let is_there = matches!(answer, Refused("other_title" | "other_author"))
            && sounds.iter().any(|sound| self.may_be_in(sound));
        Err(if !is_only_one || is_there { Doubtful("several_books") } else { answer })
    }

    /// The groups of files that are the book without any doubt, the largest one last.
    fn right_parts(&self, sounds: &[Sound]) -> Vec<BTreeSet<usize>> {
        if self.wanted_ms == 0 {
            // One chapter that names the book would look like the whole of it.
            return Vec::new();
        }
        let mut right = parts(sounds);
        right.retain(|part| self.examine(part, sounds) == Ok(true));
        right.sort_by_key(BTreeSet::len);
        right
    }

    /// Whether this file names the book, and nobody else as its author.
    fn may_be_in(&self, sound: &Sound) -> bool {
        !matches!(self.own_name(sound), Says::AnotherBook | Says::Nothing)
            && !self.known.are_others(&sound.authors)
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
    fn examine(&self, part: &BTreeSet<usize>, all: &[Sound]) -> Checked<bool> {
        let group: Vec<_> = part.iter().map(|index| &all[*index]).collect();
        if group.iter().any(|sound| !sound.is_whole) {
            return Err(Refused("broken_file"));
        }
        let has_asin = group.iter().all(|sound| self.known.is_asin(&sound.asin));
        let says = if has_asin { Says::ThisBook } else { self.title(&group) };
        let wrong_duration = self.wrong_duration(&group);
        let is_unknown = self.wanted_ms == 0;
        // The name of the whole download was accepted before, and its duration is right.
        let is_trusted = group.len() == all.len() && !is_unknown && wrong_duration.is_none();
        let says = match says {
            Says::TitleAndMore if is_trusted => Says::ThisBook,
            Says::TitleAndMore => Says::Doubt,
            says => says,
        };
        let has_other_author =
            !has_asin && group.iter().any(|sound| self.known.are_others(&sound.authors));
        let formats: HashSet<_> = group.iter().map(|sound| &sound.track.codec).collect();
        let problems = [
            (says == Says::AnotherBook).then_some(Refused("other_title")),
            has_other_author.then_some(Refused("other_author")),
            (says == Says::Doubt).then_some(Doubtful("doubtful_title")),
            wrong_duration,
            (are_separate(&group) || is_unknown && formats.len() > 1)
                .then_some(Doubtful("several_books")),
        ];
        let problems: Vec<_> = problems.into_iter().flatten().collect();
        // Nobody has to look at a doubt if something else is certain.
        let certain = problems.iter().find(|problem| matches!(problem, Refused(_)));
        if let Some(problem) = certain.or(problems.first()) {
            return Err(*problem);
        }
        let is_named = says == Says::ThisBook || self.is_named_outside(&group, all);
        if is_unknown && !is_named { Err(Doubtful("unknown_book")) } else { Ok(is_named) }
    }

    fn wrong_duration(&self, group: &[&Sound]) -> Option<Shelved> {
        let found: i64 = group.iter().map(|sound| sound.track.duration_ms).sum();
        let wanted = self.wanted_ms;
        let tolerance = |part: i64| TOLERANCE_MS.max(wanted / 100 * part);
        if wanted > 0 && found < wanted - tolerance(SHORTER) {
            let is_certain = has_a_gap(group);
            return Some(if is_certain { Refused("too_short") } else { Doubtful("too_short") });
        }
        (wanted > 0 && found > wanted + tolerance(LONGER)).then_some(Doubtful("too_long"))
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
        let answers = [Says::AnotherBook, Says::Doubt, Says::TitleAndMore, Says::ThisBook];
        match answers.into_iter().find(|answer| says.contains(answer)) {
            // One title may be the end of the other one.
            Some(Says::TitleAndMore) if albums.len() > 1 => Says::Doubt,
            answer => answer.unwrap_or(Says::Nothing),
        }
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

/// Whether the numbers of several files say that one of them is not there.
fn has_a_gap(group: &[&Sound]) -> bool {
    let mut discs: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
    for sound in group {
        let name = without_extension(name(sound.path()));
        // "01 - Un" or "Le Phare - 01".
        let mut words = name.split(|c: char| !c.is_ascii_digit());
        let mut ends = [words.next(), words.next_back()].into_iter().flatten();
        let track = sound.track.track.or_else(|| ends.find_map(|word| word.parse().ok()));
        let disc = sound.track.disc.or(sound.found.file.disc).unwrap_or(1);
        // Without a number for each one, nobody knows.
        if track.is_none_or(|track| !discs.entry(disc).or_default().insert(track)) {
            return false;
        }
    }
    let is_broken = |numbers: &BTreeSet<u16>| {
        numbers.iter().zip(numbers.iter().skip(1)).any(|(one, next)| next - one > 1)
    };
    // The second disc may start at 1, or go on from the first one.
    let first_track = discs.values().flatten().min();
    let starts_late = [first_track, discs.keys().next()].into_iter().flatten().any(|n| *n > 1);
    let disc_numbers = discs.keys().copied().collect();
    let mut numbers = discs.values().chain([&disc_numbers]);
    group.len() > 1 && (starts_late || numbers.any(is_broken))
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
