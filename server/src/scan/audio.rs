//! What an audio file says about itself. Nothing else opens one.

use std::{
    fs::File,
    io::{self, BufReader, ErrorKind, Seek},
    mem::take,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
};

use lofty::{
    aac::AacFile,
    config::ParseOptions,
    file::{AudioFile, FileType},
    flac::FlacFile,
    id3::v2::{Frame, Id3v2Tag},
    iff::{aiff::AiffFile, wav::WavFile},
    mp4::{Mp4Codec, Mp4File},
    mpeg::MpegFile,
    ogg::{OggPictureStorage, OpusFile, VorbisFile, tag::VorbisComments},
    picture::PictureType,
    probe::Probe,
    properties::FileProperties,
};
use mp4ameta::{DataIdent, ReadConfig};

use super::{frames, tags::Tags};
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
    if sound.duration_ms <= 0 {
        return Err(BROKEN);
    }
    sound.chapters.truncate(MAX_CHAPTERS);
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
        "mp3" => open_mp3(&file, picture, stop),
        "m4b" | "m4a" | "mp4" => open_mp4(&file, picture),
        "aac" => open_aac(&file, picture, stop),
        _ => open_other(&file, picture),
    }
}

fn options(picture: bool) -> ParseOptions {
    ParseOptions::new().read_cover_art(picture)
}

fn open_mp3(file: &File, picture: bool, stop: &Stop) -> Result<Sound> {
    let frames = frames::mp3(file, stop)?.ok_or(BROKEN)?;
    let mut sound = Sound {
        duration_ms: frames.duration_ms,
        codec: "mp3",
        channels: frames.channels,
        sample_rate: frames.sample_rate,
        ..Sound::default()
    };
    let mut reader = BufReader::new(file);
    reader.rewind()?;
    // Sound that can be played stays, even if its tags are damaged.
    let options = options(picture).read_properties(false);
    if let Ok(mut mp3) = MpegFile::read_from(&mut reader, options) {
        sound.add_id3(mp3.id3v2_mut().map(take));
        if let Some(old) = mp3.id3v1().filter(|_| sound.tags.is_empty()) {
            for (name, value) in
                [("TITLE", &old.title), ("ALBUM", &old.album), ("ARTIST", &old.artist)]
            {
                sound.tags.add(name, value.as_deref().unwrap_or_default());
            }
        }
    }
    Ok(sound)
}

fn open_aac(file: &File, picture: bool, stop: &Stop) -> Result<Sound> {
    let frames = frames::aac(file, stop)?.ok_or(BROKEN)?;
    let mut sound = Sound {
        duration_ms: frames.duration_ms,
        codec: "aac",
        channels: frames.channels,
        sample_rate: frames.sample_rate,
        ..Sound::default()
    };
    let mut reader = BufReader::new(file);
    reader.rewind()?;
    let options = options(picture).read_properties(false);
    if let Ok(mut aac) = AacFile::read_from(&mut reader, options) {
        sound.add_id3(aac.id3v2_mut().map(take));
    }
    Ok(sound)
}

fn open_mp4(file: &File, picture: bool) -> Result<Sound> {
    let mut reader = BufReader::new(file);
    let mp4 = Mp4File::read_from(&mut reader, ParseOptions::new().read_tags(false));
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

    reader.rewind()?;
    let everything = ReadConfig { read_image_data: picture, ..ReadConfig::DEFAULT };
    // A damaged list of chapters must not hide the tags.
    let tag = mp4ameta::Tag::read_with(&mut reader, &everything).or_else(|_| {
        reader.rewind()?;
        let tags = ReadConfig { read_chapter_list: false, read_chapter_track: false, ..everything };
        mp4ameta::Tag::read_with(&mut reader, &tags)
    });
    let Ok(mut tag) = tag else { return Ok(sound) };
    // Without the silence that some encoders put before the sound.
    let real = tag.duration().as_millis() as i64;
    if (1..sound.duration_ms).contains(&real) {
        sound.duration_ms = real;
    }
    // The list may be cut at 255 chapters: the one that says more is right.
    let (track, list) = (tag.take_chapter_track(), tag.take_chapter_list());
    let chapters = if track.len() >= list.len() { track } else { list };
    sound.chapters = chapters.into_iter().map(|c| (c.start.as_millis() as i64, c.title)).collect();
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
    let mut reader = BufReader::new(file);
    let probe = Probe::new(&mut reader).guess_file_type().map_err(broken)?;
    let kind = probe.file_type().ok_or(BROKEN)?;
    reader.rewind()?;
    let options = options(picture);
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
            let mut wav = WavFile::read_from(&mut reader, options).map_err(broken)?;
            sound.set("pcm", (*wav.properties()).into());
            sound.add_id3(wav.id3v2_mut().map(take));
        }
        FileType::Aiff => {
            let mut aiff = AiffFile::read_from(&mut reader, options).map_err(broken)?;
            sound.set("pcm", aiff.properties().clone().into());
            sound.add_id3(aiff.id3v2_mut().map(take));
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

    fn add_id3(&mut self, tag: Option<Id3v2Tag>) {
        for frame in tag.into_iter().flatten() {
            let id = frame.id_str().to_owned();
            match frame {
                // Several values are separated by a zero.
                Frame::Text(text) => {
                    text.value.split('\0').for_each(|value| self.tags.add(&id, value));
                }
                Frame::UserText(text) => self.tags.add(&text.description, &text.content),
                // Those with a description are notes from one program to itself.
                Frame::Comment(text) if text.description.is_empty() => {
                    self.tags.add("COMMENT", &text.content);
                }
                Frame::Timestamp(date) => self.tags.add(&id, &date.timestamp.to_string()),
                Frame::Chapter(chapter) => {
                    let title = chapter.title().unwrap_or_default().to_owned();
                    self.chapters.push((chapter.times.start.into(), title));
                }
                Frame::Picture(frame) => {
                    let front = frame.picture.pic_type() == PictureType::CoverFront;
                    if front || self.picture.is_none() {
                        self.picture = Some(frame.picture.into_owned().into_data());
                    }
                }
                _ => {}
            }
        }
    }
}
