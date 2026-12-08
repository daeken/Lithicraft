//! FNV-1a 64-bit, the change detector the MCP tools already report.
//!
//! It is not a cryptographic digest; it is used here so the runner can recompute
//! the value from the bytes it received and compare it with the server's number
//! without agreeing on a hash dependency.

const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const PRIME: u64 = 0x0000_0100_0000_01b3;

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// The lowercase 16-hex form the MCP tools report.
pub fn hex(hash: u64) -> String {
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_published_vectors() {
        assert_eq!(hex(fnv1a64(b"")), "cbf29ce484222325");
        assert_eq!(hex(fnv1a64(b"a")), "af63dc4c8601ec8c");
        assert_eq!(hex(fnv1a64(b"foobar")), "85944171f73967e8");
    }
}
