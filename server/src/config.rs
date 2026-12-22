use std::{env, net::SocketAddr, path::PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub data_dir: PathBuf,
}

impl Config {
    /// Reads `VEILLEE_LISTEN` and `VEILLEE_DATA`.
    ///
    /// The default address is local only: there are no user accounts yet, so
    /// nothing may be reachable from the network unless it is asked for.
    pub fn from_env() -> Result<Self, String> {
        let listen = env::var("VEILLEE_LISTEN").unwrap_or_else(|_| "127.0.0.1:7733".to_owned());
        Ok(Self {
            listen: listen
                .parse()
                .map_err(|_| format!("VEILLEE_LISTEN is not an address and a port: {listen}"))?,
            data_dir: env::var_os("VEILLEE_DATA").map_or_else(|| "data".into(), PathBuf::from),
        })
    }
}
