//! GitHub Actions の `schedule` の読み方 (2-14)。ワークフローの yml から cron を取り出し、
//! 「動くはずだった最後の時刻」を出す。GitHub の cron は UTC。

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};

/// yml から読んだ schedule
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Schedule {
    /// 動いている cron
    pub crons: Vec<String>,
    /// コメントにして止めてある cron がある
    pub commented: bool,
}

/// yml の `cron:` の行を読む。`#` より後ろはコメント
pub fn read_schedule(yml: &str) -> Schedule {
    let value = |s: &str| {
        let v = s.split_once("cron:")?.1.trim();
        let v = match v.chars().next()? {
            q @ ('\'' | '"') => v[1..].split(q).next()?,
            _ => v.trim_end_matches([']', '}', ' ']),
        };
        let v = v.trim();
        // 説明の文の中の「cron:」を拾わない (5 つの欄がある行だけ)
        (v.split_whitespace().count() == 5).then(|| v.to_string())
    };
    let mut out = Schedule::default();
    for line in yml.lines() {
        let (live, comment) = line.split_once('#').unwrap_or((line, ""));
        out.crons.extend(value(live));
        out.commented |= value(comment).is_some();
    }
    out
}

/// 1 つの欄 (`*`・`1-5`・`*/2`・`1,3`・`MON`) を、当てはまる値の一覧にする
fn field(s: &str, lo: u32, hi: u32, names: &[&str]) -> Option<Vec<u32>> {
    let num = |t: &str| -> Option<u32> {
        t.parse().ok().or_else(|| {
            names
                .iter()
                .position(|n| t.eq_ignore_ascii_case(n))
                .map(|i| i as u32 + lo)
        })
    };
    let mut out = Vec::new();
    for part in s.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, n)) => (r, n.parse::<u32>().ok().filter(|n| *n > 0)?),
            None => (part, 1),
        };
        let (a, b) = if range == "*" {
            (lo, hi)
        } else if let Some((a, b)) = range.split_once('-') {
            (num(a)?, num(b)?)
        } else {
            let a = num(range)?;
            (a, if part.contains('/') { hi } else { a })
        };
        if a < lo || b > hi || a > b {
            return None;
        }
        out.extend((a..=b).step_by(step as usize));
    }
    Some(out)
}

struct Cron {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days: Vec<u32>,
    months: Vec<u32>,
    weekdays: Vec<u32>,
    any_day: bool,
    any_weekday: bool,
}

impl Cron {
    fn parse(s: &str) -> Option<Self> {
        const MONTHS: [&str; 12] = [
            "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
        ];
        const WEEKDAYS: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];
        let f: Vec<&str> = s.split_whitespace().collect();
        let [m, h, d, mo, w] = f.as_slice() else {
            return None;
        };
        let sorted = |mut v: Vec<u32>| {
            v.sort_unstable();
            v.dedup();
            v
        };
        Some(Self {
            minutes: sorted(field(m, 0, 59, &[])?),
            hours: sorted(field(h, 0, 23, &[])?),
            days: field(d, 1, 31, &[])?,
            months: field(mo, 1, 12, &MONTHS)?,
            weekdays: field(w, 0, 6, &WEEKDAYS)?,
            any_day: d.starts_with('*'),
            any_weekday: w.starts_with('*'),
        })
    }

    fn on(&self, d: NaiveDate) -> bool {
        let day = self.days.contains(&d.day());
        let weekday = self.weekdays.contains(&d.weekday().num_days_from_sunday());
        // 日と曜日の両方を書いた cron は、どちらかに合えば動く
        let hit = if self.any_day || self.any_weekday {
            day && weekday
        } else {
            day || weekday
        };
        hit && self.months.contains(&d.month())
    }

    /// `limit` までで、動くはずだった最後の時刻
    fn last(&self, limit: DateTime<Utc>) -> Option<DateTime<Utc>> {
        (0..=400)
            .map(|n| limit.date_naive() - Duration::days(n))
            .filter(|d| self.on(*d))
            .find_map(|d| {
                self.hours.iter().rev().find_map(|h| {
                    self.minutes.iter().rev().find_map(|m| {
                        let t = Utc.from_utc_datetime(&d.and_hms_opt(*h, *m, 0)?);
                        (t <= limit).then_some(t)
                    })
                })
            })
    }
}

/// `limit` までに動くはずだった最後の時刻。cron を 1 つでも読めなければ Err
pub fn last_due(crons: &[String], limit: DateTime<Utc>) -> Result<Option<DateTime<Utc>>, ()> {
    let all: Vec<Cron> = crons
        .iter()
        .map(|c| Cron::parse(c).ok_or(()))
        .collect::<Result<_, _>>()?;
    Ok(all.iter().filter_map(|c| c.last(limit)).max())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn due(cron: &str, limit: &str) -> String {
        let limit = DateTime::parse_from_rfc3339(limit).unwrap().to_utc();
        last_due(&[cron.to_string()], limit)
            .unwrap()
            .unwrap()
            .format("%m-%d %H:%M")
            .to_string()
    }

    #[test]
    fn 動くはずだった最後の時刻() {
        // 平日だけ: 月曜の朝 (日本時間 8:15 = 日曜 23:15) から見た最後は、金曜
        assert_eq!(due("0 10 * * 1-5", "2026-12-20T21:15:00Z"), "12-18 10:00");
        assert_eq!(due("37 15 * * *", "2026-12-20T14:00:00Z"), "12-19 15:37");
        assert_eq!(due("*/20 1,3 * * *", "2026-12-20T03:30:00Z"), "12-20 03:20");
        assert_eq!(due("0 0 * * MON", "2026-12-20T03:30:00Z"), "12-14 00:00");
        // 日と曜日の両方は「どちらか」
        assert_eq!(due("0 0 1 * 1", "2026-12-06T00:00:00Z"), "12-01 00:00");
        assert_eq!(due("0 0 29 2 *", "2028-03-01T00:00:00Z"), "02-29 00:00");
        for bad in ["0 25 * * *", "0 0 * *", "a b c d e", "0 0 * * 5-1"] {
            assert!(last_due(&[bad.into()], Utc::now()).is_err(), "{bad}");
        }
    }

    #[test]
    fn コメントの_schedule_は動いていないとみなす() {
        let live = "on:\n  schedule:\n    - cron: '37 15 * * *'  # 0:37\n    - cron: \"0 9 * * 1-5\"\n  # - cron: '0 0 * * *'\n";
        let s = read_schedule(live);
        assert_eq!(s.crons, ["37 15 * * *", "0 9 * * 1-5"]);
        assert!(s.commented);
        let off =
            read_schedule("on:\n  # schedule:\n  #   - cron: '0 9 * * *'\n  workflow_dispatch:\n");
        assert!(off.crons.is_empty() && off.commented);
        // 説明の文は拾わない
        let none = read_schedule("on: push\n# cron: を生かしたままにしない\n");
        assert_eq!(none, Schedule::default());
    }
}
