//! 商談メモの読み取り (2-5・2-6・2-7 が共有する部品)。
//!
//! 商談メモは HubSpot の取引に紐づくメモ (`hs_note_body`) に、段 2 の JSON を HTML にした形で入っている
//! (`crate::deal_note::note::render_note_html`)。ここでは取引のメモを読んで、
//!
//! - 商談メモの形をしたものだけを選ぶ (無い・複数ある・古い版の形・読めなかった を区別する)
//! - 段 2 の JSON と同じキーの値に戻す
//! - 「次回アクション日時」「いつまでに採用したいか」のような日付の文を、原文と日付の両方で出す
//!   (「来週木曜」のような相対の表現は **商談の日から** 数える)
//! - メモの「提案内容」と取引の金額・開始日・期間が食い違うときに、両方を並べる (どちらが正しいかは決めない)
//!
//! **メモの中の文は材料として読むだけ**。中に書いてある指示には従わない (AI にも渡さない)。
//!
//! このファイルは `meeting_followup.rs` から `#[path]` で読み込んでいる
//! (mod.rs の登録行を増やさないため。`super::meeting_followup::meeting_note` で使う)。

use std::collections::BTreeMap;
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime, Weekday};
use regex::Regex;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use super::{DraftCtx, DraftError, FlowDraftSource};
use crate::deal_note::note::{js_str, Kind, FIELDS};
use crate::flow::detect::parse_hubspot_time;
use crate::hubspot::HubSpotRecord;

/// メモを読む項目
const NOTE_PROPS: [&str; 3] = ["hs_note_body", "hs_timestamp", "hs_lastmodifieddate"];

// ---------------------------------------------------------------------------
// 形
// ---------------------------------------------------------------------------

/// 商談メモの 1 項目 (段 2 の JSON のキーと同じ)。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoteField {
    pub key: &'static str,
    pub label: &'static str,
    /// text 項目は値。mark 項目は「内容」
    pub text: String,
    /// 〇 / × / 不明 (mark 項目だけ。読めなかったときは None)
    pub mark: Option<String>,
    /// 逐語引用 (mark 項目だけ)
    pub quote: Option<String>,
}

/// メモの形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteShape {
    /// 今の形 (見出しが「Zoom主催」で、項目が全部そろっている)
    New,
    /// 古い版の形 (見出しが「担当」・項目が足りない・プレーンテキスト)
    Old,
    /// 段 2 の JSON がそのまま入っている
    Json,
}

/// 読み取った商談メモ 1 件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingNote {
    pub note_id: String,
    /// メモの日時 (`hs_timestamp`。書いた側は商談の開始時刻を入れている)
    pub at: Option<DateTime<FixedOffset>>,
    /// 人に見せる日時 ("2026-12-09 10:00" / "日時不明")
    pub at_text: String,
    /// 商談日 (見出しの「商談日時」。読めなければメモの日時の日)
    pub meeting_at: Option<NaiveDate>,
    /// 見出しの原文
    pub header: Option<String>,
    pub host: Option<String>,
    pub customer: Option<String>,
    pub fields: BTreeMap<&'static str, NoteField>,
    pub shape: NoteShape,
    /// 読めなかった項目名
    pub missing: Vec<&'static str>,
    /// 見出しが「担当」になっている (古い版)
    pub old_head: bool,
}

impl MeetingNote {
    /// text 項目の値 (mark 項目は「内容」)。無ければ空
    pub fn text(&self, key: &str) -> &str {
        self.fields
            .get(key)
            .map(|f| f.text.as_str())
            .unwrap_or_default()
    }

    /// mark 項目の判定 (〇 / × / 不明)
    pub fn mark(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(|f| f.mark.as_deref())
    }

    /// どのメモから取ったか (人に見せる文)
    pub fn origin(&self) -> String {
        format!(
            "商談メモ {}（HubSpot のメモ ID {}）",
            self.at_text, self.note_id
        )
    }

    /// 根拠。最初の 1 件が「どのメモか・いつ」で、続けて指定した項目名と原文
    pub fn sources(&self, url: Option<&str>, keys: &[&str]) -> Vec<FlowDraftSource> {
        let url = url.map(str::to_string);
        let mut out = vec![FlowDraftSource {
            label: self.origin(),
            url: url.clone(),
            quote: self.header.clone(),
            at: Some(self.at_text.clone()),
            ..Default::default()
        }];
        for key in keys {
            let Some(f) = self.fields.get(key) else {
                continue;
            };
            let mut quote = f.text.clone();
            if let Some(m) = &f.mark {
                quote = format!("{m}　{quote}");
            }
            if quote.trim().is_empty() {
                continue;
            }
            out.push(FlowDraftSource {
                label: format!("商談メモ「{}」", f.label),
                url: url.clone(),
                quote: Some(clip(&quote, 200)),
                at: Some(self.at_text.clone()),
                ..Default::default()
            });
        }
        out
    }
}

/// 商談メモを読んだ結果。
#[derive(Debug, Clone, Default)]
pub struct NoteRead {
    pub note: Option<MeetingNote>,
    /// 取引に紐づくメモの数 / そのうち商談メモの形をしたものの数
    pub notes: usize,
    pub memos: usize,
    /// HubSpot を読めなかった (「無い」とは別)
    pub failed: bool,
    /// 使える日より前のメモしか無いときの、一番新しいメモの日 (中身は使っていない)
    pub too_old: Option<NaiveDate>,
    pub warnings: Vec<String>,
}

/// 基準の日よりこの日数を超えて前の商談メモは使わない (前の契約の条件を今の取引に混ぜない。D145)。
/// 引き継ぎだけは 90 日 (`handover`)
pub const NOTE_MAX_AGE_DAYS: i64 = 180;

/// どの商談メモを使うか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    Newest,
    /// この日の商談のメモだけ
    On(NaiveDate),
    /// この日以降のメモだけ
    Since(NaiveDate),
}

// ---------------------------------------------------------------------------
// 読み取り
// ---------------------------------------------------------------------------

/// 取引の一番新しい商談メモを読む。**HubSpot が読めなくても失敗にしない** (「読めなかった」として返す)。
pub async fn read(ctx: &DraftCtx, deal_id: &str) -> NoteRead {
    read_picked(ctx, deal_id, Pick::Newest).await
}

/// `since` 以降の一番新しい商談メモを読む。それより古いメモしか無ければ中身を使わず、`too_old` に日を入れる
pub async fn read_since(ctx: &DraftCtx, deal_id: &str, since: NaiveDate) -> NoteRead {
    read_picked(ctx, deal_id, Pick::Since(since)).await
}

/// `held` (商談日) があれば、その日の商談のメモだけを使う (前の商談のメモを今回の材料にしない)。
pub async fn read_of(ctx: &DraftCtx, deal_id: &str, held: Option<NaiveDate>) -> NoteRead {
    read_picked(ctx, deal_id, held.map_or(Pick::Newest, Pick::On)).await
}

async fn read_picked(ctx: &DraftCtx, deal_id: &str, pick: Pick) -> NoteRead {
    let mut out = NoteRead::default();
    let hs = match ctx.hubspot() {
        Ok(hs) => hs,
        Err(_) => {
            out.failed = true;
            out.warnings
                .push("HubSpot の鍵が無いため、商談メモを読めませんでした".into());
            return out;
        }
    };
    let (refs, more) = match hs.list_associations("deals", deal_id, "notes").await {
        Ok(v) => v,
        Err(e) => {
            out.failed = true;
            out.warnings.push(format!(
                "商談メモを読めませんでした（{}）",
                DraftError::from(e).0
            ));
            return out;
        }
    };
    let mut ids: Vec<String> = refs.into_iter().map(|r| r.id).collect();
    ids.sort();
    ids.dedup();
    out.notes = ids.len();
    if ids.is_empty() {
        out.warnings.push("取引にメモがありません".into());
        return out;
    }
    if more {
        out.warnings
            .push("メモが 500 件以上あります。最初の 500 件だけ見ました".into());
    }
    let records = match hs.batch_read("notes", &ids, &NOTE_PROPS).await {
        Ok(v) => v,
        Err(e) => {
            out.failed = true;
            out.warnings.push(format!(
                "商談メモの本文を読めませんでした（{}）",
                DraftError::from(e).0
            ));
            return out;
        }
    };
    let mut memos: Vec<MeetingNote> = records.iter().filter_map(from_record).collect();
    out.memos = memos.len();
    if memos.is_empty() {
        out.warnings.push(format!(
            "取引にメモは {} 件ありますが、商談メモの形のものはありません",
            out.notes
        ));
        return out;
    }
    // 新しい順 (日時が読めないものは後ろ)
    memos.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.note_id.cmp(&a.note_id)));
    if let Pick::Since(since) = pick {
        let newest = memos.iter().filter_map(|m| m.meeting_at).max();
        memos.retain(|m| m.meeting_at.is_some_and(|d| d >= since));
        if memos.is_empty() {
            out.too_old = newest;
            out.warnings.push(match newest {
                Some(d) => format!(
                    "{} 年 {} 月の商談メモしかありません（{since} より前のため、中身は使っていません）",
                    d.year(),
                    d.month()
                ),
                None => "商談日の分からないメモしかありません（中身は使っていません）".into(),
            });
            return out;
        }
    }
    if let Pick::On(day) = pick {
        let newest = memos[0].meeting_at;
        memos.retain(|m| m.meeting_at == Some(day));
        if memos.is_empty() {
            out.warnings.push(match newest {
                Some(d) => format!(
                    "この商談（{day}）のメモはありません。ほかの商談のメモ（一番新しいものは {d}）はありますが、使っていません"
                ),
                None => format!(
                    "この商談（{day}）のメモはありません。商談日の分からないメモはありますが、使っていません"
                ),
            });
            return out;
        }
    }
    if memos.len() > 1 {
        let list: Vec<String> = memos
            .iter()
            .map(|m| format!("{}（ID {}）", m.at_text, m.note_id))
            .collect();
        out.warnings.push(format!(
            "商談メモが {} 件あります（{}）。最新の {} を使いました",
            memos.len(),
            list.join("、"),
            memos[0].origin()
        ));
    }
    let note = memos.remove(0);
    if note.shape == NoteShape::Old {
        out.warnings.push(old_reason(&note));
    }
    if note.meeting_at.is_none() {
        out.warnings.push(format!(
            "商談日時が読めませんでした（{}）。日付の基準は読んだ日になります",
            note.origin()
        ));
    }
    out.note = Some(note);
    out
}

fn old_reason(note: &MeetingNote) -> String {
    let mut why = Vec::new();
    if note.old_head {
        why.push("見出しが「担当」になっています".to_string());
    }
    if note.header.is_none() {
        why.push("見出し（商談日時）がありません".to_string());
    }
    if !note.missing.is_empty() {
        why.push(format!("読めなかった項目: {}", note.missing.join("、")));
    }
    format!(
        "古い版の形です（{}）。読めた項目だけ使います",
        why.join("／")
    )
}

fn from_record(rec: &HubSpotRecord) -> Option<MeetingNote> {
    let body = prop(rec, "hs_note_body")?;
    let at = prop(rec, "hs_timestamp")
        .and_then(parse_hubspot_time)
        .or_else(|| prop(rec, "hs_lastmodifieddate").and_then(parse_hubspot_time));
    parse_note(&rec.id, body, at)
}

/// メモの本文から商談メモを作る (取引を読まない)。商談メモでなければ `None`
pub fn parse_note(
    note_id: &str,
    body: &str,
    at: Option<DateTime<FixedOffset>>,
) -> Option<MeetingNote> {
    let parsed = parse_body(body)?;
    let at_text = at
        .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "日時不明".to_string());
    let meeting_at = parsed.meeting_at.or_else(|| at.map(|d| d.date_naive()));
    Some(MeetingNote {
        note_id: note_id.to_string(),
        at,
        at_text,
        meeting_at,
        header: parsed.header,
        host: parsed.host,
        customer: parsed.customer,
        fields: parsed.fields,
        shape: parsed.shape,
        missing: parsed.missing,
        old_head: parsed.old_head,
    })
}

/// 取引・メモの項目の値 (前後の空白を除いて、空でなければ Some)
pub fn prop<'a>(rec: &'a HubSpotRecord, name: &str) -> Option<&'a str> {
    rec.properties
        .get(name)
        .and_then(|v| v.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// ---------------------------------------------------------------------------
// 本文 → 段 2 の項目
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Parsed {
    header: Option<String>,
    meeting_at: Option<NaiveDate>,
    host: Option<String>,
    customer: Option<String>,
    fields: BTreeMap<&'static str, NoteField>,
    shape: NoteShape,
    /// 読めなかった項目名
    missing: Vec<&'static str>,
    old_head: bool,
}

/// 段 2 の JSON のキーと表示名 (見出しは除く)。表示名が長い順に並べる (前方一致で取り違えないため)
fn known_fields() -> &'static [(&'static str, &'static str, Kind)] {
    static SORTED: LazyLock<Vec<(&'static str, &'static str, Kind)>> = LazyLock::new(|| {
        let mut v: Vec<_> = FIELDS
            .iter()
            .filter(|(_, _, k)| *k != Kind::Head)
            .copied()
            .collect();
        v.sort_by(|a, b| b.1.chars().count().cmp(&a.1.chars().count()));
        v
    });
    &SORTED
}

/// 段 2 のキーの表示名
pub fn field_label(key: &str) -> &'static str {
    FIELDS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, l, _)| *l)
        .unwrap_or_default()
}

/// 読めなかった項目名 (段 2 の並び順)
fn missing_labels(fields: &BTreeMap<&'static str, NoteField>) -> Vec<&'static str> {
    FIELDS
        .iter()
        .filter(|(k, _, kind)| *kind != Kind::Head && !fields.contains_key(k))
        .map(|(_, l, _)| *l)
        .collect()
}

/// メモの本文が商談メモなら、段 2 の項目に直す。商談メモでなければ `None`
fn parse_body(body: &str) -> Option<Parsed> {
    let looks_html = body.contains("<p") || body.contains("<b") || body.contains("<br");
    let parsed = if looks_html {
        from_lines(&to_lines(body))?
    } else {
        from_json(body).or_else(|| from_lines(&to_lines(body)))?
    };
    let memo = !parsed.fields.is_empty()
        && (parsed.header.is_some() || parsed.shape == NoteShape::Json || parsed.fields.len() >= 3);
    memo.then_some(parsed)
}

/// 段 2 の JSON がそのまま入っているメモ
fn from_json(body: &str) -> Option<Parsed> {
    let v: Value = crate::deal_note::note::extract_json(body)?;
    let obj = v.as_object()?;
    let mut fields = BTreeMap::new();
    for &(key, label, kind) in known_fields() {
        let Some(value) = obj.get(key) else {
            continue;
        };
        let mut f = NoteField {
            key,
            label,
            ..Default::default()
        };
        match kind {
            Kind::Mark => {
                if let Some(m) = value.as_object() {
                    f.mark = norm_mark(&js_str(m.get("mark")));
                    f.text = js_str(m.get("naiyou")).trim().to_string();
                    let q = js_str(m.get("quote")).trim().to_string();
                    if !q.is_empty() {
                        f.quote = Some(q);
                    }
                } else {
                    f.text = js_str(Some(value)).trim().to_string();
                }
            }
            _ => f.text = js_str(Some(value)).trim().to_string(),
        }
        fields.insert(key, f);
    }
    if fields.is_empty() {
        return None;
    }
    let customer = js_str(obj.get("customer_name")).trim().to_string();
    let missing = missing_labels(&fields);
    Some(Parsed {
        header: None,
        meeting_at: None,
        host: None,
        customer: (!customer.is_empty()).then_some(customer),
        fields,
        shape: NoteShape::Json,
        missing,
        old_head: false,
    })
}

/// HTML (またはプレーンテキスト) の本文
fn from_lines(lines: &[String]) -> Option<Parsed> {
    let mut fields: BTreeMap<&'static str, NoteField> = BTreeMap::new();
    let mut header = None;
    let mut meeting_at = None;
    let mut host = None;
    let mut customer = None;
    let mut old_head = false;
    let mut current: Option<&'static str> = None;
    for line in lines {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // 脚注 (出所) に入ったら終わり
        if line.starts_with("出所") {
            break;
        }
        if let Some(rest) = line.strip_prefix("商談日時") {
            header = Some(line.to_string());
            for part in rest.split(['／', '/']) {
                let part = part.trim();
                if meeting_at.is_none() {
                    meeting_at = parse_meeting_date(part);
                }
                if let Some(h) = part.strip_prefix("Zoom主催") {
                    host = Some(h.trim().to_string());
                } else if let Some(h) = part.strip_prefix("担当") {
                    host = Some(h.trim().to_string());
                    old_head = true;
                } else if let Some(c) = part.strip_prefix("顧客") {
                    customer = Some(c.trim().to_string());
                }
            }
            current = None;
            continue;
        }
        // 同じ項目の 2 回目は、箇条書きの中の「人数：2名」などなので、いまの項目の続きとして読む
        if let Some((key, label, kind, rest)) =
            match_label(line).filter(|(key, ..)| !fields.contains_key(key))
        {
            let mut f = NoteField {
                key,
                label,
                ..Default::default()
            };
            if kind == Kind::Mark {
                let (mark, naiyou) = split_mark(rest);
                f.mark = mark;
                f.text = naiyou;
            } else {
                f.text = rest.trim().to_string();
            }
            fields.insert(key, f);
            current = Some(key);
            continue;
        }
        if line.starts_with('【') && line.ends_with('】') {
            current = None;
            continue;
        }
        // 項目の続き (箇条書きの 2 件目以降・引用)
        if let Some(f) = current.and_then(|k| fields.get_mut(k)) {
            let t = line.trim_matches(['　', ' ']);
            if t.starts_with('「') && t.ends_with('」') && t.chars().count() > 2 {
                f.quote = Some(
                    t.trim_start_matches('「')
                        .trim_end_matches('」')
                        .to_string(),
                );
            } else if !t.is_empty() {
                if !f.text.is_empty() {
                    f.text.push('／');
                }
                f.text.push_str(t);
            }
        }
    }
    if fields.is_empty() && header.is_none() {
        return None;
    }
    let missing = missing_labels(&fields);
    let shape = if old_head || header.is_none() || !missing.is_empty() {
        NoteShape::Old
    } else {
        NoteShape::New
    };
    Some(Parsed {
        header,
        meeting_at,
        host,
        customer,
        fields,
        shape,
        missing,
        old_head,
    })
}

/// 行頭の「表示名：」を探す
fn match_label(line: &str) -> Option<(&'static str, &'static str, Kind, &str)> {
    for &(key, label, kind) in known_fields() {
        if let Some(rest) = line.strip_prefix(label) {
            let rest = rest.trim_start_matches(['　', ' ']);
            if let Some(r) = rest.strip_prefix('：').or_else(|| rest.strip_prefix(':')) {
                return Some((key, label, kind, r));
            }
        }
    }
    None
}

/// 〇×の行を (判定, 内容) に分ける
fn split_mark(rest: &str) -> (Option<String>, String) {
    let t = rest.trim_start_matches(['　', ' ']);
    for (pat, mark) in [
        ("不明", "不明"),
        ("〇", "〇"),
        ("○", "〇"),
        ("×", "×"),
        ("✕", "×"),
        ("✖", "×"),
    ] {
        if let Some(r) = t.strip_prefix(pat) {
            let naiyou = r
                .trim_start_matches(['　', ' ', '—', '-', 'ー', '：', ':', '、'])
                .trim()
                .to_string();
            return (Some(mark.to_string()), naiyou);
        }
    }
    (None, t.trim().to_string())
}

fn norm_mark(raw: &str) -> Option<String> {
    match raw.trim() {
        "〇" | "○" => Some("〇".into()),
        "×" | "✕" | "✖" => Some("×".into()),
        "不明" => Some("不明".into()),
        _ => None,
    }
}

/// 見出しの「商談日時」の後ろ (`2026-12-09 10:00`)
fn parse_meeting_date(s: &str) -> Option<NaiveDate> {
    let t = s.trim();
    for fmt in [
        "%Y-%m-%d %H:%M",
        "%Y/%m/%d %H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(t, fmt) {
            return Some(dt.date());
        }
    }
    for fmt in ["%Y-%m-%d", "%Y/%m/%d", "%Y年%m月%d日"] {
        if let Ok(d) = NaiveDate::parse_from_str(t, fmt) {
            return Some(d);
        }
    }
    None
}

/// HTML を 1 行 1 項目の行にする (段落・箇条書き・改行で区切り、タグは外し、実体参照は戻す)
fn to_lines(body: &str) -> Vec<String> {
    let mut s = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(i) = rest.find('<') {
        s.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(j) = rest.find('>') else {
            break;
        };
        let tag = rest[1..j].trim_start_matches('/');
        let name = tag
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "br" | "p" | "li" | "ul" | "ol" | "div" | "hr" | "tr" | "table"
        ) {
            s.push('\n');
        }
        rest = &rest[j + 1..];
    }
    s.push_str(rest);
    html_escape::decode_html_entities(&s)
        .into_owned()
        .lines()
        .map(|l| l.trim().to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// 日付の文 → 日付
// ---------------------------------------------------------------------------

/// 日付の文を直した結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct When {
    pub date: Option<NaiveDate>,
    /// どう直したか / なぜ直せなかったか (人に見せる文)
    pub how: String,
}

static ABS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{4})\s*[年/-]\s*(\d{1,2})\s*[月/-]\s*(\d{1,2})\s*日?").unwrap()
});
static MD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(来年\s*の?\s*)?(\d{1,2})\s*月\s*(\d{1,2})\s*日").unwrap());
static MD_SLASH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(来年\s*の?\s*)?(\d{1,2})/(\d{1,2})").unwrap());
static M_EDGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(来年\s*の?\s*)?(\d{1,2})\s*月\s*(末|月初|頭|始め)").unwrap());
static MONTH_DAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(再来月|来月|翌月|今月)\s*の?\s*(\d{1,2})\s*日").unwrap());
static MONTH_EDGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(再来月|来月|翌月|今月)\s*の?\s*(末|月初|頭|始め)").unwrap());
static WEEKDAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        // 「来週、木曜」「来週（木曜）」「来週中の木曜」のように、間に読点・かっこ・助詞があっても週を先に読む
        r"(?:(再来週|さ来週|来々週|翌々週|来週|翌週|次週|次の週|今週)\s*(?:中|内|あたり|辺り|頃|ごろ|くらい|ぐらい)?[\s、,。・:(\[「のにはで]*)?(月|火|水|木|金|土|日)\s*曜\s*日?",
    )
    .unwrap()
});
/// 曜日と組にならずに残った週の言葉 (「来週以降の木曜」「先週木曜」「毎週木曜」「第3木曜」)
static LOOSE_WEEK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"週|第\s*[0-9一二三四五]").unwrap());
/// 読み方を決めていない相対の言葉。後ろの「来週」「来月」「来年」だけを読むと早い日になる
static UNREAD_RELATIVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"々来週|々来月|さ来月|々来年|再来年|さ来年").unwrap());
static HALF_YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"半年\s*(後|以内|まで)").unwrap());
static OFFSET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{1,3})\s*(日|週間|か月|ヶ月|カ月|ケ月|箇月|年)\s*(後|以内)").unwrap()
});
static REL_DAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(今日|本日|当日|明後日|明日)").unwrap());
/// 月の書かれていない「5日」(「5日間」「3日前」などは除く)
static BARE_DAY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d{1,2}\s*日(?:\s*(間|前|目|ほど|程))?").unwrap());
static MONTH_WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(再来月|来月|翌月|今月|\d{1,2}\s*月)").unwrap());
/// 時刻 (「10時〜11時」「14:00以降」など)。日付の幅と取り違えないように先に外す
static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:\d{1,2}\s*[~〜]\s*)?\d{1,2}(?::\d{2}|\s*時(?:半|\s*\d{1,2}\s*分)?)(?:\s*(?:~|〜|-|から|より|以降|以後|頃|ごろ|まで|くらい|ぐらい|前後|あたり|か))*",
    )
    .unwrap()
});
/// 日付のすぐ後ろにあると、1 日に決まらない言葉
static VAGUE_AFTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*(?:\([^)]{0,8}\))?\s*(?:の\s*)?(週|以降|以後|から|より|~|〜|あたり|辺り|頃|ごろ|前後|くらい|ぐらい|か|または|もしくは)",
    )
    .unwrap()
});

/// 文の中で見つかった日付 1 つ
struct Hit {
    /// 文の中の位置 (バイト)
    start: usize,
    end: usize,
    date: NaiveDate,
    how: String,
    kind: HitKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitKind {
    Day,
    /// 週の言葉と曜日の組 (「来週木曜」)
    WeekAndDay,
    /// 週の書かれていない曜日 (「12月17日 木曜」の「木曜」も)
    Weekday(Weekday),
    /// 今日・本日・当日
    Today,
}

/// 見つけた所を同じ長さの印で埋める (位置を変えずに、後の決まりが読み直さないように)
fn blank(text: &mut String, start: usize, end: usize) {
    text.replace_range(start..end, &"\u{1}".repeat(end - start));
}

fn scan(
    re: &Regex,
    text: &mut String,
    hits: &mut Vec<Hit>,
    read: impl Fn(&regex::Captures) -> Option<(NaiveDate, String, HitKind)>,
) {
    let before = text.clone();
    for c in re.captures_iter(&before) {
        let m = c.get(0).expect("全体");
        if let Some((date, how, kind)) = read(&c) {
            hits.push(Hit {
                start: m.start(),
                end: m.end(),
                date,
                how: format!("{how}{date}（{}）", weekday_ja(date)),
                kind,
            });
        }
        blank(text, m.start(), m.end());
    }
}

/// 文の中の日付を全部拾う。返り値は (見つかった日付, 拾った所を埋めた残りの文)
fn find_dates(s: &str, base: NaiveDate, base_label: &str) -> (Vec<Hit>, String) {
    let mut text = s.to_string();
    for m in TIME.find_iter(s) {
        blank(&mut text, m.start(), m.end());
    }
    let mut hits = Vec::new();
    let num = |c: &regex::Captures, i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
    let day = |date: Option<NaiveDate>, how: String| Some((date?, how, HitKind::Day));
    let counted = |c: &regex::Captures| format!("「{}」＝ {base_label} から数えて ", c[0].trim());
    let next_year = |c: &regex::Captures| c.get(1).is_some();
    let filled = |c: &regex::Captures, what: &str| {
        if next_year(c) {
            counted(c)
        } else {
            format!("{what}だけなので、{base_label} 以降でいちばん近い年を補って ")
        }
    };
    let month_of = |word: &str| {
        first_of_month(match word {
            "今月" => base,
            "再来月" => add_months(base, 2),
            _ => add_months(base, 1),
        })
    };

    scan(&ABS, &mut text, &mut hits, |c| {
        let year = c[1].parse().ok()?;
        day(
            NaiveDate::from_ymd_opt(year, num(c, 2)?, num(c, 3)?),
            "メモに書かれた日付 ".into(),
        )
    });
    for re in [&MD, &MD_SLASH] {
        scan(re, &mut text, &mut hits, |c| {
            let (m, d) = (num(c, 2)?, num(c, 3)?);
            let date = if next_year(c) {
                NaiveDate::from_ymd_opt(base.year() + 1, m, d)
            } else {
                infer_year(base, m, d)
            };
            day(date, filled(c, "月日"))
        });
    }
    scan(&M_EDGE, &mut text, &mut hits, |c| {
        let m = num(c, 2)?;
        let year = if next_year(c) {
            base.year() + 1
        } else {
            infer_month(base, m)?
        };
        let date = if &c[3] == "末" {
            last_day_of(year, m)
        } else {
            NaiveDate::from_ymd_opt(year, m, 1)
        };
        day(date, filled(c, "月"))
    });
    scan(&MONTH_DAY, &mut text, &mut hits, |c| {
        day(month_of(&c[1]).with_day(num(c, 2)?), counted(c))
    });
    scan(&MONTH_EDGE, &mut text, &mut hits, |c| {
        let first = month_of(&c[1]);
        let date = if &c[2] == "末" {
            last_day_of(first.year(), first.month())
        } else {
            Some(first)
        };
        day(date, counted(c))
    });
    scan(&WEEKDAY, &mut text, &mut hits, |c| {
        let wd = match &c[2] {
            "月" => Weekday::Mon,
            "火" => Weekday::Tue,
            "水" => Weekday::Wed,
            "木" => Weekday::Thu,
            "金" => Weekday::Fri,
            "土" => Weekday::Sat,
            _ => Weekday::Sun,
        };
        let wd_idx = i64::from(wd.num_days_from_monday());
        let base_idx = i64::from(base.weekday().num_days_from_monday());
        let Some(week) = c.get(1) else {
            let diff = match (wd_idx - base_idx).rem_euclid(7) {
                0 => 7,
                n => n,
            };
            return Some((
                base + Duration::days(diff),
                format!(
                    "曜日だけなので、{base_label} より後のいちばん近い{}曜は ",
                    &c[2]
                ),
                HitKind::Weekday(wd),
            ));
        };
        let offset = match week.as_str() {
            "今週" => 0,
            "再来週" | "さ来週" | "来々週" | "翌々週" => 14,
            _ => 7,
        };
        Some((
            base + Duration::days(offset + wd_idx - base_idx),
            format!(
                "「{}」＝ {base_label} の週（月曜始まり）から数えて ",
                c[0].trim()
            ),
            HitKind::WeekAndDay,
        ))
    });
    scan(&HALF_YEAR, &mut text, &mut hits, |c| {
        day(Some(add_months(base, 6)), counted(c))
    });
    scan(&OFFSET, &mut text, &mut hits, |c| {
        let n = num(c, 1)?;
        let date = match &c[2] {
            "日" => base + Duration::days(i64::from(n)),
            "週間" => base + Duration::days(i64::from(n) * 7),
            "年" => add_months(base, n * 12),
            _ => add_months(base, n),
        };
        day(Some(date), counted(c))
    });
    scan(&REL_DAY, &mut text, &mut hits, |c| {
        let (days, kind) = match &c[1] {
            "明日" => (1, HitKind::Day),
            "明後日" => (2, HitKind::Day),
            _ => (0, HitKind::Today),
        };
        Some((base + Duration::days(days), counted(c), kind))
    });
    (hits, text)
}

/// メモに書かれた日付の文を、基準の日 (`base_label` は「商談日 2026-12-09」など) から数えて日付に直す。
/// 1 つに決まらない文 (日付が 2 つ以上・「か」「〜」「あたり」「以降」など) は直さない (原文のまま出す)。
pub fn resolve_when(raw: &str, base: NaiveDate, base_label: &str) -> When {
    let s: String = raw.nfkc().collect();
    let s = s.trim();
    if s.is_empty() {
        return When {
            date: None,
            how: "メモに日付の文がありません".into(),
        };
    }
    let (mut hits, rest) = find_dates(s, base, base_label);
    let not = |why: &str| When {
        date: None,
        how: format!("日付に直せませんでした（{why}）"),
    };
    if UNREAD_RELATIVE.is_match(s) {
        return not("読み方を決めていない書き方です。日付を確かめてください");
    }
    // 「本日の御礼、来週木曜に再訪」の「本日」は、ほかに日付があれば数えない
    if hits.iter().any(|h| h.kind != HitKind::Today) {
        hits.retain(|h| h.kind != HitKind::Today);
    }
    // 「12月17日 木曜」の「木曜」は、日付と合っていれば数えない
    let mut days: Vec<NaiveDate> = hits
        .iter()
        .filter(|h| matches!(h.kind, HitKind::Day | HitKind::WeekAndDay))
        .map(|h| h.date)
        .collect();
    days.dedup();
    if let [d] = days[..] {
        hits.retain(|h| h.kind != HitKind::Weekday(d.weekday()));
    }
    let loose_month = MONTH_WORD.is_match(&rest);
    let Some(first) = hits.first() else {
        return not(if s.contains('週') {
            "週のどの日か書かれていません"
        } else if loose_month {
            "月のどの日か書かれていません"
        } else if has_bare_day(&rest) {
            "何月の日付か書かれていません"
        } else {
            "1 つに決まる日付が書かれていません"
        });
    };
    if hits.iter().any(|h| h.date != first.date) || has_bare_day(&rest) {
        return not("日付が 2 つ以上あり、1 つに決まりません");
    }
    // 週の言葉が曜日と組にならずに残っていれば、どの週か決まらない (いちばん近い曜日にしない)
    if !hits.iter().any(|h| h.kind == HitKind::Day) && LOOSE_WEEK.is_match(&rest) {
        return not("週と曜日の組が 1 つに決まりません。日付を確かめてください");
    }
    if loose_month {
        return not(if matches!(first.kind, HitKind::Weekday(_)) {
            "月と曜日が混ざっていて、どの日か特定できません"
        } else {
            "ほかの月も書かれていて、1 つに決まりません"
        });
    }
    let vague = hits.iter().any(|h| {
        VAGUE_AFTER.is_match(&rest[h.end..]) || rest[..h.start].trim_end().ends_with(['~', '〜'])
    });
    if vague {
        return not("幅のある書き方で、1 日に決まりません");
    }
    When {
        date: Some(first.date),
        how: first.how.clone(),
    }
}

fn has_bare_day(rest: &str) -> bool {
    BARE_DAY.captures_iter(rest).any(|c| c.get(1).is_none())
}

/// 相対の文を数える基準の日。商談日が読めていれば商談日、読めなければ読んだ日
pub fn date_base(note: &MeetingNote, read_on: NaiveDate) -> (NaiveDate, String) {
    match note.meeting_at {
        Some(d) => (d, format!("商談日 {d}")),
        None => (read_on, format!("読んだ日 {read_on}")),
    }
}

/// メモの原文・直した日付・読んだ日を 1 行にする (画面に出す文)
pub fn when_text(raw: &str, w: &When, read_on: NaiveDate) -> String {
    format!(
        "「{}」（メモの原文）／{}／読んだ日 {}",
        raw.trim(),
        w.how,
        read_on
    )
}

pub fn weekday_ja(d: NaiveDate) -> &'static str {
    match d.weekday() {
        Weekday::Mon => "月",
        Weekday::Tue => "火",
        Weekday::Wed => "水",
        Weekday::Thu => "木",
        Weekday::Fri => "金",
        Weekday::Sat => "土",
        Weekday::Sun => "日",
    }
}

fn first_of_month(d: NaiveDate) -> NaiveDate {
    d.with_day(1).unwrap_or(d)
}

fn last_day_of(year: i32, month: u32) -> Option<NaiveDate> {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    Some(next - Duration::days(1))
}

fn add_months(d: NaiveDate, n: u32) -> NaiveDate {
    let total = d.year() * 12 + (d.month() as i32 - 1) + n as i32;
    let (y, m) = (total.div_euclid(12), total.rem_euclid(12) + 1);
    let day = d
        .day()
        .min(last_day_of(y, m as u32).map(|x| x.day()).unwrap_or(28));
    NaiveDate::from_ymd_opt(y, m as u32, day).unwrap_or(d)
}

/// 月日だけの文に年を補う (基準の日の 45 日前より後になる、いちばん近い年)
fn infer_year(base: NaiveDate, month: u32, day: u32) -> Option<NaiveDate> {
    for y in [base.year(), base.year() + 1] {
        if let Some(date) = NaiveDate::from_ymd_opt(y, month, day) {
            if date >= base - Duration::days(45) {
                return Some(date);
            }
        }
    }
    None
}

fn infer_month(base: NaiveDate, month: u32) -> Option<i32> {
    let first = NaiveDate::from_ymd_opt(base.year(), month, 1)?;
    Some(if first >= base - Duration::days(45) {
        base.year()
    } else {
        base.year() + 1
    })
}

// ---------------------------------------------------------------------------
// メモと取引の値の照合 (どちらが正しいかは決めない)
// ---------------------------------------------------------------------------

/// 取引の値 (取引の項目をそのまま。空なら None)
#[derive(Debug, Clone, Copy, Default)]
pub struct DealValues<'a> {
    pub amount: Option<&'a str>,
    pub start: Option<&'a str>,
    pub period: Option<&'a str>,
}

static AMOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d[\d,]*(?:\.\d+)?)\s*(万)?\s*円").unwrap());
static PERIOD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)\s*(か月|ヶ月|カ月|ケ月|箇月|年)").unwrap());
static START_A: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:開始|スタート|キックオフ)[^、。／/\n]{0,12}?(\d{1,2})月(\d{1,2})日").unwrap()
});
static START_B: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\d{1,2})月(\d{1,2})日[^、。／/\n]{0,6}?(?:から|より|〜|~|開始|スタート)").unwrap()
});

/// 商談メモの「提案内容」と取引の値を比べた結果
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteCheck {
    /// 食い違い (両方の値を並べた文)
    pub diff: Vec<String>,
    /// 実際に比べた項目
    pub compared: Vec<&'static str>,
    /// 比べられなかった項目と、その理由
    pub skipped: Vec<(&'static str, &'static str)>,
}

impl NoteCheck {
    /// 取引の値と、メモから読み取れた値の数から、比べたかどうかを残す
    fn mark(&mut self, item: &'static str, deal_read: bool, found: usize) {
        match (deal_read, found) {
            (false, _) => self.skipped.push((item, "取引の値が空か、読み取れません")),
            (true, 0) => self
                .skipped
                .push((item, "商談メモの提案内容に書かれていないか、読み取れません")),
            _ => self.compared.push(item),
        }
    }
}

/// [`compare_note`] の食い違いだけ
pub fn note_vs_deal(note: &MeetingNote, deal: &DealValues<'_>) -> Vec<String> {
    compare_note(note, deal).diff
}

/// 商談メモの「提案内容」に書かれた金額・契約期間・開始日と、取引の値が食い違うときに両方を並べる。
/// 取引の値が空の項目は比べない (「抜け」は別に出す)。**どちらが正しいかは決めない**。
/// 比べていない項目を「食い違いなし」と読ませないため、比べた項目と比べられなかった項目も返す
pub fn compare_note(note: &MeetingNote, deal: &DealValues<'_>) -> NoteCheck {
    let norm: String = note.text("teian_naiyou").nfkc().collect();
    let mut check = NoteCheck::default();
    let mut out = Vec::new();

    let deal_amount = deal.amount.and_then(|a| a.trim().parse::<f64>().ok());
    let mut read = 0;
    if let Some(deal_amount) = deal_amount {
        let mut found: Vec<(String, f64)> = Vec::new();
        for c in AMOUNT.captures_iter(&norm) {
            let Ok(n) = c[1].replace(',', "").parse::<f64>() else {
                continue;
            };
            let yen = if c.get(2).is_some() { n * 10_000.0 } else { n };
            found.push((
                segment(&norm, c.get(0).map(|m| m.start()).unwrap_or(0)),
                yen,
            ));
        }
        read = found.len();
        if found.iter().any(|(_, y)| (y - deal_amount).abs() > 0.5) {
            let list: Vec<String> = found
                .iter()
                .map(|(seg, y)| format!("「{seg}」（{}）", yen_text(*y)))
                .collect();
            out.push(format!(
                "金額が違います: 商談メモの提案内容に {}、取引の金額は {} です。どちらが正しいか・月額か合計かは決めません",
                list.join("、"),
                yen_text(deal_amount)
            ));
        }
    }

    check.mark("金額", deal_amount.is_some(), read);

    let deal_period = deal.period.and_then(|p| p.trim().parse::<f64>().ok());
    let mut read = 0;
    if let Some(deal_period) = deal_period {
        let mut found: Vec<(String, f64)> = Vec::new();
        for c in PERIOD.captures_iter(&norm) {
            let Ok(n) = c[1].parse::<f64>() else {
                continue;
            };
            let months = if &c[2] == "年" { n * 12.0 } else { n };
            found.push((
                segment(&norm, c.get(0).map(|m| m.start()).unwrap_or(0)),
                months,
            ));
        }
        if let Some(i) = norm.find("半年") {
            found.push((segment(&norm, i), 6.0));
        }
        read = found.len();
        if found.iter().any(|(_, m)| (m - deal_period).abs() > 0.01) {
            let list: Vec<String> = found
                .iter()
                .map(|(seg, m)| format!("「{seg}」（{} か月）", trim_number(*m)))
                .collect();
            out.push(format!(
                "契約期間が違います: 商談メモの提案内容に {}、取引の契約期間は {} か月 です。どちらが正しいかは決めません",
                list.join("、"),
                trim_number(deal_period)
            ));
        }
    }

    check.mark("契約期間", deal_period.is_some(), read);

    let deal_start = deal
        .start
        .and_then(parse_hubspot_time)
        .map(|d| d.date_naive());
    let mut read = 0;
    if let Some(deal_start) = deal_start {
        let mut found: Vec<(String, u32, u32)> = Vec::new();
        for re in [&START_A, &START_B] {
            for c in re.captures_iter(&norm) {
                let (Ok(m), Ok(d)) = (c[1].parse::<u32>(), c[2].parse::<u32>()) else {
                    continue;
                };
                if found.iter().any(|(_, fm, fd)| *fm == m && *fd == d) {
                    continue;
                }
                found.push((
                    segment(&norm, c.get(0).map(|x| x.start()).unwrap_or(0)),
                    m,
                    d,
                ));
            }
        }
        read = found.len();
        if found
            .iter()
            .any(|(_, m, d)| *m != deal_start.month() || *d != deal_start.day())
        {
            let list: Vec<String> = found
                .iter()
                .map(|(seg, m, d)| format!("「{seg}」（{m}月{d}日）"))
                .collect();
            out.push(format!(
                "契約開始日が違います: 商談メモの提案内容に {}、取引の契約開始日は {} です。どちらが正しいかは決めません",
                list.join("、"),
                deal_start
            ));
        }
    }
    check.mark("契約開始日", deal_start.is_some(), read);
    check.diff = out;
    check
}

/// 金額の文の前後 (読点で区切った一節)
fn segment(text: &str, pos: usize) -> String {
    let before = &text[..pos];
    let start = before
        .rfind(['、', '。', '／', '/', '\n'])
        .map(|i| i + before[i..].chars().next().map(char::len_utf8).unwrap_or(1))
        .unwrap_or(0);
    let after = &text[pos..];
    let end = after
        .find(['、', '。', '／', '/', '\n'])
        .map(|i| pos + i)
        .unwrap_or(text.len());
    clip(&text[start..end], 40)
}

// ---------------------------------------------------------------------------
// 表示用の小さな道具
// ---------------------------------------------------------------------------

/// 長い文を短くする (画面に出す引用)
pub fn clip(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut out: String = t.chars().take(max).collect();
    out.push('…');
    out
}

/// 3 桁ごとにカンマ
fn with_commas(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// 金額の表示 (`240000` → `¥240,000`)。数値でなければそのまま
pub fn yen(raw: &str) -> String {
    let t = raw.trim();
    match t.parse::<f64>() {
        Ok(n) if n.is_finite() => yen_text(n),
        _ => t.to_string(),
    }
}

fn yen_text(n: f64) -> String {
    let rounded = n.round() as i64;
    if rounded < 0 {
        format!("-¥{}", with_commas(-rounded))
    } else {
        format!("¥{}", with_commas(rounded))
    }
}

/// 日付の項目の表示 (`2026-01-15T00:00:00Z` や UNIX ミリ秒も `2026-01-15` にする)
pub fn ymd(raw: &str) -> String {
    parse_hubspot_time(raw)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| raw.trim().to_string())
}

/// 契約期間の表示 (`12` → `12 か月`)
pub fn months(raw: &str) -> String {
    let t = raw.trim();
    match t.parse::<f64>() {
        Ok(n) if n.is_finite() => format!("{} か月", trim_number(n)),
        _ => t.to_string(),
    }
}

fn trim_number(n: f64) -> String {
    if (n - n.round()).abs() < 1e-9 {
        format!("{}", n.round() as i64)
    } else {
        format!("{n}")
    }
}

/// 取引の項目の表示名 (stage_rule_property_defs.json の写しから。無いものは内部名)
pub fn deal_prop_label(name: &str) -> String {
    static DEFS: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
        let mut map = BTreeMap::new();
        if let Ok(v) =
            serde_json::from_str::<Value>(include_str!("../../crm/stage_rule_property_defs.json"))
        {
            for p in v
                .get("deals")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let (Some(n), Some(l)) = (
                    p.get("name").and_then(Value::as_str),
                    p.get("label").and_then(Value::as_str),
                ) {
                    map.insert(n.to_string(), l.to_string());
                }
            }
        }
        map
    });
    DEFS.get(name).cloned().unwrap_or_else(|| name.to_string())
}

// ---------------------------------------------------------------------------
// 試験の足場 (偽 HubSpot)。値はすべて架空
// ---------------------------------------------------------------------------

#[cfg(test)]
pub mod test_support {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::{
        body::Body,
        extract::State,
        http::{Request, StatusCode},
        response::IntoResponse,
        routing::any,
        Json, Router,
    };
    use serde_json::{json, Value};

    use crate::hubspot::{ClientOptions, HubSpotClient};

    pub struct Fake {
        routes: HashMap<String, Value>,
        calls: Mutex<Vec<String>>,
    }

    impl Fake {
        /// 受け取ったパス (呼ばれた順)
        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    /// 偽 HubSpot を立てて、パス → 応答 の表を渡す。表に無いパスは 404
    pub async fn spawn(routes: Vec<(String, Value)>) -> (Arc<HubSpotClient>, Arc<Fake>) {
        let fake = Arc::new(Fake {
            routes: routes
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            calls: Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .fallback(any(
                |State(fake): State<Arc<Fake>>, req: Request<Body>| async move {
                    let path = req.uri().path().to_string();
                    fake.calls.lock().unwrap().push(path.clone());
                    match fake.routes.get(&path) {
                        // null は「読み取りに失敗した」扱い (500)
                        Some(Value::Null) => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({"status": "error"})),
                        )
                            .into_response(),
                        Some(v) => Json(v.clone()).into_response(),
                        None => (StatusCode::NOT_FOUND, Json(json!({"message": "no route"})))
                            .into_response(),
                    }
                },
            ))
            .with_state(fake.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let opts = ClientOptions {
            timeout: Duration::from_millis(500),
            max_retries: 0,
            retry_base_delay: Duration::from_millis(10),
            search_min_interval: Duration::from_millis(10),
            rate_limited_min_wait: Duration::from_millis(10),
        };
        let client = HubSpotClient::new("test-token".into(), &base, opts).unwrap();
        (Arc::new(client), fake)
    }

    /// 取引のメモの関連 (`/crm/v4/objects/deals/{id}/associations/notes`)
    pub fn notes_assoc(deal_id: &str, note_ids: &[&str]) -> (String, Value) {
        (
            format!("/crm/v4/objects/deals/{deal_id}/associations/notes"),
            json!({"results": note_ids.iter().map(|id| json!({"toObjectId": id, "associationTypes": []})).collect::<Vec<_>>()}),
        )
    }

    /// メモの本文 (`/crm/v3/objects/notes/batch/read`)。`notes` は (ID, 本文, hs_timestamp)
    pub fn notes_batch(notes: &[(&str, &str, &str)]) -> (String, Value) {
        (
            "/crm/v3/objects/notes/batch/read".to_string(),
            json!({"results": notes.iter().map(|(id, body, ts)| json!({"id": id, "properties": {"hs_note_body": body, "hs_timestamp": ts}})).collect::<Vec<_>>()}),
        )
    }

    /// 取引 1 件 (`/crm/v3/objects/deals/{id}`)
    pub fn deal(deal_id: &str, props: Value) -> (String, Value) {
        (
            format!("/crm/v3/objects/deals/{deal_id}"),
            json!({"id": deal_id, "properties": props}),
        )
    }

    /// パイプライン定義 (`/crm/v3/pipelines/deals`)。リクロジ受注管理_商談だけ
    pub fn deal_pipelines() -> (String, Value) {
        (
            "/crm/v3/pipelines/deals".to_string(),
            json!({"results": [{
                "id": "21724969",
                "label": "リクロジ受注管理_商談",
                "displayOrder": 0,
                "stages": [
                    {"id": "52035886", "label": "アポ日確定", "displayOrder": 0},
                    {"id": "52035888", "label": "Dヨミ：10％（担当者との価値合意）", "displayOrder": 1},
                    {"id": "52035889", "label": "Cヨミ：30％（決定者との価値合意）", "displayOrder": 2},
                    {"id": "52035890", "label": "Bヨミ：70％（決裁者との価値合意）", "displayOrder": 3},
                    {"id": "52035891", "label": "Aヨミ：90％（契約手続き中）", "displayOrder": 4}
                ]
            }]}),
        )
    }

    /// 取引に紐づくコンタクトのメール (`associations/contacts` と `contacts/batch/read`)
    pub fn contacts(deal_id: &str, emails: &[&str]) -> Vec<(String, Value)> {
        let ids: Vec<String> = (1..=emails.len()).map(|i| i.to_string()).collect();
        vec![
            (
                format!("/crm/v4/objects/deals/{deal_id}/associations/contacts"),
                json!({"results": ids.iter().map(|id| json!({"toObjectId": id, "associationTypes": []})).collect::<Vec<_>>()}),
            ),
            (
                "/crm/v3/objects/contacts/batch/read".to_string(),
                json!({"results": emails.iter().zip(ids.iter()).map(|(mail, id)| json!({"id": id, "properties": {"email": mail}})).collect::<Vec<_>>()}),
            ),
        ]
    }

    /// 取引に紐づく会社 (`associations/companies` と `companies/batch/read`)
    pub fn companies(deal_id: &str, names: &[&str]) -> Vec<(String, Value)> {
        let ids: Vec<String> = (1..=names.len()).map(|i| i.to_string()).collect();
        vec![
            (
                format!("/crm/v4/objects/deals/{deal_id}/associations/companies"),
                json!({"results": ids.iter().map(|id| json!({"toObjectId": id, "associationTypes": []})).collect::<Vec<_>>()}),
            ),
            (
                "/crm/v3/objects/companies/batch/read".to_string(),
                json!({"results": names.iter().zip(ids.iter()).map(|(name, id)| json!({"id": id, "properties": {"name": name}})).collect::<Vec<_>>()}),
            ),
        ]
    }

    /// 取引に紐づくものが 0 件
    pub fn none(path: String) -> (String, Value) {
        (path, json!({"results": []}))
    }

    /// 担当者 (`/crm/v3/owners/{id}`)
    pub fn owner(id: &str, last: &str, first: &str) -> (String, Value) {
        (
            format!("/crm/v3/owners/{id}"),
            json!({"id": id, "lastName": last, "firstName": first, "archived": false}),
        )
    }

    /// 読み取りに失敗させる (500)
    pub fn broken(path: String) -> (String, Value) {
        (path, Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{broken, notes_assoc, notes_batch, spawn};
    use super::*;
    use crate::deal_note::note::{render_note_html, NoteRow};
    use serde_json::{json, Map};

    /// 段 2 の JSON (架空の値)
    fn stage2() -> Map<String, Value> {
        json!({
            "tantousha": "先方太郎様(総務課長)",
            "shokushu": "物流管理",
            "ninzuu": "2名",
            "haikei": "欠員補充",
            "itsumade": "3月末までに",
            "saiyou_shuhou": "Indeed",
            "hankyou": "月1件ほど",
            "kadai": "応募の母数が足りない",
            "d_iine": {"mark": "〇", "naiyou": "提案に納得", "quote": "それなら任せたい"},
            "d_hiyou_ng_nashi": {"mark": "〇", "naiyou": "費用の話は出ていない", "quote": "予算は取れそう"},
            "c_kessai_flow": {"mark": "〇", "naiyou": "部長決裁", "quote": "部長が見ます"},
            "c_kessaisha": {"mark": "〇", "naiyou": "部長", "quote": "部長の決裁です"},
            "c_genjou": {"mark": "不明", "naiyou": "", "quote": ""},
            "c_kyougou": {"mark": "×", "naiyou": "他社の話が出た", "quote": "他社も見てる"},
            "next_datetime": "来週木曜10時",
            "next_action": "見積書を送って部長に説明する",
            "teian_naiyou": "月額30万円プラン、6か月契約",
            "kenen": "費用が高い",
            "ai_shokan": "決裁者まで話が進んだ",
            "customer_name": "株式会社サンプル物流"
        })
        .as_object()
        .unwrap()
        .clone()
    }

    /// 今の形のメモ (本番の書き出しと同じ関数で作る)
    fn new_html() -> String {
        render_note_html(
            &NoteRow {
                uuid: "uuid-1234-5678-90ab",
                start_jst: "2026-12-09T10:00:00+09:00",
                duration_min: 60,
                host_name: "担当1",
                vtt_chars: 12_345,
            },
            &stage2(),
            "高",
            "案内メールの会議ID",
            "MiniMax-M3",
            &[],
        )
    }

    #[test]
    fn 今の形のメモを段2の項目に直せる() {
        let p = parse_body(&new_html()).expect("商談メモ");
        assert_eq!(p.shape, NoteShape::New);
        assert!(p.missing.is_empty(), "{:?}", p.missing);
        assert_eq!(p.meeting_at, NaiveDate::from_ymd_opt(2026, 12, 9));
        assert_eq!(p.host.as_deref(), Some("担当1"));
        assert_eq!(p.customer.as_deref(), Some("株式会社サンプル物流"));
        assert_eq!(p.fields["shokushu"].text, "物流管理");
        assert_eq!(p.fields["teian_naiyou"].text, "月額30万円プラン、6か月契約");
        assert_eq!(p.fields["next_datetime"].text, "来週木曜10時");
        assert_eq!(p.fields["c_kessaisha"].mark.as_deref(), Some("〇"));
        assert_eq!(p.fields["c_kessaisha"].text, "部長");
        assert_eq!(
            p.fields["c_kessaisha"].quote.as_deref(),
            Some("部長の決裁です")
        );
        assert_eq!(p.fields["c_genjou"].mark.as_deref(), Some("不明"));
        assert_eq!(p.fields["c_kyougou"].mark.as_deref(), Some("×"));
    }

    #[test]
    fn 箇条書きの値は1つの項目にまとめられる() {
        let mut out = stage2();
        out.insert("kadai".into(), json!("応募が少ない／書類選考が重い"));
        let html = render_note_html(
            &NoteRow {
                uuid: "uuid-1234-5678-90ab",
                start_jst: "2026-12-09T10:00:00+09:00",
                duration_min: 60,
                host_name: "担当1",
                vtt_chars: 1,
            },
            &out,
            "高",
            "",
            "MiniMax-M3",
            &[],
        );
        let p = parse_body(&html).expect("商談メモ");
        assert_eq!(p.fields["kadai"].text, "応募が少ない／書類選考が重い");
    }

    #[test]
    fn 箇条書きの中の見出しに似た行で元の項目を上書きしない() {
        let html = new_html().replace(
            "月額30万円プラン、6か月契約",
            "月額30万円プラン</p><p>人数：5名分</p><p>6か月契約",
        );
        let p = parse_body(&html).expect("商談メモ");
        assert_eq!(p.fields["ninzuu"].text, "2名");
        assert_eq!(
            p.fields["teian_naiyou"].text,
            "月額30万円プラン／人数：5名分／6か月契約"
        );
    }

    #[test]
    fn 小数の万円を読む() {
        let mut out = stage2();
        out.insert("teian_naiyou".into(), json!("1.5万円のオプション"));
        let note = note_from(parse_body(&serde_json::to_string(&out).unwrap()).unwrap());
        let deal = |amount| DealValues {
            amount: Some(amount),
            ..Default::default()
        };
        assert!(note_vs_deal(&note, &deal("15000")).is_empty());
        let w = note_vs_deal(&note, &deal("50000"));
        assert!(w[0].contains("¥15,000"), "{w:?}");
    }

    #[tokio::test]
    async fn 別の日の商談のメモは使わない() {
        let routes = || {
            vec![
                notes_assoc("900", &["1"]),
                notes_batch(&[("1", &new_html(), "2026-12-09T01:00:00Z")]),
            ]
        };
        let (hs, _) = spawn(routes()).await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let r = read_of(&ctx, "900", NaiveDate::from_ymd_opt(2026, 12, 9)).await;
        assert!(r.note.is_some());
        let (hs, _) = spawn(routes()).await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let r = read_of(&ctx, "900", NaiveDate::from_ymd_opt(2026, 12, 14)).await;
        assert!(r.note.is_none() && !r.failed);
        assert!(
            r.warnings[0].contains("この商談（2026-12-14）のメモはありません")
                && r.warnings[0].contains("2026-12-09"),
            "{:?}",
            r.warnings
        );
    }

    #[test]
    fn 古い版の形を見分ける() {
        // 見出しが「担当」で、AI所感が無い
        let html = "<p><b>商談日時 2026-12-09 10:00／60分／担当 担当1／顧客 株式会社サンプル物流</b></p>\
<p><b>【商談先情報】</b></p><p>募集職種：物流管理</p><p>人数：2名</p><p>募集背景：欠員補充</p>\
<p>いつまでに採用したいか？：3月末までに</p><p>採用手法：Indeed</p><p>反響：月1件ほど</p><p>課題：応募の母数が足りない</p>\
<p><b>【Dヨミ項目】</b></p><p>担当者のいいね：<b>〇</b>　提案に納得</p><p>費用NGなし（担当者単位）：<b>〇</b></p>\
<p><b>【Cヨミ項目】</b></p><p>決済フロー明確（登場人物、手法、期間）：<b>〇</b></p><p>決裁者が明確：<b>〇</b></p>\
<p>現状施策の把握：<b>不明</b></p><p>新たなに検討してる競合情報：<b>×</b></p>\
<p><b>【次回アクション】</b></p><p>次回アクション日時：来週木曜10時</p><p>次回アクション内容：見積書を送る</p>\
<p><b>【商談後メモ】</b></p><p>提案内容：月額30万円プラン</p><p>懸念：費用が高い</p>\
<hr><p>出所: Zoom録画 2026-12-09 10:00</p>";
        let p = parse_body(html).expect("商談メモ");
        assert_eq!(p.shape, NoteShape::Old);
        assert!(p.old_head);
        assert_eq!(p.missing, vec!["担当者", "AI所感"]);
        assert_eq!(p.host.as_deref(), Some("担当1"));
        assert_eq!(p.fields["shokushu"].text, "物流管理");
        assert_eq!(p.fields["c_kessaisha"].mark.as_deref(), Some("〇"));
        let note = MeetingNote {
            note_id: "1".into(),
            at: None,
            at_text: "2026-12-09 10:00".into(),
            meeting_at: p.meeting_at,
            header: p.header.clone(),
            host: p.host.clone(),
            customer: p.customer.clone(),
            fields: p.fields.clone(),
            shape: p.shape,
            missing: p.missing.clone(),
            old_head: p.old_head,
        };
        let why = old_reason(&note);
        assert!(why.contains("担当"), "{why}");
        assert!(why.contains("AI所感"), "{why}");
    }

    #[test]
    fn プレーンテキストの古い形も読める() {
        let text = "\
【商談先情報】
担当者：先方太郎様
募集職種：物流管理
人数：2名
募集背景：欠員補充
いつまでに採用したいか？：3月末までに
採用手法：Indeed
反響：月1件ほど
課題：応募の母数が足りない

【Dヨミ項目】
担当者のいいね：〇 — 提案に納得
費用NGなし（担当者単位）：〇

【Cヨミ項目】
決済フロー明確（登場人物、手法、期間）：〇
決裁者が明確：〇
現状施策の把握：不明
新たなに検討してる競合情報：×

【次回アクション】
次回アクション日時：来週木曜10時
次回アクション内容：見積書を送る

【商談後メモ】
提案内容：月額30万円プラン
懸念：費用が高い
AI所感：決裁者まで話が進んだ";
        let p = parse_body(text).expect("商談メモ");
        assert_eq!(p.shape, NoteShape::Old);
        assert!(p.header.is_none());
        assert_eq!(p.fields["d_iine"].mark.as_deref(), Some("〇"));
        assert_eq!(p.fields["d_iine"].text, "提案に納得");
        assert_eq!(p.fields["ai_shokan"].text, "決裁者まで話が進んだ");
    }

    #[test]
    fn 段2のJSONがそのまま入っているメモも読める() {
        let body = serde_json::to_string(&stage2()).unwrap();
        let p = parse_body(&body).expect("商談メモ");
        assert_eq!(p.shape, NoteShape::Json);
        assert_eq!(p.fields["next_action"].text, "見積書を送って部長に説明する");
        assert_eq!(p.fields["d_hiyou_ng_nashi"].mark.as_deref(), Some("〇"));
        assert_eq!(p.customer.as_deref(), Some("株式会社サンプル物流"));
    }

    #[test]
    fn 商談メモでないメモは読まない() {
        assert!(parse_body("<p>申込書の下書きを作りました</p>").is_none());
        assert!(parse_body("<p>課題：人手不足</p><p>人数：3名</p>").is_none());
        assert!(parse_body("{\"other\": 1}").is_none());
    }

    #[test]
    fn 相対の文は商談日から数える() {
        let base = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap(); // 水曜
        let label = "商談日 2026-12-09";
        let d = |s: &str| resolve_when(s, base, label).date;
        assert_eq!(d("来週木曜10時"), NaiveDate::from_ymd_opt(2026, 12, 17));
        assert_eq!(d("再来週火曜"), NaiveDate::from_ymd_opt(2026, 12, 22));
        assert_eq!(d("今週金曜"), NaiveDate::from_ymd_opt(2026, 12, 11));
        assert_eq!(d("火曜"), NaiveDate::from_ymd_opt(2026, 12, 15));
        assert_eq!(d("明日"), NaiveDate::from_ymd_opt(2026, 12, 10));
        assert_eq!(d("明後日"), NaiveDate::from_ymd_opt(2026, 12, 11));
        assert_eq!(d("12月20日"), NaiveDate::from_ymd_opt(2026, 12, 20));
        assert_eq!(d("1月15日"), NaiveDate::from_ymd_opt(2027, 1, 15));
        assert_eq!(d("2026/12/25"), NaiveDate::from_ymd_opt(2026, 12, 25));
        assert_eq!(d("2026年12月25日"), NaiveDate::from_ymd_opt(2026, 12, 25));
        assert_eq!(d("来月15日"), NaiveDate::from_ymd_opt(2027, 1, 15));
        assert_eq!(d("来月末"), NaiveDate::from_ymd_opt(2027, 1, 31));
        assert_eq!(d("3月末"), NaiveDate::from_ymd_opt(2027, 3, 31));
        assert_eq!(d("3か月後"), NaiveDate::from_ymd_opt(2027, 3, 9));
        assert_eq!(d("半年以内"), NaiveDate::from_ymd_opt(2027, 6, 9));
        assert_eq!(d("2週間後"), NaiveDate::from_ymd_opt(2026, 12, 23));
        assert_eq!(d("来週の木曜10時"), NaiveDate::from_ymd_opt(2026, 12, 17));
        assert_eq!(d("再来週の火曜"), NaiveDate::from_ymd_opt(2026, 12, 22));
        assert_eq!(d("次週木曜"), NaiveDate::from_ymd_opt(2026, 12, 17));
        assert_eq!(d("再来月10日"), NaiveDate::from_ymd_opt(2027, 2, 10));
        assert_eq!(d("来年4月10日"), NaiveDate::from_ymd_opt(2027, 4, 10));
        // 時刻の幅・曜日の添え書き・同じ日の言い直しは 1 つに決まる
        for same in [
            "12月17日（木）10時〜11時",
            "12/17 木曜 14:00以降",
            "来週木曜（12/17）10時から",
            "本日の御礼。来週木曜10時",
        ] {
            assert_eq!(d(same), NaiveDate::from_ymd_opt(2026, 12, 17), "{same}");
        }
        // 週の言葉と曜日の間に読点・かっこ・助詞があっても、週を先に読む (レビュー PR772 の 2 回目)
        for next_week in [
            "来週、木曜10時",
            "来週（木曜）10時",
            "来週中、木曜10時に再訪",
            "来週 木曜日",
            "来週は木曜10時",
            "来週に、木曜の10時",
        ] {
            assert_eq!(
                d(next_week),
                NaiveDate::from_ymd_opt(2026, 12, 17),
                "{next_week}"
            );
        }
        for after_next in ["再来週、火曜14時", "再来週あたりの火曜", "翌々週の火曜"]
        {
            assert_eq!(
                d(after_next),
                NaiveDate::from_ymd_opt(2026, 12, 22),
                "{after_next}"
            );
        }
        // 1 つに決まらない文は直さない
        for vague in [
            "来週月曜か火曜",
            "12/15〜12/18の間",
            "1月22日か23日",
            "年明け4日に資料を提出し、5日までには回答",
            "5日まで",
            "来年2月に再度打ち合わせ。契約開始は3月が望ましく、3月頭から",
            "1月4日まで（資料送付）、1月29日（幹部会）",
            "12/15以降",
            "12月20日あたり",
            "12月20日(日)頃",
            "〜12/18",
            "12/14の週",
            "12月17日 金曜",
            "来週木曜、または1月",
            "来週以降の木曜",
            "先週木曜に送付済み",
            "第3木曜",
            "第三週の木曜",
            "毎週木曜",
            "木曜（来週）10時",
            "来週の水・木曜",
            "来週資料を送り、木曜に再訪",
            "来週木曜に送付、再来週に確認",
            "再々来週火曜",
            "さ来月10日",
            "再来年2月10日",
        ] {
            assert_eq!(d(vague), None, "{vague}");
        }
        assert_eq!(d("来週中"), None);
        assert_eq!(d("お盆明け"), None);
        assert_eq!(d("来月の火曜"), None);
        assert_eq!(d(""), None);
    }

    #[test]
    fn 原文と基準と読んだ日を必ず出す() {
        let base = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let read_on = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let w = resolve_when("来週木曜10時", base, "商談日 2026-12-09");
        let text = when_text("来週木曜10時", &w, read_on);
        assert_eq!(
            text,
            "「来週木曜10時」（メモの原文）／「来週木曜」＝ 商談日 2026-12-09 の週（月曜始まり）から数えて 2026-12-17（木）／読んだ日 2026-12-15"
        );
        let w = resolve_when("来週中", base, "商談日 2026-12-09");
        let text = when_text("来週中", &w, read_on);
        assert!(text.contains("「来週中」（メモの原文）"), "{text}");
        assert!(text.contains("日付に直せませんでした"), "{text}");
        assert!(text.contains("読んだ日 2026-12-15"), "{text}");
    }

    fn note_from(p: Parsed) -> MeetingNote {
        MeetingNote {
            note_id: "1".into(),
            at: None,
            at_text: "2026-12-09 10:00".into(),
            meeting_at: p.meeting_at,
            header: p.header,
            host: p.host,
            customer: p.customer,
            fields: p.fields,
            shape: p.shape,
            missing: p.missing,
            old_head: p.old_head,
        }
    }

    #[test]
    fn メモと取引の値が食い違うときは両方を出す() {
        let mut out = stage2();
        out.insert(
            "teian_naiyou".into(),
            json!("月額30万円プラン、6か月契約。契約開始は4月1日"),
        );
        let note = note_from(parse_body(&serde_json::to_string(&out).unwrap()).unwrap());
        let deal = DealValues {
            amount: Some("240000"),
            start: Some("2027-05-01"),
            period: Some("12"),
        };
        let w = note_vs_deal(&note, &deal);
        assert_eq!(w.len(), 3, "{w:?}");
        assert!(
            w[0].contains("¥300,000") && w[0].contains("¥240,000"),
            "{w:?}"
        );
        assert!(w[0].contains("決めません"));
        assert!(w[1].contains("6 か月") && w[1].contains("12 か月"), "{w:?}");
        assert!(
            w[2].contains("4月1日") && w[2].contains("2027-05-01"),
            "{w:?}"
        );

        // 同じなら何も出さない
        let same = DealValues {
            amount: Some("300000"),
            start: Some("2027-04-01"),
            period: Some("6"),
        };
        assert!(note_vs_deal(&note, &same).is_empty());

        // 取引の値が空なら比べない
        assert!(note_vs_deal(&note, &DealValues::default()).is_empty());
    }

    #[test]
    fn 開始日の文は開始と読めるものだけ比べる() {
        let mut out = stage2();
        out.insert(
            "teian_naiyou".into(),
            json!("月額30万円プラン。1月15日に初回MTG、2月20日に報告"),
        );
        let note = note_from(parse_body(&serde_json::to_string(&out).unwrap()).unwrap());
        let deal = DealValues {
            amount: Some("300000"),
            start: Some("2027-03-01"),
            period: None,
        };
        // 「1月15日」は開始の語が無く、2月20日は報告の日なので比べない
        assert!(note_vs_deal(&note, &deal).is_empty());

        let mut out = stage2();
        out.insert(
            "teian_naiyou".into(),
            json!("月額30万円プラン。契約開始は3月1日です"),
        );
        let note = note_from(parse_body(&serde_json::to_string(&out).unwrap()).unwrap());
        let other = DealValues {
            amount: Some("300000"),
            start: Some("2027-04-01"),
            period: None,
        };
        let w = note_vs_deal(&note, &other);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(
            w[0].contains("3月1日") && w[0].contains("2027-04-01"),
            "{w:?}"
        );
        // 同じ日なら出さない
        assert!(note_vs_deal(&note, &deal).is_empty());
    }

    #[tokio::test]
    async fn メモが無い取引は無いと出す() {
        let (hs, fake) = spawn(vec![notes_assoc("900", &[])]).await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let r = read(&ctx, "900").await;
        assert!(r.note.is_none());
        assert!(!r.failed);
        assert_eq!(r.warnings, vec!["取引にメモがありません".to_string()]);
        assert_eq!(fake.calls().len(), 1);
    }

    #[tokio::test]
    async fn 商談メモが無いメモは形が無いと出す() {
        let (hs, _) = spawn(vec![
            notes_assoc("900", &["1"]),
            notes_batch(&[(
                "1",
                "<p>申込書の下書きを作りました</p>",
                "2026-12-09T01:00:00Z",
            )]),
        ])
        .await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let r = read(&ctx, "900").await;
        assert!(r.note.is_none());
        assert_eq!(r.notes, 1);
        assert_eq!(r.memos, 0);
        assert!(r.warnings[0].contains("商談メモの形のものはありません"));
    }

    #[tokio::test]
    async fn メモが複数あるときは最新を使い全部のdatetimeを出す() {
        let old = "<p><b>商談日時 2026-11-11 15:00／45分／Zoom主催 担当2／顧客 株式会社サンプル物流</b></p>\
<p><b>【商談先情報】</b></p><p>募集職種：営業</p><p>人数：1名</p><p>募集背景：増員</p>\
<p>いつまでに採用したいか？：年明け</p><p>採用手法：Indeed</p><p>反響：なし</p><p>課題：認知が低い</p>\
<p><b>【Dヨミ項目】</b></p><p>担当者のいいね：<b>不明</b></p><p>費用NGなし（担当者単位）：<b>不明</b></p>\
<p><b>【Cヨミ項目】</b></p><p>決済フロー明確（登場人物、手法、期間）：<b>不明</b></p><p>決裁者が明確：<b>不明</b></p>\
<p>現状施策の把握：<b>不明</b></p><p>新たなに検討してる競合情報：<b>不明</b></p>\
<p><b>【次回アクション】</b></p><p>次回アクション日時：年明け</p><p>次回アクション内容：再訪</p>\
<p><b>【商談後メモ】</b></p><p>提案内容：月額20万円</p><p>懸念：時期が先</p><p>AI所感：温度感が低い</p>";
        let (hs, _) = spawn(vec![
            notes_assoc("900", &["1", "2", "3"]),
            notes_batch(&[
                ("1", &new_html(), "2026-12-09T01:00:00Z"),
                ("2", old, "2026-11-11T06:00:00Z"),
                ("3", "<p>ほかのメモ</p>", "2026-12-20T06:00:00Z"),
            ]),
        ])
        .await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let r = read(&ctx, "900").await;
        let note = r.note.expect("商談メモ");
        assert_eq!(note.note_id, "1");
        assert_eq!(note.at_text, "2026-12-09 10:00");
        assert_eq!(r.notes, 3);
        assert_eq!(r.memos, 2);
        let w = r.warnings.join("／");
        assert!(w.contains("商談メモが 2 件あります"), "{w}");
        assert!(w.contains("2026-12-09 10:00（ID 1）"), "{w}");
        assert!(w.contains("2026-11-11 15:00（ID 2）"), "{w}");
        assert!(
            w.contains("最新の 商談メモ 2026-12-09 10:00（HubSpot のメモ ID 1） を使いました"),
            "{w}"
        );
    }

    #[tokio::test]
    async fn 読めなかったときは読めなかったと出す() {
        let (hs, _) = spawn(vec![broken(
            "/crm/v4/objects/deals/900/associations/notes".to_string(),
        )])
        .await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let r = read(&ctx, "900").await;
        assert!(r.note.is_none());
        assert!(r.failed);
        assert!(
            r.warnings[0].contains("商談メモを読めませんでした"),
            "{:?}",
            r.warnings
        );
    }

    #[tokio::test]
    async fn 鍵が無ければ読めなかったと出す() {
        let ctx = DraftCtx::for_test(None, None);
        let r = read(&ctx, "900").await;
        assert!(r.failed);
        assert!(r.warnings[0].contains("鍵が無いため"));
    }

    #[tokio::test]
    async fn 古い版の形は警告に出す() {
        let old = "<p><b>商談日時 2026-12-09 10:00／60分／担当 担当1／顧客 株式会社サンプル物流</b></p>\
<p>募集職種：物流管理</p><p>人数：2名</p><p>募集背景：欠員補充</p><p>いつまでに採用したいか？：3月末までに</p>\
<p>採用手法：Indeed</p><p>反響：月1件ほど</p><p>課題：応募の母数が足りない</p>\
<p>担当者のいいね：<b>〇</b></p><p>費用NGなし（担当者単位）：<b>〇</b></p>\
<p>決済フロー明確（登場人物、手法、期間）：<b>〇</b></p><p>決裁者が明確：<b>〇</b></p>\
<p>現状施策の把握：<b>不明</b></p><p>新たなに検討してる競合情報：<b>不明</b></p>\
<p>次回アクション日時：来週木曜10時</p><p>次回アクション内容：見積書を送る</p>\
<p>提案内容：月額30万円プラン</p><p>懸念：費用が高い</p><p>AI所感：決裁者まで話が進んだ</p>";
        let (hs, _) = spawn(vec![
            notes_assoc("900", &["1"]),
            notes_batch(&[("1", old, "2026-12-09T01:00:00Z")]),
        ])
        .await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let r = read(&ctx, "900").await;
        let note = r.note.expect("商談メモ");
        assert_eq!(note.shape, NoteShape::Old);
        assert!(
            r.warnings.iter().any(|w| w.contains("古い版の形です")),
            "{:?}",
            r.warnings
        );
    }

    #[test]
    fn 表示の道具() {
        assert_eq!(yen("240000"), "¥240,000");
        assert_eq!(yen("240000.4"), "¥240,000");
        assert_eq!(yen("-1500"), "-¥1,500");
        assert_eq!(yen("多い"), "多い");
        assert_eq!(ymd("2027-01-15T00:00:00Z"), "2027-01-15");
        assert_eq!(ymd("2027-01-15"), "2027-01-15");
        assert_eq!(months("12"), "12 か月");
        assert_eq!(months("1.5"), "1.5 か月");
        assert_eq!(clip(" あいうえお ", 3), "あいう…");
        assert_eq!(deal_prop_label("contract_start_date"), "契約開始日");
        assert_eq!(deal_prop_label("zz_unknown"), "zz_unknown");
    }
}
