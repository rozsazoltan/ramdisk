pub fn valid_sid(sid: &str) -> bool {
    sid.strip_prefix("S-1-").is_some_and(|rest| {
        rest.split('-').count() >= 2
            && rest
                .split('-')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_numeric_sids() {
        assert!(valid_sid("S-1-5-21-1004336348-1177238915-682003330-1001"));
        assert!(valid_sid("S-1-5-18"));
    }

    #[test]
    fn rejects_invalid_sids() {
        assert!(!valid_sid(""));
        assert!(!valid_sid("S-2-5-18"));
        assert!(!valid_sid("S-1-"));
        assert!(!valid_sid("S-1-5-"));
        assert!(!valid_sid("S-1-5-abc"));
        assert!(!valid_sid("S-1-5--18"));
    }
}
