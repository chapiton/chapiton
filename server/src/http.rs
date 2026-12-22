use std::{net::IpAddr, sync::Arc};

use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{header, uri::Authority},
    middleware::{self, Next},
    response::Response,
    routing::{any, get},
};
use serde::Deserialize;

use crate::{
    Error, Result, accounts,
    app::App,
    backup, browse,
    catalog::{self, Library, Page, Sort},
    db::Db,
    jobs, listen, scan, web,
};

/// `hosts` are the domain names that the server is reached by, if any.
pub fn router(app: App, hosts: Vec<String>) -> Router {
    let not_found = || any(async || Error::NotFound);
    Router::new()
        .nest("/api/v1", api(&app))
        // An unknown API path is an error, never the web page.
        .route("/api", not_found())
        .route("/api/", not_found())
        .route("/api/{*path}", not_found())
        .fallback_service(get(web::serve))
        .layer(middleware::from_fn_with_state(Arc::from(hosts), check_host))
        // Outside of the check: monitoring tools call it by a container name,
        // and it reveals nothing.
        .route("/healthcheck", get(healthcheck))
        .with_state(app)
}

/// A new address is closed by default: it goes in the routes of its module, and
/// those need an account.
fn api(app: &App) -> Router<App> {
    let user = || middleware::from_fn_with_state(app.clone(), accounts::require_user);
    let admin = Router::new()
        .merge(accounts::admin_routes())
        .merge(browse::admin_routes())
        .merge(jobs::admin_routes())
        .merge(scan::admin_routes())
        .route_layer(middleware::from_fn(accounts::require_admin));
    Router::new()
        .route("/libraries", get(libraries))
        .route("/libraries/{id}/items", get(items))
        .merge(accounts::routes())
        .merge(browse::routes())
        .merge(listen::routes())
        .merge(scan::routes())
        .merge(admin)
        .route_layer(user())
        .merge(accounts::public_routes())
        .route_layer(middleware::from_fn_with_state(app.clone(), backup::enter))
        // Restoring waits for all the requests above, so it cannot be one.
        .merge(
            backup::admin_routes()
                .route_layer(middleware::from_fn(accounts::require_admin))
                .route_layer(user()),
        )
}

/// Refuses the domain names that nobody declared.
///
/// Any site can point its own name at this server's address, and its pages may
/// then read the answers (DNS rebinding). That needs a name: an address or
/// `localhost` in the request proves that the browser came here directly.
async fn check_host(
    State(hosts): State<Arc<[String]>>,
    request: Request,
    next: Next,
) -> Result<Response> {
    if let Some(value) = request.headers().get(header::HOST) {
        let authority = Authority::try_from(value.as_bytes()).map_err(|_| Error::UnknownHost)?;
        let host = authority.host().trim_matches(['[', ']']);
        let known = host.parse::<IpAddr>().is_ok()
            || host.eq_ignore_ascii_case("localhost")
            || hosts.iter().any(|name| host.eq_ignore_ascii_case(name));
        if !known {
            return Err(Error::UnknownHost);
        }
    }
    Ok(next.run(request).await)
}

/// Healthy means that the database answers, not only that the port is open.
async fn healthcheck(State(db): State<Db>) -> Result<&'static str> {
    db.read(|connection| Ok(connection.query_row("select 1", [], |_| Ok("OK"))?)).await
}

async fn libraries(State(db): State<Db>) -> Result<Json<Vec<Library>>> {
    db.read(catalog::libraries).await.map(Json)
}

#[derive(Deserialize)]
struct PageQuery {
    #[serde(default)]
    sort: Sort,
    after: Option<String>,
    limit: Option<u32>,
}

async fn items(
    State(db): State<Db>,
    Path(library): Path<i64>,
    Query(query): Query<PageQuery>,
) -> Result<Json<Page>> {
    db.read(move |connection| {
        let limit = query.limit.unwrap_or(50);
        catalog::page(connection, library, query.sort, query.after.as_deref(), limit)
    })
    .await
    .map(Json)
}
