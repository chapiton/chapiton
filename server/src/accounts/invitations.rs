//! Invitations: a code that an administrator sends to somebody. It makes one
//! account for a listener, or opens one that exists to whoever lost their way in.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    DAY_MS, NewPasskey, Role, User, WayIn, check_name, close, create_session, create_user,
    hash_token, random, recent_proof, signed_in, webauthn::encode,
};
use crate::{
    Error, Result,
    app::{App, now_ms},
};

const LIFE_MS: i64 = 7 * DAY_MS;
/// That wait to be used.
const MAX: i64 = 200;

#[derive(Serialize)]
pub struct Invitation {
    id: i64,
    /// The one that the administrator typed, or the one of the account.
    name: String,
    /// The account that it opens again.
    user: Option<i64>,
    /// The administrator who made it.
    from: String,
    created_at: i64,
    expires_at: i64,
}

/// Those that still work. The migration says when one ends before its date.
fn invitations(connection: &Connection, id: Option<i64>) -> Result<Vec<Invitation>> {
    let mut statement = connection.prepare_cached(
        "select invitation.id, coalesce(account.name, invitation.name), user_id, creator.name,
             invitation.created_at, expires_at
         from invitation
         join user as creator on creator.id = created_by
         left join user as account on account.id = user_id
         where expires_at > ?1 and (?2 is null or invitation.id = ?2)
         order by invitation.id desc limit 200",
    )?;
    let rows = statement.query_map(params![now_ms(), id], |row| {
        Ok(Invitation {
            id: row.get(0)?,
            name: row.get(1)?,
            user: row.get(2)?,
            from: row.get(3)?,
            created_at: row.get(4)?,
            expires_at: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub async fn list(State(app): State<App>) -> Result<Json<Vec<Invitation>>> {
    app.db.read(|connection| invitations(connection, None)).await.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewInvitation {
    name: Option<String>,
    user: Option<i64>,
}

#[derive(Serialize)]
struct Made {
    #[serde(flatten)]
    invitation: Invitation,
    /// Said this once: the server only keeps its hash.
    code: String,
}

pub async fn invite(
    State(app): State<App>,
    admin: User,
    Json(form): Json<NewInvitation>,
) -> Result<Response> {
    let name = match (form.name, form.user) {
        (Some(name), None) if name.trim().is_empty() => String::new(),
        (Some(name), None) => check_name(&name)?.0,
        (None, Some(_)) => String::new(),
        _ => return Err(Error::BadRequest("an invitation is for a name or for an account")),
    };
    let code = encode(&random::<32>()?);
    let hash = hash_token(&code);
    let mut made = app
        .db
        .write(move |t| {
            let now = now_ms();
            // They may have lost their rights or this session since the request came.
            // What ends their invitations has run already, and would leave this one.
            let sql = "select exists (select 1 from session join user on user.id = user_id
                           where session.id = ?1 and role = 'admin' and disabled = 0)";
            if !t.query_row(sql, [admin.session], |row| row.get(0))? {
                return Err(Error::Forbidden);
            }
            if let Some(user) = form.user {
                // This opens the account of somebody else.
                recent_proof(t, admin.session)?;
                let sql = "select disabled from user where id = ?1";
                let disabled = t.query_row(sql, [user], |row| row.get(0)).optional()?;
                if disabled.ok_or(Error::NotFound)? {
                    return Err(Error::Conflict("this account is disabled: enable it first"));
                }
            }
            t.execute(
                "delete from invitation where expires_at <= ?1 or user_id = ?2",
                params![now, form.user],
            )?;
            let waiting: i64 =
                t.query_row("select count(*) from invitation", [], |row| row.get(0))?;
            if waiting >= MAX {
                return Err(Error::Blocked {
                    reason: "too_many",
                    text: "200 invitations wait already: remove some first",
                });
            }
            t.execute(
                "insert into invitation (code_hash, created_by, user_id, name, created_at,
                     expires_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6)",
                params![hash, admin.id, form.user, name, now, now + LIFE_MS],
            )?;
            invitations(t, Some(t.last_insert_rowid()))
        })
        .await?;
    let made = made.pop().map(|invitation| Made { invitation, code });
    Ok((StatusCode::CREATED, Json(made)).into_response())
}

pub async fn remove(State(app): State<App>, Path(id): Path<i64>) -> Result<StatusCode> {
    let sql = "delete from invitation where id = ?1";
    match app.db.write(move |t| Ok(t.execute(sql, [id])?)).await? {
        0 => Err(Error::NotFound),
        _ => Ok(StatusCode::NO_CONTENT),
    }
}

/// The invitation that has this code, found by its hash like the token of a
/// session. Wrong, used and too old are the same answer.
fn find(connection: &Connection, code: &str) -> Result<Invitation> {
    let sql = "select id from invitation where code_hash = ?1";
    let id = connection.query_row(sql, [hash_token(code)], |row| row.get(0)).optional()?;
    let id = id.ok_or(Error::NotFound)?;
    invitations(connection, Some(id))?.pop().ok_or(Error::NotFound)
}

#[derive(Deserialize)]
pub struct Look {
    code: String,
}

#[derive(Serialize)]
pub struct Seen {
    from: String,
    name: String,
    /// It opens an account that exists.
    account: bool,
    expires_at: i64,
}

pub async fn look(State(app): State<App>, Json(form): Json<Look>) -> Result<Json<Seen>> {
    let Invitation { from, name, user, expires_at, .. } =
        app.db.read(move |connection| find(connection, &form.code)).await?;
    Ok(Json(Seen { from, name, account: user.is_some(), expires_at }))
}

#[derive(Deserialize)]
pub struct Acceptance {
    code: String,
    #[serde(default)]
    name: String,
    password: Option<String>,
    passkey: Option<NewPasskey>,
    #[serde(default)]
    device: String,
    #[serde(default)]
    app: bool,
}

pub async fn accept(
    State(app): State<App>,
    headers: HeaderMap,
    Json(form): Json<Acceptance>,
) -> Result<Response> {
    let code = form.code.clone();
    let invitation = app.db.read(move |connection| find(connection, &code)).await?;
    if invitation.user.is_none() {
        check_name(&form.name)?;
    }
    let way_in = WayIn::new(&app, &headers, form.password, form.passkey).await?;
    let gate = Arc::clone(&app.gate);
    let (user, token) = app
        .db
        .write(move |t| {
            // Again: another request may have used it, or it ended. If anything
            // below fails it is still there.
            let invitation = find(t, &form.code)?;
            t.execute("delete from invitation where id = ?1", [invitation.id])?;
            let user = match invitation.user {
                Some(user) => {
                    close(t, user)?;
                    user
                }
                None => create_user(t, &form.name, "", Role::Listener)?,
            };
            let token = create_session(t, user, &form.device)?;
            way_in.give(t, &gate, user)?;
            Ok((user, token))
        })
        .await?;
    tracing::info!(user, "an invitation was used");
    signed_in(&app, &headers, token, form.app).await
}
