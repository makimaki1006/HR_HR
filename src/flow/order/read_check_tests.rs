//! 申込書を読む・1 次チェックの照合・CloudSign の口の試験。値はすべて架空 (社名は作ったもの、金額は「123,000 円」のような見本)。

use chrono::NaiveDate;

use super::cloudsign::{
    classify, link_keys, list_query_pairs, title_addressee, CloudSignConfig, CloudSignEnv,
    Document, DocumentList, ListQuery, STATUS_SIGNED,
};
use super::first_check::{
    first_check, split_company, CheckField, CheckOutcome, DealValues, FirstCheckConfig,
    LegalPosition, Verdict,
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
プラン 架空プランA
単価 123,000円
数量 12 か月
開始日 2026/8/10
利用期間 2026/8/10 ～ 2027/8/9
小計(税別) 1,476,000円
消費税 147,600円
総計(税込) 1,623,600円
";

#[test]
fn labeled_same_line() {
    let f = read_form_text(LABELED, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.corporate_name.as_deref(), Some("株式会社テスト興業"));
    assert_eq!(f.subtotal, Some(1_476_000));
    assert_eq!(f.tax, Some(147_600));
    assert_eq!(f.total, Some(1_623_600));
    assert_eq!(f.lines.len(), 1, "{:?}", f.unreadable);
    let l = &f.lines[0];
    assert_eq!(l.plan.as_deref(), Some("架空プランA"));
    assert_eq!(l.unit_price, Some(123_000));
    assert_eq!(l.months, Some(12));
    assert_eq!(l.start, Some(d(2026, 8, 10)));
    assert_eq!(l.period, Some((d(2026, 8, 10), d(2027, 8, 9))));
    assert!(f.unreadable.is_empty(), "{:?}", f.unreadable);
    // 根拠 (どの行から読んだか) が残る
    assert_eq!(
        f.quotes.get("subtotal").map(String::as_str),
        Some("小計(税別) 1,476,000円")
    );
}

#[test]
fn labeled_next_line() {
    let text = "宛名\n株式会社テスト興業御中\n小計\n1,476,000\n";
    let f = read_form_text(text, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(1_476_000));
    assert_eq!(
        f.quotes.get("addressee").map(String::as_str),
        Some("株式会社テスト興業御中")
    );
}

#[test]
fn labeled_value_is_cut_at_other_label() {
    // 1 行に複数の見出しが並ぶときは、行頭の見出しの値だけを、ほかの見出しの前で切って読む
    // (行の途中の「税額」は見出しとみなさない)
    let text = "宛名 株式会社テスト興業御中 発行日 2026/12/30\n小計 1,476,000 税額 147,600\n";
    let f = read_form_text(text, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(1_476_000));
    assert_eq!(f.tax, None);
}

#[test]
fn addressee_by_suffix_when_no_label() {
    let text =
        "【「リクロジ」サービス利用申込書兼見積書】\n株式会社テスト興業御中\n小計 1,476,000\n";
    let f = read_form_text(text, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(1_476_000));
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
    let f = read_form_text("架空プランA 123,000 12 か月 2026/8/10", &labels());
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
    let f = read_form_text("小計 税額 総計\n1,476,000 147,600 1,623,600\n", &labels());
    assert_eq!(f.subtotal, None);
    assert_eq!(f.tax, None);
    assert_eq!(f.total, None);
    assert!(f
        .unreadable
        .iter()
        .any(|u| u.starts_with("小計(税別): 見出しが複数")));
}

// ----- レビュー 1: 見出しが縦に並び、値がその後にまとまる形 -----

#[test]
fn stacked_labels_then_values_are_not_read() {
    // 「小計(税別)／税額／総計(税込)／1,476,000／147,600／1,623,600」の順。
    // 最後の見出しが最初の値を取る (総計 = 1,476,000) のは誤りなので、読まない
    let text = "小計(税別)\n税額\n総計(税込)\n123,000\n12,300\n135,300\n";
    let f = read_form_text(text, &labels());
    assert_eq!(f.subtotal, None);
    assert_eq!(f.tax, None);
    assert_eq!(f.total, None, "{:?}", f.unreadable);
    assert!(f.unreadable.iter().any(|u| u.contains("縦に並んでいる")));
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_ne!(r.verdict, Verdict::AllMatch);
}

// ----- レビュー 2: 税込か分からない「総計」 -----

#[test]
fn unknown_basis_total_is_not_read_as_tax_inclusive() {
    for total_line in ["総計(税抜) 135,300", "総計 135,300"] {
        let text = format!("小計(税別) 123,000\n{total_line}\n");
        let f = read_form_text(&text, &labels());
        assert_eq!(f.subtotal, Some(123_000));
        assert_eq!(f.total, None, "{total_line}");
        assert!(
            f.unreadable
                .iter()
                .any(|u| u.starts_with("総計(税込): 税込か税抜か分からない")),
            "{total_line}: {:?}",
            f.unreadable
        );
        let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
        assert_ne!(r.verdict, Verdict::AllMatch, "{total_line}");
    }
    // 税込と分かる見出しなら読む
    let f = read_form_text("小計(税別) 123,000\n総計(税込) 135,300\n", &labels());
    assert_eq!(f.total, Some(135_300));
}

// ----- レビュー 3: 見出しの前に別の文字がある / 同じ見出しが 2 つ -----

#[test]
fn label_must_start_the_line() {
    // 「旧プラン: A」「プラン: B」なら B だけを読む
    let f = read_form_text("旧プラン: 架空プランA\nプラン: 架空プランB\n", &labels());
    assert_eq!(f.lines.len(), 1);
    assert_eq!(f.lines[0].plan.as_deref(), Some("架空プランB"));
    // 「月額小計(税別)」を小計として読まない
    let f = read_form_text(
        "月額小計(税別) 12,300\n小計(税別) 123,000\n税額 12,300\n",
        &labels(),
    );
    assert_eq!(f.subtotal, Some(123_000));
    // 「請求開始日」を開始日に、「無料期間」を利用期間に読まない
    let f = read_form_text(
        "請求開始日 2026/8/1\n開始日 2026/8/10\n無料期間 2026/8/1 - 2026/8/31\n利用期間 2026/8/10 - 2027/8/9\n",
        &labels(),
    );
    assert_eq!(f.lines.len(), 1, "{:?}", f.unreadable);
    assert_eq!(f.lines[0].start, Some(d(2026, 8, 10)));
    assert_eq!(f.lines[0].period, Some((d(2026, 8, 10), d(2027, 8, 9))));
}

#[test]
fn duplicate_labels_with_different_values_are_empty() {
    let f = read_form_text("プラン: 架空プランA\nプラン: 架空プランB\n", &labels());
    assert!(f.lines.is_empty());
    assert!(f
        .unreadable
        .iter()
        .any(|u| u.contains("同じ見出しが 2 つあり、値が違います")));
    // 値が同じなら読む
    let f = read_form_text("プラン: 架空プランA\nプラン: 架空プランA\n", &labels());
    assert_eq!(f.lines[0].plan.as_deref(), Some("架空プランA"));
}

// ----- レビュー 5: 会社名の中の「プラン」で切らない -----

#[test]
fn label_inside_a_company_name_does_not_cut() {
    for name in ["株式会社架空プランニング御中", "株式会社テスト担当部御中"]
    {
        let f = read_form_text(&format!("宛名 {name}\n"), &labels());
        assert_eq!(f.addressee.as_deref(), Some(name));
        assert!(f.lines.is_empty(), "{name}");
    }
    // 表の行でも、プラン名の中の「期間」などで切らない
    let f = read_form_text(
        "品目 利用期間 単価 数量\n架空プラン期間延長 2026/8/10 - 2027/8/9 123,000 12 か月\n",
        &labels(),
    );
    assert_eq!(f.lines[0].plan.as_deref(), Some("架空プラン期間延長"));
}

// ----- 後でよい 2: 「法人名」の次の行が住所 -----

#[test]
fn address_after_corporate_name_label_is_not_a_name() {
    let f = read_form_text("法人名\n東京都架空区1-2-3\n", &labels());
    assert_eq!(f.corporate_name, None);
    assert!(f
        .unreadable
        .iter()
        .any(|u| u.starts_with("法人名: 次の行が住所のように見える")));
}

// ---------------------------------------------------------------------------
// read_form: 明細の表
// ---------------------------------------------------------------------------

const TABLE: &str = "\
【「リクロジ」サービス利用申込書兼見積書】
株式会社テスト興業御中
法人名 株式会社テスト興業
品目 利用期間 単価 数量 合計
架空プランA 2026/8/10 ～ 2027/8/9 123,000 12 か月 1,476,000
架空プランB 2026/8/10 ～ 2027/8/9 45,000 12 か月 540,000
小計 2,016,000
消費税 201,600
総計(税込) 2,217,600
備考 初回支払は 2026/9/30 までに一括
";

#[test]
fn table_rows() {
    let f = read_form_text(TABLE, &labels());
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(2_016_000));
    assert_eq!(f.tax, Some(201_600));
    assert_eq!(f.total, Some(2_217_600));
    assert_eq!(f.lines.len(), 2, "{:?}", f.unreadable);
    assert_eq!(f.lines[0].plan.as_deref(), Some("架空プランA"));
    assert_eq!(f.lines[0].unit_price, Some(123_000));
    assert_eq!(f.lines[0].months, Some(12));
    assert_eq!(f.lines[0].start, Some(d(2026, 8, 10)));
    assert_eq!(f.lines[0].period, Some((d(2026, 8, 10), d(2027, 8, 9))));
    assert_eq!(f.lines[1].plan.as_deref(), Some("架空プランB"));
    assert_eq!(f.lines[1].unit_price, Some(45_000));
    assert!(f.unreadable.is_empty(), "{:?}", f.unreadable);
}

#[test]
fn table_stops_at_notes_and_totals() {
    // 備考の行 (日付が入っている) は明細に数えない
    let f = read_form_text(TABLE, &labels());
    assert_eq!(f.lines.len(), 2);
}

#[test]
fn table_reads_at_most_max_lines_and_says_so() {
    let mut text = String::from("品目 利用期間 単価 数量\n");
    for i in 1..=7 {
        text.push_str(&format!(
            "架空プラン{} 2026/8/10 ～ 2027/8/9 {},000 12 か月\n",
            i,
            120 + i
        ));
    }
    let f = read_form_text(&text, &labels());
    assert_eq!(f.lines.len(), 5);
    assert_eq!(f.lines[4].plan.as_deref(), Some("架空プラン5"));
    assert!(f.unreadable.iter().any(|u| u.contains("5 行を超えるため")));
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

// ----- レビュー 4: 2 ページ目の表・数字の無い行 -----

#[test]
fn repeated_table_header_continues_to_page_two() {
    let text = "\
品目 利用期間 単価 数量
架空プランA 2026/8/10 ～ 2027/8/9 123,000 12 か月
品目 利用期間 単価 数量
架空オプション 2026/8/10 ～ 2027/8/9 45,000 12 か月
";
    let f = read_form_text(text, &labels());
    assert_eq!(f.lines.len(), 2, "{:?}", f.unreadable);
    assert_eq!(f.lines[1].plan.as_deref(), Some("架空オプション"));
}

#[test]
fn skipped_row_is_recorded_and_needs_review() {
    // 数字の無い行を何も残さず飛ばすと、1 行とみなして「全項目一致」になる
    let text = "\
品目 利用期間 単価 数量
架空プランA 2026/8/10 ～ 2027/8/9 123,000 12 か月
初月無料キャンペーン適用
小計 1,476,000
消費税 147,600
総計(税込) 1,623,600
";
    let f = read_form_text(text, &labels());
    assert_eq!(f.lines.len(), 1);
    assert!(f
        .unreadable
        .iter()
        .any(|u| u.contains("初月無料キャンペーン適用")));
    let mut deal = base_deal();
    deal.company = Some("株式会社テスト興業".into());
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview, "{:?}", r);
}

/// 正しい申込書 (取引と全部合う)。1 か所だけ変えた書類が「全項目一致」にならないことを確かめる元。
const CLEAN: &str = "\
株式会社テスト興業御中
品目 利用期間 単価 数量
架空プランA 2026/8/10 ～ 2027/8/9 123,000 12 か月
小計(税別) 1,476,000
消費税 147,600
総計(税込) 1,623,600
";

#[test]
fn small_differences_in_the_document_block_all_match() {
    let verdict = |text: &str| {
        let f = read_form_text(text, &labels());
        first_check(&f, &base_deal(), &FirstCheckConfig::default()).verdict
    };
    assert_eq!(verdict(CLEAN), Verdict::AllMatch);
    for extra in [
        // 小計の後 (2 ページ目) に続く明細
        "品目 利用期間 単価 数量\n架空オプション 2026/8/10 ～ 2027/8/9 45,000 12 か月\n",
        // 備考に書かれた条件
        "備考 初月無料。2 か月目から請求\n",
        // 控えの宛名・金額が違う
        "お客様控え\n株式会社テスト精機御中\n",
        "お客様控え\n小計(税別) 900,000\n総計(税込) 990,000\n",
        // 控えの法人名が違う
        "法人名 株式会社テスト精機\n",
    ] {
        assert_ne!(
            verdict(&format!("{CLEAN}{extra}")),
            Verdict::AllMatch,
            "{extra}"
        );
    }
}

#[test]
fn unit_price_not_read_without_its_header() {
    // 見出しに単価の列が無ければ、合計を単価と読み違えない
    let f = read_form_text(
        "品目 利用期間 数量\n架空プランA 2026/8/10 ～ 2027/8/9 12 か月 1,476,000\n",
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
        "品目 利用期間 単価 数量\n架空プランA 2026/8/10 - 2027/8/9 123,000 12 か月 1,476,000\n割引(月額) 2026/8/10 - 2027/8/9 -12,000 12 か月 -144,000\n",
        &labels(),
    );
    assert_eq!(f.lines.len(), 2, "{:?}", f.unreadable);
    assert_eq!(f.lines[0].unit_price, Some(123_000));
    assert_eq!(f.lines[0].months, Some(12));
    assert_eq!(f.lines[1].plan.as_deref(), Some("割引(月額)"));
    assert_eq!(f.lines[1].unit_price, Some(-12_000));
}

#[test]
fn labeled_negative_amount() {
    let f = read_form_text("単価 -12,000\n", &labels());
    assert_eq!(f.lines[0].unit_price, Some(-12_000));
}

#[test]
fn row_number_prefix_is_dropped() {
    let f = read_form_text(
        "品目 利用期間 単価 数量\n1 架空プランA 2026/8/10 ～ 2027/8/9 123,000 12 か月\n",
        &labels(),
    );
    assert_eq!(f.lines[0].plan.as_deref(), Some("架空プランA"));
}

#[test]
fn row_with_conflicting_start_dates() {
    // 開始日の欄と利用期間の始まりが食い違うときは、開始日を読まない
    let f = read_form_text(
        "品目 利用期間 開始日\n架空プランA 2026/8/10 ～ 2027/8/9 2026/9/1\n",
        &labels(),
    );
    assert_eq!(f.lines.len(), 1);
    assert_eq!(f.lines[0].start, None);
    assert_eq!(f.lines[0].period, Some((d(2026, 8, 10), d(2027, 8, 9))));
    assert!(f.unreadable.iter().any(|u| u.contains("開始日が 2 つ以上")));
}

// ----- レビュー 6: 日付と金額がくっついたとき -----

#[test]
fn glued_date_and_amount_is_unreadable() {
    // 「2026/8/1」と「200,000」がつながった形を 8/12・0 円と読まない
    assert_eq!(parse_date("2026/8/1200,000"), None);
    assert_eq!(parse_date("2027/8/9300,000"), None);
    let f = read_form_text(
        "品目 利用期間 単価\n架空プランA 2026/8/10-2027/8/9123,000\n",
        &labels(),
    );
    assert_eq!(f.lines.len(), 1);
    assert_eq!(f.lines[0].period, None);
    assert_eq!(f.lines[0].unit_price, None);
    assert!(f
        .unreadable
        .iter()
        .any(|u| u.contains("くっついていて決められません")));
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_ne!(r.verdict, Verdict::AllMatch);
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
    // 読めないものは読まない (数字がくっついた形も)
    for s in [
        "2026/13/1",
        "2026/2/30",
        "8月10日",
        "2026/8",
        "2026/8/10 2026/8/11",
        "2026/8/1200,000",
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
        "1,476,000",
        "1,476,000円",
        "¥1,476,000",
        "1476000",
        "1,476,000円(税別)",
        " 1,476,000 ",
        "1,476,000-",
    ] {
        assert_eq!(parse_amount(s), Some(1_476_000), "{s}");
    }
    assert_eq!(parse_amount("-12,000"), Some(-12_000));
    // 数字以外が混ざれば読まない
    for s in ["1,476,000円 税額", "約1,476,000", "あいう", "", "円"] {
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
        "お宛先 株式会社テスト興業御中\n税抜合計 1,476,000\nサービス 架空プランA\n",
        &cfg,
    );
    assert_eq!(f.addressee.as_deref(), Some("株式会社テスト興業御中"));
    assert_eq!(f.subtotal, Some(1_476_000));
    assert_eq!(f.lines[0].plan.as_deref(), Some("架空プランA"));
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
        "Subtotal: 1,476,000",
        "Plan: Fictional A",
    ]);
    let f = super::read_form::read_form_pdf(&pdf, &cfg).expect("PDF を読める");
    assert_eq!(f.addressee.as_deref(), Some("Test Corp"));
    assert_eq!(f.subtotal, Some(1_476_000));
    assert_eq!(f.lines[0].plan.as_deref(), Some("Fictional A"));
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
        subtotal: Some(1_476_000),
        tax: Some(147_600),
        total: Some(1_623_600),
        lines: vec![FormLine {
            plan: Some("架空プランA".into()),
            unit_price: Some(123_000),
            months: Some(12),
            start: Some(d(2026, 8, 10)),
            period: Some((d(2026, 8, 10), d(2027, 8, 9))),
            quote: None,
        }],
        unreadable: Vec::new(),
        unread: Vec::new(),
        quotes: Default::default(),
    }
}

fn base_deal() -> DealValues {
    DealValues {
        company: Some("株式会社テスト興業".into()),
        plan: Some("架空プランA".into()),
        amount: Some(1_476_000),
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
    assert!(r.problems.is_empty(), "{:?}", r.problems);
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
        "㈱テスト興業御中",           // 略号 (前株)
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

// ----- レビュー 10: 前株と後株 -----

#[test]
fn prefix_and_suffix_legal_forms_are_not_asserted() {
    // 「株式会社架空」と「架空株式会社」は登記の上では別の会社でありうる
    let mut f = base_form();
    f.addressee = Some("テスト興業株式会社御中".into());
    f.corporate_name = None;
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Company);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);
    assert!(row.note.as_deref().unwrap_or("").contains("前株と後株"));
    assert_eq!(r.verdict, Verdict::NeedsReview);
}

// ----- 後でよい 3: 片方だけの支店名 -----

#[test]
fn branch_name_on_one_side_is_not_asserted() {
    let mut f = base_form();
    f.addressee = Some("株式会社テスト興業 大阪支店御中".into());
    f.corporate_name = None;
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Company);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);
    assert!(row.note.as_deref().unwrap_or("").contains("支店名"));
    // 別の支店どうしは「違う」
    let mut deal = base_deal();
    deal.company = Some("株式会社テスト興業 東京支店".into());
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    assert!(row_of(&r, CheckField::Company).asserted);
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
    assert_eq!(a.position, Some(LegalPosition::Prefix));
    assert_eq!(a.core, "テスト興業");
    let b = split_company("テスト興業㈱");
    assert_eq!(b.legal, Some("株式会社"));
    assert_eq!(b.position, Some(LegalPosition::Suffix));
    assert_eq!(b.core, "テスト興業");
    let c = split_company("テスト商店");
    assert_eq!(c.legal, None);
    assert_eq!(c.position, None);
    assert_eq!(c.core, "テスト商店");
    // 法人格だけしかないときは分けない
    let e = split_company("株式会社");
    assert_eq!(e.legal, None);
}

#[test]
fn amount_mismatch_is_asserted() {
    let mut deal = base_deal();
    deal.amount = Some(1_400_000);
    let r = first_check(&base_form(), &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(row.asserted);
    assert_eq!(
        row.document.as_deref(),
        Some("税別 1,476,000円 / 税込 1,623,600円")
    );
    assert_eq!(row.deal.as_deref(), Some("1,400,000円"));
    assert_eq!(r.verdict, Verdict::Mismatch);
}

#[test]
fn tax_basis_swap_is_not_asserted() {
    // 取引の金額が書類の税込と一致 (税別とは一致しない) → 断定しない
    let mut deal = base_deal();
    deal.amount = Some(1_623_600);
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

// ----- レビュー 8: 片方しか読めないときは断定しない -----

#[test]
fn amount_match_on_total_only_is_not_asserted() {
    // 税込しか読めないと、税別でも合っているかが分からない
    let mut f = base_form();
    f.subtotal = None;
    f.tax = None;
    let mut deal = base_deal();
    deal.amount = Some(1_623_600);
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_ne!(row.outcome, CheckOutcome::Match);
    assert!(!row.asserted, "{:?}", row);
    assert_ne!(r.verdict, Verdict::AllMatch);

    // 税別しか読めない likewise
    let mut f = base_form();
    f.total = None;
    f.tax = None;
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Amount);
    assert_ne!(row.outcome, CheckOutcome::Match);
    assert!(!row.asserted, "{:?}", row);
    assert_ne!(r.verdict, Verdict::AllMatch);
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

// ----- レビュー 7: 期間を何も比べていない -----

#[test]
fn period_not_compared_is_not_match() {
    // 書類が「6か月」だけ、取引が満了日だけ
    let mut f = base_form();
    f.lines[0].months = Some(6);
    f.lines[0].period = None;
    f.lines[0].start = None;
    let mut deal = base_deal();
    deal.months = None;
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Period);
    assert_ne!(row.outcome, CheckOutcome::Match, "{:?}", row);
    assert!(!row.asserted);
    assert_eq!(r.verdict, Verdict::NeedsReview);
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

// ----- 2 回目のレビュー 1: 期間の片方しか比べていない -----

#[test]
fn one_sided_period_is_compared_by_start_and_months() {
    let check = |f: &OrderForm, deal: &DealValues| {
        let r = first_check(f, deal, &FirstCheckConfig::default());
        let row = row_of(&r, CheckField::Period).clone();
        (r.verdict, row)
    };
    // 書類に利用期間が無く、取引の満了日が「開始日 + 12 か月」と違う
    let mut f = base_form();
    f.lines[0].period = None;
    let mut deal = base_deal();
    deal.end = Some(d(2026, 12, 31));
    let (verdict, row) = check(&f, &deal);
    assert_eq!(verdict, Verdict::NeedsReview, "{row:?}");
    assert!(row.note.unwrap().contains("2026-12-31"));
    // 開始日 + 月数と合えば「合っている」
    deal.end = Some(d(2027, 8, 9));
    assert_eq!(check(&f, &deal).0, Verdict::AllMatch);

    // 書類に数量が無く利用期間が 1 年、取引の月数が 6 か月
    let mut f = base_form();
    f.lines[0].months = None;
    let mut deal = base_deal();
    deal.months = Some(6);
    let (verdict, row) = check(&f, &deal);
    assert_eq!(verdict, Verdict::NeedsReview, "{row:?}");
    // 取引の開始日が無ければ、比べられないので人が確かめる
    deal.months = Some(12);
    assert_eq!(check(&f, &deal).0, Verdict::AllMatch);
    deal.start = None;
    let (_, row) = check(&f, &deal);
    assert_ne!(row.outcome, CheckOutcome::Match);
}

// ----- 2 回目のレビュー 2: 開始日と利用期間の始まり -----

#[test]
fn start_date_and_period_start_must_agree() {
    let text = LABELED.replace("2026/8/10 ～ 2027/8/9", "2026/9/1 ～ 2027/8/31");
    let f = read_form_text(&text, &labels());
    let mut deal = base_deal();
    deal.end = Some(d(2027, 8, 31));
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    assert_ne!(r.verdict, Verdict::AllMatch, "{r:?}");
    assert!(r.problems.iter().any(|p| p.contains("利用期間の始まり")));
}

// ----- 2 回目のレビュー 3・4: 読み残した文字 -----

#[test]
fn any_text_left_unread_blocks_all_match_and_is_shown() {
    let check = |text: &str| {
        let f = read_form_text(text, &labels());
        first_check(&f, &base_deal(), &FirstCheckConfig::default())
    };
    assert_eq!(check(LABELED).verdict, Verdict::AllMatch);
    let row = "123,000 12 か月";
    let plan = "プラン 架空プランA";
    let no_unit = "\
株式会社テスト興業御中
品目 利用期間 数量
架空プランA 2026/8/10 ～ 2027/8/9 12 か月
発行日 2026/8/1
架空オプション 2026/8/10 ～ 2027/8/9 12 か月
小計(税別) 1,476,000
消費税 147,600
総計(税込) 1,623,600
";
    for (text, left) in [
        // 明細の行の終わり
        (CLEAN.replace(row, &format!("{row} 初月無料")), "初月無料"),
        (
            CLEAN.replace(row, &format!("{row} オプションB付き")),
            "オプションB付き",
        ),
        // プランの行の後ろ
        (
            LABELED.replace(plan, &format!("{plan} 12か月 初月無料")),
            "初月無料",
        ),
        (
            LABELED.replace(plan, &format!("{plan} 12か月 + 架空オプション")),
            "架空オプション",
        ),
        // 小計の後に、見出しの無い明細
        (
            format!("{CLEAN}架空オプション 2026/8/10 ～ 2027/8/9 45,000 12 か月 540,000\n"),
            "架空オプション",
        ),
        // 値だけの明細・同じ明細がもう 1 行
        (
            format!("{CLEAN}2026/8/10 ～ 2027/8/9 45,000 12 か月\n"),
            "45,000",
        ),
        (
            format!("{CLEAN}架空プランA 2026/8/10 ～ 2027/8/9 123,000 12 か月\n"),
            "架空プランA",
        ),
        // ページの下の文字で表が止まり、次のページに見出し無しで続く (単価の列が無い)
        (no_unit.to_string(), "架空オプション"),
        // 拾う言葉の一覧に無い条件
        (format!("{CLEAN}備考 初月は半額とする\n"), "初月は半額"),
    ] {
        let r = check(&text);
        assert_ne!(r.verdict, Verdict::AllMatch, "{text}");
        assert!(
            r.problems
                .iter()
                .any(|p| p.contains("読んでいない文字") && p.contains(left)),
            "{left}: {:?}",
            r.problems
        );
    }
}

/// 読み残しは値でなく場所で数える: ほかの欄で読んだ値と同じ数字・日付でも、読んでいない場所なら残す
#[test]
fn same_value_elsewhere_is_still_unread() {
    let check = |text: &str| {
        let f = read_form_text(text, &labels());
        first_check(&f, &base_deal(), &FirstCheckConfig::default())
    };
    let with_total = CLEAN
        .replace("単価 数量", "単価 数量 合計")
        .replace("123,000 12 か月", "123,000 12 か月 1,476,000");
    for ok in [
        CLEAN,
        LABELED,
        with_total.as_str(),
        // 控えの同じ宛名と、税の書き方の括弧
        &format!("{CLEAN}株式会社テスト興業御中\n"),
        &CLEAN.replace("小計(税別) 1,476,000", "小計 1,476,000円(税別)"),
    ] {
        let r = check(ok);
        assert_eq!(r.verdict, Verdict::AllMatch, "{ok}\n{:?}", r.problems);
    }
    let row = "123,000 12 か月";
    for (text, left) in [
        // 表の形の書類の終わりに、別の見出しで同じ値
        (format!("{CLEAN}開始日 2027/8/9\n"), "開始日 2027/8/9"),
        (
            format!("{CLEAN}契約期間 2026/8/10 ～ 2026/8/10\n"),
            "契約期間",
        ),
        (format!("{CLEAN}単価 1,623,600円\n"), "単価 1,623,600円"),
        // 明細の行の終わりに同じ値・記号
        (CLEAN.replace(row, &format!("{row} 1,623,600")), "1,623,600"),
        (CLEAN.replace(row, &format!("{row} 12")), "か月 12"),
        (CLEAN.replace(row, &format!("{row} 12 か月")), "12 か月 12"),
        (CLEAN.replace(row, &format!("{row} ×")), "×"),
        // 合計の列が 単価 × 月数 と違う
        (
            with_total.replace("か月 1,476,000", "か月 1,623,600"),
            "1,623,600",
        ),
        // 金額の後ろの括弧
        (
            CLEAN.replace("1,476,000\n", "1,476,000円(初月無料)\n"),
            "初月無料",
        ),
        // 総計と同じ額の値引き
        (format!("{CLEAN}特別値引き 1,476,000\n"), "特別値引き"),
    ] {
        let r = check(&text);
        assert_ne!(r.verdict, Verdict::AllMatch, "{text}");
        assert!(
            r.problems
                .iter()
                .any(|p| p.contains("読んでいない文字") && p.contains(left)),
            "{left}: {:?}",
            r.problems
        );
    }
}

#[test]
fn tax_must_follow_the_rate() {
    let mut f = base_form();
    f.tax = Some(0);
    f.total = f.subtotal;
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r.problems.iter().any(|p| p.contains("税額 0円")));
}

/// 値を整えるときに捨てた文字も読み残しに出す (4 回目のレビュー 1)
#[test]
fn characters_dropped_from_a_value_are_unread() {
    let check = |text: &str| {
        let f = read_form_text(text, &labels());
        first_check(&f, &base_deal(), &FirstCheckConfig::default())
    };
    let row = "架空プランA 2026";
    for (text, left) in [
        // 「○円から」・続き・変わる前と後・マイナス
        (LABELED.replace("123,000円", "123,000円～"), "123,000円-"),
        (
            LABELED.replace("1,476,000円", "1,476,000円～"),
            "1,476,000円-",
        ),
        (
            LABELED.replace("1,623,600円", "1,623,600円 ～"),
            "1,623,600円 -",
        ),
        (
            LABELED.replace("1,476,000円", "1,476,000～(税別)"),
            "1,476,000-",
        ),
        (LABELED.replace("単価 ", "単価 → "), "単価 →"),
        (
            LABELED.replace("架空プランA", "架空プランA～"),
            "架空プランA-",
        ),
        (
            LABELED.replace("架空プランA", "→ 架空プランA →"),
            "→ 架空プランA →",
        ),
        (LABELED.replace("小計", "▲小計"), "▲小計"),
        (LABELED.replace("単価", "※単価"), "※単価"),
        // 1 行しか読めていないのに 2・3 行目の番号
        (CLEAN.replace(row, &format!("3 {row}")), "3 架空プランA"),
        (CLEAN.replace(row, &format!("3{row}")), "3架空プランA"),
        (CLEAN.replace(row, &format!("② {row}")), "2 架空プランA"),
        (CLEAN.replace(row, &format!("→ {row}")), "→ 架空プランA"),
        (
            CLEAN.replace(row, "架空プランA～ 2026"),
            "架空プランA- 2026",
        ),
    ] {
        let r = check(&text);
        assert_ne!(r.verdict, Verdict::AllMatch, "{text}");
        assert!(
            r.problems
                .iter()
                .any(|p| p.contains("読んでいない文字") && p.contains(left)),
            "{left}: {:?}",
            r.problems
        );
    }
    // 意味を変えない飾りと、順番どおりの行番号では止めない
    for text in [
        LABELED.replace("単価 ", "■単価: "),
        LABELED.replace("プラン ", "・プラン = "),
        LABELED.replace("1,476,000円", "1,476,000円 (税抜)"),
        CLEAN.replace(row, &format!("1 {row}")),
        CLEAN.replace(row, &format!("・{row}")),
        CLEAN.replace("品目", "■品目"),
    ] {
        let r = check(&text);
        assert_eq!(r.verdict, Verdict::AllMatch, "{text}: {:?}", r.problems);
    }
}

/// 数量が無ければ、利用期間の月数で単価と小計を比べる (4 回目のレビュー 2)
#[test]
fn unit_price_is_checked_by_the_period_when_months_are_missing() {
    let check = |text: &str| {
        let f = read_form_text(text, &labels());
        first_check(&f, &base_deal(), &FirstCheckConfig::default())
    };
    let text = LABELED.replace("数量 12 か月\n", "");
    let r = check(&text);
    assert_eq!(r.verdict, Verdict::AllMatch, "{:?}", r.problems);
    for unit in ["23,000円", "0円", "1,476,000円"] {
        let r = check(&text.replace("123,000円", unit));
        assert_eq!(r.verdict, Verdict::NeedsReview, "{unit}");
        assert!(
            r.problems.iter().any(|p| p.contains("単価 × 月数")),
            "{unit}: {:?}",
            r.problems
        );
    }
    // 同じ明細が 2 回書かれ、小計は 1 回分
    let twice = format!("{text}プラン 架空プランA\n単価 246,000円\n");
    assert_ne!(check(&twice).verdict, Verdict::AllMatch);

    // 期間が月の数で割り切れなければ、一致とは言わない
    let mut f = base_form();
    f.lines[0].months = None;
    f.lines[0].period = Some((d(2026, 8, 10), d(2027, 8, 20)));
    let mut deal = base_deal();
    deal.months = None;
    deal.end = Some(d(2027, 8, 20));
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(
        r.problems.iter().any(|p| p.contains("決まらないため")),
        "{:?}",
        r.problems
    );
}

#[test]
fn ignored_labels_and_known_lines_are_configurable() {
    let text = format!("{CLEAN}住所 架空県架空市1-2-3\nお客様控え\n");
    assert_eq!(read_form_text(&text, &labels()).unread.len(), 2);
    let mut l = labels();
    l.ignored_labels = vec!["住所".into()];
    l.known_lines.push("お客様控え".into());
    assert!(read_form_text(&text, &l).unread.is_empty());
}

#[test]
fn plan_aliases() {
    let mut deal = base_deal();
    deal.plan = Some("架空プラン".into());

    // 対応表が無いときは、表記の違いか実際の違いか断定しない
    let r = first_check(&base_form(), &deal, &FirstCheckConfig::default());
    let row = row_of(&r, CheckField::Plan);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(!row.asserted, "{:?}", row);
    assert_eq!(r.verdict, Verdict::NeedsReview);

    // 対応表に入れば「合っている」
    let mut cfg = FirstCheckConfig::default();
    cfg.plan_aliases
        .insert("架空プラン".into(), vec!["架空プランA".into()]);
    let r = first_check(&base_form(), &deal, &cfg);
    assert_eq!(outcome(&r, CheckField::Plan), CheckOutcome::Match);
    assert_eq!(r.verdict, Verdict::AllMatch);

    // 対応表にある取引で、列挙していない表記は「違う」
    let mut f = base_form();
    f.lines[0].plan = Some("架空プランC".into());
    let r = first_check(&f, &deal, &cfg);
    let row = row_of(&r, CheckField::Plan);
    assert_eq!(row.outcome, CheckOutcome::Mismatch);
    assert!(row.asserted);
}

#[test]
fn multiple_lines_are_not_attributed() {
    let mut f = base_form();
    f.lines.push(FormLine {
        plan: Some("架空プランB".into()),
        unit_price: Some(45_000),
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

// ----- レビュー 9: 書類の中の食い違い -----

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
    f.total = Some(1_500_000);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r.problems.iter().any(|p| p.contains("合いません")));

    // 税額が読めず、小計 123,000 と 総計 990,000
    let mut f = base_form();
    f.tax = None;
    f.total = Some(990_000);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r
        .problems
        .iter()
        .any(|p| p.contains("税率") && p.contains("合いません")));

    // 単価 123,000 × 12 か月 と 小計 1,000,000
    let mut f = base_form();
    f.subtotal = Some(1_000_000);
    f.tax = Some(100_000);
    f.total = Some(1_100_000);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_ne!(r.verdict, Verdict::AllMatch);
    assert!(r.problems.iter().any(|p| p.contains("単価 × 月数の合計")));

    // 「6か月」と利用期間 1 年
    let mut f = base_form();
    f.lines[0].months = Some(6);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_ne!(r.verdict, Verdict::AllMatch);
    assert!(r
        .problems
        .iter()
        .any(|p| p.contains("月数 6か月") && p.contains("利用期間")));
}

// ----- レビュー 11: 読めなかった欄が結果に出る -----

#[test]
fn unreadable_fields_block_all_match() {
    // 小計が読めていない (理由は read_form が残している)
    let mut f = base_form();
    f.subtotal = None;
    f.tax = None;
    f.unreadable = vec!["小計(税別): 見出しが縦に並んでいるため、どの値か決められません".into()];
    let mut deal = base_deal();
    deal.amount = Some(1_623_600);
    let r = first_check(&f, &deal, &FirstCheckConfig::default());
    assert_ne!(r.verdict, Verdict::AllMatch);
    assert!(r
        .problems
        .iter()
        .any(|p| p.contains("小計(税別)") && p.contains("読めていません")));
    assert!(r.problems.iter().any(|p| p.starts_with("書類: ")));

    // 明細の欄が読めていない
    let mut f = base_form();
    f.lines[0].plan = None;
    f.unreadable = vec!["明細1行目: プランが読めません".into()];
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_ne!(r.verdict, Verdict::AllMatch);
    assert!(r
        .problems
        .iter()
        .any(|p| p.contains("プランが読めていません")));
    assert!(r.problems.iter().any(|p| p.contains("明細1行目")));

    // 「見出しが見つかりません」だけ (読めた欄が全部ある) は妨げない
    let mut f = base_form();
    f.corporate_name = None;
    f.unreadable = vec!["法人名: 見出しが見つかりません".into()];
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::AllMatch, "{:?}", r.problems);
}

// ---------------------------------------------------------------------------
// 読む → 照合 (通しの試験)
// ---------------------------------------------------------------------------

#[test]
fn read_then_check_with_notation_differences() {
    // 全角・和暦・空白が違っても、照合は「合っている」
    let text = "\
【「リクロジ」サービス利用申込書兼見積書】
株式会社テスト興業　御中
品目 利用期間 単価 数量
架空プランA 令和８年８月１０日 ～ 令和９年８月９日 １２３，０００ １２か月
小計(税別) １，４７６，０００円
消費税 １４７，６００円
総計(税込) １，６２３，６００円
";
    let f = read_form_text(text, &labels());
    assert_eq!(f.subtotal, Some(1_476_000));
    assert_eq!(f.lines.len(), 1, "{:?}", f.unreadable);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::AllMatch, "{:?}", r);

    // 総計が端数で 1 円ずれているのは、許す幅 (10 円) の内
    let mut f = f;
    f.total = Some(1_623_599);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::AllMatch, "{:?}", r);

    // 合計がはっきりとずれていれば、人が確かめる
    let mut f = f;
    f.total = Some(1_500_000);
    let r = first_check(&f, &base_deal(), &FirstCheckConfig::default());
    assert_eq!(r.verdict, Verdict::NeedsReview);
    assert!(r.problems.iter().any(|p| p.contains("合いません")));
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

// ----- 後でよい 1: Debug に鍵を出さない -----

#[test]
fn debug_output_hides_the_client_id() {
    let c = CloudSignConfig::from_values(Some("secret-client-id"), None).expect("設定");
    let shown = format!("{c:?}");
    assert!(!shown.contains("secret-client-id"), "{shown}");
    assert!(shown.contains("***"), "{shown}");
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

/// 実物の申込書の並び (中身は架空): 宛名の行に発行日・「税額（10%）」・使っていない行の 0
#[test]
fn reads_the_layout_of_the_real_form() {
    let text = "\
「リクロジ」サービス利用申込書兼見積書
株式会社架空御中 2026/08/01　発行
見積金額： 495,000円（税込）
商品名 利用期間／詳細 単価（税別） 利用月数／数量 合計
リクロジ 架空プラン（準委任） 2026/8/10 ～ 2026/11/9 150,000 3 か月 450,000
　 0
　 0
小計（税別） ¥450,000
税額（10%） ¥45,000
総計（税込） ¥495,000
各役務は、甲の要望に応じて個別に決めます。実施しない場合や、ほか
のサービスを足す場合があります。
初月無料とします。
";
    let mut l = FormLabels::default();
    l.known_lines.push(
        "各役務は、甲の要望に応じて個別に決めます。実施しない場合や、ほかのサービスを足す場合があります。".into(),
    );
    let f = read_form_text(text, &l);
    assert_eq!(f.addressee.as_deref(), Some("株式会社架空御中"));
    assert_eq!(
        (f.subtotal, f.tax, f.total),
        (Some(450_000), Some(45_000), Some(495_000))
    );
    assert_eq!(f.lines.len(), 1);
    assert_eq!(
        (f.lines[0].unit_price, f.lines[0].months),
        (Some(150_000), Some(3))
    );
    let left = |w: &str| f.unread.iter().any(|u| u.contains(w));
    // 折り返された決まった文は数えず、決まった文に無い条件は残す
    assert!(
        !left("各役務") && !left("サービスを足す") && !left("発行"),
        "{:?}",
        f.unread
    );
    assert!(left("初月無料"), "{:?}", f.unread);
    // 決まった文の一部だけを、別の所に書き足した行は残す
    let text = text.replace(
        "初月無料とします。\n",
        "初月無料とします。\n各役務は、甲の要望\n",
    );
    let f = read_form_text(&text, &l);
    assert!(
        f.unread.iter().any(|u| u == "各役務は、甲の要望"),
        "{:?}",
        f.unread
    );
    // 御中の後ろに発行日でない文字があれば、宛名と決めない
    let f = read_form_text("株式会社架空御中 の件\n", &l);
    assert_eq!(f.addressee, None);
}
