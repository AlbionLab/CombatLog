/// `YYYYMMDD-HHMMSS` in UTC.
pub fn stamp(micros: i64) -> String {
    let secs = micros.div_euclid(1_000_000);
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (h, m, s) = (rest / 3600, rest / 60 % 60, rest % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}{month:02}{day:02}-{h:02}{m:02}{s:02}")
}

pub fn clock(micros: i64) -> String {
    let stamp = stamp(micros);
    format!("{}:{}:{}", &stamp[9..11], &stamp[11..13], &stamp[13..15])
}

pub fn clock_ms(micros: i64) -> String {
    format!("{}.{:03}", clock(micros), micros.rem_euclid(1_000_000) / 1000)
}

pub fn short(value: f64) -> String {
    match value {
        v if v >= 1e6 => format!("{:.2}M", v / 1e6),
        v if v >= 1e3 => format!("{:.1}k", v / 1e3),
        v => format!("{v:.0}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_utc() {
        assert_eq!(stamp(0), "19700101-000000");
        assert_eq!(stamp(1_796_300_000_000_000), "20261203-121320");
        assert_eq!(clock_ms(1_796_300_000_250_000), "12:13:20.250");
    }

    #[test]
    fn values_are_short() {
        assert_eq!(short(950.0), "950");
        assert_eq!(short(1_250.0), "1.2k");
        assert_eq!(short(3_400_000.0), "3.40M");
    }
}
