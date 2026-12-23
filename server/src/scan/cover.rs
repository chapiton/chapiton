//! The pictures of the books, each in two sizes. A picture is named after its
//! content, so the same one is never written twice under two names, and an
//! address that a browser knows always shows the same thing.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, BufReader, Read, Seek, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::Duration,
};

use jpeg_decoder::{CodingProcess, PixelFormat};
use png::Transformations;
use sha2::{Digest, Sha256};

use super::book::Picture;
use crate::{Error, Result, jobs::Stop};

pub const MAX_SIZE: u64 = 10 * 1024 * 1024;
pub const TOO_LARGE: Error = Error::BadRequest("a picture has at most 10 MiB");
/// The longest side of the small picture, in pixels.
const SMALL: usize = 400;
const QUALITY: u8 = 82;
/// What decoding one picture may take. Beyond it, the page gets the original.
const MAX_MEMORY: usize = 14 * 1024 * 1024;
/// A file of a few kB may hold a picture of any size, or one that is drawn
/// again and again.
const MAX_PIXELS: usize = 40_000_000;
const MAX_SCANS: usize = 100;
/// A file that no book names may be the one that a request is adding.
const UNUSED: Duration = Duration::from_secs(60 * 60);

/// One picture is decoded at a time, whoever asks for it.
static DECODING: Mutex<()> = Mutex::new(());

pub struct Cover {
    /// Never 0. It fits in a number of JavaScript.
    pub number: i64,
    /// Empty if the picture could not be decoded.
    pub color: String,
}

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("covers")
}

pub fn original(data_dir: &Path, number: i64) -> PathBuf {
    folder(data_dir).join(format!("{number:x}"))
}

pub fn small(data_dir: &Path, number: i64) -> PathBuf {
    folder(data_dir).join(format!("{number:x}.small"))
}

/// A file that disappears unless it is given its final name.
pub struct Temporary(PathBuf);

impl Temporary {
    pub fn new(data_dir: &Path) -> Result<Self> {
        let mut name = [0; 8];
        getrandom::fill(&mut name).map_err(|_| Error::Interrupted)?;
        fs::create_dir_all(folder(data_dir))?;
        let name = format!("{:x}.new", u64::from_le_bytes(name));
        Ok(Self(folder(data_dir).join(name)))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        // Nothing to remove once it has its final name.
        let _ = fs::remove_file(&self.0);
    }
}

pub fn store(data_dir: &Path, picture: Picture) -> Result<Cover> {
    let temporary = Temporary::new(data_dir)?;
    let mut copy = File::create_new(temporary.path())?;
    match picture {
        Picture::File(path) => {
            io::copy(&mut File::open(path)?.take(MAX_SIZE + 1), &mut copy)?;
        }
        Picture::Bytes(bytes) => copy.write_all(&bytes)?,
    }
    drop(copy);
    keep(data_dir, &temporary)
}

/// Checks a picture and gives it its place.
pub fn keep(data_dir: &Path, temporary: &Temporary) -> Result<Cover> {
    let mut file = File::open(temporary.path())?;
    if file.metadata()?.len() > MAX_SIZE {
        return Err(TOO_LARGE);
    }
    let not_a_picture = Error::BadRequest("a cover is a JPEG, PNG or WebP picture");
    let kind = kind_of(temporary.path())?.ok_or(not_a_picture)?;
    let number = number(&mut file)?;
    file.rewind()?;

    let reduced = {
        let _turn = DECODING.lock().unwrap_or_else(PoisonError::into_inner);
        // A picture that cannot be decoded is still shown, as it is.
        let read = AssertUnwindSafe(|| match kind {
            "image/jpeg" => read_jpeg(file),
            "image/png" => read_png(file),
            _ => None,
        });
        let pixels = catch_unwind(read).unwrap_or_default();
        pixels.and_then(|pixels| Some((pixels.encode()?, pixels.color())))
    };
    let color = match reduced {
        Some((jpeg, color)) => {
            let copy = Temporary::new(data_dir)?;
            fs::write(copy.path(), jpeg)?;
            fs::rename(copy.path(), small(data_dir, number))?;
            color
        }
        None => String::new(),
    };
    // Also when it is there already: its date says that it is in use.
    fs::rename(temporary.path(), original(data_dir, number))?;
    Ok(Cover { number, color })
}

/// Known by its first bytes: names and headers may lie.
pub fn kind_of(picture: &Path) -> io::Result<Option<&'static str>> {
    kind(File::open(picture)?)
}

/// The same for a picture that is open already.
pub fn kind(picture: impl Read) -> io::Result<Option<&'static str>> {
    let mut head = Vec::new();
    picture.take(12).read_to_end(&mut head)?;
    Ok(match head[..] {
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    })
}

fn number(file: &mut File) -> Result<i64> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            read => hash.update(&buffer[..read]),
        }
    }
    let hash = hash.finalize();
    let number = hash[..8].iter().fold(0_u64, |number, &byte| number << 8 | u64::from(byte));
    Ok((number >> 12).max(1) as i64)
}

/// Removes the pictures that no book shows any more.
pub fn sweep(data_dir: &Path, used: &HashSet<i64>, stop: &Stop) -> Result<()> {
    let entries = match fs::read_dir(folder(data_dir)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        stop.check()?;
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let number = i64::from_str_radix(name.trim_end_matches(".small"), 16);
        if number.is_ok_and(|number| used.contains(&number)) {
            continue;
        }
        let metadata = entry.metadata()?;
        let age = metadata.modified()?.elapsed().unwrap_or_default();
        // Some file servers put folders of their own everywhere.
        if metadata.is_file() && age > UNUSED {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// A small picture, three bytes for each point.
struct Pixels {
    width: usize,
    height: usize,
    bytes: Vec<u8>,
}

/// Makes a picture smaller while its rows arrive: each point is the average of
/// those it stands for, and the large picture is never whole in memory.
struct Shrink {
    from: (usize, usize),
    to: (usize, usize),
    row: usize,
    sums: Vec<[u32; 4]>,
    bytes: Vec<u8>,
}

impl Shrink {
    fn new(width: usize, height: usize) -> Option<Self> {
        let longest = width.max(height);
        let resize = |side: usize| match longest {
            0..=SMALL => side,
            _ => (side * SMALL / longest).max(1),
        };
        let to = (resize(width), resize(height));
        (width > 0 && height > 0).then(|| Self {
            from: (width, height),
            to,
            row: 0,
            sums: vec![[0; 4]; to.0],
            bytes: Vec::with_capacity(to.0 * to.1 * 3),
        })
    }

    fn add(&mut self, row: impl Iterator<Item = [u8; 3]>) {
        for (x, point) in row.take(self.from.0).enumerate() {
            let sum = &mut self.sums[x * self.to.0 / self.from.0];
            for (sum, value) in sum.iter_mut().zip(point) {
                *sum += u32::from(value);
            }
            sum[3] += 1;
        }
        let line = |row: usize| row * self.to.1 / self.from.1;
        let is_last = self.row + 1 >= self.from.1 || line(self.row + 1) != line(self.row);
        self.row += 1;
        if is_last {
            for sum in &mut self.sums {
                let count = sum[3].max(1);
                self.bytes.extend(sum[..3].iter().map(|value| (value / count) as u8));
                *sum = [0; 4];
            }
        }
    }

    fn finish(self) -> Option<Pixels> {
        let (width, height) = self.to;
        let whole = self.bytes.len() == width * height * 3;
        whole.then_some(Pixels { width, height, bytes: self.bytes })
    }
}

fn read_jpeg(mut file: File) -> Option<Pixels> {
    if scans(&file).ok()? > MAX_SCANS {
        return None;
    }
    file.rewind().ok()?;
    let mut decoder = jpeg_decoder::Decoder::new(BufReader::new(file));
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    let depth = match info.pixel_format {
        PixelFormat::L8 => 1,
        PixelFormat::RGB24 => 3,
        _ => return None,
    };
    if usize::from(info.width) * usize::from(info.height) > MAX_PIXELS {
        return None;
    }
    // It only decodes the detail that this size needs.
    let (width, height) = decoder.scale(SMALL as u16, SMALL as u16).ok()?;
    let (width, height) = (usize::from(width), usize::from(height));
    // The limit of the decoder does not count this: a progressive picture is
    // first kept whole, two bytes for each value.
    let kept = match info.coding_process {
        CodingProcess::DctProgressive => 2 * usize::from(info.width) * usize::from(info.height),
        CodingProcess::DctSequential => 0,
        CodingProcess::Lossless => return None,
    };
    if (kept + 2 * width * height) * depth > MAX_MEMORY {
        return None;
    }
    decoder.set_max_decoding_buffer_size(MAX_MEMORY);
    let bytes = decoder.decode().ok()?;
    let mut shrink = Shrink::new(width, height)?;
    for row in bytes.chunks_exact(width * depth) {
        shrink.add(row.chunks_exact(depth).map(|point| match point {
            [r, g, b] => [*r, *g, *b],
            grey => [grey[0]; 3],
        }));
    }
    shrink.finish()
}

/// How many times a JPEG picture goes over its points.
fn scans(file: &File) -> io::Result<usize> {
    let (mut scans, mut last) = (0, 0);
    for byte in BufReader::new(file).bytes() {
        let byte = byte?;
        scans += usize::from((last, byte) == (0xff, 0xda));
        last = byte;
    }
    Ok(scans)
}

fn read_png(file: File) -> Option<Pixels> {
    let limits = png::Limits { bytes: MAX_MEMORY };
    let mut decoder = png::Decoder::new_with_limits(BufReader::new(file), limits);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let (width, height) = (info.width as usize, info.height as usize);
    // Interlaced ones do not come row after row. The decoder keeps several rows,
    // of up to eight bytes for each point, and does not count them.
    let is_large = width.checked_mul(height)? > MAX_PIXELS || width > MAX_MEMORY / 128;
    if info.interlaced || is_large {
        return None;
    }
    let depth = reader.output_color_type().0.samples();
    let mut shrink = Shrink::new(width, height)?;
    while let Some(row) = reader.next_row().ok()? {
        // On white where it is transparent.
        let blend = |value: u8, alpha: u8| {
            let (value, alpha) = (u32::from(value), u32::from(alpha));
            ((value * alpha + 255 * (255 - alpha)) / 255) as u8
        };
        shrink.add(row.data().chunks_exact(depth).map(|point| match *point {
            [r, g, b] => [r, g, b],
            [r, g, b, alpha] => [r, g, b].map(|value| blend(value, alpha)),
            [grey, alpha] => [blend(grey, alpha); 3],
            _ => [point[0]; 3],
        }));
    }
    shrink.finish()
}

impl Pixels {
    fn encode(&self) -> Option<Vec<u8>> {
        let mut jpeg = Vec::new();
        let encoder = jpeg_encoder::Encoder::new(&mut jpeg, QUALITY);
        let (width, height) = (self.width as u16, self.height as u16);
        encoder.encode(&self.bytes, width, height, jpeg_encoder::ColorType::Rgb).ok()?;
        Some(jpeg)
    }

    /// The main colour, as #rrggbb. Strong colours count more than the paper
    /// around them, and the result is neither too dark nor too pale.
    fn color(&self) -> String {
        const HUES: usize = 24;
        // For each family of colours: red, green, blue, and how much there is.
        let mut families = [[0_u64; 4]; HUES];
        for point in self.bytes.as_chunks::<3>().0 {
            let [r, g, b] = point.map(i32::from);
            let (max, min) = (r.max(g).max(b), r.min(g).min(b));
            let strength = max - min;
            if strength < 24 {
                continue;
            }
            let sixth = match max {
                _ if max == r => (g - b) as f32 / strength as f32,
                _ if max == g => (b - r) as f32 / strength as f32 + 2.0,
                _ => (r - g) as f32 / strength as f32 + 4.0,
            };
            let family = (sixth.rem_euclid(6.0) * HUES as f32 / 6.0) as usize % HUES;
            let weight = (strength * strength) as u64;
            for (sum, value) in families[family].iter_mut().zip([r, g, b, 1]) {
                *sum += value as u64 * weight;
            }
        }
        let best = families.iter().max_by_key(|family| family[3]).copied().unwrap_or_default();
        // As much as one point in a hundred of a medium colour.
        let enough = (self.width * self.height / 100) as u64 * 80 * 80;
        if best[3] <= enough {
            return "#8c8c8c".to_owned();
        }
        let [r, g, b] = [best[0], best[1], best[2]].map(|sum| sum as f32 / best[3] as f32);
        vivid(r, g, b)
    }
}

/// The same hue, with enough light and enough colour to tint a dark page.
fn vivid(r: f32, g: f32, b: f32) -> String {
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let middle = f32::midpoint(max, min) / 255.0;
    let range = (max - min) / 255.0;
    let saturation = range / (1.0 - (2.0 * middle - 1.0).abs()).max(0.01);
    let (light, saturation) = (middle.clamp(0.45, 0.65), saturation.clamp(0.45, 0.9));
    let half = saturation * (1.0 - (2.0 * light - 1.0).abs()) / 2.0;
    let value = |value: f32| {
        // From -1 for the weakest of the three to 1 for the strongest.
        let place = (value - min) / (max - min).max(1.0) * 2.0 - 1.0;
        ((light + half * place) * 255.0).round() as u8
    };
    format!("#{:02x}{:02x}{:02x}", value(r), value(g), value(b))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A grey picture. Eight points by eight take a few bits, all of them zero.
    fn jpeg(progressive: bool, width: usize, height: usize, scans: usize) -> Option<Pixels> {
        let part = |name: u8, content: &[u8]| {
            let size = (content.len() as u16 + 2).to_be_bytes();
            [&[0xff, name][..], &size, content].concat()
        };
        let table = |kind| part(0xc4, &[&[kind, 1][..], &[0; 16]].concat());
        let [a, b] = (height as u16).to_be_bytes();
        let [c, d] = (width as u16).to_be_bytes();
        let frame = part(if progressive { 0xc2 } else { 0xc0 }, &[8, a, b, c, d, 1, 1, 0x11, 0]);
        let last = if progressive { 0 } else { 63 };
        let bits = vec![0; width.div_ceil(8) * height.div_ceil(8) / 4 + 1];
        let scan = [part(0xda, &[1, 1, 0, 0, last, 0]), bits].concat();
        let quality = part(0xdb, &[&[0][..], &[1; 64]].concat());
        let start = [&[0xff, 0xd8][..], &quality, &table(0), &table(0x10), &frame].concat();
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&[start, scan.repeat(scans), vec![0xff, 0xd9]].concat()).unwrap();
        file.rewind().unwrap();
        read_jpeg(file)
    }

    #[test]
    fn a_small_file_cannot_ask_for_much_work() {
        assert!(jpeg(false, 8000, 5000, 1).is_some());
        assert!(jpeg(false, 8000, 5008, 1).is_none());
        assert!(jpeg(false, 80, 80, 100).is_some());
        assert!(jpeg(false, 80, 80, 101).is_none());
        // Kept whole while it is decoded.
        assert!(jpeg(true, 2600, 2600, 1).is_some());
        assert!(jpeg(true, 2800, 2800, 1).is_none());
    }
}
