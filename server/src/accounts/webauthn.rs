//! What a browser and an authenticator say, checked as the chapters 7.1 and 7.2
//! of <https://www.w3.org/TR/webauthn-3/> ask. Nothing here reads the database.
//!
//! The counter of signatures is not looked at: the keys that several devices
//! share always say 0.

use std::{
    collections::BTreeMap,
    fmt,
    marker::PhantomData,
    sync::{Mutex, OnceLock, PoisonError},
    time::{Duration, Instant},
};

use aws_lc_rs::{
    encoding::{AsDer, PublicKeyX509Der},
    hmac, rsa,
    signature::{
        ECDSA_P256_SHA256_ASN1, ED25519, ParsedPublicKey, RSA_PKCS1_2048_8192_SHA256,
        RsaParameters, VerificationAlgorithm,
    },
};
use axum::http::{HeaderMap, header};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use sha2::{Digest, Sha256};

use super::{ed25519, random};
use crate::{Error, Result};

pub const CHALLENGE: Duration = Duration::from_secs(5 * 60);
/// Used in the same five minutes, each with a right key or a right code. This is
/// about 200 KiB.
const MAX_USED: usize = 4096;
/// Of them, by one account: more than anybody needs, and far from all the places,
/// so that one person cannot keep the others out.
const MAX_USED_BY_ONE: usize = 32;

/// The longest that the specification allows.
const MAX_ID: usize = 1023;
const MAX_CLIENT_DATA: usize = 4096;
/// It holds the identifier and the key, and maybe what the browser asked for.
const MAX_AUTHENTICATOR_DATA: usize = 4096;
/// Of an RSA key of 8192 bits, the longest that is accepted.
const MAX_KEY: usize = 1100;
const MAX_SIGNATURE: usize = 1024;

const RSA_BITS: std::ops::RangeInclusive<u32> = 2048..=8192;
const EDDSA: i64 = -8;
const RSA: i64 = -257;

// The flags of an authenticator.
const PRESENT: u8 = 1;
const VERIFIED: u8 = 1 << 2;
const MAY_BE_COPIED: u8 = 1 << 3;
const IS_COPIED: u8 = 1 << 4;
const HAS_KEY: u8 = 1 << 6;

pub type Nonce = [u8; 16];

pub fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Refuses a second way to write the same bytes.
fn decode(text: &str, max: usize) -> Option<Vec<u8>> {
    // Four letters are three bytes, so the limit is rounded up to a group of three.
    // What is too long is not even read.
    if text.len() > max.div_ceil(3) * 4 {
        return None;
    }
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// The texts that a browser has to have signed. Each is good for one use.
///
/// Anyone can ask for one, so none is kept: it holds its end and who asked, under
/// a secret of this start. Only those that were used are remembered, until their
/// end, and using one takes a right key or a right code. So nobody can fill the
/// memory, or have the one of somebody else forgotten.
pub struct Challenges {
    secret: OnceLock<hmac::Key>,
    start: Instant,
    /// With the account that used each.
    used: Mutex<BTreeMap<(u64, Nonce), i64>>,
}

impl Default for Challenges {
    fn default() -> Self {
        Self { secret: OnceLock::new(), start: Instant::now(), used: Mutex::default() }
    }
}

/// One of ours, sent back by who asked for it. It still has to be used up.
pub struct Challenge {
    pub nonce: Nonce,
    end: u64,
}

impl Challenges {
    fn secret(&self) -> Result<&hmac::Key> {
        if let Some(secret) = self.secret.get() {
            return Ok(secret);
        }
        let new = hmac::Key::new(hmac::HMAC_SHA256, &random::<32>()?);
        Ok(self.secret.get_or_init(|| new))
    }

    /// Not the time of the day: somebody may set the clock back.
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// For this session only, or for anyone without an account. Also returns the
    /// random part, which is in the challenge for all to read.
    pub fn give(&self, session: Option<i64>) -> Result<(String, Nonce)> {
        let nonce: Nonce = random()?;
        let end = self.now() + CHALLENGE.as_millis() as u64;
        let mut bytes =
            [&nonce[..], &end.to_be_bytes(), &session.unwrap_or(0).to_be_bytes()].concat();
        let tag = hmac::sign(self.secret()?, &bytes);
        bytes.extend(tag.as_ref());
        Ok((encode(&bytes), nonce))
    }

    fn read(&self, text: &str, session: Option<i64>) -> Option<Challenge> {
        let bytes = decode(text, 64)?;
        let (said, tag) = bytes.split_at_checked(32)?;
        hmac::verify(self.secret().ok()?, said, tag).ok()?;
        let (nonce, rest) = said.split_first_chunk()?;
        let (end, asker) = rest.split_first_chunk()?;
        // The numbers of the sessions start at 1.
        (asker == session.unwrap_or(0).to_be_bytes())
            .then(|| Challenge { nonce: *nonce, end: u64::from_be_bytes(*end) })
    }

    /// False if it ended, or if another request was faster. Call it last in the
    /// transaction that relies on it: after a refusal for another reason, such as
    /// a name that is taken, the same challenge still works.
    pub fn use_up(&self, challenge: &Challenge, account: i64) -> Result<bool> {
        let now = self.now();
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        while used.first_key_value().is_some_and(|((end, _), _)| *end <= now) {
            used.pop_first();
        }
        let place = (challenge.end, challenge.nonce);
        if challenge.end <= now || used.contains_key(&place) {
            return Ok(false);
        }
        let by_one = used.values().filter(|other| **other == account).count();
        if by_one >= MAX_USED_BY_ONE || used.len() >= MAX_USED {
            return Err(Error::TooManyTries);
        }
        used.insert(place, account);
        Ok(true)
    }
}

/// What is written with its names, `{"type": …}`. The library also reads a list of
/// the values in the order of the code, that no browser writes and that another
/// program may read as something else.
pub struct Object<T>(pub T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> std::result::Result<Self, D::Error> {
        from.deserialize_map(Names(PhantomData))
    }
}

struct Names<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for Names<T> {
    type Value = Object<T>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<Self::Value, A::Error> {
        T::deserialize(MapAccessDeserializer::new(map)).map(Object)
    }
}

#[derive(Deserialize)]
struct ClientData {
    #[serde(rename = "type")]
    kind: String,
    challenge: String,
    origin: String,
    #[serde(rename = "crossOrigin", default)]
    cross_origin: bool,
    #[serde(rename = "topOrigin")]
    top_origin: Option<String>,
}

impl ClientData {
    /// Of a page of ours that is not inside the page of somebody else. `kind`
    /// tells a signature from a new key: neither can be used as the other.
    fn read(bytes: &[u8], kind: &str) -> Option<Self> {
        let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let Object(data): Object<Self> = serde_json::from_slice(text).ok()?;
        (data.kind == kind && !data.cross_origin && data.top_origin.is_none()).then_some(data)
    }
}

/// The name that the keys of this address are for. Browsers only make them for a
/// name, over https or on the machine itself. The address is as a browser writes it.
fn relying_party(origin: &str) -> Option<String> {
    let url = Url::parse(origin).ok()?;
    // Nothing for an address in numbers.
    let name = url.domain()?;
    let safe = url.scheme() == "https" || (url.scheme() == "http" && name == "localhost");
    (safe && url.origin().ascii_serialization() == origin).then(|| name.to_owned())
}

/// Made for this address, by a person who was there and whom the authenticator
/// recognised: the key stands for a password too.
fn is_verified(authenticator_data: &[u8], origin: &str) -> bool {
    let Some(name) = relying_party(origin) else { return false };
    let Some((party, rest)) = authenticator_data.split_at_checked(32) else { return false };
    // The flags, then the counter.
    let Some(flags) = rest.first().filter(|_| rest.len() >= 5) else { return false };
    let has = |flag| flags & flag != 0;
    party == Sha256::digest(name).as_slice()
        && has(PRESENT)
        && has(VERIFIED)
        && (has(MAY_BE_COPIED) || !has(IS_COPIED))
}

/// The identifier of a key that was just made: after 16 bytes for the model of
/// the authenticator, its length and itself.
fn new_id(authenticator_data: &[u8]) -> Option<&[u8]> {
    let has_key = authenticator_data.get(32)? & HAS_KEY != 0;
    let (length, rest) = authenticator_data.get(53..)?.split_first_chunk()?;
    rest.get(..usize::from(u16::from_be_bytes(*length))).filter(|_| has_key)
}

fn parse_key(algorithm: i64, key: &[u8]) -> Option<ParsedPublicKey> {
    let algorithm: &'static dyn VerificationAlgorithm = match algorithm {
        EDDSA => &ED25519,
        -7 => &ECDSA_P256_SHA256_ASN1,
        RSA => &RSA_PKCS1_2048_8192_SHA256,
        _ => return None,
    };
    ParsedPublicKey::new(algorithm, key).ok()
}

/// Whether a signature of this key can be right one day. The library also takes
/// other forms of a key, and only looks at the size of an RSA one when it checks
/// a signature, which would be too late.
fn is_good_key(algorithm: i64, key: &[u8]) -> bool {
    let is_whole = |der: PublicKeyX509Der| der.as_ref() == key;
    let Some(parsed) = parse_key(algorithm, key) else { return false };
    // The library looks for the point of the other curve by itself.
    if algorithm == EDDSA && !key.last_chunk().is_some_and(|key| ed25519::is_good(*key)) {
        return false;
    }
    if algorithm != RSA {
        return parsed.as_der().is_ok_and(is_whole);
    }
    // Written again it is a key for any use of RSA. One that is only for the
    // other kind of signature, PSS, is not the same then.
    let Ok(parsed) = rsa::PublicKey::from_der(key) else { return false };
    parsed.as_der().is_ok_and(is_whole)
        && RsaParameters::public_modulus_len(parsed.as_ref())
            .is_ok_and(|bits| RSA_BITS.contains(&bits))
}

/// What the page sends after `navigator.credentials.create()`.
#[derive(Deserialize)]
pub struct NewPasskey {
    credential_id: String,
    client_data: String,
    authenticator_data: String,
    public_key: String,
    algorithm: i64,
    #[serde(default)]
    name: String,
}

/// A key that an account may have.
pub struct Registered {
    pub credential_id: Vec<u8>,
    pub public_key: Vec<u8>,
    pub algorithm: i64,
    pub origin: String,
    pub name: String,
    pub challenge: Challenge,
}

impl NewPasskey {
    /// Nothing proves which authenticator made this key, or that there is one: we
    /// ask for no attestation, so the key is what the client says. That is enough,
    /// because the request itself is allowed by something else: a session with a
    /// recent proof, the code of the log or an invitation. Whoever has one of them
    /// can only add a key of their own.
    pub fn check(
        self,
        challenges: &Challenges,
        headers: &HeaderMap,
        session: Option<i64>,
    ) -> Result<Registered> {
        let origin = headers.get(header::ORIGIN).and_then(|origin| origin.to_str().ok());
        let origin = origin.filter(|origin| relying_party(origin).is_some()).ok_or(
            Error::BadRequest("a passkey needs an address in https with a name, not in numbers"),
        )?;
        self.read(challenges, origin, session)
            .ok_or(Error::BadRequest("this passkey cannot be added: make it again"))
    }

    fn read(
        self,
        challenges: &Challenges,
        origin: &str,
        session: Option<i64>,
    ) -> Option<Registered> {
        let credential_id = decode(&self.credential_id, MAX_ID)?;
        let client_data = decode(&self.client_data, MAX_CLIENT_DATA)?;
        let authenticator_data = decode(&self.authenticator_data, MAX_AUTHENTICATOR_DATA)?;
        let public_key = decode(&self.public_key, MAX_KEY)?;
        let client = ClientData::read(&client_data, "webauthn.create")?;
        let challenge = challenges.read(&client.challenge, session)?;
        let right = client.origin == origin
            && is_verified(&authenticator_data, origin)
            && !credential_id.is_empty()
            && new_id(&authenticator_data) == Some(&credential_id)
            && is_good_key(self.algorithm, &public_key);
        right.then(|| Registered {
            credential_id,
            public_key,
            algorithm: self.algorithm,
            origin: client.origin,
            name: short_name(&self.name),
            challenge,
        })
    }
}

/// As the name of a device: what is too long is cut.
pub fn short_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(64).collect()
}

/// What the page sends after `navigator.credentials.get()`.
#[derive(Deserialize)]
pub struct Assertion {
    credential_id: String,
    client_data: String,
    authenticator_data: String,
    signature: String,
}

/// An assertion that answers one of our challenges. Whose it is, and whether it
/// is true, only the key says.
pub struct Signed {
    pub credential_id: Vec<u8>,
    pub challenge: Challenge,
    origin: String,
    authenticator_data: Vec<u8>,
    client_data: Vec<u8>,
    signature: Vec<u8>,
}

impl Assertion {
    pub fn read(self, challenges: &Challenges, session: Option<i64>) -> Option<Signed> {
        let client_data = decode(&self.client_data, MAX_CLIENT_DATA)?;
        let client = ClientData::read(&client_data, "webauthn.get")?;
        Some(Signed {
            credential_id: decode(&self.credential_id, MAX_ID)?,
            challenge: challenges.read(&client.challenge, session)?,
            origin: client.origin,
            authenticator_data: decode(&self.authenticator_data, MAX_AUTHENTICATOR_DATA)?,
            client_data,
            signature: decode(&self.signature, MAX_SIGNATURE)?,
        })
    }
}

impl Signed {
    /// `origin` is where this key was made. The whole of it counts: another
    /// program on another port has the same relying party, and may ask for the
    /// signatures of our keys.
    pub fn is_by(&self, algorithm: i64, public_key: &[u8], origin: &str) -> bool {
        let hash = Sha256::digest(&self.client_data);
        let message = [&self.authenticator_data[..], &hash].concat();
        self.origin == origin
            && is_verified(&self.authenticator_data, origin)
            && parse_key(algorithm, public_key)
                .is_some_and(|key| key.verify_sig(&message, &self.signature).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests of the API cannot wait for five minutes.
    #[test]
    fn a_challenge_ends_and_its_place_is_free_again() -> Result<()> {
        let mut challenges = Challenges::default();
        let given = challenges.give(None)?.0;
        let twice = |challenges: &Challenges| {
            let read = || challenges.read(&given, None).ok_or(Error::Passkey);
            Ok::<_, Error>((challenges.use_up(&read()?, 1)?, challenges.use_up(&read()?, 1)?))
        };
        assert_eq!(twice(&challenges)?, (true, false));
        challenges.start -= CHALLENGE - Duration::from_secs(10);
        assert_eq!(twice(&challenges)?, (false, false), "just before its end");
        let late = challenges.give(None)?.0;
        challenges.start -= Duration::from_secs(11);
        assert_eq!(twice(&challenges)?, (false, false), "after its end");
        assert_eq!(challenges.used.lock().unwrap_or_else(PoisonError::into_inner).len(), 0);
        assert!(challenges.use_up(&challenges.read(&late, None).ok_or(Error::Passkey)?, 1)?);

        // Those that nobody used in time.
        let given = challenges.give(None)?.0;
        challenges.start -= CHALLENGE;
        let read = challenges.read(&given, None).ok_or(Error::Passkey)?;
        assert!(!challenges.use_up(&read, 1)?);
        Ok(())
    }

    #[test]
    fn a_challenge_of_another_start_or_that_was_changed_is_not_ours() -> Result<()> {
        let (challenges, other) = (Challenges::default(), Challenges::default());
        let given = challenges.give(Some(7))?.0;
        assert!(challenges.read(&given, Some(7)).is_some());
        for session in [None, Some(8), Some(0)] {
            assert!(challenges.read(&given, session).is_none(), "{session:?}");
        }
        assert!(other.read(&given, Some(7)).is_none());
        let bytes = URL_SAFE_NO_PAD.decode(&given).unwrap_or_default();
        for place in 0..bytes.len() {
            let mut changed = bytes.clone();
            changed[place] ^= 1;
            assert!(challenges.read(&encode(&changed), Some(7)).is_none(), "{place}");
        }
        for length in 0..bytes.len() {
            assert!(challenges.read(&encode(&bytes[..length]), Some(7)).is_none(), "{length}");
        }
        assert!(challenges.read(&format!("{given}="), Some(7)).is_none());
        Ok(())
    }

    /// Whoever has an account cannot fill the memory, and cannot keep the others
    /// out. All of them together cannot fill it either.
    #[test]
    fn the_used_challenges_have_a_limit() -> Result<()> {
        let mut challenges = Challenges::default();
        let use_one = |challenges: &Challenges, account: i64| {
            let given = challenges.give(None)?.0;
            challenges.use_up(&challenges.read(&given, None).ok_or(Error::Passkey)?, account)
        };
        let accounts = (MAX_USED / MAX_USED_BY_ONE) as i64;
        for account in 0..accounts {
            for _ in 0..MAX_USED_BY_ONE {
                assert!(use_one(&challenges, account)?);
            }
            assert!(matches!(use_one(&challenges, account), Err(Error::TooManyTries)));
        }
        assert!(matches!(use_one(&challenges, accounts), Err(Error::TooManyTries)));
        challenges.start -= CHALLENGE;
        assert!(use_one(&challenges, 0)? && use_one(&challenges, accounts)?);
        Ok(())
    }

    #[test]
    fn passkeys_need_a_name_and_https() {
        for (origin, name) in [
            ("https://books.example.org", Some("books.example.org")),
            ("https://books.example.org:8443", Some("books.example.org")),
            ("https://xn--bcher-kva.example", Some("xn--bcher-kva.example")),
            ("https://nas", Some("nas")),
            ("http://localhost:7733", Some("localhost")),
            ("https://localhost", Some("localhost")),
            ("http://books.example.org", None),
            ("http://localhost.example.org", None),
            ("https://192.0.2.7", None),
            ("https://3221225991", None),
            ("https://[::1]:7733", None),
            ("http://127.0.0.1:7733", None),
            // As no browser writes it: two texts would be the same place.
            ("https://books.example.org/", None),
            ("https://books.example.org:443", None),
            ("https://Books.example.org", None),
            ("https://books.example.org/page", None),
            ("https://somebody@books.example.org", None),
            ("https://bücher.example", None),
            ("ftp://books.example.org", None),
            ("tauri://localhost", None),
            ("null", None),
            ("", None),
        ] {
            assert_eq!(relying_party(origin).as_deref(), name, "{origin}");
        }
    }
}
