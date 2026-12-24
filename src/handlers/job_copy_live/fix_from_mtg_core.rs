//! 「MTG から求人の修正案」の中身（通信しない部分）。
//!
//! - 文字起こしの VTT を発言（番号・時刻・話し手・文）に分ける。
//! - AI に渡す前に、応募者の氏名・電話・メールを伏せる。話し手の名前も「話者A」などに置き換える。
//! - AI の答え（1 行 1 件の JSON）を読み、コードで確かめる:
//!   引用が文字起こしに無い・求人に無い項目・求人が取引のものでない → 捨てる。
//!   数字が発言と合わない・いまの文に直す元が無い・お客様の発言が根拠に無い・話し手が分からない・
//!   お客様が断っている・弊社の提案だけ・別の勤務地の話に読める・MTG のあとに求人が変わった・
//!   AI が挙げた引用の一部が原文に無い・使えない表現が入る → 「確かめてください」。検討中は修正案にしない。
use crate::job_gen::ng_words::NgRules;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

/// 同じ話し手の続く発言をまとめるときの 1 発言の上限（文字）。
const MERGE_CHARS: usize = 300;
/// 引用として認める最短（短い引用はどこにでも当たる）。
const MIN_QUOTE_CHARS: usize = 6;
/// 1 つの直しに付ける根拠の上限。
const MAX_QUOTES: usize = 3;
/// AI に見せる 1 項目の上限（文字）。
pub(super) const FIELD_CHARS: usize = 1200;

/// HRハッカーの列のうち、直す対象にしない列（番号・画像・連絡先・公開の設定）。
const HRH_SKIP: [&str; 14] = [
    "求人id",
    "店舗id",
    "職種id",
    "画像1",
    "画像2",
    "画像3",
    "制作メモ",
    "問い合わせ電話番号",
    "連絡先メールアドレス",
    "応募時通知先メールアドレス（カンマ区切りで複数指定可）",
    "フォームの種類",
    "公開開始日時",
    "公開終了日時",
    "公開",
];

pub(super) fn editable_hrh_column(name: &str) -> bool {
    !HRH_SKIP.contains(&name)
}

// ───────── 文字起こし ─────────

/// 発言 1 つ（同じ話し手の続く字幕をまとめたもの）。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Cue {
    pub n: usize,
    /// 録画の始まりからのミリ秒。
    pub start_ms: u64,
    pub speaker: String,
    pub text: String,
}

fn vtt_time(s: &str) -> Option<u64> {
    // 00:01:02.345 または 01:02.345
    let s = s.trim();
    let (main, frac) = s.split_once('.').unwrap_or((s, "0"));
    let parts: Vec<u64> = main
        .split(':')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let secs = match parts.as_slice() {
        [h, m, s] => h * 3600 + m * 60 + s,
        [m, s] => m * 60 + s,
        _ => return None,
    };
    let ms: u64 = format!("{frac:0<3}").get(..3)?.parse().ok()?;
    Some(secs * 1000 + ms)
}

/// 字幕の「名前: 文」を分ける。名前が無ければ空。
fn split_speaker(line: &str) -> (String, String) {
    let head: String = line.chars().take(41).collect();
    if let Some(i) = head.find([':', '：']) {
        let name = head[..i].trim();
        if !name.is_empty() && name.chars().count() <= 40 {
            let rest = line[i..].trim_start_matches([':', '：']).trim();
            return (name.to_string(), rest.to_string());
        }
    }
    (String::new(), line.trim().to_string())
}

/// Zoom の VTT を発言に分ける。同じ話し手の続く字幕は 1 発言にまとめる（上限 [`MERGE_CHARS`]）。
pub(super) fn parse_vtt(vtt: &str) -> Vec<Cue> {
    let mut cues: Vec<Cue> = Vec::new();
    let mut start: Option<u64> = None;
    let mut lines: Vec<String> = Vec::new();
    let flush = |start: &mut Option<u64>, lines: &mut Vec<String>, cues: &mut Vec<Cue>| {
        if let Some(t) = start.take() {
            let joined = lines.join(" ");
            lines.clear();
            let (speaker, text) = split_speaker(&joined);
            if text.is_empty() {
                return;
            }
            if let Some(last) = cues.last_mut() {
                if last.speaker == speaker
                    && last.text.chars().count() + text.chars().count() <= MERGE_CHARS
                {
                    last.text.push(' ');
                    last.text.push_str(&text);
                    return;
                }
            }
            cues.push(Cue {
                n: cues.len() + 1,
                start_ms: t,
                speaker,
                text,
            });
        }
        lines.clear();
    };
    for raw in vtt.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if let Some((a, _)) = line.split_once("-->") {
            flush(&mut start, &mut lines, &mut cues);
            start = vtt_time(a);
            continue;
        }
        if line.is_empty() {
            flush(&mut start, &mut lines, &mut cues);
            continue;
        }
        if start.is_none() {
            // WEBVTT の見出し・字幕の番号・NOTE
            continue;
        }
        lines.push(line.to_string());
    }
    flush(&mut start, &mut lines, &mut cues);
    cues
}

pub(super) fn clock(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

// ───────── 話し手 ─────────

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "FixSide")]
pub enum Side {
    /// 弊社（社内のアドレス・ホスト）
    Ours,
    Customer,
    Unknown,
}

impl Side {
    fn label(self) -> &'static str {
        match self {
            Side::Ours => "弊社",
            Side::Customer => "お客様",
            Side::Unknown => "不明",
        }
    }
}

fn name_key(s: &str) -> String {
    s.nfkc()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase()
}

/// 話し手ごとの弊社・お客様。社内のアドレスの参加者とホストは弊社。弊社が 1 人でも分かれば、残りはお客様。
pub(super) fn sides(
    cues: &[Cue],
    host: &str,
    participants: &[(String, String)],
    internal_domains: &[&str],
) -> BTreeMap<String, Side> {
    let internal: BTreeSet<String> = participants
        .iter()
        .filter(|(_, e)| {
            let e = e.to_lowercase();
            internal_domains
                .iter()
                .any(|d| e.ends_with(&format!("@{d}")))
        })
        .map(|(n, _)| name_key(n))
        .chain((!host.trim().is_empty()).then(|| name_key(host)))
        .collect();
    let speakers: BTreeSet<&str> = cues.iter().map(|c| c.speaker.as_str()).collect();
    let known = speakers
        .iter()
        .any(|s| !s.is_empty() && internal.contains(&name_key(s)));
    speakers
        .into_iter()
        .map(|s| {
            let side = if s.is_empty() {
                Side::Unknown
            } else if internal.contains(&name_key(s)) {
                Side::Ours
            } else if known {
                Side::Customer
            } else {
                Side::Unknown
            };
            (s.to_string(), side)
        })
        .collect()
}

/// 話し手の名前を AI に渡さないための呼び名（話者A, 話者B, …）。出た順。
pub(super) fn aliases(cues: &[Cue]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for c in cues {
        if c.speaker.is_empty() || out.contains_key(&c.speaker) {
            continue;
        }
        let i = out.len();
        let letter = (b'A' + (i % 26) as u8) as char;
        let name = if i < 26 {
            format!("話者{letter}")
        } else {
            format!("話者{letter}{}", i / 26)
        };
        out.insert(c.speaker.clone(), name);
    }
    out
}

// ───────── 伏せる ─────────

static MAIL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}").expect("mail")
});
/// 0 か +81 から始まり、区切り・空白を挟んで 10〜11 桁。前後に数字が続くものは番号でないとみなす。
static PHONE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(?:\+81[\s\-]?|0)\d(?:[\s\-()]?\d){8,9}").expect("phone")
});

/// 電話番号・メールアドレス・応募者の氏名を伏せる（AI に渡す前）。
/// 氏名は、姓名（空白あり・なし）と、2 文字以上の姓に「さん・様・くん」が続く形。
pub(super) fn mask(text: &str, applicant_names: &[String]) -> String {
    let out: String = text.nfkc().collect();
    let out = MAIL.replace_all(&out, "（メール）");
    let mut res = String::with_capacity(out.len());
    let mut last = 0;
    for m in PHONE.find_iter(&out) {
        let before_digit = out[..m.start()]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_digit());
        let after_digit = out[m.end()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit());
        if before_digit || after_digit {
            continue;
        }
        res.push_str(&out[last..m.start()]);
        res.push_str("（電話番号）");
        last = m.end();
    }
    res.push_str(&out[last..]);
    let mut out = res;
    // 応募者の氏名（長い名前から）
    let mut forms: Vec<String> = Vec::new();
    for name in applicant_names {
        let name: String = name.nfkc().collect::<String>().trim().to_string();
        let parts: Vec<&str> = name.split_whitespace().collect();
        let joined: String = parts.concat();
        if joined.chars().count() >= 2 {
            forms.push(joined.clone());
            if parts.len() >= 2 {
                forms.push(parts.join(" "));
                let surname = parts[0];
                if surname.chars().count() >= 2 {
                    for honor in ["さん", "様", "さま", "くん", "ちゃん"] {
                        forms.push(format!("{surname}{honor}"));
                    }
                }
            }
        }
    }
    forms.sort_by_key(|f| std::cmp::Reverse(f.chars().count()));
    forms.dedup();
    for f in forms {
        if out.contains(&f) {
            out = out.replace(&f, "（応募者）");
        }
    }
    out
}

// ───────── 数字 ─────────

fn kanji_digit(c: char) -> Option<u64> {
    "〇一二三四五六七八九"
        .chars()
        .position(|k| k == c)
        .map(|p| p as u64)
}

/// 文の中の数（単位の万・千を掛けたもの）。0 は数えない。漢数字（二十五万 など）も読む。
pub(super) fn numbers(text: &str) -> BTreeSet<u64> {
    // ①②… は箇条書きの印なので数えない（NFKC で 1・2 になるので先に除く）
    let plain: String = text
        .chars()
        .filter(|c| !matches!(*c as u32, 0x2460..=0x2473 | 0x3251..=0x325F | 0x32B1..=0x32BF))
        .collect();
    let t: String = plain.nfkc().collect::<String>().replace([',', '，'], "");
    let chars: Vec<char> = t.chars().collect();
    let mut out = BTreeSet::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let mut j = i;
            let mut s = String::new();
            while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '.') {
                s.push(chars[j]);
                j += 1;
            }
            let v: f64 = s.trim_end_matches('.').parse().unwrap_or(0.0);
            let mul = match chars.get(j) {
                Some('万') => 10_000.0,
                Some('千') => 1_000.0,
                _ => 1.0,
            };
            let n = (v * mul).round() as u64;
            if n > 0 {
                out.insert(n);
            }
            // 小数の 1.5 万などは 15000、小数点のない元の数も別に入れる（「1.5」を書いた to と照らすため）
            if mul == 1.0 && v.fract() != 0.0 {
                out.insert((v * 10.0).round() as u64);
            }
            i = j.max(i + 1);
            continue;
        }
        if kanji_digit(chars[i]).is_some() || (chars[i] == '十' || chars[i] == '百') {
            // 漢数字の並び（〜九千九百九十九万）
            let mut j = i;
            let (mut total, mut section, mut digit) = (0u64, 0u64, 0u64);
            let mut any = false;
            while j < chars.len() {
                let c = chars[j];
                if let Some(d) = kanji_digit(c) {
                    digit = d;
                    any = true;
                } else {
                    let unit = match c {
                        '十' => 10,
                        '百' => 100,
                        '千' => 1000,
                        '万' => 0,
                        _ => break,
                    };
                    any = true;
                    if unit == 0 {
                        total += (section + digit) * 10_000;
                        section = 0;
                        digit = 0;
                    } else {
                        section += digit.max(1) * unit;
                        digit = 0;
                    }
                }
                j += 1;
            }
            let n = total + section + digit;
            // 「一」1 文字だけ（「一緒」「一度」）は数として扱わない
            if any && n > 1 && j > i {
                out.insert(n);
            }
            i = j.max(i + 1);
            continue;
        }
        i += 1;
    }
    out
}

// ───────── 求人 ─────────

/// AI に見せる求人 1 件。
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub(super) struct ListingText {
    /// L1, L2, …
    pub key: String,
    pub id: String,
    /// "hrh" / "airwork"
    pub media: String,
    pub title: String,
    pub publication: String,
    /// (項目名, いまの文)。直してよい項目だけ（空の項目も含む）。
    pub fields: Vec<(String, String)>,
    /// MTG のあとに作られた・本文が変わった求人なら、その説明。
    pub changed_after: Option<String>,
}

impl ListingText {
    fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

pub(super) fn media_label(media: &str) -> &'static str {
    match media {
        "hrh" => "HRハッカー",
        "airwork" => "AirWork",
        _ => "媒体不明",
    }
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}

// ───────── AI への頼み方 ─────────

/// 発言を AI に渡す形にした行（伏せたあと）。
pub(super) fn transcript_lines(
    cues: &[Cue],
    sides: &BTreeMap<String, Side>,
    aliases: &BTreeMap<String, String>,
    applicant_names: &[String],
) -> Vec<String> {
    cues.iter()
        .map(|c| {
            let who = aliases
                .get(&c.speaker)
                .cloned()
                .unwrap_or_else(|| "話者不明".into());
            let side = sides.get(&c.speaker).copied().unwrap_or(Side::Unknown);
            format!(
                "[{}] {} {}（{}）: {}",
                c.n,
                clock(c.start_ms),
                who,
                side.label(),
                mask(&c.text, applicant_names)
            )
        })
        .collect()
}

pub(super) fn build_prompt(
    listings: &[ListingText],
    lines: &[String],
    part: Option<(usize, usize)>,
) -> String {
    let mut s = String::new();
    s.push_str("あなたは求人広告の運用担当です。お客様との打ち合わせ（MTG）の文字起こしを読み、いま出している求人のどこを、どう直すかを洗い出します。\n\n");
    s.push_str("## 求人（L は求人の番号。「項目名: いまの文」。空の項目は（空）。）\n");
    let mut seen: BTreeMap<(String, String), String> = BTreeMap::new();
    for l in listings {
        s.push_str(&format!(
            "\n[{}] {}「{}」（{}）\n",
            l.key,
            media_label(&l.media),
            l.title,
            l.publication
        ));
        for (k, v) in &l.fields {
            let v = v.trim();
            if v.is_empty() {
                s.push_str(&format!("- {k}: （空）\n"));
                continue;
            }
            let key = (k.clone(), v.to_string());
            if let Some(first) = seen.get(&key) {
                s.push_str(&format!("- {k}: （{first} と同じ）\n"));
                continue;
            }
            seen.insert(key, l.key.clone());
            s.push_str(&format!(
                "- {k}: {}\n",
                cut(v, FIELD_CHARS).replace('\n', " / ")
            ));
        }
    }
    s.push_str("\n## 文字起こし（[発言の番号] 時刻 話し手（弊社／お客様／不明）: 発言）\n");
    if let Some((i, n)) = part {
        s.push_str(&format!("（長いので {n} 回に分けた {i} 回目）\n"));
    }
    for line in lines {
        s.push_str(line);
        s.push('\n');
    }
    s.push_str(
        "\n## 決まり\n\
- 求人の中身（仕事内容・給与・手当・勤務時間・休日・勤務地・応募資格・待遇・試用期間・会社の紹介など）を変える話だけを出す。媒体の運用（予算・掲載期間・スカウト・費用・写真の撮影日）や日程の話は出さない。\n\
- status は次の 3 つ。decided: お客様がその内容に決めた・了承した。proposed: 弊社が提案したが、お客様が決めたかは文字起こしから分からない。considering: お客様がまだ検討中・社内で確認する・未定。\n\
- considering のときは from と to を空にする。\n\
- お客様が、いまの求人の誤り（「〜はない」「〜ではない」「〜は違う」）を言ったときは、必ず出す（例: 昇給・賞与・手当の有無）。\n\
- 応募者に見せる選考の進め方（服装・履歴書・見学・面接の場所）で決まったことも出す。\n\
- 弊社とお客様の間の段取り（応募者情報の渡し方・弊社のヒアリング・報告・写真のやり取り・掲載の止め方）は求人の直しではないので出さない。\n\
- 勤務地を変えるときは、勤務地・住所の項目を直す。「就業場所の変更の範囲」は法律で書く欄なので、話に出たときだけ直す。\n\
- キャッチコピー・職種名・タイトルは、打ち合わせでその項目を変える話が出たときだけ直す。ほかの項目の直しを、ついでにキャッチコピーへ足さない。\n\
- 決まった中身がまだ届いていない（あとでメールで送る、資料をもらってから作る）ものは considering にする。中身を作らない。\n\
- listing は L1 のような求人の番号。全部の求人に同じ直しなら \"ALL\"。勤務地ごとに話が違うときは、話に出た勤務地の求人だけにする。\n\
- field は上の求人にある項目名をそのまま写す。無い項目を作らない。\n\
- from は、いまの文からそのまま写した、直す部分（短く。言い換えない）。項目が空、または足すだけなら \"\"。\n\
- 「（L1 と同じ）」と書いた項目を直すときは、from を L1 の同じ項目の文から写す。from に「（L1 と同じ）」と書かない。\n\
- to は from と置き換える新しい文。from 以外の部分は変えない。足すだけのときは、足す文を書く。消すだけのときは to を \"\" にする。\n\
- 数字（給与・時間・休日・手当・人数）は、発言に出てきたものだけを使う。推測で作らない。\n\
- quotes は根拠の発言。n は発言の番号、text はその発言からそのまま写した一節（40 字以内。言い換えない）。1〜3 個。\n\
- decided は、求人のその項目をこう変える（足す・消す・直す）と打ち合わせで話して、お客様が決めた・了承したときだけ。お客様が会社・応募者・仕事について話しただけで、求人に書くとは話していないものは出さない。\n\
- decided の quotes には、お客様が決めた・了承した発言を入れる。弊社の提案にお客様が「はい」「大丈夫です」と短く返しただけのときは、弊社の発言とお客様の返事の両方を入れる。\n\
- why は何をどう変えるかを 1 文で。\n\
- 年齢・性別・国籍などで応募者を限る書き方はしない。\n\
- 多くても 15 件。同じ直しを 2 回書かない。\n\n\
## 出力\n\
1 行に 1 件、次の形の JSON を書く。前後に説明を付けない。直す話が無ければ「なし」とだけ書く。\n\
{\"status\":\"decided\",\"listing\":\"L1\",\"field\":\"給与補足\",\"from\":\"…\",\"to\":\"…\",\"quotes\":[{\"n\":12,\"text\":\"…\"}],\"why\":\"…\"}\n",
    );
    s
}

/// 長い文字起こしを、1 回に渡す長さごとに分ける（発言の切れ目で）。
pub(super) fn split_lines(lines: &[String], max_chars: usize) -> Vec<Vec<String>> {
    let mut parts: Vec<Vec<String>> = vec![vec![]];
    let mut size = 0;
    for l in lines {
        let n = l.chars().count() + 1;
        if size + n > max_chars && !parts.last().is_some_and(Vec::is_empty) {
            parts.push(vec![]);
            size = 0;
        }
        parts.last_mut().expect("part").push(l.clone());
        size += n;
    }
    parts
}

// ───────── AI の答え ─────────

#[derive(Clone, Debug, Default, PartialEq, Serialize, serde::Deserialize)]
pub(super) struct Raw {
    pub status: String,
    pub listing: String,
    pub field: String,
    pub from: String,
    pub to: String,
    pub quotes: Vec<(usize, String)>,
    pub why: String,
}

fn text_of(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// AI の答えを読んだ結果。
#[derive(Debug, Default, PartialEq)]
pub(super) struct Answer {
    pub raws: Vec<Raw>,
    /// JSON に見えたが読めなかった行の数。
    pub broken: usize,
    /// 答えとして読めたか（案が 1 件以上あるか、「なし」とだけ答えたか）。
    /// 空・断りの文・別の形の答えは false（「直す所なし」と区別する）。
    pub understood: bool,
}

/// 1 行 1 件の JSON を読む。読めない行は数えて捨てる。全体が JSON の配列の答えも読む。
pub(super) fn parse_answer(text: &str) -> Answer {
    // ```json などの囲みを外す
    let body: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("```"))
        .collect::<Vec<_>>()
        .join("\n");
    let trimmed = body.trim();
    let mut items: Vec<Value> = Vec::new();
    let mut broken = 0;
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Array(a)) => items = a.into_iter().filter(Value::is_object).collect(),
        Ok(v @ Value::Object(_)) => items.push(v),
        _ => {
            for line in trimmed.lines() {
                let line = line
                    .trim()
                    .trim_start_matches(['-', '*', ' '])
                    .trim_end_matches(',');
                if !line.starts_with('{') {
                    continue;
                }
                match serde_json::from_str::<Value>(line) {
                    Ok(v @ Value::Object(_)) => items.push(v),
                    _ => broken += 1,
                }
            }
        }
    }
    let raws: Vec<Raw> = items.iter().map(raw_of).collect();
    let none: String = trimmed.nfkc().filter(|c| !c.is_whitespace()).collect();
    let says_none = none.starts_with("なし") && !none.contains('{') && none.chars().count() <= 40;
    Answer {
        understood: !raws.is_empty() || (says_none && broken == 0),
        raws,
        broken,
    }
}

fn raw_of(v: &Value) -> Raw {
    {
        let quotes = v
            .get("quotes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|q| {
                let n = q
                    .get("n")
                    .and_then(|n| n.as_u64().or_else(|| n.as_str()?.trim().parse().ok()))?;
                Some((n as usize, text_of(q, "text")))
            })
            .collect();
        Raw {
            status: text_of(v, "status"),
            listing: text_of(v, "listing"),
            field: text_of(v, "field"),
            from: v
                .get("from")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            to: v
                .get("to")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            quotes,
            why: text_of(v, "why"),
        }
    }
}

// ───────── 確かめる ─────────

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct FixQuote {
    /// 発言の番号。
    pub n: u32,
    /// 録画の始まりからの時刻（mm:ss）。
    pub at: String,
    /// 録画の始まりからの秒。
    pub offset_sec: u32,
    pub speaker: String,
    pub side: Side,
    /// 引用（伏せたあとの文）。
    pub text: String,
    /// その発言の全文（伏せたあと）。
    pub utterance: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FixState {
    /// 修正案
    Ready,
    /// 確かめてください
    Check,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "FixDecision")]
pub enum Decision {
    /// お客様が決めた
    Decided,
    /// 弊社の提案（お客様が決めたかは分からない）
    Proposed,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct FixProposal {
    pub state: FixState,
    pub decision: Decision,
    /// 確かめてほしい理由（`Check` のとき）。
    pub reasons: Vec<String>,
    pub listing_id: String,
    pub listing_title: String,
    pub media: String,
    pub field: String,
    /// いまの項目の文。
    pub before: String,
    /// 直したあとの項目の文。直す元が見つからないときは `None`。
    pub after: Option<String>,
    /// AI が書いた、置き換える元と新しい文。
    pub replace_from: String,
    pub replace_to: String,
    pub why: String,
    pub quotes: Vec<FixQuote>,
    /// AI が根拠に挙げたが、文字起こしに無かったので捨てた引用。
    pub dropped_quotes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct FixConsidering {
    pub field: String,
    pub listing_title: String,
    pub why: String,
    pub quotes: Vec<FixQuote>,
}

#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct FixDropped {
    pub reason: String,
    pub field: String,
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, TS)]
pub struct FixChecked {
    pub proposals: Vec<FixProposal>,
    pub considering: Vec<FixConsidering>,
    pub dropped: Vec<FixDropped>,
}

fn norm(s: &str) -> String {
    s.nfkc()
        .filter(|c| !c.is_whitespace() && !"、。，．,.「」『』！？!?・…".contains(*c))
        .collect()
}

/// 引用を確かめる: 指された発言（無ければ全体）にそのまま有るものだけ。
/// 戻り値は (確かめた引用, 文字起こしに無かった引用)。短すぎる引用は数えない。
fn verify_quotes(
    raw: &[(usize, String)],
    cues: &[Cue],
    masked: &[String],
    sides: &BTreeMap<String, Side>,
) -> (Vec<FixQuote>, Vec<String>) {
    let mut out: Vec<FixQuote> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for (n, text) in raw {
        let q = norm(text);
        if q.chars().count() < MIN_QUOTE_CHARS {
            continue;
        }
        let hit = n
            .checked_sub(1)
            .filter(|i| masked.get(*i).is_some_and(|t| norm(t).contains(&q)))
            .or_else(|| masked.iter().position(|t| norm(t).contains(&q)));
        let Some(i) = hit else {
            missing.push(text.trim().to_string());
            continue;
        };
        // 同じ発言からの引用は 1 つだけ
        if out.iter().any(|o| o.n as usize == i + 1) {
            continue;
        }
        let c = &cues[i];
        out.push(FixQuote {
            n: c.n as u32,
            at: clock(c.start_ms),
            offset_sec: (c.start_ms / 1000) as u32,
            speaker: c.speaker.clone(),
            side: sides.get(&c.speaker).copied().unwrap_or(Side::Unknown),
            text: text.trim().to_string(),
            utterance: masked[i].clone(),
        });
        if out.len() >= MAX_QUOTES {
            break;
        }
    }
    out.sort_by_key(|q| q.n);
    (out, missing)
}

/// プロンプトで重複した項目に書く「（L1 と同じ）」を、AI がそのまま写したか。
fn same_as_marker(from: &str) -> bool {
    let t: String = from.nfkc().filter(|c| !c.is_whitespace()).collect();
    t.starts_with("(L") && t.ends_with("と同じ)")
}

/// お客様の短い返事のうち、了承と読める言葉。
const AGREE_WORDS: [&str; 12] = [
    "よろしい",
    "大丈夫",
    "お願いします",
    "お願いいたします",
    "それでいい",
    "それで行",
    "それでいき",
    "いいですよ",
    "いいと思",
    "構いません",
    "問題ない",
    "わかりました",
];
/// 求人を直す話をしていると読める言葉。
const LISTING_WORDS: [&str; 20] = [
    "求人",
    "原稿",
    "記載",
    "書い",
    "書き",
    "書く",
    "書か",
    "載せ",
    "掲載",
    "追記",
    "追加",
    "変え",
    "変更",
    "打ち出",
    "訴求",
    "タイトル",
    "キャッチ",
    "職種名",
    "文言",
    "表記",
];
/// 根拠の発言の前後で、求人を直す話を探す範囲（前・後の発言の数）。
const TOPIC_BEFORE: usize = 5;
const TOPIC_AFTER: usize = 3;

/// 根拠の発言とその前後に、求人を直す話の言葉があるか。
fn talks_about_listing(quotes: &[FixQuote], masked: &[String]) -> bool {
    let (Some(lo), Some(hi)) = (
        quotes.iter().map(|q| q.n as usize).min(),
        quotes.iter().map(|q| q.n as usize).max(),
    ) else {
        return false;
    };
    let from = lo.saturating_sub(TOPIC_BEFORE + 1);
    let to = (hi + TOPIC_AFTER).min(masked.len());
    masked[from..to]
        .iter()
        .any(|t| LISTING_WORDS.iter().any(|w| t.contains(w)))
}

/// 弊社の発言のあと、お客様の返事を何発言先まで見るか。
const AGREE_LOOKAHEAD: usize = 3;

/// お客様が断る・今のままにすると読める言葉（句読点と空白を除いた形で探す）。
const REFUSE_WORDS: [&str; 21] = [
    "変えないで",
    "変えなくて",
    "変更しないで",
    "変更しなくて",
    "今のまま",
    "このままで",
    "現状のまま",
    "いいえ",
    "いえいえ",
    "結構です",
    "やめて",
    "やめましょう",
    "いりません",
    "要りません",
    "なくていい",
    "なくて大丈夫",
    "しなくていい",
    "しなくて大丈夫",
    "書かないで",
    "載せないで",
    "難しいです",
];

/// 発言の中の断りの言葉。引用の少し前（「いえ、」など）も見る。
fn refusal(utterance: &str, quote: &str) -> Option<&'static str> {
    let u: Vec<char> = norm(utterance).chars().collect();
    let q: Vec<char> = norm(quote).chars().collect();
    let window: String = match (0..=u.len().saturating_sub(q.len()))
        .find(|&i| !q.is_empty() && u[i..].starts_with(&q))
    {
        Some(i) => u[i.saturating_sub(15)..(i + q.len() + 5).min(u.len())]
            .iter()
            .collect(),
        None => u.iter().collect(),
    };
    REFUSE_WORDS
        .iter()
        .copied()
        .find(|w| window.contains(w))
        .or_else(|| {
            // 「いえ、」で始まる返事
            (window.starts_with("いえ") || window.contains("いえ今")).then_some("いえ")
        })
}

/// お客様が覚えていない・決まっていないと読める言葉。
const HEDGE_WORDS: [&str; 9] = [
    "忘れ",
    "うろ覚え",
    "たぶん",
    "多分",
    "かもしれ",
    "わからない",
    "分からない",
    "未定",
    "まだ決まって",
];

enum Reply {
    Agree(FixQuote),
    Refuse(FixQuote, &'static str),
    Nothing,
}

/// 弊社の発言だけが根拠のとき、そのすぐあとのお客様の返事を見る。
/// 最初のお客様の返事が断り（「いえ、今のままで大丈夫です」など）なら了承にしない。
fn customer_reply(
    quotes: &[FixQuote],
    cues: &[Cue],
    masked: &[String],
    sides: &BTreeMap<String, Side>,
) -> Reply {
    let Some(last) = quotes.iter().map(|q| q.n as usize).max() else {
        return Reply::Nothing;
    };
    for i in last..(last + AGREE_LOOKAHEAD).min(cues.len()) {
        let c = &cues[i];
        if sides.get(&c.speaker).copied() != Some(Side::Customer) {
            continue;
        }
        let t = &masked[i];
        let q = FixQuote {
            n: c.n as u32,
            at: clock(c.start_ms),
            offset_sec: (c.start_ms / 1000) as u32,
            speaker: c.speaker.clone(),
            side: Side::Customer,
            text: t.trim().to_string(),
            utterance: t.clone(),
        };
        if let Some(w) = refusal(t, t) {
            return Reply::Refuse(q, w);
        }
        if AGREE_WORDS.iter().any(|w| t.contains(w)) {
            return Reply::Agree(q);
        }
    }
    Reply::Nothing
}

// ───────── どの求人の話か ─────────

const PREFS: [&str; 47] = [
    "北海道",
    "青森",
    "岩手",
    "宮城",
    "秋田",
    "山形",
    "福島",
    "茨城",
    "栃木",
    "群馬",
    "埼玉",
    "千葉",
    "東京",
    "神奈川",
    "新潟",
    "富山",
    "石川",
    "福井",
    "山梨",
    "長野",
    "岐阜",
    "静岡",
    "愛知",
    "三重",
    "滋賀",
    "京都",
    "大阪",
    "兵庫",
    "奈良",
    "和歌山",
    "鳥取",
    "島根",
    "岡山",
    "広島",
    "山口",
    "徳島",
    "香川",
    "愛媛",
    "高知",
    "福岡",
    "佐賀",
    "長崎",
    "熊本",
    "大分",
    "宮崎",
    "鹿児島",
    "沖縄",
];
static PLACE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"([\p{Han}--[市区町村郡駅県都府道の]]{2,4}|[\p{Katakana}ー]{2,8})(市|区|町|村|郡|駅|工場|営業所|支店|支社|センター|事業所|倉庫|店)",
    )
    .expect("place")
});
const PLACE_STOP: [&str; 10] = [
    "本社", "当社", "弊社", "各", "全", "近く", "最寄", "同", "自社", "他社",
];
/// 求人の勤務地を表す言葉（都道府県・市区町村・駅・工場など）。求人名・勤務地・アクセス・最寄り駅から。
fn place_words(l: &ListingText) -> BTreeSet<String> {
    let mut text = l.title.clone();
    for (k, v) in &l.fields {
        if ["勤務地", "アクセス", "最寄り駅", "通勤経路", "案件名"].contains(&k.as_str())
        {
            text.push(' ');
            text.push_str(v);
        }
    }
    let text: String = text.nfkc().collect();
    let mut out: BTreeSet<String> = PREFS
        .iter()
        .filter(|p| text.contains(*p))
        .map(|p| p.to_string())
        .collect();
    for c in PLACE.captures_iter(&text) {
        let w = c[1].to_string();
        if !PLACE_STOP.contains(&w.as_str()) {
            out.insert(w);
        }
    }
    out
}

/// 「全部の求人」の話と読める言葉。
const ALL_WORDS: [&str; 11] = [
    "全部",
    "全て",
    "すべて",
    "全求人",
    "どの求人",
    "共通",
    "一律",
    "全拠点",
    "全店",
    "両方",
    "どちらも",
];
/// 勤務地の話をさかのぼって探す発言の数。
const PLACE_LOOKBACK: usize = 40;

/// 根拠の発言（と前後）が、直す求人と別の勤務地の話に読める・どの勤務地か分からないとき、その理由。
/// 勤務地の違う求人が 2 つ以上あるときだけ見る。
fn place_mismatch(
    target: &ListingText,
    listings: &[ListingText],
    quotes: &[FixQuote],
    masked: &[String],
) -> Option<String> {
    let words: Vec<BTreeSet<String>> = listings.iter().map(place_words).collect();
    let distinct: BTreeSet<&BTreeSet<String>> = words.iter().filter(|w| !w.is_empty()).collect();
    if distinct.len() < 2 {
        return None;
    }
    let shared: BTreeSet<String> = words.iter().skip(1).fold(words[0].clone(), |a, b| {
        a.intersection(b).cloned().collect()
    });
    let i = listings.iter().position(|l| l.id == target.id)?;
    let own: BTreeSet<&String> = words[i].difference(&shared).collect();
    let others: BTreeSet<&String> = words
        .iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .flat_map(|(_, w)| w.iter())
        .filter(|w| !words[i].contains(*w))
        .collect();
    let lo = quotes.iter().map(|q| q.n as usize).min()?;
    // 根拠の発言ごとに、その前後だけを見る（離れた発言の間を全部見ると、ほかの勤務地の話も入る）
    let mut at: BTreeSet<usize> = BTreeSet::new();
    for q in quotes {
        let n = q.n as usize;
        at.extend(n.saturating_sub(TOPIC_BEFORE + 1)..(n + TOPIC_AFTER).min(masked.len()));
    }
    let mut context = at
        .iter()
        .map(|&j| masked[j].nfkc().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ");
    let mentions = |ctx: &str| {
        own.iter()
            .chain(others.iter())
            .any(|w| ctx.contains(w.as_str()))
    };
    if !mentions(&context) {
        // さかのぼって、最後に勤務地が出た発言を探す
        let start = lo.saturating_sub(TOPIC_BEFORE + 1);
        if let Some(t) = (start.saturating_sub(PLACE_LOOKBACK)..start)
            .rev()
            .map(|j| masked[j].nfkc().collect::<String>())
            .find(|t| mentions(t))
        {
            context.push(' ');
            context.push_str(&t);
        }
    }
    let own_hit = own.iter().any(|w| context.contains(w.as_str()));
    let other_hit: Vec<&str> = others
        .iter()
        .filter(|w| context.contains(w.as_str()))
        .map(|w| w.as_str())
        .collect();
    if !other_hit.is_empty() && words[i].is_empty() {
        return Some(format!(
            "この求人の文には勤務地が無いので、根拠の発言に出た勤務地（{}）の求人か分かりません。確かめてください",
            other_hit.join("・")
        ));
    }
    if !own_hit && !other_hit.is_empty() {
        return Some(format!(
            "根拠の発言は、別の勤務地（{}）の求人の話に読めます。直す求人が合っているか確かめてください",
            other_hit.join("・")
        ));
    }
    if !own_hit && !own.is_empty() && !ALL_WORDS.iter().any(|w| context.contains(w)) {
        return Some(
            "どの勤務地の求人の話か、根拠の発言からは分かりません（この取引には勤務地の違う求人があります）"
                .into(),
        );
    }
    None
}

/// 直す元を置き換えた文。元が見つからなければ None。元が空なら、空の項目はそのまま、空でなければ後ろに足す。
/// 新しい文が空なら、直す元を消す（行ごと消えたときは、その行の改行も消す）。
/// 画面に見せる文と、下書きに渡すファイルの文は、どちらもこの関数で作る。
pub(super) fn apply(before: &str, from: &str, to: &str) -> Option<String> {
    if from.trim().is_empty() {
        let to = to.trim();
        if to.is_empty() {
            return None;
        }
        return Some(if before.trim().is_empty() {
            to.to_string()
        } else if before.contains(to) {
            before.to_string()
        } else {
            format!("{}\n{to}", before.trim_end())
        });
    }
    // AI には改行を「 / 」にして見せているので、写した元にも「 / 」が入る
    let to_nl = if from.contains(" / ") {
        to.replace(" / ", "\n")
    } else {
        to.to_string()
    };
    let span = before
        .find(from)
        .map(|a| a..a + from.len())
        .or_else(|| {
            let from_nl = from.replace(" / ", "\n");
            before.find(&from_nl).map(|a| a..a + from_nl.len())
        })
        // 空白・改行の違いだけなら、空白を飛ばして探す（ほかの部分の改行は残す）
        .or_else(|| loose_find(before, &from.replace(" / ", " ")))?;
    let mut out = String::with_capacity(before.len() + to_nl.len());
    let (head, tail) = (&before[..span.start], &before[span.end..]);
    if to_nl.trim().is_empty() {
        // 行ごと消えたら、その行の改行も消す
        let line_start = head.is_empty() || head.ends_with('\n');
        let line_end = tail.is_empty() || tail.starts_with('\n');
        if line_start && line_end {
            match tail.strip_prefix('\n') {
                Some(rest) => {
                    out.push_str(head);
                    out.push_str(rest);
                }
                // 最後の行なら、前の改行を消す
                None => {
                    out.push_str(head.strip_suffix('\n').unwrap_or(head));
                    out.push_str(tail);
                }
            }
            return Some(out);
        }
    }
    out.push_str(head);
    out.push_str(&to_nl);
    out.push_str(tail);
    Some(out)
}

/// 空白・改行を飛ばして `from` を探し、元の文の中の範囲を返す。
fn loose_find(before: &str, from: &str) -> Option<std::ops::Range<usize>> {
    let hay: Vec<(usize, char)> = before
        .char_indices()
        .filter(|(_, c)| !c.is_whitespace())
        .collect();
    let needle: Vec<char> = from.chars().filter(|c| !c.is_whitespace()).collect();
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len())
        .find(|&i| {
            hay[i..i + needle.len()]
                .iter()
                .map(|(_, c)| *c)
                .eq(needle.iter().copied())
        })
        .map(|i| {
            let (last_at, last) = hay[i + needle.len() - 1];
            hay[i].0..last_at + last.len_utf8()
        })
}

/// AI の答えを確かめて、修正案・確かめてください・検討中・捨てた案に分ける。
/// `masked` は AI に渡した発言の文（伏せたあと）で、`cues` と同じ順。
pub(super) fn check(
    raws: &[Raw],
    cues: &[Cue],
    masked: &[String],
    sides: &BTreeMap<String, Side>,
    listings: &[ListingText],
    ng: Option<&NgRules>,
) -> FixChecked {
    let mut out = FixChecked::default();
    let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
    for r in raws {
        let (mut quotes, missing) = verify_quotes(&r.quotes, cues, masked, sides);
        // AI の説明の文に日本語以外が混じっていれば出さない（根拠の発言にある英字は許す）
        let heard: String = quotes
            .iter()
            .map(|q| q.utterance.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let why = if crate::crm::talk_review::lang::prose_ok(&r.why, &heard) {
            r.why.clone()
        } else {
            String::new()
        };
        let drop = |reason: &str| FixDropped {
            reason: reason.into(),
            field: r.field.clone(),
            why: why.clone(),
        };
        if quotes.is_empty() {
            out.dropped.push(drop("引用が文字起こしに無い"));
            continue;
        }
        let targets: Vec<&ListingText> = if r.listing.eq_ignore_ascii_case("ALL") {
            listings.iter().collect()
        } else {
            listings.iter().filter(|l| l.key == r.listing).collect()
        };
        if targets.is_empty() {
            out.dropped.push(drop("取引の求人に無い求人への直し"));
            continue;
        }
        if r.status == "considering" {
            out.considering.push(FixConsidering {
                field: r.field.clone(),
                listing_title: if targets.len() == 1 {
                    targets[0].title.clone()
                } else {
                    "すべての求人".into()
                },
                why: why.clone(),
                quotes,
            });
            continue;
        }
        let with_field: Vec<&ListingText> = targets
            .iter()
            .copied()
            .filter(|l| l.field(&r.field).is_some())
            .collect();
        if with_field.is_empty() {
            out.dropped.push(drop("求人に無い項目への直し"));
            continue;
        }
        if r.to.trim().is_empty() && r.from.trim().is_empty() {
            out.dropped.push(drop("直したあとの文が無い"));
            continue;
        }
        if r.to.trim() == r.from.trim() {
            out.dropped.push(drop("直す前と同じ文"));
            continue;
        }
        // 共通の理由
        let mut common: Vec<String> = Vec::new();
        let decision = if r.status == "decided" {
            Decision::Decided
        } else {
            common.push("弊社の提案で、お客様が決めたかは文字起こしから分かりません".into());
            Decision::Proposed
        };
        if decision == Decision::Decided {
            // お客様と分かる発言の中の断り（「それは変えないでください」など）
            for q in quotes.iter().filter(|q| q.side == Side::Customer) {
                if let Some(w) = refusal(&q.utterance, &q.text) {
                    common.push(format!(
                        "根拠にしたお客様の発言に、断る言葉（「{w}」）があります"
                    ));
                    break;
                }
            }
            if !quotes.iter().any(|q| q.side == Side::Customer) {
                match customer_reply(&quotes, cues, masked, sides) {
                    Reply::Agree(q) => quotes.push(q),
                    Reply::Refuse(q, w) => {
                        quotes.push(q);
                        common.push(format!(
                            "弊社の話に、お客様が断る言葉（「{w}」）で返しています"
                        ));
                    }
                    Reply::Nothing if quotes.iter().any(|q| q.side == Side::Unknown) => {
                        common.push("根拠の発言の話し手が、弊社かお客様か分かりません".into())
                    }
                    Reply::Nothing => {
                        common.push("根拠がすべて弊社の発言で、お客様の発言がありません".into())
                    }
                }
            }
        }
        // 直したあとの文に新しく入る数字の根拠が、あいまいな発言（「何回目からか忘れました」など）
        let fresh_nums: BTreeSet<u64> = numbers(&r.to)
            .difference(&numbers(&r.from))
            .copied()
            .collect();
        if let Some((q, w)) = quotes
            .iter()
            .filter(|q| numbers(&q.utterance).iter().any(|n| fresh_nums.contains(n)))
            .find_map(|q| {
                HEDGE_WORDS
                    .iter()
                    .find(|w| q.utterance.contains(*w))
                    .map(|w| (q, *w))
            })
        {
            common.push(format!(
                "数字の根拠の発言（{}）に、はっきりしない言葉（「{w}」）があります",
                q.at
            ));
        }
        if !missing.is_empty() {
            common.push(format!(
                "AI が根拠に挙げた発言のうち {} 個が文字起こしに無く、捨てました",
                missing.len()
            ));
        }
        if same_as_marker(&r.from) {
            common.push(
                "AI が直す元を「（L1 と同じ）」のように書いたので、項目の全文を置き換える案になっています。全文を見比べてください"
                    .into(),
            );
        }
        if !talks_about_listing(&quotes, masked) {
            common.push("求人を直す話か、根拠の発言の前後からは分かりません".into());
        }
        // AI の文に日本語以外が混じっていないか（元の求人と根拠の発言にある英字は許す）
        let source: String = quotes
            .iter()
            .map(|q| q.utterance.as_str())
            .chain(with_field.iter().filter_map(|l| l.field(&r.field)))
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(w) = crate::crm::talk_review::lang::find_foreign(&r.to, &source) {
            common.push(format!(
                "直したあとの文に、日本語でない文字が混じっています（{w}）"
            ));
        }

        let quote_nums: BTreeSet<u64> = quotes.iter().flat_map(|q| numbers(&q.utterance)).collect();
        let new_nums: Vec<u64> = numbers(&r.to)
            .difference(&numbers(&r.from))
            .copied()
            .filter(|n| !quote_nums.contains(n))
            .collect();
        if !new_nums.is_empty() {
            common.push(format!(
                "直したあとの数字（{}）が、根拠の発言にありません",
                new_nums
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join("・")
            ));
        }
        let mut found_any = false;
        let mut pending: Vec<FixProposal> = Vec::new();
        for l in &with_field {
            let before = l.field(&r.field).unwrap_or("").to_string();
            // AI に「（L1 と同じ）」と見せた項目は、項目の全文を直す元にする
            let from = if same_as_marker(&r.from) {
                before.clone()
            } else {
                r.from.clone()
            };
            let after = apply(&before, &from, &r.to);
            if after.is_some() {
                found_any = true;
            }
            let mut reasons = common.clone();
            if let Some(why) = place_mismatch(l, listings, &quotes, masked) {
                reasons.push(why);
            }
            if let Some(c) = &l.changed_after {
                reasons.push(c.clone());
            }
            pending.push(FixProposal {
                state: FixState::Ready,
                decision,
                reasons,
                listing_id: l.id.clone(),
                listing_title: l.title.clone(),
                media: l.media.clone(),
                field: r.field.clone(),
                before,
                after,
                replace_from: from,
                replace_to: r.to.clone(),
                why: why.clone(),
                quotes: quotes.clone(),
                dropped_quotes: missing.clone(),
            });
        }
        // 全部の求人への直しは、直す元が見つかった求人だけ。どれにも無ければ 1 件だけ確かめてもらう
        if found_any {
            pending.retain(|p| p.after.is_some());
        } else {
            pending.truncate(1);
        }
        for mut p in pending {
            if !seen.insert((p.listing_id.clone(), p.field.clone(), p.replace_to.clone())) {
                continue;
            }
            match &p.after {
                None => p
                    .reasons
                    .push("いまの求人の文に、直す元の文が見つかりません".into()),
                Some(after) => {
                    if let Some(rules) = ng {
                        let before_hits: BTreeSet<String> = rules
                            .detect(&p.before)
                            .into_iter()
                            .map(|v| v.matched)
                            .collect();
                        for v in rules.detect(after) {
                            if !before_hits.contains(&v.matched) {
                                p.reasons.push(format!(
                                    "使えない表現の疑い:「{}」（{}）",
                                    v.matched, v.reason
                                ));
                            }
                        }
                    }
                }
            }
            if !p.reasons.is_empty() {
                p.state = FixState::Check;
            }
            out.proposals.push(p);
        }
    }
    // 修正案を先に、同じ中は求人・発言の順
    out.proposals.sort_by(|a, b| {
        (
            a.state == FixState::Check,
            &a.listing_id,
            a.quotes.first().map(|q| q.n),
        )
            .cmp(&(
                b.state == FixState::Check,
                &b.listing_id,
                b.quotes.first().map(|q| q.n),
            ))
    });
    out
}
