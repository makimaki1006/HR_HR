//! 時刻の検査と業務日。
//!
//! 時刻 `*_at` は UTC の `YYYY-MM-DDTHH:MM:SSZ`、業務日 `*_date` は日本時間の `YYYY-MM-DD`。
//! 現在時刻はここでも取らない（`src/bin/rikurozi_ops.rs` の入口でだけ取る）。

use anyhow::{anyhow, Result};
use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Utc};

/// `YYYY-MM-DDTHH:MM:SSZ` の形だけを受け付ける。それ以外はエラー。
///
/// エラーに入力の本文は出さない（理由だけ）。
pub fn parse_utc(s: &str) -> Result<DateTime<Utc>> {
    let naive = NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%SZ")
        .map_err(|_| anyhow!("時刻の形が違います（YYYY-MM-DDTHH:MM:SSZ で指定してください）"))?;
    Ok(Utc.from_utc_datetime(&naive))
}

/// UTC の時刻を日本時間（+9 時間）の業務日 `YYYY-MM-DD` にする。
///
/// 例: `2027-01-05T15:30:00Z` → `2027-01-06`。
pub fn jst_date(s: &str) -> Result<String> {
    let dt = parse_utc(s)?;
    Ok((dt + Duration::hours(9)).format("%Y-%m-%d").to_string())
}
