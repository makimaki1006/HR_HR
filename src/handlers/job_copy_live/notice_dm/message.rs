//! 知らせの文を作る (純粋な計算)。載せるのは要点の短い文と画面へのリンクだけ。
use super::store::{Before, Seen};
use super::{logins, Kind, Read, Role};
use crate::crm::talk_review::slack_bot;
use crate::handlers::job_copy_live::listings::tools::{
    mtg_reminder::{DealCard, Item, ItemState, ReminderAnswer, SourceKind, Who},
    proactive::{ProactiveItem, ProactiveResponse},
};
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// 並べる数の上限。残りは画面で見る (1 通に収めるため)。
const MAX_ITEMS: usize = 20;
/// 会社名・担当などの長さ (字)。長い名前でも 1 つの枠に収める。
const NAME_CHARS: usize = 60;
/// 読めなかったものの説明の長さ (字)。
const WHY_CHARS: usize = 200;
/// Slack の 1 つの枠に入る字数 (3,000) より少し短く。
const BLOCK_CHARS: usize = 2_800;
/// 一覧から外れてこの日数を過ぎてから戻ったものは、もう一度「新しい」とみなす (仮の値)。
const FORGET_DAYS: i64 = 14;
const CHECK_PATH: &str = "/app/listing-check";
/// 記録 (`seen`) の中で、その種類を最後に読めた日の鍵 (案件の番号は数字だけなので重ならない)。
const READ: &str = "@read";
pub(super) const REMINDER_PATH: &str = "/app/mtg-reminder?owner=all&days=1";

pub(super) fn md(d: NaiveDate) -> String {
    format!("{}/{}", d.month(), d.day())
}
fn md_week(d: NaiveDate) -> String {
    let w = ["月", "火", "水", "木", "金", "土", "日"][d.weekday().num_days_from_monday() as usize];
    format!("{}（{w}）", md(d))
}

/// 記録から来た文字を、Slack の飾り・呼び出し・リンクとして働かない形にして、長さを切る。
/// (`@here`・`#general` は、枠の `verbatim` で読み替えを止める)
fn safe(text: &str, max: usize) -> String {
    let mut t: String = text
        .chars()
        .map(|c| match c {
            '*' => '＊',
            '`' => '｀',
            '_' => '＿',
            '~' => '～',
            '|' => '｜',
            c if c.is_control() => ' ',
            c => c,
        })
        .take(max)
        .collect();
    if text.chars().count() > max {
        t.push('…');
    }
    slack_bot::escape(&t)
}
fn escape(text: &str) -> String {
    safe(text, NAME_CHARS)
}

/// リンク。`url` が `/` で始まれば、送るときにアプリの URL を足す ([`compose`])。
fn link(url: &str, label: &str) -> String {
    format!("<{}|{}>", slack_bot::escape(url), escape(label))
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
            |t| json!({"type": "section", "expand": true, "text": {"type": "mrkdwn", "text": t, "verbatim": true}}),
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
                notes,
                uncertain,
                path,
            } => {
                if items.is_empty() && notes.is_empty() && !uncertain {
                    continue;
                }
                let gaps = gaps.iter().map(|g| unread(g));
                if items.is_empty() {
                    let mut s = vec![format!("*{title}*　{}", link(path, "画面を開く"))];
                    s.extend(gaps);
                    s.extend(notes.iter().map(|n| safe(n, WHY_CHARS)));
                    if *uncertain {
                        s.push("今日の MTG が無いとは言い切れません。".into());
                    }
                    sections.push(s);
                    continue;
                }
                let mut s = vec![format!(
                    "*{title}*（{about}）　{}",
                    link(path, "画面を開く")
                )];
                s.extend(gaps);
                s.extend(notes.iter().map(|n| safe(n, WHY_CHARS)));
                s.extend(capped(items));
                sections.push(s);
            }
            Read::Listed { now, path } => {
                let last = before.seen.get(kind.key());
                // 最後に読めた日から数える (長く読めなかった間は、外れていた日数に入れない)。
                let read = last
                    .and_then(|l| l.get(READ))
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(day);
                let new: Vec<String> = now
                    .iter()
                    .filter(|(id, _)| {
                        !last
                            .and_then(|l| l.get(*id))
                            .is_some_and(|at| recent(at, read))
                    })
                    .map(|(_, line)| line.clone())
                    .collect();
                let mut keep: BTreeMap<String, String> = last
                    .into_iter()
                    .flatten()
                    .filter(|(_, at)| recent(at, read))
                    .map(|(id, at)| (id.clone(), at.clone()))
                    .collect();
                keep.extend(now.keys().map(|id| (id.clone(), day.to_string())));
                keep.insert(READ.into(), day.to_string());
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
    let mut top = Vec::new();
    if !before.unsure.is_empty() {
        top.push(format!(
            "{} の知らせは、届いたか確かめられませんでした。その日に新しく入ったもので、まだ知らせていないものは、下に入れています。",
            days(&before.unsure)
        ));
    }
    if !before.failed.is_empty() {
        top.push(format!(
            "{} の知らせは、送れませんでした。",
            days(&before.failed)
        ));
    }
    if !top.is_empty() {
        sections.insert(0, top);
    }
    let blocks = sections
        .into_iter()
        .flat_map(|s| {
            // 長さは、アプリの URL を足した後の字数で見る。
            let s: Vec<String> = s
                .iter()
                .map(|l| l.replace("</", &format!("<{app_url}/")))
                .collect();
            chunks(&s)
        })
        .collect();
    Composed {
        text: Some(Text {
            headline: format!("{}の知らせ", md_week(day)),
            blocks,
        }),
        seen,
    }
}

/// 日の並び。多ければ、範囲と日数だけ。
fn days(v: &[NaiveDate]) -> String {
    match v {
        [first, .., last] if v.len() > 5 => {
            format!("{}〜{} のうち {} 日", md(*first), md(*last), v.len())
        }
        _ => v.iter().map(|d| md(*d)).collect::<Vec<_>>().join("・"),
    }
}
fn unread(what: &str) -> String {
    format!("⚠ 今日は、{}は読めませんでした。", safe(what, WHY_CHARS))
}
/// `read` は、最後に読めた日。
fn recent(at: &str, read: NaiveDate) -> bool {
    at.parse::<NaiveDate>()
        .is_ok_and(|at| (read - at).num_days() <= FORGET_DAYS)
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
    if d.unchecked > 0 {
        // 契約が終わった会社が混ざるので、名前を並べず、覚えた状態も変えない (次に読めた日に知らせる)。
        let line = format!(
            "• {name}: 契約の一覧を読めませんでした。ログインできず、契約を確かめられない会社が {} 社あります。会社ごとの知らせは、次に読めた日に入れます。",
            d.unchecked
        );
        return (vec![line], None);
    }
    if last.is_none() {
        // 最初の日は全部が「新しい」になるので、数だけを書く。
        let lines = (!d.new.is_empty()).then(|| {
            let old = d.new.iter().filter(|s| s.on < day).count();
            let old = if old > 0 {
                format!("（うち {old} 社は、前の日の記録）")
            } else {
                String::new()
            };
            format!(
                "• {name}: いま {} 社でログインできません{old}。次からは、増えた会社・直った会社だけを知らせます。",
                d.new.len()
            )
        });
        return (lines.into_iter().collect(), Some(d.keep));
    }
    // 今日の記録でなければ、いつの記録かを添える。
    let dated = |on: NaiveDate| {
        if on == day {
            String::new()
        } else {
            format!("・{} の記録", md(on))
        }
    };
    let mut lines: Vec<String> = Vec::new();
    lines.extend(d.new.iter().map(|s| {
        let on = dated(s.on);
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
    lines.extend(d.fixed.iter().map(|(n, on)| {
        let on = dated(*on);
        let on = on
            .strip_prefix('・')
            .map_or(String::new(), |t| format!("（{t}）"));
        format!("• {name}: 直った　{}{on}", escape(n))
    }));
    lines.extend(d.left.iter().map(|(n, why)| {
        format!(
            "• {name}: 対象から外れた　{}（{why}・今日読んだ一覧）",
            escape(n)
        )
    }));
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

/// 1 件の確かめること (2 行まで)。約束の文は載せず、件数だけ (名前・連絡先が入りうるため)。
fn todo(c: &DealCard) -> Vec<String> {
    let open: Vec<&Item> = c
        .items
        .iter()
        .filter(|i| i.state == ItemState::Check && !i.old && !i.event)
        .collect();
    let ours: Vec<&Item> = open
        .iter()
        .copied()
        .filter(|i| matches!(i.who, Who::Ours | Who::Both))
        .collect();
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
        lines.push(format!("弊社の作業 {} 件{late}", ours.len()));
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
