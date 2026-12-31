//! Says when a friend was here last.

use chrono::{DateTime, Datelike, Local, NaiveDateTime};

const MONTHS: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];

/// Both are in seconds since 1970.
pub fn ago(then: u64, now: u64) -> String {
    let local = |seconds: u64| {
        let time = DateTime::from_timestamp(seconds.try_into().ok()?, 0)?;
        Some(time.with_timezone(&Local).naive_local())
    };
    match (local(then), local(now)) {
        (Some(day), Some(today)) => words(now.saturating_sub(then) / 60, day, today),
        _ => "Давно".into(),
    }
}

/// `minutes` have passed. The clock may have been moved, so the dates do not tell it.
fn words(minutes: u64, then: NaiveDateTime, now: NaiveDateTime) -> String {
    let month = MONTHS[then.month0() as usize];
    match (now.date() - then.date()).num_days() {
        _ if minutes == 0 => "Только что".into(),
        _ if minutes < 60 => format!("{minutes} {} назад", plural(minutes)),
        ..=0 => format!("Сегодня в {}", then.format("%H:%M")),
        1 => format!("Вчера в {}", then.format("%H:%M")),
        _ if then.year() == now.year() => format!("{} {month}", then.day()),
        _ => format!("{} {month} {}", then.day(), then.year()),
    }
}

fn plural(minutes: u64) -> &'static str {
    match (minutes % 10, minutes % 100) {
        (_, 11..=14) => "минут",
        (1, _) => "минуту",
        (2..=4, _) => "минуты",
        _ => "минут",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_said_in_words() {
        let time = |text| NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap();
        let now = time("2026-03-02 13:30");
        for (then, said) in [
            ("2026-03-02 13:30", "Только что"),
            ("2026-03-02 13:29", "1 минуту назад"),
            ("2026-03-02 13:27", "3 минуты назад"),
            ("2026-03-02 13:19", "11 минут назад"),
            ("2026-03-02 13:09", "21 минуту назад"),
            ("2026-03-02 12:31", "59 минут назад"),
            ("2026-03-02 12:30", "Сегодня в 12:30"),
            ("2026-03-02 00:05", "Сегодня в 00:05"),
            ("2026-03-01 23:59", "Вчера в 23:59"),
            ("2026-02-28 23:59", "28 февраля"),
            ("2025-12-31 09:00", "31 декабря 2025"),
        ] {
            let then = time(then);
            let minutes = (now - then).num_minutes() as u64;
            assert_eq!(words(minutes, then, now), said);
        }
        // Just after midnight.
        let (then, now) = (time("2026-03-01 23:50"), time("2026-03-02 00:10"));
        assert_eq!(words(20, then, now), "20 минут назад");
        // The clock has gone back.
        assert_eq!(ago(200, 100), "Только что");
    }
}
