// SPDX-License-Identifier: Apache-2.0
fn accounts(source: &str) -> Vec<(&str, u32)> {
    source
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .map(|line| {
            let entry = line
                .strip_prefix("RDEHOST_TEST_ACCOUNT(")
                .and_then(|s| s.strip_suffix(')'))
                .expect("invalid test account line");
            let (name, uid) = entry.split_once(", ").expect("invalid test account entry");
            let mut letters = name.bytes();
            assert!(
                letters.next().is_some_and(|c| c.is_ascii_lowercase())
                    && letters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()),
                "invalid test account name"
            );
            assert!(
                !uid.is_empty() && uid.bytes().all(|c| c.is_ascii_digit()),
                "invalid test account UID"
            );
            (name, uid.parse().expect("invalid test account UID"))
        })
        .collect()
}

pub fn require_uid(real: u32, effective: u32) -> u32 {
    let accounts = accounts(include_str!("../test_accounts.inc"));
    assert_eq!(real, effective, "real and effective test UIDs must match");
    assert!(
        accounts.iter().any(|(_, uid)| *uid == real),
        "UID must be a listed test account"
    );
    real
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shared_list_contains_both_accounts() {
        assert_eq!(
            accounts(include_str!("../test_accounts.inc")),
            [("bear", 1001), ("bear2", 1002)]
        );
    }

    #[test]
    fn malformed_lines_are_rejected_even_after_a_valid_account() {
        for line in [
            "bear 1001",
            "RDEHOST_TEST_ACCOUNT(bear, 1001",
            "RDEHOST_TEST_ACCOUNT(, 1001)",
            "RDEHOST_TEST_ACCOUNT(Bear, 1001)",
            "RDEHOST_TEST_ACCOUNT(bear, -1)",
            "RDEHOST_TEST_ACCOUNT(bear, 1001x)",
            "RDEHOST_TEST_ACCOUNT(bear, 1001) extra",
        ] {
            let source = format!("RDEHOST_TEST_ACCOUNT(bear, 1001)\n{line}\n");
            assert!(
                std::panic::catch_unwind(|| accounts(&source)).is_err(),
                "{line}"
            );
        }
    }
}
