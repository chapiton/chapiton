//! Whether the end of an audio file is missing. Its duration does not tell: most formats write it
//! at the start.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

use crate::{Result, jobs::Stop, scan::audio::Sound};

/// In bytes for each second. The lightest codecs for speech take three times more.
const LIGHTEST: i64 = 250;
/// A file has one or two. One made of thousands of them would be read for hours.
const MAX_TAGS: usize = 16;
/// The same for the parts of a file. Some programs make one for every few seconds of sound.
const MAX_PARTS: usize = 100_000;
const LONGEST_OGG_PAGE: u64 = 27 + 255 + 255 * 255;
/// Many times more than any program writes.
const LONGEST_FLAC_FRAME: u64 = 1024 * 1024;
/// Between what an MP3 file announces and what it holds.
const TOLERANCE_MS: i64 = 1000;

pub fn is_cut(file: &File, sound: &Sound, stop: &Stop) -> Result<bool> {
    let size = file.metadata()?.len();
    let lightest = sound.duration_ms / 1000 * LIGHTEST;
    if sound.codec != "pcm" && size < lightest.unsigned_abs() {
        return Ok(true);
    }
    let Some(start) = after_tags(file)? else { return Ok(true) };
    let head = read(file, start, 12)?;
    let is_cut = match &head[..] {
        [b'f', b'L', b'a', b'C', ..] => is_flac_cut(file, start, size)?,
        [b'O', b'g', b'g', b'S', ..] => is_ogg_cut(file, size)?,
        [b'R', b'I', b'F', b'F', ..] => is_chunk_cut(file, size, u32::from_le_bytes, stop)?,
        [b'F', b'O', b'R', b'M', ..] => is_chunk_cut(file, size, u32::from_be_bytes, stop)?,
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => is_mp4_cut(file, size, stop)?,
        _ => announces_more(file, start, sound)?,
    };
    Ok(is_cut)
}

/// What there is at this place, `length` bytes at most.
fn read(mut file: &File, at: u64, length: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(at))?;
    file.take(length).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn number(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |number, &byte| number << 8 | u64::from(byte))
}

/// ID3 tags come before the sound, whatever the format. `None` if there are only tags.
fn after_tags(file: &File) -> io::Result<Option<u64>> {
    let mut at = 0;
    for _ in 0..=MAX_TAGS {
        let head = read(file, at, 10)?;
        if head.len() < 10 || !head.starts_with(b"ID3") {
            return Ok(Some(at));
        }
        let size = head[6..].iter().fold(0, |size, &byte| size << 7 | u64::from(byte & 0x7f));
        at += 10 + size + if head[5] & 0x10 == 0 { 0 } else { 10 };
    }
    Ok(None)
}

/// Each part says its size, and the one that holds the sound ends after the end of the file.
fn is_mp4_cut(file: &File, size: u64, stop: &Stop) -> Result<bool> {
    let mut at = 0;
    for _ in 0..MAX_PARTS {
        stop.check()?;
        let head = read(file, at, 16)?;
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
        let head = read(file, at, 8)?;
        let Some((name, length)) = head.split_first_chunk::<4>() else { return Ok(false) };
        let Ok(length) = length.try_into().map(number) else { return Ok(false) };
        let end = at + 8 + u64::from(length);
        if matches!(name, b"data" | b"SSND") {
            // Who writes without knowing the length yet says the longest one.
            return Ok(end > size && length != u32::MAX);
        }
        // Each one starts at an even place.
        at = end + u64::from(length % 2);
    }
    Ok(true)
}

/// The last page is whole, and says that it is the last one.
fn is_ogg_cut(file: &File, size: u64) -> io::Result<bool> {
    let end = read(file, size.saturating_sub(2 * LONGEST_OGG_PAGE), 2 * LONGEST_OGG_PAGE)?;
    let Some(at) = end.windows(4).rposition(|mark| mark == b"OggS") else { return Ok(true) };
    let page = &end[at..];
    let Some(&count) = page.get(26) else { return Ok(true) };
    let Some(sizes) = page.get(27..27 + usize::from(count)) else { return Ok(true) };
    let length = 27 + sizes.len() + sizes.iter().map(|&size| usize::from(size)).sum::<usize>();
    let is_last = page[5] & 4 != 0;
    Ok(length > page.len() || !is_last)
}

/// The last frame goes as far as the start of the file says.
fn is_flac_cut(file: &File, start: u64, size: u64) -> io::Result<bool> {
    // After the name of the format and the head of the first block.
    let info = read(file, start + 8, 18)?;
    if info.len() < 18 {
        return Ok(true);
    }
    let block = number(&info[2..4]);
    let samples = number(&info[10..18]) & 0xf_ffff_ffff;
    let longest = match number(&info[7..10]) {
        0 => LONGEST_FLAC_FRAME,
        longest => longest.min(LONGEST_FLAC_FRAME),
    };
    // Something else may follow the sound.
    let length = longest + 64 * 1024;
    let end = read(file, size.saturating_sub(length), length)?;
    let last = (0..end.len()).rev().find_map(|at| end_of_flac_frame(&end[at..], block));
    Ok(last.is_none_or(|last| last < samples))
}

/// The number of samples from the start of the file to the end of the frame that starts here.
fn end_of_flac_frame(bytes: &[u8], block: u64) -> Option<u64> {
    let head = bytes.first_chunk::<5>()?;
    let (size, rate) = (head[2] >> 4, head[2] & 15);
    if head[0] != 0xff || head[1] & 0xfe != 0xf8 || size == 0 || rate == 15 || head[3] & 1 != 0 {
        return None;
    }
    // Written as UTF-8 writes a letter, with up to seven bytes.
    let more = match head[4].leading_ones() {
        0 => 0,
        count @ 2..=7 => count as usize - 1,
        _ => return None,
    };
    let first = u64::from(head[4]) & (0x7f >> head[4].leading_ones());
    let place = bytes.get(5..5 + more)?.iter().try_fold(first, |place, &byte| {
        (byte & 0xc0 == 0x80).then_some(place << 6 | u64::from(byte & 0x3f))
    })?;
    let mut at = 5 + more;
    let mut next = |count: usize| {
        at += count;
        bytes.get(at - count..at).map(number)
    };
    let samples = match size {
        1 => 192,
        2..=5 => 576 << (size - 2),
        6 => next(1)? + 1,
        7 => next(2)? + 1,
        _ => 256 << (size - 8),
    };
    next(match rate {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    })?;
    let check = bytes[..at].iter().fold(0_u8, |check, &byte| {
        (0..8).fold(check ^ byte, |check, _| check << 1 ^ if check & 0x80 == 0 { 0 } else { 7 })
    });
    let is_variable = head[1] & 1 == 1;
    let start = if is_variable { place } else { place * block };
    (bytes.get(at) == Some(&check)).then_some(start + samples)
}

/// The first frame of many MP3 files says how many there are. More of them than announced is a
/// file made of several ones, and is whole.
fn announces_more(file: &File, start: u64, sound: &Sound) -> io::Result<bool> {
    if sound.codec != "mp3" || sound.sample_rate <= 0 {
        return Ok(false);
    }
    let head = read(file, start, 4096)?;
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
        // as well, and the last frame of a FLAC file.
        for (name, content, unseen) in
            [("a.mp3", VBR, 4100), ("a.m4b", M4B, 0), ("a.flac", FLAC, 900), ("a.opus", OPUS, 0)]
        {
            let path = dir.path().join(name);
            for before in [&b""[..], b"ID3\x04\0\0\0\0\0\x05tags\0"] {
                // Only these two have ID3 tags at the start.
                if !before.is_empty() && !matches!(name, "a.mp3" | "a.flac") {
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
            (&b""[..], &tag[..], 2, MAX_TAGS + 1),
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
