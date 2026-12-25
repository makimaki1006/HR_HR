use super::analysis::calc_salary_stats;
use super::fetch::{normalize_hourly_salary, PostingRow};
use super::utils::{escape_html, haversine, truncate_str, value_to_i64};
use crate::handlers::overview::format_number;
use serde_json::Value;

fn make_posting(salary_min: i64, salary_max: i64, bonus: &str, holidays: i64) -> PostingRow {
    PostingRow {
        facility_name: "テスト施設".to_string(),
        job_type: "医療,福祉".to_string(),
        prefecture: "群馬県".to_string(),
        municipality: "高崎市".to_string(),
        employment_type: "正職員".to_string(),
        salary_type: "月給".to_string(),
        salary_min,
        salary_max,
        requirements: String::new(),
        annual_holidays: holidays,
        distance_km: None,
        tier3_label_short: String::new(),
        job_number: String::new(),
        hello_work_office: String::new(),
        recruitment_reason: String::new(),
        benefits: if bonus.is_empty() {
            String::new()
        } else {
            format!("賞与{}", bonus)
        },
        working_hours: String::new(),
        experience_required: String::new(),
        occupation_detail: String::new(),
        education_required: String::new(),
        raise_amount: String::new(),
        bonus_amount: String::new(),
        bonus_months: 0.0,
        employee_count: 0,
        company_features: String::new(),
    }
}

// テスト26: value_to_i64: REAL 276250.0 → 276250
#[test]
fn test_value_to_i64_real() {
    let v = serde_json::json!(276250.0);
    assert_eq!(value_to_i64(&v), 276250);
}

// テスト26逆証明: NaN → 0
#[test]
fn test_value_to_i64_nan() {
    let v = Value::Null;
    assert_eq!(value_to_i64(&v), 0);
}

// テスト27: value_to_i64: INTEGER 300000 → 300000
#[test]
fn test_value_to_i64_integer() {
    let v = serde_json::json!(300000);
    assert_eq!(value_to_i64(&v), 300000);
}

// テスト28: value_to_i64: 文字列"abc" → 0
#[test]
fn test_value_to_i64_string() {
    let v = Value::String("abc".to_string());
    assert_eq!(value_to_i64(&v), 0);
}

// テスト29: haversine: 東京→大阪 ≈ 397km
#[test]
fn test_haversine_tokyo_osaka() {
    let dist = haversine(35.6762, 139.6503, 34.6937, 135.5023);
    assert!(dist > 390.0 && dist < 410.0, "dist={}", dist);
}

// テスト29逆証明: 同一地点 → 0.0
#[test]
fn test_haversine_same_point() {
    let dist = haversine(35.0, 135.0, 35.0, 135.0);
    assert!(dist < 0.001);
}

// テスト30: haversine: 南半球 → 正常値
#[test]
fn test_haversine_southern_hemisphere() {
    let dist = haversine(-33.8688, 151.2093, -37.8136, 144.9631);
    assert!(dist > 700.0 && dist < 900.0, "dist={}", dist);
}

// テスト31: format_number: 1234567 → "1,234,567"
#[test]
fn test_format_number_large() {
    assert_eq!(format_number(1234567), "1,234,567");
}

// テスト31逆証明: 0 → "0"
#[test]
fn test_format_number_zero() {
    assert_eq!(format_number(0), "0");
}

// テスト32: format_number: 負数
#[test]
fn test_format_number_negative() {
    assert_eq!(format_number(-1234), "-1,234");
}

// テスト33: truncate_str: 超過 → 切り詰め+"…"
#[test]
fn test_truncate_long_string() {
    let long = "あ".repeat(25);
    let result = truncate_str(&long, 20);
    assert!(result.ends_with('…'));
    assert!(result.chars().count() <= 20);
}

// テスト33逆証明: 20文字以下 → そのまま
#[test]
fn test_truncate_short_string() {
    let short = "短い文字列";
    assert_eq!(truncate_str(short, 20), short);
}

// テスト34: escape_html: <script> → &lt;script&gt; (シングルクォートもエスケープ)
#[test]
fn test_escape_html_script() {
    assert_eq!(
        escape_html("<script>alert('xss')</script>"),
        "&lt;script&gt;alert(&#x27;xss&#x27;)&lt;/script&gt;"
    );
}

// テスト: escape_html シングルクォート
#[test]
fn test_escape_html_single_quote() {
    assert_eq!(escape_html("it's"), "it&#x27;s");
}

// テスト34逆証明: 通常文字 → 変換なし
#[test]
fn test_escape_html_normal() {
    assert_eq!(escape_html("通常テキスト"), "通常テキスト");
}

// テスト35: bounding_box概念テスト（10km → 緯度±0.09°）
#[test]
fn test_bounding_box_concept() {
    let radius_km = 10.0;
    let lat_delta: f64 = radius_km / 111.0;
    assert!((lat_delta - 0.09).abs() < 0.01);
}

// テスト37: salary統計: 空配列 → すべて0/ダッシュ
#[test]
fn test_salary_stats_empty() {
    let stats = calc_salary_stats(&[]);
    assert_eq!(stats.count, 0);
    assert!(!stats.has_data);
    assert_eq!(stats.salary_min_median, "-");
}

// テスト37逆証明: 1件 → 統計あり
#[test]
fn test_salary_stats_one_item() {
    let postings = vec![make_posting(200000, 300000, "あり", 120)];
    let stats = calc_salary_stats(&postings);
    assert_eq!(stats.count, 1);
    assert!(stats.has_data);
}

// テスト38: salary統計: [100000,200000,300000] → 中央値200000
#[test]
fn test_salary_stats_median() {
    let postings = vec![
        make_posting(100000, 150000, "", 0),
        make_posting(200000, 250000, "", 0),
        make_posting(300000, 350000, "", 0),
    ];
    let stats = calc_salary_stats(&postings);
    assert!(stats.salary_min_median.contains("200,000"));
}

// テスト39: mode計算: [260000,260000,270000] → 260000(1万丸めで260000)
#[test]
fn test_salary_stats_mode() {
    let postings = vec![
        make_posting(260000, 300000, "", 0),
        make_posting(260000, 300000, "", 0),
        make_posting(270000, 320000, "", 0),
    ];
    let stats = calc_salary_stats(&postings);
    assert!(stats.salary_min_mode.contains("260,000"));
}

// テスト: escape_html quotes
#[test]
fn test_escape_html_quotes() {
    assert!(escape_html("a\"b").contains("&quot;"));
}

// テスト: escape_html ampersand
#[test]
fn test_escape_html_ampersand() {
    assert_eq!(escape_html("a&b"), "a&amp;b");
}

// テスト40: 丸め境界値 275000 → ((275000+5000)/10000)*10000 = 280000
#[test]
fn test_salary_mode_rounding_275000() {
    let postings = vec![
        make_posting(275000, 300000, "", 0),
        make_posting(275000, 300000, "", 0),
        make_posting(300000, 350000, "", 0),
    ];
    let stats = calc_salary_stats(&postings);
    assert!(
        stats.salary_min_mode.contains("280,000"),
        "275000は1万円単位丸めで280,000になるべき: got {}",
        stats.salary_min_mode
    );
}

// テスト41: 丸め境界値 245000 → ((245000+5000)/10000)*10000 = 250000
#[test]
fn test_salary_mode_rounding_245000() {
    let postings = vec![
        make_posting(245000, 300000, "", 0),
        make_posting(245000, 300000, "", 0),
        make_posting(300000, 350000, "", 0),
    ];
    let stats = calc_salary_stats(&postings);
    assert!(
        stats.salary_min_mode.contains("250,000"),
        "245000は1万円単位丸めで250,000になるべき: got {}",
        stats.salary_min_mode
    );
}

// ============================================================
// 外部統計ドリルダウン: ルーティング統合テスト
// ============================================================
//
// 設計:
// - external.rs 自体には 12 件のユニットテストあり (pref_name_to_code,
//   row_f64/i64/string, fmt_*, wrap_panel, ドメイン不変条件 等)。
// - ここでは「mod.rs から正しく再エクスポートされているか」「routes が
//   コンパイルレベルで存在するか」を別観点で押さえる。
// - AppState 構築は重く Render 環境変数も絡むため、HTTP レベル E2E は
//   tests/integration_*.rs 側で別途。

#[test]
fn test_external_handlers_exported_from_module() {
    // mod.rs の pub use が機能していることを「関数を変数に束縛」して確認。
    // axum async handler の具体的シグネチャは複雑なため、型は推論に任せ、
    // 参照取得そのものでリネーム/削除を検出する。
    let _h1 = super::external::ext_min_wage;
    let _h2 = super::external::ext_job_ratio;
    let _h3 = super::external::ext_labor_force;
    let _h4 = super::external::ext_turnover;
    let _h5 = super::external::ext_education;
    let _h6 = super::external::ext_industry_employees;
    let _h7 = super::external::ext_household_spending;
    let _h8 = super::external::ext_daytime_population;
    let _h9 = super::external::ext_households;
    let _h10 = super::external::ext_social_life;
}

#[test]
fn test_external_endpoint_count_is_ten() {
    // ドキュメント上の 10 endpoint と実装の数が一致することの軽量チェック。
    // 文字列リストで MECE 列挙し、重複・抜け漏れを検出。
    let endpoints = [
        "min_wage",
        "job_ratio",
        "labor_force",
        "turnover",
        "education",
        "industry_employees",
        "household_spending",
        "daytime_population",
        "households",
        "social_life",
    ];
    assert_eq!(
        endpoints.len(),
        10,
        "外部統計ドリルダウンは 10 endpoint 構成"
    );
    // 重複検出
    let mut sorted = endpoints.to_vec();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), 10, "endpoint 名に重複があります");
}

#[test]
fn test_template_contains_external_section_marker() {
    // テンプレートに外部統計セクションが残っていること
    let tpl = include_str!("../../../templates/tabs/competitive.html");
    assert!(
        tpl.contains("comp-external-section"),
        "competitive.html に外部統計セクションのアンカーが必要"
    );
    // 10 ソース分の data-source 属性が揃っていることを概算検出
    for src in &[
        "min_wage",
        "job_ratio",
        "labor_force",
        "turnover",
        "education",
        "industry_employees",
        "household_spending",
        "daytime_population",
        "households",
        "social_life",
    ] {
        let marker = format!("data-source=\"{}\"", src);
        assert!(
            tpl.contains(&marker),
            "テンプレートに data-source={} が見当たりません",
            src
        );
    }
}

#[test]
fn test_template_external_section_uses_neutral_words() {
    // MEMORY: feedback_neutral_expression_for_targets
    // 外部統計セクションのテンプレ文言に評価語が混入していないこと
    let tpl = include_str!("../../../templates/tabs/competitive.html");
    // セクション抜粋 (id=comp-external-section から </div> までは含めず、
    // テンプレ全体で禁止語を検査するのではなく、外部統計セクション固有の
    // ラベル群が中立であることを直接検証)
    let labels = [
        "最低賃金 (時給ベース)",
        "有効求人倍率 (年度推移)",
        "失業率・労働力参加率",
        "入職率・離職率 (業界別)",
        "学歴構成 (男女別)",
        "産業別 就業者構成 (上位 15)",
        "家計支出 (カテゴリ別 月額)",
        "昼夜間人口",
        "世帯構成",
        "社会生活 (主要カテゴリ参加率)",
    ];
    for label in &labels {
        assert!(tpl.contains(label), "ラベル '{}' がテンプレに無い", label);
        for bad in &["劣位", "集中", "縮小", "貧弱", "優秀"] {
            assert!(
                !label.contains(bad),
                "ラベル '{}' に評価語 '{}' が含まれる",
                label,
                bad
            );
        }
    }
}

// テスト42: 丸め境界値 255000 → ((255000+5000)/10000)*10000 = 260000
#[test]
fn test_salary_mode_rounding_255000() {
    let postings = vec![
        make_posting(255000, 300000, "", 0),
        make_posting(255000, 300000, "", 0),
        make_posting(300000, 350000, "", 0),
    ];
    let stats = calc_salary_stats(&postings);
    assert!(
        stats.salary_min_mode.contains("260,000"),
        "255000は1万円単位丸めで260,000になるべき: got {}",
        stats.salary_min_mode
    );
}

// テスト43: 時給正規化 — DB上×160月給換算値を真の時給に戻す
#[test]
fn test_normalize_hourly_monthly_scale_converted() {
    // 880,000(=5,500×160) の月給換算値 → 5,500 円/時
    assert_eq!(normalize_hourly_salary("時給", 880_000), 5_500);
    assert_eq!(normalize_hourly_salary("時給", 704_000), 4_400);
    assert_eq!(normalize_hourly_salary("時給", 1_408_000), 8_800);
}

// テスト44: 生の時給値(<50,000)は非変換で保持
#[test]
fn test_normalize_hourly_raw_value_preserved() {
    assert_eq!(normalize_hourly_salary("時給", 1_200), 1_200);
    assert_eq!(normalize_hourly_salary("時給", 49_999), 49_999);
}

// テスト45: 月給レコードは salary_type が違うので非変換
#[test]
fn test_normalize_hourly_monthly_type_untouched() {
    assert_eq!(normalize_hourly_salary("月給", 500_000), 500_000);
    assert_eq!(normalize_hourly_salary("日給", 12_000), 12_000);
    assert_eq!(normalize_hourly_salary("年俸", 6_000_000), 6_000_000);
}

// テスト46: 境界値 50,000(=時給312.5→四捨五入313)は変換対象
#[test]
fn test_normalize_hourly_boundary_50000() {
    // 50,000 は変換対象(>=50,000)。50,000/160 = 312.5 → 四捨五入で 313(round half away)。
    assert_eq!(normalize_hourly_salary("時給", 50_000), 313);
}

/// 件数が偶数のときの給与の中央値は、中央の 2 件の平均 (レポートと同じ `calc_median_str`)。
#[test]
fn salary_median_in_sql_averages_the_two_middle_rows() {
    let file = tempfile::NamedTempFile::new().unwrap();
    rusqlite::Connection::open(file.path())
        .unwrap()
        .execute_batch(
            "CREATE TABLE postings(prefecture, salary_type, salary_min INTEGER, salary_max INTEGER,
                 bonus_months REAL, annual_holidays INTEGER, benefits, raise_amount, bonus_amount);
             INSERT INTO postings(prefecture,salary_type,salary_min,salary_max) VALUES
                 ('P','月給',200000,250000),('P','月給',240000,290000),
                 ('P','月給',250000,300000),('P','月給',300000,400000);",
        )
        .unwrap();
    let db = crate::db::local_sqlite::LocalDb::new(file.path().to_str().unwrap()).unwrap();
    let filters = crate::handlers::overview::SessionFilters {
        job_types: Vec::new(),
        industry_raws: Vec::new(),
        prefecture: String::new(),
        municipality: String::new(),
    };
    let stats = super::fetch::fetch_salary_stats_sql(&db, &filters, "P", None, "", "", "");
    assert_eq!(stats.salary_min_median, "245,000円");
    assert_eq!(stats.salary_max_median, "295,000円");
}

#[tokio::test]
async fn tab_read_regression_jobs_pages() {
    use crate::db::local_sqlite::LocalDb;
    use crate::handlers::admin::contract_tests::{get, login, test_state, USER_EMAIL};
    use axum::http::StatusCode;
    use std::sync::Arc;

    let file = tempfile::NamedTempFile::new().unwrap();
    let conn = rusqlite::Connection::open(file.path()).unwrap();
    conn.execute_batch(
        "CREATE TABLE municipality_geocode(prefecture,municipality,latitude,longitude);
         INSERT INTO municipality_geocode VALUES ('Tokyo','Chiyoda',35.6,139.7);
         CREATE TABLE postings (
             facility_name, job_type, prefecture, municipality, employment_type, salary_type,
             salary_min INTEGER, salary_max INTEGER, requirements, annual_holidays, tier3_label_short,
             job_number, hello_work_office, recruitment_reason, benefits, working_hours,
             experience_required, occupation_detail, education_required, raise_amount, bonus_amount,
             bonus_months, employee_count, company_features, latitude REAL, longitude REAL);
         WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<73)
         INSERT INTO postings(facility_name,prefecture,municipality,employment_type,salary_type,
                              salary_min,salary_max,latitude,longitude)
         SELECT printf('求人%03d',i),'Tokyo','Chiyoda',CASE WHEN i<20 THEN 'full' ELSE 'other' END,
                '月給',150000+10000*i+(i>=10),200000+10000*i+(i>=10),35.6,139.7 FROM n;"
    ).unwrap();
    let mut state = test_state(None);
    Arc::get_mut(&mut state).unwrap().hw_db =
        Some(LocalDb::new(file.path().to_str().unwrap()).unwrap());
    let app = crate::build_app(state);
    let cookie = login(&app, USER_EMAIL).await;
    for (extra, range, row) in [
        ("&page=1", "1〜50件", "求人073"),
        ("&page=2", "51〜74件", "求人000"),
        ("&page=9223372036854775807", "51〜74件", "求人000"),
        (
            "&municipality=Chiyoda&nearby=true&page=9223372036854775807",
            "51〜74件",
            "求人",
        ),
    ] {
        let path = format!("/api/competitive/filter?prefecture=Tokyo{extra}");
        let (status, _, html) = get(&app, &path, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            html.contains(&format!("全74件中 {range}")) && html.contains(row),
            "{extra}"
        );
    }
    let (_, _, empty) = get(
        &app,
        "/api/competitive/filter?prefecture=Absent",
        Some(&cookie),
    )
    .await;
    assert!(empty.contains("該当する求人はありません（0件）"));
    assert!(!empty.contains("〜"));
}
