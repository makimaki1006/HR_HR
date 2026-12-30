//! Mac の紐付けの台帳が専用のシートのタブに書く「足す行」と「外す組」(2026-12-24 調整役の決まり)。
//!
//! 台帳は Mac に残し、足す行だけをシートのタブで渡してもらう。Python の夜の更新が環境変数のファイル
//! (`CONSULTING_EXTRA_CALLS`・`CONSULTING_EXTRA_MAILS`) と `excluded_links.json` で受けていたものと同じ中身。
//!
//! - `CS_台帳の追加_通話`: `CS_通話明細` と同じ列。その夜の通話明細に無い (電話, 取引) の組だけを足す
//!   (Python の `merge_sheet_calls` の `CONSULTING_EXTRA_CALLS`)。
//! - `CS_台帳の追加_メール`: `CS_メール履歴` と同じ列。その夜に作った行に無いメールだけを足す
//!   (Python の `ledger_mails`)。
//! - `CS_台帳の追加_状態`: `作った時刻`・`通話の行数`・`メールの行数`。行数が中身と合わなければ書かない。
//! - `CS_外した結び付け`: 読んで別の拠点と決めたメール・MTG・電話の (番号, 取引)。付け直さず、表からも外す
//!   (Python の `excluded_links`。電話は 2026-12-24 に足した。電話は `CS_通話明細` と `CS_通話要約` から外す)。
//!   番号だけを持ち、社名・人名は持たない。
//!
//! どれかが無い・読めないときは書かずに止める (無いまま書くと、外した組が戻り、足した行が消える)。
//! Mac が動かなかった夜は前の行をそのまま使い、`CS_メタ` に作った時刻を残す (画面が「○日の時点」と出す)。

use std::collections::HashSet;

use serde_json::{json, Value};

use super::{Previous, Table};

pub const TAB_CALLS: &str = "CS_台帳の追加_通話";
pub const TAB_MAILS: &str = "CS_台帳の追加_メール";
pub const TAB_STATE: &str = "CS_台帳の追加_状態";
pub const TAB_EXCLUDED: &str = "CS_外した結び付け";
/// 夜の更新が書かず、画面も読まない表
pub const TABS: [&str; 4] = [TAB_CALLS, TAB_MAILS, TAB_STATE, TAB_EXCLUDED];
/// 台帳が書いている途中の仮のタブ (夜の更新は読まない)
pub const DRAFT_PREFIX: &str = "_台帳_書きかけ_";
/// 前の夜に読んだメールの行数を入れる、`CS_日次状態` のファイル以外の値の名前 (次の夜が比べる)。
/// ファイルの決まった一覧 (`state::ARTIFACTS`) には足さない (Python の夜の更新が知らないファイルで止まるため)
pub const STATE_KEY: &str = "ledger_extra";
/// `CS_メタ` に入れる、台帳の追加を作った時刻
pub const META_KEY: &str = "台帳の追加の時点";

const KEY_AT: &str = "作った時刻";
const KEY_CALLS: &str = "通話の行数";
const KEY_MAILS: &str = "メールの行数";
/// `CS_外した結び付け` の行数 (見出しを除く。空の行は数えない)
pub const KEY_EXCLUDED: &str = "外した組の行数";
/// メールの行がこれより減ったら書かない (台帳で外したものが自然に抜ける分は、この幅に収まる)
const MAIL_KEEP: f64 = 0.9;

/// 外す組
#[derive(Debug, Default, Clone)]
pub struct Excluded {
    /// (メール, 取引)
    pub mails: HashSet<(String, String)>,
    /// (録画 UUID, 取引)
    pub mtgs: HashSet<(String, String)>,
    /// (電話, 取引)
    pub calls: HashSet<(String, String)>,
}

impl Excluded {
    /// `CS_外した結び付け` (種類・番号・deal_id) から読む
    pub fn from_table(t: &Table) -> Result<Self, String> {
        let col = |n: &str| {
            t.cols
                .iter()
                .position(|c| c == n)
                .ok_or_else(|| format!("{TAB_EXCLUDED} に列「{n}」がありません"))
        };
        let (ki, ni, di) = (col("種類")?, col("番号")?, col("deal_id")?);
        let mut out = Self::default();
        for (i, r) in t.rows.iter().enumerate() {
            let get = |c: usize| r.get(c).map(|s| s.trim().to_string()).unwrap_or_default();
            let (kind, id, deal) = (get(ki), get(ni), get(di));
            if kind.is_empty() && id.is_empty() && deal.is_empty() {
                continue;
            }
            if id.is_empty() || deal.is_empty() {
                return Err(format!(
                    "{TAB_EXCLUDED} の {} 行目に番号か取引がありません",
                    i + 2
                ));
            }
            match kind.as_str() {
                "メール" => out.mails.insert((id, deal)),
                "MTG" => out.mtgs.insert((id, deal)),
                "電話" => out.calls.insert((id, deal)),
                _ => {
                    return Err(format!(
                        "{TAB_EXCLUDED} の {} 行目の種類が「メール」「MTG」「電話」のどれでもありません",
                        i + 2
                    ))
                }
            };
        }
        Ok(out)
    }

    /// 取引 → メール から外す (会議番号をたどる段もこの結び付けを使うので、MTG も付かなくなる)
    pub fn drop_from_graph(
        &self,
        graph: &mut std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    ) {
        for (mail, deal) in &self.mails {
            if let Some(ms) = graph.get_mut(deal) {
                ms.remove(mail);
            }
        }
    }

    /// 表から外した行の数。外す対象の無い表は 0
    pub fn drop_rows(&self, name: &str, t: &mut Table) -> usize {
        let (key, pairs) = match name {
            super::mail::TAB_HISTORY => ("mail_id", &self.mails),
            "CS_MTG" => ("録画UUID", &self.mtgs),
            super::mail::TAB_ZOOM => ("uuid", &self.mtgs),
            super::calls::TABLE => ("call_id", &self.calls),
            // 通話の要約も、外した電話の行を外す (AI の夜だけ書く表。書かない夜も突き合わせ用の表から外す)
            super::call_summary::TABLE => ("call_id", &self.calls),
            _ => return 0,
        };
        let (Some(ki), Some(di)) = (
            t.cols.iter().position(|c| c == key),
            t.cols.iter().position(|c| c == "deal_id"),
        ) else {
            return 0;
        };
        let before = t.rows.len();
        t.rows.retain(|r| {
            let k = r.get(ki).cloned().unwrap_or_default();
            let d = r.get(di).cloned().unwrap_or_default();
            !pairs.contains(&(k, d))
        });
        before - t.rows.len()
    }
}

/// 台帳が渡した中身
#[derive(Debug, Default, Clone)]
pub struct Extras {
    pub calls: Table,
    pub mails: Table,
    pub made_at: String,
    pub excluded: Excluded,
}

fn state_value<'a>(t: &'a Table, key: &str) -> Option<&'a str> {
    t.rows
        .iter()
        .find(|r| r.first().map(String::as_str) == Some(key))
        .and_then(|r| r.get(1))
        .map(|s| s.trim())
}

/// 足す行の表を、決まった列の並びに直す (ほかの列は読まない)。空の行は捨てる
fn reorder(t: &Table, name: &str, cols: &[&str]) -> Result<Table, String> {
    let idx: Vec<usize> = cols
        .iter()
        .map(|c| {
            t.cols
                .iter()
                .position(|x| x == c)
                .ok_or_else(|| format!("{name} に列「{c}」がありません"))
        })
        .collect::<Result<_, _>>()?;
    let rows = t
        .rows
        .iter()
        .filter(|r| r.iter().any(|v| !v.trim().is_empty()))
        .map(|r| {
            idx.iter()
                .map(|&i| r.get(i).cloned().unwrap_or_default())
                .collect()
        })
        .collect();
    Ok(Table {
        cols: cols.iter().map(|c| c.to_string()).collect(),
        rows,
    })
}

impl Extras {
    /// 前回の表 (シートから読んだ全部) から読む。`prev` は前の夜の `CS_日次状態` の `STATE_KEY` の値
    pub fn read(previous: &Previous, prev: Option<&Value>) -> Result<Self, String> {
        let tab = |n: &str| {
            previous
                .tables
                .get(n)
                .ok_or_else(|| format!("{n} がありません (台帳の追加か外した結び付けが無いまま書くと、行が消えるか戻ります)"))
        };
        let state = tab(TAB_STATE)?;
        let made_at = state_value(state, KEY_AT).unwrap_or("").to_string();
        if chrono::DateTime::parse_from_rfc3339(&made_at).is_err() {
            return Err(format!("{TAB_STATE} の{KEY_AT}が読めません"));
        }
        let calls = reorder(tab(TAB_CALLS)?, TAB_CALLS, &super::calls::COLS)?;
        let mails = reorder(tab(TAB_MAILS)?, TAB_MAILS, &super::mail::HISTORY_COLS)?;
        let excluded_t = tab(TAB_EXCLUDED)?;
        let excluded_rows = excluded_t
            .rows
            .iter()
            .filter(|r| r.iter().any(|v| !v.trim().is_empty()))
            .count();
        for (key, n_rows, name) in [
            (KEY_CALLS, calls.rows.len(), TAB_CALLS),
            (KEY_MAILS, mails.rows.len(), TAB_MAILS),
            // 見出しだけになった (人が消した・台帳が空で書いた) ときに、外した組が表に戻らないように
            (KEY_EXCLUDED, excluded_rows, TAB_EXCLUDED),
        ] {
            // 数で入っていても読む ("12" と "12.0" のどちらでも)
            let n: Option<usize> = state_value(state, key)
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|v| *v >= 0.0 && v.fract() == 0.0)
                .map(|v| v as usize);
            if n != Some(n_rows) {
                return Err(format!(
                    "{name} の行数 ({n_rows}) が {TAB_STATE} の{key}と合いません (台帳が書いている途中の見込み)"
                ));
            }
        }
        if let Some(prev) = prev {
            // 前の夜に外した組があったのに 0 行になった (状態の行数も 0 と書かれた) ときは、外した組が表に戻るので書かない
            let cut_before = prev.get("excluded").and_then(Value::as_u64).unwrap_or(0);
            if cut_before > 0 && excluded_rows == 0 {
                return Err(format!(
                    "{TAB_EXCLUDED} が前の夜は {cut_before} 行あったのに 0 行になりました"
                ));
            }
            let before = prev.get("mails").and_then(Value::as_u64).unwrap_or(0) as usize;
            let same = prev.get("made_at").and_then(Value::as_str) == Some(made_at.as_str());
            if !same && (mails.rows.len() as f64) < before as f64 * MAIL_KEEP {
                return Err(format!(
                    "{TAB_MAILS} の行が前の夜より大きく減りました ({before} → {} 行)",
                    mails.rows.len()
                ));
            }
        }
        let excluded = Excluded::from_table(excluded_t)?;
        Ok(Self {
            calls,
            mails,
            made_at,
            excluded,
        })
    }

    /// 次の夜が比べる中身 (`CS_日次状態` の `STATE_KEY` に入れる)
    pub fn state_value(&self) -> Value {
        let e = &self.excluded;
        json!({
            "made_at": self.made_at,
            "mails": self.mails.rows.len(),
            "excluded": e.mails.len() + e.mtgs.len() + e.calls.len(),
        })
    }

    /// 通話明細に無い (電話, 取引) の組を足す。足した数
    pub fn add_calls(&self, t: &mut Table) -> usize {
        add(t, &self.calls, &["call_id", "deal_id"])
    }

    /// その夜に作ったメール履歴に無いメールを足す。足した数
    pub fn add_mails(&self, t: &mut Table) -> usize {
        add(t, &self.mails, &["mail_id"])
    }
}

/// `extra` の行のうち、`keys` の値の組が `t` に無いものを `t` の列の並びで足す
fn add(t: &mut Table, extra: &Table, keys: &[&str]) -> usize {
    if t.cols.is_empty() {
        t.cols = extra.cols.clone();
    }
    let pos = |cols: &[String], k: &str| cols.iter().position(|c| c == k);
    let (Some(tk), Some(ek)) = (
        keys.iter()
            .map(|k| pos(&t.cols, k))
            .collect::<Option<Vec<_>>>(),
        keys.iter()
            .map(|k| pos(&extra.cols, k))
            .collect::<Option<Vec<_>>>(),
    ) else {
        return 0;
    };
    let key = |r: &[String], idx: &[usize]| -> Vec<String> {
        idx.iter()
            .map(|&i| r.get(i).cloned().unwrap_or_default())
            .collect()
    };
    let mut seen: HashSet<Vec<String>> = t.rows.iter().map(|r| key(r, &tk)).collect();
    let map: Vec<Option<usize>> = t.cols.iter().map(|c| pos(&extra.cols, c)).collect();
    let mut n = 0;
    for r in &extra.rows {
        if seen.insert(key(r, &ek)) {
            t.rows.push(
                map.iter()
                    .map(|i| i.and_then(|i| r.get(i).cloned()).unwrap_or_default())
                    .collect(),
            );
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consulting_sync::mail::NO_KIND;

    fn table(cols: &[&str], rows: &[&[&str]]) -> Table {
        Table {
            cols: cols.iter().map(|c| c.to_string()).collect(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|v| v.to_string()).collect())
                .collect(),
        }
    }

    fn previous(state: &[&[&str]], mails: &[&[&str]]) -> Previous {
        let mut p = Previous::default();
        p.tables
            .insert(TAB_STATE.into(), table(&["key", "value"], state));
        p.tables.insert(
            TAB_CALLS.into(),
            table(
                &[
                    "call_id",
                    "ts",
                    "via",
                    "direction",
                    "duration_sec",
                    "owner_id",
                    "owner",
                    "recording_id",
                    "handler",
                    "has_transcript",
                    "deal_id",
                    "メモ",
                ],
                &[&[
                    "c1", "t", "", "OUTBOUND", "90", "", "", "", "", "FALSE", "d1", "x",
                ]],
            ),
        );
        p.tables.insert(
            TAB_MAILS.into(),
            table(
                &[
                    "deal_id",
                    "送信日時（JST）",
                    "向き",
                    "件名",
                    "種類",
                    "zoom_meeting_id",
                    "zoom_held",
                    "mail_id",
                ],
                mails,
            ),
        );
        p.tables.insert(
            TAB_EXCLUDED.into(),
            table(
                &["種類", "番号", "deal_id"],
                &[&["メール", "m9", "d1"], &["MTG", "u9", "d1"]],
            ),
        );
        p
    }

    const AT: &str = "2026-12-25T00:40:00+09:00";

    #[test]
    fn 台帳のタブが揃って行数が合うときだけ読む() {
        let m1: &[&str] = &["d1", "", "受けた", "", NO_KIND, "", "", "m1"];
        let ok = previous(
            &[
                &[KEY_AT, AT],
                &[KEY_CALLS, "1"],
                &[KEY_MAILS, "1"],
                &[KEY_EXCLUDED, "2"],
            ],
            &[m1],
        );
        let e = Extras::read(&ok, None).unwrap();
        assert_eq!(e.calls.cols.len(), 11, "ほかの列は読まない");
        assert_eq!(e.excluded.mails.len(), 1);
        assert_eq!(e.excluded.mtgs.len(), 1);

        // 行数が合わない (書いている途中)
        let half = previous(
            &[
                &[KEY_AT, AT],
                &[KEY_CALLS, "1"],
                &[KEY_MAILS, "2"],
                &[KEY_EXCLUDED, "2"],
            ],
            &[m1],
        );
        assert!(Extras::read(&half, None)
            .unwrap_err()
            .contains("合いません"));
        // 外した結び付けが見出しだけになった (状態の行数と合わない)
        let mut empty = previous(
            &[
                &[KEY_AT, AT],
                &[KEY_CALLS, "1"],
                &[KEY_MAILS, "1"],
                &[KEY_EXCLUDED, "2"],
            ],
            &[m1],
        );
        empty.tables.get_mut(TAB_EXCLUDED).unwrap().rows.clear();
        assert!(Extras::read(&empty, None)
            .unwrap_err()
            .contains(TAB_EXCLUDED));
        // 外した組の行数が状態に無い
        let no_n = previous(
            &[&[KEY_AT, AT], &[KEY_CALLS, "1"], &[KEY_MAILS, "1"]],
            &[m1],
        );
        assert!(Extras::read(&no_n, None)
            .unwrap_err()
            .contains(KEY_EXCLUDED));
        // 前の夜は外した組があったのに、今夜は表も状態の行数も 0 (台帳が空で書いた)
        let mut gone = previous(
            &[
                &[KEY_AT, AT],
                &[KEY_CALLS, "1"],
                &[KEY_MAILS, "1"],
                &[KEY_EXCLUDED, "0"],
            ],
            &[m1],
        );
        gone.tables.get_mut(TAB_EXCLUDED).unwrap().rows.clear();
        let had = json!({"made_at": "2026-12-24T00:40:00+09:00", "mails": 1, "excluded": 2});
        assert!(Extras::read(&gone, Some(&had))
            .unwrap_err()
            .contains("0 行になりました"));
        // 前の夜も 0 なら通る。前の夜の値が無い (初めての夜) も通る
        let none = json!({"made_at": "2026-12-24T00:40:00+09:00", "mails": 1, "excluded": 0});
        assert!(Extras::read(&gone, Some(&none)).is_ok());
        assert!(Extras::read(&gone, None).is_ok());
        assert_eq!(e.state_value()["excluded"], 2);
        // 作った時刻が無い
        let no_at = previous(
            &[&[KEY_CALLS, "1"], &[KEY_MAILS, "1"], &[KEY_EXCLUDED, "2"]],
            &[m1],
        );
        assert!(Extras::read(&no_at, None).is_err());
        // タブが無い
        for t in TABS {
            let mut p = previous(
                &[
                    &[KEY_AT, AT],
                    &[KEY_CALLS, "1"],
                    &[KEY_MAILS, "1"],
                    &[KEY_EXCLUDED, "2"],
                ],
                &[m1],
            );
            p.tables.remove(t);
            assert!(Extras::read(&p, None).unwrap_err().contains(t));
        }
        // メールの行が前の夜より大きく減った (同じ時刻なら前と同じ中身なので比べない)
        let before = json!({"made_at": "2026-12-24T00:40:00+09:00", "mails": 20});
        assert!(Extras::read(&ok, Some(&before))
            .unwrap_err()
            .contains("減りました"));
        let same = json!({"made_at": AT, "mails": 20});
        assert!(Extras::read(&ok, Some(&same)).is_ok());
    }

    #[test]
    fn 足すのはその夜に無い組だけで外す組は表と結び付けから消す() {
        let m1: &[&str] = &["d1", "", "受けた", "", NO_KIND, "", "", "m1"];
        let m2: &[&str] = &["d2", "", "受けた", "", NO_KIND, "", "", "m2"];
        let p = previous(
            &[
                &[KEY_AT, AT],
                &[KEY_CALLS, "1"],
                &[KEY_MAILS, "2"],
                &[KEY_EXCLUDED, "2"],
            ],
            &[m1, m2],
        );
        let e = Extras::read(&p, None).unwrap();

        // 通話: (c1, d1) はもうあるので足さない。(c1, d2) は足す
        let mut calls = table(
            &super::super::calls::COLS,
            &[&["c1", "t", "", "", "", "", "", "", "", "", "d2"]],
        );
        assert_eq!(e.add_calls(&mut calls), 1);
        assert_eq!(e.add_calls(&mut calls), 0);
        assert_eq!(calls.rows[1][0], "c1");
        assert_eq!(calls.rows[1][10], "d1");

        // メール: m2 は別の取引でもその夜にあるので足さない
        let mut hist = table(
            &super::super::mail::HISTORY_COLS,
            &[
                &["d9", "", "", "", "MTG実施", "", "", "m2"],
                &["d1", "", "", "", "MTG実施", "", "", "m9"],
            ],
        );
        assert_eq!(e.add_mails(&mut hist), 1);
        assert_eq!(hist.rows.len(), 3);

        // 外す: (m9, d1) は表から消える
        assert_eq!(
            e.excluded
                .drop_rows(super::super::mail::TAB_HISTORY, &mut hist),
            1
        );
        assert!(hist.rows.iter().all(|r| r[7] != "m9"));
        let mut mtg = table(&["録画UUID", "deal_id"], &[&["u9", "d1"], &["u9", "d2"]]);
        assert_eq!(e.excluded.drop_rows("CS_MTG", &mut mtg), 1);
        assert_eq!(mtg.rows, vec![vec!["u9".to_string(), "d2".to_string()]]);
        let mut graph: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> = [(
            "d1".to_string(),
            ["m9".to_string(), "m1".to_string()].into(),
        )]
        .into();
        e.excluded.drop_from_graph(&mut graph);
        assert_eq!(graph["d1"], ["m1".to_string()].into());
    }

    #[test]
    fn 外した結び付けの種類が違えば読まない() {
        let t = table(&["種類", "番号", "deal_id"], &[&["通話", "1", "2"]]);
        assert!(Excluded::from_table(&t).is_err());
        let t = table(&["種類", "番号", "deal_id"], &[&["電話", "c1", "d1"]]);
        let e = Excluded::from_table(&t).unwrap();
        let mut calls = table(&["call_id", "deal_id"], &[&["c1", "d1"], &["c1", "d2"]]);
        assert_eq!(e.drop_rows(super::super::calls::TABLE, &mut calls), 1);
        // 通話の要約からも同じ組を外す
        let mut sums = table(
            &["call_id", "deal_id", "status"],
            &[&["c1", "d1", "ok"], &["c1", "d2", "ok"]],
        );
        assert_eq!(e.drop_rows(super::super::call_summary::TABLE, &mut sums), 1);
        assert_eq!(
            sums.rows,
            vec![vec!["c1".to_string(), "d2".into(), "ok".into()]]
        );
        let t = table(&["種類", "番号", "deal_id"], &[&["メール", "", "2"]]);
        assert!(Excluded::from_table(&t).is_err());
        let t = table(&["種類", "番号", "deal_id"], &[&["", "", ""]]);
        assert!(Excluded::from_table(&t).unwrap().mails.is_empty());
    }
}
