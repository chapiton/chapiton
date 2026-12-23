//! What a cover may take in memory, whatever its file says. Every byte that is in
//! use is counted: nothing else sees what a library keeps for a moment.
#![allow(clippy::unwrap_used, unsafe_code)]

use std::{
    alloc::{GlobalAlloc, Layout, System},
    fs,
    path::Path,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use chapiton::{
    jobs::Stop,
    scan::{
        audio,
        book::Picture,
        cover::{self, MAX_MEMORY},
    },
};
use jpeg_encoder::{ColorType, Encoder, SamplingFactor};
use lofty::{
    config::WriteOptions,
    file::{AudioFile, TaggedFileExt},
    picture::{MimeType, PictureType},
    tag::{Tag, TagType},
};
use tempfile::TempDir;

struct Counted;

static NOW: AtomicUsize = AtomicUsize::new(0);
static MOST: AtomicUsize = AtomicUsize::new(0);

// SAFETY: all the work is left to the allocator of the system.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let before = NOW.fetch_add(layout.size(), Ordering::Relaxed);
        MOST.fetch_max(before + layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(block, layout) }
    }

    /// The system makes a large block longer without a copy.
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let before = NOW.fetch_sub(layout.size(), Ordering::Relaxed) - layout.size();
        NOW.fetch_add(size, Ordering::Relaxed);
        MOST.fetch_max(before + size, Ordering::Relaxed);
        unsafe { System.realloc(block, layout, size) }
    }
}

#[global_allocator]
static COUNTED: Counted = Counted;

/// The count is the one of the whole program: one test at a time.
static TURN: Mutex<()> = Mutex::new(());

/// The most bytes that were in use during `work`, beside those from before.
fn most<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = NOW.load(Ordering::Relaxed);
    MOST.store(before, Ordering::Relaxed);
    let result = work();
    (result, MOST.load(Ordering::Relaxed) - before)
}

/// Whether the picture was made smaller. If not, the page shows it as it is.
fn is_reduced(name: &str, dir: &Path, content: &[u8]) -> bool {
    let path = dir.join("picture");
    fs::write(&path, content).unwrap();
    let (cover, most) = most(|| cover::store(dir, Picture::File(path)).unwrap());
    assert!(most <= MAX_MEMORY, "{name}: {most} bytes");
    !cover.color.is_empty()
}

/// A grey JPEG picture. A square of eight points by eight takes a few bits, all of
/// them zero, so a small file announces a very large picture.
#[derive(Clone, Copy)]
struct Crafted {
    /// The byte that names the kind of picture.
    kind: u8,
    size: (usize, usize),
    /// For each colour, how many squares stand together, across and down.
    colors: &'static [(u8, u8)],
    /// The scans of each colour: the first detail and the last one.
    scans: &'static [(u8, u8)],
    /// The bytes of its colour profile.
    profile: usize,
}

const BASELINE: Crafted =
    Crafted { kind: 0xc0, size: (8000, 5000), colors: FULL, scans: &[(0, 63)], profile: 0 };
const PROGRESSIVE: Crafted =
    Crafted { kind: 0xc2, scans: &[(0, 0), (1, 63)], size: (2400, 2400), ..BASELINE };
const GREY: &[(u8, u8)] = &[(1, 1)];
const FULL: &[(u8, u8)] = &[(1, 1); 3];
/// The usual one, 4:2:0: a quarter of the points for two of the colours.
const REDUCED: &[(u8, u8)] = &[(2, 2), (1, 1), (1, 1)];

impl Crafted {
    fn file(&self) -> Vec<u8> {
        let mut file = vec![0xff, 0xd8];
        let chunks = self.profile.div_ceil(60_000) as u8;
        for chunk in 1..=chunks {
            let head = [&b"ICC_PROFILE\0"[..], &[chunk, chunks]].concat();
            file.extend(part(0xe2, &[head, vec![7; 60_000]].concat()));
        }
        file.extend(part(0xdb, &[&[0][..], &[1; 64]].concat()));
        for table in [0, 0x10] {
            file.extend(part(0xc4, &[&[table, 1][..], &[0; 16]].concat()));
        }
        file.extend(self.frame());

        let (width, height) = self.size;
        let across = self.colors.iter().map(|color| usize::from(color.0)).max().unwrap();
        let down = self.colors.iter().map(|color| usize::from(color.1)).max().unwrap();
        for (&(h, v), name) in self.colors.iter().zip(1..) {
            let squares = width.div_ceil(8 * across) * height.div_ceil(8 * down);
            let bytes = squares * usize::from(h * v) / 4 + 1;
            for &(first, last) in self.scans {
                file.extend(part(0xda, &[1, name, 0, first, last, 0]));
                file.resize(file.len() + bytes, 0);
            }
        }
        file.extend([0xff, 0xd9]);
        file
    }

    fn frame(&self) -> Vec<u8> {
        let [a, b] = (self.size.1 as u16).to_be_bytes();
        let [c, d] = (self.size.0 as u16).to_be_bytes();
        let mut frame = vec![8, a, b, c, d, self.colors.len() as u8];
        for (&(h, v), name) in self.colors.iter().zip(1..) {
            frame.extend([name, h << 4 | v, 0]);
        }
        part(self.kind, &frame)
    }
}

fn part(name: u8, content: &[u8]) -> Vec<u8> {
    let size = (content.len() as u16 + 2).to_be_bytes();
    [&[0xff, name][..], &size, content].concat()
}

#[test]
fn no_picture_takes_more_than_its_limit() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = TempDir::new().unwrap();
    let unfinished = &[(0, 0)][..];
    let square = |side| (side, side);
    let pictures = [
        ("baseline", true, BASELINE),
        ("too many points", false, Crafted { size: (8000, 5008), ..BASELINE }),
        ("wide", true, Crafted { size: (65_500, 600), ..BASELINE }),
        ("high rows", false, Crafted { size: (65_500, 600), colors: &[(4, 4); 3], ..BASELINE }),
        ("baseline, profile", true, Crafted { profile: 9_000_000, ..BASELINE }),
        ("four colours", false, Crafted { colors: &[(1, 1); 4], ..BASELINE }),
        ("lossless", false, Crafted { kind: 0xc3, scans: &[(1, 0)], ..BASELINE }),
        // Each scan goes over all the points.
        (
            "nine scans",
            true,
            Crafted { size: square(3648), colors: GREY, scans: &[(0, 63); 9], ..BASELINE },
        ),
        (
            "nine scans, too large",
            false,
            Crafted { size: square(3656), colors: GREY, scans: &[(0, 63); 9], ..BASELINE },
        ),
        ("progressive", true, Crafted { size: square(2704), colors: REDUCED, ..PROGRESSIVE }),
        ("too large", false, Crafted { size: square(2720), colors: REDUCED, ..PROGRESSIVE }),
        ("all colours", true, Crafted { size: square(1976), ..PROGRESSIVE }),
        ("all colours, too large", false, Crafted { size: square(1984), ..PROGRESSIVE }),
        ("grey", true, Crafted { size: square(3504), colors: GREY, ..PROGRESSIVE }),
        // The decoder copies what is not finished.
        (
            "unfinished",
            true,
            Crafted { size: square(2400), colors: GREY, scans: unfinished, ..PROGRESSIVE },
        ),
        (
            "unfinished, too large",
            false,
            Crafted { size: square(2600), colors: GREY, scans: unfinished, ..PROGRESSIVE },
        ),
        (
            "profile",
            true,
            Crafted { size: square(2000), colors: REDUCED, profile: 9_000_000, ..PROGRESSIVE },
        ),
        (
            "profile, too large",
            false,
            Crafted { colors: REDUCED, profile: 9_000_000, ..PROGRESSIVE },
        ),
    ];
    for (name, reduced, picture) in pictures {
        assert_eq!(is_reduced(name, dir.path(), &picture.file()), reduced, "{name}");
    }

    // The decoder only sees the small frame once it has read all of the large one.
    let mut two = Crafted { size: (8000, 5000), ..PROGRESSIVE }.file();
    two.truncate(two.len() - 2);
    two.extend(Crafted { size: (8, 8), ..BASELINE }.frame());
    two.extend([0xff, 0xd9]);
    assert!(!is_reduced("two frames", dir.path(), &two));

    // Rows of eight bytes for each point, and a part that is not the picture.
    for (name, reduced, width, other) in [
        ("png", true, 98_000, 3_000_000),
        ("png, too wide", false, 99_000, 0),
        ("png, large part", false, 98_000, 9_000_000),
    ] {
        assert_eq!(is_reduced(name, dir.path(), &png(width, other)), reduced, "{name}");
    }
}

/// Some parts of a file cost much more than their few bytes.
#[test]
fn a_picture_in_thousands_of_parts_has_the_same_limit() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = TempDir::new().unwrap();
    let many = |part: Vec<u8>, count: usize| part.repeat(count);
    let profile = part(0xe2, b"ICC_PROFILE\0\x01\x01a");
    let large = Crafted { size: (2000, 2000), colors: REDUCED, ..PROGRESSIVE }.file();
    // Without points, the decoder makes some up.
    let scan = part(0xda, &[1, 1, 0, 1, 63, 0x10]);
    for (name, reduced, parts) in [
        ("parts of a profile", true, many(profile.clone(), 255)),
        ("too many parts of a profile", false, many(profile, 500_000)),
        ("comments", true, many(part(0xfe, b""), 500_000)),
        ("tables", true, many(part(0xdb, &[&[0][..], &[1; 64]].concat()), 100_000)),
        ("scans without points", false, many(scan, 5_000)),
    ] {
        let (start, end) = large.split_at(large.len() - 2);
        assert_eq!(is_reduced(name, dir.path(), &[start, &parts, end].concat()), reduced, "{name}");
    }
}

/// The header has room for thousands of colours, and a scan for thousands of names.
/// To look for each name among all the colours took minutes in a test, and it takes
/// no time now: a slow machine has a lot of room.
#[test]
fn a_picture_in_thousands_of_colours_is_refused_at_once() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let frame = [&[8, 0, 8, 0, 8, 255][..], &[1, 0x11, 0].repeat(21_800)].concat();
    let scan = [&[255][..], &[2, 0].repeat(32_700), &[0, 63, 0]].concat();
    let parts = [part(0xc0, &frame), part(0xda, &scan).repeat(150)].concat();
    let file = [&[0xff, 0xd8][..], &parts, &[0xff, 0xd9]].concat();
    let start = Instant::now();
    assert!(!is_reduced("many colours", TempDir::new().unwrap().path(), &file));
    assert!(start.elapsed() < Duration::from_secs(60), "{:?}", start.elapsed());
}

fn png(width: u32, other: usize) -> Vec<u8> {
    const ROWS: u32 = 16;
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, width, ROWS);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Sixteen);
    let mut writer = encoder.write_header().unwrap();
    writer.write_chunk(png::chunk::eXIf, &vec![7; other]).unwrap();
    writer.write_image_data(&vec![200; (8 * width * ROWS) as usize]).unwrap();
    drop(writer);
    file
}

/// Many covers of today are like this one.
#[test]
fn an_ordinary_progressive_cover_is_reduced() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    const SIDE: usize = 2400;
    let point = |at: usize| {
        let (x, y) = (at % SIDE, at / SIDE);
        [(x * y / 97) as u8, (x / 5 + y / 3) as u8, (y * y / 311) as u8]
    };
    let points: Vec<u8> = (0..SIDE * SIDE).flat_map(point).collect();
    let mut jpeg = Vec::new();
    let mut encoder = Encoder::new(&mut jpeg, 85);
    encoder.set_progressive(true);
    encoder.set_sampling_factor(SamplingFactor::F_2_2);
    encoder.encode(&points, SIDE as u16, SIDE as u16, ColorType::Rgb).unwrap();
    drop(points);
    assert!(is_reduced("ordinary", TempDir::new().unwrap().path(), &jpeg));
}

#[test]
fn a_cover_inside_a_sound_file_has_the_same_limit() {
    let _turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    let dir = TempDir::new().unwrap();
    let read = |name: &str, profile: usize| {
        let path = dir.path().join(name);
        let picture = Crafted { size: (2000, 2000), colors: REDUCED, profile, ..PROGRESSIVE };
        write_sound(&path, &picture.file());
        let (cover, most) = most(|| {
            let sound = audio::read(&path, true, &Stop::default()).unwrap();
            assert_eq!(sound.tags.album(), "Vent", "{name}");
            sound.picture.map(|bytes| cover::store(dir.path(), Picture::Bytes(bytes)).unwrap())
        });
        (cover.map(|cover| !cover.color.is_empty()), most)
    };
    for (name, profile) in
        [("a.mp3", 9_000_000), ("a.m4b", 9_000_000), ("a.flac", 9_000_000), ("a.opus", 4_000_000)]
    {
        let (cover, most) = read(name, profile);
        assert_eq!(cover, Some(true), "{name}");
        assert!(most <= MAX_MEMORY, "{name}: {most} bytes");
    }
    // Here a cover is text, which takes four times its size. The other tags are
    // read without it, but the library still reads all of them at once, twice.
    assert_eq!(read("a.opus", 9_000_000).0, None);
}

/// A sound file with an album and a cover.
fn write_sound(path: &Path, picture: &[u8]) {
    let extension = path.extension().unwrap().to_str().unwrap();
    let sound = match extension {
        "mp3" => &include_bytes!("fixtures/plain.mp3")[..],
        "m4b" => include_bytes!("fixtures/chapters.m4b"),
        "flac" => include_bytes!("fixtures/silence.flac"),
        _ => include_bytes!("fixtures/silence.opus"),
    };
    fs::write(path, sound).unwrap();
    let kind = match extension {
        "mp3" => TagType::Id3v2,
        "m4b" => TagType::Mp4Ilst,
        _ => TagType::VorbisComments,
    };
    let mut tag = Tag::new(kind);
    tag.insert_text(lofty::tag::ItemKey::AlbumTitle, "Vent".to_owned());
    let picture = lofty::picture::Picture::unchecked(picture.to_vec());
    let picture = picture.pic_type(PictureType::CoverFront).mime_type(MimeType::Jpeg).build();
    tag.push_picture(picture);
    let mut file = lofty::read_from_path(path).unwrap();
    file.insert_tag(tag);
    file.save_to_path(path, WriteOptions::default()).unwrap();
}
