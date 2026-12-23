#![allow(clippy::unwrap_used)]

#[path = "common/authenticator.rs"]
mod authenticator;
mod common;

use authenticator::{ED25519, Key, ORIGIN, encode};
use axum::http::{Method, StatusCode};
use common::{ADMIN, Answer, LISTENER, Server};
use futures_util::future::join_all;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PASSWORD: &str = "correct horse";
const SESSION: &str = "/api/v1/session";
const INVITATIONS: &str = "/api/v1/invitations";
const INVITATION: &str = "/api/v1/invitation";
const DAY: i64 = 24 * 60 * 60 * 1000;

async fn call(server: &Server, token: &str, method: Method, uri: &str, body: Value) -> Answer {
    let bearer = format!("Bearer {token}");
    let headers = [("origin", ORIGIN), ("authorization", bearer.as_str())];
    server.send(method, uri, &headers, Some(body)).await
}

async fn as_admin(server: &Server, method: Method, uri: &str, body: Value) -> Answer {
    call(server, &server.admin, method, uri, body).await
}

/// Returns the code.
async fn invite(server: &Server, body: Value) -> String {
    let made = as_admin(server, Method::POST, INVITATIONS, body).await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.json());
    made.json()["code"].as_str().unwrap().to_owned()
}

async fn look(server: &Server, code: &str) -> Answer {
    let uri = "/api/v1/invitation/look";
    call(server, "", Method::POST, uri, json!({ "code": code })).await
}

/// With a password, as the app of a phone.
async fn accept(server: &Server, code: &str, name: &str) -> Answer {
    let form = json!({ "code": code, "name": name, "password": PASSWORD, "app": true });
    call(server, "", Method::POST, INVITATION, form).await
}

async fn accept_with(server: &Server, code: &str, name: &str, key: &Key) -> Answer {
    let challenge = "/api/v1/passkeys/challenge";
    let given = call(server, "", Method::POST, challenge, json!({})).await.json();
    let passkey = key.create(&given["challenge"]);
    let form = json!({ "code": code, "name": name, "passkey": passkey, "app": true });
    call(server, "", Method::POST, INVITATION, form).await
}

async fn sign_in_with(server: &Server, key: &Key) -> Answer {
    let challenge = "/api/v1/passkeys/challenge";
    let given = call(server, "", Method::POST, challenge, json!({})).await.json();
    let form = json!({ "passkey": key.get(&given["challenge"]) });
    call(server, "", Method::POST, SESSION, form).await
}

/// Neither used nor wrong nor too old: the three have the same answer.
async fn works(server: &Server, code: &str) -> bool {
    let seen = look(server, code).await;
    if seen.status == StatusCode::OK {
        return true;
    }
    assert_eq!(seen.status, StatusCode::NOT_FOUND);
    assert_eq!(seen.json(), json!({ "error": "not found" }));
    let accepted = accept(server, code, "Nobody Yet").await;
    assert_eq!(accepted.status, StatusCode::NOT_FOUND);
    assert_eq!(accepted.json(), json!({ "error": "not found" }));
    false
}

async fn change(server: &Server, sql: &'static str) {
    server.app.db.write(move |t| Ok(t.execute_batch(sql)?)).await.unwrap();
}

/// Those that are kept, whether they work or not.
async fn left(server: &Server) -> i64 {
    let sql = "select count(*) from invitation";
    server.app.db.read(move |c| Ok(c.query_row(sql, [], |row| row.get(0))?)).await.unwrap()
}

async fn waiting(server: &Server) -> Vec<Value> {
    let list = as_admin(server, Method::GET, INVITATIONS, json!({})).await;
    list.json().as_array().unwrap().clone()
}

async fn me(server: &Server, token: &Value) -> Answer {
    call(server, token.as_str().unwrap(), Method::GET, "/api/v1/me", json!({})).await
}

#[tokio::test]
async fn an_invitation_makes_one_listener() {
    let server = Server::start().await;
    let made = as_admin(&server, Method::POST, INVITATIONS, json!({ "name": " Zoé " })).await;
    assert_eq!(made.status, StatusCode::CREATED);
    let mut line = made.json();
    let code = line.as_object_mut().unwrap().remove("code").unwrap();
    let code = code.as_str().unwrap();
    assert_eq!(code.len(), 43, "32 bytes");
    let created_at = line["created_at"].as_i64().unwrap();
    let expected = json!({
        "id": 1, "name": "Zoé", "user": null, "from": "admin", "created_at": created_at,
        "expires_at": created_at + 7 * DAY,
    });
    assert_eq!(line, expected);
    assert_eq!(waiting(&server).await, [line], "without the code");

    let seen = look(&server, code).await.json();
    let expected = json!({
        "from": "admin", "name": "Zoé", "account": false, "expires_at": created_at + 7 * DAY,
    });
    assert_eq!(seen, expected);

    // The name of the invitation is only a proposal. It is never an administrator.
    let form = json!({
        "code": code, "name": "Zoé M.", "password": PASSWORD, "device": "Phone", "app": true,
        "role": "admin",
    });
    let answer = call(&server, "", Method::POST, INVITATION, form).await;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    let user = json!({ "id": 3, "name": "Zoé M.", "role": "listener", "has_password": true });
    assert_eq!(answer.json()["user"], user);
    assert_eq!(me(&server, &answer.json()["token"]).await.json(), user);
    assert!(!answer.headers.contains_key("set-cookie"), "it is an application");
    let form = json!({ "name": "zoe m", "password": PASSWORD });
    assert_eq!(call(&server, "", Method::POST, SESSION, form).await.status, StatusCode::OK);
    assert!(!works(&server, code).await, "once");
    assert!(waiting(&server).await.is_empty());

    let code = invite(&server, json!({ "name": "" })).await;
    assert_eq!(look(&server, &code).await.json()["name"], "");
    let key = Key::new(ED25519);
    let answer = accept_with(&server, &code, "Max", &key).await;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    let user = json!({ "id": 4, "name": "Max", "role": "listener", "has_password": false });
    assert_eq!(answer.json()["user"], user);
    assert_eq!(sign_in_with(&server, &key).await.json()["user"], user);
}

#[tokio::test]
async fn an_invitation_that_fails_still_works() {
    let server = Server::start().await;
    let code = invite(&server, json!({ "name": "Zoé" })).await;
    let taken = accept(&server, &code, "LISTENER").await;
    assert_eq!(taken.status, StatusCode::CONFLICT);
    // The key was made already: the page sends the same one again with another name.
    let key = Key::new(ED25519);
    let challenge = "/api/v1/passkeys/challenge";
    let given = call(&server, "", Method::POST, challenge, json!({})).await.json();
    let passkey = key.create(&given["challenge"]);
    let with = |name: &str, passkey: &Value| {
        let form = json!({ "code": code, "name": name, "passkey": passkey });
        let server = &server;
        async move { call(server, "", Method::POST, INVITATION, form).await.status }
    };
    let mut wrong = passkey.clone();
    wrong["algorithm"] = json!(-7);
    for (name, passkey, status) in [
        ("listener", &passkey, StatusCode::CONFLICT),
        ("", &passkey, StatusCode::BAD_REQUEST),
        (&"a".repeat(65), &passkey, StatusCode::BAD_REQUEST),
        ("Zoé", &wrong, StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(with(name, passkey).await, status, "{name}");
    }
    for form in [
        json!({ "code": code, "name": "Zoé" }),
        json!({ "code": code, "name": "Zoé", "password": PASSWORD, "passkey": passkey }),
        json!({ "code": code, "name": "Zoé", "password": "short" }),
        json!({ "code": code, "name": "Zoé", "password": "" }),
    ] {
        let answer = call(&server, "", Method::POST, INVITATION, form).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    }
    let (_, users) = server.call(&server.admin, Method::GET, "/api/v1/users", None).await;
    assert_eq!(users.as_array().unwrap().len(), 2);
    assert_eq!(with("Zoé", &passkey).await, StatusCode::OK);
    assert!(!works(&server, &code).await);
}

#[tokio::test]
async fn two_people_cannot_use_one_invitation() {
    let server = Server::start().await;
    let names = ["Ada", "Ben", "Cleo", "Dan"];
    let code = invite(&server, json!({ "name": "" })).await;
    let answers = join_all(names.map(|name| accept(&server, &code, name))).await;
    let mut statuses: Vec<_> = answers.iter().map(|answer| answer.status).collect();
    statuses.sort();
    let late = StatusCode::NOT_FOUND;
    assert_eq!(statuses, [StatusCode::OK, late, late, late]);

    let code = invite(&server, json!({ "user": LISTENER })).await;
    let keys = [(); 3].map(|()| Key::new(ED25519));
    let answers = keys.iter().map(|key| accept_with(&server, &code, "", key));
    let answers = join_all(answers).await;
    assert_eq!(answers.iter().filter(|answer| answer.status == StatusCode::OK).count(), 1);
    let (_, users) = server.call(&server.admin, Method::GET, "/api/v1/users", None).await;
    assert_eq!(users.as_array().unwrap().len(), 3);
    assert_eq!(users.as_array().unwrap()[2]["passkeys"], json!(1), "{users}");
}

#[tokio::test]
async fn a_code_that_is_not_one_is_not_found() {
    let server = Server::start().await;
    let code = invite(&server, json!({ "name": "" })).await;
    let hash = encode(&Sha256::digest(&code));
    for wrong in ["", " ", "null", &code[..42], &format!("{code}="), &code.to_lowercase(), &hash] {
        assert!(!works(&server, wrong).await, "{wrong}");
    }
    assert!(works(&server, &code).await);
    change(&server, "update invitation set expires_at = unixepoch() * 1000").await;
    assert!(!works(&server, &code).await, "too old");
    assert!(waiting(&server).await.is_empty());
    let long = look(&server, &"a".repeat(20_000)).await;
    assert_eq!(long.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn an_invitation_opens_an_account_again() {
    let server = Server::start().await;
    let made = as_admin(&server, Method::POST, INVITATIONS, json!({ "user": LISTENER })).await;
    let line = made.json();
    assert_eq!((&line["user"], &line["name"]), (&json!(LISTENER), &json!("listener")));
    let first = line["code"].as_str().unwrap().to_owned();
    // The next one takes its place.
    let code = invite(&server, json!({ "user": LISTENER })).await;
    assert!(!works(&server, &first).await);
    assert_eq!(waiting(&server).await.len(), 1);
    let of_admin = invite(&server, json!({ "user": ADMIN })).await;
    assert!(works(&server, &code).await && works(&server, &of_admin).await);

    let seen = look(&server, &code).await.json();
    assert_eq!((&seen["name"], &seen["account"]), (&json!("listener"), &json!(true)));
    // The name that is sent is not read, not even when it is one of somebody else.
    let answer = accept(&server, &code, "admin").await;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    let user = json!({ "id": 2, "name": "listener", "role": "listener", "has_password": true });
    assert_eq!(answer.json()["user"], user);
    let old = call(&server, &server.listener, Method::GET, "/api/v1/me", json!({})).await;
    assert_eq!(old.status, StatusCode::UNAUTHORIZED, "whoever was there is out");
    assert_eq!(me(&server, &answer.json()["token"]).await.json(), user);
    let form = json!({ "name": "listener", "password": PASSWORD });
    assert_eq!(call(&server, "", Method::POST, SESSION, form).await.status, StatusCode::OK);

    // The other accounts keep what they have.
    assert!(works(&server, &of_admin).await);
    let answer = accept_with(&server, &of_admin, "", &Key::new(ED25519)).await;
    let admin = json!({ "id": 1, "name": "admin", "role": "admin", "has_password": false });
    assert_eq!(answer.json()["user"], admin, "it changes no role");
}

/// Somebody lost their way in, or somebody else took it: nobody can tell which.
#[tokio::test]
async fn a_new_way_in_leaves_nothing_of_the_old_ones() {
    let server = Server::start().await;
    let with_password = async |password: &str| {
        let form = json!({ "name": "listener", "password": password });
        call(&server, "", Method::POST, SESSION, form).await.status
    };
    let (first, second, of_admin) = (Key::new(ED25519), Key::new(ED25519), Key::new(ED25519));
    let code = invite(&server, json!({ "user": ADMIN })).await;
    let admin = accept_with(&server, &code, "", &of_admin).await.json();
    let admin = admin["token"].as_str().unwrap();
    let invite = async || {
        let made = call(&server, admin, Method::POST, INVITATIONS, json!({ "user": LISTENER }));
        made.await.json()["code"].as_str().unwrap().to_owned()
    };

    let token = accept_with(&server, &invite().await, "", &first).await.json()["token"].clone();
    assert_eq!(sign_in_with(&server, &first).await.status, StatusCode::OK);
    // A key, then a password.
    let answer = accept(&server, &invite().await, "").await;
    assert_eq!(answer.json()["user"]["has_password"], true);
    assert_eq!(me(&server, &token).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(sign_in_with(&server, &first).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(with_password(PASSWORD).await, StatusCode::OK);

    // One that fails takes nothing away: this key is the one of somebody else.
    let code = invite().await;
    let known = accept_with(&server, &code, "", &of_admin).await;
    assert_eq!((known.status, &known.json()["reason"]), (StatusCode::CONFLICT, &json!("known")));
    assert_eq!(me(&server, &answer.json()["token"]).await.status, StatusCode::OK);
    assert_eq!(with_password(PASSWORD).await, StatusCode::OK);

    // A password, then a key.
    let last = accept_with(&server, &code, "", &second).await;
    let user = json!({ "id": 2, "name": "listener", "role": "listener", "has_password": false });
    assert_eq!(last.json()["user"], user);
    assert_eq!(me(&server, &answer.json()["token"]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(with_password(PASSWORD).await, StatusCode::UNAUTHORIZED);
    assert_eq!(sign_in_with(&server, &second).await.json()["user"], user);
    assert_eq!(sign_in_with(&server, &of_admin).await.status, StatusCode::OK, "nobody else");
}

/// The code still works then. Whoever has one could keep all the places where a password
/// waits, as long as they want.
#[tokio::test]
async fn a_name_that_is_taken_is_said_before_the_password_is_hashed() {
    let server = Server::start().await;
    let code = invite(&server, json!({ "name": "Max" })).await;
    let many = join_all((0..40).map(|_| accept(&server, &code, "listener"))).await;
    for answer in many {
        assert_eq!(answer.status, StatusCode::CONFLICT, "{}", answer.json());
    }
    assert!(works(&server, &code).await);
}

/// The one who shows it may have opened it on their own device first.
#[tokio::test]
async fn an_invitation_ends_the_session_of_the_device_that_uses_it() {
    let server = Server::start().await;
    let cookie = format!("chapiton={}", server.admin);
    let headers = [("host", "books.example.org"), ("origin", ORIGIN), ("cookie", cookie.as_str())];
    let known = Key::new(ED25519);
    let first = invite(&server, json!({ "name": "Max" })).await;
    assert_eq!(accept_with(&server, &first, "Max", &known).await.status, StatusCode::OK);
    let admin = json!(server.admin);

    let of_app = invite(&server, json!({ "name": "Nina" })).await;
    let code = invite(&server, json!({ "name": "Zoé" })).await;
    let uri = "/api/v1/passkeys/challenge";
    let given = call(&server, "", Method::POST, uri, json!({})).await.json();
    let passkey = known.create(&given["challenge"]);
    let form = json!({ "code": code, "name": "Zoé", "passkey": passkey });
    let refused = server.send(Method::POST, INVITATION, &headers, Some(form)).await;
    assert_eq!(refused.json()["reason"], "known");
    assert_eq!(me(&server, &admin).await.status, StatusCode::OK, "nobody came in");

    // An application says who it is each time, and may hold two accounts.
    let form = json!({ "code": of_app, "name": "Nina", "password": PASSWORD, "app": true });
    let answer = server.send(Method::POST, INVITATION, &headers, Some(form)).await;
    assert_eq!(me(&server, &answer.json()["token"]).await.json()["name"], "Nina");
    assert_eq!(me(&server, &admin).await.status, StatusCode::OK, "its cookie is still the same");

    let form = json!({ "code": code, "name": "Zoé", "password": PASSWORD });
    let answer = server.send(Method::POST, INVITATION, &headers, Some(form)).await;
    assert_eq!(answer.json()["token"], Value::Null);
    assert_eq!(me(&server, &json!(answer.cookie())).await.json()["name"], "Zoé");
    assert_eq!(me(&server, &admin).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(me(&server, &json!(server.listener)).await.status, StatusCode::OK);
}

/// It was made for somebody who could do less.
#[tokio::test]
async fn an_invitation_does_not_open_an_account_that_became_an_administrator() {
    let server = Server::start().await;
    let uri = format!("/api/v1/users/{LISTENER}");
    let role = async |role: &str| {
        let answer = as_admin(&server, Method::PATCH, &uri, json!({ "role": role })).await;
        assert_eq!(answer.status, StatusCode::OK);
    };
    let code = invite(&server, json!({ "user": LISTENER })).await;
    role("admin").await;
    assert!(!works(&server, &code).await);
    let code = invite(&server, json!({ "user": LISTENER })).await;
    role("admin").await;
    assert!(works(&server, &code).await, "they were one when it was made");
    role("listener").await;
    assert!(works(&server, &code).await, "it opens less than it did");
}

/// Whoever took the account of an administrator may have made some, to come back.
#[tokio::test]
async fn the_invitations_of_an_account_end_with_its_old_way_in() {
    let server = Server::start().await;
    let other = format!("/api/v1/users/{LISTENER}");
    let promote = json!({ "role": "admin" });
    assert_eq!(as_admin(&server, Method::PATCH, &other, promote).await.status, StatusCode::OK);
    let of_other = async |token: &str| {
        let made = call(&server, token, Method::POST, INVITATIONS, json!({ "name": "Max" })).await;
        made.json()["code"].as_str().unwrap().to_owned()
    };
    let own_password = async |token: &str, body: Value| {
        let answer = call(&server, token, Method::POST, "/api/v1/me/password", body).await;
        assert_eq!(answer.status, StatusCode::NO_CONTENT, "{:?}", answer.json());
    };
    let of_admin = invite(&server, json!({ "name": "Zoé" })).await;

    // A first password replaces nothing. But the message that waits for this account is of no use
    // any more, and whoever finds it later has nothing.
    let (code, waits) =
        (of_other(&server.listener).await, invite(&server, json!({ "user": LISTENER })).await);
    own_password(&server.listener, json!({ "new": PASSWORD })).await;
    assert!(works(&server, &code).await);
    assert!(!works(&server, &waits).await);
    own_password(&server.listener, json!({ "current": PASSWORD, "new": "another one" })).await;
    assert!(!works(&server, &code).await, "a password after another one");

    let code = of_other(&server.listener).await;
    let given = json!({ "password": PASSWORD });
    assert_eq!(as_admin(&server, Method::PATCH, &other, given).await.status, StatusCode::OK);
    assert!(!works(&server, &code).await, "a password from an administrator");

    // Opened again with a key, first when it had a password, then when it had none.
    let form = json!({ "name": "listener", "password": PASSWORD, "app": true });
    let mut token = call(&server, "", Method::POST, SESSION, form).await.json()["token"].clone();
    for what in ["with a password", "without a password"] {
        let code = of_other(token.as_str().unwrap()).await;
        assert!(works(&server, &code).await);
        let again = invite(&server, json!({ "user": LISTENER })).await;
        token = accept_with(&server, &again, "", &Key::new(ED25519)).await.json()["token"].clone();
        assert!(!works(&server, &code).await, "{what}");
    }
    assert!(works(&server, &of_admin).await, "those of the others stay");
}

/// Somebody who finds the page of an administrator open could keep a way in.
#[tokio::test]
async fn an_invitation_for_an_account_needs_a_recent_proof() {
    let server = Server::start().await;
    change(&server, "update session set proved_at = 0").await;
    let refused = as_admin(&server, Method::POST, INVITATIONS, json!({ "user": LISTENER })).await;
    assert_eq!(
        (refused.status, &refused.json()["reason"]),
        (StatusCode::FORBIDDEN, &json!("proof"))
    );
    invite(&server, json!({ "name": "Max" })).await;
    assert_eq!(waiting(&server).await.len(), 1);
    change(&server, "update session set proved_at = unixepoch() * 1000 where user_id = 1").await;
    invite(&server, json!({ "user": LISTENER })).await;
}

#[tokio::test]
async fn an_invitation_never_opens_a_closed_account() {
    let server = Server::start().await;
    let uri = format!("/api/v1/users/{LISTENER}");
    let set = async |disabled: bool| {
        let body = json!({ "disabled": disabled });
        assert_eq!(as_admin(&server, Method::PATCH, &uri, body).await.status, StatusCode::OK);
    };
    let code = invite(&server, json!({ "user": LISTENER })).await;
    set(true).await;
    assert!(!works(&server, &code).await);
    let refused = as_admin(&server, Method::POST, INVITATIONS, json!({ "user": LISTENER })).await;
    assert_eq!(refused.status, StatusCode::CONFLICT);
    set(false).await;
    assert!(!works(&server, &code).await, "it does not come back");

    // The account got a password in another way: whoever finds the old message has nothing.
    let code = invite(&server, json!({ "user": LISTENER })).await;
    let role = json!({ "role": "listener", "name": "Listener" });
    assert_eq!(as_admin(&server, Method::PATCH, &uri, role).await.status, StatusCode::OK);
    assert!(works(&server, &code).await, "this change says nothing of it");
    let password = json!({ "password": PASSWORD });
    assert_eq!(as_admin(&server, Method::PATCH, &uri, password).await.status, StatusCode::OK);
    assert!(!works(&server, &code).await);

    let code = invite(&server, json!({ "user": LISTENER })).await;
    let removed = as_admin(&server, Method::DELETE, &uri, json!({})).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    assert!(!works(&server, &code).await);
    let absent = as_admin(&server, Method::POST, INVITATIONS, json!({ "user": LISTENER })).await;
    assert_eq!(absent.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_invitation_ends_with_the_administrator_who_made_it() {
    let server = Server::start().await;
    let uri = format!("/api/v1/users/{LISTENER}");
    let patch = async |body: Value| {
        assert_eq!(as_admin(&server, Method::PATCH, &uri, body).await.status, StatusCode::OK);
    };
    let of_admin = invite(&server, json!({ "name": "Zoé" })).await;
    let new = async || {
        patch(json!({ "role": "admin", "disabled": false, "password": PASSWORD })).await;
        let form = json!({ "name": "listener", "password": PASSWORD, "app": true });
        let token = call(&server, "", Method::POST, SESSION, form).await.json();
        let token = token["token"].as_str().unwrap().to_owned();
        let body = json!({ "name": "Max" });
        let made = call(&server, &token, Method::POST, INVITATIONS, body).await.json();
        assert_eq!(made["from"], "listener");
        let code = made["code"].as_str().unwrap().to_owned();
        assert!(works(&server, &code).await);
        code
    };
    for (change, back) in [
        (json!({ "disabled": true }), json!({ "disabled": false })),
        (json!({ "role": "listener" }), json!({ "role": "admin" })),
    ] {
        let code = new().await;
        patch(change.clone()).await;
        assert!(!works(&server, &code).await, "{change}");
        patch(back).await;
        assert!(!works(&server, &code).await, "{change}, then back");
    }
    let code = new().await;
    let removed = as_admin(&server, Method::DELETE, &uri, json!({})).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
    assert!(!works(&server, &code).await);
    assert!(works(&server, &of_admin).await, "those of the others stay");
    assert_eq!(left(&server).await, 1, "and nothing is kept of the others");
}

/// The request is allowed, then waits behind the change that takes the rights away.
#[tokio::test]
async fn an_invitation_that_comes_too_late_is_not_made() {
    for change in [
        "update user set disabled = 1 where id = 1",
        "update user set role = 'listener' where id = 1",
        "delete from session where user_id = 1",
    ] {
        let server = Server::start().await;
        let (started, has_started) = tokio::sync::oneshot::channel();
        let (go_on, may_go_on) = std::sync::mpsc::channel();
        let changed = server.app.db.write(move |t| {
            started.send(()).unwrap();
            may_go_on.recv().unwrap();
            Ok(t.execute(change, [])?)
        });
        let late = async {
            has_started.await.unwrap();
            let request = as_admin(&server, Method::POST, INVITATIONS, json!({ "name": "Max" }));
            // The request reads who asks, then waits for the change. It is the first of these
            // readers.
            let readers = async {
                for _ in 0..100 {
                    left(&server).await;
                }
                go_on.send(()).unwrap();
            };
            tokio::join!(request, readers).0
        };
        let (changed, late) = tokio::join!(changed, late);
        assert_eq!((changed.unwrap(), late.status), (1, StatusCode::FORBIDDEN), "{change}");
        assert_eq!(left(&server).await, 0);
    }
}

#[tokio::test]
async fn an_administrator_takes_an_invitation_back() {
    let server = Server::start().await;
    let code = invite(&server, json!({ "name": "" })).await;
    let uri = format!("{INVITATIONS}/{}", waiting(&server).await[0]["id"]);
    for status in [StatusCode::NO_CONTENT, StatusCode::NOT_FOUND] {
        assert_eq!(as_admin(&server, Method::DELETE, &uri, json!({})).await.status, status);
    }
    assert!(!works(&server, &code).await);

    let long = "a".repeat(65);
    for body in [
        json!({}),
        json!({ "name": "Zoé", "user": LISTENER }),
        json!({ "name": long }),
        json!({ "name": null }),
    ] {
        let answer = as_admin(&server, Method::POST, INVITATIONS, body).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn two_hundred_invitations_are_enough() {
    let server = Server::start().await;
    change(
        &server,
        "with recursive n (i) as (select 1 union all select i + 1 from n where i < 200)
         insert into invitation (code_hash, created_by, created_at, expires_at)
             select randomblob(32), 1, 0, 9e15 from n",
    )
    .await;
    assert_eq!(waiting(&server).await.len(), 200);
    let full = as_admin(&server, Method::POST, INVITATIONS, json!({ "name": "" })).await;
    assert_eq!((full.status, &full.json()["reason"]), (StatusCode::CONFLICT, &json!("too_many")));
    // Those that are too old leave their place.
    change(&server, "update invitation set expires_at = 5 where id = 7").await;
    invite(&server, json!({ "name": "" })).await;
    assert_eq!(waiting(&server).await.len(), 200);
}

/// One that was used since the backup would work a second time.
#[tokio::test]
async fn a_backup_has_no_invitation() {
    let server = Server::start().await;
    let code = invite(&server, json!({ "name": "Une amie de Strasbourg" })).await;
    let backups = "/api/v1/backups";
    let saved = as_admin(&server, Method::POST, backups, json!({})).await.json();
    let file = server.dir.path().join("backups").join(saved["name"].as_str().unwrap());
    let bytes = std::fs::read(&file).unwrap();
    let hash = Sha256::digest(&code);
    let contains = |text: &[u8]| bytes.windows(text.len()).any(|part| part == text);
    assert!(contains(b"listener") && !contains(b"Une amie") && !contains(&hash));

    // One that somebody put there by hand.
    let forged = rusqlite::Connection::open(&file).unwrap();
    let row = "insert into invitation (code_hash, created_by, created_at, expires_at)
                   values (?1, 1, 0, 9e15)";
    forged.execute(row, [hash.to_vec()]).unwrap();
    forged.close().unwrap();
    assert!(works(&server, &code).await);
    let uri = format!("{backups}/{}/restore", saved["name"].as_str().unwrap());
    let restored = as_admin(&server, Method::POST, &uri, json!({})).await;
    assert_eq!(restored.status, StatusCode::OK, "{:?}", restored.json());
    assert!(!works(&server, &code).await);
}

/// Stopped also when a test fails.
struct Program(std::process::Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The log may be read by more people than the invitation is for.
#[test]
fn the_log_has_no_name_and_no_code() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        process::{Command, Stdio},
    };
    let dir = tempfile::TempDir::new().unwrap();
    let server = Command::new(env!("CARGO_BIN_EXE_chapiton"))
        .env("CHAPITON_DATA", dir.path())
        .env("CHAPITON_LISTEN", "127.0.0.1:0")
        .env("CHAPITON_LOG", "trace")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut server = Program(server);
    let mut output = BufReader::new(server.0.stdout.take().unwrap());
    let mut log = String::new();
    while !log.contains("enter this code") {
        assert_ne!(output.read_line(&mut log).unwrap(), 0, "{log}");
    }
    let address = log.split("address=").nth(1).unwrap().split_whitespace().next().unwrap();
    let address = address.to_owned();
    let setup = log.split("enter this code: ").nth(1).unwrap().trim().to_owned();
    let post = |uri: &str, token: &str, body: Value| -> Value {
        let body = body.to_string();
        let mut client = TcpStream::connect(&address).unwrap();
        write!(
            client,
            "POST /api/v1{uri} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
             Content-Type: application/json\r\nAuthorization: Bearer {token}\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        serde_json::from_str(answer.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    };
    let form = json!({ "code": setup, "name": "Admina", "password": PASSWORD, "app": true });
    let admin = post("/setup", "", form)["token"].as_str().unwrap().to_owned();
    let code = post("/invitations", &admin, json!({ "name": "Zorglub" }))["code"].clone();
    post("/invitation/look", "", json!({ "code": code }));
    let form = json!({ "code": code, "name": "Zorglub", "password": PASSWORD });
    assert_eq!(post("/invitation", "", form.clone())["user"]["name"], "Zorglub");
    assert_eq!(post("/invitation", "", form)["error"], "not found");
    let pid = server.0.id().to_string();
    assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
    server.0.wait().unwrap();
    output.read_to_string(&mut log).unwrap();
    assert!(log.contains("an invitation was used"), "{log}");
    for secret in ["Zorglub", "Admina", code.as_str().unwrap(), PASSWORD, &admin] {
        assert!(!log.contains(secret), "{secret} is in the log: {log}");
    }
}
