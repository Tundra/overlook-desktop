//! Handle (phone number / email) normalization.
//!
//! Messages stores handles inconsistently: `+15551234567`, `15551234567`,
//! `5551234567`, or an email address. Normalizing matters later when matching
//! against the people you added; for now it also gives the UI a stable display form.

/// Normalize a handle for comparison. Emails lowercase; phone numbers reduce to
/// E.164-ish digits with a leading `+`.
pub fn normalize(handle: &str) -> String {
    let trimmed = handle.trim();
    if trimmed.contains('@') {
        return trimmed.to_lowercase();
    }

    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return trimmed.to_string();
    }

    // 10 digits is a bare NANP number; assume +1.
    match digits.len() {
        10 => format!("+1{digits}"),
        11 if digits.starts_with('1') => format!("+{digits}"),
        _ => format!("+{digits}"),
    }
}

/// Human-readable form. Formats NANP numbers, leaves everything else alone.
pub fn display(handle: &str) -> String {
    let trimmed = handle.trim();
    if trimmed.contains('@') {
        return trimmed.to_string();
    }

    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    let local = match digits.len() {
        10 => Some(digits.as_str()),
        11 if digits.starts_with('1') => Some(&digits[1..]),
        _ => None,
    };

    match local {
        Some(d) => format!("({}) {}-{}", &d[0..3], &d[3..6], &d[6..10]),
        None => trimmed.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_phone_variants_to_the_same_value() {
        let expected = "+15551234567";
        for input in [
            "+1 (555) 123-4567",
            "15551234567",
            "5551234567",
            "+15551234567",
        ] {
            assert_eq!(normalize(input), expected, "input: {input}");
        }
    }

    #[test]
    fn normalizes_email_case() {
        assert_eq!(normalize("  Person@Example.COM "), "person@example.com");
    }

    #[test]
    fn keeps_international_numbers() {
        assert_eq!(normalize("+44 20 7946 0958"), "+442079460958");
    }

    #[test]
    fn formats_nanp_for_display() {
        assert_eq!(display("+15551234567"), "(555) 123-4567");
        assert_eq!(display("5551234567"), "(555) 123-4567");
    }

    #[test]
    fn leaves_other_handles_alone_for_display() {
        assert_eq!(display("person@example.com"), "person@example.com");
        assert_eq!(display("+442079460958"), "+442079460958");
    }

    #[test]
    fn handles_empty_input() {
        assert_eq!(normalize(""), "");
        assert_eq!(display(""), "");
    }
}
