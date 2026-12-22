use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    BadRequest(&'static str),
    #[error("unknown host name: declare it in CHAPITON_HOSTS")]
    UnknownHost,
    #[error("database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("the database was written by a newer version ({found}, this one knows {known})")]
    NewerDatabase { found: u32, known: u32 },
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    /// The database closure panicked, or the database is shutting down.
    #[error("the database operation did not finish")]
    Interrupted,
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match self {
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::UnknownHost => StatusCode::FORBIDDEN,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        // The cause of a server error goes to the log, never to the client.
        let message = if status.is_server_error() {
            tracing::error!(error = %self, "request failed");
            "internal error".to_owned()
        } else {
            self.to_string()
        };
        (status, Json(json!({ "error": message }))).into_response()
    }
}
