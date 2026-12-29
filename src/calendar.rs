use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Calendar {
    Monthly { day: u8 },
    LastDay {},
    Interval { every: u16, start: String },
}

fn length(year: i32, month: i32) -> i32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

// Count civil days, so a clock change never moves the interval anchor.
fn ordinal(year: i32, month: i32, day: i32) -> i32 {
    let y = year - 1;
    y * 365 + y / 4 - y / 100 + y / 400 + (1..month).map(|m| length(year, m)).sum::<i32>() + day
}

fn anchor(date: &str) -> Option<i32> {
    if date.len() != 10
        || !date.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
    {
        return None;
    }
    let y = date[..4].parse().ok()?;
    let m = date[5..7].parse().ok()?;
    let d = date[8..].parse().ok()?;
    (y > 0 && (1..=12).contains(&m) && (1..=length(y, m)).contains(&d)).then(|| ordinal(y, m, d))
}

impl Calendar {
    pub fn valid(&self) -> bool {
        match self {
            Self::Monthly { day } => (1..=31).contains(day),
            Self::LastDay {} => true,
            Self::Interval { every, start } => *every > 0 && anchor(start).is_some(),
        }
    }
    pub fn matches(&self, year: i32, month: i32, day: i32) -> bool {
        match self {
            Self::Monthly { day: n } => day == i32::from(*n),
            Self::LastDay {} => day == length(year, month),
            Self::Interval { every, start } => anchor(start).is_some_and(|first| {
                let delta = ordinal(year, month, day) - first;
                delta >= 0 && *every > 0 && delta % i32::from(*every) == 0
            }),
        }
    }
}

#[cfg(all(test, unix, target_pointer_width = "64"))]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_over_a_gregorian_cycle() {
        let alternate = Calendar::Interval {
            every: 2,
            start: "2000-01-01".into(),
        };
        let mut endings = 0;
        let mut leap_days = 0;
        for offset in 0..146097 {
            let stamp: libc::time_t = (946684800_i64 + offset * 86400) as _;
            let mut date = unsafe { std::mem::zeroed::<libc::tm>() };
            assert!(!unsafe { libc::gmtime_r(&stamp, &mut date) }.is_null());
            let (y, m, d) = (date.tm_year + 1900, date.tm_mon + 1, date.tm_mday);
            assert_eq!(alternate.matches(y, m, d), offset % 2 == 0);
            let tomorrow = stamp + 86400;
            assert!(!unsafe { libc::gmtime_r(&tomorrow, &mut date) }.is_null());
            let last = (Calendar::LastDay {}).matches(y, m, d);
            assert_eq!(last, date.tm_mday == 1);
            if last {
                endings += 1;
            }
            if m == 2 && (Calendar::Monthly { day: 29 }).matches(y, m, d) {
                leap_days += 1;
            }
        }
        assert_eq!((endings, leap_days), (4800, 97));
        assert!(!alternate.matches(1999, 12, 30));
        for date in [
            "2100-02-29",
            "2026-11-31",
            "2026-13-01",
            "2026-00-01",
            "2026-1-1",
        ] {
            assert!(anchor(date).is_none());
        }
    }
}
