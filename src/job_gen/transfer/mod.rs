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
mod jmty;
mod rikurozi;
pub mod rikurozi_media;

use super::{finish, hrhacker::HRHACKER_COLUMNS, ng_words::NgRules, validate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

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
    pub store: Option<rikurozi_media::Store>,
}
impl Source {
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
    fn titled(&self, words: &[&str]) -> String {
        self.free_items()
            .into_iter()
            .filter(|(title, _)| words.iter().any(|w| title.contains(w)))
            .map(|(_, text)| text)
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
                    self.get(&format!("{p}{n}の内容")).to_owned(),
                )
            })
            .filter(|(_, text)| !text.is_empty())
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
        if let Some(fixed) = number(self.get("固定残業代")).filter(|n| *n > 0) {
            let hours = self.get("想定残業時間");
            out.push(format!(
                "固定残業代：{}{}",
                yen(&fixed.to_string()),
                if hours.is_empty() {
                    String::new()
                } else {
                    format!("（{hours}時間分）")
                }
            ));
        }
        for n in 1..=3 {
            let (lo, hi) = (
                self.get(&format!("条件付き給与{n} 最小給与")),
                self.get(&format!("条件付き給与{n} 最大給与")),
            );
            if lo.is_empty() && hi.is_empty() {
                continue;
            }
            let range = [lo, hi]
                .iter()
                .filter(|v| !v.is_empty())
                .map(|v| yen(v))
                .collect::<Vec<_>>()
                .join("〜");
            out.push(format!(
                "{}：{range}",
                self.get(&format!("条件付き給与{n} 条件"))
            ));
        }
        out.push(self.get("給与補足").to_owned());
        join(&out, "\n")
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
/// 必須か。公式の資料で確かめられない媒体は `Unknown`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "TransferNeed")]
pub enum Need {
    Yes,
    No,
    Unknown,
}
/// 元の求人から作った値と、確かめてほしい理由。
#[derive(Default)]
struct Made {
    value: String,
    reason: Option<String>,
}
impl Made {
    fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            reason: None,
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
    /// その媒体だけの決まり。問題があれば理由を返す。
    rules: fn(&Field, &str, &Source) -> Vec<String>,
    /// 項目どうしの決まり（値の組 → (項目, 理由)）。
    cross: fn(&Row) -> Vec<(&'static str, String)>,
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
    /// 元の求人から写した値。人が直したかを見る。
    pub original: String,
    /// 確かめてほしい理由。1 つでもあれば「要確認」。
    pub checks: Vec<String>,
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
    /// 元の求人そのものにある、直したほうがよい点（求人チェックと同じ点検）。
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
    Some(
        (m.fields)()
            .iter()
            .map(|f| (f.key.to_owned(), (f.make)(source).value))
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
    let body = source.body();
    // 元の求人の数字に、求人票の住所の数字を足したもの。人が直した文の数字の照合に使う。
    let facts = format!("{body}\n{}", source.place());
    let cross = (m.cross)(values);
    Some(
        (m.fields)()
            .iter()
            .map(|f| {
                let made = (f.make)(source);
                let value = values.get(f.key).cloned().unwrap_or_default();
                let mut checks = field_checks(m, f, &made, &value, source, &facts, ng);
                for (_, reason) in cross.iter().filter(|(key, _)| *key == f.key) {
                    if !checks.contains(reason) {
                        checks.push(reason.clone());
                    }
                }
                TransferField {
                    key: f.key.into(),
                    label: f.label.into(),
                    group: f.group.into(),
                    kind: f.kind,
                    from: f.from.into(),
                    need: f.need,
                    max_chars: f.max.map(|n| n as u32),
                    options: f
                        .options
                        .iter()
                        .map(|(v, l)| ((*v).into(), (*l).into()))
                        .collect(),
                    original: made.value,
                    value,
                    checks,
                }
            })
            .collect(),
    )
}
fn field_checks(
    m: &Medium,
    f: &Field,
    made: &Made,
    value: &str,
    source: &Source,
    facts: &str,
    ng: &NgRules,
) -> Vec<String> {
    let mut out = Vec::new();
    let untouched = value == made.value;
    if untouched {
        out.extend(made.reason.clone());
    }
    if value.trim().is_empty() {
        if f.need == Need::Yes && out.is_empty() {
            out.push("必須の項目が空です。".into());
        } else if !untouched {
            out.push("元の求人にある値を空にしています。".into());
        }
        return out;
    }
    if !f.options.is_empty() && !f.options.iter().any(|(v, _)| *v == value) {
        out.push("選べる値ではありません。".into());
    }
    if let Some(max) = f.max {
        let n = value.chars().count();
        if n > max {
            out.push(format!("{max}字までのところ、{n}字あります。"));
        }
    }
    if value.contains("#ERROR!") || value.contains('\u{fffd}') {
        out.push("元の求人の値が壊れています。元の求人を確かめてください。".into());
    }
    if f.kind == Kind::Fact && !untouched && !made.value.is_empty() {
        out.push("元の求人から写した値を変えています。".into());
    }
    if f.options.is_empty() {
        for v in ng.detect(value) {
            out.push(format!("求人に使えない表現：{}", v.matched));
        }
        if !untouched && f.kind != Kind::Choice {
            let numbers = validate::find_unsupported_numbers(facts, value);
            if !numbers.is_empty() {
                out.push(format!("元の求人に無い数字：{}", numbers.join("、")));
            }
        }
    }
    out.extend((m.rules)(f, value, source));
    let mut seen = BTreeSet::new();
    out.retain(|r| seen.insert(r.clone()));
    out
}
/// 元の求人そのものの点検（給与の桁・最低賃金・書きかけの語など。求人チェックと同じもの）。
pub fn source_findings(source: &Source) -> Vec<String> {
    let body = source.body();
    let prefecture = (!source.prefecture.is_empty()).then_some(source.prefecture.as_str());
    crate::listing_salary_check::check(prefecture, &body)
        .into_iter()
        .chain(crate::listing_text_check::check(&body))
        .map(|f| f.detail)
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
/// 保存済みの案をファイルにする。入らない文字があれば書き出さずに項目を返す。
pub fn export(medium_id: &str, format: &str, values: &Row) -> anyhow::Result<File> {
    let m = medium(medium_id).ok_or_else(|| anyhow::anyhow!("知らない媒体"))?;
    anyhow::ensure!(m.files.iter().any(|(id, _)| *id == format), "知らない形式");
    (m.export)(format, values)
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
