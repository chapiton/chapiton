//! The sites that have a torrent.
//!
//! A private torrent belongs to each private site that has it, and the owner may
//! lose their account on any of them. So what an administrator allowed for one of
//! them says nothing for the others, even if only that one has it now. The account
//! is still there after the request, so what is known does not end with it.

use rusqlite::{Connection, Transaction, params};
use serde_json::json;

use super::settings;
use crate::{
    Result,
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

    /// What Prowlarr lists today for it. A person may give a site another name, or add
    /// it again, and then it has another number. If two sites of today share one of
    /// them each, nobody knows which one it is: it is both.
    fn today<'a>(&self, listed: &'a [Indexer]) -> Vec<&'a Indexer> {
        let is_same = |one: &&Indexer| one.id == self.id && one.name == self.name;
        if let Some(one) = listed.iter().find(is_same) {
            return vec![one];
        }
        listed.iter().filter(|one| one.id == self.id || one.name == self.name).collect()
    }
}

/// What a search found, by info hash, and all the sites of Prowlarr. A public site
/// that is not there any more is forgotten: nobody can ask about it.
pub fn learn(t: &Transaction, found: &[(String, Site)], listed: &[Indexer]) -> Result<()> {
    let mut statement = t.prepare_cached(
        "select distinct indexer_id, indexer from torrent_site where not private",
    )?;
    let public = statement
        .query_map([], |row| Ok(Site { id: row.get(0)?, name: row.get(1)?, private: false }))?;
    for site in public.collect::<rusqlite::Result<Vec<_>>>()? {
        let today = site.today(listed);
        let sql = if today.is_empty() {
            "delete from torrent_site where not private and indexer_id = ?1 and indexer = ?2"
        } else if today.iter().any(|one| one.private) {
            "update torrent_site set private = 1 where indexer_id = ?1 and indexer = ?2"
        } else {
            continue;
        };
        t.execute(sql, params![site.id, site.name])?;
    }
    found.iter().try_for_each(|(hash, site)| add(t, hash, site))
}

/// Once it was private there, it stays so.
pub fn add(t: &Transaction, hash: &str, site: &Site) -> Result<()> {
    t.prepare_cached(
        "insert into torrent_site (info_hash, indexer_id, indexer, private) values (?1, ?2, ?3, ?4)
         on conflict do update set private = max(private, excluded.private)",
    )?
    .execute(params![hash, site.id, site.name, site.private])?;
    Ok(())
}

/// For a backup that takes the place of this content. It does not know what was
/// learned since. This content may be damaged: a row that cannot be read is left out,
/// because nothing else would ever repair the database.
pub fn keep(before: &Connection, t: &Transaction) -> Result<()> {
    let mut statement =
        before.prepare("select info_hash, indexer_id, indexer, private from torrent_site")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        if let Ok((hash, id, name, private)) = <(String, _, _, _)>::try_from(row) {
            add(t, &hash, &Site { id, name, private })?;
        }
    }
    Ok(())
}

/// The one place that decides whether TorBox may have a torrent that `here` gives. If
/// a site that has it is private, or was, an administrator said so for each of these.
/// `None` if it may not. A doubt is private: so is a site that nobody can ask about.
pub fn torbox(
    connection: &Connection,
    here: &Site,
    hashes: &[String],
    listed: &[Indexer],
) -> Result<Option<PrivateToTorbox>> {
    let mut statement = connection.prepare_cached(
        "select indexer_id, indexer, private from torrent_site
         where info_hash in (select value from json_each(?1))",
    )?;
    let known = statement.query_map([json!(hashes).to_string()], |row| {
        Ok(Site { id: row.get(0)?, name: row.get(1)?, private: row.get(2)? })
    })?;
    let mut answer = PrivateToTorbox::Refused;
    for site in known.chain([Ok(here.clone())]) {
        let site = site?;
        let today = site.today(listed);
        if today.is_empty() {
            return Ok(None);
        }
        if site.private || today.iter().any(|one| one.private) {
            for one in today {
                if !settings::is_private_allowed(connection, one.id, &one.name)? {
                    return Ok(None);
                }
            }
            answer = PrivateToTorbox::AllowedByAdministrator;
        }
    }
    Ok(Some(answer))
}
