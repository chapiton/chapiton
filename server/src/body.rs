//! What a client sends after its headers: as slowly as it wants, and sometimes
//! never whole.
//!
//! It is looked at here while a handler reads it, whatever reads it, so there is
//! nothing to add to a new address.

use std::{
    future::{pending, ready},
    time::{Duration, Instant},
};

use axum::{
    body::{Body, BodyDataStream, Bytes, HttpBody},
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use futures_util::{Stream, StreamExt, stream};
use tokio::{sync::oneshot, time::timeout};

use crate::{Error, Result, app::App};

/// How long the server waits for a client. Only the tests choose.
#[derive(Clone, Copy)]
pub struct Patience {
    /// For a whole body, and one second more for each KiB that came. So a file may
    /// take hours, and a phone on a bad network has the time to send what it kept.
    pub body: Duration,
    /// For the next piece of it.
    pub piece: Duration,
    /// Between two looks at who listens, while a file is sent.
    pub look: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self {
            body: Duration::from_secs(30),
            piece: Duration::from_secs(2 * 60),
            look: Duration::from_secs(60),
        }
    }
}

/// An error is the one of the connection.
type Piece = std::result::Result<Bytes, axum::Error>;

/// Runs the request with the body that `change` makes of its own. An error in it
/// is the answer, at once: the handler stops there, as if its client had left. It
/// never takes for the whole what is only the start.
async fn run<S>(request: Request, next: Next, change: impl FnOnce(BodyDataStream) -> S) -> Response
where
    S: Stream<Item = Result<Piece>> + Send + 'static,
{
    // As most of them.
    if request.body().is_end_stream() {
        return next.run(request).await;
    }
    let (refuse, refused) = oneshot::channel();
    let mut refuse = Some(refuse);
    let request = request.map(|body| {
        Body::from_stream(change(body.into_data_stream()).then(move |piece| {
            let piece = piece.map_err(|error| refuse.take().map(|refuse| refuse.send(error)));
            async {
                match piece {
                    Ok(piece) => piece,
                    Err(_) => pending().await,
                }
            }
        }))
    });
    tokio::select! {
        response = next.run(request) => response,
        Ok(error) = refused => error.into_response(),
    }
}

/// Gives up a body that does not come. Only the time when the server waits for the
/// client counts.
pub(crate) async fn in_time(State(app): State<App>, request: Request, next: Next) -> Response {
    let patience = app.patience;
    let read = move |(mut body, left): (BodyDataStream, Duration)| async move {
        let asked = Instant::now();
        let Ok(piece) = timeout(left.min(patience.piece), body.next()).await else {
            return Some((Err(Error::TooSlow), (body, left)));
        };
        let piece = piece?;
        let came = piece.as_ref().map_or(0, Bytes::len) as u64;
        let left = left.saturating_sub(asked.elapsed()) + Duration::from_secs(came) / 1024;
        Some((Ok(piece), (body, left)))
    };
    run(request, next, |body| stream::unfold((body, patience.body), read)).await
}

/// Asks `check` once the whole body is there. The handler waits for the end, so it
/// does nothing before the answer.
pub(crate) async fn then(
    request: Request,
    next: Next,
    check: impl Future<Output = Result<()>> + Send + 'static,
) -> Response {
    let check = stream::once(check).filter_map(|checked| ready(checked.err().map(Err)));
    run(request, next, |body| body.map(Ok).chain(check)).await
}
