//! Durations (`90s`, `10m`, `1h30m`) and RFC 3339 timestamps in UTC, without a
//! date library (`chrono` is banned, see `deny.toml`).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Parses `500ms`, `90s`, `10m`, `2h`, `1d` and sums like `1h30m`. A bare
/// number is seconds.
pub fn parse_duration(input: &str) -> Result<Duration, String> {
    let s = input.trim();
    let invalid = || format!("invalid duration {input:?}: use e.g. 90s, 10m, 1h30m, 2d or 500ms");
    if s.is_empty() {
        return Err(invalid());
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse::<u64>().map(Duration::from_secs).map_err(|_| invalid());
    }
    let mut total = Duration::ZERO;
    let mut rest = s;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let letters = rest[digits..].bytes().take_while(u8::is_ascii_alphabetic).count();
        if digits == 0 || letters == 0 {
            return Err(invalid());
        }
        let n: u64 = rest[..digits].parse().map_err(|_| invalid())?;
        let secs_per = match &rest[digits..digits + letters] {
            "ms" => {
                total = total.checked_add(Duration::from_millis(n)).ok_or_else(invalid)?;
                rest = &rest[digits + letters..];
                continue;
            }
            "s" => 1,
            "m" => 60,
            "h" => 3600,
            "d" => 86_400,
            _ => return Err(invalid()),
        };
        let part = n.checked_mul(secs_per).map(Duration::from_secs).ok_or_else(invalid)?;
        total = total.checked_add(part).ok_or_else(invalid)?;
        rest = &rest[digits + letters..];
    }
    Ok(total)
}

/// `1h 30m`, `45s`, `250ms`: for messages.
pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    if secs == 0 {
        return format!("{}ms", d.subsec_millis());
    }
    let (days, hours, mins, s) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    let parts: Vec<String> = [(days, "d"), (hours, "h"), (mins, "m"), (s, "s")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, unit)| format!("{n}{unit}"))
        .collect();
    parts.join(" ")
}

/// Seconds since the Unix epoch.
pub fn now_unix() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Days since 1970-01-01 of a proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a day number from [`days_from_civil`].
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, u32::try_from(m).unwrap_or(1), u32::try_from(d).unwrap_or(1))
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        _ => 28,
    }
}

/// `2026-12-11T10:00:00Z`, with a fraction (`.25`) when `nanos` is not zero.
pub fn format_rfc3339(unix: i64, nanos: u32) -> String {
    let (days, secs) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    let mut out = format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60);
    if nanos > 0 {
        let frac = format!("{nanos:09}");
        out.push('.');
        out.push_str(frac.trim_end_matches('0'));
    }
    out.push('Z');
    out
}

/// Parses an RFC 3339 timestamp (`2026-12-11T10:00:00Z`, `...T11:00:00.5+01:00`)
/// into seconds since the epoch and nanoseconds.
pub fn parse_rfc3339(input: &str) -> Result<(i64, u32), String> {
    let invalid = |why: &str| format!("invalid timestamp {input:?}: {why} (expected e.g. 2026-12-11T10:00:00Z)");
    let s = input.trim().as_bytes();
    let num = |range: std::ops::Range<usize>| -> Result<u32, String> {
        let part = s.get(range).ok_or_else(|| invalid("too short"))?;
        if part.is_empty() || !part.iter().all(u8::is_ascii_digit) {
            return Err(invalid("not a number where one was expected"));
        }
        part.iter().try_fold(0u32, |acc, b| Ok(acc * 10 + u32::from(b - b'0')))
    };
    let sep = |i: usize, allowed: &[u8]| -> Result<(), String> {
        match s.get(i) {
            Some(c) if allowed.contains(c) => Ok(()),
            _ => Err(invalid("wrong separator")),
        }
    };
    let year = i64::from(num(0..4)?);
    sep(4, b"-")?;
    let month = num(5..7)?;
    sep(7, b"-")?;
    let day = num(8..10)?;
    sep(10, b"Tt ")?;
    let hour = num(11..13)?;
    sep(13, b":")?;
    let minute = num(14..16)?;
    sep(16, b":")?;
    let second = num(17..19)?;
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return Err(invalid("no such date"));
    }
    if hour > 23 || minute > 59 || second > 60 {
        return Err(invalid("no such time"));
    }
    let mut i = 19;
    let mut nanos = 0u32;
    if s.get(i) == Some(&b'.') {
        let digits = s[i + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 {
            return Err(invalid("empty fraction"));
        }
        for (k, b) in s[i + 1..i + 1 + digits].iter().take(9).enumerate() {
            nanos += u32::from(b - b'0') * 10u32.pow(8 - u32::try_from(k).unwrap_or(8));
        }
        i += 1 + digits;
    }
    let offset_secs: i64 = match s.get(i) {
        Some(b'Z' | b'z') if s.len() == i + 1 => 0,
        Some(sign @ (b'+' | b'-')) if s.len() == i + 6 => {
            let oh = i64::from(num(i + 1..i + 3)?);
            sep(i + 3, b":")?;
            let om = i64::from(num(i + 4..i + 6)?);
            if oh > 23 || om > 59 {
                return Err(invalid("bad offset"));
            }
            let total = oh * 3600 + om * 60;
            if *sign == b'+' { total } else { -total }
        }
        _ => return Err(invalid("missing Z or a +hh:mm offset")),
    };
    // A leap second is read as the last second of its minute.
    let second = second.min(59);
    let secs = days_from_civil(year, month, day) * 86_400
        + i64::from(hour) * 3600
        + i64::from(minute) * 60
        + i64::from(second)
        - offset_secs;
    Ok((secs, nanos))
}

/// A restore target: an RFC 3339 time, or a duration meaning "that long ago"
/// (`10m`). Returns the time in UTC (`...Z`). Future times are refused.
pub fn point_in_time(input: &str, now: i64) -> Result<String, String> {
    let s = input.trim();
    let (secs, nanos) = if s.len() >= 10 && s.as_bytes().get(4) == Some(&b'-') {
        parse_rfc3339(s)?
    } else {
        let ago = parse_duration(s.strip_suffix(" ago").unwrap_or(s))?;
        let ago = i64::try_from(ago.as_secs()).map_err(|_| format!("{input:?} is too long ago"))?;
        (now.checked_sub(ago).ok_or_else(|| format!("{input:?} is too long ago"))?, 0)
    };
    if secs > now {
        return Err(format!("{input:?} is in the future"));
    }
    Ok(format_rfc3339(secs, nanos))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_duration("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(parse_duration("10m"), Ok(Duration::from_secs(600)));
        assert_eq!(parse_duration("1h30m"), Ok(Duration::from_secs(5400)));
        assert_eq!(parse_duration("2d"), Ok(Duration::from_secs(172_800)));
        assert_eq!(parse_duration(" 250ms "), Ok(Duration::from_millis(250)));
        assert_eq!(parse_duration("1s500ms"), Ok(Duration::from_millis(1500)));
        for bad in ["", "m", "10x", "1.5h", "-5m", "10 m", "99999999999999999999d", "h1"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
        assert_eq!(format_duration(Duration::from_secs(5400)), "1h 30m");
        assert_eq!(format_duration(Duration::from_secs(86_461)), "1d 1m 1s");
        assert_eq!(format_duration(Duration::from_millis(250)), "250ms");
    }

    #[test]
    fn civil_round_trip() {
        for days in [-719_468, -1, 0, 1, 59, 60, 11_016, 20_798, 2_932_896] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days, "{y}-{m}-{d}");
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_798), (2026, 12, 11));
    }

    #[test]
    fn rfc3339_format_and_parse() {
        let t = 1_781_172_000; // 2026-06-11T10:00:00Z
        assert_eq!(format_rfc3339(t, 0), "2026-06-11T10:00:00Z");
        assert_eq!(format_rfc3339(t, 250_000_000), "2026-06-11T10:00:00.25Z");
        assert_eq!(parse_rfc3339("2026-06-11T10:00:00Z"), Ok((t, 0)));
        assert_eq!(parse_rfc3339("2026-06-11t12:30:00+02:30"), Ok((t, 0)));
        assert_eq!(parse_rfc3339("2026-06-11 05:00:00-05:00"), Ok((t, 0)));
        assert_eq!(parse_rfc3339("2026-06-11T10:00:00.123456789123Z"), Ok((t, 123_456_789)));
        assert_eq!(
            parse_rfc3339("2024-02-29T00:00:00Z").map(|(s, _)| format_rfc3339(s, 0)).as_deref(),
            Ok("2024-02-29T00:00:00Z")
        );
        for bad in [
            "2026-06-11",
            "2026-06-11T10:00:00",
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-06-11T24:00:00Z",
            "2026-06-11T10:00:00+0100",
            "2026-06-11T10:00:00Zjunk",
            "2026-06-11T10:00:00.Z",
            "２026-06-11T10:00:00Z",
        ] {
            assert!(parse_rfc3339(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn restore_points() {
        let now = 1_781_172_000;
        assert_eq!(point_in_time("10m", now).as_deref(), Ok("2026-06-11T09:50:00Z"));
        assert_eq!(point_in_time("2h ago", now).as_deref(), Ok("2026-06-11T08:00:00Z"));
        assert_eq!(point_in_time("2026-06-11T11:00:00+02:00", now).as_deref(), Ok("2026-06-11T09:00:00Z"));
        assert!(point_in_time("2026-06-11T10:00:01Z", now).is_err(), "future");
        assert!(point_in_time("yesterday", now).is_err());
    }
}
