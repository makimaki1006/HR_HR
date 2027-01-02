//! 返った申込書を読む (4-1 の純粋な部分)。
//!
//! 書類の文字 (PDF から抜いた文字、または人が貼った文字) から、決まった欄だけを読む。
//! **読めない欄は空のままで、推測で埋めない。** 見出しの文字は [`FormLabels`] (設定) で変えられる。
//!
//! 読む欄:
//! - 宛名・法人名
//! - 明細 1 行ごとの プラン・単価・月数・開始日・利用期間
//! - 小計 (税別)・税額・総計 (税込)
//!
//! 書類の形は 2 通り:
//! - 「見出し: 値」が 1 行に並ぶ形 (同じ行、または見出しの次の行)
//! - 明細の表 (見出しの行の次に、値だけが行ごとに並ぶ)
//!
//! 🔴 実物の申込書 (GAS がシートから作る PDF) の文字の並びは確かめていない (2026-12-30)。
//! 見出しの既定はシートの項目名から決めた仮の値で、実物 10 件を見せてから直す。
//! PDF の文字を抜く所 ([`read_form_pdf`]) は同じ関数を呼ぶだけなので、CloudSign から読んだ場合も
//! 業務管理部が PDF を置いた場合も、読む部分は同じ。

use std::collections::BTreeMap;
use std::sync::OnceLock;

use chrono::NaiveDate;
use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

// ---------------------------------------------------------------------------
// 設定 (見出し)
// ---------------------------------------------------------------------------

/// 書類の見出し。実物の申込書を見て直せるように、全部設定で変えられる。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormLabels {
    /// 宛名
    #[serde(default = "d_addressee")]
    pub addressee: Vec<String>,
    /// 宛名の見出しが無いとき、行の終わりがこれなら宛名と読む
    #[serde(default = "d_addressee_suffix")]
    pub addressee_suffix: Vec<String>,
    /// 法人名
    #[serde(default = "d_corporate_name")]
    pub corporate_name: Vec<String>,
    /// 小計 (税別)
    #[serde(default = "d_subtotal")]
    pub subtotal: Vec<String>,
    /// 税額
    #[serde(default = "d_tax")]
    pub tax: Vec<String>,
    /// 総計 (税込)
    #[serde(default = "d_total")]
    pub total: Vec<String>,
    /// 総計のうち、税込か税抜か分からない見出し (読まない。理由だけ残す)
    #[serde(default = "d_total_unknown")]
    pub total_unknown: Vec<String>,
    /// 明細の列: プラン (品目)
    #[serde(default = "d_line_plan")]
    pub line_plan: Vec<String>,
    /// 明細の列: 利用期間
    #[serde(default = "d_line_period")]
    pub line_period: Vec<String>,
    /// 明細の列: 単価
    #[serde(default = "d_line_unit_price")]
    pub line_unit_price: Vec<String>,
    /// 明細の列: 月数 (数量)
    #[serde(default = "d_line_months")]
    pub line_months: Vec<String>,
    /// 明細の列: 開始日
    #[serde(default = "d_line_start")]
    pub line_start: Vec<String>,
    /// 明細の終わりを示す見出し (小計・備考など)。これが出た行で表の読み取りを止める
    #[serde(default = "d_line_stop")]
    pub line_stop: Vec<String>,
    /// ほかの見出し (住所・担当など)。値の途中で切って、続きを値に混ざらせない
    #[serde(default = "d_extra")]
    pub extra: Vec<String>,
    /// 明細の列のうち、値を読まない見出し (合計など)
    #[serde(default = "d_line_other")]
    pub line_other: Vec<String>,
    /// 決まった文 (書類の題など)。行の全体がこれと同じなら、読み残しに数えない
    #[serde(default = "d_known_lines")]
    pub known_lines: Vec<String>,
    /// 行ごと読み飛ばしてよい見出し (住所など)。実物を見て決めるまで空 (= 全部を読み残しとして出す)
    #[serde(default)]
    pub ignored_labels: Vec<String>,
    /// 読む明細の行数の上限 (シートの明細は 5 行)
    #[serde(default = "d_max_lines")]
    pub max_lines: usize,
    /// 見出しだけの行のとき、値を次の何行まで探すか
    #[serde(default = "d_lookahead")]
    pub lookahead: usize,
}

fn d_addressee() -> Vec<String> {
    vec!["宛名".into()]
}
fn d_addressee_suffix() -> Vec<String> {
    vec!["御中".into()]
}
fn d_corporate_name() -> Vec<String> {
    vec!["法人名".into(), "会社名".into()]
}
fn d_subtotal() -> Vec<String> {
    vec![
        "小計(税別)".into(),
        "小計(税抜)".into(),
        "税別小計".into(),
        "小計".into(),
    ]
}
fn d_tax() -> Vec<String> {
    // 実物は「税額（10%）」。括弧までを見出しとして読む (率の数字を金額と読み違えない)
    vec![
        "消費税額(10%)".into(),
        "消費税(10%)".into(),
        "税額(10%)".into(),
        "消費税額".into(),
        "消費税".into(),
        "税額".into(),
    ]
}
fn d_total() -> Vec<String> {
    // 税込と分かる見出しだけ。「総計(税抜)」や「総計」だけの手がかりは、税込か税抜か分からないので読まない
    vec![
        "総計(税込)".into(),
        "合計(税込)".into(),
        "税込合計".into(),
        "税込総計".into(),
    ]
}
fn d_total_unknown() -> Vec<String> {
    vec![
        "総計(税抜)".into(),
        "総計(税別)".into(),
        "税抜総計".into(),
        "税別総計".into(),
        "総計".into(),
    ]
}
fn d_line_plan() -> Vec<String> {
    vec![
        "品目".into(),
        "プラン".into(),
        "商品名".into(),
        "サービス名".into(),
    ]
}
fn d_line_period() -> Vec<String> {
    vec!["利用期間".into(), "契約期間".into(), "期間".into()]
}
fn d_line_unit_price() -> Vec<String> {
    vec!["単価".into()]
}
fn d_line_months() -> Vec<String> {
    vec!["数量".into(), "月数".into()]
}
fn d_line_start() -> Vec<String> {
    vec!["開始日".into(), "契約開始日".into()]
}
fn d_line_stop() -> Vec<String> {
    // プランの名前に混ざりうる「担当」「代表」などは入れない (行を早く止めると、複数行を見落とす)
    vec![
        "小計".into(),
        "税額".into(),
        "消費税".into(),
        "総計".into(),
        "備考".into(),
        "宛名".into(),
        "法人名".into(),
        "会社名".into(),
        "住所".into(),
        "見積有効期限".into(),
        "有効期限".into(),
        "発行日".into(),
    ]
}
fn d_extra() -> Vec<String> {
    vec![
        "住所".into(),
        "事業所名".into(),
        "代表者".into(),
        "代表".into(),
        "担当者".into(),
        "担当".into(),
        "連絡先".into(),
        "発行日".into(),
        "発行者".into(),
        "備考".into(),
        "見積有効期限".into(),
        "有効期限".into(),
    ]
}
fn d_line_other() -> Vec<String> {
    vec!["合計金額".into(), "合計".into(), "金額".into()]
}
fn d_known_lines() -> Vec<String> {
    vec!["【「リクロジ」サービス利用申込書兼見積書】".into()]
}
fn d_max_lines() -> usize {
    5
}
fn d_lookahead() -> usize {
    1
}

impl Default for FormLabels {
    fn default() -> Self {
        Self {
            addressee: d_addressee(),
            addressee_suffix: d_addressee_suffix(),
            corporate_name: d_corporate_name(),
            subtotal: d_subtotal(),
            tax: d_tax(),
            total: d_total(),
            total_unknown: d_total_unknown(),
            line_plan: d_line_plan(),
            line_period: d_line_period(),
            line_unit_price: d_line_unit_price(),
            line_months: d_line_months(),
            line_start: d_line_start(),
            line_stop: d_line_stop(),
            extra: d_extra(),
            line_other: d_line_other(),
            known_lines: d_known_lines(),
            ignored_labels: Vec::new(),
            max_lines: d_max_lines(),
            lookahead: d_lookahead(),
        }
    }
}

/// 空白を抜いた見出し (照合用)。
#[derive(Debug, Clone)]
struct Labels {
    addressee: Vec<String>,
    addressee_suffix: Vec<String>,
    corporate_name: Vec<String>,
    subtotal: Vec<String>,
    tax: Vec<String>,
    total: Vec<String>,
    total_unknown: Vec<String>,
    line_plan: Vec<String>,
    line_period: Vec<String>,
    line_unit_price: Vec<String>,
    line_months: Vec<String>,
    line_start: Vec<String>,
    line_stop: Vec<String>,
    extra: Vec<String>,
    line_other: Vec<String>,
    known_lines: Vec<String>,
    ignored_labels: Vec<String>,
    max_lines: usize,
    lookahead: usize,
}

fn compact(s: &str) -> String {
    s.nfkc().filter(|c| !c.is_whitespace()).collect()
}

fn compact_all(v: &[String]) -> Vec<String> {
    let mut out: Vec<String> = v
        .iter()
        .map(|s| compact(s))
        .filter(|s| !s.is_empty())
        .collect();
    out.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    out.dedup();
    out
}

impl FormLabels {
    fn normalized(&self) -> Labels {
        Labels {
            addressee: compact_all(&self.addressee),
            addressee_suffix: compact_all(&self.addressee_suffix),
            corporate_name: compact_all(&self.corporate_name),
            subtotal: compact_all(&self.subtotal),
            tax: compact_all(&self.tax),
            total: compact_all(&self.total),
            total_unknown: compact_all(&self.total_unknown),
            line_plan: compact_all(&self.line_plan),
            line_period: compact_all(&self.line_period),
            line_unit_price: compact_all(&self.line_unit_price),
            line_months: compact_all(&self.line_months),
            line_start: compact_all(&self.line_start),
            line_stop: compact_all(&self.line_stop),
            extra: compact_all(&self.extra),
            line_other: compact_all(&self.line_other),
            known_lines: compact_all(&self.known_lines),
            ignored_labels: compact_all(&self.ignored_labels),
            max_lines: self.max_lines.max(1),
            lookahead: self.lookahead,
        }
    }
}

impl Labels {
    /// 見出しの全体 (欄 → 見出し)。
    fn all(&self) -> Vec<(FormField, String)> {
        let mut v = Vec::new();
        for (f, ls) in [
            (FormField::Addressee, &self.addressee),
            (FormField::CorporateName, &self.corporate_name),
            (FormField::Subtotal, &self.subtotal),
            (FormField::Tax, &self.tax),
            (FormField::Total, &self.total),
            (FormField::LinePlan, &self.line_plan),
            (FormField::LineUnitPrice, &self.line_unit_price),
            (FormField::LineMonths, &self.line_months),
            (FormField::LineStart, &self.line_start),
            (FormField::LinePeriod, &self.line_period),
        ] {
            for l in ls {
                v.push((f, l.clone()));
            }
        }
        v
    }
}

// ---------------------------------------------------------------------------
// 結果
// ---------------------------------------------------------------------------

/// 読む欄 (決まった 10 個)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormField {
    Addressee,
    CorporateName,
    Subtotal,
    Tax,
    Total,
    LinePlan,
    LineUnitPrice,
    LineMonths,
    LineStart,
    LinePeriod,
}

impl FormField {
    /// 人に見せる名前
    pub fn label(self) -> &'static str {
        match self {
            FormField::Addressee => "宛名",
            FormField::CorporateName => "法人名",
            FormField::Subtotal => "小計(税別)",
            FormField::Tax => "税額",
            FormField::Total => "総計(税込)",
            FormField::LinePlan => "プラン",
            FormField::LineUnitPrice => "単価",
            FormField::LineMonths => "月数",
            FormField::LineStart => "開始日",
            FormField::LinePeriod => "利用期間",
        }
    }

    /// 設定・根拠の鍵
    pub fn key(self) -> &'static str {
        match self {
            FormField::Addressee => "addressee",
            FormField::CorporateName => "corporate_name",
            FormField::Subtotal => "subtotal",
            FormField::Tax => "tax",
            FormField::Total => "total",
            FormField::LinePlan => "line_plan",
            FormField::LineUnitPrice => "line_unit_price",
            FormField::LineMonths => "line_months",
            FormField::LineStart => "line_start",
            FormField::LinePeriod => "line_period",
        }
    }

    /// 書類の頭にある欄 (明細の行以外)
    fn is_header(self) -> bool {
        matches!(
            self,
            FormField::Addressee
                | FormField::CorporateName
                | FormField::Subtotal
                | FormField::Tax
                | FormField::Total
        )
    }
}

/// 明細 1 行。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FormLine {
    /// プラン (品目)
    pub plan: Option<String>,
    /// 単価
    pub unit_price: Option<i64>,
    /// 月数
    pub months: Option<u32>,
    /// 開始日
    pub start: Option<NaiveDate>,
    /// 利用期間 (開始日, 終了日)
    pub period: Option<(NaiveDate, NaiveDate)>,
    /// 読んだ行の文字 (表の形のとき)
    pub quote: Option<String>,
}

/// 申込書から読んだ値。読めなかった欄は `None` のまま。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OrderForm {
    /// 宛名 (「御中」はついたまま)
    pub addressee: Option<String>,
    /// 法人名
    pub corporate_name: Option<String>,
    /// 小計 (税別)
    pub subtotal: Option<i64>,
    /// 税額
    pub tax: Option<i64>,
    /// 総計 (税込)
    pub total: Option<i64>,
    /// 明細 (読めた行だけ)
    pub lines: Vec<FormLine>,
    /// 読めなかった欄 (人に見せる文)
    pub unreadable: Vec<String>,
    /// どの欄にも読んでいない文字がある行 (そのままの文字)。1 つでもあれば「全項目一致」にしない
    #[serde(default)]
    pub unread: Vec<String>,
    /// 根拠 (欄の鍵 → 読んだ行の文字)
    pub quotes: BTreeMap<String, String>,
}

// ---------------------------------------------------------------------------
// 文字をならす
// ---------------------------------------------------------------------------

/// 書類の文字を行の並びにする。
///
/// 全角の英数字・括弧・記号を半角に (NFKC。`㈱` は `(株)`、`㋿` は `令和` になる)、
/// 行内の空白の連なりを 1 つに、日付の区切りの波線・ダッシュを `-` に。空行は外す。
pub fn normalize_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|raw| {
            let mut out = String::with_capacity(raw.len());
            let mut space = false;
            for c in raw.nfkc() {
                let c = match c {
                    '~' | '〜' | '～' | '‐' | '–' | '—' | '―' | '−' => '-',
                    c if c.is_whitespace() => {
                        space = true;
                        continue;
                    }
                    c => c,
                };
                if space && !out.is_empty() {
                    out.push(' ');
                }
                space = false;
                out.push(c);
            }
            out.trim_end().to_string()
        })
        .filter(|l| !l.is_empty())
        .collect()
}

/// 値 1 つ分の文字をならす ([`normalize_lines`] と同じ規則を 1 行に掛ける)。
fn norm_value(s: &str) -> String {
    normalize_lines(s).join(" ")
}

/// 行頭にあってよい区切り (これだけが前にあるなら「行頭の見出し」とみなす)
fn is_leading_sep(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            ':' | '：'
                | '・'
                | '●'
                | '■'
                | '◆'
                | '▲'
                | '▼'
                | '-'
                | '–'
                | '—'
                | '*'
                | '>'
                | '→'
                | '='
                | '|'
                | '｜'
                | '/'
                | '／'
                | '('
                | ')'
                | '（'
                | '）'
                | '【'
                | '】'
                | '「'
                | '」'
                | '#'
                | '※'
                | '№'
        )
}

/// 値の前・行の頭にあっても意味を変えない飾り。**これだけ**は、読まなくても読み残しに数えない。
/// `-` (`～` もここに揃う)・`→`・`▲`・`※` は、幅・変更・マイナス・注記の印のことがあるので入れない
fn is_decor(c: char) -> bool {
    c.is_whitespace() || matches!(c, ':' | '=' | '・' | '●' | '■' | '◆')
}

/// `outer` の中の一部 `inner` の場所 (始まり, 終わり。バイト)
fn span_in(outer: &str, inner: &str) -> (usize, usize) {
    let start = inner.as_ptr() as usize - outer.as_ptr() as usize;
    debug_assert!(start + inner.len() <= outer.len());
    (start, start + inner.len())
}

/// 値の途中で切る見出しの、直前に要る区切り (空白かコロン)
fn is_cut_sep(c: char) -> bool {
    c.is_whitespace() || matches!(c, ':' | '：' | '|' | '｜')
}

/// 条件に合う見出しのうち、行の中で最初の位置 (バイト)。同じ位置なら長いほう。
fn find_label_where(
    line: &str,
    labels: &[String],
    ok: impl Fn(&str, &str) -> bool,
) -> Option<(usize, usize)> {
    let (c, pos) = compact_with_pos(line);
    let mut best: Option<(usize, usize)> = None;
    for l in labels {
        for (i, _) in c.match_indices(l.as_str()) {
            // 見出しの前 (空白を抜いた文字と、元の行のそのままの文字)
            let before = &line[..pos[c[..i].chars().count()]];
            if !ok(&c[..i], before) {
                continue;
            }
            let cand = (i, l.len());
            let better = match best {
                None => true,
                Some((s, n)) => cand.0 < s || (cand.0 == s && cand.1 > n),
            };
            if better {
                best = Some(cand);
            }
        }
    }
    let (s, n) = best?;
    // `pos` は空白を抜いた文字 1 つごとの位置。バイト位置を文字の位置に直して引く
    let first_char = c[..s].chars().count();
    let last_char = c[..s + n].chars().count() - 1;
    let start = pos[first_char];
    let end = pos.get(last_char + 1).copied().unwrap_or(line.len());
    Some((start, end))
}

/// 行頭の見出し (前に別の文字が無い) を探す。値を読むときはこれだけを当てる
/// (「旧プラン」「月額小計」「請求開始日」「無料期間」を見出しとみなさない)。
fn find_label_at_start(line: &str, labels: &[String]) -> Option<(usize, usize)> {
    find_label_where(line, labels, |_, before| before.chars().all(is_leading_sep))
}

/// 区切りを伴う見出し (行頭、または直前が空白・コロン) を探す。値を切るときと、表の見出しの判定に使う
/// (「株式会社架空プランニング」の「プラン」では切らない)。
fn find_label_bounded(line: &str, labels: &[String]) -> Option<(usize, usize)> {
    find_label_where(line, labels, |_, before| {
        before.chars().next_back().is_none_or(is_cut_sep)
    })
}
/// 空白を抜いた文字と、その文字が元の行のどこにあるか (バイト)。
fn compact_with_pos(line: &str) -> (String, Vec<usize>) {
    let mut c = String::with_capacity(line.len());
    let mut pos = Vec::new();
    for (i, ch) in line.char_indices() {
        if !ch.is_whitespace() {
            c.push(ch);
            pos.push(i);
        }
    }
    (c, pos)
}

/// 値の途中で切る位置 (ほかの見出し・日付・金額・月数の始まり)。
fn cut_position(
    s: &str,
    all: &[(FormField, String)],
    extra: &[String],
    field: FormField,
) -> Option<usize> {
    let mut best: Option<usize> = None;
    let mut take = |p: Option<usize>| {
        if let Some(p) = p {
            best = Some(best.map_or(p, |b| b.min(p)));
        }
    };
    for (f, l) in all {
        if *f == field {
            continue;
        }
        take(find_label_bounded(s, std::slice::from_ref(l)).map(|(st, _)| st));
    }
    for l in extra {
        take(find_label_bounded(s, std::slice::from_ref(l)).map(|(st, _)| st));
    }
    if matches!(
        field,
        FormField::Addressee | FormField::CorporateName | FormField::LinePlan
    ) {
        // 文字の欄は日付・金額・月数の前で切る (表の行が混ざっても、値だけを取る)
        take(first_typed_start(s, field == FormField::LinePlan));
    }
    best
}

fn has_other_header_label(line: &str, all: &[(FormField, String)], field: FormField) -> bool {
    all.iter().any(|(f, l)| {
        *f != field && f.is_header() && find_label_bounded(line, std::slice::from_ref(l)).is_some()
    })
}

fn has_any_label(line: &str, all: &[(FormField, String)], extra: &[String]) -> bool {
    all.iter()
        .any(|(_, l)| find_label_bounded(line, std::slice::from_ref(l)).is_some())
        || extra
            .iter()
            .any(|l| find_label_bounded(line, std::slice::from_ref(l)).is_some())
}

/// 見出しだけからなる行か (値がまだ無い行)。見出しが縦に並ぶ形を確かめるのに使う
fn is_label_only(line: &str, all: &[(FormField, String)], extra: &[String]) -> bool {
    let mut rest = compact(line);
    let mut found = false;
    loop {
        let mut hit: Option<(usize, usize)> = None;
        let mut take = |l: &String| {
            if let Some(i) = rest.find(l.as_str()) {
                let cand = (i, l.len());
                if hit.is_none_or(|(s, n)| cand.0 < s || (cand.0 == s && cand.1 > n)) {
                    hit = Some(cand);
                }
            }
        };
        for (_, l) in all {
            take(l);
        }
        for l in extra {
            take(l);
        }
        match hit {
            Some((a, len)) => {
                found = true;
                rest.replace_range(a..a + len, "");
            }
            None => break,
        }
    }
    found && rest.chars().all(is_leading_sep)
}

/// 住所のように見える文か (社名の次の行に住所が来たときに、社名にしない)
fn looks_like_address(s: &str) -> bool {
    const PREFECTURES: [&str; 47] = [
        "北海道",
        "青森県",
        "岩手県",
        "宮城県",
        "秋田県",
        "山形県",
        "福島県",
        "茨城県",
        "栃木県",
        "群馬県",
        "埼玉県",
        "千葉県",
        "東京都",
        "神奈川県",
        "新潟県",
        "富山県",
        "石川県",
        "福井県",
        "山梨県",
        "長野県",
        "岐阜県",
        "静岡県",
        "愛知県",
        "三重県",
        "滋賀県",
        "京都府",
        "大阪府",
        "兵庫県",
        "奈良県",
        "和歌山県",
        "鳥取県",
        "島根県",
        "岡山県",
        "広島県",
        "山口県",
        "徳島県",
        "香川県",
        "愛媛県",
        "高知県",
        "福岡県",
        "佐賀県",
        "長崎県",
        "熊本県",
        "大分県",
        "宮崎県",
        "鹿児島県",
        "沖縄県",
    ];
    let t = s.trim();
    t.starts_with('〒') || PREFECTURES.iter().any(|p| t.starts_with(p))
}

/// 同じ見出しが 2 つ以上あるとき、値が同じか (型に合わせて比べる)
fn same_value(field: FormField, a: &str, b: &str) -> bool {
    let parsed = |f: FormField, v: &str| match f {
        FormField::Subtotal | FormField::Tax | FormField::Total | FormField::LineUnitPrice => {
            parse_amount(v).map(|n| n.to_string())
        }
        FormField::LineStart => parse_date(v).map(|d| d.to_string()),
        FormField::LinePeriod => parse_date_range(v).map(|r| format!("{}-{}", r.0, r.1)),
        FormField::LineMonths => parse_months(v).map(|n| n.to_string()),
        _ => Some(v.trim().to_string()),
    };
    match (parsed(field, a), parsed(field, b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}
/// 行の頭と終わりの区切りを落とす (文字の欄)。
fn clean_text(s: &str) -> &str {
    s.trim()
        .trim_matches(|c: char| matches!(c, ':' | '=' | '-' | '>' | '→' | '・' | '、' | '。'))
        .trim()
}

/// 見出しの直後の区切りだけを落とす (金額・日付・月数の欄)。
/// `-` は負の金額 (値引) なので落とさない。
fn clean_value(s: &str) -> &str {
    s.trim()
        .trim_start_matches(|c: char| matches!(c, ':' | '=' | '>' | '→'))
        .trim()
}

fn is_text_field(field: FormField) -> bool {
    matches!(
        field,
        FormField::Addressee | FormField::CorporateName | FormField::LinePlan
    )
}

fn clean(field: FormField, s: &str) -> &str {
    if is_text_field(field) {
        clean_text(s)
    } else {
        clean_value(s)
    }
}

/// 明細の行頭に付く行番号 (1〜2 桁) を外す。戻り値は (行番号の文字, 残り)
fn strip_row_number(s: &str) -> (&str, &str) {
    let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if (1..=2).contains(&digits) && s.len() > digits {
        (&s[..digits], s[digits..].trim_start())
    } else {
        (&s[..0], s)
    }
}

// ---------------------------------------------------------------------------
// 値を読む (金額・日付・月数)
// ---------------------------------------------------------------------------

fn months_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d{1,3})\s*(か月|ヶ月|カ月|箇月)(間)?").expect("months"))
}

fn months_full_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(\d{1,3})\s*(?:(か月|ヶ月|カ月|箇月)(間)?)?\s*$").expect("months full")
    })
}

fn amount_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(-)?([¥￥])?(\d{1,3}(?:,\d{3})+|\d+)(円)?").expect("amount"))
}

fn amount_full_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^\s*(-)?\s*([¥￥])?\s*(\d{1,3}(?:,\d{3})+|\d+)\s*(円)?\s*$")
            .expect("amount full")
    })
}

/// 金額として読む。`1,476,000` `¥1,476,000` `1,476,000円` `1476000` `-12,000`。
/// 数字以外が混ざるときは読まない (空にする)。
pub fn parse_amount(s: &str) -> Option<i64> {
    let t = norm_value(s);
    let t = t.trim();
    // 末尾の「(税別)」などの補足と、会計表記の末尾のハイフンを外す
    let t = match t.find('(') {
        Some(p) if t[..p].chars().any(|c| c.is_ascii_digit()) => t[..p].trim(),
        _ => t,
    };
    let t = t.trim_end_matches('-').trim();
    let c = amount_full_re().captures(t)?;
    let digits: String = c.get(3)?.as_str().chars().filter(|c| *c != ',').collect();
    let v: i64 = digits.parse().ok()?;
    Some(if c.get(1).is_some() { -v } else { v })
}

/// 月数として読む。`12か月` `12 ヶ月` `12箇月間`、見出しがあるときは `12` だけでも読む。
pub fn parse_months(s: &str) -> Option<u32> {
    let t = norm_value(s);
    let c = months_full_re().captures(t.trim())?;
    c.get(1)?.as_str().parse().ok()
}

/// 日付として読む (1 つの日付だけ。ほかが混ざれば読まない)。
/// `2026/8/10` `2026-08-10` `2026.8.10` `2026年8月10日` `令和8年8月10日` `令和元年8月10日` `R8.8.10`。
pub fn parse_date(s: &str) -> Option<NaiveDate> {
    let t = norm_value(s);
    let t = t.trim();
    let hits = scan_dates(t);
    match hits.as_slice() {
        [h] if h.start == 0 && h.end == t.len() => Some(h.date),
        _ => None,
    }
}

/// 利用期間として読む (`開始日 - 終了日` の 1 組だけ)。
pub fn parse_date_range(s: &str) -> Option<(NaiveDate, NaiveDate)> {
    let t = norm_value(s);
    let t = t.trim();
    let hits = scan_dates(t);
    if hits.len() != 2 || hits[0].start != 0 || hits[1].end != t.len() {
        return None;
    }
    if t[hits[0].end..hits[1].start].trim() != "-" {
        return None;
    }
    Some((hits[0].date, hits[1].date))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DateHit {
    start: usize,
    end: usize,
    date: NaiveDate,
}

/// 文字の中の全角・半角は [`normalize_lines`] で揃っている前提で、日付を左から全部探す。
fn scan_dates(s: &str) -> Vec<DateHit> {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut hits = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        match parse_date_at(&chars, i) {
            Some((len, date)) => {
                debug_assert!(len > 0 && i + len <= chars.len(), "日付の長さ: {len}");
                let last = chars[i + len - 1];
                hits.push(DateHit {
                    start: chars[i].0,
                    end: last.0 + last.1.len_utf8(),
                    date,
                });
                i += len;
            }
            None => i += 1,
        }
    }
    hits
}

fn starts_with(chars: &[(usize, char)], i: usize, word: &str) -> bool {
    let mut k = i;
    for c in word.chars() {
        if chars.get(k).map(|x| x.1) != Some(c) {
            return false;
        }
        k += 1;
    }
    true
}

/// 数字を最大 `max` 桁まで読む (贪婪)。
fn digits(chars: &[(usize, char)], pos: usize, max: usize) -> Option<(u32, usize)> {
    let mut v: u32 = 0;
    let mut n = 0;
    while n < max {
        match chars.get(pos + n) {
            Some((_, c)) if c.is_ascii_digit() => {
                v = v * 10 + c.to_digit(10)?;
                n += 1;
            }
            _ => break,
        }
    }
    (n > 0).then_some((v, n))
}

/// 月・日・年として読める数字。**数字のすぐ後ろにまた数字が続くときは決められない**ので `None`
/// (「2026/8/1」と「200,000」がくっついた「2026/8/1200,000」を 8/12 と読まない)。
fn number(chars: &[(usize, char)], pos: usize, max: usize, limit: u32) -> Option<(u32, usize)> {
    let (v, n) = digits(chars, pos, max)?;
    if chars.get(pos + n).is_some_and(|(_, c)| c.is_ascii_digit()) || v > limit {
        return None;
    }
    Some((v, n))
}

/// 日付らしい並び (`scan_dates` で読めたものを除く)。読めなかったら、数字がくっついていて決められない形
fn date_like_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"\d{4}[/.\-]\d{1,2}[/.\-]\d{1,2}|\d{4}年\d{1,2}月\d{1,2}日|(?:令和|平成|昭和)\d{1,2}年\d{1,2}月\d{1,2}日|[RHS]\d{1,2}[./\-]\d{1,2}[./\-]\d{1,2}",
        )
        .expect("date like")
    })
}

fn has_ambiguous_date(line: &str, hits: &[DateHit]) -> bool {
    date_like_re()
        .find_iter(line)
        .any(|m| !hits.iter().any(|h| h.start == m.start()))
}
fn parse_date_at(chars: &[(usize, char)], i: usize) -> Option<(usize, NaiveDate)> {
    let at = |k: usize| chars.get(i + k).map(|c| c.1);
    // 和暦 (令和8年8月10日・令和元年8月10日)
    for (era, base) in [("令和", 2019), ("平成", 1989), ("昭和", 1926)] {
        if starts_with(chars, i, era) {
            let mut k = era.chars().count();
            let (year, used) = if at(k) == Some('元') {
                (1, 1)
            } else {
                number(chars, i + k, 2, 99)?
            };
            k += used;
            if at(k) != Some('年') {
                return None;
            }
            k += 1;
            let (month, used) = number(chars, i + k, 2, 12)?;
            k += used;
            if at(k) != Some('月') {
                return None;
            }
            k += 1;
            let (day, used) = number(chars, i + k, 2, 31)?;
            k += used;
            if at(k) != Some('日') {
                return None;
            }
            k += 1;
            return NaiveDate::from_ymd_opt(base + year as i32 - 1, month, day).map(|d| (k, d));
        }
    }
    // 元号の略号 (R8.8.10)。直前の文字が英数字なら読まない
    let base = match at(0) {
        Some('R') => 2019,
        Some('H') => 1989,
        Some('S') => 1926,
        _ => 0,
    };
    if base != 0
        && at(1).is_some_and(|c| c.is_ascii_digit())
        && !(i > 0 && chars[i - 1].1.is_ascii_alphanumeric())
    {
        let mut k = 1;
        let (year, used) = number(chars, i + k, 2, 99)?;
        k += used;
        if !matches!(at(k)?, '.' | '/' | '-') {
            return None;
        }
        k += 1;
        let (month, used) = number(chars, i + k, 2, 12)?;
        k += used;
        if !matches!(at(k)?, '.' | '/' | '-') {
            return None;
        }
        k += 1;
        let (day, used) = number(chars, i + k, 2, 31)?;
        k += used;
        return NaiveDate::from_ymd_opt(base + year as i32 - 1, month, day).map(|d| (k, d));
    }
    // 西暦 (2026/8/10・2026-08-10・2026.8.10・2026年8月10日)。数字の途中からは読まない
    if !at(0).is_some_and(|c| c.is_ascii_digit()) || (i > 0 && chars[i - 1].1.is_ascii_digit()) {
        return None;
    }
    let (year, n) = digits(chars, i, 4)?;
    if n != 4 || !(1900..=2999).contains(&year) {
        return None;
    }
    // ここから先は 1 文字ずつ数える (長さを式で数えると 1 文字ずれる)
    let sep = at(4)?;
    let mut k = 5;
    let (month, used) = number(chars, i + k, 2, 12)?;
    k += used;
    let day = if matches!(sep, '/' | '-' | '.') {
        if !matches!(at(k)?, '/' | '-' | '.') {
            return None;
        }
        k += 1;
        let (d, used) = number(chars, i + k, 2, 31)?;
        k += used;
        d
    } else if sep == '年' {
        if at(k)? != '月' {
            return None;
        }
        k += 1;
        let (d, used) = number(chars, i + k, 2, 31)?;
        k += used;
        if at(k)? != '日' {
            return None;
        }
        k += 1;
        d
    } else {
        return None;
    };
    NaiveDate::from_ymd_opt(year as i32, month, day).map(|d| (k, d))
}

/// 金額らしい並び (カンマ・円記号・円のどれかがある。`bare_digits` なら 4 桁以上の数字も)。
/// 戻り値は (始まり, 文字)。
fn amount_like(s: &str, bare_digits: bool) -> Vec<(usize, String)> {
    amount_re()
        .captures_iter(s)
        .filter_map(|c| {
            let whole = c.get(0)?;
            let digits = c.get(3)?.as_str();
            let like = c.get(2).is_some()
                || digits.contains(',')
                || c.get(4).is_some()
                || (bare_digits && digits.len() >= 4);
            like.then(|| (whole.start(), whole.as_str().to_string()))
        })
        .collect()
}

/// 日付・月数・金額の最初の位置 (文字の欄を切るため)。
fn first_typed_start(s: &str, bare_digits: bool) -> Option<usize> {
    let mut best: Option<usize> = None;
    let mut take = |p: Option<usize>| {
        if let Some(p) = p {
            best = Some(best.map_or(p, |b| b.min(p)));
        }
    };
    take(scan_dates(s).first().map(|h| h.start));
    take(months_re().find(s).map(|m| m.start()));
    take(amount_like(s, bare_digits).first().map(|(p, _)| *p));
    best
}

// ---------------------------------------------------------------------------
// 見出しの行から値を読む
// ---------------------------------------------------------------------------

/// 見出しの行から読んだ結果。
struct Labeled {
    /// 値 (切る前。型は呼び出し側が読む)
    value: Option<String>,
    /// 根拠の行
    quote: Option<String>,
    /// 読めなかった理由
    problem: Option<String>,
}

impl Labeled {
    fn not_found() -> Self {
        Self {
            value: None,
            quote: None,
            problem: None,
        }
    }

    fn problem(msg: String) -> Self {
        Self {
            value: None,
            quote: None,
            problem: Some(msg),
        }
    }
}

/// 「見出し: 値」の形を 1 つの欄について読む。同じ行 → 見出しの次の行の順に探す。
///
/// - 見出しは行頭にあるときだけ当てる (前に別の文字があれば当てない)
/// - 見出しだけの行が続いた後の値は、どの見出しのものか決められないので読まない
/// - 同じ見出しが 2 つ以上あり、値が違えば空にして理由を残す
fn read_labeled(
    lines: &[String],
    labels: &[String],
    field: FormField,
    cfg: &Labels,
    all: &[(FormField, String)],
    used: &mut Used,
) -> Labeled {
    let mut found: Vec<(String, String)> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some((start, end)) = find_label_at_start(line, labels) else {
            continue;
        };
        let rest = &line[end..];
        let rest = cut_position(rest, all, &cfg.extra, field).map_or(rest, |p| &rest[..p]);
        used.mark_decor(i, line, 0, start);
        used.mark(i, start, end);
        let rest = clean(field, rest);
        used.mark_value(i, line, end, rest, field);
        if !rest.is_empty() {
            found.push((rest.to_string(), line.clone()));
            continue;
        }
        // 見出しの行に値がない。ほかの見出しが並んでいるなら (表の見出し) 読めない
        if has_other_header_label(line, all, field) {
            return Labeled::problem(format!(
                "{}: 見出しが複数並んでいるため読めません（{}）",
                field.label(),
                line
            ));
        }
        // 見出しだけの行が続いているなら、その後にまとめて来た値がどの見出しのものか決められない
        let stacked = (i > 0 && is_label_only(&lines[i - 1], all, &cfg.extra))
            || lines
                .get(i + 1)
                .is_some_and(|n| is_label_only(n, all, &cfg.extra));
        if stacked {
            return Labeled::problem(format!(
                "{}: 見出しが縦に並んでいるため、どの値か決められません",
                field.label()
            ));
        }
        let Some(next) = lines.get(i + 1).filter(|_| cfg.lookahead >= 1) else {
            return Labeled::problem(format!("{}: 見出しの次の行に値がありません", field.label()));
        };
        let cand = cut_position(next, all, &cfg.extra, field).map_or(next.as_str(), |p| &next[..p]);
        let cand = clean(field, cand);
        used.mark_value(i + 1, next, 0, cand, field);
        if cand.is_empty() {
            return Labeled::problem(format!("{}: 見出しの次の行に値がありません", field.label()));
        }
        if matches!(field, FormField::Addressee | FormField::CorporateName)
            && looks_like_address(cand)
        {
            return Labeled::problem(format!(
                "{}: 次の行が住所のように見えるため読めません（{}）",
                field.label(),
                cand
            ));
        }
        found.push((cand.to_string(), next.clone()));
    }
    match found.len() {
        0 => Labeled::not_found(),
        1 => Labeled {
            value: Some(found[0].0.clone()),
            quote: Some(found[0].1.clone()),
            problem: None,
        },
        _ => {
            let first = found[0].0.clone();
            if found.iter().all(|(v, _)| same_value(field, v, &first)) {
                Labeled {
                    value: Some(first),
                    quote: Some(found[0].1.clone()),
                    problem: None,
                }
            } else {
                Labeled::problem(format!(
                    "{}: 同じ見出しが {} つあり、値が違います（{}）",
                    field.label(),
                    found.len(),
                    found
                        .iter()
                        .map(|(v, _)| v.as_str())
                        .collect::<Vec<_>>()
                        .join(" / ")
                ))
            }
        }
    }
}
fn put_quote(form: &mut OrderForm, field: FormField, quote: Option<String>) {
    if let Some(q) = quote {
        form.quotes.insert(field.key().to_string(), q);
    }
}

fn take_text(r: Labeled, field: FormField, form: &mut OrderForm) -> Option<String> {
    match r {
        Labeled {
            value: Some(v),
            quote,
            problem: None,
        } => {
            put_quote(form, field, quote);
            Some(v)
        }
        Labeled {
            problem: Some(p), ..
        } => {
            form.unreadable.push(p);
            None
        }
        _ => {
            form.unreadable
                .push(format!("{}: 見出しが見つかりません", field.label()));
            None
        }
    }
}

fn take_amount(r: Labeled, field: FormField, form: &mut OrderForm) -> Option<i64> {
    match r {
        Labeled {
            value: Some(v),
            quote,
            problem: None,
        } => match parse_amount(&v) {
            Some(n) => {
                put_quote(form, field, quote);
                Some(n)
            }
            None => {
                form.unreadable
                    .push(format!("{}: 値を読めません（{}）", field.label(), v));
                None
            }
        },
        Labeled {
            problem: Some(p), ..
        } => {
            form.unreadable.push(p);
            None
        }
        _ => {
            form.unreadable
                .push(format!("{}: 見出しが見つかりません", field.label()));
            None
        }
    }
}

// ---------------------------------------------------------------------------
// 明細
// ---------------------------------------------------------------------------

/// 文字数で切る (読めなかった行をそのまま出すと長いので短くする)
fn cut_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 明細の行を読んだ結果。
enum RowOutcome {
    /// 読めた
    Row {
        line: FormLine,
        problems: Vec<String>,
        /// 読むのに使った場所 (始まり, 終わり)
        used: Vec<(usize, usize)>,
    },
    /// 明細の行ではない (数字が無い)。何も残さないと「1 行」と誤認するので、呼び出し側が理由を残す
    Skipped,
    /// 数字がくっついていて決められない
    Unreadable(String),
}

/// 明細の表 (見出しの行の次に来る、値だけの行) の 1 行を読む。
///
/// 単価は行の最初の金額を読む (シートの並びは 単価 → 合計)。見出しに単価の列が無いときは読まない
/// (合計を単価と読み違えないため)。`row_no` は表の何行目か (行番号は、これと同じときだけ読んだとする)。
fn parse_row(
    line: &str,
    row_no: usize,
    cfg: &Labels,
    all: &[(FormField, String)],
    read_unit_price: bool,
    read_other: bool,
) -> RowOutcome {
    let hits = scan_dates(line);
    if has_ambiguous_date(line, &hits) {
        return RowOutcome::Unreadable("日付と数字がくっついていて決められません".to_string());
    }
    let months_match = months_re().find(line);
    let months = months_match.and_then(|m| parse_months(m.as_str()));
    // 日付と月数、利用期間の区切りを消した残りから金額を読む
    // (日付の年を金額と読まない。区切りの `-` を負の金額と読まない)
    let mut spans: Vec<(usize, usize)> = hits.iter().map(|h| (h.start, h.end)).collect();
    for w in hits.windows(2) {
        if line[w[0].end..w[1].start].trim() == "-" {
            spans.push((w[0].end, w[1].start));
        }
    }
    if let Some(m) = months_match {
        spans.push((m.start(), m.end()));
    }
    spans.sort_unstable();
    let mut rest = line.to_string();
    for (s, e) in spans.iter().rev() {
        // 場所がずれないよう、同じ長さの空白にする
        rest.replace_range(*s..*e, &" ".repeat(e - s));
    }
    let amounts = amount_like(&rest, true);
    let first_amount = amounts.first().and_then(|(_, t)| parse_amount(t));
    let unit_price = if read_unit_price { first_amount } else { None };
    if hits.is_empty() && months.is_none() && first_amount.is_none() {
        return RowOutcome::Skipped;
    }

    let mut problems = Vec::new();
    // 利用期間 (日付 - 日付)。最初の組
    let range = hits.windows(2).enumerate().find_map(|(k, w)| {
        (line[w[0].end..w[1].start].trim() == "-").then_some((k, w[0].date, w[1].date))
    });
    // 開始日: 利用期間の始まり。範囲の外に別の日付があれば、すべて同じ日でなければ読まない
    let start = match range {
        Some((k, from, _)) => {
            let mut others = hits
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != k && *i != k + 1)
                .map(|(_, h)| h.date);
            if others.all(|x| x == from) {
                Some(from)
            } else {
                problems.push("開始日が 2 つ以上あり、食い違っています".to_string());
                None
            }
        }
        None => {
            let mut it = hits.iter().map(|h| h.date);
            match it.next() {
                Some(first) if it.all(|x| x == first) => Some(first),
                Some(_) => {
                    problems.push("開始日が 2 つ以上あり、食い違っています".to_string());
                    None
                }
                None => None,
            }
        }
    };

    let lead =
        cut_position(line, all, &cfg.extra, FormField::LinePlan).map_or(line, |p| &line[..p]);
    let text = clean_text(lead);
    let (number, plan) = strip_row_number(text);

    // 読むのに使った場所。プランとして使った文字だけ (捨てた記号・順番の違う行番号は読み残しに出す)
    let plan_at = span_in(line, plan);
    let mut used = vec![plan_at];
    used.extend(decor_spans(line, 0, plan_at.0));
    if number.parse() == Ok(row_no) {
        used.push(span_in(line, number));
    }
    let mut at = |a: &(usize, String)| used.push((a.0, a.0 + a.1.len()));
    if read_unit_price {
        amounts.first().map(&mut at);
        // 合計の列は、単価 × 月数と合うときだけ「読んだ」とする
        let product = unit_price.zip(months).map(|(u, m)| u * i64::from(m));
        if let Some(total) = amounts.get(1).filter(|_| read_other) {
            if parse_amount(&total.1).is_some_and(|t| Some(t) == product) {
                at(total);
            }
        }
    }
    if let Some(m) = months_match {
        used.push((m.start(), m.end()));
    }
    // 日付は、開始日・利用期間として読めたときだけ (`start` が無ければ食い違っている)
    if start.is_some() {
        used.extend(hits.iter().map(|h| (h.start, h.end)));
        if let Some((k, _, _)) = range {
            used.push((hits[k].end, hits[k + 1].start));
        }
    }
    RowOutcome::Row {
        line: FormLine {
            plan: (!plan.is_empty()).then(|| plan.to_string()),
            unit_price,
            months,
            start,
            period: range.map(|(_, from, to)| (from, to)),
            quote: Some(line.to_string()),
        },
        problems,
        used,
    }
}
/// 明細の表の見出しの行か (プランの列と、ほかの列の見出しが並び、値がまだ無い)。
/// 「プラン: ○○ 単価: ○○」のように値まで入った行は表の見出しとしない。
fn is_table_header(line: &str, cfg: &Labels) -> bool {
    find_label_at_start(line, &cfg.line_plan).is_some()
        && [
            &cfg.line_period,
            &cfg.line_unit_price,
            &cfg.line_months,
            &cfg.line_start,
        ]
        .iter()
        .any(|ls| find_label_bounded(line, ls).is_some())
        && first_typed_start(line, true).is_none()
}

/// 表の見出しの行で、知っている列の見出しに印を付ける (同じ列は 1 回だけ)
fn mark_header(no: usize, line: &str, cfg: &Labels, used: &mut Used) {
    let columns = [
        &cfg.line_period,
        &cfg.line_unit_price,
        &cfg.line_months,
        &cfg.line_start,
        &cfg.line_other,
    ];
    if let Some((a, b)) = find_label_at_start(line, &cfg.line_plan) {
        used.mark_decor(no, line, 0, a);
        used.mark(no, a, b);
    }
    for c in columns {
        if let Some((a, b)) = find_label_bounded(line, c) {
            used.mark(no, a, b);
        }
    }
}

fn read_lines(
    lines: &[String],
    cfg: &Labels,
    all: &[(FormField, String)],
    form: &mut OrderForm,
    used: &mut Used,
) {
    let header = lines.iter().position(|l| is_table_header(l, cfg));
    match header {
        Some(h) => {
            let read_unit_price = find_label_bounded(&lines[h], &cfg.line_unit_price).is_some();
            let read_other = find_label_bounded(&lines[h], &cfg.line_other).is_some();
            mark_header(h, &lines[h], cfg, used);
            let mut in_table = true;
            for (no, line) in lines.iter().enumerate().skip(h + 1) {
                // 2 ページ目で表の見出しが繰り返されたら、小計などで止まった後でも続きを読む
                if is_table_header(line, cfg) {
                    mark_header(no, line, cfg, used);
                    in_table = true;
                    continue;
                }
                let stop = cfg
                    .line_stop
                    .iter()
                    .any(|s| find_label_bounded(line, std::slice::from_ref(s)).is_some());
                if stop {
                    in_table = false;
                }
                if !in_table {
                    continue;
                }
                if is_empty_row(line) {
                    used.mark(no, 0, line.len());
                    continue;
                }
                let row_no = form.lines.len() + 1;
                match parse_row(line, row_no, cfg, all, read_unit_price, read_other) {
                    RowOutcome::Row {
                        line: row,
                        problems,
                        used: spans,
                    } => {
                        if form.lines.len() >= cfg.max_lines {
                            form.unreadable.push(format!(
                                "明細: {} 行を超えるため、続きは読みませんでした",
                                cfg.max_lines
                            ));
                            break;
                        }
                        for (a, b) in spans {
                            used.mark(no, a, b);
                        }
                        let no = form.lines.len() + 1;
                        for p in problems {
                            form.unreadable.push(format!("明細{}行目: {}", no, p));
                        }
                        let mut missing = vec![
                            (FormField::LinePlan, row.plan.is_none()),
                            (FormField::LineMonths, row.months.is_none()),
                            (FormField::LineStart, row.start.is_none()),
                            (FormField::LinePeriod, row.period.is_none()),
                        ];
                        if read_unit_price {
                            missing.push((FormField::LineUnitPrice, row.unit_price.is_none()));
                        }
                        for (field, is_missing) in missing {
                            if is_missing {
                                form.unreadable.push(format!(
                                    "明細{}行目: {}が読めません",
                                    no,
                                    field.label()
                                ));
                            }
                        }
                        form.lines.push(row);
                    }
                    RowOutcome::Unreadable(why) => {
                        let no = form.lines.len() + 1;
                        form.unreadable.push(format!(
                            "明細{}行目: {}（{}）",
                            no,
                            why,
                            cut_chars(line, 60)
                        ));
                        // 数えないと「1 行」と誤認する
                        form.lines.push(FormLine::default());
                    }
                    RowOutcome::Skipped => {
                        // 数字の無い行 (「初月無料キャンペーン適用」など) も、飛ばしたことが分かるように残す
                        form.unreadable
                            .push(format!("明細: 読めなかった行（{}）", cut_chars(line, 60)));
                    }
                }
            }
            if form.lines.is_empty() {
                form.unreadable
                    .push("明細: 見出しの行の後に値が見つかりません".to_string());
            }
        }
        None => read_labeled_line(lines, cfg, all, form, used),
    }
}
/// 見出しの行から読んだ値を、型に合わせて読む。読めなければ空にして、理由を `unreadable` に足す。
fn take_typed<T>(
    r: Labeled,
    field: FormField,
    parse: impl Fn(&str) -> Option<T>,
    form: &mut OrderForm,
) -> Option<T> {
    match r {
        Labeled {
            value: Some(v),
            quote,
            problem: None,
        } => match parse(&v) {
            Some(x) => {
                put_quote(form, field, quote);
                Some(x)
            }
            None => {
                form.unreadable
                    .push(format!("{}: 値を読めません（{}）", field.label(), v));
                None
            }
        },
        Labeled {
            problem: Some(p), ..
        } => {
            form.unreadable.push(p);
            None
        }
        _ => {
            form.unreadable
                .push(format!("{}: 見出しが見つかりません", field.label()));
            None
        }
    }
}

/// 明細が表でないとき (「プラン: ○○」「単価: ○○」と並ぶ形) は、欄ごとに 1 つだけ読む。
fn read_labeled_line(
    lines: &[String],
    cfg: &Labels,
    all: &[(FormField, String)],
    form: &mut OrderForm,
    used: &mut Used,
) {
    let plan = read_labeled(lines, &cfg.line_plan, FormField::LinePlan, cfg, all, used);
    let unit = read_labeled(
        lines,
        &cfg.line_unit_price,
        FormField::LineUnitPrice,
        cfg,
        all,
        used,
    );
    let months = read_labeled(
        lines,
        &cfg.line_months,
        FormField::LineMonths,
        cfg,
        all,
        used,
    );
    let start = read_labeled(lines, &cfg.line_start, FormField::LineStart, cfg, all, used);
    let period = read_labeled(
        lines,
        &cfg.line_period,
        FormField::LinePeriod,
        cfg,
        all,
        used,
    );
    // 5 つの欄の見出しが 1 つも見つからなければ、欄ごとの文は出さず 1 行だけ出す
    let any = [&plan, &unit, &months, &start, &period]
        .iter()
        .any(|r| r.value.is_some() || r.problem.is_some());
    if !any {
        form.unreadable
            .push("明細: 見出しが見つかりません".to_string());
        return;
    }

    let mut row = FormLine::default();
    row.plan = take_text(plan, FormField::LinePlan, form);
    row.unit_price = take_amount(unit, FormField::LineUnitPrice, form);
    row.months = take_typed(months, FormField::LineMonths, parse_months, form);
    row.start = take_typed(start, FormField::LineStart, parse_date, form);
    row.period = take_typed(period, FormField::LinePeriod, parse_date_range, form);
    if row.start.is_none() {
        if let Some((from, _)) = row.period {
            row.start = Some(from);
        }
    }
    // 1 つも読めなければ行にしない (読めなかった理由は `unreadable` に残っている)
    if row == FormLine::default() {
        return;
    }
    row.quote = form.quotes.get(FormField::LinePlan.key()).cloned();
    form.lines.push(row);
}

// ---------------------------------------------------------------------------
// 読む
// ---------------------------------------------------------------------------

/// 書類の文字から決まった欄だけ読む。読めない欄は空。
pub fn read_form_text(text: &str, labels: &FormLabels) -> OrderForm {
    let lines = normalize_lines(text);
    let cfg = labels.normalized();
    let all = cfg.all();
    let mut form = OrderForm::default();
    let mut used = Used::default();

    // 宛名 (見出しが無ければ「○○御中」の行)
    let addressee = read_labeled(
        &lines,
        &cfg.addressee,
        FormField::Addressee,
        &cfg,
        &all,
        &mut used,
    );
    match addressee {
        Labeled {
            value: Some(v),
            quote,
            problem: None,
        } => {
            form.addressee = Some(v);
            put_quote(&mut form, FormField::Addressee, quote);
        }
        Labeled {
            problem: Some(p), ..
        } => form.unreadable.push(p),
        _ => {
            let found: Vec<(usize, &str)> = lines
                .iter()
                .enumerate()
                .filter_map(|(no, l)| Some((no, addressee_part(l, &cfg.addressee_suffix)?)))
                .filter(|(_, l)| !has_any_label(l, &all, &cfg.extra))
                .collect();
            match found.first() {
                // 控えなどに別の宛名があるときは、どちらか決められない
                Some((_, l)) if found.iter().any(|(_, x)| compact(x) != compact(l)) => {
                    form.unreadable.push(format!(
                        "{}: 「御中」の行が 2 つ以上あり、違います（{}）",
                        FormField::Addressee.label(),
                        found
                            .iter()
                            .map(|(_, x)| *x)
                            .collect::<Vec<_>>()
                            .join(" / ")
                    ));
                }
                Some(&(first, l)) => {
                    // 控えの同じ宛名も、比べて同じと確かめた
                    for (no, x) in &found {
                        let line = &lines[*no];
                        used.mark_value(*no, line, 0, clean_text(x), FormField::Addressee);
                        // 同じ行の発行日は、照らすのに使わない
                        used.mark(*no, span_in(line, x).1, line.len());
                    }
                    form.addressee = Some(clean_text(l).to_string());
                    form.quotes
                        .insert(FormField::Addressee.key().to_string(), lines[first].clone());
                }
                None => form.unreadable.push(format!(
                    "{}: 見出しが見つかりません",
                    FormField::Addressee.label()
                )),
            }
        }
    }

    let corp = read_labeled(
        &lines,
        &cfg.corporate_name,
        FormField::CorporateName,
        &cfg,
        &all,
        &mut used,
    );
    form.corporate_name = take_text(corp, FormField::CorporateName, &mut form);

    let subtotal = read_labeled(
        &lines,
        &cfg.subtotal,
        FormField::Subtotal,
        &cfg,
        &all,
        &mut used,
    );
    form.subtotal = take_amount(subtotal, FormField::Subtotal, &mut form);
    let tax = read_labeled(&lines, &cfg.tax, FormField::Tax, &cfg, &all, &mut used);
    form.tax = take_amount(tax, FormField::Tax, &mut form);
    let total = read_labeled(&lines, &cfg.total, FormField::Total, &cfg, &all, &mut used);
    form.total = take_amount(total, FormField::Total, &mut form);
    if form.total.is_none() {
        if let Some(line) = lines.iter().find(|l| {
            find_label_bounded(l, &cfg.total_unknown).is_some()
                && find_label_bounded(l, &cfg.total).is_none()
        }) {
            form.unreadable.push(format!(
                "{}: 税込か税抜か分からない見出しのため読めません（{}）",
                FormField::Total.label(),
                line
            ));
        }
    }

    read_lines(&lines, &cfg, &all, &mut form, &mut used);
    note_conditions(&lines, &mut form);
    note_unread(&lines, &cfg, &used, &mut form);
    form
}

/// 「○○御中」の行の、御中まで。後ろにあってよいのは発行日だけ (実物は「○○御中 2026/08/10 発行」)
fn addressee_part<'a>(line: &'a str, suffixes: &[String]) -> Option<&'a str> {
    let end = (suffixes.iter())
        .filter_map(|s| line.find(s.as_str()).map(|i| i + s.len()))
        .min()?;
    let rest = line[end..].trim();
    let rest = rest.strip_suffix("発行").unwrap_or(rest).trim();
    (rest.is_empty() || parse_date(rest).is_some()).then(|| &line[..end])
}

/// 表の使っていない行か (合計の 0 だけがある)
fn is_empty_row(line: &str) -> bool {
    ["0", "¥0", "0円"].contains(&compact(line).as_str())
}

/// 決まった文の行。文は PDF で折り返されるので、続く行をつないで文の全体と同じになるときだけ、その行の全部に印を付ける
/// (文の一部だけを別の所に書き足した行は、読み残しとして出す)
fn known_lines(lines: &[String], known: &[String]) -> Vec<bool> {
    let text: Vec<String> = lines.iter().map(|l| compact(l)).collect();
    let mut out = vec![false; lines.len()];
    for k in known.iter().filter(|k| !k.is_empty()) {
        for from in 0..text.len() {
            let mut rest = k.as_str();
            for (to, t) in text.iter().enumerate().skip(from) {
                match rest.strip_prefix(t.as_str()) {
                    Some(r) if !(to == from && t.is_empty()) => rest = r,
                    _ => break,
                }
                if rest.is_empty() {
                    out[from..=to].fill(true);
                    break;
                }
            }
        }
    }
    out
}

/// 読むのに使った文字の場所 (行の番号, 始まり, 終わり。バイト)。
///
/// 読み残しは値でなく場所で数える。同じ数字・日付が別の見出しに書いてあっても、その場所は読んでいない
#[derive(Debug, Default)]
struct Used(Vec<(usize, usize, usize)>);

impl Used {
    fn mark(&mut self, line: usize, start: usize, end: usize) {
        self.0.push((line, start, end));
    }

    /// `line` の `start..end` にある飾り ([`is_decor`]) だけに印を付ける
    fn mark_decor(&mut self, no: usize, line: &str, start: usize, end: usize) {
        for (a, b) in decor_spans(line, start, end) {
            self.mark(no, a, b);
        }
    }

    /// 値として使った文字 (`value` は `line` の一部) と、`from` から値までの飾りに印を付ける。
    /// 値を整えるときに捨てた文字 (`～`・`→` など) には付けない
    fn mark_value(&mut self, no: usize, line: &str, from: usize, value: &str, field: FormField) {
        let (start, end) = span_in(line, value);
        self.mark_decor(no, line, from, start);
        let amount = matches!(
            field,
            FormField::Subtotal | FormField::Tax | FormField::Total | FormField::LineUnitPrice
        );
        if !amount {
            self.mark(no, start, end);
            return;
        }
        let read = &value[..amount_end(field, value)];
        let number = &read[..read.find('(').unwrap_or(read.len())];
        // 金額の後ろの `-` は、`～` (○円から) を揃えたものかもしれないので読んだとしない
        let kept = number.trim_end().trim_end_matches('-').len();
        self.mark(no, start, start + kept);
        self.mark(no, start + number.len(), start + read.len());
    }

    /// 印の付いていない文字があるか (空白と、列の区切りの縦線は数えない)
    fn has_left(&self, no: usize, line: &str) -> bool {
        line.char_indices().any(|(i, c)| {
            !c.is_whitespace()
                && c != '|'
                && !self
                    .0
                    .iter()
                    .any(|(n, a, b)| *n == no && (*a..*b).contains(&i))
        })
    }
}

/// `line` の `start..end` にある飾りの場所
fn decor_spans(line: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    line[start..end]
        .char_indices()
        .filter(|(_, c)| is_decor(*c))
        .map(|(i, c)| (start + i, start + i + c.len_utf8()))
        .collect()
}

/// 読むのに使っていない文字がある行を、そのままの文字で残す
fn note_unread(lines: &[String], cfg: &Labels, used: &Used, form: &mut OrderForm) {
    let whole = known_lines(lines, &cfg.known_lines);
    for (no, line) in lines.iter().enumerate() {
        let known = whole[no]
            || (!cfg.ignored_labels.is_empty()
                && find_label_at_start(line, &cfg.ignored_labels).is_some());
        if !known && used.has_left(no, line) && !form.unread.contains(line) {
            form.unread.push(line.clone());
        }
    }
}

/// 金額の欄で読んだ所の終わり。後ろの括弧は、欄の税の書き方 (「(税別)」など) と同じときだけ読んだとする
/// (「1,476,000円(初月無料)」の括弧を捨てない)
fn amount_end(field: FormField, value: &str) -> usize {
    let Some(p) = value.find('(') else {
        return value.len();
    };
    let words: &[&str] = match field {
        FormField::Subtotal | FormField::LineUnitPrice => &["(税別)", "(税抜)"],
        FormField::Total => &["(税込)"],
        _ => &[],
    };
    if words.contains(&compact(&value[p..]).as_str()) {
        value.len()
    } else {
        p
    }
}

/// 「初月無料」「割引」などの条件は、欄の値には出ない。読んでいない行にあれば、人が見るように残す。
fn note_conditions(lines: &[String], form: &mut OrderForm) {
    const WORDS: [&str; 5] = ["無料", "無償", "割引", "値引", "免除"];
    for line in lines {
        let shown = cut_chars(line, 60);
        if WORDS.iter().any(|w| line.contains(w))
            && !form.lines.iter().any(|l| l.quote.as_ref() == Some(line))
            && !form.unreadable.iter().any(|u| u.contains(shown))
        {
            form.unreadable
                .push(format!("料金の条件が書かれた行があります（{shown}）"));
        }
    }
}

/// PDF のバイト列から文字を抜いて、同じように読む。
/// 画像だけの PDF は文字が空なので、全部の欄が空になる (推測で埋めない)。
#[cfg(feature = "pdf")]
pub fn read_form_pdf(bytes: &[u8], labels: &FormLabels) -> Result<OrderForm, String> {
    // 壊れた PDF で部品が異常終了 (panic) しても、呼び出し側を落とさない
    let text = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(bytes)
    }))
    .map_err(|_| "PDFの読み取りが異常終了しました".to_string())?
    .map_err(|e| format!("PDFを読み取れません: {e}"))?;
    Ok(read_form_text(&text, labels))
}

/// PDF 対応がビルドされていない場合の明示エラー (動かないものを動くように見せない)。
#[cfg(not(feature = "pdf"))]
pub fn read_form_pdf(_bytes: &[u8], _labels: &FormLabels) -> Result<OrderForm, String> {
    Err("PDF入力は未対応(ビルド制約)".to_string())
}
