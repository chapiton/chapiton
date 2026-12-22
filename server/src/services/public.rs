//! Addresses that nobody here typed: a redirection, or a link in an answer.
//!
//! Whoever wrote them could send the server to the router of the user, to
//! another machine of the house, or to itself. They only reach the Internet.

use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

use reqwest::{
    RequestBuilder, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{HeaderMap, LOCATION},
};

use super::{Problem, Service};
use crate::{Error, Result, app::App};

/// Of one file.
pub(super) const MAX_REDIRECTIONS: usize = 5;

/// Why a connection was not made. It names no address.
#[derive(Debug)]
struct NotPublic;

impl fmt::Display for NotPublic {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("this name does not lead to a public address")
    }
}

impl std::error::Error for NotPublic {}

/// Finds the address of a name for the connection itself: a name that is looked
/// up first and used later may lead somewhere else by then.
pub(super) struct PublicNames;

impl Resolve for PublicNames {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            Ok(Box::new(only_public(found)?.into_iter()) as Addrs)
        })
    }
}

fn only_public(
    found: impl Iterator<Item = SocketAddr>,
) -> std::result::Result<Vec<SocketAddr>, NotPublic> {
    let public: Vec<_> = found.filter(|address| is_public(address.ip())).collect();
    if public.is_empty() { Err(NotPublic) } else { Ok(public) }
}

fn is_public(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V4(ip) => return is_public_4(ip),
        IpAddr::V6(ip) => ip.segments(),
    };
    let inside = |high: u16, low: u16| {
        is_public_4(Ipv4Addr::from_bits(u32::from(high) << 16 | u32::from(low)))
    };
    match ip {
        // Version 4 inside version 6: by the system, by a gateway, by a tunnel.
        [0, 0, 0, 0, 0, 0xffff, high, low]
        | [0x64, 0xff9b, 0, 0, 0, 0, high, low]
        | [0x2002, high, low, ..] => inside(high, low),
        // Kept for protocols and for examples.
        [0x2001, 0..0x200 | 0xdb8, ..] | [0x3fff, 0..0x1000, ..] => false,
        // Everything else that is public starts like this.
        [first, ..] => first & 0xe000 == 0x2000,
    }
}

fn is_public_4(ip: Ipv4Addr) -> bool {
    !matches!(
        ip.octets(),
        // This machine, a private network, or a machine beside us.
        [0 | 10 | 127, ..] | [172, 16..32, ..] | [192, 168, ..] | [169, 254, ..]
        // Between a provider and its clients, and private networks over the Internet.
        | [100, 64..128, ..]
        // Kept for protocols, for examples and for measures.
        | [192, 0, 0 | 2, _] | [198, 18 | 19, ..] | [198, 51, 100, _] | [203, 0, 113, _]
        // For groups, and for later.
        | [224..=255, ..]
    )
}

/// A question to an address that a stranger wrote. It carries no key.
///
/// `home` is the address that an administrator typed for this program. It is
/// often on the private network, and may send to another page of its own.
pub(super) fn ask(
    app: &App,
    service: Service,
    url: &Url,
    home: Option<&Url>,
) -> Result<RequestBuilder> {
    // The same scheme, name and port.
    if home.is_some_and(|home| home.origin() == url.origin()) {
        return Ok(app.outside.client()?.get(url.clone()));
    }
    let host = url.host_str().filter(|_| matches!(url.scheme(), "http" | "https"));
    let host = host.ok_or(Error::Outside(service, Problem::BadRelease))?;
    // A number is not looked up: the connection would use it as it is.
    let number = host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>();
    let port = url.port_or_known_default().unwrap_or_default();
    let is_allowed =
        |ip| is_public(ip) || app.outside.fixed().strangers.contains(&SocketAddr::new(ip, port));
    if number.is_ok_and(|ip| !is_allowed(ip)) {
        tracing::warn!(%service, "a link leads to an address that is not public");
        return Err(Error::Outside(service, Problem::NotPublic));
    }
    Ok(app.outside.public_client()?.get(url.clone()))
}

/// Whether a call failed because of the address that a name leads to.
pub(super) fn is_refusal(error: &reqwest::Error) -> bool {
    let mut cause = std::error::Error::source(error);
    while let Some(error) = cause {
        if error.is::<NotPublic>() {
            return true;
        }
        cause = error.source();
    }
    false
}

/// Where an answer sends to, as it is written.
pub(super) fn next(headers: &HeaderMap) -> Option<&str> {
    headers.get(LOCATION)?.to_str().ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn only_the_internet_is_public() {
        for private in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.255.254",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "239.1.1.1",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fe80::1",
            "fec0::1",
            "fc00::1",
            "fd12:3456::1",
            "ff02::1",
            "2001:db8::1",
            "3fff::1",
            "2001::1",
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
            "::127.0.0.1",
            "64:ff9b::10.0.0.1",
            "64:ff9b:1::808:808",
            "2002:c0a8:101::1",
            "2002:7f00:1::",
            "::ffff:0:127.0.0.1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in [
            "1.1.1.1",
            "9.9.9.9",
            "100.63.0.1",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "192.167.0.1",
            "192.169.0.1",
            "169.253.0.1",
            "223.255.255.255",
            "2606:4700::1111",
            "2a00:1450::1",
            "::ffff:1.1.1.1",
            "64:ff9b::1.1.1.1",
            "2002:101:101::1",
        ] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }

    #[test]
    fn a_name_with_two_addresses_keeps_the_public_one() {
        let address = |text: &str| SocketAddr::new(text.parse().unwrap(), 0);
        let both = [address("192.168.1.1"), address("1.1.1.1"), address("::1")];
        assert_eq!(only_public(both.into_iter()).unwrap(), [address("1.1.1.1")]);
        assert!(only_public(both.into_iter().take(1)).is_err());
    }
}
