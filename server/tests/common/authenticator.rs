//! A small authenticator with its browser: it says and signs what the real ones
//! do. Every part can be changed, to say what they never would.
#![allow(dead_code, clippy::unwrap_used)]

use aws_lc_rs::{
    encoding::AsDer,
    rand::SystemRandom,
    rsa,
    signature::{
        ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair, RSA_PKCS1_SHA256,
    },
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const ORIGIN: &str = "https://books.example.org";
/// The names of the algorithms.
pub const ED25519: i64 = -8;
pub const P256: i64 = -7;
pub const RSA: i64 = -257;

/// Present and verified: what a person who shows their face or their finger gives.
pub const PERSON: u8 = 0b101;
pub const MAY_BE_COPIED: u8 = 1 << 3;
pub const IS_COPIED: u8 = 1 << 4;
const HAS_KEY: u8 = 1 << 6;

pub fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn decode(text: &Value) -> Vec<u8> {
    URL_SAFE_NO_PAD.decode(text.as_str().unwrap()).unwrap()
}

type Sign = Box<dyn Fn(&[u8]) -> Vec<u8> + Send + Sync>;

pub struct Key {
    pub id: Vec<u8>,
    pub algorithm: i64,
    pub public: Vec<u8>,
    sign: Sign,
}

/// What is told, before it is signed.
pub struct Said {
    /// As the browser writes it in JSON.
    pub client: Value,
    pub party: String,
    pub flags: u8,
}

impl Said {
    fn new(kind: &str, challenge: &Value, origin: &str) -> Self {
        let client = json!({
            "type": kind, "challenge": challenge, "origin": origin, "crossOrigin": false,
        });
        let party = origin.split("://").nth(1).unwrap().split(':').next().unwrap().to_owned();
        Self { client, party, flags: PERSON }
    }

    pub fn create(challenge: &Value, origin: &str) -> Self {
        Self::new("webauthn.create", challenge, origin)
    }

    pub fn get(challenge: &Value, origin: &str) -> Self {
        Self::new("webauthn.get", challenge, origin)
    }

    /// The hash of the relying party, the flags and the counter, which stays at 0.
    fn data(&self, flags: u8) -> Vec<u8> {
        [&Sha256::digest(&self.party)[..], &[self.flags | flags], &[0; 4]].concat()
    }
}

impl Key {
    pub fn new(algorithm: i64) -> Self {
        let mut id = vec![0; 32];
        getrandom::fill(&mut id).unwrap();
        let (public, sign): (Vec<u8>, Sign) = match algorithm {
            ED25519 => {
                let key = Ed25519KeyPair::generate().unwrap();
                let public = key.public_key().as_der().unwrap().as_ref().to_vec();
                (public, Box::new(move |message| key.sign(message).as_ref().to_vec()))
            }
            P256 => {
                let key = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING).unwrap();
                let public = key.public_key().as_der().unwrap().as_ref().to_vec();
                let sign = move |message: &[u8]| key.sign(&SystemRandom::new(), message);
                (public, Box::new(move |message| sign(message).unwrap().as_ref().to_vec()))
            }
            _ => {
                let key = rsa::KeyPair::generate(rsa::KeySize::Rsa2048).unwrap();
                let public = key.public_key().as_der().unwrap().as_ref().to_vec();
                let sign = move |message: &[u8]| {
                    let mut signature = vec![0; key.public_modulus_len()];
                    let random = SystemRandom::new();
                    key.sign(&RSA_PKCS1_SHA256, &random, message, &mut signature).unwrap();
                    signature
                };
                (public, Box::new(sign))
            }
        };
        Self { id, algorithm, public, sign }
    }

    /// `NewPasskey`, for a page at `ORIGIN`.
    pub fn create(&self, challenge: &Value) -> Value {
        self.create_as(&Said::create(challenge, ORIGIN))
    }

    pub fn create_as(&self, said: &Said) -> Value {
        let length = u16::try_from(self.id.len()).unwrap().to_be_bytes();
        // The model of the authenticator, then the key, that nothing reads here: a
        // map of five entries, as COSE writes it.
        let data =
            [&said.data(HAS_KEY)[..], &[0; 16], &length, &self.id, &[0xa5, 1, 2, 3, 38]].concat();
        json!({
            "credential_id": encode(&self.id),
            "client_data": encode(said.client.to_string().as_bytes()),
            "authenticator_data": encode(&data),
            "public_key": encode(&self.public),
            "algorithm": self.algorithm,
            "name": "iPhone",
        })
    }

    /// `Assertion`, for a page at `ORIGIN`.
    pub fn get(&self, challenge: &Value) -> Value {
        self.get_as(&Said::get(challenge, ORIGIN))
    }

    pub fn get_as(&self, said: &Said) -> Value {
        self.sign(said.client.to_string().as_bytes(), &said.data(0))
    }

    /// Any bytes, with a signature that is right for them.
    pub fn sign(&self, client: &[u8], data: &[u8]) -> Value {
        let signature = (self.sign)(&[data, &Sha256::digest(client)].concat());
        json!({
            "credential_id": encode(&self.id),
            "client_data": encode(client),
            "authenticator_data": encode(data),
            "signature": encode(&signature),
        })
    }
}
