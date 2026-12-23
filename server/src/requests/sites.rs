//! The sites that have a torrent.
//!
//! A private torrent belongs to each private site that has it, and the owner may
//! lose their account on any of them. So what an administrator allowed for one of
//! them says nothing for the others, even if only that one has it now.

use rusqlite::{Connection, Transaction, params};
use serde_json::json;

use super::settings;
use crate::{
    Result,
    app::App,
    services::{
        PrivateToTorbox,
        prowlarr::{Indexer, Release},
    },
};

/// The number, the name and what is known of it are never those of two sites.
#[derive(Clone)]
pub struct Site {
    pub id: i64,
    pub name: String,
    pub private: bool,
}

impl Site {
    pub fn of(release: &Release) -> Self {
        let private = release.private || release.link.private;
        Self { id: release.indexer_id, name: release.indexer.clone(), private }
    }
}

/// What a search found, by the key of the release, and all the sites of Prowlarr. A
/// public site that is not there any more is forgotten: nobody can ask about it. But
/// if its number is a private one now, it may be the same one with another name.
pub fn learn(
    t: &Transaction,
    request: i64,
    found: &[(String, Site)],
    listed: &[Indexer],
) -> Result<()> {
    let all = listed.iter().map(|site| json!([site.id, site.name, site.private]));
    let all = json!(all.collect::<Vec<_>>()).to_string();
    t.execute(
        "update release_site set private = 1 where request_id = ?1
             and exists (select 1 from json_each(?2) where value ->> 0 = indexer_id
                 and value ->> 2)",
        params![request, all],
    )?;
    t.execute(
        "delete from release_site where request_id = ?1 and not private
             and not exists (select 1 from json_each(?2) where value ->> 0 = indexer_id
                 and value ->> 1 = indexer)",
        params![request, all],
    )?;
    found.iter().try_for_each(|(key, site)| add(t, request, key, site))
}

/// Once it was private there, it stays so.
pub fn add(t: &Transaction, request: i64, key: &str, site: &Site) -> Result<()> {
    t.prepare_cached(
        "insert into release_site (release_key, request_id, indexer_id, indexer, private)
         select ?1, ?2, ?3, ?4, ?5 where exists (select 1 from request where id = ?2)
         on conflict do update set private = max(private, excluded.private)",
    )?
    .execute(params![key, request, site.id, site.name, site.private])?;
    Ok(())
}

/// Every site that is known for one of these keys. What another request knows of a
/// private one counts too.
pub fn of(connection: &Connection, request: i64, keys: &[String]) -> Result<Vec<Site>> {
    let mut statement = connection.prepare_cached(
        "select indexer_id, indexer, max(private) from release_site
         where release_key in (select value from json_each(?1)) and (private or request_id = ?2)
         group by indexer_id, indexer",
    )?;
    let sites = statement.query_map(params![json!(keys).to_string(), request], |row| {
        Ok(Site { id: row.get(0)?, name: row.get(1)?, private: row.get(2)? })
    })?;
    Ok(sites.collect::<rusqlite::Result<_>>()?)
}

/// The one place that decides whether TorBox may have a torrent that `here` gives. If
/// a site of it is private, an administrator said so for each private one. `None` if
/// it may not.
pub async fn torbox(app: &App, here: &Site, sites: &[Site]) -> Result<Option<PrivateToTorbox>> {
    let mut answer = PrivateToTorbox::Refused;
    for site in sites.iter().chain([here]).filter(|site| site.private) {
        if !settings::rule(app, &site.name, site.id, true).await?.private_to_torbox {
            return Ok(None);
        }
        answer = PrivateToTorbox::AllowedByAdministrator;
    }
    Ok(Some(answer))
}
