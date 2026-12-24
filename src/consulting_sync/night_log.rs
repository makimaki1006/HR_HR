//! 夜の更新の結果を 1 夜 1 行で残す表 (`CS_夜の記録`)。
//!
//! 夜だけ別の機械 (Render の cron job) で動かすとき、始められなかった夜・書かずに止めた夜・戻せていない夜を、
//! 画面 (コンサルKPI の鮮度の帯) から分かるようにする。書くのは書く設定 (`live`) のときだけで、
//! 朝 4:30 に台帳がシートを読むので 3:25 を過ぎたら書かない (ログにだけ残す)。
//! 同じ夜の行があれば、その行を書き直す (手で動かし直した夜も 1 行)。

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde_json::{json, Value};

use super::writer::{text, SheetApi, WriteError};

pub const TAB: &str = "CS_夜の記録";
pub const HEADER: [&str; 7] = [
    "夜",
    "結果",
    "理由",
    "始めた回数",
    "起きた時刻",
    "終えた時刻",
    "機械",
];

/// 済んだ
pub const DONE: &str = "済んだ";
/// 1 回も始めなかった (メモリの空きが無い・アプリと版が合わない・時刻を過ぎた)
pub const NOT_STARTED: &str = "始めなかった";
/// 始めたが書かずに止めた (前の夜の表のまま)
pub const STOPPED: &str = "書かずに止めた";
/// 書く途中で止まり、表を戻せていない
pub const BROKEN: &str = "戻せていない";

/// 1 夜の記録
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub night: NaiveDate,
    pub result: &'static str,
    pub reason: String,
    pub attempts: u32,
    pub woke: DateTime<FixedOffset>,
    pub ended: DateTime<FixedOffset>,
    pub machine: &'static str,
}

/// 理由は 200 字まで (表を読みやすく保つ)
fn short(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= 200 {
        s
    } else {
        format!("{}…", s.chars().take(199).collect::<String>())
    }
}

impl Entry {
    fn row(&self) -> Vec<Value> {
        let t = |d: &DateTime<FixedOffset>| d.format("%Y-%m-%d %H:%M").to_string();
        vec![
            json!(self.night.to_string()),
            json!(self.result),
            json!(short(&self.reason)),
            json!(self.attempts),
            json!(t(&self.woke)),
            json!(t(&self.ended)),
            json!(self.machine),
        ]
    }
}

/// 1 行足す (同じ夜の行があれば書き直す)。タブが無ければ作る
pub async fn append<A: SheetApi>(api: &A, e: &Entry) -> Result<(), WriteError> {
    let metas = api.sheets().await?;
    let meta = match metas.iter().find(|m| m.title == TAB) {
        Some(m) => m.clone(),
        None => {
            let id = metas
                .iter()
                .map(|m| m.id)
                .max()
                .unwrap_or(0)
                .max(900_000_000)
                + 1;
            api.batch(&[
                json!({"addSheet": {"properties": {"sheetId": id, "title": TAB,
                "gridProperties": {"rowCount": 400, "columnCount": HEADER.len()}}}}),
            ])
            .await?;
            api.put(TAB, 1, &[HEADER.iter().map(|h| json!(h)).collect()])
                .await?;
            api.sheets()
                .await?
                .into_iter()
                .find(|m| m.title == TAB)
                .ok_or_else(|| WriteError::Stopped(format!("{TAB} を作れませんでした")))?
        }
    };
    let values = api.read(TAB).await?;
    let night = e.night.to_string();
    // 見出しの次から探す。同じ夜があればそこ、無ければ最後の行の次
    let at = values
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, r)| r.first().map(text).as_deref() == Some(night.as_str()))
        .map_or(values.len().max(1) + 1, |(i, _)| i + 1);
    if at > meta.rows || HEADER.len() > meta.cols {
        api.batch(&[json!({"updateSheetProperties": {
            "properties": {"sheetId": meta.id, "gridProperties": {
                "rowCount": at.max(meta.rows) + 200, "columnCount": HEADER.len().max(meta.cols)}},
            "fields": "gridProperties.rowCount,gridProperties.columnCount"}})])
            .await?;
    }
    api.put(TAB, at, &[e.row()]).await
}

/// 画面に出す 1 行。直近の夜 (`today` から 3 日以内) がうまくいかなかったときだけ返す。
/// `rows` は見出しを含む表の値 (文字)
pub fn issue_text(header: &[String], rows: &[Vec<String>], today: NaiveDate) -> Option<String> {
    let col = |name: &str| header.iter().position(|h| h == name);
    let (n, r, why) = (col("夜")?, col("結果")?, col("理由"));
    let cell =
        |row: &Vec<String>, i: usize| row.get(i).map(|s| s.trim().to_string()).unwrap_or_default();
    let last = rows
        .iter()
        .filter_map(|row| {
            NaiveDate::parse_from_str(&cell(row, n), "%Y-%m-%d")
                .ok()
                .map(|d| (d, row))
        })
        .max_by_key(|(d, _)| *d)?;
    let (night, row) = last;
    if (today - night).num_days() > 3 || night > today {
        return None;
    }
    let result = cell(row, r);
    if result == DONE || result.is_empty() {
        return None;
    }
    let reason = why.map(|i| cell(row, i)).filter(|s| !s.is_empty());
    let when = night.format("%m/%d").to_string();
    let tail = if result == BROKEN {
        "書く途中で止まり、表をまだ戻せていません。次の夜の更新が始まる前に戻します。"
    } else {
        "コンサルKPI の表は前の夜のままです。"
    };
    Some(match reason {
        Some(w) => format!("{when} の夜の更新は{result}（{w}）。{tail}"),
        None => format!("{when} の夜の更新は{result}。{tail}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consulting_sync::writer::fake::Fake;
    use chrono::TimeZone;

    fn at(d: u32, h: u32) -> DateTime<FixedOffset> {
        FixedOffset::east_opt(9 * 3600)
            .unwrap()
            .with_ymd_and_hms(2026, 12, d, h, 0, 0)
            .unwrap()
    }

    fn entry(d: u32, result: &'static str, reason: &str) -> Entry {
        Entry {
            night: NaiveDate::from_ymd_opt(2026, 12, d).unwrap(),
            result,
            reason: reason.into(),
            attempts: 1,
            woke: at(d, 0),
            ended: at(d, 1),
            machine: "cron",
        }
    }

    #[tokio::test]
    async fn 無ければ作って足し同じ夜は書き直す() {
        let api = Fake::default();
        append(&api, &entry(25, STOPPED, "前回の表が 2 割を超えて減った"))
            .await
            .unwrap();
        append(&api, &entry(25, DONE, "")).await.unwrap();
        append(&api, &entry(26, NOT_STARTED, "メモリの空きが足りない"))
            .await
            .unwrap();
        let v = api.values(TAB);
        assert_eq!(v.len(), 3, "見出し + 2 夜");
        assert_eq!(text(&v[0][0]), "夜");
        assert_eq!(text(&v[1][0]), "2026-12-25");
        assert_eq!(text(&v[1][1]), DONE, "同じ夜は書き直す");
        assert_eq!(text(&v[2][1]), NOT_STARTED);
        assert_eq!(text(&v[2][4]), "2026-12-26 00:00");
    }

    #[tokio::test]
    async fn 枠が足りなければ広げてから書く() {
        let mut rows = vec![HEADER.iter().map(|h| json!(h)).collect::<Vec<_>>()];
        rows.push(vec![json!("2026-12-24"), json!(DONE)]);
        let api = Fake::with(&[(TAB, rows)]);
        append(&api, &entry(25, DONE, "")).await.unwrap();
        assert_eq!(api.values(TAB).len(), 3);
    }

    #[test]
    fn 画面の一行は直近の夜がうまくいかなかったときだけ() {
        let h: Vec<String> = HEADER.iter().map(|s| s.to_string()).collect();
        let row = |d: &str, r: &str, w: &str| vec![d.to_string(), r.to_string(), w.to_string()];
        let today = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
        assert_eq!(issue_text(&h, &[], today), None);
        let ok = vec![row("2026-12-25", STOPPED, "x"), row("2026-12-26", DONE, "")];
        assert_eq!(
            issue_text(&h, &ok, today),
            None,
            "最後の夜が済んでいれば出さない"
        );
        let bad = vec![
            row("2026-12-26", STOPPED, "前回の表が 2 割を超えて減った"),
            row("2026-12-25", DONE, ""),
        ];
        let t = issue_text(&h, &bad, today).unwrap();
        assert!(t.starts_with("12/26 の夜の更新は書かずに止めた（前回の表が 2 割を超えて減った）"));
        assert!(t.contains("前の夜のまま"));
        let broken = vec![row("2026-12-26", BROKEN, "")];
        assert!(issue_text(&h, &broken, today)
            .unwrap()
            .contains("まだ戻せていません"));
        let old = vec![row("2026-12-20", STOPPED, "x")];
        assert_eq!(issue_text(&h, &old, today), None, "古い夜は出さない");
        assert_eq!(issue_text(&["別".to_string()], &bad, today), None);
    }

    #[test]
    fn 理由は短くする() {
        let e = entry(25, STOPPED, &"あ".repeat(300));
        assert_eq!(text(&e.row()[2]).chars().count(), 200);
    }
}
