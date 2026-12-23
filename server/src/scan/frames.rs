//! How long MP3 and raw AAC files are. Nothing in them says it for sure: a
//! header may be absent, or tell the length of the first of several files that
//! were joined, and guessing from the bitrate is wrong when it varies.

use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

use super::{id3, source::Source};
use crate::{Result, jobs::Stop};

/// Enough for the header of any frame.
const HEADER: usize = 7;
/// Below this size every frame is counted. Above, only if the bitrate varies.
const SMALL: u64 = 2 * 1024 * 1024;
/// Where a large file is looked at, and how many frames each time.
const PLACES: u64 = 16;
const FRAMES: usize = 8;
/// How far the size of the sound may be from what the first frame announces.
const TOLERANCE: u64 = 4096;

pub struct Sound {
    pub duration_ms: i64,
    pub channels: i64,
    pub sample_rate: i64,
}

#[derive(Clone, Copy)]
struct Frame {
    /// In bytes.
    length: u64,
    samples: u64,
    sample_rate: u64,
    channels: u8,
    /// In bits per second. 0 for AAC, where it always varies.
    bitrate: u64,
    /// Where an MP3 frame may announce the length of the whole file.
    announce: u64,
}

impl Frame {
    /// Whether another frame of this bitrate may start so far from this one.
    /// Their exact size is not a whole number of bytes: some have one more.
    fn is_in_line(&self, distance: u64) -> bool {
        let size = self.samples * self.bitrate;
        let rest = distance * 8 * self.sample_rate % size;
        rest.min(size - rest) <= 2 * 8 * self.sample_rate
    }
}

type Parse = fn(&[u8; HEADER]) -> Option<Frame>;

/// `None` if there is no sound in it.
pub fn mp3(file: &Source, stop: &Stop) -> Result<Option<Sound>> {
    let mut stream = Stream::new(file, parse_mp3, stop)?;
    let Some((start, first)) = stream.next(0)? else { return Ok(None) };
    let end = stream.end;
    let seconds = if let Some(samples) = stream.announced(start, first)? {
        samples as f64 / first.sample_rate as f64
    } else if end - start > SMALL && stream.is_constant(start, first)? {
        ((end - start) * 8) as f64 / first.bitrate as f64
    } else {
        stream.count(start)?
    };
    Ok(Some(sound(first, seconds)))
}

pub fn aac(file: &Source, stop: &Stop) -> Result<Option<Sound>> {
    let mut stream = Stream::new(file, parse_aac, stop)?;
    let Some((start, first)) = stream.next(0)? else { return Ok(None) };
    stream.count(start).map(|seconds| Some(sound(first, seconds)))
}

fn sound(frame: Frame, seconds: f64) -> Sound {
    Sound {
        duration_ms: (seconds * 1000.0) as i64,
        channels: frame.channels.into(),
        sample_rate: frame.sample_rate as i64,
    }
}

struct Stream<'a> {
    reader: BufReader<&'a Source>,
    at: u64,
    end: u64,
    parse: Parse,
    stop: &'a Stop,
}

impl<'a> Stream<'a> {
    fn new(file: &'a Source, parse: Parse, stop: &'a Stop) -> io::Result<Self> {
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut end = reader.seek(SeekFrom::End(0))?;
        if end > 128 {
            let mut tag = [0; 3];
            reader.seek(SeekFrom::End(-128))?;
            reader.read_exact(&mut tag)?;
            // An old ID3 tag, which is always at the end.
            end -= if &tag == b"TAG" { 128 } else { 0 };
        }
        reader.seek(SeekFrom::Start(0))?;
        Ok(Self { reader, at: 0, end, parse, stop })
    }

    /// Reads what there is at this place, up to the size of `bytes`.
    fn read(&mut self, at: u64, bytes: &mut [u8]) -> io::Result<usize> {
        // Relative, to keep what is already in memory.
        self.reader.seek_relative(at as i64 - self.at as i64)?;
        self.at = at;
        let mut length = 0;
        while length < bytes.len() {
            match self.reader.read(&mut bytes[length..])? {
                0 => break,
                read => length += read,
            }
        }
        self.at += length as u64;
        Ok(length)
    }

    fn frame(&mut self, at: u64) -> io::Result<Option<Frame>> {
        let mut header = [0; HEADER];
        if at >= self.end || self.read(at, &mut header)? < 4 {
            return Ok(None);
        }
        Ok((self.parse)(&header))
    }

    /// Finds the first frame from this place on. Any two bytes may look like
    /// the start of a frame, so another one must follow it.
    fn next(&mut self, mut at: u64) -> Result<Option<(u64, Frame)>> {
        while at < self.end {
            let tags_end = id3::after(at, self.stop, |at, head| self.read(at, head))?;
            let Some(tags_end) = tags_end else { return Ok(None) };
            at = tags_end;
            if let Some(frame) = self.frame(at)? {
                let after = at + frame.length;
                let followed = match self.frame(after)? {
                    Some(next) => next.sample_rate == frame.sample_rate,
                    None => after >= self.end,
                };
                if followed {
                    return Ok(Some((at, frame)));
                }
            }
            at = self.sync(at + 1)?;
        }
        Ok(None)
    }

    /// The next byte that may start a frame. It may be very far.
    fn sync(&mut self, at: u64) -> Result<u64> {
        self.reader.seek_relative(at as i64 - self.at as i64)?;
        self.at = at;
        loop {
            self.stop.check()?;
            let buffer = self.reader.fill_buf()?;
            if buffer.is_empty() {
                return Ok(self.end);
            }
            let found = buffer.iter().position(|&byte| byte == 0xff || byte == b'I');
            let skipped = found.unwrap_or(buffer.len());
            self.reader.consume(skipped);
            self.at += skipped as u64;
            if found.is_some() {
                return Ok(self.at);
            }
        }
    }

    /// The number of samples that the first frame announces, if it matches the
    /// size of the file.
    fn announced(&mut self, start: u64, first: Frame) -> io::Result<Option<u64>> {
        let mut bytes = [0; 144];
        let number = |bytes: &[u8]| bytes.iter().fold(0, |all, &byte| all << 8 | u64::from(byte));
        self.read(start + first.announce, &mut bytes)?;
        let (frames, size, extra) = match &bytes[..4] {
            // Both numbers are there, then a table and what LAME adds: the
            // samples of silence before and after the sound.
            b"Xing" | b"Info" if bytes[7] & 0b11 == 0b11 => {
                let extra = number(&bytes[141..144]);
                let lame = bytes[7] & 0b1100 == 0b1100 && bytes[120] != 0;
                let extra = if lame { (extra >> 12) + (extra & 0xfff) } else { 0 };
                (number(&bytes[8..12]), number(&bytes[12..16]), extra)
            }
            _ => {
                self.read(start + 4 + 32, &mut bytes)?;
                if !bytes.starts_with(b"VBRI") {
                    return Ok(None);
                }
                (number(&bytes[14..18]), number(&bytes[10..14]), 0)
            }
        };
        let right = frames > 0 && size.abs_diff(self.end - start) <= TOLERANCE;
        Ok(right.then(|| (frames * first.samples).saturating_sub(extra)))
    }

    /// Whether there are only frames of one bitrate, up to the end. In all the
    /// places looked at they are where such a file has them: a tag or a cover
    /// between two files that were joined moves all those that follow.
    fn is_constant(&mut self, start: u64, first: Frame) -> Result<bool> {
        let size = self.end - start;
        let places = (0..PLACES).map(|place| size / PLACES * place);
        for place in places.chain([size - FRAMES as u64 * first.length]) {
            let mut at = start + place;
            for _ in 0..FRAMES {
                let Some((found, frame)) = self.next(at)? else { return Ok(false) };
                if frame.bitrate != first.bitrate || !first.is_in_line(found - start) {
                    return Ok(false);
                }
                at = found + frame.length;
                if at >= self.end {
                    break;
                }
            }
        }
        Ok(true)
    }

    /// How many seconds all the frames last. Files that were joined may have
    /// several sample rates.
    fn count(&mut self, start: u64) -> Result<f64> {
        let (mut at, mut seconds, mut frames) = (start, 0.0, 0_u32);
        loop {
            let frame = match self.frame(at)? {
                Some(frame) => frame,
                None => match self.next(at)? {
                    Some((found, frame)) => {
                        at = found;
                        frame
                    }
                    None => return Ok(seconds),
                },
            };
            at += frame.length;
            seconds += frame.samples as f64 / frame.sample_rate as f64;
            frames += 1;
            if frames.is_multiple_of(10_000) {
                self.stop.check()?;
            }
        }
    }
}

fn parse_mp3(header: &[u8; HEADER]) -> Option<Frame> {
    const V1_L3: [u64; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const V1_L2: [u64; 14] = [32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
    const V2: [u64; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

    if header[0] != 0xff || header[1] & 0xe0 != 0xe0 {
        return None;
    }
    let (version, layer) = (header[1] >> 3 & 3, header[1] >> 1 & 3);
    let (first_version, third_layer) = (version == 3, layer == 1);
    if version == 1 || !(1..=2).contains(&layer) {
        return None;
    }
    let bitrates = match (first_version, third_layer) {
        (true, true) => V1_L3,
        (true, false) => V1_L2,
        (false, _) => V2,
    };
    let bitrate = bitrates.get(usize::from(header[2] >> 4).checked_sub(1)?)? * 1000;
    let sample_rate = [44_100, 48_000, 32_000].get(usize::from(header[2] >> 2 & 3))?;
    let sample_rate = match version {
        3 => *sample_rate,
        2 => sample_rate / 2,
        _ => sample_rate / 4,
    };
    let samples = if third_layer && !first_version { 576 } else { 1152 };
    let padding = u64::from(header[2] >> 1 & 1);
    let mono = header[3] >> 6 == 3;
    let side = match (first_version, mono) {
        (true, false) => 32,
        (false, true) => 9,
        _ => 17,
    };
    Some(Frame {
        length: samples / 8 * bitrate / sample_rate + padding,
        samples,
        sample_rate,
        channels: if mono { 1 } else { 2 },
        bitrate,
        announce: 4 + side,
    })
}

fn parse_aac(header: &[u8; HEADER]) -> Option<Frame> {
    const RATES: [u64; 13] = [
        96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
        8_000, 7_350,
    ];
    if header[0] != 0xff || header[1] & 0xf6 != 0xf0 {
        return None;
    }
    let [_, _, b2, b3, b4, b5, b6] = header.map(u64::from);
    let length = (b3 & 3) << 11 | b4 << 3 | b5 >> 5;
    let channels = header[2] << 2 & 4 | header[3] >> 6;
    (length > HEADER as u64).then_some(Frame {
        length,
        samples: 1024 * (1 + (b6 & 3)),
        sample_rate: *RATES.get((b2 >> 2 & 15) as usize)?,
        channels: if channels == 7 { 8 } else { channels.max(1) },
        bitrate: 0,
        announce: 0,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::Error;

    fn file(content: &[u8]) -> Source {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(content).unwrap();
        file.into()
    }

    /// Frames of 128 kb/s at 44,100 Hz: 417.96 bytes on average.
    fn sound(frames: usize) -> Vec<u8> {
        let mut sound = Vec::new();
        for frame in 1..=frames {
            let is_longer = (frame * 144 * 128_000) / 44_100 - sound.len() > 417;
            sound.extend([0xff, 0xfb, if is_longer { 0x92 } else { 0x90 }, 0xc0]);
            sound.resize(frame * 144 * 128_000 / 44_100, 0);
        }
        sound
    }

    #[test]
    fn what_is_between_the_frames_does_not_last() {
        const PARTS: usize = 4;
        let part = sound(2000);
        let real = |frames: usize| (frames * 1152 * 1000 / 44_100) as i64;
        let tag = [&b"ID3\x03\0\0\0\x12\x2f\x41"[..], &[1; 300_993]].concat();
        let joined = [&tag[..], &part].concat().repeat(PARTS);
        let ended = [&sound(2000 * PARTS)[..], &[1; 200_000]].concat();
        for (name, content) in [("joined", joined), ("ended", ended)] {
            let found = mp3(&file(&content), &Stop::default()).unwrap().unwrap().duration_ms;
            assert_eq!(found, real(2000 * PARTS), "{name}");
        }
        // Without any of that, there is no need to read the whole file.
        let whole = file(&sound(2000 * PARTS));
        let stop = Stop::default();
        let mut stream = Stream::new(&whole, parse_mp3, &stop).unwrap();
        let (start, first) = stream.next(0).unwrap().unwrap();
        assert!(stream.is_constant(start, first).unwrap());
    }

    /// An opening with music, then a voice at half the sample rate.
    #[test]
    fn each_frame_lasts_as_long_as_its_own_rate_says() {
        let mut voice = [0; 208];
        voice[..4].copy_from_slice(&[0xff, 0xf3, 0x80, 0xc0]);
        let joined = file(&[sound(1000), voice.repeat(3000)].concat());
        let found = mp3(&joined, &Stop::default()).unwrap().unwrap().duration_ms;
        assert_eq!(found, 26_122 + 78_367);
    }

    #[test]
    fn a_file_made_of_tags_is_left() {
        let tagged =
            |tags: usize| file(&[&b"ID3\x04\0\0\0\0\0\0".repeat(tags)[..], &sound(3)].concat());
        let stop = Stop::default();
        assert!(mp3(&tagged(2), &stop).unwrap().is_some());
        assert!(mp3(&tagged(100_000), &stop).unwrap().is_none());
        stop.now();
        assert!(matches!(mp3(&tagged(2), &stop), Err(Error::Interrupted)));
    }

    #[test]
    fn a_file_without_any_sound_can_be_left() {
        let empty = file(&[0; 200_000]);
        assert!(mp3(&empty, &Stop::default()).unwrap().is_none());
        let stop = Stop::default();
        stop.now();
        assert!(matches!(mp3(&empty, &stop), Err(Error::Interrupted)));
        assert!(matches!(aac(&empty, &stop), Err(Error::Interrupted)));
    }
}
