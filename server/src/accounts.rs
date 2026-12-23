//! Who may use the server: accounts, sessions, and the first start.
//!
//! An account has a password, passkeys, or both. Without a password its hash is
//! an empty text, and no password is right.
//!
//! Every address of the API asks for a session, unless it is in
//! `public_routes`. Those of `admin_routes` also ask for an administrator.

use std::{
    hash::{BuildHasher, RandomState},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use argon2::{Argon2, PasswordHasher, PasswordVerifier, password_hash::phc::PasswordHash};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequestParts, Path, Request, State},
    http::{HeaderMap, StatusCode, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::{
    Error, Result,
    app::{App, now_ms},
    body, text,
};

mod invitations;
pub mod passkeys;
mod webauthn;

use webauthn::{Assertion, Challenges, NewPasskey, Object, Registered};

const COOKIE: &str = "chapiton";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Counted from the last use: a device in use never has to sign in again.
const SESSION_MS: i64 = 365 * DAY_MS;
/// How often the last use is written down.
const TOUCH_MS: i64 = 60 * 60 * 1000;
/// After somebody proved who they are, how long they are not asked again.
const PROOF_MS: i64 = 10 * 60 * 1000;

const MIN_PASSWORD: usize = 8;
/// Longer ones would only be a way to keep the server busy.
const MAX_PASSWORD: usize = 256;
const MAX_NAME: usize = 64;
/// Of a request that anyone can send.
const MAX_BODY: usize = 16 * 1024;

/// Wrong passwords accepted in a row for one name, then one try per `PAUSE`.
const TRIES: u32 = 10;
const PAUSE: Duration = Duration::from_secs(30);
/// After this long without a try, the count starts again.
const FORGET: Duration = Duration::from_secs(15 * 60);
const PLACES: usize = 1024;
/// People who may wait for a password at the same time, of each kind.
const WAITING: usize = 16;

/// No letter or digit that looks like another one.
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Listener,
}

impl Role {
    const fn name(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Listener => "listener",
        }
    }

    fn parse(name: &str) -> Self {
        if name == "admin" { Self::Admin } else { Self::Listener }
    }
}

/// The person who sends the request. A handler that takes it as an argument
/// gets the one that `require_user` found.
#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub role: Role,
    pub has_password: bool,
    #[serde(skip)]
    pub session: i64,
    /// The name of the device, given when it signed in.
    #[serde(skip)]
    pub device: String,
}

impl<S: Sync> FromRequestParts<S> for User {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self> {
        parts.extensions.get().cloned().ok_or(Error::Unauthorized)
    }
}

/// The same, with a recent proof that it is them. As an argument it comes before
/// the one that reads the body, so nobody sends a file for nothing.
pub(crate) struct Proven(pub User);

impl FromRequestParts<App> for Proven {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let user = User::from_request_parts(parts, app).await?;
        let session = user.session;
        app.db.read(move |connection| recent_proof(connection, session)).await?;
        Ok(Self(user))
    }
}

/// One kind of people: the wrong tries, counted by name, and those who wait.
///
/// A name falls in one of a fixed number of places, that nobody can predict:
/// trying many names can neither fill the memory nor make a count forgotten.
struct Tries {
    places: Mutex<Vec<(u32, Instant)>>,
    hasher: RandomState,
    waiting: Semaphore,
}

impl Default for Tries {
    fn default() -> Self {
        let places = Mutex::new(vec![(0, Instant::now()); PLACES]);
        Self { places, hasher: RandomState::new(), waiting: Semaphore::new(WAITING) }
    }
}

impl Tries {
    /// Counts a try before it is made, so that many at once are all counted.
    /// `forget` starts again from zero.
    fn count(&self, name: &str) -> Result<()> {
        self.at(name, |(count, last)| {
            if last.elapsed() > FORGET {
                *count = 0;
            }
            if *count >= TRIES && last.elapsed() < PAUSE {
                return Err(Error::TooManyTries);
            }
            (*count, *last) = (count.saturating_add(1), Instant::now());
            Ok(())
        })
    }

    fn forget(&self, name: &str) {
        self.at(name, |place| place.0 = 0);
    }

    fn at<T>(&self, name: &str, work: impl FnOnce(&mut (u32, Instant)) -> T) -> T {
        let place = self.hasher.hash_one(name) as usize % PLACES;
        work(&mut self.places.lock().unwrap_or_else(PoisonError::into_inner)[place])
    }
}

/// Protects the passwords from being guessed, and the memory from being filled
/// by the attempts.
pub(crate) struct Gate {
    /// Of anyone, by the name they typed.
    strangers: Tries,
    /// Of people who showed a session or a code. Apart, so that no stranger
    /// prevents it by trying their name, or by keeping all the places.
    owners: Tries,
    /// Hashing takes 7 MiB on purpose: one at a time.
    hashing: Arc<Semaphore>,
    /// Proves that the first visitor can read the log of the server.
    setup_code: Mutex<Option<String>>,
    challenges: Challenges,
}

impl Default for Gate {
    fn default() -> Self {
        Self {
            strangers: Tries::default(),
            owners: Tries::default(),
            hashing: Arc::new(Semaphore::new(1)),
            setup_code: Mutex::default(),
            challenges: Challenges::default(),
        }
    }
}

impl Gate {
    pub(crate) async fn hash(&self, password: String) -> Result<String> {
        self.blocking(&self.owners, move || hash_password(&password)).await?
    }

    async fn verify(&self, who: &Tries, password: String, hash: String) -> Result<bool> {
        self.blocking(who, move || {
            PasswordHash::new(&hash)
                .is_ok_and(|hash| argon2().verify_password(password.as_bytes(), &hash).is_ok())
        })
        .await
    }

    async fn blocking<T: Send + 'static>(
        &self,
        who: &Tries,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T> {
        let _place = who.waiting.try_acquire().map_err(|_| Error::TooManyTries)?;
        let permit = Arc::clone(&self.hashing).acquire_owned().await;
        let permit = permit.map_err(|_| Error::Interrupted)?;
        // The permit goes with the work: a client that leaves does not let a
        // second one start beside it.
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(|_| Error::Interrupted)
    }
}

/// The second choice of OWASP: less memory, more passes.
fn argon2() -> Argon2<'static> {
    let params = argon2::Params::new(7168, 5, 1, None).unwrap_or_default();
    Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
}

fn hash_password(password: &str) -> Result<String> {
    let hash: PasswordHash =
        argon2().hash_password(password.as_bytes()).map_err(|_| Error::Interrupted)?;
    Ok(hash.to_string())
}

/// Checked when the name does not exist or has no password, so that the time of
/// the answer does not tell which names do.
fn no_one() -> String {
    let filler = "A".repeat(43);
    format!("$argon2id$v=19$m=7168,t=5,p=1$AAAAAAAAAAAAAAAAAAAAAA${filler}")
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| Error::Interrupted)?;
    Ok(bytes)
}

/// Two groups of characters that are easy to copy by hand.
fn readable_code() -> Result<String> {
    let letters = random::<8>()?.map(|byte| char::from(ALPHABET[usize::from(byte % 32)]));
    let (first, second) = letters.split_at(4);
    Ok(first.iter().chain(&['-']).chain(second).collect())
}

fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn check_name(name: &str) -> Result<(String, String)> {
    let name = name.trim();
    let key = text::key(name);
    if key.is_empty() || name.chars().count() > MAX_NAME {
        return Err(Error::BadRequest("a name has 1 to 64 characters"));
    }
    Ok((name.to_owned(), key))
}

/// The same, for a new account.
fn free_name(connection: &Connection, name: &str) -> Result<(String, String)> {
    let (name, key) = check_name(name)?;
    let sql = "select exists (select 1 from user where key = ?1)";
    if connection.query_row(sql, [&key], |row| row.get(0))? {
        return Err(Error::Conflict("this name is taken"));
    }
    Ok((name, key))
}

fn check_password(password: &str) -> Result<()> {
    if password.chars().count() < MIN_PASSWORD {
        return Err(Error::BadRequest("a password has at least 8 characters"));
    }
    if password.len() > MAX_PASSWORD {
        return Err(Error::BadRequest("this password is too long"));
    }
    Ok(())
}

/// Called when the server starts. Returns the code to print if there is no
/// account yet.
pub async fn prepare_setup(app: &App) -> Result<Option<String>> {
    if !app.db.read(setup_needed).await? {
        return Ok(None);
    }
    let code = readable_code()?;
    *app.gate.setup_code.lock().unwrap_or_else(PoisonError::into_inner) = Some(code.clone());
    Ok(Some(code))
}

fn setup_needed(connection: &Connection) -> Result<bool> {
    Ok(connection.query_row("select not exists (select 1 from user)", [], |row| row.get(0))?)
}

/// Takes away all that opens this account, and the invitations that it made, so
/// that nothing is left to somebody who took it. Whoever calls this gives a new
/// way in, in the same transaction. Returns how many passkeys there were.
fn close(t: &Transaction, user: i64) -> Result<usize> {
    t.execute("delete from session where user_id = ?1", [user])?;
    t.execute("delete from invitation where user_id = ?1 or created_by = ?1", [user])?;
    t.execute("update user set password = '' where id = ?1", [user])?;
    Ok(t.execute("delete from passkey where user_id = ?1", [user])?)
}

/// What `reset_password` did.
pub struct Reset {
    pub password: String,
    /// How many were removed.
    pub passkeys: usize,
}

/// Gives a new password to an account from the command line, for an
/// administrator who lost theirs. Nothing else opens the account afterwards.
pub fn reset_password(connection: &mut Connection, name: &str) -> Result<Reset> {
    let password = readable_code()?;
    let hash = hash_password(&password)?;
    let t = connection.transaction()?;
    let user: i64 = t
        .query_row(
            "update user set disabled = 0 where key = ?1 returning id",
            [text::key(name)],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    let passkeys = close(&t, user)?;
    t.execute("update user set password = ?2 where id = ?1", params![user, hash])?;
    t.commit()?;
    Ok(Reset { password, passkeys })
}

/// For a listener, or for the first administrator. With an empty hash the account
/// has no password.
pub fn create_user(t: &Transaction, name: &str, hash: &str, role: Role) -> Result<i64> {
    create_user_for(t, None, name, hash, role)
}

/// The only place that makes an account. `asker` is the session of the
/// administrator who wants it, and what they need for it is asked here, so that no
/// address can forget it.
pub(crate) fn create_user_for(
    t: &Transaction,
    asker: Option<i64>,
    name: &str,
    hash: &str,
    role: Role,
) -> Result<i64> {
    if let Some(session) = asker {
        still_admin(t, session)?;
    }
    if role == Role::Admin {
        match asker {
            Some(session) => recent_proof(t, session)?,
            None if setup_needed(t)? => {}
            None => return Err(Error::Proof),
        }
    }
    let (name, key) = free_name(t, name)?;
    t.execute(
        "insert into user (name, key, password, role, created_at) values (?1, ?2, ?3, ?4, ?5)",
        params![name, key, hash, role.name(), now_ms()],
    )?;
    Ok(t.last_insert_rowid())
}

/// For somebody who has just proved who they are. Returns the token, which is not
/// kept anywhere.
pub fn create_session(t: &Transaction, user: i64, device: &str) -> Result<String> {
    let token: String = random::<32>()?.iter().map(|byte| format!("{byte:02x}")).collect();
    let now = now_ms();
    let device: String = device.trim().chars().take(64).collect();
    t.execute("delete from session where expires_at < ?1", [now])?;
    t.execute(
        "insert into session (token_hash, user_id, device, created_at, last_seen_at, expires_at,
             proved_at)
         values (?1, ?2, ?3, ?4, ?4, ?5, ?4)",
        params![hash_token(&token), user, device, now, now + SESSION_MS],
    )?;
    Ok(token)
}

/// The session that the browser has already, for `replace_session`. An application
/// gets no cookie, so it keeps the one that it has.
fn replaced(headers: &HeaderMap, is_app: bool) -> Option<Vec<u8>> {
    cookie(headers).filter(|_| !is_app).map(hash_token)
}

/// `create_session` for an answer that replaces the cookie of the browser. The
/// session that was there ends: nobody could use it or end it from there any more.
fn replace_session(
    t: &Transaction,
    replaced: Option<Vec<u8>>,
    user: i64,
    device: &str,
) -> Result<String> {
    t.execute("delete from session where token_hash = ?1", [replaced])?;
    create_session(t, user, device)
}

/// Finds the account of a token, in the database each time: signing a device
/// out has an effect at once.
pub async fn authenticate(app: &App, token: &str) -> Result<User> {
    let hash = hash_token(token);
    let now = now_ms();
    let (user, last_seen) = app
        .db
        .read(move |connection| {
            let found = connection
                .prepare_cached(
                    "select user.id, name, role, session.id, device, last_seen_at, password <> ''
                     from session join user on user.id = user_id
                     where token_hash = ?1 and expires_at > ?2 and disabled = 0",
                )?
                .query_row(params![hash, now], |row| {
                    let user = User {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        role: Role::parse(row.get_ref(2)?.as_str()?),
                        has_password: row.get(6)?,
                        session: row.get(3)?,
                        device: row.get(4)?,
                    };
                    Ok((user, row.get::<_, i64>(5)?))
                })
                .optional()?;
            found.ok_or(Error::Unauthorized)
        })
        .await?;
    if now - last_seen > TOUCH_MS {
        let session = user.session;
        app.db
            .write(move |t| {
                t.execute(
                    "update session set last_seen_at = ?2, expires_at = ?3 where id = ?1",
                    [session, now, now + SESSION_MS],
                )?;
                Ok(())
            })
            .await?;
    }
    Ok(user)
}

/// The role that a session gives now, for what goes on long after `authenticate`.
pub(crate) fn role_of(connection: &Connection, session: i64) -> Result<Role> {
    let sql = "select role from session join user on user.id = user_id
                   where session.id = ?1 and expires_at > ?2 and disabled = 0";
    let role = connection
        .prepare_cached(sql)?
        .query_row([session, now_ms()], |row| Ok(Role::parse(row.get_ref(0)?.as_str()?)))
        .optional()?;
    role.ok_or(Error::Unauthorized)
}

/// Lets a request through with its `User`, or answers 401.
///
/// Its client sends the end of it as late as it wants, so the same question is
/// asked again then: whoever was signed out or lost their rights meanwhile changes
/// nothing.
pub async fn require_user(
    State(app): State<App>,
    mut request: Request,
    next: Next,
) -> Result<Response> {
    let headers = request.headers();
    let user = if let Some(token) = bearer(headers) {
        authenticate(&app, token).await?
    } else {
        let token = cookie(headers).ok_or(Error::Unauthorized)?;
        if !request.method().is_safe() && !same_site(headers) {
            return Err(Error::Forbidden);
        }
        authenticate(&app, token).await?
    };
    let (session, role) = (user.session, user.role);
    request.extensions_mut().insert(user);
    let check = async move {
        match app.db.read(move |connection| role_of(connection, session)).await? {
            Role::Listener if role == Role::Admin => Err(Error::Forbidden),
            _ => Ok(()),
        }
    };
    Ok(body::then(request, next, check).await)
}

/// Placed inside `require_user`.
pub async fn require_admin(user: User, request: Request, next: Next) -> Result<Response> {
    if user.role != Role::Admin {
        return Err(Error::Forbidden);
    }
    Ok(next.run(request).await)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    let values = headers.get_all(header::COOKIE).iter().filter_map(|value| value.to_str().ok());
    let mut pairs = values.flat_map(|value| value.split(';')).filter_map(|p| p.split_once('='));
    pairs.find(|(name, _)| name.trim() == COOKIE).map(|(_, value)| value.trim())
}

/// A browser adds the cookie by itself, even to a request that another site
/// makes. It also says where the request comes from.
fn same_site(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|value| value.to_str().ok());
    if let Some(site) = text(header::HeaderName::from_static("sec-fetch-site")) {
        return matches!(site, "same-origin" | "none");
    }
    match (text(header::ORIGIN), text(header::HOST)) {
        (Some(origin), Some(host)) => {
            origin.split_once("://").is_some_and(|(_, from)| from == host)
        }
        (Some(_), None) => false,
        // Not a browser.
        (None, _) => true,
    }
}

/// Addresses that work without an account.
pub fn public_routes() -> Router<App> {
    Router::new()
        .route("/setup", get(setup_state).post(setup))
        .route("/session", post(sign_in))
        .route("/passkeys/challenge", post(passkeys::public_challenge))
        .route("/invitation", post(invitations::accept))
        .route("/invitation/look", post(invitations::look))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/session", delete(sign_out))
        .route("/me", get(me))
        .route("/me/password", post(change_password))
        .route("/me/proof", get(proof).post(prove))
        .route("/me/passkeys", get(passkeys::list).post(passkeys::add))
        .route("/me/passkeys/challenge", post(passkeys::challenge))
        .route("/me/passkeys/{id}", patch(passkeys::rename).delete(passkeys::remove))
        .route("/me/sessions", get(sessions))
        .route("/me/sessions/{id}", delete(end_session))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

pub fn admin_routes() -> Router<App> {
    Router::new()
        .route("/users", get(users).post(add_user))
        .route("/users/{id}", patch(change_user).delete(remove_user))
        .route("/invitations", get(invitations::list).post(invitations::invite))
        .route("/invitations/{id}", delete(invitations::remove))
}

async fn setup_state(State(app): State<App>) -> Result<Response> {
    let needed = app.db.read(setup_needed).await?;
    Ok(Json(serde_json::json!({ "needed": needed })).into_response())
}

/// What opens an account from now on.
enum WayIn {
    Password { hash: String },
    Passkey(Registered),
}

impl WayIn {
    /// From a form of somebody who has no session yet.
    async fn new(
        app: &App,
        headers: &HeaderMap,
        password: Option<String>,
        passkey: Option<Object<NewPasskey>>,
    ) -> Result<Self> {
        match (password, passkey) {
            (Some(password), None) => {
                check_password(&password)?;
                Ok(Self::Password { hash: app.gate.hash(password).await? })
            }
            (None, Some(Object(passkey))) => {
                Ok(Self::Passkey(passkey.check(&app.gate.challenges, headers, None)?))
            }
            _ => Err(Error::BadRequest("choose a password or a passkey")),
        }
    }

    /// The last thing of its transaction: see `Registered::add`.
    fn give(&self, t: &Transaction, gate: &Gate, user: i64) -> Result<()> {
        match self {
            Self::Password { hash } => {
                t.execute("update user set password = ?2 where id = ?1", params![user, hash])?;
            }
            Self::Passkey(key) => _ = key.add(t, gate, user)?,
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Setup {
    code: String,
    name: String,
    password: Option<String>,
    passkey: Option<Object<NewPasskey>>,
    #[serde(default)]
    device: String,
    #[serde(default)]
    app: bool,
}

async fn setup(
    State(app): State<App>,
    headers: HeaderMap,
    Json(form): Json<Setup>,
) -> Result<Response> {
    // Not a name that an account can have.
    const TRY: &str = "\0setup";
    let expected = app.gate.setup_code.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let expected = expected.ok_or(Error::Conflict("this server is already set up"))?;
    app.gate.strangers.count(TRY)?;
    // Before the rest: the page checks the code alone first, with an empty name.
    // Compared by hash, so the time it takes says nothing about the code.
    if hash_token(&text::key(&form.code)) != hash_token(&text::key(&expected)) {
        return Err(Error::WrongCode);
    }
    check_name(&form.name)?;
    let way_in = WayIn::new(&app, &headers, form.password, form.passkey).await?;
    let gate = Arc::clone(&app.gate);
    let (user, token) = app
        .db
        .write(move |t| {
            if !setup_needed(t)? {
                return Err(Error::Conflict("this server is already set up"));
            }
            let id = create_user(t, &form.name, "", Role::Admin)?;
            let token = create_session(t, id, &form.device)?;
            way_in.give(t, &gate, id)?;
            Ok((id, token))
        })
        .await?;
    *app.gate.setup_code.lock().unwrap_or_else(PoisonError::into_inner) = None;
    tracing::info!(user, "the first administrator was created");
    signed_in(&app, &headers, token, form.app).await
}

#[derive(Deserialize)]
struct SignIn {
    #[serde(default)]
    name: String,
    password: Option<String>,
    passkey: Option<Object<Assertion>>,
    #[serde(default)]
    device: String,
    /// The phone apps ask for the token itself. The page only gets a cookie,
    /// that no script can read.
    #[serde(default)]
    app: bool,
}

async fn sign_in(
    State(app): State<App>,
    headers: HeaderMap,
    Json(form): Json<SignIn>,
) -> Result<Response> {
    let replaced = replaced(&headers, form.app);
    let token = match (form.password, form.passkey) {
        (Some(password), None) => {
            let known = check_credentials(&app, &form.name, password).await?;
            let sign_in = move |t: &Transaction| {
                known.still_right(t)?;
                replace_session(t, replaced, known.user, &form.device)
            };
            app.db.write(sign_in).await?
        }
        (None, Some(Object(passkey))) => {
            let known = passkeys::recognise(&app, passkey, None).await?;
            let gate = Arc::clone(&app.gate);
            let sign_in = move |t: &Transaction| {
                let token = replace_session(t, replaced, known.user, &form.device)?;
                known.still_right(t, &gate)?;
                Ok(token)
            };
            app.db.write(sign_in).await?
        }
        _ => return Err(Error::BadRequest("sign in with a password or with a passkey")),
    };
    signed_in(&app, &headers, token, form.app).await
}

/// A password that was right a moment ago.
pub struct Checked {
    pub user: i64,
    hash: String,
}

impl Checked {
    fn read(row: &rusqlite::Row) -> rusqlite::Result<Self> {
        Ok(Self { user: row.get(0)?, hash: row.get(1)? })
    }

    /// Checking takes a while. Call this in the transaction that relies on it:
    /// the password or the account may have changed since.
    pub fn still_right(&self, t: &Transaction) -> Result<()> {
        let right = t.query_row(
            "select exists (select 1 from user where id = ?1 and password = ?2 and disabled = 0)",
            params![self.user, self.hash],
            |row| row.get(0),
        )?;
        if right { Ok(()) } else { Err(Error::WrongPassword) }
    }
}

/// Finds the account that has this name and this password.
pub async fn check_credentials(app: &App, name: &str, password: String) -> Result<Checked> {
    if name.chars().count() > MAX_NAME {
        return Err(Error::WrongPassword);
    }
    let key = text::key(name);
    app.gate.strangers.count(&key)?;
    let wanted = key.clone();
    let sql = "select id, password from user where key = ?1 and disabled = 0";
    let found = app
        .db
        .read(move |c| Ok(c.prepare_cached(sql)?.query_row([wanted], Checked::read).optional()?))
        .await?;
    let checked = verify(app, &app.gate.strangers, found, password).await?;
    app.gate.strangers.forget(&key);
    Ok(checked)
}

async fn verify(
    app: &App,
    who: &Tries,
    found: Option<Checked>,
    password: String,
) -> Result<Checked> {
    // An account without a password is like no account at all.
    let found = found.filter(|found| !found.hash.is_empty());
    let hash = found.as_ref().map_or_else(no_one, |found| found.hash.clone());
    let right = password.len() <= MAX_PASSWORD && app.gate.verify(who, password, hash).await?;
    found.filter(|_| right).ok_or(Error::WrongPassword)
}

/// A page gets a cookie, and an application its token. One that keeps cookies too
/// would lose there the first of its accounts when it signs in to the second.
async fn signed_in(
    app: &App,
    headers: &HeaderMap,
    token: String,
    is_app: bool,
) -> Result<Response> {
    let user = authenticate(app, &token).await?;
    if is_app {
        return Ok(Json(serde_json::json!({ "user": user, "token": token })).into_response());
    }
    let cookie = set_cookie(headers, &token, SESSION_MS / 1000);
    let body = Json(serde_json::json!({ "user": user }));
    Ok(([(header::SET_COOKIE, cookie)], body).into_response())
}

fn set_cookie(headers: &HeaderMap, value: &str, seconds: i64) -> String {
    // Over plain HTTP a browser refuses a cookie marked "Secure".
    let https = headers.get("x-forwarded-proto").is_some_and(|proto| proto == "https");
    let secure = if https { "; Secure" } else { "" };
    format!("{COOKIE}={value}; Path=/; Max-Age={seconds}; HttpOnly; SameSite=Lax{secure}")
}

async fn sign_out(State(app): State<App>, headers: HeaderMap, user: User) -> Result<Response> {
    app.db
        .write(move |t| Ok(t.execute("delete from session where id = ?1", [user.session])?))
        .await?;
    let cookie = set_cookie(&headers, "", 0);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

async fn me(user: User) -> Json<User> {
    Json(user)
}

/// The password of somebody who is signed in.
async fn check_own_password(app: &App, user: &User, password: String) -> Result<Checked> {
    let (id, owner) = (user.id, user.id.to_string());
    app.gate.owners.count(&owner)?;
    let sql = "select id, password from user where id = ?1";
    let found = app.db.read(move |c| Ok(c.query_row(sql, [id], Checked::read).optional()?)).await?;
    let known = verify(app, &app.gate.owners, found, password).await?;
    app.gate.owners.forget(&owner);
    Ok(known)
}

#[derive(Deserialize)]
struct Proof {
    password: Option<String>,
    passkey: Option<Object<Assertion>>,
}

/// Before something that opens the account for good, whoever holds a device that
/// was left open has to show that it is theirs.
async fn prove(State(app): State<App>, user: User, Json(form): Json<Proof>) -> Result<StatusCode> {
    let proved = "update session set proved_at = ?2 where id = ?1";
    match (form.password, form.passkey) {
        (Some(password), None) => {
            let known = check_own_password(&app, &user, password).await?;
            let write = move |t: &Transaction| {
                known.still_right(t)?;
                Ok(t.execute(proved, [user.session, now_ms()])?)
            };
            app.db.write(write).await?;
        }
        (None, Some(Object(passkey))) => {
            let known = passkeys::recognise(&app, passkey, Some(user.session)).await?;
            if known.user != user.id {
                return Err(Error::Passkey);
            }
            let gate = Arc::clone(&app.gate);
            let write = move |t: &Transaction| {
                t.execute(proved, [user.session, now_ms()])?;
                known.still_right(t, &gate)
            };
            app.db.write(write).await?;
        }
        _ => return Err(Error::BadRequest("prove it with a password or with a passkey")),
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Until when the last proof of this session is good, if it still is.
fn proved_until(connection: &Connection, session: i64) -> Result<Option<i64>> {
    let now = now_ms();
    // Not after now either: the clock may have been ahead once.
    let sql = "select proved_at + ?2 from session
                   where id = ?1 and proved_at > ?3 - ?2 and proved_at <= ?3";
    Ok(connection.query_row(sql, [session, PROOF_MS, now], |row| row.get(0)).optional()?)
}

pub(crate) fn recent_proof(connection: &Connection, session: i64) -> Result<()> {
    proved_until(connection, session)?.map(drop).ok_or(Error::Proof)
}

/// The page asks before what cannot be asked again: a passkey that the device has
/// just made, or a download, whose refusal it cannot read.
async fn proof(State(app): State<App>, user: User) -> Result<Response> {
    let until = app.db.read(move |connection| proved_until(connection, user.session)).await?;
    Ok(Json(serde_json::json!({ "until": until })).into_response())
}

#[derive(Deserialize)]
struct NewPassword {
    current: Option<String>,
    new: String,
}

async fn change_password(
    State(app): State<App>,
    user: User,
    Json(form): Json<NewPassword>,
) -> Result<StatusCode> {
    check_password(&form.new)?;
    let known = if user.has_password {
        let current = form.current.ok_or(Error::BadRequest("the current password is missing"))?;
        Some(check_own_password(&app, &user, current).await?)
    } else {
        None
    };
    let hash = app.gate.hash(form.new).await?;
    app.db
        .write(move |t| {
            match &known {
                Some(known) => known.still_right(t)?,
                None => recent_proof(t, user.session)?,
            }
            // Somebody may have given the first password meanwhile.
            let sql = "update user set password = ?2 where id = ?1 and (?3 or password = '')";
            if t.execute(sql, params![user.id, hash, known.is_some()])? == 0 {
                return Err(Error::WrongPassword);
            }
            if known.is_some() {
                // Whoever knew the old password is out, except this device. The passkeys
                // stay: this person sees them in their list. The invitations that this
                // account made end in the database.
                t.execute(
                    "delete from session where user_id = ?1 and id <> ?2",
                    [user.id, user.session],
                )?;
            }
            Ok(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct Session {
    id: i64,
    device: String,
    created_at: i64,
    last_seen_at: i64,
    /// The one that asks.
    current: bool,
}

async fn sessions(State(app): State<App>, user: User) -> Result<Json<Vec<Session>>> {
    app.db
        .read(move |connection| {
            let mut statement = connection.prepare_cached(
                "select id, device, created_at, last_seen_at from session
                 where user_id = ?1 and expires_at > ?2 order by last_seen_at desc limit 200",
            )?;
            let rows = statement.query_map([user.id, now_ms()], |row| {
                let id = row.get(0)?;
                Ok(Session {
                    id,
                    device: row.get(1)?,
                    created_at: row.get(2)?,
                    last_seen_at: row.get(3)?,
                    current: id == user.session,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
        .map(Json)
}

async fn end_session(
    State(app): State<App>,
    user: User,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let ended = app
        .db
        .write(move |t| {
            let sql = "delete from session where id = ?1 and user_id = ?2";
            Ok(t.execute(sql, [id, user.id])?)
        })
        .await?;
    if ended == 0 { Err(Error::NotFound) } else { Ok(StatusCode::NO_CONTENT) }
}

#[derive(Serialize)]
struct Account {
    id: i64,
    name: String,
    role: Role,
    disabled: bool,
    has_password: bool,
    /// How many.
    passkeys: i64,
    created_at: i64,
    last_seen_at: Option<i64>,
}

fn account(connection: &Connection, id: Option<i64>) -> Result<Vec<Account>> {
    let mut statement = connection.prepare_cached(
        "select id, name, role, disabled, created_at,
             (select max(last_seen_at) from session where user_id = user.id), password <> '',
             (select count(*) from passkey where user_id = user.id)
         from user where ?1 is null or id = ?1 order by key limit 200",
    )?;
    let rows = statement.query_map([id], |row| {
        Ok(Account {
            id: row.get(0)?,
            name: row.get(1)?,
            role: Role::parse(row.get_ref(2)?.as_str()?),
            disabled: row.get(3)?,
            has_password: row.get(6)?,
            passkeys: row.get(7)?,
            created_at: row.get(4)?,
            last_seen_at: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

async fn users(State(app): State<App>) -> Result<Json<Vec<Account>>> {
    app.db.read(|connection| account(connection, None)).await.map(Json)
}

#[derive(Deserialize)]
struct NewUser {
    name: String,
    password: String,
    role: Role,
}

/// Whether an account may have this name and this password.
pub(crate) fn check_new(name: &str, password: &str) -> Result<()> {
    check_name(name)?;
    check_password(password)
}

/// Call this in the transaction that relies on it. Whoever asks was an
/// administrator when the request came, but a client sends the end of it as late
/// as it wants, and other programs answer it slowly: they may have lost their
/// rights since.
pub(crate) fn still_admin(connection: &Connection, session: i64) -> Result<()> {
    let right: bool = connection.query_row(
        "select exists (select 1 from session join user on user.id = user_id
             where session.id = ?1 and role = 'admin' and disabled = 0)",
        [session],
        |row| row.get(0),
    )?;
    if right { Ok(()) } else { Err(Error::Forbidden) }
}

async fn add_user(
    State(app): State<App>,
    admin: User,
    Json(form): Json<NewUser>,
) -> Result<Response> {
    check_new(&form.name, &form.password)?;
    let hash = app.gate.hash(form.password).await?;
    let mut created = app
        .db
        .write(move |t| {
            let id = create_user_for(t, Some(admin.session), &form.name, &hash, form.role)?;
            account(t, Some(id))
        })
        .await?;
    Ok((StatusCode::CREATED, Json(created.pop())).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserChange {
    name: Option<String>,
    role: Option<Role>,
    password: Option<String>,
    disabled: Option<bool>,
}

async fn change_user(
    State(app): State<App>,
    admin: User,
    Path(id): Path<i64>,
    Json(change): Json<UserChange>,
) -> Result<Json<Option<Account>>> {
    let name = change.name.as_deref().map(check_name).transpose()?;
    let hash = match change.password {
        Some(password) => {
            check_password(&password)?;
            Some(app.gate.hash(password).await?)
        }
        None => None,
    };
    let mut changed = app
        .db
        .write(move |t| {
            still_admin(t, admin.session)?;
            let had_rights = has_rights(t, id)?;
            if let Some((name, key)) = name {
                let sql = "select exists (select 1 from user where key = ?1 and id <> ?2)";
                if t.query_row(sql, params![key, id], |row| row.get(0))? {
                    return Err(Error::Conflict("this name is taken"));
                }
                t.execute(
                    "update user set name = ?2, key = ?3 where id = ?1",
                    params![id, name, key],
                )?;
            }
            // Their own account is not one that somebody lost: the passkeys stay.
            if hash.is_some() && id != admin.id {
                close(t, id)?;
            }
            t.execute(
                "update user set role = coalesce(?2, role), disabled = coalesce(?3, disabled),
                     password = coalesce(?4, password) where id = ?1",
                params![id, change.role.map(Role::name), change.disabled, hash],
            )?;
            // Each opens the server to somebody for good.
            if hash.is_some() || (!had_rights && has_rights(t, id)?) {
                recent_proof(t, admin.session)?;
            }
            if hash.is_some() || change.disabled == Some(true) {
                t.execute("delete from session where user_id = ?1", [id])?;
            }
            keep_an_admin(t)?;
            account(t, Some(id))
        })
        .await?;
    match changed.pop() {
        Some(account) => Ok(Json(Some(account))),
        None => Err(Error::NotFound),
    }
}

async fn remove_user(State(app): State<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    app.db
        .write(move |t| {
            if t.execute("delete from user where id = ?1", [id])? == 0 {
                return Err(Error::NotFound);
            }
            keep_an_admin(t)
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether this is an administrator who can sign in.
fn has_rights(t: &Transaction, id: i64) -> Result<bool> {
    let sql = "select exists (select 1 from user
                   where id = ?1 and role = 'admin' and disabled = 0)";
    Ok(t.query_row(sql, [id], |row| row.get(0))?)
}

/// Called at the end of a change: an error undoes the whole of it.
fn keep_an_admin(t: &Transaction) -> Result<()> {
    if has_admin(t)? { Ok(()) } else { Err(Error::Conflict("the server needs an administrator")) }
}

/// Without one that can sign in, nobody can use the server.
pub fn has_admin(connection: &Connection) -> Result<bool> {
    let sql = "select exists (select 1 from user where role = 'admin' and disabled = 0)";
    Ok(connection.query_row(sql, [], |row| row.get(0))?)
}
