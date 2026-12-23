#![allow(clippy::unwrap_used)]

#[path = "common/authenticator.rs"]
mod authenticator;
mod common;

use std::time::{Duration, Instant};

use authenticator::{
    ED25519, IS_COPIED, Key, MAY_BE_COPIED, ORIGIN, P256, PERSON, RSA, Said, decode, encode,
};
use axum::http::{Method, StatusCode};
use chapiton::{
    accounts::{self, passkeys},
    db::{self, Db},
};
use common::{ADMIN, Answer, LISTENER, Server};
use futures_util::future::join_all;
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PASSWORD: &str = "correct horse";
const SESSION: &str = "/api/v1/session";
const PASSKEYS: &str = "/api/v1/me/passkeys";
const PROOF: &str = "/api/v1/me/proof";
const HOUR: i64 = 60 * 60 * 1000;

/// From a page at `ORIGIN`.
async fn call(server: &Server, token: &str, method: Method, uri: &str, body: Value) -> Answer {
    call_from(server, ORIGIN, token, method, uri, body).await
}

async fn call_from(
    server: &Server,
    origin: &str,
    token: &str,
    method: Method,
    uri: &str,
    body: Value,
) -> Answer {
    let bearer = format!("Bearer {token}");
    let headers = [("origin", origin), ("authorization", bearer.as_str())];
    server.send(method, uri, &headers, Some(body)).await
}

/// One that anyone gets.
async fn challenge(server: &Server) -> Value {
    let uri = "/api/v1/passkeys/challenge";
    let answer = call(server, "", Method::POST, uri, json!({})).await;
    assert_eq!(answer.status, StatusCode::OK);
    answer.json()["challenge"].clone()
}

/// One for the device that has this token.
async fn own_challenge(server: &Server, token: &str) -> Value {
    let uri = "/api/v1/me/passkeys/challenge";
    let answer = call(server, token, Method::POST, uri, json!({})).await;
    assert_eq!(answer.status, StatusCode::OK);
    answer.json()["challenge"].clone()
}

async fn add(server: &Server, token: &str, passkey: Value) -> Answer {
    call(server, token, Method::POST, PASSKEYS, passkey).await
}

/// A new key of whoever has this token.
async fn new_key(server: &Server, token: &str, algorithm: i64) -> Key {
    let key = Key::new(algorithm);
    let answer = add(server, token, key.create(&own_challenge(server, token).await)).await;
    assert_eq!(answer.status, StatusCode::CREATED, "{:?}", answer.json());
    key
}

async fn sign_in(server: &Server, assertion: Value) -> Answer {
    let form = json!({ "passkey": assertion, "device": "Phone", "app": true });
    call(server, "", Method::POST, SESSION, form).await
}

async fn sign_in_with(server: &Server, key: &Key) -> Answer {
    sign_in(server, key.get(&challenge(server).await)).await
}

async fn change(server: &Server, sql: &'static str) {
    server.app.db.write(move |t| Ok(t.execute_batch(sql)?)).await.unwrap();
}

async fn count(server: &Server, sql: &'static str) -> i64 {
    server.app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap()
}

fn assert_refused(answer: &Answer, what: &str) {
    assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{what}: {:?}", answer.json());
    let expected = json!({ "error": "this passkey is refused", "reason": "passkey" });
    assert_eq!(answer.json(), expected, "{what}: the answer never says what is wrong");
}

fn now() -> i64 {
    chapiton::app::now_ms()
}

#[tokio::test]
async fn a_passkey_opens_its_account_and_no_other() {
    let server = Server::start().await;
    for (token, id) in [(&server.admin, ADMIN), (&server.listener, LISTENER)] {
        for algorithm in [ED25519, P256, RSA] {
            let key = new_key(&server, token, algorithm).await;
            let answer = sign_in_with(&server, &key).await;
            assert_eq!(answer.status, StatusCode::OK, "{algorithm}: {:?}", answer.json());
            let answer = answer.json();
            assert_eq!(
                (&answer["user"]["id"], &answer["user"]["has_password"]),
                (&json!(id), &json!(false))
            );
            let new = answer["token"].as_str().unwrap();
            let me = call(&server, new, Method::GET, "/api/v1/me", json!({})).await;
            assert_eq!(me.json(), answer["user"]);
        }
    }
    let (_, users) = server.call(&server.admin, Method::GET, "/api/v1/users", None).await;
    for user in users.as_array().unwrap() {
        assert_eq!((&user["has_password"], &user["passkeys"]), (&json!(false), &json!(3)));
    }

    // The page gets a cookie only, as with a password.
    let key = new_key(&server, &server.listener, P256).await;
    let form = json!({ "passkey": key.get(&challenge(&server).await) });
    let answer = call(&server, "", Method::POST, SESSION, form).await;
    assert_eq!(answer.json()["token"], Value::Null);
    assert_eq!(
        call(&server, answer.cookie(), Method::GET, "/api/v1/me", json!({})).await.status,
        200
    );
}

#[tokio::test]
async fn the_list_says_what_each_passkey_is() {
    let server = Server::start().await;
    let uri = "/api/v1/me/passkeys/challenge";
    let first = call(&server, &server.listener, Method::POST, uri, json!({})).await.json();
    let left = first["expires_at"].as_i64().unwrap() - now();
    assert!((4 * 60 * 1000..=5 * 60 * 1000).contains(&left), "{left}");
    assert_eq!(first["exclude"], json!([]));
    let key = Key::new(P256);
    // With the name of a device that says too much.
    let mut passkey = key.create(&first["challenge"]);
    passkey["name"] = json!(format!(" \u{1b}[2J{} ", "é".repeat(100)));
    let added = add(&server, &server.listener, passkey).await;
    assert_eq!(added.status, StatusCode::CREATED);
    let mut line = added.json();
    let created_at = line["created_at"].as_i64().unwrap();
    assert!((now() - created_at).abs() < HOUR);
    let id = line["id"].as_i64().unwrap();
    let name = format!("[2J{}", "é".repeat(61));
    let expected = json!({
        "id": id, "name": name, "origin": ORIGIN, "created_at": created_at, "last_used_at": null,
    });
    assert_eq!(line, expected);

    let own = format!("{PASSKEYS}/{id}");
    let rename = json!({ "name": "Téléphone" });
    let renamed = call(&server, &server.listener, Method::PATCH, &own, rename.clone()).await;
    line["name"] = json!("Téléphone");
    assert_eq!((renamed.status, renamed.json()), (StatusCode::OK, line.clone()));
    assert_eq!(sign_in_with(&server, &key).await.status, StatusCode::OK);
    let (_, list) = server.get(PASSKEYS).await;
    let used = list[0]["last_used_at"].as_i64().unwrap();
    assert!(used >= created_at);
    line["last_used_at"] = json!(used);
    assert_eq!(list, json!([line]));

    // The next key has the same handle, and the authenticator that has the first one is told.
    let second = call(&server, &server.listener, Method::POST, uri, json!({})).await.json();
    assert_eq!(second["exclude"], json!([encode(&key.id)]));
    let third = call(&server, &server.listener, Method::POST, uri, json!({})).await.json();
    assert_eq!(second["handle"], third["handle"]);
    assert_eq!(second["handle"], first["handle"]);
    assert_ne!(second["challenge"], third["challenge"]);

    // It is nobody else's business, not even the administrator's.
    let (_, list) = server.call(&server.admin, Method::GET, PASSKEYS, None).await;
    assert_eq!(list, json!([]));
    for (method, body) in [(Method::PATCH, rename), (Method::DELETE, json!({}))] {
        let answer = call(&server, &server.admin, method, &own, body).await;
        assert_eq!(answer.status, StatusCode::NOT_FOUND);
    }
    assert_eq!(sign_in_with(&server, &key).await.status, StatusCode::OK);
}

/// One thing is wrong at a time. In the end the same challenge still works: so all the rest was
/// right, and somebody whose browser failed can go on.
#[tokio::test]
async fn a_new_passkey_is_refused_for_each_thing_that_is_wrong() {
    let server = Server::start().await;
    let token = &server.listener;
    let given = own_challenge(&server, token).await;
    let key = Key::new(P256);
    let said = || Said::create(&given, ORIGIN);
    let mut wrong: Vec<(&str, &str, Value)> = Vec::new();
    let mut with = |what, change: &dyn Fn(&mut Said)| {
        let mut said = said();
        change(&mut said);
        wrong.push((what, ORIGIN, key.create_as(&said)));
    };
    with("a signature", &|said| said.client["type"] = json!("webauthn.get"));
    with("no type", &|said| said.client["type"] = Value::Null);
    with("another challenge", &|said| said.client["challenge"] = json!(encode(&[7; 64])));
    with("no challenge", &|said| said.client["challenge"] = json!(""));
    with("another origin", &|said| said.client["origin"] = json!("https://evil.example"));
    with("inside another page", &|said| said.client["crossOrigin"] = json!(true));
    with("below another page", &|said| said.client["topOrigin"] = json!("https://evil.example"));
    with("another party", &|said| said.party = "evil.example".to_owned());
    with("the parent party", &|said| said.party = "example.org".to_owned());
    with("nobody there", &|said| said.flags = PERSON & !1);
    with("nobody recognised", &|said| said.flags = PERSON & !4);
    with("a copy of what has none", &|said| said.flags = PERSON | IS_COPIED);
    for origin in ["http://books.example.org", "https://192.0.2.7", "http://127.0.0.1:7733", "null"]
    {
        let mut said = said();
        said.client["origin"] = json!(origin);
        said.party = origin.split("://").nth(1).unwrap_or("").split(':').next().unwrap().to_owned();
        wrong.push(("an address without passkeys", origin, key.create_as(&said)));
    }
    let good = key.create_as(&said());
    let mut replace = |what, field: &str, value: Value| {
        let mut passkey = good.clone();
        passkey[field] = value;
        wrong.push((what, ORIGIN, passkey));
    };
    replace("another identifier", "credential_id", json!(encode(&[7; 32])));
    replace("a part of the identifier", "credential_id", json!(encode(&key.id[..31])));
    for field in ["credential_id", "client_data", "authenticator_data", "public_key"] {
        let bytes = decode(&good[field]);
        replace("nothing", field, json!(""));
        replace("not in base64", field, json!("é&"));
        replace("the other base64", field, json!(format!("{}=", good[field].as_str().unwrap())));
        replace("huge", field, json!(encode(&[&bytes[..], &[b' '; 5000]].concat())));
        // The end of these data is the key once more, which is not read.
        if field != "authenticator_data" {
            replace("one byte less", field, json!(encode(&bytes[..bytes.len() - 1])));
        }
    }
    let data = decode(&good["authenticator_data"]);
    for length in [31, 32, 33, 36, 37, 52, 53, 54, 55, 55 + 31] {
        replace("cut", "authenticator_data", json!(encode(&data[..length])));
    }
    let mut without_key = data.clone();
    without_key[32] = PERSON;
    replace("it says that it has no key", "authenticator_data", json!(encode(&without_key)));

    let count = wrong.len();
    for (what, origin, passkey) in wrong {
        let answer = call_from(&server, origin, token, Method::POST, PASSKEYS, passkey).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{what} {origin}: {:?}", answer.json());
    }
    assert!(count > 40, "{count}");
    // The header says another place than the browser signed, or nothing.
    for origin in ["https://evil.example", "https://books.example.org:8443", ""] {
        let answer = call_from(&server, origin, token, Method::POST, PASSKEYS, good.clone()).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{origin}");
    }
    let bearer = format!("Bearer {token}");
    let headers = [("authorization", bearer.as_str())];
    let answer = server.send(Method::POST, PASSKEYS, &headers, Some(good.clone())).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);

    assert_eq!(server.get(PASSKEYS).await.1, json!([]));
    assert_eq!(add(&server, token, good).await.status, StatusCode::CREATED);
    assert_eq!(sign_in_with(&server, &key).await.status, StatusCode::OK);
}

/// The browser signs the address of the page, the request says it too: they must be the same. All
/// of these have a right hash of the relying party, and nothing else is wrong.
#[tokio::test]
async fn a_new_passkey_is_refused_from_another_address() {
    let server = Server::start().await;
    let mut accepted = Vec::new();
    for origin in [
        "https://sub.books.example.org",
        "https://books.example.org:8443",
        "http://books.example.org",
        "https://example.org",
        "https://evil.example",
        "https://books.example.org/",
        "HTTPS://books.example.org",
        "",
    ] {
        let mut said = Said::create(&own_challenge(&server, &server.listener).await, ORIGIN);
        said.client["origin"] = json!(origin);
        let answer = add(&server, &server.listener, Key::new(P256).create_as(&said)).await;
        if answer.status != StatusCode::BAD_REQUEST {
            accepted.push(origin);
        }
    }
    assert_eq!(accepted, [""; 0]);
    new_key(&server, &server.listener, P256).await;
}

/// Only the public halves: this library makes none of these keys.
const RSA_1024: &str = "MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQCkNwVYyx0qitL9VDyZtfKJ-QdvCHgx45SqAxttp0U7\
    NtMS2P4uK6l0uv91g3yrqmY9KkgOl2hWxlrrjzAQYIZVCPd6tEOA1v-8iiiwME5nRUUNx10n2KBa1x26NryHNqJgSH8IwSJPQuHz\
    w_6UuvOT1gSjiPu6_oU6ZXFneAuMIwIDAQAB";
const RSA_2047: &str = "MIIBITANBgkqhkiG9w0BAQEFAAOCAQ4AMIIBCQKCAQBl8MyfWyWEPzKPp5J5NsmudbvQpVuegtosq-BA\
    2xhP5WqBAIslwttwJ66no77kQLKYRmmC-tx3Q-s6arQhV_4xqGsMYAlBFYH5Vo_5FzTXIYTMbXE4_X52OuCw-6eRJ6p-Pr3TQIF3\
    HYMk6xYnRxvFCGxzj2bdom4nRqUNwpV5Ka3itQ834xOmnrKppUYFYctNzhybsLS81E-AO_A-9xWER13YgTfEQrG-tQv2JScBCi7v\
    cDaArpaafYFGulUTwgZ_EzaizdAVX4wyHsqzTDNdlkyL3u8uiSVzQrJDYOMCRtNZCojwFmfn4u3InSE6bs6wR2beD7so2ipVv1wo\
    bCWrAgMBAAE";
/// For the other kind of RSA signature.
const RSA_PSS: &str = "MIIBIDALBgkqhkiG9w0BAQoDggEPADCCAQoCggEBAL-inyCNbpmaDfusq2crVV2C-fLs-1O9QslUKE99\
    EqQpAI-yXxzYAF48UgC76HJxRW1N0W0CUyDd-IIKlcQUFTbQoV6M-5wahuywaogyga-7A1eDjct4lt_tyIpRRX0kRH1mI76NMxMd\
    l_CqGBPSLWa9Cl5SoMkFEOcBsNGHAR07F121nK7bLZ1KKwNJD1GBDVUf5M1iIpWuxwMkXW3lme-SCZ-3Loyt7TlsM8xdqi3yZ32g\
    4NhuNsox_AKly7NTQdmY-G8i9qmVQoofREOAmELCp5lR64zAkqYYlgkQTt2UQFN_KDAqflHrqAx7PEm1qOzqXHppUNjoO5u6rter\
    qHMCAwEAAQ";

/// At the first sign-in it would be too late: the person believes that the account is safe.
#[tokio::test]
async fn a_key_that_could_never_sign_in_is_refused_at_once() {
    use aws_lc_rs::{
        encoding::AsDer,
        rsa,
        signature::{ECDSA_P384_SHA384_ASN1_SIGNING, EcdsaKeyPair, Ed25519KeyPair, KeyPair},
    };
    let server = Server::start().await;
    let given = own_challenge(&server, &server.listener).await;
    let (ed25519, p256, rsa_key) = (Key::new(ED25519), Key::new(P256), Key::new(RSA));
    let p384 = EcdsaKeyPair::generate(&ECDSA_P384_SHA384_ASN1_SIGNING).unwrap();
    let raw = Ed25519KeyPair::generate().unwrap();
    let mut nowhere = p256.public.clone();
    *nowhere.last_mut().unwrap() ^= 1;
    let short = rsa::PublicKey::from_der(&rsa_key.public).unwrap();
    let wrong = [
        ("another algorithm", -37, rsa_key.public.clone()),
        ("another algorithm", -35, p384.public_key().as_der().unwrap().as_ref().to_vec()),
        ("no algorithm", 0, ed25519.public.clone()),
        ("the key of another algorithm", P256, ed25519.public.clone()),
        ("the key of another algorithm", ED25519, p256.public.clone()),
        ("the key of another algorithm", RSA, p256.public.clone()),
        ("the key of another algorithm", P256, rsa_key.public.clone()),
        ("another curve", P256, p384.public_key().as_der().unwrap().as_ref().to_vec()),
        ("a point beside the curve", P256, nowhere),
        ("only a point", P256, p256.public[26..].to_vec()),
        ("32 bytes", ED25519, raw.public_key().as_ref().to_vec()),
        ("something behind it", ED25519, [&ed25519.public[..], &[0]].concat()),
        ("the short form of RSA", RSA, short.as_ref().to_vec()),
        ("1024 bits", RSA, decode(&json!(RSA_1024))),
        ("2047 bits", RSA, decode(&json!(RSA_2047))),
        ("the other signature of RSA", RSA, decode(&json!(RSA_PSS))),
        ("not a key", ED25519, vec![0x30; 44]),
        ("nothing", RSA, Vec::new()),
    ];
    for (what, algorithm, public) in wrong {
        let mut passkey = ed25519.create(&given);
        passkey["algorithm"] = json!(algorithm);
        passkey["public_key"] = json!(encode(&public));
        let answer = add(&server, &server.listener, passkey).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{what}, {algorithm}");
    }
    let good = add(&server, &server.listener, ed25519.create(&given)).await;
    assert_eq!(good.status, StatusCode::CREATED);
}

/// Nothing says so when they are made. They must not stop the server, nor open another account.
#[tokio::test]
async fn an_ed25519_key_that_is_no_good_point_harms_nobody_else() {
    let server = Server::start().await;
    let real = new_key(&server, &server.admin, ED25519).await;
    // 1 is a point for which everybody can sign, 2 is none, and the last one is above all numbers.
    for (first, rest, weak) in [(1, 0, true), (2, 0, false), (0xff, 0xff, false)] {
        let mut key = Key::new(ED25519);
        key.public.truncate(12);
        key.public.extend([&[first][..], &[rest; 31]].concat());
        let given = own_challenge(&server, &server.listener).await;
        let added = add(&server, &server.listener, key.create(&given)).await;
        assert_eq!(added.status, StatusCode::CREATED, "{first}");

        let signed = key.get(&challenge(&server).await);
        assert_eq!(sign_in(&server, signed).await.status, StatusCode::UNAUTHORIZED, "{first}");
        // The signature that is right for every text, if the key is 1.
        let mut signed = key.get(&challenge(&server).await);
        signed["signature"] = json!(encode(&[&[1][..], &[0; 63]].concat()));
        let answer = sign_in(&server, signed.clone()).await;
        if weak {
            assert_eq!(answer.json()["user"]["id"], LISTENER);
        } else {
            assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{first}");
        }
        signed = real.get(&challenge(&server).await);
        signed["signature"] = json!(encode(&[&[1][..], &[0; 63]].concat()));
        assert_eq!(sign_in(&server, signed).await.status, StatusCode::UNAUTHORIZED);
    }
    let signed = real.get(&challenge(&server).await);
    assert_eq!(sign_in(&server, signed).await.json()["user"]["id"], ADMIN);
}

#[tokio::test]
async fn a_sign_in_is_refused_for_each_thing_that_is_wrong() {
    let server = Server::start().await;
    let (key, other) = (
        new_key(&server, &server.listener, P256).await,
        new_key(&server, &server.admin, P256).await,
    );
    let given = challenge(&server).await;
    let said = || Said::get(&given, ORIGIN);
    let mut wrong: Vec<(&str, Value)> = Vec::new();
    let mut with = |what, change: &dyn Fn(&mut Said)| {
        let mut said = said();
        change(&mut said);
        wrong.push((what, key.get_as(&said)));
    };
    with("a new key", &|said| said.client["type"] = json!("webauthn.create"));
    with("another challenge", &|said| said.client["challenge"] = json!(encode(&[7; 64])));
    with("inside another page", &|said| said.client["crossOrigin"] = json!(true));
    with("below another page", &|said| said.client["topOrigin"] = json!(ORIGIN));
    // The first three have the same relying party: another program of this machine can ask.
    for origin in [
        "https://books.example.org:8443",
        "http://books.example.org",
        "https://books.example.org/",
        "https://evil.example",
        "https://sub.books.example.org",
        "null",
        "",
    ] {
        with(origin, &|said| said.client["origin"] = json!(origin));
    }
    with("another party", &|said| said.party = "evil.example".to_owned());
    with("nobody there", &|said| said.flags = PERSON & !1);
    with("nobody recognised", &|said| said.flags = PERSON & !4);
    with("a copy of what has none", &|said| said.flags = PERSON | IS_COPIED);

    let good = key.get_as(&said());
    let mut replace = |what, field: &str, value: Value| {
        let mut assertion = good.clone();
        assertion[field] = value;
        wrong.push((what, assertion));
    };
    let of_other = other.get_as(&said());
    replace("the signature of another key", "signature", of_other["signature"].clone());
    replace("the identifier of another key", "credential_id", of_other["credential_id"].clone());
    replace("an identifier of nobody", "credential_id", json!(encode(&[7; 32])));
    let copied = Said { flags: PERSON | MAY_BE_COPIED, ..said() };
    replace(
        "flags that are not signed",
        "authenticator_data",
        key.get_as(&copied)["authenticator_data"].clone(),
    );
    let mut told = said();
    told.client["more"] = json!(true);
    replace("words that are not signed", "client_data", key.get_as(&told)["client_data"].clone());
    for field in ["credential_id", "client_data", "authenticator_data", "signature"] {
        let bytes = decode(&good[field]);
        replace("nothing", field, json!(""));
        replace("not in base64", field, json!("é&"));
        replace("one byte less", field, json!(encode(&bytes[..bytes.len() - 1])));
        replace("one byte more", field, json!(encode(&[&bytes[..], &[0]].concat())));
        replace("huge", field, json!(encode(&[&bytes[..], &[b' '; 5000]].concat())));
    }
    // Right signatures of data that is cut, or longer than what we read.
    let client = said().client.to_string();
    let data = decode(&good["authenticator_data"]);
    for length in [0, 1, 32, 33, 36] {
        wrong.push(("cut and signed", key.sign(client.as_bytes(), &data[..length])));
    }
    let long = [&data[..], &[0; 5000]].concat();
    wrong.push(("huge and signed", key.sign(client.as_bytes(), &long)));
    let long = format!("{client}{}", " ".repeat(5000));
    wrong.push(("huge and signed", key.sign(long.as_bytes(), &data)));
    let twice = client.replacen('{', r#"{"origin":"https://evil.example","#, 1);
    for client in ["", "{}", "null", "[]", &twice, &client[1..], &format!("{client}x")] {
        wrong.push(("not what a browser says", key.sign(client.as_bytes(), &data)));
    }
    for (what, assertion) in wrong {
        assert_refused(&sign_in(&server, assertion).await, what);
    }
    let sessions = count(&server, "select count(*) from session").await;
    assert_eq!(sessions, 2, "a refusal leaves no session");
    // The same challenge, as real ones may also say it.
    let copied = Said { flags: PERSON | MAY_BE_COPIED | IS_COPIED, ..said() };
    let data = decode(&key.get_as(&copied)["authenticator_data"]);
    let marked = format!("\u{feff}{client}");
    assert_eq!(sign_in(&server, key.sign(marked.as_bytes(), &data)).await.status, StatusCode::OK);
}

/// The library that reads JSON also takes the values of an object without their names.
#[tokio::test]
async fn a_list_is_not_read_as_an_object() {
    fn list(object: &Value, names: &[&str]) -> Value {
        names.iter().map(|name| object[name].clone()).collect()
    }
    const CLIENT: [&str; 5] = ["type", "challenge", "origin", "crossOrigin", "topOrigin"];
    const SIGNED: [&str; 4] = ["credential_id", "client_data", "authenticator_data", "signature"];
    const NEW: [&str; 6] =
        ["credential_id", "client_data", "authenticator_data", "public_key", "algorithm", "name"];

    let server = Server::start().await;
    let key = Key::new(P256);
    let given = own_challenge(&server, &server.listener).await;
    let mut said = Said::create(&given, ORIGIN);
    said.client = list(&said.client, &CLIENT);
    for passkey in [list(&key.create(&given), &NEW), key.create_as(&said)] {
        let answer = add(&server, &server.listener, passkey).await;
        assert!(answer.status.is_client_error(), "{}", answer.status);
    }
    let added = add(&server, &server.listener, key.create(&given)).await;
    assert_eq!(added.status, StatusCode::CREATED);

    let given = challenge(&server).await;
    let mut said = Said::get(&given, ORIGIN);
    said.client = list(&said.client, &CLIENT);
    for assertion in [list(&key.get(&given), &SIGNED), key.get_as(&said)] {
        let answer = sign_in(&server, assertion).await;
        assert!(answer.status.is_client_error(), "{}", answer.status);
    }
    assert_eq!(sign_in(&server, key.get(&given)).await.status, StatusCode::OK);
    let own = own_challenge(&server, &server.listener).await;
    let proof = json!({ "passkey": list(&key.get(&own), &SIGNED) });
    let proof = call(&server, &server.listener, Method::POST, PROOF, proof).await;
    assert!(proof.status.is_client_error(), "{}", proof.status);
}

#[tokio::test]
async fn a_passkey_works_at_its_own_address_with_its_port() {
    let server = Server::start().await;
    let at = "http://localhost:7733";
    let key = Key::new(ED25519);
    let given = own_challenge(&server, &server.listener).await;
    let passkey = key.create_as(&Said::create(&given, at));
    let answer = call_from(&server, at, &server.listener, Method::POST, PASSKEYS, passkey).await;
    assert_eq!((answer.status, &answer.json()["origin"]), (StatusCode::CREATED, &json!(at)));
    for (origin, status) in [
        (at, StatusCode::OK),
        ("http://localhost:8080", StatusCode::UNAUTHORIZED),
        ("http://localhost", StatusCode::UNAUTHORIZED),
        ("https://localhost:7733", StatusCode::UNAUTHORIZED),
    ] {
        let assertion = key.get_as(&Said::get(&challenge(&server).await, origin));
        assert_eq!(sign_in(&server, assertion).await.status, status, "{origin}");
    }
}

/// What was asked for one use is no good for another one.
#[tokio::test]
async fn a_challenge_is_for_who_asked_and_for_one_use() {
    let server = Server::start().await;
    let key = new_key(&server, &server.listener, ED25519).await;
    let of_admin = new_key(&server, &server.admin, ED25519).await;
    let second = sign_in_with(&server, &key).await.json()["token"].as_str().unwrap().to_owned();
    let proof = async |token: &str, passkey: Value| {
        call(&server, token, Method::POST, PROOF, json!({ "passkey": passkey })).await
    };
    // A sign-in with the challenge of a person, and the other way round.
    let own = own_challenge(&server, &server.listener).await;
    assert_refused(&sign_in(&server, key.get(&own)).await, "a sign-in with an own challenge");
    let public = challenge(&server).await;
    assert_refused(&proof(&server.listener, key.get(&public)).await, "a proof with a public one");
    let new = Key::new(ED25519);
    let added = add(&server, &server.listener, new.create(&public)).await;
    assert_eq!(added.status, StatusCode::BAD_REQUEST, "a new key with a public one");
    // Of another person, and of another device of the same one.
    let of_other = own_challenge(&server, &server.admin).await;
    for (challenge, by, what) in [
        (&of_other, &key, "the challenge of another person"),
        (&own_challenge(&server, &second).await, &key, "the challenge of another device"),
        (&own, &of_admin, "the key of another person"),
    ] {
        assert_refused(&proof(&server.listener, by.get(challenge)).await, what);
        let added = add(&server, &server.listener, new.create(challenge)).await;
        let expected =
            if challenge == &own { StatusCode::CREATED } else { StatusCode::BAD_REQUEST };
        assert_eq!(added.status, expected, "{what}");
    }
    // It was used for the new key, so it is no proof any more.
    assert_refused(&proof(&server.listener, key.get(&own)).await, "used for something else");
    let own = own_challenge(&server, &server.listener).await;
    assert_eq!(proof(&server.listener, key.get(&own)).await.status, StatusCode::NO_CONTENT);
    assert_refused(&proof(&server.listener, key.get(&own)).await, "used");
}

#[tokio::test]
async fn a_challenge_works_once_even_for_two_at_the_same_time() {
    let server = Server::start().await;
    let key = new_key(&server, &server.listener, P256).await;
    for _ in 0..10 {
        let assertion = key.get(&challenge(&server).await);
        let answers = join_all((0..4).map(|_| sign_in(&server, assertion.clone()))).await;
        let right = answers.iter().filter(|answer| answer.status == StatusCode::OK).count();
        assert_eq!(right, 1);
        answers
            .iter()
            .filter(|answer| answer.status != StatusCode::OK)
            .for_each(|answer| assert_refused(answer, "the second"));
    }
    assert_eq!(count(&server, "select count(*) from session").await, 2 + 10);

    let given = own_challenge(&server, &server.listener).await;
    let keys = [Key::new(ED25519), Key::new(ED25519), Key::new(ED25519)];
    let added = keys.iter().map(|key| add(&server, &server.listener, key.create(&given)));
    let added = join_all(added).await;
    let created = added.iter().filter(|answer| answer.status == StatusCode::CREATED).count();
    assert_eq!(created, 1);
    assert_eq!(count(&server, "select count(*) from passkey").await, 2);
}

/// A stranger who asks for many changes nothing for the others.
#[tokio::test]
async fn many_challenges_do_not_end_one() {
    let server = Server::start().await;
    let key = new_key(&server, &server.listener, ED25519).await;
    let first = challenge(&server).await;
    for _ in 0..5000 {
        assert_ne!(challenge(&server).await, first);
    }
    assert_eq!(sign_in(&server, key.get(&first)).await.status, StatusCode::OK);
    assert_refused(&sign_in(&server, key.get(&first)).await, "used");
}

#[tokio::test]
async fn a_new_passkey_needs_a_recent_proof() {
    let server = Server::start().await;
    let token = &server.listener;
    let key = new_key(&server, token, ED25519).await;
    let try_to_add = async || {
        let new = Key::new(ED25519).create(&own_challenge(&server, token).await);
        add(&server, token, new).await
    };
    // Set by hand: how long ago, in milliseconds, and whether it is recent.
    let minute = 60 * 1000;
    for (ago, recent) in [
        (9 * minute, true),
        (10 * minute, false),
        (24 * HOUR, false),
        // The clock was ahead.
        (-HOUR, false),
    ] {
        let at = now() - ago;
        let set = "update session set proved_at = ?1 where user_id = 2";
        server.app.db.write(move |t| Ok(t.execute(set, [at])?)).await.unwrap();
        let answer = try_to_add().await;
        if recent {
            assert_eq!(answer.status, StatusCode::CREATED);
            continue;
        }
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{ago}");
        let expected = json!({ "error": "prove first that it is you", "reason": "proof" });
        assert_eq!(answer.json(), expected);

        let given = own_challenge(&server, token).await;
        let body = json!({ "passkey": key.get(&given) });
        let proof = call(&server, token, Method::POST, PROOF, body).await;
        assert_eq!(proof.status, StatusCode::NO_CONTENT, "{:?}", proof.json());
        assert_eq!(try_to_add().await.status, StatusCode::CREATED);
    }

    // On this device only.
    change(&server, "update session set proved_at = 0").await;
    let second = sign_in_with(&server, &key).await.json()["token"].as_str().unwrap().to_owned();
    assert_eq!(try_to_add().await.status, StatusCode::FORBIDDEN);
    let new = Key::new(ED25519).create(&own_challenge(&server, &second).await);
    assert_eq!(add(&server, &second, new).await.status, StatusCode::CREATED);
    change(&server, "update session set proved_at = 0").await;
    let body = json!({ "passkey": key.get(&own_challenge(&server, &second).await) });
    let proof = call(&server, &second, Method::POST, PROOF, body).await;
    assert_eq!(proof.status, StatusCode::NO_CONTENT);
    assert_eq!(try_to_add().await.status, StatusCode::FORBIDDEN);

    for body in [
        json!({}),
        json!({ "password": "", "passkey": key.get(&own_challenge(&server, token).await) }),
    ] {
        let proof = call(&server, token, Method::POST, PROOF, body).await;
        assert_eq!(proof.status, StatusCode::BAD_REQUEST);
    }
}

/// The page asks before what cannot be asked again.
#[tokio::test]
async fn a_device_knows_until_when_its_proof_is_good() {
    let server = Server::start().await;
    let until = async |token: &str| {
        let answer = call(&server, token, Method::GET, PROOF, json!({})).await;
        assert_eq!(answer.status, StatusCode::OK);
        answer.json()
    };
    let (now, ten_minutes) = (now(), 10 * 60 * 1000);
    change(&server, "update session set proved_at = 0").await;
    for (at, good) in
        [(now, true), (now - HOUR / 10, true), (now - ten_minutes, false), (now + HOUR, false)]
    {
        let set = "update session set proved_at = ?1 where user_id = 2";
        server.app.db.write(move |t| Ok(t.execute(set, [at])?)).await.unwrap();
        let expected = json!({ "until": good.then_some(at + ten_minutes) });
        assert_eq!(until(&server.listener).await, expected);
        assert_eq!(until(&server.admin).await, json!({ "until": null }), "another device");
    }
}

/// The new cookie takes the place of the old one: from this device nobody could use that session
/// any more, nor end it.
#[tokio::test]
async fn whoever_comes_in_ends_the_session_of_this_device() {
    let server = Server::start().await;
    let key = new_key(&server, &server.listener, ED25519).await;
    let new = json!({ "new": PASSWORD });
    let set = call(&server, &server.admin, Method::POST, "/api/v1/me/password", new).await;
    assert_eq!(set.status, StatusCode::NO_CONTENT);
    let come_in = async |there: &str, form: &Value| {
        let cookie = format!("a=b; chapiton={there}");
        let headers =
            [("host", "books.example.org"), ("origin", ORIGIN), ("cookie", cookie.as_str())];
        server.send(Method::POST, SESSION, &headers, Some(form.clone())).await
    };
    let is_in = async |token: &str| {
        call(&server, token, Method::GET, "/api/v1/me", json!({})).await.status == StatusCode::OK
    };
    let password = |password: &str| json!({ "name": "admin", "password": password });
    let passkey = async || json!({ "passkey": key.get(&challenge(&server).await) });

    let used = passkey().await;
    let first = come_in("", &used).await.cookie().to_owned();
    assert!(is_in(&server.admin).await && is_in(&server.listener).await, "nobody was there");
    for form in [password("wrong password"), used] {
        assert_eq!(come_in(&first, &form).await.status, StatusCode::UNAUTHORIZED);
        assert!(is_in(&first).await, "the new one is refused");
    }
    let second = come_in(&first, &password(PASSWORD)).await.cookie().to_owned();
    assert!(!is_in(&first).await && is_in(&second).await);
    let third = come_in(&second, &passkey().await).await.cookie().to_owned();
    assert!(!is_in(&second).await && is_in(&third).await);

    // An application may hold two accounts, and also keep the cookies of its pages.
    for mut form in [password(PASSWORD), passkey().await] {
        form["app"] = json!(true);
        let answer = come_in(&third, &form).await;
        assert!(is_in(answer.json()["token"].as_str().unwrap()).await);
        assert!(!answer.headers.contains_key("set-cookie") && is_in(&third).await);
    }
    assert!(is_in(&server.admin).await && is_in(&server.listener).await, "the other devices stay");
}

#[tokio::test]
async fn a_password_is_a_proof_and_is_guarded_like_a_sign_in() {
    let server = Server::start().await;
    let token = &server.listener;
    let prove = async |password: &str| {
        let body = json!({ "password": password });
        call(&server, token, Method::POST, PROOF, body).await.status
    };
    // There is none yet.
    assert_eq!(prove("").await, StatusCode::UNAUTHORIZED);
    let set =
        async |body: Value| call(&server, token, Method::POST, "/api/v1/me/password", body).await;
    // The first one needs a proof, the next ones the one before.
    change(&server, "update session set proved_at = 0").await;
    for body in [json!({ "new": PASSWORD }), json!({ "current": "", "new": PASSWORD })] {
        let answer = set(body).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN);
        assert_eq!(answer.json()["reason"], "proof");
    }
    change(&server, "update session set proved_at = unixepoch() * 1000 where user_id = 2").await;
    assert_eq!(set(json!({ "new": "short" })).await.status, StatusCode::BAD_REQUEST);
    assert_eq!(set(json!({ "new": PASSWORD })).await.status, StatusCode::NO_CONTENT);
    for (body, status) in [
        (json!({ "new": "another one" }), StatusCode::BAD_REQUEST),
        (json!({ "current": "", "new": "another one" }), StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(set(body).await.status, status);
    }

    change(&server, "update session set proved_at = 0").await;
    assert_eq!(prove("wrong password").await, StatusCode::UNAUTHORIZED);
    let new = Key::new(ED25519).create(&own_challenge(&server, token).await);
    assert_eq!(add(&server, token, new.clone()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(prove(PASSWORD).await, StatusCode::NO_CONTENT);
    assert_eq!(add(&server, token, new).await.status, StatusCode::CREATED);

    let mut statuses = Vec::new();
    for _ in 0..11 {
        statuses.push(prove("wrong password").await);
    }
    assert_eq!(statuses[10], StatusCode::TOO_MANY_REQUESTS, "{statuses:?}");
}

/// Two devices choose the first password at the same moment: one of them would be shut out without
/// a word.
#[tokio::test]
async fn the_first_password_is_only_given_once() {
    let server = Server::start().await;
    let set = async |password: &str| {
        let body = json!({ "new": password });
        call(&server, &server.listener, Method::POST, "/api/v1/me/password", body).await.status
    };
    let mut both =
        <[StatusCode; 2]>::from(tokio::join!(set("the first one"), set("the second one")));
    both.sort();
    assert_eq!(both, [StatusCode::NO_CONTENT, StatusCode::UNAUTHORIZED]);
}

#[tokio::test]
async fn an_account_without_a_password_has_none_that_works() {
    let server = Server::start().await;
    new_key(&server, &server.listener, ED25519).await;
    let try_password = async |name: &str, password: &str| {
        let form = json!({ "name": name, "password": password });
        let start = Instant::now();
        let answer = call(&server, "", Method::POST, SESSION, form).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{name} {password}");
        assert_eq!(answer.json(), json!({ "error": "wrong name or password" }));
        start.elapsed()
    };
    let (mut nobody, mut without) = (Duration::MAX, Duration::MAX);
    for password in ["", " ", "null", PASSWORD] {
        nobody = nobody.min(try_password("nobody", password).await);
        without = without.min(try_password("listener", password).await);
    }
    // Hashing takes far longer than all the rest. An answer without it tells that this name exists.
    assert!(without > nobody / 4, "{without:?}, and {nobody:?} for nobody");

    for form in [
        json!({ "name": "listener" }),
        json!({ "name": "listener", "password": null }),
        json!({}),
        json!({ "password": "", "passkey": Key::new(ED25519).get(&challenge(&server).await) }),
    ] {
        let answer = call(&server, "", Method::POST, SESSION, form).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn a_closed_account_or_a_removed_key_does_not_sign_in() {
    let server = Server::start().await;
    let user = format!("/api/v1/users/{LISTENER}");
    let admin = async |method: Method, body: Value| {
        assert!(call(&server, &server.admin, method, &user, body).await.status.is_success());
    };
    let (key, removed) = (
        new_key(&server, &server.listener, ED25519).await,
        new_key(&server, &server.listener, ED25519).await,
    );
    let list = server.get(PASSKEYS).await.1;
    let uri = format!("{PASSKEYS}/{}", list[1]["id"]);
    let answer = call(&server, &server.listener, Method::DELETE, &uri, json!({})).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_refused(&sign_in_with(&server, &removed).await, "a removed key");

    admin(Method::PATCH, json!({ "disabled": true })).await;
    assert_refused(&sign_in_with(&server, &key).await, "a disabled account");
    admin(Method::PATCH, json!({ "disabled": false })).await;
    let token = sign_in_with(&server, &key).await.json()["token"].as_str().unwrap().to_owned();

    // A password from an administrator takes the place of all that was there.
    admin(Method::PATCH, json!({ "password": PASSWORD })).await;
    let me = call(&server, &token, Method::GET, "/api/v1/me", json!({})).await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
    assert_refused(&sign_in_with(&server, &key).await, "another way in was given");

    let form = json!({ "name": "listener", "password": PASSWORD, "app": true });
    let token = call(&server, "", Method::POST, SESSION, form).await.json()["token"].clone();
    let key = new_key(&server, token.as_str().unwrap(), ED25519).await;
    assert_eq!(sign_in_with(&server, &key).await.status, StatusCode::OK);
    admin(Method::DELETE, json!({})).await;
    assert_refused(&sign_in_with(&server, &key).await, "a removed account");
    assert_eq!(count(&server, "select count(*) from passkey").await, 0);
}

/// The other devices and the keys of somebody who only adds or changes their own password.
#[tokio::test]
async fn an_own_password_leaves_the_passkeys() {
    let server = Server::start().await;
    let key = new_key(&server, &server.admin, ED25519).await;
    let other = async || sign_in_with(&server, &key).await.json()["token"].clone();
    let me = async |token: &Value| {
        call(&server, token.as_str().unwrap(), Method::GET, "/api/v1/me", json!({})).await.status
    };
    let set = async |uri: &str, method: Method, body: Value| {
        assert!(call(&server, &server.admin, method, uri, body).await.status.is_success());
    };
    let password = "/api/v1/me/password";
    let device = other().await;
    set(password, Method::POST, json!({ "new": PASSWORD })).await;
    assert_eq!(me(&device).await, StatusCode::OK, "a first password ends nothing");
    set(password, Method::POST, json!({ "current": PASSWORD, "new": "another one" })).await;
    assert_eq!(me(&device).await, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&json!(server.admin)).await, StatusCode::OK, "this device stays");
    let device = other().await;
    // The same from the list of the accounts, where all the devices go.
    let uri = format!("/api/v1/users/{ADMIN}");
    set(&uri, Method::PATCH, json!({ "password": PASSWORD })).await;
    assert_eq!(me(&device).await, StatusCode::UNAUTHORIZED);
    assert_eq!(sign_in_with(&server, &key).await.status, StatusCode::OK);
}

/// Somebody who finds the page of an administrator open could make a way in for themselves.
#[tokio::test]
async fn what_opens_the_server_for_good_needs_a_recent_proof() {
    let server = Server::start().await;
    let key = new_key(&server, &server.admin, ED25519).await;
    let users = "/api/v1/users";
    let closed = "insert into user values (3, 'Old', 'old', '', 'admin', 1, 0)";
    change(&server, closed).await;
    let listener = format!("{users}/{LISTENER}");
    let new =
        |role: &str| json!({ "name": format!("New {role}"), "password": PASSWORD, "role": role });
    let send = async |method: Method, uri: &str, body: Value| {
        call(&server, &server.admin, method, uri, body).await
    };
    let guarded = [
        (Method::PATCH, listener.as_str(), json!({ "password": PASSWORD })),
        (Method::PATCH, &listener, json!({ "role": "admin" })),
        (Method::PATCH, "/api/v1/users/3", json!({ "disabled": false })),
        (Method::PATCH, "/api/v1/users/3", json!({ "disabled": false, "role": "admin" })),
        (Method::POST, users, new("admin")),
    ];
    change(&server, "update session set proved_at = 0").await;
    for (method, uri, body) in &guarded {
        let answer = send(method.clone(), uri, body.clone()).await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(answer.json()["reason"], "proof");
    }
    let (_, list) = server.call(&server.admin, Method::GET, users, None).await;
    assert_eq!((list.as_array().unwrap().len(), &list[1]["role"]), (3, &json!("listener")));
    assert_eq!((&list[1]["has_password"], &list[2]["disabled"]), (&json!(false), &json!(true)));

    // The rest does not: nobody gets rights that they did not have.
    let own = format!("{users}/{ADMIN}");
    for (uri, body) in [
        (listener.as_str(), json!({ "name": "Zoé" })),
        (&listener, json!({ "disabled": true })),
        (&listener, json!({ "disabled": false })),
        (&own, json!({ "role": "admin", "disabled": false })),
        ("/api/v1/users/3", json!({ "role": "listener" })),
        ("/api/v1/users/3", json!({ "role": "admin" })),
    ] {
        assert_eq!(send(Method::PATCH, uri, body.clone()).await.status, StatusCode::OK, "{body}");
    }
    assert_eq!(send(Method::POST, users, new("listener")).await.status, StatusCode::CREATED);

    let given = own_challenge(&server, &server.admin).await;
    let proof = send(Method::POST, PROOF, json!({ "passkey": key.get(&given) })).await;
    assert_eq!(proof.status, StatusCode::NO_CONTENT);
    for (method, uri, body) in guarded {
        assert!(send(method, uri, body.clone()).await.status.is_success(), "{body}");
    }
}

/// Each of these is right. The places for used challenges are shared by all the accounts.
#[tokio::test]
async fn one_account_cannot_keep_the_others_out() {
    let server = Server::start().await;
    let (key, other) = (
        new_key(&server, &server.listener, ED25519).await,
        new_key(&server, &server.admin, ED25519).await,
    );
    let prove = async || {
        let given = own_challenge(&server, &server.listener).await;
        let body = json!({ "passkey": key.get(&given) });
        call(&server, &server.listener, Method::POST, PROOF, body).await
    };
    // The key itself was the first.
    for _ in 1..32 {
        assert_eq!(prove().await.status, StatusCode::NO_CONTENT);
    }
    let busy = StatusCode::TOO_MANY_REQUESTS;
    assert_eq!(prove().await.status, busy);
    assert_eq!(sign_in_with(&server, &key).await.status, busy);
    let given = own_challenge(&server, &server.listener).await;
    let new = add(&server, &server.listener, Key::new(ED25519).create(&given)).await;
    assert_eq!(new.status, busy);
    assert_eq!(sign_in_with(&server, &other).await.status, StatusCode::OK);
    assert_eq!(count(&server, "select count(*) from passkey").await, 2);
}

#[tokio::test]
async fn the_last_way_in_stays() {
    let server = Server::start().await;
    let token = &server.listener;
    // The key of somebody else opens nothing here.
    new_key(&server, &server.admin, ED25519).await;
    new_key(&server, token, ED25519).await;
    let key = new_key(&server, token, ED25519).await;
    let ids: Vec<i64> = server
        .get(PASSKEYS)
        .await
        .1
        .as_array()
        .unwrap()
        .iter()
        .map(|key| key["id"].as_i64().unwrap())
        .collect();
    let remove = async |id: i64| {
        let uri = format!("{PASSKEYS}/{id}");
        call(&server, token, Method::DELETE, &uri, json!({})).await
    };
    let handle = async || {
        let uri = "/api/v1/me/passkeys/challenge";
        call(&server, token, Method::POST, uri, json!({})).await.json()["handle"].clone()
    };
    let before = handle().await;
    assert_eq!(remove(ids[0]).await.status, StatusCode::NO_CONTENT);
    assert_eq!(handle().await, before, "the authenticators know the account by it");
    assert_eq!(remove(ids[0]).await.status, StatusCode::NOT_FOUND);
    let answer = remove(ids[1]).await;
    assert_eq!(
        (answer.status, &answer.json()["reason"]),
        (StatusCode::CONFLICT, &json!("last_way_in"))
    );
    assert_eq!(sign_in_with(&server, &key).await.status, StatusCode::OK, "it is still there");

    let body = json!({ "new": PASSWORD });
    let answer = call(&server, token, Method::POST, "/api/v1/me/password", body).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT);
    assert_eq!(remove(ids[1]).await.status, StatusCode::NO_CONTENT);
    assert_eq!(server.get(PASSKEYS).await.1, json!([]));
}

#[tokio::test]
async fn a_key_is_added_once_and_twenty_are_enough() {
    let server = Server::start().await;
    let key = new_key(&server, &server.admin, ED25519).await;
    // The identifier of a key of somebody else, with another key behind it.
    let mut stolen = Key::new(P256);
    stolen.id.clone_from(&key.id);
    for token in [&server.listener, &server.admin] {
        let given = own_challenge(&server, token).await;
        let answer = add(&server, token, stolen.create(&given)).await;
        assert_eq!(
            (answer.status, &answer.json()["reason"]),
            (StatusCode::CONFLICT, &json!("known"))
        );
    }
    let answer = sign_in_with(&server, &key).await;
    assert_eq!(answer.json()["user"]["id"], json!(ADMIN));
    assert_refused(&sign_in_with(&server, &stolen).await, "another key with a known identifier");

    for _ in 0..20 {
        new_key(&server, &server.listener, ED25519).await;
    }
    let given = own_challenge(&server, &server.listener).await;
    let answer = add(&server, &server.listener, Key::new(ED25519).create(&given)).await;
    assert_eq!(
        (answer.status, &answer.json()["reason"]),
        (StatusCode::CONFLICT, &json!("too_many"))
    );
    assert_eq!(server.get(PASSKEYS).await.1.as_array().unwrap().len(), 20);
}

/// The longest that the specification allows, in a request that anyone can send. None is no
/// identifier, even when both places say so.
#[tokio::test]
async fn an_identifier_may_be_long_but_not_empty() {
    let server = Server::start().await;
    let mut key = Key::new(RSA);
    let refused = StatusCode::BAD_REQUEST;
    for (length, status) in [(0, refused), (1024, refused), (1023, StatusCode::CREATED)] {
        key.id = vec![7; length];
        let given = own_challenge(&server, &server.listener).await;
        assert_eq!(add(&server, &server.listener, key.create(&given)).await.status, status);
    }
    assert_eq!(sign_in_with(&server, &key).await.status, StatusCode::OK);
    let form =
        json!({ "passkey": key.get(&challenge(&server).await), "device": "a".repeat(20_000) });
    let answer = call(&server, "", Method::POST, SESSION, form).await;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
    let long = json!({ "name": "a".repeat(20_000) });
    let answer = add(&server, &server.listener, long).await;
    assert_eq!(answer.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn the_first_administrator_may_choose_a_passkey() {
    let server = Server::empty();
    let code = accounts::prepare_setup(&server.app).await.unwrap().unwrap();
    let key = Key::new(P256);
    let given = challenge(&server).await;
    let set_up = async |code: &str, more: Value| {
        let mut form = json!({ "code": code, "name": "Zoé", "app": true });
        form.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        call(&server, "", Method::POST, "/api/v1/setup", form).await
    };
    let mut wrong = key.create(&given);
    wrong["algorithm"] = json!(ED25519);
    for (code, more) in [
        (code.as_str(), json!({})),
        (&code, json!({ "password": PASSWORD, "passkey": key.create(&given) })),
        (&code, json!({ "passkey": wrong })),
        ("AAAA-AAAA", json!({ "passkey": key.create(&given) })),
    ] {
        assert_eq!(set_up(code, more).await.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(count(&server, "select count(*) from user").await, 0);
    let answer = set_up(&code, json!({ "passkey": key.create(&given) })).await;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    let user = json!({ "id": 1, "name": "Zoé", "role": "admin", "has_password": false });
    assert_eq!(answer.json()["user"], user);
    assert_eq!(sign_in_with(&server, &key).await.json()["user"], user);
    let again = set_up(&code, json!({ "passkey": key.create(&given) })).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
}

/// The command runs beside the server.
#[tokio::test]
async fn a_new_password_from_the_command_line_takes_the_place_of_the_passkeys() {
    let dir = tempfile::TempDir::new().unwrap();
    let server = Server::on(dir, "chapiton.db");
    let token = server
        .app
        .db
        .write(|t| {
            let user = accounts::create_user(t, "Zoé", "", accounts::Role::Admin)?;
            accounts::create_session(t, user, "")
        })
        .await
        .unwrap();
    let key = new_key(&server, &token, ED25519).await;
    let invitations = "/api/v1/invitations";
    let made = call(&server, &token, Method::POST, invitations, json!({ "name": "Max" })).await;
    assert_eq!(made.status, StatusCode::CREATED);
    let reset = || {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_chapiton"))
            .args(["reset-password", "zoe"])
            .env("CHAPITON_DATA", server.dir.path())
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let open = async |said: &str| {
        let password = said.lines().next().unwrap().split(": ").nth(1).unwrap();
        let form = json!({ "name": "zoe", "password": password, "app": true });
        call(&server, "", Method::POST, SESSION, form).await.status
    };
    let said = reset();
    assert!(said.contains("Passkeys removed: 1."), "{said}");
    assert_eq!(open(&said).await, StatusCode::OK);
    let me = call(&server, &token, Method::GET, "/api/v1/me", json!({})).await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
    assert_refused(&sign_in_with(&server, &key).await, "removed by the command");
    assert_eq!(count(&server, "select count(*) from invitation").await, 0);
    let said = reset();
    assert!(!said.contains("Passkeys"), "{said}");
    assert_eq!(open(&said).await, StatusCode::OK);
}

#[tokio::test]
async fn a_restore_brings_the_passkeys_back() {
    let server = Server::start().await;
    let kept = new_key(&server, &server.admin, P256).await;
    let backups = "/api/v1/backups";
    let saved = call(&server, &server.admin, Method::POST, backups, json!({})).await.json();
    let later = new_key(&server, &server.admin, P256).await;
    change(&server, "delete from passkey where id = 1").await;
    let uri = format!("{backups}/{}/restore", saved["name"].as_str().unwrap());
    let restored = call(&server, &server.admin, Method::POST, &uri, json!({})).await;
    assert_eq!(restored.status, StatusCode::OK, "{:?}", restored.json());
    assert_eq!(sign_in_with(&server, &kept).await.status, StatusCode::OK);
    assert_refused(&sign_in_with(&server, &later).await, "made after the backup");
}

/// Of a server that people use: the next version finds their accounts and their devices.
#[tokio::test]
async fn accounts_and_devices_of_before_go_on() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("test.db");
    let mut before = Connection::open(&path).unwrap();
    db::migrate(&mut before, 9).unwrap();
    let hash = Sha256::digest("of before").to_vec();
    before.execute("insert into user values (4, 'Zoé', 'zoe', 'x', 'admin', 0, 5)", []).unwrap();
    before.execute("insert into session values (6, ?1, 4, 'Phone', 5, 5, 9e15)", [hash]).unwrap();
    before.close().unwrap();
    let password =
        accounts::reset_password(&mut Db::connect(&path).unwrap(), "zoe").unwrap().password;
    let hash = Sha256::digest("of before").to_vec();
    let session = "insert into session (token_hash, user_id, created_at, last_seen_at, expires_at)
                       values (?1, 4, 5, 5, 9e15)";
    Db::connect(&path).unwrap().execute(session, [hash]).unwrap();

    let server = Server::on(dir, "test.db");
    let me = call(&server, "of before", Method::GET, "/api/v1/me", json!({})).await;
    let user = json!({ "id": 4, "name": "Zoé", "role": "admin", "has_password": true });
    assert_eq!((me.status, me.json()), (StatusCode::OK, user));
    let form = json!({ "name": "zoe", "password": password });
    assert_eq!(call(&server, "", Method::POST, SESSION, form).await.status, StatusCode::OK);
    // Nobody knows when this device last proved anything.
    let given = own_challenge(&server, "of before").await;
    let passkey = Key::new(ED25519).create(&given);
    assert_eq!(add(&server, "of before", passkey.clone()).await.status, StatusCode::FORBIDDEN);
    let proof = json!({ "password": password });
    let proof = call(&server, "of before", Method::POST, PROOF, proof).await;
    assert_eq!(proof.status, StatusCode::NO_CONTENT);
    assert_eq!(add(&server, "of before", passkey).await.status, StatusCode::CREATED);
}

#[tokio::test]
async fn finding_a_passkey_only_walks_its_index() {
    let server = Server::start().await;
    for (sql, expected) in [
        (
            passkeys::BY_ID,
            "SEARCH passkey USING INDEX sqlite_autoindex_passkey_1 (credential_id=?)",
        ),
        (passkeys::OF_USER, "SEARCH passkey USING INDEX passkey_by_user (user_id=?)"),
    ] {
        let read = server.app.db.read(move |c| {
            let mut statement = c.prepare(&format!("explain query plan {sql}"))?;
            let count = statement.parameter_count();
            let values = rusqlite::params_from_iter(vec![1; count]);
            let rows = statement.query_map(values, |row| row.get(3))?;
            Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
        });
        assert_eq!(read.await.unwrap(), [expected]);
    }
}
