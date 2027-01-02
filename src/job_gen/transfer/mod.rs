//! 転載案: HRハッカーの求人 1 件から、別の媒体の入力項目に合わせた案を作る（ADR-042）。
//!
//! 元の求人 → 置き換え（[`Field::make`]）→ 検査（[`review`]）→ 案。媒体ごとの違いは [`Medium`] の定義だけに置く。
//! - 事実（給与・時間・場所・雇用形態など）は写すだけ。コードの置き換えは、公開されている表で 1 つに決まるものだけ。
//!   決まらないものは空欄にして理由を出す（推測で埋めない）。
//! - AI は使わずに案ができる。文章が長すぎるときだけ、人が押した 1 項目を短くする（[`shorten`]）。事実の項目には使えない。
//! - 数字・禁止表現・文字数の検査は `finish` / `validate` / `ng_words` を使い、ここに作り直さない。
//! - HubSpot への書き込み・媒体への登録はしない。

mod aidem;
mod airwork;
mod airwork_guess;
pub mod candidate;
mod jmty;
mod rikurozi;

use super::{finish, hrhacker::HRHACKER_COLUMNS, ng_words::NgRules, validate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::LazyLock;
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

use candidate::Basis;

pub type Row = BTreeMap<String, String>;

/// 案を作ったときの元の求人。案と一緒に残し、検査と「元の値」の表示に使う。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// 元の求人票の HubSpot の ID。
    pub listing_id: String,
    /// 元の求人の HRハッカーの求人番号。
    pub hrh_id: String,
    pub name: String,
    /// HRハッカーの 84 列。
    pub row: Row,
    pub prefecture: String,
    pub city: String,
    /// 求人票の勤務地の住所（番地まであることも、市区町村までのこともある）。
    pub address: String,
    /// HRハッカーの店舗一覧の行。一覧が置かれていない・店舗が無いときは None。
    #[serde(default)]
    pub store: Option<crate::job_gen::rikurozi::Store>,
    /// 案を作ったときの、紹介会社と許可番号の設定。元の求人には番号が無いので、会社が合うときだけ使う。
    #[serde(default)]
    pub permit: Option<Permit>,
    /// 案を作ったあとに、許可番号の設定が変わったか（[`Source::with_permit`]）。保存しない。
    #[serde(skip)]
    pub permit_changed: bool,
    /// 職業紹介の求人も、AirWork ではお客様の直接の募集として載せる決まり（2026-12-24）で作った案か。
    /// それより前に作った案には無いので、作り直すまで進ませない。
    #[serde(default)]
    pub airwork_direct: bool,
    /// 直接の募集として載せるために整えた写しか（[`Source::as_direct`]）。保存しない。
    #[serde(skip)]
    pub direct: Option<Direct>,
    /// 空欄に入れる候補のうち、元の求人の外から来たもの（同じ顧客の前の案・AirWork の求人）。
    /// 候補を入れる仕組みより前に作った案では None で、候補を入れない。
    #[serde(default)]
    pub hints: Option<candidate::Hints>,
    /// 候補を集めたときの、転載先のログイン ID。アカウントを決めない媒体と、決まらなかった案では空。
    #[serde(default)]
    pub hints_login: String,
}
/// 直接の募集として載せる媒体で、残っていたら止めるものを見つけるための控え。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Direct {
    /// 元の求人が職業紹介か、職業紹介の案内があるか。
    referred: bool,
    /// 紹介会社の名前。お客様の会社の名前と同じものは除く。
    agencies: Vec<String>,
}
/// HR_HR の設定にある、紹介会社の名前と有料職業紹介の許可番号。必ず組で持つ。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Permit {
    pub company: String,
    pub number: String,
}
impl Permit {
    /// 会社の名前と、正しい形の番号の両方があるときだけ使う。片方だけでは、どの会社の番号か分からない。
    pub fn from_settings(company: &str, number: &str) -> Option<Self> {
        let company = company.trim().to_owned();
        (!plain(&company).is_empty()).then_some(())?;
        permit_number(number).map(|number| Self { company, number })
    }
    fn is_for(&self, company: &str) -> bool {
        plain(&self.company) == plain(company)
    }
}
/// 有料職業紹介の許可番号の形（00-ユ-000000）にそろえる。違う形なら None（書き間違いを載せない）。
pub fn permit_number(value: &str) -> Option<String> {
    static FORM: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^[0-9]{2}-ユ-[0-9]{6}$").expect("regex"));
    let value: String = value.nfkc().filter(|c| !c.is_whitespace()).collect();
    FORM.is_match(&value).then_some(value)
}
impl Source {
    /// 作り済みの案を、いまの許可番号の設定で確かめる。古い番号のまま進ませないため。
    pub fn with_permit(mut self, now: Option<Permit>) -> Self {
        self.permit_changed = self.permit != now;
        self.permit = now;
        self
    }
    /// お客様の直接の募集として載せるための写し。機械で確かに言えるものだけを直す。
    /// 職業紹介・応募受付の案内の行と、同じ欄にある紹介会社の側の行（[`agency_aside`]）を除き、欄の値の「職業紹介（正社員）」はかっこの中にする。
    /// 文の途中に残った言葉は書き換えず、[`direct_checks`] で人に直してもらう。
    fn as_direct(&self) -> Self {
        static KIND: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"^(\s*(?:[^：:\n]{0,20}雇用形態\s*[：:]\s*)?)職業紹介[（(]([^（）()]+)[）)]\s*$",
            )
            .expect("regex")
        });
        let lines = self.agency_lines();
        let mut agencies = agency_names(lines.iter().map(String::as_str));
        agencies.extend(self.permit.as_ref().map(|p| p.company.clone()));
        let own = self.company().map(|m| plain(&m.value));
        agencies.retain(|name| own.as_deref() != Some(plain(name).as_str()));
        // 会社の名前に付いた「（紹介先：紹介会社の名前）」は、かっこの中が紹介会社だと確かめられるので除く。
        static ASIDE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"[（(]紹介(?:先|元|会社)\s*[：:][^（）()\n]*[）)]").expect("regex")
        });
        let aside = |found: &regex::Captures| {
            if agencies
                .iter()
                .any(|name| plain(&found[0]).contains(&plain(name)))
            {
                String::new()
            } else {
                found[0].to_owned()
            }
        };
        let mut out = self.clone();
        for value in out.row.values_mut() {
            let (kept, agency) = split_agency(value);
            let text = kept
                .into_iter()
                // 紹介会社の案内のひとかたまりにある行だけを除く。ほかの欄の同じ言葉は、お客様の説明かもしれない。
                .filter(|l| agency.is_empty() || !agency_aside(l, own.as_deref()))
                .map(|l| {
                    let l = KIND.replace(l, "$1$2");
                    ASIDE.replace_all(&l, aside).into_owned()
                })
                .collect::<Vec<_>>()
                .join("\n");
            if !agency.is_empty() {
                *value = text.trim().to_owned();
            } else if value.contains("紹介") {
                *value = text;
            }
        }
        out.direct = Some(Direct {
            referred: self.placement() || !lines.is_empty(),
            agencies,
        });
        out
    }
    /// 媒体の案を作る元。直接の募集として載せる媒体（[`Medium::placement`] が無い）では、整えた写しを使う。
    fn for_medium(&self, m: &Medium) -> Self {
        match m.placement {
            Some(_) => self.clone(),
            None => self.as_direct(),
        }
    }
    pub fn get(&self, column: &str) -> &str {
        self.row.get(column).map(|v| v.trim()).unwrap_or("")
    }
    /// 「列名：値」の本文。求人チェックの点検（`listing_salary_check` など）と数字の照合に使う。
    pub fn body(&self) -> String {
        HRHACKER_COLUMNS
            .iter()
            .filter(|c| !self.get(c).is_empty())
            .map(|c| format!("{c}：{}", self.get(c)))
            .collect::<Vec<_>>()
            .join("\n")
    }
    /// 仕事情報補足・自由項目のうち、見出しに `words` のどれかがあるものの中身。
    /// 見出しが項目の名前だけでないとき（「休日（夏季のみ）」など）は、見出しも残す。
    fn titled(&self, words: &[&str]) -> String {
        self.free_items()
            .into_iter()
            .filter(|(title, _)| words.iter().any(|w| title.contains(w)))
            .map(|(title, text)| {
                if PLAIN_TITLES.contains(&plain(&title).as_str()) {
                    text
                } else {
                    format!("{title}\n{text}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
    /// 見出しと中身の組（仕事情報補足 1〜4、自由項目 1〜4 の順。中身が空のものは除く）。
    fn free_items(&self) -> Vec<(String, String)> {
        ["仕事情報補足", "自由項目"]
            .iter()
            .flat_map(|p| (1..=4).map(move |n| (p, n)))
            .map(|(p, n)| {
                (
                    self.get(&format!("{p}{n}のタイトル")).to_owned(),
                    self.own(&format!("{p}{n}の内容")),
                )
            })
            .filter(|(_, text)| !blank_text(text))
            .collect()
    }
    /// 働くときの雇用形態。「職業紹介（正社員）」は、かっこの中を読む。
    fn employment(&self) -> &str {
        let kind = self.get("雇用形態");
        kind.strip_prefix("職業紹介")
            .and_then(|v| v.strip_prefix(['（', '(']))
            .and_then(|v| v.strip_suffix(['）', ')']))
            .map_or(kind, str::trim)
    }
    /// 職業紹介の求人か。AirWork のほかは、転載先でも職業紹介として載せる（2026-12-24 オーナー決定）。
    /// 雇用形態の欄だけで決める。欄が「正社員」などで案内の文だけがある求人は、どちらか分からないので
    /// [`agency_note`](Self::agency_note) で人に聞く。
    fn placement(&self) -> bool {
        self.direct.is_none() && self.get("雇用形態").contains("職業紹介")
    }
    /// 職業紹介の求人であることと、応募を受け付ける紹介会社の文。元の求人の案内の行をそのまま使う。
    /// 職業紹介の文は、言い回しが違っても 1 つだけ書く。無い求人には、雇用形態の欄から言える 1 文を書く。
    /// 職業紹介でなければ空。
    fn placement_text(&self) -> String {
        if !self.placement() {
            return String::new();
        }
        let mut out: Vec<String> = Vec::new();
        let mut notices: Vec<String> = Vec::new();
        for line in self.agency_lines() {
            let line = line.trim().trim_matches(['「', '」']).to_owned();
            if line.contains("で応募受付") {
                if !out.iter().any(|l| plain(l) == plain(&line)) {
                    out.push(line);
                }
            } else if line.contains("事業者が") {
                // 文の後ろだけが残った行（「依頼を受け行う職業紹介求人です」）は使わない。
                notices.push(line);
            }
        }
        let notice = notices
            .iter()
            .find(|l| l.contains("職業紹介求人"))
            .or(notices.first())
            .cloned()
            .unwrap_or_else(|| "※本求人は職業紹介求人です。".into());
        out.push(notice);
        out.join("\n")
    }
    /// [`placement_text`](Self::placement_text) に、設定にある許可番号を足したもの。許可番号を書く媒体で使う。
    /// 元の求人の紹介会社が、設定の番号の会社だと確かめられるときだけ足す。
    fn placement_text_with_permit(&self) -> String {
        let permit = self
            .permit
            .as_ref()
            .filter(|p| self.placement_agency().is_some_and(|name| p.is_for(&name)))
            .map_or(String::new(), |p| {
                format!("紹介会社の許可番号：{}", p.number)
            });
        match self.placement_text() {
            text if text.is_empty() => text,
            text => join(&[text, permit], "\n"),
        }
    }
    /// 「株式会社○○で応募受付」に書いてある紹介会社の名前。1 つに決まるときだけ。
    fn placement_agency(&self) -> Option<String> {
        if !self.placement() {
            return None;
        }
        let lines = self.agency_lines();
        match agency_names(lines.iter().map(String::as_str)).as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        }
    }
    /// 元の列にある、職業紹介・応募受付の案内の行。途中で改行された文は 1 行にする。
    fn agency_lines(&self) -> Vec<String> {
        HRHACKER_COLUMNS
            .iter()
            .filter(|c| **c != "雇用形態" && !NOT_CONDITIONS.contains(c))
            .flat_map(|c| split_agency(self.get(c)).1)
            .collect()
    }
    /// 媒体の雇用形態の値を決める。職業紹介の求人は、かっこの中の雇用形態を使う。
    fn employment_made(&self, pick: impl Fn(&str) -> Option<&'static str>, ask: &str) -> Made {
        let agency = self.agency_note();
        match (pick(self.employment()), agency) {
            (Some(value), Some(note)) => Made::check(value, note),
            (Some(value), None) => Made::new(value),
            (None, note) => Made::blank(join(
                &[
                    format!("元の求人は「{}」です。{ask}", self.get("雇用形態")),
                    note.unwrap_or_default(),
                ],
                "",
            )),
        }
    }
    /// 直接の雇用でない求人と、職業紹介かどうか分からない求人（雇用形態の欄は「正社員」などで、
    /// 職業紹介の案内の文がある）なら、載せてよいかの確かめと、案内の文をどうしたか。
    fn agency_note(&self) -> Option<String> {
        let kind = self.get("雇用形態");
        let texts: Vec<&str> = HRHACKER_COLUMNS
            .iter()
            .filter(|c| **c != "雇用形態" && !NOT_CONDITIONS.contains(c))
            .map(|c| self.get(c))
            .collect();
        let (kept, agency): (Vec<_>, Vec<_>) = texts.iter().map(|t| split_agency(t)).unzip();
        let removed = agency.iter().any(|l| !l.is_empty());
        // 行の一部だけ・途中で改行された案内は、除くと文が壊れるので残し、残っていることを知らせる。
        let left = kept.iter().flatten().find(|l| {
            ["職業紹介求人", "職業紹介事業者が"]
                .iter()
                .any(|w| l.contains(w))
        });
        let ask = if self.placement() {
            return None;
        } else if kind.contains("派遣") {
            format!("元の求人の雇用形態は「{kind}」です。この媒体に派遣の求人を載せてよいかと、派遣元の会社の名前・派遣で働くことが書いてあるかを確かめてください。")
        } else if ["委託", "請負"].iter().any(|w| kind.contains(w)) {
            format!("元の求人の雇用形態は「{kind}」です。雇用ではない募集を、この媒体に求人として載せてよいか確かめてください。")
        } else if self.direct.is_some() {
            // 直接の募集として載せる媒体では、そうしてよいかは決まっている。
            return None;
        } else if removed || left.is_some() {
            format!("元の求人の雇用形態は「{kind}」ですが、職業紹介の求人という案内があります。この媒体に会社の直接の募集として載せてよいか確かめてください。")
        } else {
            return None;
        };
        let removed = if removed {
            "職業紹介と応募受付の案内の行は写していません。職業紹介として載せるときは書き足してください。"
        } else {
            ""
        };
        let left = left.map_or(String::new(), |l| {
            format!(
                "職業紹介の案内の文が本文に残っています：「{}」",
                l.trim().chars().take(60).collect::<String>()
            )
        });
        Some(format!("{ask}{removed}{left}"))
    }
    /// 元の列の文。職業紹介・応募受付の案内の行は除く。職業紹介の求人では [`placement_text`](Self::placement_text) で
    /// 決まった場所に 1 度だけ書き、そうでなければ [`agency_note`](Self::agency_note) で知らせる。
    fn own(&self, column: &str) -> String {
        split_agency(self.get(column))
            .0
            .join("\n")
            .trim()
            .to_owned()
    }
    /// 「契約期間：…」と書いてある内容。書き方が 2 通り以上あれば、どちらも返す。
    fn contract(&self) -> Option<Made> {
        let found = self.labeled(&["契約期間", "雇用期間", "契約期間の定め", "雇用期間の定め"]);
        let value = found.first()?.clone();
        let text: String = value.nfkc().collect();
        let kind = self.employment();
        let bare = plain(&value);
        // 「期間の定めなし（…）」「無期雇用」。
        let endless = [
            "期間の定めなし",
            "期間の定め無し",
            "期間の定めはありません",
            "定めなし",
            "定め無し",
            "無期",
            "なし",
            "無し",
        ]
        .iter()
        .any(|w| bare.starts_with(w));
        let odd = text.contains("試用") || kind == "正社員" && !endless;
        static LENGTH: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"[0-9一二三四五六七八九十半][ 　]*(?:[かケヶヵカ箇ヶ]月|年|日|週)|[0-9]月|まで|年度",
            )
            .expect("regex")
        });
        static RENEWAL: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(r"契約(?:の)?更新|更新制度|(?:毎|ごと|おき)に?(?:契約)?(?:を)?更新")
                .expect("regex")
        });
        Some(if odd {
            // 試用期間の長さを書いてしまった求人がある。契約の期間としては写さない。
            Made::blank(format!(
                "元の求人の雇用形態は「{kind}」、契約の期間は「{}」です。試用期間のことではないかを確かめて、契約の期間を入れてください。",
                found.join("／")
            ))
        } else if !endless && !LENGTH.is_match(&text) {
            Made::blank(format!(
                "元の求人の契約の期間は「{}」で、長さが書かれていません。いつまでの契約かを確かめて入れてください。",
                found.join("／")
            ))
        } else if let Some(line) = (endless && kind != "正社員")
            .then(|| self.line_with(&RENEWAL, &["契約期間", "雇用期間"]))
            .flatten()
        {
            Made::check(
                value,
                format!("契約の期間は「{text}」ですが、ほかの項目に「{line}」とあります。どちらが正しいか確かめてください。"),
            )
        } else if found.len() > 1 {
            Made::check(
                found.join("\n"),
                "元の求人に、契約の期間の書き方が 2 つ以上あります。正しいものだけを残してください。",
            )
        } else if text.contains("または") || text.contains("(正社員)") && kind != "正社員"
        {
            Made::check(
                value,
                format!("元の求人の雇用形態は「{kind}」、契約の期間は「{text}」です。合っているか確かめてください。"),
            )
        } else {
            Made::new(value)
        })
    }
    /// 条件の文の中で、決まりに当たる最初の行。`skip` の言葉がある行は見ない。
    fn line_with(&self, pattern: &regex::Regex, skip: &[&str]) -> Option<String> {
        self.units().iter().find_map(|(_, text)| {
            text.lines()
                .find(|l| pattern.is_match(l) && !skip.iter().any(|w| l.contains(w)))
                .map(|l| l.trim().to_owned())
        })
    }
    /// 会社概要などに「会社名：…」と書いてある名前。1 つに決まるときだけ。
    /// 見出しが無いときは、会社の紹介の始まりの「株式会社○○」「株式会社○○は、…」から取り、確かめてもらう。
    fn company(&self) -> Option<Made> {
        match self
            .labeled(&["会社名", "社名", "企業名", "商号", "法人名"])
            .as_slice()
        {
            [one] => {
                static READING: LazyLock<regex::Regex> = LazyLock::new(|| {
                    regex::Regex::new(r"[(][A-Za-z0-9ァ-ヶー.,&'・ ]+[)]").expect("regex")
                });
                let one = one.trim_start_matches(['：', ':', ' ', '　']);
                let text: String = one.nfkc().collect();
                return Some(
                    if ["非公開", "未公開", "匿名"]
                        .iter()
                        .any(|w| text.contains(w))
                    {
                        Made::blank(format!(
                            "元の求人の会社名は「{one}」です。載せる会社の名前を入れてください。"
                        ))
                    } else if READING.replace_all(&text, "").contains(['(', ':', '\n']) {
                        // かっこの中が読みがなや英語の名前でない（営業所・紹介元・親会社など）。
                        Made::check(
                        one,
                        "会社名に、名前ではない説明が付いています。会社の名前だけにするか確かめてください。",
                    )
                    } else {
                        Made::new(one)
                    },
                );
            }
            [] => {}
            _ => return None,
        }
        static LABEL: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(
                r"^[【＜<〈■◆●・\s]*(?:会社名|社名|企業名|名称|商号|事業所名)[】＞>〉]?[\s　：:]*(.*)$",
            )
            .expect("regex")
        });
        static NAME: LazyLock<regex::Regex> = LazyLock::new(|| {
            let part = r"[^\s　、。,，:：/／「」『』【】<>＜＞〈〉（）()]{0,25}";
            regex::Regex::new(&format!(
                r"^(?:私たち|当社)?[【＜<〈■◆●・\s]*({part}?[ 　]?(?:株式会社|有限会社|合同会社)[ 　]?{part}?)(?:は、.*|[】＞>〉]?について[】＞>〉]?|[】＞>〉]?\s*(?:[（(].*[）)])?[】＞>〉]?)$"
            ))
            .expect("regex")
        });
        let mut found: Vec<String> = Vec::new();
        for (title, text) in self.other_items().iter().filter(|(t, _)| {
            ["会社", "企業"].iter().any(|w| t.contains(w))
                && !["取引", "グループ", "関連", "提携", "顧客"]
                    .iter()
                    .any(|w| t.contains(w))
        }) {
            let mut lines = text
                .lines()
                .map(str::trim)
                .filter(|l| l.contains(char::is_alphanumeric))
                .peekable();
            let labeled = lines.clone().enumerate().find_map(|(i, l)| {
                let value = LABEL.captures(l)?.get(1)?.as_str().trim().to_owned();
                if value.is_empty() {
                    lines.clone().nth(i + 1).map(str::to_owned)
                } else {
                    Some(value)
                }
            });
            // 紹介の始まり。名前だけの行か「○○は、」で始まる文で、後ろに別の言葉が続くだけの行は使わない。
            let start = [title.as_str(), lines.peek().copied().unwrap_or("")]
                .into_iter()
                .find_map(|l| {
                    let name = NAME.captures(l)?[1]
                        .trim()
                        .trim_end_matches("について")
                        .to_owned();
                    (name.chars().count() > 4).then_some(name)
                });
            let is_name = |v: &String| ["会社", "法人", "組合"].iter().any(|w| v.contains(w));
            for name in labeled.filter(is_name).or(start) {
                if !found.iter().any(|v| plain(v) == plain(&name)) {
                    found.push(name);
                }
            }
        }
        match found.as_slice() {
            [one] => Some(Made::check(
                one.clone(),
                "会社の紹介の文から会社名を取っています。合っているか確かめてください。",
            )),
            _ => None,
        }
    }
    /// 「見出し：中身」の行の中身（同じものは 1 つ）。中身が次の行の「（…）」に続くときは、それも含める。
    fn labeled(&self, labels: &[&str]) -> Vec<String> {
        // 見出しの付いた項目（見出し「契約期間」、中身「3ヶ月」）も、同じ書き方とみなす。
        let mut out: Vec<String> = Vec::new();
        for (title, text) in self.other_items() {
            let text = text.trim().to_owned();
            if labels.contains(&plain(&title).as_str())
                && !text.is_empty()
                && !text.lines().any(|l| l.contains(['：', ':']))
                && !out.iter().any(|v| plain(v) == plain(&text))
            {
                out.push(text);
            }
        }
        for (_, text) in self.units() {
            let mut lines = text.lines().peekable();
            while let Some(line) = lines.next() {
                let Some((label, value)) = line.split_once(['：', ':']) else {
                    continue;
                };
                let label = plain(label);
                let label = label.trim_start_matches(|c: char| !c.is_alphanumeric());
                if !labels.contains(&label) {
                    continue;
                }
                let mut value = value.trim().to_owned();
                while let Some(next) = lines.next_if(|l| l.trim_start().starts_with(['（', '('])) {
                    value = join(&[value, next.into()], "\n");
                }
                if !value.is_empty() && !out.iter().any(|v| plain(v) == plain(&value)) {
                    out.push(value);
                }
            }
        }
        out
    }
    /// 募集する人数（「3」→「3名」）。
    fn people(&self) -> String {
        let people = self.get("採用予定人数");
        if number(people).is_some() {
            format!("{people}名")
        } else {
            people.to_owned()
        }
    }
    /// 専用の欄が少ない媒体の仕事内容。補足・メリットを、見出しを付けて続ける。
    fn work_with_items(&self) -> String {
        let mut parts = vec![self.own("仕事内容")];
        parts.extend(self.other_items().into_iter().map(|(title, text)| {
            let title = if title.is_empty() { "補足" } else { &title };
            format!("【{title}】\n{text}")
        }));
        if !self.get("メリット").is_empty() {
            parts.push(format!("【メリット】\n{}", self.get("メリット")));
        }
        join(&parts, "\n\n")
    }
    /// 求人の条件が書かれている文を、項目ごとに分けたもの（列名, 文）。
    /// 補足は見出しと中身で 1 つ。見出しが項目の名前だけのときは中身だけ。
    fn units(&self) -> Vec<(&str, String)> {
        let free = |c: &str| c.starts_with("仕事情報補足") || c.starts_with("自由項目");
        HRHACKER_COLUMNS
            .iter()
            .filter(|c| !free(c) && !NOT_CONDITIONS.contains(c) && !self.get(c).is_empty())
            .map(|c| (*c, self.get(c).to_owned()))
            .chain(self.free_items().into_iter().map(|(title, text)| {
                let title = Some(title).filter(|t| !PLAIN_TITLES.contains(&plain(t).as_str()));
                ("補足", join(&[title.unwrap_or_default(), text], "\n"))
            }))
            .collect()
    }
    fn holidays(&self) -> String {
        self.titled(HOLIDAY)
    }
    fn welfare(&self) -> String {
        self.titled(WELFARE)
    }
    /// 休日・福利厚生のどちらでもない補足（会社の特徴・1 日の流れなど）。
    fn other_items(&self) -> Vec<(String, String)> {
        self.free_items()
            .into_iter()
            .filter(|(t, _)| !HOLIDAY.iter().chain(WELFARE).any(|w| t.contains(w)))
            .collect()
    }
    /// 給与の形態・下限・上限・固定残業代・補足を、値を変えずに並べた文。
    fn salary_text(&self) -> String {
        let (lo, hi) = (self.get("基本給与 最小"), self.get("基本給与 最大"));
        let yen = super::copy_display::money;
        let amount = match (lo, hi) {
            ("", "") => String::new(),
            (lo, "") => format!("{}〜", yen(lo)),
            ("", hi) => format!("〜{}", yen(hi)),
            (lo, hi) if lo == hi => yen(lo),
            (lo, hi) => format!("{}〜{}", yen(lo), yen(hi)),
        };
        let mut out = Vec::new();
        if !amount.is_empty() {
            out.push(
                format!("{} {amount}", self.get("給与形態"))
                    .trim()
                    .to_owned(),
            );
        }
        out.push(self.overtime_text(""));
        for n in 1..=3 {
            let condition = self.get(&format!("条件付き給与{n} 条件"));
            let night = self.get(&format!("条件付き給与{n} 深夜帯"));
            let (lo, hi) = (
                self.get(&format!("条件付き給与{n} 最小給与")),
                self.get(&format!("条件付き給与{n} 最大給与")),
            );
            if [condition, night, lo, hi].iter().all(|v| v.is_empty()) {
                continue;
            }
            let range = [lo, hi]
                .iter()
                .filter(|v| !v.is_empty())
                .map(|v| yen(v))
                .collect::<Vec<_>>()
                .join("〜");
            let night = if night.is_empty() {
                String::new()
            } else {
                format!("（深夜帯：{night}）")
            };
            out.push(join(&[format!("{condition}{night}"), range], "："));
        }
        out.push(self.get("給与補足").to_owned());
        join(&out, "\n")
    }
    /// 固定残業代の文。数字だけでない値（「約3万円」など）も、書いてあるとおりに残す。0 は「無い」なので書かない。
    fn overtime_text(&self, prefix: &str) -> String {
        let (pay, hours) = (
            self.get(&format!("{prefix}固定残業代")),
            self.get(&format!("{prefix}想定残業時間")),
        );
        let written = |v: &str| !v.is_empty() && number(v) != Some(0);
        let hours_text = if number(hours).is_some() {
            format!("{hours}時間")
        } else {
            hours.to_owned()
        };
        match (written(pay), written(hours)) {
            (true, true) => format!(
                "{prefix}固定残業代：{}（{hours_text}分）",
                super::copy_display::money(pay)
            ),
            (true, false) => format!("{prefix}固定残業代：{}", super::copy_display::money(pay)),
            (false, true) => format!("{prefix}想定残業時間：{hours_text}"),
            (false, false) => String::new(),
        }
    }
    /// 試用・研修の条件を、値を変えずに並べた文。番号だけの値（意味を確かめられない）は [`left_out`] で出す。
    fn trial_text(&self) -> String {
        const P: &str = "試用・研修期の";
        let mut out = vec![self.get("試用・研修の詳細情報").to_owned()];
        let line = |label: &str, column: &str| {
            let v = self.get(column);
            if v.is_empty() || number(v).is_some() {
                String::new()
            } else {
                format!("{label}：{v}")
            }
        };
        out.push(line("試用・研修時の雇用条件", "試用・研修時の雇用条件"));
        out.push(line("試用・研修期の雇用形態", "試用・研修期の雇用形態"));
        let pay = |column: &str| self.get(&format!("{P}{column}"));
        let (kind, lo, hi) = (
            pay("給与のタイプ"),
            pay("基本給与 最小"),
            pay("基本給与 最大"),
        );
        let yen = super::copy_display::money;
        let amount = match (lo, hi) {
            ("", "") => String::new(),
            (lo, "") => format!("{}〜", yen(lo)),
            ("", hi) => format!("〜{}", yen(hi)),
            (lo, hi) if lo == hi => yen(lo),
            (lo, hi) => format!("{}〜{}", yen(lo), yen(hi)),
        };
        let kind = if number(kind).is_some() {
            self.trial_pay_kind()
        } else {
            kind
        };
        let salary = join(&[kind.to_owned(), amount], " ");
        if !salary.is_empty() {
            out.push(format!("試用・研修期の給与：{salary}"));
        }
        out.push(self.overtime_text(P));
        join(&out, "\n")
    }
    /// 試用・研修期の給与の種類の番号（1 時給・2 日給・3 月給）。番号の一覧は公開されていないので、
    /// 額の桁も合うときだけ読む。
    fn trial_pay_kind(&self) -> &'static str {
        let kind = number(self.get("試用・研修期の給与のタイプ"));
        match (kind, number(self.get("試用・研修期の基本給与 最小"))) {
            (Some(1), Some(800..=5_000)) => "時給",
            (Some(2), Some(5_001..=50_000)) => "日給",
            (Some(3), Some(100_000..=1_500_000)) => "月給",
            _ => "",
        }
    }
    /// 試用・研修の列が空のときに、ほかの項目に「試用期間：…」と書いてある内容。
    fn trial_elsewhere(&self) -> String {
        self.labeled(&["試用期間", "試用研修期間", "試用研修"])
            .join("\n")
    }
    /// 試用・研修の列に、はっきり「なし」とだけ書いてあるか。ほかの項目に、試用のことや期間のある研修が
    /// 書いてあれば食い違うので「なし」としない。`strict` は、研修に触れているだけでも「なし」としない。
    fn trial_none(&self, strict: bool) -> bool {
        static NONE: LazyLock<regex::Regex> = LazyLock::new(|| {
            regex::Regex::new(concat!(
                r"^(?:試用(?:期間)?(?:研修)?(?:期間)?(?:の?有無)?[:は]?)?",
                r"(?:なし|無し|無|無い|ありません|設けていません|設けておりません)(?:です)?$"
            ))
            .expect("regex")
        });
        static TRAINING: LazyLock<regex::Regex> = LazyLock::new(|| {
            const SPAN: &str =
                r"(?:[\d一二三四五六七八九十数半]\s*(?:日|週|か|ヶ|カ|ヵ|箇|ケ|月|年|時間)|期間)";
            regex::Regex::new(&format!("研修中|{SPAN}.*研修|研修.*{SPAN}")).expect("regex")
        });
        let none = |line: &str| NONE.is_match(&plain(line));
        let (flag, own) = (self.get("試用・研修の有無"), self.trial_text());
        let said = if flag.is_empty() {
            !own.is_empty()
        } else {
            none(flag)
        };
        said && own.lines().all(none)
            && !self
                .units()
                .into_iter()
                .filter(|(column, _)| !column.starts_with("試用・研修"))
                .any(|(_, text)| {
                    let text: String = text.nfkc().collect();
                    let trial = text.contains("試用");
                    text.lines().filter(|l| !none(l)).any(|l| {
                        trial && (l.contains("試用") || limited(l))
                            || l.contains("研修") && (strict || TRAINING.is_match(l))
                    })
                })
    }
    /// 専用の欄の無い媒体に書く試用・研修の文。元がはっきり「なし」なら「なし」と写す。
    fn trial_or_none(&self) -> String {
        let text = self.trial_text();
        if !text.is_empty() {
            text
        } else if self.trial_none(false) {
            "なし".into()
        } else {
            self.trial_elsewhere()
        }
    }
    fn smoking_text(&self) -> String {
        let (rule, note) = (
            self.get("受動喫煙対策"),
            self.get("受動喫煙についての補足情報"),
        );
        // 同じ文が 2 つの列に入っている求人がある。
        let note = if plain(note) == plain(rule) { "" } else { note };
        join(&[rule.into(), note.into()], "　")
    }
    /// 番地まで書かれていそうか（「見本町1丁目」までは番地とみなさない）。
    fn has_lot(&self) -> bool {
        static CHOME: LazyLock<regex::Regex> =
            LazyLock::new(|| regex::Regex::new(r"\d+\s*丁目").expect("regex"));
        let address: String = self.address.nfkc().collect();
        CHOME
            .replace_all(&address, "")
            .contains(|c: char| c.is_ascii_digit())
    }
    /// 勤務地。番地が無ければ確かめてもらう。
    fn place_made(&self) -> Made {
        if self.place().is_empty() {
            Made::blank("元の求人に勤務地がありません。")
        } else if self.has_lot() {
            Made::new(self.place())
        } else {
            Made::check(self.place(), NO_LOT)
        }
    }
    fn place(&self) -> String {
        if self.address.is_empty() {
            format!("{}{}", self.prefecture, self.city)
        } else {
            self.address.clone()
        }
    }
    fn access(&self) -> String {
        join(
            &[
                self.get("最寄り駅").to_owned(),
                self.get("通勤経路").to_owned(),
            ],
            "\n",
        )
    }
}
/// 中身の無い項目（空・「-」だけ）。
fn blank_text(text: &str) -> bool {
    !text.contains(char::is_alphanumeric) || plain(text) == "ー"
}
/// 元の媒体での応募受付・職業紹介の案内の行か。
fn agency_line(line: &str) -> bool {
    static AGENCY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^「?本?求人?は、?職業紹介事業者が.*(?:職業紹介|紹介案件)",
            r"|^「?株式会社.{1,30}で応募受付」?$",
            // 文の後ろだけが残った行。
            r"|^(?:雇用主の)?依頼を受けて?行う職業紹介求人です」?$"
        ))
        .expect("regex")
    });
    AGENCY.is_match(&plain(line))
}
/// 応募受付・職業紹介の案内と同じ欄にある、紹介会社の側の行か。`own` はお客様の会社の名前（[`plain`] で比べる形）。
/// 「当社は採用コンサルタント会社として…求人を出稿しております」のような自己紹介は、立場と、求人を出していることの
/// 両方が書かれているときだけ。「雇用主：○○株式会社」は、名前だけの行で、お客様の会社の名前と食い違わないときだけ。
fn agency_aside(line: &str, own: Option<&str>) -> bool {
    static INTRO: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(?:当社|弊社|私たち|私ども|当方)は、?.{0,20}(?:採用コンサル|採用支援|採用代行|求人広告|求人代理)",
            r".{0,20}(?:として|で|であり)、?.{0,40}(?:求人|募集).{0,10}(?:出稿|掲載|代行|代理)",
            r"[^、]{0,12}(?:ます|です)$"
        ))
        .expect("regex")
    });
    static EMPLOYER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^雇用主:((?:株式会社|有限会社|合同会社)[^、,:()]{1,30}|[^、,:()]{1,30}(?:株式会社|有限会社|合同会社))$",
        )
        .expect("regex")
    });
    // 2 文以上ある行は、お客様の言葉が混ざることがあるので消さない。
    let one = !line.trim().trim_end_matches('。').contains('。');
    let line = plain(line);
    one && INTRO.is_match(&line)
        || EMPLOYER
            .captures(&line)
            .is_some_and(|m| own.is_none_or(|own| own == &m[1]))
}
/// 文を、案内の行を除いた行と、案内の行に分ける。「…職業紹介事業者が」で改行された案内は、
/// 次の行とつないで案内になるときだけ、1 つの案内として除く。
fn split_agency(text: &str) -> (Vec<&str>, Vec<String>) {
    let (mut kept, mut agency) = (Vec::new(), Vec::new());
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let whole = lines
            .peek()
            .filter(|_| plain(line).ends_with("職業紹介事業者が"))
            .map(|next| format!("{}{}", line.trim_end(), next.trim_start()))
            .filter(|whole| agency_line(whole));
        if let Some(whole) = whole {
            lines.next();
            agency.push(whole);
        } else if agency_line(line) {
            agency.push(line.to_owned());
        } else {
            kept.push(line);
        }
    }
    (kept, agency)
}
/// 「株式会社○○で応募受付」「紹介会社の名前：○○」に書いてある紹介会社の名前。書き方の違いだけのものは 1 つにする。
fn agency_names<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    static NAME: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(株式会社.{1,30})で応募受付|紹介会社の名前\s*[：:]\s*(\S.*)")
            .expect("regex")
    });
    let mut names: Vec<String> = Vec::new();
    for line in lines {
        let Some(found) = NAME.captures(line) else {
            continue;
        };
        let name = found.get(1).or(found.get(2)).map_or("", |m| m.as_str());
        if !names.iter().any(|n| plain(n) == plain(name)) {
            names.push(name.trim().to_owned());
        }
    }
    names
}
/// 直接の募集として載せる媒体の 1 つの欄に、職業紹介の言葉・紹介会社の名前が残っていないか。
/// 残っていれば、書き換えずに文を見せて止める。お客様の事業としての言葉（「人材紹介業」など）とも読めるものは、
/// 止めずに確かめてもらう（直すものが無いことがあるため）。
fn direct_checks(source: &Source, value: &str) -> Vec<Check> {
    static LEFT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"職業紹介(?:求|事業者が|の求人|で応募|として|[(・]\s*(?:正社員|契約社員|派遣社員|パート|アルバイト))",
            r"|[(]職業紹介[)・]|求人?は、?(?:有料)?職業紹介|紹介案件|紹介会社|紹介(?:先|元)(?:企業|会社)?\s*:",
            r"|(?:株式会社|有限会社|合同会社).{0,30}で応募受付"
        ))
        .expect("regex")
    });
    // よその会社の求人を出している側の文。元が職業紹介の求人なら、お客様の言葉ではない。
    static POSTER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?:求人|募集)(?:広告|情報)?(?:を|の)?\s*(?:出稿|代理掲載|代行掲載|掲載代行)",
            r"|(?:当社|弊社|私たち|私ども|当方).{0,40}(?:採用コンサル|採用支援|採用代行|求人広告|求人代理)",
            r".{0,60}(?:求人|募集).{0,15}(?:掲載|代行|代理|代わ|預か|紹介)"
        ))
        .expect("regex")
    });
    static MAYBE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"職業紹介|人材紹介|[0-9]{2}\s*-\s*ユ\s*-\s*[0-9]{6}|雇用主",
            r"|(?:採用|求人|募集|掲載)企業|採用コンサル|採用支援|採用代行|求人代理"
        ))
        .expect("regex")
    });
    let Some(direct) = &source.direct else {
        return Vec::new();
    };
    // 「株式会社」を省いた書き方にも気づく。短い名前は、ほかの言葉に当たるので省かない。
    fn short(name: &str) -> &str {
        let rest = name
            .trim_start_matches("株式会社")
            .trim_end_matches("株式会社");
        if rest.chars().count() >= 4 {
            rest
        } else {
            name
        }
    }
    let quote = |line: &str| line.trim().chars().take(80).collect::<String>();
    let mut out = Vec::new();
    for line in value.lines() {
        let text: String = line.nfkc().collect();
        let named = direct
            .agencies
            .iter()
            .any(|name| plain(line).contains(short(&plain(name))));
        if named || LEFT.is_match(&text) || direct.referred && POSTER.is_match(&text) {
            out.push(Check {
                text: format!("お客様の直接の募集として載せるので、職業紹介の言葉や、紹介会社の名前・立場の文は書けません。人が直してください：「{}」", quote(line)),
                stop: true,
            });
        } else if direct.referred && MAYBE.is_match(&text) {
            out.push(Check {
                text: format!("お客様の事業の説明か、紹介会社の立場の文の残りかを確かめてください。残りなら消すか、お客様の言葉に直してください：「{}」", quote(line)),
                stop: false,
            });
        }
    }
    out
}
/// 許可番号を書く媒体で、紹介会社の名前と許可番号が書かれ、設定と合っているか。合わなければ止める。
fn permit_checks(source: &Source, text: &str) -> Vec<Check> {
    let mut out = Vec::new();
    let mut add = |stop: bool, text: String| out.push(Check { text, stop });
    let names = agency_names(text.lines());
    let numbers: Vec<String> = text
        .lines()
        .filter_map(|l| l.split_once("紹介会社の許可番号"))
        .filter_map(|(_, v)| permit_number(v.trim_start_matches(['：', ':', ' ', '　'])))
        .collect();
    let permit = source.permit.as_ref();
    // 書いてある会社が 1 つに決まるとき、設定の番号の会社か。
    let same = match (names.as_slice(), permit) {
        ([one], Some(p)) => Some(p.is_for(one)),
        _ => None,
    };
    match names.len() {
        0 => add(
            true,
            "紹介会社の名前が書かれていません。「紹介会社の名前：」に続けて、人が入れてください。"
                .into(),
        ),
        1 => {}
        _ => add(
            true,
            "紹介会社の名前が 2 つ以上あります。1 つだけ残してください。".into(),
        ),
    }
    if numbers.is_empty() {
        let why = match (permit, same) {
            (None, _) => "紹介会社の許可番号が、元の求人にも設定にもありません。",
            (_, Some(true)) => "紹介会社の許可番号が書かれていません。",
            (_, Some(false)) => "設定にある許可番号は別の会社のものなので、入れていません。",
            (_, None) => "紹介会社が決まらないので、設定にある許可番号を入れていません。",
        };
        add(
            true,
            format!("{why}「紹介会社の許可番号：00-ユ-000000」の形で、人が入れてください。"),
        );
    }
    if let Some(p) = permit {
        for number in &numbers {
            match same {
                Some(true) if *number != p.number => add(true, format!("紹介会社の許可番号が、いまの設定（{}）と違います。正しい番号に直してください。", p.number)),
                Some(false) if *number == p.number => add(true, "この許可番号は、設定では別の会社のものです。書いてある紹介会社の番号を確かめて直してください。".into()),
                _ => {}
            }
        }
    }
    if source.permit_changed {
        let now = permit.map_or("なし".into(), |p| format!("{} {}", p.company, p.number));
        add(false, format!("この案を作ったあとに、許可番号の設定が変わりました（いまの設定：{now}）。書いてある紹介会社の名前と許可番号を確かめてください。"));
    }
    out
}
const NO_LOT: &str = "番地までの住所がありません。勤務地を確かめてください。";
/// 項目の名前と同じ意味しか持たない見出し。
const PLAIN_TITLES: &[&str] = &[
    "休日",
    "休暇",
    "休日休暇",
    "福利厚生",
    "待遇",
    "待遇福利厚生",
    "福利厚生待遇",
    "手当",
    "諸手当",
    "保険",
    "社会保険",
    "加入保険",
];
/// 比べるために、字の幅・空白・記号・行頭の印の違いをならす。
fn plain(value: &str) -> String {
    value
        .nfkc()
        .filter(|c| !c.is_whitespace() && !"・･■□●○◆◇◎★☆▼▽▪•※*＊【】[]〈〉<>《》。".contains(*c))
        .collect()
}
/// 条件・例外・対象を限る言葉が 1 つでもあるか。あれば、その項目の文から選択肢を決めない。
/// 聞かなくてよいものまで聞くことはあるが、条件を落として「あり」にすることを防ぐ。
fn limited(text: &str) -> bool {
    static WORDS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"条件|要件|例外|但|ただ|除く|除き|除外|を除|免除|のみ|限|だけ|対象|該当|場合|一部|原則|基本的|",
            r"以上|以下|以内|以外|未満|未加入|超|最大|最低|最長|まで|から|より|",
            r"なし|無し|無い|無く|ない|ません|不可|不要|別途|別に|異な|変わ|相談|規定|規程|基準|準ず|準じ|による|によっ|応じ|",
            r"試用|研修|期間|時間|週\s*\d|\d\s*日|か月|ヶ月|カ月|ヵ月|箇月|年目|入社|後|予定|希望|必要|",
            r"勤務|法定|正社員|契約|パート|アルバイト|フルタイム|常勤|の方|加入|適用|詳細|詳しく|※|\*|\(|\)|\[|\]|〔|注"
        ))
        .expect("regex")
    });
    WORDS.is_match(&text.nfkc().collect::<String>())
}
const HOLIDAY: &[&str] = &["休日", "休暇"];
const WELFARE: &[&str] = &["福利厚生", "待遇", "手当", "保険"];

fn join(parts: &[String], sep: &str) -> String {
    parts
        .iter()
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(sep)
}
/// 「250,000」「２５００００」→ 250000。数字だけでなければ None。
fn number(value: &str) -> Option<i64> {
    let v: String = value.nfkc().filter(|c| *c != ',').collect();
    let v = v.trim().trim_end_matches('円');
    (!v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .then(|| v.parse().ok())
        .flatten()
}

/// 項目の種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "TransferKind")]
pub enum Kind {
    /// 元の求人から写す事実。AI に書き換えさせない。
    Fact,
    /// 求人の文章。長すぎるときだけ短くできる。
    Text,
    /// 元の求人に無く、人が決める項目。
    Choice,
}
/// 必須か。`Yes` は、媒体の必須の項目と、募集のときに法律で必ず書く項目。空のままでは確認済みにできない。
/// 公式の資料で確かめられない媒体は `Unknown`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "TransferNeed")]
pub enum Need {
    Yes,
    No,
    Unknown,
}
/// 確かめてほしい理由。`stop` は、人が承知していても直すまで確認済みにできないもの。
struct Check {
    text: String,
    stop: bool,
}
/// 元の求人から作った値と、確かめてほしい理由。
#[derive(Default)]
struct Made {
    value: String,
    reason: Option<String>,
    /// 元の求人から写した値ではなく、候補として入れた値のときの根拠。
    basis: Option<Basis>,
}
impl Made {
    fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            reason: None,
            basis: None,
        }
    }
    /// 候補。人が確かめるまで済んだことにしない。
    fn candidate(value: impl Into<String>, basis: Basis) -> Self {
        Self {
            value: value.into(),
            reason: Some(basis.check()),
            basis: Some(basis),
        }
    }
    /// 空欄にして理由を出す。
    fn blank(reason: impl Into<String>) -> Self {
        Self::check("", reason)
    }
    fn check(value: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            reason: Some(reason.into()),
            basis: None,
        }
    }
    /// 値があればそのまま、空なら理由を出す。
    fn or_blank(value: impl Into<String>, reason: impl Into<String>) -> Self {
        let value = value.into();
        if value.is_empty() {
            Self::blank(reason)
        } else {
            Self::new(value)
        }
    }
}
type Make = Box<dyn Fn(&Source) -> Made + Send + Sync>;
/// 媒体の入力項目 1 つ。
struct Field {
    /// 媒体の中で重ならない名前（ファイルの列の内部名）。
    key: &'static str,
    label: &'static str,
    group: &'static str,
    kind: Kind,
    /// 元の求人のどこから写すか（画面に出す）。
    from: &'static str,
    need: Need,
    max: Option<usize>,
    /// 選べる値（値, 表示名）。空なら自由に書ける。
    options: Vec<(&'static str, &'static str)>,
    make: Make,
}
impl Field {
    fn new(
        group: &'static str,
        key: &'static str,
        label: &'static str,
        kind: Kind,
        from: &'static str,
        make: impl Fn(&Source) -> Made + Send + Sync + 'static,
    ) -> Self {
        Self {
            key,
            label,
            group,
            kind,
            from,
            need: Need::Unknown,
            max: None,
            options: Vec::new(),
            make: Box::new(make),
        }
    }
    fn need(mut self, need: Need) -> Self {
        self.need = need;
        self
    }
    fn max(mut self, max: usize) -> Self {
        self.max = Some(max);
        self
    }
    fn options(mut self, options: &[(&'static str, &'static str)]) -> Self {
        self.options = options.to_vec();
        self
    }
}

/// 募集のときに必ず書く内容。どの媒体も [`Medium::writes`] で、1 つ残らず書く場所を決める。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Must {
    Work,
    Scope,
    Employment,
    Contract,
    Trial,
    Place,
    Hours,
    Break,
    Overtime,
    Holiday,
    Pay,
    Insurance,
    Smoking,
    Company,
}
const MUST_WRITE: [Must; 14] = [
    Must::Work,
    Must::Scope,
    Must::Employment,
    Must::Contract,
    Must::Trial,
    Must::Place,
    Must::Hours,
    Must::Break,
    Must::Overtime,
    Must::Holiday,
    Must::Pay,
    Must::Insurance,
    Must::Smoking,
    Must::Company,
];
/// 必ず書く内容を、その媒体のどこに書くか。
enum Where {
    /// それだけを書く欄がある。どの欄も空にできない。
    Fields(&'static [&'static str]),
    /// 専用の欄が無い。並べた欄のどれかの文に書く（書かれていなければ 1 つ目の欄に出す）。
    Text(&'static [&'static str]),
    /// 媒体の側で決まる・ほかの決まりで見ている（理由）。
    Elsewhere(#[allow(dead_code)] &'static str),
}
impl Must {
    /// (画面に出す名前, 文の中で書いてあるとみなす言葉)。
    fn words(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Must::Work => ("仕事内容", &["仕事内容"]),
            Must::Scope => (
                "業務と就業場所の「変更の範囲」",
                &["変更の範囲", "変更範囲"],
            ),
            Must::Employment => ("雇用形態", &["雇用形態"]),
            Must::Contract => (
                "契約の期間（定めの有無、定めがあれば期間と更新）",
                &[
                    "契約期間",
                    "雇用期間",
                    "契約の期間",
                    "期間の定め",
                    "無期",
                    "有期",
                ],
            ),
            Must::Trial => (
                "試用期間（無いときは「試用期間なし」）",
                &["試用", "研修期間"],
            ),
            Must::Place => ("勤務地", &["勤務地", "就業場所"]),
            Must::Hours => ("勤務時間", &["勤務時間", "就業時間"]),
            Must::Break => ("休憩時間", &["休憩"]),
            Must::Overtime => ("残業の有無", &["残業", "時間外"]),
            Must::Holiday => ("休日", &["休日", "休暇", "週休"]),
            Must::Pay => ("給与", &["給与"]),
            Must::Insurance => (
                "加入する保険",
                &[
                    "社会保険",
                    "社保",
                    "各種保険",
                    "健康保険",
                    "厚生年金",
                    "雇用保険",
                    "労災",
                ],
            ),
            Must::Smoking => ("受動喫煙対策", &["喫煙", "禁煙"]),
            Must::Company => ("募集する会社の名前", &["会社名"]),
        }
    }
    /// `text` に書いてあるか。
    fn written(self, text: &str) -> bool {
        match self {
            Must::Smoking => smoking_written(text),
            _ => self.words().1.iter().any(|w| text.contains(w)),
        }
    }
    /// 直すまで進ませないか。休憩と残業は書き方が多く、言葉だけでは「無い」と言い切れないので、人が見れば進める。
    /// 契約の期間は、正社員なら「定めなし」が多いので同じ扱いにする（AirWork の決まりとそろえる）。
    fn stops(self, source: &Source) -> bool {
        match self {
            Must::Break | Must::Overtime => false,
            Must::Contract => source.employment() != "正社員",
            _ => true,
        }
    }
}
/// 受動喫煙の対策の記載と読める文があるか。「受動喫煙対策：」のように見出しを付けて書いてあるか、
/// 禁煙・分煙・喫煙所の有無を言い切っているとき。「喫煙所の清掃」のような仕事の文は数えない。
fn smoking_written(text: &str) -> bool {
    static LABELED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"受動喫煙(?:防止|対策|措置|事項|の|に関する|について|有無|状況|内容|補足|情報)*",
            r"[ \t]*[】\]:][ \t]*\n?[ \t]*[^\s【]"
        ))
        .expect("regex")
    });
    static MEASURE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?:屋内|屋外|敷地内|施設内|店内|店舗内|館内|社内|建物内|構内|事業所内|職場|オフィス内?|車内|全面|全館|全席|完全|原則)",
            r"(?:は|も)?(?:すべて|全て|全面|原則|完全)?禁煙(?:[^席外]|$)",
            r"|^[\s・■●○◆◇※-]*(?:禁煙|分煙)(?:です|あり|実施)?\s*(?:$|[(、,/])",
            r"|(?:屋内|店内|館内|社内|施設内|完全|空間)分煙",
            r"|喫煙(?:所|室|専用室|可能室|スペース|ブース|コーナー|場所|エリア)(?:は|が|を)?",
            r"(?:屋外に|屋内に|別途)?(?:あり|有り|有(?:$|[)、,])|ございます|設置(?:$|[)、,]|済|して|あり)|設けて|完備|なし|無し|ない|ございません)",
            r"|(?:屋内|屋外|店内|館内|社内|敷地内|施設内)(?:は|での)?喫煙(?:可|不可|OK|できます|できません)",
            r"|受動喫煙(?:防止|対策|措置|の)*(?:を|は)?(?:あり|有り|なし|無し|実施|講じ|行って|しています)"
        ))
        .expect("regex")
    });
    /// 仕事やサービスの文に出てくる言葉。見出しが無く、これがある文は、対策の記載と言い切れない。
    const WORK: &[&str] = &[
        "清掃",
        "掃除",
        "片付",
        "片づけ",
        "回収",
        "交換",
        "補充",
        "巡回",
        "見回",
        "点検",
        "管理業務",
        "工事",
        "施工",
        "取付",
        "取り付け",
        "営業",
        "販売",
        "提案",
        "案内",
        "接客",
        "指導",
        "支援",
        "サポート",
        "業務",
        "作業",
        "担当",
        "仕事",
    ];
    let text: String = text.nfkc().collect();
    LABELED.is_match(&text)
        || text
            .split(['\n', '。'])
            .any(|line| MEASURE.is_match(line) && !WORK.iter().any(|w| line.contains(w)))
}
/// 職業紹介として載せるときに、その媒体のどこに書くか。
struct Placement {
    /// 空にできない欄（紹介の印・紹介会社の名前など）。
    fields: &'static [&'static str],
    /// 職業紹介の求人であることを書く欄。
    text: &'static str,
    /// 紹介会社の許可番号も `text` に書く。媒体の側に出る（アカウントの設定・サイトの表示）なら false。
    permit: bool,
}
/// 空のままにできない欄。
fn must_fields(m: &Medium, source: &Source) -> BTreeSet<&'static str> {
    let placement = m
        .placement
        .as_ref()
        .filter(|_| source.placement())
        .map(|p| p.fields);
    MUST_WRITE
        .into_iter()
        .filter(|must| must.stops(source))
        .filter_map(|must| match (m.writes)(must) {
            Where::Fields(keys) => Some(keys),
            _ => None,
        })
        .chain(placement)
        .flatten()
        .copied()
        .collect()
}
/// 必ず書く内容のうち、書かれていないもの（出す欄, 理由）。専用の欄の空欄は [`field_checks`] と、その欄の理由で出る。
fn missing(m: &Medium, source: &Source, values: &Row) -> Vec<(&'static str, Check)> {
    let get = |key: &str| values.get(key).map(|v| v.trim()).unwrap_or("");
    let mut placement = Vec::new();
    if let Some(p) = m.placement.as_ref().filter(|_| source.placement()) {
        let text = get(p.text);
        // 会社の紹介の「職業紹介の許可番号あり」などを、書いたことにしない。行ごとに見る。
        let written = |line: &str| {
            ["本求人は職業紹介", "職業紹介求人", "職業紹介の求人"]
                .iter()
                .any(|w| line.contains(w))
                || (line.contains("職業紹介") && agency_line(line))
        };
        if !text.lines().any(written) {
            placement.push((
                p.text,
                Check {
                    text:
                        "元の求人は職業紹介の求人です。職業紹介の求人であることを書いてください。"
                            .into(),
                    stop: true,
                },
            ));
        }
        if p.permit {
            placement.extend(permit_checks(source, text).into_iter().map(|c| (p.text, c)));
        }
    }
    MUST_WRITE
        .into_iter()
        .filter_map(|must| {
            let (label, _) = must.words();
            let stop = must.stops(source);
            let key = match (m.writes)(must) {
                Where::Fields(_) | Where::Elsewhere(_) => return None,
                Where::Text(keys) => {
                    if keys.iter().any(|k| must.written(get(k))) {
                        return None;
                    }
                    keys[0]
                }
            };
            let text = if stop {
                format!("{label}が書かれていません。募集のときに必ず書く内容です。確かめて書いてください。")
            } else {
                format!("{label}が見当たりません。募集のときに書く内容です。書いてあるかを確かめてください。")
            };
            Some((key, Check { text, stop }))
        })
        .chain(placement)
        .collect()
}
/// Excel の 1 つの欄に入る字の数。
const CELL_MAX: usize = 32_767;
/// すべて文字として書いた Excel（「01」が数字の 1 に、「=」で始まる文が式にならない）。
fn xlsx(rows: &[Vec<&str>]) -> anyhow::Result<Vec<u8>> {
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("Sheet1")?;
    for (r, row) in rows.iter().enumerate() {
        for (c, value) in row.iter().enumerate().filter(|(_, v)| !v.is_empty()) {
            sheet.write_string(r as u32, c as u16, *value)?;
        }
    }
    Ok(book.save_to_buffer()?)
}

/// 書き出すファイル。
pub struct File {
    pub name: String,
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}
/// 媒体の定義。媒体を足すときは、これを 1 つ作って [`MEDIA`] に並べる。
struct Medium {
    id: &'static str,
    name: &'static str,
    /// 画面に出す注意（その媒体で確かめられていないことなど）。
    notes: &'static [&'static str],
    fields: fn() -> Vec<Field>,
    /// その媒体だけの決まり。問題があれば理由を返す。直すまで確認済みにできない。
    rules: fn(&Field, &str, &Source) -> Vec<String>,
    /// 項目どうしの決まり（値の組 → (項目, 理由)）。直すまで確認済みにできない。
    cross: fn(&Row) -> Vec<(&'static str, String)>,
    /// 募集のときに必ず書く内容（[`Must`]）を、この媒体のどこに書くか。
    writes: fn(Must) -> Where,
    /// 職業紹介の求人を載せるときに書く場所。
    /// 職業紹介の求人の載せ方。None の媒体では、お客様の直接の募集として載せる。
    placement: Option<Placement>,
    /// この媒体の項目に写すか、読めないときに理由へ元の値を添える列（給与・試用・補足の見出しの列は除く）。
    /// ここに無い列に値があれば「写していない元の項目」として出す（[`left_out`]）。
    covers: &'static [&'static str],
    /// 休日・福利厚生でない補足を、何個まで写すか。
    other_items: usize,
    /// 元の求人から写せない項目の候補を、元の求人の文から作る（[`candidate`]）。無ければ None。
    guess: fn(&Source, &str) -> Option<Made>,
    /// 同じ顧客の前の案から、人が決めた値を引き継ぐ条件。
    same: fn(&str) -> candidate::Same,
    /// 引き継いだ値（項目, 値）と一緒に引き継ぐ項目。
    follow: fn(&str, &str) -> Vec<&'static str>,
    /// 転載先の顧客のアカウントを決める必要があるか。
    account: bool,
    /// (形式, ボタンの名前)。
    files: &'static [(&'static str, &'static str)],
    export: fn(&str, &Row) -> anyhow::Result<File>,
}
const MEDIA: [&Medium; 4] = [
    &aidem::MEDIUM,
    &airwork::MEDIUM,
    &jmty::MEDIUM,
    &rikurozi::MEDIUM,
];

fn medium(id: &str) -> Option<&'static Medium> {
    MEDIA.iter().copied().find(|m| m.id == id)
}
/// 媒体の (id, 名前)。画面の並びの順。
pub fn media() -> Vec<(&'static str, &'static str)> {
    MEDIA.iter().map(|m| (m.id, m.name)).collect()
}

/// 転載先の顧客のアカウント。パスワードは持たない。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(rename = "TransferAccount")]
pub struct Account {
    pub client_code: String,
    pub login_id: String,
    /// ログイン ID をどう決めたか、または決められなかった理由。
    pub login_note: String,
}
/// 元の求人がどの顧客のものかの根拠。人は打たず、確認のときに HubSpot から読む。
/// 元の求人と AirWork の求人を同じ求人として結び付けるものではない（別の顧客の画面に入れないための照合に使う）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(rename = "TransferCustomer")]
pub struct Customer {
    pub company_id: String,
    /// その会社の AirWork のアカウントと求人番号。ログイン ID 順・求人番号は重なりなしの文字の順。
    pub airwork: Vec<CustomerAccount>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(rename = "TransferCustomerAccount")]
pub struct CustomerAccount {
    pub login_id: String,
    pub job_ids: Vec<String>,
}
/// 人の確認の記録。中身・アカウント・要確認のどれかが変わったら無効。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(rename = "TransferConfirmation")]
pub struct Confirmation {
    pub by: String,
    pub at: String,
    /// 確認した中身の指紋（[`content_hash`]）。
    pub content_hash: String,
}
/// 確認が効く日数。過ぎたら確認し直す（元の求人が変わる・終わるため）。転載作業の部品と同じ。
pub const CONFIRM_DAYS: i64 = 7;
/// 転載作業の部品（recruit-media-pipeline の `scripts/tensai_post/handoff.py`）が受け取る形の名前。
pub const HANDOFF_FORMAT: &str = "tensai-handoff/2";

/// Python の `json.dumps(…, ensure_ascii=False)` と同じ文字列にする（区切りは `, `。物は使わない）。
fn python_json(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(python_json).collect();
            format!("[{}]", items.join(", "))
        }
        other => other.to_string(),
    }
}
/// 確認した中身の指紋。`handoff.py` の `content_hash` と同じ計算（変えるときは両方を変える）。
pub fn content_hash(draft: &TransferDraft, customer: &Customer, by: &str, at: &str) -> String {
    let account = draft.account.clone().unwrap_or_default();
    let values: BTreeMap<&str, &str> = draft
        .fields
        .iter()
        .filter(|f| !f.value.is_empty())
        .map(|f| (f.key.as_str(), f.value.as_str()))
        .collect();
    let checks: Vec<(&str, &str)> = draft
        .fields
        .iter()
        .flat_map(|f| f.checks.iter().map(|c| (f.key.as_str(), c.as_str())))
        .collect();
    let accounts: Vec<(&str, &[String])> = customer
        .airwork
        .iter()
        .map(|a| (a.login_id.as_str(), a.job_ids.as_slice()))
        .collect();
    let text = python_json(&json!([
        HANDOFF_FORMAT,
        draft.medium,
        account.client_code,
        account.login_id,
        draft.source_listing_id,
        values.into_iter().collect::<Vec<_>>(),
        customer.company_id,
        accounts,
        checks,
        draft.source_findings,
        by,
        at
    ]));
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
/// 確認から [`CONFIRM_DAYS`] 日を過ぎたか。読めない日時は過ぎたものとする。
pub fn confirmation_expired(at: &str, now: chrono::DateTime<chrono::Utc>) -> bool {
    chrono::DateTime::parse_from_rfc3339(at).map_or(true, |at| {
        now.signed_duration_since(at) > chrono::Duration::days(CONFIRM_DAYS)
    })
}
pub fn needs_account(medium_id: &str) -> bool {
    medium(medium_id).is_some_and(|m| m.account)
}

/// 案の 1 項目（画面の契約）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct TransferField {
    pub key: String,
    pub label: String,
    pub group: String,
    pub kind: Kind,
    pub from: String,
    pub need: Need,
    pub max_chars: Option<u32>,
    pub options: Vec<(String, String)>,
    pub value: String,
    /// 元の求人から写した値。人が直したかを見る。候補のときは空。
    pub original: String,
    /// 候補として入れた値のときの根拠。人が変えたら null。
    pub basis: Option<Basis>,
    /// 直し方の案（1 文）。無ければ空。
    pub advice: String,
    /// 確かめてほしい理由。1 つでもあれば「要確認」。
    pub checks: Vec<String>,
    /// `checks` のうち、直すまで確認済みにできないもの。残りは人が見たと印を付ければ確認できる。
    pub stops: Vec<String>,
}
/// 媒体 1 つ分の案（画面の契約）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct TransferDraft {
    pub medium: String,
    pub medium_name: String,
    pub notes: Vec<String>,
    pub files: Vec<(String, String)>,
    /// どの求人から作ったか。
    pub source_listing_id: String,
    pub source_hrh_id: String,
    pub source_name: String,
    /// 元の求人について確かめること（写していない元の項目と、求人チェックと同じ点検）。
    pub source_findings: Vec<String>,
    pub fields: Vec<TransferField>,
    /// 転載先のアカウント。要らない媒体は null。
    pub account: Option<Account>,
    /// アカウントで確かめてほしいこと。
    pub account_checks: Vec<String>,
    /// いまの中身に対する人の確認。まだ・確認のあとに変わったときは null。
    pub confirmation: Option<Confirmation>,
    /// 確認が古くなり、確認し直しが要る。
    pub confirmation_expired: bool,
    /// 確認したときに読んだ、元の求人の顧客の根拠。確認が無ければ null。
    pub source_customer: Option<Customer>,
    pub created_by: String,
    pub created_at: String,
    pub updated_by: String,
    pub updated_at: String,
}

/// 元の求人から写した最初の値。
pub fn initial_values(medium_id: &str, source: &Source) -> Option<Row> {
    let m = medium(medium_id)?;
    let source = &source.for_medium(m);
    Some(
        (m.fields)()
            .iter()
            .map(|f| (f.key.to_owned(), candidate::made(m, f, source).value))
            .collect(),
    )
}
/// 知らない項目を捨てずに断る（画面と媒体の定義のずれに気付くため）。
pub fn known_keys(medium_id: &str, values: &Row) -> bool {
    let Some(m) = medium(medium_id) else {
        return false;
    };
    let keys: BTreeSet<&str> = (m.fields)().iter().map(|f| f.key).collect();
    values.keys().all(|k| keys.contains(k.as_str()))
}
/// 値を検査して案の項目にする。
pub fn review(
    medium_id: &str,
    source: &Source,
    values: &Row,
    ng: &NgRules,
) -> Option<Vec<TransferField>> {
    let m = medium(medium_id)?;
    let outdated = m.placement.is_none() && source.placement() && !source.airwork_direct;
    let source = &source.for_medium(m);
    let body = source.body();
    // 元の求人の数字に、求人票の住所と、設定の許可番号の数字を足したもの。人が直した文の数字の照合に使う。
    let facts = format!(
        "{body}\n{}\n{}",
        source.place(),
        source.permit.as_ref().map_or("", |p| p.number.as_str())
    );
    let cross = (m.cross)(values);
    let mut absent = missing(m, source, values);
    let required = must_fields(m, source);
    let fields = (m.fields)();
    // ほかの欄に年齢の指摘がある案では、「年齢で絞る文は見つかりません」をまとめて確かめない。
    let age_elsewhere = fields.iter().any(|f| {
        f.options.is_empty()
            && f.key != "age_limit_reason"
            && values.get(f.key).is_some_and(|v| mentions_age(v, ng))
    });
    Some(
        fields
            .iter()
            .map(|f| {
                let need = if required.contains(f.key) {
                    Need::Yes
                } else {
                    f.need
                };
                let value = values.get(f.key).cloned().unwrap_or_default();
                let mut made = candidate::made(m, f, source);
                // 人が候補を消す・変えた欄は、候補の無い空欄として確かめる（元の求人に書いてある値ではないため）。
                if made.basis.is_some() && made.value != value {
                    made = (f.make)(source);
                }
                if f.key == "age_limit" && age_elsewhere {
                    if let Some(basis) = made.basis.take_if(|b| !b.weak) {
                        made = Made::candidate(
                            made.value,
                            Basis {
                                weak: true,
                                ask: "ただし、ほかの欄に年齢の指摘があります。その文が応募を絞るものでないかを確かめてください。".into(),
                                ..basis
                            },
                        );
                    }
                }
                let mut checks = field_checks(m, f, need, &made, &value, source, &facts, ng);
                for (_, reason) in cross.iter().filter(|(key, _)| *key == f.key) {
                    checks.push(Check {
                        text: reason.clone(),
                        stop: true,
                    });
                }
                checks.extend(direct_checks(source, &value));
                if outdated && f.key == "job_type" {
                    checks.push(Check {
                        text: "AirWork は、お客様の直接の募集として載せることになりました。この案は、職業紹介の求人として作ったものなので使えません。「元の求人から作り直す」を押してください。".into(),
                        stop: true,
                    });
                }
                while let Some(i) = absent.iter().position(|(key, _)| *key == f.key) {
                    checks.push(absent.remove(i).1);
                }
                let stops: BTreeSet<String> = checks
                    .iter()
                    .filter(|c| c.stop)
                    .map(|c| c.text.clone())
                    .collect();
                let mut seen = BTreeSet::new();
                let checks: Vec<String> = checks
                    .into_iter()
                    .map(|c| c.text)
                    .filter(|t| seen.insert(t.clone()))
                    .collect();
                TransferField {
                    key: f.key.into(),
                    label: f.label.into(),
                    group: f.group.into(),
                    kind: f.kind,
                    from: f.from.into(),
                    need,
                    max_chars: f.max.map(|n| n as u32),
                    options: f
                        .options
                        .iter()
                        .map(|(v, l)| ((*v).into(), (*l).into()))
                        .collect(),
                    // 候補は、元の求人から写した値ではない。
                    original: if made.basis.is_some() { String::new() } else { made.value },
                    basis: made.basis,
                    advice: advice(&value, &checks, ng),
                    value,
                    stops: checks
                        .iter()
                        .filter(|c| stops.contains(*c))
                        .cloned()
                        .collect(),
                    checks,
                }
            })
            .collect(),
    )
}
fn field_checks(
    m: &Medium,
    f: &Field,
    need: Need,
    made: &Made,
    value: &str,
    source: &Source,
    facts: &str,
    ng: &NgRules,
) -> Vec<Check> {
    let mut out = Vec::new();
    let mut add = |stop: bool, text: String| out.push(Check { text, stop });
    let untouched = value == made.value;
    let empty = value.trim().is_empty();
    // 必ず書く項目の空欄は、理由が何であっても直すまで進ませない。
    let missing = empty && need == Need::Yes;
    if untouched {
        if let Some(reason) = &made.reason {
            add(missing, reason.clone());
        }
    }
    if empty {
        if missing && (!untouched || made.reason.is_none()) {
            add(true, "必ず書く項目が空です。".into());
        }
        if !untouched {
            add(false, "元の求人にある値を空にしています。".into());
        }
        return out;
    }
    if !f.options.is_empty() && !f.options.iter().any(|(v, _)| *v == value) {
        add(true, "選べる値ではありません。".into());
    }
    if let Some(max) = f.max {
        let n = value.chars().count();
        if n > max {
            add(true, format!("{max}字までのところ、{n}字あります。"));
        }
    }
    if value.contains("#ERROR!") || value.contains('\u{fffd}') {
        add(
            true,
            "元の求人の値が壊れています。元の求人を確かめてください。".into(),
        );
    }
    if !untouched && !made.value.is_empty() {
        add(
            false,
            if f.kind == Kind::Text {
                "元の求人の文から変えています。元の文と見比べてください。".into()
            } else {
                "元の求人から写した値を変えています。".into()
            },
        );
    }
    if f.options.is_empty() {
        // ほかの媒体に向けた文と、記号が「?」に変わった所。直すかは人が決める。
        for (what, line) in odd_lines(value) {
            add(false, format!("{what}：「{line}」"));
        }
        // 会社概要の電話番号など。連絡先の項目そのものは 1 行なので当たらない。
        if m.id != "jmty" && !f.label.contains("応募") {
            let lines = contact_lines(value);
            if !lines.is_empty() {
                add(
                    false,
                    format!(
                        "本文に会社の連絡先が入っています。載せてよいか、消すかを確かめてください：「{}」",
                        lines.join("／")
                    ),
                );
            }
        }
        // 辞書に無い、応募を性別で限る書き方。性別の割合や「女性も活躍中」は当たらない。
        if let Some(line) = value.lines().find(|l| GENDER.is_match(l)) {
            add(
                false,
                format!(
                    "応募を性別で限る書き方に読めます。性別で応募を絞ると、法令や媒体の基準で載せられないことがあります。直すか確かめてください：「{}」",
                    line.trim().chars().take(60).collect::<String>()
                ),
            );
        }
        // 辞書に無い、年齢や家族の状況・国籍などで応募できる人を絞る書き方。
        let mut age = false;
        for (what, line) in narrowing_lines(value) {
            age |= what == CALLS_AGE;
            add(false, format!("{what}直すか確かめてください：「{line}」"));
        }
        // 「使えない表現」の言葉は変えない。転載作業の部品（recruit-media-pipeline の
        // scripts/tensai_post/check.py の NG_CHECK）が、この言葉のある要確認を見て登録を止めている。
        let banned = ng.detect(&without_allowed(value));
        // 国籍で絞る書き方は、辞書の「国籍」と同じく止める。
        if !banned.iter().any(|v| v.major == "国籍") {
            if let Some(m) = nationality_limit(value) {
                add(true, format!("求人に使えない表現：{m}"));
            }
        }
        for v in banned {
            // 「シニア歓迎」は、年齢を挙げて呼びかけるほかの文と同じく、聞くだけにする。「シニア限定」は止める。
            if v.major == "シニア" && v.minor != "限定" {
                if !std::mem::replace(&mut age, true) {
                    add(
                        false,
                        format!("{CALLS_AGE}直すか確かめてください：「{}」", v.matched),
                    );
                }
                continue;
            }
            add(true, format!("求人に使えない表現：{}", v.matched));
        }
        if !untouched {
            if f.kind != Kind::Choice {
                let numbers = validate::find_unsupported_numbers(facts, value);
                if !numbers.is_empty() {
                    add(false, format!("元の求人に無い数字：{}", numbers.join("、")));
                }
            }
            if !made.value.is_empty() {
                for note in change_notes(&made.value, value) {
                    add(false, note);
                }
            }
        }
    }
    for reason in (m.rules)(f, value, source) {
        add(true, reason);
    }
    out
}
/// 年齢の指摘（使えない表現・呼びかけの書き方）が出る文か。
fn mentions_age(value: &str, ng: &NgRules) -> bool {
    narrowing_lines(value)
        .iter()
        .any(|(what, _)| *what == CALLS_AGE)
        || ng
            .detect(&without_allowed(value))
            .iter()
            .any(|v| v.reason == "年齢差別")
}
/// 直し方の案。使えない表現の種類ごとに 1 つ。言い換えの文は作らず、どう直すかだけを言う。
fn advice(value: &str, checks: &[String], ng: &NgRules) -> String {
    if !checks.iter().any(|c| c.starts_with("求人に使えない表現")) {
        return String::new();
    }
    let mut out: Vec<&str> = Vec::new();
    let found = ng.detect(&without_allowed(value));
    if checks
        .iter()
        .any(|c| c.contains("日本人") || c.contains("外国"))
    {
        out.push("国籍の条件を消し、要る日本語の力（例：日常会話ができる方）を書きます。");
    }
    for v in &found {
        let text = match (v.reason.as_str(), v.major.as_str()) {
            (_, "シニア") if v.minor != "限定" => continue,
            ("年齢差別", _) => "年齢の部分を消します。定年が理由なら「64歳以下の方（定年が65歳のため）」のように理由を続けて書きます。",
            ("性別差別表現", _) => "性別や家庭での立場の言葉を消し、どなたでも応募できる書き方にします。",
            ("心身差別", _) => "人の性質の言葉を、仕事でしてほしいこと（例：「明るい方」→「お客様にあいさつができる方」）に書き換えます。",
            ("出身・居住地制限", _) => "住んでいる所や国籍の条件を消し、通い方や要る日本語の力で書きます。",
            ("固有名詞", _) => "ほかの会社やサービスの名前を消し、一般の言葉で書きます。",
            (_, "入社祝い金/入社定着金/入職祝い金") => "祝い金の行を消します。",
            _ => "その言葉を消すか、一般の言葉に書き換えます。",
        };
        if !out.contains(&text) {
            out.push(text);
        }
    }
    out.join("")
}
const CALLS_AGE: &str = "年齢を挙げて応募を呼びかける書き方に見えます。年齢で応募を絞ると、法令や媒体の基準で載せられないことがあります。";
const LIMITS_WHO: &str = "応募できる人を絞る書き方に見えます。家族の状況や立場などで応募を絞ると、媒体の基準で載せられないことがあります。";
/// 「日本人の方のみ」「外国人不可」のように、応募を国籍で絞る書き方。
fn nationality_limit(value: &str) -> Option<String> {
    static NATION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?:日本人|外国人|外国の方)[^。、,!！?？・／/｜|\n]{0,12}?(?:限定|のみ|に限|だけ|不可|お断り|NG|応募(?:は)?でき(?:ません|ない))",
            r"|日本人(?:の方|スタッフ)?を?(?:募集|希望|求む)"
        ))
        .expect("regex")
    });
    let text: String = value.nfkc().collect();
    NATION.find(&text).map(|m| m.as_str().to_owned())
}
/// 手当・寮の対象の話か（「住宅手当（独身者のみ）」「寮は単身者のみ」）。応募の条件ではない。
/// 同じ行に手当の言葉があるだけ（「主婦（夫）限定／交通費支給」）では当たらない。
fn about_benefit(line: &str, at: usize) -> bool {
    static BENEFIT: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"手当|寮|社宅|住宅|家賃|補助|支給").expect("regex"));
    let (mut from, mut depth) = (0, 0i32);
    for (i, c) in line[..at].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            '/' | '、' | '。' | ' ' | '・' | '!' | '|' | '】' | '」' if depth == 0 => {
                from = i + c.len_utf8();
            }
            _ => {}
        }
    }
    let before = &line[from..at];
    let rest = line[at..].split(')').next().unwrap_or("");
    BENEFIT.is_match(before)
        && (depth > 0 || before.ends_with(['は', ':', 'の', '※']))
        && !["応募", "募集"].iter().any(|w| rest.contains(w))
}
/// 応募できる人を年齢・家族の状況・性別・国籍で絞ると読める書き方 (掲載前の検査が使う。転載案と同じ決まり)。
/// `shown` は、もう年齢・性別の指摘に出した言葉。年齢の書き方は、その言葉だけのものなら重ねない。
/// 性別は、同じ欄に年齢の指摘があっても必ず出す (指摘に出る言葉は 1 つだけで、「30代」の陰に隠れるため)
pub(crate) fn applicant_limits(value: &str, shown: Option<&str>) -> Vec<String> {
    // 出した言葉を文字でない印に置き換えて、それでも残る年齢の書き方だけを見る
    const SHOWN: &str = "\u{E000}";
    let shown = shown.filter(|w| !w.is_empty()).unwrap_or(SHOWN);
    let rest = value.replace(shown, SHOWN);
    let ages = narrowing_lines(&rest)
        .into_iter()
        .filter(|(what, _)| *what == CALLS_AGE)
        .map(|(what, line)| (what, line.replace(SHOWN, shown)));
    let others = narrowing_lines(value)
        .into_iter()
        .filter(|(what, _)| *what != CALLS_AGE);
    let mut out: Vec<String> = ages
        .chain(others)
        .map(|(what, line)| format!("{what}「{line}」"))
        .collect();
    if let Some(m) = GENDER.find(value) {
        out.push(format!(
            "応募を性別で限る書き方に読めます。「{}」",
            m.as_str()
        ));
    }
    if let Some(m) = nationality_limit(value) {
        out.push(format!("応募を国籍で限る書き方に読めます。「{m}」"));
    }
    out
}
/// 応募できる人を、年齢や家族の状況などで絞ると読める行（種類ごとに 1 行目だけ）。
/// 載せてよいかは媒体の基準によるので、止めずに人に聞く。「主婦（夫）歓迎」「20代が活躍中」は当たらない。
fn narrowing_lines(value: &str) -> Vec<(&'static str, String)> {
    static AGE: LazyLock<regex::Regex> = LazyLock::new(|| {
        const WHO: &str = r"(?:[1-7]0代|若い(?:方|人|世代|力)|若手|若年層?|中高年|シニア)";
        regex::Regex::new(&format!(
            r"{WHO}[^。!！?？／/｜|」\n]{{0,40}}?(?:歓迎|優遇|募集|限定|のみ|に限|おすすめ|オススメ|お勧め|ぴったり|最適|目指したい|始めたい|迎え|求め|採用|希望|欲しい|ほしい|育てた|育てる)"
        ))
        .expect("regex")
    });
    static WHO: LazyLock<regex::Regex> = LazyLock::new(|| {
        const WHO: &str = concat!(
            r"(?:主婦|主夫|ママ|パパ|シングルマザー|シングルファザー|母子家庭|父子家庭|学生|フリーター|独身|未婚|既婚|単身|子育て中",
            r"|お?子(?:さん|様|さま)?の?(?:いる|いない)|扶養内)"
        );
        regex::Regex::new(&format!(
            concat!(
                r"{who}[^。、,!！?？・／/｜|\n]{{0,12}}?(?:限定|のみ|に限|だけ|不可|お断り|NG|応募(?:は)?でき(?:ません|ない))",
                r"|対象外の独身|独身者(?:$|[。!！]|を|歓迎|優遇|希望|募集)",
                r"|(?:ない|元気な|明るい|若い|できる|働ける)(?:女性|男性)(?:の方)?(?:$|[。!！」)）]|を|歓迎|優遇|希望)"
            ),
            who = WHO
        ))
        .expect("regex")
    });
    // 「20代が活躍中」「30代を迎える人」「若手社員の育成」は、応募できる人の話ではない。
    static NOT_LIMIT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"活躍(?:中|して)|在籍|応援|幅広|代を迎える|社員の|代の所長")
            .expect("regex")
    });
    let first = |pattern: &regex::Regex, benefit: bool| {
        value.lines().find_map(|l| {
            let text: String = l.nfkc().collect();
            let hit = NOT_LIMIT.split(&text).any(|part| {
                pattern
                    .find_iter(part)
                    .any(|m| !(benefit && about_benefit(part, m.start())))
            });
            hit.then(|| l.trim().chars().take(60).collect::<String>())
        })
    };
    [
        (CALLS_AGE, first(&AGE, false)),
        (LIMITS_WHO, first(&WHO, true)),
    ]
    .into_iter()
    .filter_map(|(what, line)| Some((what, line?)))
    .collect()
}
static GENDER: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(concat!(
        r"(?:男性|女性|男子|女子)(?:の方)?(?:のみ|限定|に限)",
        r"|(?:男性|女性|男子|女子)(?:スタッフ|社員|ドライバー|作業員|の方)?(?:を)?(?:募集|急募|大募集|求む)"
    ))
    .expect("regex")
});
/// 何行もある本文の中の、電話・FAX 番号とメールアドレスの行。
fn contact_lines(value: &str) -> Vec<String> {
    static CONTACT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)(?:^|[^\d-])0\d{1,4}[-(]\d{1,4}[-)]\d{3,4}(?:$|[^\d-])|(?:^|[^\d])0\d{9,10}(?:$|[^\d])",
            r"|\(0\d{1,4}\)[ ]?\d{1,4}[- ]\d{3,4}",
            r"|(?:tel|fax|電話)[^\d\n]{0,8}0\d+|[\w.+-]+@[\w-]+\.[\w.]+"
        ))
        .expect("regex")
    });
    if !value.trim().contains('\n') {
        return Vec::new();
    }
    value
        .lines()
        .filter(|l| {
            let l: String = l.nfkc().collect();
            // 「－」「ー」「‐」で区切った番号もある。
            CONTACT.is_match(&l.replace(['−', 'ー', '‐', '–', '―'], "-"))
        })
        .map(|l| l.trim().chars().take(60).collect())
        .collect()
}
/// ほかの媒体に向けた文と、読めなくなった記号のある行（種類ごとに 1 行目だけ）。
fn odd_lines(value: &str) -> Vec<(&'static str, String)> {
    static OTHER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)indeed|「応募する」ボタン|応募ボタン").expect("regex")
    });
    static BROKEN: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?:^|[（(「])\s*\?[ 　]*[^\s?）)」]").expect("regex"));
    let first = |r: &regex::Regex| {
        let line = value.lines().find(|l| r.is_match(l))?;
        Some(line.trim().chars().take(60).collect::<String>())
    };
    [
        (
            "元の媒体に向けた文があります。この媒体に合うか確かめてください",
            &*OTHER,
        ),
        (
            "記号が「?」に変わっています。直すか消してください",
            &*BROKEN,
        ),
    ]
    .into_iter()
    .filter_map(|(what, r)| Some((what, first(r)?)))
    .collect()
}
/// 行を「／」「、」「。」と空白で区切る。かっこの中では区切らず、かっこは前の区切りに続ける。
fn clauses(line: &str) -> Vec<&str> {
    let (mut out, mut from, mut depth) = (Vec::new(), 0, 0i32);
    for (i, c) in line.char_indices() {
        match c {
            '（' | '(' => depth += 1,
            '）' | ')' => depth -= 1,
            '／' | '/' | '、' | '。' | ' ' | '　' if depth <= 0 => {
                out.push(&line[from..i]);
                from = i;
            }
            _ => {}
        }
    }
    out.push(&line[from..]);
    out
}
/// 表現の点検の前に、辞書の決まりで使ってよい書き方を伏せる。
/// - 男女を並べた書き方（「主婦（夫）」「ママ・パパ」）。辞書の注記で、この形にするよう書かれている。
/// - 法律で決まる年齢（深夜の仕事の「18歳以上」）。理由が同じ行か次の行にあるときだけ。
/// - 定年・再雇用の年齢そのものと、家族の手当や休暇に出てくる子の年齢と「子供」。同じ行のほかの年齢は伏せない。
/// - 「身体に優しい」のように、人の性格の話ではないもの。
/// - 「建物」。辞書では建物の名前を書かない決まりの見出しで、言葉そのものは禁止ではない。
pub(crate) fn without_allowed(value: &str) -> String {
    static PAIR: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"主婦[ 　]?[（(]主?夫[）)]|主夫[ 　]?[（(]主?婦[）)]|主婦(?:さん)?[・/／、]主夫|主夫(?:さん)?[・/／、]主婦",
            r"|ママ(?:さん)?[・/／、]パパ|パパ(?:さん)?[・/／、]ママ|建物"
        ))
        .expect("regex")
    });
    static ADULT: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?:満)?(?:18|１８)[歳才]以上").expect("regex"));
    static MINOR: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?:満)?(?:18|１８)[歳才]未満").expect("regex"));
    static LAW: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"深夜|労働基準法|労基法|警備業法|法令|例外事由").expect("regex")
    });
    // 求める人ではないものの「やさしい」と、時間帯の「明るいうち」、保険の名前。
    static THING: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?:身体|体|からだ|カラダ|腰|財布|家計|環境|地球)に(?:も)?優しい|明るい(?:うち|時間)|障害所得補償",
        )
        .expect("regex")
    });
    // 伏せるのは、文の中の年齢が全部 60 歳以上のとき（定年は 60 歳を下回れない）か、養う子の年齢のときだけ。
    // 「再雇用あり 40歳まで」「家族手当：35歳まで」は、応募の年齢かもしれないので残す。
    static AGE_NUMBER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"([0-9０-９]{1,2})[歳才]").expect("regex"));
    fn ages(text: &str, ok: fn(i64) -> bool) -> bool {
        AGE_NUMBER
            .captures_iter(text)
            .all(|c| number(&c[1]).is_some_and(ok))
    }
    fn retired(age: i64) -> bool {
        age >= 60
    }
    fn kin(age: i64) -> bool {
        age <= 21 || age >= 60
    }
    let keep_or_mask = |c: &regex::Captures, ok: fn(i64) -> bool| {
        if ages(&c[0], ok) {
            "＿＿".to_owned()
        } else {
            c[0].to_owned()
        }
    };
    // 定年・再雇用の年齢そのもの（「定年60歳」「再雇用制度あり（65歳まで）」「65歳まで再雇用」）。
    // 同じ行のほかの年齢（「定年60歳／35歳まで」）は伏せない。
    static RETIRE: LazyLock<regex::Regex> = LazyLock::new(|| {
        const AGE: &str = r"(?:満)?[0-9０-９]{2}[歳才]";
        // 「再雇?制度」「?律60歳」は、書き出しで読めなくなった字。
        const WORD: &str = r"(?:定年|再雇[用?？]|継続雇用|勤務延[長?？]|雇用延長|嘱託)";
        regex::Regex::new(&format!(
            concat!(
                r"{word}(?:後|年齢|制度|制|延長|雇用|の|は|が|あり|有り|有|[一?？]律|規定|[：:（( 　]){{0,6}}(?:最[長大]|上限)?{age}(?:まで|迄)?",
                r"|{age}(?:まで|迄|以降)?(?:の|は|で|に)?(?:{word}|延長)"
            ),
            word = WORD,
            age = AGE
        ))
        .expect("regex")
    });
    // 「再雇用制度あり、65歳まで」。60 歳より上の「まで」は、働ける年齢の上限。
    static REHIRE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"((?:再雇用|継続雇用|勤務延長|雇用延長|嘱託)[^／/\n]{0,20}?)(?:満)?(?:6[1-9]|[78]\d|６[１-９]|[７８][０-９])[歳才](?:まで|迄)")
            .expect("regex")
    });
    static BY_LAW: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"([0-9０-９]{2})[歳才]以下").expect("regex"));
    static RETIRE_AGE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"定年[^0-9０-９\n]{0,6}([0-9０-９]{2})[歳才]|([0-9０-９]{2})[歳才]定年")
            .expect("regex")
    });
    // 「再雇用あり（定年62歳／68歳まで）」。後ろの年齢が定年より上なら、再雇用の上限。
    static REHIRE_PAIR: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"再雇用[^（(／/\n]{0,8}[（(]定年([0-9０-９]{2})[歳才][／/、,]([0-9０-９]{2})[歳才](?:まで|迄)[）)]",
        )
        .expect("regex")
    });
    static RENEW: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?:更新|延長)[はもがの]?(?:上限)?[はもがの]?(?:満)?([0-9０-９]{2})[歳才](?:まで|迄)",
        )
        .expect("regex")
    });
    static ALLOWANCE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"手当[^\n（(／/]{0,20}[（(][^）)\n]*(?:入社|支給|対象|世帯主)[^）)\n]*[）)]",
        )
        .expect("regex")
    });
    static AGE_UNTIL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?:満)?[0-9０-９]{2}[歳才](?:まで|迄|以下|未満)").expect("regex")
    });
    // 応募できる人の話。ここに当たる行の年齢は伏せない。
    static PERSON: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"応募|募集|歓迎|優遇|活躍|の方|限定|希望").expect("regex")
    });
    // 家族の手当・休暇の行か。
    static FAMILY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"手当|扶養|看護休暇|配偶者|第[1-9１-９]子|(?:家庭|子供|子ども)[^。\n]{0,8}(?:用事|行事|都合)")
            .expect("regex")
    });
    // その行の、家族の話をしている区切り。ここの年齢だけを伏せる。
    static KIN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"配偶者|父母|両親|祖父母|扶養|家族|親族|養育|就学|小学|中学|高校卒業|子ども|子供|お子|子女|子育て",
            r"|第[1-9１-９一二三]子|(?:^|[^一-龠ぁ-んァ-ヶー])子(?:$|[^一-龠ァ-ヶー])|[0-9０-９一]人(?:目|につき)"
        ))
        .expect("regex")
    });
    static CHILD: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?:1\d|2[01]|１[０-９]|２[０１])[歳才](?:以下|まで|未満)")
            .expect("regex")
    });
    // 22 歳・23 歳は、高校や大学を出る年齢でもあるので、子・扶養親族・家族手当の対象の年齢だと
    // 同じ区切りの中で分かるときだけ伏せる（「高校卒業〜23歳まで（各種手当あり）」「家族手当：22歳まで」は残す）。
    static UNDER_23: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?:満)?(?:(?:22|２２)[歳才](?:以下|未満|まで|迄)?",
            r"|(?:23|２３)[歳才](?:未満|まで|迄))"
        ))
        .expect("regex")
    });
    static DEPENDENT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"子ども|子供|お子|子女|第[1-9１-９一二三]子|(?:^|[^一-龠ぁ-んァ-ヶー])子(?:$|[^一-龠ァ-ヶー])",
            r"|[歳才](?:未満|まで|迄|以下)の子(?:$|[^一-龠])|扶養(?:親族|家族|者|し|す)|＿手当の?(?:支給)?対象",
            // 手当の名前のすぐ後ろのかっこの中の年齢・子育て手当・「1人につき」「1人目」
            r"|＿手当[（(][^）)]*(?:2[23]|２[２３])[歳才]|子育て(?:支援)?手当|[0-9０-９一二三]人(?:目|につき)"
        ))
        .expect("regex")
    });
    static KIN_ALLOWANCE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(?:扶養家族|家族|扶養|配偶者)手当").expect("regex"));
    static AGE: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"[0-9０-９]{1,2}[歳才](?:以下)?").expect("regex"));
    // 「60歳以上の父母」のような、家族の手当の対象の親の年齢。応募する人の年齢ではない (手当の名前が前の行にあっても伏せる)。
    // 当てるのは「父母」「両親」「祖父母」「扶養している親」と、後ろが区切り・助詞・数字の「親」「父」「母」だけ
    // (「親しみやすい」「親切」「母国語」「父親世代」は当てない)。伏せるのはこの言い方の年齢だけで、同じ行のほかの年齢は残す。
    // 応募できる人の話の行 (下の PERSON) では伏せない
    static ELDER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?:満)?(?:[6-9][0-9]|[６-９][０-９])[歳才]以上の",
            r"(?:(?:実|義|配偶者の)?(?:父母|両親)|祖父母|扶養(?:している|する|中の)(?:親|父母|両親)",
            r"|(?:実|義)?[親父母](?P<tail>[がをにとのはも、。・，,（）()：:\s/／0-9０-９]|$))",
        ))
        .expect("regex")
    });
    let value = PAIR.replace_all(value, "＿＿");
    let value = THING.replace_all(&value, "＿＿");
    let lines: Vec<&str> = value.lines().collect();
    lines
        .iter()
        .enumerate()
        .map(|(i, line)| {
            let next = lines.get(i + 1).copied().unwrap_or("");
            let mut line = (*line).to_owned();
            if !PERSON.is_match(&line) {
                line = ELDER.replace_all(&line, "＿＿${tail}").into_owned();
            }
            if LAW.is_match(&line) || LAW.is_match(next) {
                line = ADULT.replace_all(&line, "＿＿").into_owned();
            }
            // 「18歳未満」は、次の行が「深夜手当」などのこともあるので、次の行は法令の名前だけを見る。
            if LAW.is_match(&line)
                || ["基準法", "労基法", "警備業法", "法令", "例外事由"]
                    .iter()
                    .any(|w| next.contains(w))
            {
                line = MINOR.replace_all(&line, "＿＿").into_owned();
            }
            if FAMILY.is_match(&line) && !PERSON.is_match(&line) {
                // 「子供1名につき1,000円（※18歳以下）」。21 歳までの「以下」は、養う子の年齢。
                if KIN.is_match(&line) {
                    line = CHILD.replace_all(&line, "＿＿").into_owned();
                }
                line = clauses(&line)
                    .into_iter()
                    .map(|part| {
                        if KIN.is_match(part) {
                            let part = if DEPENDENT
                                .is_match(&KIN_ALLOWANCE.replace_all(part, "＿手当"))
                            {
                                UNDER_23.replace_all(part, "＿＿")
                            } else {
                                part.into()
                            };
                            AGE.replace_all(&part, |c: &regex::Captures| keep_or_mask(c, kin))
                                .replace("子供", "＿＿")
                        } else {
                            part.to_owned()
                        }
                    })
                    .collect();
            }
            // 定年の年齢の 1 つ下までの募集は、定年が理由の例外にあたる。
            let retire = RETIRE_AGE
                .captures(&line)
                .and_then(|c| number(c.get(1).or(c.get(2))?.as_str()))
                .filter(|age| retired(*age));
            line = BY_LAW
                .replace_all(&line, |c: &regex::Captures| {
                    if retire.is_some() && retire == number(&c[1]).map(|n| n + 1) {
                        "＿＿".to_owned()
                    } else {
                        c[0].to_owned()
                    }
                })
                .into_owned();
            // 「定年62歳、契約の更新は62歳まで」。定年と同じ年齢までの更新。
            line = RENEW
                .replace_all(&line, |c: &regex::Captures| {
                    if retire.is_some() && retire == number(&c[1]) {
                        "＿＿".to_owned()
                    } else {
                        c[0].to_owned()
                    }
                })
                .into_owned();
            // 「家賃手当（入社から3年、32歳まで）」。かっこの中が手当の対象の話。
            if !["応募", "募集", "歓迎"].iter().any(|w| line.contains(w)) {
                line = ALLOWANCE
                    .replace_all(&line, |c: &regex::Captures| {
                        AGE_UNTIL.replace_all(&c[0], "＿＿").into_owned()
                    })
                    .into_owned();
            }
            if !PERSON.is_match(&line) {
                line = REHIRE_PAIR
                    .replace_all(&line, |c: &regex::Captures| {
                        if number(&c[2]) >= number(&c[1]) && ages(&c[0], retired) {
                            "＿＿".to_owned()
                        } else {
                            c[0].to_owned()
                        }
                    })
                    .into_owned();
                line = RETIRE
                    .replace_all(&line, |c: &regex::Captures| keep_or_mask(c, retired))
                    .into_owned();
                line = REHIRE.replace_all(&line, "${1}＿＿").into_owned();
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}
/// 元の文と変えた文で、増えた・消えた数字と条件の言葉（あり・なし・不可・必須など）。
pub fn change_notes(before: &str, after: &str) -> Vec<String> {
    static CONDITION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"[^\s。、・，,.()（）「」【】/／：:]{0,8}?(?:ありません|ございません|できません|しません|なし|無し|無い|ない|あり|有り|不可|可能|可|不要|不問|必要|必須|歓迎|優遇|限定|限る|のみ|以上|以下|以内|未満|除く|含む|含み|含まず|別途|場合|原則|応相談|免除|対象外|禁止)",
        )
        .expect("regex")
    });
    let conditions = |text: &str| -> Vec<String> {
        let text: String = text.nfkc().collect();
        CONDITION
            .find_iter(&text)
            .map(|m| m.as_str().to_owned())
            .collect()
    };
    let (old, new) = (conditions(before), conditions(after));
    let only = |from: &[String], other: &[String]| {
        let mut seen = BTreeSet::new();
        from.iter()
            .filter(|w| !other.contains(w) && seen.insert((*w).clone()))
            .cloned()
            .collect::<Vec<_>>()
    };
    [
        (
            "元の文から消えた数字",
            validate::find_unsupported_numbers(after, before),
        ),
        (
            "元の文に無かった数字",
            validate::find_unsupported_numbers(before, after),
        ),
        ("元の文から消えた条件の言葉", only(&old, &new)),
        ("元の文に無かった条件の言葉", only(&new, &old)),
    ]
    .into_iter()
    .filter(|(_, words)| !words.is_empty())
    .map(|(label, words)| format!("{label}：{}", words.join("、")))
    .collect()
}
/// 元の求人の列のうち、求人の条件ではないもの（番号・公開の設定・社内のメモ・応募の知らせ先）。
pub(crate) const NOT_CONDITIONS: &[&str] = &[
    "求人id",
    "店舗id",
    "職種id",
    "制作メモ",
    "応募時通知先メールアドレス（カンマ区切りで複数指定可）",
    "フォームの種類",
    "公開開始日時",
    "公開終了日時",
    "公開",
    // Indeed の画面だけに出る職種名。転載するのは「案件名」。
    "Indeed表示職種名",
];
/// 値があるのに、この媒体の案のどこにも出ていない元の項目。「列名：値」で返す。
fn left_out(m: &Medium, s: &Source) -> Vec<String> {
    let mut out = Vec::new();
    let mut others = 0;
    for n in 0..8 {
        let name = format!("{}{}", ["仕事情報補足", "自由項目"][n / 4], n % 4 + 1);
        let (title, text) = (
            s.get(&format!("{name}のタイトル")),
            s.get(&format!("{name}の内容")),
        );
        let bare = text.is_empty() || blank_text(text);
        // 中身の無い「会社概要」などの見出しは、写すものが無い。
        if bare
            && (title.is_empty()
                || title == "会社概要"
                || PLAIN_TITLES.contains(&plain(title).as_str()))
        {
            continue;
        }
        let written = if bare {
            false
        } else if HOLIDAY.iter().chain(WELFARE).any(|w| title.contains(w)) {
            true
        } else {
            others += 1;
            others <= m.other_items
        };
        if !written {
            out.push(join(&[name, title.into(), text.into()], "："));
        }
    }
    let mut images = Vec::new();
    for column in HRHACKER_COLUMNS {
        let value = s.get(column);
        if column.starts_with("画像") && !value.is_empty() && !m.covers.contains(&column) {
            images.push(value);
            continue;
        }
        // 平均稼働時間・日数は HRハッカーの入力欄の数字（多くは初めから入っている 1）。勤務時間の文と合わないこともあるので使わない。
        if column.contains("平均稼働") && number(value).is_some() {
            continue;
        }
        // 給与の列は `salary_text`、試用・研修の列は `trial_text` がすべての媒体で写す。
        let salary = column.starts_with("条件付き給与")
            || [
                "給与形態",
                "基本給与 最小",
                "基本給与 最大",
                "固定残業代",
                "想定残業時間",
                "給与補足",
            ]
            .contains(&column);
        let trial = column == "試用・研修の詳細情報"
            // 有無の番号は詳しい説明と合わない求人が多く、読めない。説明が無ければ、どの媒体も試用期間の欄で止める。
            || (column == "試用・研修の有無" && (number(value).is_some() || s.trial_none(false)))
            // 1 は本採用と同じ条件の求人の番号。違う条件の 2 だけを知らせる。
            || (column == "試用・研修時の雇用条件" && number(value) == Some(1))
            // 額が無いときの給与の種類は、初めから入っている番号。
            || (column == "試用・研修期の給与のタイプ"
                && number(value).is_some()
                && (s.get("試用・研修期の基本給与 最小").is_empty()
                    || !s.trial_pay_kind().is_empty()))
            || (number(value).is_none()
                && [
                    "試用・研修時の雇用条件",
                    "試用・研修期の雇用形態",
                    "試用・研修期の給与のタイプ",
                ]
                .contains(&column))
            || [
                "試用・研修期の基本給与 最小",
                "試用・研修期の基本給与 最大",
                "試用・研修期の固定残業代",
                "試用・研修期の想定残業時間",
            ]
            .contains(&column);
        let free = column.starts_with("仕事情報補足") || column.starts_with("自由項目");
        if value.is_empty()
            || salary
            || trial
            || free
            || NOT_CONDITIONS.contains(&column)
            || m.covers.contains(&column)
        {
            continue;
        }
        out.push(format!("{column}：{value}"));
    }
    if !images.is_empty() {
        out.push(format!("画像（{}枚）：{}", images.len(), images.join("、")));
    }
    out.into_iter()
        .map(|v| format!("写していない元の項目　{v}"))
        .collect()
}
/// 直すまで確認済みにできない所が残っているか。
pub fn must_fix(draft: &TransferDraft) -> bool {
    draft.fields.iter().any(|f| !f.stops.is_empty())
}
/// 元の求人について確かめることの、人が見た印の名前（項目の名前とは重ならない）。
pub const SEEN_SOURCE: &str = "source_findings";
/// 残っている要確認のすべてに、人が見た印があるか。印は、見たときの要確認の文そのもの。
pub fn all_seen(draft: &TransferDraft, seen: &BTreeMap<String, Vec<String>>) -> bool {
    let ok = |key: &str, checks: &[String]| {
        checks.is_empty() || seen.get(key).is_some_and(|s| s.as_slice() == checks)
    };
    ok(SEEN_SOURCE, &draft.source_findings) && draft.fields.iter().all(|f| ok(&f.key, &f.checks))
}
/// 案を作ったあとに変わった、元の求人の項目 1 つ。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(rename = "TransferSourceChange")]
pub struct SourceChange {
    pub label: String,
    pub before: String,
    pub after: String,
}
/// 案を作ったときの元の求人と、いまの元の求人の違い。
pub fn source_changes(before: &Source, after: &Source) -> Vec<SourceChange> {
    let mut pairs: Vec<(&str, &str, &str)> = vec![
        ("HRハッカーの求人番号", &before.hrh_id, &after.hrh_id),
        ("求人票の都道府県", &before.prefecture, &after.prefecture),
        ("求人票の市区町村", &before.city, &after.city),
        ("求人票の勤務地の住所", &before.address, &after.address),
    ];
    pairs.extend(
        HRHACKER_COLUMNS
            .iter()
            // 制作メモや公開の設定など、求人の条件でない列の変化では止めない。
            .filter(|c| !NOT_CONDITIONS.contains(c))
            .map(|c| (*c, before.get(c), after.get(c))),
    );
    pairs
        .into_iter()
        .filter(|(_, a, b)| a != b)
        .map(|(label, a, b)| SourceChange {
            label: label.into(),
            before: a.into(),
            after: b.into(),
        })
        .collect()
}
/// 写していない元の項目と、元の求人そのものの点検（給与の桁・最低賃金・書きかけの語など。求人チェックと同じもの）。
pub fn source_findings(medium_id: &str, source: &Source) -> Vec<String> {
    let source = &match medium(medium_id) {
        Some(m) => source.for_medium(m),
        None => source.clone(),
    };
    let body = source.body();
    let prefecture = (!source.prefecture.is_empty()).then_some(source.prefecture.as_str());
    let found = crate::listing_salary_check::check(prefecture, &body)
        .into_iter()
        .chain(crate::listing_text_check::check(&body))
        .map(|f| f.detail);
    // 契約の期間の欄が無い媒体では、雇用形態との食い違いをここで出す。
    let contract = ["aidem", "jmty"]
        .contains(&medium_id)
        .then(|| source.contract()?.reason)
        .flatten();
    medium(medium_id)
        .map(|m| left_out(m, source))
        .unwrap_or_default()
        .into_iter()
        .chain(contract)
        .chain(found)
        .collect()
}
/// 画面の契約の、媒体ごとに変わらない部分を埋める。
pub fn describe(medium_id: &str) -> Option<(String, Vec<String>, Vec<(String, String)>)> {
    let m = medium(medium_id)?;
    Some((
        m.name.into(),
        m.notes.iter().map(|n| (*n).into()).collect(),
        m.files
            .iter()
            .map(|(id, label)| ((*id).into(), (*label).into()))
            .collect(),
    ))
}
/// 画面に 1 件ずつ入れる媒体の、入力用の 1 項目。空の項目は出さない。
#[derive(Clone, Debug, PartialEq, Serialize, TS)]
pub struct TransferEntry {
    pub group: String,
    pub label: String,
    /// 画面に入れる文。選ぶ項目は、番号でなく選択肢の名前。
    pub text: String,
}
/// 媒体の画面に入れる順の一覧。画面に 1 件ずつ入れる媒体（`files` に `copy` がある）だけ。
pub fn entries(medium_id: &str, values: &Row) -> Vec<TransferEntry> {
    medium(medium_id)
        .filter(|m| m.files.iter().any(|(id, _)| *id == "copy"))
        .map_or_else(Vec::new, |m| entry_rows(m, values))
}
fn entry_rows(m: &Medium, values: &Row) -> Vec<TransferEntry> {
    let mut out: Vec<TransferEntry> = Vec::new();
    for f in (m.fields)() {
        let value = values.get(f.key).map(|v| v.trim()).unwrap_or("");
        if value.is_empty() {
            continue;
        }
        let name = f.options.iter().find(|(code, _)| *code == value);
        let text = name.map_or(value, |(_, name)| *name).to_owned();
        // ジモティーの「内容」は 1 つの欄なので、2 つの文をつなぐ。
        let label = if m.id == "jmty" && f.label.starts_with("内容（") {
            "内容"
        } else {
            f.label
        };
        match out.last_mut().filter(|last| last.label == label) {
            Some(last) => last.text = format!("{}\n\n{text}", last.text),
            None => out.push(TransferEntry {
                group: f.group.into(),
                label: label.into(),
                text,
            }),
        }
    }
    out
}
/// [`entry_rows`] を Excel にしたもの。
fn entry_file(m: &Medium, values: &Row) -> anyhow::Result<File> {
    let entries = entry_rows(m, values);
    let mut rows = vec![vec!["項目", "内容"]];
    rows.extend(entries.iter().map(|e| vec![e.label.as_str(), &e.text]));
    Ok(File {
        name: format!("{}.xlsx", m.id),
        mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        bytes: xlsx(&rows)?,
    })
}
/// 保存済みの案をファイルにする。入らない文字があれば書き出さずに項目を返す。
pub fn export(medium_id: &str, format: &str, values: &Row) -> anyhow::Result<File> {
    let m = medium(medium_id).ok_or_else(|| anyhow::anyhow!("知らない媒体"))?;
    anyhow::ensure!(m.files.iter().any(|(id, _)| *id == format), "知らない形式");
    (m.export)(format, values)
}

/// 確認の前に人が見るための表。媒体に取り込めない縦の並びで、名前と先頭に「未確認」と書く。
pub fn preview(draft: &TransferDraft) -> anyhow::Result<File> {
    /// 1 つの欄に入り切らない長い文は、次の行に続ける。
    fn cells(value: &str) -> Vec<String> {
        let chars: Vec<char> = value.chars().collect();
        if chars.is_empty() {
            return vec![String::new()];
        }
        chars
            .chunks(CELL_MAX / 2)
            .map(|c| c.iter().collect())
            .collect()
    }
    let mut rows: Vec<Vec<String>> = vec![
        vec![
            "未確認　この案は確認が済んでいません。媒体に取り込んだり、写したりしないでください。"
                .into(),
        ],
        vec![format!(
            "{}の案（元の求人：{}、HRハッカーの求人番号 {}）",
            draft.medium_name, draft.source_name, draft.source_hrh_id
        )],
        vec!["項目".into(), "内容".into(), "要確認".into()],
    ];
    for finding in &draft.source_findings {
        for cell in cells(finding) {
            rows.push(vec!["元の求人で確かめること".into(), String::new(), cell]);
        }
    }
    for f in &draft.fields {
        let name = f.options.iter().find(|(code, _)| *code == f.value);
        let value = name.map_or(f.value.clone(), |(_, name)| name.clone());
        let (values, checks) = (cells(&value), cells(&f.checks.join("\n")));
        for i in 0..values.len().max(checks.len()) {
            let at = |v: &[String]| v.get(i).cloned().unwrap_or_default();
            rows.push(vec![f.label.clone(), at(&values), at(&checks)]);
        }
    }
    let rows: Vec<Vec<&str>> = rows
        .iter()
        .map(|r| r.iter().map(String::as_str).collect())
        .collect();
    Ok(File {
        name: format!("未確認_{}.xlsx", draft.medium),
        mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        bytes: xlsx(&rows)?,
    })
}

/// 短くできる項目か。事実・人が決める項目は断る。
pub fn can_shorten(medium_id: &str, key: &str) -> bool {
    medium(medium_id).is_some_and(|m| {
        (m.fields)()
            .iter()
            .any(|f| f.key == key && f.kind == Kind::Text)
    })
}
/// 文章 1 つを `max` 字以内にする。数字・事実は増やさせず、検査を通らなければ理由を返す（値は変えない）。
/// 元の文にもともとある指摘は数えない。
pub async fn shorten<F, Fut>(
    text: &str,
    max: usize,
    ng: &NgRules,
    mut chat: F,
) -> Result<String, Vec<String>>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let none = finish::no_extra();
    let known: BTreeSet<String> = finish::check("text", "text", text, None, text, ng, &none)
        .into_iter()
        .collect();
    let mut issues: Vec<String> = Vec::new();
    for _ in 0..2 {
        let again = if issues.is_empty() {
            String::new()
        } else {
            format!("\n前の答えの問題（直すこと）: {}\n", issues.join(" / "))
        };
        let prompt = format!(
            "次の求人の文章を{max}字以内に短くしてください。\n\n\
ルール:\n\
- 書かれていることだけを使う。事実・数字・条件を足さない。数字は元の書き方のまま使う。\n\
- 大事な条件から残し、言い回しと重なりを削る。\n\
- 日本語だけで書く。短くした文章だけを返す。前置き・説明・文字数は書かない。\n{again}\n\
【文章】\n{text}"
        );
        let answer = chat(prompt).await.map_err(|_| {
            vec![
                "短くする処理の返事がありませんでした。少し待ってからもう一度押してください。"
                    .to_owned(),
            ]
        })?;
        let answer = answer.trim().to_owned();
        issues = finish::check("text", "text", &answer, Some(max), text, ng, &none)
            .into_iter()
            .filter(|i| !known.contains(i))
            .collect();
        if issues.is_empty() {
            return Ok(answer);
        }
    }
    Err(issues)
}
/// 本物の MiniMax に頼む。鍵が無ければ None。
pub async fn shorten_with_minimax(
    text: &str,
    max: usize,
    ng: &NgRules,
) -> Option<Result<String, Vec<String>>> {
    let mm = finish::minimax()?;
    Some(
        shorten(text, max, ng, |prompt| {
            let mm = &mm;
            async move { mm.chat(&prompt, super::auto::Think::High).await }
        })
        .await,
    )
}

#[cfg(test)]
mod tests;
