//! メール 1 通から MTG の実施・予定・候補の日を読む決まり (Python の `consulting_mtg_mail/extract.py`)。
//!
//! 正規表現の読みだけで、本文はどこにも残さない・送らない。判定の順と言葉は Python と同じにする
//! (変えると、前回までの読み (`CS_日次状態` の `mail_history_signals`) と食い違う)。

use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use fancy_regex::Regex;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

pub fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("JST")
}

fn rx(p: &str) -> Regex {
    Regex::new(p).expect("regex")
}

/// NFKC
pub fn nfkc(s: &str) -> String {
    s.nfkc().collect()
}

/// 先頭から n 文字 (Python の `s[:n]`)
pub fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn is_match(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

/// 全角英数を半角に寄せ、空白を潰す (Python の `normalize`)
pub fn normalize(s: &str) -> String {
    static WS: LazyLock<Regex> = LazyLock::new(|| rx(r"[ \t　]+"));
    if s.is_empty() {
        return String::new();
    }
    WS.replace_all(&nfkc(s), " ").into_owned()
}

/// (返信・転送の印を外した件名, 印があったか)
pub fn strip_reply_prefix(subject: &str) -> (String, bool) {
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| rx(r"(?i)^\s*(?:(?:re|fw|fwd|返信|転送)\s*[:：]\s*)+"));
    let s = normalize(subject);
    let core = PREFIX.replace(&s, "").into_owned();
    let changed = core != s;
    (core, changed)
}

/// `hs_timestamp` (UTC の ISO) を日本時間に (Python の `parse_ts`)
pub fn parse_ts(ts: &str) -> Option<DateTime<FixedOffset>> {
    let t = ts.trim();
    if t.is_empty() {
        return None;
    }
    let t = t.replace('Z', "+00:00");
    if let Ok(d) = DateTime::parse_from_rfc3339(&t) {
        return Some(d.with_timezone(&jst()));
    }
    let t2 = t.replacen(' ', "T", 1);
    if let Ok(d) = DateTime::parse_from_rfc3339(&t2) {
        return Some(d.with_timezone(&jst()));
    }
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(n) = NaiveDateTime::parse_from_str(&t2, f) {
            return Some(Utc.from_utc_datetime(&n).with_timezone(&jst()));
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(&t, "%Y-%m-%d") {
        return Some(
            Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0)?)
                .with_timezone(&jst()),
        );
    }
    None
}

/// Python の `datetime.isoformat()` (秒未満は 0 でなければ 6 桁)
pub fn py_iso(d: &DateTime<FixedOffset>) -> String {
    let us = d.timestamp_subsec_micros();
    if us == 0 {
        d.format("%Y-%m-%dT%H:%M:%S%:z").to_string()
    } else {
        format!(
            "{}.{:06}{}",
            d.format("%Y-%m-%dT%H:%M:%S"),
            us,
            d.format("%:z")
        )
    }
}

/// 年なしの月日にあてる年の探索窓
const MAX_FUTURE_DAYS: i64 = 120;
const MAX_PAST_DAYS: i64 = 90;

fn mk(y: i32, m: u32, d: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(y, m, d)
}

/// 送信日にいちばん近い年 (窓の外なら None)
pub fn nearest_year(m: u32, d: u32, base: NaiveDate) -> Option<NaiveDate> {
    let mut best: Option<NaiveDate> = None;
    for y in [base.year() - 1, base.year(), base.year() + 1] {
        let Some(c) = mk(y, m, d) else { continue };
        match best {
            None => best = Some(c),
            Some(b) if (c - base).num_days().abs() < (b - base).num_days().abs() => best = Some(c),
            _ => {}
        }
    }
    let best = best?;
    let off = (best - base).num_days();
    if !(-MAX_PAST_DAYS..=MAX_FUTURE_DAYS).contains(&off) {
        return None;
    }
    Some(best)
}

fn num(s: &str) -> Option<i64> {
    s.parse().ok()
}

/// 文字の位置 (バイト → 何文字目)
pub fn char_pos(s: &str, byte: usize) -> usize {
    s[..byte].chars().count()
}

/// 本文・件名の日付 (日付, 年が明記されていたか, 出現位置 (文字))。`text` は normalize する
pub fn find_dates(text: &str, base: NaiveDate) -> Vec<(NaiveDate, bool, usize)> {
    static YMD_JP: LazyLock<Regex> =
        LazyLock::new(|| rx(r"(\d{4})\s*年\s*(\d{1,2})\s*月\s*(\d{1,2})\s*日"));
    static YMD_SL: LazyLock<Regex> =
        LazyLock::new(|| rx(r"(?<!\d)(20\d{2})\s*[/\-]\s*(\d{1,2})\s*[/\-]\s*(\d{1,2})(?!\d)"));
    static MD_JP: LazyLock<Regex> = LazyLock::new(|| rx(r"(?<!\d)(\d{1,2})\s*月\s*(\d{1,2})\s*日"));
    static MD_SL: LazyLock<Regex> = LazyLock::new(|| {
        rx(r"(?<!\d)(1[0-2]|0?[1-9])\s*/\s*(3[01]|[12]\d|0?[1-9])(?!\d)(?!\s*[/\-]\s*\d)")
    });
    if text.is_empty() {
        return Vec::new();
    }
    let s = normalize(text);
    let mut out: Vec<(NaiveDate, bool, usize)> = Vec::new();
    let mut taken: Vec<(usize, usize)> = Vec::new();
    for r in [&*YMD_JP, &*YMD_SL] {
        for c in r.captures_iter(&s).flatten() {
            let m0 = c.get(0).expect("m0");
            let (Some(y), Some(mo), Some(da)) = (
                num(c.get(1).map_or("", |m| m.as_str())),
                num(c.get(2).map_or("", |m| m.as_str())),
                num(c.get(3).map_or("", |m| m.as_str())),
            ) else {
                continue;
            };
            let start = char_pos(&s, m0.start());
            let end = start + m0.as_str().chars().count();
            if let Some(d) = mk(y as i32, mo as u32, da as u32) {
                let off = (d - base).num_days();
                if (-MAX_PAST_DAYS * 3..=MAX_FUTURE_DAYS * 3).contains(&off) {
                    out.push((d, true, start));
                }
            }
            taken.push((start, end));
        }
    }
    let covered = |p: usize| taken.iter().any(|(a, b)| *a <= p && p < *b);
    for r in [&*MD_JP, &*MD_SL] {
        for c in r.captures_iter(&s).flatten() {
            let m0 = c.get(0).expect("m0");
            let start = char_pos(&s, m0.start());
            if covered(start) {
                continue;
            }
            let (Some(mo), Some(da)) = (
                num(c.get(1).map_or("", |m| m.as_str())),
                num(c.get(2).map_or("", |m| m.as_str())),
            ) else {
                continue;
            };
            if !((1..=12).contains(&mo) && (1..=31).contains(&da)) {
                continue;
            }
            if let Some(d) = nearest_year(mo as u32, da as u32, base) {
                out.push((d, false, start));
            }
        }
    }
    out.sort_by_key(|x| x.2);
    out
}

pub const MTG_WORD: &str =
    r"(?:お打ち?合わ?せ|打ち?合わ?せ|MTG|ミーティング|面談|商談|web面談|ご面談)";
const NL: &str = r"[^。\n]";

struct Rules {
    thanks_subj: Regex,
    thanks_body: Regex,
    thanks_loose: Regex,
    phone_thanks: Regex,
    invite_subj: Regex,
    invite_body: Regex,
    future: Regex,
    scheduling: Regex,
    resched: Regex,
    zoom: Regex,
    subj_appt: Regex,
    not_mtg: Regex,
    has_mtg: Regex,
    quote_split: Regex,
    fw: Regex,
    application: Regex,
    same_day: Regex,
    senjitsu: Regex,
    nichiji: Regex,
}

static R: LazyLock<Rules> = LazyLock::new(|| {
    let w = MTG_WORD;
    Rules {
        thanks_subj: rx(&format!("(?i)(?:御礼|お礼).*{w}|{w}.*(?:御礼|お礼)")),
        thanks_body: rx(&format!(
            "(?i)(?:本日|先ほど|先程|只今|ただいま|この度|先日|昨日)は{NL}{{0,60}}{w}\
             {NL}{{0,60}}(?:ありがとう|有難う|感謝)\
             |{w}{NL}{{0,10}}の?お時間を{NL}{{0,20}}(?:いただき|頂き|頂戴|ちょうだい)\
             |{w}(?:にて|では|で|内で){NL}{{0,40}}(?:ありがとう|有難う)"
        )),
        thanks_loose: rx(&format!(
            "(?i)(?:本日|先ほど|先程)は{NL}{{0,40}}お時間を?{NL}{{0,20}}\
             (?:いただき|頂き|頂戴|ちょうだい){NL}{{0,30}}(?:ありがとう|有難う)"
        )),
        phone_thanks: rx(&format!(
            "(?i)(?:本日|先ほど|先程|只今|ただいま|この度|先日|昨日)は{NL}{{0,60}}\
             (?:お電話|電話){NL}{{0,60}}(?:ありがとう|有難う)"
        )),
        invite_subj: rx(&format!(
            "(?i){w}.*(?:ご案内|案内|リマインド|日程|に関しまして|につきまして|について\
             |のご連絡|確定)\
             |(?:ご案内|リマインド).*{w}\
             |\\d{{1,2}}\\s*月\\s*\\d{{1,2}}\\s*日.*{w}"
        )),
        invite_body: rx(&format!(
            "(?i){w}{NL}{{0,20}}(?:リマインド|ご案内|の御案内)\
             |より予定(?:させて)?(?:いただ|頂)\
             |お時間になりましたら{NL}{{0,25}}(?:ご入室|ご参加|入室|参加|お待ち)\
             |下記(?:に)?zoom\\s*url"
        )),
        future: rx(&format!(
            "(?i)お時間になりましたら|ご入室(?:を)?お願い\
             |下記(?:の)?リンク{NL}{{0,15}}(?:ご参加|参加)\
             |リマインド|より予定(?:させて)?(?:いただ|頂)\
             |当日(?:は|の){NL}{{0,25}}(?:よろしく|宜しく|お待ち|ご準備)"
        )),
        scheduling: rx(&format!(
            "(?i)候補(?:日|日時)|ご都合{NL}{{0,20}}(?:いかが|よろしい|お聞かせ|ご教示)\
             |下記(?:の)?日程|以下(?:の)?日程|日程(?:の)?調整|ご希望の日時"
        )),
        resched: rx(r"(?i)リスケ|日程(?:の)?(?:変更|再調整)|延期|中止|キャンセル|お流れ"),
        zoom: rx(r"(?i)zoom\.us/(?:j|w|rec)/(\d{9,12})"),
        subj_appt: rx(&format!(
            "(\\d{{1,2}})\\s*月\\s*(\\d{{1,2}})\\s*日[^】\\n]{{0,12}}(?:から)?の?{w}"
        )),
        not_mtg: rx(
            "応募|請求書|求人票|求人の|修正求人|初稿|出稿|書類回収|面接|内定|入社\
             |採用状況|口座|ご請求|お見積|契約書|お電話の(?:御礼|お礼)",
        ),
        has_mtg: rx(&format!("(?i){w}")),
        quote_split: rx(r"(?im)^\s*(?:>|On .+wrote:|[-_]{2,}.*(?:Original|元の)|差出人:|From:)"),
        fw: rx(r"(?i)(?:fw|fwd|転送)\s*[:：]"),
        application: rx(r"応募者(?:発生|情報)?のご連絡|応募(?:者)?発生の(?:ご連絡|お知らせ)"),
        same_day: rx(r"本日|先ほど|先程|只今|ただいま"),
        senjitsu: rx(r"先日は"),
        nichiji: rx(r"日時[^\n]{0,4}[:：]?\s*([^\n]{0,30})"),
    }
});

const BODY_HEAD: usize = 600;

/// 引用より前の本文 (Python の `re.split(...)[0]`)
pub fn before_quote(text: &str) -> &str {
    match R.quote_split.find(text) {
        Ok(Some(m)) => &text[..m.start()],
        _ => text,
    }
}

/// 本文の書き出し (引用を外して 600 文字)
pub fn body_head(text: &str) -> String {
    head_chars(&normalize(before_quote(text)), BODY_HEAD)
}

pub fn has_mtg_word(s: &str) -> bool {
    is_match(&R.has_mtg, s)
}

pub fn application_report(direction: &str, subject: &str) -> bool {
    direction == "EMAIL" && is_match(&R.application, &strip_reply_prefix(subject).0)
}

#[derive(Debug, Clone, Default)]
pub struct Class {
    pub core_subject: String,
    pub is_reply: bool,
    pub reply_only: bool,
    pub thanks: bool,
    pub thanks_subj: bool,
    pub thanks_body: bool,
    pub phone_thanks: bool,
    pub thanks_loose: bool,
    pub invite: bool,
    pub invite_subj: bool,
    pub scheduling: bool,
    pub resched: bool,
    pub future: bool,
    pub zoom: bool,
    pub off_topic: bool,
}

/// 1 通を型に分ける (Python の `classify`)
pub fn classify(subject: &str, text: &str, clean_quotes: bool) -> Class {
    let (core, is_reply) = strip_reply_prefix(subject);
    let head = if clean_quotes {
        body_head(text)
    } else {
        head_chars(&normalize(text), BODY_HEAD)
    };
    let thanks_subj = is_match(&R.thanks_subj, &core);
    let mut thanks_body = is_match(&R.thanks_body, &head);
    let mut thanks_loose = is_match(&R.thanks_loose, &head);
    let invite_subj = is_match(&R.invite_subj, &core);
    let mut invite_body = is_match(&R.invite_body, &head);
    let mut sched = is_match(&R.scheduling, &head);
    let off_topic = is_match(&R.not_mtg, &core) && !is_match(&R.subj_appt, &core);
    if off_topic && !thanks_subj && !invite_subj {
        thanks_body = false;
        thanks_loose = false;
        invite_body = false;
        sched = false;
    }
    let ns = normalize(subject);
    let plen = ns.chars().count().saturating_sub(core.chars().count());
    let prefix = head_chars(&ns, plen);
    Class {
        reply_only: is_reply && !is_match(&R.fw, &prefix),
        core_subject: core,
        is_reply,
        thanks: thanks_subj || thanks_body,
        thanks_subj,
        thanks_body,
        phone_thanks: is_match(&R.phone_thanks, &head),
        thanks_loose,
        invite: invite_subj || invite_body,
        invite_subj,
        scheduling: sched,
        resched: is_match(&R.resched, &head),
        future: is_match(&R.future, &head),
        zoom: is_match(&R.zoom, &normalize(text)),
        off_topic,
    }
}

/// `extract` に渡すメール (件名・本文・送信時刻・向き)
#[derive(Debug, Clone, Default)]
pub struct Mail<'a> {
    pub subject: &'a str,
    pub text: &'a str,
    pub ts: &'a str,
    pub direction: &'a str,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Opts<'a> {
    pub loose_thanks: bool,
    pub reply_thanks: bool,
    pub previous_thanks: bool,
    pub planned_dates: &'a [String],
}

fn hit(
    kind: &str,
    date: Value,
    basis: &str,
    conf: &str,
    sent: &str,
    extra: Option<Value>,
    c: &Class,
) -> Value {
    let mut m = Map::new();
    m.insert("kind".into(), json!(kind));
    m.insert("date".into(), date);
    m.insert("basis".into(), json!(basis));
    m.insert("confidence".into(), json!(conf));
    m.insert("sent".into(), json!(sent));
    if let Some(e) = extra {
        m.insert("candidates".into(), e);
    }
    m.insert("scheduling".into(), json!(c.scheduling));
    m.insert("resched".into(), json!(c.resched));
    m.insert("zoom".into(), json!(c.zoom));
    m.insert("is_reply".into(), json!(c.is_reply));
    Value::Object(m)
}

/// 1 通から「実施した事実」か「予定日」か「候補日」を取り出す (Python の `extract`)。判定の順:
/// 件名の日時つきアポ → 未来の印 → 御礼 → 案内 → 調整
pub fn extract(mail: &Mail, o: Opts) -> Option<Value> {
    let sent = parse_ts(mail.ts)?;
    let sent_s = py_iso(&sent);
    let base = sent.date_naive();
    let clean = o.reply_thanks || o.previous_thanks;
    let c = classify(mail.subject, mail.text, clean);
    let core = c.core_subject.clone();
    let head = if clean {
        body_head(mail.text)
    } else {
        head_chars(&normalize(mail.text), BODY_HEAD)
    };
    let outbound = mail.direction == "EMAIL";
    let subj_date = R.subj_appt.captures(&core).ok().flatten().and_then(|m| {
        let mo = num(m.get(1)?.as_str())?;
        let da = num(m.get(2)?.as_str())?;
        nearest_year(u32::try_from(mo).ok()?, u32::try_from(da).ok()?, base)
    });
    let dates_subj = find_dates(&core, base);
    let mut uniq_body: Vec<NaiveDate> = find_dates(&head, base).into_iter().map(|d| d.0).collect();
    uniq_body.sort();
    uniq_body.dedup();
    let as_candidates = || {
        let cands: Vec<Value> = uniq_body.iter().map(|d| json!(d.to_string())).collect();
        hit(
            "candidates",
            Value::Null,
            "日程調整の候補日",
            "参考",
            &sent_s,
            Some(Value::Array(cands)),
            &c,
        )
    };
    let pick_planned = || -> Option<(NaiveDate, &'static str)> {
        if let Some(d) = subj_date {
            return Some((d, "件名の日時つきアポ"));
        }
        if let Some(d) = dates_subj.first() {
            return Some((d.0, "件名の日付"));
        }
        if c.is_reply {
            return None;
        }
        if uniq_body.len() == 1 {
            return Some((uniq_body[0], "案内・リマインド本文の日付"));
        }
        if uniq_body.len() > 1 {
            if let Ok(Some(mm)) = R.nichiji.captures(&head) {
                let got = find_dates(mm.get(1).map_or("", |m| m.as_str()), base);
                if let Some(g) = got.first() {
                    return Some((g.0, "本文の「日時：」行"));
                }
            }
        }
        None
    };
    let has_mtg = has_mtg_word(&core) || has_mtg_word(&head);
    if subj_date.is_some() || (c.future && has_mtg && !c.off_topic) {
        if c.scheduling && subj_date.is_none() && uniq_body.len() > 1 {
            return Some(as_candidates());
        }
        let (d, basis) = pick_planned()?;
        let conf = if subj_date.is_some() && c.zoom {
            "高"
        } else {
            "中"
        };
        return Some(hit(
            "planned",
            json!(d.to_string()),
            basis,
            conf,
            &sent_s,
            None,
            &c,
        ));
    }
    let mut thanks = c.thanks || (o.loose_thanks && c.thanks_loose && !c.off_topic);
    if c.phone_thanks && !c.thanks_body {
        thanks = false;
    }
    if thanks
        && outbound
        && (!c.is_reply || (o.reply_thanks && c.reply_only && c.thanks_subj && c.thanks_body))
    {
        let same_day = is_match(&R.same_day, &head);
        if !same_day {
            if o.previous_thanks && is_match(&R.senjitsu, &head) && c.thanks_body {
                let eligible: Vec<NaiveDate> = o
                    .planned_dates
                    .iter()
                    .filter_map(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                    .filter(|d| {
                        let n = (base - *d).num_days();
                        0 < n && n <= 7
                    })
                    .collect();
                if let Some(mx) = eligible.iter().max() {
                    return Some(hit(
                        "held",
                        json!(mx.to_string()),
                        "先日は御礼と直前7日以内の予定日",
                        "中",
                        &sent_s,
                        None,
                        &c,
                    ));
                }
            }
            return None;
        }
        let conf = if c.thanks_subj { "高" } else { "中" };
        return Some(hit(
            "held",
            json!(base.to_string()),
            "御礼メールの送信日",
            conf,
            &sent_s,
            None,
            &c,
        ));
    }
    if c.invite {
        if c.scheduling && uniq_body.len() > 1 {
            return Some(as_candidates());
        }
        let (d, basis) = pick_planned()?;
        return Some(hit(
            "planned",
            json!(d.to_string()),
            basis,
            "中",
            &sent_s,
            None,
            &c,
        ));
    }
    if c.scheduling && uniq_body.len() > 1 {
        return Some(as_candidates());
    }
    None
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// 1 取引ぶんの読みをまとめる。後の案内が別の日を指したら前の予定は流れた (Python の `resolve_deal`)
pub fn resolve_deal(rows: &[&Value]) -> Value {
    let mut held: Vec<String> = rows
        .iter()
        .filter(|r| s(r, "kind") == "held")
        .map(|r| s(r, "date"))
        .collect();
    held.sort();
    held.dedup();
    let mut plans: Vec<&Value> = rows
        .iter()
        .copied()
        .filter(|r| s(r, "kind") == "planned")
        .collect();
    plans.sort_by_key(|r| s(r, "sent"));
    let mut dropped: Vec<String> = Vec::new();
    let mut keep: Vec<String> = Vec::new();
    for (i, r) in plans.iter().enumerate() {
        let rd = s(r, "date");
        let Ok(d) = NaiveDate::parse_from_str(&rd, "%Y-%m-%d") else {
            keep.push(rd);
            continue;
        };
        let superseded = plans[i + 1..].iter().any(|x| {
            let xs = parse_ts(&s(x, "sent")).map(|t| t.date_naive());
            s(x, "date") != rd && xs.is_some_and(|xs| xs <= d)
        });
        if superseded {
            dropped.push(rd);
        } else {
            keep.push(rd);
        }
    }
    keep.sort();
    keep.dedup();
    dropped.sort();
    dropped.dedup();
    let mut cands: Vec<String> = rows
        .iter()
        .filter(|r| s(r, "kind") == "candidates")
        .flat_map(|r| {
            r.get("candidates")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .collect();
    cands.sort();
    cands.dedup();
    let mut mtg: Vec<String> = held.iter().chain(keep.iter()).cloned().collect();
    mtg.sort();
    mtg.dedup();
    json!({
        "held_dates": held,
        "planned_dates": keep,
        "dropped_planned": dropped,
        "candidate_dates": cands,
        "mtg_dates": mtg,
    })
}

/// 送信日の前日 (`previous` の読み用)
pub fn day_before(d: NaiveDate) -> NaiveDate {
    d - Duration::days(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn year_window() {
        let base = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        assert_eq!(
            nearest_year(1, 5, base),
            NaiveDate::from_ymd_opt(2027, 1, 5)
        );
        assert_eq!(nearest_year(6, 1, base), None);
    }

    #[test]
    fn iso() {
        let d = parse_ts("2026-12-22T01:31:05.123Z").unwrap();
        assert_eq!(py_iso(&d), "2026-12-22T10:31:05.123000+09:00");
        let d = parse_ts("2026-12-22T01:31:05Z").unwrap();
        assert_eq!(py_iso(&d), "2026-12-22T10:31:05+09:00");
    }
}
