//! How moments and lengths of time are shown.

use crate::config::Config;
use crate::date::Date;

/// "22 Dec 2026, 14:05" in the client's time zone.
pub fn time(config: &Config, ms: u64) -> String {
    let zone = if config.client.utc_offset.0 == 0 { " UTC" } else { "" };
    format!("{}, {}{zone}", Date::at(config, ms), clock(config, ms))
}

/// "14:05"
pub fn clock(config: &Config, ms: u64) -> String {
    let minutes = ((ms / 60_000) as i64 + config.client.utc_offset.0).rem_euclid(1440);
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// "3 min", "2 h 5 min" or "4 d 1 h".
pub fn duration(ms: u64) -> String {
    let secs = ms / 1000;
    match secs {
        0..=59 => format!("{secs} s"),
        60..=3599 => format!("{} min", secs / 60),
        3600..=86_399 => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
        _ => format!("{} d {} h", secs / 86_400, secs % 86_400 / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_follow_the_client_time_zone() {
        let config = |offset: &str| Config::parse(&format!("[client]\nname = \"A\"\nutc_offset = \"{offset}\"")).unwrap();
        // 2024-02-29 20:00 UTC, a leap day.
        assert_eq!(time(&config("+00:00"), 1_709_236_800_000), "29 Feb 2024, 20:00 UTC");
        assert_eq!(time(&config("+05:30"), 1_709_236_800_000), "1 Mar 2024, 01:30");
        assert_eq!(time(&config("-08:00"), 1_709_236_800_000), "29 Feb 2024, 12:00");
    }
}
