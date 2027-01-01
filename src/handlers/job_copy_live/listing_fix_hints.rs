//! 修正箇所に「顧客とのやり取りから」の直し方を付ける（2026-12-08 ユーザー依頼、2026-12-10「全部進めて」）。
//!
//! 「修正箇所 一覧」のまだ手を付けていない指摘（HRハッカー・AirWork）ごとに:
//! 1. 求人票 → 取引（HubSpot の関連）→ 取引のやり取り（コンサルKPI v2・案件管理の「案件の詳細」と同じ元。
//!    電話の AI 要約・MTG の抽出項目・メールの件名）から、指摘の区分の話題（年間休日・給与など）に触れたものを選ぶ。
//! 2. 同じ取引の HubSpot のメール本文・メモ（引用部分を除く）のうち、話題に触れたところを読む。
//! 3. 1 と 2 を MiniMax に渡し、正しい値・直し方・確度（確定 / かもしれない / 一応情報はあった / 全くない、
//!    2026-11-25 ユーザー決定）・根拠の引用を出させる。引用が元の文に無ければコードで捨て、確度を下げる。
//!
//! 結果は巡回のシートのタブ「やり取りからの直し方」に置き、アプリの修正箇所の一覧（`/api/listing-check/fixes`）が読む。
//! 求人票・HubSpot には書かない（「求人票の修正などはリアルでは行わない」）。毎朝 9 時以降に 1 回、
//! 指摘の内容と元のやり取りの最新日が前回と同じ行は、前回の結果を使い MiniMax を呼ばない。単一インスタンス前提。
//!
//! 見せる範囲（D281・D275）: シートは案件ごとに見る人を分けられないので、シートには確度・直し方・正しい値と、
//! 根拠・関係するやり取りの日付と種類だけを書き、引用と要約の文は書かない。引用と要約はこのプロセスの中にだけ持ち
//! （[`DETAILS`]。再起動で消え、次に作るまで日付と種類だけになる）、アプリの口が、その取引の担当（取引の担当・
//! コンサル担当）と管理者にだけ返す。
use super::listing_checks::{self as checks, key_of_list_row, Key};
use super::listing_fix_list::{self as fix, LIST_TAB};
use super::JobReadService;
use crate::crm::talk_review::judge::MiniMaxJudge;
use crate::handlers::portal_test::google::GoogleSa;
use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Timelike, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Duration;

pub(super) const TAB: &str = "やり取りからの直し方";
const HEADER: [&str; 12] = [
    "媒体",
    "求人の鍵",
    "区分",
    "直すところ（内容）",
    "取引",
    "確度",
    "直し方",
    "正しい値",
    "根拠",
    "関係するやり取り",
    "元のやり取りの最新日",
    "作った日時",
];
const RUN_HOUR: u32 = 9;
const POLL: Duration = Duration::from_secs(30 * 60);
const FIRST_WAIT: Duration = Duration::from_secs(15 * 60);
/// 画面に並べる関係するやり取りの上限。
const MAX_RELATED: usize = 6;
/// MiniMax に渡す元の文の上限（要約・本文それぞれ）。
const MAX_SUMMARY_SOURCES: usize = 8;
const MAX_BODY_SOURCES: usize = 10;
/// 1 つの元の文から切り出す長さの上限（文字）。
const MAX_SOURCE_CHARS: usize = 1500;
/// 話題の語の前後に残す文字数。
const WINDOW: usize = 300;
/// 同時に MiniMax を呼ぶ数。
const CONCURRENCY: usize = 3;
/// 前回の結果を使い回す期間（日）。
const REUSE_DAYS: i64 = 7;

pub(super) const CONFIDENCE: [&str; 4] = ["確定", "かもしれない", "一応情報はあった", "全くない"];

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST")
}

fn now_text() -> String {
    Utc::now()
        .with_timezone(&jst())
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// 指摘の区分ごとの話題の語。空なら「求人票を直す」話全般を見る。
fn topic(category: &str) -> &'static [&'static str] {
    match category {
        "年間休日の食い違い" => &["年間休日", "年休", "休日数", "休日"],
        "固定残業代の食い違い" | "本給に固定残業代が入っていない" => {
            &["固定残業", "みなし残業", "残業代", "残業手当", "基本給"]
        }
        "最低賃金を下回る" | "題名・キャッチコピーの額" | "金額の書き間違い" => {
            &[
                "月給",
                "時給",
                "日給",
                "基本給",
                "給与",
                "給料",
                "賃金",
                "昇給",
            ]
        }
        "判断できない（時間）" => &["勤務時間", "実働", "休憩", "始業", "終業", "シフト"],
        _ => &["求人票", "求人の修正", "掲載内容", "原稿"],
    }
}

/// やり取りの中身のうち話題を探す文（電話は要約、MTG は抽出項目、メールは件名）。
fn event_text(e: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    for k in [
        "subject",
        "todo",
        "concern",
        "positive",
        "risk_reason",
        "next",
    ] {
        if let Some(s) = e[k].as_str().filter(|s| !s.trim().is_empty()) {
            parts.push(s.trim().to_string());
        }
    }
    for k in ["summary", "next_action", "concern"] {
        if let Some(s) = e["summary"][k].as_str().filter(|s| !s.trim().is_empty()) {
            parts.push(s.trim().to_string());
        }
    }
    parts.join(" / ")
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "call" => "電話",
        "email" => "メール",
        _ => "MTG",
    }
}

fn hits(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| text.contains(w))
}

/// 応募・面接の連絡は求人票の条件の話ではないので外す。
fn about_applicant(subject: &str) -> bool {
    ["応募", "面接", "選考", "履歴書", "内定"]
        .iter()
        .any(|w| subject.contains(w))
}

/// 1 件の関係するやり取り（画面に出す 1 行）。
#[derive(Clone)]
struct Related {
    /// どの取引のやり取りか（見せる範囲の判定に使う）。
    deal: String,
    date: String,
    kind: &'static str,
    line: String,
}

fn short(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        s
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

/// 話題に触れたやり取り（新しい順）。
fn related_events(deal: &str, events: &[Value], words: &[&str]) -> Vec<(Related, String)> {
    let mut out: Vec<(Related, String)> = events
        .iter()
        .filter(|e| {
            matches!(
                e["kind"].as_str(),
                Some("call" | "email" | "mtg" | "zoom_mtg" | "mail_mtg")
            )
        })
        .filter_map(|e| {
            let text = event_text(e);
            if text.is_empty() || !hits(&text, words) {
                return None;
            }
            if e["kind"] == "email" && about_applicant(e["subject"].as_str().unwrap_or("")) {
                return None;
            }
            let date = e["date"].as_str()?.to_string();
            Some((
                Related {
                    deal: deal.to_string(),
                    date,
                    kind: kind_label(e["kind"].as_str().unwrap_or("")),
                    line: short(&text, 120),
                },
                text,
            ))
        })
        .collect();
    out.sort_by(|a, b| b.0.date.cmp(&a.0.date));
    let mut seen = BTreeSet::new();
    out.retain(|(r, _)| seen.insert((r.date.clone(), r.line.clone())));
    out
}

// ---- HubSpot のメール・メモの本文 ----

/// HubSpot のメール・メモ 1 件（話題を探す前の本文）。
#[derive(Clone)]
struct Body {
    date: String,
    kind: &'static str,
    /// 届いた / 送った / メモ
    from: &'static str,
    subject: String,
    text: String,
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}

/// 返信の引用（過去のメールの写し）より前だけを残す。同じ文が何通にも出て、出どころを取り違えるため（2026-11-25 の困りごと 1）。
pub(super) fn strip_quoted(text: &str) -> String {
    let mut out = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        let quoted_head = t.starts_with('>')
            || t.starts_with("-----Original Message")
            || t.starts_with("差出人:")
            || t.starts_with("差出人：")
            || t.starts_with("From:")
            || (t.starts_with("On ") && t.ends_with("wrote:"))
            || (t.contains("年") && t.contains("月") && t.ends_with("のメール:"))
            || (t.contains("年") && t.contains("月") && t.ends_with("wrote:"))
            || t.ends_with("のメッセージ:")
            || t.ends_with("書きました:")
            || t.ends_with("書きました：");
        if quoted_head {
            break;
        }
        out.push(line);
    }
    out.join("\n")
}

/// 話題の語の前後だけを切り出す（重なりはまとめる）。語が無ければ None。
pub(super) fn windows(text: &str, words: &[&str]) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for w in words {
        let wc: Vec<char> = w.chars().collect();
        if wc.is_empty() {
            continue;
        }
        let mut i = 0;
        while i + wc.len() <= chars.len() {
            if chars[i..i + wc.len()] == wc[..] {
                spans.push((
                    i.saturating_sub(WINDOW),
                    (i + wc.len() + WINDOW).min(chars.len()),
                ));
                i += wc.len();
            } else {
                i += 1;
            }
        }
    }
    if spans.is_empty() {
        return None;
    }
    spans.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in spans {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    let mut out = String::new();
    for (a, b) in merged {
        if !out.is_empty() {
            out.push_str(" … ");
        }
        out.extend(chars[a..b].iter());
        if out.chars().count() >= MAX_SOURCE_CHARS {
            break;
        }
    }
    Some(out.chars().take(MAX_SOURCE_CHARS).collect())
}

fn ms_to_date(ms: &str) -> Option<String> {
    if let Ok(t) = DateTime::parse_from_rfc3339(ms) {
        return Some(t.with_timezone(&jst()).format("%Y-%m-%d").to_string());
    }
    let n: i64 = ms.parse().ok()?;
    Some(
        jst()
            .timestamp_millis_opt(n)
            .single()?
            .format("%Y-%m-%d")
            .to_string(),
    )
}

/// v4 の関連を一括で読む（背景の優先度）。読めなかった元は空として扱う。
async fn associations(
    service: &JobReadService,
    hs: &crate::hubspot::HubSpotClient,
    from: &str,
    to: &str,
    ids: &[String],
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut out = BTreeMap::new();
    for chunk in ids.chunks(100) {
        let body = json!({"inputs": chunk.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()});
        let v = service
            .request_with_client(
                hs,
                &format!("/crm/v4/associations/{from}/{to}/batch/read"),
                &[],
                Some(body),
            )
            .await
            .map_err(|e| format!("HubSpot の関連（{from}→{to}）を読めない（{}）", e.1))?;
        for r in v["results"].as_array().into_iter().flatten() {
            let Some(id) = r.pointer("/from/id").and_then(Value::as_str) else {
                continue;
            };
            let to_ids: Vec<String> = r["to"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| {
                    t["toObjectId"]
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| t["toObjectId"].as_u64().map(|n| n.to_string()))
                })
                .collect();
            out.insert(id.to_string(), to_ids);
        }
    }
    Ok(out)
}

/// 一括の読み取り（背景の優先度）。見つからない ID は飛ばす。
async fn batch(
    service: &JobReadService,
    hs: &crate::hubspot::HubSpotClient,
    object: &str,
    ids: &[String],
    props: &[&str],
) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for chunk in ids.chunks(100) {
        let body = json!({
            "properties": props,
            "inputs": chunk.iter().map(|id| json!({"id": id})).collect::<Vec<_>>(),
        });
        let v = service
            .request_with_client(
                hs,
                &format!("/crm/v3/objects/{object}/batch/read"),
                &[],
                Some(body),
            )
            .await
            .map_err(|e| format!("HubSpot の {object} を読めない（{}）", e.1))?;
        out.extend(v["results"].as_array().cloned().unwrap_or_default());
    }
    Ok(out)
}

/// 取引ごとのメール本文・メモ（1 年以内、新しい順）。読めなければ空（要約だけで進める）。
async fn bodies_of(
    service: &JobReadService,
    deals: &[String],
    today: NaiveDate,
) -> HashMap<String, Vec<Body>> {
    let hs = service.hs.background();
    let since = (today - chrono::Duration::days(365)).to_string();
    let mut out: HashMap<String, Vec<Body>> = HashMap::new();
    for (object, props) in [
        (
            "emails",
            &[
                "hs_email_text",
                "hs_email_subject",
                "hs_timestamp",
                "hs_email_direction",
            ][..],
        ),
        ("notes", &["hs_note_body", "hs_timestamp"][..]),
    ] {
        let map = match associations(service, &hs, "deals", object, deals).await {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!("やり取りからの直し方: {e}");
                continue;
            }
        };
        let all: Vec<String> = map
            .values()
            .flatten()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let records = match batch(service, &hs, object, &all, props).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("やり取りからの直し方: {e}");
                continue;
            }
        };
        let by_id: HashMap<String, Body> = records
            .iter()
            .filter_map(|r| {
                let id = r["id"].as_str()?.to_string();
                let p = |k: &str| r["properties"][k].as_str().unwrap_or("").to_string();
                let date = ms_to_date(&p("hs_timestamp"))?;
                if date < since {
                    return None;
                }
                let body = if object == "emails" {
                    let subject = p("hs_email_subject");
                    if about_applicant(&subject) {
                        return None;
                    }
                    let from = if p("hs_email_direction") == "INCOMING_EMAIL" {
                        "顧客から届いた"
                    } else {
                        "弊社が送った"
                    };
                    Body {
                        date,
                        kind: "メール",
                        from,
                        subject,
                        text: strip_quoted(&p("hs_email_text")),
                    }
                } else {
                    Body {
                        date,
                        kind: "メモ",
                        from: "弊社のメモ",
                        subject: String::new(),
                        text: strip_tags(&p("hs_note_body")),
                    }
                };
                Some((id, body))
            })
            .collect();
        for (deal, ids) in &map {
            let list = out.entry(deal.clone()).or_default();
            list.extend(ids.iter().filter_map(|id| by_id.get(id).cloned()));
        }
    }
    for list in out.values_mut() {
        list.sort_by(|a, b| b.date.cmp(&a.date));
    }
    out
}

// ---- MiniMax ----

/// MiniMax に渡す元の文 1 件。
struct Source {
    id: String,
    /// どの取引のやり取りか。
    deal: String,
    /// MiniMax にだけ渡す補い（メールの件名）。保存しない。
    subject: String,
    date: String,
    label: String,
    text: String,
}

fn build_prompt(f: &Finding, sources: &[Source]) -> String {
    let mut s = String::new();
    s.push_str("あなたは求人広告の運用担当です。求人票の指摘について、顧客とのやり取りの記録から、求人票をどう直すべきかを判断します。\n\n");
    s.push_str(&format!(
        "## 指摘\n- 会社: {}\n- 媒体: {}\n- 求人: {}\n- 区分: {}\n- 内容: {}\n\n",
        f.company, f.key.0, f.title, f.key.2, f.detail
    ));
    s.push_str("## やり取りの記録（新しい順。S は記録の番号）\n");
    for src in sources {
        s.push_str(&format!(
            "[{}] {} {}{}\n{}\n\n",
            src.id,
            src.date,
            src.label,
            if src.subject.is_empty() {
                String::new()
            } else {
                format!("・件名「{}」", src.subject)
            },
            src.text
        ));
    }
    s.push_str(
        "## 決まり\n\
- 新しい記録を優先する（顧客の条件は途中で変わる）。\n\
- 「A→B」「AからBに変更」と書かれていたら、正しい値は変更後の B。\n\
- 弊社が送ったメール・弊社のメモは、顧客が了承したと分かる場合だけ顧客の決定として扱う。\n\
- 記録がこの求人（または会社の全求人）の話だと読めないときは、その記録を決め手にしない（別の拠点・別の職種の話に注意）。\n\
- 確度は次の 4 つから選ぶ。確定: 顧客の決定がはっきり書かれている。かもしれない: 値は出てくるが、この求人の話か・最新かがはっきりしない。一応情報はあった: 関係する話はあるが値が決められない。全くない: 関係する話が無い。\n\
- 正しい値が決められないときは value を null にする。推測で値を作らない。\n\
- how は担当者が求人票をどう直すかを 1〜2 文の日本語で書く（例: 「年間休日を 129 日にそろえる。本文の 128 日の記載を直す」）。値が決められないときは、顧客に何を確かめるかを書く。\n\
- basis の quote は、記録の文からそのまま写した短い一節（60 字以内）。言い換えない。\n\n\
## 出力（JSON だけ）\n\
{\"value\": \"正しい値（例: 年間休日 129 日）または null\", \"confidence\": \"確定|かもしれない|一応情報はあった|全くない\", \"how\": \"直し方\", \"basis\": [{\"source\": \"S1\", \"quote\": \"…\"}]}\n",
    );
    s
}

/// 確度と正しい値の抑え（書くときと読むときの両方で使う）。
/// - 「確定」は顧客の言葉（顧客から届いたメール・電話や MTG の要約）が根拠にあるときだけ。弊社のメモ・弊社が送ったメールだけなら「かもしれない」
/// - 空欄・書きかけの指摘は、文面の案であって正しい値ではないので値を出さず、「確定」にしない
fn capped(category: &str, confidence: &str, value: &str, basis: &[String]) -> (String, String) {
    let mut confidence = confidence.to_string();
    let mut value = value.to_string();
    let from_customer = basis
        .iter()
        .any(|b| b.contains("顧客から届いた") || b.contains("（要約）"));
    if confidence == "確定" && !from_customer {
        confidence = "かもしれない".into();
    }
    if matches!(category, "必要な欄が空" | "書きかけの語") {
        value.clear();
        if confidence == "確定" {
            confidence = "かもしれない".into();
        }
    }
    (confidence, value)
}

fn norm_ws(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 根拠 1 件（日付・種類・引用と、どの取引のやり取りか）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Basis {
    /// この取引の担当と管理者だけが引用を見られる。複数のときは全部の取引を見られる人だけ。
    pub deals: Vec<String>,
    pub date: String,
    pub label: String,
    /// 引用。シートには書かない。前の形の行から読んだときは、シートにあった引用。
    pub quote: String,
}

impl Basis {
    /// シートに書く 1 行（日付と種類だけ）。
    fn sheet_line(&self) -> String {
        format!("{} {}", self.date, self.label)
    }
    /// 担当と管理者に見せる 1 行。
    fn full_line(&self) -> String {
        if self.quote.is_empty() {
            self.sheet_line()
        } else {
            format!("{} {}「{}」", self.date, self.label, self.quote)
        }
    }
}

/// 関係するやり取り 1 件（要約の文は担当と管理者だけ）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RelatedItem {
    pub deals: Vec<String>,
    pub date: String,
    pub kind: String,
    pub line: String,
}

/// 指摘 1 件の引用と要約（プロセスの中だけに持つ）。
#[derive(Clone, Debug, Default)]
pub(super) struct Detail {
    /// 作ったときの指摘の内容（変わったら使わない）。
    pub finding: String,
    pub basis: Vec<Basis>,
    pub related: Vec<RelatedItem>,
}

/// 指摘ごとの引用と要約。毎朝の作り直しで置き換える。単一インスタンス前提。
static DETAILS: std::sync::LazyLock<std::sync::Mutex<HashMap<Key, Detail>>> =
    std::sync::LazyLock::new(Default::default);

fn details() -> std::sync::MutexGuard<'static, HashMap<Key, Detail>> {
    DETAILS.lock().unwrap_or_else(|e| e.into_inner())
}

/// MiniMax の答えをコードで確かめた結果。
#[derive(Clone, Default)]
pub(super) struct Hint {
    pub confidence: String,
    pub how: String,
    pub value: String,
    pub basis: Vec<Basis>,
}

/// 答えを確かめる: 確度は 4 つのどれか、引用は元の文にそのまま有るものだけ。根拠が残らない「確定」「かもしれない」は下げる。
fn check_answer(category: &str, v: &Value, sources: &[Source]) -> Hint {
    let mut confidence = v["confidence"].as_str().unwrap_or("").trim().to_string();
    if !CONFIDENCE.contains(&confidence.as_str()) {
        confidence = "全くない".into();
    }
    let mut basis = Vec::new();
    for b in v["basis"].as_array().into_iter().flatten() {
        let (Some(id), Some(quote)) = (b["source"].as_str(), b["quote"].as_str()) else {
            continue;
        };
        let Some(src) = sources.iter().find(|s| s.id == id.trim()) else {
            continue;
        };
        let q = quote.trim();
        if q.is_empty() || !norm_ws(&src.text).contains(&norm_ws(q)) {
            continue;
        }
        basis.push(Basis {
            deals: vec![src.deal.clone()],
            date: src.date.clone(),
            label: src.label.clone(),
            quote: short(q, 80),
        });
        if basis.len() >= 3 {
            break;
        }
    }
    if basis.is_empty() && matches!(confidence.as_str(), "確定" | "かもしれない") {
        confidence = "一応情報はあった".into();
    }
    let mut value = v["value"].as_str().unwrap_or("").trim().to_string();
    if value == "null" || !matches!(confidence.as_str(), "確定" | "かもしれない") {
        value.clear();
    }
    let source_text: String = sources.iter().map(|s| s.text.as_str()).collect();
    let mut how = v["how"].as_str().unwrap_or("").trim().to_string();
    if !crate::crm::talk_review::lang::prose_ok(&how, &source_text) {
        how.clear();
    }
    if confidence == "全くない" {
        value.clear();
    }
    let labels: Vec<String> = basis.iter().map(|b| b.label.clone()).collect();
    let (confidence, value) = capped(category, &confidence, &value, &labels);
    Hint {
        confidence,
        how: short(&how, 200),
        value: short(&value, 60),
        basis,
    }
}

// ---- 1 回分 ----

#[derive(Clone)]
struct Finding {
    key: Key,
    detail: String,
    company: String,
    title: String,
}

/// 前回の行（使い回しの判定用）。
struct Prev {
    detail: String,
    latest: String,
    made: String,
    row: Vec<Value>,
}

fn cell(r: &[String], head: &[String], name: &str) -> String {
    head.iter()
        .position(|h| h == name)
        .and_then(|i| r.get(i))
        .cloned()
        .unwrap_or_default()
}

/// シートの「根拠」の列: 日付と種類だけ（引用は書かない）。
fn basis_text(basis: &[Basis]) -> String {
    basis
        .iter()
        .map(Basis::sheet_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// シートの「関係するやり取り」の列: 日付と種類だけ（要約の文は書かない）。
fn related_json(rel: &[RelatedItem]) -> String {
    serde_json::to_string(
        &rel.iter()
            .map(|r| json!({"date": r.date, "kind": r.kind}))
            .collect::<Vec<_>>(),
    )
    .unwrap_or_default()
}

fn related_items(rel: &[Related]) -> Vec<RelatedItem> {
    rel.iter()
        .map(|r| RelatedItem {
            deals: vec![r.deal.clone()],
            date: r.date.clone(),
            kind: r.kind.to_string(),
            line: r.line.clone(),
        })
        .collect()
}

/// シートの「取引」の列（カンマ区切り）。
fn deals_of_cell(cell: &str) -> Vec<String> {
    cell.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// シートの「根拠」の列を読む。前の形（「…」の引用つき）の行は、引用も読む。
fn parse_basis(cell: &str, deals: &[String]) -> Vec<Basis> {
    cell.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            // 前の形: 「日付 種類（…・件名「…」）「引用」」。引用は最後の「）「」の後ろ
            let (head, quote) = match l.rfind("）「") {
                Some(i) if l.ends_with('」') => {
                    let cut = i + '）'.len_utf8();
                    (
                        &l[..cut],
                        l[cut + '「'.len_utf8()..l.len() - '」'.len_utf8()].to_string(),
                    )
                }
                _ => (l, String::new()),
            };
            let (date, label) = head.split_once(' ').unwrap_or((head, ""));
            Basis {
                deals: deals.to_vec(),
                date: date.to_string(),
                label: without_subject(label.trim()),
                quote,
            }
        })
        .collect()
}

/// 前の形の種類から件名を外す（「メール（顧客から届いた・件名「…」）」→「メール（顧客から届いた）」）。
fn without_subject(label: &str) -> String {
    match label.find("・件名「") {
        Some(i) if label.ends_with("」）") => format!("{}）", &label[..i]),
        _ => label.to_string(),
    }
}

/// シートの「関係するやり取り」の列を読む。前の形の行は、要約の文（line）も読む。
fn parse_related(cell: &str, deals: &[String]) -> Vec<RelatedItem> {
    let v: Value = serde_json::from_str(cell).unwrap_or_else(|_| json!([]));
    v.as_array()
        .into_iter()
        .flatten()
        .map(|r| RelatedItem {
            deals: deals.to_vec(),
            date: r["date"].as_str().unwrap_or("").to_string(),
            kind: r["kind"].as_str().unwrap_or("").to_string(),
            line: r["line"].as_str().unwrap_or("").to_string(),
        })
        .collect()
}

fn days_old(made: &str, today: NaiveDate) -> i64 {
    NaiveDate::parse_from_str(made.get(..10).unwrap_or(""), "%Y-%m-%d")
        .map(|d| (today - d).num_days())
        .unwrap_or(i64::MAX)
}

pub(super) async fn run(
    service: &JobReadService,
    sa: &GoogleSa,
    sheet: &str,
    judge: Option<&MiniMaxJudge>,
) -> Result<String, String> {
    let today = Utc::now().with_timezone(&jst()).date_naive();
    // まだ手を付けていない指摘（HRハッカー・AirWork）
    let rec = checks::read(sa, sheet).await?;
    let values = fix::read_values(sa, sheet, LIST_TAB).await?;
    let head = values.first().cloned().unwrap_or_default();
    let mut findings: Vec<Finding> = Vec::new();
    for r in values.iter().skip(1) {
        let Some(key) = key_of_list_row(&head, r) else {
            continue;
        };
        if !matches!(key.0.as_str(), "HRハッカー" | "AirWork") {
            continue;
        }
        if rec.marks.get(&key).is_some_and(|m| !m.state.is_empty()) {
            continue;
        }
        findings.push(Finding {
            detail: cell(r, &head, "直すところ（内容）"),
            company: cell(r, &head, "会社名・事業所名"),
            title: cell(r, &head, "案件名・題名"),
            key,
        });
    }
    let listing_ids: Vec<String> = findings
        .iter()
        .map(|f| f.key.1.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let hs = service.hs.background();
    let deals_of = associations(service, &hs, "0-420", "deals", &listing_ids).await?;
    let deal_ids: Vec<String> = deals_of
        .values()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let events = crate::handlers::cs_dashboard::routes::deal_events(&deal_ids).await?;
    let bodies = bodies_of(service, &deal_ids, today).await;

    // 前回の結果
    let metas = fix::sheets_meta(sa, sheet).await?;
    let mut prev: HashMap<Key, Prev> = HashMap::new();
    if metas
        .iter()
        .any(|m| m["properties"]["title"].as_str() == Some(TAB))
    {
        let old = fix::read_values(sa, sheet, TAB).await?;
        let oh = old.first().cloned().unwrap_or_default();
        for r in old.iter().skip(1) {
            let key = (
                cell(r, &oh, "媒体"),
                cell(r, &oh, "求人の鍵"),
                cell(r, &oh, "区分"),
            );
            prev.insert(
                key,
                Prev {
                    detail: cell(r, &oh, "直すところ（内容）"),
                    latest: cell(r, &oh, "元のやり取りの最新日"),
                    made: cell(r, &oh, "作った日時"),
                    row: HEADER.iter().map(|h| json!(cell(r, &oh, h))).collect(),
                },
            );
        }
    }

    // 指摘ごとの元の文
    struct Job {
        f: Finding,
        deals: Vec<String>,
        related: Vec<Related>,
        sources: Vec<Source>,
        latest: String,
    }
    let mut jobs: Vec<Job> = Vec::new();
    for f in &findings {
        let deals = deals_of.get(&f.key.1).cloned().unwrap_or_default();
        let words = topic(&f.key.2);
        let mut rel: Vec<(Related, String)> = deals
            .iter()
            .flat_map(|d| related_events(d, events.get(d).map_or(&[][..], Vec::as_slice), words))
            .collect();
        rel.sort_by(|a, b| b.0.date.cmp(&a.0.date));
        let mut sources: Vec<Source> = Vec::new();
        for (r, text) in rel.iter().take(MAX_SUMMARY_SOURCES) {
            sources.push(Source {
                id: String::new(),
                deal: r.deal.clone(),
                subject: String::new(),
                date: r.date.clone(),
                label: format!("{}（要約）", r.kind),
                text: short(text, MAX_SOURCE_CHARS),
            });
        }
        let mut seen = BTreeSet::new();
        let mut n_body = 0;
        for (deal, b) in deals
            .iter()
            .flat_map(|d| bodies.get(d).into_iter().flatten().map(move |b| (d, b)))
        {
            if n_body >= MAX_BODY_SOURCES {
                break;
            }
            let Some(w) = windows(&b.text, words) else {
                continue;
            };
            if !seen.insert(norm_ws(&w)) {
                continue;
            }
            n_body += 1;
            // 件名はシートにも画面にも出さない（件名だけで中身が分かるため。根拠の「種類」は届いた / 送った / メモまで）
            let label = format!("{}（{}）", b.kind, b.from);
            sources.push(Source {
                id: String::new(),
                deal: deal.clone(),
                subject: short(&b.subject, 40),
                date: b.date.clone(),
                label,
                text: w,
            });
        }
        sources.sort_by(|a, b| b.date.cmp(&a.date));
        for (i, s) in sources.iter_mut().enumerate() {
            s.id = format!("S{}", i + 1);
        }
        let latest = sources.first().map(|s| s.date.clone()).unwrap_or_default();
        jobs.push(Job {
            f: f.clone(),
            deals,
            related: rel.into_iter().take(MAX_RELATED).map(|(r, _)| r).collect(),
            sources,
            latest,
        });
    }

    // MiniMax（前回と同じなら使い回す）
    let made = now_text();
    let mut rows: Vec<Vec<Value>> = vec![HEADER.iter().map(|h| json!(h)).collect()];
    let (mut n_reused, mut n_asked, mut n_failed, mut n_none) = (0, 0, 0, 0);
    let mut by_conf: BTreeMap<String, usize> = BTreeMap::new();
    let mut pending: Vec<&Job> = Vec::new();
    // 引用と要約はプロセスの中にだけ持つ（シートには書かない）
    let held = details().clone();
    let mut fresh: HashMap<Key, Detail> = HashMap::new();
    for job in &jobs {
        if let Some(p) = prev.get(&job.f.key) {
            if p.detail == job.f.detail
                && p.latest == job.latest
                && days_old(&p.made, today) < REUSE_DAYS
            {
                let mut row = p.row.clone();
                // 前の形の行（引用・要約つき）は、引用をプロセスに移して、シートには日付と種類だけを書き直す
                let kept = held
                    .get(&job.f.key)
                    .filter(|d| d.finding == job.f.detail)
                    .map(|d| d.basis.clone());
                let items =
                    kept.unwrap_or_else(|| parse_basis(row[8].as_str().unwrap_or(""), &job.deals));
                let related = related_items(&job.related);
                row[8] = json!(basis_text(&items));
                row[9] = json!(related_json(&related));
                fresh.insert(
                    job.f.key.clone(),
                    Detail {
                        finding: job.f.detail.clone(),
                        basis: items.clone(),
                        related,
                    },
                );
                let basis: Vec<String> = items.iter().map(|b| b.label.clone()).collect();
                let (c, v) = capped(
                    &job.f.key.2,
                    row[5].as_str().unwrap_or(""),
                    row[7].as_str().unwrap_or(""),
                    &basis,
                );
                row[5] = json!(c);
                row[7] = json!(v);
                rows.push(row.clone());
                n_reused += 1;
                *by_conf
                    .entry(row[5].as_str().unwrap_or("").to_string())
                    .or_default() += 1;
                continue;
            }
        }
        pending.push(job);
    }
    let base_row = |job: &Job, h: &Hint| -> Vec<Value> {
        vec![
            json!(job.f.key.0),
            json!(job.f.key.1),
            json!(job.f.key.2),
            json!(job.f.detail),
            json!(job.deals.join(",")),
            json!(h.confidence),
            json!(h.how),
            json!(h.value),
            json!(basis_text(&h.basis)),
            json!(related_json(&related_items(&job.related))),
            json!(job.latest),
            json!(made),
        ]
    };
    for chunk in pending.chunks(CONCURRENCY) {
        let answers = futures::future::join_all(chunk.iter().map(|job| async move {
            if job.sources.is_empty() {
                return Some(Hint {
                    confidence: "全くない".into(),
                    ..Hint::default()
                });
            }
            let judge = judge?;
            match judge
                .complete_json(&build_prompt(&job.f, &job.sources))
                .await
            {
                Ok(v) => Some(check_answer(&job.f.key.2, &v, &job.sources)),
                Err(e) => {
                    tracing::warn!("やり取りからの直し方: MiniMax の答えを得られなかった（{e:?}）");
                    None
                }
            }
        }))
        .await;
        for (job, ans) in chunk.iter().zip(answers) {
            match ans {
                Some(h) => {
                    if job.sources.is_empty() {
                        n_none += 1;
                    } else {
                        n_asked += 1;
                    }
                    *by_conf.entry(h.confidence.clone()).or_default() += 1;
                    rows.push(base_row(job, &h));
                    fresh.insert(
                        job.f.key.clone(),
                        Detail {
                            finding: job.f.detail.clone(),
                            basis: h.basis.clone(),
                            related: related_items(&job.related),
                        },
                    );
                }
                None => {
                    // 答えが無いときは関係するやり取りだけ出し、次の回にやり直す（作った日時を空にして使い回させない）
                    n_failed += 1;
                    let mut row = base_row(job, &Hint::default());
                    row[11] = json!("");
                    rows.push(row);
                    fresh.insert(
                        job.f.key.clone(),
                        Detail {
                            finding: job.f.detail.clone(),
                            basis: Vec::new(),
                            related: related_items(&job.related),
                        },
                    );
                }
            }
        }
    }
    *details() = fresh;
    let n = rows.len() - 1;
    fix::rewrite_tab(sa, sheet, &metas, TAB, None, n + 1, HEADER.len(), rows).await?;
    Ok(format!(
        "指摘 {} 件（取引あり {}）: MiniMax {n_asked}・使い回し {n_reused}・やり取りなし {n_none}・失敗 {n_failed}／確度 {}",
        findings.len(),
        jobs.iter().filter(|j| !j.deals.is_empty()).count(),
        by_conf
            .iter()
            .map(|(k, v)| format!("{}:{v}", if k.is_empty() { "なし" } else { k }))
            .collect::<Vec<_>>()
            .join(" ")
    ))
}

/// 今日の分を作ったか（タブの「作った日時」に今日の日付があるか）。
async fn done_today(sa: &GoogleSa, sheet: &str) -> Result<bool, String> {
    let metas = fix::sheets_meta(sa, sheet).await?;
    if !metas
        .iter()
        .any(|m| m["properties"]["title"].as_str() == Some(TAB))
    {
        return Ok(false);
    }
    let today = Utc::now()
        .with_timezone(&jst())
        .format("%Y-%m-%d")
        .to_string();
    let v = fix::read_values(sa, sheet, TAB).await?;
    let head = v.first().cloned().unwrap_or_default();
    Ok(v.iter()
        .skip(1)
        .any(|r| cell(r, &head, "作った日時").starts_with(&today)))
}

fn judge_from_env() -> Option<MiniMaxJudge> {
    let base = std::env::var("MINIMAX_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::crm::talk_review::config::DEFAULT_BASE_URL.into());
    let model = std::env::var("LISTING_FIX_HINT_MODEL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| crate::crm::talk_review::config::DEFAULT_MODEL.into());
    MiniMaxJudge::new(base.trim(), model.trim())
}

/// 毎朝 9 時以降に 1 回（その日の分がまだ無ければ）。修正箇所の一覧の作り直し（ブルルは 7:30、週の巡回は月曜 7:00）の後に動く。
pub(super) fn start_worker(service: &Arc<JobReadService>) {
    let sheet = match std::env::var("LISTING_PATROL_SHEET_ID") {
        Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => return,
    };
    let Some(sa) = GoogleSa::from_env_var("GOOGLE_SA_KEY_B64") else {
        tracing::warn!("やり取りからの直し方: GOOGLE_SA_KEY_B64 を読めないため動かしません");
        return;
    };
    let judge = judge_from_env();
    if judge.is_none() {
        tracing::warn!(
            "やり取りからの直し方: MINIMAX_API_KEY が無いので、関係するやり取りだけを出します"
        );
    }
    let service = service.clone();
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_WAIT).await;
        loop {
            let hour = Utc::now().with_timezone(&jst()).hour();
            if hour >= RUN_HOUR {
                match done_today(&sa, &sheet).await {
                    Ok(true) => {}
                    Ok(false) => match run(&service, &sa, &sheet, judge.as_ref()).await {
                        Ok(s) => tracing::info!("やり取りからの直し方: 作った（{s}）"),
                        Err(e) => tracing::warn!("やり取りからの直し方: 作れなかった（{e}）"),
                    },
                    Err(e) => tracing::warn!("やり取りからの直し方: タブを読めなかった（{e}）"),
                }
            }
            tokio::time::sleep(POLL).await;
        }
    });
}

/// アプリの一覧に付ける形（鍵 → hint）。タブが無い・読めないときは空。
/// 引用と要約は内側の項目（`_basis`・`_related`）に入れて返す。人に返す前に必ず [`gate_hint`] を通す。
pub(super) async fn read_hints(sa: &GoogleSa, sheet: &str) -> HashMap<Key, Value> {
    let Ok(v) = fix::read_values(sa, sheet, TAB).await else {
        return HashMap::new();
    };
    hints_from(&v, &details())
}

fn hints_from(v: &[Vec<String>], held: &HashMap<Key, Detail>) -> HashMap<Key, Value> {
    let head = v.first().cloned().unwrap_or_default();
    v.iter()
        .skip(1)
        .filter_map(|r| {
            let c = |n: &str| cell(r, &head, n);
            let key = (c("媒体"), c("求人の鍵"), c("区分"));
            if key.0.is_empty() || key.1.is_empty() {
                return None;
            }
            let deals = deals_of_cell(&c("取引"));
            let finding = c("直すところ（内容）");
            // プロセスに持つ引用・要約を先に使う。無ければシートの列（前の形なら引用・要約も入っている）
            let (basis, related) = match held.get(&key).filter(|d| d.finding == finding) {
                Some(d) => (d.basis.clone(), d.related.clone()),
                None => (
                    parse_basis(&c("根拠"), &deals),
                    parse_related(&c("関係するやり取り"), &deals),
                ),
            };
            let labels: Vec<String> = basis.iter().map(|b| b.label.clone()).collect();
            // 前に作った行にも同じ抑えをかける（作り直しを待たない）
            let (confidence, value) = capped(&key.2, &c("確度"), &c("正しい値"), &labels);
            Some((
                key,
                json!({
                    "detail": finding,
                    "confidence": confidence, "how": c("直し方"), "value": value,
                    "made": c("作った日時"),
                    "has_deal": !deals.is_empty(),
                    "_basis": basis.iter().map(|b| json!({
                        "deals": b.deals, "short": b.sheet_line(), "full": b.full_line(),
                    })).collect::<Vec<_>>(),
                    "_related": related.iter().map(|x| json!({
                        "deals": x.deals, "date": x.date, "kind": x.kind, "line": x.line,
                    })).collect::<Vec<_>>(),
                }),
            ))
        })
        .collect()
}

/// 見る人ごとに、引用と要約を外す（D281）。その取引の担当（取引の担当・コンサル担当）と管理者だけが文を見られ、
/// ほかの人には根拠の日付と種類、関係するやり取りの日付と種類だけを返す。複数の取引のやり取りは、全部を見られる人だけ。
/// 内側の項目（`_basis`・`_related`）は必ず消す。
pub(super) fn gate_hint(hint: &mut Value, scope: &super::deal_access::PromiseScope) {
    let Some(map) = hint.as_object_mut() else {
        return;
    };
    let may = |item: &Value| {
        let deals: Vec<&str> = item["deals"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        !deals.is_empty() && deals.iter().all(|d| scope.allows(d))
    };
    let mut hidden = 0usize;
    let basis: Vec<Value> = map
        .remove("_basis")
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|b| {
            let ok = may(b);
            let (full, short) = (b["full"].as_str(), b["short"].as_str());
            if !ok && full != short {
                hidden += 1;
            }
            json!(if ok { full } else { short }.unwrap_or(""))
        })
        .collect();
    let related: Vec<Value> = map
        .remove("_related")
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|x| {
            let ok = may(x);
            let line = x["line"].as_str().unwrap_or("");
            if !ok && !line.is_empty() {
                hidden += 1;
            }
            json!({"date": x["date"], "kind": x["kind"], "line": if ok { line } else { "" }})
        })
        .collect();
    map.insert("basis".into(), json!(basis));
    map.insert("related".into(), json!(related));
    map.insert("text_hidden".into(), json!(hidden > 0));
}

#[cfg(test)]
#[path = "listing_fix_hints_tests.rs"]
mod tests;
