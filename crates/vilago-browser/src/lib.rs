//! **An agent's Chrome, run by the harness** (#1110). agent-browser's
//! `vilago chrome` asks the harness for a Chrome through the turn's tools.
//! The harness starts one in a Landlock domain of its own, not nested in any
//! agent's ([`host`]), and puts a relay between it and agent-browser
//! ([`relay`]). The relay passes what agent-browser uses and nothing that
//! reads a cookie ([`filter`]). Chrome's DevTools go over a pipe, so no
//! other agent can dial them. The design:
//! `docs/designs/2026-10-19-website-logins-lld.md` §4.1-4.4.

pub mod args;
pub mod cookies;
pub mod copy;
pub mod domain;
pub mod fill;
pub mod filter;
pub mod host;
pub mod pay;
pub mod relay;
pub mod storage;

/// **The harness runs in its container** when this is `1`: the vilago
/// crate's `reauth::IN_CONTAINER`, which a test there holds equal. The
/// harness runs Chrome only there (LLD §4.1).
pub const IN_CONTAINER: &str = "VILAGO_IN_CONTAINER";

/// `bytes` from the kernel's random source, as hex: a relay's keys. Not
/// `vilago_core::hex::random`: vilago-core is only a dev-dependency here,
/// and brings sqlite along (#1615).
pub fn random_hex(bytes: usize) -> anyhow::Result<String> {
    let mut b = vec![0u8; bytes];
    getrandom::getrandom(&mut b).map_err(|e| anyhow::anyhow!("random bytes: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// **128 bits from the kernel's random source, in 22 letters and digits**: a
/// Chrome's id. As many bits as 32 hex, in a name short enough for Chrome's
/// socket under the live home (`host::new_chrome_dirs`, 2026-10-23).
pub fn random_id() -> anyhow::Result<String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| anyhow::anyhow!("random bytes: {e}"))?;
    Ok(in_62(u128::from_le_bytes(b)))
}

/// The letters and digits of a [`random_id`].
const DIGITS: &[u8; 62] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// `n` in 22 base-62 digits, least first: 62^22 > 2^128, so every bit is
/// in them.
fn in_62(mut n: u128) -> String {
    (0..22)
        .map(|_| {
            let d = DIGITS[(n % 62) as usize];
            n /= 62;
            char::from(d)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_random_key_is_hex_of_the_length_asked_and_never_the_same_twice() {
        let a = super::random_hex(16).unwrap();
        let b = super::random_hex(16).unwrap();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    /// **A Chrome's id is 128 bits in 22 letters and digits** (2026-10-23):
    /// every value comes back from its digits, the largest too.
    #[test]
    fn a_chromes_id_keeps_all_128_bits_in_22_letters_and_digits() {
        let back = |s: &str| {
            s.bytes().rev().fold(0u128, |n, c| {
                n * 62 + super::DIGITS.iter().position(|&d| d == c).unwrap() as u128
            })
        };
        for n in [0, 1, 61, 62, u128::from(u64::MAX), u128::MAX - 1, u128::MAX] {
            let s = super::in_62(n);
            assert_eq!(s.len(), 22);
            assert!(s.chars().all(|c| c.is_ascii_alphanumeric()), "{s}");
            assert_eq!(back(&s), n, "{s}");
        }
        let (a, b) = (super::random_id().unwrap(), super::random_id().unwrap());
        assert_eq!(a.len(), 22);
        assert_ne!(a, b);
    }
}
