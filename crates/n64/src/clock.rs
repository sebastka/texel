//! Dates as a cartridge's clock has them: two decimal digits a byte.

fn from_days(days: i64) -> (i64, u32, u32) {
    // (Years from March, leap days then last: the civil calendar.)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = i64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn two(v: i64) -> u8 {
    (v / 10 % 10 * 16 + v % 10) as u8
}

/// Seconds, minutes, hours, day, weekday, month, year, century.
pub fn digits(t: i64) -> [u8; 8] {
    let (day, s) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let (y, m, d) = from_days(day);
    [
        two(s % 60),
        two(s / 60 % 60),
        two(s / 3600) | 0x80,
        two(d.into()),
        (day + 4).rem_euclid(7) as u8,
        two(m.into()),
        two(y % 100),
        two(y / 100 - 19),
    ]
}

pub fn seconds(b: &[u8]) -> Option<i64> {
    let v = |k: usize, mask: u8| -> Option<i64> {
        let b = b.get(k)? & mask;
        Some(i64::from(b >> 4) * 10 + i64::from(b & 15))
    };
    let year = 1900 + 100 * v(7, 0xFF)? + v(6, 0xFF)?;
    let day = days(year, v(5, 0x1F)?.clamp(1, 12) as u32, v(3, 0x3F)?.clamp(1, 31) as u32);
    Some(day * 86_400 + v(2, 0x3F)? * 3600 + v(1, 0x7F)? * 60 + v(0, 0x7F)?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn there_and_back() {
        for t in [0, 951_782_400, 1_000_000_000, 1_798_848_000, 2_145_916_799] {
            assert_eq!(super::seconds(&super::digits(t)), Some(t));
        }
        // The 29th of February 2000, a Tuesday.
        assert_eq!(super::digits(951_782_400 + 3661), [1, 1, 0x81, 0x29, 2, 2, 0, 1]);
    }
}
