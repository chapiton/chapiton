//! How long the sound of a file is when a program wrote it in one pass, without going back to the
//! start to say it: WAV files made through a pipe, and MP4 files in fragments.

use std::io::{Read, Seek, SeekFrom};

use super::source::{number, read_at};
use crate::{Result, jobs::Stop};

/// What programs write for a length that they do not know yet: nothing, or the largest one.
const UNKNOWN: [u32; 5] = [0, 0x7fff_f000, 0x7fff_ffff, 0x8000_0000, u32::MAX];
/// Some programs make two of them for each second of sound. A file made of millions of them would be
/// read for hours.
pub const MAX_PARTS: usize = 200_000;
/// The tables of a file, or of one fragment. The sound is not in them.
const MAX_TABLES: u64 = 64 * 1024 * 1024;

pub fn is_unknown(length: u32) -> bool {
    UNKNOWN.contains(&length)
}

pub struct Wav {
    pub duration_ms: i64,
    pub channels: i64,
    pub sample_rate: i64,
}

/// A WAV file whose sound goes up to its end. `None` for another one.
pub fn wav(mut file: impl Read + Seek + Copy, stop: &Stop) -> Result<Option<Wav>> {
    let size = file.seek(SeekFrom::End(0))?;
    let (mut at, mut format) = (12, None::<[u8; 12]>);
    for _ in 0..MAX_PARTS {
        stop.check()?;
        let head = read_at(file, at, 8)?;
        let Some((name, length)) = head.split_first_chunk::<4>() else { break };
        let Ok(length) = length.try_into().map(u32::from_le_bytes) else { break };
        at += 8;
        match name {
            b"fmt " => format = read_at(file, at, 12)?.try_into().ok(),
            b"data" if is_unknown(length) => {
                let Some([_, _, c1, c2, r1, r2, r3, r4, b1, b2, b3, b4]) = format else { break };
                // In bytes for each second.
                let speed = u64::from(u32::from_le_bytes([b1, b2, b3, b4]));
                // It may be growing.
                let length = size.saturating_sub(at);
                let Some(duration) = length.saturating_mul(1000).checked_div(speed) else { break };
                return Ok(Some(Wav {
                    duration_ms: duration.cast_signed(),
                    channels: i64::from(u16::from_le_bytes([c1, c2])),
                    sample_rate: i64::from(u32::from_le_bytes([r1, r2, r3, r4])),
                }));
            }
            b"data" => break,
            _ => {}
        }
        // Each one starts at an even place.
        at += u64::from(length) + u64::from(length % 2);
    }
    Ok(None)
}

/// How long an MP4 file in fragments is, in milliseconds. `None` for another one.
pub fn mp4(mut file: impl Read + Seek + Copy, stop: &Stop) -> Result<Option<i64>> {
    let size = file.seek(SeekFrom::End(0))?;
    let (mut at, mut tables, mut track) = (0, None, None::<Track>);
    let (mut samples, mut count) = (0_u64, 0);
    while at < size {
        stop.check()?;
        count += 1;
        if count > MAX_PARTS {
            return Ok(None);
        }
        let head = read_at(file, at, 16)?;
        let Some((length, name)) = head.split_first_chunk::<4>() else { break };
        let (start, length) = match number(length) {
            1 => (16, number(name.get(4..).unwrap_or_default())),
            length => (8, length),
        };
        if length < start {
            break;
        }
        let place = (at + start, (length - start).min(MAX_TABLES));
        match name.get(..4) {
            Some(b"moov") => tables = Some(place),
            Some(b"moof") => {
                if let (None, Some((at, length))) = (&track, tables.take()) {
                    track = Track::read(&read_at(file, at, length)?);
                }
                let Some(track) = &track else { break };
                samples = samples.saturating_add(track.count(&read_at(file, place.0, place.1)?));
            }
            _ => {}
        }
        at = at.saturating_add(length);
    }
    Ok(track.and_then(|track| {
        let samples = samples.saturating_add(track.samples);
        samples.saturating_mul(1000).checked_div(track.scale)?.try_into().ok()
    }))
}

/// The one of the sound. There may be others, for the chapters and the cover.
struct Track {
    id: u64,
    /// How many of its units there are in a second.
    scale: u64,
    /// What is before the first fragment.
    samples: u64,
    /// How long a sample is when its fragment does not say it.
    usual: u64,
}

impl Track {
    fn read(tables: &[u8]) -> Option<Self> {
        let mut tracks = parts(tables).filter(|(name, _)| *name == b"trak");
        let (id, media) = tracks.find_map(|(_, track)| {
            let media = part(track, b"mdia")?;
            let is_sound = part(media, b"hdlr")?.get(8..12)? == b"soun";
            is_sound.then_some((after_dates(part(track, b"tkhd")?)?, media))
        })?;
        let times = part(part(part(media, b"minf")?, b"stbl")?, b"stts")?;
        let times = times.get(8..)?.as_chunks::<8>().0;
        let usual = part(tables, b"mvex").into_iter().flat_map(parts).find_map(|(name, usual)| {
            (name == b"trex" && word(usual, 4)? == id).then(|| word(usual, 12))?
        });
        Some(Self {
            id,
            scale: after_dates(part(media, b"mdhd")?)?,
            samples: sum(times.iter().map(|time| number(&time[..4]) * number(&time[4..]))),
            usual: usual.unwrap_or_default(),
        })
    }

    /// How long the sound of a fragment is.
    fn count(&self, fragment: &[u8]) -> u64 {
        let tracks = parts(fragment).filter(|(name, _)| *name == b"traf");
        sum(tracks.filter_map(|(_, track)| self.count_track(track)))
    }

    fn count_track(&self, track: &[u8]) -> Option<u64> {
        let head = part(track, b"tfhd")?;
        if word(head, 4)? != self.id {
            return None;
        }
        // Each bit says that a field is there.
        let flags = word(head, 0)?;
        let place = 8 + if flags & 1 == 0 { 0 } else { 8 } + if flags & 2 == 0 { 0 } else { 4 };
        let usual = if flags & 8 == 0 { self.usual } else { word(head, place)? };
        let runs = parts(track).filter(|(name, _)| *name == b"trun");
        Some(sum(runs.filter_map(|(_, run)| {
            let (flags, count) = (word(run, 0)?, word(run, 4)?);
            if flags & 0x100 == 0 {
                return Some(count * usual);
            }
            let start = 8 + 4 * (flags & 5).count_ones() as usize;
            let width = 4 * (flags >> 8 & 15).count_ones() as usize;
            let samples = run.get(start..)?.chunks_exact(width).take(count as usize);
            Some(sum(samples.map(|sample| number(&sample[..4]))))
        })))
    }
}

/// The names of the parts of a table, and what is in them.
fn parts(mut table: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let (part, rest) = table.split_at_checked(word(table, 0)? as usize)?;
        table = rest;
        Some((part.get(4..8)?, &part[8..]))
    })
}

fn part<'a>(table: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    parts(table).find(|(other, _)| *other == name).map(|(_, part)| part)
}

fn word(bytes: &[u8], at: usize) -> Option<u64> {
    bytes.get(at..at + 4).map(number)
}

/// What comes after the two dates, which are longer in the second version.
fn after_dates(head: &[u8]) -> Option<u64> {
    word(head, if head.first()? == &1 { 20 } else { 12 })
}

/// A crafted file may say anything.
fn sum(numbers: impl Iterator<Item = u64>) -> u64 {
    numbers.fold(0, u64::saturating_add)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::{
        fs::File,
        io::{self, Write},
    };

    use super::*;

    const FRAGMENTS: &[u8] = include_bytes!("../../tests/fixtures/fragments.m4b");

    fn open(content: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(content).unwrap();
        file
    }

    #[test]
    fn a_wav_file_without_a_length() {
        // Two channels, 100 samples and 400 bytes for each second.
        let format = b"fmt \x10\0\0\0\x01\0\x02\0\x64\0\0\0\x90\x01\0\0\x04\0\x10\0";
        let file = |length: u32| {
            let sound = [&b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0"[..], format, b"data"].concat();
            open(&[&sound, &length.to_le_bytes()[..], &[0; 800]].concat())
        };
        for length in [0, 0x7fff_f000, 0x7fff_ffff, 0x8000_0000, 0xffff_ffff] {
            let wav = wav(&file(length), &Stop::default()).unwrap().unwrap();
            assert_eq!((wav.duration_ms, wav.channels, wav.sample_rate), (2000, 2, 100));
        }
        // The end of this one is missing.
        assert!(wav(&file(801), &Stop::default()).unwrap().is_none());
        for broken in [&b""[..], b"RIFF\0\0\0\0WAVE", b"RIFF\0\0\0\0WAVEdata\0\0\0\0abc"] {
            assert!(wav(&open(broken), &Stop::default()).unwrap().is_none());
        }
    }

    /// Its end was asked before more was written.
    #[derive(Clone, Copy)]
    struct Growing<'a>(&'a File, u64);

    impl Read for Growing<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.read(buffer)
        }
    }

    impl Seek for Growing<'_> {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            if let SeekFrom::End(_) = to { Ok(self.1) } else { self.0.seek(to) }
        }
    }

    #[test]
    fn a_wav_file_may_grow_while_it_is_read() {
        // One channel, and 100 bytes for each second.
        let format = b"fmt \x10\0\0\0\x01\0\x01\0\x64\0\0\0\x64\0\0\0\x01\0\x08\0";
        let sound = [&b"RIFF\0\0\0\0WAVE"[..], format, b"data\0\0\0\0", &[0; 800]].concat();
        for (size, duration_ms) in [(0, 0), (40, 0), (44, 0), (244, 2000), (844, 8000)] {
            let wav = wav(Growing(&open(&sound), size), &Stop::default()).unwrap().unwrap();
            assert_eq!(wav.duration_ms, duration_ms, "{size}");
        }
    }

    fn part_of(name: &[u8], content: &[u8]) -> Vec<u8> {
        [&(content.len() as u32 + 8).to_be_bytes()[..], name, content].concat()
    }

    /// One of the parts of the file, or of its tables, made again.
    fn change(table: &[u8], name: &[u8], change: impl Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
        let again = |(other, content): (&[u8], &[u8])| {
            if other == name { change(content) } else { part_of(other, content) }
        };
        parts(table).flat_map(again).collect()
    }

    #[test]
    fn a_length_may_have_64_bits() {
        let long = |name: &[u8], content: &[u8]| {
            let length = content.len() as u64 + 16;
            [b"\0\0\0\x01", name, &length.to_be_bytes(), content].concat()
        };
        for name in [&b"ftyp"[..], b"moov", b"mdat", b"moof"] {
            let file = change(FRAGMENTS, name, |content| long(name, content));
            assert!(file.len() > FRAGMENTS.len());
            assert_eq!(mp4(&open(&file), &Stop::default()).unwrap(), Some(3128));
        }
    }

    /// They would fill the memory. Nothing is written in most of this file.
    #[test]
    fn tables_that_are_too_large_are_not_read() {
        let tables = part(FRAGMENTS, b"moov").unwrap();
        let rest = FRAGMENTS.len() - 786;
        for (empty, duration) in [(1024, Some(3128)), (MAX_TABLES, None)] {
            let length = empty + tables.len() as u64;
            let mut file = open(&(length as u32 + 8).to_be_bytes());
            file.write_all(b"moov").unwrap();
            file.write_all(&(empty as u32).to_be_bytes()).unwrap();
            file.write_all(b"free").unwrap();
            file.seek(SeekFrom::Start(8 + empty)).unwrap();
            file.write_all(tables).unwrap();
            file.write_all(&FRAGMENTS[FRAGMENTS.len() - rest..]).unwrap();
            assert_eq!(mp4(&file, &Stop::default()).unwrap(), duration, "{empty}");
        }
    }

    #[test]
    fn the_track_of_the_sound_is_the_right_one() {
        let sound = part(FRAGMENTS, b"moov").unwrap();
        // The text of the chapters comes first, with another number.
        let text = change(part(sound, b"trak").unwrap(), b"mdia", |media| {
            let hdlr = change(media, b"hdlr", |head| {
                part_of(b"hdlr", &[&head[..8], b"text", &head[12..]].concat())
            });
            part_of(b"mdia", &hdlr)
        });
        let text = change(&text, b"tkhd", |head| {
            part_of(b"tkhd", &[&head[..12], &[0, 0, 0, 9], &head[16..]].concat())
        });
        let file = change(FRAGMENTS, b"moov", |tables| {
            part_of(b"moov", &[part_of(b"trak", &text), tables.to_vec()].concat())
        });
        assert_eq!(mp4(&open(&file), &Stop::default()).unwrap(), Some(3128));
    }

    #[test]
    fn dates_are_longer_in_the_second_version() {
        let head = |version, dates: usize| {
            [&[version, 0, 0, 0][..], &vec![1; dates], &[0, 0, 0, 7]].concat()
        };
        assert_eq!(after_dates(&head(0, 8)), Some(7));
        assert_eq!(after_dates(&head(1, 16)), Some(7));
        assert_eq!(after_dates(&head(1, 8)), None);
        assert_eq!(after_dates(&[]), None);
    }

    #[test]
    fn an_mp4_file_in_fragments() {
        let duration = |content: &[u8]| mp4(&open(content), &Stop::default()).unwrap();
        assert_eq!(duration(FRAGMENTS), Some(3128));
        // The first second is in the tables, and the others are in three fragments.
        assert_eq!(duration(&FRAGMENTS[..974]), Some(2048));
        let whole = include_bytes!("../../tests/fixtures/chapters.m4b");
        assert_eq!(duration(whole), None);
        // Another part that says anything of its length.
        for junk in
            [&b"\0\0\0\x01junk\xff\xff\xff\xff\xff\xff\xff\xff"[..], b"\0\0\0\x02junk", b"ju"]
        {
            assert_eq!(duration(&[FRAGMENTS, junk].concat()), Some(3128));
        }
        // Whatever is wrong in it, the answer comes.
        for at in 0..FRAGMENTS.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut content = FRAGMENTS.to_vec();
                content[at] = value;
                duration(&content);
            }
        }
        let empty = |count| b"\0\0\0\x08free".repeat(count);
        assert_eq!(duration(&[&empty(1000), FRAGMENTS].concat()), Some(3128));
        assert_eq!(duration(&[&empty(MAX_PARTS), FRAGMENTS].concat()), None);
        let stop = Stop::default();
        stop.now();
        assert!(matches!(mp4(&open(FRAGMENTS), &stop), Err(crate::Error::Interrupted)));
    }

    #[test]
    fn where_a_fragment_says_its_durations() {
        let track = Track { id: 7, scale: 1, samples: 0, usual: 5 };
        let part = |name: &[u8], words: &[u32]| {
            let words: Vec<u8> = words.iter().flat_map(|word| word.to_be_bytes()).collect();
            [&(words.len() as u32 + 8).to_be_bytes()[..], name, &words].concat()
        };
        let fragment = |tracks: &[(&[u32], &[&[u32]])]| {
            let tracks = tracks.iter().map(|(head, runs)| {
                let runs: Vec<u8> = runs.iter().flat_map(|run| part(b"trun", run)).collect();
                let content = [part(b"tfhd", head), runs].concat();
                [&(content.len() as u32 + 8).to_be_bytes()[..], b"traf", &content].concat()
            });
            tracks.collect::<Vec<_>>().concat()
        };
        for (tracks, samples) in [
            // By default, as the file says, then as the fragment says.
            (&[(&[0, 7][..], &[&[0, 10][..]][..])][..], 50),
            (&[(&[8, 7, 3], &[&[0, 10], &[0, 1]])], 33),
            (&[(&[0xb, 7, 90, 90, 90, 3], &[&[1, 10, 90]])], 30),
            // For each sample, beside its size, its flags and its place.
            (&[(&[0, 7], &[&[0x100, 2, 40, 41]])], 81),
            (&[(&[0, 7], &[&[0xf05, 2, 90, 90, 40, 9, 9, 9, 41, 9, 9, 9]])], 81),
            // Another track.
            (&[(&[0, 8], &[&[0, 10]]), (&[0, 7], &[&[0, 1]])], 5),
        ] {
            assert_eq!(track.count(&fragment(tracks)), samples, "{tracks:?}");
        }
    }
}
