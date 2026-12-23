//! Which part of a sound a FLAC file holds. Its start tells how long the sound is, but says nothing
//! if it was written through a pipe, and tells the length of the whole one if the file was cut out
//! of it without being encoded again.

use std::io::{Read, Seek, SeekFrom};

use super::{
    comments,
    source::{number, read_at},
};
use crate::{Result, jobs::Stop};

/// A file has a few: pictures, tags, the places to jump to.
const MAX_BLOCKS: usize = 1000;
/// Many times more than any program writes.
const LONGEST_FRAME: u64 = 1024 * 1024;
/// Of tags, or of zeros, after the sound.
const MAX_AFTER: u64 = 16 * 1024 * 1024;

pub struct Flac {
    sample_rate: u64,
    /// In samples. 0 if the file does not say it.
    announced: u64,
    /// Where the first frame starts and where the last one ends, in samples of the whole sound.
    held: Option<(u64, u64)>,
    /// Whether nothing is missing from the last frame, and nothing but zeros follows it.
    is_ended: bool,
    /// How many tags one block has, or the largest number if a block does not say it.
    pub comments: u32,
    /// Whether the file is longer than these frames can be. Several sounds that were joined without
    /// being encoded again keep their own numbers, and the last frame only counts its own sound.
    is_joined: bool,
}

impl Flac {
    /// `start` is after the tags of another format. `None` if this is no such file.
    pub fn read(
        mut file: impl Read + Seek + Copy,
        start: u64,
        stop: &Stop,
    ) -> Result<Option<Self>> {
        let size = file.seek(SeekFrom::End(0))?;
        // After the name of the format and the head of the first block.
        let info = read_at(file, start + 8, 18)?;
        if info.len() < 18 {
            return Ok(None);
        }
        let block = number(&info[2..4]);
        let announced = number(&info[10..18]) & 0xf_ffff_ffff;
        let (mut sound, mut comments, mut is_last) = (start + 4, 0, false);
        for _ in 0..MAX_BLOCKS {
            stop.check()?;
            let head = read_at(file, sound, 4)?;
            let Some((kind, length)) = head.split_first() else { return Ok(None) };
            let length = number(length);
            if kind & 0x7f == 4 {
                let block = read_at(file, sound + 4, length.min(comments::START))?;
                comments = comments.max(comments::count(&block).unwrap_or(u32::MAX));
            }
            sound += 4 + length;
            is_last = kind & 0x80 != 0;
            if is_last {
                break;
            }
        }
        if !is_last {
            comments = u32::MAX;
        }
        // Before that, everything is right as long as the end is.
        let first = frame(&read_at(file, sound, 32)?, block).map_or(0, |(start, _)| start);

        let longest = match number(&info[7..10]) {
            0 => LONGEST_FRAME,
            longest => longest.min(LONGEST_FRAME),
        };
        let mut length = longest + 64 * 1024;
        let last = loop {
            stop.check()?;
            let from = size.saturating_sub(length).max(sound);
            let end = read_at(file, from, length)?;
            let frames = (0..end.len()).filter_map(|at| Some((at, frame(&end[at..], block)?.1)));
            let frames: Vec<_> = frames.collect();
            // A few bytes may look like a frame by chance.
            let is_last = |(_, end): &&(usize, u64)| *end == announced;
            let last = frames.iter().find(is_last).or(frames.iter().max_by_key(|(_, end)| *end));
            if let Some(&(at, last)) = last {
                break Some((last, has_right_sum(&end[at..])));
            }
            if from <= sound || length > MAX_AFTER {
                break None;
            }
            length *= 4;
        };
        let held = last.map(|(last, _)| (first, last));
        let samples = held.map_or(0, |(first, last)| last.saturating_sub(first));
        let frames = samples / number(&info[..2]).max(1) + 1;
        let most = frames.saturating_mul(number(&info[7..10]));
        Ok(Some(Self {
            sample_rate: number(&info[10..13]) >> 4,
            announced,
            held,
            is_ended: last.is_some_and(|(_, is_ended)| is_ended),
            comments,
            is_joined: announced > 0 && most > 0 && size.saturating_sub(sound) > most,
        }))
    }

    pub fn duration_ms(&self) -> i64 {
        let held = self.held.map(|(first, last)| last.saturating_sub(first));
        // Both are less than what a joined file holds.
        let samples = match held {
            Some(held) if self.is_joined => held.max(self.announced),
            held => held.unwrap_or(self.announced),
        };
        (samples * 1000).checked_div(self.sample_rate).unwrap_or_default().cast_signed()
    }

    /// Whether it holds less than what it announces, unless it announces another file: then it does
    /// not start where the sound does, or stops just after a frame, which a transfer that fails has
    /// no reason to do.
    pub fn is_cut(&self) -> bool {
        let is_less = |(first, last)| first == 0 && last < self.announced && !self.is_ended;
        self.held.is_none_or(is_less)
    }
}

/// Where the frame that starts here starts and ends in the sound.
fn frame(bytes: &[u8], block: u64) -> Option<(u64, u64)> {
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
    let sum = bytes[..at].iter().fold(0_u8, |sum, &byte| {
        (0..8).fold(sum ^ byte, |sum, _| sum << 1 ^ if sum & 0x80 == 0 { 0 } else { 7 })
    });
    let is_variable = head[1] & 1 == 1;
    let start = if is_variable { place } else { place * block };
    (bytes.get(at) == Some(&sum)).then_some((start, start + samples))
}

/// The last two bytes of a frame are the sum of the others, and make it zero.
fn has_right_sum(frame: &[u8]) -> bool {
    let sum = frame.iter().fold(0_u16, |sum, &byte| {
        let sum = sum ^ u16::from(byte) << 8;
        (0..8).fold(sum, |sum, _| sum << 1 ^ if sum & 0x8000 == 0 { 0 } else { 0x8005 })
    });
    sum == 0
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Write;

    use super::{super::source::Source, *};

    const SILENCE: &[u8] = include_bytes!("../../tests/fixtures/silence.flac");
    /// Where its sixteen frames start. Each one has 11 bytes and 64 ms, except the last one.
    const START: usize = 8256;
    /// The start of a frame that is one hour later.
    const FALSE: &[u8] = b"\xff\xf8\xa5\x08\xf0\x90\x80\x80\x5a";

    fn read(content: &[u8]) -> Option<Flac> {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(content).unwrap();
        Flac::read(&file, 0, &Stop::default()).unwrap()
    }

    #[test]
    fn what_a_file_holds() {
        let frames = |from: usize, to: usize| {
            [&SILENCE[..START], &SILENCE[START + from * 11..START + to * 11]].concat()
        };
        let silent = |mut content: Vec<u8>| {
            content[21..26].fill(0);
            content
        };
        let zeros = |length| vec![0; length];
        for (content, duration_ms, is_cut) in [
            (SILENCE.to_vec(), 1000, false),
            // Cut out of it.
            (frames(0, 5), 5 * 64, false),
            (frames(5, 8), 3 * 64, false),
            ([frames(5, 8), vec![1; 9]].concat(), 3 * 64, false),
            ([&SILENCE[..START], &SILENCE[START + 77..]].concat(), 1000 - 7 * 64, false),
            // The end of it is missing, with or without something else in its place.
            ([frames(0, 5), SILENCE[START..START + 10].to_vec()].concat(), 5 * 64, true),
            ([frames(0, 5), vec![1; 9]].concat(), 5 * 64, true),
            (frames(0, 0), 1000, true),
            ([frames(0, 0), zeros(300_000)].concat(), 1000, true),
            // Joined with a shorter sound, many times: the length of the first one is kept.
            ([SILENCE, &SILENCE[START..START + 55].repeat(2000)].concat(), 1000, false),
            // With a longer one, which counts more than the 5000 samples of the first one.
            (
                [&SILENCE[..24], b"\x13\x88", &SILENCE[26..], &SILENCE[START..].repeat(600)]
                    .concat(),
                1000,
                false,
            ),
            // The end is missing, and zeros up to the size that it should have do not hide it.
            ([frames(0, 5), SILENCE[START..START + 10].to_vec(), zeros(200)].concat(), 1000, true),
            // What is before the sound is not looked at.
            ([&SILENCE[..5000], &SILENCE[START..], &SILENCE[5178..START]].concat(), 1000, true),
            // It says nothing.
            (silent(SILENCE.to_vec()), 1000, false),
            (silent(frames(0, 5)), 5 * 64, false),
            (silent([frames(0, 5), vec![1; 9]].concat()), 5 * 64, false),
            (silent(frames(0, 0)), 0, true),
            // Something follows the sound.
            ([SILENCE, &zeros(70_000)].concat(), 1000, false),
            ([SILENCE, &zeros(5_000_000)].concat(), 1000, false),
            // Much more than a tag: nobody looks before it.
            ([SILENCE, &zeros(40_000_000)].concat(), 1000, true),
            // It looks like a frame that is one hour later.
            ([SILENCE, FALSE].concat(), 1000, false),
            // Even more so if the start says nothing, but here the sum is wrong.
            (silent([SILENCE, b"\xff\xf8\xa5\x08\xf0\x90\x80\x80\x5b"].concat()), 1000, false),
            // The same in a large last frame, when the start does not say how long one can be.
            (
                [&SILENCE[..15], &[0; 3], &SILENCE[18..], &zeros(100_000), FALSE].concat(),
                1000,
                false,
            ),
            // Frames of any length count samples: these are at 0 and at 2048.
            (
                [&frames(0, 0), &b"\xff\xf9\xa5\x08\0\xbc\xff\xf9\xa5\x08\xe0\xa0\x80\xec"[..]]
                    .concat(),
                3 * 64,
                true,
            ),
        ] {
            let flac = read(&content).unwrap();
            let found = (flac.duration_ms(), flac.is_cut());
            assert_eq!(found, (duration_ms, is_cut), "{} bytes", content.len());
        }
        for length in [0, 4, 20, 30, 45, 100, START] {
            assert!(read(&SILENCE[..length]).is_none_or(|flac| flac.is_cut()), "{length}");
        }
    }

    /// Each one is the third of its sound, whose frames have 1000 samples.
    #[test]
    fn how_a_frame_says_its_length_and_its_rate() {
        for (bytes, samples) in [
            (&b"\xff\xf8\x15\x08\x02\x4e"[..], 192),
            (b"\xff\xf8\x25\x08\x02\xaf", 576),
            (b"\xff\xf8\x55\x08\x02\xc8", 4608),
            (b"\xff\xf8\x85\x08\x02\xe7", 256),
            (b"\xff\xf8\xf5\x08\x02\x80", 32768),
            // The length, less one, on one or two more bytes.
            (b"\xff\xf8\x65\x08\x02\x0f\xf2", 16),
            (b"\xff\xf8\x75\x08\x02\x12\x33\xc5", 0x1234),
            // The rate too.
            (b"\xff\xf8\xac\x08\x02\x08\xeb", 1024),
            (b"\xff\xf8\xad\x08\x02\x1f\x40\x06", 1024),
            (b"\xff\xf8\xae\x08\x02\x03\x20\x2c", 1024),
            // Both.
            (b"\xff\xf8\x7c\x08\x02\x12\x33\x08\x0b", 0x1234),
            (b"\xff\xf8\x6d\x08\x02\x0f\x1f\x40\x22", 16),
        ] {
            assert_eq!(frame(bytes, 1000), Some((2000, 2000 + samples)), "{bytes:x?}");
            assert_eq!(frame(&bytes[..bytes.len() - 1], 1000), None, "{bytes:x?}");
        }
    }

    #[test]
    fn nobody_reads_a_crafted_file_for_hours() {
        let blocks = [&SILENCE[..42], &[2, 0, 0, 0].repeat(2 * MAX_BLOCKS)].concat();
        let flac = read(&blocks).unwrap();
        // There may be tags in the blocks that nobody looked at.
        assert!(flac.is_cut() && flac.comments == u32::MAX);
        assert_eq!(read(SILENCE).unwrap().comments, 0);
        let (stop, mut file) = (Stop::default(), tempfile::tempfile().unwrap());
        file.write_all(&blocks).unwrap();
        stop.now();
        let file = Source::from(file);
        assert!(matches!(Flac::read(&file, 0, &stop), Err(crate::Error::Interrupted)));
        // It stops at the first block.
        assert!(usize::MAX - file.answers.get() < 5);
    }
}
