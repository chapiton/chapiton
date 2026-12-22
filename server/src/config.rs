use std::{env, net::SocketAddr, path::PathBuf};

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: SocketAddr,
    pub data_dir: PathBuf,
    pub hosts: Vec<String>,
}

impl Config {
    /// Reads `CHAPITON_LISTEN`, `CHAPITON_DATA` and `CHAPITON_HOSTS`.
    ///
    /// The default address is local only: there are no user accounts yet, so
    /// nothing may be reachable from the network unless it is asked for.
    pub fn from_env() -> Result<Self, String> {
        let listen = env::var("CHAPITON_LISTEN").unwrap_or_else(|_| "127.0.0.1:7733".to_owned());
        Ok(Self {
            listen: listen
                .parse()
                .map_err(|_| format!("CHAPITON_LISTEN is not an address and a port: {listen}"))?,
            data_dir: env::var_os("CHAPITON_DATA").map_or_else(|| "data".into(), PathBuf::from),
            hosts: env::var("CHAPITON_HOSTS")
                .unwrap_or_default()
                .split(',')
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty())
                .collect(),
        })
    }
}
