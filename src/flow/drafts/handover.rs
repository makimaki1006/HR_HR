//! 2-7 引き継ぎの 4 行の下書き。
//!
//! CS の担当が決まったら (J18)、FS が CS に渡す引き継ぎを商談メモから先に作る。
//! 同じ 4 行を CS の行 (J17b・J19・J19b) でも見せるので、FS が Slack に貼らなくても届く (D169)。
//! 4 行 = 求人の中身・プランと金額・契約開始日・困りごと。これに「約束したこと」を添える。
//! プラン・金額・契約開始日・契約期間は **取引の値** を使う。商談メモの「提案内容」に違う数字・日付が
//! 書かれていれば両方を warnings に並べる (どちらが正しいかは決めない)。
//!
//! **AI は呼ばない**。Slack にも送らない (FS が貼る)。メモの中の文は材料として読むだけ。

use chrono::Duration;
use serde_json::{json, Value};

use super::apo_handover::read_owner_label;
use super::meeting_followup::meeting_note::{
    self, date_base, field_label, months, note_vs_deal, prop, resolve_when, when_text, yen, ymd,
    DealValues, When,
};
use super::settings::{check_text, fill, SettingSpec};
use super::*;
use crate::flow::detect::parse_hubspot_time;
use crate::flow::FlowObjectType;

pub static DRAFTER: Handover = Handover;

/// 取引から読む項目 (内部名は `crm::stage_rule_property_defs.json` で確かめたもの)
const DEAL_PROPS: [&str; 7] = [
    "dealname",
    "company_name",
    "contract_plan",
    "amount",
    "contract_start_date",
    "contract_period",
    "consultant",
];

/// メモの項目のうち、空だと「記載なし」になるもの
const NOTE_KEYS: [&str; 8] = [
    "shokushu",
    "ninzuu",
    "haikei",
    "itsumade",
    "saiyou_shuhou",
    "hankyou",
    "kadai",
    "next_action",
];

/// 契約開始日からこの日数を超えて前の商談メモは使わない (D132。2027-01-03 のオーナーの答えで 180 日から変更)
const NOTE_DAYS: i64 = 90;

const EMPTY: &str = "（記載なし）";
/// 商談メモが無い・読めなかったときに、メモから入れる所に出す文
const NO_NOTE: &str = "（商談メモなし）";
const UNREAD: &str = "（商談メモを読めませんでした）";
const OLD_NOTE: &str = "（新しい商談メモなし）";

const DEFAULT_TEMPLATE: &str = "【引き継ぎ】{取引名}\n\
1. 求人の中身：{職種}／{人数}／{募集背景}／{いつまで}／{採用手法}／{反響}\n\
2. プランと金額：{プラン}／{金額}\n\
3. 契約開始日：{契約開始日}\n\
4. 困りごと：{困りごと}\n\
約束したこと：{約束したこと}";

static TEMPLATE: SettingSpec = SettingSpec {
    key: "handover.template",
    label: "引き継ぎの文面",
    default: || json!(DEFAULT_TEMPLATE),
    check: check_text,
};

pub struct Handover;

impl Drafter for Handover {
    fn id(&self) -> &'static str {
        "handover"
    }
    fn label(&self) -> &'static str {
        "引き継ぎの 4 行"
    }
    fn junctions(&self) -> &'static [&'static str] {
        // J17b・J19〜J19e: コンサル担当の行でもそのまま読めるようにする (D169)。
        // 商談メモの中身なので、見せるのは今までどおり担当と管理者だけ (`audience` は既定のまま)
        &["J17b", "J18", "J19e", "J19d", "J19", "J19b"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&TEMPLATE]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            if task.object_type != FlowObjectType::Deal || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            let read_on = ctx.now.date_naive();
            let deal = ctx
                .hubspot()?
                .get_object("deals", &task.object_id, &DEAL_PROPS)
                .await?;
            let start = prop(&deal, "contract_start_date");
            // 契約開始日の 90 日前より古いメモは使わない (D132)。契約開始日が無ければ今日から数える
            let since = start
                .and_then(parse_hubspot_time)
                .map_or(read_on, |t| t.date_naive())
                - Duration::days(NOTE_DAYS);
            let read = meeting_note::read_since(ctx, &task.object_id, since).await;
            // メモが無い・読めなかったときも、取引の値の行は出す (メモの所は推測で埋めない)
            let note = read.note.as_ref();
            let empty = match note {
                Some(_) => EMPTY,
                None if read.failed => UNREAD,
                None if read.too_old.is_some() => OLD_NOTE,
                None => NO_NOTE,
            };
            let note_text = |key: &str| note.map(|n| n.text(key).trim()).unwrap_or_default();
            let url = safe_url(&task.hubspot_url);
            let mut warnings = read.warnings.clone();

            // --- 取引の値
            let plan = prop(&deal, "contract_plan");
            let amount = prop(&deal, "amount");
            let period = prop(&deal, "contract_period");
            for (label, value) in [("プラン", plan), ("金額", amount), ("契約開始日", start)]
            {
                if value.is_none() {
                    warnings.push(format!("取引の{label}が空です"));
                }
            }
            let consultant = match prop(&deal, "consultant") {
                None => {
                    warnings.push("コンサル担当（取引の項目 consultant）が空です".into());
                    None
                }
                Some(id) => match read_owner_label(ctx.hubspot()?, id).await {
                    Ok(name) => Some(name.unwrap_or_else(|| format!("ID {id}"))),
                    Err(e) => {
                        warnings.push(format!("コンサル担当の名前を読めませんでした（{}）", e.0));
                        Some(format!("ID {id}"))
                    }
                },
            };

            // --- いつまで・次回 (相対の文は商談日から数える)
            let (base, base_label) = match note {
                Some(n) => date_base(n, read_on),
                None => (read_on, String::new()),
            };
            let raw_itsumade = note_text("itsumade");
            let itsumade = resolve_when(raw_itsumade, base, &base_label);
            let raw_next = note_text("next_datetime");
            let next = resolve_when(raw_next, base, &base_label);

            if let Some(note) = note {
                for key in NOTE_KEYS {
                    if note_text(key).is_empty() {
                        warnings.push(format!("商談メモの「{}」が空です", field_label(key)));
                    }
                }
                warnings.extend(note_vs_deal(
                    note,
                    &DealValues {
                        amount,
                        start,
                        period,
                    },
                ));
            }

            // --- 4 行 + 約束したこと
            let deal_name = prop(&deal, "dealname")
                .unwrap_or(task.title.as_str())
                .to_string();
            let text = |key: &str| {
                let t = note_text(key);
                if t.is_empty() {
                    empty.to_string()
                } else {
                    t.to_string()
                }
            };
            let shokushu = text("shokushu");
            let ninzuu = text("ninzuu");
            let haikei = text("haikei");
            let saiyou = text("saiyou_shuhou");
            let hankyou = text("hankyou");
            let kadai = text("kadai");
            let itsumade_body = body_date(raw_itsumade, &itsumade).unwrap_or_else(|| empty.into());
            let next_body = body_date(raw_next, &next);
            let plan_s = plan.map(str::to_string).unwrap_or_else(|| EMPTY.into());
            let amount_s = amount.map(yen).unwrap_or_else(|| EMPTY.into());
            let start_s = start.map(ymd).unwrap_or_else(|| EMPTY.into());
            let next_action = note_text("next_action");
            let yakusoku = match next_body {
                _ if next_action.is_empty() => empty.to_string(),
                None => next_action.to_string(),
                Some(next) => format!("{next_action}（次回 {next}）"),
            };
            let values: Vec<(&str, &str)> = vec![
                ("取引名", &deal_name),
                ("職種", &shokushu),
                ("人数", &ninzuu),
                ("募集背景", &haikei),
                ("いつまで", &itsumade_body),
                ("採用手法", &saiyou),
                ("反響", &hankyou),
                ("プラン", &plan_s),
                ("金額", &amount_s),
                ("契約開始日", &start_s),
                ("困りごと", &kadai),
                ("約束したこと", &yakusoku),
            ];
            let tmpl = ctx.setting(&TEMPLATE);
            // そのまま貼れるように、出典と読んだ日は本文に入れない (根拠の欄に出す)
            let body = fill(tmpl.as_str().unwrap_or(DEFAULT_TEMPLATE), &values);

            let date_field = |label: &str, raw: &str, when: &When| FlowDraftField {
                label: label.to_string(),
                current: (!raw.trim().is_empty()).then(|| raw.trim().to_string()),
                proposed: when.date.map(|d| d.to_string()),
                source: if raw.trim().is_empty() {
                    "商談メモに日付の文がありません".to_string()
                } else {
                    when_text(raw, when, read_on)
                },
            };
            let mut sources = note.map(|n| n.sources(url, &NOTE_KEYS)).unwrap_or_default();
            sources.push(FlowDraftSource {
                label: "取引（HubSpot）".into(),
                url: url.map(str::to_string),
                at: Some(format!("読んだ日 {read_on}")),
                ..Default::default()
            });

            // 初回 MTG の準備の行では、求人の初稿に渡す欄も別に出す (A24)
            let job_fields = ["J19d", "J19", "J19b"]
                .contains(&task.junction.as_str())
                .then(|| {
                    job_fields_draft(
                        note.map(|n| (n.text("shokushu"), n.text("ninzuu"), n.text("itsumade"))),
                        &body,
                    )
                });

            let mut out = vec![FlowDraft {
                id: "handover".into(),
                kind: FlowDraftKind::Doc,
                title: match note {
                    Some(n) => format!("引き継ぎの 4 行（{}）", n.at_text),
                    None => "引き継ぎの 4 行（取引の値だけ）".into(),
                },
                body_text: Some(body),
                fields: vec![
                    FlowDraftField {
                        label: "引き継ぎ先（コンサル担当）".into(),
                        current: consultant,
                        proposed: None,
                        source: "取引の項目 consultant".into(),
                    },
                    date_field("いつまでの日付", raw_itsumade, &itsumade),
                    date_field("次回の日付", raw_next, &next),
                    FlowDraftField {
                        label: "契約期間".into(),
                        current: period.map(months),
                        proposed: None,
                        source: "取引の項目 contract_period".into(),
                    },
                ],
                sources,
                warnings,
                ..Default::default()
            }];
            out.extend(job_fields);
            Ok(out)
        })
    }
}

/// 初稿に渡す欄。求人に使う欄 (職種・人数・時期は、商談メモから確かなものだけを取り出す。取り出せなければ空) と、
/// 引き継ぎの全文 (D316。2027-01-03 のオーナーの答えで、求人に使う欄だけから変更)。
/// 全文には契約の金額・困りごと・約束も入る。できた文に混ざっていないかは、初稿の検査と人が見る
fn job_fields_draft(note: Option<(&str, &str, &str)>, full: &str) -> FlowDraft {
    use crate::job_gen::auto::{HANDOVER_ALL, HANDOVER_FIELDS};
    let (shokushu, ninzuu, itsumade) = note.unwrap_or(("", "", ""));
    let clean = |v: &str| {
        let v = v.trim();
        (!v.is_empty() && v != EMPTY).then(|| v.to_string())
    };
    let (job, sensitive) = job_name(shokushu);
    let picked = |label: &str| -> Option<(Option<String>, &'static str, Option<String>)> {
        match label {
            "職種" => Some((job.clone(), "商談メモの「職種」", clean(shokushu))),
            "募集の人数" => Some((headcount(ninzuu), "商談メモの「人数」", clean(ninzuu))),
            "入社の希望の時期" => Some((
                hire_month(itsumade),
                "商談メモの「いつまでに採用したいか」",
                clean(itsumade),
            )),
            _ => None,
        }
    };
    let mut fields: Vec<FlowDraftField> = HANDOVER_FIELDS
        .iter()
        .map(|label| match picked(label) {
            Some((value, from, raw)) => FlowDraftField {
                label: (*label).to_string(),
                current: value.clone(),
                proposed: None,
                source: match (raw, value) {
                    (None, _) => format!("{from}は空です"),
                    (Some(raw), Some(_)) => format!("{from}「{raw}」から取り出しました"),
                    (Some(raw), None) => format!("{from}「{raw}」から取り出せませんでした"),
                },
            },
            None => FlowDraftField {
                label: (*label).to_string(),
                current: None,
                proposed: None,
                source: "引き継ぎにありません".into(),
            },
        })
        .collect();
    let body = fields
        .iter()
        .filter_map(|f| f.current.as_ref().map(|v| format!("{}：{v}", f.label)))
        .collect::<Vec<_>>()
        .join("\n");
    fields.push(FlowDraftField {
        label: HANDOVER_ALL.into(),
        current: Some(full.to_string()),
        proposed: None,
        source: "上の「引き継ぎの 4 行」".into(),
    });
    let mut warnings = vec![
        "引き継ぎの全文も AI に渡します（契約の金額・プラン・困りごと・約束も入ります）。できた文に混ざっていないか確かめてください。"
            .to_string(),
    ];
    if sensitive {
        warnings.push("商談メモの職種の欄に、性別・年齢や募集の背景が書かれていました。性別や年齢は求人に書けません。".into());
    }
    if job.is_none() && clean(shokushu).is_some() {
        warnings.push("商談メモの職種の欄から、職種名だけを取り出せませんでした。根拠を見て、職種名を入れてください。".into());
    }
    if body.is_empty() {
        warnings.push("商談メモに、求人に使う欄の記載がありません。".into());
    }
    FlowDraft {
        id: "job_fields".into(),
        kind: FlowDraftKind::Doc,
        title: "初稿に渡す欄".into(),
        body_text: Some(body),
        fields,
        warnings,
        ..Default::default()
    }
}

/// 職種の欄から職種名だけを取り出す。(職種名, 性別・年齢・背景が混ざっていたか)
/// 当てにいかず、確かなものだけを残す: かっこの中と、読点・空白の後ろは渡さない。
/// 職種名だけが残らなければ空にして、人に入れてもらう (元の言い回しは根拠に出る)
fn job_name(raw: &str) -> (Option<String>, bool) {
    const BACKGROUND: [&str; 8] = [
        "募集背景",
        "欠員",
        "退職",
        "ターゲット",
        "年齢",
        "希望",
        "意向",
        "発言",
    ];
    let mixed = |t: &str| {
        crate::job_gen::auto::age_or_gender(t).is_some() || BACKGROUND.iter().any(|w| t.contains(w))
    };
    let sensitive = mixed(raw);
    let mut kept = Vec::new();
    // 職種名として読める先頭の部分だけを使う。見出し・文・連絡先などが出たら、そこで止める
    // (古い形のメモでは、職種の欄にメモの残りが続いている)
    for seg in raw.split(['／', '/', '\n']) {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        let structural = seg.contains(['：', ':', '。', '「', '」', '@', '＠', '※'])
            || seg.starts_with(|c: char| {
                c.is_ascii_digit() || "０１２３４５６７８９①②③④⑤⑥⑦⑧⑨＜<・（(".contains(c)
            });
        if structural || kept.len() >= 4 {
            break;
        }
        // かっこ・読点・空白から後ろは渡さない (「倉庫作業（Indeed で応募なし）」「現場監督、人手不足で急ぎ」)
        let name = seg
            .split(['（', '(', '、', '，', ',', ' ', '　'])
            .next()
            .unwrap_or("")
            .trim();
        let plain = !name.is_empty()
            && name.chars().count() <= 30
            && !mixed(name)
            && !name.chars().any(|c| {
                c.is_ascii_digit() || ('０'..='９').contains(&c) || "!?！？。「」）)".contains(c)
            });
        if !plain {
            // 職種名として読めない部分が混ざった欄は、全部を空にする
            return (None, sensitive);
        }
        kept.push(name.to_string());
    }
    ((!kept.is_empty()).then(|| kept.join("／")), sensitive)
}

/// 漢数字と数字を数にする (十の位まで)
fn number(t: &str) -> Option<u32> {
    let t: String = t
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            _ => c,
        })
        .collect();
    if let Ok(n) = t.parse() {
        return Some(n);
    }
    let digit = |c: char| {
        "一二三四五六七八九"
            .chars()
            .position(|d| d == c)
            .map(|i| i as u32 + 1)
    };
    let chars: Vec<char> = t.chars().collect();
    match chars.as_slice() {
        ['十'] => Some(10),
        [c] => digit(*c),
        ['十', b] => Some(10 + digit(*b)?),
        [a, '十'] => Some(digit(*a)? * 10),
        [a, '十', b] => Some(digit(*a)? * 10 + digit(*b)?),
        _ => None,
    }
}

/// 数の書き方 (数字・漢数字) を全部拾う
fn numbers_in(raw: &str) -> usize {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"[0-9０-９]+|[一二三四五六七八九十]+").expect("regex")
    });
    RE.find_iter(raw).count()
}

/// 人数の欄から数だけを取り出す (「1〜2名」「5名」)。確かなものだけを埋める:
/// 数が 2 つ以上ある (「東京2名、大阪3名」「現在10名、あと2名」「2、3名」) ・「各」「ずつ」は空
fn headcount(raw: &str) -> Option<String> {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"([0-9０-９]+|[一二三四五六七八九十]+)\s*(?:[〜~～\-－]\s*([0-9０-９]+|[一二三四五六七八九十]+))?\s*(?:名|人)",
        )
        .expect("regex")
    });
    if raw.contains("ずつ") || raw.contains('各') {
        return None;
    }
    let mut found = RE.captures_iter(raw);
    let c = found.next()?;
    let used = if c.get(2).is_some() { 2 } else { 1 };
    if found.next().is_some() || numbers_in(raw) != used {
        return None;
    }
    let a = number(&c[1])?;
    match c.get(2).and_then(|m| number(m.as_str())) {
        Some(b) if b > a => Some(format!("{a}〜{b}名")),
        Some(_) => None,
        None => Some(format!("{a}名")),
    }
}

/// 時期の欄から年月だけを取り出す (「2027年4月入社」)。年 (4 桁) と月の両方が書いてあるときだけ埋める。
/// 「来年4月」「4月」「28年4月」「令和9年4月」、月が 2 つ以上ある書き方は空にする
fn hire_month(raw: &str) -> Option<String> {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(^|[^0-9])([0-9]{4})\s*年\s*([0-9]{1,2})\s*月").expect("regex")
    });
    static MONTH: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"([0-9]+|[一二三四五六七八九十]+)\s*(?:ヶ|か|カ|ケ)?\s*月")
            .expect("regex")
    });
    // 全角の数字は半角にして読む
    let t: String = raw
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            _ => c,
        })
        .collect();
    if MONTH.find_iter(&t).count() != 1 {
        return None;
    }
    let c = RE.captures(&t)?;
    let year: i32 = c[2].parse().ok().filter(|y| (2000..=2100).contains(y))?;
    let month: u32 = c[3].parse().ok().filter(|m| (1..=12).contains(m))?;
    let joined = t.contains("入社");
    Some(format!(
        "{year}年{month}月{}",
        if joined { "入社" } else { "" }
    ))
}

/// 本文に入れる日付の文 (原文 + 直せた日付)。原文が無ければ `None`
fn body_date(raw: &str, when: &When) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    Some(match when.date {
        Some(d) => format!("{t}（{d}）"),
        None => t.to_string(),
    })
}

fn safe_url(url: &str) -> Option<&str> {
    (url.starts_with("https://") || url.starts_with("/app/")).then_some(url)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::meeting_note::test_support::{deal, notes_assoc, notes_batch, owner, spawn, Fake};
    use super::*;
    use crate::deal_note::note::{render_note_html, NoteRow};
    use crate::flow::AssigneeSource;
    use serde_json::Map;

    /// 商談日 2026-12-09 (水)。読む日は 2026-12-15 (火) (`DraftCtx::for_test` の時計)
    const MEETING: &str = "2026-12-09T10:00:00+09:00";

    fn task() -> FlowTask {
        FlowTask {
            key: "J18:900:2026-12-10T10:00:00+09:00".into(),
            junction: "J18".into(),
            junction_label: "FS から CS へ引き継ぐ".into(),
            step_from: "CS の担当が決まった".into(),
            action: "引き継ぐ".into(),
            assignee_email: Some("fs1@example.com".into()),
            assignee_name: Some("担当1".into()),
            assignee_missing: false,
            assignee_source: AssigneeSource::DealField,
            has_draft: true,
            object_type: FlowObjectType::Deal,
            object_id: "900".into(),
            title: "架空取引900".into(),
            started_at: "2026-12-10T10:00:00+09:00".into(),
            due_on: "2026-12-11".into(),
            overdue_days: 0,
            count: None,
            carried_count: None,
            meeting_on: None,
            ends_on: None,
            can_mark_done: false,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/900".into(),
            app_url: None,
        }
    }

    fn stage2(over: &[(&str, Value)]) -> Map<String, Value> {
        let mut m = json!({
            "tantousha": "先方太郎様(総務課長)",
            "shokushu": "物流管理",
            "ninzuu": "2名",
            "haikei": "欠員補充",
            "itsumade": "3月末までに",
            "saiyou_shuhou": "Indeed",
            "hankyou": "月1件ほど",
            "kadai": "応募の母数が足りない",
            "d_iine": {"mark": "〇", "naiyou": "", "quote": ""},
            "d_hiyou_ng_nashi": {"mark": "〇", "naiyou": "", "quote": ""},
            "c_kessai_flow": {"mark": "〇", "naiyou": "", "quote": ""},
            "c_kessaisha": {"mark": "〇", "naiyou": "", "quote": ""},
            "c_genjou": {"mark": "不明", "naiyou": "", "quote": ""},
            "c_kyougou": {"mark": "不明", "naiyou": "", "quote": ""},
            "next_datetime": "来週木曜10時",
            "next_action": "見積書を送って部長に説明する",
            "teian_naiyou": "月額24万円プラン、12か月契約。契約開始は1月15日",
            "kenen": "費用が高い",
            "ai_shokan": "決裁者まで話が進んだ",
            "customer_name": "株式会社サンプル物流"
        })
        .as_object()
        .unwrap()
        .clone();
        for (k, v) in over {
            m.insert((*k).to_string(), v.clone());
        }
        m
    }

    fn note_html(over: &[(&str, Value)]) -> String {
        render_note_html(
            &NoteRow {
                uuid: "uuid-1234-5678-90ab",
                start_jst: MEETING,
                duration_min: 60,
                host_name: "担当1",
                vtt_chars: 12_345,
            },
            &stage2(over),
            "高",
            "案内メールの会議ID",
            "MiniMax-M3",
            &[],
        )
    }

    /// 取引の値 (架空の値)。メモの提案内容と同じ数字
    fn deal_props(over: &[(&str, Value)]) -> Value {
        let mut m = json!({
            "dealname": "架空取引900",
            "company_name": "株式会社サンプル物流",
            "contract_plan": "basic",
            "amount": "240000",
            "contract_start_date": "2027-01-15",
            "contract_period": "12",
            "consultant": "201"
        })
        .as_object()
        .unwrap()
        .clone();
        for (k, v) in over {
            m.insert((*k).to_string(), v.clone());
        }
        Value::Object(m)
    }

    async fn build_with(routes: Vec<(String, Value)>) -> (Vec<FlowDraft>, Arc<Fake>) {
        let (hs, fake) = spawn(routes).await;
        let ctx = DraftCtx::for_test(Some(hs), None);
        let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
        (drafts, fake)
    }

    fn routes(html: &str, props: Value) -> Vec<(String, Value)> {
        vec![
            notes_assoc("900", &["1"]),
            notes_batch(&[("1", html, "2026-12-09T01:00:00Z")]),
            deal("900", props),
            owner("201", "担当", "コンサル1"),
        ]
    }

    /// D169: コンサル担当の行にも同じ 4 行を出し、見せる範囲は担当と管理者だけのまま
    #[tokio::test]
    async fn cs_の行でも同じ四行を担当だけに出す() {
        assert_eq!(
            DRAFTER.junctions(),
            ["J17b", "J18", "J19e", "J19d", "J19", "J19b"]
        );
        let (fs, _) = build_with(routes(&note_html(&[]), deal_props(&[]))).await;
        let (hs, _) = spawn(routes(&note_html(&[]), deal_props(&[]))).await;
        let mut t = task();
        t.junction = "J17b".into();
        let ctx = DraftCtx::for_test(Some(hs), None);
        let cs = DRAFTER.build(&t, &ctx).await.expect("下書き");
        assert_eq!(cs[0].body_text, fs[0].body_text);
        assert_eq!(cs[0].audience, FlowAudience::Owner);
    }

    /// 初回 MTG の準備の行では、初稿に渡す欄と、引き継ぎの全文を別に出す
    #[tokio::test]
    async fn 準備の行では初稿に渡す欄と引き継ぎの全文を別に出す() {
        let (hs, _) = spawn(routes(&note_html(&[]), deal_props(&[]))).await;
        let mut t = task();
        t.junction = "J19d".into();
        let ctx = DraftCtx::for_test(Some(hs), None);
        let drafts = DRAFTER.build(&t, &ctx).await.expect("下書き");
        assert_eq!(drafts.len(), 2);
        let j = &drafts[1];
        assert_eq!(j.id, "job_fields");
        assert_eq!(j.audience, FlowAudience::Owner);
        let labels: Vec<&str> = j.fields.iter().map(|f| f.label.as_str()).collect();
        let (all, rest) = labels.split_last().unwrap();
        assert_eq!(rest, crate::job_gen::auto::HANDOVER_FIELDS);
        assert_eq!(*all, crate::job_gen::auto::HANDOVER_ALL);
        assert_eq!(
            j.fields.last().unwrap().current,
            drafts[0].body_text,
            "全文をそのまま渡す"
        );
        let body = j.body_text.as_deref().unwrap_or_default();
        assert!(body.starts_with("職種："), "{body}");
        // 引き継ぎの 4 行にある契約の値・困りごと・約束は、求人に使う欄の方には入れない
        let full = drafts[0].body_text.as_deref().unwrap_or_default();
        for line in full
            .lines()
            .filter(|l| l.starts_with("2.") || l.starts_with("4.") || l.starts_with("約束"))
        {
            let value = line.split_once('：').map_or("", |(_, v)| v);
            for part in value.split('／').filter(|p| !p.trim().is_empty()) {
                assert!(
                    !body.contains(part.trim()),
                    "{part} が渡す欄に入った: {body}"
                );
            }
        }
        // 引き継ぎの行 (J18) には出さない
        let (only, _) = build_with(routes(&note_html(&[]), deal_props(&[]))).await;
        assert_eq!(only.len(), 1);
    }

    #[test]
    fn 職種は名前だけ_人数は数だけ_時期は年月だけを取り出す() {
        // 古い形のメモ: 性別・人数・工場・背景・年齢が混ざる
        let (job, sensitive) = job_name(
            "組み立て作業スタッフ（男性1名希望）／機械加工スタッフ（1名）／対象工場： 本社工場／募集背景（欠員補充）：／ターゲット年齢： 20〜35歳くらい",
        );
        assert_eq!(
            job.as_deref(),
            Some("組み立て作業スタッフ／機械加工スタッフ")
        );
        assert!(sensitive);
        // 職種の欄にメモの残り (見出し・金額・連絡先) が続いていても、先頭の職種名で止める
        let (job, _) = job_name(
            "検査スタッフ／② 選考フロー／本来はスタンダードプラン（月額22万円）／担当 a@example.test",
        );
        assert_eq!(job.as_deref(), Some("検査スタッフ"));
        assert_eq!(
            job_name("倉庫作業員／フォークリフト作業スタッフ"),
            (Some("倉庫作業員／フォークリフト作業スタッフ".into()), false)
        );
        // かっこの中と、読点・空白の後ろは渡さない
        for (raw, want) in [
            ("倉庫作業（Indeed で応募なし）", "倉庫作業"),
            ("施工管理(他社で決まらず)", "施工管理"),
            ("現場監督、人手不足で急ぎ", "現場監督"),
            ("施工管理 他社で決まらず", "施工管理"),
        ] {
            assert_eq!(job_name(raw).0.as_deref(), Some(want), "{raw}");
        }
        // 職種名だけが残らなければ空
        assert_eq!(job_name("（未定）").0, None);
        assert_eq!(job_name("2名くらいの現場の人").0, None);
        assert_eq!(job_name("とにかく人が足りないので誰でも！").0, None);
        assert_eq!(headcount("1〜2名").as_deref(), Some("1〜2名"));
        assert_eq!(headcount("五名ほど").as_deref(), Some("5名"));
        // 数が 2 つ以上ある・全体の数が決まらない書き方は空
        for raw in [
            "東京2名、大阪3名",
            "現在10名、あと2名",
            "1名から2名",
            "2、3名",
            "各四部署に五名ずつ入れたい",
            "明確な基準はない",
        ] {
            assert_eq!(headcount(raw), None, "{raw}");
        }
        // 年 (4 桁) と月の両方があるときだけ埋める
        assert_eq!(
            hire_month("2027年4月入社までに応募を集めたい").as_deref(),
            Some("2027年4月入社")
        );
        assert_eq!(hire_month("２０２８年３月頃").as_deref(), Some("2028年3月"));
        for raw in [
            "4月入社までに応募を集めたい",
            "来年4月",
            "28年4月",
            "令和9年4月",
            "3月末で退職、4月入社",
            "2027年3月末で退職、2027年4月入社",
            "気長に早め早めで",
        ] {
            assert_eq!(hire_month(raw), None, "{raw}");
        }
        let draft = job_fields_draft(
            Some((
                "組み立て（男性希望）／検査スタッフ",
                "各部署に五名ずつ",
                "4月入社まで",
            )),
            "",
        );
        let get = |l: &str| draft.fields.iter().find(|f| f.label == l).unwrap();
        assert_eq!(
            get("職種").current.as_deref(),
            Some("組み立て／検査スタッフ")
        );
        assert_eq!(get("募集の人数").current, None);
        assert!(get("募集の人数")
            .source
            .contains("「各部署に五名ずつ」から取り出せませんでした"));
        // 年の無い時期は空にし、元の言い回しを根拠に出す
        assert_eq!(get("入社の希望の時期").current, None);
        assert!(get("入社の希望の時期")
            .source
            .contains("「4月入社まで」から取り出せませんでした"));
        assert!(draft
            .warnings
            .iter()
            .any(|w| w.contains("性別や年齢は求人に書けません")));
        // 元の言い回しは本文 (渡す材料) に入れない
        let body = draft.body_text.as_deref().unwrap_or_default();
        assert!(
            !body.contains("男性") && !body.contains("ずつ") && !body.contains("まで"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn 四行と約束したことを出す() {
        let (drafts, fake) = build_with(routes(&note_html(&[]), deal_props(&[]))).await;
        assert_eq!(drafts.len(), 1);
        let d = &drafts[0];
        assert_eq!(d.id, "handover");
        assert_eq!(d.kind, FlowDraftKind::Doc);
        assert_eq!(d.title, "引き継ぎの 4 行（2026-12-09 10:00）");
        assert!(d.switch.is_none());
        assert!(d.would_write.is_empty() && d.would_send.is_empty());
        let body = d.body_text.as_deref().unwrap_or_default();
        assert_eq!(
            body,
            "【引き継ぎ】架空取引900\n\
1. 求人の中身：物流管理／2名／欠員補充／3月末までに（2027-03-31）／Indeed／月1件ほど\n\
2. プランと金額：basic／¥240,000\n\
3. 契約開始日：2027-01-15\n\
4. 困りごと：応募の母数が足りない\n\
約束したこと：見積書を送って部長に説明する（次回 来週木曜10時（2026-12-17））"
        );
        // 引き継ぎ先と日付の欄
        assert_eq!(d.fields[0].current.as_deref(), Some("担当 コンサル1"));
        assert_eq!(d.fields[1].label, "いつまでの日付");
        assert_eq!(d.fields[1].current.as_deref(), Some("3月末までに"));
        assert_eq!(d.fields[1].proposed.as_deref(), Some("2027-03-31"));
        assert!(d.fields[1].source.contains("読んだ日 2026-12-15"));
        assert_eq!(d.fields[2].proposed.as_deref(), Some("2026-12-17"));
        assert_eq!(d.fields[3].current.as_deref(), Some("12 か月"));
        // 根拠は商談メモの項目名と日付
        assert_eq!(
            d.sources[0].label,
            "商談メモ 2026-12-09 10:00（HubSpot のメモ ID 1）"
        );
        assert!(d
            .sources
            .iter()
            .any(|s| s.label == "商談メモ「募集職種」"
                && s.at.as_deref() == Some("2026-12-09 10:00")));
        assert!(d.sources.iter().any(
            |s| s.label == "取引（HubSpot）" && s.at.as_deref() == Some("読んだ日 2026-12-15")
        ));
        // メモと取引が同じなら警告は無い
        assert!(d.warnings.is_empty(), "{:?}", d.warnings);
        // 読むだけ (メモの関連・本文・取引・担当者)
        assert_eq!(
            fake.calls(),
            vec![
                "/crm/v3/objects/deals/900".to_string(),
                "/crm/v4/objects/deals/900/associations/notes".to_string(),
                "/crm/v3/objects/notes/batch/read".to_string(),
                "/crm/v3/owners/201".to_string(),
            ]
        );
    }

    #[tokio::test]
    async fn 空の項目は記載なしと警告で出す() {
        let (drafts, _) = build_with(routes(
            &note_html(&[
                ("shokushu", json!("")),
                ("ninzuu", json!("")),
                ("itsumade", json!("")),
                ("next_action", json!("")),
                ("next_datetime", json!("")),
            ]),
            deal_props(&[
                ("contract_plan", Value::Null),
                ("amount", Value::Null),
                ("contract_start_date", Value::Null),
                ("consultant", Value::Null),
            ]),
        ))
        .await;
        let d = &drafts[0];
        let body = d.body_text.as_deref().unwrap_or_default();
        assert!(body.contains("1. 求人の中身：（記載なし）／（記載なし）／欠員補充／（記載なし）／Indeed／月1件ほど"), "{body}");
        assert!(
            body.contains("2. プランと金額：（記載なし）／（記載なし）"),
            "{body}"
        );
        assert!(body.contains("3. 契約開始日：（記載なし）"), "{body}");
        assert!(body.contains("約束したこと：（記載なし）"), "{body}");
        let w = d.warnings.join("／");
        assert!(w.contains("取引のプランが空です"), "{w}");
        assert!(w.contains("取引の金額が空です"), "{w}");
        assert!(w.contains("取引の契約開始日が空です"), "{w}");
        assert!(
            w.contains("コンサル担当（取引の項目 consultant）が空です"),
            "{w}"
        );
        assert!(w.contains("商談メモの「募集職種」が空です"), "{w}");
        assert!(
            w.contains("商談メモの「次回アクション内容」が空です"),
            "{w}"
        );
        assert_eq!(d.fields[0].current, None);
        assert_eq!(d.fields[1].current, None);
        assert_eq!(d.fields[1].source, "商談メモに日付の文がありません");
    }

    /// D132: 契約開始日の 90 日前より古いメモは中身を使わない。契約開始日が空なら今日から数える
    #[tokio::test]
    async fn 契約開始の90日前より古い商談メモは中身を使わない() {
        // 商談日は 2026-12-09。読む日は 2026-12-15
        for (start, used) in [
            (json!("2027-03-09"), true),
            (json!("2027-03-10"), false),
            (Value::Null, true),
        ] {
            let props = deal_props(&[("contract_start_date", start.clone())]);
            let (drafts, _) = build_with(routes(&note_html(&[]), props)).await;
            let d = &drafts[0];
            let body = d.body_text.as_deref().unwrap_or_default();
            assert_eq!(
                body.contains("応募の母数が足りない"),
                used,
                "{start} {body}"
            );
            let w = d.warnings.join("／");
            assert_eq!(
                w.contains("2026 年 12 月の商談メモしかありません"),
                !used,
                "{start} {w}"
            );
            if !used {
                assert!(
                    body.contains("4. 困りごと：（新しい商談メモなし）"),
                    "{body}"
                );
                assert!(body.contains("2. プランと金額：basic"), "{body}");
                let shown = serde_json::to_string(d).unwrap();
                assert!(!shown.contains("物流管理"), "{shown}");
            }
        }
        // 契約開始日が空で、今日から 90 日より前
        let html = note_html(&[]).replace("2026-12-09", "2025-05-09");
        let props = deal_props(&[("contract_start_date", Value::Null)]);
        let (drafts, _) = build_with(vec![
            notes_assoc("900", &["1"]),
            notes_batch(&[("1", &html, "2025-05-09T01:00:00Z")]),
            deal("900", props),
            owner("201", "担当", "コンサル1"),
        ])
        .await;
        let w = drafts[0].warnings.join("／");
        assert!(w.contains("2025 年 5 月の商談メモしかありません"), "{w}");
    }

    #[tokio::test]
    async fn メモと取引が違うときは両方を警告に出す() {
        let (drafts, _) = build_with(routes(
            &note_html(&[(
                "teian_naiyou",
                json!("月額30万円プラン、6か月契約。契約開始は2月1日"),
            )]),
            deal_props(&[]),
        ))
        .await;
        let d = &drafts[0];
        // 本文は取引の値
        let body = d.body_text.as_deref().unwrap_or_default();
        assert!(body.contains("2. プランと金額：basic／¥240,000"), "{body}");
        assert!(body.contains("3. 契約開始日：2027-01-15"), "{body}");
        let w = d.warnings.join("／");
        assert!(
            w.contains("金額が違います") && w.contains("¥300,000") && w.contains("¥240,000"),
            "{w}"
        );
        assert!(
            w.contains("契約期間が違います") && w.contains("6 か月") && w.contains("12 か月"),
            "{w}"
        );
        assert!(
            w.contains("契約開始日が違います") && w.contains("2月1日") && w.contains("2027-01-15"),
            "{w}"
        );
        assert!(w.contains("決めません"), "{w}");
    }

    #[tokio::test]
    async fn メモが無いときと読めなかったとき() {
        let with = |notes: (String, Value)| {
            vec![
                notes,
                deal("900", deal_props(&[])),
                owner("201", "担当", "コンサル1"),
            ]
        };
        // メモが無くても、取引の値の行は出す
        let (drafts, _) = build_with(with(notes_assoc("900", &[]))).await;
        let d = &drafts[0];
        assert_eq!(d.id, "handover");
        assert_eq!(d.title, "引き継ぎの 4 行（取引の値だけ）");
        let body = d.body_text.as_deref().unwrap_or_default();
        assert!(body.contains("2. プランと金額：basic／¥240,000"), "{body}");
        assert!(body.contains("3. 契約開始日：2027-01-15"), "{body}");
        assert!(body.contains("4. 困りごと：（商談メモなし）"), "{body}");
        assert_eq!(d.warnings, vec!["取引にメモがありません".to_string()]);

        let (drafts, _) = build_with(with((
            "/crm/v4/objects/deals/900/associations/notes".to_string(),
            json!({"status": "error"}),
        )))
        .await;
        let d = &drafts[0];
        assert!(d.warnings[0].contains("商談メモを読めませんでした"));
        let body = d.body_text.as_deref().unwrap_or_default();
        assert!(
            body.contains("困りごと：（商談メモを読めませんでした）"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn 古い版の形と複数のメモは警告に出す() {
        let old =
            "<p><b>商談日時 2026-11-11 15:00／45分／担当 担当2／顧客 株式会社サンプル物流</b></p>\
<p>募集職種：営業</p><p>人数：1名</p><p>募集背景：増員</p><p>いつまでに採用したいか？：年明け</p>\
<p>採用手法：Indeed</p><p>反響：なし</p><p>課題：認知が低い</p>\
<p>担当者のいいね：<b>不明</b></p><p>費用NGなし（担当者単位）：<b>不明</b></p>\
<p>決済フロー明確（登場人物、手法、期間）：<b>不明</b></p><p>決裁者が明確：<b>不明</b></p>\
<p>現状施策の把握：<b>不明</b></p><p>新たなに検討してる競合情報：<b>不明</b></p>\
<p>次回アクション日時：年明け</p><p>次回アクション内容：再訪</p>\
<p>提案内容：月額20万円</p><p>懸念：時期が先</p><p>AI所感：温度感が低い</p>";
        let (drafts, _) = build_with(vec![
            notes_assoc("900", &["1", "2"]),
            notes_batch(&[
                ("1", old, "2026-12-09T01:00:00Z"),
                ("2", &note_html(&[]), "2026-11-11T06:00:00Z"),
            ]),
            deal("900", deal_props(&[])),
            owner("201", "担当", "コンサル1"),
        ])
        .await;
        let d = &drafts[0];
        let w = d.warnings.join("／");
        assert!(w.contains("商談メモが 2 件あります"), "{w}");
        assert!(w.contains("2026-11-11 15:00（ID 2）"), "{w}");
        assert!(w.contains("古い版の形です"), "{w}");
        // 使ったのは新しい方
        assert_eq!(d.title, "引き継ぎの 4 行（2026-12-09 10:00）");
    }

    #[tokio::test]
    async fn 担当者の名前が読めないときはIDで出す() {
        let mut r = routes(&note_html(&[]), deal_props(&[]));
        for x in r.iter_mut() {
            if x.0 == "/crm/v3/owners/201" {
                x.1 = Value::Null;
            }
        }
        let (drafts, _) = build_with(r).await;
        let d = &drafts[0];
        assert_eq!(d.fields[0].current.as_deref(), Some("ID 201"));
        assert!(d
            .warnings
            .iter()
            .any(|w| w.contains("コンサル担当の名前を読めませんでした")));
    }

    #[tokio::test]
    async fn 保存した文面を使う() {
        let (hs, _) = spawn(routes(&note_html(&[]), deal_props(&[]))).await;
        let mut ctx = DraftCtx::for_test(Some(hs), None);
        let mut stored = BTreeMap::new();
        stored.insert(
            "handover.template".to_string(),
            json!("{取引名}：{職種}／{金額}／{契約開始日}／{困りごと}／{約束したこと}／{知らない名前}"),
        );
        ctx.stored_settings = Arc::new(stored);
        let drafts = DRAFTER.build(&task(), &ctx).await.expect("下書き");
        let body = drafts[0].body_text.clone().unwrap_or_default();
        assert_eq!(
            body,
                "架空取引900：物流管理／¥240,000／2027-01-15／応募の母数が足りない／見積書を送って部長に説明する（次回 来週木曜10時（2026-12-17））／{知らない名前}"
        );
    }
}
