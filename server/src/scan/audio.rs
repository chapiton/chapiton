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

use super::{
    comments::{self, MAX_COMMENTS},
    cover,
    flac::Flac,
    frames, id3, names,
    source::{Source, read_at},
    streamed,
    tags::Tags,
};
use crate::{Error, Result, catalog::extension, jobs::Stop};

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

pub fn is_unplayable(name: &str) -> bool {
    OTHERS.contains(&extension(name).as_str())
}

/// Reads one file. An `Error::Io` comes from the disk, and says nothing about
/// the file.
pub fn read(path: &Path, picture: bool, stop: &Stop) -> Result<Sound> {
    read_file(File::open(path)?, &path.to_string_lossy(), picture, stop)
}

/// The same for a file that is open already.
pub fn read_file(file: File, name: &str, picture: bool, stop: &Stop) -> Result<Sound> {
    stop.check()?;
    read_source(&file.into(), &extension(name), picture, stop)
}

fn read_source(file: &Source, extension: &str, picture: bool, stop: &Stop) -> Result<Sound> {
    // These readers meet every kind of damaged file, and one of them could
    // panic: that file is broken, and the others are read.
    let sound = catch_unwind(AssertUnwindSafe(|| open(file, extension, picture, stop)));
    file.check()?;
    let mut sound = match sound {
        Ok(Err(Error::Interrupted)) => return Err(Error::Interrupted),
        sound => sound.unwrap_or(Err(BROKEN)).map_err(|_| BROKEN)?,
    };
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

fn open(file: &Source, extension: &str, picture: bool, stop: &Stop) -> Result<Sound> {
    match extension {
        "mp3" => open_frames(file, "mp3", frames::mp3(file, stop)?, picture),
        "aac" => open_frames(file, "aac", frames::aac(file, stop)?, picture),
        "m4b" | "m4a" | "mp4" => open_mp4(file, picture, stop),
        _ => open_other(file, picture, stop),
    }
}

/// Stops a reader that follows a crafted file: without it, a hundred bytes in
/// the right place announce billions of chapters.
struct Limited<'a> {
    reader: BufReader<&'a Source>,
    bytes: usize,
    reads: usize,
}

impl<'a> Limited<'a> {
    fn new(file: &'a Source) -> io::Result<Self> {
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
    file: &Source,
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

fn open_mp4(file: &Source, picture: bool, stop: &Stop) -> Result<Sound> {
    let options = ParseOptions::new().read_tags(false);
    let mp4 = Mp4File::read_from(&mut Limited::new(file)?, options);
    let mp4 = mp4.map_err(|_| BROKEN)?;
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
    if let Some(duration) = streamed::mp4(file, stop)? {
        sound.duration_ms = duration;
    }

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

fn open_other(file: &Source, picture: bool, stop: &Stop) -> Result<Sound> {
    let probe = Probe::new(Limited::new(file)?).guess_file_type().map_err(|_| BROKEN)?;
    let kind = probe.file_type().ok_or(BROKEN)?;
    // Sound that can be played stays, even if its tags are damaged or huge.
    let options = ParseOptions::new;
    for picture in [picture, false] {
        if let Ok(sound) = read_other(file, kind, options().read_cover_art(picture), picture, stop)
        {
            return Ok(sound);
        }
    }
    read_other(file, kind, options().read_tags(false), false, stop)
}

fn read_other(
    file: &Source,
    kind: FileType,
    options: ParseOptions,
    picture: bool,
    stop: &Stop,
) -> Result<Sound> {
    let mut reader = Limited::new(file)?;
    if picture {
        // The library keeps a picture twice, and four times when it is text.
        reader.bytes = match kind {
            FileType::Flac => cover::MAX_MEMORY / 2,
            FileType::Opus | FileType::Vorbis => cover::MAX_MEMORY / 4,
            _ => MAX_READ,
        };
    }
    let mut sound = Sound::default();
    match kind {
        FileType::Flac => {
            let start =
                id3::after(0, stop, |at, head| read_at(file, at, 10)?.as_slice().read(head))?;
            let start = start.ok_or(BROKEN)?;
            let held = Flac::read(file, start, stop)?.ok_or(BROKEN)?;
            // The reader would look for an ID3 tag here and there, and compare all its frames.
            let options = without_too_many(options, Some(held.comments)).max_junk_bytes(0);
            reader.seek(SeekFrom::Start(start))?;
            let mut flac = FlacFile::read_from(&mut reader, options).map_err(|_| BROKEN)?;
            sound.set("flac", (*flac.properties()).into());
            sound.duration_ms = held.duration_ms();
            sound.picture = first_picture(&mut flac);
            sound.add_comments(flac.vorbis_comments_mut());
        }
        FileType::Opus => {
            let options = ogg_options(&mut reader, options, b"OpusTags")?;
            let mut opus = OpusFile::read_from(&mut reader, options).map_err(|_| BROKEN)?;
            sound.set("opus", (*opus.properties()).into());
            sound.add_comments(Some(opus.vorbis_comments_mut()));
        }
        FileType::Vorbis => {
            let options = ogg_options(&mut reader, options, b"\x03vorbis")?;
            let mut vorbis = VorbisFile::read_from(&mut reader, options).map_err(|_| BROKEN)?;
            sound.set("vorbis", (*vorbis.properties()).into());
            sound.add_comments(Some(vorbis.vorbis_comments_mut()));
        }
        FileType::Wav => {
            match WavFile::read_from(&mut reader, { options }.read_tags(false)) {
                Ok(wav) => sound.set("pcm", (*wav.properties()).into()),
                Err(_) => {
                    let wav = streamed::wav(file, stop)?.ok_or(BROKEN)?;
                    sound.codec = "pcm";
                    sound.duration_ms = wav.duration_ms;
                    sound.channels = wav.channels;
                    sound.sample_rate = wav.sample_rate;
                }
            }
            sound.add_chunk(file, picture)?;
        }
        FileType::Aiff => {
            let aiff = AiffFile::read_from(&mut reader, { options }.read_tags(false));
            sound.set("pcm", aiff.map_err(|_| BROKEN)?.properties().clone().into());
            sound.add_chunk(file, picture)?;
        }
        _ => return Err(BROKEN),
    }
    Ok(sound)
}

/// The sound stays when its tags are left out.
fn without_too_many(options: ParseOptions, comments: Option<u32>) -> ParseOptions {
    match comments {
        Some(0..=MAX_COMMENTS) => options,
        _ => { options }.read_tags(false),
    }
}

/// The comments come after this name.
fn ogg_options(reader: &mut Limited, options: ParseOptions, name: &[u8]) -> Result<ParseOptions> {
    let start = read_at(&mut *reader, 0, comments::START)?;
    reader.rewind()?;
    Ok(without_too_many(options, comments::count_in_ogg(&start, name.len())))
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

    fn add_chunk(&mut self, file: &Source, picture: bool) -> Result<()> {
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Write;

    use super::*;

    fn open(content: &[u8]) -> Source {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(content).unwrap();
        file.into()
    }

    /// Every format, each time with one more answer of the disk.
    #[test]
    fn a_disk_that_refuses_leaves_nothing_unsaid() {
        let mp3 = include_bytes!("../../tests/fixtures/plain.mp3");
        // A title, then a picture that is larger than what is read at once.
        let tag =
            b"ID3\x03\0\0\0\x01\x1d\x22TALB\0\0\0\x05\0\0\0VentAPIC\0\0\x4e\x89\0\0\0a\0\x03\0";
        let tag = [&tag[..], &[1; 20_100]].concat();
        let chunk = [b"id3 ", &(tag.len() as u32).to_le_bytes()[..], &tag].concat();
        let wav = [
            b"RIFF\0\x80\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0",
            &b"data\x40\x1f\0\0"[..],
            &[0x80; 8000],
            &chunk,
        ]
        .concat();
        let mut silent = Vec::new();
        for (extension, content) in [
            ("mp3", &[&tag[..], mp3].concat()[..]),
            ("mp3", mp3),
            ("m4b", include_bytes!("../../tests/fixtures/chapters.m4b")),
            ("flac", include_bytes!("../../tests/fixtures/silence.flac")),
            ("opus", include_bytes!("../../tests/fixtures/silence.opus")),
            ("m4b", include_bytes!("../../tests/fixtures/fragments.m4b")),
            ("wav", &wav),
            // Its sound has no length, and what comes after is in the sound.
            ("wav", &[&wav[..40], &[0xff; 4], &wav[44..]].concat()),
        ] {
            let read = |file: &Source| read_source(file, extension, true, &Stop::default());
            let (file, all) = (open(content), usize::MAX);
            let whole = read(&file).unwrap();
            let has_tag = content.starts_with(b"ID3") || content == wav;
            assert_eq!(whole.picture.is_some() && whole.tags.album() == "Vent", has_tag);
            let needed = all - file.answers.get();
            for answers in 0..needed {
                let file = open(content);
                file.answers.set(answers);
                match read(&file) {
                    Err(Error::Io(error)) if error.kind() == ErrorKind::TimedOut => {}
                    found => silent.push((extension, answers, needed, found.err())),
                }
            }
        }
        assert!(silent.is_empty(), "{silent:?}");
    }

    const SILENCE: &[u8] = include_bytes!("../../tests/fixtures/silence.flac");

    /// "ALBUM=Vent", then as many small comments as it needs to have so many.
    fn comments(count: u32) -> Vec<u8> {
        let others = b"\x02\0\0\0A=".repeat(count as usize - 1);
        [b"\0\0\0\0", &count.to_le_bytes()[..], b"\x0a\0\0\0ALBUM=Vent", &others].concat()
    }

    /// The blocks come after the head of the file, and before the others.
    fn flac(blocks: &[(u8, &[u8])]) -> Vec<u8> {
        let blocks = blocks.iter().flat_map(|(kind, content)| {
            [&[*kind], &(content.len() as u32).to_be_bytes()[1..], content].concat()
        });
        // The comments that it has already leave their place.
        let rest = [b"\x01", &SILENCE[43..]].concat();
        [&SILENCE[..42], &blocks.collect::<Vec<_>>(), &rest].concat()
    }

    /// A packet alone on its pages, and the number of samples up to its end.
    fn pages(packet: &[u8], samples: u64) -> Vec<u8> {
        let pages = packet.chunks(255 * 255).map(|page| {
            let mut lengths = vec![255; page.len() / 255];
            if lengths.len() < 255 {
                lengths.push((page.len() % 255) as u8);
            }
            let count = [lengths.len() as u8];
            [&b"OggS\0\0"[..], &samples.to_le_bytes(), &[0; 12], &count, &lengths, page].concat()
        });
        pages.collect::<Vec<_>>().concat()
    }

    fn opus(comments: &[u8]) -> Vec<u8> {
        let silence = include_bytes!("../../tests/fixtures/silence.opus");
        let comments = pages(&[b"OpusTags", comments].concat(), 0);
        [&silence[..47], &comments, &silence[121..]].concat()
    }

    fn vorbis(comments: &[u8]) -> Vec<u8> {
        let rate = 8000_u32.to_le_bytes();
        let head = [&b"\x01vorbis\0\0\0\0\x01"[..], &rate, &[0; 12], b"\xb8\x01"].concat();
        let comments = [b"\x03vorbis", comments].concat();
        [pages(&head, 0), pages(&comments, 0), pages(b"\x05vorbis", 0), pages(b"?", 8000)].concat()
    }

    #[test]
    fn a_file_with_too_many_tags_is_read_without_them() {
        let read = |name: &str, content: &[u8]| {
            let sound = read_source(&open(content), name, true, &Stop::default()).unwrap();
            (sound.duration_ms, sound.tags.album())
        };
        let few = comments(1);
        // Nobody looks for the number after so long a name.
        let hidden = [&70_000_u32.to_le_bytes()[..], &[b'x'; 70_000], &few[4..]].concat();
        for (comments, album) in [
            (&few, "Vent"),
            (&comments(MAX_COMMENTS), "Vent"),
            (&comments(MAX_COMMENTS + 1), ""),
            (&hidden, ""),
        ] {
            let expected = (1000, album.to_owned());
            assert_eq!(read("opus", &opus(comments)), expected);
            assert_eq!(read("ogg", &vorbis(comments)), expected);
            // The reader takes every block, and keeps the last one.
            for blocks in [&[(4, &comments[..])][..], &[(4, comments), (4, &few)]] {
                assert_eq!(read("flac", &flac(blocks)), expected);
            }
            // Just before the sound.
            let last = [&(comments.len() as u32).to_be_bytes()[1..], comments].concat();
            let last = [&SILENCE[..42], &[0x84], &last, &SILENCE[8256..]].concat();
            assert_eq!(read("flac", &last), expected);
        }
    }

    /// A picture is a comment too, and much longer than what is read to count them.
    #[test]
    fn a_picture_in_the_comments_does_not_hide_the_tags() {
        let picture = [3, 9]
            .iter()
            .flat_map(|length: &u32| length.to_be_bytes())
            .chain(*b"image/png")
            .chain([0; 20])
            .chain(150_000_u32.to_be_bytes())
            .chain([1; 150_000])
            .collect::<Vec<u8>>();
        let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let letter = |bits: u32| letters[(bits & 63) as usize];
        assert_eq!(picture.len() % 3, 2);
        let text = picture.chunks(3).flat_map(|three| {
            let bits =
                three.iter().chain(&[0; 2]).take(3).fold(0, |bits, &b| bits << 8 | u32::from(b));
            let end = if three.len() == 3 { letter(bits) } else { b'=' };
            [letter(bits >> 18), letter(bits >> 12), letter(bits >> 6), end]
        });
        let text: Vec<u8> = b"METADATA_BLOCK_PICTURE=".iter().copied().chain(text).collect();
        let two = [b"\0\0\0\0\x02\0\0\0", &(text.len() as u32).to_le_bytes()[..], &text].concat();
        let two = [&two[..], b"\x0a\0\0\0ALBUM=Vent"].concat();
        for (name, content) in
            [("opus", opus(&two)), ("ogg", vorbis(&two)), ("flac", flac(&[(4, &two)]))]
        {
            let sound = read_source(&open(&content), name, true, &Stop::default()).unwrap();
            assert_eq!(&*sound.tags.album(), "Vent", "{name}");
            assert_eq!(sound.picture.map(|picture| picture.len()), Some(150_000), "{name}");
        }
    }

    /// The reader compares each frame of an ID3 tag with all those before it, for hours.
    #[test]
    fn the_id3_tag_of_a_flac_file_is_not_read() {
        let tag = |version| {
            let frame = b"TALB\0\0\0\x04\0\0\x03Mer";
            [b"ID3", &[version, 0, 0, 0, 0, 0, 14][..], frame].concat()
        };
        let comments = comments(1);
        let plain = flac(&[(4, &comments)]);
        for content in [
            [&tag(4), &plain[..]].concat(),
            // The reader would refuse this one.
            [&tag(9), &plain[..]].concat(),
            // It would look for one in the first blocks too.
            flac(&[(2, &tag(4)), (4, &comments)]),
        ] {
            let sound = read_source(&open(&content), "flac", true, &Stop::default()).unwrap();
            assert_eq!((sound.duration_ms, &*sound.tags.album()), (1000, "Vent"));
        }
    }
}
