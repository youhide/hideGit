//! Turning domain values into the strings the UI shows.

pub use time::OffsetDateTime;
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;

use crate::i18n::Catalogue;

/// A compact age: `2m`, `1h`, `3d`, `2y`.
///
/// Ages, not dates, because the graph's question is "how recent is this?" — the
/// exact timestamp lives in the detail pane, where there is room for it.
pub fn relative_time(then: OffsetDateTime, text: &Catalogue) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    const MONTH: i64 = 30 * DAY;
    const YEAR: i64 = 365 * DAY;

    let seconds = (OffsetDateTime::now_utc() - then).whole_seconds();
    let several = |count: i64, one, other| {
        let said = text.plural(usize::try_from(count).unwrap_or_default(), one, other);
        said.replace("{count}", &count.to_string())
    };
    match seconds {
        // Commit dates lie: clock skew and rebases both produce timestamps in the
        // future. Saying "now" is better than rendering a negative age.
        s if s < MINUTE => text.get("time.now").to_owned(),
        s if s < HOUR => text.fill("time.minutes", &[("count", &(s / MINUTE))]),
        s if s < DAY => text.fill("time.hours", &[("count", &(s / HOUR))]),
        s if s < MONTH => text.fill("time.days", &[("count", &(s / DAY))]),
        s if s < YEAR => several(s / MONTH, "time.months.one", "time.months.other"),
        s => several(s / YEAR, "time.years.one", "time.years.other"),
    }
}

/// The same where it stands alone, and "3h" would be how long something took.
pub fn time_ago(then: OffsetDateTime, text: &Catalogue) -> String {
    let age = relative_time(then, text);
    match age == text.get("time.now") {
        true => age,
        false => text.fill("time.ago", &[("time", &age)]),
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

#[cfg(test)]
mod tests {
    use super::*;
    use time::Duration;

    #[test]
    fn a_commit_from_the_future_reads_as_now_rather_than_a_negative_age() {
        let future = OffsetDateTime::now_utc() + Duration::hours(3);
        assert_eq!(relative_time(future, &Catalogue::default()), "now");
    }

    #[test]
    fn ages_step_through_sensible_units() {
        let english = Catalogue::default();
        let ago = |d: Duration| relative_time(OffsetDateTime::now_utc() - d, &english);

        assert_eq!(ago(Duration::seconds(10)), "now");
        assert_eq!(ago(Duration::minutes(5)), "5m");
        assert_eq!(ago(Duration::hours(3)), "3h");
        assert_eq!(ago(Duration::days(2)), "2d");
        assert_eq!(ago(Duration::days(60)), "2mo");
        assert_eq!(ago(Duration::days(800)), "2y");

        let portuguese = Catalogue::for_locale("pt-BR");
        let ago = |days| {
            relative_time(
                OffsetDateTime::now_utc() - Duration::days(days),
                &portuguese,
            )
        };
        assert_eq!([ago(0), ago(40), ago(80)], ["agora", "1 mês", "2 meses"]);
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
}
