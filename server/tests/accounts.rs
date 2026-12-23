#![allow(clippy::unwrap_used)]

mod common;

use std::convert::Infallible;

use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use chapiton::{
    Error,
    accounts::{self, Role},
    db::Db,
    http,
};
use common::{ADMIN, LISTENER, Server};
use futures_util::{future::join_all, stream};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const PASSWORD: &str = "correct horse";

fn credentials(name: &str, password: &str) -> Option<Value> {
    Some(json!({ "name": name, "password": password, "app": true }))
}

/// Without any account or cookie.
async fn anonymous(server: &Server, method: Method, uri: &str, body: Option<Value>) -> StatusCode {
    server.send(method, uri, &[("authorization", "")], body).await.status
}

/// Nobody may forget to protect a new address: this reads them in the code.
#[tokio::test]
async fn every_address_needs_an_account_and_some_an_administrator() {
    let server = Server::start().await;
    let public = ["/setup", "/session", "/passkeys/challenge", "/invitation", "/invitation/look"];
    let (mut checked, mut admin_only) = (0, 0);
    let methods = [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE];
    for file in walk(concat!(env!("CARGO_MANIFEST_DIR"), "/src")) {
        let code = std::fs::read_to_string(file).unwrap();
        // The routes of administrators are written in "fn admin_routes".
        let admin_part = code.split("pub fn admin_routes").nth(1).unwrap_or("");
        let admin_part = admin_part.split("\n}\n").next().unwrap_or("");
        // Each method that the text after ".route(" gives a handler to.
        let handled = |route: &str| {
            let route = route.split("\n}\n").next().unwrap_or("").to_owned();
            let has = move |method: &Method| {
                let name = format!("{}(", method.as_str().to_lowercase());
                route.match_indices(&name).any(|(at, _)| {
                    !route[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                })
            };
            methods.iter().filter(|method| has(method)).cloned().collect::<Vec<_>>()
        };
        let path_of = |route: &str| -> String {
            route.trim_start().trim_start_matches('"').split('"').next().unwrap().to_owned()
        };
        for route in admin_part.split(".route(").skip(1) {
            let uri = format!("/api/v1{}", path_of(route).replace(['{', '}'], ""));
            let handled = handled(route);
            assert!(!handled.is_empty(), "no method is read in {route}");
            for method in handled {
                let status = server.call(&server.listener, method.clone(), &uri, None).await.0;
                assert_eq!(status, StatusCode::FORBIDDEN, "listener: {method} {uri}");
                admin_only += 1;
            }
        }
        for route in code.split(".route(").skip(1) {
            let path = path_of(route);
            if !path.starts_with('/') || path.starts_with("/api") || path == "/healthcheck" {
                continue;
            }
            let uri = format!("/api/v1{}", path.replace(['{', '}'], ""));
            for method in &methods {
                let status = anonymous(&server, method.clone(), &uri, None).await;
                let refused = [StatusCode::UNAUTHORIZED, StatusCode::METHOD_NOT_ALLOWED];
                let open = public.contains(&path.as_str());
                assert!(open || refused.contains(&status), "{method} {uri}: {status}");
            }
            checked += 1;
        }
    }
    assert!(checked >= 20 && admin_only >= 8, "{checked} {admin_only}: the search is broken");
}

fn walk(folder: &str) -> Vec<std::path::PathBuf> {
    let (mut folders, mut files) = (vec![std::path::PathBuf::from(folder)], Vec::new());
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { folders.push(path) } else { files.push(path) }
        }
    }
    files
}

#[tokio::test]
async fn the_first_account_needs_the_code_of_the_log() {
    let server = Server::empty();
    let form = |code: &str| Some(json!({ "code": code, "name": "Zoé", "password": PASSWORD }));
    let setup = "/api/v1/setup";
    let state = server.send(Method::GET, setup, &[], None).await.json();
    assert_eq!(state["needed"], true);

    // Before the code exists nobody gets in.
    assert_eq!(anonymous(&server, Method::POST, setup, form("")).await, StatusCode::CONFLICT);
    let code = accounts::prepare_setup(&server.app).await.unwrap().unwrap();
    assert_eq!(
        anonymous(&server, Method::POST, setup, form("AAAA-AAAA")).await,
        StatusCode::BAD_REQUEST
    );
    // Typed by hand: in lower case and with a space.
    let typed = code.to_lowercase().replace('-', " ");
    let answer = server.send(Method::POST, setup, &[], form(&typed)).await;
    assert_eq!(answer.status, StatusCode::OK, "{:?}", answer.json());
    assert_eq!(answer.json()["user"]["role"], "admin");
    assert_eq!(answer.json()["token"], Value::Null, "only for the apps");
    let cookie = answer.headers["set-cookie"].to_str().unwrap();
    assert!(cookie.contains("HttpOnly") && cookie.contains("SameSite=Lax"), "{cookie}");

    let cookie = cookie.split(';').next().unwrap();
    let me = server.send(Method::GET, "/api/v1/me", &[("cookie", cookie)], None).await;
    assert_eq!(me.json(), json!({ "id": 1, "name": "Zoé", "role": "admin", "has_password": true }));

    assert_eq!(anonymous(&server, Method::POST, setup, form(&code)).await, StatusCode::CONFLICT);
    assert_eq!(accounts::prepare_setup(&server.app).await.unwrap(), None);
}

#[tokio::test]
async fn only_one_of_two_people_is_the_first() {
    let server = Server::empty();
    let code = accounts::prepare_setup(&server.app).await.unwrap().unwrap();
    let answers = join_all(["Ada", "Ben", "Cleo"].map(|name| {
        let form = json!({ "code": code, "name": name, "password": PASSWORD });
        anonymous(&server, Method::POST, "/api/v1/setup", Some(form))
    }));
    let mut answers = answers.await;
    answers.sort();
    assert_eq!(answers, [StatusCode::OK, StatusCode::CONFLICT, StatusCode::CONFLICT]);
    let count = "select count(*) from user";
    let count = server.app.db.read(|c| Ok(c.query_row(count, [], |row| row.get::<_, i64>(0))?));
    assert_eq!(count.await.unwrap(), 1);
}

/// The page checks the code alone, as its first step.
#[tokio::test]
async fn the_code_of_the_log_is_looked_at_before_the_rest() {
    let server = Server::empty();
    let code = accounts::prepare_setup(&server.app).await.unwrap().unwrap();
    let passkey = json!({
        "credential_id": "", "client_data": "", "authenticator_data": "", "public_key": "",
        "algorithm": 0, "name": "",
    });
    // Nothing of this is right, except the code of the last ones.
    let ways = [json!({}), json!({ "password": "" }), json!({ "passkey": passkey })];
    let send = async |code: &str, way: &Value| {
        let mut form = json!({ "code": code, "name": "" });
        form.as_object_mut().unwrap().extend(way.as_object().unwrap().clone());
        server.send(Method::POST, "/api/v1/setup", &[], Some(form)).await
    };
    for way in &ways {
        let wrong = send("AAAA-AAAA", way).await;
        assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
        let expected = json!({
            "error": "wrong code: it is in the log of the server", "reason": "wrong_code",
        });
        assert_eq!(wrong.json(), expected, "{way}");
        let right = send(&code, way).await;
        assert_eq!(right.status, StatusCode::BAD_REQUEST);
        assert_eq!(right.json(), json!({ "error": "a name has 1 to 64 characters" }), "{way}");
    }
    let mut statuses = Vec::new();
    for _ in 0..5 {
        statuses.push(send("AAAA-AAAA", &ways[0]).await.status);
    }
    assert_eq!(statuses[3..], [StatusCode::BAD_REQUEST, StatusCode::TOO_MANY_REQUESTS]);
}

/// The page goes back to its first screen when it reads this word, so nothing else may say it.
#[tokio::test]
async fn only_a_session_that_is_missing_or_ended_is_signed_out() {
    let server = Server::start().await;
    let me = async |headers: &[(&str, &str)]| {
        let answer = server.send(Method::GET, "/api/v1/me", headers, None).await;
        (answer.status, answer.json())
    };
    let bearer = format!("Bearer {}", server.listener);
    let expected = json!({ "error": "sign in first", "reason": "signed_out" });
    let signed_out = (StatusCode::UNAUTHORIZED, expected);
    for headers in
        [("authorization", ""), ("authorization", "Bearer no"), ("cookie", "chapiton=no")]
    {
        assert_eq!(me(&[headers]).await, signed_out, "{headers:?}");
    }
    assert_eq!(me(&[("authorization", &bearer)]).await.0, StatusCode::OK);
    let end = "update session set expires_at = 1";
    server.app.db.write(move |t| Ok(t.execute(end, [])?)).await.unwrap();
    assert_eq!(me(&[("authorization", &bearer)]).await, signed_out);

    let form = credentials("listener", "wrong password");
    let wrong = server.send(Method::POST, "/api/v1/session", &[], form).await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.json(), json!({ "error": "wrong name or password" }));
}

#[tokio::test]
async fn signing_in_and_out() {
    let server = Server::start().await;
    let users = "/api/v1/users";
    let new = json!({ "name": "Éloïse B.", "password": PASSWORD, "role": "listener" });
    let (status, created) =
        server.call(&server.admin, Method::POST, users, Some(new.clone())).await;
    assert_eq!((status, &created["name"]), (StatusCode::CREATED, &json!("Éloïse B.")));
    let (status, _) = server.call(&server.admin, Method::POST, users, Some(new)).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let session = "/api/v1/session";
    for (name, password) in [("eloise b", "wrong password"), ("nobody", PASSWORD), ("", "")] {
        let status = anonymous(&server, Method::POST, session, credentials(name, password)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{name}");
    }
    // Neither the case nor the accents of a name matter.
    let answer = server.send(Method::POST, session, &[], credentials("eloise b", PASSWORD)).await;
    let token = answer.json()["token"].as_str().unwrap().to_owned();
    let me = "/api/v1/me";
    assert_eq!(server.call(&token, Method::GET, me, None).await.0, StatusCode::OK);
    let out = server.call(&token, Method::DELETE, session, None).await.0;
    assert_eq!(out, StatusCode::NO_CONTENT);
    assert_eq!(server.call(&token, Method::GET, me, None).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn guessing_a_password_is_slowed_down() {
    let server = Server::start().await;
    let session = "/api/v1/session";
    let mut statuses = Vec::new();
    for _ in 0..11 {
        let form = credentials("admin", "wrong password");
        statuses.push(anonymous(&server, Method::POST, session, form).await);
    }
    assert!(statuses[..10].iter().all(|status| *status == StatusCode::UNAUTHORIZED));
    assert_eq!(statuses[10], StatusCode::TOO_MANY_REQUESTS);
    // Many at once are all counted. On another server: here both names may share a place.
    let other = Server::start().await;
    let tries = (0..12).map(|_| {
        anonymous(&other, Method::POST, session, credentials("listener", "wrong password"))
    });
    let statuses = futures_util::future::join_all(tries).await;
    let refused = statuses.iter().filter(|status| **status == StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.count(), 2, "{statuses:?}");
    // Other names still can, except the few that share a place, and trying
    // them does not free the first one.
    let mut others = Vec::new();
    for number in 0..20 {
        let form = credentials(&format!("name {number}"), "wrong password");
        others.push(anonymous(&server, Method::POST, session, form).await);
    }
    let accepted = others.iter().filter(|status| **status == StatusCode::UNAUTHORIZED);
    assert!(accepted.count() >= 15, "{others:?}");
    let form = credentials("admin", "wrong password");
    let status = anonymous(&server, Method::POST, session, form).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_new_password_signs_the_other_devices_out() {
    let server = Server::start().await;
    let user = format!("/api/v1/users/{LISTENER}");
    let set = |password: &str| Some(json!({ "password": password }));
    let (status, _) = server.call(&server.admin, Method::PATCH, &user, set(PASSWORD)).await;
    assert_eq!(status, StatusCode::OK);
    let me = "/api/v1/me";
    let old = server.call(&server.listener, Method::GET, me, None).await.0;
    assert_eq!(old, StatusCode::UNAUTHORIZED);

    let mut tokens = Vec::new();
    for _ in 0..2 {
        let form = credentials("listener", PASSWORD);
        let answer = server.send(Method::POST, "/api/v1/session", &[], form).await;
        tokens.push(answer.json()["token"].as_str().unwrap().to_owned());
    }
    let change = |current: &str| Some(json!({ "current": current, "new": "another one" }));
    let password = "/api/v1/me/password";
    let (status, _) = server.call(&tokens[0], Method::POST, password, change("no")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = server.call(&tokens[0], Method::POST, password, change(PASSWORD)).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(server.call(&tokens[0], Method::GET, me, None).await.0, StatusCode::OK);
    assert_eq!(server.call(&tokens[1], Method::GET, me, None).await.0, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_last_administrator_stays() {
    let server = Server::start().await;
    let admin = format!("/api/v1/users/{ADMIN}");
    let call = |method, body| server.call(&server.admin, method, &admin, body);
    for body in [json!({ "role": "listener" }), json!({ "disabled": true })] {
        assert_eq!(call(Method::PATCH, Some(body)).await.0, StatusCode::CONFLICT);
    }
    assert_eq!(call(Method::DELETE, None).await.0, StatusCode::CONFLICT);
    let (_, me) = server.call(&server.admin, Method::GET, "/api/v1/me", None).await;
    assert_eq!(me["role"], "admin");
}

/// Checking a password takes a while. Whoever knew the old one must not come in behind the change
/// that shuts them out, nor undo it.
#[tokio::test]
async fn a_password_that_was_replaced_meanwhile_opens_nothing() {
    let own = "/api/v1/me/password";
    for (uri, form) in [
        ("/api/v1/session", json!({ "name": "listener", "password": PASSWORD })),
        (own, json!({ "current": PASSWORD, "new": "another one" })),
    ] {
        let server = Server::start().await;
        let first = Some(json!({ "new": PASSWORD }));
        let set = server.call(&server.listener, Method::POST, own, first).await.0;
        assert_eq!(set, StatusCode::NO_CONTENT);
        let (started, has_started) = tokio::sync::oneshot::channel();
        let (go_on, may_go_on) = std::sync::mpsc::channel();
        let replaced = server.app.db.write(move |t| {
            started.send(()).unwrap();
            may_go_on.recv().unwrap();
            Ok(t.execute("update user set password = 'replaced' where id = 2", [])?)
        });
        let late = async {
            has_started.await.unwrap();
            // The old password is still right, then the request waits for the change.
            let request = server.call(&server.listener, Method::POST, uri, Some(form));
            // Passwords are checked one at a time, so the first one is done after these.
            let others = async {
                for _ in 0..3 {
                    let nobody = credentials("nobody", PASSWORD);
                    anonymous(&server, Method::POST, "/api/v1/session", nobody).await;
                }
                go_on.send(()).unwrap();
            };
            tokio::join!(request, others).0
        };
        let (replaced, (status, _)) = tokio::join!(replaced, late);
        assert_eq!((replaced.unwrap(), status), (1, StatusCode::UNAUTHORIZED), "{uri}");
        let left = "select password, (select count(*) from session where user_id = 2) from user
                        where id = 2";
        let read = |row: &rusqlite::Row| <(String, i64)>::try_from(row);
        let left = server.app.db.read(move |c| Ok(c.query_row(left, [], read)?)).await;
        assert_eq!(left.unwrap(), ("replaced".to_owned(), 1), "{uri}");
    }
}

/// A client sends the end of its request when it wants. Somebody who was an administrator when it
/// began could wait until their account is closed, and open it again.
#[tokio::test]
async fn an_administrator_who_lost_their_rights_meanwhile_changes_nothing() {
    let account = json!({ "name": "Zoé", "password": PASSWORD, "role": "listener" });
    let open_again = json!({ "role": "admin", "disabled": false });
    for lost in [
        "update user set role = 'listener' where id = 1",
        "update user set disabled = 1 where id = 1",
        "delete from session where user_id = 1",
    ] {
        for (method, uri, form) in [
            (Method::POST, "/api/v1/users", &account),
            (Method::PATCH, "/api/v1/users/1", &open_again),
        ] {
            let server = Server::start().await;
            let users = async || {
                let sql = "select count(*), sum(role = 'admin' and disabled = 0) from user";
                let read = |row: &rusqlite::Row| <(i64, i64)>::try_from(row);
                let read = server.app.db.read(move |c| Ok(c.query_row(sql, [], read)?));
                read.await.unwrap()
            };
            let (app, form) = (server.app.clone(), form.to_string());
            // The server only reads this once it let the request in.
            let late = stream::once(async move {
                app.db.write(move |t| Ok(t.execute(lost, [])?)).await.unwrap();
                Ok::<_, Infallible>(form)
            });
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header("host", "127.0.0.1")
                .header("authorization", format!("Bearer {}", server.admin))
                .header("content-type", "application/json")
                .body(Body::from_stream(late))
                .unwrap();
            let router = http::router(server.app.clone(), Vec::new());
            let answer = router.oneshot(request).await.unwrap();
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{lost}, {uri}");
            let body = answer.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(body, r#"{"error":"not allowed"}"#, "{lost}, {uri}");
            let left = i64::from(lost.starts_with("delete"));
            assert_eq!(users().await, (2, left), "{lost}, {uri}");
        }
    }
}

/// An address that is written later, and forgets to ask for it, still makes none.
#[tokio::test]
async fn only_the_first_administrator_is_made_without_a_proof() {
    let server = Server::start().await;
    let make = async |name: &'static str, role| {
        server.app.db.write(move |t| accounts::create_user(t, name, "", role)).await
    };
    assert!(matches!(make("Zoé", Role::Admin).await, Err(Error::Proof)));
    assert!(make("Max", Role::Listener).await.is_ok());
}

/// Trying names must not fill the memory.
#[tokio::test]
async fn long_names_and_long_requests_are_refused() {
    let server = Server::start().await;
    let session = "/api/v1/session";
    for (length, status) in
        [(65, StatusCode::UNAUTHORIZED), (20_000, StatusCode::PAYLOAD_TOO_LARGE)]
    {
        let form = credentials(&"a".repeat(length), PASSWORD);
        assert_eq!(anonymous(&server, Method::POST, session, form).await, status, "{length}");
    }
}

/// The browser sends the cookie by itself, whoever makes the request.
#[tokio::test]
async fn another_site_cannot_act_with_the_cookie() {
    let server = Server::start().await;
    let cookie = format!("a=b; chapiton={}", server.listener);
    let end = async |headers: &[(&str, &str)]| {
        let headers = [&[("cookie", cookie.as_str())], headers].concat();
        server.send(Method::DELETE, "/api/v1/me/sessions/99", &headers, None).await.status
    };
    for headers in [
        [("sec-fetch-site", "cross-site")],
        [("sec-fetch-site", "same-site")],
        [("origin", "https://evil.example")],
        [("origin", "null")],
    ] {
        assert_eq!(end(&headers).await, StatusCode::FORBIDDEN, "{headers:?}");
    }
    for headers in [[("sec-fetch-site", "same-origin")], [("origin", "http://127.0.0.1:7733")]] {
        assert_eq!(end(&headers).await, StatusCode::NOT_FOUND, "{headers:?}");
    }
}

#[tokio::test]
async fn a_lost_password_is_replaced_from_the_command_line() {
    let server = Server::start().await;
    let mut connection = Db::connect(&server.dir.path().join("test.db")).unwrap();
    assert!(accounts::reset_password(&mut connection, "nobody").is_err());
    let password = accounts::reset_password(&mut connection, "Admin").unwrap().password;
    let me = server.call(&server.admin, Method::GET, "/api/v1/me", None).await.0;
    assert_eq!(me, StatusCode::UNAUTHORIZED);
    let form = credentials("admin", &password);
    assert_eq!(anonymous(&server, Method::POST, "/api/v1/session", form).await, StatusCode::OK);
}
