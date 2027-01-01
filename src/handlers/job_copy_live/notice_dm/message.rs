//! 知らせの文を作る (純粋な計算)。載せるのは要点の短い文と画面へのリンクだけ。
use super::store::{Before, Seen};
use super::{logins, Kind, Read, Role};
use crate::crm::talk_review::slack_bot;
use crate::handlers::helpers::group_counts;
use crate::handlers::job_copy_live::listings::{
    company_key,
    tools::{
        mtg_reminder::{
            key_of, DealCard, Item, ItemState, ReminderAnswer, SourceKind, Upcoming, Who,
        },
        proactive::{ProactiveItem, ProactiveResponse},
    },
};
use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

/// 並べる数の上限。残りは画面で見る (1 通に収めるため)。
const MAX_ITEMS: usize = 20;
/// 会社名・担当などの長さ (字)。長い名前でも 1 つの枠に収める。
const NAME_CHARS: usize = 60;
/// 会社名の後ろに足す短い名前の長さ (字)。
const LABEL_CHARS: usize = 20;
/// 読めなかったものの説明の長さ (字)。
const WHY_CHARS: usize = 200;
/// Slack の 1 つの枠に入る字数 (3,000) より少し短く。
const BLOCK_CHARS: usize = 2_800;
/// 一覧から外れてこの日数を過ぎてから戻ったものは、もう一度「新しい」とみなす (仮の値)。
const FORGET_DAYS: i64 = 14;
const CHECK_PATH: &str = "/app/listing-check";
/// 記録 (`seen`) の中で、その種類を最後に読めた日の鍵 (案件の番号は数字だけなので重ならない)。
pub(super) const READ: &str = "@read";
/// 記録 (`seen`) の `{媒体}@down` の中で、全社で止まったと知らせた日の鍵。
const DOWN: &str = "@down";
/// 週 1 回だけ並べる項目の間 (日)。
const WEEK: i64 = 7;
/// 欄を出せない理由 ([`not_shown`] に渡す)。
pub(super) const COUNTING: &str = "まだ計算が終わっていない";
pub(super) const NO_SHEET: &str = "読み先のシートがまだ設定されていない";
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
pub(super) fn safe(text: &str, max: usize) -> String {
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
pub(super) fn escape(text: &str) -> String {
    safe(text, NAME_CHARS)
}

/// 「宛先について」の行。Slack の飾り文字にはしない (& < > だけ直す)。
/// 宛先のメールアドレスの `_` などを崩さないよう、[`safe`] の読み替えはしない (枠は `verbatim`)。
fn plain_line(text: &str) -> String {
    let mut t: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(WHY_CHARS)
        .collect();
    if text.chars().count() > WHY_CHARS {
        t.push('…');
    }
    slack_bot::escape(&t)
}

/// リンク。`url` が `/` で始まれば、送るときにアプリの URL を足す ([`compose`])。
pub(super) fn link(url: &str, label: &str) -> String {
    format!("<{}|{}>", slack_bot::escape(url), escape(label))
}

/// 会社名のリンクの後ろに、短い名前を足す（「〔水戸営業所〕」）。
fn named(link_text: String, label: Option<&str>) -> String {
    match label {
        Some(l) => format!("{link_text}〔{}〕", escape(l)),
        None => link_text,
    }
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
            Read::Wait => sections.push(vec![warn(&not_shown(title, COUNTING))]),
            // 比べる相手は変えない (次に読めた日に、間に入ったものも知らせる)。
            Read::Unread(why) => sections.push(vec![warn(why)]),
            // そのまま並べる欄 (宛先について)。見出しだけ付けて、リンクは付けない。
            Read::Plain(lines) => {
                if !lines.is_empty() {
                    let mut s = vec![format!("*{title}*")];
                    s.extend(lines.iter().map(|l| plain_line(l)));
                    sections.push(s);
                }
            }
            Read::Logins(media) => {
                let mut s: Vec<String> = Vec::new();
                // 読めなかった媒体の行。会社を並べる行が無い日は、見出し (ログインできない会社) を付けない。
                let mut gaps: Vec<String> = Vec::new();
                for m in media {
                    if let logins::State::Unread(why) = &m.state {
                        gaps.push(warn(why));
                        continue;
                    }
                    let last = logins::last(&before.seen, m);
                    // 全社で止まったと知らせた日 (会社ごとの状態とは別の鍵で覚える)。
                    let down_key = format!("{}@down", m.key);
                    let down = before
                        .seen
                        .get(&down_key)
                        .and_then(|d| d.get(DOWN))
                        .and_then(|d| d.parse::<NaiveDate>().ok());
                    let (lines, keep, down_next) = login_lines(m, last, down, day);
                    s.extend(lines);
                    if let Some(keep) = keep {
                        seen.insert(m.key.into(), keep);
                    }
                    match down_next {
                        Down::Same => {}
                        Down::Started => {
                            seen.insert(down_key, [(DOWN.into(), day.to_string())].into());
                        }
                        Down::Ended => {
                            seen.remove(&down_key);
                        }
                    }
                }
                if !s.is_empty() {
                    s.insert(0, format!("*{title}*　{}", link(CHECK_PATH, "画面を開く")));
                }
                s.extend(gaps);
                if !s.is_empty() {
                    sections.push(s);
                }
            }
            Read::Daily {
                items,
                about,
                gaps,
                notes,
                rest,
                uncertain,
                path,
                weekly,
            } => {
                // 週 1 回だけの項目は、前に並べた日から 7 日たつまで出さない。無くなったら忘れ、次に出たときは初めてとする。
                let mut items = items.clone();
                if *kind == Kind::Watch {
                    let last = before.seen.get(kind.key());
                    let at = |k: &String| last.and_then(|l| l.get(k));
                    // 見られなかったものがある日は、消えたのか見えないだけか分からないので、前の日付を残す
                    let mut keep = if gaps.is_empty() {
                        BTreeMap::new()
                    } else {
                        last.cloned().unwrap_or_default()
                    };
                    for (k, line) in weekly {
                        let quiet = at(k)
                            .and_then(|d| d.parse::<NaiveDate>().ok())
                            .is_some_and(|d| (day - d).num_days() < WEEK);
                        if !quiet {
                            items.push(line.clone());
                        }
                        let on = at(k).filter(|_| quiet).cloned();
                        keep.insert(k.clone(), on.unwrap_or_else(|| day.to_string()));
                    }
                    seen.insert(kind.key().into(), keep);
                }
                let items = &items;
                if items.is_empty() && rest.is_empty() && notes.is_empty() && !uncertain {
                    continue;
                }
                let gaps = gaps.iter().map(|g| unread(g));
                if items.is_empty() {
                    let mut s = vec![format!("*{title}*　{}", link(path, "画面を開く"))];
                    s.extend(gaps);
                    s.extend(notes.iter().map(|n| safe(n, WHY_CHARS)));
                    // 並べなかった会社の 1 行は、並べる数の上限で切らない (項目の後ろ)。
                    s.extend(rest.iter().cloned());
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
                s.extend(rest.iter().cloned());
                sections.push(s);
            }
            Read::Listed { now, path } => {
                let last = before.seen.get(kind.key());
                // 最後に読めた日から数える (長く読めなかった間は、外れていた日数に入れない)。
                let read = last
                    .and_then(|l| l.get(READ))
                    .and_then(|d| d.parse().ok())
                    .unwrap_or(day);
                // 自分の番号か、同じ求人に付く前の契約の番号が前の記録にあれば、新しく入っていない
                // (契約が切り替わっただけ)。
                let new: Vec<String> = now
                    .iter()
                    .filter(|(id, item)| {
                        !item.told
                            && !std::iter::once(id.as_str())
                                .chain(item.earlier.iter().map(String::as_str))
                                .any(|k| {
                                    last.and_then(|l| l.get(k))
                                        .is_some_and(|at| recent(at, read))
                                })
                    })
                    .map(|(_, item)| item.line.clone())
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
/// 欄を出せない日の 1 文。`why` は「…ため」に続く形。
pub(super) fn not_shown(title: &str, why: &str) -> String {
    format!("「{title}」は、{why}ため、今日は出せません。")
}
fn warn(text: &str) -> String {
    format!("⚠ {}", safe(text, WHY_CHARS))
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
/// 件数に桁の区切りを入れ、1 つの枠に入る長さで分ける (項目の途中では切らない)。
fn chunks(lines: &[String]) -> Vec<String> {
    let lines: Vec<String> = (lines.iter()).map(|l| group_counts(l)).collect();
    let mut out: Vec<String> = Vec::new();
    for l in &lines {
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

/// 全社で止まったと知らせた記録 (`{媒体}@down`) をどうするか。
enum Down {
    /// 変えない。
    Same,
    /// 今日、始まったと知らせた。
    Started,
    /// 終わったので消す。
    Ended,
}

/// 1 つの媒体の行と、次に比べるための状態 (変えないなら None)。
fn login_lines(
    m: &logins::Media,
    last: Option<&BTreeMap<String, String>>,
    down: Option<NaiveDate>,
    day: NaiveDate,
) -> (Vec<String>, Option<BTreeMap<String, String>>, Down) {
    let name = m.name;
    let c = match &m.state {
        // 呼ぶ側が先に分けている。
        logins::State::Unread(_) => return (Vec::new(), None, Down::Same),
        logins::State::AllDown { companies, on } => {
            // 始めた日に 1 行だけ出す。続いている間は出さず、記録も変えない。
            if down.is_some() {
                return (Vec::new(), None, Down::Same);
            }
            let line = format!(
                "• {name}: 全社（{companies} 社）でログインできませんでした（{} の取得）。会社ごとではなく、共通の原因とみられます。",
                md(*on)
            );
            return (vec![line], None, Down::Started);
        }
        logins::State::Read(c) => c,
    };
    // 全社で止まったと知らせた後、まだ 1 社もログインできていなければ、続いているとみなす
    // (会社ごとの行・一覧を読めない行も出さず、覚えた状態も変えない)。
    if down.is_some() && !c.opened {
        return (Vec::new(), None, Down::Same);
    }
    // 全社で止まっていたのが戻った日は、先頭に 1 行出す。
    let mut lines: Vec<String> = down
        .map(|on| {
            format!(
                "• {name}: 全社でログインできない状態は終わりました（{} に知らせた分）",
                md(on)
            )
        })
        .into_iter()
        .collect();
    let down = if down.is_some() {
        Down::Ended
    } else {
        Down::Same
    };
    // アカウントの一覧を読めなかった日は、黙らない。
    let unread_list = || {
        c.listed
            .is_none()
            .then(|| format!("• {name}: アカウントの一覧を読めませんでした"))
    };
    let none = BTreeMap::new();
    let d = logins::diff(c, last.unwrap_or(&none), day);
    if d.unchecked > 0 {
        // 契約が終わった会社が混ざるので、名前を並べず、覚えた状態も変えない (次に読めた日に知らせる)。
        lines.push(format!(
            "• {name}: 契約の一覧を読めませんでした。ログインできず、契約を確かめられない会社が {} 社あります。会社ごとの知らせは、次に読めた日に入れます。",
            d.unchecked
        ));
        lines.extend(unread_list());
        return (lines, None, down);
    }
    if last.is_none() {
        // 最初の日は全部が「新しい」になるので、数だけを書く。
        let count = (!d.new.is_empty()).then(|| {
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
        lines.extend(count);
        lines.extend(unread_list());
        return (lines, Some(d.keep), down);
    }
    // 今日の記録でなければ、いつの記録かを添える。
    let dated = |on: NaiveDate| {
        if on == day {
            String::new()
        } else {
            format!("・{} の記録", md(on))
        }
    };
    let mut body: Vec<String> = Vec::new();
    body.extend(d.new.iter().map(|s| {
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
    body.extend(d.fixed.iter().map(|(n, on)| {
        let on = dated(*on);
        let on = on
            .strip_prefix('・')
            .map_or(String::new(), |t| format!("（{t}）"));
        format!("• {name}: 直った　{}{on}", escape(n))
    }));
    body.extend(d.left.iter().map(|(n, why)| {
        format!(
            "• {name}: 対象から外れた　{}（{why}・今日読んだ一覧）",
            escape(n)
        )
    }));
    let mut body = capped(&body);
    if d.vanished > 0 {
        body.push(format!(
            "• {name}: アカウントの一覧から消えた会社が {} 社あります（直ったかは分かりません）",
            d.vanished
        ));
    }
    lines.extend(body);
    lines.extend(unread_list());
    (lines, Some(d.keep), down)
}

// ───────── 会社名の後ろに足す短い名前 ─────────

/// 会社名を取引名の中で見分ける形 (NFKC・小文字・空白と「・」「．」「.」を除く)。
/// 2 つ目の値は、正規化した 1 字ごとの元の位置 (バイト)。
fn alike(s: &str) -> (String, Vec<(usize, usize)>) {
    let mut norm = String::new();
    let mut at = Vec::new();
    for (i, c) in s.char_indices() {
        let span = (i, i + c.len_utf8());
        for n in c.nfkc() {
            if n.is_whitespace() || matches!(n, '・' | '．' | '.') {
                continue;
            }
            for l in n.to_lowercase() {
                norm.push(l);
                at.push(span);
            }
        }
    }
    (norm, at)
}

/// 取引名を「＿」「_」で区切って、会社名より前の区切り (契約) と、会社名を除いた残り (場所)。
/// 会社名が見つからなければ、契約は無く、場所は取引名の全体。
fn parts_of(company: &str, deal: &str) -> (Option<String>, Option<String>) {
    let want = alike(company).0;
    let segs: Vec<&str> = deal.split(['＿', '_']).collect();
    let found = if want.is_empty() {
        None
    } else {
        segs.iter().position(|s| alike(s).0.contains(&want))
    };
    let Some(i) = found else {
        return (None, Some(deal.to_string()));
    };
    let contract = (!segs[..i].is_empty()).then(|| segs[..i].join("＿"));
    let (norm, at) = alike(segs[i]);
    let Some(p) = norm.find(&want) else {
        return (contract, None);
    };
    let first = norm[..p].chars().count();
    let last = norm[..p + want.len()].chars().count() - 1;
    let mut place: Vec<&str> = vec![segs[i][..at[first].0].trim(), segs[i][at[last].1..].trim()];
    place.extend(segs[i + 1..].iter().map(|s| s.trim()));
    let place: Vec<&str> = place.into_iter().filter(|s| !s.is_empty()).collect();
    (contract, (!place.is_empty()).then(|| place.join("＿")))
}

/// 前後の空白と、かっこの片割れ (開いたまま・閉じたまま) を除く。
fn tidy(s: &str) -> String {
    let chars: Vec<char> = s.trim().chars().collect();
    let mut keep = vec![true; chars.len()];
    let mut open: Vec<usize> = Vec::new();
    for (i, c) in chars.iter().enumerate() {
        match *c {
            '（' | '(' => open.push(i),
            '）' | ')' if open.pop().is_none() => keep[i] = false,
            _ => {}
        }
    }
    for i in open {
        keep[i] = false;
    }
    chars
        .iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(c, _)| *c)
        .collect::<String>()
        .trim()
        .to_string()
}

/// 短い名前。長いものは切って「…」を足す。
fn short(s: &str) -> String {
    let t = tidy(s);
    if t.chars().count() > LABEL_CHARS {
        let cut: String = t.chars().take(LABEL_CHARS).collect();
        format!("{}…", tidy(&cut))
    } else {
        t
    }
}

/// 同じ会社が並ぶ・別の契約があるときに、会社名の後ろへ足す短い名前。
/// rows は (会社名, 取引名)。その会社の中で見分けがつくときだけ Some。
pub(super) fn labels(rows: &[(&str, &str)], shared: &HashSet<String>) -> Vec<Option<String>> {
    let keys: Vec<String> = rows.iter().map(|(c, _)| company_key(c)).collect();
    let mut companies: HashMap<String, usize> = HashMap::new();
    for k in &keys {
        *companies.entry(k.clone()).or_default() += 1;
    }
    // (契約, 場所)。場所があれば場所、無ければ契約。どちらも無ければ None。
    let parts: Vec<(Option<String>, Option<String>)> =
        rows.iter().map(|(c, d)| parts_of(c, d)).collect();
    let first: Vec<Option<String>> = parts
        .iter()
        .map(|(contract, place)| place.clone().or_else(|| contract.clone()))
        .collect();
    let mut same: HashMap<(String, String), usize> = HashMap::new();
    for (i, label) in first.iter().enumerate() {
        if let Some(l) = label {
            *same.entry((keys[i].clone(), l.clone())).or_default() += 1;
        }
    }
    (0..rows.len())
        .map(|i| -> Option<String> {
            let key = &keys[i];
            if companies.get(key).copied().unwrap_or(0) < 2 && !shared.contains(key) {
                return None;
            }
            let label = first[i].clone()?;
            // 同じ会社・同じ短い名前が並んだら、契約の名前を前に足す。
            let full = match parts[i].0.as_deref() {
                Some(c)
                    if c != label.as_str()
                        && same
                            .get(&(key.clone(), label.clone()))
                            .is_some_and(|n| *n >= 2) =>
                {
                    format!("{c} {label}")
                }
                _ => label,
            };
            Some(short(&full))
        })
        .collect()
}

// ───────── 応募が急に減った案件 ─────────

/// 「新しく入った」かを見分けるための、1 行と前の契約の番号。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Listed {
    pub(super) line: String,
    /// 同じ求人に付いている、終わった契約の番号 (契約が切り替わっただけかを見分ける)。
    pub(super) earlier: Vec<String>,
    /// 同じ 1 通の「やること」に、応募の減りとして名前が出ている (ここには並べず、知らせたものとして覚える)。
    pub(super) told: bool,
}

/// 急に減った案件すべて (番号 → 1 行と前の契約の番号)。画面のどの欄にあっても入れる。
pub(super) fn drops(r: &ProactiveResponse, shared: &HashSet<String>) -> BTreeMap<String, Listed> {
    let items: Vec<(&ProactiveItem, &str)> = r
        .open
        .iter()
        .flat_map(|o| &o.items)
        .map(|i| (i, ""))
        .chain(r.acted.iter().map(|i| (i, "手を打った後")))
        .chain(r.expiring.iter().map(|i| (i, "満了 30 日以内")))
        .chain(r.long.iter().map(|i| (i, "減ってから 12 週を過ぎた")))
        .chain(
            r.expired
                .iter()
                .filter_map(|e| e.item.as_ref())
                .map(|i| (i, "満了日を過ぎた契約")),
        )
        .collect();
    // 短い名前は、いま急に減っている案件の全部で見て決める。
    let rows: Vec<(&str, &str)> = items
        .iter()
        .map(|(i, _)| (i.company.as_str(), i.deal_name.as_str()))
        .collect();
    let labels = labels(&rows, shared);
    let mut out = BTreeMap::new();
    for ((i, section), label) in items.iter().zip(labels) {
        let since = i
            .row
            .since
            .as_deref()
            .map_or(String::new(), |s| format!("（{s}から）"));
        let section = if section.is_empty() {
            String::new()
        } else {
            format!("・{section}")
        };
        out.insert(
            i.deal_id.clone(),
            Listed {
                line: format!(
                    "• {}（{}）　応募 {}{}{section}",
                    named(
                        link(&format!("/app/job-copy?deal={}", i.deal_id), &i.company),
                        label.as_deref()
                    ),
                    escape(&i.owner),
                    escape(&i.row.counts),
                    escape(&since),
                ),
                earlier: i.earlier.clone(),
                told: false,
            },
        );
    }
    out
}

// ───────── 今日の MTG ─────────

/// 今日の MTG の並べ方。
pub(super) struct Meetings {
    /// 並べる会社 (1 件 1〜3 行)。
    pub(super) items: Vec<String>,
    /// 並べなかった会社の 1 行 (無ければ空)。
    pub(super) rest: Vec<String>,
    /// メールからの推定の時刻不明を除いた、その日の MTG の件数。
    pub(super) all: usize,
}

/// その日に MTG がある案件。
/// メールからの推定だけで時刻が無いものは、予定として確かめられないので外す (並べず、件数にも入れない)。
fn cards_on(a: &ReminderAnswer, day: NaiveDate) -> Vec<(&DealCard, &Upcoming)> {
    let day = day.to_string();
    a.cards
        .iter()
        .filter_map(|c| {
            let up = c.upcoming.iter().find(|u| u.date == day)?;
            let guess_only = up.time.is_none()
                && up.sources.iter().map(|s| s.kind).min() == Some(SourceKind::Mail);
            (!guess_only).then_some((c, up))
        })
        .collect()
}

/// 「今日の MTG」の欄に出るもの (同じ 1 通の「やること」には並べない。D159)。
#[derive(Default)]
pub(super) struct InMtg {
    /// 今日 MTG がある案件。
    pub(super) deals: HashSet<String>,
    /// 「弊社の作業」の件数に入っている約束の番号 (「やること」の番号と同じ)。
    pub(super) promises: HashSet<String>,
}

pub(super) fn in_mtg(a: &ReminderAnswer, day: NaiveDate) -> InMtg {
    let mut out = InMtg::default();
    for (c, _) in cards_on(a, day) {
        out.deals.insert(c.deal_id.clone());
        out.promises.extend(
            ours_items(c)
                .into_iter()
                .filter(|i| i.who == Who::Ours)
                .map(|i| key_of(c, i)),
        );
    }
    out
}

/// 今日の MTG。弊社の作業が残る会社だけを並べる
/// (期限を過ぎた作業がある会社が先。その中は時刻の順、時刻の分からないものは最後)。
/// `prep` は、「定期 MTG の準備」がまだ済みになっていない案件 (「やること」の行をここにまとめる)。
pub(super) fn meetings(
    a: &ReminderAnswer,
    day: NaiveDate,
    shared: &HashSet<String>,
    prep: &HashSet<String>,
) -> Meetings {
    let cards = cards_on(a, day);
    // 短い名前は、並べる会社だけでなく、推定を除いた当日の全部で見て決める。
    let rows: Vec<(&str, &str)> = cards
        .iter()
        .map(|(c, _)| (c.company.as_str(), c.deal_name.as_str()))
        .collect();
    let labels = labels(&rows, shared);
    let mut out: Vec<(bool, Option<&str>, String)> = Vec::new();
    let mut left = 0;
    for ((c, up), label) in cards.iter().zip(labels) {
        let ours = ours_items(c);
        let prep = prep.contains(&c.deal_id);
        if ours.is_empty() && !prep {
            left += 1;
            continue;
        }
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
            named(link(&c.page_url, &c.company), label.as_deref()),
            escape(&c.owner_name),
            link(&path, "確かめる")
        )];
        lines.extend(todo(c, prep).into_iter().map(|l| format!("　　{l}")));
        out.push((
            ours.iter().any(|i| i.overdue),
            up.time.as_deref(),
            lines.join("\n"),
        ));
    }
    // 期限を過ぎた弊社の作業がある会社が先。その中は時刻の順、時刻の分からないものは最後。
    out.sort_by(|a, b| {
        (std::cmp::Reverse(a.0), a.1.is_none(), a.1).cmp(&(
            std::cmp::Reverse(b.0),
            b.1.is_none(),
            b.1,
        ))
    });
    let rest = (left > 0)
        .then(|| {
            format!(
                "ほか {left} 件は、弊社の作業が見つかっていません（お客様の作業だけ・だれの作業か分からないものを含む）。{}",
                link(REMINDER_PATH, "画面で見る")
            )
        })
        .into_iter()
        .collect();
    Meetings {
        items: out.into_iter().map(|(_, _, l)| l).collect(),
        rest,
        all: cards.len(),
    }
}

/// まだ確かめていない・古くない・予定だけでない作業。
fn open_items(c: &DealCard) -> Vec<&Item> {
    c.items
        .iter()
        .filter(|i| i.state == ItemState::Check && !i.old && !i.event)
        .collect()
}

/// そのうち、弊社の作業 (お客様と両方のものも)。
fn ours_items(c: &DealCard) -> Vec<&Item> {
    open_items(c)
        .into_iter()
        .filter(|i| matches!(i.who, Who::Ours | Who::Both))
        .collect()
}

/// 1 件の確かめること (2 行まで)。約束の文は載せず、件数だけ (名前・連絡先が入りうるため)。
fn todo(c: &DealCard, prep: bool) -> Vec<String> {
    let open = open_items(c);
    let ours = ours_items(c);
    let customer = open.iter().filter(|i| i.who == Who::Customer).count();
    let unknown = open.len() - ours.len() - customer;
    let mut lines = Vec::new();
    if prep {
        lines.push("定期 MTG の準備が、まだ「済み」になっていません".to_string());
        lines.push("終わったら、まとめと宿題を今日中に送る".to_string());
    }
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
    if open.is_empty() && !prep {
        rest.insert(0, "記録からは、残っている作業は見つかりません".into());
    }
    if !rest.is_empty() {
        lines.push(rest.join("・"));
    }
    lines
}
