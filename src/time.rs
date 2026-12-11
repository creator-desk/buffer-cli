//! RFC 3339 timestamps: `--at` read into Unix seconds, and Buffer's `dueAt`
//! written back. `pk_cli_core::dates` formats them; reading one with an
//! offset is here.

use pk_cli_core::CliError;

/// Days since 1970-01-01 of a civil date (Hinnant's days_from_civil).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// An RFC 3339 timestamp (`2026-12-24T18:00:00Z`, `2026-12-24T13:00:00-05:00`,
/// fractions of a second allowed) as Unix seconds. A timestamp without a zone
/// is refused: the hour would be ambiguous.
pub fn parse_rfc3339(s: &str) -> Result<i64, CliError> {
    let bad = || {
        CliError::Usage(format!(
            "`{s}` is not an RFC 3339 time with a zone, such as 2026-12-24T18:00:00Z or \
             2026-12-24T13:00:00-05:00"
        ))
    };
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return Err(bad());
    }
    if b[13] != b':' || b[16] != b':' {
        return Err(bad());
    }
    let num = |r: std::ops::Range<usize>| -> Result<i64, CliError> {
        let t = s.get(r).ok_or_else(bad)?;
        if t.chars().all(|c| c.is_ascii_digit()) {
            t.parse().map_err(|_| bad())
        } else {
            Err(bad())
        }
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || d < 1 || d > days_in_month(y, mo) || h > 23 || mi > 59 || se > 60
    {
        return Err(bad());
    }
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        let digits = frac.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return Err(bad());
        }
        rest = &frac[digits..];
    }
    let offset = match rest {
        "Z" | "z" => 0,
        o if o.len() == 6 && (o.starts_with('+') || o.starts_with('-')) && &o[3..4] == ":" => {
            let oh: i64 = o[1..3].parse().map_err(|_| bad())?;
            let om: i64 = o[4..6].parse().map_err(|_| bad())?;
            if oh > 23 || om > 59 {
                return Err(bad());
            }
            let secs = oh * 3600 + om * 60;
            if o.starts_with('-') {
                -secs
            } else {
                secs
            }
        }
        _ => return Err(bad()),
    };
    Ok(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se.min(59) - offset)
}

/// Unix seconds as the UTC timestamp Buffer's examples send for `dueAt`
/// (`2026-03-10T15:00:00.000Z`).
pub fn fmt_due_at(secs: i64) -> String {
    let t = pk_cli_core::dates::fmt_rfc3339(secs);
    format!("{}.000Z", t.trim_end_matches('Z'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_zones_and_fractions() {
        let z = parse_rfc3339("2026-12-24T18:00:00Z").unwrap();
        assert_eq!(pk_cli_core::dates::fmt_rfc3339(z), "2026-12-24T18:00:00Z");
        assert_eq!(parse_rfc3339("2026-12-24T13:00:00-05:00").unwrap(), z);
        assert_eq!(parse_rfc3339("2026-12-24T19:00:00.250+01:00").unwrap(), z);
        assert_eq!(fmt_due_at(z), "2026-12-24T18:00:00.000Z");
    }

    #[test]
    fn refuses_what_is_ambiguous_or_wrong() {
        for s in [
            "2026-12-24T18:00:00",
            "2026-12-24",
            "2026-02-30T10:00:00Z",
            "2026-12-24T25:00:00Z",
            "tomorrow",
            "2026-12-24T18:00:00+5",
            "2026-12-24T18:00:00.Z",
        ] {
            let e = parse_rfc3339(s).unwrap_err();
            assert_eq!(e.exit_code(), 2, "{s}");
        }
    }
}
