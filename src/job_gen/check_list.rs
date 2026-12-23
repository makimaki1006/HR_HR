//! 求人票案の「確かめる一覧」(12-23 4 回目の確認で方針を変更)。
//!
//! 言葉の検査で作り話を止め切ることはできない (書き方を変えると抜ける)。そこで、機械が確かでない所は
//! 必ず人が元の求人と並べて見てから、求人に載せる文をコピーできる形にする。
//!
//! - 求人に載せる文のうち、元の求人と一字一句同じでない事実の文を、元の求人の該当箇所 (上の見出し・
//!   空行をまたいだ前後の行を含む) と並べて一覧にする。
//! - 元の求人に手がかりが 1 つも無い事実の文は本文に残さず、取材で聞くことに回す。
//! - 待遇・福利厚生の欄と本文は、毎回「他社のサービス名が無いか」を 1 件ずつ出す。
//! - 入社時の勤務先が決まっていない求人は、勤務先を入れるまでコピーさせない。
//! - 一覧の判断 (元と合っている／外す／直す) が全部そろうまで、サーバは求人に載せる文を返さない。
//!
//! 機械の検査は、人に見せる順番と件数を決めるために使う。

use serde_json::{json, Value};
use unicode_normalization::UnicodeNormalization;

use super::claim_audit;

/// 一覧がこれを超えたら、同じ元の行に当たる文をまとめる。
pub const GROUP_THRESHOLD: usize = 15;

/// 照合済みの事実の欄の表示名 (画面の FACT_LABELS と同じ)。
pub const FACT_LABELS: &[(&str, &str)] = &[
    ("salary", "給与・賃金"),
    ("working_hours", "勤務時間"),
    ("holidays", "休日"),
    ("work_location", "勤務地"),
    ("employment_type", "雇用形態"),
    ("insurance", "保険"),
    ("allowances", "手当"),
    ("required_qualifications", "必須資格"),
];

fn fact_label(key: &str) -> &str {
    FACT_LABELS
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, l)| *l)
        .unwrap_or(key)
}

/// 求人に載せる文の 1 文と、その場所。
#[derive(Debug, Clone, PartialEq)]
pub struct PublicSentence {
    /// 場所 (「仕事内容」「節「…」」「キャッチ案1」「職種名」「募集要項: 給与・賃金」)
    pub location: String,
    /// 結果の中のどこか (`catch:0` `headline` `job` `section:2` `fact:salary`)。外す・直すときに使う。
    pub field: String,
    /// その場所の中で何番目の文か (募集要項の事実・待遇は何番目の行か)。外す・直すはこの位置で当てる。
    pub index: usize,
    pub text: String,
}

/// 元の求人の 1 行と、その役割 (見出し・前・該当・後)。
#[derive(Debug, Clone, PartialEq)]
pub struct SourceLine {
    pub role: &'static str,
    pub line: String,
}

/// 中身が同じ文 (数字と条件が同じ) をまとめた 1 つ。外す・直すは全部の場所に効く (12-23 5 回目)。
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// 一覧に出す文 (使われている場所のうち一番短いもの)
    pub text: String,
    /// この中身が使われている場所
    pub occurrences: Vec<PublicSentence>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckItem {
    pub id: String,
    /// `fact` (元と並べて確かめる文) / `brand` (他社名) / `workplace` (入社時の勤務先)
    pub kind: &'static str,
    pub location: String,
    /// この件の文 (中身が同じ文は 1 つにまとめる)。`brand` は確かめる行。
    pub entries: Vec<Entry>,
    pub source: Vec<SourceLine>,
    pub note: String,
    /// 条件が違いそうな理由 (前後の行の注記・条件の語、元にあって文に無い数字)。この件を先に出す。
    pub priority: Vec<String>,
    /// 元の行で色を付ける語・数字
    pub flags: Vec<String>,
}

impl CheckItem {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "kind": self.kind,
            "location": self.location,
            "entries": self.entries.iter().map(|e| json!({
                "text": e.text,
                "occurrences": e.occurrences.iter().map(|s| json!({"location": s.location, "field": s.field, "text": s.text})).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "source": self.source.iter().map(|s| json!({"role": s.role, "line": s.line})).collect::<Vec<_>>(),
            "note": self.note,
            "priority": self.priority,
            "flags": self.flags,
        })
    }
}

fn single(s: PublicSentence) -> Entry {
    Entry {
        text: s.text.clone(),
        occurrences: vec![s],
    }
}

/// 文の中身の鍵。言い回し (「給与は」「です」・句読点・空白) だけが違う文は同じ鍵になる。
pub fn content_key(text: &str) -> String {
    const FILLERS: &[&str] = &[
        "となっています",
        "となります",
        "になります",
        "があります",
        "給与は",
        "給料は",
        "です",
        "ます",
    ];
    let mut t: String = text
        .nfkc()
        .filter(|c| !c.is_whitespace() && !"。、．，.,！!・「」『』".contains(*c))
        .collect();
    for f in FILLERS {
        t = t.replace(f, "");
    }
    t
}

/// 条件が違いそうな件を先に出すための語 (前後の行・見出し・該当の行にあれば先に出し、色を付ける)。
pub const PRIORITY_WORDS: &[&str] = &[
    "※",
    "ただし",
    "但し",
    "試用期間",
    "試用",
    "研修期間",
    "上限",
    "業績",
    "のみ",
    "例外",
    "除く",
    "場合",
    "応相談",
    "要相談",
    "別途",
    "規定",
    "査定",
    "見込",
    "固定残業",
    "含む",
    "最大",
    "最低",
    "時間外",
    "一部",
    "限る",
    "限り",
    "繁忙",
    "原則",
    "目安",
    "予定",
    "実績",
    "自己負担",
    "能力",
];

fn digit_runs(text: &str) -> Vec<String> {
    let norm: String = text.nfkc().collect();
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in norm.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() {
            cur.push(c);
        } else if !cur.is_empty() {
            if !out.contains(&cur) {
                out.push(cur.clone());
            }
            cur.clear();
        }
    }
    out
}

/// 単位の付いた数字 (円・時間・日・か月・回・% など) と時刻の数字。郵便番号・手順の番号は数えない。
fn unit_numbers(text: &str) -> Vec<String> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"(\d+)\s*(?:万|千|円|時間|時|分|日|週|か月|ヶ月|カ月|ヵ月|箇月|年|回|名|人|歳|%|％|:|：|〜|~|～)|[:：](\d+)",
        )
        .unwrap()
    });
    let norm: String = text.nfkc().collect();
    let mut out: Vec<String> = Vec::new();
    for c in re.captures_iter(&norm) {
        let start = c.get(0).map(|m| m.start()).unwrap_or(0);
        // 郵便番号・電話番号 (数字-数字) の一部は数えない
        if norm[..start].ends_with('-')
            || norm[start..]
                .trim_start_matches(char::is_numeric)
                .starts_with('-')
        {
            continue;
        }
        if let Some(d) = c.get(1).or_else(|| c.get(2)) {
            let d = d.as_str().to_string();
            if !out.contains(&d) {
                out.push(d);
            }
        }
    }
    out
}

/// 件の元の行から、条件が違いそうな理由と色を付ける語を出す。
fn priority_of(source: &[SourceLine], entries: &[Entry]) -> (Vec<String>, Vec<String>) {
    let mut words: Vec<&str> = PRIORITY_WORDS.to_vec();
    words.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    let all: Vec<String> = source.iter().map(|l| l.line.nfkc().collect()).collect();
    let mut found: Vec<String> = Vec::new();
    for w in words {
        if all.iter().any(|l| l.contains(w)) && !found.iter().any(|f| f.contains(w)) {
            found.push(w.to_string());
        }
    }
    let have: Vec<String> = entries
        .iter()
        .flat_map(|e| e.occurrences.iter().flat_map(|o| digit_runs(&o.text)))
        .collect();
    let mut missing: Vec<String> = Vec::new();
    // 該当の行と、その条件の行 (注記・条件の語のある前後の行) の数字
    let is_condition_line = |l: &SourceLine| {
        let t: String = l.line.nfkc().collect();
        let t = t.trim();
        l.role == "match"
            || (l.role != "heading"
                && (["※", "＊", "*", "(", "ただし", "但し"]
                    .iter()
                    .any(|m| t.starts_with(m))
                    || PRIORITY_WORDS.iter().any(|w| t.contains(w))))
    };
    for l in source.iter().filter(|l| is_condition_line(l)) {
        for d in unit_numbers(&l.line) {
            if !have.contains(&d) && !missing.contains(&d) {
                missing.push(d);
            }
        }
    }
    let mut reasons: Vec<String> = Vec::new();
    if !found.is_empty() {
        reasons.push(format!(
            "元の行の近くに{}",
            found
                .iter()
                .map(|w| format!("「{w}」"))
                .collect::<Vec<_>>()
                .join("")
        ));
    }
    if !missing.is_empty() {
        reasons.push(format!(
            "元の行の数字{}が文に無い",
            missing
                .iter()
                .map(|d| format!("「{d}」"))
                .collect::<Vec<_>>()
                .join("")
        ));
    }
    found.extend(missing);
    (reasons, found)
}

/// 一覧と、本文から外した (元に手がかりの無い) 文。
#[derive(Debug, Clone, Default)]
pub struct CheckList {
    pub items: Vec<CheckItem>,
    pub removed: Vec<PublicSentence>,
    /// 元に手がかりの無い文を本文から外した後の結果。一覧の文の位置はこの結果での位置。
    pub result: Value,
}

impl CheckList {
    pub fn items_json(&self) -> Value {
        Value::Array(self.items.iter().map(CheckItem::to_json).collect())
    }
}

/// 条件・待遇・設備・制度・働き方を言い切る文か。人に見せる文を選ぶためだけに使う (広めに拾う)。
pub fn is_fact_sentence(text: &str) -> bool {
    if claim_audit::is_fixed_condition_claim(text) {
        return true;
    }
    const MARKERS: &[&str] = &[
        "あり",
        "あります",
        "有り",
        "完備",
        "支給",
        "貸与",
        "制度",
        "設備",
        "導入",
        "研修",
        "教育",
        "手当",
        "補助",
        "負担",
        "無料",
        "OK",
        "ＯＫ",
        "可能",
        "できます",
        "不要",
        "不問",
        "なし",
        "ありません",
        "自由",
        "禁止",
        "食堂",
        "駐車",
        "託児",
        "保育",
        "旅行",
        "通勤",
        "服装",
        "髪",
        "ノルマ",
        "離職",
        "定着",
        "取引",
        "大手",
        "安定",
        "実績",
        "教え",
        "サポート",
        "指導",
        "マニュアル",
        "面談",
        "見学",
        "メンター",
        "在籍",
        "活躍",
        "女性",
        "男性",
        "人数",
        "名",
        "従業員",
        "設立",
        "創業",
        "勤務",
        "配属",
        "工場",
        "事業所",
        "拠点",
        "本社",
        "支店",
        "部署",
        "チーム",
        "担当",
        "扱",
        "使用",
        "使い",
        "機械",
        "作業",
        "工程",
        "製造",
        "加工",
        "検査",
        "運転",
        "車",
        "完了",
        "終わ",
        "帰",
        "早",
        "遅",
        "少な",
        "多",
        "広",
        "新し",
        "最新",
        "きれい",
        "清潔",
        "空調",
        "冷暖房",
        "エアコン",
        "休憩",
        "更衣",
        "ロッカー",
        "寮",
        "社宅",
        "住宅",
        "表彰",
        "昇格",
        "昇進",
        "評価",
        "キャリア",
        "資格",
        "免許",
        "経験",
        "未経験",
        "初心者",
        "ブランク",
    ];
    MARKERS.iter().any(|m| text.contains(m))
}

/// 文から、元の求人に手がかりがあるかを見るための語 (漢字・カタカナ・英字の連なり 2 字以上と数字)。
/// どの求人にもある一般の語は除く。
pub fn hint_tokens(text: &str) -> Vec<String> {
    const GENERIC: &[&str] = &[
        "社員",
        "会社",
        "当社",
        "弊社",
        "職場",
        "仕事",
        "業務",
        "環境",
        "安心",
        "一緒",
        "自分",
        "毎日",
        "方々",
        "皆様",
        "皆さん",
        "私達",
        "大切",
        "以上",
        "以下",
        "可能",
        "必要",
        "場合",
        "対応",
        "内容",
        "時間",
        "年間",
        "月間",
        "期間",
        "当日",
        "最初",
        "入社",
        "応募",
        "募集",
        "求人",
        "歓迎",
        "スタッフ",
        "メンバー",
        "チーム",
        "サポート",
        "スタート",
        "ポイント",
        "ペース",
    ];
    let norm: String = text.nfkc().collect();
    let class = |c: char| -> u8 {
        if c.is_ascii_digit() {
            1
        } else if ('\u{4E00}'..='\u{9FFF}').contains(&c) || c == '々' {
            2
        } else if ('\u{30A0}'..='\u{30FF}').contains(&c) {
            3
        } else if c.is_ascii_alphabetic() {
            4
        } else {
            0
        }
    };
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_class = 0u8;
    let flush = |cur: &mut String, cls: u8, out: &mut Vec<String>| {
        let n = cur.chars().count();
        let keep = match cls {
            1 => n >= 1,
            0 => false,
            _ => n >= 2,
        };
        let token = cur.trim_matches(['・', 'ー']).to_string();
        let keep = keep && token.chars().count() >= if cls == 1 { 1 } else { 2 };
        if keep && !GENERIC.contains(&token.as_str()) && !out.contains(&token) {
            out.push(token);
        }
        cur.clear();
    };
    for c in norm.chars() {
        let cls = class(c);
        if cls != cur_class && !cur.is_empty() {
            flush(&mut cur, cur_class, &mut out);
        }
        cur_class = cls;
        if cls != 0 {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        flush(&mut cur, cur_class, &mut out);
    }
    out
}

/// 欄の文章を 1 文ずつに分け、元の文章の中の位置 (バイトの範囲) と、印を外した文を返す。
fn sentence_spans(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut offset = 0;
    for raw_line in text.split_inclusive('\n') {
        let line_start = offset;
        offset += raw_line.len();
        let line = raw_line.trim_end_matches(['\n', '\r']);
        let trimmed =
            line.trim_start_matches(['-', '・', '*', '●', '■', '◆', '#', ' ', '　', '\t']);
        let mut piece_start = line_start + (line.len() - trimmed.len());
        let push = |start: usize, end: usize, out: &mut Vec<(usize, usize, String)>| {
            let raw = &text[start..end];
            let lead = raw.len() - raw.trim_start().len();
            let tail = raw.len() - raw.trim_end().len();
            let cleaned = raw.replace("**", "").trim().to_string();
            if !cleaned.is_empty() {
                out.push((start + lead, end - tail, cleaned));
            }
        };
        let mut pos = piece_start;
        for c in trimmed.chars() {
            pos += c.len_utf8();
            if matches!(c, '。' | '！' | '？' | '!' | '?') {
                push(piece_start, pos, &mut out);
                piece_start = pos;
            }
        }
        push(piece_start, line_start + line.len(), &mut out);
    }
    out
}

fn split_sentences(text: &str) -> Vec<String> {
    sentence_spans(text)
        .into_iter()
        .map(|(_, _, t)| t)
        .collect()
}

/// 求人に載せる文を、場所ごとに 1 文ずつ並べる (募集要項の照合済みの事実は行ごと)。
pub fn public_sentences(
    result: &Value,
    facts: &Value,
    withheld_lines: &[String],
) -> Vec<PublicSentence> {
    let mut out = Vec::new();
    let mut push = |location: String, field: String, text: &str| {
        for (index, s) in split_sentences(text).into_iter().enumerate() {
            out.push(PublicSentence {
                location: location.clone(),
                field: field.clone(),
                index,
                text: s,
            });
        }
    };
    if let Some(catches) = result.get("catch_copy_options").and_then(Value::as_array) {
        // コピーに入るのは案 1 だけ。別案も顧客向けレポートに出るので一覧に入れる (12-23 6 回目)
        for (i, c) in catches.iter().enumerate() {
            if let Some(text) = c.get("text").and_then(Value::as_str) {
                let location = if i == 0 {
                    "キャッチコピー".to_string()
                } else {
                    format!("キャッチの別案{}", i + 1)
                };
                push(location, format!("catch:{i}"), text);
            }
        }
    }
    if let Some(text) = result.get("headline").and_then(Value::as_str) {
        push("職種名".into(), "headline".into(), text);
    }
    if let Some(text) = result
        .get("job_description_markdown")
        .and_then(Value::as_str)
    {
        push("仕事内容".into(), "job".into(), text);
    }
    if let Some(sections) = result.get("sections").and_then(Value::as_array) {
        for (i, s) in sections.iter().enumerate() {
            let heading = s.get("heading").and_then(Value::as_str).unwrap_or("");
            push(
                format!("節「{heading}」の見出し"),
                format!("section_heading:{i}"),
                heading,
            );
            if let Some(body) = s.get("body_markdown").and_then(Value::as_str) {
                push(format!("節「{heading}」"), format!("section:{i}"), body);
            }
        }
    }
    for (key, value) in verified_facts(facts, withheld_lines) {
        for (index, line) in value
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .enumerate()
        {
            out.push(PublicSentence {
                location: format!("募集要項: {}", fact_label(&key)),
                field: format!("fact:{key}"),
                index,
                text: line.to_string(),
            });
        }
    }
    out
}

/// 照合済みの事実 (年齢の行などを外したあと)。画面の postingFacts と同じ。
pub fn verified_facts(facts: &Value, withheld_lines: &[String]) -> Vec<(String, String)> {
    let withheld: Vec<&str> = withheld_lines.iter().map(|l| l.trim()).collect();
    let mut out = Vec::new();
    let Some(map) = facts.as_object() else {
        return out;
    };
    for (key, _) in FACT_LABELS {
        let Some(f) = map.get(*key) else { continue };
        if f.get("status").and_then(Value::as_str) != Some("verified") {
            continue;
        }
        let value = f.get("value").and_then(Value::as_str).unwrap_or("");
        let kept: Vec<&str> = value
            .lines()
            .filter(|l| !withheld.contains(&l.trim()))
            .collect();
        let kept = kept.join("\n");
        if !kept.trim().is_empty() {
            out.push((key.to_string(), kept));
        }
    }
    out
}

/// まとまりの区切りになる見出しか (「■…」「【…】」などの見出し、または空行のあとの短い行)。
fn is_block_heading(lines: &[&str], i: usize) -> bool {
    let line = lines[i];
    if claim_audit::is_heading(line) {
        return true;
    }
    let after_blank = i == 0 || lines[i - 1].trim().is_empty();
    after_blank && looks_like_label_heading(line)
}

/// 元の行が入っているまとまり (直前の見出しから次の見出しの前まで) の行の番号。
fn block_range(lines: &[&str], i: usize) -> std::ops::Range<usize> {
    let start = (0..=i)
        .rev()
        .find(|&k| is_block_heading(lines, k))
        .unwrap_or(0);
    let end = (i + 1..lines.len())
        .find(|&k| is_block_heading(lines, k))
        .unwrap_or(lines.len());
    start..end
}

/// 行が、同じまとまりの文の条件になりうるか。注記の印・条件の語・文に無い数字のどれかがあれば条件とみなす。
fn is_block_condition(line: &str, sentence_digits: &[String]) -> bool {
    let t: String = line.nfkc().collect();
    let t = t.trim();
    if t.is_empty() {
        return false;
    }
    ["※", "＊", "*", "(", "ただし", "但し", "注"]
        .iter()
        .any(|m| t.starts_with(m))
        // 行の途中の括弧書き・記号の無い条件の言い方も条件とみなす (外す側には使わない)
        || t.contains('(')
        || ["による", "により", "応じ", "次第", "登用", "カレンダー"]
            .iter()
            .any(|w| t.contains(w))
        || PRIORITY_WORDS
            .iter()
            .chain(claim_audit::CONDITION_WORDS_FOR_ITEMS.iter())
            .any(|w| t.contains(w))
        || digit_runs(t).iter().any(|d| !sentence_digits.contains(d))
}

/// 一覧に出さないのはこの文だけ: 元の行と完全に同じで、その行のまとまり (見出しから次の見出しまで) に
/// 条件が何も無い (12-23 6 回目)。それ以外の文は全部が一覧か取材に回る。言葉の一覧で「見なくてよい」とは決めない。
pub fn is_exact_unconditioned_line(sentence: &str, lines: &[&str]) -> bool {
    let target = claim_audit::normalized_statement(sentence);
    if target.is_empty() {
        return false;
    }
    let digits = digit_runs(sentence);
    let units = unit_numbers(sentence);
    lines.iter().enumerate().any(|(i, line)| {
        if line.trim().is_empty() || claim_audit::normalized_statement(line) != target {
            return false;
        }
        let block = block_range(lines, i);
        if block
            .clone()
            .filter(|&k| k != i)
            .any(|k| is_block_condition(lines[k], &digits))
        {
            return false;
        }
        // 数字のある文は、隣のまとまり (前と次の見出しの下) に数字の違う行があれば条件とみなす
        // (例: ■経験者 の月給と ■未経験者 の月給)
        if !units.is_empty() {
            let before = if block.start > 0 {
                block_range(lines, block.start - 1)
            } else {
                0..0
            };
            let after = if block.end < lines.len() {
                block_range(lines, block.end)
            } else {
                0..0
            };
            if before
                .chain(after)
                .any(|k| unit_numbers(lines[k]).iter().any(|d| !digits.contains(d)))
            {
                return false;
            }
        }
        true
    })
}

/// 文に一番近い元の求人の行の番号 (手がかりの語が一番多く入っている行)。
fn best_source_line(tokens: &[String], lines: &[&str]) -> Option<usize> {
    let norm: Vec<String> = lines.iter().map(|l| l.nfkc().collect()).collect();
    let mut best: Option<(usize, usize)> = None;
    for (i, line) in norm.iter().enumerate() {
        let score: usize = tokens
            .iter()
            .filter(|t| line.contains(t.as_str()))
            .map(|t| t.chars().count())
            .sum();
        if score > 0 && best.map(|(_, s)| score > s).unwrap_or(true) {
            best = Some((i, score));
        }
    }
    best.map(|(i, _)| i)
}

/// 元の求人の該当行と、上の見出し・空行をまたいだ前後 2 行。
pub fn source_context(lines: &[&str], index: usize) -> Vec<SourceLine> {
    let mut out = Vec::new();
    let heading = lines[..index]
        .iter()
        .rposition(|l| claim_audit::is_heading(l) || looks_like_label_heading(l));
    let before: Vec<usize> = (0..index)
        .rev()
        .filter(|&j| !lines[j].trim().is_empty())
        .take(2)
        .collect();
    if let Some(h) = heading {
        if !before.contains(&h) {
            out.push(SourceLine {
                role: "heading",
                line: lines[h].trim().to_string(),
            });
        }
    }
    for &j in before.iter().rev() {
        out.push(SourceLine {
            role: if Some(j) == heading {
                "heading"
            } else {
                "before"
            },
            line: lines[j].trim().to_string(),
        });
    }
    out.push(SourceLine {
        role: "match",
        line: lines[index].trim().to_string(),
    });
    for j in (index + 1..lines.len())
        .filter(|&j| !lines[j].trim().is_empty())
        .take(2)
    {
        out.push(SourceLine {
            role: "after",
            line: lines[j].trim().to_string(),
        });
    }
    out
}

/// 行ごとの、元の求人のまとまりの番号 (空行・見出しで区切る)。
fn source_blocks(lines: &[&str], split_on_blank: bool) -> Vec<usize> {
    let mut out = Vec::with_capacity(lines.len());
    let mut block = 0;
    for l in lines {
        let t = l.trim();
        if (split_on_blank && t.is_empty())
            || claim_audit::is_heading(t)
            || looks_like_label_heading(t)
        {
            block += 1;
        }
        out.push(block);
    }
    out
}

type Group = (Vec<usize>, Vec<Entry>);

/// 同じまとまりに当たる件を 1 件にまとめる (元の行が分からない件はそのまま)。
fn merge_by_block(groups: Vec<Group>, block: &[usize]) -> Vec<Group> {
    let mut merged: Vec<Group> = Vec::new();
    for (ls, ss) in groups {
        let key = ls.first().map(|&l| block[l]);
        match key.and_then(|k| {
            merged
                .iter_mut()
                .find(|(m, _)| m.first().map(|&l| block[l]) == Some(k))
        }) {
            Some(g) => {
                for l in ls {
                    if !g.0.contains(&l) {
                        g.0.push(l);
                    }
                }
                g.1.extend(ss);
            }
            None => merged.push((ls, ss)),
        }
    }
    merged
}

/// 複数の該当行を含む範囲 (最初の行の上の見出しと前 2 行から、最後の行の後 2 行まで)。
pub fn source_context_range(lines: &[&str], matches: &[usize]) -> Vec<SourceLine> {
    let (Some(&first), Some(&last)) = (matches.iter().min(), matches.iter().max()) else {
        return Vec::new();
    };
    if first == last {
        return source_context(lines, first);
    }
    let mut out: Vec<SourceLine> = source_context(lines, first)
        .into_iter()
        .filter(|s| s.role != "after")
        .collect();
    for (j, line) in lines.iter().enumerate().take(last + 1).skip(first + 1) {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        out.push(SourceLine {
            role: if matches.contains(&j) {
                "match"
            } else {
                "between"
            },
            line: t.to_string(),
        });
    }
    for j in (last + 1..lines.len())
        .filter(|&j| !lines[j].trim().is_empty())
        .take(2)
    {
        out.push(SourceLine {
            role: "after",
            line: lines[j].trim().to_string(),
        });
    }
    out
}

/// 記号の無い見出し (「給与」「待遇・福利厚生」のような短い行で、句読点・数字が無いもの)。
fn looks_like_label_heading(line: &str) -> bool {
    let t = line.trim();
    let n = t.chars().count();
    (2..=12).contains(&n)
        && !t
            .chars()
            .any(|c| c.is_ascii_digit() || "。、：:（）()・".contains(c))
}

/// 待遇・福利厚生の欄の行 (元の求人)。見出しから空行または次の見出しまで、最大 20 行。
fn benefit_section_lines(lines: &[&str]) -> Vec<String> {
    let start = lines.iter().position(|l| {
        let t = l.trim();
        (claim_audit::is_heading(t) || looks_like_label_heading(t))
            && (t.contains("待遇") || t.contains("福利厚生"))
    });
    let Some(start) = start else {
        return Vec::new();
    };
    let mut out = vec![lines[start].trim().to_string()];
    for l in lines[start + 1..].iter() {
        let t = l.trim();
        if t.is_empty() && out.len() > 1 {
            break;
        }
        if t.is_empty() {
            continue;
        }
        if out.len() > 1 && (claim_audit::is_heading(t) || looks_like_label_heading(t)) {
            break;
        }
        out.push(t.to_string());
        if out.len() >= 21 {
            break;
        }
    }
    out
}

/// よくある道具の名前。他社名の候補から外す (止めない)。
const COMMON_TOOLS: &[&str] = &[
    "Excel",
    "Word",
    "PowerPoint",
    "Office",
    "Outlook",
    "Windows",
    "Mac",
    "PC",
    "OA",
    "CAD",
    "AutoCAD",
    "CAM",
    "NC",
    "CNC",
    "QC",
    "ISO",
    "Google",
    "Zoom",
    "Teams",
    "Slack",
    "LINE",
    "IT",
    "OJT",
    "Off-JT",
    "GW",
    "UIターン",
    "Uターン",
    "Iターン",
    "WEB",
    "Web",
];

/// 本文の他社名の候補 (カタカナ 3 字以上・英字 2 字以上の語)。道具の名前と一般の語は外す。
fn brand_candidates(text: &str) -> Vec<String> {
    const COMMON_KATAKANA: &[&str] = &[
        "スタッフ",
        "メンバー",
        "チーム",
        "サポート",
        "スタート",
        "ポイント",
        "ペース",
        "キャリア",
        "スキル",
        "マニュアル",
        "シフト",
        "パート",
        "アルバイト",
        "メーカー",
        "ライン",
        "フォーク",
        "フォークリフト",
        "トラック",
        "ドライバー",
        "オフィス",
        "ロッカー",
        "エアコン",
        "プライベート",
        "ワーク",
        "ライフ",
        "バランス",
        "チャレンジ",
        "ステップ",
        "アップ",
        "リーダー",
        "ベテラン",
        "ブランク",
        "スケジュール",
        "カレンダー",
        "ボーナス",
        "プロ",
        "サービス",
        "メンター",
        "フォロー",
        "コミュニケーション",
        "アットホーム",
        "イメージ",
        "パソコン",
        "データ",
        "チェック",
        "ミス",
    ];
    let mut out = Vec::new();
    for t in hint_tokens(text) {
        let first = t.chars().next().unwrap_or(' ');
        let katakana = ('\u{30A0}'..='\u{30FF}').contains(&first) && t.chars().count() >= 3;
        let latin = first.is_ascii_alphabetic();
        let candidate = (katakana && !COMMON_KATAKANA.contains(&t.as_str()))
            || (latin && !COMMON_TOOLS.iter().any(|w| w.eq_ignore_ascii_case(&t)));
        if candidate && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

/// 確かめる一覧を作る。`workplace_phrase` は入社時の勤務先が決まっていないと読める元の求人の文。
pub fn build(
    result: &Value,
    facts: &Value,
    benefits_value: Option<&str>,
    withheld_lines: &[String],
    source: &str,
    workplace_phrase: Option<&str>,
) -> CheckList {
    let norm_source: String = source.nfkc().collect();
    let lines: Vec<&str> = source.lines().collect();
    let mut list = CheckList::default();
    // 1. 元に手がかりの無い事実の文 (仕事内容・節) は本文から外して取材へ (3-1)
    for s in public_sentences(result, facts, withheld_lines) {
        let removable = s.field == "job" || s.field.starts_with("section:");
        if !removable || !is_fact_sentence(&s.text) || is_exact_unconditioned_line(&s.text, &lines)
        {
            continue;
        }
        let tokens = hint_tokens(&s.text);
        if !tokens.iter().any(|t| norm_source.contains(t.as_str())) {
            list.removed.push(s);
        }
    }
    let mut cleaned = result.clone();
    let removals: Vec<SentenceEdit> = list
        .removed
        .iter()
        .map(|s| SentenceEdit {
            field: s.field.clone(),
            index: s.index,
            with: None,
        })
        .collect();
    apply_sentence_edits(&mut cleaned, &removals);
    list.result = cleaned;
    // 2. 残りの文は、元の行と完全に同じでまとまりに条件の無い文を除いて、全部一覧に出す (12-23 6 回目)。
    //    事実の文かどうかは並び順にだけ使う (事実を含まない文は「条件の見当たらない件」に入る)。
    let mut facts_items: Vec<(Option<usize>, Entry, bool)> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    for s in public_sentences(&list.result, facts, withheld_lines) {
        if is_exact_unconditioned_line(&s.text, &lines) {
            continue;
        }
        let is_fact = is_fact_sentence(&s.text);
        let tokens = hint_tokens(&s.text);
        // 中身が同じ文 (数字と条件が同じ) は 1 つにまとめる。外す・直すは全部の場所に効く (12-23 5 回目)
        let key = content_key(&s.text);
        if key.chars().count() >= 2 {
            if let Some(at) = keys.iter().position(|k| *k == key) {
                let item = &mut facts_items[at];
                if s.text.chars().count() < item.1.text.chars().count() {
                    item.1.text = s.text.clone();
                }
                item.1.occurrences.push(s);
                item.2 |= is_fact;
                continue;
            }
        }
        keys.push(key);
        facts_items.push((best_source_line(&tokens, &lines), single(s), is_fact));
    }
    let fact_flags: Vec<(String, bool)> = facts_items
        .iter()
        .map(|(_, e, f)| (e.text.clone(), *f))
        .collect();
    let facts_items: Vec<(Option<usize>, Entry)> =
        facts_items.into_iter().map(|(l, e, _)| (l, e)).collect();
    // 多すぎるときは、同じ元の行に当たる文をまとめる。それでも多ければ、元の求人の同じまとまり
    // (空行・見出しで区切った範囲) でまとめる (12-23 4 回目。まとまりでまとめるのは案)
    let extra = 2 + usize::from(workplace_phrase.is_some());
    let mut groups: Vec<(Vec<usize>, Vec<Entry>)> = Vec::new();
    for (line, e) in facts_items.iter().cloned() {
        match line {
            Some(l) => {
                if let Some(g) = groups.iter_mut().find(|(ls, _)| ls.contains(&l)) {
                    g.1.push(e);
                } else {
                    groups.push((vec![l], vec![e]));
                }
            }
            None => groups.push((Vec::new(), vec![e])),
        }
    }
    if groups.len() + extra <= GROUP_THRESHOLD {
        // まとめなくても収まる: 1 つの中身を 1 件にする
        groups = facts_items
            .iter()
            .cloned()
            .map(|(l, e)| (l.into_iter().collect(), vec![e]))
            .collect();
    } else {
        groups = merge_by_block(groups, &source_blocks(&lines, true));
        if groups.len() + extra > GROUP_THRESHOLD {
            // それでも多ければ、見出しだけで区切った範囲でまとめる
            groups = merge_by_block(groups, &source_blocks(&lines, false));
        }
    }
    let mut fact_list: Vec<CheckItem> = Vec::new();
    for (matches, entries) in groups {
        let location = {
            let mut locs: Vec<&str> = Vec::new();
            for o in entries.iter().flat_map(|e| e.occurrences.iter()) {
                if !locs.contains(&o.location.as_str()) {
                    locs.push(o.location.as_str());
                }
            }
            locs.join("・")
        };
        let (source_lines, note) = if matches.is_empty() {
            (
                Vec::new(),
                "元の求人に近い行が見つかりませんでした。元の求人の全文で確かめてください。"
                    .to_string(),
            )
        } else {
            (
                source_context_range(&lines, &matches),
                "元の求人と言い方が違います。元の行と、その上の見出し・前後の行（条件・注記）と比べてください。"
                    .to_string(),
            )
        };
        let (mut priority, flags) = priority_of(&source_lines, &entries);
        // 事実を含まない文 (あいさつ・呼びかけ) だけの件は、先に出さない (押す回数を増やさない)
        let any_fact = entries.iter().any(|e| {
            fact_flags
                .iter()
                .any(|(t, f)| *f && (*t == e.text || content_key(t) == content_key(&e.text)))
        });
        if !any_fact {
            priority.clear();
        }
        fact_list.push(CheckItem {
            id: String::new(),
            kind: "fact",
            location,
            entries,
            source: source_lines,
            note,
            priority,
            flags,
        });
    }
    // 条件が違いそうな件を先に出す (元の並びは保つ)
    fact_list.sort_by_key(|i| i.priority.is_empty());
    // それでも多ければ、条件の見当たらない件だけを、元の行を並べたまま続けてまとめる
    // (条件が違いそうな件はまとめない。12-23 5 回目、案)
    let budget = GROUP_THRESHOLD.saturating_sub(extra);
    let flagged = fact_list.iter().filter(|i| !i.priority.is_empty()).count();
    let plain: Vec<CheckItem> = fact_list.split_off(flagged);
    if flagged + plain.len() > budget && !plain.is_empty() {
        let slots = budget.saturating_sub(flagged).max(1);
        let per = plain.len().div_ceil(slots);
        for chunk in plain.chunks(per) {
            let mut merged = chunk[0].clone();
            for other in &chunk[1..] {
                merged.location = format!("{}・{}", merged.location, other.location);
                merged.entries.extend(other.entries.iter().cloned());
                merged.source.push(SourceLine {
                    role: "gap",
                    line: "…".into(),
                });
                merged.source.extend(other.source.iter().cloned());
            }
            if chunk.len() > 1 {
                merged.note = "条件の語・注記が近くに見当たらない文をまとめています。文ごとに、すぐ右の元の行と比べてください。".into();
            }
            fact_list.push(merged);
        }
    } else {
        fact_list.extend(plain);
    }
    list.items.extend(fact_list);
    // 他社名: 待遇・福利厚生の欄は毎回 1 件
    let benefit_source = benefit_section_lines(&lines);
    let benefit_lines = benefits_value
        .unwrap_or("")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .enumerate()
        .map(|(index, l)| {
            single(PublicSentence {
                location: "募集要項: 待遇".into(),
                field: "term:待遇".into(),
                index,
                text: l.to_string(),
            })
        });
    list.items.push(CheckItem {
        id: String::new(),
        kind: "brand",
        location: "募集要項: 待遇・福利厚生と照合済みの事実".into(),
        entries: benefit_lines
            .chain(
                public_sentences(&Value::Null, facts, withheld_lines)
                    .into_iter()
                    .map(single),
            )
            .collect(),
        source: benefit_source
            .iter()
            .enumerate()
            .map(|(i, l)| SourceLine {
                role: if i == 0 { "heading" } else { "match" },
                line: l.clone(),
            })
            .collect(),
        note: "募集要項の待遇・福利厚生と照合済みの事実（手当など）に、他社のサービス名・施設名（福利厚生サービス・保養施設・提携先など）が無いか確かめてください。あれば、その行を外してください。".into(),
        priority: Vec::new(),
        flags: Vec::new(),
    });
    // 他社名: 本文 (候補の語を含む文を並べる)
    let body: Vec<PublicSentence> = public_sentences(&list.result, &Value::Null, &[])
        .into_iter()
        .filter(|s| !brand_candidates(&s.text).is_empty())
        .collect();
    let names: Vec<String> =
        body.iter()
            .flat_map(|s| brand_candidates(&s.text))
            .fold(Vec::new(), |mut acc, n| {
                if !acc.contains(&n) {
                    acc.push(n);
                }
                acc
            });
    list.items.push(CheckItem {
        id: String::new(),
        kind: "brand",
        location: "本文（キャッチ・職種名・仕事内容・節）".into(),
        entries: body.iter().cloned().map(single).collect(),
        source: Vec::new(),
        note: if names.is_empty() {
            "本文に他社のサービス名・施設名が無いか確かめてください（カタカナ・英字の名前は見つかりませんでした）。".into()
        } else {
            format!(
                "本文に他社のサービス名・施設名が無いか確かめてください。カタカナ・英字の名前: {}。他社名の文は外してください。",
                names.join("、")
            )
        },
        priority: Vec::new(),
        flags: Vec::new(),
    });
    if let Some(phrase) = workplace_phrase {
        let source_lines = lines
            .iter()
            .position(|l| {
                let n: String = l.nfkc().collect();
                let n = n.trim();
                !n.is_empty() && (n.contains(phrase) || phrase.contains(n))
            })
            .map(|i| source_context(&lines, i))
            .unwrap_or_default();
        list.items.insert(
            0,
            CheckItem {
                id: String::new(),
                kind: "workplace",
                location: "勤務地".into(),
                entries: Vec::new(),
                source: source_lines,
                note: format!("元の求人に「{phrase}」とあり、入社時の勤務先が決まっていません。入社時の勤務先を 1 つに決められるか顧客に聞き、決まった勤務先（事業所の名前と住所）を入れてください。入れるまでコピーできません。ほかの事業所は「就業場所の変更の範囲」に書きます。"),
                priority: Vec::new(),
                flags: Vec::new(),
            },
        );
    }
    for (i, item) in list.items.iter_mut().enumerate() {
        item.id = format!("c{}", i + 1);
    }
    list
}

/// 本文から外した文を取材の欄と `removed_claims` に回し、結果の本文から消す。
pub fn move_removed_to_interview(result: &mut Value, removed: &[PublicSentence]) {
    // 本文からはすでに外してある (`CheckList::result`)。ここでは取材の欄に回すだけ。
    let Some(obj) = result.as_object_mut() else {
        return;
    };
    let items = obj
        .entry("interview_items")
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(list) = items.as_array_mut() {
        for s in removed {
            let line = format!(
                "元の求人に手がかりが無いため本文から外しました。本当にあるか顧客に聞いてください: 「{}」",
                s.text
            );
            if !list.iter().any(|v| v.as_str() == Some(line.as_str())) {
                list.push(Value::String(line));
            }
        }
    }
    let removed_claims = obj
        .entry("removed_claims")
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(list) = removed_claims.as_array_mut() {
        for s in removed {
            if !list.iter().any(|v| v.as_str() == Some(s.text.as_str())) {
                list.push(Value::String(s.text.clone()));
            }
        }
    }
}

fn field_text_mut<'a>(result: &'a mut Value, field: &str) -> Option<&'a mut Value> {
    if let Some(i) = field.strip_prefix("catch:") {
        let i: usize = i.parse().ok()?;
        return result
            .get_mut("catch_copy_options")?
            .get_mut(i)?
            .get_mut("text");
    }
    if field == "headline" {
        return result.get_mut("headline");
    }
    if field == "job" {
        return result.get_mut("job_description_markdown");
    }
    if let Some(i) = field.strip_prefix("section_heading:") {
        let i: usize = i.parse().ok()?;
        return result.get_mut("sections")?.get_mut(i)?.get_mut("heading");
    }
    if let Some(i) = field.strip_prefix("section:") {
        let i: usize = i.parse().ok()?;
        return result
            .get_mut("sections")?
            .get_mut(i)?
            .get_mut("body_markdown");
    }
    None
}

/// 文の位置で当てる外す・直す (12-23 6 回目 2-4: 同じ字句の別の文に当たらないように)。
#[derive(Debug, Clone, PartialEq)]
pub struct SentenceEdit {
    pub field: String,
    /// その場所の中で何番目の文か
    pub index: usize,
    /// 直した文 (None は外す)
    pub with: Option<String>,
}

/// 文の位置で外す・直すを当てる (行が空になれば行ごと消す)。
pub fn apply_sentence_edits(result: &mut Value, edits: &[SentenceEdit]) {
    let mut fields: Vec<&str> = edits.iter().map(|e| e.field.as_str()).collect();
    fields.dedup();
    fields.sort();
    fields.dedup();
    for field in fields {
        let Some(slot) = field_text_mut(result, field) else {
            continue;
        };
        let Some(text) = slot.as_str().map(str::to_string) else {
            continue;
        };
        let spans = sentence_spans(&text);
        let mut mine: Vec<&SentenceEdit> = edits.iter().filter(|e| e.field == field).collect();
        mine.sort_by_key(|e| std::cmp::Reverse(e.index));
        mine.dedup_by_key(|e| e.index);
        let mut out = text.clone();
        for e in mine {
            let Some((start, end, _)) = spans.get(e.index) else {
                continue;
            };
            out.replace_range(*start..*end, e.with.as_deref().unwrap_or(""));
        }
        let cleaned: Vec<&str> = out
            .lines()
            .filter(|l| {
                let t = l.trim().trim_start_matches(['-', '・', '*', ' ']).trim();
                !(t.is_empty() && !l.trim().is_empty())
            })
            .collect();
        *slot = Value::String(cleaned.join("\n"));
    }
}

/// 1 つの中身への判断 (この件を確かめたうえで、違う文だけ選ぶ)。
#[derive(Debug, Clone, PartialEq)]
pub enum Override {
    /// 外す
    Remove,
    /// 直す (直した文)
    Edit(String),
}

/// 担当者の判断 1 件 (12-23 5 回目: 選ぶのは 1 件ごとに 1 回)。
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// この件を確かめた (元と合っている)。違う文だけ、中身の番号ごとに外す・直す。
    Confirm(Vec<(usize, Override)>),
    /// 勤務先の件: 決まった勤務先
    Workplace(String),
}

/// 画面から届いた判断を読む
/// (`{"c1": {"action": "ok", "entries": {"0": {"action": "remove"}, "2": {"action": "edit", "text": "…"}}}, "c9": {"action": "workplace", "text": "…"}}`)。
/// 読めない判断は「判断が無い」として扱う (文を返さない側に倒す)。
pub fn parse_decisions(value: &Value) -> Vec<(String, Decision)> {
    let Some(map) = value.as_object() else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(id, d)| {
            let action = d.get("action").and_then(Value::as_str)?;
            let text = d
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let decision = match action {
                "ok" => {
                    let mut overrides: Vec<(usize, Override)> = Vec::new();
                    if let Some(entries) = d.get("entries").and_then(Value::as_object) {
                        for (k, e) in entries {
                            let index: usize = k.parse().ok()?;
                            let t = e.get("text").and_then(Value::as_str).unwrap_or("").trim();
                            let o = match e.get("action").and_then(Value::as_str) {
                                Some("remove") => Override::Remove,
                                Some("edit") if !t.is_empty() => Override::Edit(t.to_string()),
                                Some("keep") => continue,
                                _ => return None,
                            };
                            overrides.push((index, o));
                        }
                    }
                    Decision::Confirm(overrides)
                }
                "workplace" if !text.is_empty() => Decision::Workplace(text),
                _ => return None,
            };
            Some((id.clone(), decision))
        })
        .collect()
}

/// 直した文を、その場所の文に当てる。まとめた中身の芯 (一番短い文) が場所の文に入っていれば
/// 芯だけを置き換え、入っていなければ文ごと置き換える。
fn edited_occurrence(entry: &Entry, occurrence: &str, with: &str) -> String {
    let trim = |t: &str| t.trim().trim_end_matches(['。', '．', '.']).to_string();
    let core = trim(&entry.text);
    if !core.is_empty() && occurrence.contains(&core) {
        occurrence.replacen(&core, &trim(with), 1)
    } else {
        with.to_string()
    }
}

/// 判断を当てた求人に載せる文と、判断を当てた結果 (顧客向けレポート・引継ぎに使う)。
#[derive(Debug, Clone)]
pub struct CopyOutput {
    pub text: String,
    pub result: Value,
}

/// 求人に載せる文を組み立てる。判断がそろっていない件があれば、その件の番号を返す (文は返さない)。
pub fn build_copy_text(
    result: &Value,
    facts: &Value,
    terms: &Value,
    withheld_lines: &[String],
    items: &[CheckItem],
    decisions: &[(String, Decision)],
) -> Result<CopyOutput, Vec<String>> {
    let decision_of = |id: &str| decisions.iter().find(|(d, _)| d == id).map(|(_, d)| d);
    let missing: Vec<String> = items
        .iter()
        .filter(|item| match (item.kind, decision_of(&item.id)) {
            ("workplace", Some(Decision::Workplace(_))) => false,
            ("fact" | "brand", Some(Decision::Confirm(overrides))) => {
                overrides.iter().any(|(i, _)| *i >= item.entries.len())
            }
            _ => true,
        })
        .map(|item| item.id.clone())
        .collect();
    if !missing.is_empty() {
        return Err(missing);
    }
    let mut result = result.clone();
    let mut edits: Vec<SentenceEdit> = Vec::new();
    // 事実・待遇の行: (欄, 何番目の行, 直した行)
    let mut line_edits: Vec<(String, usize, Option<String>)> = Vec::new();
    let mut workplace: Option<String> = None;
    for item in items {
        match decision_of(&item.id) {
            Some(Decision::Confirm(overrides)) => {
                for (index, o) in overrides {
                    let entry = &item.entries[*index];
                    for s in &entry.occurrences {
                        let with: Option<String> = match o {
                            Override::Remove => None,
                            Override::Edit(t) => Some(edited_occurrence(entry, &s.text, t)),
                        };
                        if s.field == "term:待遇" || s.field.starts_with("fact:") {
                            line_edits.push((s.field.clone(), s.index, with));
                        } else {
                            edits.push(SentenceEdit {
                                field: s.field.clone(),
                                index: s.index,
                                with,
                            });
                        }
                    }
                }
            }
            Some(Decision::Workplace(text)) => workplace = Some(text.clone()),
            None => {}
        }
    }
    apply_sentence_edits(&mut result, &edits);
    let line_edit = |field: &str, index: usize| {
        line_edits
            .iter()
            .find(|(f, i, _)| f == field && *i == index)
            .map(|(_, _, w)| w.clone())
    };
    // 募集要項: 照合済みの事実 (外す・直すを当てる) と、事実と重ならない必須記載事項
    let mut facts_out: Vec<(String, String)> = Vec::new();
    for (key, value) in verified_facts(facts, withheld_lines) {
        let field = format!("fact:{key}");
        let mut n = 0;
        let lines: Vec<String> = value
            .lines()
            .filter_map(|l| {
                if l.trim().is_empty() {
                    return Some(l.to_string());
                }
                n += 1;
                match line_edit(&field, n - 1) {
                    Some(Some(with)) => Some(with),
                    Some(None) => None,
                    None => Some(l.to_string()),
                }
            })
            .collect();
        let joined = lines.join("\n");
        if !joined.trim().is_empty() {
            facts_out.push((fact_label(&key).to_string(), joined));
        }
    }
    let flat = |v: &str| v.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let mut terms_out: Vec<(String, String)> = Vec::new();
    for t in terms.as_array().into_iter().flatten() {
        let label = t.get("label").and_then(Value::as_str).unwrap_or("");
        let Some(value) = t.get("value").and_then(Value::as_str) else {
            continue;
        };
        if facts_out
            .iter()
            .any(|(_, f)| flat(f).contains(&flat(value)))
        {
            continue;
        }
        let mut n = 0;
        let value: Vec<String> = value
            .lines()
            .filter_map(|l| {
                if label != "待遇" || l.trim().is_empty() {
                    return Some(l.to_string());
                }
                n += 1;
                match line_edit("term:待遇", n - 1) {
                    Some(Some(with)) => Some(with),
                    Some(None) => None,
                    None => Some(l.to_string()),
                }
            })
            .collect();
        let value = value.join("\n");
        if !value.trim().is_empty() {
            terms_out.push((label.to_string(), value));
        }
    }
    let catch = result
        .get("catch_copy_options")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let headline = result.get("headline").and_then(Value::as_str).unwrap_or("");
    let job = result
        .get("job_description_markdown")
        .and_then(Value::as_str)
        .unwrap_or("");
    let sections: Vec<String> = result
        .get("sections")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|s| {
            format!(
                "## {}\n\n{}",
                s.get("heading").and_then(Value::as_str).unwrap_or(""),
                s.get("body_markdown").and_then(Value::as_str).unwrap_or("")
            )
        })
        .collect();
    let mut youkou: Vec<String> = Vec::new();
    if let Some(w) = &workplace {
        youkou.push(format!("- 勤務地（入社時）: {w}"));
    }
    youkou.extend(facts_out.iter().map(|(l, v)| format!("- {l}: {v}")));
    youkou.extend(terms_out.iter().map(|(l, v)| format!("- {l}: {v}")));
    let text = format!(
        "# {catch}\n\n{headline}\n\n## 仕事内容\n\n{job}\n\n{}\n\n## 募集要項\n{}",
        sections.join("\n\n"),
        youkou.join("\n")
    );
    Ok(CopyOutput { text, result })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result_with(job: &str) -> Value {
        json!({"catch_copy_options": [{"text": "未経験から部品の検査へ"}], "headline": "部品の検査スタッフ",
               "job_description_markdown": job, "sections": []})
    }

    fn fact_items(list: &CheckList) -> Vec<&CheckItem> {
        list.items.iter().filter(|i| i.kind == "fact").collect()
    }

    /// 4 回目の確認の 3-4 の組: どれも「確かめる一覧」に必ず出る (止めるのではなく、人の目に入れる)。例は作り物。
    #[test]
    fn fourth_review_condition_pairs_always_reach_the_list() {
        let pairs = [
            ("月給20万円", "試用期間中\n月給20万円"),
            ("月給20万円", "月給20万円\n試用期間中は上記の90%"),
            ("月給20万円", "月給20万円\n\n※試用期間中は18万円"),
            ("残業なし", "残業なし。繁忙期は月20時間程度"),
            (
                "月給25万円〜",
                "■経験者\n月給25万円〜\n■未経験者\n月給20万円〜",
            ),
            ("寮費は無料です", "寮費無料\n入居は入社後3ヶ月まで"),
            ("年間休日120日", "年間休日120日／会社カレンダーによる"),
        ];
        for (draft, source) in pairs {
            let list = build(&result_with(draft), &Value::Null, None, &[], source, None);
            let item = fact_items(&list)
                .into_iter()
                .find(|i| {
                    i.entries
                        .iter()
                        .any(|e| e.occurrences.iter().any(|s| s.text == draft))
                })
                .unwrap_or_else(|| panic!("一覧に出ない: {draft} / {source}"));
            // 元の行の前後 (条件の行) も一緒に見せる
            let shown: Vec<&str> = item.source.iter().map(|s| s.line.as_str()).collect();
            let source_lines: Vec<&str> = source.lines().filter(|l| !l.trim().is_empty()).collect();
            for l in &source_lines {
                if source_lines.len() <= 4 {
                    assert!(shown.contains(l), "{draft}: 「{l}」が並ばない {shown:?}");
                }
            }
        }
    }

    /// 元に手がかりが 1 つも無い事実の文は本文から外して取材へ。手がかりがあれば一覧に出す (3-1)。
    #[test]
    fn sentences_without_any_hint_leave_the_body() {
        let source = "仕事内容\n金属部品の検査\n待遇\n・研修制度あり\n・交通費支給";
        let job = "金属部品の検査をお任せします。社員食堂があります。託児所を完備しています。研修制度で先輩が教えます。";
        let list = build(&result_with(job), &Value::Null, None, &[], source, None);
        let mut result = list.result.clone();
        let removed: Vec<&str> = list.removed.iter().map(|s| s.text.as_str()).collect();
        assert!(removed.contains(&"社員食堂があります。"), "{removed:?}");
        assert!(removed.contains(&"託児所を完備しています。"), "{removed:?}");
        assert!(fact_items(&list)
            .iter()
            .any(|i| i.entries.iter().any(|e| e.text.contains("研修制度"))));
        move_removed_to_interview(&mut result, &list.removed);
        let body = result["job_description_markdown"].as_str().unwrap();
        assert!(!body.contains("社員食堂") && body.contains("研修制度"));
        assert!(result["interview_items"][0]
            .as_str()
            .unwrap()
            .contains("社員食堂"));
    }

    /// 待遇・福利厚生と本文の他社名の確認は毎回出る。よくある道具の名前は候補に出さない (3-2)。
    #[test]
    fn brand_checks_are_always_listed() {
        let source =
            "待遇・福利厚生\n・ベネフィット・ワン加入\n・Excel研修あり\n・ウェルチョイス制度あり\n";
        let result = result_with("Excel研修があります。ウェルチョイス制度も使えます。");
        let list = build(
            &result,
            &Value::Null,
            Some("・ベネフィット・ワン加入\n・Excel研修あり"),
            &[],
            source,
            None,
        );
        let brands: Vec<&CheckItem> = list.items.iter().filter(|i| i.kind == "brand").collect();
        assert_eq!(brands.len(), 2);
        assert!(brands[0]
            .entries
            .iter()
            .any(|e| e.text.contains("ベネフィット")));
        assert!(brands[1].note.contains("ウェルチョイス"));
        assert!(!brands[1].note.contains("Excel"));
        // 確認が無くても毎回出る
        let plain = build(
            &result_with("部品を検査します。"),
            &Value::Null,
            None,
            &[],
            "部品の検査",
            None,
        );
        assert_eq!(plain.items.iter().filter(|i| i.kind == "brand").count(), 2);
    }

    /// 判断がそろうまで文を返さない。外した文はコピーから消え、勤務先は入れるまでコピーできない (3-3)。
    #[test]
    fn copy_needs_every_decision_and_applies_them() {
        let source = "仕事内容\n金属部品の検査\n※勤務工場は入社後決定\n待遇\n・研修制度あり";
        let result = result_with("金属部品の検査をお任せします。研修制度で先輩が教えます。");
        let terms = json!([{"label": "待遇", "value": "・研修制度あり"}]);
        let list = build(
            &result,
            &Value::Null,
            Some("・研修制度あり"),
            &[],
            source,
            Some("勤務工場は入社後決定"),
        );
        assert_eq!(list.items[0].kind, "workplace");
        let all_ok: Vec<(String, Decision)> = list
            .items
            .iter()
            .map(|i| (i.id.clone(), Decision::Confirm(Vec::new())))
            .collect();
        // 勤務先を入れていない
        let err =
            build_copy_text(&result, &Value::Null, &terms, &[], &list.items, &all_ok).unwrap_err();
        assert_eq!(err, vec![list.items[0].id.clone()]);
        // 1 件でも判断が無ければ返さない
        let partial: Vec<(String, Decision)> = all_ok.iter().skip(2).cloned().collect();
        assert!(
            build_copy_text(&result, &Value::Null, &terms, &[], &list.items, &partial).is_err()
        );
        // 外すを選んだ文はコピーに入らない
        let research = list
            .items
            .iter()
            .find(|i| i.kind == "fact" && i.entries.iter().any(|e| e.text.contains("研修制度")))
            .unwrap();
        let research_index = research
            .entries
            .iter()
            .position(|e| e.text.contains("研修制度"))
            .unwrap();
        let decisions: Vec<(String, Decision)> = list
            .items
            .iter()
            .map(|i| {
                let d = if i.kind == "workplace" {
                    Decision::Workplace("北工場（架空市1-1）".into())
                } else if i.id == research.id {
                    Decision::Confirm(vec![(research_index, Override::Remove)])
                } else {
                    Decision::Confirm(Vec::new())
                };
                (i.id.clone(), d)
            })
            .collect();
        let text = build_copy_text(
            &list.result,
            &Value::Null,
            &terms,
            &[],
            &list.items,
            &decisions,
        )
        .unwrap()
        .text;
        assert!(!text.contains("先輩が教えます"), "{text}");
        assert!(text.contains("勤務地（入社時）: 北工場（架空市1-1）"));
        assert!(text.contains("金属部品の検査"));
    }

    /// 元と完全に同じ箇条書きの行は一覧に出さない (人の手間を減らす)。
    #[test]
    fn exact_bullet_lines_are_not_listed() {
        let source = "待遇\n・交通費支給\n・制服貸与\n・社会保険完備";
        let list = build(
            &result_with("交通費支給"),
            &Value::Null,
            None,
            &[],
            source,
            None,
        );
        assert!(!fact_items(&list)
            .iter()
            .any(|i| i.entries.iter().any(|e| e.text == "交通費支給")));
    }

    /// 中身が同じ文は 1 つにまとめ、直すと全部の場所に効く (12-23 5 回目 2)。
    #[test]
    fn same_content_is_listed_once_and_edits_apply_everywhere() {
        let source = "給与\n月給30万円以上\n※試用期間3か月は月給28万円";
        let result = json!({"catch_copy_options": [{"text": "月給30万円以上。"}], "headline": "部品の検査スタッフ",
            "job_description_markdown": "給与は月給30万円以上です。", "sections": []});
        let facts = json!({"salary": {"value": "月給 30万円以上", "status": "verified"}});
        let list = build(&result, &facts, None, &[], source, None);
        let facts_items = fact_items(&list);
        let (item, index) = facts_items
            .iter()
            .find_map(|i| {
                i.entries
                    .iter()
                    .position(|e| e.occurrences.len() == 3)
                    .map(|p| (*i, p))
            })
            .expect("3 か所の文が 1 つにまとまらない");
        // 前後の行の「※」「試用期間」と、文に無い数字 (3・28) で先に出す
        assert!(
            item.flags.contains(&"試用期間".to_string()),
            "{:?}",
            item.flags
        );
        assert!(item.flags.contains(&"28".to_string()), "{:?}", item.flags);
        assert_eq!(list.items[0].id, item.id);
        let decisions: Vec<(String, Decision)> = list
            .items
            .iter()
            .map(|i| {
                let d = if i.id == item.id {
                    Decision::Confirm(vec![(
                        index,
                        Override::Edit("月給30万円以上（試用期間3か月は月給28万円）".into()),
                    )])
                } else {
                    Decision::Confirm(Vec::new())
                };
                (i.id.clone(), d)
            })
            .collect();
        let text = build_copy_text(
            &list.result,
            &facts,
            &json!([]),
            &[],
            &list.items,
            &decisions,
        )
        .unwrap()
        .text;
        assert_eq!(
            text.matches("試用期間3か月は月給28万円").count(),
            3,
            "{text}"
        );
    }

    /// 一覧に出ているか (どの件かの中身の場所に、その場所・その文があるか)。
    fn listed(list: &CheckList, field: &str, text: &str) -> bool {
        list.items.iter().any(|i| {
            i.entries.iter().any(|e| {
                e.occurrences
                    .iter()
                    .any(|o| o.field == field && o.text == text)
            })
        })
    }

    fn job_only(job: &str) -> Value {
        json!({"catch_copy_options": [], "headline": "", "job_description_markdown": job, "sections": []})
    }

    fn confirm_all_but(
        list: &CheckList,
        id: &str,
        overrides: Vec<(usize, Override)>,
    ) -> Vec<(String, Decision)> {
        let mut overrides = Some(overrides);
        list.items
            .iter()
            .map(|i| {
                let d = if i.id == id {
                    Decision::Confirm(overrides.take().unwrap_or_default())
                } else {
                    Decision::Confirm(Vec::new())
                };
                (i.id.clone(), d)
            })
            .collect()
    }

    /// 5 回目の確認 2-1: 短い文も、元の行と同じときだけ外す。含まれるだけでは外さない。
    #[test]
    fn fifth_review_2_1_short_sentences_need_an_exact_line() {
        let pairs = [
            ("賞与あり", "待遇\n・賞与ありません"),
            ("夜勤あり", "勤務\n夜勤ありません"),
            ("正社員", "雇用形態\n契約社員（正社員登用あり）"),
            ("正社員", "雇用形態\n正社員登用制度あり"),
            ("残業なし", "勤務\n残業なしの日もあります"),
            ("土日休み", "休日\n土日休みの週もあり"),
            ("寮完備", "待遇\n単身寮完備は本社勤務の方"),
        ];
        for (draft, source) in pairs {
            let list = build(&job_only(draft), &Value::Null, None, &[], source, None);
            assert!(
                listed(&list, "job", draft),
                "一覧に出ない: {draft} / {source}"
            );
        }
        let facts = json!({"employment_type": {"value": "正社員", "status": "verified"}});
        let list = build(
            &job_only(""),
            &facts,
            None,
            &[],
            "雇用形態\n契約社員（正社員登用あり）",
            None,
        );
        assert!(listed(&list, "fact:employment_type", "正社員"));
    }

    /// 5 回目の確認 2-2: 箇条書きでも、まとまり全体の条件を見る。
    #[test]
    fn fifth_review_2_2_block_conditions_reach_the_list() {
        let pairs = [
            ("月給20万円", "給与\n・月給20万円\n試用期間中は上記の90%"),
            (
                "月給25万円〜",
                "■経験者\n・月給25万円〜\n■未経験者\n・月給20万円〜",
            ),
            ("交通費支給", "待遇\n・交通費支給\n・上限月2万円"),
            ("賞与年2回", "待遇\n・賞与年2回\n業績により支給しない年あり"),
            ("寮費無料", "待遇\n・寮費無料\n・入居は入社後3ヶ月まで"),
            (
                "交通費支給",
                "待遇\n・交通費支給\n・社会保険完備\n（交通費は上限月2万円）",
            ),
            (
                "月給20万円",
                "給与\n月給20万円\n昇給あり\n賞与あり\n※試用期間中は18万円",
            ),
            (
                "月給20万円",
                "■給与\n・月給20万円\n・昇給あり\n・賞与あり\n※いずれも試用期間中を除く",
            ),
        ];
        for (draft, source) in pairs {
            let list = build(&job_only(draft), &Value::Null, None, &[], source, None);
            assert!(
                listed(&list, "job", draft),
                "一覧に出ない: {draft} / {source}"
            );
        }
        let facts = json!({"salary": {"value": "月給20万円", "status": "verified"}});
        let list = build(
            &job_only(""),
            &facts,
            None,
            &[],
            "給与\n・月給20万円\n試用期間中は18万円",
            None,
        );
        assert!(listed(&list, "fact:salary", "月給20万円"));
        // まとまりに条件が何も無ければ、元と同じ行は出さない
        let list = build(
            &job_only("交通費支給"),
            &Value::Null,
            None,
            &[],
            "待遇\n・交通費支給\n・制服貸与",
            None,
        );
        assert!(!listed(&list, "job", "交通費支給"));
    }

    /// 5 回目の確認 2-3: 事実の文かどうかで分けない。事実を含まない文も一覧に出る (先には出さない)。
    #[test]
    fn fifth_review_2_3_every_sentence_is_listed_or_removed() {
        let source = "仕事内容\n金属部品の検査\n待遇\n・社会保険完備";
        for draft in [
            "家賃は会社が全額持ちます。",
            "引っ越し代も会社が出します。",
            "毎月お米を配っています。",
            "土曜は半日だけです。",
            "一緒に働きませんか？",
        ] {
            let list = build(&job_only(draft), &Value::Null, None, &[], source, None);
            let removed = list.removed.iter().any(|s| s.text == draft);
            assert!(
                listed(&list, "job", draft) || removed,
                "一覧にも取材にも回らない: {draft}"
            );
        }
        let list = build(
            &job_only("一緒に働きませんか？"),
            &Value::Null,
            None,
            &[],
            source,
            None,
        );
        let item = list
            .items
            .iter()
            .find(|i| i.entries.iter().any(|e| e.text == "一緒に働きませんか？"))
            .unwrap();
        assert!(item.priority.is_empty());
    }

    /// 5 回目の確認 2-4: 外す・直すは文の位置で当てる。同じ字句を含む別の文に当たらない。
    #[test]
    fn fifth_review_2_4_edits_apply_by_position() {
        let source = "勤務\n残業なし。繁忙期は月20時間程度";
        for (with, expected) in [
            (Override::Remove, "繁忙期以外は残業なし。"),
            (
                Override::Edit("残業は月20時間程度".into()),
                "繁忙期以外は残業なし。\n残業は月20時間程度",
            ),
        ] {
            let list = build(
                &job_only("繁忙期以外は残業なし。\n残業なし"),
                &Value::Null,
                None,
                &[],
                source,
                None,
            );
            let (id, index) = list
                .items
                .iter()
                .find_map(|i| {
                    i.entries
                        .iter()
                        .position(|e| e.text == "残業なし")
                        .map(|p| (i.id.clone(), p))
                })
                .expect("「残業なし」が一覧に出ない");
            let decisions = confirm_all_but(&list, &id, vec![(index, with)]);
            let out = build_copy_text(
                &list.result,
                &Value::Null,
                &json!([]),
                &[],
                &list.items,
                &decisions,
            )
            .unwrap();
            assert_eq!(
                out.result["job_description_markdown"].as_str().unwrap(),
                expected
            );
        }
    }

    /// 5 回目の確認 2-5: 照合済みの事実の行 (手当など) も、他社名の件に並べ、外せる。
    #[test]
    fn fifth_review_2_5_fact_lines_are_in_the_brand_check() {
        let facts = json!({"allowances": {"value": "・架空ベネフィット倶楽部加入\n・通勤手当", "status": "verified"}});
        let terms = json!([{"label": "待遇", "value": "・架空ベネフィット倶楽部加入"}]);
        let source = "待遇\n・架空ベネフィット倶楽部加入\n・通勤手当";
        let list = build(
            &job_only("部品の検査です。"),
            &facts,
            Some("・架空ベネフィット倶楽部加入"),
            &[],
            source,
            None,
        );
        let brand = list.items.iter().find(|i| i.kind == "brand").unwrap();
        let index = brand
            .entries
            .iter()
            .position(|e| {
                e.occurrences[0].field == "fact:allowances" && e.text.contains("ベネフィット")
            })
            .expect("手当の行が他社名の件に無い");
        let term_index = brand
            .entries
            .iter()
            .position(|e| e.occurrences[0].field == "term:待遇")
            .unwrap();
        let decisions = confirm_all_but(
            &list,
            &brand.id,
            vec![(index, Override::Remove), (term_index, Override::Remove)],
        );
        let text = build_copy_text(&list.result, &facts, &terms, &[], &list.items, &decisions)
            .unwrap()
            .text;
        assert!(!text.contains("ベネフィット"), "{text}");
        assert!(text.contains("通勤手当"), "{text}");
    }

    /// キャッチの別案も一覧に出る。
    #[test]
    fn catch_alternatives_are_listed() {
        let result = json!({"catch_copy_options": [{"text": "部品の検査"}, {"text": "月収40万円も可能！"}],
            "headline": "", "job_description_markdown": "", "sections": []});
        let list = build(
            &result,
            &Value::Null,
            None,
            &[],
            "仕事内容\n部品の検査",
            None,
        );
        assert!(listed(&list, "catch:1", "月収40万円も可能！"));
    }

    /// 性質のテスト: 適当に作った求人と下書きの組で、コピーに入った文は必ず
    /// 「元の行と完全に同じでまとまりに条件が無い」か「一覧で確かめた」のどちらかである。
    #[test]
    fn every_copied_sentence_is_exact_or_was_checked() {
        let lines_pool = [
            "給与",
            "■待遇",
            "月給20万円",
            "・月給25万円〜",
            "※試用期間中は18万円",
            "交通費支給",
            "・交通費支給",
            "上限月2万円",
            "賞与年2回",
            "業績により支給しない年あり",
            "正社員",
            "契約社員（正社員登用あり）",
            "残業なし",
            "繁忙期は月20時間程度",
            "寮完備",
            "単身寮は本社勤務の方のみ",
            "土日休み",
            "",
            "週休2日",
            "社会保険完備",
            "ただし入社3か月は対象外",
            "制服貸与",
            "年間休日120日",
            "会社カレンダーによる",
        ];
        let draft_pool = [
            "月給20万円",
            "月給25万円〜",
            "交通費支給",
            "賞与年2回",
            "正社員",
            "残業なし",
            "寮完備",
            "土日休み",
            "週休2日",
            "社会保険完備",
            "制服貸与",
            "年間休日120日",
            "家賃は会社が全額持ちます。",
            "一緒に働きませんか？",
            "賞与あり",
            "残業なし。",
            "給与は月給20万円です。",
        ];
        let mut seed: u64 = 0x5eed_1234;
        let mut next = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n
        };
        for _ in 0..400 {
            let n_lines = 2 + next(10);
            let source: Vec<&str> = (0..n_lines)
                .map(|_| lines_pool[next(lines_pool.len())])
                .collect();
            let source = source.join("\n");
            let lines: Vec<&str> = source.lines().collect();
            let n_sent = 1 + next(6);
            let job: Vec<&str> = (0..n_sent)
                .map(|_| draft_pool[next(draft_pool.len())])
                .collect();
            let job = job.join("\n");
            let result = json!({"catch_copy_options": [{"text": draft_pool[next(draft_pool.len())]}],
                "headline": draft_pool[next(draft_pool.len())], "job_description_markdown": job, "sections": []});
            let facts = json!({"salary": {"value": draft_pool[next(draft_pool.len())], "status": "verified"}});
            let list = build(&result, &facts, None, &[], &source, None);
            let decisions: Vec<(String, Decision)> = list
                .items
                .iter()
                .map(|i| (i.id.clone(), Decision::Confirm(Vec::new())))
                .collect();
            let out = build_copy_text(
                &list.result,
                &facts,
                &json!([]),
                &[],
                &list.items,
                &decisions,
            )
            .unwrap();
            for s in public_sentences(&out.result, &facts, &[]) {
                let checked = listed(&list, &s.field, &s.text);
                // 判定とは別に書いた確かめ: 元と完全に同じ行があり、その見出しのまとまりに条件の行が無い
                let target = claim_audit::normalized_statement(&s.text);
                let exact = lines.iter().enumerate().any(|(i, l)| {
                    !l.trim().is_empty()
                        && claim_audit::normalized_statement(l) == target
                        && block_range(&lines, i).filter(|&k| k != i).all(|k| {
                            let t = lines[k];
                            !(t.contains('※')
                                || t.contains('（')
                                || t.starts_with("ただし")
                                || t.chars().any(|c| c.is_ascii_digit())
                                || [
                                    "上限",
                                    "業績",
                                    "のみ",
                                    "試用",
                                    "繁忙",
                                    "対象",
                                    "カレンダー",
                                    "登用",
                                ]
                                .iter()
                                .any(|w| t.contains(w)))
                        })
                });
                assert!(
                    checked || exact,
                    "確かめていない文がコピーに入る: {:?}\n元:\n{source}",
                    s.text
                );
            }
            // 外した文は、その場所の文の数が外した数だけ減っている
            for r in &list.removed {
                let count = |v: &Value| {
                    public_sentences(v, &Value::Null, &[])
                        .iter()
                        .filter(|s| s.field == r.field && s.text == r.text)
                        .count()
                };
                let n_removed = list
                    .removed
                    .iter()
                    .filter(|x| x.field == r.field && x.text == r.text)
                    .count();
                assert_eq!(
                    count(&result) - n_removed,
                    count(&out.result),
                    "外した文がコピーに残る: {}",
                    r.text
                );
            }
        }
    }
}

/// 保存した作成結果で一覧を作り、件数を出す (手元の確かめ用。`JOBGEN_CHECK_RUNS="run_dir:source.txt,..."`)。
/// 結果はそれぞれの run_dir の `check_list.json` に書く。元の求人はリポジトリに入れない。
#[cfg(test)]
mod saved_runs {
    use super::*;

    #[test]
    #[ignore]
    fn count_saved_runs() {
        let Ok(spec) = std::env::var("JOBGEN_CHECK_RUNS") else {
            return;
        };
        for pair in spec.split(',') {
            let (dir, src) = pair.split_once(':').expect("run_dir:source");
            let posting: Value = serde_json::from_str(
                &std::fs::read_to_string(format!("{dir}/posting.json")).unwrap(),
            )
            .unwrap();
            let diagnose: Value = serde_json::from_str(
                &std::fs::read_to_string(format!("{dir}/diagnose.json")).unwrap(),
            )
            .unwrap();
            let source = std::fs::read_to_string(src).unwrap();
            let withheld: Vec<String> = posting["withheld_lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
            let benefits = posting["required_terms"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|t| t["label"] == "待遇")
                .and_then(|t| t["value"].as_str());
            let phrase = super::super::posting_rules::workplace_undecided_phrase(&source);
            let list = build(
                &posting["result"],
                &diagnose["facts"],
                benefits,
                &withheld,
                &source,
                phrase.as_deref(),
            );
            let entries: usize = list.items.iter().map(|i| i.entries.len()).sum();
            let places: usize = list
                .items
                .iter()
                .flat_map(|i| i.entries.iter())
                .map(|e| e.occurrences.len())
                .sum();
            let first_plain = list
                .items
                .iter()
                .position(|i| i.kind == "fact" && i.priority.is_empty());
            println!(
                "{dir}: 一覧 {} 件 = 押す回数 {} 回 (中身 {} 本・場所 {} か所、条件が違いそうで先に出す件 {} 件 (先頭から {:?} 件目まで)、うち事実 {} 件・他社名 {} 件・勤務先 {} 件)、本文から外した文 {} 本",
                list.items.len(),
                list.items.len(),
                entries,
                places,
                list.items.iter().filter(|i| !i.priority.is_empty()).count(),
                first_plain,
                list.items.iter().filter(|i| i.kind == "fact").count(),
                list.items.iter().filter(|i| i.kind == "brand").count(),
                list.items.iter().filter(|i| i.kind == "workplace").count(),
                list.removed.len()
            );
            let out = json!({
                "check_items": list.items_json(),
                "removed": list.removed.iter().map(|s| json!({"location": s.location, "text": s.text})).collect::<Vec<_>>(),
            });
            std::fs::write(
                format!("{dir}/check_list.json"),
                serde_json::to_string_pretty(&out).unwrap(),
            )
            .unwrap();
        }
    }
}
