//! C6: 初回MTGで決めた 2 つの目標を読む段 (非公開リポジトリの `first_mtg_goals.py`)。**夜の更新にはつないでいない**。
//!
//! - 対象: 直近 7 日 (今日を含む、日本時間) の件名に「初回MTG」がある録画。同じ件名で 3 日以内に分かれた録画は 1 つにまとめる。
//! - 会話: Zoom の文字起こし → 無ければ Zoom の AI Companion の要約。
//!   Python と違い、画面共有の動画の資料 (ffmpeg で画面を切り出して読む) と録音の音声認識 (ffmpeg で分ける) は使わない
//!   (2026-12-25 調整役の決定「案 A」)。その旨を結果の注記に書く。
//! - 会話から読めなかった会議も、黙って空にせず「会話からは読めなかった」を結果に残す。
//! - 取引: 件名の会社名で納品管理の取引を探し、会議の日を契約期間に含む取引が 1 件のときだけ。
//! - 保存: HubSpot の取引の 3 項目に「案」として入れる値まで作る。**書く口は止めてある** (`write_gate`)。
//!   設定 `CONSULTING_FIRST_MTG_GOALS_WRITE=1` を入れても、C6 では書く前に止まる。
//!
//! 指示の文 (`first_goals_prompt.txt`) は Python が作った文のまま。

use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;
use serde_json::{json, Map, Value};

use super::ledger;
use super::link::{dl_key_of, key_core, s, DL_CORP, DL_NOISE};
use super::minutes::{py_str, truthy};
use crate::consulting_sync::ai::MiniMax;
use crate::consulting_sync::mail::names::company_from_topic;
use crate::consulting_sync::mail::text::nfkc;
use crate::hubspot::HubSpotClient;

const FIRST_MTG: &str = "初回MTG";
const MERGE_DAYS: i64 = 3;
const DEFAULT_BY_WHEN: &str = "契約期間中";
pub const NO_TRANSCRIPT: &str = "文字起こしを取得できませんでした";
/// 会話から目標を読めなかったときに残す注記 (2026-12-25 調整役の指示)
pub const NOT_READ: &str = "会話からは読めなかった";
/// 画面の資料・録音の音声認識を使わないことの注記
pub const NO_SLIDE: &str = "画面共有の資料と録音の音声認識は、このアプリでは読んでいません";
const EXTRACT_PROMPT: &str = include_str!("first_goals_prompt.txt");
const KIND_RETRY_NOTE: &str = "\n\n【やり直し】前回の出力は目標が全部「区分不明」だった。kind は ideal / minimum / unclassified のどれかを英語のままそのまま書く。マインド目標 (目指す難易度が高い目標) は ideal、コミット目標 (絶対に達成する目標) は minimum。どちらか本当に決められないものだけ unclassified。";
const NUMBER_ORDER_NOTE: &str = "数の大小が逆の可能性があります。確かめてください";
const KINDS: [&str; 3] = ["ideal", "minimum", "unclassified"];
const TIMEOUT: Duration = Duration::from_secs(600);
const MAX_TOKENS: u32 = 32000;

pub const PROP_IDEAL: &str = "shokai_mtg_mokuhyou_risou";
pub const PROP_MINIMUM: &str = "shokai_mtg_mokuhyou_zenshin";
pub const PROP_DATA: &str = "shokai_mtg_mokuhyou_data";
const DELIVERY_PIPELINES: [&str; 2] = ["21596025", "743961896"];
const DEAL_PROPS: [&str; 8] = [
    "dealname",
    "pipeline",
    "createdate",
    "contract_start_date",
    "contract_expiration_date",
    PROP_IDEAL,
    PROP_MINIMUM,
    PROP_DATA,
];

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

fn label(kind: &str) -> &'static str {
    match kind {
        "ideal" => "マインド目標",
        "minimum" => "コミット目標",
        _ => "区分不明",
    }
}

/// Python の `str.isspace`
fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn strip(t: &str) -> &str {
    t.trim_matches(py_space)
}

static WS: LazyLock<Regex> = LazyLock::new(|| rx(r"\s+"));

/// 件名を比べる形 (Python の `norm_topic`)
pub fn norm_topic(t: &str) -> String {
    WS.replace_all(&nfkc(t), "").into_owned()
}

// ------------------------------------------------------------------ 対象を選ぶ

fn start_of(r: &Value) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(&s(r, "start_jst"), "%Y-%m-%d %H:%M").ok()
}

/// 期間内の初回MTG を、同じ件名の分けた録画をまとめた組で返す (新しい順、組の中は古い順。Python の `first_meetings`)
pub fn first_meetings<'v>(rows: &'v [Value], frm: &str, to: &str) -> Vec<Vec<&'v Value>> {
    let mut picked: Vec<&Value> = rows
        .iter()
        .filter(|r| {
            let day: String = s(r, "start_jst").chars().take(10).collect();
            truthy(r.get("uuid_key").unwrap_or(&Value::Null))
                && s(r, "topic").contains(FIRST_MTG)
                && s(r, "kind") != "社内MTG"
                && frm <= day.as_str()
                && day.as_str() <= to
        })
        .collect();
    picked.sort_by_key(|r| s(r, "start_jst"));
    let mut groups: Vec<Vec<&Value>> = Vec::new();
    for r in picked {
        let start = start_of(r);
        let hit = groups.iter_mut().find(|g| {
            let last = start_of(g[g.len() - 1]);
            matches!((start, last), (Some(a), Some(b)) if norm_topic(&s(g[0], "topic")) == norm_topic(&s(r, "topic"))
                && a - b <= chrono::Duration::days(MERGE_DAYS))
        });
        match hit {
            Some(g) => g.push(r),
            None => groups.push(vec![r]),
        }
    }
    groups.sort_by(|a, b| s(b[b.len() - 1], "start_jst").cmp(&s(a[a.len() - 1], "start_jst")));
    groups
}

// ------------------------------------------------------------------ 読んだ目標を整える

static HANGUL: LazyLock<Regex> = LazyLock::new(|| rx(r"[ᄀ-ᇿ㄰-㆏가-힯]+"));

/// 日本語以外の文字 (ハングル) を落とす (Python の `clean`)
fn clean(v: Option<&Value>) -> String {
    let t = match v {
        Some(x) if truthy(x) => py_str(x),
        _ => String::new(),
    };
    strip(&HANGUL.replace_all(&t, "")).to_string()
}

/// 区分を ideal / minimum / unclassified にそろえる (Python の `kind_of`)
pub fn kind_of(v: Option<&Value>) -> &'static str {
    let t = match v {
        Some(x) if truthy(x) => py_str(x),
        _ => String::new(),
    };
    let t = strip(&nfkc(&t)).to_lowercase();
    if let Some(k) = KINDS.iter().find(|k| **k == t) {
        return k;
    }
    if ["unclassified", "区分不明", "不明"]
        .iter()
        .any(|w| t.contains(w))
    {
        return "unclassified";
    }
    let words: [(&str, &[&str]); 2] = [
        ("ideal", &["ideal", "マインド", "理想", "ストレッチ"]),
        (
            "minimum",
            &["minimum", "コミット", "前進", "最低", "ミニマム", "マスト"],
        ),
    ];
    let hits: Vec<&str> = words
        .iter()
        .filter(|(_, ws)| ws.iter().any(|w| t.contains(w)))
        .map(|(k, _)| *k)
        .collect();
    if hits.len() == 1 {
        if hits[0] == "ideal" {
            "ideal"
        } else {
            "minimum"
        }
    } else {
        "unclassified"
    }
}

static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"^(毎月|月あたり|月間|月|毎年|年間|年あたり|年|毎週|週間|週あたり|週)?([0-9]+(?:\.[0-9]+)?)(?:[〜~～-]([0-9]+(?:\.[0-9]+)?))?(件|名|人)(?:以上|以下)?(?:/(月|年|週)|(月あたり|年あたり|週あたり))?$",
    )
});

/// 単純な数・範囲と期間を読む (Python の `_goal_number`)
fn goal_number(target: &str) -> Option<(f64, f64, String)> {
    let t = WS.replace_all(&nfkc(target), "").into_owned();
    let m = NUMBER.captures(&t)?;
    let g = |i: usize| m.get(i).map(|x| x.as_str()).unwrap_or("");
    let suffix = if !g(5).is_empty() {
        g(5).to_string()
    } else {
        g(6).strip_suffix("あたり").unwrap_or(g(6)).to_string()
    };
    let p = g(1);
    let p = p.strip_prefix('毎').unwrap_or(p);
    let p = p.strip_suffix("あたり").unwrap_or(p);
    let period = p.strip_suffix('間').unwrap_or(p).to_string();
    if !period.is_empty() && !suffix.is_empty() && period != suffix {
        return None;
    }
    let low: f64 = g(2).parse().ok()?;
    let high: f64 = if g(3).is_empty() {
        low
    } else {
        g(3).parse().ok()?
    };
    if low > high {
        return None;
    }
    Some((low, high, if period.is_empty() { suffix } else { period }))
}

/// 対象と指標 (Python の `_goal_scope`)
fn goal_scope(g: &Map<String, Value>) -> Option<(String, String)> {
    let what = WS
        .replace_all(&s(&Value::Object(g.clone()), "what"), "")
        .into_owned();
    let metrics: Vec<&str> = ["応募", "面接", "採用"]
        .into_iter()
        .filter(|m| what.contains(m))
        .collect();
    let given = s(&Value::Object(g.clone()), "metric");
    let metric = if !given.is_empty() {
        given
    } else if metrics.len() == 1 {
        metrics[0].to_string()
    } else {
        String::new()
    };
    if !["応募", "面接", "採用"].contains(&metric.as_str()) {
        return None;
    }
    let subject = s(&Value::Object(g.clone()), "subject");
    if !subject.is_empty() {
        return Some((norm_topic(&subject), metric));
    }
    let re = Regex::new(&format!(
        "^(.*?){}(?:数|人数)?(?:を)?(?:集める|確保する|行う|実施する|する)?$",
        regex::escape(&metric)
    ))
    .ok()?;
    let c = re.captures(&what)?;
    let head = c.get(1).map(|x| x.as_str()).unwrap_or("");
    Some((head.trim_end_matches(['の', 'を']).to_string(), metric))
}

/// コミット目標 > マインド目標、面接 > 応募を注記する (入れ替えない。Python の `check_goal_numbers`)
fn check_goal_numbers(goals: &mut [Map<String, Value>]) -> Vec<String> {
    let n = goals.len();
    let mut flag = vec![false; n];
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (&goals[i], &goals[j]);
            let (sa, sb) = (goal_scope(a), goal_scope(b));
            let (na, nb) = (
                goal_number(&s(&Value::Object(a.clone()), "target")),
                goal_number(&s(&Value::Object(b.clone()), "target")),
            );
            let (Some(sa), Some(sb), Some(na), Some(nb)) = (sa, sb, na, nb) else {
                continue;
            };
            let (ka, kb) = (
                s(&Value::Object(a.clone()), "kind"),
                s(&Value::Object(b.clone()), "kind"),
            );
            if sa.0 != sb.0
                || s(&Value::Object(a.clone()), "by_when")
                    != s(&Value::Object(b.clone()), "by_when")
                || na.2 != nb.2
            {
                continue;
            }
            let pair = |x: &str, y: &str| {
                let mut v = [x, y];
                v.sort();
                v == ["ideal", "minimum"]
            };
            let mut hl: Option<((f64, f64), (f64, f64))> = None;
            if sa.1 == sb.1 && pair(&ka, &kb) {
                hl = Some(if ka == "minimum" {
                    ((na.0, na.1), (nb.0, nb.1))
                } else {
                    ((nb.0, nb.1), (na.0, na.1))
                });
            } else if ka == kb && (ka == "ideal" || ka == "minimum") && {
                let mut v = [sa.1.as_str(), sb.1.as_str()];
                v.sort();
                v == ["応募", "面接"]
            } {
                hl = Some(if sa.1 == "面接" {
                    ((na.0, na.1), (nb.0, nb.1))
                } else {
                    ((nb.0, nb.1), (na.0, na.1))
                });
            }
            if let Some((h, l)) = hl {
                if h.0 > l.0 || h.1 > l.1 {
                    flag[i] = true;
                    flag[j] = true;
                    for k in [i, j] {
                        let notes = goals[k].entry("notes").or_insert_with(|| json!([]));
                        if let Some(a) = notes.as_array_mut() {
                            if !a.iter().any(|x| x.as_str() == Some(NUMBER_ORDER_NOTE)) {
                                a.push(json!(NUMBER_ORDER_NOTE));
                            }
                        }
                    }
                }
            }
        }
    }
    let any = goals.iter().any(|g| {
        g.get("notes")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(NUMBER_ORDER_NOTE)))
    });
    if any {
        vec![NUMBER_ORDER_NOTE.to_string()]
    } else {
        Vec::new()
    }
}

/// 形を揃える。いつまでが空なら契約期間中、何をするかが空の目標は捨てる (Python の `normalize`)
pub fn normalize(out: &Map<String, Value>) -> Map<String, Value> {
    let period = clean(out.get("contract_period"));
    let mut goals: Vec<Map<String, Value>> = Vec::new();
    let items = match out.get("goals") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    for g in &items {
        let Some(g) = g.as_object() else { continue };
        let what = clean(g.get("what"));
        if what.is_empty() {
            continue;
        }
        let kind = kind_of(g.get("kind"));
        let by_when = match clean(g.get("by_when")) {
            b if !b.is_empty() => b,
            _ if !period.is_empty() => format!("{DEFAULT_BY_WHEN}（{period}）"),
            _ => DEFAULT_BY_WHEN.to_string(),
        };
        let pick = |k: &str, ok: &[&str], dflt: &str| -> Value {
            match g.get(k).and_then(Value::as_str) {
                Some(v) if ok.contains(&v) => json!(v),
                _ => json!(dflt),
            }
        };
        let evidence: Vec<Value> = match g.get("evidence") {
            Some(Value::Array(a)) => a
                .iter()
                .filter(|v| v.is_boolean() || v.as_i64().is_some())
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let mut m = Map::new();
        m.insert("kind".into(), json!(kind));
        m.insert("label".into(), json!(label(kind)));
        m.insert("what".into(), json!(what));
        m.insert("target".into(), json!(clean(g.get("target"))));
        m.insert("by_when".into(), json!(by_when));
        m.insert("subject".into(), json!(clean(g.get("subject"))));
        m.insert("metric".into(), json!(clean(g.get("metric"))));
        m.insert(
            "source".into(),
            pick("source", &["slide", "talk", "both"], "talk"),
        );
        m.insert("evidence".into(), Value::Array(evidence));
        m.insert("evidence_text".into(), json!(clean(g.get("evidence_text"))));
        m.insert(
            "customer_agreed".into(),
            g.get("customer_agreed")
                .filter(|v| v.is_boolean())
                .cloned()
                .unwrap_or(Value::Null),
        );
        m.insert(
            "confidence".into(),
            pick("confidence", &["high", "mid", "low"], "low"),
        );
        goals.push(m);
    }
    let notes = check_goal_numbers(&mut goals);
    let mut r = Map::new();
    r.insert("contract_period".into(), json!(period));
    r.insert(
        "goals".into(),
        Value::Array(goals.into_iter().map(Value::Object).collect()),
    );
    r.insert("model_notes".into(), json!(clean(out.get("notes"))));
    r.insert("notes".into(), json!(notes));
    r
}

fn goals_of(r: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    r.get("goals")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .collect()
}

fn all_unclassified(r: &Map<String, Value>) -> bool {
    let g = goals_of(r);
    g.len() >= 2
        && g.iter()
            .all(|x| x.get("kind").and_then(Value::as_str) == Some("unclassified"))
}

/// 取れた具合 (Python の `status`)
pub fn status(r: &Map<String, Value>) -> &'static str {
    let g = goals_of(r);
    let has = |k: &str| {
        g.iter()
            .any(|x| x.get("kind").and_then(Value::as_str) == Some(k))
    };
    if has("ideal") && has("minimum") {
        "両方取れた"
    } else if !g.is_empty() {
        "一部だけ取れた"
    } else {
        "取れなかった"
    }
}

/// 空でない行に番号を付ける (行はそのまま。Python の `first_mtg_goals.numbered`)
fn numbered(text: &str) -> String {
    text.lines()
        .filter(|l| !strip(l).is_empty())
        .enumerate()
        .map(|(i, l)| format!("[{}] {l}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 目標を読む指示の文 (Python の `extract` の parts。資料は使わない)
pub fn extract_prompt(talk: &str, talk_kind: &str, meeting_date: &str) -> String {
    let mut p = EXTRACT_PROMPT.replace(
        "{meeting_date}",
        if meeting_date.is_empty() {
            "不明"
        } else {
            meeting_date
        },
    );
    if !talk.is_empty() {
        let label = match talk_kind {
            "transcript" => "Zoom の文字起こし",
            "asr" => "録音の音声認識 (話者の付け方は粗い)",
            _ => "Zoom AI Companion の要約 (発言番号なし)",
        };
        let body = if talk_kind == "summary" {
            talk.to_string()
        } else {
            numbered(talk)
        };
        p.push_str(&format!("\n## 会話 ({label})\n{body}\n"));
    }
    p
}

/// 目標を読む (Python の `extract`)。MiniMax が答えなければ None
async fn extract(
    mm: &MiniMax,
    talk: &str,
    talk_kind: &str,
    date: &str,
) -> Option<Map<String, Value>> {
    let prompt = extract_prompt(talk, talk_kind, date);
    let out = mm.call_text_json(&prompt, TIMEOUT, MAX_TOKENS).await?;
    let first = normalize(&out);
    if all_unclassified(&first) {
        if let Some(again) = mm
            .call_text_json(&format!("{prompt}{KIND_RETRY_NOTE}"), TIMEOUT, MAX_TOKENS)
            .await
        {
            let mut second = normalize(&again);
            if goals_of(&second)
                .iter()
                .any(|g| g.get("kind").and_then(Value::as_str) != Some("unclassified"))
            {
                if let Some(a) = second.get_mut("notes").and_then(Value::as_array_mut) {
                    a.push(json!("区分が全部「区分不明」だったので読み直しました"));
                }
                return Some(second);
            }
        }
    }
    Some(first)
}

// ------------------------------------------------------------------ 会話を読む (Zoom)

fn pick_file<'a>(files: &'a [Value], types: &[&str]) -> Option<&'a Value> {
    types.iter().find_map(|t| {
        files
            .iter()
            .find(|f| s(f, "recording_type") == *t || s(f, "file_type") == *t)
    })
}

/// 会話の文と種類 (transcript|summary|none)、注記 (Python の `read_talk`。録音の音声認識は使わない)
async fn read_talk(z: &ledger::Z<'_>, group: &[&Value]) -> (String, &'static str, Vec<String>) {
    let mut notes = Vec::new();
    let mut texts = Vec::new();
    for r in group {
        let uuid = s(r, "uuid");
        let Ok((200, v)) = z
            .get(&format!(
                "/meetings/{}/recordings",
                ledger::encode_uuid(&uuid)
            ))
            .await
        else {
            continue;
        };
        let files = v
            .get("recording_files")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let Some(f) = pick_file(&files, &["TRANSCRIPT", "audio_transcript"]) else {
            continue;
        };
        z.requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok((_, Some(t))) = z.zoom.download_text(&s(f, "download_url")).await {
            let text = crate::deal_note::zoom::vtt_to_text(&t);
            if !strip(&text).is_empty() {
                texts.push(text);
            }
        }
    }
    if !texts.is_empty() {
        return (texts.join("\n"), "transcript", notes);
    }
    notes.push(NO_TRANSCRIPT.to_string());
    let mut sums = Vec::new();
    for r in group {
        let uuid = s(r, "uuid");
        if let Ok((200, v)) = z
            .get(&format!(
                "/meetings/{}/meeting_summary",
                ledger::encode_uuid(&uuid)
            ))
            .await
        {
            if truthy(v.get("summary_content").unwrap_or(&Value::Null)) {
                sums.push(v);
            }
        }
    }
    if sums.is_empty() {
        return (String::new(), "none", notes);
    }
    for v in &sums {
        if let Some(c) = summary_coverage(v) {
            if c < 0.8 {
                notes.push(format!(
                    "AI Companion の要約は会議の {:.0}% の時間しか覆っていません",
                    c * 100.0
                ));
            }
        }
    }
    notes.push("Zoom の AI Companion の要約を使いました".to_string());
    let talk = sums
        .iter()
        .map(|v| py_str(v.get("summary_content").unwrap_or(&Value::Null)))
        .collect::<Vec<_>>()
        .join("\n\n");
    (talk, "summary", notes)
}

/// AI Companion の要約が会議のどれだけの時間を覆っているか (0〜1)
fn summary_coverage(v: &Value) -> Option<f64> {
    let t = |k: &str| chrono::DateTime::parse_from_rfc3339(&s(v, k).replace('Z', "+00:00")).ok();
    let (a, b, c, d) = (
        t("summary_start_time")?,
        t("summary_end_time")?,
        t("meeting_start_time")?,
        t("meeting_end_time")?,
    );
    let whole = (d - c).num_milliseconds() as f64;
    (whole != 0.0).then(|| (b - a).num_milliseconds() as f64 / whole)
}

/// 1 回分を読む (Python の `process`。画面の資料は使わない)。会話から読めなければ「会話からは読めなかった」を残す
pub async fn process(z: &ledger::Z<'_>, mm: &MiniMax, group: &[&Value]) -> Map<String, Value> {
    let head = group[0];
    let (talk, kind, mut notes) = read_talk(z, group).await;
    notes.push(NO_SLIDE.to_string());
    let date: String = s(head, "start_jst").chars().take(10).collect();
    let result = if talk.is_empty() {
        notes.push(NOT_READ.to_string());
        normalize(&Map::new())
    } else {
        match extract(mm, &talk, kind, &date).await {
            Some(r) => r,
            None => {
                notes.push(format!("{NOT_READ}（MiniMax が目標を返しませんでした）"));
                normalize(&Map::new())
            }
        }
    };
    if !talk.is_empty()
        && goals_of(&result).is_empty()
        && !notes.iter().any(|n| n.starts_with(NOT_READ))
    {
        notes.push(NOT_READ.to_string());
    }
    let sources: Vec<&str> = if kind == "none" { vec![] } else { vec![kind] };
    let mut all_notes: Vec<Value> = notes.into_iter().map(Value::String).collect();
    all_notes.extend(
        result
            .get("notes")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    );
    let st = status(&result);
    let mut out = Map::new();
    out.insert(
        "uuids".into(),
        json!(group.iter().map(|r| s(r, "uuid")).collect::<Vec<_>>()),
    );
    for k in ["topic", "start_jst", "host_email", "host_name"] {
        out.insert(k.into(), head.get(k).cloned().unwrap_or(Value::Null));
    }
    out.insert("sources".into(), json!(sources));
    out.insert("slide".into(), Value::Null);
    for (k, v) in result {
        out.insert(k, v);
    }
    out.insert("notes".into(), Value::Array(all_notes));
    out.insert("status".into(), json!(st));
    out.insert(
        "extracted_at".into(),
        json!((chrono::Utc::now() + chrono::Duration::hours(9))
            .format("%Y-%m-%dT%H:%M:%S")
            .to_string()),
    );
    out
}

// ------------------------------------------------------------------ 取引と保存の値

/// 一行の目標 (画面の goalLine と同じ形。Python の `goal_line`)
pub fn goal_line(g: &Value) -> String {
    let target = strip(&s(g, "target")).to_string();
    let by = strip(&s(g, "by_when")).to_string();
    format!(
        "{}{}／{}",
        strip(&s(g, "what")),
        if target.is_empty() {
            String::new()
        } else {
            format!("（{target}）")
        },
        if by.is_empty() {
            DEFAULT_BY_WHEN.to_string()
        } else {
            by
        }
    )
}

pub fn goals_text(goals: &[Value], kind: &str) -> String {
    goals
        .iter()
        .filter(|g| s(g, "kind") == kind)
        .map(goal_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 取引に入れる 3 項目 (Python の `draft_payload`)
pub fn draft_payload(r: &Map<String, Value>) -> Map<String, Value> {
    let keys = [
        "kind", "what", "target", "by_when", "label", "subject", "metric", "notes",
    ];
    let goals: Vec<Value> = goals_of(r)
        .into_iter()
        .map(|g| {
            Value::Object(
                keys.iter()
                    .filter_map(|k| g.get(*k).map(|v| (k.to_string(), v.clone())))
                    .collect(),
            )
        })
        .collect();
    let get = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
    let data = json!({
        "v": 1, "status": "draft", "goals": goals, "notes": get("notes"),
        "meeting": {"start_jst": get("start_jst"), "topic": get("topic"), "sources": get("sources"), "notes": get("notes")},
        "extracted_at": get("extracted_at"),
    });
    let mut m = Map::new();
    m.insert(PROP_IDEAL.into(), json!(goals_text(&goals, "ideal")));
    m.insert(PROP_MINIMUM.into(), json!(goals_text(&goals, "minimum")));
    m.insert(
        PROP_DATA.into(),
        json!(crate::consulting_sync::pyfmt::py_dumps(&data)),
    );
    m
}

fn prop(p: &Value, k: &str) -> String {
    strip(&s(p, k)).to_string()
}

/// 取引の今の値に書いてよいか。空か、まだ人が触っていない案だけ (Python の `may_write`)
pub fn may_write(current: &Value) -> (bool, &'static str) {
    let (i, m, d) = (
        prop(current, PROP_IDEAL),
        prop(current, PROP_MINIMUM),
        prop(current, PROP_DATA),
    );
    if i.is_empty() && m.is_empty() && d.is_empty() {
        return (true, "空でした");
    }
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(&d) else {
        return (
            false,
            "目標がすでに入っています (データが読めないため触りません)",
        );
    };
    if data.get("status").and_then(Value::as_str) != Some("draft") {
        return (false, "担当者が確定した目標があるため書きません");
    }
    let goals = data
        .get("goals")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if goals_text(&goals, "ideal") != i || goals_text(&goals, "minimum") != m {
        return (false, "HubSpot で目標の文が直されているため書きません");
    }
    (true, "まだ確かめられていない案を新しい案に置き換えます")
}

fn draft_meeting_start(p: &Value) -> String {
    serde_json::from_str::<Value>(&s(p, PROP_DATA))
        .ok()
        .and_then(|d| d.pointer("/meeting/start_jst").map(|v| py_str(v)))
        .filter(|v| v != "None")
        .unwrap_or_default()
}

fn has_transcript_draft(p: &Value) -> bool {
    serde_json::from_str::<Value>(&s(p, PROP_DATA))
        .ok()
        .is_some_and(|d| {
            s(&d, "status") == "draft"
                && d.get("goals").is_some_and(truthy)
                && d.pointer("/meeting/sources")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("transcript")))
        })
}

/// 夜の段で読み直さない理由。読み直すなら空 (Python の `nightly_skip_reason`)
pub fn nightly_skip_reason(p: &Value, group_start: &str, has_transcript_now: bool) -> &'static str {
    if [PROP_IDEAL, PROP_MINIMUM, PROP_DATA]
        .iter()
        .all(|k| prop(p, k).is_empty())
    {
        return "";
    }
    if !may_write(p).0 {
        return "確定・手直し済み";
    }
    let drafted = draft_meeting_start(p);
    if !drafted.is_empty() && drafted.as_str() > group_start {
        return "より新しい会議の案がある";
    }
    if !drafted.is_empty() && drafted.as_str() < group_start {
        return "";
    }
    if has_transcript_draft(p) {
        return "文字起こし由来の案がある";
    }
    if !has_transcript_now {
        return "文字起こしがまだ無い";
    }
    ""
}

/// HubSpot の日付を YYYY-MM-DD に (Python の `_date`)
fn hs_date(v: &str) -> String {
    if v.len() >= 10 && v.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(ms) = v.parse::<i64>() {
            if let Some(t) = chrono::DateTime::from_timestamp_millis(ms) {
                return t.format("%Y-%m-%d").to_string();
            }
        }
    }
    v.chars().take(10).collect()
}

/// 会社名と取引名が同じ会社か (Python の `same_company`)
pub fn same_company(company: &str, dealname: &str) -> bool {
    let (k, dk) = (dl_key_of(company), dl_key_of(dealname));
    let kc = key_core(&k);
    let (lk, ld) = (k.chars().count(), dk.chars().count());
    !k.is_empty()
        && (dk == k
            || (ld >= 4
                && lk >= 4
                && (dk.contains(&k) || k.contains(&dk))
                && lk.min(ld) as f64 / lk.max(ld) as f64 >= 0.5)
            || (kc.chars().count() >= 3 && key_core(&dk) == kc))
}

static PARENS: LazyLock<Regex> = LazyLock::new(|| rx(r"[(（][^)）]*[)）]"));
static SPLIT: LazyLock<Regex> = LazyLock::new(|| rx(r"[・/／:：|｜、,．.\-–—＿_\s　]+"));

/// 検索に投げる語 (Python の `deal_link.search_terms`)
pub fn search_terms(company: &str) -> Vec<String> {
    let t = DL_CORP.replace_all(&nfkc(company), " ").into_owned();
    let t = PARENS.replace_all(&t, " ").into_owned();
    let mut out: Vec<String> = Vec::new();
    let whole = DL_NOISE.replace_all(&t, "").into_owned();
    if whole.chars().count() >= 3 {
        out.push(whole.chars().take(20).collect());
    }
    let toks: Vec<String> = SPLIT
        .split(&t)
        .filter(|x| !x.is_empty())
        .map(|x| DL_NOISE.replace_all(x, "").into_owned())
        .filter(|x| x.chars().count() >= 2)
        .collect();
    if !toks.is_empty() {
        let mut longest = &toks[0];
        for x in &toks {
            if x.chars().count() > longest.chars().count() {
                longest = x;
            }
        }
        for c in [longest, &toks[0]] {
            let c: String = c.chars().take(20).collect();
            if !out.contains(&c) {
                out.push(c);
            }
        }
    }
    out.truncate(3);
    out
}

/// 会議の日を契約期間に含む取引が 1 件ならそれ (契約開始前 60 日以内も含める。Python の `choose_deal`)
pub fn choose_deal(deals: &[Value], mtg_date: &str) -> (Option<Value>, String) {
    let covers = |d: &Value| {
        let p = d.get("properties").cloned().unwrap_or(json!({}));
        let start = hs_date(&s(&p, "contract_start_date"));
        let end = hs_date(&s(&p, "contract_expiration_date"));
        let Ok(st) = NaiveDate::parse_from_str(&start, "%Y-%m-%d") else {
            return false;
        };
        let early = (st - chrono::Duration::days(60))
            .format("%Y-%m-%d")
            .to_string();
        early.as_str() <= mtg_date && (end.is_empty() || mtg_date <= end.as_str())
    };
    let hit: Vec<&Value> = deals.iter().filter(|d| covers(d)).collect();
    if hit.len() == 1 {
        return (Some(hit[0].clone()), "契約期間で 1 件に決まりました".into());
    }
    if deals.is_empty() {
        return (
            None,
            "納品管理に同じ会社の取引が見つかりませんでした".into(),
        );
    }
    if hit.is_empty() {
        return (
            None,
            format!(
                "同じ会社の取引が {} 件ありますが、MTG の日を契約期間に含むものがありません",
                deals.len()
            ),
        );
    }
    (
        None,
        format!(
            "MTG の日を契約期間に含む取引が {} 件あり、1 件に決められません",
            hit.len()
        ),
    )
}

/// 件名の会社名で納品管理の取引を探す (読むだけ。Python の `find_deal`)
pub async fn find_deal(
    client: &HubSpotClient,
    topic: &str,
    mtg_date: &str,
) -> Result<(Option<Value>, String), String> {
    let company = company_from_topic(topic);
    let mut found: Vec<(String, Value)> = Vec::new();
    for term in search_terms(&company) {
        let body = json!({"query": term, "limit": 100, "properties": DEAL_PROPS,
            "filterGroups": [{"filters": [{"propertyName": "pipeline", "operator": "IN", "values": DELIVERY_PIPELINES}]}]});
        let j = client
            .search("deals", body)
            .await
            .map_err(|e| e.to_string())?;
        for d in j
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let name = d
                .pointer("/properties/dealname")
                .map(py_str)
                .unwrap_or_default();
            if same_company(&company, &name) {
                let id = s(d, "id");
                match found.iter_mut().find(|(k, _)| *k == id) {
                    Some(x) => x.1 = d.clone(),
                    None => found.push((id, d.clone())),
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let deals: Vec<Value> = found.into_iter().map(|(_, d)| d).collect();
    Ok(choose_deal(&deals, mtg_date))
}

// ------------------------------------------------------------------ 書く口 (C6 では止めてある)

/// C6 では書かない (2026-12-25 調整役「書く口は初めから止めた設定にして、設定を入れても書く前に止まる」)。
/// 書けるようにするには、この定数を変えたうえで設定を入れる
const WRITES_ALLOWED_IN_THIS_BUILD: bool = false;
pub const WRITE_ENV: &str = "CONSULTING_FIRST_MTG_GOALS_WRITE";

/// 書いてよいか。書かないなら理由
pub fn write_gate() -> Result<(), &'static str> {
    if std::env::var(WRITE_ENV).ok().as_deref() != Some("1") {
        return Err("書く設定が入っていません");
    }
    if !WRITES_ALLOWED_IN_THIS_BUILD {
        return Err("この版では HubSpot に書きません (C6)");
    }
    Ok(())
}

/// 取引を決め、書けるかを確かめる (Python の `apply_to_hubspot`)。`write` は止めの関門を通ったときだけ呼ぶ
pub fn plan_write<W>(
    r: &Map<String, Value>,
    deal: Option<&Value>,
    why: &str,
    write: W,
) -> Map<String, Value>
where
    W: FnOnce(&str, Map<String, Value>) -> Result<(), String>,
{
    let mut out = Map::new();
    out.insert(
        "deal_id".into(),
        deal.map(|d| json!(s(d, "id"))).unwrap_or(Value::Null),
    );
    out.insert(
        "dealname".into(),
        deal.and_then(|d| d.pointer("/properties/dealname").cloned())
            .unwrap_or(Value::Null),
    );
    out.insert("link_note".into(), json!(why));
    let (written, note) = decide(r, deal, write);
    out.insert("written".into(), json!(written));
    out.insert("write_note".into(), json!(note));
    out
}

fn decide<W>(r: &Map<String, Value>, deal: Option<&Value>, write: W) -> (bool, String)
where
    W: FnOnce(&str, Map<String, Value>) -> Result<(), String>,
{
    let Some(deal) = deal else {
        return (false, "取引が決まらないため書きませんでした".into());
    };
    if goals_of(r).is_empty() {
        return (false, "目標が取れなかったため書きませんでした".into());
    }
    let props = deal.get("properties").cloned().unwrap_or(json!({}));
    let (ok, note) = may_write(&props);
    if !ok {
        return (false, note.into());
    }
    if let Err(why) = write_gate() {
        return (false, format!("書ける状態です（{note}）。{why}"));
    }
    let drafted = draft_meeting_start(&props);
    if !drafted.is_empty() && drafted > s(&Value::Object(r.clone()), "start_jst") {
        return (false, "より新しい会議の案があるため書きません".into());
    }
    match write(&s(deal, "id"), draft_payload(r)) {
        Ok(()) => (true, note.into()),
        Err(e) => (false, format!("書けませんでした ({e})")),
    }
}

/// 直近 7 日の初回MTGを読む (読み取りだけ。書く口は `write_gate` で止まる)。夜の更新にはつないでいない
pub async fn run(
    client: &HubSpotClient,
    z: &ledger::Z<'_>,
    mm: &MiniMax,
    ledger_rows: &[Value],
    today: NaiveDate,
) -> Vec<Map<String, Value>> {
    let frm = (today - chrono::Duration::days(6)).to_string();
    let mut results = Vec::new();
    for g in first_meetings(ledger_rows, &frm, &today.to_string()) {
        let head = g[0];
        let date: String = s(head, "start_jst").chars().take(10).collect();
        let (deal, why) = match find_deal(client, &s(head, "topic"), &date).await {
            Ok(x) => x,
            Err(e) => (None, format!("取引を探せませんでした ({e})")),
        };
        if let Some(d) = &deal {
            let has_now = has_transcript_now(z, &g).await;
            let p = d.get("properties").cloned().unwrap_or(json!({}));
            if !nightly_skip_reason(&p, &s(head, "start_jst"), has_now).is_empty() {
                continue;
            }
        } else {
            continue;
        }
        let mut r = process(z, mm, &g).await;
        let plan = plan_write(&r, deal.as_ref(), &why, |_, _| {
            Err("書く口は止めてあります".into())
        });
        for (k, v) in plan {
            r.insert(k, v);
        }
        results.push(r);
    }
    results
}

async fn has_transcript_now(z: &ledger::Z<'_>, group: &[&Value]) -> bool {
    for r in group {
        if let Ok((200, v)) = z
            .get(&format!(
                "/meetings/{}/recordings",
                ledger::encode_uuid(&s(r, "uuid"))
            ))
            .await
        {
            let files = v
                .get("recording_files")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if pick_file(&files, &["TRANSCRIPT", "audio_transcript"]).is_some() {
                return true;
            }
        }
    }
    false
}

/// 件数の内訳 (Python の `rate`)
pub fn rate(results: &[Map<String, Value>]) -> BTreeMap<&'static str, Value> {
    let n = results.len();
    let st = |r: &Map<String, Value>| {
        r.get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let both = results.iter().filter(|r| st(r) == "両方取れた").count();
    let any = results.iter().filter(|r| st(r) != "取れなかった").count();
    let notread = results
        .iter()
        .filter(|r| {
            r.get("notes").and_then(Value::as_array).is_some_and(|a| {
                a.iter()
                    .any(|x| x.as_str().is_some_and(|t| t.starts_with(NOT_READ)))
            })
        })
        .count();
    let mut m = BTreeMap::new();
    m.insert("meetings", json!(n));
    m.insert("both", json!(both));
    m.insert("any", json!(any));
    m.insert("not_read_from_talk", json!(notread));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 設定を入れても書く前に止まる() {
        let r = normalize(
            json!({"goals": [{"kind": "ideal", "what": "応募を集める", "target": "4件"}]})
                .as_object()
                .unwrap(),
        );
        let deal = json!({"id": "1", "properties": {"dealname": "x"}});
        for set in [None, Some("1")] {
            match set {
                Some(v) => std::env::set_var(WRITE_ENV, v),
                None => std::env::remove_var(WRITE_ENV),
            }
            let mut called = false;
            let out = plan_write(&r, Some(&deal), "", |_, _| {
                called = true;
                Ok(())
            });
            assert!(!called, "書く口を呼んだ ({set:?})");
            assert_eq!(out["written"], json!(false));
            assert!(write_gate().is_err());
        }
        std::env::remove_var(WRITE_ENV);
    }

    #[test]
    fn 目標の文と書いてよいかはpythonと同じ形() {
        let r = normalize(
            json!({"contract_period": "2026/01〜2026/12", "goals": [
                {"kind": "マインド目標", "what": "応募を集める", "target": "4件", "metric": "応募"},
                {"kind": "minimum", "what": "応募を集める", "target": "6件", "metric": "応募"},
                {"kind": "x", "what": " "}]})
            .as_object()
            .unwrap(),
        );
        let goals = r["goals"].as_array().unwrap();
        assert_eq!(goals.len(), 2);
        assert_eq!(goals[0]["by_when"], json!("契約期間中（2026/01〜2026/12）"));
        assert_eq!(r["notes"], json!([NUMBER_ORDER_NOTE]));
        assert_eq!(
            goal_line(&goals[0]),
            "応募を集める（4件）／契約期間中（2026/01〜2026/12）"
        );
        let p = draft_payload(&r);
        let props = Value::Object(p);
        assert_eq!(
            may_write(&props),
            (true, "まだ確かめられていない案を新しい案に置き換えます")
        );
        let mut edited = props.clone();
        edited[PROP_IDEAL] = json!("直した");
        assert!(!may_write(&edited).0);
    }

    #[test]
    fn 会社名から検索の語を作る() {
        assert_eq!(
            // 作り物の名前。期待値は Python の `deal_link.search_terms` で作った
            search_terms("エー・ビー・ケミカル株式会社"),
            vec!["エービーケミカル", "ケミカル", "エー"]
        );
    }
}
