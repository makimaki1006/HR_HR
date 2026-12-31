//! 録画を HubSpot の取引に結び付ける。
//!
//! 候補は「案内メールにこの録画の Zoom 会議ID が書かれていた取引」(状態シート mapping)。
//! 個人の部屋の会議ID は何百件もの取引で使い回されるので、候補の中から次の手がかりで 1 件に決める。
//! 強い順に当て、手がかりどうしが食い違うとき・決めきれないときは推測で付けずに保留にする。
//!
//! 1. 社名: 会議の件名・社外の参加者名に、取引名の社名が書かれている
//! 2. 予定: 取引の商談日が録画の日と同じで、予定時刻と録画の開始が 30 分以内
//! 3. 宛名: 案内メールの宛名が、社外の参加者名に入っている (予定・同日と組み合わせて使う)
//!
//! 保留にするとき:
//! - 社名で当たった取引と、予定で当たった取引が別 (次の商談の相手が早く入室した等)
//! - 件名・参加者に「株式会社」などで書かれた社名が、どの候補にも無い
//! - 予定の合う候補が無い、または複数あって宛名でも絞れない
//!
//! 同じ日に同じ取引へ複数の録画が付いたときは [`resolve_same_day`] で、より弱い手がかりの録画を保留にする。

use std::collections::{HashMap, HashSet};

use unicode_normalization::UnicodeNormalization;

/// 会議IDにぶら下がる取引 1 件 (状態シート mapping の 1 行)
#[derive(Debug, Clone, Default)]
pub struct Cand {
    pub deal_id: String,
    pub dealname: String,
    pub meeting_date: String,
    pub pipeline: String,
    pub mail_persons: Vec<String>,
    pub owner_id: String,
    pub dealstage: String,
    pub jikan: String,
}

#[derive(Debug, Clone, Default)]
pub struct LinkResult {
    pub deal_id: String,
    pub dealname: String,
    pub pipeline_id: String,
    pub dealstage: String,
    /// どの手がかりで決めたか (保留ならその理由の短い名前)
    pub zoom_id_check: String,
    /// 高 (結び付けた) / 中 (候補はあるが保留) / 低 (候補が無い)
    pub confidence: String,
    pub reason: String,
    pub candidates: String,
    /// 手がかりの強さ。社名 3 / 予定と宛名 2 / 予定だけ・同日と宛名 1 / 保留 0
    pub strength: u8,
}

impl LinkResult {
    pub fn linked(&self) -> bool {
        self.confidence == "高"
    }
}

/// 結び付けに使う録画の情報
pub struct LinkInput<'a> {
    pub meeting_id: &'a str,
    pub start_jst: &'a str,
    /// Zoom の会議の件名
    pub topic: &'a str,
    /// 社外参加者 (メールが空) の表示名
    pub guest_names: Vec<String>,
}

/// 予定時刻と録画の開始の差がこれ以内なら「予定が合う」
const TIME_THRESHOLD_MIN: i64 = 30;

const LEGAL_FORMS: &[&str] = &[
    "株式会社",
    "有限会社",
    "合同会社",
    "合資会社",
    "一般社団法人",
    "公益社団法人",
    "一般財団法人",
    "公益財団法人",
    "社会福祉法人",
    "医療法人",
    "(株)",
    "(有)",
];

const NOT_PERSON: &[&str] = &["ご担当者", "担当者", "採用ご担当者", "ご担当", "採用担当"];

fn nfkc_lower(s: &str) -> String {
    s.nfkc().collect::<String>().to_lowercase()
}

/// 括弧 `(…)` (round のとき) と `【…】` を中身ごと空白に置き換える
fn drop_brackets(s: &str, round: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for ch in s.chars() {
        let open = ch == '【' || (round && ch == '(');
        let close = ch == '】' || (round && ch == ')');
        if open {
            depth += 1;
            out.push(' ');
        } else if close && depth > 0 {
            depth -= 1;
        } else if depth == 0 {
            out.push(ch);
        }
    }
    out
}

fn drop_legal(s: &str) -> String {
    LEGAL_FORMS
        .iter()
        .fold(s.to_string(), |acc, f| acc.replace(f, " "))
}

fn starts_with_legal(s: &[char]) -> Option<usize> {
    LEGAL_FORMS.iter().find_map(|f| {
        let f: Vec<char> = f.chars().collect();
        s.starts_with(&f).then_some(f.len())
    })
}

/// 取引名の社名の部分 (法人の種類・括弧・「＿支店名」などを除いた先頭の語)
pub fn company_key(dealname: &str) -> String {
    let s = drop_legal(&drop_brackets(&nfkc_lower(dealname), true));
    s.split(|c: char| c == '_' || c.is_whitespace())
        .find(|t| !t.is_empty())
        .unwrap_or("")
        .to_string()
}

/// 件名・参加者名を比べやすい形に (法人の種類・【…】・空白を除く)
fn flat(text: &str) -> String {
    drop_legal(&drop_brackets(&nfkc_lower(text), false))
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_')
        .collect()
}

fn is_delim(c: char) -> bool {
    c.is_whitespace() || matches!(c, '_' | ',' | '、')
}

/// 「株式会社〇〇」「〇〇(株)」のように法人の種類つきで書かれた社名
fn explicit_companies(texts: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for t in texts {
        let s: Vec<char> = drop_brackets(&nfkc_lower(t), false).chars().collect();
        let mut i = 0;
        while i < s.len() {
            let Some(len) = starts_with_legal(&s[i..]) else {
                i += 1;
                continue;
            };
            let end = i + len;
            // 直前に続けて書かれていればそれ (〇〇株式会社)、無ければ直後の語 (株式会社〇〇)
            let mut b = i;
            while b > 0 && !is_delim(s[b - 1]) {
                b -= 1;
            }
            let before: String = s[b..i].iter().collect();
            let name = if before.chars().count() >= 2 {
                before
            } else {
                let mut a = end;
                while a < s.len() && s[a].is_whitespace() {
                    a += 1;
                }
                let mut z = a;
                while z < s.len() && !is_delim(s[z]) && starts_with_legal(&s[z..]).is_none() {
                    z += 1;
                }
                s[a..z].iter().collect()
            };
            if name.chars().count() >= 2 {
                out.push(name);
            }
            i = end;
        }
    }
    out
}

fn name_hit(c: &Cand, texts: &[&str], explicit: &[String]) -> bool {
    let k = company_key(&c.dealname);
    let n = k.chars().count();
    if n < 2 {
        return false;
    }
    if explicit.iter().any(|e| flat(e) == k) {
        return true;
    }
    texts.iter().any(|t| {
        let f = flat(t);
        (n >= 3 && f.contains(&k)) || f == k
    })
}

fn person_names(c: &Cand) -> Vec<String> {
    c.mail_persons
        .iter()
        .flat_map(|p| {
            nfkc_lower(p)
                .split(|ch: char| ch.is_whitespace() || ch == ',' || ch == '、')
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .map(|p| {
            ["様", "さま", "さん", "殿"].iter().fold(p, |acc, s| {
                acc.strip_suffix(s).map(String::from).unwrap_or(acc)
            })
        })
        .filter(|p| p.chars().count() >= 2 && !NOT_PERSON.contains(&p.as_str()))
        .collect()
}

/// 案内メールの宛名が社外の参加者名に入っているか。社名の語 (候補の社名を含む語・法人の種類つきの語) は人名として見ない
fn person_hit(c: &Cand, guests: &[String], company_keys: &[String]) -> bool {
    let names = person_names(c);
    if names.is_empty() {
        return false;
    }
    guests.iter().any(|g| {
        nfkc_lower(g)
            .split(|ch: char| {
                ch.is_whitespace() || matches!(ch, '_' | '・' | ',' | '、' | '(' | ')')
            })
            .filter(|tok| !tok.is_empty())
            .filter(|tok| {
                !company_keys
                    .iter()
                    .any(|k| !k.is_empty() && tok.contains(k.as_str()))
                    && !LEGAL_FORMS.iter().any(|f| tok.contains(f))
            })
            .any(|tok| {
                names.iter().any(|n| {
                    tok == n
                        || (tok.starts_with(n.as_str())
                            && tok.chars().count() - n.chars().count() <= 3)
                        || tok.ends_with(n.as_str())
                })
            })
    })
}

/// "2026/12/11"・"2026-12-11 9:30"・"2026-12-11T09:30" などから日付を "2026-12-11" に
pub fn day_of(s: &str) -> Option<String> {
    let head: String = s
        .trim()
        .chars()
        .take_while(|c| !c.is_whitespace() && *c != 'T')
        .collect();
    let mut it = head.split(['-', '/']);
    let y: i32 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    chrono::NaiveDate::from_ymd_opt(y, m, d).map(|x| x.format("%Y-%m-%d").to_string())
}

/// 自由記述の時刻 (「11：00」「13時」「13時30分」「13時半」「午後1時30分」「11.00」「1630」「900」「16:00~17:00」) を 0 時からの分に。
/// 全角も半角と同じに読む。分を書いてあるのに読めないとき (「13時三十分」「13:3」など) は、00 分とせず None にする。
/// 区切りの無い 3 桁は「900」のような朝の時刻だけを読む (「130」は 1:30 か 13:0 か分からないので捨てる)
pub fn parse_jikan(s: &str) -> Option<i64> {
    let t: String = s
        .nfkc()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            ';' => ':',
            '〜' => '~',
            _ => c.to_ascii_lowercase(),
        })
        .collect();
    let half_day = |t: &str| {
        [("午前", false), ("午後", true), ("am", false), ("pm", true)]
            .into_iter()
            .find(|(w, _)| t.starts_with(w))
    };
    let (mut pm, t) = match half_day(&t) {
        Some((w, p)) => (Some(p), &t[w.len()..]),
        None => (None, t.as_str()),
    };
    let split = |t: &str| t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len());
    let (digits, rest) = t.split_at(split(t));
    let (h, m, tail) = match digits.len() {
        1 | 2 => {
            let (m, tail) = if let Some(r) = rest.strip_prefix(':') {
                let r = r.trim_start_matches(':');
                let (m, tail) = r.split_at(split(r));
                // 「14:000」は 0 の打ち過ぎ
                if m.len() != 2 && m != "000" {
                    return None;
                }
                (m.parse().ok()?, tail)
            } else if let Some(r) = rest.strip_prefix('.') {
                minutes_after_dot(digits, r, pm.is_some())?
            } else if let Some(r) = rest.strip_prefix('時') {
                minutes_after_ji(r)?
            } else if ends_or_range(rest) || half_day(rest).is_some() {
                (0, rest)
            } else {
                return None;
            };
            (digits.parse::<i64>().ok()?, m, tail)
        }
        n @ (3 | 4) if n == 4 || pm.is_some() || digits.starts_with(['6', '7', '8', '9']) => {
            let (h, m) = digits.split_at(n - 2);
            (h.parse().ok()?, m.parse().ok()?, rest)
        }
        _ => return None,
    };
    if pm.is_none() {
        pm = half_day(tail).map(|(_, p)| p);
    }
    let h = match pm {
        // 「午前12時」は 0 時か正午か分からない
        Some(false) if h >= 12 => return None,
        Some(true) if h < 12 => h + 12,
        _ => h,
    };
    (h <= 23 && m <= 59).then_some(h * 60 + m)
}

/// 時刻の後ろが空か、終わりの時刻・補足の始まりか (分を書いていないと言えるもの)
fn ends_or_range(rest: &str) -> bool {
    if let Some(r) = rest.strip_prefix(['-', 'ー', '–', '—', '−']) {
        // 「10-11」は時刻の幅か日付か分からない
        return r.is_empty();
    }
    rest.is_empty()
        || rest.starts_with(['~', '(', '、', ','])
        || ["から", "頃", "ごろ", "開始"]
            .iter()
            .any(|w| rest.starts_with(w))
}

/// 「11.00」の点の後ろから (分, 残り)。「12.25」のように月日とも読めるものは、午前・午後が無ければ None
fn minutes_after_dot<'a>(hour: &str, r: &'a str, half_day: bool) -> Option<(i64, &'a str)> {
    let (m, tail) = r.split_at(r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len()));
    let date = (hour.parse().ok())
        .zip(m.parse().ok())
        // うるう年で見る (2.29 も月日とみなす)
        .and_then(|(h, m)| chrono::NaiveDate::from_ymd_opt(2028, h, m));
    let ok = m.len() == 2 && ends_or_range(tail) && (half_day || date.is_none());
    ok.then(|| Some((m.parse().ok()?, tail)))?
}

/// 「13時」の後ろから (分, 残り)。分を書いていなければ 0、書いてあるのに読めなければ None
fn minutes_after_ji(r: &str) -> Option<(i64, &str)> {
    if let Some(tail) = r.strip_prefix('半') {
        return Some((30, tail));
    }
    let n = r.find(|c: char| !c.is_ascii_digit()).unwrap_or(r.len());
    if n == 0 {
        let dash = r.starts_with(['-', 'ー', '–', '—', '−']);
        return (r == ":" || dash || ends_or_range(r)).then_some((0, r));
    }
    let (m, tail) = r.split_at(n);
    let end = tail.strip_prefix('分');
    // 「分」が無い 1 桁 (「13時3」) と、「13時15か30分」は読めないとみなす
    let ok = n <= 2 && (end.is_some() || (n == 2 && ends_or_range(tail)));
    ok.then(|| Some((m.parse().ok()?, end.unwrap_or(tail))))?
}

/// 予定時刻と録画の開始時刻 ("…THH:MM") の差 (分)
pub fn time_diff_min(jikan: &str, start_jst: &str) -> Option<i64> {
    let a = parse_jikan(jikan)?;
    let pos = start_jst.find(['T', ' '])?;
    let hm = &start_jst[pos + 1..];
    let mut it = hm.splitn(2, ':');
    let h: String = it
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let m: String = it
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .take(2)
        .collect();
    if h.is_empty() || h.len() > 2 || m.len() != 2 {
        return None;
    }
    let b = h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?;
    Some((a - b).abs())
}

fn linked(c: &Cand, check: &str, strength: u8, reason: String) -> LinkResult {
    LinkResult {
        deal_id: c.deal_id.clone(),
        dealname: c.dealname.clone(),
        pipeline_id: c.pipeline.clone(),
        dealstage: c.dealstage.clone(),
        zoom_id_check: check.into(),
        confidence: "高".into(),
        reason,
        candidates: String::new(),
        strength,
    }
}

fn short_list(pool: &[&Cand]) -> String {
    pool.iter()
        .take(5)
        .map(|c| {
            format!(
                "{}:{}",
                c.deal_id,
                c.dealname.chars().take(20).collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join(" / ")
}

fn held(check: &str, reason: String, pool: &[&Cand]) -> LinkResult {
    let first = pool.first();
    LinkResult {
        deal_id: first.map(|c| c.deal_id.clone()).unwrap_or_default(),
        dealname: first.map(|c| c.dealname.clone()).unwrap_or_default(),
        pipeline_id: first.map(|c| c.pipeline.clone()).unwrap_or_default(),
        dealstage: first.map(|c| c.dealstage.clone()).unwrap_or_default(),
        zoom_id_check: check.into(),
        confidence: "中".into(),
        reason,
        candidates: short_list(pool),
        strength: 0,
    }
}

pub fn link_one(input: &LinkInput, zmap: &HashMap<String, Vec<Cand>>) -> LinkResult {
    // 同じ取引が同じ会議IDに二度載っていても 1 件に
    let mut seen = HashSet::new();
    let cands: Vec<&Cand> = zmap
        .get(input.meeting_id)
        .map(|v| {
            v.iter()
                .filter(|c| seen.insert(c.deal_id.as_str()))
                .collect()
        })
        .unwrap_or_default();
    if cands.is_empty() {
        return LinkResult {
            zoom_id_check: "会議IDが表に無い".into(),
            confidence: "低".into(),
            reason: format!(
                "この録画の会議ID({})が案内メールの表に無い",
                if input.meeting_id.is_empty() {
                    "?"
                } else {
                    input.meeting_id
                }
            ),
            ..Default::default()
        };
    }
    let n = cands.len();
    let day = day_of(input.start_jst).unwrap_or_default();
    let mut texts: Vec<&str> = vec![input.topic];
    texts.extend(input.guest_names.iter().map(String::as_str));
    let explicit = explicit_companies(&texts);
    let keys: Vec<String> = cands.iter().map(|c| company_key(&c.dealname)).collect();
    let same_day =
        |c: &Cand| !day.is_empty() && day_of(&c.meeting_date).as_deref() == Some(day.as_str());
    let gap = |c: &Cand| {
        if same_day(c) {
            time_diff_min(&c.jikan, input.start_jst)
        } else {
            None
        }
    };
    let sched: Vec<&Cand> = cands
        .iter()
        .copied()
        .filter(|c| gap(c).is_some_and(|d| d <= TIME_THRESHOLD_MIN))
        .collect();
    let by_name: Vec<&Cand> = cands
        .iter()
        .copied()
        .filter(|c| name_hit(c, &texts, &explicit))
        .collect();

    // 1. 社名
    if !by_name.is_empty() {
        let ids: HashSet<&str> = by_name.iter().map(|c| c.deal_id.as_str()).collect();
        if !sched.is_empty() && !sched.iter().any(|c| ids.contains(c.deal_id.as_str())) {
            let mut pool = by_name.clone();
            pool.extend(sched.iter().copied());
            return held(
                "社名と予定が別の取引",
                format!(
                    "件名・参加者の社名は「{}」、予定時刻が合うのは「{}」で、別の取引を指す",
                    by_name[0].dealname, sched[0].dealname
                ),
                &pool,
            );
        }
        let names: HashSet<String> = by_name.iter().map(|c| company_key(&c.dealname)).collect();
        if names.len() > 1 {
            return held(
                "社名が複数",
                format!("件名・参加者の社名が候補 {}社に当たる", names.len()),
                &by_name,
            );
        }
        if by_name.len() == 1 {
            return linked(
                by_name[0],
                "社名で特定",
                3,
                format!("会議IDの候補 {n}件のうち、件名・参加者に社名が書かれている取引"),
            );
        }
        let both: Vec<&Cand> = by_name
            .iter()
            .copied()
            .filter(|c| sched.iter().any(|s| s.deal_id == c.deal_id))
            .collect();
        if both.len() == 1 {
            return linked(
                both[0],
                "社名と予定で特定",
                3,
                format!(
                    "同じ社名の取引 {}件のうち、予定時刻が合う取引",
                    by_name.len()
                ),
            );
        }
        return held(
            "同じ社名の取引が複数",
            format!(
                "同じ社名の取引が {}件あり、予定時刻でも絞れない",
                by_name.len()
            ),
            &by_name,
        );
    }
    if !explicit.is_empty() {
        return held(
            "社名が候補に無い",
            format!(
                "件名・参加者の社名「{}」が会議IDの候補 {n}件のどれとも合わない",
                explicit[0]
            ),
            &cands,
        );
    }

    // 2. 予定 (と宛名)
    let by_person: HashSet<&str> = cands
        .iter()
        .filter(|c| person_hit(c, &input.guest_names, &keys))
        .map(|c| c.deal_id.as_str())
        .collect();
    if sched.len() == 1 {
        let c = sched[0];
        let d = gap(c).unwrap_or(0);
        if by_person.contains(c.deal_id.as_str()) {
            return linked(
                c,
                "予定と宛名で特定",
                2,
                format!(
                    "商談日が同じで予定時刻({})との差が {d}分、案内メールの宛名も参加者にいる",
                    c.jikan
                ),
            );
        }
        if !by_person.is_empty() {
            let mut pool = vec![c];
            pool.extend(
                cands
                    .iter()
                    .copied()
                    .filter(|x| by_person.contains(x.deal_id.as_str())),
            );
            return held(
                "予定と宛名が別の取引",
                "予定時刻が合う取引と、案内メールの宛名が参加者にいる取引が別".into(),
                &pool,
            );
        }
        return linked(
            c,
            "予定で特定",
            1,
            format!(
                "会議IDの候補 {n}件のうち、商談日が同じで予定時刻({})との差が {d}分の取引",
                c.jikan
            ),
        );
    }
    if sched.len() > 1 {
        let both: Vec<&Cand> = sched
            .iter()
            .copied()
            .filter(|c| by_person.contains(c.deal_id.as_str()))
            .collect();
        if both.len() == 1 {
            return linked(
                both[0],
                "予定と宛名で特定",
                2,
                format!(
                    "予定時刻が合う取引 {}件のうち、案内メールの宛名が参加者にいる取引",
                    sched.len()
                ),
            );
        }
        return held(
            "同じ時刻の候補が複数",
            format!(
                "予定時刻が合う取引が {}件あり、宛名でも絞れない",
                sched.len()
            ),
            &sched,
        );
    }

    // 3. 同じ日 + 宛名 (予定時刻が書かれていない・ずれている)
    let day_person: Vec<&Cand> = cands
        .iter()
        .copied()
        .filter(|c| same_day(c) && by_person.contains(c.deal_id.as_str()))
        .collect();
    if day_person.len() == 1 {
        return linked(
            day_person[0],
            "同日と宛名で特定",
            1,
            "商談日が録画の日と同じで、案内メールの宛名が参加者にいる取引".into(),
        );
    }
    let mut pool: Vec<&Cand> = cands.iter().copied().filter(|c| same_day(c)).collect();
    if pool.is_empty() {
        pool = cands.clone();
    }
    held(
        "決め手が無い",
        format!("会議IDの候補 {n}件に、社名・予定時刻・宛名で決まる取引が無い"),
        &pool,
    )
}

/// 同じ日・同じ取引に付いた録画のうち、より強い手がかりの録画があるものを保留にする。
/// `links` は (録画の日付, 結果)。`existing` は前の周回までに同じ取引へ付いた別の録画の (取引ID, 日付)。
/// 前の周回の録画は強さが分からないので、社名で決めた録画だけはそのまま通し、それ以外は保留にする。
pub fn resolve_same_day(
    links: &mut [(String, &mut LinkResult)],
    existing: &HashSet<(String, String)>,
) {
    let mut best: HashMap<(String, String), u8> = HashMap::new();
    for (day, l) in links.iter() {
        if l.linked() {
            let e = best.entry((l.deal_id.clone(), day.clone())).or_insert(0);
            *e = (*e).max(l.strength);
        }
    }
    for (day, l) in links.iter_mut() {
        if !l.linked() {
            continue;
        }
        let key = (l.deal_id.clone(), day.clone());
        let weaker = best.get(&key).is_some_and(|b| l.strength < *b);
        let earlier = l.strength < 3 && existing.contains(&key);
        if weaker || earlier {
            l.confidence = "中".into();
            l.strength = 0;
            l.reason = if weaker {
                "同じ日に同じ取引へ、より強い手がかりで付いた録画がある".into()
            } else {
                "同じ日に同じ取引へ付いた別の録画がすでにある".into()
            };
            l.zoom_id_check = "同じ取引に別の録画".into();
            l.candidates = format!(
                "{}:{}",
                l.deal_id,
                l.dealname.chars().take(20).collect::<String>()
            );
        }
    }
}
