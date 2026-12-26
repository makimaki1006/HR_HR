//! 知らせの文を作る (純粋な計算)。載せるのは要点の短い文と画面へのリンクだけ。
use super::store::{Before, Seen};
use super::{logins, Kind, Read, Role};
use crate::crm::talk_review::slack_bot::escape;
use crate::handlers::job_copy_live::listings::tools::{
    mtg_reminder::{DealCard, Item, ItemState, ReminderAnswer, SourceKind, Who},
    proactive::{ProactiveItem, ProactiveResponse},
};
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use unicode_normalization::UnicodeNormalization;

/// 並べる数の上限。残りは画面で見る (1 通に収めるため)。
const MAX_ITEMS: usize = 20;
/// 要点の長さ (字)。
const POINT_CHARS: usize = 40;
/// Slack の 1 つの枠に入る字数 (3,000) より少し短く。
const BLOCK_CHARS: usize = 2_800;
/// 一覧から外れてこの日数を過ぎてから戻ったものは、もう一度「新しい」とみなす (仮の値)。
const FORGET_DAYS: i64 = 14;
const CHECK_PATH: &str = "/app/listing-check";
pub(super) const REMINDER_PATH: &str = "/app/mtg-reminder?owner=all&days=1";

pub(super) fn md(d: NaiveDate) -> String {
    format!("{}/{}", d.month(), d.day())
}
fn md_week(d: NaiveDate) -> String {
    let w = ["月", "火", "水", "木", "金", "土", "日"][d.weekday().num_days_from_monday() as usize];
    format!("{}（{w}）", md(d))
}

/// リンク。`url` が `/` で始まれば、送るときにアプリの URL を足す ([`compose`])。
fn link(url: &str, label: &str) -> String {
    format!("<{}|{}>", escape(url), escape(label).replace('|', "｜"))
}

/// 1 通。
pub(super) struct Text {
    headline: String,
    blocks: Vec<String>,
}
impl Text {
    pub(super) fn body(&self, person: &str) -> Value {
        let mut blocks = vec![json!({
            "type": "header", "text": {"type": "plain_text", "text": self.headline}
        })];
        blocks.extend(self.blocks.iter().map(
            |t| json!({"type": "section", "expand": true, "text": {"type": "mrkdwn", "text": t}}),
        ));
        json!({
            "channel": person, "text": self.headline, "blocks": blocks,
            "unfurl_links": false, "unfurl_media": false,
        })
    }
    /// 確かめ用に、枠の文をつなげたもの。
    #[cfg(test)]
    pub(super) fn plain(&self) -> String {
        format!("{}\n\n{}", self.headline, self.blocks.join("\n\n"))
    }
}

pub(super) struct Composed {
    /// 知らせることが無ければ None。
    pub(super) text: Option<Text>,
    /// 届いたら「前に見たもの」になる。
    pub(super) seen: Seen,
}

pub(super) fn compose(
    day: NaiveDate,
    role: Role,
    reads: &[(Kind, Read)],
    before: &Before,
    app_url: &str,
) -> Composed {
    let mut seen = before.seen.clone();
    let mut sections: Vec<Vec<String>> = Vec::new();
    for (kind, read) in reads.iter().filter(|(k, _)| k.for_role(role)) {
        let title = kind.title();
        match read {
            Read::Wait => sections.push(vec![unread(title)]),
            // 比べる相手は変えない (次に読めた日に、間に入ったものも知らせる)。
            Read::Unread(why) => sections.push(vec![unread(why)]),
            Read::Logins(media) => {
                let mut s: Vec<String> = Vec::new();
                for m in media {
                    let last = logins::last(&before.seen, m);
                    let (lines, keep) = login_lines(m, last, day);
                    s.extend(lines);
                    if let Some(keep) = keep {
                        seen.insert(m.key.into(), keep);
                    }
                }
                if !s.is_empty() {
                    s.insert(0, format!("*{title}*　{}", link(CHECK_PATH, "画面を開く")));
                    sections.push(s);
                }
            }
            Read::Daily {
                items,
                about,
                gaps,
                uncertain,
                path,
            } => {
                if items.is_empty() && !uncertain {
                    continue;
                }
                let gaps = gaps.iter().map(|g| unread(g));
                if items.is_empty() {
                    let mut s = vec![format!("*{title}*　{}", link(path, "画面を開く"))];
                    s.extend(gaps);
                    s.push("今日の MTG が無いとは言い切れません。".into());
                    sections.push(s);
                    continue;
                }
                let mut s = vec![format!(
                    "*{title}*（{about}）　{}",
                    link(path, "画面を開く")
                )];
                s.extend(gaps);
                s.extend(capped(items));
                sections.push(s);
            }
            Read::Listed { now, path } => {
                let last = before.seen.get(kind.key());
                let new: Vec<String> = now
                    .iter()
                    .filter(|(id, _)| {
                        !last
                            .and_then(|l| l.get(*id))
                            .is_some_and(|at| recent(at, day))
                    })
                    .map(|(_, line)| line.clone())
                    .collect();
                let mut keep: BTreeMap<String, String> = last
                    .into_iter()
                    .flatten()
                    .filter(|(_, at)| recent(at, day))
                    .map(|(id, at)| (id.clone(), at.clone()))
                    .collect();
                keep.extend(now.keys().map(|id| (id.clone(), day.to_string())));
                seen.insert(kind.key().into(), keep);
                if last.is_none() {
                    // 最初の日は全部が「新しい」になるので、数だけを書く。
                    if !now.is_empty() {
                        sections.push(vec![
                            format!("*{title}*　{}", link(path, "画面を開く")),
                            format!(
                                "いま {} 件あります。次からは、新しく入った案件だけを知らせます。",
                                now.len()
                            ),
                        ]);
                    }
                    continue;
                }
                if new.is_empty() {
                    continue;
                }
                let mut s = vec![format!(
                    "*{title}*（新しく入った {} 件・全部で {} 件）　{}",
                    new.len(),
                    now.len(),
                    link(path, "画面を開く")
                )];
                s.extend(capped(&new));
                sections.push(s);
            }
        }
    }
    if sections.is_empty() {
        return Composed { text: None, seen };
    }
    let days = |v: &[NaiveDate]| v.iter().map(|d| md(*d)).collect::<Vec<_>>().join("・");
    let mut top = Vec::new();
    if !before.unsure.is_empty() {
        top.push(format!(
            "{} の知らせは、届いたか確かめられませんでした。その日に新しく入ったものも、下にもう一度入れています。",
            days(&before.unsure)
        ));
    }
    if !before.failed.is_empty() {
        top.push(format!(
            "{} の知らせは送れませんでした。",
            days(&before.failed)
        ));
    }
    if !top.is_empty() {
        sections.insert(0, top);
    }
    let blocks = sections
        .into_iter()
        .flat_map(|s| chunks(&s))
        .map(|b| b.replace("</", &format!("<{app_url}/")))
        .collect();
    Composed {
        text: Some(Text {
            headline: format!("{}の知らせ", md_week(day)),
            blocks,
        }),
        seen,
    }
}

fn unread(what: &str) -> String {
    format!("⚠ 今日は、{}は読めませんでした。", escape(what))
}
fn recent(at: &str, day: NaiveDate) -> bool {
    at.parse::<NaiveDate>()
        .is_ok_and(|at| (day - at).num_days() <= FORGET_DAYS)
}
fn capped(items: &[String]) -> Vec<String> {
    let mut out: Vec<String> = items.iter().take(MAX_ITEMS).cloned().collect();
    if items.len() > MAX_ITEMS {
        out.push(format!(
            "ほか {} 件は、画面で見られます。",
            items.len() - MAX_ITEMS
        ));
    }
    out
}
/// 1 つの枠に入る長さで分ける (項目の途中では切らない)。
fn chunks(lines: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in lines {
        match out.last_mut() {
            Some(b) if b.chars().count() + l.chars().count() < BLOCK_CHARS => {
                b.push('\n');
                b.push_str(l);
            }
            _ => out.push(l.clone()),
        }
    }
    out
}

// ───────── 媒体にログインできない会社 ─────────

/// 1 つの媒体の行と、次に比べるための状態 (変えないなら None)。
fn login_lines(
    m: &logins::Media,
    last: Option<&BTreeMap<String, String>>,
    day: NaiveDate,
) -> (Vec<String>, Option<BTreeMap<String, String>>) {
    let name = m.name;
    let c = match &m.state {
        logins::State::Unread(why) => return (vec![unread(why)], None),
        logins::State::AllDown { companies, on } => {
            let line = format!(
                "• {name}: 全社（{companies} 社）でログインできませんでした（{} の取得）。会社ごとではなく、共通の原因とみられます。",
                md(*on)
            );
            return (vec![line], None);
        }
        logins::State::Read(c) => c,
    };
    let none = BTreeMap::new();
    let d = logins::diff(c, last.unwrap_or(&none), day);
    if last.is_none() {
        // 最初の日は全部が「新しい」になるので、数だけを書く。
        let lines = (!d.new.is_empty()).then(|| {
            format!(
                "• {name}: いま {} 社でログインできません。次からは、増えた会社・直った会社だけを知らせます。",
                d.new.len()
            )
        });
        return (lines.into_iter().collect(), Some(d.keep));
    }
    let mut lines: Vec<String> = Vec::new();
    lines.extend(d.new.iter().map(|s| {
        let on = if s.on == day {
            String::new()
        } else {
            format!("・{} の記録", md(s.on))
        };
        let contract = if s.contract.is_none() {
            "・契約は未確認"
        } else {
            ""
        };
        format!(
            "• {name}: 新しく止まった　{}（{}{on}{contract}）",
            escape(&s.name),
            s.why
        )
    }));
    lines.extend(
        d.fixed
            .iter()
            .map(|n| format!("• {name}: 直った　{}", escape(n))),
    );
    lines.extend(
        d.left
            .iter()
            .map(|(n, why)| format!("• {name}: 対象から外れた　{}（{why}）", escape(n))),
    );
    let mut lines = capped(&lines);
    if d.vanished > 0 {
        lines.push(format!(
            "• {name}: アカウントの一覧から消えた会社が {} 社あります（直ったかは分かりません）",
            d.vanished
        ));
    }
    (lines, Some(d.keep))
}

// ───────── 応募が急に減った案件 ─────────

/// 急に減った案件すべて (番号 → 1 行)。画面のどの欄にあっても入れる。
pub(super) fn drops(r: &ProactiveResponse) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut add = |i: &ProactiveItem, label: &str| {
        let since = i
            .row
            .since
            .as_deref()
            .map_or(String::new(), |s| format!("（{s}から）"));
        let label = if label.is_empty() {
            String::new()
        } else {
            format!("・{label}")
        };
        out.insert(
            i.deal_id.clone(),
            format!(
                "• {}（{}）　応募 {}{}{label}",
                link(&format!("/app/job-copy?deal={}", i.deal_id), &i.company),
                escape(&i.owner),
                escape(&i.row.counts),
                escape(&since),
            ),
        );
    };
    for i in r.open.iter().flat_map(|o| &o.items) {
        add(i, "");
    }
    for i in &r.acted {
        add(i, "手を打った後");
    }
    for i in &r.expiring {
        add(i, "満了が近い");
    }
    for i in &r.long {
        add(i, "減ってから 12 週を過ぎた");
    }
    for i in r.expired.iter().filter_map(|e| e.item.as_ref()) {
        add(i, "HubSpot の満了日が過ぎたまま");
    }
    out
}

// ───────── 今日の MTG の前に確かめること ─────────

/// 今日の MTG (時刻の順)。1 件 1〜3 行。
pub(super) fn meetings(a: &ReminderAnswer, day: NaiveDate) -> Vec<String> {
    let day = day.to_string();
    let mut out: Vec<(Option<&str>, String)> = a
        .cards
        .iter()
        .filter_map(|c| {
            let up = c.upcoming.iter().find(|u| u.date == day)?;
            // その担当の分だけの画面を開く。
            let path = a
                .owners
                .iter()
                .find(|o| o.label == c.owner_name)
                .map_or(REMINDER_PATH.to_string(), |o| {
                    format!("/app/mtg-reminder?owner={}&days=1", o.id)
                });
            let guess = match up.sources.iter().map(|s| s.kind).min() {
                Some(SourceKind::Minutes) => "・前の議事の「次回の予定」から",
                Some(SourceKind::Mail) => "・メールからの推定",
                _ => "",
            };
            let mut lines = vec![format!(
                "• *{}* {}（{}{guess}）　{}",
                up.time.as_deref().unwrap_or("時刻不明"),
                link(&c.page_url, &c.company),
                escape(&c.owner_name),
                link(&path, "確かめる")
            )];
            lines.extend(todo(c).into_iter().map(|l| format!("　　{l}")));
            Some((up.time.as_deref(), lines.join("\n")))
        })
        .collect();
    // 時刻の分からないものは最後。
    out.sort_by(|a, b| (a.0.is_none(), a.0).cmp(&(b.0.is_none(), b.0)));
    out.into_iter().map(|(_, l)| l).collect()
}

/// 1 件の確かめること (2 行まで)。
fn todo(c: &DealCard) -> Vec<String> {
    let open: Vec<&Item> = c
        .items
        .iter()
        .filter(|i| i.state == ItemState::Check && !i.old && !i.event)
        .collect();
    let mut ours: Vec<&Item> = open
        .iter()
        .copied()
        .filter(|i| matches!(i.who, Who::Ours | Who::Both))
        .collect();
    ours.sort_by_key(|i| (!i.overdue, i.due.is_none(), i.due.clone()));
    let customer = open.iter().filter(|i| i.who == Who::Customer).count();
    let unknown = open.len() - ours.len() - customer;
    let mut lines = Vec::new();
    if !ours.is_empty() {
        let late = ours.iter().filter(|i| i.overdue).count();
        let late = if late > 0 {
            format!("（期限を過ぎた {late} 件）")
        } else {
            String::new()
        };
        let first = ours
            .iter()
            .find_map(|i| point(&i.text))
            .map_or("　中身は画面で".into(), |p| {
                format!("　例: {}", escape(&p))
            });
        lines.push(format!("弊社の作業 {} 件{late}{first}", ours.len()));
    }
    let mut rest = Vec::new();
    if customer > 0 {
        rest.push(format!("お客様の作業 {customer} 件"));
    }
    if unknown > 0 {
        rest.push(format!("だれの作業か分からないもの {unknown} 件"));
    }
    if c.minutes_date.is_none() {
        rest.push("前の議事なし".into());
    }
    if c.unsummarized_count > 0 {
        rest.push(format!("要約の無い電話 {} 本", c.unsummarized_count));
    }
    if open.is_empty() {
        rest.insert(0, "記録からは、残っている作業は見つかりません".into());
    }
    if !rest.is_empty() {
        lines.push(rest.join("・"));
    }
    lines
}

/// DM に載せてよい要点。応募者のこと・連絡先・ID・パスワードが入りうる文は載せない (画面で見る)。
/// 記録の名前は画面と同じ決まりで伏せてあるが、DM は残るので、伏せた跡がある文も載せない。
pub(super) fn point(text: &str) -> Option<String> {
    let t: String = text.nfkc().collect::<String>().replace(['\n', '\r'], " ");
    let low = t.to_lowercase();
    const NG: [&str; 26] = [
        "(名前)",
        "応募",
        "候補",
        "面接",
        "面談",
        "選考",
        "内定",
        "入社",
        "採用者",
        "求職",
        "辞退",
        "履歴書",
        "経歴書",
        "氏名",
        "本人",
        "様",
        "さん",
        "氏",
        "@",
        "http",
        "www",
        "パス",
        "password",
        "ログイン",
        "番号",
        "暗証",
    ];
    // 「お客様」「皆様」は人の名前ではない。
    let checked = low.replace("お客様", "").replace("皆様", "");
    if NG.iter().any(|w| checked.contains(w)) || has_id_word(&checked) || long_digits(&checked) {
        return None;
    }
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    let mut out: String = t.chars().take(POINT_CHARS).collect();
    if t.chars().count() > POINT_CHARS {
        out.push('…');
    }
    Some(out)
}
/// 「ID」「pw」が、単語として入っているか。
fn has_id_word(t: &str) -> bool {
    t.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| ["id", "pw", "pass", "tel", "fax", "mail"].contains(&w))
}
/// 区切りをまたいで 5 桁以上続く数字 (電話番号・会議番号・郵便番号など)。金額の「,」は区切りとみなさない。
fn long_digits(t: &str) -> bool {
    let mut n = 0;
    for c in t.chars() {
        if c.is_ascii_digit() {
            n += 1;
            if n >= 5 {
                return true;
            }
        } else if !matches!(
            c,
            '-' | ' ' | '(' | ')' | '.' | 'ー' | '‐' | '−' | '–' | '_'
        ) {
            n = 0;
        }
    }
    false
}
