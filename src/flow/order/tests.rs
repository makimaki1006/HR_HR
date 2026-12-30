//! 申込書を読む・1 次チェックの照合・CloudSign の口の試験。値はすべて架空 (社名は作ったもの)。

use chrono::NaiveDate;

use super::cloudsign::{
    classify, link_keys, list_query_pairs, title_addressee, CloudSignConfig, CloudSignEnv,
    Document, DocumentList, ListQuery, STATUS_SIGNED,
};
use super::first_check::{
    first_check, split_company, CheckField, CheckOutcome, DealValues, FirstCheckConfig, Verdict,
};
use super::read_form::{
    normalize_lines, parse_amount, parse_date, parse_date_range, parse_months, read_form_text,
    FormLabels, FormLine, OrderForm,
};

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).expect("日付")
}

fn labels() -> FormLabels {
    FormLabels::default()
}

// ---------------------------------------------------------------------------
// read_form: 見出しと値
// ---------------------------------------------------------------------------

/// 「見出し: 値」が 1 行に並ぶ形 (架空の申込書)。
const LABELED: &str = "\
宛名 株式会社テスト興業御中
法人名 株式会社テスト興業
プラン プレミアムプラン
単価 300,000円
数量 12 か月
開始日 2026/8/10
利用期間 2026/8/10 ～ 2027/8/9
小計(税別) 3,600,000円
消費税 360,000円
総計(税込) 3,960,000円
";

#[test]
fn labeled_same_line() {
    let f = read_form_text(LABELED, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.corporate_name.as_deref(), Some("株式会社テスト興業"));
    assert_eq!(f.subtotal, Some(3_600_000));
    assert_eq!(f.tax, Some(360_000));
    assert_eq!(f.total, Some(3_960_000));
    assert_eq!(f.lines.len(), 1, "{:?}", f.unreadable);
    let l = &f.lines[0];
    assert_eq!(l.plan.as_deref(), Some("プレミアムプラン"));
    assert_eq!(l.unit_price, Some(300_000));
    assert_eq!(l.months, Some(12));
    assert_eq!(l.start, Some(d(2026, 8, 10)));
    assert_eq!(l.period, Some((d(2026, 8, 10), d(2027, 8, 9))));
    assert!(f.unreadable.is_empty(), "{:?}", f.unreadable);
    // 根拠 (どの行から読んだか) が残る
    assert_eq!(
        f.quotes.get("subtotal").map(String::as_str),
        Some("小計(税別) 3,600,000円")
    );
}

#[test]
fn labeled_next_line() {
    let text = "宛名\n株式会社テスト興業御中\n小計\n3,600,000\n";
    let f = read_form_text(text, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(3_600_000));
    assert_eq!(
        f.quotes.get("addressee").map(String::as_str),
        Some("株式会社テスト興業御中")
    );
}

#[test]
fn labeled_value_is_cut_at_other_label() {
    // 1 行に複数の見出しが並ぶときは、ほかの見出しの前で切る
    let text = "宛名 株式会社テスト興業御中 発行日 2026/12/30\n小計 3,600,000 税額 360,000\n";
    let f = read_form_text(text, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(3_600_000));
    assert_eq!(f.tax, Some(360_000));
}

#[test]
fn addressee_by_suffix_when_no_label() {
    let text =
        "【「リクロジ」サービス利用申込書兼見積書】\n株式会社テスト興業御中\n小計 3,600,000\n";
    let f = read_form_text(text, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(3_600_000));
}

#[test]
fn unreadable_fields_stay_empty() {
    // 申込書ではない文書。欄は全部空で、読めなかったことが分かる
    let f = read_form_text("これは申込書ではない何かの文書です。", &labels());
    assert_eq!(f.addressee, None);
    assert_eq!(f.corporate_name, None);
    assert_eq!(f.subtotal, None);
    assert_eq!(f.tax, None);
    assert_eq!(f.total, None);
    assert!(f.lines.is_empty());
    assert!(f.unreadable.iter().any(|u| u.starts_with("宛名")));
    assert!(f.unreadable.iter().any(|u| u.starts_with("小計")));
    assert!(f.unreadable.iter().any(|u| u.starts_with("明細")));
}

#[test]
fn values_without_labels_are_not_read() {
    // 見出しが無ければ、値らしい並びがあっても読まない (推測で埋めない)
    let f = read_form_text("プレミアムプラン 300,000 12 か月 2026/8/10", &labels());
    assert!(f.lines.is_empty());
    assert_eq!(f.subtotal, None);
    assert_eq!(f.total, None);
}

#[test]
fn unreadable_value_is_empty_with_reason() {
    let f = read_form_text("開始日 2026/13/45\n小計 たくさん\n", &labels());
    assert!(f.lines.is_empty());
    assert_eq!(f.subtotal, None);
    assert!(f
        .unreadable
        .iter()
        .any(|u| u.starts_with("開始日: 値を読めません")));
    assert!(f
        .unreadable
        .iter()
        .any(|u| u.starts_with("小計(税別): 値を読めません")));
}

#[test]
fn multiple_header_labels_are_not_guessed() {
    // 見出しが並んでいるだけ (表の頭) は、値を 1 つに決められないので読まない
    let f = read_form_text("小計 税額 総計\n3,600,000 360,000 3,960,000\n", &labels());
    assert_eq!(f.subtotal, None);
    assert_eq!(f.tax, None);
    assert_eq!(f.total, None);
    assert!(f
        .unreadable
        .iter()
        .any(|u| u.starts_with("小計(税別): 見出しが複数")));
}

// ---------------------------------------------------------------------------
// read_form: 明細の表
// ---------------------------------------------------------------------------

const TABLE: &str = "\
【「リクロジ」サービス利用申込書兼見積書】
株式会社テスト興業御中
法人名 株式会社テスト興業
品目 利用期間 単価 数量 合計
プレミアムプラン 2026/8/10 ～ 2027/8/9 300,000 12 か月 3,600,000
掲載枠追加 2026/8/10 ～ 2027/8/9 50,000 12 か月 600,000
小計 4,200,000
消費税 420,000
総計 4,620,000
備考 初回支払は 2026/9/30 までに一括
";

#[test]
fn table_rows() {
    let f = read_form_text(TABLE, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(4_200_000));
    assert_eq!(f.tax, Some(420_000));
    assert_eq!(f.total, Some(4_620_000));
    assert_eq!(f.lines.len(), 2, "{:?}", f.unreadable);
    assert_eq!(f.lines[0].plan.as_deref(), Some("プレミアムプラン"));
    assert_eq!(f.lines[0].unit_price, Some(300_000));
    assert_eq!(f.lines[0].months, Some(12));
    assert_eq!(f.lines[0].start, Some(d(2026, 8, 10)));
    assert_eq!(f.lines[0].period, Some((d(2026, 8, 10), d(2027, 8, 9))));
    assert_eq!(f.lines[1].plan.as_deref(), Some("掲載枠追加"));
    assert_eq!(f.lines[1].unit_price, Some(50_000));
    assert!(f.unreadable.is_empty(), "{:?}", f.unreadable);
}

#[test]
fn table_stops_at_notes_and_totals() {
    // 備考の行 (日付が入っている) は明細に数えない
    let f = read_form_text(TABLE, &labels());
    assert!(f.lines.iter().all(|l| l.plan.as_deref() != Some("備考")));
    assert_eq!(f.lines.len(), 2);
}

#[test]
fn table_reads_at_most_max_lines() {
    let mut text = String::from("品目 利用期間 単価 数量\n");
    for i in 1..=7 {
        text.push_str(&format!(
            "プラン{} 2026/8/10 ～ 2027/8/9 {},000 12 か月\n",
            i,
            100 + i
        ));
    }
    let f = read_form_text(&text, &labels());
    assert_eq!(f.lines.len(), 5);
    assert_eq!(f.lines[4].plan.as_deref(), Some("プラン5"));
}

#[test]
fn table_without_typed_values_has_no_rows() {
    let f = read_form_text("品目 利用期間 単価 数量\nオプションなし\n", &labels());
    assert!(f.lines.is_empty());
    assert!(f
        .unreadable
        .iter()
        .any(|u| u == "明細: 見出しの行の後に値が見つかりません"));
}

#[test]
fn unit_price_not_read_without_its_header() {
    // 見出しに単価の列が無ければ、合計を単価と読み違えない
    let f = read_form_text(
        "品目 利用期間 数量\nプレミアムプラン 2026/8/10 ～ 2027/8/9 12 か月 3,600,000\n",
        &labels(),
    );
    assert_eq!(f.lines.len(), 1);
    assert_eq!(f.lines[0].unit_price, None);
    assert_eq!(f.lines[0].months, Some(12));
    assert!(!f.unreadable.iter().any(|u| u.contains("単価")));
}

#[test]
fn negative_unit_price_in_discount_row() {
    // 値引の行は単価が負。区切りの `-` を負と読み違えない
    let f = read_form_text(
        "品目 利用期間 単価 数量\nプレミアムプラン 2026/8/10 - 2027/8/9 300,000 12 か月 3,600,000\n割引(月額) 2026/8/10 - 2027/8/9 -30,000 12 か月 -360,000\n",
        &labels(),
    );
    assert_eq!(f.lines.len(), 2, "{:?}", f.unreadable);
    assert_eq!(f.lines[0].unit_price, Some(300_000));
    assert_eq!(f.lines[0].months, Some(12));
    assert_eq!(f.lines[1].plan.as_deref(), Some("割引(月額)"));
    assert_eq!(f.lines[1].unit_price, Some(-30_000));
}

#[test]
fn labeled_negative_amount() {
    let f = read_form_text("単価 -30,000\n", &labels());
    assert_eq!(f.lines[0].unit_price, Some(-30_000));
}

#[test]
fn row_number_prefix_is_dropped() {
    let f = read_form_text(
        "品目 利用期間 単価 数量\n1 プレミアムプラン 2026/8/10 ～ 2027/8/9 300,000 12 か月\n",
        &labels(),
    );
    assert_eq!(f.lines[0].plan.as_deref(), Some("プレミアムプラン"));
}

#[test]
fn row_with_conflicting_start_dates() {
    // 開始日の欄と利用期間の始まりが食い違うときは、開始日を読まない
    let f = read_form_text(
        "品目 利用期間 開始日\nプレミアムプラン 2026/8/10 ～ 2027/8/9 2026/9/1\n",
        &labels(),
    );
    assert_eq!(f.lines.len(), 1);
    assert_eq!(f.lines[0].start, None);
    assert_eq!(f.lines[0].period, Some((d(2026, 8, 10), d(2027, 8, 9))));
    assert!(f.unreadable.iter().any(|u| u.contains("開始日が 2 つ以上")));
}

#[test]
fn glued_numbers_do_not_shift_the_date() {
    // 桁がくっついても、日付を 93 日とは読まない
    assert_eq!(parse_date("2027/8/9300,000"), None);
    let f = read_form_text(
        "品目 利用期間 単価\nプレミアムプラン 2026/8/10-2027/8/9300,000\n",
        &labels(),
    );
    assert_eq!(f.lines.len(), 1);
    assert_eq!(f.lines[0].period, Some((d(2026, 8, 10), d(2027, 8, 9))));
    assert_eq!(f.lines[0].unit_price, Some(300_000));
}

// ---------------------------------------------------------------------------
// read_form: 表記の違い
// ---------------------------------------------------------------------------

#[test]
fn normalize_lines_unifies_width_and_dashes() {
    let lines = normalize_lines(
        "宛名　（株）テスト興業\r\n期間 ２０２６／８／１０～２０２７／８／９　　１２　か月\n\n",
    );
    assert_eq!(lines[0], "宛名 (株)テスト興業");
    assert_eq!(lines[1], "期間 2026/8/10-2027/8/9 12 か月");
    assert_eq!(lines.len(), 2);
}

#[test]
fn parse_date_variants() {
    for s in [
        "2026/8/10",
        "2026-08-10",
        "2026.8.10",
        "2026年8月10日",
        "令和8年8月10日",
        "R8.8.10",
        "２０２６年８月１０日",
    ] {
        assert_eq!(parse_date(s), Some(d(2026, 8, 10)), "{s}");
    }
    assert_eq!(parse_date("令和元年8月10日"), Some(d(2019, 8, 10)));
    assert_eq!(parse_date("平成30年8月10日"), Some(d(2018, 8, 10)));
    assert_eq!(parse_date("昭和64年1月7日"), Some(d(1989, 1, 7)));
    assert_eq!(parse_date("H31.4.30"), Some(d(2019, 4, 30)));
    // 読めないものは読まない
    for s in [
        "2026/13/1",
        "2026/2/30",
        "8月10日",
        "2026/8",
        "2026/8/10 2026/8/11",
        "",
    ] {
        assert_eq!(parse_date(s), None, "{s}");
    }
}

#[test]
fn parse_date_range_variants() {
    assert_eq!(
        parse_date_range("2026/8/10 ～ 2027/8/9"),
        Some((d(2026, 8, 10), d(2027, 8, 9)))
    );
    assert_eq!(
        parse_date_range("令和8年8月10日〜令和9年8月9日"),
        Some((d(2026, 8, 10), d(2027, 8, 9)))
    );
    assert_eq!(parse_date_range("2026/8/10"), None);
    assert_eq!(parse_date_range("2026/8/10 - 2027/8/9 - 2028/8/9"), None);
}

#[test]
fn parse_amount_variants() {
    for s in [
        "3,600,000",
        "3,600,000円",
        "¥3,600,000",
        "3600000",
        "3,600,000円(税別)",
        " 3,600,000 ",
        "3,600,000-",
    ] {
        assert_eq!(parse_amount(s), Some(3_600_000), "{s}");
    }
    assert_eq!(parse_amount("-30,000"), Some(-30_000));
    // 数字以外が混ざれば読まない
    for s in ["3,600,000円 税額", "約3,600,000", "あいう", "", "円"] {
        assert_eq!(parse_amount(s), None, "{s}");
    }
}

#[test]
fn parse_months_variants() {
    for s in ["12か月", "12 ヶ月", "12カ月", "12箇月間", "12", "１２か月"] {
        assert_eq!(parse_months(s), Some(12), "{s}");
    }
    // 「12月」「1年」は月数と読まない
    for s in ["12月", "1年", "12 か月 6", ""] {
        assert_eq!(parse_months(s), None, "{s}");
    }
}

#[test]
fn labels_are_configurable() {
    let cfg: FormLabels = serde_json::from_str(
        r#"{"addressee": ["お宛先"], "subtotal": ["税抜合計"], "line_plan": ["サービス"]}"#,
    )
    .expect("設定");
    let f = read_form_text(
        "お宛先 株式会社テスト興業御中\n税抜合計 3,600,000\nサービス プレミアムプラン\n",
        &cfg,
    );
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(3_600_000));
    assert_eq!(f.lines[0].plan.as_deref(), Some("プレミアムプラン"));
    // 設定に無い見出しは読めない
    let g = read_form_text("宛名 株式会社テスト興業\n", &cfg);
    assert_eq!(g.addressee, None);
}

#[test]
fn unknown_label_key_is_rejected() {
    assert!(serde_json::from_str::<FormLabels>(r#"{"addresse": ["宛名"]}"#).is_err());
}

// ---------------------------------------------------------------------------
// read_form: PDF
// ---------------------------------------------------------------------------

/// 文字の入った最小の PDF を作る (英字だけ。日本語のフォントは使わない)。
fn tiny_pdf(lines: &[&str]) -> Vec<u8> {
    let mut content = String::from("BT /F1 12 Tf 50 800 Td\n");
    for (i, l) in lines.iter().enumerate() {
        if i > 0 {
            content.push_str("0 -20 Td\n");
        }
        content.push_str(&format!("({l}) Tj\n"));
    }
    content.push_str("ET\n");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for o in &offsets {
        out.push_str(&format!("{o:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

#[cfg(feature = "pdf")]
#[test]
fn pdf_uses_the_same_reader() {
    let cfg: FormLabels = serde_json::from_str(
        r#"{"addressee": ["Addressee"], "subtotal": ["Subtotal"], "line_plan": ["Plan"]}"#,
    )
    .expect("設定");
    let pdf = tiny_pdf(&[
        "Addressee: Test Corp",
        "Subtotal: 3,600,000",
        "Plan: Premium",
    ]);
    let f = super::read_form::read_form_pdf(&pdf, &cfg).expect("PDF を読める");
    assert_eq!(f.addressee.as_deref(), Some("Test Corp"));
    assert_eq!(f.subtotal, Some(3_600_000));
    assert_eq!(f.lines[0].plan.as_deref(), Some("Premium"));
}

#[test]
fn broken_pdf_is_an_error_not_a_guess() {
    assert!(super::read_form::read_form_pdf(b"not a pdf", &labels()).is_err());
}

// ---------------------------------------------------------------------------
// first_check
// ---------------------------------------------------------------------------

fn base_form() -> OrderForm {
    OrderForm {
        addressee: Some("株式会社テスト興業御中".into()),
        corporate_name: Some("株式会社テスト興業".into()),
        subtotal: Some(3_600_000),
        tax: Some(360_000),
        total: Some(3_960_000),
        lines: vec![FormLine {
            plan: Some("プレミアムプラン".into()),
            unit_price: Some(300_000),
            months: Some(12),
            start: Some(d(2026, 8, 10)),
            period: Some((d(2026, 8, 10), d(2027, 8, 9))),
            quote: None,
        }],
        unreadable: Vec::new(),
        quotes: Default::default(),
    }
}

fn base_deal() -> DealValues {
    DealValues {
        company: Some("株式会社テスト興業".into()),
        plan: Some("プレミアムプラン".into()),
        amount: Some(3_600_000),
        start: Some(d(2026, 8, 10)),
        months: Some(12),
        end: Some(d(2027, 8, 9)),
    }
}

fn outcome(r: &super::first_check::FirstCheckResult, field: CheckField) -> CheckOutcome {
    r.rows
        .iter()
        .find(|x| x.field == field)
        .map(|x| x.outcome)
        .unwrap_or_else(|| panic!("{} の行がありません", field.label()))
}

fn row_of<'a>(
    r: &'a super::first_check::FirstCheckResult,
    field: CheckField,
) -> &'a super::first_check::CheckRow {
    r.rows
        .iter()
        .find(|x| x.field == field)
        .unwrap_or_else(|| panic!("{} の行がありません", field.label()))
}

#[test]
fn all_match() {
    let r = first_check(&base_form(), &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::AllMatch, "{:?}", r);
    assert_eq!(r.rows.len(), 5);
    assert!(r.rows.iter().all(|x| x.outcome == CheckOutcome::Match));
    assert!(r.problems.is_empty());
    // 4 つの出し方だけ
    assert_eq!(
        [
            CheckOutcome::Match.label(),
            CheckOutcome::Mismatch.label(),
            CheckOutcome::MissingInDocument.label(),
            CheckOutcome::MissingInDeal.label()
        ],
        ["合っている", "違う", "書類に無い", "取引に無い"]
    );
}

#[test]
fn company_notation_differences_match() {
    let deal = base_deal();
    for addressee in [
        "株式会社テスト興業御中",
        "テスト興業株式会社御中",     // 株式会社の位置
        "㈱テスト興業御中",           // 略号
        "株式会社　テスト興業　御中", // 全角の空白
        "(株)テスト興業 御中",
    ] {
        let mut f = base_form();
        f.addressee = Some(addressee.into());
        f.corporate_name = None;
        let r = first_check(&f, &deal, &FirstCheckConfig::default());
        assert_eq!(
            outcome(&r, CheckField::Company),
            CheckOutcome::Match,
            "{addressee}"
        );
        assert_eq!(r.verdict, Verdict::AllMatch, "{addressee}: {:?}", r);
    }
}

#[test]
fn company_legal_form_differs() {
    let mut f = base_form();
    f.addressee = Some("有限会社テスト興業御中".into());
    f.corporate_name = None;
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Company);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(row.asserted);
    assert!(row.note.as_deref().unwrap_or("").contains("法人格"));
    assert_eq!(r.verdict, Verdict::Mismatch);
}

#[test]
fn company_legal_form_missing_on_one_side_is_not_asserted() {
    let mut f = base_form();
    f.addressee = Some("テスト興業御中".into());
    f.corporate_name = None;
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Company);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);
    assert_eq!(r.verdict, Verdict::NeedsReview);
}

#[test]
fn company_core_differs() {
    let mut f = base_form();
    f.addressee = Some("株式会社テスト精機御中".into());
    f.corporate_name = None;
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Company);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(row.asserted);
    assert_eq!(r.verdict, Verdict::Mismatch);
}

#[test]
fn split_company_parts() {
    let a = split_company("株式会社テスト興業御中");
    assert_eq!(a.legal, Some("株式会社"));
    assert_eq!(a.core, "テスト興業");
    let b = split_company("テスト興業㈱");
    assert_eq!(b.legal, Some("株式会社"));
    assert_eq!(b.core, "テスト興業");
    let c = split_company("テスト商店");
    assert_eq!(c.legal, None);
    assert_eq!(c.core, "テスト商店");
    // 法人格だけしかないときは分けない
    let e = split_company("株式会社");
    assert_eq!(e.legal, None);
}

#[test]
fn amount_mismatch_is_asserted() {
    let mut deal = base_deal();
    deal.amount = Some(3_500_000);
    let r = first_check(&base_form(), &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(row.asserted);
    assert_eq!(
        row.document.as_deref(),
        Some("税別 3,600,000円 / 税込 3,960,000円")
    );
    assert_eq!(row.deal.as_deref(), Some("3,500,000円"));
    assert_eq!(r.verdict, Verdict::Mismatch);
}

#[test]
fn tax_basis_swap_is_not_asserted() {
    // 取引の金額が書類の税込と一致 (税別とは一致しない) → 断定しない
    let mut deal = base_deal();
    deal.amount = Some(3_960_000);
    let r = first_check(&base_form(), &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);
    assert!(row.note.as_deref().unwrap_or("").contains("税込と税抜"));
    assert_eq!(r.verdict, Verdict::NeedsReview);

    // 税別しか読めない書類で、差が税率で説明できる likewise
    let mut f = base_form();
    f.total = None;
    f.tax = None;
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);
    assert_eq!(r.verdict, Verdict::NeedsReview);

    // 税込しか読めない書類で、取引が税別
    let mut f = base_form();
    f.subtotal = None;
    f.tax = None;
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);
}

#[test]
fn tax_rounding_within_tolerance_is_not_asserted() {
    // 税込が端数で 1 円ずれても、取り違えの疑いとして断定しない
    let mut f = base_form();
    f.subtotal = Some(123_456);
    f.tax = Some(12_346);
    f.total = Some(135_802);
    let mut deal = base_deal();
    deal.amount = Some(135_801);
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);

    // 許す幅を 0 にすれば、1 円の差は「違う」になる
    let cfg = FirstCheckConfig {
        tax_tolerance_yen: 0,
        ..Default::default()
    };
    let r = first_check(&f, &deal, &cfg);
    assert!(row_of(&r, CheckField::Amount).asserted);
}

#[test]
fn amount_match_on_total_only() {
    // 税別が読めないときは、税込と一致すれば「合っている」(備考つき)
    let mut f = base_form();
    f.subtotal = None;
    f.tax = None;
    let mut deal = base_deal();
    deal.amount = Some(3_960_000);
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_eq!(row.outcome, CheckOutcome::Match);
    assert!(row.note.is_some());
    assert_eq!(r.verdict, Verdict::AllMatch);
}

#[test]
fn missing_in_document() {
    let f = OrderForm::default();
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    for field in [
        CheckField::Company,
        CheckField::Plan,
        CheckField::Amount,
        CheckField::StartDate,
        CheckField::Period,
    ] {
        assert_eq!(
            outcome(&r, field),
            CheckOutcome::MissingInDocument,
            "{field:?}"
        );
    }
    assert_eq!(r.verdict, Verdict::NeedsReview);
}

#[test]
fn missing_in_deal() {
    let r = first_check(
        &base_form(),
        &DealValues::default(),
        &FirstCheckConfig::default(),
    );
    for field in [
        CheckField::Company,
        CheckField::Plan,
        CheckField::Amount,
        CheckField::StartDate,
        CheckField::Period,
    ] {
        assert_eq!(outcome(&r, field), CheckOutcome::MissingInDeal, "{field:?}");
    }
    assert_eq!(r.verdict, Verdict::NeedsReview);
}

#[test]
fn start_and_period_mismatch() {
    let mut deal = base_deal();
    deal.start = Some(d(2026, 9, 1));
    deal.months = Some(6);
    deal.end = Some(d(2027, 2, 28));
    let r = first_check(&base_form(), &deal, &FirstCheckConfig::default());
    assert_eq!(outcome(&r, CheckField::StartDate), CheckOutcome::Mismatch);
    let row = row_of(&r, CheckField::Period);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(row.note.as_deref().unwrap_or("").contains("月数"));
    assert!(row.note.as_deref().unwrap_or("").contains("満了日"));
    assert_eq!(r.verdict, Verdict::Mismatch);
}

#[test]
fn period_match_when_only_months_are_readable() {
    let mut f = base_form();
    f.lines[0].period = None;
    let mut deal = base_deal();
    deal.end = None;
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Period);
    assert_eq!(row.outcome, CheckOutcome::Match);
    assert!(row
        .note
        .as_deref()
        .unwrap_or("")
        .contains("満了日は読めませんでした"));
    assert_eq!(r.verdict, Verdict::AllMatch);
}

#[test]
fn plan_aliases() {
    let mut deal = base_deal();
    deal.plan = Some("プレミアム".into());

    // 対応表が無いときは、表記の違いか実際の違いか断定しない
    let r = first_check(&base_form(), &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Plan);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);
    assert_eq!(r.verdict, Verdict::NeedsReview);

    // 対応表に入れば「合っている」
    let mut cfg = FirstCheckConfig::default();
    cfg.plan_aliases
        .insert("プレミアム".into(), vec!["プレミアムプラン".into()]);
    let r = first_check(&base_form(), &deal, &cfg);
    assert_eq!(outcome(&r, CheckField::Plan), CheckOutcome::Match);
    assert_eq!(r.verdict, Verdict::AllMatch);

    // 対応表にある取引で、列挙していない表記は「違う」
    let mut f = base_form();
    f.lines[0].plan = Some("スタンダードプラン".into());
    let r = first_check(&f, &deal, &cfg);
    let row = row_of(&r, CheckField::Plan);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(row.asserted);
}

#[test]
fn multiple_lines_are_not_attributed() {
    let mut f = base_form();
    f.lines.push(FormLine {
        plan: Some("掲載枠追加".into()),
        unit_price: Some(50_000),
        months: Some(12),
        start: Some(d(2026, 8, 10)),
        period: Some((d(2026, 8, 10), d(2027, 8, 9))),
        quote: None,
    });
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(outcome(&r, CheckField::Company), CheckOutcome::Match);
    for field in [
        CheckField::Plan,
        CheckField::Amount,
        CheckField::StartDate,
        CheckField::Period,
    ] {
        let row = row_of(&r, field);
        assert_eq!(row.outcome, CheckOutcome::MissingInDocument, "{field:?}");
        assert!(!row.asserted, "{field:?}");
    }
    assert!(r.problems.iter().any(|p| p.contains("明細が 2 行")));
    assert_eq!(r.verdict, Verdict::NeedsReview);
}

#[test]
fn document_inconsistencies_need_review() {
    // 宛名と法人名が食い違う
    let mut f = base_form();
    f.corporate_name = Some("株式会社テスト精機".into());
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r
        .problems
        .iter()
        .any(|p| p.contains("宛名") && p.contains("法人名")));

    // 小計 + 税額 と 総計が合わない
    let mut f = base_form();
    f.total = Some(3_999_999);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r.problems.iter().any(|p| p.contains("合いません")));
}

// ---------------------------------------------------------------------------
// 読む → 照合 (通しの試験)
// ---------------------------------------------------------------------------

#[test]
fn read_then_check_with_notation_differences() {
    // 全角・和暦・株式会社の位置が違っても、照合は「合っている」
    let text = "\
【「リクロジ」サービス利用申込書兼見積書】
テスト興業株式会社　御中
品目 利用期間 単価 数量
プレミアムプラン 令和８年８月１０日 ～ 令和９年８月９日 ３００，０００ １２か月
小計(税別) ３，６００，０００円
消費税 ３６０，０００円
総計(税込) ３，９６９，９９９円
";
    let mut f = read_form_text(text, &labels());
    // 総計は端数で 1 円ずらしてある (-tolerant)
    assert_eq!(f.subtotal, Some(3_600_000));
    assert_eq!(f.lines.len(), 1, "{:?}", f.unreadable);
    // 書類の中の合計が 1 円合わないので、人が確かめる
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r.problems.iter().any(|p| p.contains("合いません")));

    // 合計が合っていれば全項目一致
    f.total = Some(3_960_000);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::AllMatch, "{:?}", r);
}

// ---------------------------------------------------------------------------
// cloudsign
// ---------------------------------------------------------------------------

#[test]
fn config_needs_a_client_id() {
    assert!(CloudSignConfig::from_values(None, None).is_none());
    assert!(CloudSignConfig::from_values(Some(""), None).is_none());
    assert!(CloudSignConfig::from_values(Some("  "), None).is_none());
    // 環境の名前が読めなければ使わない (本番に つないではいけない)
    assert!(CloudSignConfig::from_values(Some("dummy-client-id"), Some("prodution")).is_none());

    let c = CloudSignConfig::from_values(Some(" dummy-client-id "), None).expect("設定");
    assert_eq!(c.client_id, "dummy-client-id");
    assert_eq!(c.env, CloudSignEnv::Production);
    assert_eq!(c.base_url(), "https://api.cloudsign.jp");

    let s = CloudSignConfig::from_values(Some("dummy-client-id"), Some("Sandbox")).expect("設定");
    assert_eq!(s.base_url(), "https://api-sandbox.cloudsign.jp");
}

#[test]
fn list_query_is_read_only_and_filtered() {
    let q = ListQuery::signed(
        Some("2026-12-29T00:00:00+09:00".into()),
        Some("2026-12-30T00:00:00+09:00".into()),
        2,
    );
    assert_eq!(q.status, STATUS_SIGNED);
    assert_eq!(
        list_query_pairs(&q),
        vec![
            ("status", "2".to_string()),
            ("page", "2".to_string()),
            ("with_files", "y".to_string()),
            ("with_participants", "y".to_string()),
            ("from", "2026-12-29T00:00:00+09:00".to_string()),
            ("to", "2026-12-30T00:00:00+09:00".to_string()),
        ]
    );
    // 範囲が無ければ付けない。ページは 1 から
    assert_eq!(
        list_query_pairs(&ListQuery::default()),
        vec![
            ("status", "2".to_string()),
            ("page", "1".to_string()),
            ("with_files", "y".to_string()),
            ("with_participants", "y".to_string()),
        ]
    );
}

/// 仕様書の例に沿った、架空の締結済み書類。
const SIGNED_DOC: &str = r#"{
  "total": 1,
  "page": 1,
  "documents": [
    {
      "id": "0123456789abcdef0123456789abcdef",
      "user_id": "fedcba9876543210fedcba9876543210",
      "title": "【「リクロジ」利用契約書】【申込書】株式会社テスト興業御中",
      "status": 2,
      "sent_at": "2026-12-20T10:00:00.000000Z",
      "last_processed_at": "2026-12-22T09:30:00.000000Z",
      "participants": [
        {"id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "email": "ops@example.com", "name": "送信者", "order": 0, "status": 8},
        {"id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "email": "Customer@Example.com", "name": "担当 太郎", "organization": "株式会社テスト興業", "order": 1, "status": 8, "processed_at": "2026-12-22T09:30:00.000000Z"}
      ],
      "files": [
        {"id": "cccccccccccccccccccccccccccccccc", "name": "契約書.pdf", "order": 0, "total_pages": 3},
        {"id": "dddddddddddddddddddddddddddddddd", "name": "申込書.pdf", "order": 1, "total_pages": 1}
      ]
    }
  ]
}"#;

#[test]
fn parses_signed_document_list() {
    let list: DocumentList = serde_json::from_str(SIGNED_DOC).expect("一覧");
    assert_eq!(list.total, Some(1));
    assert_eq!(list.documents.len(), 1);
    let doc = &list.documents[0];
    assert_eq!(doc.status, Some(STATUS_SIGNED));
    assert_eq!(doc.files.len(), 2);
    assert_eq!(doc.files[1].name.as_deref(), Some("申込書.pdf"));
    assert_eq!(
        doc.participants[1].organization.as_deref(),
        Some("株式会社テスト興業")
    );
}

#[test]
fn document_without_id_is_rejected() {
    assert!(serde_json::from_str::<Document>(r#"{"title": "申込書", "status": 2}"#).is_err());
}

#[test]
fn link_keys_from_document() {
    let list: DocumentList = serde_json::from_str(SIGNED_DOC).expect("一覧");
    let keys = link_keys(&list.documents[0]);
    assert_eq!(keys.title_company.as_deref(), Some("株式会社テスト興業"));
    // 送信者 (order 0) は除く。メールは小文字にそろえる
    assert_eq!(keys.organizations, vec!["株式会社テスト興業".to_string()]);
    assert_eq!(keys.emails, vec!["customer@example.com".to_string()]);
}

#[test]
fn document_is_signed_only_when_status_is_two() {
    let list: DocumentList = serde_json::from_str(SIGNED_DOC).expect("一覧");
    assert!(list.documents[0].is_signed());
    let mut waiting = list.documents[0].clone();
    waiting.status = Some(1);
    assert!(!waiting.is_signed());
    waiting.status = None;
    assert!(!waiting.is_signed());
}

#[test]
fn title_addressee_variants() {
    assert_eq!(
        title_addressee("【「リクロジ」サービス利用申込書兼見積書】テスト興業株式会社御中")
            .as_deref(),
        Some("テスト興業株式会社")
    );
    assert_eq!(title_addressee("【申込書】").as_deref(), None);
    assert_eq!(title_addressee("").as_deref(), None);
}

#[test]
fn status_errors_are_classified() {
    let e = classify(403, r#"{"error":"webapi_option_required","message":"..."}"#);
    assert!(e.to_string().contains("契約"));

    let e = classify(401, r#"{"error":"unauthorized"}"#);
    assert!(e.to_string().contains("401"));

    let e = classify(500, "not json");
    assert!(e.to_string().contains("500"));

    let e = classify(
        400,
        r#"{"error":"bad_request","message":"from が to より後"}"#,
    );
    assert!(e.to_string().contains("bad_request"));
}
