//! Apple epoch conversion.
//!
//! `message.date` counts from `2001-01-01 UTC`, not the Unix epoch, and is
//! stored as *either* seconds (older rows) or nanoseconds (newer rows) — often
//! within the same database. Detect by magnitude, mirroring
//! `mac_messages_mcp` (`messages.py:2029-2047`), which switches at >10 digits.
//!
//! This matters in SQL as well as in Rust: ordering by the raw column puts
//! every nanosecond row ahead of every second row regardless of actual time.
//! Because that ordering drives `LIMIT`, sorting after the fact is not enough —
//! it would return the wrong rows. Use [`SQL_NORMALIZED_DATE`] anywhere
//! `message.date` is compared or ordered.

/// Seconds between the Unix epoch and `2001-01-01 UTC`.
pub const APPLE_EPOCH_OFFSET_SECS: i64 = 978_307_200;

/// Values at or above this are nanoseconds rather than seconds.
const NANOSECOND_THRESHOLD: i64 = 10_000_000_000;

/// SQL expression normalizing `message.date` to Apple **milliseconds**.
///
/// Assumes the `message` table is aliased `m`. Kept in lockstep with
/// [`normalize_to_apple_ms`] by `sql_matches_rust_normalization`.
pub const SQL_NORMALIZED_DATE: &str =
    "(CASE WHEN ABS(m.date) >= 10000000000 THEN m.date / 1000000 ELSE m.date * 1000 END)";

/// Same normalization over `chat_message_join.message_date` (aliased `cmj`),
/// a denormalized copy of `message.date` that Apple indexes by chat. Ordering
/// and aggregating on it avoids touching the wide `message` table at all.
pub const SQL_NORMALIZED_JOIN_DATE: &str = "(CASE WHEN ABS(cmj.message_date) >= 10000000000 \
     THEN cmj.message_date / 1000000 ELSE cmj.message_date * 1000 END)";

/// Normalize a raw `message.date` to Apple milliseconds.
pub fn normalize_to_apple_ms(raw: i64) -> i64 {
    if raw.abs() >= NANOSECOND_THRESHOLD {
        raw / 1_000_000
    } else {
        raw.saturating_mul(1_000)
    }
}

/// Shift Apple milliseconds onto the Unix epoch.
pub fn apple_ms_to_unix_ms(apple_ms: i64) -> i64 {
    if apple_ms == 0 {
        return 0;
    }
    apple_ms + APPLE_EPOCH_OFFSET_SECS * 1_000
}

/// Convert a raw `message.date` to Unix milliseconds.
pub fn apple_to_unix_ms(raw: i64) -> i64 {
    if raw == 0 {
        return 0;
    }
    apple_ms_to_unix_ms(normalize_to_apple_ms(raw))
}

/// UTC with milliseconds, the form JavaScript's `toISOString` produces.
pub fn iso_from_unix_ms(unix_ms: i64) -> Option<String> {
    const ISO_MILLIS: &[time::format_description::FormatItem<'static>] = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    );
    time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(unix_ms) * 1_000_000)
        .ok()?
        .format(ISO_MILLIS)
        .ok()
}

pub fn unix_ms_from_iso(iso: &str) -> Option<i64> {
    let parsed =
        time::OffsetDateTime::parse(iso, &time::format_description::well_known::Rfc3339).ok()?;
    i64::try_from(parsed.unix_timestamp_nanos().div_euclid(1_000_000)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_timestamps_are_utc_with_millis() {
        assert_eq!(
            iso_from_unix_ms(0).as_deref(),
            Some("1970-01-01T00:00:00.000Z")
        );
        assert_eq!(
            iso_from_unix_ms(1_700_000_000_123).as_deref(),
            Some("2023-11-14T22:13:20.123Z")
        );
        assert_eq!(
            iso_from_unix_ms(-1).as_deref(),
            Some("1969-12-31T23:59:59.999Z")
        );
        assert_eq!(iso_from_unix_ms(i64::MAX), None);
    }

    #[test]
    fn iso_parsing_accepts_offsets_and_rejects_garbage() {
        assert_eq!(
            unix_ms_from_iso("2023-11-14T22:13:20.123Z"),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            unix_ms_from_iso("2023-11-14T23:13:20+01:00"),
            Some(1_700_000_000_000)
        );
        assert_eq!(unix_ms_from_iso("1969-12-31T23:59:59.999Z"), Some(-1));
        assert_eq!(unix_ms_from_iso("yesterday"), None);
        assert_eq!(unix_ms_from_iso("2023-11-14"), None);
    }

    #[test]
    fn converts_seconds() {
        // 0 seconds Apple == 2001-01-01T00:00:00Z == 978307200s Unix
        assert_eq!(apple_to_unix_ms(1), 978_307_201_000);
    }

    #[test]
    fn converts_nanoseconds() {
        let ns = 700_000_000_000_000_000i64;
        assert_eq!(
            apple_to_unix_ms(ns),
            (700_000_000 + APPLE_EPOCH_OFFSET_SECS) * 1_000
        );
    }

    #[test]
    fn preserves_millisecond_precision_from_nanoseconds() {
        let ns = 700_000_000_123_000_000i64;
        assert_eq!(
            apple_to_unix_ms(ns),
            (700_000_000 + APPLE_EPOCH_OFFSET_SECS) * 1_000 + 123
        );
    }

    #[test]
    fn zero_stays_zero() {
        assert_eq!(apple_to_unix_ms(0), 0);
    }

    /// Both encodings of the same instant must agree.
    #[test]
    fn encodings_agree() {
        let secs = 700_000_000i64;
        assert_eq!(
            apple_to_unix_ms(secs),
            apple_to_unix_ms(secs * 1_000_000_000)
        );
    }

    /// The regression that started this: a *newer* second-encoded timestamp
    /// must sort after an *older* nanosecond-encoded one.
    #[test]
    fn normalization_makes_mixed_encodings_comparable() {
        let older_ns = 700_000_120_000_000_000i64;
        let newer_secs = 800_000_120i64;

        assert!(older_ns > newer_secs, "raw values sort incorrectly");
        assert!(
            normalize_to_apple_ms(older_ns) < normalize_to_apple_ms(newer_secs),
            "normalized values must sort correctly"
        );
    }

    /// The SQL expression and the Rust function must never drift apart.
    #[test]
    fn sql_matches_rust_normalization() {
        let conn = rusqlite::Connection::open_in_memory().expect("open");
        conn.execute("CREATE TABLE m (date INTEGER)", [])
            .expect("create");
        conn.execute("CREATE TABLE cmj (message_date INTEGER)", [])
            .expect("create");

        let cases = [
            0i64,
            1,
            700_000_000,
            800_000_120,
            9_999_999_999,
            10_000_000_000,
            700_000_120_000_000_000,
            -5_000,
        ];

        for raw in cases {
            conn.execute("DELETE FROM m", []).expect("clear");
            conn.execute("DELETE FROM cmj", []).expect("clear");
            conn.execute("INSERT INTO m (date) VALUES (?1)", [raw])
                .expect("insert");
            conn.execute("INSERT INTO cmj (message_date) VALUES (?1)", [raw])
                .expect("insert");

            let sql_value: i64 = conn
                .query_row(&format!("SELECT {SQL_NORMALIZED_DATE} FROM m"), [], |r| {
                    r.get(0)
                })
                .expect("query");
            let join_value: i64 = conn
                .query_row(
                    &format!("SELECT {SQL_NORMALIZED_JOIN_DATE} FROM cmj"),
                    [],
                    |r| r.get(0),
                )
                .expect("query");

            assert_eq!(
                sql_value,
                normalize_to_apple_ms(raw),
                "SQL and Rust disagree for raw date {raw}"
            );
            assert_eq!(join_value, sql_value, "join variant drifted for {raw}");
        }
    }
}
