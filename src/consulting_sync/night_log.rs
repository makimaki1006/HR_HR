//! 夜の更新の結果を 1 夜 1 行で残す表 (`CS_夜の記録`)。
//!
//! 夜だけ別の機械 (Render の cron job) で動かすとき、始められなかった夜・書かずに止めた夜・戻せていない夜を、
//! 画面 (コンサルKPI の鮮度の帯) から分かるようにする。書くのは書く設定 (`live`) のときだけで、
//! 朝 4:30 に台帳がシートを読むので 3:25 を過ぎたら書かない (ログにだけ残す)。
//! 同じ夜の行があれば、その行を書き直す (手で動かし直した夜も 1 行)。ただし「済んだ」の行は、あとの回で書き直さない。
//! 始めたときに「動いている」を書き、終わりに書き直す。機械ごと止まると「動いている」のまま残り、朝の画面に出る。
//! 昼の回が途中で止まった回の残りを戻したら、その夜の行を「書かずに止めた」に書き直す (`mark_recovered`)。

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
/// 始めた (終わりに書き直す。朝になってもこのままなら、途中で機械ごと止まった)
pub const RUNNING: &str = "動いている";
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
    let same = values
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, r)| r.first().map(text).as_deref() == Some(night.as_str()));
    // 済んだ夜を、あとの回 (昼の手動の回・もう一度起こされた回) の結果で書き直さない
    if let Some((_, r)) = same {
        if r.get(1).map(text).as_deref() == Some(DONE) && e.result != DONE {
            return Ok(());
        }
    }
    let at = same.map_or(values.len().max(1) + 1, |(i, _)| i + 1);
    if at > meta.rows || HEADER.len() > meta.cols {
        api.batch(&[json!({"updateSheetProperties": {
            "properties": {"sheetId": meta.id, "gridProperties": {
                "rowCount": at.max(meta.rows) + 200, "columnCount": HEADER.len().max(meta.cols)}},
            "fields": "gridProperties.rowCount,gridProperties.columnCount"}})])
            .await?;
    }
    api.put(TAB, at, &[e.row()]).await
}

/// 途中で止まった回の残りを戻したあと、最後の行が「動いている」か「戻せていない」なら「書かずに止めた」に書き直す
pub async fn mark_recovered<A: SheetApi>(
    api: &A,
    at: DateTime<FixedOffset>,
) -> Result<(), WriteError> {
    if !api.sheets().await?.iter().any(|m| m.title == TAB) {
        return Ok(());
    }
    let values = api.read(TAB).await?;
    let Some((i, row)) = values
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| !r.first().map(text).unwrap_or_default().is_empty())
        .max_by_key(|(_, r)| r.first().map(text).unwrap_or_default())
    else {
        return Ok(());
    };
    let result = row.get(1).map(text).unwrap_or_default();
    if result != RUNNING && result != BROKEN {
        return Ok(());
    }
    let mut row: Vec<Value> = row.clone();
    row.resize(HEADER.len(), json!(""));
    row[1] = json!(STOPPED);
    row[2] = json!(format!(
        "途中で止まった回の残りを {} に戻した",
        at.format("%m/%d %H:%M")
    ));
    row[5] = json!(at.format("%Y-%m-%d %H:%M").to_string());
    api.put(TAB, i + 1, &[row]).await
}

/// ロックが残っていないのに最後の行が「動いている」のまま (組み立て中か、終わりの記録を書く前に機械ごと止まった)
/// なら、済んだか (`done(夜)`) で「済んだ」か「書かずに止めた」に書き直す。昼の確かめの回が呼ぶ
pub async fn settle_running<A: SheetApi>(
    api: &A,
    done: impl Fn(NaiveDate) -> bool,
    at: DateTime<FixedOffset>,
) -> Result<Option<&'static str>, WriteError> {
    if !api.sheets().await?.iter().any(|m| m.title == TAB) {
        return Ok(None);
    }
    let values = api.read(TAB).await?;
    let Some((i, row)) = values
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, r)| !r.first().map(text).unwrap_or_default().is_empty())
        .max_by_key(|(_, r)| r.first().map(text).unwrap_or_default())
    else {
        return Ok(None);
    };
    if row.get(1).map(text).unwrap_or_default() != RUNNING {
        return Ok(None);
    }
    let Some(night) = row
        .first()
        .map(text)
        .and_then(|d| NaiveDate::parse_from_str(d.get(..10).unwrap_or(""), "%Y-%m-%d").ok())
    else {
        return Ok(None);
    };
    let (result, reason) = if done(night) {
        (DONE, String::new())
    } else {
        (
            STOPPED,
            format!(
                "終わりの記録が無いまま止まった (書く前。{} に確かめた)",
                at.format("%m/%d %H:%M")
            ),
        )
    };
    let mut row: Vec<Value> = row.clone();
    row.resize(HEADER.len(), json!(""));
    row[1] = json!(result);
    row[2] = json!(reason);
    row[5] = json!(at.format("%Y-%m-%d %H:%M").to_string());
    api.put(TAB, i + 1, &[row]).await?;
    Ok(Some(result))
}

/// 「動いている」の行が、終わっているはずの時刻 (その夜の 3:30) を過ぎても残っているか
fn stale_running(night: NaiveDate, now: chrono::NaiveDateTime) -> bool {
    let end = night.and_hms_opt(3, 30, 0).unwrap_or_default();
    now >= end
}

/// 画面に出す 1 行。直近の夜 (`now` の日から 3 日以内) がうまくいかなかったときだけ返す。
/// `rows` は見出しを除いた表の値 (文字)。`now` は日本時間
pub fn issue_text(
    header: &[String],
    rows: &[Vec<String>],
    now: chrono::NaiveDateTime,
) -> Option<String> {
    let today = now.date();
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
    let when = night.format("%m/%d").to_string();
    if result == RUNNING {
        return stale_running(night, now).then(|| {
            format!("{when} の夜の更新は、終わった記録がありません (途中で止まった可能性があります)。コンサルKPI の表が途中の中身になっていることがあります。")
        });
    }
    let reason = why.map(|i| cell(row, i)).filter(|s| !s.is_empty());
    let tail = if result == BROKEN {
        "書く途中で止まり、表をまだ戻せていません。戻すまで、コンサルKPI の表が途中の中身になっていることがあります。"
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
    async fn 済んだ夜はあとの回で書き直さず戻したら止まった夜を書き直す() {
        let api = Fake::default();
        append(&api, &entry(25, RUNNING, "")).await.unwrap();
        append(&api, &entry(25, DONE, "")).await.unwrap();
        // 昼の手動の回やもう一度起こされた回の結果で、済んだ夜を消さない
        append(
            &api,
            &entry(25, NOT_STARTED, "起きた時刻が 3:15 を過ぎていた"),
        )
        .await
        .unwrap();
        append(&api, &entry(25, RUNNING, "")).await.unwrap();
        assert_eq!(text(&api.values(TAB)[1][1]), DONE);
        // 機械ごと止まって「動いている」のまま残った夜は、戻したら「書かずに止めた」にする
        append(&api, &entry(26, RUNNING, "")).await.unwrap();
        mark_recovered(&api, at(26, 13)).await.unwrap();
        let v = api.values(TAB);
        assert_eq!(text(&v[2][1]), STOPPED);
        assert!(text(&v[2][2]).contains("12/26 13:00 に戻した"));
        assert_eq!(text(&v[1][1]), DONE, "ほかの夜は触らない");
        // 最後の夜が済んでいれば何もしない
        mark_recovered(&api, at(26, 14)).await.unwrap();
        assert!(text(&api.values(TAB)[2][2]).contains("13:00"));
        // タブが無ければ何もしない
        mark_recovered(&Fake::default(), at(26, 13)).await.unwrap();
    }

    #[tokio::test]
    async fn 動いているのまま残った夜は昼の回が済んだかで書き直す() {
        let api = Fake::default();
        append(&api, &entry(25, DONE, "")).await.unwrap();
        append(&api, &entry(26, RUNNING, "")).await.unwrap();
        // 済んでいない (組み立て中に止まった)
        let r = settle_running(&api, |_| false, at(26, 13)).await.unwrap();
        assert_eq!(r, Some(STOPPED));
        let v = api.values(TAB);
        assert_eq!(text(&v[2][1]), STOPPED);
        assert!(text(&v[2][2]).contains("終わりの記録が無い"));
        assert_eq!(text(&v[1][1]), DONE, "ほかの夜は触らない");
        // もう「動いている」でなければ何もしない
        assert_eq!(
            settle_running(&api, |_| true, at(26, 14)).await.unwrap(),
            None
        );
        // 済んでいた (終わりの記録を書く前に止まった)。済んだかは、その夜の日で見る
        let api = Fake::default();
        append(&api, &entry(26, RUNNING, "")).await.unwrap();
        let night = NaiveDate::from_ymd_opt(2026, 12, 26).unwrap();
        let r = settle_running(&api, |d| d == night, at(28, 13))
            .await
            .unwrap();
        assert_eq!(r, Some(DONE));
        assert_eq!(text(&api.values(TAB)[1][1]), DONE);
        assert_eq!(
            settle_running(&Fake::default(), |_| true, at(26, 13))
                .await
                .unwrap(),
            None
        );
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
        let today = NaiveDate::from_ymd_opt(2026, 12, 26)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap();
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
        // 「動いている」は、その夜の 3:30 を過ぎても残っていれば出す
        let running = vec![row("2026-12-26", RUNNING, "")];
        let at = |h, m| {
            NaiveDate::from_ymd_opt(2026, 12, 26)
                .unwrap()
                .and_hms_opt(h, m, 0)
                .unwrap()
        };
        assert_eq!(
            issue_text(&h, &running, at(2, 0)),
            None,
            "動いている間は出さない"
        );
        assert!(issue_text(&h, &running, at(3, 30))
            .unwrap()
            .contains("終わった記録がありません"));
    }

    #[test]
    fn 理由は短くする() {
        let e = entry(25, STOPPED, &"あ".repeat(300));
        assert_eq!(text(&e.row()[2]).chars().count(), 200);
    }
}
