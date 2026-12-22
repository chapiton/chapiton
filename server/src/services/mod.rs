//! The other programs that the server talks to, one file for each.

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use reqwest::Client;

use crate::Result;

/// The one HTTP client of the server, with its connections and certificates.
/// It is made at the first call: many servers never talk to anybody.
#[derive(Clone, Default)]
pub struct Outside(Arc<OnceLock<Client>>);

impl Outside {
    pub fn client(&self) -> Result<Client> {
        if let Some(client) = self.0.get() {
            return Ok(client.clone());
        }
        let client = Client::builder()
            .user_agent("Chapiton")
            .connect_timeout(Duration::from_secs(10))
            // Between two pieces of an answer, so that a long file may take hours.
            .read_timeout(Duration::from_secs(60))
            .build()?;
        Ok(self.0.get_or_init(|| client).clone())
    }
}
