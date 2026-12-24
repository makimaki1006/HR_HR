//! 先回りの提案（`proactive`）が使う、求人ごとの週の数字と本文の変更を HubSpot から読む。読むだけ。
//!
//! - 週の数字: 求人票の `indeed_weekly_perf`（HRハッカー → Indeed）と `airwork_weekly_perf`。表示の数が入っていない週
//!   （AirWork の有料広告が無い週など）は「数字の無い週」で、0 件とはみなさない。
//! - 本文の変更: HRハッカーは本文 `hrh_kyuujinhyou_honbun`、AirWork は `aw_kyuujinhyou_honbun` の履歴。
//!   本文の並べ替え（2026-11-12 の取り込み直しなど）を変更に数えないよう、項目ごとの値を比べる。
//!   HubSpot が残す履歴は 1 項目 20 件まで。HRハッカーの本文の履歴は 2026-10-09 から、AirWork は 11 月下旬から。
use super::*;
use chrono::{DateTime, Utc};

/// 1 週の数字（表示が記録されている週だけ持つ）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Week {
    pub(crate) impressions: u64,
    pub(crate) clicks: u64,
    pub(crate) apps: u64,
    pub(crate) cost: u64,
}
/// 本文の変更の種類。提案に使うもの。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ChangeKind {
    /// 給与の下限を上げた（同じ給与形態のまま）。
    PayUp,
    /// Indeed に出す職種名（AirWork は使わない）を変えた。
    Title,
    /// キャッチコピーを変えた。
    Catch,
    /// 仕事内容を書き直した。
    Work,
    /// 年間休日を増やした。
    HolidaysUp,
    /// 応募資格を変えた。
    Qualification,
}
impl ChangeKind {
    pub(crate) const ALL: [ChangeKind; 6] = [
        ChangeKind::PayUp,
        ChangeKind::Title,
        ChangeKind::Catch,
        ChangeKind::Work,
        ChangeKind::HolidaysUp,
        ChangeKind::Qualification,
    ];
    /// 「〜した」の形。
    pub(crate) fn did(self) -> &'static str {
        match self {
            Self::PayUp => "給与の下限を上げた",
            Self::Title => "職種名を変えた",
            Self::Catch => "キャッチコピーを変えた",
            Self::Work => "仕事内容を書き直した",
            Self::HolidaysUp => "年間休日を増やした",
            Self::Qualification => "応募資格を変えた",
        }
    }
    /// 「〜する」の形（提案の文）。
    pub(crate) fn todo(self) -> &'static str {
        match self {
            Self::PayUp => "給与の下限を上げる",
            Self::Title => "職種名（Indeed に出す名前）を変える",
            Self::Catch => "キャッチコピーを変える",
            Self::Work => "仕事内容を書き直す",
            Self::HolidaysUp => "年間休日を増やす",
            Self::Qualification => "応募資格を見直す",
        }
    }
}
/// 本文の変更 1 回。`day` は HubSpot に記録された日（日本時間）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) kind: ChangeKind,
    pub(crate) day: NaiveDate,
    /// 給与・休日は前後の値。ほかは空。
    pub(crate) before: String,
    pub(crate) after: String,
}
/// 求人 1 件の材料。
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    /// 週の始まり（月曜）→ 数字。
    pub(crate) weeks: BTreeMap<NaiveDate, Week>,
    /// 週の数字の求人番号が、この求人の媒体の求人番号と違う（結び付けの誤り）。
    pub(crate) wrong_job: bool,
    /// 履歴を読んだ求人だけ Some。読んだ履歴の一番古い日（これより前の変更は分からない）。
    pub(crate) history_from: Option<NaiveDate>,
    pub(crate) changes: Vec<Change>,
    /// 求人の状態（`kyuujin_status`）が「公開中」になった日（日本時間）。履歴を読んだ求人だけ。
    pub(crate) published: Vec<NaiveDate>,
}

fn whole(v: &Value) -> Option<u64> {
    v.as_f64()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v.round() as u64)
}
/// 週の数字。表示と応募の両方が数字で入っている週だけ。
pub(crate) fn parse_weeks(perf: &Value) -> BTreeMap<NaiveDate, Week> {
    let day = |v: &Value| NaiveDate::parse_from_str(v.as_str()?, "%Y-%m-%d").ok();
    perf["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            Some((
                day(&row["period_start"])?,
                Week {
                    impressions: whole(&row["impressions"])?,
                    apps: whole(&row["applications"])?,
                    clicks: whole(&row["clicks"]).unwrap_or(0),
                    cost: whole(&row["cost_yen"]).unwrap_or(0),
                },
            ))
        })
        .collect()
}

fn squeeze(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}
/// 給与の形と下限（数字だけ）。
fn pay_of(fields: &HashMap<&str, String>) -> Option<(String, u64)> {
    let kind = fields.get("給与形態")?.trim().to_owned();
    let digits: String = fields
        .get("基本給与 最小")?
        .chars()
        .filter(|c| *c != ',')
        .take_while(char::is_ascii_digit)
        .collect();
    Some((kind, digits.parse().ok().filter(|n| *n > 0)?))
}
/// 本文の「年間休日」の後ろの最初の数（2〜3 桁）。
fn holidays_of(body: &str) -> Option<u32> {
    let at = body.find("年間休日")?;
    let rest: String = body[at + "年間休日".len()..].chars().take(8).collect();
    let digits: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok().filter(|n| (40..=366).contains(n))
}
/// 書き直しとみなす差: 空白を除いた行の、片方にしか無い行が 2 行以上か、差の文字数が 30 以上。
fn rewritten(a: &str, b: &str) -> bool {
    let lines = |t: &str| -> BTreeSet<String> {
        t.lines().map(squeeze).filter(|l| !l.is_empty()).collect()
    };
    let (la, lb) = (lines(a), lines(b));
    let diff: Vec<&String> = la.symmetric_difference(&lb).collect();
    diff.len() >= 2 || diff.iter().map(|l| l.chars().count()).sum::<usize>() >= 30
}
fn yen(kind: &str, n: u64) -> String {
    let mut digits = n.to_string();
    let mut out = String::new();
    while digits.len() > 3 {
        let tail = digits.split_off(digits.len() - 3);
        out = format!(",{tail}{out}");
    }
    format!("{kind}{digits}{out}円")
}

/// HRハッカーの本文の 2 つの版の差。
fn hrh_diff(a: &str, b: &str, day: NaiveDate, out: &mut Vec<Change>) {
    use crate::handlers::job_copy_live::hrh_copy::fields;
    let (fa, fb) = (fields(a), fields(b));
    let mut push = |kind, before: String, after: String| {
        out.push(Change {
            kind,
            day,
            before,
            after,
        })
    };
    if let (Some((ka, na)), Some((kb, nb))) = (pay_of(&fa), pay_of(&fb)) {
        if ka == kb && nb > na {
            push(ChangeKind::PayUp, yen(&ka, na), yen(&kb, nb));
        }
    }
    let text = |f: &HashMap<&str, String>, key: &str| {
        f.get(key).map(|v| squeeze(v)).filter(|v| !v.is_empty())
    };
    for (key, kind) in [
        ("Indeed表示職種名", ChangeKind::Title),
        ("キャッチコピー", ChangeKind::Catch),
        ("応募資格", ChangeKind::Qualification),
    ] {
        if let (Some(x), Some(y)) = (text(&fa, key), text(&fb, key)) {
            if x != y {
                push(kind, String::new(), String::new());
            }
        }
    }
    if let (Some(x), Some(y)) = (fa.get("仕事内容"), fb.get("仕事内容")) {
        if !x.trim().is_empty() && !y.trim().is_empty() && rewritten(x, y) {
            push(ChangeKind::Work, String::new(), String::new());
        }
    }
    if let (Some(x), Some(y)) = (holidays_of(a), holidays_of(b)) {
        if y > x {
            push(ChangeKind::HolidaysUp, format!("{x}日"), format!("{y}日"));
        }
    }
}
/// AirWork の本文の「見出し：値」の行（給与・キャッチコピー）と、残りの本文。
fn aw_parts(body: &str) -> (Option<String>, Option<String>, String) {
    let mut pay = None;
    let mut catch = None;
    let mut rest = String::new();
    for line in body.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("給与：").filter(|_| pay.is_none()) {
            pay = Some(squeeze(v));
        } else if let Some(v) = t.strip_prefix("キャッチコピー：") {
            catch = Some(squeeze(v));
        } else {
            rest.push_str(line);
            rest.push('\n');
        }
    }
    (pay, catch, rest)
}
/// 「月給 25万円 〜」の最初の金額（円）。万の単位も読む。
fn aw_pay_min(text: &str) -> Option<(String, u64)> {
    let kind: String = text.chars().take_while(|c| !c.is_ascii_digit()).collect();
    let rest = &text[kind.len()..];
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(char::is_ascii_digit)
        .collect();
    let n: u64 = digits.parse().ok()?;
    let after = &rest[rest
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == ','))
        .map_or(rest.len(), |(i, _)| i)..];
    let n = if after.starts_with('万') {
        let extra: String = after['万'.len_utf8()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        n * 10_000 + extra.parse::<u64>().unwrap_or(0)
    } else {
        n
    };
    (n > 0).then(|| (kind, n))
}
fn aw_diff(a: &str, b: &str, day: NaiveDate, out: &mut Vec<Change>) {
    let (pa, ca, ra) = aw_parts(a);
    let (pb, cb, rb) = aw_parts(b);
    if let (Some((ka, na)), Some((kb, nb))) = (
        pa.as_deref().and_then(aw_pay_min),
        pb.as_deref().and_then(aw_pay_min),
    ) {
        if ka == kb && nb > na {
            out.push(Change {
                kind: ChangeKind::PayUp,
                day,
                before: yen(&ka, na),
                after: yen(&kb, nb),
            });
        }
    }
    if ca.is_some() && cb.is_some() && ca != cb {
        out.push(Change {
            kind: ChangeKind::Catch,
            day,
            before: String::new(),
            after: String::new(),
        });
    }
    if rewritten(&ra, &rb) {
        out.push(Change {
            kind: ChangeKind::Work,
            day,
            before: String::new(),
            after: String::new(),
        });
    }
}
fn jst_day(at: DateTime<Utc>) -> NaiveDate {
    owner_todo::today(at)
}
/// 本文の履歴（新旧どちらの順でもよい）から変更を作る。最初の版と、空からの取り込みは変更に数えない。
pub(crate) fn changes(history: &[(DateTime<Utc>, String)], hrh: bool) -> Vec<Change> {
    let mut versions: Vec<&(DateTime<Utc>, String)> = history.iter().collect();
    versions.sort_by_key(|v| v.0);
    let mut out = vec![];
    for w in versions.windows(2) {
        let (a, b) = (&w[0].1, &w[1].1);
        if a.trim().is_empty() || b.trim().is_empty() || a == b {
            continue;
        }
        let day = jst_day(w[1].0);
        if hrh {
            hrh_diff(a, b, day, &mut out);
        } else {
            aw_diff(a, b, day, &mut out);
        }
    }
    out
}
/// 状態の履歴から、「公開中」になった日（それより前が公開中でなかった版）を古い順に。
pub(crate) fn published_days(history: &[(DateTime<Utc>, String)]) -> Vec<NaiveDate> {
    let mut versions: Vec<&(DateTime<Utc>, String)> = history.iter().collect();
    versions.sort_by_key(|v| v.0);
    let mut out = vec![];
    let mut before: Option<&str> = None;
    for (at, value) in versions {
        let now = value.trim();
        if now == PUBLISHED && before != Some(PUBLISHED) {
            out.push(jst_day(*at));
        }
        before = Some(now);
    }
    out
}
const PUBLISHED: &str = "公開中";
const STATUS: &str = "kyuujin_status";
fn history_of(row: &Value, key: &str) -> Vec<(DateTime<Utc>, String)> {
    row["propertiesWithHistory"][key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            Some((
                DateTime::parse_from_rfc3339(v["timestamp"].as_str()?)
                    .ok()?
                    .with_timezone(&Utc),
                v["value"].as_str().unwrap_or("").to_owned(),
            ))
        })
        .collect()
}

const HRH_BODY: &str = "hrh_kyuujinhyou_honbun";
/// 1 回に読む数。履歴つきは本文の版が多いので小さくする（`recent_changes` と同じ）。
const PERF_BATCH: usize = 100;
const HISTORY_BATCH: usize = 25;
const PARALLEL: usize = 2;

/// 求人の材料を読む。`history` に入っている求人は本文の履歴も読む。読めなかった求人は入らない。
pub(crate) async fn read(
    service: &JobReadService,
    ids: &BTreeSet<String>,
    history: &BTreeSet<String>,
) -> Result<HashMap<String, Facts>, ToolError> {
    let (with, without): (Vec<String>, Vec<String>) =
        ids.iter().cloned().partition(|id| history.contains(id));
    let mut jobs: Vec<(Vec<String>, bool)> = without
        .chunks(PERF_BATCH)
        .map(|c| (c.to_vec(), false))
        .collect();
    jobs.extend(with.chunks(HISTORY_BATCH).map(|c| (c.to_vec(), true)));
    let mut out = HashMap::new();
    for group in jobs.chunks(PARALLEL) {
        let mut tasks = tokio::task::JoinSet::new();
        for (chunk, with_history) in group.iter().cloned() {
            let service = service.clone();
            tasks.spawn(async move { batch(&service, &chunk, with_history).await });
        }
        while let Some(result) = tasks.join_next().await {
            let rows = result.map_err(|_| fail("proactive_worker_failed"))??;
            out.extend(rows);
        }
    }
    Ok(out)
}
async fn batch(
    service: &JobReadService,
    ids: &[String],
    with_history: bool,
) -> Result<Vec<(String, Facts)>, ToolError> {
    let mut body = json!({
        "inputs": ids.iter().map(|id| json!({"id": id})).collect::<Vec<_>>(),
        "properties": [
            "id_hrhakkaa", "id_airwork",
            listings::INDEED_WEEKLY_PERF, listings::AIRWORK_WEEKLY_PERF
        ],
    });
    if with_history {
        body["propertiesWithHistory"] = json!([HRH_BODY, listings::AW_BODY, STATUS]);
    }
    let data = service
        .request("/crm/v3/objects/0-420/batch/read", &[], Some(body))
        .await?;
    let rows = data["results"]
        .as_array()
        .ok_or_else(|| fail("hubspot_invalid_response"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = row["id"].as_str()?.to_owned();
            let record = Record {
                id: id.clone(),
                properties: row["properties"]
                    .as_object()?
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_str().map(str::to_owned)))
                    .collect(),
            };
            let hrh = record.value("id_hrhakkaa").is_some();
            let (perf, own) = if hrh {
                (
                    listings::indeed_weekly_perf(&record),
                    record.value("id_hrhakkaa"),
                )
            } else {
                (
                    listings::airwork_weekly_perf(&record),
                    record.value("id_airwork"),
                )
            };
            let mut facts = Facts {
                weeks: perf.as_ref().map(parse_weeks).unwrap_or_default(),
                wrong_job: perf
                    .as_ref()
                    .is_some_and(|p| p["job_id"].as_str().map(str::trim) != own.map(str::trim)),
                ..Default::default()
            };
            if with_history {
                let h = history_of(row, if hrh { HRH_BODY } else { listings::AW_BODY });
                facts.history_from = h.iter().map(|v| jst_day(v.0)).min();
                facts.changes = changes(&h, hrh);
                facts.published = published_days(&history_of(row, STATUS));
            }
            Some((id, facts))
        })
        .collect())
}

/// 案件ごとの直近の接触（HubSpot の MTG と、こちらから送ったメール）の最後の日。中身は読まない。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Touch {
    pub(crate) meeting: Option<NaiveDate>,
    pub(crate) email: Option<NaiveDate>,
}
/// 1 案件あたり読むメール・MTG の数の上限（新しい順に並ぶとは限らないので、多い案件は一部だけ）。
const TOUCH_CAP: usize = 300;
pub(crate) async fn touches(
    service: &JobReadService,
    deals: &[String],
    since: NaiveDate,
) -> Result<HashMap<String, Touch>, ToolError> {
    let mut out: HashMap<String, Touch> = HashMap::new();
    for (kind, props) in [
        ("meetings", vec!["hs_timestamp"]),
        (
            "emails",
            vec!["hs_timestamp", "hs_email_direction", "hs_email_subject"],
        ),
    ] {
        // 送ったメールは、一斉の案内（同じ件名を多くの案件に送ったもの・年末年始の案内など）を数えない。
        // 件名は数えるためだけに読み、画面には出さない。
        let mut found: Vec<(String, NaiveDate, String)> = vec![];
        let links = service.association_map("0-3", deals, kind).await?;
        let mut owner: HashMap<String, String> = HashMap::new();
        for (deal, ids) in &links {
            for id in ids.iter().rev().take(TOUCH_CAP) {
                owner.insert(id.clone(), deal.clone());
            }
        }
        let ids: Vec<String> = owner.keys().cloned().collect();
        for chunk in ids.chunks(100) {
            let data = service
                .request(
                    &format!("/crm/v3/objects/{kind}/batch/read"),
                    &[],
                    Some(json!({
                        "inputs": chunk.iter().map(|id| json!({"id": id})).collect::<Vec<_>>(),
                        "properties": props,
                    })),
                )
                .await?;
            for row in data["results"].as_array().into_iter().flatten() {
                let (Some(id), Some(at)) = (
                    row["id"].as_str(),
                    row["properties"]["hs_timestamp"].as_str(),
                ) else {
                    continue;
                };
                if kind == "emails"
                    && row["properties"]["hs_email_direction"].as_str() != Some("EMAIL")
                {
                    continue;
                }
                let subject = row["properties"]["hs_email_subject"]
                    .as_str()
                    .map(squeeze)
                    .unwrap_or_default();
                let Some(day) = DateTime::parse_from_rfc3339(at)
                    .ok()
                    .map(|t| jst_day(t.with_timezone(&Utc)))
                    .filter(|d| *d >= since)
                else {
                    continue;
                };
                let Some(deal) = owner.get(id) else { continue };
                found.push((deal.clone(), day, subject));
            }
        }
        let mut spread: HashMap<&str, BTreeSet<&str>> = HashMap::new();
        for (deal, _, subject) in &found {
            if !subject.is_empty() {
                spread.entry(subject).or_default().insert(deal);
            }
        }
        for (deal, day, subject) in &found {
            if kind == "emails"
                && (is_notice(subject)
                    || spread
                        .get(subject.as_str())
                        .is_some_and(|d| d.len() >= BULK_DEALS))
            {
                continue;
            }
            let t = out.entry(deal.clone()).or_default();
            let slot = if kind == "meetings" {
                &mut t.meeting
            } else {
                &mut t.email
            };
            *slot = (*slot).max(Some(*day));
        }
    }
    Ok(out)
}
/// 同じ件名をこの数以上の案件に送ったメールは、一斉の案内とみなす。
const BULK_DEALS: usize = 5;
/// 一斉の案内の件名（年末年始・休業のお知らせなど）。
pub(crate) fn is_notice(subject: &str) -> bool {
    [
        "年末年始",
        "休業",
        "夏季休暇",
        "お盆",
        "ゴールデンウィーク",
        "GW期間",
        "一斉",
    ]
    .iter()
    .any(|w| subject.contains(w))
}
