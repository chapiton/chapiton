//! The ID3 tags of MP3, AAC, WAV and AIFF files. A tag may hold a million
//! frames, or one that a few bytes of compressed zeros make endless. So each
//! one is read alone and what says nothing about a book is skipped, where a
//! library would first keep all of them.

use std::{
    borrow::Cow,
    io::{self, BufRead, Cursor, Read, Seek, SeekFrom},
};

use super::{audio::Sound, cover, names};
use crate::{Result, jobs::Stop};

/// No frame may be larger than a picture is.
const MAX_FRAME: u32 = cover::MAX_SIZE as u32 + 64 * 1024;
/// Much more than what is kept of it.
const MAX_TEXT: usize = 256 * 1024;
/// Of the picture, among all those that a tag may hold.
const FRONT: u8 = 3;
/// A file has one or two. One made of thousands of them would be read for hours.
pub const MAX_TAGS: usize = 16;

/// Where the tags that start at this place end. `None` if there is no end to them. `read` gives
/// what there is at a place, and how much of it.
pub fn after(
    mut at: u64,
    stop: &Stop,
    mut read: impl FnMut(u64, &mut [u8]) -> io::Result<usize>,
) -> Result<Option<u64>> {
    for _ in 0..=MAX_TAGS {
        stop.check()?;
        let mut head = [0; 10];
        if read(at, &mut head)? < head.len() || !head.starts_with(b"ID3") {
            return Ok(Some(at));
        }
        let footer = if head[5] & 0x10 == 0 { 0 } else { 10 };
        at += 10 + u64::from(seven_bits(&head[6..])) + footer;
    }
    Ok(None)
}

/// Reads the tag that starts here, if there is one. `None` when it stops early:
/// what was read before stays.
pub fn read(source: &mut (impl BufRead + Seek), picture: bool, sound: &mut Sound) -> Option<()> {
    let mut head = [0; 10];
    source.read_exact(&mut head).ok()?;
    let (version, flags) = (head[3], head[5]);
    // Bit 6 announced a compression that never existed in the old version.
    let has_more = flags & 0x40 != 0;
    if !head.starts_with(b"ID3") || !(2..=4).contains(&version) || version == 2 && has_more {
        return None;
    }
    let is_escaped = flags & 0x80 != 0;
    let mut tag = Tag {
        source,
        version,
        left: seven_bits(&head[6..]),
        // The last version escapes each frame, and says so in its header.
        is_escaped: is_escaped && version < 4,
        after_ff: false,
        is_chapter: false,
    };
    if has_more {
        let size = tag.bytes(4)?;
        let rest = if version == 4 { seven_bits(&size).checked_sub(4)? } else { number(&size) };
        tag.skip(rest)?;
    }
    while tag.frame(is_escaped, picture, sound).is_some() {}
    Some(())
}

/// The tag of the first version, always at the end of the file.
pub fn read_old(source: &mut (impl Read + Seek), sound: &mut Sound) -> io::Result<()> {
    let mut tag = [0; 128];
    if source.seek(SeekFrom::End(0))? < 128 {
        return Ok(());
    }
    source.seek(SeekFrom::End(-128))?;
    source.read_exact(&mut tag)?;
    if tag.starts_with(b"TAG") {
        for (name, at) in [("TITLE", 3), ("ARTIST", 33), ("ALBUM", 63)] {
            let value = text(0, &tag[at..at + 30]);
            sound.tags.add(name, value.split('\0').next().unwrap_or_default());
        }
    }
    Ok(())
}

/// Moves to the tag that a WAV or an AIFF file holds in one of its chunks.
pub fn find(source: &mut (impl Read + Seek)) -> io::Result<bool> {
    let mut head = [0; 12];
    source.read_exact(&mut head)?;
    let little = head.starts_with(b"RIFF");
    let mut chunk = [0; 8];
    while source.read_exact(&mut chunk).is_ok() {
        if chunk[..4].eq_ignore_ascii_case(b"id3 ") {
            return Ok(true);
        }
        let size = [chunk[4], chunk[5], chunk[6], chunk[7]];
        let size = if little { u32::from_le_bytes(size) } else { u32::from_be_bytes(size) };
        // Each one starts at an even place.
        source.seek_relative(i64::from(size) + i64::from(size % 2))?;
    }
    Ok(false)
}

struct Tag<'a, R> {
    source: &'a mut R,
    version: u8,
    /// Bytes of the tag that remain in the file.
    left: u32,
    /// A zero was added after each 0xff, so that no player takes it for sound.
    is_escaped: bool,
    after_ff: bool,
    /// The frames of one chapter.
    is_chapter: bool,
}

impl<R: BufRead + Seek> Tag<'_, R> {
    /// Reads or skips one frame. `None` when there is no other one.
    fn frame(&mut self, is_escaped: bool, picture: bool, sound: &mut Sound) -> Option<()> {
        let head = self.bytes(if self.version == 2 { 6 } else { 10 })?;
        let old;
        let (name, size) = match self.version {
            2 => {
                old = [head[0], head[1], head[2]];
                (modern_name(&old), number(&head[3..6]))
            }
            3 => (&head[..4], number(&head[4..8])),
            _ => (&head[..4], self.size(&head[4..8])?),
        };
        // What follows the last frame is empty.
        if !is_name(name) {
            return None;
        }
        let is_wanted = match name {
            b"COMM" | b"MVNM" | b"MVIN" => true,
            // One inside another one, and so on, would fill the memory.
            b"CHAP" => !self.is_chapter,
            b"APIC" => picture,
            _ => name[0] == b'T',
        };
        // Whether the frame has a group, is compressed, encrypted or escaped,
        // and whether its real size comes first.
        let flags = head.get(9).copied().unwrap_or_default();
        let (group, unreadable, escaped, sized) = match self.version {
            2 => (false, false, false, false),
            3 => (flags & 0x20 != 0, flags & 0xc0 != 0, false, false),
            _ => {
                let escaped = is_escaped || flags & 2 != 0;
                (flags & 0x40 != 0, flags & 0x0c != 0, escaped, flags & 1 != 0)
            }
        };
        if !is_wanted || unreadable || size > MAX_FRAME {
            return self.skip(size);
        }
        let name = String::from_utf8_lossy(name).into_owned();
        let mut content = self.bytes(size)?;
        content.drain(..(usize::from(group) + 4 * usize::from(sized)).min(content.len()));
        if escaped {
            let mut after_ff = false;
            content.retain(|&byte| {
                let is_added = after_ff && byte == 0;
                after_ff = byte == 0xff;
                !is_added
            });
        }
        // A frame that makes no sense says nothing, and the next one may.
        let _ = self.add(&name, content, sound);
        Some(())
    }

    fn add(&self, name: &str, mut content: Vec<u8>, sound: &mut Sound) -> Option<()> {
        let (&encoding, value) = content.split_first()?;
        match name {
            "TXXX" => {
                let value = text(encoding, value);
                let (name, value) = value.split_once('\0')?;
                sound.tags.add(name, value);
            }
            "COMM" => {
                // Those with a description are notes from one program to itself.
                let value = text(encoding, value.get(3..)?);
                sound.tags.add("COMMENT", value.strip_prefix('\0')?);
            }
            "APIC" => {
                // The old version has three letters there, and no zero.
                let kind = match self.version {
                    2 => 3,
                    _ => value.iter().position(|&byte| byte == 0)? + 1,
                };
                let is_front = *value.get(kind)? == FRONT;
                if sound.picture.is_none() || is_front {
                    let described = value.get(kind + 1..)?;
                    let end = match encoding {
                        1 | 2 => 2 * described.as_chunks().0.iter().position(|c| c == &[0, 0])? + 2,
                        _ => described.iter().position(|&byte| byte == 0)? + 1,
                    };
                    content.drain(..1 + kind + 1 + end);
                    sound.picture = Some(content);
                }
            }
            "CHAP" => {
                let start = content.iter().position(|&byte| byte == 0)? + 1;
                // Its start, its end and their places in the file, then frames.
                let frames = content.get(start + 16..)?;
                let mut inside = Sound::default();
                let left = frames.len() as u32;
                let mut tag = Tag {
                    source: &mut Cursor::new(frames),
                    version: self.version,
                    left,
                    is_escaped: false,
                    after_ff: false,
                    is_chapter: true,
                };
                // The first frames are enough: one of them is the title.
                (0..8).try_for_each(|_| tag.frame(false, false, &mut inside));
                let title = names::clip(inside.tags.title(), names::MAX_NAME);
                sound.add_chapter(number(&content[start..start + 4]).into(), title);
            }
            // Several values are separated by a zero.
            _ => text(encoding, value).split('\0').for_each(|value| sound.tags.add(name, value)),
        }
        Some(())
    }

    /// Some programs write the size of a frame as in the version before.
    fn size(&mut self, bytes: &[u8]) -> Option<u32> {
        let (right, wrong) = (seven_bits(bytes), number(bytes));
        if right == wrong || wrong > self.left {
            return Some(right);
        }
        if bytes.iter().any(|&byte| byte > 0x7f) {
            return Some(wrong);
        }
        let mut follows = |size: u32| {
            let mut next = [0; 4];
            let left = self.left.checked_sub(size)?;
            if left < 4 {
                return Some(left == 0);
            }
            self.source.seek_relative(size.into()).ok()?;
            let read = self.source.read(&mut next).ok()?;
            self.source.seek_relative(-i64::from(size) - read as i64).ok()?;
            Some(next[0] == 0 || is_name(&next))
        };
        let is_wrong = !follows(right)? && follows(wrong)?;
        Some(if is_wrong { wrong } else { right })
    }

    fn bytes(&mut self, count: u32) -> Option<Vec<u8>> {
        if !self.is_escaped {
            self.left = self.left.checked_sub(count)?;
            let mut bytes = vec![0; count as usize];
            self.source.read_exact(&mut bytes).ok()?;
            return Some(bytes);
        }
        let mut bytes = Vec::with_capacity(count as usize);
        while bytes.len() < count as usize {
            bytes.push(self.escaped()?);
        }
        Some(bytes)
    }

    fn skip(&mut self, count: u32) -> Option<()> {
        if self.is_escaped {
            return (0..count).try_for_each(|_| self.escaped().map(|_| ()));
        }
        self.left = self.left.checked_sub(count)?;
        self.source.seek_relative(count.into()).ok()
    }

    fn escaped(&mut self) -> Option<u8> {
        loop {
            self.left = self.left.checked_sub(1)?;
            let byte = *self.source.fill_buf().ok()?.first()?;
            self.source.consume(1);
            let is_added = self.after_ff && byte == 0;
            self.after_ff = byte == 0xff;
            if !is_added {
                return Some(byte);
            }
        }
    }
}

/// The first version of these tags had names of three letters.
fn modern_name(old: &[u8; 3]) -> &'static [u8] {
    match old {
        b"TT2" => b"TIT2",
        b"TT3" => b"TIT3",
        b"TAL" => b"TALB",
        b"TP1" => b"TPE1",
        b"TP2" => b"TPE2",
        b"TCM" => b"TCOM",
        b"TPB" => b"TPUB",
        b"TYE" => b"TYER",
        b"TLA" => b"TLAN",
        b"TCO" => b"TCON",
        b"TPA" => b"TPOS",
        b"TRK" => b"TRCK",
        b"TXX" => b"TXXX",
        b"COM" => b"COMM",
        b"PIC" => b"APIC",
        // Not wanted, unless there was no frame at all.
        _ if is_name(old) => b"XXXX",
        _ => b"",
    }
}

fn is_name(name: &[u8]) -> bool {
    !name.is_empty() && name.iter().all(u8::is_ascii_alphanumeric)
}

fn number(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |number, &byte| number << 8 | u32::from(byte))
}

/// So that a size never looks like sound, the first bit of each byte is empty.
fn seven_bits(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |number, &byte| number << 7 | u32::from(byte & 0x7f))
}

fn windows(byte: u8) -> char {
    const FROM_128: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
    let special = usize::from(byte).checked_sub(128).and_then(|at| FROM_128.chars().nth(at));
    special.unwrap_or(byte.into())
}

fn text(encoding: u8, bytes: &[u8]) -> String {
    let bytes = &bytes[..bytes.len().min(MAX_TEXT)];
    let big = encoding == 2 || bytes.starts_with(&[0xfe, 0xff]);
    let text: Cow<str> = match encoding {
        // It should be Latin-1. Programs write what their system uses instead.
        0 => match str::from_utf8(bytes) {
            Ok(text) => text.into(),
            Err(_) => bytes.iter().map(|&byte| windows(byte)).collect(),
        },
        1 | 2 => {
            let read = if big { u16::from_be_bytes } else { u16::from_le_bytes };
            let units = bytes.as_chunks().0.iter().map(|&unit| read(unit));
            char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
        }
        _ => String::from_utf8_lossy(bytes),
    };
    // Each value may start with the mark that tells the order of its bytes.
    text.replace('\u{feff}', "")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn frame(name: &str, size: [u8; 4], flags: u8, content: &[u8]) -> Vec<u8> {
        [name.as_bytes(), &size, &[0, flags], content].concat()
    }

    fn plain(name: &str, content: &[u8]) -> Vec<u8> {
        frame(name, (content.len() as u32).to_be_bytes(), 0, content)
    }

    fn tag(version: u8, flags: u8, frames: &[u8]) -> Vec<u8> {
        let size = frames.len() as u32;
        let size = [21, 14, 7, 0].map(|shift| (size >> shift & 0x7f) as u8);
        [b"ID3", &[version, 0, flags][..], &size, frames].concat()
    }

    fn open(tag: &[u8]) -> Sound {
        let mut sound = Sound::default();
        read(&mut Cursor::new(tag), true, &mut sound);
        sound
    }

    #[test]
    fn every_version_says_the_same() {
        let utf16: Vec<u8> = "\u{feff}Été\0".encode_utf16().flat_map(u16::to_be_bytes).collect();
        let two =
            [&b"TAL\0\0\x04\0\xc9t\xe9"[..], b"XYZ\0\0\x01\0", b"PIC\0\0\x08\0JPG\x03\0\xff\xd8"];
        let picture = plain("APIC", b"\0image/jpeg\0\x03\0\xff\xd8");
        let three = [plain("TALB", &[&[1][..], &utf16].concat()), plain("PRIV", b"x"), picture];
        let mut escaped = Vec::new();
        for byte in three.concat() {
            escaped.push(byte);
            escaped.extend((byte == 0xff).then_some(0));
        }
        let escaped = tag(3, 0x80, &escaped);
        let four = frame("TALB", [0, 0, 0, 10], 1, &[0, 0, 0, 6, 3, 0xc3, 0x89, b't', 0xc3, 0xa9]);
        for tag in [tag(2, 0, &two.concat()), tag(3, 0, &three.concat()), escaped] {
            let found = open(&tag);
            assert_eq!(found.tags.album(), "Été");
            assert_eq!(found.picture.as_deref(), Some(&[0xff, 0xd8][..]));
        }
        assert_eq!(open(&tag(4, 0, &four)).tags.album(), "Été");
        // With an extended header, whose size is counted in two ways.
        let extended = [&[0, 0, 0, 6, 0, 0, 0, 0, 0, 0][..], &plain("TALB", b"\0Vent")].concat();
        assert_eq!(open(&tag(3, 0x40, &extended)).tags.album(), "Vent");
        let extended = [&[0, 0, 0, 6, 1, 0][..], &plain("TALB", b"\0Vent")].concat();
        assert_eq!(open(&tag(4, 0x40, &extended)).tags.album(), "Vent");
        // Written in the way of Windows, with a size in the way of version 3.
        let long = [b"\0Le c\x9cur", &b" "[..].repeat(200)[..]].concat();
        let long = [plain("TALB", &long), plain("TPE1", b"\0Anne\0Jean")].concat();
        assert_eq!(open(&tag(4, 0, &long)).tags.metadata().title, "Le cœur");
        assert_eq!(open(&tag(4, 0, &long)).tags.metadata().authors, ["Anne", "Jean"]);

        let mut old = vec![0; 300];
        old[172..].fill(b' ');
        old[172..183].copy_from_slice(b"TAGFichier ");
        old[235..240].copy_from_slice(b"Vent\0");
        let mut sound = Sound::default();
        read_old(&mut Cursor::new(old), &mut sound).unwrap();
        assert_eq!((&*sound.tags.album(), sound.tags.title()), ("Vent", "Fichier"));
    }

    #[test]
    fn crafted_tags_say_nothing() {
        // One chapter inside another one, thousands of times.
        let mut nested = Vec::new();
        for _ in 0..2000 {
            nested = plain("CHAP", &[&b"a\0"[..], &[0; 16], &nested].concat());
        }
        assert_eq!(open(&tag(3, 0, &nested)).chapters.len(), 1);
        // Compressed, encrypted, cut, larger than the file, and too large.
        let title = plain("TALB", b"\0Vent");
        for frame in [
            frame("TIT2", [0, 0, 0, 5], 0x80, b"\0\0\0\x09x"),
            frame("TIT2", [0, 0, 0, 5], 0x40, b"\x01abcd"),
        ] {
            let found = open(&tag(3, 0, &[&frame[..], &title].concat()));
            assert_eq!((&*found.tags.album(), found.tags.title()), ("Vent", ""));
        }
        let mut cut = tag(3, 0, &[&title[..], &plain("TIT2", b"\0Vent")].concat());
        cut.pop();
        assert_eq!(open(&cut).tags.album(), "Vent");
        let huge = [&title[..], &frame("APIC", [0x7f; 4], 0, b"\0a\0\x03\0")].concat();
        assert!(open(&tag(3, 0, &huge)).picture.is_none());
        let picture = [&b"\0a\0\x03\0"[..], &vec![1; MAX_FRAME as usize]].concat();
        let large = [plain("APIC", &picture), title.clone()].concat();
        let found = open(&tag(3, 0, &large));
        assert_eq!((found.picture, &*found.tags.album()), (None, "Vent"));
        let chapter = plain("CHAP", &[&b"a\0"[..], &[0; 16]].concat());
        assert_eq!(open(&tag(3, 0, &chapter.repeat(10_001))).chapters.len(), 10_000);
        for tag in [&b""[..], b"ID3", b"ID3\x09\0\0\0\0\0\x09", &tag(3, 0, &[]), &[0; 64]] {
            assert!(open(tag).tags.is_empty());
        }
    }
}
