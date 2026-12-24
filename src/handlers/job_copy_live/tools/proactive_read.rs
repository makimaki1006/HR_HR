//! 急に減った案件の知らせ（`proactive`）が使う、求人ごとの週の数字と本文・状態の変更、案件の最後の連絡を HubSpot から読む。読むだけ。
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
/// 本文の変更 1 回（1 つの項目）。`day` は HubSpot に記録された日（日本時間）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    /// 変えた項目の名前（「給与」「年間休日」「仕事内容」など）。
    pub(crate) field: &'static str,
    pub(crate) day: NaiveDate,
    /// 給与・休日は前後の値。ほかは空。
    pub(crate) before: String,
    pub(crate) after: String,
}
/// 補足・自由項目の変更の名前。
pub(crate) const EXTRAS: &str = "補足の項目";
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
    /// 最後に「公開中」から外れた日（今も外れているときだけ）。履歴を読んだ求人だけ。
    pub(crate) ended: Option<NaiveDate>,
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
/// 比べるための形: 全角の英数字を半角にそろえ、文字（漢字・かな・英数字）だけを残す。
/// 空白・記号・絵文字は落とす。「〜」を「~」に置き換えた・化けた絵文字（「??」）を消したなどの
/// 取り込み直しを、変更に数えないため。
pub(crate) fn norm(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .filter(|c| c.is_alphanumeric())
        .collect()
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
/// 「年間休日 120日」の数を伏せる（休日の数の変更を、補足の項目の変更と二重に数えないため）。
fn mask_holidays(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("年間休日") {
        let (head, tail) = rest.split_at(at + "年間休日".len());
        out.push_str(head);
        let skip: usize = tail
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_digit() || matches!(c, ':' | '：' | '約'))
            .map(|(_, c)| c.len_utf8())
            .sum();
        out.push('#');
        rest = &tail[skip..];
    }
    out.push_str(rest);
    out
}
/// 書き直しとみなす差: 比べる形の行で、片方にしか無い行が 2 行以上か、差の文字数が 30 以上。
fn rewritten(a: &str, b: &str) -> bool {
    let lines =
        |t: &str| -> BTreeSet<String> { t.lines().map(norm).filter(|l| !l.is_empty()).collect() };
    let (la, lb) = (lines(a), lines(b));
    let diff: Vec<&String> = la.symmetric_difference(&lb).collect();
    diff.len() >= 2 || diff.iter().map(|l| l.chars().count()).sum::<usize>() >= 30
}
fn yen(n: u64) -> String {
    let mut digits = n.to_string();
    let mut out = String::new();
    while digits.len() > 3 {
        let tail = digits.split_off(digits.len() - 3);
        out = format!(",{tail}{out}");
    }
    format!("{digits}{out}円")
}
fn amount(text: Option<&String>) -> Option<u64> {
    let digits: String = text?
        .chars()
        .filter(|c| *c != ',')
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok().filter(|n| *n > 0)
}
/// HRハッカーの給与の見出し（「月給 240,000円〜304,000円」）。
fn hrh_pay(f: &HashMap<&str, String>) -> String {
    let kind = f.get("給与形態").map(|s| s.trim()).unwrap_or("");
    match (
        amount(f.get("基本給与 最小")),
        amount(f.get("基本給与 最大")),
    ) {
        (Some(a), Some(b)) if b > a => format!("{kind} {}〜{}", yen(a), yen(b)),
        (Some(a), _) => format!("{kind} {}", yen(a)),
        _ => kind.to_owned(),
    }
}

/// HRハッカーで比べる項目（名前 → 本文の見出し）。応募方法・応募後のプロセス・通勤・受動喫煙・
/// 採用予定人数・画像は、求人の中身の打ち手ではないので数えない。
const HRH_GROUPS: &[(&str, &[&str])] = &[
    ("求人名", &["案件名"]),
    ("職種名", &["Indeed表示職種名"]),
    ("キャッチコピー", &["キャッチコピー"]),
    ("応募資格", &["応募資格"]),
    ("雇用形態", &["雇用形態"]),
    ("メリット", &["メリット"]),
    (
        "給与",
        &[
            "給与形態",
            "基本給与 最小",
            "基本給与 最大",
            "固定残業代",
            "想定残業時間",
            "条件付き給与1 条件",
            "条件付き給与1 深夜帯",
            "条件付き給与1 最小給与",
            "条件付き給与1 最大給与",
            "条件付き給与2 条件",
            "条件付き給与2 深夜帯",
            "条件付き給与2 最小給与",
            "条件付き給与2 最大給与",
            "条件付き給与3 条件",
            "条件付き給与3 深夜帯",
            "条件付き給与3 最小給与",
            "条件付き給与3 最大給与",
            "給与補足",
        ],
    ),
    ("勤務時間", &["勤務時間", "勤務時間帯"]),
    (
        "試用・研修の条件",
        &[
            "試用・研修の有無",
            "試用・研修時の雇用条件",
            "試用・研修期の雇用形態",
            "試用・研修期の給与のタイプ",
            "試用・研修期の基本給与 最小",
            "試用・研修期の基本給与 最大",
            "試用・研修期の固定残業代",
            "試用・研修期の想定残業時間",
            "試用・研修の詳細情報",
        ],
    ),
];
/// 法令に合わせて一斉に足した・移した項目（「各種変更の範囲」「労働条件の明示」）。
fn legal_item(title: &str) -> bool {
    title.contains("変更の範囲") || title.contains("労働条件の明示")
}
/// 補足・自由項目（タイトルと内容の組）。並び替えは変更に数えないので、組の集まりで比べる。
/// 法令の項目（2026-11 にひな形で一斉に入れ替えた）は数えない。
fn hrh_extras(f: &HashMap<&str, String>) -> Vec<String> {
    let mut out = vec![];
    for prefix in ["仕事情報補足", "自由項目"] {
        for n in 1..=4 {
            let title = f
                .get(format!("{prefix}{n}のタイトル").as_str())
                .map(|s| norm(s))
                .unwrap_or_default();
            let body = f
                .get(format!("{prefix}{n}の内容").as_str())
                .map(|s| norm(s))
                .unwrap_or_default();
            if (title.is_empty() && body.is_empty()) || legal_item(&title) {
                continue;
            }
            out.push(mask_holidays(&format!("{title}|{body}")));
        }
    }
    out.sort();
    out
}

/// HRハッカーの本文の 2 つの版の差（上げ下げに関係なく、変えた項目ごと）。
fn hrh_diff(a: &str, b: &str, day: NaiveDate, out: &mut Vec<Change>) {
    use crate::handlers::job_copy_live::hrh_copy::fields;
    let (fa, fb) = (fields(a), fields(b));
    let mut push = |field, before: String, after: String| {
        out.push(Change {
            field,
            day,
            before,
            after,
        })
    };
    let group = |f: &HashMap<&str, String>, keys: &[&str]| -> String {
        keys.iter()
            .map(|k| format!("{k}={}", f.get(k).map(|v| norm(v)).unwrap_or_default()))
            .collect::<Vec<_>>()
            .join("|")
    };
    for &(name, keys) in HRH_GROUPS {
        if group(&fa, keys) == group(&fb, keys) {
            continue;
        }
        if name == "給与" {
            let (x, y) = (hrh_pay(&fa), hrh_pay(&fb));
            if x != y {
                push(name, x, y);
                continue;
            }
        }
        push(name, String::new(), String::new());
    }
    if let (Some(x), Some(y)) = (fa.get("仕事内容"), fb.get("仕事内容")) {
        if !x.trim().is_empty() && !y.trim().is_empty() && rewritten(x, y) {
            push("仕事内容", String::new(), String::new());
        }
    }
    if let (Some(x), Some(y)) = (holidays_of(a), holidays_of(b)) {
        if x != y {
            push("年間休日", format!("{x}日"), format!("{y}日"));
        }
    }
    if hrh_extras(&fa) != hrh_extras(&fb) {
        push(EXTRAS, String::new(), String::new());
    }
}
/// AirWork の本文の見出し（行頭の「見出し：」）と、比べる項目の名前。勤務地・アクセスは数えない。
const AW_HEADINGS: &[(&str, Option<&str>)] = &[
    ("キャッチコピー", Some("キャッチコピー")),
    ("給与", Some("給与")),
    ("給与の詳細", Some("給与")),
    ("仕事内容", Some("仕事内容")),
    ("職種", Some("職種名")),
    ("求める人材", Some("応募資格")),
    ("勤務時間", Some("勤務時間")),
    ("休日休暇", Some("休日")),
    ("社会保険・福利厚生", Some("福利厚生")),
    ("試用・研修期間", Some("試用・研修の条件")),
    ("勤務地", None),
    ("アクセス", None),
];
/// AirWork の本文を見出しごとに分ける。同じ見出しは最初の 1 回だけを区切りにする
/// （試用期間の中の「給与：本採用時と同じ」などは、その項目の中身として扱う）。
fn aw_sections(body: &str) -> BTreeMap<&'static str, String> {
    let mut out: BTreeMap<&'static str, String> = BTreeMap::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut current: Option<&'static str> = None;
    for line in body.lines() {
        let t = line.trim();
        let head = AW_HEADINGS.iter().find(|(h, _)| {
            !seen.contains(h)
                && t.strip_prefix(h)
                    .is_some_and(|r| r.starts_with('：') || r.starts_with(':'))
        });
        if let Some((h, name)) = head {
            seen.insert(h);
            current = *name;
            if let Some(name) = name {
                let value = t[h.len()..].trim_start_matches(['：', ':']);
                let e = out.entry(name).or_default();
                e.push_str(value);
                e.push('\n');
            }
            continue;
        }
        if let Some(name) = current {
            let e = out.entry(name).or_default();
            e.push_str(line);
            e.push('\n');
        }
    }
    out
}
fn aw_pay_line(body: &str) -> Option<String> {
    body.lines()
        .find_map(|l| l.trim().strip_prefix("給与："))
        .map(|v| v.trim().to_owned())
}
fn aw_diff(a: &str, b: &str, day: NaiveDate, out: &mut Vec<Change>) {
    let (sa, sb) = (aw_sections(a), aw_sections(b));
    let names: BTreeSet<&'static str> = sa.keys().chain(sb.keys()).copied().collect();
    // 並びは HRハッカーとそろえる。
    let order = [
        "職種名",
        "キャッチコピー",
        "応募資格",
        "給与",
        "勤務時間",
        "試用・研修の条件",
        "仕事内容",
        "休日",
        "福利厚生",
    ];
    for name in order.iter().filter(|n| names.contains(*n)) {
        let (x, y) = (
            sa.get(name).map(String::as_str).unwrap_or(""),
            sb.get(name).map(String::as_str).unwrap_or(""),
        );
        let changed = if *name == "仕事内容" {
            !x.trim().is_empty() && !y.trim().is_empty() && rewritten(x, y)
        } else {
            norm(&mask_holidays(x)) != norm(&mask_holidays(y))
        };
        if !changed {
            continue;
        }
        let (before, after) = match *name {
            "給与" => match (aw_pay_line(a), aw_pay_line(b)) {
                (Some(p), Some(q)) if norm(&p) != norm(&q) => (p, q),
                _ => (String::new(), String::new()),
            },
            _ => (String::new(), String::new()),
        };
        out.push(Change {
            field: name,
            day,
            before,
            after,
        });
    }
    if let (Some(x), Some(y)) = (holidays_of(a), holidays_of(b)) {
        if x != y {
            out.push(Change {
                field: "年間休日",
                day,
                before: format!("{x}日"),
                after: format!("{y}日"),
            });
        }
    }
}
fn jst_day(at: DateTime<Utc>) -> NaiveDate {
    owner_todo::today(at)
}
/// 本文の履歴（新旧どちらの順でもよい）から変更を作る。最初の版と、空からの取り込みは変更に数えない。
/// 状態の履歴（`status`）で、書き換えた時に「公開中」でなかった求人（終えた後のコピー・出す前の下書き）の
/// 書き換えは数えない。出した時は「公開した」として別に数える。その時の状態が分からなければ数える。
pub(crate) fn changes(
    history: &[(DateTime<Utc>, String)],
    hrh: bool,
    status: &[(DateTime<Utc>, String)],
) -> Vec<Change> {
    let mut versions: Vec<&(DateTime<Utc>, String)> = history.iter().collect();
    versions.sort_by_key(|v| v.0);
    let mut states: Vec<&(DateTime<Utc>, String)> = status.iter().collect();
    states.sort_by_key(|v| v.0);
    let live_at = |at: DateTime<Utc>| -> bool {
        states
            .iter()
            .rev()
            .find(|(t, _)| *t <= at)
            .is_none_or(|(_, v)| v.trim() == PUBLISHED)
    };
    let mut out = vec![];
    for w in versions.windows(2) {
        let (a, b) = (&w[0].1, &w[1].1);
        if a.trim().is_empty() || b.trim().is_empty() || a == b || !live_at(w[1].0) {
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
/// 今も「公開中」でなければ、最後に「公開中」から外れた日。
pub(crate) fn ended_day(history: &[(DateTime<Utc>, String)]) -> Option<NaiveDate> {
    let mut versions: Vec<&(DateTime<Utc>, String)> = history.iter().collect();
    versions.sort_by_key(|v| v.0);
    let mut out = None;
    let mut before: Option<&str> = None;
    for (at, value) in versions {
        let now = value.trim();
        if before == Some(PUBLISHED) && now != PUBLISHED {
            out = Some(jst_day(*at));
        }
        if now == PUBLISHED {
            out = None;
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
                let status = history_of(row, STATUS);
                facts.changes = changes(&h, hrh, &status);
                facts.published = published_days(&status);
                facts.ended = ended_day(&status);
            }
            Some((id, facts))
        })
        .collect())
}

/// 案件ごとの最後の連絡（HubSpot の MTG・こちらから送ったメール・電話）の日。中身は読まない。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Touch {
    pub(crate) meeting: Option<NaiveDate>,
    pub(crate) email: Option<NaiveDate>,
    pub(crate) call: Option<NaiveDate>,
}
/// 1 案件あたり読むメール・MTG・電話の数の上限（番号の新しい方から）。
const TOUCH_CAP: usize = 300;
pub(crate) async fn touches(
    service: &JobReadService,
    deals: &[String],
    since: NaiveDate,
) -> Result<HashMap<String, Touch>, ToolError> {
    // これから先の予定（入れてある MTG など）は「最後の連絡」に数えない。
    let today = jst_day(Utc::now());
    let mut out: HashMap<String, Touch> = HashMap::new();
    for (kind, props) in [
        ("meetings", vec!["hs_timestamp"]),
        ("calls", vec!["hs_timestamp"]),
        (
            "emails",
            vec!["hs_timestamp", "hs_email_direction", "hs_email_subject"],
        ),
    ] {
        // 送ったメールは、年末年始などの案内と、応募が来たことのお知らせ（決まった形の報告）を数えない。
        // 打ち合わせの御礼・ご案内のような定型の件名でも、1 社ずつに送ったものは連絡として数える。
        // 件名は見分けるためだけに読み、画面には出さない。
        let mut found: Vec<(String, NaiveDate, String)> = vec![];
        let links = service.association_map("0-3", deals, kind).await?;
        // 1 つのメール・電話が、いくつもの案件に付いていることがある。どの案件にも数える。
        let mut owner: HashMap<String, Vec<String>> = HashMap::new();
        for (deal, ids) in &links {
            // 番号は新しいものほど大きい。文字の順に並べると桁の違う番号（「4…」と「9…」）が
            // 入れ替わるので、数として比べて新しい方から読む。
            let mut ids: Vec<&String> = ids.iter().collect();
            ids.sort_by_key(|id| std::cmp::Reverse(id.parse::<u64>().unwrap_or(0)));
            for id in ids.into_iter().take(TOUCH_CAP) {
                owner.entry(id.clone()).or_default().push(deal.clone());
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
                    .filter(|d| *d >= since && *d <= today)
                else {
                    continue;
                };
                for deal in owner.get(id).into_iter().flatten() {
                    found.push((deal.clone(), day, subject.clone()));
                }
            }
        }
        for (deal, day, subject) in &found {
            if kind == "emails" && (is_notice(subject) || is_applicant_report(subject)) {
                continue;
            }
            let t = out.entry(deal.clone()).or_default();
            let slot = match kind {
                "meetings" => &mut t.meeting,
                "calls" => &mut t.call,
                _ => &mut t.email,
            };
            *slot = (*slot).max(Some(*day));
        }
    }
    Ok(out)
}
/// 応募が来たことのお知らせ（「応募者発生のご連絡」など）。返信（Re:）は顧客とのやり取りなので数える。
pub(crate) fn is_applicant_report(subject: &str) -> bool {
    let reply = ["Re:", "RE:", "re:", "Fw:", "FW:", "Fwd:"]
        .iter()
        .any(|p| subject.trim_start().starts_with(p));
    !reply
        && ["応募者発生", "応募発生", "応募者のご連絡", "応募のご連絡"]
            .iter()
            .any(|w| subject.contains(w))
}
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
