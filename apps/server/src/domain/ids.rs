//! Port of `apps/api/src/domain/ids.ts`.

/// Short, prefixed ids: the prefix and ten hex characters of a random UUID.
/// The prefix is for humans reading logs, not semantics.
pub fn new_id(prefix: &str) -> String {
    let mut bytes = [0u8; 5];
    getrandom::getrandom(&mut bytes).expect("the OS random source is available");
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}_{hex}")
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
}
