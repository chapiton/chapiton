//! Whether the end of an audio file is missing. Its duration does not tell: most formats write it
//! at the start.

use std::{
    fs::File,
    io::{self, Read},
};

use crate::{
    Result,
    jobs::Stop,
    scan::{
        audio::Sound,
        flac::Flac,
        id3,
        source::{number, read_at},
        streamed::{MAX_PARTS, is_unknown},
    },
};

/// In bytes for each second. The lightest codecs for speech take three times more.
const LIGHTEST: i64 = 250;
const LONGEST_OGG_PAGE: u64 = 27 + 255 + 255 * 255;
/// Between what an MP3 file announces and what it holds.
const TOLERANCE_MS: i64 = 1000;

pub fn is_cut(file: &File, sound: &Sound, stop: &Stop) -> Result<bool> {
    let size = file.metadata()?.len();
    let lightest = sound.duration_ms / 1000 * LIGHTEST;
    if sound.codec != "pcm" && size < lightest.unsigned_abs() {
        return Ok(true);
    }
    // Whatever the format, tags may come before the sound.
    let start = id3::after(0, stop, |at, head| read_at(file, at, 10)?.as_slice().read(head))?;
    let Some(start) = start else { return Ok(true) };
    let head = read_at(file, start, 12)?;
    let is_cut = match &head[..] {
        [b'f', b'L', b'a', b'C', ..] => {
            Flac::read(file, start, stop)?.is_none_or(|flac| flac.is_cut())
        }
        [b'O', b'g', b'g', b'S', ..] => is_ogg_cut(file, size)?,
        [b'R', b'I', b'F', b'F', ..] => is_chunk_cut(file, size, u32::from_le_bytes, stop)?,
        [b'F', b'O', b'R', b'M', ..] => is_chunk_cut(file, size, u32::from_be_bytes, stop)?,
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => is_mp4_cut(file, size, stop)?,
        _ => announces_more(file, start, sound)?,
    };
    Ok(is_cut)
}

/// Each part says its size, and the one that holds the sound ends after the end of the file.
fn is_mp4_cut(file: &File, size: u64, stop: &Stop) -> Result<bool> {
    let mut at = 0;
    for _ in 0..MAX_PARTS {
        stop.check()?;
        let head = read_at(file, at, 16)?;
        if head.len() < 8 {
            return Ok(false);
        }
        let length = match number(&head[..4]) {
            1 => number(&head[8..]),
            length => length,
        };
        // 0 goes to the end of the file. Less than its own head makes no sense.
        if length < 8 {
            return Ok(false);
        }
        at = at.saturating_add(length);
        if at > size {
            return Ok(matches!(&head[4..8], b"mdat" | b"moov" | b"moof"));
        }
    }
    Ok(true)
}

/// The same in WAV and AIFF files.
fn is_chunk_cut(file: &File, size: u64, number: fn([u8; 4]) -> u32, stop: &Stop) -> Result<bool> {
    let mut at = 12;
    for _ in 0..MAX_PARTS {
        stop.check()?;
        let head = read_at(file, at, 8)?;
        let Some((name, length)) = head.split_first_chunk::<4>() else { return Ok(false) };
        let Ok(length) = length.try_into().map(number) else { return Ok(false) };
        let end = at + 8 + u64::from(length);
        if matches!(name, b"data" | b"SSND") {
            return Ok(end > size && !is_unknown(length));
        }
        // Each one starts at an even place.
        at = end + u64::from(length % 2);
    }
    Ok(true)
}

/// The last page is whole, and says that it is the last one.
fn is_ogg_cut(file: &File, size: u64) -> io::Result<bool> {
    let end = read_at(file, size.saturating_sub(2 * LONGEST_OGG_PAGE), 2 * LONGEST_OGG_PAGE)?;
    let Some(at) = end.windows(4).rposition(|mark| mark == b"OggS") else { return Ok(true) };
    let page = &end[at..];
    let Some(&count) = page.get(26) else { return Ok(true) };
    let Some(sizes) = page.get(27..27 + usize::from(count)) else { return Ok(true) };
    let length = 27 + sizes.len() + sizes.iter().map(|&size| usize::from(size)).sum::<usize>();
    let is_last = page[5] & 4 != 0;
    Ok(length > page.len() || !is_last)
}

/// The first frame of many MP3 files says how many there are. More of them than announced is a
/// file made of several ones, and is whole.
fn announces_more(file: &File, start: u64, sound: &Sound) -> io::Result<bool> {
    if sound.codec != "mp3" || sound.sample_rate <= 0 {
        return Ok(false);
    }
    let head = read_at(file, start, 4096)?;
    let find = |mark: &[u8]| head.windows(4).position(|bytes| bytes == mark);
    let place = match find(b"Xing").or_else(|| find(b"Info")) {
        Some(at) => head.get(at + 7).filter(|flags| **flags & 1 == 1).map(|_| at + 8),
        None => find(b"VBRI").map(|at| at + 14),
    };
    let Some(frames) = place.and_then(|at| head.get(at..at + 4)) else { return Ok(false) };
    let samples = if sound.sample_rate >= 32_000 { 1152 } else { 576 };
    let announced = number(frames) as i64 * samples * 1000 / sound.sample_rate;
    Ok(announced > sound.duration_ms + TOLERANCE_MS)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::{fs, path::Path};

    use tempfile::TempDir;

    use super::*;
    use crate::{Error, scan::audio};

    const VBR: &[u8] = include_bytes!("../../../tests/fixtures/vbr.mp3");
    const M4B: &[u8] = include_bytes!("../../../tests/fixtures/chapters.m4b");
    const FLAC: &[u8] = include_bytes!("../../../tests/fixtures/silence.flac");
    const FRAGMENTS: &[u8] = include_bytes!("../../../tests/fixtures/fragments.m4b");
    const OPUS: &[u8] = include_bytes!("../../../tests/fixtures/silence.opus");
    const PLAIN: &[u8] = include_bytes!("../../../tests/fixtures/plain.mp3");

    fn is_whole(path: &Path) -> bool {
        let sound = audio::read(path, false, &Stop::default());
        sound.is_ok_and(|sound| !is_cut(path, &sound))
    }

    fn is_cut(path: &Path, sound: &Sound) -> bool {
        super::is_cut(&File::open(path).unwrap(), sound, &Stop::default()).unwrap()
    }

    #[test]
    fn a_file_is_whole_up_to_its_end() {
        let dir = TempDir::new().unwrap();
        // How many bytes may be missing without anybody knowing: 4 kB of an MP3 file, for the scan
        // as well.
        for (name, content, unseen) in
            [("a.mp3", VBR, 4100), ("a.m4b", M4B, 0), ("a.opus", OPUS, 0)]
        {
            let path = dir.path().join(name);
            for before in [&b""[..], b"ID3\x04\0\0\0\0\0\x05tags\0"] {
                // Only this one has ID3 tags at the start.
                if !before.is_empty() && name != "a.mp3" {
                    continue;
                }
                fs::write(&path, [before, content].concat()).unwrap();
                assert!(is_whole(&path), "{name}");
                let file = File::options().write(true).open(&path).unwrap();
                // With less than its first bytes a file announces nothing, and is far too short.
                for length in (64..content.len() - unseen).rev().step_by(7) {
                    file.set_len((before.len() + length) as u64).unwrap();
                    assert!(!is_whole(&path), "{name}: {length}");
                }
            }
        }
    }

    /// Nothing tells a file that stops just after a frame, or after a fragment, from one that was
    /// made so. Its duration does.
    #[test]
    fn a_file_may_stop_between_two_parts() {
        let dir = TempDir::new().unwrap();
        // The last frame starts at 8421, and is the last one as soon as its head is there.
        let frames = (1..=15).map(|count| 8256 + 11 * count).chain(8429..FLAC.len());
        // Less than the head of a part after the end of another one.
        let parts = [786, 826, 934, 974, 1082, 1122, 1230].iter().flat_map(|at| *at..at + 8);
        // The list of the fragments, at the end, is not sound.
        let parts = parts.chain(1242..FRAGMENTS.len());
        for (name, content, ends) in [
            ("a.flac", FLAC, frames.collect::<Vec<_>>()),
            ("a.m4b", FRAGMENTS, parts.collect::<Vec<_>>()),
        ] {
            let path = dir.path().join(name);
            for before in [&b""[..], b"ID3\x04\0\0\0\0\0\x05tags\0"] {
                if !before.is_empty() && name != "a.flac" {
                    continue;
                }
                fs::write(&path, [before, content].concat()).unwrap();
                assert!(is_whole(&path), "{name}");
                let file = File::options().write(true).open(&path).unwrap();
                let mut whole = Vec::new();
                // Before that, there is no sound yet.
                for length in (content.len() - 600..content.len()).rev() {
                    file.set_len((before.len() + length) as u64).unwrap();
                    if is_whole(&path) {
                        whole.insert(0, length);
                    }
                }
                assert_eq!(whole, ends, "{name}");
            }
        }
    }

    #[test]
    fn an_ogg_file_says_which_page_is_the_last_one() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a.opus");
        fs::write(&path, OPUS).unwrap();
        let sound = audio::read(&path, false, &Stop::default()).unwrap();
        let pages: Vec<_> = (0..OPUS.len()).filter(|at| OPUS[*at..].starts_with(b"OggS")).collect();
        assert_eq!(pages.len(), 4);
        for (at, is_cut) in pages.into_iter().map(|at| (at, true)).chain([(OPUS.len(), false)]) {
            fs::write(&path, &OPUS[..at]).unwrap();
            assert_eq!(self::is_cut(&path, &sound), is_cut, "{at}");
        }
    }

    #[test]
    fn hours_do_not_fit_in_a_few_bytes() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a.mp3");
        fs::write(&path, PLAIN).unwrap();
        let mut sound = audio::read(&path, false, &Stop::default()).unwrap();
        assert!(!is_cut(&path, &sound));
        sound.duration_ms = 60_000;
        assert!(is_cut(&path, &sound));
    }

    #[test]
    fn a_file_made_to_be_long_to_read_is_broken() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("a");
        let sound = Sound { codec: "aac", ..Sound::default() };
        let tag = b"ID3\x04\0\0\0\0\0\0";
        let (mp4, wav) = (b"\0\0\0\x08ftyp", b"RIFF\0\0\0\0WAVE");
        let parts = MAX_PARTS + 1;
        for (start, part, few, many) in [
            (&b""[..], &tag[..], 2, id3::MAX_TAGS + 1),
            (mp4, b"\0\0\0\x08free", 1000, parts),
            (wav, b"LIST\0\0\0\0", 1000, parts),
        ] {
            for (count, is_broken) in [(few, false), (many, true)] {
                fs::write(&path, [start, &part.repeat(count)].concat()).unwrap();
                assert_eq!(is_cut(&path, &sound), is_broken, "{count}");
            }
        }
        // The longest of them ends as soon as it is asked to.
        let stop = Stop::default();
        stop.now();
        let answer = super::is_cut(&File::open(&path).unwrap(), &sound, &stop);
        assert!(matches!(answer, Err(Error::Interrupted)));
    }
}
