//! What an audio file says about itself. Nothing else opens one.

use std::{
    fs::File,
    io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
};

use lofty::{
    config::ParseOptions,
    file::{AudioFile, FileType},
    flac::FlacFile,
    iff::{aiff::AiffFile, wav::WavFile},
    mp4::{Mp4Codec, Mp4File},
    ogg::{OggPictureStorage, OpusFile, VorbisFile, tag::VorbisComments},
    probe::Probe,
    properties::FileProperties,
};
use mp4ameta::{DataIdent, ReadConfig};

use super::{cover, frames, id3, names, tags::Tags};
use crate::{Error, Result, jobs::Stop};

/// The files that make a book, and what a browser calls them.
const FORMATS: [(&str, &str); 12] = [
    ("mp3", "audio/mpeg"),
    ("m4b", "audio/mp4"),
    ("m4a", "audio/mp4"),
    ("mp4", "audio/mp4"),
    ("aac", "audio/aac"),
    ("flac", "audio/flac"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("wav", "audio/wav"),
    ("aif", "audio/aiff"),
    ("aiff", "audio/aiff"),
];
/// Sound that no browser plays: better said than left out in silence.
const OTHERS: [&str; 8] = ["aax", "aaxc", "wma", "ape", "mka", "wv", "amr", "ra"];

/// Tags may hold anything.
const MAX_CHAPTERS: usize = 10_000;
/// What reading the tags of one file may take: a picture as text, and the rest.
const MAX_READ: usize = cover::MAX_SIZE as usize / 3 * 4 + 4 * 1024 * 1024;
/// Three for a chapter of an MP4 file, which is the most demanding.
const MAX_READS: usize = 100_000;
/// Ten thousand hours. A damaged header may say millions of years, and adding
/// two of them is an error.
const MAX_DURATION: i64 = 10_000 * 60 * 60 * 1000;

#[derive(Default)]
pub struct Sound {
    pub duration_ms: i64,
    pub codec: &'static str,
    pub channels: i64,
    pub sample_rate: i64,
    /// Where each one starts in this file. Empty if there are less than two.
    pub chapters: Vec<(i64, String)>,
    pub tags: Tags,
    pub picture: Option<Vec<u8>>,
}

fn extension(name: &str) -> String {
    name.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase()).unwrap_or_default()
}

/// `None` if it is not an audio file that can be played.
pub fn mime(name: &str) -> Option<&'static str> {
    let extension = extension(name);
    FORMATS.iter().find(|(known, _)| *known == extension).map(|(_, mime)| *mime)
}

pub fn is_unplayable(name: &str) -> bool {
    OTHERS.contains(&extension(name).as_str())
}

/// Reads one file. Any error other than `Interrupted` means that it is broken.
pub fn read(path: &Path, picture: bool, stop: &Stop) -> Result<Sound> {
    stop.check()?;
    // These readers meet every kind of damaged file, and one of them could
    // panic: that file is broken, and the others are read.
    let sound = catch_unwind(AssertUnwindSafe(|| open(path, picture, stop)));
    let mut sound = sound.unwrap_or(Err(BROKEN))?;
    if !(1..=MAX_DURATION).contains(&sound.duration_ms) {
        return Err(BROKEN);
    }
    if sound.chapters.len() < 2 {
        // One chapter for the whole file is its title.
        let title = sound.chapters.pop().map(|(_, title)| title).unwrap_or_default();
        sound.tags.set_missing_title(&title);
    }
    Ok(sound)
}

const BROKEN: Error = Error::BadRequest("this audio file cannot be read");

/// Tells a damaged file from one that the system could not read this time.
fn broken(error: impl std::error::Error + 'static) -> Error {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(&error);
    while let Some(error) = cause {
        if let Some(error) = error.downcast_ref::<io::Error>()
            && !matches!(error.kind(), ErrorKind::UnexpectedEof | ErrorKind::InvalidData)
        {
            return Error::Io(error.kind().into());
        }
        cause = error.source();
    }
    BROKEN
}

fn open(path: &Path, picture: bool, stop: &Stop) -> Result<Sound> {
    let file = File::open(path)?;
    match extension(&path.to_string_lossy()).as_str() {
        "mp3" => open_frames(&file, "mp3", frames::mp3(&file, stop)?, picture),
        "aac" => open_frames(&file, "aac", frames::aac(&file, stop)?, picture),
        "m4b" | "m4a" | "mp4" => open_mp4(&file, picture),
        _ => open_other(&file, picture),
    }
}

/// Stops a reader that follows a crafted file: without it, a hundred bytes in
/// the right place announce billions of chapters.
struct Limited<'a> {
    reader: BufReader<&'a File>,
    bytes: usize,
    reads: usize,
}

impl<'a> Limited<'a> {
    fn new(file: &'a File) -> io::Result<Self> {
        let mut reader = BufReader::new(file);
        reader.rewind()?;
        Ok(Self { reader, bytes: MAX_READ, reads: MAX_READS })
    }

    fn count(&mut self) -> io::Result<()> {
        self.reads = self.reads.checked_sub(1).ok_or(ErrorKind::InvalidData)?;
        Ok(())
    }
}

impl Read for Limited<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.count()?;
        if self.bytes == 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        let length = buffer.len().min(self.bytes);
        let read = self.reader.read(&mut buffer[..length])?;
        self.bytes -= read;
        Ok(read)
    }
}

impl Seek for Limited<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.count()?;
        // Without it, each move would empty the buffer and read it again.
        match to {
            SeekFrom::Current(offset) => {
                self.reader.seek_relative(offset)?;
                self.reader.stream_position()
            }
            to => self.reader.seek(to),
        }
    }
}

/// These two formats only have ID3 tags.
fn open_frames(
    file: &File,
    codec: &'static str,
    frames: Option<frames::Sound>,
    picture: bool,
) -> Result<Sound> {
    let frames = frames.ok_or(BROKEN)?;
    let mut sound = Sound {
        duration_ms: frames.duration_ms,
        codec,
        channels: frames.channels,
        sample_rate: frames.sample_rate,
        ..Sound::default()
    };
    let mut reader = BufReader::new(file);
    reader.rewind()?;
    id3::read(&mut reader, picture, &mut sound);
    if sound.tags.is_empty() {
        id3::read_old(&mut reader, &mut sound)?;
    }
    Ok(sound)
}

fn open_mp4(file: &File, picture: bool) -> Result<Sound> {
    let options = ParseOptions::new().read_tags(false);
    let mp4 = Mp4File::read_from(&mut Limited::new(file)?, options);
    let mp4 = mp4.map_err(broken)?;
    let properties = mp4.properties();
    let mut sound = Sound {
        duration_ms: properties.duration().as_millis() as i64,
        codec: match properties.codec() {
            Some(Mp4Codec::AAC) => "aac",
            Some(Mp4Codec::ALAC) => "alac",
            Some(Mp4Codec::MP3) => "mp3",
            Some(Mp4Codec::FLAC) => "flac",
            _ => "",
        },
        channels: properties.channels().map_or(0, i64::from),
        sample_rate: properties.sample_rate().map_or(0, i64::from),
        ..Sound::default()
    };

    // What is damaged, or too large, must not hide the rest.
    let read = |(track, list, image)| {
        let options = ReadConfig {
            read_chapter_track: track,
            read_chapter_list: list,
            read_image_data: image,
            ..ReadConfig::DEFAULT
        };
        Some((mp4ameta::Tag::read_with(&mut Limited::new(file).ok()?, &options).ok()?, image))
    };
    let less = [
        (true, true, picture),
        (true, true, false),
        (false, true, picture),
        (false, false, picture),
        (false, false, false),
    ];
    let tag = less.into_iter().find_map(read);
    let Some((mut tag, picture)) = tag else { return Ok(sound) };
    // Without the silence that some encoders put before the sound. A header that
    // says much less is wrong.
    let real = tag.duration().as_millis() as i64;
    if (1.max(sound.duration_ms - 1000)..sound.duration_ms).contains(&real) {
        sound.duration_ms = real;
    }
    // The list may be cut at 255 chapters: the one that says more is right.
    let (track, list) = (tag.take_chapter_track(), tag.take_chapter_list());
    let chapters = if track.len() >= list.len() { track } else { list };
    for chapter in chapters {
        sound.add_chapter(chapter.start.as_millis() as i64, chapter.title);
    }
    if picture {
        sound.picture = tag.take_artwork().map(|image| image.data);
    }
    for (name, value) in tag.strings() {
        match name {
            DataIdent::Freeform { name, .. } => sound.tags.add(name, value),
            DataIdent::Fourcc(code) => {
                sound.tags.add(&code.0.map(char::from).iter().collect::<String>(), value);
            }
        }
    }
    let number = |number: Option<u16>| number.map(|n| n.to_string()).unwrap_or_default();
    sound.tags.add("TRACKNUMBER", &number(tag.track_number()));
    sound.tags.add("DISCNUMBER", &number(tag.disc_number()));
    sound.tags.add("MOVEMENT", &number(tag.movement_index()));
    Ok(sound)
}

fn open_other(file: &File, picture: bool) -> Result<Sound> {
    let probe = Probe::new(Limited::new(file)?).guess_file_type().map_err(broken)?;
    let kind = probe.file_type().ok_or(BROKEN)?;
    // Sound that can be played stays, even if its tags are damaged or huge.
    let options = ParseOptions::new;
    for options in [options().read_cover_art(picture), options().read_cover_art(false)] {
        if let Ok(sound) = read_other(file, kind, options, picture) {
            return Ok(sound);
        }
    }
    read_other(file, kind, options().read_tags(false), picture)
}

fn read_other(file: &File, kind: FileType, options: ParseOptions, picture: bool) -> Result<Sound> {
    let mut reader = Limited::new(file)?;
    let mut sound = Sound::default();
    match kind {
        FileType::Flac => {
            let mut flac = FlacFile::read_from(&mut reader, options).map_err(broken)?;
            sound.set("flac", (*flac.properties()).into());
            sound.picture = first_picture(&mut flac);
            sound.add_comments(flac.vorbis_comments_mut());
        }
        FileType::Opus => {
            let mut opus = OpusFile::read_from(&mut reader, options).map_err(broken)?;
            sound.set("opus", (*opus.properties()).into());
            sound.add_comments(Some(opus.vorbis_comments_mut()));
        }
        FileType::Vorbis => {
            let mut vorbis = VorbisFile::read_from(&mut reader, options).map_err(broken)?;
            sound.set("vorbis", (*vorbis.properties()).into());
            sound.add_comments(Some(vorbis.vorbis_comments_mut()));
        }
        FileType::Wav => {
            let wav = WavFile::read_from(&mut reader, { options }.read_tags(false));
            sound.set("pcm", (*wav.map_err(broken)?.properties()).into());
            sound.add_chunk(file, picture)?;
        }
        FileType::Aiff => {
            let aiff = AiffFile::read_from(&mut reader, { options }.read_tags(false));
            sound.set("pcm", aiff.map_err(broken)?.properties().clone().into());
            sound.add_chunk(file, picture)?;
        }
        _ => return Err(BROKEN),
    }
    Ok(sound)
}

fn first_picture(pictures: &mut impl OggPictureStorage) -> Option<Vec<u8>> {
    let first = !pictures.pictures().is_empty();
    first.then(|| pictures.remove_picture(0).0.into_data())
}

impl Sound {
    fn set(&mut self, codec: &'static str, properties: FileProperties) {
        self.codec = codec;
        self.duration_ms = properties.duration().as_millis() as i64;
        self.channels = properties.channels().map_or(0, i64::from);
        self.sample_rate = properties.sample_rate().map_or(0, i64::from);
    }

    fn add_comments(&mut self, comments: Option<&mut VorbisComments>) {
        let Some(comments) = comments else { return };
        for (name, value) in comments.items() {
            self.tags.add(name, value);
        }
        self.picture = self.picture.take().or_else(|| first_picture(comments));
    }

    fn add_chunk(&mut self, file: &File, picture: bool) -> Result<()> {
        let mut reader = BufReader::new(file);
        reader.rewind()?;
        if id3::find(&mut reader)? {
            id3::read(&mut reader, picture, self);
        }
        Ok(())
    }

    /// Where a chapter starts, and its title.
    pub fn add_chapter(&mut self, start: i64, title: String) {
        if self.chapters.len() < MAX_CHAPTERS {
            self.chapters.push((start, names::clip(&title, names::MAX_NAME)));
        }
    }
}
