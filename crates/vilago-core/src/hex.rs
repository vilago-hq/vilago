//! **Bytes as lowercase hex, and fresh random ids in it** (#1615, #1575 step
//! 7.0). The harness wrote both out in several places. They live here, so a
//! crate moved out of `vilago` takes no copy along.
//!
//! Only copies whose output is the same, length, alphabet and case, call
//! these. One that differs keeps its own code, with a line saying why.

/// **`bytes` as lowercase hex**, two digits a byte: `[0x0a, 0xff]` is
/// `"0aff"`.
pub fn encode(bytes: &[u8]) -> String {
    bytes.iter().map(|x| format!("{x:02x}")).collect()
}

/// **`n` bytes from the kernel's random source, as [`encode`] writes them**:
/// `2 * n` lowercase hex digits. An error only when the kernel has no
/// randomness to give.
pub fn random(n: usize) -> Result<String, getrandom::Error> {
    let mut b = vec![0u8; n];
    getrandom::getrandom(&mut b)?;
    Ok(encode(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_is_two_lowercase_digits_a_byte() {
        assert_eq!(encode(&[]), "");
        assert_eq!(encode(&[0x00, 0x0a, 0xff, 0x10, 0xab]), "000aff10ab");
    }

    #[test]
    fn a_random_id_is_twice_its_bytes_in_lowercase_hex_and_fresh() {
        let a = random(24).unwrap();
        assert_eq!(a.len(), 48);
        assert!(a
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_ne!(a, random(24).unwrap());
        assert_eq!(random(0).unwrap(), "");
    }
}
