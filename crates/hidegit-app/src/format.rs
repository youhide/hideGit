//! Turning domain values into the strings the UI shows.

use time::OffsetDateTime;
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;

/// A compact age: `2m`, `1h`, `3d`, `2y`.
///
/// Ages, not dates, because the graph's question is "how recent is this?" — the
/// exact timestamp lives in the detail pane, where there is room for it.
pub fn relative_time(then: OffsetDateTime) -> String {
    let seconds = (OffsetDateTime::now_utc() - then).whole_seconds();

    // Commit dates lie: clock skew and rebases both produce timestamps in the
    // future. Saying "now" is better than rendering a negative age.
    if seconds < 60 {
        return "now".to_owned();
    }

    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    const MONTH: i64 = 30 * DAY;
    const YEAR: i64 = 365 * DAY;

    match seconds {
        s if s < HOUR => format!("{}m", s / MINUTE),
        s if s < DAY => format!("{}h", s / HOUR),
        s if s < MONTH => format!("{}d", s / DAY),
        s if s < YEAR => format!("{}mo", s / MONTH),
        s => format!("{}y", s / YEAR),
    }
}

const TIMESTAMP: &[BorrowedFormatItem<'static>] = format_description!(
    "[year]-[month]-[day] [hour]:[minute] [offset_hour sign:mandatory][offset_minute]"
);

/// The full timestamp, in the timezone the commit was made in.
///
/// Not converted to the reader's timezone: that a commit was made at 02:00
/// local time is information, and normalising it away loses it.
pub fn timestamp(at: OffsetDateTime) -> String {
    at.format(TIMESTAMP)
        .unwrap_or_else(|_| at.unix_timestamp().to_string())
}

/// A byte count, for oversized-file placeholders.
pub fn bytes(count: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;

    match count {
        b if b < KIB => format!("{b} B"),
        b if b < MIB => format!("{:.1} KiB", b as f64 / KIB as f64),
        b => format!("{:.1} MiB", b as f64 / MIB as f64),
    }
}

/// `+48 −12`, using a real minus sign rather than a hyphen.
pub fn diff_stat(insertions: usize, deletions: usize) -> String {
    format!("+{insertions} −{deletions}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::Duration;

    #[test]
    fn a_commit_from_the_future_reads_as_now_rather_than_a_negative_age() {
        let future = OffsetDateTime::now_utc() + Duration::hours(3);
        assert_eq!(relative_time(future), "now");
    }

    #[test]
    fn ages_step_through_sensible_units() {
        let ago = |d: Duration| relative_time(OffsetDateTime::now_utc() - d);

        assert_eq!(ago(Duration::seconds(10)), "now");
        assert_eq!(ago(Duration::minutes(5)), "5m");
        assert_eq!(ago(Duration::hours(3)), "3h");
        assert_eq!(ago(Duration::days(2)), "2d");
        assert_eq!(ago(Duration::days(60)), "2mo");
        assert_eq!(ago(Duration::days(800)), "2y");
    }

    #[test]
    fn a_timestamp_keeps_the_offset_it_was_recorded_in() {
        let at = OffsetDateTime::from_unix_timestamp(1_577_836_800)
            .unwrap()
            .to_offset(time::UtcOffset::from_hms(-3, 0, 0).unwrap());

        assert_eq!(timestamp(at), "2019-12-31 21:00 -0300");
    }

    #[test]
    fn byte_counts_pick_a_readable_unit() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(2048), "2.0 KiB");
        assert_eq!(bytes(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn diff_stats_use_a_minus_sign_not_a_hyphen() {
        assert_eq!(diff_stat(48, 12), "+48 −12");
    }
}
