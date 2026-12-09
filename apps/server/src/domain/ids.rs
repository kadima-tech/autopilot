//! Port of `apps/plugin-host/src/domain/ids.ts`.

/// Short, prefixed ids: the prefix and ten hex characters of a random UUID.
/// The prefix is for humans reading logs, not semantics.
pub fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 5];
    getrandom::getrandom(&mut bytes).expect("the OS random source is available");
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}_{hex}")
}

/// `crypto.randomUUID()`: a version 4 UUID.
pub fn random_uuid() -> String {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).expect("the OS random source is available");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

#[cfg(test)]
mod tests {
    #[test]
    fn ids_have_the_prefix_and_ten_hex_characters() {
        let id = super::new_id("rpol");
        assert_eq!(id.len(), "rpol_".len() + 10);
        assert!(id.starts_with("rpol_") && id[5..].chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(super::new_id("x"), super::new_id("x"));
    }

    #[test]
    fn uuids_are_version_4() {
        let id = super::random_uuid();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
    }
}
