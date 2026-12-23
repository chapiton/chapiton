//! The sites that have a torrent.
//!
//! A private torrent belongs to each private site that has it, and the owner may
//! lose their account on any of them. So what an administrator allowed for one of
//! them says nothing for the others, even if only that one has it now. The account
//! is still there after the request, so what is known does not end with it.

use rusqlite::{Connection, Row, Transaction, params};
use serde_json::json;

use super::settings;
use crate::{
    Result,
    services::{
        PrivateToTorbox,
        prowlarr::{Indexer, Release},
    },
};

/// The number, the name and what is known of it are never those of two sites. The name
/// says which one it is: Prowlarr gives the number to another one if it is installed
/// again.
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

    /// From its number, its name and whether it is private. One damaged byte in a name
    /// must not hide what is known, nor stop every search.
    fn read(row: &Row) -> rusqlite::Result<Self> {
        let name = String::from_utf8_lossy(row.get_ref(1)?.as_bytes()?).into_owned();
        Ok(Self { id: row.get(0)?, name, private: row.get(2)? })
    }

    /// Whether it is private, or was. If nobody has its name in Prowlarr now, the one
    /// with its number may be the same site: a doubt is private.
    fn is_private(&self, listed: &[Indexer]) -> bool {
        let is_there = listed.iter().any(|one| one.name == self.name);
        let is_it = |one: &Indexer| {
            if is_there { one.name == self.name } else { one.id == self.id }
        };
        self.private || listed.iter().any(|one| one.private && is_it(one))
    }
}

/// What a search found, by info hash, and all the sites of Prowlarr. Those that are not
/// there any more stay: they may come back.
pub fn learn(t: &Transaction, found: &[(String, Site)], listed: &[Indexer]) -> Result<()> {
    let mut statement = t.prepare_cached(
        "select distinct indexer_id, indexer, private from torrent_site where not private",
    )?;
    let public = statement.query_map([], Site::read)?.collect::<rusqlite::Result<Vec<_>>>()?;
    for site in public.iter().filter(|site| site.is_private(listed)) {
        let sql = "update torrent_site set private = 1 where indexer_id = ?1 and indexer = ?2";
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
/// learned since. This content may be damaged, and nothing else would ever repair it.
pub fn keep(before: &Connection, t: &Transaction) -> Result<()> {
    let mut statement =
        before.prepare("select indexer_id, indexer, private, info_hash from torrent_site")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        match row.get::<_, String>(3) {
            Ok(hash) => add(t, &hash, &Site::read(row)?)?,
            Err(error) => tracing::warn!(%error, "nobody can read which torrent a site had"),
        }
    }
    Ok(())
}

/// Each name that a private site had, with one of its numbers.
pub fn private(connection: &Connection) -> Result<Vec<Site>> {
    let mut statement = connection.prepare_cached(
        "select max(indexer_id), indexer, 1 from torrent_site where private group by indexer",
    )?;
    let sites = statement.query_map([], Site::read)?;
    Ok(sites.collect::<rusqlite::Result<_>>()?)
}

/// The one place that decides whether TorBox may have a torrent that `here` gives. If
/// a site that has it is private, or was, an administrator said so for each of these.
/// Or else the names of those that are in the way.
pub fn torbox(
    connection: &Connection,
    here: &Site,
    hashes: &[String],
    listed: &[Indexer],
) -> Result<std::result::Result<PrivateToTorbox, Vec<String>>> {
    let mut statement = connection.prepare_cached(
        "select indexer_id, indexer, private from torrent_site
         where info_hash in (select value from json_each(?1))",
    )?;
    let known = statement.query_map([json!(hashes).to_string()], Site::read)?;
    let mut sites = known.collect::<rusqlite::Result<Vec<_>>>()?;
    sites.push(here.clone());
    sites.retain(|site| site.is_private(listed));
    let mut names: Vec<_> = sites.into_iter().map(|site| site.name).collect();
    if names.is_empty() {
        return Ok(Ok(PrivateToTorbox::Refused));
    }
    names.sort_unstable();
    names.dedup();
    settings::keep_those_that_refuse(connection, &mut names)?;
    Ok(if names.is_empty() { Ok(PrivateToTorbox::AllowedByAdministrator) } else { Err(names) })
}
