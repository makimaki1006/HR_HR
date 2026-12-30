//! 会計ソフトのファイル（4-3）。計上待ち・計上済の取引を、会計ソフト取り込み用の CSV にする。
//!
//! 入力は値の一覧（社名・金額・計上月・税区分）。出力は CSV の中身・件数・合計・未決の列の一覧。
//! **会計ソフトには登録しない**（経理が取り込む）。ここでは何も読み書きしない。
//!
//! ## 列の並び（どれに合わせたか）
//!
//! 仕様（作る順番.md 4-3）には列の並びが決まっていなかったので、公開されている取り込み形式に合わせた。
//! 既定は **マネーフォワード クラウド会計Plus の「仕訳帳」インポート（項目リスト A〜AG の 33 列）**。
//! 参照した GAS のコメントに「契約はマネーフォワード クラウド会計Plus」と読める記述があったため。
//! 違っていた場合に備えて、**マネーフォワード クラウド会計の「仕訳帳」インポート（A〜AA の 27 列）** にも
//! 設定で切り替えられる。どちらも公式ヘルプの項目リスト（2026-12-30 に確認）の並びと名前を使う。
//! 見出し行は「1 行目はラベル行。消したり書き換えたりしない」ので、公式の名前をそのまま出す。
//!
//! - Plus: <https://biz.moneyforward.com/support/ac-plus/guide/journal2/import2.html>
//! - 会計: <https://biz.moneyforward.com/support/account/guide/import-books/ib01.html>
//!
//! 値が決まっていない列は空にして [`AccountingFile::undecided`] に出す（決まっていない列に値を入れない）。
//! 公式の説明で「入力不要」の列（作成日時・作成者・最終更新日時・最終更新者）と、
//! 「0 か空欄」の税額の列も、同じ一覧に理由つきで出す。
//!
//! ## 仮で決めた所（設定で変えられる）
//!
//! - 借方 = 売掛金、貸方 = 売上高、借方の税区分 = 対象外
//! - 取引日 = 計上月 の末日（取引に日付があればそれ）
//! - 経理方式 = 税込（`bookkeeping`）。税抜（内税）・税抜（別記）も選べる
//! - 文字コード = Shift_JIS、改行 = CRLF
//!   （会計Plus のヘルプに「Excel用（Shift-JIS）」と「その他（UTF-8）」のテンプレートがあると書いてある。
//!   Excel で開くなら Shift_JIS。UTF-8 BOM にも切り替えられる）
//! - 摘要の文面（`summary_template`）

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::{MoneySettings, Yen};

/// マネーフォワード クラウド会計Plus の「仕訳帳」インポートの列（項目リスト A〜AG）。
const PLUS_COLUMNS: [&str; 33] = [
    "取引No",
    "取引日",
    "借方勘定科目コード",
    "借方勘定科目",
    "借方補助科目コード",
    "借方補助科目",
    "借方部門コード",
    "借方プロジェクトコード",
    "借方取引先コード",
    "借方税区分コード",
    "借方税区分",
    "借方インボイス経過措置",
    "借方金額(円)",
    "借方税額手入力",
    "貸方勘定科目コード",
    "貸方勘定科目",
    "貸方補助科目コード",
    "貸方補助科目",
    "貸方部門コード",
    "貸方プロジェクトコード",
    "貸方取引先コード",
    "貸方税区分コード",
    "貸方税区分",
    "貸方インボイス経過措置",
    "貸方金額(円)",
    "貸方税額手入力",
    "摘要",
    "仕訳メモ",
    "タグ",
    "MF仕訳タイプ",
    "決算整理仕訳",
    "作成日時",
    "最終更新日時",
];

/// マネーフォワード クラウド会計の「仕訳帳」インポートの列（項目リスト A〜AA）。
const ACCOUNTING_COLUMNS: [&str; 27] = [
    "取引No",
    "取引日",
    "借方勘定科目",
    "借方補助科目",
    "借方部門",
    "借方取引先",
    "借方税区分",
    "借方インボイス",
    "借方金額(円)",
    "借方税額",
    "貸方勘定科目",
    "貸方補助科目",
    "貸方部門",
    "貸方取引先",
    "貸方税区分",
    "貸方インボイス",
    "貸方金額(円)",
    "貸方税額",
    "摘要",
    "仕訳メモ",
    "タグ",
    "MF仕訳タイプ",
    "決算整理仕訳",
    "作成日時",
    "作成者",
    "最終更新日時",
    "最終更新者",
];

/// 取引No の上限（公式ヘルプ: 9 桁以内の数字）
const MAX_NO: u64 = 999_999_999;
/// 勘定科目・補助科目の上限（公式ヘルプ: 30 字）
const MAX_ACCOUNT_CHARS: usize = 30;
/// 摘要・仕訳メモの上限（公式ヘルプ: 200 字）
const MAX_TEXT_CHARS: usize = 200;

/// 合わせた取り込み形式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// マネーフォワード クラウド会計Plus の「仕訳帳」インポート（33 列）。既定
    #[default]
    MfAccountingPlus,
    /// マネーフォワード クラウド会計の「仕訳帳」インポート（27 列）
    MfAccounting,
}

impl Format {
    /// 見出し行（公式の項目名をそのまま使う）
    pub fn columns(self) -> &'static [&'static str] {
        match self {
            Format::MfAccountingPlus => &PLUS_COLUMNS,
            Format::MfAccounting => &ACCOUNTING_COLUMNS,
        }
    }

    /// どの公開形式に合わせたか（画面と PR に出す文）
    pub fn source(self) -> &'static str {
        match self {
            Format::MfAccountingPlus => {
                "マネーフォワード クラウド会計Plus「仕訳帳」インポート（項目リスト A〜AG・33 列）"
            }
            Format::MfAccounting => {
                "マネーフォワード クラウド会計「仕訳帳」インポート（項目リスト A〜AA・27 列）"
            }
        }
    }

    /// 値が決まっていないので空にする列と、その理由
    fn undecided(self) -> Vec<Undecided> {
        let u = |column: &str, reason: &str| Undecided {
            column: column.to_string(),
            reason: reason.to_string(),
        };
        let common = [
            u(
                "借方税額手入力",
                "税込なら空でよい（公式の指定は 0 か空欄。税抜（内税）のときだけ税額を入れる）",
            ),
            u(
                "貸方税額手入力",
                "税込なら空でよい（公式の指定は 0 か空欄。税抜（内税）のときだけ税額を入れる）",
            ),
            u("作成日時", "公式の説明で入力不要（取り込みに使われない）"),
            u(
                "最終更新日時",
                "公式の説明で入力不要（取り込みに使われない）",
            ),
            u(
                "借方補助科目",
                "補助科目を使っているか不明（使うなら設定で科目名を入れる）",
            ),
            u(
                "貸方補助科目",
                "補助科目を使っているか不明（使うなら設定で科目名を入れる）",
            ),
            u("タグ", "タグを使っているか不明"),
            u(
                "MF仕訳タイプ",
                "空欄でも「インポート」になる。種別を付けるか不明",
            ),
            u(
                "決算整理仕訳",
                "通常仕訳なので空欄（文字を入れると決算整理になる）",
            ),
        ];
        match self {
            Format::MfAccountingPlus => {
                let mut v = vec![
                    u(
                        "借方勘定科目コード",
                        "勘定科目は名称で照合する想定。コードで照合する設定なら要確認",
                    ),
                    u(
                        "貸方勘定科目コード",
                        "勘定科目は名称で照合する想定。コードで照合する設定なら要確認",
                    ),
                    u("借方補助科目コード", "補助科目を使っていない"),
                    u("貸方補助科目コード", "補助科目を使っていない"),
                    u("借方部門コード", "部門を使っているか不明"),
                    u("貸方部門コード", "部門を使っているか不明"),
                    u("借方プロジェクトコード", "プロジェクトを使っているか不明"),
                    u("貸方プロジェクトコード", "プロジェクトを使っているか不明"),
                    u(
                        "借方取引先コード",
                        "Plus は取引先をコードで照合する。取引先のコードが不明（社名は摘要に入れる）",
                    ),
                    u(
                        "貸方取引先コード",
                        "Plus は取引先をコードで照合する。取引先のコードが不明（社名は摘要に入れる）",
                    ),
                    u("借方税区分コード", "税区分は名称で照合する想定"),
                    u("貸方税区分コード", "税区分は名称で照合する想定"),
                    u(
                        "借方インボイス経過措置",
                        "空欄は「適格」。経過措置の要否が不明",
                    ),
                    u(
                        "貸方インボイス経過措置",
                        "空欄は「適格」。経過措置の要否が不明",
                    ),
                ];
                v.extend(common);
                v
            }
            Format::MfAccounting => {
                let mut v = vec![
                    u("借方部門", "部門を使っているか不明"),
                    u("貸方部門", "部門を使っているか不明"),
                    u("借方インボイス", "空欄は「適格」。経過措置の要否が不明"),
                    u("貸方インボイス", "空欄は「適格」。経過措置の要否が不明"),
                    u(
                        "借方税額",
                        "公式の指定は 0 か空欄のみ。税込なら空でよい（消費税額は会計ソフトが計算する）",
                    ),
                    u(
                        "貸方税額",
                        "公式の指定は 0 か空欄のみ。税込なら空でよい（消費税額は会計ソフトが計算する）",
                    ),
                    u("作成者", "公式の説明で入力不要（取り込みに使われない）"),
                    u("最終更新者", "公式の説明で入力不要（取り込みに使われない）"),
                ];
                // 33 列の形にだけある列は除く
                v.extend(
                    common
                        .into_iter()
                        .filter(|x| !x.column.ends_with("税額手入力")),
                );
                v
            }
        }
    }
}

/// 経理方式（**仮**）。会計ソフトの事業者の設定に合わせる必要がある。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bookkeeping {
    /// 税込: 税込金額を借方・貸方に入れる（仮の既定）
    #[default]
    TaxInclusive,
    /// 税抜（内税）: 税込金額を借方・貸方に入れ、貸方税額手入力に消費税額を入れる
    TaxExclusiveInner,
    /// 税抜（別記）: 借方 = 税込、貸方 = 税抜 + 消費税行（同じ取引No の 2 行）
    TaxExclusiveSeparate,
}

/// 取引日（**仮**）。取引に日付が無いときの埋め方。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatePolicy {
    /// 計上月 の末日（仮の既定）
    #[default]
    MonthEnd,
    /// 計上月 の初日
    FirstDay,
}

/// 文字コード（**仮**）。MF の取り込みの文字コードは公式ヘルプに明記が無かった。
/// 請求書Plus → 会計Plus の案内が「Windows は Shift-JIS、Mac は UTF-8」だったので Shift_JIS を既定にした。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Encoding {
    /// Shift_JIS（CP932）。仮の既定
    #[default]
    ShiftJis,
    /// BOM 付き UTF-8
    Utf8Bom,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Encoding::ShiftJis => "Shift_JIS (CP932)",
            Encoding::Utf8Bom => "UTF-8 (BOM 付き)",
        }
    }
}

/// 改行（**仮**）。MF の取り込みの改行の指定は公式ヘルプに見当たらなかった。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Newline {
    /// CRLF（仮の既定。Excel の保存と同じ）
    #[default]
    Crlf,
    /// LF
    Lf,
}

impl Newline {
    pub fn label(self) -> &'static str {
        match self {
            Newline::Crlf => "CRLF",
            Newline::Lf => "LF",
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Newline::Crlf => "\r\n",
            Newline::Lf => "\n",
        }
    }
}

/// 会計ソフトのファイルの設定（**仮**の値はすべて設定で変えられる）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountingSettings {
    pub money: MoneySettings,
    /// 取り込み形式
    pub format: Format,
    /// 借方の勘定科目（仮: 売掛金）
    pub debit_account: String,
    /// 貸方の勘定科目（仮: 売上高）
    pub credit_account: String,
    /// 借方の税区分（仮: 対象外）
    pub debit_tax_class: String,
    /// 税抜（別記）のときの消費税の勘定科目（仮: 仮受消費税）
    pub consumption_tax_account: String,
    /// 経理方式（仮: 税込）
    pub bookkeeping: Bookkeeping,
    /// 取引に日付が無いときの取引日（仮: 計上月 の末日）
    pub date_policy: DatePolicy,
    /// 文字コード（仮: Shift_JIS）
    pub encoding: Encoding,
    /// 改行（仮: CRLF）
    pub newline: Newline,
    /// 摘要の文面。`{company}` `{item}` `{month}` `{invoice}` `{deal}` が置き換わる
    pub summary_template: String,
    /// 仕訳メモの文面。同じ印が置き換わる
    pub memo_template: String,
    /// 取引No の始まり（仮: 1）
    pub first_no: u32,
}

impl Default for AccountingSettings {
    fn default() -> Self {
        Self {
            money: MoneySettings::default(),
            format: Format::default(),
            debit_account: "売掛金".to_string(),
            credit_account: "売上高".to_string(),
            debit_tax_class: "対象外".to_string(),
            consumption_tax_account: "仮受消費税".to_string(),
            bookkeeping: Bookkeeping::default(),
            date_policy: DatePolicy::default(),
            encoding: Encoding::default(),
            newline: Newline::default(),
            summary_template: "{company} {item} {month}分 {invoice}".to_string(),
            memo_template: "取引 {deal} 計上月 {month}".to_string(),
            first_no: 1,
        }
    }
}

/// 1 件分の入力（計上の取引から読む値）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountingEntry {
    /// 取引 ID（HubSpot）。仕訳メモと警告に出す（人の名前は出さない）
    pub deal_id: String,
    /// 取引先（社名）
    pub company: String,
    /// 金額（円）。税込か税抜かは `bookkeeping` と取引の金額の意味で決まる（仮: 税込）
    pub amount: Yen,
    /// 計上月（`YYYY-MM`）
    pub accounting_month: String,
    /// 取引日（任意。無ければ `date_policy`）
    pub accounting_date: Option<NaiveDate>,
    /// 税区分（`MoneySettings::tax_classes` のキー。空なら既定）
    pub tax_class: String,
    /// 品目（摘要に入れる。MF の仕訳に品目の列は無い）
    pub item: String,
    /// 請求書番号（摘要に入れる）
    pub invoice_no: String,
    /// メモ（摘要に入れる）
    pub memo: String,
}

/// 値が決まっていないので空にした列。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Undecided {
    /// 列名（見出し行と同じ名前）
    pub column: String,
    /// 空にした理由
    pub reason: String,
}

/// 作ったファイル。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountingFile {
    /// 合わせた取り込み形式
    pub format: Format,
    /// どの公開形式に合わせたか
    pub format_source: String,
    /// 見出し行（公式の項目名）
    pub columns: Vec<String>,
    /// データ行（画面の表用。1 仕訳が 2 行になることがある）
    pub rows: Vec<Vec<String>>,
    /// 画面の表示とコピーのための UTF-8 の CSV（見出し行つき。文字コードは `bytes()` で変える）
    pub csv_text: String,
    /// 文字コード
    pub encoding: Encoding,
    /// 改行
    pub newline: Newline,
    /// 受け取った件数
    pub input_count: usize,
    /// 出した仕訳の件数
    pub count: usize,
    /// 出した行の数
    pub line_count: usize,
    /// 借方 = 貸方 の合計（円）
    pub total: Yen,
    /// 消費税額の合計（円）
    pub tax_total: Yen,
    /// 値が決まっていないので空にした列
    pub undecided: Vec<Undecided>,
    /// 抜け・食い違い・確かめてほしいこと（人に見せる文）
    pub warnings: Vec<String>,
    /// 保存するときのファイル名
    pub file_name: String,
}

impl AccountingFile {
    /// 保存する中身（設定の文字コードと改行）。
    ///
    /// Shift_JIS で表せない文字は `encoding_rs` が数値文字参照に置き換える。件数は `warnings` に出る。
    pub fn bytes(&self) -> Vec<u8> {
        match self.encoding {
            Encoding::Utf8Bom => {
                let mut b = vec![0xEF, 0xBB, 0xBF];
                b.extend_from_slice(self.csv_text.as_bytes());
                b
            }
            Encoding::ShiftJis => {
                let text = for_shift_jis(&self.csv_text);
                let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(&text);
                bytes.into_owned()
            }
        }
    }

    /// 列名から値を引く（画面の表用）
    pub fn value<'a>(&self, row: &'a [String], column: &str) -> Option<&'a str> {
        let i = self.columns.iter().position(|c| c == column)?;
        row.get(i).map(String::as_str)
    }
}

/// 取引の一覧から取り込み用のファイルを作る。
///
/// 計上月が読めない・金額が 0 以下・税区分が未登録の取引は**出さない**（値を作らない）ので、
/// `input_count` と `count` が食い違うときは `warnings` に理由が出る。
pub fn build(entries: &[AccountingEntry], settings: &AccountingSettings) -> AccountingFile {
    let columns: Vec<String> = settings
        .format
        .columns()
        .iter()
        .map(|c| c.to_string())
        .collect();
    let mut b = Builder {
        settings,
        columns: &columns,
        row: Vec::new(),
        rows: Vec::new(),
        escaped: BTreeSet::new(),
        truncated: BTreeSet::new(),
        unmappable: BTreeSet::new(),
    };
    let mut warnings: Vec<String> = vec![settings.money.amount_basis_note()];
    let mut months: BTreeSet<String> = BTreeSet::new();
    // 出した取引（取引 ID と計上月 → 金額）
    let mut seen: BTreeMap<(String, String), Yen> = BTreeMap::new();
    let mut inner_tax_dropped = false;
    let mut total: Yen = 0;
    let mut tax_total: Yen = 0;
    let mut count = 0usize;
    let mut no = settings.first_no as u64;

    for e in entries {
        let label = entry_label(e);
        let Some(month) = parse_month(&e.accounting_month) else {
            warnings.push(format!(
                "{label}: 計上月「{}」が YYYY-MM ではありません。出しませんでした",
                e.accounting_month
            ));
            continue;
        };
        let month_label = months_label(month);
        if e.company.trim().is_empty() {
            warnings.push(format!("{label}: 会社名が空です。取引先を確かめてください"));
        }
        if e.amount <= 0 {
            warnings.push(format!(
                "{label}: 金額が {} 円（0 以下）なので出しませんでした",
                e.amount
            ));
            continue;
        }
        let Some(class) = settings.money.class(&e.tax_class) else {
            warnings.push(format!(
                "{label}: 税区分「{}」が設定にありません。出しませんでした（設定の tax_classes に足すか、読み取り側で直してください）",
                e.tax_class
            ));
            continue;
        };
        let class = class.clone();
        // 同じ取引・同じ計上月は 1 件だけ出す（取り込むたびに新しい仕訳が登録され、上書きされないため）
        let key = (e.deal_id.trim().to_string(), month_label.clone());
        if let Some(first) = seen.get(&key).filter(|_| !key.0.is_empty()) {
            let differs = if *first == e.amount {
                String::new()
            } else {
                format!(
                    "。金額が違います（出した {first} 円・出さなかった {} 円）",
                    e.amount
                )
            };
            warnings.push(format!(
                "{label}: 同じ取引・同じ計上月（{month_label}）が 2 回入っています。1 件だけ出しました{differs}"
            ));
            continue;
        }
        if no > MAX_NO {
            warnings.push(format!(
                "{label}: 取引No が 9 桁を超えます（{}）。出しませんでした",
                no
            ));
            continue;
        }
        seen.insert(key, e.amount);
        months.insert(format!("{:04}-{:02}", month.year(), month.month()));

        let date = match e.accounting_date {
            Some(d) => {
                if d.year() != month.year() || d.month() != month.month() {
                    warnings.push(format!(
                        "{label}: 取引日 {} が計上月 {} と違います。取引日を使いました",
                        d.format("%Y-%m-%d"),
                        e.accounting_month
                    ));
                }
                d
            }
            None => match settings.date_policy {
                DatePolicy::MonthEnd => last_day(month),
                DatePolicy::FirstDay => month,
            },
        };
        // 取引の金額が税込か税抜かは設定（money.amount_basis）でそろえる。請求書の下書きと同じ設定を使う
        let (exclusive, tax, inclusive) = settings.money.split_amount(e.amount, class.rate_bp);
        let summary = render(&settings.summary_template, e, &month_label);
        let memo = render(&settings.memo_template, e, &month_label);

        b.begin();
        b.put_raw("取引No", no.to_string());
        b.put_raw("取引日", date.format("%Y/%m/%d").to_string());
        b.put_text("借方勘定科目", &settings.debit_account, MAX_ACCOUNT_CHARS);
        b.put_text("借方税区分", &settings.debit_tax_class, MAX_TEXT_CHARS);
        b.put_raw("借方金額(円)", inclusive.to_string());
        b.put_text("借方取引先", &e.company, 255);
        b.put_text("貸方勘定科目", &settings.credit_account, MAX_ACCOUNT_CHARS);
        b.put_text("貸方税区分", &class.name, MAX_TEXT_CHARS);
        b.put_text("貸方取引先", &e.company, 255);
        b.put_text("摘要", &summary, MAX_TEXT_CHARS);
        b.put_text("仕訳メモ", &memo, MAX_TEXT_CHARS);
        match settings.bookkeeping {
            Bookkeeping::TaxInclusive => {
                b.put_raw("貸方金額(円)", inclusive.to_string());
            }
            Bookkeeping::TaxExclusiveInner => {
                b.put_raw("貸方金額(円)", inclusive.to_string());
                if b.has_column("貸方税額手入力") {
                    b.put_raw("貸方税額手入力", tax.to_string());
                } else {
                    // 27 列の形には「貸方税額手入力」が無い。「貸方税額」は 0 か空欄だけなので入れられない
                    inner_tax_dropped = true;
                }
            }
            Bookkeeping::TaxExclusiveSeparate => {
                b.put_raw("貸方金額(円)", exclusive.to_string());
                b.end();
                // 消費税行（同じ取引No・同じ取引日。借方は空欄）
                b.begin();
                b.put_raw("取引No", no.to_string());
                b.put_raw("取引日", date.format("%Y/%m/%d").to_string());
                b.put_text(
                    "貸方勘定科目",
                    &settings.consumption_tax_account,
                    MAX_ACCOUNT_CHARS,
                );
                b.put_raw("貸方金額(円)", tax.to_string());
            }
        }
        b.end();

        total += inclusive;
        tax_total += tax;
        count += 1;
        no += 1;
    }

    let rows = b.rows;
    let mut csv_text = String::new();
    csv_text.push_str(&join_row(&columns));
    csv_text.push_str(settings.newline.as_str());
    for row in &rows {
        csv_text.push_str(&join_row(row));
        csv_text.push_str(settings.newline.as_str());
    }

    if months.len() > 1 {
        warnings.push(format!(
            "計上月が {} 種類あります（{}）",
            months.len(),
            months.iter().cloned().collect::<Vec<_>>().join("、")
        ));
    }
    if !b.escaped.is_empty() {
        warnings.push(format!(
            "先頭が = + - @ の値を式として読まれないよう ' を付けました（{}）。取り込む前に中身を見てください",
            join_names(&b.escaped)
        ));
    }
    if !b.truncated.is_empty() {
        warnings.push(format!(
            "上限の文字数を超えたので切り詰めました（{}）",
            join_names(&b.truncated)
        ));
    }
    if !b.unmappable.is_empty() {
        warnings.push(format!(
            "Shift_JIS で表せない文字があります（{}）。文字化けするので UTF-8 に切り替えてください",
            join_names(&b.unmappable)
        ));
    }
    if inner_tax_dropped {
        warnings.push(
            "この形（27 列）には税抜（内税）の消費税額を入れる列がありません（公式の指定で「貸方税額」は 0 か空欄のみ。消費税額は会計ソフトが計算します）。tax_total は確認用の計算です。33 列の形（会計Plus）か、税込に切り替えてください"
                .to_string(),
        );
    }
    if count == 0 {
        warnings.push("出す仕訳が 1 件もありません".to_string());
    }

    let file_name = match months.iter().next() {
        Some(m) => format!("accounting-{m}.csv"),
        None => "accounting.csv".to_string(),
    };

    AccountingFile {
        format: settings.format,
        format_source: settings.format.source().to_string(),
        columns,
        line_count: rows.len(),
        rows,
        csv_text,
        encoding: settings.encoding,
        newline: settings.newline,
        input_count: entries.len(),
        count,
        total,
        tax_total,
        undecided: settings.format.undecided(),
        warnings,
        file_name,
    }
}

/// 1 行ぶんの組み立て係。列名から位置を引いて値を入れる。
struct Builder<'a> {
    settings: &'a AccountingSettings,
    columns: &'a [String],
    row: Vec<String>,
    rows: Vec<Vec<String>>,
    escaped: BTreeSet<String>,
    truncated: BTreeSet<String>,
    unmappable: BTreeSet<String>,
}

impl Builder<'_> {
    fn begin(&mut self) {
        self.row = vec![String::new(); self.columns.len()];
    }

    fn end(&mut self) {
        let row = std::mem::replace(&mut self.row, Vec::new());
        self.rows.push(row);
    }

    fn index_of(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c == name)
    }

    /// この形に、その名前の列があるか
    fn has_column(&self, name: &str) -> bool {
        self.index_of(name).is_some()
    }

    /// 数字と日付（こちらで作る値。式にはならない）
    fn put_raw(&mut self, name: &str, value: String) {
        if let Some(i) = self.index_of(name) {
            self.row[i] = value;
        }
    }

    /// 文字の値（取引や設定から来る値。掃除してから入れる）
    fn put_text(&mut self, name: &str, value: &str, max_chars: usize) {
        let Some(i) = self.index_of(name) else {
            return;
        };
        let (clean, escaped) = safe_cell(value);
        let (text, truncated) = truncate_chars(&clean, max_chars);
        if escaped {
            self.escaped.insert(name.to_string());
        }
        if truncated {
            self.truncated.insert(name.to_string());
        }
        if self.settings.encoding == Encoding::ShiftJis
            && encoding_rs::SHIFT_JIS.encode(&for_shift_jis(&text)).2
        {
            self.unmappable.insert(name.to_string());
        }
        self.row[i] = text;
    }
}

fn entry_label(e: &AccountingEntry) -> String {
    let id = e.deal_id.trim();
    if id.is_empty() {
        "取引 ID の無い取引".to_string()
    } else {
        format!("取引 {id}")
    }
}

fn months_label(month: NaiveDate) -> String {
    format!("{:04}-{:02}", month.year(), month.month())
}

/// `YYYY-MM` を読む（その月の 1 日）
fn parse_month(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    let (y, m) = s.split_once('-')?;
    let y: i32 = y.trim().parse().ok()?;
    let m: u32 = m.trim().parse().ok()?;
    NaiveDate::from_ymd_opt(y, m, 1)
}

/// その月の末日
fn last_day(month: NaiveDate) -> NaiveDate {
    let (y, m) = if month.month() == 12 {
        (month.year() + 1, 1)
    } else {
        (month.year(), month.month() + 1)
    };
    NaiveDate::from_ymd_opt(y, m, 1)
        .and_then(|d| d.pred_opt())
        .unwrap_or(month)
}

/// 文面の印を置き換える
fn render(template: &str, e: &AccountingEntry, month: &str) -> String {
    template
        .replace("{company}", e.company.trim())
        .replace("{item}", e.item.trim())
        .replace("{month}", month)
        .replace("{invoice}", e.invoice_no.trim())
        .replace("{deal}", e.deal_id.trim())
        .replace("{memo}", e.memo.trim())
}

/// CSV のセルに入れる前の掃除。戻り値は（掃除した値, 式として読まれないよう ' を付けたか）。
///
/// - 改行・タブ・全角スペースは半角スペースにまとめる（MF は摘要やメモに改行があると取り込みに失敗する）
/// - 引用符は削除する（MF は摘要に引用符があると取り込みに失敗する）
/// - カンマは「、」に置き換える（列の区切りと取り違えないように）
/// - 先頭が `=` `+` `-` `@` の値は、Excel などで式として読まれるので先頭に `'` を付ける
fn safe_cell(raw: &str) -> (String, bool) {
    let mut s = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\r' | '\n' | '\t' | '\u{3000}' => s.push(' '),
            '"' | '\u{201C}' | '\u{201D}' | '\u{2018}' | '\u{2019}' => {}
            ',' | '\u{FF0C}' => s.push('、'),
            _ => s.push(c),
        }
    }
    // 連続する空白を 1 つに
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c == ' ' {
            space = true;
            continue;
        }
        if space && !out.is_empty() {
            out.push(' ');
        }
        space = false;
        out.push(c);
    }
    let escaped = out.starts_with(['=', '+', '-', '@']);
    if escaped {
        out.insert(0, '\'');
    }
    (out, escaped)
}

/// 文字数で切り詰める。戻り値は（切り詰めた値, 切ったか）
fn truncate_chars(s: &str, max_chars: usize) -> (String, bool) {
    if s.chars().count() <= max_chars {
        return (s.to_string(), false);
    }
    (s.chars().take(max_chars).collect(), true)
}

/// Shift_JIS に入れる前の正規化（波ダッシュ・全角マイナスは CP932 に無いので、CP932 に有る文字へ）
fn for_shift_jis(s: &str) -> String {
    s.nfc()
        .map(|c| match c {
            '\u{301C}' => '\u{FF5E}',
            '\u{2212}' => '\u{FF0D}',
            _ => c,
        })
        .collect()
}

fn join_row(cells: &[String]) -> String {
    cells
        .iter()
        .map(|c| quote_if_needed(c))
        .collect::<Vec<_>>()
        .join(",")
}

/// セルにカンマ・引用符・改行が含まれるときだけ RFC 4180 の引用符を付ける。
/// [`safe_cell`] を通した値にはこれらの文字は残らないので、通常は引用符なしで出る。
fn quote_if_needed(cell: &str) -> String {
    if cell.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_string()
    }
}

fn join_names(names: &BTreeSet<String>) -> String {
    names.iter().cloned().collect::<Vec<_>>().join("・")
}

/// 税区分の一覧（設定の検査用）
pub fn tax_class_names(money: &MoneySettings) -> BTreeMap<String, String> {
    money
        .tax_classes
        .iter()
        .map(|(k, v)| (k.clone(), v.name.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::billing::{draft_invoices, BillingSettings, InvoiceSource};
    use super::super::{AmountBasis, MoneySettings, TaxClass};
    use super::*;

    // 社名はすべて架空（テスト用）
    const MIDORI: &str = "株式会社テストミドリ";
    const SORA: &str = "有限会社テストソラ";

    fn entry(id: &str, company: &str, amount: Yen, month: &str) -> AccountingEntry {
        AccountingEntry {
            deal_id: id.to_string(),
            company: company.to_string(),
            amount,
            accounting_month: month.to_string(),
            item: "求人掲載料".to_string(),
            ..AccountingEntry::default()
        }
    }

    /// 税込か税抜かの注意以外の警告（決まるまで必ず出すので、数を数えるときに外す）
    fn other_warnings(f: &AccountingFile) -> Vec<&String> {
        f.warnings
            .iter()
            .filter(|w| !w.contains("税込か税抜か"))
            .collect()
    }

    #[test]
    fn 既定では_plus_の33列で_件数と合計が合う() {
        let entries = vec![
            entry("1001", MIDORI, 110_000, "2026-11"),
            entry("1002", SORA, 220_000, "2026-11"),
        ];
        let f = build(&entries, &AccountingSettings::default());
        assert_eq!(f.format, Format::MfAccountingPlus);
        assert_eq!(f.columns.len(), 33);
        assert_eq!(f.columns[0], "取引No");
        assert_eq!(f.columns[32], "最終更新日時");
        assert_eq!(f.input_count, 2);
        assert_eq!(f.count, 2);
        assert_eq!(f.line_count, 2);
        assert_eq!(f.total, 330_000);
        assert_eq!(f.tax_total, 30_000);
        assert_eq!(f.file_name, "accounting-2026-11.csv");
        assert!(other_warnings(&f).is_empty(), "{:?}", f.warnings);
        // 税込か税抜かは決まるまで注意を出す
        assert!(f.warnings.iter().any(|w| w.contains("税込か税抜か")));

        // 1 行目: 借方 = 貸方 = 金額
        let row = &f.rows[0];
        assert_eq!(f.value(row, "取引No"), Some("1"));
        assert_eq!(f.value(row, "取引日"), Some("2026/11/30"));
        assert_eq!(f.value(row, "借方勘定科目"), Some("売掛金"));
        assert_eq!(f.value(row, "借方税区分"), Some("対象外"));
        assert_eq!(f.value(row, "借方金額(円)"), Some("110000"));
        assert_eq!(f.value(row, "貸方勘定科目"), Some("売上高"));
        assert_eq!(f.value(row, "貸方税区分"), Some("課税売上10%"));
        assert_eq!(f.value(row, "貸方金額(円)"), Some("110000"));
        assert_eq!(
            f.value(row, "摘要"),
            Some("株式会社テストミドリ 求人掲載料 2026-11分")
        );
        assert_eq!(f.value(row, "仕訳メモ"), Some("取引 1001 計上月 2026-11"));
        // Plus は取引先をコードで照合するので、社名は入れない
        assert_eq!(f.value(row, "借方取引先コード"), Some(""));
    }

    #[test]
    fn 見出し行は公式の項目名のまま() {
        let f = build(&[], &AccountingSettings::default());
        let mut lines = f.csv_text.split("\r\n");
        let header: Vec<&str> = lines.next().unwrap().split(',').collect();
        assert_eq!(header.len(), 33);
        assert_eq!(header[1], "取引日");
        assert_eq!(header[12], "借方金額(円)");
        assert_eq!(header[13], "借方税額手入力");
        assert_eq!(header[24], "貸方金額(円)");
        assert_eq!(header[25], "貸方税額手入力");
        assert_eq!(header[26], "摘要");
    }

    #[test]
    fn 未決の列は空で_一覧に出る() {
        let entries = vec![entry("1001", MIDORI, 110_000, "2026-11")];
        let f = build(&entries, &AccountingSettings::default());
        let undecided: BTreeSet<&str> = f.undecided.iter().map(|u| u.column.as_str()).collect();
        assert!(undecided.contains("借方部門コード"));
        assert!(undecided.contains("借方取引先コード"));
        assert!(undecided.contains("タグ"));
        // 未決の列は、どの行でも空
        for row in &f.rows {
            for u in &f.undecided {
                assert_eq!(f.value(row, &u.column), Some(""), "{}", u.column);
            }
        }
        // 値を入れていない列は、全部が未決の一覧に出ている
        let filled: BTreeSet<&str> = [
            "取引No",
            "取引日",
            "借方勘定科目",
            "借方税区分",
            "借方金額(円)",
            "貸方勘定科目",
            "貸方税区分",
            "貸方金額(円)",
            "摘要",
            "仕訳メモ",
        ]
        .into_iter()
        .collect();
        for (i, col) in f.columns.iter().enumerate() {
            if filled.contains(col.as_str()) {
                continue;
            }
            assert!(
                undecided.contains(col.as_str()),
                "{col} が未決の一覧にありません"
            );
            assert_eq!(f.rows[0][i], "");
        }
    }

    #[test]
    fn 税額と日時の列も未決の一覧に理由つきで出る() {
        let f = build(&[], &AccountingSettings::default());
        let reason = |name: &str| {
            f.undecided
                .iter()
                .find(|u| u.column == name)
                .map(|u| u.reason.clone())
                .unwrap_or_else(|| panic!("{name} が未決にありません"))
        };
        assert!(reason("借方税額手入力").contains("税込なら空でよい"));
        assert!(reason("貸方税額手入力").contains("税込なら空でよい"));
        assert!(reason("作成日時").contains("入力不要"));
        assert!(reason("最終更新日時").contains("入力不要"));

        let f = build(
            &[],
            &AccountingSettings {
                format: Format::MfAccounting,
                ..AccountingSettings::default()
            },
        );
        let reason = |name: &str| {
            f.undecided
                .iter()
                .find(|u| u.column == name)
                .map(|u| u.reason.clone())
                .unwrap_or_else(|| panic!("{name} が未決にありません"))
        };
        assert!(reason("借方税額").contains("0 か空欄"));
        assert!(reason("貸方税額").contains("0 か空欄"));
        assert!(reason("作成者").contains("入力不要"));
        assert!(reason("最終更新者").contains("入力不要"));
        // 33 列の形にだけある列は、27 列の形では出さない
        assert!(!f.undecided.iter().any(|u| u.column.ends_with("税額手入力")));
    }

    #[test]
    fn 標準の27列にも切り替えられる() {
        let settings = AccountingSettings {
            format: Format::MfAccounting,
            ..AccountingSettings::default()
        };
        let entries = vec![entry("1001", MIDORI, 110_000, "2026-11")];
        let f = build(&entries, &settings);
        assert_eq!(f.columns.len(), 27);
        assert_eq!(f.columns[26], "最終更新者");
        // 標準のほうは取引先を名称で入れられる
        let row = &f.rows[0];
        assert_eq!(f.value(row, "借方取引先"), Some(MIDORI));
        assert_eq!(f.value(row, "貸方取引先"), Some(MIDORI));
        assert_eq!(f.value(row, "借方金額(円)"), Some("110000"));
        assert_eq!(f.value(row, "貸方金額(円)"), Some("110000"));
        assert!(f.format_source.contains("27 列"));
    }

    #[test]
    fn 税抜_内税_は貸方税額手入力に税額が入る() {
        let settings = AccountingSettings {
            bookkeeping: Bookkeeping::TaxExclusiveInner,
            ..AccountingSettings::default()
        };
        let entries = vec![entry("1001", MIDORI, 108_000, "2026-11")];
        let f = build(&entries, &settings);
        let row = &f.rows[0];
        assert_eq!(f.value(row, "借方金額(円)"), Some("108000"));
        assert_eq!(f.value(row, "貸方金額(円)"), Some("108000"));
        // 108,000 * 1000 / 11000 = 9818.18... → 切り捨て
        assert_eq!(f.value(row, "貸方税額手入力"), Some("9818"));
        assert_eq!(f.value(row, "借方税額手入力"), Some(""));
        assert_eq!(f.tax_total, 9_818);
        assert!(other_warnings(&f).is_empty(), "{:?}", f.warnings);
    }

    #[test]
    fn 標準27列の形で税抜_内税_なら税額が消えることを注意する() {
        let settings = AccountingSettings {
            format: Format::MfAccounting,
            bookkeeping: Bookkeeping::TaxExclusiveInner,
            ..AccountingSettings::default()
        };
        let entries = vec![entry("1001", MIDORI, 108_000, "2026-11")];
        let f = build(&entries, &settings);
        // 27 列の形には「貸方税額手入力」が無いので、税額は出ない
        assert_eq!(f.value(&f.rows[0], "貸方税額"), Some(""));
        assert_eq!(f.value(&f.rows[0], "貸方金額(円)"), Some("108000"));
        // 黙って消さず、注意に出す（tax_total には数えているので気づけない）
        assert!(
            f.warnings
                .iter()
                .any(|w| w.contains("消費税額を入れる列がありません")),
            "{:?}",
            f.warnings
        );
        assert_eq!(f.tax_total, 9_818);
    }

    #[test]
    fn 税抜_別記_は同じ取引Noの2行で貸借が合う() {
        let settings = AccountingSettings {
            bookkeeping: Bookkeeping::TaxExclusiveSeparate,
            ..AccountingSettings::default()
        };
        let entries = vec![entry("1001", MIDORI, 108_000, "2026-11")];
        let f = build(&entries, &settings);
        assert_eq!(f.count, 1);
        assert_eq!(f.line_count, 2);
        let (r1, r2) = (&f.rows[0], &f.rows[1]);
        assert_eq!(f.value(r1, "取引No"), Some("1"));
        assert_eq!(f.value(r2, "取引No"), Some("1"));
        assert_eq!(f.value(r1, "取引日"), f.value(r2, "取引日"));
        assert_eq!(f.value(r1, "借方金額(円)"), Some("108000"));
        assert_eq!(f.value(r1, "貸方金額(円)"), Some("98182"));
        assert_eq!(f.value(r2, "借方金額(円)"), Some(""));
        assert_eq!(f.value(r2, "借方勘定科目"), Some(""));
        assert_eq!(f.value(r2, "貸方勘定科目"), Some("仮受消費税"));
        assert_eq!(f.value(r2, "貸方金額(円)"), Some("9818"));
        // 借方合計 = 貸方合計
        let debit: i64 = f
            .rows
            .iter()
            .filter_map(|r| f.value(r, "借方金額(円)"))
            .filter(|v| !v.is_empty())
            .map(|v| v.parse::<i64>().unwrap())
            .sum();
        let credit: i64 = f
            .rows
            .iter()
            .filter_map(|r| f.value(r, "貸方金額(円)"))
            .filter(|v| !v.is_empty())
            .map(|v| v.parse::<i64>().unwrap())
            .sum();
        assert_eq!(debit, credit);
        assert_eq!(debit, f.total);
    }

    #[test]
    fn 端数の決まりは設定1か所で効く() {
        let entries = vec![entry("1001", MIDORI, 108_000, "2026-11")];
        let mut money = MoneySettings::default();
        money.rounding = super::super::Rounding::Ceil;
        let settings = AccountingSettings {
            money,
            bookkeeping: Bookkeeping::TaxExclusiveInner,
            ..AccountingSettings::default()
        };
        let f = build(&entries, &settings);
        assert_eq!(f.value(&f.rows[0], "貸方税額手入力"), Some("9819"));
    }

    #[test]
    fn 税抜の設定では会計ファイルも税抜として計算する() {
        // 請求書と同じ設定（money.amount_basis）を使う。片方だけ変えると金額が食い違う
        let money = MoneySettings {
            amount_basis: AmountBasis::Exclusive,
            ..MoneySettings::default()
        };
        let settings = AccountingSettings {
            money: money.clone(),
            ..AccountingSettings::default()
        };
        let entries = vec![entry("1001", MIDORI, 100_000, "2026-11")];
        let f = build(&entries, &settings);
        // 税抜 100,000 → 税込 110,000
        assert_eq!(f.value(&f.rows[0], "借方金額(円)"), Some("110000"));
        assert_eq!(f.value(&f.rows[0], "貸方金額(円)"), Some("110000"));
        assert_eq!(f.total, 110_000);
        assert_eq!(f.tax_total, 10_000);
        // 決まるまでは注意を出す
        assert!(f.warnings.iter().any(|w| w.contains("税抜")));

        // 請求書の下書きも同じ設定なら同じ金額になる
        let drafts = draft_invoices(
            &[InvoiceSource {
                deal_id: "1001".to_string(),
                company: MIDORI.to_string(),
                amount: 100_000,
                billing_month: "2026-11".to_string(),
                invoice_no: Some("T-90001".to_string()),
                ..InvoiceSource::default()
            }],
            &BillingSettings {
                money,
                issuer: "株式会社テスト請求元".to_string(),
                ..BillingSettings::default()
            },
        );
        assert_eq!(drafts.drafts[0].total, f.total);
        assert_eq!(drafts.drafts[0].subtotal, 100_000);
    }

    #[test]
    fn 同じ取引_同じ計上月は1件だけ出す() {
        let entries = vec![
            entry("1001", MIDORI, 110_000, "2026-11"),
            entry("1001", MIDORI, 110_000, "2026-11"),
            // 同じ取引でも計上月が違えば別
            entry("1001", MIDORI, 110_000, "2026-12"),
        ];
        let f = build(&entries, &AccountingSettings::default());
        assert_eq!(f.input_count, 3);
        assert_eq!(f.count, 2);
        assert_eq!(f.total, 220_000);
        assert!(f
            .warnings
            .iter()
            .any(|w| w.contains("同じ取引・同じ計上月") && w.contains("取引 1001")));
    }

    #[test]
    fn 同じ取引で金額が違えば_出さなかった金額も注意に出す() {
        let entries = vec![
            // 出せない行（0 円）は、後の行を止めない
            entry("1001", MIDORI, 0, "2026-11"),
            entry("1001", MIDORI, 110_000, "2026-11"),
            entry("1001", MIDORI, 55_000, "2026-11"),
        ];
        let f = build(&entries, &AccountingSettings::default());
        assert_eq!((f.count, f.total), (1, 110_000));
        assert!(
            f.warnings
                .iter()
                .any(|w| w.contains("金額が違います") && w.contains("55000")),
            "{:?}",
            f.warnings
        );
    }

    #[test]
    fn 会社名が空なら注意する() {
        let entries = vec![entry("1001", "", 110_000, "2026-11")];
        let f = build(&entries, &AccountingSettings::default());
        assert_eq!(f.count, 1);
        assert!(f.warnings.iter().any(|w| w.contains("会社名が空")));
    }

    #[test]
    fn 式として読まれる値を無害化する() {
        let mut e = entry("1001", "=SUM(A1:A2)", 110_000, "2026-11");
        e.item = "+1".to_string();
        e.memo = "@SUM(1)".to_string();
        let f = build(&[e], &AccountingSettings::default());
        let row = &f.rows[0];
        let summary = f.value(row, "摘要").unwrap();
        assert!(summary.starts_with("'="), "{summary}");
        assert!(f
            .warnings
            .iter()
            .any(|w| w.contains("式として読まれないよう")));
        // 数字と日付は式にならないのでそのまま
        assert_eq!(f.value(row, "取引No"), Some("1"));
        assert_eq!(f.value(row, "借方金額(円)"), Some("110000"));
    }

    #[test]
    fn セルにカンマ_引用符_改行を残さない() {
        let mut e = entry("1001", "株式会社テスト\"ミドリ,二号", 110_000, "2026-11");
        e.item = "求人\r\n掲載料".to_string();
        e.memo = "メモ\tです".to_string();
        let settings = AccountingSettings {
            summary_template: "{company} {item} {memo}".to_string(),
            ..AccountingSettings::default()
        };
        let f = build(&[e], &settings);
        for row in &f.rows {
            for cell in row {
                assert!(!cell.contains([',', '"', '\r', '\n', '\t']), "{cell}");
            }
        }
        // CSV としても 1 行 = 33 列
        for line in f.csv_text.lines() {
            assert_eq!(line.split(',').count(), 33, "{line}");
        }
    }

    #[test]
    fn 文字コードと改行を明示する() {
        let entries = vec![entry("1001", MIDORI, 110_000, "2026-11")];

        let sjis = build(&entries, &AccountingSettings::default());
        assert_eq!(sjis.encoding, Encoding::ShiftJis);
        assert_eq!(sjis.newline, Newline::Crlf);
        assert!(sjis.csv_text.contains("\r\n"));
        let bytes = sjis.bytes();
        // Shift_JIS では日本語が 2 バイト、CRLF は 0D 0A
        assert!(bytes.windows(2).any(|w| w == [0x0D, 0x0A]));
        let (decoded, _, had_errors) = encoding_rs::SHIFT_JIS.decode(&bytes);
        assert!(!had_errors);
        assert!(decoded.contains(MIDORI));

        let utf8 = build(
            &entries,
            &AccountingSettings {
                encoding: Encoding::Utf8Bom,
                newline: Newline::Lf,
                ..AccountingSettings::default()
            },
        );
        assert_eq!(utf8.encoding, Encoding::Utf8Bom);
        assert_eq!(utf8.newline, Newline::Lf);
        assert!(!utf8.csv_text.contains('\r'));
        let bytes = utf8.bytes();
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        assert!(String::from_utf8(bytes[3..].to_vec())
            .unwrap()
            .contains(MIDORI));
    }

    #[test]
    fn shift_jis_で表せない文字は警告する() {
        let entries = vec![entry("1001", "株式会社テスト𠮷ミドリ", 110_000, "2026-11")];
        let f = build(&entries, &AccountingSettings::default());
        assert!(
            f.warnings
                .iter()
                .any(|w| w.contains("Shift_JIS で表せない")),
            "{:?}",
            f.warnings
        );
    }

    #[test]
    fn 出さない取引は理由つきの警告になる() {
        let entries = vec![
            entry("1001", MIDORI, 110_000, "2026-11"),
            entry("1002", SORA, 0, "2026-11"),
            entry("1003", "合同会社テストツキ", 55_000, "2026/11"),
            AccountingEntry {
                deal_id: "1004".to_string(),
                company: "株式会社テストカゼ".to_string(),
                amount: 55_000,
                accounting_month: "2026-11".to_string(),
                tax_class: "taxable_8".to_string(),
                ..AccountingEntry::default()
            },
        ];
        let f = build(&entries, &AccountingSettings::default());
        assert_eq!(f.input_count, 4);
        assert_eq!(f.count, 1);
        assert_eq!(f.total, 110_000);
        let others = other_warnings(&f);
        assert_eq!(others.len(), 3, "{:?}", f.warnings);
        assert!(others
            .iter()
            .any(|w| w.contains("取引 1002") && w.contains("0 以下")));
        assert!(others
            .iter()
            .any(|w| w.contains("取引 1003") && w.contains("YYYY-MM")));
        assert!(others
            .iter()
            .any(|w| w.contains("取引 1004") && w.contains("税区分")));
    }

    #[test]
    fn 摘要が上限を超えると切り詰めて警告する() {
        let mut e = entry("1001", MIDORI, 110_000, "2026-11");
        e.item = "あ".repeat(300);
        let f = build(&[e], &AccountingSettings::default());
        let summary = f.value(&f.rows[0], "摘要").unwrap();
        assert_eq!(summary.chars().count(), MAX_TEXT_CHARS);
        assert!(f.warnings.iter().any(|w| w.contains("切り詰め")));
    }

    #[test]
    fn 取引日があればそれを使い_計上月と違えば警告する() {
        let mut e = entry("1001", MIDORI, 110_000, "2026-11");
        e.accounting_date = Some(NaiveDate::from_ymd_opt(2026, 11, 15).unwrap());
        let f = build(&[e.clone()], &AccountingSettings::default());
        assert_eq!(f.value(&f.rows[0], "取引日"), Some("2026/11/15"));
        assert!(other_warnings(&f).is_empty(), "{:?}", f.warnings);

        e.accounting_date = Some(NaiveDate::from_ymd_opt(2026, 12, 1).unwrap());
        let f = build(&[e], &AccountingSettings::default());
        assert_eq!(f.value(&f.rows[0], "取引日"), Some("2026/12/01"));
        assert!(f.warnings.iter().any(|w| w.contains("計上月")));
    }

    #[test]
    fn 複数の計上月が混ざると警告する() {
        let entries = vec![
            entry("1001", MIDORI, 110_000, "2026-10"),
            entry("1002", SORA, 220_000, "2026-11"),
        ];
        let f = build(&entries, &AccountingSettings::default());
        assert!(f.warnings.iter().any(|w| w.contains("計上月が 2 種類")));
        assert_eq!(f.file_name, "accounting-2026-10.csv");
    }

    #[test]
    fn 設定は_json_で往復できる() {
        let s = AccountingSettings::default();
        let json = serde_json::to_string(&s).unwrap();
        let back: AccountingSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
        let empty: AccountingSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, AccountingSettings::default());
    }

    #[test]
    fn 取引no_は9桁まで() {
        let settings = AccountingSettings {
            first_no: 999_999_999,
            ..AccountingSettings::default()
        };
        let entries = vec![
            entry("1001", MIDORI, 110_000, "2026-11"),
            entry("1002", SORA, 110_000, "2026-11"),
        ];
        let f = build(&entries, &settings);
        assert_eq!(f.count, 1);
        assert!(f.warnings.iter().any(|w| w.contains("9 桁")));
    }

    #[test]
    fn 税区分ごとに名前と税率が設定で変わる() {
        let mut money = MoneySettings::default();
        money.tax_classes.insert(
            "taxable_8".to_string(),
            TaxClass::new("課税売上8%（軽減）", 800),
        );
        money
            .tax_classes
            .insert("exempt".to_string(), TaxClass::new("非課税売上", 0));
        let settings = AccountingSettings {
            money,
            ..AccountingSettings::default()
        };
        let entries = vec![
            AccountingEntry {
                tax_class: "taxable_8".to_string(),
                ..entry("1001", MIDORI, 108_000, "2026-11")
            },
            AccountingEntry {
                tax_class: "exempt".to_string(),
                ..entry("1002", SORA, 108_000, "2026-11")
            },
        ];
        let f = build(&entries, &settings);
        assert_eq!(
            f.value(&f.rows[0], "貸方税区分"),
            Some("課税売上8%（軽減）")
        );
        assert_eq!(f.value(&f.rows[1], "貸方税区分"), Some("非課税売上"));
        // 8%: 108,000 * 800 / 10800 = 8000
        assert_eq!(f.value(&f.rows[0], "貸方金額(円)"), Some("108000"));
        assert_eq!(f.tax_total, 8_000);
        assert_eq!(tax_class_names(&settings.money).len(), 3);
    }
}
