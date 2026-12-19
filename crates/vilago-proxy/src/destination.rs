//! **Which addresses the proxy may connect to** (design, "Building it"):
//! public ones, and a private host its connection names as the person's own
//! (D5). Never the cloud metadata service, and never the install's own
//! loopback services.
//!
//! The ranges, and resolving once and connecting only to what was checked,
//! are fnox's (jdx/fnox, `src/proxy/destination.rs`, MIT, read at `8aea9ed`
//! on 2026-10-31). The code here is ours.

use ipnet::IpNet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::LazyLock;

/// Loopback, private, link-local (which holds the metadata service at
/// 169.254.169.254), carrier-grade NAT (Tailscale's 100.64/10), and reserved
/// space. IPv4-mapped IPv6 addresses are made IPv4 first, and NAT64 and 6to4
/// addresses are checked by the IPv4 address inside them.
static NOT_PUBLIC: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
    [
        "0.0.0.0/8",
        "10.0.0.0/8",
        "100.64.0.0/10",
        "127.0.0.0/8",
        "169.254.0.0/16",
        "172.16.0.0/12",
        "192.0.0.0/24",
        "192.0.2.0/24",
        "192.168.0.0/16",
        "198.18.0.0/15",
        "198.51.100.0/24",
        "203.0.113.0/24",
        "224.0.0.0/3",
        "::/96",
        "64:ff9b:1::/48",
        "100::/64",
        "2001:2::/48",
        "2001:db8::/32",
        "3fff::/20",
        "fc00::/7",
        "fe80::/10",
        "fec0::/10",
        "ff00::/8",
    ]
    .into_iter()
    .map(|n| n.parse().expect("a static network"))
    .collect()
});

pub(crate) fn is_public(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    if let IpAddr::V6(v6) = ip {
        if let Some(v4) = embedded_v4(v6) {
            return is_public(IpAddr::V4(v4));
        }
    }
    !NOT_PUBLIC.iter().any(|n| n.contains(&ip))
}

/// The IPv4 address a NAT64 (`64:ff9b::/96`) or 6to4 (`2002::/16`) address
/// reaches.
fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    let o = ip.octets();
    if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        Some(Ipv4Addr::new(o[12], o[13], o[14], o[15]))
    } else if s[0] == 0x2002 {
        Some(Ipv4Addr::new(o[2], o[3], o[4], o[5]))
    } else {
        None
    }
}

/// **Never, even when a connection names it as the person's own**: this
/// machine's loopback, where the harness's own services listen, and the
/// cloud metadata service. A person's own host is on their network, not
/// these.
pub(crate) fn never(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    // What a NAT64 or 6to4 address reaches, as `is_public` reads it (j2's N2).
    if let IpAddr::V6(v6) = ip {
        if let Some(v4) = embedded_v4(v6) {
            return never(IpAddr::V4(v4));
        }
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip == IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))
        || ip == IpAddr::V6(Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254))
}

/// **Where a host may be reached** (D5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    /// Public addresses only: every host but a named private one.
    Public,
    /// **Private addresses only** (deploy's P1 on #1358): a host reached
    /// because a connection names it as the person's own. A name can resolve
    /// anywhere, and a public answer for it would send the secret across the
    /// internet, in clear text over plain HTTP. So only what is neither
    /// public nor [`never`]: the person's network.
    PrivateOnly,
}

#[derive(Debug)]
pub(crate) enum Refusal {
    /// Every address the name has is private, and the turn named none of
    /// them as its own.
    Private,
    /// A named private host whose every address is public, or this machine.
    NotPrivate,
    Lookup(String),
}

impl Refusal {
    pub(crate) fn words(&self) -> String {
        match self {
            Refusal::Private => "the address is private or the metadata service; the proxy \
                                 reaches only public addresses and a private host a connection \
                                 names"
                .into(),
            Refusal::NotPrivate => "a connection names this host as the person's own, but \
                                    it doesn't resolve to their network: the proxy sends a \
                                    private host's secret only to a private address"
                .into(),
            Refusal::Lookup(e) => format!("could not look the host up: {e}"),
        }
    }
}

/// **Looked up once, checked, and only those addresses are used**, so a
/// second lookup can't rebind the name somewhere else.
pub(crate) async fn resolve(
    host: &str,
    port: u16,
    reach: Reach,
) -> Result<Vec<SocketAddr>, Refusal> {
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| Refusal::Lookup(e.to_string()))?
        .collect();
    keep(found, reach)
}

/// The addresses of `found` that `reach` allows, or why there are none.
/// Never this machine or the metadata service, whatever `reach` says.
pub(crate) fn keep(found: Vec<SocketAddr>, reach: Reach) -> Result<Vec<SocketAddr>, Refusal> {
    if found.is_empty() {
        return Err(Refusal::Lookup("no addresses".into()));
    }
    let ok: Vec<SocketAddr> = found
        .into_iter()
        .filter(|a| {
            !never(a.ip())
                && match reach {
                    Reach::Public => is_public(a.ip()),
                    Reach::PrivateOnly => !is_public(a.ip()),
                }
        })
        .collect();
    if ok.is_empty() {
        return Err(match reach {
            Reach::Public => Refusal::Private,
            Reach::PrivateOnly => Refusal::NotPrivate,
        });
    }
    Ok(ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_counts_as_public() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.1.10",
            "172.20.0.1",
            "169.254.169.254",
            "100.101.102.103",
            "0.0.0.0",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::a9fe:a9fe",
            "2002:a9fe:a9fe::1",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in ["140.82.112.6", "1.1.1.1", "2606:4700::1111"] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }

    #[test]
    fn a_named_private_host_is_reached_only_at_private_addresses() {
        let a = |s: &str| -> SocketAddr { s.parse().unwrap() };
        // A public answer for a name named as private: refused.
        assert!(matches!(
            keep(vec![a("93.184.216.34:8080")], Reach::PrivateOnly),
            Err(Refusal::NotPrivate)
        ));
        // Both kinds: only the private one is kept.
        assert_eq!(
            keep(
                vec![a("93.184.216.34:8080"), a("192.168.1.5:8080")],
                Reach::PrivateOnly
            )
            .unwrap(),
            vec![a("192.168.1.5:8080")]
        );
        // And never this machine, even named.
        assert!(matches!(
            keep(vec![a("127.0.0.1:8080")], Reach::PrivateOnly),
            Err(Refusal::NotPrivate)
        ));
        // Every other host: public only.
        assert_eq!(
            keep(
                vec![a("93.184.216.34:443"), a("10.0.0.2:443")],
                Reach::Public
            )
            .unwrap(),
            vec![a("93.184.216.34:443")]
        );
    }

    #[tokio::test]
    async fn a_private_address_is_reached_only_when_named_and_loopback_never() {
        assert!(matches!(
            resolve("localhost", 80, Reach::Public).await,
            Err(Refusal::Private)
        ));
        assert!(matches!(
            resolve("10.0.0.7", 8123, Reach::Public).await,
            Err(Refusal::Private)
        ));
        assert!(resolve("10.0.0.7", 8123, Reach::PrivateOnly).await.is_ok());
        assert!(matches!(
            resolve("1.1.1.1", 80, Reach::PrivateOnly).await,
            Err(Refusal::NotPrivate)
        ));
        for never in [
            "127.0.0.1",
            "169.254.169.254",
            "::1",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b::7f00:1",
        ] {
            assert!(
                matches!(
                    resolve(never, 80, Reach::PrivateOnly).await,
                    Err(Refusal::NotPrivate)
                ),
                "{never}"
            );
        }
    }
}
