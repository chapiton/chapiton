//! The passkeys of the accounts: how they come, sign in and go.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{
    Gate, User, recent_proof,
    webauthn::{
        Assertion, CHALLENGE, Challenge, NewPasskey, Object, Registered, encode, short_name,
    },
};
use crate::{
    Error, Result,
    app::{App, now_ms},
};

/// Of one person. It is also what the page has to exclude.
const MAX_KEYS: i64 = 20;

pub const BY_ID: &str = "select id, user_id, algorithm, public_key, origin from passkey
     where credential_id = ?1";
pub const OF_USER: &str = "select id, name, origin, created_at, last_used_at from passkey
     where user_id = ?1 and (?2 is null or id = ?2) order by id limit 20";

impl Registered {
    /// The challenge is used up here, so this is the last thing of a transaction.
    pub(super) fn add(&self, t: &Transaction, gate: &Gate, user: i64) -> Result<i64> {
        let sql = "select count(*) from passkey where user_id = ?1";
        if t.query_row(sql, [user], |row| row.get::<_, i64>(0))? >= MAX_KEYS {
            return Err(Error::Blocked {
                reason: "too_many",
                text: "this account has 20 passkeys already: remove one first",
            });
        }
        // Another handle would show this account twice in one authenticator.
        let id = t
            .prepare_cached(
                "insert into passkey (user_id, credential_id, public_key, algorithm, origin, name,
                     created_at, handle)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, coalesce(
                     (select handle from passkey where user_id = ?1 order by id limit 1), ?8))
                 on conflict (credential_id) do nothing returning id",
            )?
            .query_row(
                params![
                    user,
                    self.credential_id,
                    self.public_key,
                    self.algorithm,
                    self.origin,
                    self.name,
                    now_ms(),
                    self.challenge.nonce,
                ],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(Error::Blocked { reason: "known", text: "this passkey is already here" })?;
        if !gate.challenges.use_up(&self.challenge, user)? {
            return Err(Error::BadRequest("this passkey came too late: make it again"));
        }
        Ok(id)
    }
}

/// A passkey that was right a moment ago.
pub struct Recognised {
    pub user: i64,
    key: i64,
    challenge: Challenge,
}

impl Recognised {
    /// Call this last in the transaction that relies on it: the key or the account
    /// may have been closed since, and the challenge is used up here.
    pub(super) fn still_right(&self, t: &Transaction, gate: &Gate) -> Result<()> {
        let known = t.execute(
            "update passkey set last_used_at = ?2 where id = ?1
                 and exists (select 1 from user where id = user_id and disabled = 0)",
            [self.key, now_ms()],
        )?;
        if known == 1 && gate.challenges.use_up(&self.challenge, self.user)? {
            Ok(())
        } else {
            Err(Error::Passkey)
        }
    }
}

/// Finds the account that has the key of this assertion, by the identifier of the
/// key alone: nobody chooses it, and no two accounts have the same one. `session`
/// is who asked for the challenge.
pub async fn recognise(app: &App, form: Assertion, session: Option<i64>) -> Result<Recognised> {
    let signed = form.read(&app.gate.challenges, session).ok_or(Error::Passkey)?;
    let (found, signed) = app
        .db
        .read(move |connection| {
            let found = connection
                .prepare_cached(BY_ID)?
                .query_row([&signed.credential_id], |row| {
                    let key: (i64, Vec<u8>, String) = (row.get(2)?, row.get(3)?, row.get(4)?);
                    Ok((row.get(0)?, row.get(1)?, key))
                })
                .optional()?;
            Ok((found, signed))
        })
        .await?;
    let (key, user, (algorithm, public_key, origin)) = found.ok_or(Error::Passkey)?;
    if !signed.is_by(algorithm, &public_key, &origin) {
        return Err(Error::Passkey);
    }
    Ok(Recognised { user, key, challenge: signed.challenge })
}

#[derive(Serialize)]
pub struct Given {
    challenge: String,
    /// What the page gives as the number of the account when it makes a key. It
    /// says nothing about the person.
    handle: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclude: Option<Vec<String>>,
    expires_at: i64,
}

fn ends_at() -> i64 {
    now_ms() + CHALLENGE.as_millis() as i64
}

/// For anyone. It costs nothing that lasts.
pub async fn public_challenge(State(app): State<App>) -> Result<Json<Given>> {
    let (challenge, nonce) = app.gate.challenges.give(None)?;
    Ok(Json(Given { challenge, handle: encode(&nonce), exclude: None, expires_at: ends_at() }))
}

/// For a new key of this person, or for a proof, on this device only.
pub async fn challenge(State(app): State<App>, user: User) -> Result<Json<Given>> {
    let keys: Vec<(Vec<u8>, Vec<u8>)> = app
        .db
        .read(move |connection| {
            let sql =
                "select credential_id, handle from passkey where user_id = ?1 order by id limit 20";
            let mut statement = connection.prepare_cached(sql)?;
            let rows = statement.query_map([user.id], |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await?;
    let (challenge, nonce) = app.gate.challenges.give(Some(user.session))?;
    Ok(Json(Given {
        challenge,
        handle: keys.first().map_or_else(|| encode(&nonce), |(_, handle)| encode(handle)),
        exclude: Some(keys.iter().map(|(id, _)| encode(id)).collect()),
        expires_at: ends_at(),
    }))
}

#[derive(Serialize)]
pub struct Passkey {
    id: i64,
    name: String,
    /// The address where it works.
    origin: String,
    created_at: i64,
    last_used_at: Option<i64>,
}

fn passkeys(connection: &Connection, user: i64, id: Option<i64>) -> Result<Vec<Passkey>> {
    let mut statement = connection.prepare_cached(OF_USER)?;
    let rows = statement.query_map(params![user, id], |row| {
        Ok(Passkey {
            id: row.get(0)?,
            name: row.get(1)?,
            origin: row.get(2)?,
            created_at: row.get(3)?,
            last_used_at: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub async fn list(State(app): State<App>, user: User) -> Result<Json<Vec<Passkey>>> {
    app.db.read(move |connection| passkeys(connection, user.id, None)).await.map(Json)
}

pub async fn add(
    State(app): State<App>,
    user: User,
    headers: HeaderMap,
    Json(Object(form)): Json<Object<NewPasskey>>,
) -> Result<Response> {
    let key = form.check(&app.gate.challenges, &headers, Some(user.session))?;
    let gate = Arc::clone(&app.gate);
    let mut added = app
        .db
        .write(move |t| {
            recent_proof(t, user.session)?;
            let id = key.add(t, &gate, user.id)?;
            passkeys(t, user.id, Some(id))
        })
        .await?;
    Ok((StatusCode::CREATED, Json(added.pop())).into_response())
}

#[derive(Deserialize)]
pub struct NewName {
    name: String,
}

pub async fn rename(
    State(app): State<App>,
    user: User,
    Path(id): Path<i64>,
    Json(form): Json<NewName>,
) -> Result<Json<Passkey>> {
    app.db
        .write(move |t| {
            let sql = "update passkey set name = ?3 where id = ?1 and user_id = ?2";
            t.execute(sql, params![id, user.id, short_name(&form.name)])?;
            passkeys(t, user.id, Some(id))?.pop().ok_or(Error::NotFound)
        })
        .await
        .map(Json)
}

pub async fn remove(State(app): State<App>, user: User, Path(id): Path<i64>) -> Result<StatusCode> {
    app.db
        .write(move |t| {
            let sql = "delete from passkey where id = ?1 and user_id = ?2";
            if t.execute(sql, [id, user.id])? == 0 {
                return Err(Error::NotFound);
            }
            // After, so that an error undoes it.
            let has_way_in: bool = t.query_row(
                "select password <> '' or exists (select 1 from passkey where user_id = user.id)
                 from user where id = ?1",
                [user.id],
                |row| row.get(0),
            )?;
            if has_way_in {
                return Ok(());
            }
            Err(Error::Blocked {
                reason: "last_way_in",
                text: "nothing else opens this account: add a password or another passkey first",
            })
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
