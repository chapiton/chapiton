//! A server with two accounts, for the tests. Each test file uses a part of it.
#![allow(dead_code, clippy::unwrap_used)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use axum::{
    Router,
    body::{Body, Bytes},
    http::{HeaderMap, Method, Request, StatusCode},
};
use chapiton::{
    accounts::{self, Role},
    app::App,
    db::Db,
    http,
};
use http_body_util::BodyExt;
use rusqlite::Connection;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

pub const ADMIN: i64 = 1;
pub const LISTENER: i64 = 2;

/// Each table whose numbers can be used to change or to play something, and a
/// new row of it. They belong to the listener, to the library 1 and to the book 1.
pub const NUMBERED: [(&str, &str); 14] = [
    ("bookmark", "(user_id, item_id, position_ms, created_at) values (2, 1, 1, 0)"),
    (
        "file",
        "(item_id, position, path, size, modified_at, start_ms, duration_ms, mime)
         values (1, 9, 'new.mp3', 0, 0, 0, 0, 'audio/mpeg')",
    ),
    ("item", "(library_id, title, sort_title, added_at) values (1, 'Nouveau', 'nouveau', 0)"),
    ("job", "(kind, run_at, created_at) values ('new', 0, 0)"),
    ("library", "(name, created_at) values ('Contes', 0)"),
    ("library_folder", "(library_id, path) values (1, '/contes')"),
    ("list", "(user_id, name, created_at, updated_at) values (2, 'Pour demain', 0, 0)"),
    (
        "request",
        "(asin, title, match_key, metadata, created_at, updated_at) values ('', '', '', '', 0, 0)",
    ),
    (
        "download",
        "(request_id, program, release_key, title, state, seen_at, moved_at, created_at)
         values ((select max(id) from request), 'torbox', '', '', 'done', 0, 0, 0)",
    ),
    ("kept_files", "(title, folder, reason, created_at) values ('Contes', '/contes', 'unused', 0)"),
    (
        "session",
        "(token_hash, user_id, created_at, last_seen_at, expires_at) values (x'00', 2, 0, 0, 0)",
    ),
    (
        "passkey",
        "(user_id, credential_id, public_key, algorithm, origin, handle, name, created_at)
         values (2, x'00', x'00', -8, '', x'00', '', 0)",
    ),
    ("invitation", "(code_hash, created_by, created_at, expires_at) values (x'00', 1, 0, 0)"),
    ("user", "(name, key, password, role, created_at) values ('Nina', 'nina', '', 'listener', 0)"),
];

/// Adds one row to each of these tables, and returns their numbers.
pub fn one_of_each(connection: &Connection) -> rusqlite::Result<Vec<i64>> {
    let add = |(table, row)| {
        let sql = format!("insert into {table} {row} returning id");
        connection.query_row(&sql, [], |row| row.get(0))
    };
    NUMBERED.into_iter().map(add).collect()
}

/// One that the code names, such as "/items/{id}".
pub struct Address {
    pub path: String,
    /// Those that have a handler.
    pub methods: Vec<Method>,
    /// It is written in "fn admin_routes".
    pub is_for_admins: bool,
}

/// All those of the API, read in the code: whoever adds one cannot forget a test
/// that goes through them.
pub fn addresses() -> Vec<Address> {
    let mut addresses = Vec::new();
    let mut folders = vec![concat!(env!("CARGO_MANIFEST_DIR"), "/src").into()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir::<PathBuf>(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() { folders.push(path) } else { read_addresses(&path, &mut addresses) }
        }
    }
    addresses
}

fn read_addresses(file: &Path, addresses: &mut Vec<Address>) {
    let methods = [Method::GET, Method::POST, Method::PUT, Method::PATCH, Method::DELETE];
    let code = fs::read_to_string(file).unwrap();
    let admin = code.find("pub fn admin_routes").unwrap_or(code.len());
    let admin = admin..admin + code[admin..].find("\n}\n").unwrap_or(0);
    for (at, start) in code.match_indices(".route(") {
        let route = code[at + start.len()..].split(start).next().unwrap();
        let route = route.split("\n}\n").next().unwrap();
        let path = route.trim_start().trim_start_matches('"').split('"').next().unwrap();
        if !path.starts_with('/') || path.starts_with("/api") || path == "/healthcheck" {
            continue;
        }
        let has = |method: &&Method| {
            let name = format!("{}(", method.as_str().to_lowercase());
            let is_whole = |at| !route[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            route.match_indices(&name).any(|(at, _)| is_whole(at))
        };
        let methods: Vec<_> = methods.iter().filter(has).cloned().collect();
        assert!(!methods.is_empty(), "no method is read in {route}");
        let is_for_admins = admin.contains(&at);
        addresses.push(Address { path: path.to_owned(), methods, is_for_admins });
    }
}

pub struct Server {
    pub app: App,
    /// Tokens of the two accounts.
    pub admin: String,
    pub listener: String,
    router: Router,
    /// Holds the database, and any file that a test needs.
    pub dir: TempDir,
}

pub struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Answer {
    /// `Null` when the answer is not JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    /// The token that a page gets, which only its browser sees.
    pub fn cookie(&self) -> &str {
        let cookie = self.headers["set-cookie"].to_str().unwrap();
        assert!(cookie.contains("; HttpOnly; SameSite=Lax"), "{cookie}");
        cookie.split(';').next().unwrap().strip_prefix("chapiton=").unwrap()
    }
}

impl Server {
    /// With an administrator called "admin" and a listener called "listener",
    /// who cannot sign in with a password.
    pub async fn start() -> Self {
        let server = Self::empty();
        let (admin, listener) = server
            .app
            .db
            .write(|t| {
                let admin = accounts::create_user(t, "admin", "", Role::Admin)?;
                let listener = accounts::create_user(t, "listener", "", Role::Listener)?;
                assert_eq!((admin, listener), (ADMIN, LISTENER));
                Ok((
                    accounts::create_session(t, admin, "test")?,
                    accounts::create_session(t, listener, "test")?,
                ))
            })
            .await
            .unwrap();
        Self { admin, listener, ..server }
    }

    /// As it is when it first starts: without any account.
    pub fn empty() -> Self {
        Self::on(TempDir::new().unwrap(), "test.db")
    }

    /// On a database of this folder, which may be there already.
    pub fn on(dir: TempDir, database: &str) -> Self {
        let app = App::new(Db::open(&dir.path().join(database)).unwrap().0, dir.path());
        let router = http::router(app.clone(), vec!["books.example.org".to_owned()]);
        Self { app, admin: String::new(), listener: String::new(), router, dir }
    }

    /// Sends exactly these headers, and a host if they have none.
    pub async fn send(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(uri);
        if !headers.iter().any(|(name, _)| *name == "host") {
            request = request.header("host", "127.0.0.1:7733");
        }
        if !headers.iter().any(|(name, _)| matches!(*name, "authorization" | "cookie")) {
            request = request.header("authorization", format!("Bearer {}", self.listener));
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = match body {
            Some(body) => request
                .header("content-type", "application/json")
                .body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        };
        let response = self.router.clone().oneshot(request.unwrap()).await.unwrap();
        let (parts, body) = response.into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        Answer { status: parts.status, headers: parts.headers, body }
    }

    /// As the listener.
    pub async fn get(&self, uri: &str) -> (StatusCode, Value) {
        let answer = self.send(Method::GET, uri, &[], None).await;
        (answer.status, answer.json())
    }

    /// As the account that has this token.
    pub async fn call(
        &self,
        token: &str,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let bearer = format!("Bearer {token}");
        let answer = self.send(method, uri, &[("authorization", &bearer)], body).await;
        (answer.status, answer.json())
    }
}
