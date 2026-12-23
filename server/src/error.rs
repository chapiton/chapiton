use std::io::ErrorKind;

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

use crate::services::{Problem, Service};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    BadRequest(&'static str),
    /// No session, or a session that ended.
    #[error("sign in first")]
    Unauthorized,
    #[error("wrong name or password")]
    WrongPassword,
    /// Of the first start.
    #[error("wrong code: it is in the log of the server")]
    WrongCode,
    /// The same words whatever is wrong with it.
    #[error("this passkey is refused")]
    Passkey,
    /// The session is right, but it may be somebody else who found the device open.
    #[error("prove first that it is you")]
    Proof,
    #[error("too many tries: wait a moment")]
    TooManyTries,
    #[error("not allowed")]
    Forbidden,
    #[error("the request came too slowly: send it again")]
    TooSlow,
    #[error("{0}")]
    Conflict(&'static str),
    /// The same, with a word that the page turns into a sentence.
    #[error("{text}")]
    Blocked { reason: &'static str, text: &'static str },
    /// Its disk is away, or is another one. An administrator reads this text.
    #[error(
        "the folder {folder} of the library \"{library}\" is not the one that was there: bring its \
         disk back, or accept the folder as it is"
    )]
    OtherFolder { library: String, folder: String },
    #[error("unknown host name: declare it in CHAPITON_HOSTS")]
    UnknownHost,
    /// Another program refused, or did not answer. The client reads this text:
    /// no key and no address in it.
    #[error("{0}")]
    Service(String),
    /// The same, for the programs of `services/`: the caller can tell why.
    #[error("{0}: {1}")]
    Outside(Service, Problem),
    /// Said in every case: only a person can do something about it.
    #[error("the disk is full")]
    DiskFull,
    /// A restore failed after it began. The text says what is where: the client
    /// reads it.
    #[error("{0}. {1}")]
    HalfDone(Box<Error>, String),
    #[error("database: {0}")]
    Database(rusqlite::Error),
    #[error("the database was written by a newer version ({found}, this one knows {known})")]
    NewerDatabase { found: u32, known: u32 },
    #[error("i/o: {0}")]
    Io(std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    /// The database closure panicked, or the database is shutting down.
    #[error("the database operation did not finish")]
    Interrupted,
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DiskFull) => Self::DiskFull,
            _ => Self::Database(error),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::DiskFull,
            _ => Self::Io(error),
        }
    }
}

/// The address may hold a key, so it is taken off.
impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        let what = if error.is_timeout() {
            "it did not answer in time"
        } else if error.is_connect() {
            "no connection"
        } else if error.is_decode() {
            "the answer is not the expected one"
        } else {
            "the call failed"
        };
        tracing::warn!(error = %error.without_url(), "call to another program");
        Self::Service(what.to_owned())
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (cause, places) = match &self {
            Self::HalfDone(cause, places) => (&**cause, Some(places)),
            cause => (cause, None),
        };
        let status = match cause {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::BadRequest(_) | Self::WrongCode => StatusCode::BAD_REQUEST,
            Self::Unauthorized | Self::WrongPassword | Self::Passkey => StatusCode::UNAUTHORIZED,
            Self::TooManyTries => StatusCode::TOO_MANY_REQUESTS,
            Self::TooSlow => StatusCode::REQUEST_TIMEOUT,
            Self::Forbidden | Self::Proof | Self::UnknownHost => StatusCode::FORBIDDEN,
            Self::Conflict(_) | Self::Blocked { .. } | Self::OtherFolder { .. } => {
                StatusCode::CONFLICT
            }
            Self::Service(_) | Self::Outside(..) => StatusCode::BAD_GATEWAY,
            Self::DiskFull => {
                tracing::error!("the disk is full");
                StatusCode::INSUFFICIENT_STORAGE
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        // The cause of a server error goes to the log, never to the client.
        let mut message = if status == StatusCode::INTERNAL_SERVER_ERROR {
            tracing::error!(error = %self, "request failed");
            "internal error".to_owned()
        } else {
            cause.to_string()
        };
        if let Some(places) = places {
            message = format!("{message}. {places}");
        }
        let mut body = json!({ "error": message });
        let reason = match self {
            Self::Blocked { reason, .. } => Some(reason),
            // Never for a wrong password: the page then goes back to its first screen.
            Self::Unauthorized => Some("signed_out"),
            Self::WrongCode => Some("wrong_code"),
            Self::Passkey => Some("passkey"),
            Self::Proof => Some("proof"),
            _ => None,
        };
        if let Some(reason) = reason {
            body["reason"] = json!(reason);
        }
        if let Self::Outside(service, problem) = self {
            body["service"] = json!(service);
            body["problem"] = json!(problem);
        }
        (status, Json(body)).into_response()
    }
}
