//! What the administrator chose in the page. Nothing here needs a restart.

use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::{Serialize, de::DeserializeOwned};

use crate::Result;

/// `None` if it was never set, or if an older version wrote it differently.
pub fn get<T: DeserializeOwned>(connection: &Connection, key: &str) -> Result<Option<T>> {
    let value = connection
        .prepare_cached("select value from setting where key = ?1")?
        .query_row([key], |row| row.get::<_, String>(0))
        .optional()?;
    Ok(value.and_then(|value| serde_json::from_str(&value).ok()))
}

pub fn set<T: Serialize>(t: &Transaction, key: &str, value: &T) -> Result<()> {
    t.execute(
        "insert into setting values (?1, ?2) on conflict (key) do update set value = excluded.value",
        (key, serde_json::to_string(value)?),
    )?;
    Ok(())
}
