//! 読み替えた行と HubSpot の応募を突き合わせ、「シートに書く応募 ID」と「HubSpot に送る差分」を決める。
//!
//! - 行に応募 ID があればそれを使う。無ければ、同じシートに結び付いた応募のうち電話番号 (下 9 桁) が同じで、
//!   氏名か読み (カナ・ローマ字) が同じものを探す。氏名の表記が比べられないときは年齢 (1 歳差まで) で確かめる。候補が複数なら応募受付日と応募日が同じものに絞る。1 件に決まらなければ結び付けない
//!   (人が管理画面で選ぶ)。同じ応募 ID を 2 行に付けない。
//! - シートを優先する。シートに値がある項目は、HubSpot と違えばシートの値で上書きする。
//!   シートが空の項目は HubSpot を消さない (案。未合意。BPO が入れた面接予定日などを消さないため)。
//! - ステージは一次対応_CS のステージへ移す (2026-12-04 ユーザー決定の対応表)。一次対応_BPO にいる応募で
//!   シートが「応募者連絡待ち」のときは移さない (BPO の連絡がまだ終わっていないため)。

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{NaiveDate, NaiveDateTime, TimeZone, Utc};

use super::normalize::{Hold, SheetRow, SheetStatus};
use super::{
    PIPELINE_BPO, PIPELINE_CS, PROP_INTERVIEW1, PROP_INTERVIEW2, PROP_JOIN, PROP_OFFER,
    PROP_PIPELINE, PROP_STAGE,
};

/// 一次対応_CS のステージ ID (`/crm/v3/pipelines/0-421`、2026-12-04 に読み取りで確認)
pub mod stage {
    pub const WAITING_CONTACT: &str = "1460629559"; // 応募者連絡待ち
    pub const DOC_SCREENING: &str = "1460896628"; // 書類選考中
    pub const SCHEDULING: &str = "1460896629"; // 面接日程調整中
    pub const INTERVIEW_FIXED: &str = "1460896630"; // 面接日確定
    pub const INTERVIEWING: &str = "1460896631"; // 面接進行中
    pub const OUT_OF_PERSONA: &str = "1430499119"; // ペルソナ外
    pub const DOC_REJECTED: &str = "1430499120"; // 書類不採用
    pub const INTERVIEW_REJECTED: &str = "1430499121"; // 面接不採用
    pub const DECLINED_BEFORE: &str = "1430499122"; // 面接前辞退
    pub const DECLINED_AFTER: &str = "1430498865"; // 面接後辞退
    pub const OFFER: &str = "1430498866"; // 内定
    pub const OFFER_DECLINED: &str = "1430498867"; // 内定辞退
    pub const HIRED: &str = "1430498870"; // 採用
}

/// HubSpot の応募 (突き合わせに使う項目だけ)
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Applicant {
    pub id: String,
    pub name_key: Option<String>,
    /// 氏名とカナの読みの鍵 (`normalize::reading_keys`)
    pub reading_keys: Vec<String>,
    /// 年齢 (`nenrei`)
    pub age: Option<u32>,
    /// 氏名が漢字か
    pub name_has_kanji: bool,
    pub phone_key: Option<String>,
    /// 応募日 (`yingmuri`)
    pub applied: Option<NaiveDate>,
    /// 同期する項目の今の値 (HubSpot の返したまま)
    pub props: HashMap<String, String>,
}

/// シートのステータスと日付から、一次対応_CS のステージを決める。決めないときは None
pub fn cs_stage(row: &SheetRow, today: NaiveDate) -> Option<&'static str> {
    let interview = row.last_interview();
    let past = interview.map(|d| d < today);
    Some(match row.status? {
        SheetStatus::WaitingContact => stage::WAITING_CONTACT,
        SheetStatus::Contacted => match interview {
            Some(_) => stage::INTERVIEW_FIXED,
            None => stage::SCHEDULING,
        },
        SheetStatus::Selecting => match past {
            Some(false) => stage::INTERVIEW_FIXED,
            Some(true) => stage::INTERVIEWING,
            None => stage::DOC_SCREENING,
        },
        SheetStatus::InterviewFixed => stage::INTERVIEW_FIXED,
        SheetStatus::Interviewed => stage::INTERVIEWING,
        SheetStatus::WaitingAcceptance => stage::OFFER,
        SheetStatus::Hired => stage::HIRED,
        SheetStatus::Rejected => match interview {
            Some(_) => stage::INTERVIEW_REJECTED,
            None => stage::DOC_REJECTED,
        },
        SheetStatus::DocRejected => stage::DOC_REJECTED,
        SheetStatus::InterviewRejected => stage::INTERVIEW_REJECTED,
        // 連絡がつかないのは辞退と同じに扱う (案。未合意)
        SheetStatus::Declined | SheetStatus::NoResponse => {
            if row.offer.is_some() {
                stage::OFFER_DECLINED
            } else if past == Some(true) {
                stage::DECLINED_AFTER
            } else {
                stage::DECLINED_BEFORE
            }
        }
        SheetStatus::InterviewDeclined => stage::DECLINED_BEFORE,
        SheetStatus::DeclinedAfterInterview => stage::DECLINED_AFTER,
        SheetStatus::OfferDeclined => stage::OFFER_DECLINED,
        SheetStatus::OutOfPersona => stage::OUT_OF_PERSONA,
    })
}

/// 日本時間の日時 → HubSpot の日時 (UTC の ISO 文字列)
fn jst_iso(t: NaiveDateTime) -> String {
    let jst = chrono::FixedOffset::east_opt(9 * 3600).expect("valid offset");
    jst.from_local_datetime(&t)
        .single()
        .map(|d| {
            d.with_timezone(&Utc)
                .format("%Y-%m-%dT%H:%M:%S%.3fZ")
                .to_string()
        })
        .unwrap_or_default()
}

/// HubSpot の日時の値を比べられる形 (ミリ秒) にする。ISO・ミリ秒のどちらでも
fn hs_datetime_ms(v: &str) -> Option<i64> {
    let v = v.trim();
    if let Ok(ms) = v.parse::<i64>() {
        return Some(ms);
    }
    chrono::DateTime::parse_from_rfc3339(v)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// HubSpot の日付の値 (「2026-04-10」または UTC 0 時のミリ秒) を日付にする
fn hs_date(v: &str) -> Option<NaiveDate> {
    let v = v.trim();
    if let Ok(ms) = v.parse::<i64>() {
        return Utc
            .timestamp_millis_opt(ms)
            .single()
            .map(|d| d.date_naive());
    }
    NaiveDate::parse_from_str(v.get(..10)?, "%Y-%m-%d").ok()
}

/// 1 件の応募に送る差分
#[derive(Debug, Clone, PartialEq)]
pub struct Patch {
    pub applicant_id: String,
    pub at: RowRef,
    pub properties: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unresolved {
    /// 電話番号・氏名の一致する応募が無い
    NoCandidate,
    /// 一致する応募が複数あり、応募日でも 1 件に決まらない
    Ambiguous,
    /// 決まった応募 ID が、別の行ですでに使われている
    IdTaken,
    /// 行に書かれた応募 ID が HubSpot に無い
    UnknownId,
}

impl Unresolved {
    pub fn label(self) -> &'static str {
        match self {
            Unresolved::NoCandidate => "電話番号と氏名（読み・年齢）の一致する応募がありません",
            Unresolved::Ambiguous => "一致する応募が複数あります",
            Unresolved::IdTaken => "同じ応募IDが別の行にあります",
            Unresolved::UnknownId => "書かれた応募IDが HubSpot にありません",
        }
    }
}

/// シートの行の場所
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowRef {
    pub tab: String,
    pub row: usize,
}

impl RowRef {
    fn of(r: &SheetRow) -> Self {
        Self {
            tab: r.tab.clone(),
            row: r.row_number,
        }
    }
}

/// 1 枚のスプレッドシート (採用管理表のタブすべて) の計画
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SheetPlan {
    pub rows: usize,
    /// シートの ID の列に書く (行, 応募 ID)
    pub id_writes: Vec<(RowRef, String)>,
    pub patches: Vec<Patch>,
    pub holds: Vec<(RowRef, Hold)>,
    /// 結び付かない行と理由
    pub unresolved: Vec<(RowRef, Unresolved)>,
    /// 結び付いていて、HubSpot と同じだった行の数
    pub unchanged: usize,
}

/// 行ごとに結び付ける応募 ID を決める。返り値は行の並びと同じ長さ
fn resolve(rows: &[SheetRow], apps: &[Applicant]) -> Vec<Result<(String, bool), Unresolved>> {
    let known: HashSet<&str> = apps.iter().map(|a| a.id.as_str()).collect();
    // 行に書かれた ID は先に押さえる (2 行に同じ ID があれば両方とも使わない)
    let mut written: HashMap<&str, usize> = HashMap::new();
    for r in rows {
        if let Some(id) = r.applicant_id.as_deref() {
            *written.entry(id).or_default() += 1;
        }
    }
    let mut taken: HashSet<String> = written.keys().map(|s| s.to_string()).collect();
    rows.iter()
        .map(|r| {
            if let Some(id) = r.applicant_id.as_deref() {
                if written.get(id).copied().unwrap_or(0) > 1 {
                    return Err(Unresolved::IdTaken);
                }
                if !known.contains(id) {
                    return Err(Unresolved::UnknownId);
                }
                return Ok((id.to_string(), false));
            }
            let mut cands: Vec<&Applicant> = apps
                .iter()
                .filter(|a| {
                    r.phone_key.is_some() && a.phone_key == r.phone_key && same_person(r, a)
                })
                .collect();
            if cands.len() > 1 {
                cands.retain(|a| r.received.is_some() && a.applied == r.received);
            }
            match cands.as_slice() {
                [] => Err(Unresolved::NoCandidate),
                [one] => {
                    if taken.contains(&one.id) {
                        Err(Unresolved::IdTaken)
                    } else {
                        taken.insert(one.id.clone());
                        Ok((one.id.clone(), true))
                    }
                }
                _ => Err(Unresolved::Ambiguous),
            }
        })
        .collect()
}

/// 電話番号が同じ応募が、同じ人か。
/// 氏名が同じ、または読み (カナ・ローマ字) が同じなら同じ人。
/// 氏名の表記が比べられない (片方がローマ字・カナで、もう片方に読みが無い) ときは、年齢が 1 歳差以内なら同じ人とみなす。
/// 両方が漢字で違うときは、年齢では代えない (家族が同じ電話番号で応募することがある)
fn same_person(r: &SheetRow, a: &Applicant) -> bool {
    if r.name_key.is_some() && r.name_key == a.name_key {
        return true;
    }
    if r.reading_keys.iter().any(|k| a.reading_keys.contains(k)) {
        return true;
    }
    let comparable = (r.name_has_kanji && a.name_has_kanji)
        || (!r.reading_keys.is_empty() && !a.reading_keys.is_empty());
    match (comparable, r.age, a.age) {
        (false, Some(x), Some(y)) => x.abs_diff(y) <= 1,
        _ => false,
    }
}

/// シートの 1 行から、HubSpot に送る差分を作る (同じなら空)
pub fn diff(row: &SheetRow, app: &Applicant, today: NaiveDate) -> BTreeMap<String, Option<String>> {
    let cur = |k: &str| app.props.get(k).map(String::as_str).unwrap_or("");
    let mut out = BTreeMap::new();
    for (prop, v) in [
        (PROP_INTERVIEW1, row.interview1),
        (PROP_INTERVIEW2, row.interview2),
    ] {
        if let Some(t) = v {
            let want = jst_iso(t);
            if hs_datetime_ms(cur(prop)) != hs_datetime_ms(&want) {
                out.insert(prop.to_string(), Some(want));
            }
        }
    }
    for (prop, v) in [(PROP_OFFER, row.offer), (PROP_JOIN, row.join)] {
        if let Some(d) = v {
            if hs_date(cur(prop)) != Some(d) {
                out.insert(prop.to_string(), Some(d.format("%Y-%m-%d").to_string()));
            }
        }
    }
    if let Some(st) = cs_stage(row, today) {
        let in_bpo = cur(PROP_PIPELINE) == PIPELINE_BPO;
        let skip = in_bpo && row.status == Some(SheetStatus::WaitingContact);
        let same = cur(PROP_PIPELINE) == PIPELINE_CS && cur(PROP_STAGE) == st;
        if !skip && !same {
            out.insert(PROP_PIPELINE.to_string(), Some(PIPELINE_CS.to_string()));
            out.insert(PROP_STAGE.to_string(), Some(st.to_string()));
        }
    }
    out
}

/// 1 枚のスプレッドシートの計画を作る (タブをまたいで同じ応募 ID を付けない)
pub fn plan(rows: &[SheetRow], apps: &[Applicant], today: NaiveDate) -> SheetPlan {
    let by_id: HashMap<&str, &Applicant> = apps.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut p = SheetPlan {
        rows: rows.len(),
        ..Default::default()
    };
    for (row, res) in rows.iter().zip(resolve(rows, apps)) {
        for h in &row.holds {
            p.holds.push((RowRef::of(row), h.clone()));
        }
        match res {
            Err(u) => p.unresolved.push((RowRef::of(row), u)),
            Ok((id, new)) => {
                if new {
                    p.id_writes.push((RowRef::of(row), id.clone()));
                }
                let Some(app) = by_id.get(id.as_str()) else {
                    continue;
                };
                let props = diff(row, app, today);
                if props.is_empty() {
                    p.unchanged += 1;
                } else {
                    p.patches.push(Patch {
                        applicant_id: id,
                        at: RowRef::of(row),
                        properties: props,
                    });
                }
            }
        }
    }
    p
}
