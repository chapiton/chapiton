//! What a torrent is: where to get it, its identity, and its content for the
//! programs that download.

use std::{fmt, io, path::Path};

use axum::body::Bytes;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    fs::{self, OpenOptions},
    io::AsyncWriteExt,
};

use super::short;
use crate::Result;

const MAX_MAGNET: usize = 16 * 1024;
const MAX_TRACKERS: usize = 50;
/// Lists in lists, in a torrent file.
const MAX_DEPTH: usize = 50;

/// How to get the torrent of a release. It may name an account of a tracker:
/// store it, but never send it to a client.
#[derive(Clone, Serialize, Deserialize)]
pub struct Link {
    /// What the release says. A magnet never tells it by itself.
    pub private: bool,
    pub place: Place,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Magnet(String),
    /// What Prowlarr asks for to fetch the file itself, without its key.
    Prowlarr {
        indexer: i64,
        link: String,
        file: String,
    },
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("Link(hidden)")
    }
}

/// A torrent that can be given to a program.
#[derive(Clone)]
pub struct Torrent {
    /// One or two numbers of 40 hexadecimal digits: the info hash of version 1,
    /// then the start of the one of version 2. A program knows it by either.
    hashes: Vec<String>,
    private: bool,
    pub(super) source: Source,
}

#[derive(Clone)]
pub(super) enum Source {
    Magnet(String),
    File(Bytes),
}

impl fmt::Debug for Torrent {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Torrent({})", self.hash())
    }
}

impl Torrent {
    /// The number that everybody knows it by, in 40 hexadecimal digits.
    pub fn hash(&self) -> &str {
        &self.hashes[0]
    }

    pub(super) fn hashes(&self) -> &[String] {
        &self.hashes
    }

    pub fn has_hash(&self, hash: &str) -> bool {
        self.hashes.iter().any(|one| one == hash)
    }

    /// The release says it, or the torrent itself.
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// Writes the magnet again with the parts that are understood: the program
    /// that receives it cannot see another torrent in it than we do.
    ///
    /// `private` is what is known of the release: nothing in a magnet tells it.
    pub fn from_magnet(text: &str, private: bool) -> Option<Self> {
        if text.len() > MAX_MAGNET {
            return None;
        }
        let url = Url::parse(text).ok().filter(|url| url.scheme() == "magnet")?;
        let (mut first, mut second, mut others) = (None, None, Vec::new());
        for (name, value) in url.query_pairs() {
            match name.split('.').next().unwrap_or_default().to_ascii_lowercase().as_str() {
                "xt" => {
                    let value = value.to_ascii_lowercase();
                    let old = if let Some(hash) = value.strip_prefix("urn:btih:") {
                        first.replace(check_hash(hash)?)
                    } else if let Some(hash) = value.strip_prefix("urn:btmh:1220") {
                        second.replace(hexadecimal(hash, 64)?)
                    } else {
                        None
                    };
                    // Two torrents in one magnet: nobody knows which one is meant.
                    if old.is_some() {
                        return None;
                    }
                }
                "dn" => others.push(("dn", short(&value, 200))),
                "tr" if others.len() < MAX_TRACKERS => {
                    let tracker = Url::parse(&value).ok();
                    let known = |url: &Url| matches!(url.scheme(), "http" | "https" | "udp");
                    others.extend(tracker.filter(known).map(|url| ("tr", url.into())));
                }
                _ => {}
            }
        }
        let topics = [
            first.as_ref().map(|hash| format!("xt=urn:btih:{hash}")),
            second.as_ref().map(|hash| format!("xt=urn:btmh:1220{hash}")),
        ];
        let topics: Vec<_> = topics.into_iter().flatten().collect();
        let mut magnet = Url::parse(&format!("magnet:?{}", topics.join("&"))).ok()?;
        magnet.query_pairs_mut().extend_pairs(others);
        let source = Source::Magnet(magnet.into());
        Some(Self { hashes: hashes(first, second)?, private, source })
    }

    /// Reads a torrent file. `None` if it is something else.
    ///
    /// `private` is what is known of the release. The file may only add to it.
    pub fn from_file(file: Vec<u8>, private: bool) -> Option<Self> {
        let info = find(&file, b"info")??;
        let version_2 = find(info, b"meta version")? == Some(b"i2e");
        let version_1 = !version_2 || find(info, b"pieces")?.is_some();
        // Without a name it is another kind of file that is written the same way.
        find(info, b"name")??;
        let first = version_1.then(|| hex(&sha1(info)));
        let second = version_2.then(|| hex(&Sha256::digest(info)));
        let private = private || find(info, b"private")? == Some(b"i1e");
        Some(Self { hashes: hashes(first, second)?, private, source: Source::File(file.into()) })
    }

    /// All of it, for `write`.
    pub fn content(&self) -> &[u8] {
        match &self.source {
            Source::Magnet(magnet) => magnet.as_bytes(),
            Source::File(file) => file,
        }
    }

    /// The same torrent again. `None` if a part is missing.
    pub fn from_content(content: Vec<u8>, private: bool) -> Option<Self> {
        if content.starts_with(b"magnet:") {
            return Self::from_magnet(str::from_utf8(&content).ok()?, private);
        }
        Self::from_file(content, private)
    }
}

/// Writes a file that only this server can read: a torrent may hold what opens
/// the account of a person on a tracker.
pub async fn write(path: &Path, content: &[u8]) -> Result<()> {
    // Others may read the one before, if somebody changed its permissions.
    match fs::remove_file(path).await {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(path).await?;
    file.write_all(content).await?;
    Ok(file.flush().await?)
}

fn hashes(first: Option<String>, second: Option<String>) -> Option<Vec<String>> {
    let second = second.map(|hash| hash[..40].to_owned());
    let hashes: Vec<_> = [first, second].into_iter().flatten().collect();
    (!hashes.is_empty()).then_some(hashes)
}

/// An info hash as 40 hexadecimal digits. Some sites write it in base 32.
pub(super) fn check_hash(text: &str) -> Option<String> {
    let text = text.trim().to_ascii_lowercase();
    if text.len() != 32 {
        return hexadecimal(&text, 40);
    }
    let (mut bytes, mut bits, mut held) = (Vec::with_capacity(20), 0, 0_u32);
    for letter in text.bytes() {
        let value = match letter {
            b'a'..=b'z' => letter - b'a',
            b'2'..=b'7' => letter - b'2' + 26,
            _ => return None,
        };
        held = (held << 5 | u32::from(value)) & 0xfff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
        }
    }
    Some(hex(&bytes))
}

fn hexadecimal(text: &str, length: usize) -> Option<String> {
    let right = text.len() == length && text.bytes().all(|byte| byte.is_ascii_hexdigit());
    right.then(|| text.to_ascii_lowercase())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The value of a name in a dictionary, as it is written: the info hash is the
/// one of these very bytes. The outer `None` means that the file is not valid.
/// A name that comes twice is refused: two programs could read two torrents.
fn find<'a>(dictionary: &'a [u8], wanted: &[u8]) -> Option<Option<&'a [u8]>> {
    let mut rest = dictionary.strip_prefix(b"d")?;
    let mut found = None;
    while !rest.starts_with(b"e") {
        let (name, after) = string(rest)?;
        let (value, after) = after.split_at(length(after)?);
        if name == wanted && found.replace(value).is_some() {
            return None;
        }
        rest = after;
    }
    Some(found)
}

/// "4:name" is the text "name". Also gives what comes after.
fn string(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = data.iter().take(12).position(|byte| *byte == b':')?;
    let digits = &data[..colon];
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let length: usize = str::from_utf8(digits).ok()?.parse().ok()?;
    data[colon + 1..].split_at_checked(length)
}

/// How many bytes the first value takes, with everything inside it.
fn length(data: &[u8]) -> Option<usize> {
    let (mut rest, mut depth) = (data, 0_usize);
    loop {
        match *rest.first()? {
            b'd' | b'l' => {
                depth += 1;
                rest = &rest[1..];
            }
            b'e' => {
                depth = depth.checked_sub(1)?;
                rest = &rest[1..];
            }
            b'i' => rest = &rest[rest.iter().take(24).position(|byte| *byte == b'e')? + 1..],
            _ => rest = string(rest)?.1,
        }
        if depth == 0 {
            return Some(data.len() - rest.len());
        }
        if depth > MAX_DEPTH {
            return None;
        }
    }
}

/// Torrents are named by SHA-1. It protects nothing here.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0_u32];
    let (blocks, rest) = data.as_chunks::<64>();
    blocks.iter().for_each(|block| sha1_block(&mut state, block));
    let mut end = rest.to_vec();
    end.push(0x80);
    end.resize(if end.len() > 56 { 120 } else { 56 }, 0);
    end.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    end.as_chunks::<64>().0.iter().for_each(|block| sha1_block(&mut state, block));
    let mut hash = [0; 20];
    for (bytes, word) in hash.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *bytes = word.to_be_bytes();
    }
    hash
}

fn sha1_block(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut words = [0_u32; 80];
    for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    for at in 16..80 {
        words[at] =
            (words[at - 3] ^ words[at - 8] ^ words[at - 14] ^ words[at - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (at, word) in words.into_iter().enumerate() {
        let (mix, constant) = match at {
            0..20 => (b & c | !b & d, 0x5a82_7999),
            20..40 => (b ^ c ^ d, 0x6ed9_eba1),
            40..60 => (b & c | b & d | c & d, 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6_u32),
        };
        let next = a.rotate_left(5).wrapping_add(mix).wrapping_add(e);
        let next = next.wrapping_add(constant).wrapping_add(word);
        (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
    }
    for (old, new) in state.iter_mut().zip([a, b, c, d, e]) {
        *old = old.wrapping_add(new);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn sha1_gives_the_known_answers() {
        for (text, hash) in [
            ("", "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
            ("abc", "a9993e364706816aba3e25717850c26c9cd0d89d"),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "84983e441c3bd26ebaae4aa1f95129e5e54670f1",
            ),
        ] {
            assert_eq!(hex(&sha1(text.as_bytes())), hash);
        }
        assert_eq!(hex(&sha1(&[b'a'; 1_000_000])), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    const V1: &[u8] = b"d6:lengthi5e4:name4:book12:piece lengthi16384e6:pieces0:e";

    fn file(info: &[u8]) -> Vec<u8> {
        [b"d8:announce20:https://t.example/ab4:info", info, b"e"].concat()
    }

    #[test]
    fn a_torrent_is_the_same_after_a_time_on_the_disk() {
        let whole = file(V1);
        let magnet = format!("magnet:?xt=urn:btih:{}&tr=https://t.example/a%26b", "a".repeat(40));
        for torrent in
            [Torrent::from_file(whole.clone(), true), Torrent::from_magnet(&magnet, true)]
        {
            let torrent = torrent.unwrap();
            let again = Torrent::from_content(torrent.content().to_vec(), true).unwrap();
            assert_eq!((again.hashes(), again.is_private()), (torrent.hashes(), true));
            assert_eq!(again.content(), torrent.content());
        }
        // The disk was full, or lost its power.
        for length in 0..whole.len() {
            assert!(Torrent::from_content(whole[..length].to_vec(), true).is_none(), "{length}");
        }
        assert!(Torrent::from_content(vec![0; whole.len()], true).is_none());
    }

    #[test]
    fn a_file_is_known_by_the_bytes_of_its_info() {
        let torrent = Torrent::from_file(file(V1), false).unwrap();
        assert_eq!(torrent.hashes(), [hex(&sha1(V1))]);

        let version_2 = b"d9:file treede12:meta versioni2e4:name4:book7:privatei1ee";
        let torrent = Torrent::from_file(file(version_2), false).unwrap();
        assert_eq!(torrent.hashes(), [&hex(&Sha256::digest(version_2))[..40]]);

        let both = b"d12:meta versioni2e4:name4:book6:pieces0:e";
        let torrent = Torrent::from_file(file(both), false).unwrap();
        let version_2 = hex(&Sha256::digest(both));
        assert_eq!(torrent.hashes(), [hex(&sha1(both)), version_2[..40].to_owned()]);
    }

    /// The word of one of them is enough.
    #[test]
    fn a_torrent_is_private_if_anybody_says_so() {
        let private = [&V1[..V1.len() - 1], b"7:privatei1ee"].concat();
        for (info, release, expected) in [
            (V1, false, false),
            (V1, true, true),
            (&private[..], false, true),
            (&private[..], true, true),
        ] {
            let torrent = Torrent::from_file(file(info), release).unwrap();
            assert_eq!(torrent.is_private(), expected);
        }
        let magnet = format!("magnet:?xt=urn:btih:{HASH}");
        for private in [false, true] {
            assert_eq!(Torrent::from_magnet(&magnet, private).unwrap().is_private(), private);
        }
    }

    #[test]
    fn a_file_that_is_not_a_torrent_is_refused() {
        let nested = [&b"d4:info"[..], &b"l".repeat(100_000), &b"e".repeat(100_001)].concat();
        let twice = [&b"d4:info"[..], V1, b"4:info", V1, b"e"].concat();
        for bad in [
            b"".to_vec(),
            b"<!DOCTYPE html><title>Sign in</title>".to_vec(),
            b"de".to_vec(),
            b"d4:infoe".to_vec(),
            b"d4:infoi1ee".to_vec(),
            b"d4:infodee".to_vec(),
            b"d4:info99999999999:x".to_vec(),
            b"d4:info18446744073709551615:x".to_vec(),
            b"d4:info-1:x".to_vec(),
            b"e".to_vec(),
            b"d3:abc".to_vec(),
            file(V1)[..60].to_vec(),
            nested,
            twice,
        ] {
            let start = String::from_utf8_lossy(&bad[..bad.len().min(40)]).into_owned();
            assert!(Torrent::from_file(bad, false).is_none(), "{start}");
        }
    }

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn a_magnet_names_one_torrent_only() {
        let magnet = |text: &str| Torrent::from_magnet(text, false);
        let base_32 = "AERUKZ4JVPG66AJDIVTYTK6N54ASGRLH";
        for text in [
            format!("magnet:?xt=urn:btih:{HASH}"),
            format!("MAGNET:?dn=x&XT=urn:btih:{}", HASH.to_uppercase()),
            format!("magnet:?xt.1=urn%3Abtih%3A{base_32}"),
        ] {
            assert_eq!(magnet(&text).unwrap().hashes(), [HASH], "{text}");
        }
        let version_2 = "ab".repeat(32);
        let both = format!("magnet:?xt=urn:btih:{HASH}&xt=urn:btmh:1220{version_2}");
        assert_eq!(magnet(&both).unwrap().hashes(), [HASH, &version_2[..40]]);

        for bad in [
            format!("magnet:?xt=urn:btih:{HASH}&xt.2=urn:btih:{}", HASH.replace('0', "f")),
            format!("magnet:?xt=urn:btih:{}", &HASH[1..]),
            format!("magnet:?xt=urn:btih:{}g", &HASH[1..]),
            format!("https://t.example/?xt=urn:btih:{HASH}"),
            "magnet:?dn=nothing".to_owned(),
            format!("magnet:?xt=urn:btih:{HASH}&dn={}", "a".repeat(MAX_MAGNET)),
        ] {
            assert!(magnet(&bad).is_none(), "{bad:.100}");
        }
    }

    /// One line is one torrent for qBittorrent.
    #[test]
    fn a_magnet_cannot_carry_a_second_address() {
        let text = format!(
            "magnet:?xt=urn:btih:{HASH}&dn=a%0Ahttp://evil.example/b\nmagnet:?xt=c\
             &tr=udp%3A%2F%2Ft.example%3A80&tr=file%3A%2F%2F%2Fetc%2Fpasswd&x.pe=192.0.2.1%3A80"
        );
        let Source::Magnet(sent) = Torrent::from_magnet(&text, false).unwrap().source else {
            panic!("not a magnet")
        };
        assert!(sent.starts_with(&format!("magnet:?xt=urn:btih:{HASH}&dn=")), "{sent}");
        assert!(sent.ends_with("&tr=udp%3A%2F%2Ft.example%3A80"), "{sent}");
        assert!(!sent.contains(['\n', ' ']) && !sent.contains("file"), "{sent}");
    }

    #[test]
    fn what_may_name_an_account_is_not_printed() {
        let place = Place::Prowlarr { indexer: 1, link: "passkey".into(), file: "passkey".into() };
        let magnet = Place::Magnet("magnet:?tr=passkey".into());
        let links = [place, magnet].map(|place| Link { private: true, place });
        let torrent = Torrent::from_file(file(V1), false).unwrap();
        let printed = format!("{links:?} {torrent:?}");
        assert!(!printed.contains("passkey") && !printed.contains("t.example"), "{printed}");
    }
}
