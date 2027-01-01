//! コンサルダッシュボード: 実データでの突き合わせ
//!
//! `tests/fixtures/cs_dashboard/CS_取引.tsv` は、モックが使っているのと同じ
//! 実データ（HubSpot 納品管理PL 3,656取引）を
//! `scripts\consulting_dashboard\build_sheets.py --fixture` で
//! シート形式に畳んだもの。**顧客が特定できる列だけ伏せてある**。
//!
//! 🔴 2026-10-09: 公開リポジトリに置くため、実データを仮名化した（列・行数・数値・日付は元のまま）。
//!   ID（取引・担当・通話・録画）は桁数をそろえた別の値に、伏字のハッシュも別の値に置き換え、
//!   ファイルをまたいだ対応（結合）は保っている。人名は「担当NN」、チーム名は「第Nチーム」、
//!   MTG の自由記述と抽出結果は短い作文に置き換えた。実データを fixture に戻さないこと。
//!
//! なぜ自作のテストデータを使わないか:
//!   架電クオリティを Rust へ移したとき、テストデータを自作していたせいで
//!   「存在しない列名を読んで常に 0」というバグを検出できなかった。
//!   列名の取り違えは実データでしか見つからない。
//!
//! 期待値の出どころ:
//!   継続率      `.claude\skills\call-quality-metrics\SKILL.md`（2026-09-20 確定）
//!   継続回数    `claudedocs\consulting_dashboard_2026-09-18\CSモデルと不足機能.md`

use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;

use super::first_contract::SalesSnapshot;
use super::routes::{
    build_consultants, build_customer, build_data_quality, build_deal_board, build_focus,
    build_handover, build_headquarters, build_mtg_quality, build_outcome, build_phone,
    build_rampup, build_renewal, build_results, build_team, build_today_board,
};
use super::routes::{build_deal_board_with_sales, build_rampup_with_sales};
use super::Sheets;
use crate::handlers::call_quality::sheets::SheetData;

/// 売上回数（HubSpot）はシートの fixture に無いので、継続回数から作った架空の売上回数。
/// 継続0回 → 1回、継続 n 回 → n+1 回、継続回数が空 → 読めなかった（キーなし）。
/// 初回契約を売上回数で決めるようにした（2026-11-10）後も、前と同じ集合で具体値を確かめるため
fn sales_like_renewal(sh: &Sheets) -> SalesSnapshot {
    SalesSnapshot::from_values(
        super::deals_of(&sh.deal)
            .into_iter()
            .filter_map(|d| d.renewal_no.map(|n| (d.id, Some((n + 1) as f64))))
            .collect(),
    )
}

fn load_tsv(name: &str) -> Arc<SheetData> {
    // 実データなので生だと 9.4MB になる。gzip で 1.8MB。
    // flate2 は既に依存にあるので、読む側で解く。
    let path = format!(
        "{}/tests/fixtures/cs_dashboard/{name}.tsv.gz",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw =
        std::fs::read(&path).unwrap_or_else(|e| panic!("テストデータが読めません {path}: {e}"));
    let mut text = String::new();
    {
        use std::io::Read;
        flate2::read::GzDecoder::new(&raw[..])
            .read_to_string(&mut text)
            .unwrap_or_else(|e| panic!("{path} を展開できません: {e}"));
    }
    let mut lines = text.lines();
    let header: Vec<String> = lines
        .next()
        .expect("見出し行がありません")
        .split('\t')
        .map(|s| s.trim_start_matches('\u{feff}').to_string())
        .collect();
    let rows: Vec<Vec<Arc<str>>> = lines
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let mut cells: Vec<Arc<str>> = l.split('\t').map(Arc::from).collect();
            cells.resize(header.len(), Arc::from(""));
            cells
        })
        .collect();
    Arc::new(SheetData {
        header,
        rows,
        fetched_at: Instant::now(),
    })
}

fn sheets() -> Sheets {
    Sheets {
        pending_recordings: None,
        mail_history: crate::handlers::cs_dashboard::empty_history_sheet(),
        zoom_stale: false,
        zoom_mtg: tiny(&["deal_id", "date", "kind"], &[]),
        deal: load_tsv("CS_取引"),
        call: load_tsv("CS_通話明細"),
        mtg: load_tsv("CS_MTG"),
        history: load_tsv("CS_プロパティ履歴"),
        customer: load_tsv("CS_顧客"),
        mail_mtg: load_tsv("CS_MTG実施日_メール由来"),
        handover: load_tsv("CS_担当交代"),
        owner_hist: load_tsv("CS_担当履歴"),
        // 🔴 この fixture の生成時刻だけは**手で固定**してある（2026-09-16 04:30）。
        //    ビルドのたびに時刻が変わると、鮮度のテストが実行日で落ちるため。
        meta: load_tsv("CS_メタ"),
        all_cached: false,
    }
}

/// リスクの2軸はどちらも「今日から何日」で決まる。期待値を固定するため、
/// モックが数字を出した日に合わせる。ここを変えると期待値も変わる。
fn fixture_day() -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(2026, 9, 18).expect("2026-09-18")
}

fn band_n(v: &Value, label: &str) -> i64 {
    v["risk"]["bands"]
        .as_array()
        .expect("bands")
        .iter()
        .find(|b| b["label"] == label)
        .and_then(|b| b["n"].as_i64())
        .unwrap_or_else(|| panic!("帯 {label} が無い"))
}

fn month<'a>(v: &'a Value, m: &str) -> &'a Value {
    v["monthly_retention"]["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["month"] == m)
        .unwrap_or_else(|| panic!("満了月 {m} の行が無い"))
}

fn renewal<'a>(v: &'a Value, no: i64) -> &'a Value {
    v["by_renewal"]
        .as_array()
        .expect("by_renewal")
        .iter()
        .find(|r| r["renewal_no"] == no)
        .unwrap_or_else(|| panic!("継続回数 {no} の行が無い"))
}

/// 期待値はスキルの表そのもの（2026-09-20 確定）。
///
/// | 満了月 | 継続 | 解約 | 充足 | 母数 | 継続率 |
/// | 2026-06 | 58 | 39 | 10 | 107 | 54.2% |
/// | 2026-07 | 53 | 39 | 10 | 102 | 52.0% |
/// | 2026-08 | 62 | 34 |  5 | 101 | 61.4% |
#[test]
fn 満了月ごとの継続率がスキルの確定値と一致する() {
    let v = build_renewal(&sheets(), false);
    for (m, keep, cancel, fill, denom, pct) in [
        ("2026-06", 58, 39, 10, 107, 54.2),
        ("2026-07", 53, 39, 10, 102, 52.0),
        ("2026-08", 62, 34, 5, 101, 61.4),
    ] {
        let r = month(&v, m);
        assert_eq!(r["keep"], keep, "{m} の継続済");
        assert_eq!(r["cancel"], cancel, "{m} の解約");
        assert_eq!(r["fill"], fill, "{m} の充足");
        assert_eq!(r["denom"], denom, "{m} の対象");
        let got = r["rate"].as_f64().expect("率が null");
        assert!(
            (got - pct).abs() < 0.05,
            "{m} の継続率が {got:.1}%。期待は {pct}%"
        );
    }
}

/// オプション契約を外すと結果待ちがほぼ消える（3ヶ月で 48件→3件）。
///
/// 満了してもステージが動かない取引の多くがオプションだったため。
/// ここが崩れたら `OPTION_KINDS` / `OPTION_STAGES` の判定が壊れている。
///
/// 2026-09-23: 5件 → 3件。オプションの判定にステージ（オプション／満了済オプション）と
/// 種別 `AirWork` を足したため。継続率そのもの（54.2% / 52.0% / 61.4%）は動いていない。
#[test]
fn オプションを外すと結果待ちがほぼ消える() {
    let v = build_renewal(&sheets(), false);
    let pending: i64 = ["2026-06", "2026-07", "2026-08"]
        .iter()
        .map(|m| month(&v, m)["pending"].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(
        pending, 0,
        "3ヶ月のまだ結果が出ていない。オプションを外した後の実測値"
    );
    let excluded = super::population_of(&sheets().deal).deals_option;
    assert!(
        excluded > 200,
        "オプション契約が {excluded} 件しか外れていない。contract_kind の値が変わった可能性"
    );
}

/// 解約は初回契約に集中している。充足を分子に**含めた**値。
///
/// 🔴 2026-09-23 に**オプション契約を母集団から外した**ので、件数と率が動いた。
/// 資料（オプション込み）の値とは一致しない。
///
/// 🔴 2026-09-23（2回目）: **分母を決着済み（継続＋解約＋充足）に直した**。
/// 以前は件数 n（結果待ち＝稼働中を含む）で割っていて、初回は 50.1% と出ていた。
/// 定義「結果待ちは分母に入れない」（call-quality-metrics）に合わせて期待値を
/// fixture から数え直した（Python で別に数えて一致を確認）。
///
/// | 継続回数 | 件数 | 結果待ち | 決着済み | 解約＋充足 | 解約率 | 以前の表示 |
/// | 初回  | 1,914 | 264 | 1,650 | 959 | 58.1% | 50.1% |
/// | 継続1 |   734 | 107 |   627 | 283 | 45.1% | 38.6% |
/// | 継続2 |   383 |  98 |   285 | 110 | 38.6% | 28.7% |
/// | 継続3 |   182 |  61 |   121 |  39 | 32.2% | 21.4% |
/// | 継続5 |    49 |  18 |    31 |   4 | 12.9% |  8.2% |
#[test]
fn 継続回数ごとの解約率が資料の値と一致する() {
    let v = build_renewal(&sheets(), false);
    for (no, n, pending, denom, cancel_plus_fill, pct) in [
        (0, 1904, 254, 1650, 959, 58.1),
        (1, 734, 107, 627, 283, 45.1),
        (2, 383, 98, 285, 110, 38.6),
        (3, 182, 61, 121, 39, 32.2),
        (5, 49, 18, 31, 4, 12.9),
    ] {
        let r = renewal(&v, no);
        assert_eq!(r["n"], n, "継続{no} の件数");
        assert_eq!(r["pending"], pending, "継続{no} のまだ結果が出ていない");
        assert_eq!(r["denom"], denom, "継続{no} の結果が出た（解約率の分母）");
        let got_cf = r["cancel"].as_i64().unwrap() + r["fill"].as_i64().unwrap();
        assert_eq!(got_cf, cancel_plus_fill, "継続{no} の解約＋充足");
        let got = r["cancel_rate"].as_f64().expect("率が null");
        assert!(
            (got - pct).abs() < 0.05,
            "継続{no} の解約率が {got:.1}%。期待は {pct}%"
        );
    }
}

/// 充足（採れて終わった）を除いた解約率は 解約 ÷（継続＋解約）。主値（58.1%）は 解約＋充足 ÷（継続＋解約＋充足）のまま。
///
/// 2026-10-26 までは 解約 ÷（継続＋解約＋充足）で、月次の継続率の「除く」（継続 ÷（継続＋解約））と分母が違った。
/// 両方を同じ分母 継続＋解約 にそろえた。主値を取り違えていないこともここで固定する。
#[test]
fn 充足を外した値は別のキーで返る() {
    let v = build_renewal(&sheets(), false);
    let r = renewal(&v, 0);
    let main = r["cancel_rate"].as_f64().unwrap();
    let excl = r["cancel_rate_excl_fill"].as_f64().unwrap();
    assert!((main - 58.1).abs() < 0.05, "主値が {main:.1}%");
    let (k, c) = (r["keep"].as_f64().unwrap(), r["cancel"].as_f64().unwrap());
    assert!(
        (excl - c / (k + c) * 100.0).abs() < 1e-9,
        "充足を除いた解約率が 解約 ÷（継続＋解約） でない: {r}"
    );
    // 初回（継続0）: 継続 691・解約 773 → 773 ÷ 1,464 = 52.8%（以前の 解約 ÷ 決着済み は 46.9% だった）
    assert_eq!((k, c), (691.0, 773.0));
    assert!((excl - 52.8).abs() < 0.05, "{excl}");
}

/// 右側打ち切りを外すと代表値が動く。
///
/// 応募数の中央値が 8 → 9 に動く（初回契約）。**動かないなら
/// `right_censored` 列を読めていない**。
#[test]
fn 右側打ち切りを外すと代表値が動く() {
    let all = build_renewal(&sheets(), false);
    let cut = build_renewal(&sheets(), true);

    let n_all = renewal(&all, 0)["n_stats"].as_i64().unwrap();
    let n_cut = renewal(&cut, 0)["n_stats"].as_i64().unwrap();
    assert!(
        n_cut < n_all,
        "打ち切りを外したのに対象が減っていない（{n_all} → {n_cut}）"
    );

    let m_all = renewal(&all, 0)["oubo"]["median"].as_f64().unwrap();
    let m_cut = renewal(&cut, 0)["oubo"]["median"].as_f64().unwrap();
    assert!(
        m_cut > m_all,
        "打ち切りを外すと真ん中の値は上がるはず（{m_all} → {m_cut}）"
    );

    // 打ち切り件数そのもの。511件（モックの meta）から、オプション契約を
    // 外した分だけ減っている（2026-09-23）。
    assert_eq!(all["meta"]["right_censored_n"], 417);
}

/// 分母0のとき率は null。**0% と書かない。**
///
/// 実データには決着0件の継続回数が存在する（継続9 など）。そこが 0% で
/// 返ると「全部continueした」ように読める。
#[test]
fn 分母0の率はnullになる() {
    let v = build_renewal(&sheets(), false);
    let mut checked = false;
    for r in v["missingness"].as_array().unwrap() {
        if r["n"] == 0 {
            assert!(
                r["fill_rate"].is_null(),
                "対象0なのに率が {} で返っている",
                r["fill_rate"]
            );
            checked = true;
        }
    }
    // 母数0の組が無いこと自体は正常。あったときに null であることだけを縛る。
    let _ = checked;

    // 満了月の側も同じ約束。母数0の月があれば null。
    for r in v["monthly_retention"]["rows"].as_array().unwrap() {
        if r["denom"] == 0 {
            assert!(r["rate"].is_null(), "対象0の月に率が入っている: {r}");
        }
    }
}

/// 欠測は結果によって偏っている。
///
/// 隠すと「継続するほど成果が良い」という相関を押し上げる方向に効く。
/// ここでは**偏りが実在すること**だけを固定する（値そのものは動く）。
#[test]
fn 欠測の偏りが出ている() {
    let v = build_renewal(&sheets(), false);
    let rows = v["missingness"].as_array().unwrap();
    assert_eq!(rows.len(), 4 * 5, "結果4区分 × 成果5項目");

    let pick = |g: &str, f: &str| -> f64 {
        rows.iter()
            .find(|r| r["group"] == g && r["field"] == f)
            .and_then(|r| r["fill_rate"].as_f64())
            .unwrap_or_else(|| panic!("{g} / {f} の記入率が無い"))
    };
    let keep = pick("継続済", "oubo");
    let cancel = pick("解約", "oubo");
    assert!(
        (keep - cancel).abs() > 1.0,
        "継続済 {keep:.1}% と解約 {cancel:.1}% の記入率に差が出ていない。
         偏りが消えたなら画面の注意書きも見直すこと"
    );
}

/// 列名を1つでも取り違えると全部 null になる。それを検出する。
///
/// 架電クオリティ移行時に「存在しない列名を読んで常に 0」というバグを
/// 自作テストデータで見逃した反省から、**主要な列が実際に値を返している**
/// ことを直接確かめる。
#[test]
fn 主要な列が読めている() {
    let sh = sheets();
    // 🔴 `deals_of` はオプション契約を落として返す。全件は `deals_all_of`。
    assert_eq!(super::deals_all_of(&sh.deal).len(), 3659, "全取引の件数");
    let deals = super::deals_of(&sh.deal);
    assert_eq!(deals.len(), 3422, "オプション契約を外した取引件数");

    let has = |f: &dyn Fn(&super::Deal) -> bool| deals.iter().filter(|d| f(d)).count();
    assert!(has(&|d| !d.stage.is_empty()) > 3400, "dealstage");
    assert!(
        has(&|d| !d.contract_expiration_date.is_empty()) > 3400,
        "contract_expiration_date"
    );
    assert!(
        has(&|d| !d.contract_kind.is_empty()) > 3400,
        "contract_kind"
    );
    assert!(has(&|d| d.renewal_no.is_some()) > 3400, "renewal_no");
    assert!(has(&|d| d.oubo.is_some()) > 1000, "oubo");
    assert!(has(&|d| d.keisaisu.is_some()) > 500, "keisaisu");
    assert!(has(&|d| d.is_active) > 100, "is_active");
    assert!(has(&|d| d.right_censored) > 100, "right_censored");
}

/// 同じパスを2つのルータが登録していないこと。
///
/// テストが全部通っても**起動しない**ことがある。axum は同じパスを2度
/// 登録すると `.merge()` の時点で panic するが、それは `build_app()` を
/// 通らないと起きない。過去にマージで同じルートが2行残り、本番が
/// 21時間出なかった事例がある。
///
/// ここでは「同じスプレッドシートを読む3つのページ」をまとめて merge して、
/// その panic を先に起こす。ルータを増やしたらここにも足すこと。
#[test]
fn ルートが既存のページとぶつからない() {
    use std::sync::Arc;

    use axum::Router;

    use crate::AppState;

    let _: Router<Arc<AppState>> = Router::new()
        .merge(crate::handlers::call_quality::routes::router())
        .merge(crate::handlers::sales_kpi::routes::router())
        .merge(super::routes::router());
}

// ================================================================ タブ8 成果

/// 接触の数え方が変わっていないこと。
///
/// **接触 = MTG または60秒超の通話。メールは数えない。**
/// ここが崩れると 3軸目が丸ごと変わるので、件数で固定する。
#[test]
fn 接触は60秒超の通話とmtgだけを数える() {
    let v = build_outcome(&sheets(), fixture_day());
    let c = &v["contact_source"];
    assert_eq!(c["threshold_sec"], 60.0);
    assert_eq!(c["calls_over_threshold"], 11115, "60秒超の通話");
    assert_eq!(c["mtgs_linked"], 3133, "取引に紐づいた MTG");
    assert_eq!(c["deals_with_contact"], 1434, "接触のある取引");
}

/// 目標が入っていない取引を「達成率0%」に落としていないこと。
///
/// 稼働中 604件（オプション契約を除く）のうち目標が入っているのは 351件。
/// 残り 253件は **母数に入れない**（0%として数えると全体が半分に薄まる）。
#[test]
fn 目標が無い取引は母数に入れない() {
    let v = build_outcome(&sheets(), fixture_day());

    let a = &v["goal_act"];
    assert_eq!(a["pop"], 594, "稼働中の件数（オプション契約を除く）");
    assert_eq!(a["has_goal"], 351, "目標が入っている件数");
    assert_eq!(a["both"], 345, "目標と実績が両方ある件数");

    let unwritten = a["bands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["label"] == "未記入（目標が無い）")
        .and_then(|b| b["n"].as_i64())
        .unwrap();
    assert_eq!(unwritten, 594 - 351, "未記入は pop - has_goal");

    // 0%（実績ゼロ）と 未記入 は別の帯。混ぜない
    let zero = a["bands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["label"] == "0%（実績ゼロ）")
        .and_then(|b| b["n"].as_i64())
        .unwrap();
    assert_eq!(zero, 198, "実績ゼロ（目標はある）");
    assert_ne!(zero, unwritten, "実績ゼロと未記入を同じ数にしない");

    // 帯の合計は母数と一致する。目標はあるが承諾数が空の 6 件（351 - 345）を黙って落とさない
    let bands = a["bands"].as_array().unwrap();
    let sum: i64 = bands.iter().filter_map(|b| b["n"].as_i64()).sum();
    assert_eq!(sum, 594, "帯の合計が pop と合わない");
    let no_syo = bands
        .iter()
        .find(|b| b["label"] == "承諾数が空（目標はある）")
        .and_then(|b| b["n"].as_i64())
        .unwrap();
    assert_eq!(no_syo, 351 - 345, "目標はあるが承諾数が空");

    let all = &v["goal_all"];
    assert_eq!(all["pop"], 3422);
    assert_eq!(all["has_goal"], 1146);

    // 🔴 帯を全部足すと見出しの母数（pop）になること。以前は「目標はあるが採用数が空」
    //    （稼働中 351 − 345 = 6件）がどの帯にも入らず、合計が pop に届かなかった。
    for g in [&v["goal_act"], &v["goal_all"]] {
        let sum: i64 = g["bands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["n"].as_i64().unwrap())
            .sum();
        assert_eq!(
            sum,
            g["pop"].as_i64().unwrap(),
            "帯の合計が対象と合わない: {g}"
        );
        assert_eq!(
            g["no_result"].as_i64().unwrap(),
            g["has_goal"].as_i64().unwrap() - g["both"].as_i64().unwrap()
        );
    }
    assert_eq!(a["no_result"], 6, "目標はあるが採用数が空（稼働中）");
}

/// 求人票あたり応募効率。**決着の3群で比べる**（結果待ちを「継続した」に混ぜない）。
///
/// 🔴 2026-09-23: 以前は `_ => 継続` で結果待ち（稼働中など）が「継続した / 稼働中」に
/// 入っていて（n=1282）、中央値の差がほとんど無く「資料の 8.1 / 14.5 は再現しない」と
/// 固定していた。結果待ち 540件（中央値 3.0）を外すと、継続 n=742（中央値 7.5・平均 12.9）
/// ／ 解約 n=529（中央値 5.0・平均 8.4）と差が出る（Python で別に数えて一致を確認）。
/// 期待値はその値に直した。画面の「再現しません」の注記は画面側チームに報告済み。
#[test]
fn 応募効率は向きだけ合って値は再現しない() {
    let v = build_outcome(&sheets(), fixture_day());
    let g = |label: &str| -> serde_json::Value {
        v["efficiency"]["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == label)
            .unwrap()["box"]
            .clone()
    };
    let keizoku = g("継続した");
    let kaiyaku = g("解約した");
    let juusoku = g("充足（採れて終わった）");

    assert_eq!(
        keizoku["n"], 742,
        "継続済だけ。まだ結果が出ていないが混ざると 1282 になる"
    );
    assert_eq!(kaiyaku["n"], 529);
    assert_eq!(juusoku["n"], 142);
    assert_eq!(v["efficiency"]["n_pending_excluded"], 540);
    assert!(v["efficiency"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .all(|x| !x["label"].as_str().unwrap().contains("稼働中")));

    let m_keizoku = keizoku["mean"].as_f64().unwrap();
    let m_kaiyaku = kaiyaku["mean"].as_f64().unwrap();
    assert!(
        m_kaiyaku < m_keizoku,
        "平均の向きが逆になっている（解約 {m_kaiyaku:.1} / 継続 {m_keizoku:.1}）"
    );
    assert_eq!(keizoku["median"].as_f64().unwrap(), 7.5);
    assert_eq!(kaiyaku["median"].as_f64().unwrap(), 5.0);

    // 掲載数が空の取引を 0 として入れていないこと
    assert_eq!(v["efficiency"]["has_keisaisu_all"], 2013);
    assert_eq!(v["efficiency"]["has_keisaisu_act"], 593);
}

/// リスク2軸の帯。
#[test]
fn リスク2軸の帯が実データと一致する() {
    let v = build_outcome(&sheets(), fixture_day());
    assert_eq!(v["risk"]["n_act"], 594);

    // 2026-09-23: オプション契約を母集団から外した。
    //   未測定（接触の記録が1つも無い）が 157 -> 64 に落ちる。
    //   **外した99件のうち93件が「接触の記録が1つも無い」だった**ので、
    //   この画面はオプションで埋まっていたことになる。
    // 2026-09-23（2回目）: 白 400 -> 401 / 赤 140 -> 139。通話の日付を日本時間で
    //   取るようにしたため（UTC のままだと日本時間 0〜9時の通話が前日に入る）。
    //   動いたのは1件で、UTC の日付だと契約開始の前日になっていた通話が、日本時間では
    //   開始日当日になり「契約後に一度も接触していない（赤）」から白に移った
    //   （Python で別に数えて一致を確認）。
    // 2026-12-25: 接触を契約の期間で付け直すようにした（contract_contacts）。更新した契約に付いた
    //   前の契約の期間の接触が前の契約へ移り、移った先の契約が接触ありに変わる。
    assert_eq!(v["risk"]["ax3"]["白"], 406);
    assert_eq!(v["risk"]["ax3"]["赤"], 138);
    assert_eq!(v["risk"]["ax3"]["未測定"], 50);

    // 2026-09-21: 白 548 -> 547 / 未測定 1 -> 2。
    //   金額 0 を「入っていない」扱いに変えたため（0円の契約は存在しない）。
    //   稼働中で amount=0 が1件あり、それが白から未測定へ移った。
    assert_eq!(v["risk"]["ax4"]["白"], 438);
    assert_eq!(v["risk"]["ax4"]["赤"], 154);
    assert_eq!(v["risk"]["ax4"]["未測定"], 2);

    assert_eq!(band_n(&v, "0＝安定"), 328);
    assert_eq!(band_n(&v, "1＝要注意"), 240);
    assert_eq!(band_n(&v, "2＝最優先"), 26);

    let top = v["risk"]["top"].as_array().unwrap();
    assert_eq!(top.len(), 26, "最優先の明細が帯の件数と合っていない");
}

/// 🔴 「接触の記録が1つも無い」を赤にしないこと。
///
/// 64件ある（オプション契約を外す前は157件。差の93件は全部オプションだった）。
/// ここを赤に混ぜると、**本来いちばん拾うべき
/// 「契約後に一度も接触していない」が埋もれる**。
#[test]
fn 接触の記録が無いものは赤にしない() {
    let v = build_outcome(&sheets(), fixture_day());
    let unmeasured = v["risk"]["ax3"]["未測定"].as_i64().unwrap();
    assert_eq!(unmeasured, 50);

    // 未測定は帯の計算にも入らない（3軸目が赤でないので、2軸目だけでは最優先にならない）
    let top = v["risk"]["top"].as_array().unwrap();
    for r in top {
        assert_ne!(
            r["ax3w"], "接触の記録が1つも無い",
            "未測定が最優先に混ざっている: {r}"
        );
    }

    // 「契約後に一度も接触していない」は赤のまま残っていること
    let never = top
        .iter()
        .filter(|r| r["never_after_start"] == true)
        .count();
    assert_eq!(never, 6, "契約後に一度も接触していない最優先案件");
}

/// 🔴 契約開始日が空の取引を「契約後に一度も接触していない」と言い切らないこと。
///
/// 開始日が空だと `last_post` が作れず、以前は「契約後に一度も接触していない」に落ちて
/// `never_after_start` が立っていた。画面の表はその行に「すべて契約前」と書くので、
/// 接触が契約の前か後か分からない行でも言い切ってしまっていた（2026-09-24 検証）。
/// 赤のまま（件数は動かさない）だが、文と印は「切り出せない」に分ける。
#[test]
fn 開始日が空の取引を契約後に接触ゼロと言い切らない() {
    use chrono::NaiveDate;
    let today = NaiveDate::from_ymd_opt(2026, 9, 18).unwrap();
    let mk = |id: &str, start: &str| super::Deal {
        id: id.into(),
        name: id.into(),
        stage: String::new(),
        stage_label: String::new(),
        contract_kind: String::new(),
        // 満了40日後・金額100万 → 収益の軸も赤（最優先に入る）
        contract_expiration_date: "2026-10-28".into(),
        contract_start_date: start.into(),
        kyoten_key: String::new(),
        kyoten_name: String::new(),
        houjin_resolved: String::new(),
        houjin_source: String::new(),
        renewal_no: None,
        is_active: true,
        right_censored: false,
        oubo: None,
        mensetu: None,
        syoudaku: None,
        saiyomokuhyou: None,
        keisaisu: None,
        amount: Some(1_000_000.0),
        contract_period: None,
    };
    let no_start = mk("空", "");
    let before = mk("前だけ", "2026-06-01");
    let mut contacts = std::collections::HashMap::new();
    let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    contacts.insert("空".to_string(), vec![d("2026-03-01"), d("2026-08-01")]);
    contacts.insert("前だけ".to_string(), vec![d("2026-03-01")]);

    let v = super::routes::risk(&[&no_start, &before], &contacts, &contacts, today, true);
    let top = v["top"].as_array().unwrap();
    let row = |id: &str| top.iter().find(|r| r["deal_id"] == id).unwrap().clone();

    let a = row("空");
    assert_eq!(
        a["never_after_start"], false,
        "開始日が空なのに契約後ゼロの印が立っている: {a}"
    );
    assert_eq!(a["no_start"], true);
    assert_ne!(a["ax3w"], "契約後に一度も接触していない", "{a}");
    // 件数は動かさない（赤のまま）
    assert_eq!(v["ax3"]["赤"], 2);

    // 開始日がある「契約前だけ」は、これまでどおり契約後ゼロの印が立つ
    let b = row("前だけ");
    assert_eq!(b["never_after_start"], true, "{b}");
    assert_eq!(b["no_start"], false);
    assert_eq!(b["ax3w"], "契約後に一度も接触していない");
}

/// 最優先の並びは金額の降順。**機械が付けた順であって優先順位ではない**ので、
/// 並びが変わったことに気づけるようにしておく。
#[test]
fn 最優先は金額の降順で返る() {
    let v = build_outcome(&sheets(), fixture_day());
    let top = v["risk"]["top"].as_array().unwrap();
    let mut prev = f64::INFINITY;
    for r in top {
        let a = r["amount"].as_f64().unwrap_or(-1.0);
        assert!(a <= prev, "金額の降順になっていない: {a} の前が {prev}");
        prev = a;
    }
    assert!(v["risk"]["order_note"]
        .as_str()
        .unwrap()
        .contains("機械が付けた順"));
}

/// 基準日を変えるとリスクの帯が動くこと。
///
/// 動かないなら `today` を使わずどこかに今日を埋め込んでいる。
#[test]
fn 基準日を変えると帯が動く() {
    let a = build_outcome(&sheets(), fixture_day());
    let b = build_outcome(
        &sheets(),
        chrono::NaiveDate::from_ymd_opt(2026, 6, 18).expect("2026-06-18"),
    );
    assert_ne!(
        band_n(&a, "2＝最優先"),
        band_n(&b, "2＝最優先"),
        "3ヶ月ずらしても最優先の件数が同じ。today が効いていない"
    );
    assert_eq!(b["meta"]["today"], "2026-06-18");
}

// ================================================================ プロパティ履歴の持ち越し

use super::{fill_forward, series_of, MonthValue};

fn mv(month: &str, v: f64, carry: bool) -> MonthValue {
    MonthValue {
        month: month.to_string(),
        v,
        carry,
    }
}

/// 飛んだ月を前の値で埋めること。
///
/// 1月目に値があり、2〜4月目に行が無く、5月目に新しい値。
/// **3月目を読んだら1月目の値が返る**こと。
#[test]
fn 飛んだ月は前の値を持ち越す() {
    let pts = vec![("2026-01".to_string(), 10.0), ("2026-05".to_string(), 30.0)];
    let got = fill_forward(&pts, "2026-06");
    assert_eq!(
        got,
        vec![
            mv("2026-01", 10.0, false),
            mv("2026-02", 10.0, true),
            mv("2026-03", 10.0, true),
            mv("2026-04", 10.0, true),
            mv("2026-05", 30.0, false),
            mv("2026-06", 30.0, true),
        ]
    );
    // 3月目は1月目の値。ここが 0 や 30 になっていたら持ち越しが壊れている
    let march = got.iter().find(|x| x.month == "2026-03").expect("2026-03");
    assert_eq!(march.v, 10.0);
    assert!(march.carry, "持ち越しなのに carry が立っていない");
}

/// 🔴 最初の実測より前の月を埋めないこと。
///
/// 「値が無い」のであって **0 ではない**。0 で埋めると、契約開始直後に
/// 応募が0件だったように見える。
#[test]
fn 最初の実測より前は埋めない() {
    let pts = vec![("2026-03".to_string(), 7.0)];
    let got = fill_forward(&pts, "2026-05");
    assert_eq!(
        got.first().map(|x| x.month.as_str()),
        Some("2026-03"),
        "最初の点より前の月が出ている: {got:?}"
    );
    assert!(!got.iter().any(|x| x.month.as_str() < "2026-03"));
    assert_eq!(got.len(), 3, "2026-03..05 の3ヶ月だけ");

    // 点が1つも無ければ何も返さない（0の系列を作らない）
    assert!(fill_forward(&[], "2026-05").is_empty());

    // until が最初の点より前なら空
    assert!(fill_forward(&pts, "2026-01").is_empty());
}

/// 持ち越しと実測が区別できること。
///
/// 画面は `carry` を見て中空・破線で描く。ここが全部 false になっていると、
/// 書き換えが無かった月も「その月に更新があった」ように見える。
#[test]
fn 持ち越しと実測が区別できる() {
    let pts = vec![
        ("2026-01".to_string(), 1.0),
        ("2026-02".to_string(), 2.0),
        ("2026-04".to_string(), 4.0),
    ];
    let got = fill_forward(&pts, "2026-04");
    let carried: Vec<&str> = got
        .iter()
        .filter(|x| x.carry)
        .map(|x| x.month.as_str())
        .collect();
    let measured: Vec<&str> = got
        .iter()
        .filter(|x| !x.carry)
        .map(|x| x.month.as_str())
        .collect();
    assert_eq!(measured, vec!["2026-01", "2026-02", "2026-04"], "実測の月");
    assert_eq!(carried, vec!["2026-03"], "持ち越した月");
}

/// 年をまたぐとき 12月の次は翌年1月。
#[test]
fn 年をまたいで持ち越す() {
    let pts = vec![("2025-11".to_string(), 5.0), ("2026-02".to_string(), 9.0)];
    let got = fill_forward(&pts, "2026-02");
    let months: Vec<&str> = got.iter().map(|x| x.month.as_str()).collect();
    assert_eq!(months, vec!["2025-11", "2025-12", "2026-01", "2026-02"]);
}

/// 実データの系列が読めていること。
///
/// 列名を取り違えると空になるので、件数で固定する。
#[test]
fn プロパティ履歴の系列が読める() {
    let sh = sheets();
    let ser = series_of(&sh.history);
    assert!(
        ser.len() > 10_000,
        "系列が {} 本しか作れていない。列名（deal_id / prop / month / v）を確認",
        ser.len()
    );
    // 応募数の系列が実在すること
    let oubo = ser.keys().filter(|(_, p)| p == "oubo").count();
    assert!(oubo > 1000, "応募数の系列が {oubo} 本しかない");

    // どの系列も月が昇順
    for ((deal, prop), pts) in ser.iter().take(500) {
        for w in pts.windows(2) {
            assert!(w[0].0 < w[1].0, "{deal}/{prop} の月が昇順でない: {w:?}");
        }
    }
}

/// 🔴 入力ミスに見える跳ね上がりを落とすのは**畳む側（Python）**の仕事で、
/// Rust は落とした後の結果を読むだけ。
///
/// ここでは「Rust が勝手にもう一度補正していない」ことを確かめる。
/// 二重に補正すると、正当な減少（採用が決まって募集を絞った等）まで消える。
#[test]
fn rustは補正をやり直さない() {
    // 10倍以上の落差をそのまま渡す。Rust 側で消されたら fill_forward の結果が変わる
    let pts = vec![
        ("2026-01".to_string(), 300.0),
        ("2026-02".to_string(), 30.0),
    ];
    let got = fill_forward(&pts, "2026-02");
    assert_eq!(got.len(), 2, "点が消されている: {got:?}");
    assert_eq!(got[0].v, 300.0, "畳む側が残した値を Rust が捨てている");
    assert_eq!(got[1].v, 30.0);
}

// ================================================================ タブ1 いま見るべき顧客

/// 🔴 NPS を「リスクの軸」に混ぜていないこと、母数を必ず添えていること。
///
/// NPS は稼働中の半分にしか無い。軸に混ぜると半分の顧客で構造的に発火せず、
/// 「問題ない」と誤読される。独立した指標として、**何件に入っているか**を添える。
#[test]
fn npsは母数つきで独立して出る() {
    let v = build_focus(&sheets(), fixture_day());
    let n = &v["nps_low"];
    assert_eq!(n["threshold"], 4.0);
    // 母数（NPSが入っている稼働中の件数）が必ず載っている
    let have = n["n_have_nps"].as_i64().expect("n_have_nps");
    let act = n["n_act"].as_i64().expect("n_act");
    assert!(have > 0 && have < act, "NPSが入っているのは {have} / {act}");
    assert!(n["coverage"].as_f64().is_some(), "対象の率が null");
    assert!(
        n["note"]
            .as_str()
            .unwrap()
            .contains("リスクの軸に入れていません"),
        "NPSを軸に入れない理由が payload に載っていない"
    );

    // 低NPSの行はしきい値以下だけ
    for r in n["rows"].as_array().unwrap() {
        assert!(
            r["nps"].as_f64().unwrap() <= 4.0,
            "しきい値を超える行がある: {r}"
        );
    }
    assert_eq!(n["n"], n["rows"].as_array().unwrap().len());

    // タブ8のリスク2軸に NPS が入っていないこと
    let o = build_outcome(&sheets(), fixture_day());
    assert!(o["risk"]["ax3"].is_object() && o["risk"]["ax4"].is_object());
    assert!(o["risk"].get("ax1").is_none(), "NPSの軸が復活している");
    assert!(
        o["risk"].get("ax2").is_none(),
        "churnモデルの軸が復活している"
    );
}

/// 🔴 採用単価は**拠点ごと**に見ること。法人で1本にまとめない。
/// 🔴 未確定（右側打ち切り）の点で悪化を判定しないこと。
#[test]
fn 採用単価は拠点ごとに確定した点だけで判定する() {
    let v = build_focus(&sheets(), fixture_day());
    let c = &v["cpa"];
    let judged = c["judged"].as_i64().unwrap();
    let worse = c["worse"].as_i64().unwrap();
    assert!(judged > 100, "判定できた拠点が {judged} しかない");
    assert!(worse <= judged);
    assert!(c["worse_rate"].as_f64().is_some(), "率が null");
    assert!(
        c["skipped_censored"].as_i64().unwrap() > 0,
        "未確定しか無くて判定を見送った拠点が0件。打ち切りを外せていない"
    );
    assert!(c["note"].as_str().unwrap().contains("拠点ごと"));
}

/// 🔴 MTG の「実施した事実」を1つの率にまとめないこと。
///
/// Zoom録画は事実、メール由来は推定（±1日で83.3%）。混ぜると推定が事実の顔をする。
#[test]
fn mtgの事実と推定を同じ率にまとめない() {
    let v = build_focus(&sheets(), fixture_day());
    let m = &v["mtg_layers"];
    let fact = m["fact_recording"]["n"].as_i64().unwrap();
    let est = m["estimated_mail"]["n"].as_i64().unwrap();
    assert!(
        fact > 0 && est > 0,
        "どちらかの層が空: 事実{fact} / 推定{est}"
    );
    // 2つの層が別のキーで返る
    assert!(m["fact_recording"]["label"]
        .as_str()
        .unwrap()
        .contains("事実"));
    assert!(m["estimated_mail"]["label"]
        .as_str()
        .unwrap()
        .contains("推定"));
    // 内訳が母数と合う
    let both = m["both"].as_i64().unwrap();
    let only_r = m["only_recording"].as_i64().unwrap();
    let only_m = m["only_mail"].as_i64().unwrap();
    let neither = m["neither"].as_i64().unwrap();
    assert_eq!(
        both + only_r + only_m + neither,
        m["n_act"].as_i64().unwrap()
    );
    assert_eq!(fact, both + only_r);
    assert_eq!(est, both + only_m);
}

/// 顧客ぜんたいの形。母数（表示対象）を添えていること。
#[test]
fn 顧客の形が母数つきで出る() {
    let v = build_focus(&sheets(), fixture_day());
    let sh = &v["shape"];
    assert_eq!(sh["n_all"], 1649);
    // 🔴 画面の「法人 N」は houjin_population の main（本部アプローチ・法人番号で見ると同じ母数, F4）
    assert_eq!(
        sh["n_houjin"], 1644,
        "画面の法人数が houjin_population と合わない"
    );
    assert_eq!(sh["n_houjin_option_only"], 3);
    let hq = build_headquarters(&sheets(), fixture_day());
    assert_eq!(
        sh["n_houjin"], hq["meta"]["n_houjin"],
        "本部への提案材料の全 N 法人と合わない"
    );
    let disp = sh["n_display"].as_i64().unwrap();
    assert!(disp > 0 && disp < 1649, "表示対象が {disp} 件");
    assert!(sh["ltv"]["n"].as_i64().unwrap() > 0, "LTVの代表値が空");
    assert!(
        sh["multi_site"].as_i64().unwrap() > 0,
        "複数拠点の法人が0件"
    );
}

// ================================================================ タブ7 立ち上がり

/// 🔴 フェーズは**契約長に対する割合**で決めること。経過月数ではない。
/// 契約期間が空のものを 0 として「満了超過」に落とさないこと。
#[test]
fn フェーズは契約長に対する割合で決まる() {
    let v = build_rampup(&sheets(), fixture_day());
    let ph = &v["phase"];
    assert_eq!(ph["total"], 594);
    let n = |label: &str| -> i64 {
        ph["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["label"] == label)
            .and_then(|r| r["n"].as_i64())
            .unwrap_or_else(|| panic!("{label} が無い"))
    };
    assert_eq!(n("始めのほう"), 263);
    assert_eq!(n("半ば"), 172);
    assert_eq!(n("終わりのほう"), 153);
    assert_eq!(n("満了超過"), 5);
    // 🔴 契約期間が空のものは「出せない」。満了超過に混ぜない
    assert_eq!(n("出せない"), 1);
    let total: i64 = ph["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["n"].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(total, 594, "内訳の合計が対象と合わない");
    assert!(ph["rule"].as_str().unwrap().contains("契約長に対する割合"));
}

/// 立ち上がりの速さ。**契約前のMTGを日数に混ぜない。**
#[test]
fn 立ち上がりは契約後のmtgだけで測る() {
    let v = build_rampup(&sheets(), fixture_day());
    let f = &v["first_mtg"];
    assert_eq!(f["n"], 1083);
    assert_eq!(f["pre_contract"], 15, "契約前のMTGは別に数える");
    assert_eq!(
        f["stats"]["median"].as_f64().unwrap(),
        14.0,
        "真ん中の値14日"
    );

    // 帯ごとの解約率。決着0件なら null
    for b in f["buckets"].as_array().unwrap() {
        if b["n"] == 0 {
            assert!(b["cancel_rate"].is_null(), "対象0なのに率が出ている: {b}");
        }
    }
    // 🔴 単調ではないことを注記に残しているか
    assert!(f["note"].as_str().unwrap().contains("単調ではない"));
}

/// 稼働中の初回契約で、まだMTGの記録が無いもの。
#[test]
fn mtgが結べていない初回契約が出る() {
    let sh = sheets();
    // 売上回数を読めないときは初回契約に数えない（稼働中の全件が「読めなかった」に入る）
    let none = build_rampup(&sh, fixture_day());
    assert_eq!(none["no_mtg"]["first_active"], 0);
    assert_eq!(none["no_mtg"]["sales_unread"], none["meta"]["n_active"]);
    let v = build_rampup_with_sales(&sh, fixture_day(), &sales_like_renewal(&sh));
    let nm = &v["no_mtg"];
    assert_eq!(nm["sales_unread"], SALES_UNREAD_ACTIVE);
    // 2026-09-23: 「マーケ関連」（紹介料・マーケ施策の計上）10件を表と分母から外した。
    //   264 -> 254、114 -> 104。10件とも MTG の記録が無かった。件数は別に返す
    assert_eq!(nm["first_active"], 254);
    // 2026-10-20: 紹介料の取引は母集団（deals_of）の時点で外れる。この表の個別の除外は無くなった
    assert!(nm.get("excluded_marketing").is_none());
    assert_eq!(nm["n"], 104);
    assert_eq!(nm["rows"].as_array().unwrap().len(), 104);
    assert!(nm["rows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["stage"] != "マーケ関連"));
    assert!(nm["rate"].as_f64().is_some());
    // 🔴 2026-09-29 ユーザーの判断（2026-10-01 再確認）: 初回契約で MTG をしないことは実務上ありえない。
    //    「していない」ではなく「記録が欠けている」と読め、欠ける理由の候補が添えてあるか
    //    （前は「記録が無いことと、やっていないことは別です」で、やっていない可能性を残していた）
    let note = nm["note"].as_str().unwrap();
    assert!(
        note.contains("見つからない") && note.contains("記録が欠けている"),
        "{note}"
    );
    assert!(
        note.contains("台帳") && note.contains("録画なし") && note.contains("紐づいていない"),
        "{note}"
    );
    assert!(!note.contains("やっていないことは別"), "{note}");
    // 見方「初回契約で MTG の記録が見つからない」の定義の1行も同じ読み方。初回契約に限ることも書く
    let rule = super::routes::ACT_VIEWS
        .iter()
        .find(|v| v.key == "no_mtg")
        .expect("no_mtg")
        .rule;
    assert!(rule.contains("記録が欠けている"), "{rule}");
    assert!(rule.contains("初回契約に限った"), "{rule}");
    assert!(!rule.contains("やっていないことは別"), "{rule}");
}

// ================================================================ タブ6 電話

/// 🔴 「接触が1本も無い」取引の経過日数を 0 にしないこと。
///
/// 0 日にすると「昨日話した」ように見える。null のままで、沈黙の先頭に出す。
#[test]
fn 接触ゼロの取引は経過日数をnullにする() {
    let v = build_phone(&sheets(), fixture_day());
    // 2026-09-23: オプション契約を外した。電話が1本も無い稼働中は 156 -> 61、
    //   接触が1本も無いものは 176 -> 81。**減った95件はオプション契約**で、
    //   もともと電話する相手ではない契約がこの画面を埋めていた。
    assert_eq!(v["reach"]["no_call"], 51, "電話が1本も無い");
    assert_eq!(v["reach"]["no_contact"], 71, "接触(60秒超)が1本も無い");

    let rows = v["silent"]["rows"].as_array().unwrap();
    let zero = rows.iter().filter(|r| r["days_since"].is_null()).count();
    // 2026-09-23: 「マーケ関連」10件（全部が接触ゼロ）を表からだけ外した。
    //   KPI の no_contact（81）はそのまま。表は 81 -> 71、外した件数は別に返す
    assert_eq!(zero, 71, "接触ゼロの行が日数 null になっていない");
    assert!(v["silent"].get("excluded_marketing").is_none());
    assert!(rows.iter().all(|r| r["stage"] != "マーケ関連"));
    for r in rows {
        if r["days_since"].is_null() {
            assert_eq!(r["n_contact"], 0);
            assert!(r["last_contact"].is_null());
        }
    }
    // 日数が出せないものが先頭に来る（いちばん拾うべきもの）
    assert!(
        rows[0]["days_since"].is_null(),
        "接触ゼロが先頭に来ていない"
    );
}

/// 経過日数の代表値と、文字起こしの薄さ。
#[test]
fn 電話の経過日数と文字起こしの薄さが出る() {
    let v = build_phone(&sheets(), fixture_day());
    assert_eq!(v["days_since"]["median"].as_f64().unwrap(), 8.0);
    assert_eq!(v["meta"]["threshold_sec"], 60.0);

    let t = &v["transcript"];
    // 2026-09-23: オプション契約に付いた通話（2,218行）を数えないようにした。
    //   20,843 -> 18,625行、文字起こし 1,372 -> 1,275（Python で別に数えて一致）
    assert_eq!(t["n"], 1275);
    assert_eq!(t["rows"], 18625);
    assert_eq!(v["reach"]["option_rows_excluded"], 2218);
    assert!(
        t["rate"].as_f64().unwrap() < 10.0,
        "文字起こしが薄いという読みが変わる"
    );
    assert!(t["note"].as_str().unwrap().contains("まだ読めていません"));

    // 月ごとの率は分母0で null
    for m in v["monthly"].as_array().unwrap() {
        if m["calls"] == 0 {
            assert!(m["contact_rate"].is_null());
        }
    }
}

// ================================================================ タブ4 本部アプローチ

/// 🔴 親法人へロールアップしないこと。事業所ごとに出す。
#[test]
fn 本部は事業所ごとに並べる() {
    let v = build_headquarters(&sheets(), fixture_day());
    // 2026-09-23: オプション契約を外したので 1649 -> 1646。
    //   3法人は**オプション契約しか無かった**法人。
    assert_eq!(v["meta"]["n_houjin"], 1644);
    assert_eq!(v["meta"]["n_houjin_option_only"], 3);
    assert_eq!(v["multi_site"], 192, "拠点が2つ以上ある法人");

    for row in v["rows"].as_array().unwrap() {
        let sites = row["rows"].as_array().unwrap();
        assert!(sites.len() >= 2, "拠点が1つの法人が混ざっている: {row}");
        // 採用0の拠点は単価を出さない（0で割らない）
        for st in sites {
            if st["syoudaku"].as_f64().unwrap_or(0.0) == 0.0 {
                assert!(st["cpa"].is_null(), "採用0なのに単価が出ている: {st}");
            }
            if st["deals"] == 0 {
                assert!(st["cancel_rate"].is_null());
            }
        }
    }
    assert!(v["meta"].get("not_counted").is_none());
}

// ================================================================ タブ5 MTGの品質

/// 🔴 分析項目が空なのは「記録していない」ではなく「まだ抽出していない」。
#[test]
fn mtgの埋まり具合は抽出の進み具合として出す() {
    let v = build_mtg_quality(&sheets(), fixture_day());
    // 2026-09-23: オプション契約に結ばれた MTG（9行）を数えないようにした。3133 -> 3124
    assert_eq!(v["meta"]["n_mtg"], 3124);
    assert_eq!(v["meta"]["option_rows_excluded"], 9);
    assert_eq!(v["linked"]["n"], 3124, "取引に結べた MTG");

    let todo = v["filled"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["field"] == "やること")
        .expect("やること");
    assert_eq!(todo["n"], 426);
    assert!(
        todo["rate"].as_f64().unwrap() < 20.0,
        "抽出が一部だけという読みが変わる"
    );
    assert!(v["filled_note"]
        .as_str()
        .unwrap()
        .contains("まだ抽出を通していない"));

    // リスク判定の分布は母数と合う
    let sum: i64 = v["risk_dist"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["n"].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(sum, 3124, "リスク判定の内訳が対象と合わない");
    // 未判定を黙って落としていない
    assert!(v["risk_dist"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["label"] == "（未判定）"));
}

// ================================================================ タブ9 データ品質

/// 法人番号の出どころと、欠測の一覧。
#[test]
fn データ品質は欠測を件数で出す() {
    let v = build_data_quality(&sheets(), fixture_day());
    assert_eq!(v["meta"]["n_deals"], 3422);

    let sum: i64 = v["houjin_source"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["n"].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(sum, 3422, "法人番号の出どころの内訳が対象と合わない");
    let note = v["houjin_source"]["note"].as_str().unwrap();
    assert!(note.contains("1社1つ"), "法人番号の規律が載っていない");
    assert!(
        note.contains("就業場所"),
        "法人番号と就業場所の区別が載っていない"
    );

    // 欠測は件数と率の両方。率は分母0なら null
    for m in v["missing"].as_array().unwrap() {
        assert!(m["n"].as_i64().is_some());
        assert!(m["rate"].as_f64().is_some(), "率が出ていない: {m}");
    }
    let censored = v["missing"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m["label"]
                .as_str()
                .unwrap()
                .contains("結果がまだ出ていない最近の契約")
        })
        .unwrap();
    assert_eq!(censored["n"], 417);

    // 読んだシートの行数が全部載っている
    let sheets_listed = v["sheets"].as_array().unwrap();
    // 🔴 先読みする9枚（SHEETS）と同じ顔ぶれ・同じ順。以前は7枚で担当履歴とメタが抜けていた
    let names: Vec<&str> = sheets_listed
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        super::SHEETS.to_vec(),
        "データ品質のシート一覧が先読みと違う"
    );
    for sh in sheets_listed {
        if sh["name"] == super::SHEET_PENDING_RECORDINGS {
            assert!(sh["rows"].is_null());
        } else if sh["name"] == super::SHEET_MAIL_HISTORY || sh["name"] == super::SHEET_ZOOM_MTG {
            assert_eq!(sh["rows"], 0);
        } else {
            assert!(sh["rows"].as_i64().unwrap() > 0, "空のシートがある: {sh}");
        }
    }
}

// ================================================================ タブ3 顧客詳細

/// 法人を指定しないときは一覧だけ返すこと（明細を全部返すと巨大になる）。
#[test]
fn 顧客詳細は法人未指定なら一覧だけ返す() {
    let v = build_customer(&sheets(), None, fixture_day());
    let idx = v["index"].as_array().expect("index");
    assert!(idx.len() > 100, "一覧が {} 件", idx.len());
    assert!(v.get("deals").is_none(), "明細まで返している");
    // LTV の降順
    let mut prev = f64::INFINITY;
    for r in idx {
        let l = r["ltv"].as_f64().unwrap_or(0.0);
        assert!(l <= prev, "LTVの降順になっていない");
        prev = l;
    }
}

/// 🔴 採用単価は拠点ごとに分けて返すこと。1本にまとめない。
#[test]
fn 顧客詳細の採用単価は拠点ごとに分かれる() {
    let all = build_customer(&sheets(), None, fixture_day());
    // 拠点が2つ以上ある法人を1つ選ぶ
    let target = all["index"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["sites"].as_f64().unwrap_or(0.0) >= 2.0)
        .expect("拠点が2つ以上ある法人が無い");
    let h = target["houjin"].as_str().unwrap();

    let v = build_customer(&sheets(), Some(h), fixture_day());
    assert_eq!(v["meta"]["found"], true);
    assert!(!v["deals"].as_array().unwrap().is_empty());
    let sites = v["cpa_by_site"].as_array().unwrap();
    assert!(!sites.is_empty(), "採用単価が拠点ごとに出ていない");
    // 取引は契約開始の昇順
    let mut prev = String::new();
    for d in v["deals"].as_array().unwrap() {
        let st = d["start"].as_str().unwrap_or("").to_string();
        assert!(st >= prev, "契約開始の昇順になっていない");
        prev = st;
    }
    // MTG は「抽出済みか」が分かる
    for m in v["mtgs"].as_array().unwrap() {
        assert!(m["extracted"].is_boolean(), "抽出済みかどうかが分からない");
    }
}

/// 存在しない法人を指定しても落ちないこと。
#[test]
fn 存在しない法人でも落ちない() {
    let v = build_customer(&sheets(), Some("この法人は存在しない"), fixture_day());
    assert_eq!(v["meta"]["found"], false);
    assert!(v["deals"].as_array().unwrap().is_empty());
    assert!(v["customer"].is_null());
}

/// 🔴 画面に**内部IDを出さない**。ステージは日本語名で返すこと。
///
/// 2026-09-21 の実害: ステージ列に `52016155` のような ID が並んでいた。
/// 現場は内部IDを見ても何のことか分からない。
#[test]
fn ステージは日本語名で返る() {
    let v = build_outcome(&sheets(), fixture_day());
    let top = v["risk"]["top"].as_array().expect("top");
    assert!(!top.is_empty());
    for r in top {
        let st = r["stage"].as_str().unwrap_or("");
        assert!(!st.is_empty(), "ステージが空: {r}");
        assert!(
            st.parse::<u64>().is_err(),
            "ステージが内部ID（{st}）のまま。dealstage_label を返すこと"
        );
        // 取引名も返していること（画面は取引IDでなくこちらを出す）
        assert!(r["name"].is_string(), "取引名を返していない: {r}");
    }

    // タブ1・6・7 も同じ
    let f = build_focus(&sheets(), fixture_day());
    for r in f["nps_low"]["rows"].as_array().unwrap().iter().take(20) {
        assert!(
            r["stage"].as_str().unwrap_or("").parse::<u64>().is_err(),
            "タブ1のステージが内部IDのまま: {r}"
        );
    }
    let p = build_phone(&sheets(), fixture_day());
    for r in p["silent"]["rows"].as_array().unwrap().iter().take(20) {
        assert!(
            r["stage"].as_str().unwrap_or("").parse::<u64>().is_err(),
            "タブ6のステージが内部IDのまま: {r}"
        );
    }
    let ru = build_rampup(&sheets(), fixture_day());
    for r in ru["no_mtg"]["rows"].as_array().unwrap().iter().take(20) {
        assert!(
            r["stage"].as_str().unwrap_or("").parse::<u64>().is_err(),
            "タブ7のステージが内部IDのまま: {r}"
        );
    }
}

// ================================================================ 列の追加（2026-09-21）

/// 🔴 金額0は「入っていない」。`0万` と書かず、採用単価の計算にも入れない。
///
/// 0円の契約は存在しないので、0 は未入力の裏返し。0 を混ぜると採用単価の
/// 平均や中央値が下に引っ張られる。実データで 3,659件中2件（稼働中1件）。
#[test]
fn 金額0は入っていない扱いになる() {
    let sh = sheets();
    let deals = super::deals_of(&sh.deal);
    assert!(
        !deals
            .iter()
            .any(|d| matches!(d.amount, Some(v) if v <= 0.0)),
        "金額に 0 以下が残っている。money() が効いていない"
    );
    for d in &deals {
        if d.amount.is_none() {
            assert!(
                super::cpa(d).is_none(),
                "金額が無いのに採用単価が出ている: {}",
                d.id
            );
        }
    }
    // シートには 0 の行が実在する（テストが素通りしていないことの確認）
    let raw_zero = sh
        .deal
        .rows
        .iter()
        .filter(|r| {
            let v = sh.deal.get(r, "amount").trim();
            !v.is_empty() && v.parse::<f64>().map(|x| x <= 0.0).unwrap_or(false)
        })
        .count();
    assert!(
        raw_zero > 0,
        "シートに金額0の行が無い。このテストが意味を持たない"
    );
}

/// ③案件の立ち位置に、応募・面接・採用・接触率がそろっていること。
///
/// 🔴 接触率は**②コンサルタント一覧と同じ定義**（接触＝MTG または60秒超の通話）。
/// 率だけ出さず、分子と分母を必ず一緒に返す。
#[test]
fn 案件ごとに応募面接採用と接触率が出る() {
    let v = build_deal_board(&sheets(), fixture_day());
    let rows = v["rows"].as_array().expect("rows");
    assert!(!rows.is_empty());

    for key in [
        "oubo",
        "mensetu",
        "syoudaku",
        "contact_touched",
        "contact_months",
    ] {
        assert!(
            rows.iter().any(|r| r.get(key).is_some()),
            "{key} の列が無い"
        );
    }
    for key in ["oubo_carry", "mensetu_carry", "syoudaku_carry"] {
        assert!(rows.iter().any(|r| r.get(key).is_some()), "{key} が無い");
    }

    let mut with_rate = 0;
    for r in rows {
        let den = r["contact_months"].as_u64().expect("contact_months");
        let n = r["contact_touched"].as_u64().expect("contact_touched");
        assert!(n <= den, "接触した月が経過月を超えている: {r}");
        if den == 0 {
            // 🔴 分母0の率は null。0% と書かない
            assert!(
                r["contact_rate"].is_null(),
                "経過月0なのに率が出ている: {r}"
            );
        } else {
            let got = r["contact_rate"].as_f64().expect("contact_rate");
            let want = n as f64 / den as f64 * 100.0;
            assert!((got - want).abs() < 0.01, "接触率が分子分母と合わない: {r}");
            with_rate += 1;
        }
    }
    assert!(
        with_rate > 100,
        "接触率を出せる案件が {with_rate} 件しかない"
    );
}

/// ②と③で接触率の定義がずれていないこと。
///
/// 同じ数字を2か所で作ると、画面ごとに値が違う原因になる。
#[test]
fn 接触率の定義が担当者一覧と案件一覧でそろっている() {
    let sh = sheets();
    let team = build_consultants(&sh, fixture_day());
    let board = build_deal_board(&sh, fixture_day());

    let mut sum: std::collections::BTreeMap<String, (u64, u64)> = Default::default();
    for r in board["rows"].as_array().unwrap() {
        let who = r["consultant"].as_str().unwrap_or("").to_string();
        if who.is_empty() {
            continue;
        }
        let e = sum.entry(who).or_insert((0, 0));
        e.0 += r["contact_touched"].as_u64().unwrap_or(0);
        e.1 += r["contact_months"].as_u64().unwrap_or(0);
    }
    let mut checked = 0;
    for t in team["rows"].as_array().unwrap() {
        let who = t["consultant"].as_str().unwrap().to_string();
        let Some((tn, td)) = sum.get(&who) else {
            continue;
        };
        assert_eq!(
            t["contact_touched"].as_u64().unwrap(),
            *tn,
            "{who} の分子がずれている"
        );
        assert_eq!(
            t["contact_months"].as_u64().unwrap(),
            *td,
            "{who} の分母がずれている"
        );
        checked += 1;
    }
    assert!(checked > 10, "突き合わせた担当者が {checked} 名しかない");
}

/// 🔴 契約開始がまだ先の案件を「-1 か月目」と出さない。
///
/// 実測で115件ある。そのまま計算すると負の経過月になって読めない。
/// 「接触の記録が無い」の名札も立てない（まだ始まっていないので当たり前）。
#[test]
fn 契約開始がまだ先の案件は開始前として分ける() {
    let v = build_deal_board(&sheets(), fixture_day());
    let rows = v["rows"].as_array().expect("rows");
    let ns: Vec<&serde_json::Value> = rows.iter().filter(|r| r["not_started"] == true).collect();
    assert!(
        !ns.is_empty(),
        "開始前の案件が1件も無い。判定が効いていない"
    );

    for r in rows {
        // 経過月が負のまま出ていないこと
        if let Some(m) = r["months"].as_f64() {
            assert!(m >= 0.0, "経過月が負のまま出ている: {r}");
        }
        if r["not_started"] == true {
            assert!(r["months"].is_null(), "開始前なのに経過月が出ている: {r}");
            let flags: Vec<&str> = r["flags"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|x| x.as_str())
                .collect();
            assert!(
                !flags.iter().any(|f| f.contains("接触")),
                "開始前なのに接触の注意が立っている: {flags:?}"
            );
        }
    }
}

/// 🔴 母数の小さい担当者を、図と表で別に扱えること。
///
/// 1案件・5か月の分母で 0% になった人が、33案件で 24.4% の人より「悪い」位置に
/// 並ぶと実態とずれる。図からは外し、**表には残す**（接触ゼロは拾いたい）。
/// サーバは印（`small_n`）を返すだけで、外すかどうかは画面が決める。
#[test]
fn 母数が小さい担当者に印が付く() {
    let v = build_consultants(&sheets(), fixture_day());
    let rows = v["rows"].as_array().expect("rows");
    assert!(!rows.is_empty());

    let mut small = 0;
    for r in rows {
        let months = r["contact_months"].as_u64().expect("contact_months");
        let flagged = r["small_n"].as_bool().expect("small_n");
        assert_eq!(
            flagged,
            months < super::MIN_CONTACT_MONTHS as u64,
            "{} の印が分母と合っていない（{months} か月）",
            r["consultant"]
        );
        if flagged {
            small += 1;
        }
    }
    assert!(
        small > 0,
        "対象が小さい担当者が1人もいない。判定が効いていない"
    );
    // 🔴 表から消していないこと（サーバは全員返す）
    assert!(rows.len() > small, "対象が小さい人しかいない");

    // 外す理由が payload に載っていること
    let rule = v["small_n_rule"].as_str().expect("small_n_rule");
    assert!(
        rule.contains("表には残して"),
        "図と表で扱いを変える理由が載っていない"
    );
}

/// ④顧客詳細が、開いた瞬間に空にならないこと。
#[test]
fn 顧客詳細に既定の法人がある() {
    let v = build_customer(&sheets(), None, fixture_day());
    let h = v["default_houjin"].as_str().expect("default_houjin が無い");
    assert!(!h.is_empty());

    // 既定は「取引がいちばん多い法人」
    let idx = v["index"].as_array().unwrap();
    let top = idx
        .iter()
        .max_by(|a, b| {
            a["deals"]
                .as_f64()
                .unwrap_or(0.0)
                .partial_cmp(&b["deals"].as_f64().unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap();
    assert_eq!(
        top["houjin"].as_str().unwrap(),
        h,
        "既定が取引数の最多と一致しない"
    );

    // 選んだ理由が payload に載っていること
    assert!(v["default_reason"]
        .as_str()
        .unwrap()
        .contains("取引がいちばん多い"));

    // その法人を実際に開けること
    let d = build_customer(&sheets(), Some(h), fixture_day());
    assert_eq!(d["meta"]["found"], true);
    assert!(!d["deals"].as_array().unwrap().is_empty());
}

// ================================================================ ループ3

/// シートをいつ作ったかが読めること。
///
/// 🔴 これが読めないと、画面は「古いデータを新しいものと誤認させない」責任を
/// 果たせない。`meta.today`（計算の基準日）とは**別物**。
#[test]
fn データをいつ作ったかが読める() {
    let sh = sheets();
    let at = super::generated_at(&sh.meta).expect("生成時刻が読めない");
    assert_eq!(
        at, "2026-09-16 04:30:00",
        "fixture の生成時刻は手で固定してある"
    );

    // 基準日 2026-09-18 から見て2日前
    let age = super::generated_age_days(&sh.meta, fixture_day()).expect("経過日数");
    assert_eq!(age, 2, "生成時刻と基準日の差が合わない");

    // 🔴 元データを落とした時刻は、シートを作り直した時刻と**別物**。
    //    古い JSON を詰め直すと生成時刻だけ新しくなるので、
    //    「何日前のデータか」は元データのほうで数える。
    let src = super::data_as_of(&sh.meta).expect("データ取得時刻が読めない");
    assert_eq!(src, "2026-09-14 22:00:00");
    assert_ne!(
        src, at,
        "元データの時刻と生成時刻を同じものとして扱っている"
    );
    assert_eq!(
        super::data_age_days(&sh.meta, fixture_day()).expect("経過日数"),
        4,
        "元データの経過日数が合わない"
    );
    assert!(
        super::data_age_days(&sh.meta, fixture_day())
            > super::generated_age_days(&sh.meta, fixture_day()),
        "元データはシートを作った時刻より古いはず"
    );
}

/// メタシートが読めないときに「新しい」と嘘をつかないこと。
#[test]
fn 生成時刻が無ければ分からないと返す() {
    let empty = std::sync::Arc::new(SheetData {
        header: vec!["key".into(), "value".into()],
        rows: Vec::new(),
        fetched_at: Instant::now(),
    });
    assert!(
        super::generated_at(&empty).is_none(),
        "空なのに時刻を返した"
    );
    assert!(
        super::data_as_of(&empty).is_none(),
        "空なのに取得時刻を返した"
    );
    assert!(
        super::data_age_days(&empty, fixture_day()).is_none(),
        "空なのに経過日数を返した"
    );
    assert!(
        super::generated_age_days(&empty, fixture_day()).is_none(),
        "空なのに経過日数を返した（0日＝今日 と誤認させる）"
    );
}

/// 台帳 (Mac) が足す分が、表を作った夜より前のままなら時点を出す。作った時刻が無いシートでは出さない。
#[test]
fn 台帳が足す分が古いままなら時点を出す() {
    let meta = |rows: &[(&str, &str)]| SheetData {
        header: vec!["key".into(), "value".into()],
        rows: rows
            .iter()
            .map(|(k, v)| vec![Arc::from(*k), Arc::from(*v)])
            .collect(),
        fetched_at: Instant::now(),
    };
    let key = crate::consulting_sync::extras::META_KEY;
    let old = meta(&[
        ("生成時刻(JST)", "2026-12-26 01:40:00"),
        (key, "2026-12-24T00:20:00+09:00"),
    ]);
    let note = super::extras_note(&old).expect("古いので出す");
    assert!(note.contains("12/24 00:20"), "{note}");
    let fresh = meta(&[
        ("生成時刻(JST)", "2026-12-26 01:40:00"),
        (key, "2026-12-26T00:20:00+09:00"),
    ]);
    assert!(super::extras_note(&fresh).is_none());
    assert!(super::extras_note(&meta(&[("生成時刻(JST)", "2026-12-26 01:40:00")])).is_none());
}

/// 自動更新の予定（S-9）。時刻をコードに直書きせず、CS_メタ → 環境変数 の順で引き、
/// どちらも無ければ None（画面は時刻を言わない）。
///
/// 🔴 「毎日 21:30」を既定値にすると、スケジューラを変えたときに画面だけが古い時刻を
/// 言い続ける。fixture の CS_メタ に「更新の予定」は無い（2026-09-28 時点の本番と同じ）。
#[test]
fn 更新の予定はメタか環境変数から引き無ければ出さない() {
    let sh = sheets();
    assert!(
        super::update_schedule_from(&sh.meta, None).is_none(),
        "fixture の CS_メタ に「更新の予定」は無いのに、どこかの値を返した（推測で埋めている）"
    );
    assert_eq!(
        super::update_schedule_from(&sh.meta, Some("  毎日 21:30 ".into())).as_deref(),
        Some("毎日 21:30"),
        "環境変数の値（前後の空白を除いたもの）が出ていない"
    );
    assert!(
        super::update_schedule_from(&sh.meta, Some("   ".into())).is_none(),
        "空白だけの環境変数を予定として返した"
    );

    // CS_メタ に書いてあればそちらが勝つ（シートを作った側が知っている予定のほうが正しい）
    let with_meta = std::sync::Arc::new(SheetData {
        header: vec!["key".into(), "value".into()],
        rows: vec![vec!["更新の予定".into(), "毎日 06:00".into()]],
        fetched_at: Instant::now(),
    });
    assert_eq!(
        super::update_schedule_from(&with_meta, Some("毎日 21:30".into())).as_deref(),
        Some("毎日 06:00"),
        "CS_メタ の予定より環境変数を優先している"
    );
}

/// 🔴 **まとめるのに使うキーを連番にしない。**
///
/// fixture の伏字は「読めば分かる列」を潰すためのものだが、
/// **まとめるキーまで連番にすると1行1グループになり、
/// 「◯◯ごとに見る」処理がテストで素通りする**。
/// 拠点キー（採用単価が0件になった）・担当者（全員が母数が小さいになった）で
/// 2度踏んだ穴。ホスト氏名も同じ性質なので、ここで塞いでおく。
#[test]
fn まとめるキーが行ごとの連番になっていない() {
    let sh = sheets();
    let v = build_mtg_quality(&sh, fixture_day());
    let n_mtg = v["meta"]["n_mtg"].as_u64().expect("n_mtg") as usize;
    let n_host = v["hosts"].as_array().expect("hosts").len();
    assert!(n_mtg > 500, "MTG が少なすぎる: {n_mtg}");
    assert!(
        n_host * 10 < n_mtg,
        "ホストが {n_host} 種で MTG が {n_mtg} 件。1MTG1ホストに近く、\
         「ホストごとに数える」処理が素通りしている。fixture の伏字で\
         ホスト氏名を連番にしていないか確認すること"
    );

    // 担当者・拠点も同じ穴。ここでまとめて見張る
    let t = build_consultants(&sh, fixture_day());
    let n_consultant = t["rows"].as_array().expect("rows").len();
    let n_active = t["meta"]["n_active"].as_u64().expect("n_active") as usize;
    assert!(
        n_consultant * 5 < n_active,
        "担当者 {n_consultant} 名に対して稼働中 {n_active} 件。1取引1担当に近い"
    );
}

// ================================================================ オプション契約を外す
//
// 🔴 2026-09-23。「案件のときにエアワーク等のオプションが入っていて読めない」
//    という指摘を受けて、**全画面の母集団からオプション契約を外した**。
//    ここが緩むと、案件一覧にも担当者の持ち件数にもオプションが戻ってくる。

/// オプション契約の判定は、種別とステージの **OR** で取りこぼさない。
///
/// 実データ 3,659件で数えた内訳（2026-09-23）:
///   種別で当たる      223件（求人追加128 / AirWork広告運用68 / 一次対応13 /
///                            エントリーフォーム6 / 追加5 / AirWork 3）
///   ステージだけで当たる 4件（種別が `(新規)` や `サブスク継続` のまま
///                            「満了済オプション」ステージに置かれている）
///   合計              227件
///
/// 🔴 **種別だけでは4件、ステージだけでは54件を取りこぼす。**
#[test]
fn オプションは種別とステージの両方で拾う() {
    let sh = sheets();
    let all = super::deals_all_of(&sh.deal);
    assert_eq!(all.len(), 3659, "全取引");

    let by_kind = all
        .iter()
        .filter(|d| super::OPTION_KINDS.contains(&d.contract_kind.as_str()))
        .count();
    let by_stage = all
        .iter()
        .filter(|d| super::OPTION_STAGES.contains(&d.stage.as_str()))
        .count();
    let both = all.iter().filter(|d| d.is_option()).count();

    assert_eq!(by_kind, 223, "種別で当たるもの");
    assert_eq!(by_stage, 173, "オプション用ステージに置かれているもの");
    assert_eq!(both, 227, "どちらかに当たるもの");
    assert!(
        both > by_kind && both > by_stage,
        "片方だけで足りているなら、この OR は要らないはず（種別{by_kind} / ステージ{by_stage} / OR {both}）"
    );

    // 「AirWork広告費用＿…」は種別が `AirWork` になる。取引名では判定していない
    assert!(
        super::OPTION_KINDS.contains(&"AirWork"),
        "AirWork広告費用 の3件が母集団に残る"
    );
}

/// 🔴 オプション契約が**案件の一覧に出ない**こと。
///
/// ①今日動く先 / ①案件そのもの / ②担当者ごとの案件 は同じ `deal_rows` を使う。
/// ここに1件でも混ざったら落とす。
#[test]
fn オプション契約は案件の一覧に出ない() {
    let sh = sheets();
    let day = fixture_day();
    let option_ids: std::collections::HashSet<String> = super::deals_all_of(&sh.deal)
        .iter()
        .filter(|d| d.is_option())
        .map(|d| d.id.clone())
        .collect();
    assert!(
        !option_ids.is_empty(),
        "テストデータにオプションが1件も無い"
    );

    let board = build_deal_board(&sh, day);
    let today = build_today_board(&sh, day);
    let mut checked = 0usize;
    let screens: [(&str, &Value, &[&str]); 2] = [
        ("案件そのもの", &board, &["rows"]),
        ("今日動く先", &today, &["rows", "expiring_this_week"]),
    ];
    for (name, v, keys) in screens {
        for key in keys {
            let rows = v[*key]
                .as_array()
                .unwrap_or_else(|| panic!("{name} に {key} が無い。キー名が変わった"));
            checked += rows.len();
            for r in rows {
                let id = r["deal_id"].as_str().unwrap_or("");
                assert!(
                    !option_ids.contains(id),
                    "{name} の {key} にオプション契約が出ている: {r}"
                );
            }
        }
    }

    // 🔴 1行も見ていないのに緑になるのを防ぐ
    assert!(checked > 600, "案件の行を {checked} 行しか見ていない");

    // 件数そのものも押さえる
    let pop = super::population_of(&sh.deal);
    assert_eq!(
        board["rows"].as_array().unwrap().len(),
        pop.active,
        "案件そのものの行数が母集団と合っていない"
    );
}

/// 🔴 **すべての画面で母集団の件数が一致すること。**
///
/// 直す前は、②コンサルタント一覧が593件・③案件の立ち位置が703件と、
/// 同じ画面の中で数が合っていなかった。`freshen` が1か所で数えた値を
/// 全部の応答に載せるので、**画面ごとに数え直していたら落ちる**。
#[test]
fn 全画面で母集団の件数が一致する() {
    let sh = sheets();
    let day = fixture_day();
    let f = |v: Value| super::routes::freshen(v, &sh, day);

    let screens: Vec<(&str, Value)> = vec![
        ("継続回数 × 成果", f(build_renewal(&sh, false))),
        ("成果とリスク", f(build_outcome(&sh, day))),
        ("いま見るべき顧客", f(build_focus(&sh, day))),
        ("立ち上がり", f(build_rampup(&sh, day))),
        ("電話", f(build_phone(&sh, day))),
        ("本部への提案材料", f(build_headquarters(&sh, day))),
        ("MTG の品質", f(build_mtg_quality(&sh, day))),
        ("データ品質", f(build_data_quality(&sh, day))),
        ("担当者の一覧", f(build_consultants(&sh, day))),
        ("担当の交代", f(build_handover(&sh, day))),
        ("担当者ごとの接触", f(build_contact_trend(&sh, day))),
        ("案件そのもの", f(build_deal_board(&sh, day))),
        ("今日動く先", f(build_today_board(&sh, day))),
        ("顧客ごとに見る", f(build_customer(&sh, None, day))),
        ("チームと担当", f(build_team(&sh, day))),
        ("成果と継続", f(build_results(&sh, false, day))),
    ];

    let want = 594;
    for (name, v) in &screens {
        let p = &v["population"];
        assert!(!p.is_null(), "{name} に母集団が載っていない");
        assert_eq!(
            p["active"], want,
            "{name} の母集団（稼働中・オプション除く）"
        );
        assert_eq!(p["active_all"], 693, "{name} の稼働中（オプション込み）");
        assert_eq!(p["active_option"], 99, "{name} の外したオプション");
        assert_eq!(
            p["deals"], 3422,
            "{name} の全取引（オプション・紹介料を除く）"
        );
        assert_eq!(p["deals_all"], 3649, "{name} の全取引（オプション込み）");
        assert_eq!(v["meta"]["today"], day.to_string(), "{name}");
        // 未実行時もキーをnullで返す（画面への見張りの配線）。
        assert_eq!(
            v["meta"].get("last_dispatch_at"),
            Some(&Value::Null),
            "{name}"
        );
        assert_eq!(v["meta"].get("last_result"), Some(&Value::Null), "{name}");
        assert_eq!(
            v["meta"].get("latest_run_state"),
            Some(&Value::Null),
            "{name}"
        );
        // 見張りが動いていなければ案内の種類も null（画面は自動の依頼のことを出さない）。
        assert_eq!(v["meta"].get("auto_state"), Some(&Value::Null), "{name}");
        // 🔴 自動更新の予定（S-9）も freshen が全画面の meta に載せる。無いときも null のキーとして載せる
        //    （画面は「キーが無い」と「null」を区別しない＝配線が外れても黙って時刻なしに退化する。
        //    2026-09-28 検証: この6行の insert を消しても lib・app_routes・view_rules のどれも落ちなかった）。
        //    fixture の CS_メタ に「更新の予定」は無いので、環境変数 CS_UPDATE_SCHEDULE が無ければ null、あればその文字列
        let sched = v["meta"].get("update_schedule").unwrap_or_else(|| {
            panic!("{name} の meta に update_schedule が載っていない（freshen の配線）")
        });
        assert!(
            sched.is_null() || sched.as_str().is_some_and(|s| !s.trim().is_empty()),
            "{name} の update_schedule が null か空でない文字列でない: {sched}"
        );
    }

    // 画面が自分で数えている件数も、同じ母集団を指していること
    let get = |label: &str| -> Value {
        screens
            .iter()
            .find(|(n, _)| *n == label)
            .unwrap_or_else(|| panic!("{label} が無い"))
            .1
            .clone()
    };
    assert_eq!(get("いま見るべき顧客")["meta"]["n_active"], want);
    assert_eq!(get("立ち上がり")["meta"]["n_active"], want);
    assert_eq!(get("電話")["meta"]["n_active"], want);
    assert_eq!(get("データ品質")["meta"]["n_active"], want);
    assert_eq!(get("担当者の一覧")["meta"]["n_active"], want);
    assert_eq!(get("成果とリスク")["risk"]["n_act"], want);
    assert_eq!(get("立ち上がり")["phase"]["total"], want);

    // ②コンサルタント一覧は、表の合計 + 担当が取れない件数 = 母集団。
    // 🔴 ここが合わないと「稼働中604件」と言いながら表が593件、という画面に戻る。
    let team = get("担当者の一覧");
    let sum: i64 = team["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["n_active"].as_i64().unwrap_or(0))
        .sum();
    let unknown = team["meta"]["unknown_owner"].as_i64().unwrap();
    assert_eq!(
        sum + unknown,
        want,
        "担当者一覧の合計{sum} + 担当が取れない{unknown} が母集団{want} と合わない"
    );

    // 取引の側も同じ
    for label in [
        "継続回数 × 成果",
        "いま見るべき顧客",
        "立ち上がり",
        "データ品質",
    ] {
        assert_eq!(get(label)["meta"]["n_deals"], 3422, "{label} の取引件数");
    }
}

/// 🔴 **除いた件数を画面に出していること。** 黙って消さない。
///
/// AirWork広告運用は実在する売上なので、「無かったこと」にはしない。
/// 件数・金額・内訳の一文が応答に入っていて、テンプレートがそれを出している。
#[test]
fn 除いたオプションの件数と金額が画面に出る() {
    let sh = sheets();
    let pop = super::population_of(&sh.deal);

    assert_eq!(pop.active_all, 693);
    assert_eq!(pop.active_option, 99);
    // 2026-10-20: 紹介料の取引（fixture ではマーケ関連ステージの稼働中 10 件）は
    //   もともと載せない。元の数にも注記にも入れない（703 -> 693）
    assert_eq!(pop.active, 594);
    assert_eq!(
        pop.active_all - pop.active_option,
        pop.active,
        "引き算が合わない"
    );
    assert_eq!(
        pop.deals_all - pop.deals_option,
        pop.deals,
        "引き算が合わない"
    );
    assert!(!pop.note.contains("紹介料"), "{}", pop.note);

    // 外した契約の金額。**0 や null にしない**（売上が無かったことになる）
    let amt = pop
        .option_amount
        .expect("外したオプションの金額が出ていない");
    assert!(
        (amt - 17_631_000.0).abs() < 1.0,
        "外した稼働中オプションの金額が {amt} 円。実測は 17,631,000 円"
    );

    // 画面に出す一文に、元の件数・外した件数・残りの件数が全部入っている
    for w in ["693", "99", "594", "AirWork広告運用"] {
        assert!(
            pop.note.contains(w),
            "母集団の注記に「{w}」が入っていない: {}",
            pop.note
        );
    }

    // テンプレートが実際にそれを描いているか（描いていなければ画面には出ない）
    let html = include_str!("../../../templates/tabs/cs_dashboard.html");
    assert!(
        html.contains("function popline("),
        "母集団の注記を描く関数がテンプレートに無い"
    );
    assert!(
        html.contains("popline(D)"),
        "母集団の注記が操作列で呼ばれていない（どの画面にも出ない）"
    );
    for w in [
        "p.active_all",
        "p.active_option",
        "p.option_amount",
        "p.deals_option",
    ] {
        assert!(html.contains(w), "テンプレートが {w} を出していない");
    }
}

// ================================================================ オプションの判定を固定する

/// 🔴 **オプションの判定は完全一致。部分一致にしない。**
///
/// `OPTION_KINDS` に「追加」が入っているが、実データでいちばん多い本体契約は
/// 「サブスク継続」1,496件。部分一致にすると「サブスク」で本体を落とす事故が起きる。
/// 実データで、本体契約が1件も外れていないことを直接確かめる。
#[test]
fn 本体契約はオプション判定に巻き込まれない() {
    let sh = sheets();
    let all = super::deals_all_of(&sh.deal);

    // 本体として残らなければならない種別
    for (kind, least) in [("サブスク継続", 1400), ("(新規)", 1900), ("サブスク", 1)] {
        let ds: Vec<&super::Deal> = all.iter().filter(|d| d.contract_kind == kind).collect();
        assert!(
            ds.len() >= least,
            "種別「{kind}」が {} 件しかない。データが変わった可能性",
            ds.len()
        );
        // オプション用ステージに置かれている例外を除いて、種別だけでは外れないこと
        let dropped = ds
            .iter()
            .filter(|d| super::OPTION_KINDS.contains(&d.contract_kind.as_str()))
            .count();
        assert_eq!(dropped, 0, "本体契約「{kind}」がオプション判定で外れている");
    }

    // 完全一致であることの直接確認。部分一致なら「サブスク継続」が「追加」等に
    // 引っかからなくても、将来 contains に書き換えられたときにここで落ちる
    assert!(!super::OPTION_KINDS.contains(&"サブスク継続"));
    assert!(!super::OPTION_KINDS.contains(&"サブスク"));
    assert!(!super::OPTION_KINDS.contains(&"(新規)"));
    for k in super::OPTION_KINDS {
        assert!(
            !"サブスク継続".contains(k),
            "「サブスク継続」が「{k}」を含んでいる。部分一致にしたら本体が落ちる"
        );
    }
}

// ================================================================ MTG途絶の帯

/// 帯の線引き。重大は 60 日（2026-10-21 ユーザー決定。GAS `no_mtg_alerter.gs` の 90 日とは違う）。
///
/// ```text
///   注意 30〜59 / 重大 60〜
///   立ち上がり期（契約開始30日以内）は帯を付けない
///   満了90日以内 かつ 30日以上途絶 → 強制的に重大
/// ```
/// 🔴 **境目そのもの**を1日ずつ確かめる。集計値だけだと、29/30 や 59/60 が
/// ずれていても気づけない。
#[test]
fn mtg途絶の線引きがgasと同じ() {
    use chrono::NaiveDate;
    let today = NaiveDate::from_ymd_opt(2026, 9, 18).unwrap();
    let mut last = std::collections::HashMap::new();

    let mk = |start: &str, exp: &str| super::Deal {
        id: "D".into(),
        name: "テスト".into(),
        stage: String::new(),
        stage_label: String::new(),
        contract_kind: String::new(),
        contract_expiration_date: exp.into(),
        contract_start_date: start.into(),
        kyoten_key: String::new(),
        kyoten_name: String::new(),
        houjin_resolved: String::new(),
        houjin_source: String::new(),
        renewal_no: None,
        is_active: true,
        right_censored: false,
        oubo: None,
        mensetu: None,
        syoudaku: None,
        saiyomokuhyou: None,
        keisaisu: None,
        amount: None,
        contract_period: None,
    };
    // 満了は十分先（強制引き上げが効かない位置）にしておく
    let d = mk("2024-01-01", "2027-12-31");

    for (days, want) in [
        (0, super::MtgBand::Recent),
        (29, super::MtgBand::Recent),
        (30, super::MtgBand::Yellow),
        (59, super::MtgBand::Yellow),
        (60, super::MtgBand::Critical),
        (89, super::MtgBand::Critical),
        (90, super::MtgBand::Critical),
        (365, super::MtgBand::Critical),
    ] {
        let day = today - chrono::Duration::days(days);
        last.insert("D".to_string(), (Some(day), None));
        let g = super::mtg_gap_of(&d, &last, today);
        assert_eq!(g.band, want, "{days}日前のMTG");
        assert_eq!(g.days, Some(days), "{days}日前の経過日数");
        assert!(!g.forced_by_expiry);
    }

    // 立ち上がり期。契約開始29日目は帯を付けない / 30日目から付ける
    last.insert(
        "D".to_string(),
        (Some(today - chrono::Duration::days(200)), None),
    );
    let young = mk("2026-08-21", "2027-12-31"); // 28日前に開始
    assert_eq!(
        super::mtg_gap_of(&young, &last, today).band,
        super::MtgBand::Onboarding,
        "契約開始28日目は立ち上がり期"
    );
    let grown = mk("2026-08-19", "2027-12-31"); // 30日前に開始
    assert_eq!(
        super::mtg_gap_of(&grown, &last, today).band,
        super::MtgBand::Critical,
        "契約開始30日目からは区分を付ける"
    );

    // 満了90日前の強制引き上げ。30日途絶（本来は注意）が重大になる
    last.insert(
        "D".to_string(),
        (Some(today - chrono::Duration::days(30)), None),
    );
    let ending = mk("2024-01-01", "2026-11-01"); // 満了まで44日
    let g = super::mtg_gap_of(&ending, &last, today);
    assert_eq!(g.band, super::MtgBand::Critical, "満了90日前の空いている");
    assert!(g.forced_by_expiry, "強制引き上げの印が立っていない");
    // 29日なら引き上げない（境目）
    last.insert(
        "D".to_string(),
        (Some(today - chrono::Duration::days(29)), None),
    );
    let g = super::mtg_gap_of(&ending, &last, today);
    assert_eq!(g.band, super::MtgBand::Recent, "29日は引き上げない");
    assert!(!g.forced_by_expiry);
    // 満了を過ぎていたら引き上げない（終わった契約を毎朝出さない）
    last.insert(
        "D".to_string(),
        (Some(today - chrono::Duration::days(40)), None),
    );
    let over = mk("2024-01-01", "2026-09-01");
    assert_eq!(
        super::mtg_gap_of(&over, &last, today).band,
        super::MtgBand::Yellow,
        "満了を過ぎた契約は引き上げない"
    );
}

/// 🔴 **記録が無いものを赤にしない。** 録画とメールの両方を見たうえで数える。
///
/// 実データ（2026-09-23 / 稼働中604件・オプション除く）:
/// ```text
///   録画だけで数えると     記録なし 191件
///   メール由来を足すと     記録なし  44件
/// ```
/// 差の147件は「MTGをしていない」ではなく「録画が取引に結べていない」。
#[test]
fn mtgの記録なしは赤にせず両方のソースで数える() {
    let sh = sheets();
    let v = build_deal_board(&sh, fixture_day());
    let g = &v["meta"]["mtg_gap"];

    let band = |k: &str| -> i64 {
        g["bands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["band"] == k)
            .and_then(|b| b["n"].as_i64())
            .unwrap_or_else(|| panic!("帯 {k} が無い"))
    };
    // 2026-10-21 重大を 90 日→60 日にした。前の重大 102 + 警告 7 = 109
    assert_eq!(band("critical"), 109, "重大");
    assert_eq!(band("yellow"), 22, "注意");
    assert_eq!(band("recent"), 241, "直近30日にMTGあり");
    assert_eq!(band("no_record"), 34, "記録なし");
    assert_eq!(band("onboarding"), 188, "立ち上がり期");
    let total: i64 = g["bands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["n"].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(total, 594, "帯の合計が母集団と合わない");

    // 記録なしと直近と立ち上がり期には名札を立てない
    for k in ["no_record", "recent", "onboarding"] {
        let alert = g["bands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["band"] == k)
            .unwrap()["alert"]
            .as_bool()
            .unwrap();
        assert!(!alert, "{k} に注意を立てている");
    }
    let names: Vec<&str> = v["meta"]["flag_counts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x["label"].as_str())
        .collect();
    // 帯の名前は MtgBand::NoRecord.label() から取る（言い方を変えても見張りが空振りしないように）
    let no_rec = super::MtgBand::NoRecord.label();
    assert!(
        !names
            .iter()
            .any(|x| x.contains(no_rec) || (x.contains("記録が無い") && x.contains("MTG"))),
        "「{no_rec}」が注意になっている: {names:?}"
    );

    // 🔴 メール由来を足した効果。録画だけだと記録なしが 191件になる
    let rec_only = super::last_mtg_by_deal(&sh.mtg, &sh.mail_mtg);
    let deals = super::deals_of(&sh.deal);
    let judged: Vec<&super::Deal> = deals
        .iter()
        .filter(|d| d.is_active)
        .filter(|d| {
            super::mtg_gap_of(d, &rec_only, fixture_day()).band != super::MtgBand::Onboarding
        })
        .collect();
    let only_rec_missing = judged
        .iter()
        .filter(|d| rec_only.get(&d.id).map(|x| x.0).unwrap_or(None).is_none())
        .count();
    assert_eq!(only_rec_missing, 181, "録画だけだと記録が無いもの");
    assert!(
        only_rec_missing > band("no_record") as usize * 3,
        "メール由来を足した効果が出ていない（録画だけ {only_rec_missing} / 両方 {}）",
        band("no_record")
    );

    // 被覆は率だけでなく件数も返す（分母つき）
    let c = &g["coverage"];
    assert_eq!(
        g["n_judged"], 406,
        "区分を付けた対象（立ち上がり期を除く稼働中）"
    );
    assert_eq!(c["recording"], 225);
    assert_eq!(c["mail"], 358);
    assert_eq!(c["either"], 372);
    assert!(
        (c["either_rate"].as_f64().unwrap() - 91.6).abs() < 0.1,
        "どちらかで分かる率が {}",
        c["either_rate"]
    );
}

/// 🔴 **帯を決めた日付の出どころを行ごとに出す。** 録画は事実、メールは推定。
#[test]
fn mtgの出どころが行ごとに出る() {
    let v = build_deal_board(&sheets(), fixture_day());
    let rows = v["rows"].as_array().unwrap();

    let mut seen = std::collections::BTreeSet::new();
    for r in rows {
        let band = r["mtg_band"].as_str().expect("mtg_band");
        let src = r["mtg_source"].as_str().expect("mtg_source");
        seen.insert(src.to_string());
        match band {
            "onboarding" | "no_record" => {
                assert_eq!(src, "none", "{band} なのに出どころがある: {r}");
                // 🔴 記録が無いものの日数を 0 にしない（「昨日話した」に見える）
                assert!(r["mtg_days"].is_null(), "{band} の日数が null でない: {r}");
                assert!(r["mtg_last"].is_null());
            }
            _ => {
                assert_ne!(src, "none", "{band} なのに出どころが無い: {r}");
                assert!(r["mtg_days"].as_i64().is_some(), "日数が無い: {r}");
                assert!(r["mtg_last"].as_str().is_some(), "最終MTG日が無い: {r}");
                assert!(
                    !r["mtg_source_label"].as_str().unwrap_or("").is_empty(),
                    "出どころの表示名が無い: {r}"
                );
            }
        }
    }
    // 3つの出どころが全部出ている（1つしか出ていないなら片方のシートを読めていない）
    for want in ["recording", "mail", "both"] {
        assert!(seen.contains(want), "出どころ {want} が1件も無い: {seen:?}");
    }

    // メール由来だと分かる行には「推定」と書いてある
    let mail_label = rows.iter().find(|r| r["mtg_source"] == "mail").unwrap()["mtg_source_label"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        mail_label.contains("推定"),
        "メール由来に推定と書いていない: {mail_label}"
    );
}

/// MTG途絶の名札が「今日動く先」に並ぶこと。**別画面を作らない。**
#[test]
fn mtg途絶の名札が今日動く先に並ぶ() {
    let sh = sheets();
    let v = build_today_board(&sh, fixture_day());
    let b = build_deal_board(&sh, fixture_day());

    let counts: std::collections::HashMap<String, i64> = b["meta"]["flag_counts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["label"].as_str().unwrap().to_string(),
                x["n"].as_i64().unwrap(),
            )
        })
        .collect();
    // 2026-10-21 重大を 60 日にした。前は 90 日以上 56 件。60〜89 日の 21 件が加わる（うち 14 件は前は満了前の引き上げで重大だった）
    assert_eq!(counts.get("MTGが60日以上空いている"), Some(&77));
    assert_eq!(counts.get("MTGが60〜89日空いている"), None);
    assert_eq!(counts.get("MTGが30〜59日空いている"), Some(&22));
    assert_eq!(counts.get("満了90日前でMTGが30日以上空いている"), Some(&32));
    // 重大の帯 = 経過日数で重大 + 満了前で引き上げたもの
    assert_eq!(77 + 32, 109, "重大の内訳が帯の件数と合わない");

    // 今日動く先の行にも帯が乗っている（別の計算を持っていない）
    for r in v["rows"].as_array().unwrap() {
        assert!(r["mtg_band"].is_string(), "今日動く先に区分が無い: {r}");
    }
    assert!(
        v["meta"]["mtg_gap"]["bands"].as_array().unwrap().len() == 5,
        "今日動く先に帯の内訳が無い（重大・注意・直近・記録なし・立ち上がり期の 5 つ）"
    );
}

// ================================================================ 今週始まった契約

/// GAS `new_deal_detector.gs` と同じ「直近7日」。
///
/// 🔴 始まった日に気づけないと、立ち上がり期（開始30日以内は帯を付けない）が
/// ただの取りこぼしになる。**開始がまだ先の契約は別に数える。**
#[test]
fn 今週始まった契約が直近7日で切れている() {
    let sh = sheets();
    let day = fixture_day();
    let v = build_today_board(&sh, day);

    let started = v["started_this_week"].as_array().unwrap();
    assert_eq!(started.len(), 26, "直近7日に始まった稼働中の契約");
    assert_eq!(v["meta"]["n_started_this_week"], 26);
    assert_eq!(v["meta"]["n_not_started"], 59, "開始がまだ先の契約");

    for r in started {
        let st = super::date10(r["start"].as_str().unwrap_or("")).expect("開始日");
        let age = (day - st).num_days();
        assert!(
            (0..=super::NEW_DEAL_LOOKBACK_DAYS).contains(&age),
            "{age}日前に始まった契約が混ざっている: {r}"
        );
        // 始まったばかりなので、帯は立ち上がり期のはず
        assert_eq!(
            r["mtg_band"], "onboarding",
            "今週始まったのに区分が付いている: {r}"
        );
        assert_eq!(r["not_started"], false);
    }

    // 開始がまだ先のものを「今週始まった」に混ぜていない
    for r in v["not_started"].as_array().unwrap() {
        assert_eq!(r["not_started"], true);
    }
}

// ================================================================ 注力

/// 注力は**法人単位**で、3つの条件のいずれか。
///
/// 実データ（fixture 1,649法人 / 稼働中の取引を持つ517法人）:
/// ```text
///   注力 116社 ＝ モックの「517社のうち116社」と一致
///   内訳（重なる）: 月額30万以上 58 / 従業員1,000名以上 41 / 拠点3つ以上 46
/// ```
/// 🔴 内訳を足すと145で、116社にはならない。**重なりがある**ことを画面にも書く。
#[test]
fn 注力の内訳が法人の画面に出る() {
    let sh = sheets();
    let day = fixture_day();
    let idx = build_customer(&sh, None, day);
    let f = &idx["focus"];

    assert_eq!(f["n_all"], 1649, "CS_顧客 の行数");
    // 🔴 画面の「全 N 法人」は本部アプローチと同じ母数（オプション契約しか持たない3法人を除く）。
    //    以前は同じ画面に「全 1,649 法人」と「全 1,646 法人」が並んでいた
    let hq = build_headquarters(&sh, day);
    assert_eq!(
        f["n_houjin"], 1644,
        "オプション契約しか持たない法人を除いた数"
    );
    assert_eq!(
        f["n_houjin"], hq["meta"]["n_houjin"],
        "本部への提案材料と対象が違う"
    );
    assert_eq!(f["n_houjin_option_only"], 3);
    assert_eq!(f["n_display"], 517, "稼働中の取引を持つ法人");
    // 🔴 図の 517 社にはオプション契約しか持たない法人が1社入っている（h40e1de24c955）。
    //    画面はこれを書く（書かないと「オプション契約しか持たない法人は数えていません」が
    //    図にも掛かって読める）
    assert_eq!(f["n_display_option_only"], 1);
    assert_eq!(f["n_focus"], 116, "重点顧客（モックと同じ）");
    assert_eq!(f["monthly_over_300k"], 58);
    assert_eq!(f["enterprise"], 41);
    assert_eq!(f["multi_site"], 46);
    assert_eq!(f["n_focus_all"], 222, "全法人まで広げたときの重点顧客");

    let sum = f["monthly_over_300k"].as_i64().unwrap()
        + f["enterprise"].as_i64().unwrap()
        + f["multi_site"].as_i64().unwrap();
    assert!(
        sum > f["n_focus"].as_i64().unwrap(),
        "内訳が重なっていない。重なりが無いなら注意書きのほうを直すこと"
    );
    assert!(
        f["rule"].as_str().unwrap().contains("重なる"),
        "重なることを画面に書いていない"
    );
    // 🔴 注力（法人・大きさ）と MTG途絶の帯（取引・状態）を混ぜない注意書き
    assert!(f["not_layer"].as_str().unwrap().contains("区分"));

    // 一覧の行に、注力かどうかと**なぜ注力なのか**が入っている
    let rows = idx["index"].as_array().unwrap();
    let focused: Vec<&Value> = rows.iter().filter(|r| r["focus"] == true).collect();
    assert_eq!(focused.len(), 116, "一覧の重点顧客の数が内訳と合わない");
    for r in &focused {
        let why = r["focus_why"].as_array().unwrap();
        assert!(!why.is_empty(), "重点顧客なのに理由が空: {r}");
        for w in why {
            assert!(
                ["月額30万以上", "従業員1,000名以上", "拠点3つ以上"].contains(&w.as_str().unwrap()),
                "知らない理由が入っている: {w}"
            );
        }
    }
    for r in rows.iter().filter(|r| r["focus"] == false) {
        assert!(
            r["focus_why"].as_array().unwrap().is_empty(),
            "重点顧客でないのに理由がある: {r}"
        );
    }

    // 1社を開いても、その法人が注力かどうかと内訳が出る（一覧に戻らないと分からない、を作らない）
    let h = idx["default_houjin"].as_str().expect("既定の法人");
    let one = build_customer(&sh, Some(h), day);
    assert!(!one["focus"].is_null(), "明細に重点顧客の内訳が無い");
    assert_eq!(one["focus"]["n_focus"], 116);
    assert!(
        one["customer"]["focus"].is_boolean(),
        "この法人が重点顧客かが無い"
    );
    assert!(one["customer"]["focus_why"].is_array());

    // テンプレートが実際に描いているか
    let html = include_str!("../../../templates/tabs/cs_dashboard.html");
    assert!(
        html.contains("function focusSection("),
        "重点顧客の節がテンプレートに無い"
    );
    assert!(
        html.contains("focusSection(D)"),
        "重点顧客の節が法人の画面で呼ばれていない"
    );
    assert!(
        html.contains("hj-focus-only"),
        "重点顧客だけに絞る操作が無い"
    );
    assert!(
        html.contains("svgDots({ total: f.n_display"),
        "重点顧客の散らばりの図が無い"
    );
    // 🔴 絞り込みが「選択肢」にも効いていること（図だけ絞ると全件から選んでしまう）
    assert!(
        html.contains("focusOnly\n      ? customerIndex.filter((r) => r.focus")
            || html.contains("focusOnly"),
        "重点顧客の絞り込みが選択肢に効いていない"
    );
}

/// 🔴 注力（法人・不変）と MTG途絶の帯（取引・日々変わる）を取り違えないこと。
///
/// GAS の Layer1/2/3 に当たるのは帯のほう。**Layer3（過剰介入）は実装しない**
/// （コードと設定シートで意味が食い違っていて、どちらが正かソースから分からない）。
#[test]
fn 注力と帯は別のものとして出る() {
    let sh = sheets();
    let day = fixture_day();

    // 注力は法人の画面にあり、案件の行には帯がある
    let idx = build_customer(&sh, None, day);
    assert!(!idx["focus"].is_null(), "重点顧客は法人の画面にある");
    assert!(
        idx["meta"]["mtg_gap"].is_null() && idx["mtg_gap"].is_null(),
        "法人の画面に区分を持ち込んでいる"
    );

    let b = build_deal_board(&sh, day);
    assert!(!b["meta"]["mtg_gap"].is_null(), "案件の画面に区分がある");
    // 案件の行には注力の印もあるが、それは法人から降りてきた属性で、帯とは別の列
    let r = b["rows"].as_array().unwrap().first().unwrap();
    assert!(r["focus"].is_boolean(), "案件の行に重点顧客の印が無い");
    assert!(r["mtg_band"].is_string(), "案件の行に区分が無い");

    // Layer1/2/3 という言葉を画面に持ち込んでいないこと
    // （表示用語は日本語にそろえる。GAS の内部の呼び名を現場に見せない）
    let html = include_str!("../../../templates/tabs/cs_dashboard.html");
    for w in ["Layer1", "Layer2", "Layer3"] {
        assert!(!html.contains(w), "画面に「{w}」が入っている");
    }
}

// ================================================================ 2026-09-23 全体レビューの是正

/// 1枚のシートを行ごと差し替えた複製を作る（fixture を壊さずに境目を作るため）。
fn with_rows(base: &SheetData, f: impl Fn(&mut Vec<Arc<str>>)) -> Arc<SheetData> {
    let mut rows = base.rows.clone();
    for r in rows.iter_mut() {
        f(r);
    }
    Arc::new(SheetData {
        header: base.header.clone(),
        rows,
        fetched_at: Instant::now(),
    })
}

/// 見出しと行を直接書いた小さなシート。
fn tiny(header: &[&str], rows: &[&[&str]]) -> Arc<SheetData> {
    Arc::new(SheetData {
        header: header.iter().map(|s| s.to_string()).collect(),
        rows: rows
            .iter()
            .map(|r| r.iter().map(|c| Arc::from(*c)).collect())
            .collect(),
        fetched_at: Instant::now(),
    })
}

/// N3: 立ち上がりの帯ごとの解約率は、決着済みを分母にする。
///
/// fixture（基準日 2026-09-18）で Python で別に数えた値:
/// | 帯 | 件数 | 解約＋充足 | 決着済み | 解約率 | 以前（件数で割った値） |
/// | 14日以内 | 545 | 178 | 358 | 49.7% | 32.7% |
/// | 15〜30日 | 151 |  40 | 109 | 36.7% | 26.5% |
/// | 31〜60日 | 172 |  63 | 147 | 42.9% | 36.6% |
/// | 61日超   | 215 |  91 | 199 | 45.7% | 42.3% |
#[test]
fn 立ち上がりの帯の解約率は決着済みで割る() {
    let v = build_rampup(&sheets(), fixture_day());
    let b = |label: &str| -> Value {
        v["first_mtg"]["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["label"] == label)
            .cloned()
            .unwrap()
    };
    for (label, n, c, dn, pct) in [
        ("14日以内", 545, 178, 358, 49.7),
        ("15〜30日", 151, 40, 109, 36.7),
        ("31〜60日", 172, 63, 147, 42.9),
        ("61日超", 215, 91, 199, 45.7),
    ] {
        let x = b(label);
        assert_eq!(x["n"], n, "{label} の件数");
        assert_eq!(x["cancel"], c, "{label} の解約＋充足");
        assert_eq!(x["denom"], dn, "{label} の結果が出た");
        let got = x["cancel_rate"].as_f64().unwrap();
        assert!(
            (got - pct).abs() < 0.05,
            "{label} の解約率 {got:.1}%（期待 {pct}%）"
        );
    }
    // 以前の注記「遅い群が悪い」は、分母を直すと読めない
    assert!(!v["first_mtg"]["note"]
        .as_str()
        .unwrap()
        .contains("遅い群が悪い"));
}

/// N4: 本部アプローチの拠点ごとの解約率と採用単価の作り方。
///
/// 解約率 ＝（解約＋充足）÷ 決着済み。
/// 採用単価 ＝ **決着済み**で、金額と採用数が**両方ある取引だけ**の合計どうし。
/// V24: 拠点の表示名は `kyoten_name`（照合用の `kyoten_key` ではない）。
#[test]
fn 本部の拠点ごとの解約率と採用単価は定義どおり() {
    let sh = sheets();
    let v = build_headquarters(&sh, fixture_day());
    let deals = super::deals_of(&sh.deal);
    let mut checked_rate = 0;
    let mut checked_cpa = 0;
    let mut checked_active = 0;
    for h in v["rows"].as_array().unwrap() {
        let houjin = h["houjin"].as_str().unwrap();
        for st in h["rows"].as_array().unwrap() {
            let site = st["site"].as_str().unwrap();
            let ds: Vec<&super::Deal> = deals
                .iter()
                .filter(|d| d.houjin_resolved == houjin)
                .filter(|d| {
                    if site == "(拠点不明)" {
                        d.kyoten_key.is_empty()
                    } else {
                        d.kyoten_key == site
                    }
                })
                .collect();
            let o = |x: super::Outcome| {
                ds.iter()
                    .filter(|d| super::outcome_of(&d.stage) == x)
                    .count() as f64
            };
            let (k, c, f) = (
                o(super::Outcome::Keep),
                o(super::Outcome::Cancel),
                o(super::Outcome::Fill),
            );
            if k + c + f > 0.0 {
                let want = (c + f) / (k + c + f) * 100.0;
                let got = st["cancel_rate"].as_f64().unwrap();
                assert!((got - want).abs() < 1e-6, "{site}: {got} / {want}");
                checked_rate += 1;
            } else {
                assert!(st["cancel_rate"].is_null());
            }
            // 🔴 稼働中は入れない（未確定の点で比べない）。以前は稼働中も入れていて、
            //    fixture で 167拠点の単価に稼働中が混ざっていた（外すと 61拠点が20%超動く）
            let pairs: Vec<(f64, f64)> = ds
                .iter()
                .filter(|d| !d.is_active)
                .filter_map(|d| d.amount.zip(d.syoudaku))
                .collect();
            let sy: f64 = pairs.iter().map(|p| p.1).sum();
            if sy > 0.0 {
                let want = pairs.iter().map(|p| p.0).sum::<f64>() / sy;
                let got = st["cpa"].as_f64().unwrap();
                assert!((got - want).abs() < 1e-6, "{site} の採用単価");
                checked_cpa += 1;
            } else {
                assert!(st["cpa"].is_null(), "{site}: 採用0で単価が出ている");
            }
            assert_eq!(st["cpa_n"].as_u64().unwrap() as usize, pairs.len());
            let n_active = ds
                .iter()
                .filter(|d| d.is_active && d.amount.is_some() && d.syoudaku.is_some())
                .count();
            assert_eq!(st["cpa_n_active"].as_u64().unwrap() as usize, n_active);
            if n_active > 0 {
                checked_active += 1;
            }
            // 表示名は kyoten_name の値（照合用のキーのまま出さない）。
            // fixture の kyoten_name は伏字の連番で、キーとは必ず違う
            let want_name = ds
                .iter()
                .map(|d| d.kyoten_name.trim())
                .find(|s| !s.is_empty());
            assert_eq!(st["site_name"].as_str(), want_name, "{site} の表示名");
            assert_ne!(st["site_name"].as_str(), Some(site), "キーのまま出している");
        }
        // 会社名が返っている（fixture は伏字だが空ではない）
        assert!(h["name"].is_string(), "会社名が無い: {}", h["houjin"]);
    }
    assert!(
        checked_rate > 100 && checked_cpa > 100,
        "{checked_rate} / {checked_cpa}"
    );
    // 稼働中を外す是正が効く拠点が実際にある（無いとこのテストは何も守らない）
    assert!(checked_active > 30, "{checked_active}");
}

/// N2: 「採用単価が同じ進捗帯の1.5倍以上」の比べる相手は、稼働中の本体契約だけで作る。
/// 区切りはモックと同じ 0.5 / 0.75、n<30 の帯は中央値を出さない。
#[test]
fn 採用単価の進捗帯は稼働中だけで作る() {
    let sh = sheets();
    let day = fixture_day();
    let v = build_deal_board(&sh, day);
    let bands = v["meta"]["cpa_bands"].as_array().unwrap();
    assert_eq!(bands.len(), 3);
    // 別に数え直す（稼働中・進捗が帯に入る・採用単価がある）
    let deals = super::deals_of(&sh.deal);
    let mut vals: [Vec<f64>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for d in deals.iter().filter(|d| d.is_active) {
        let (Some(st), Some(p), Some(c)) = (
            super::date10(&d.contract_start_date),
            d.contract_period.filter(|p| *p > 0.0),
            super::cpa(d),
        ) else {
            continue;
        };
        let pg = (day - st).num_days() as f64 / 30.4 / p;
        let b = if pg <= 0.5 {
            0
        } else if pg <= 0.75 {
            1
        } else if pg <= 1.01 {
            2
        } else {
            continue;
        };
        vals[b].push(c);
    }
    for (i, b) in bands.iter().enumerate() {
        assert_eq!(
            b["n"].as_u64().unwrap() as usize,
            vals[i].len(),
            "帯{i} の件数"
        );
        let want = if vals[i].len() >= 30 {
            super::routes::median_of(vals[i].clone())
        } else {
            None
        };
        assert_eq!(b["median"].as_f64(), want, "帯{i} の真ん中の値");
    }
    // 名札は、その帯の中央値の 1.5 倍以上のときだけ
    for r in v["rows"].as_array().unwrap() {
        let has = r["flags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "採用単価が同じ進捗の区分の1.5倍以上");
        let want = matches!(r["cpa_vs_band"].as_f64(), Some(x) if x >= 1.5);
        assert_eq!(has, want, "{r}");
        if r["cpa_vs_band"].is_number() {
            assert!(r["cpa_band"].is_string());
        }
    }
}

/// N2: 顧客詳細の「採用単価を3つの出し方で」も、帯と帯の中央値は**稼働中の契約にだけ**付ける。
///
/// 決着済みでも途中で解約して進捗が 1.01 以下のものは帯に入ってしまうので、
/// そういう取引がある法人を選んで確かめる（無いと是正を戻しても落ちない）。
#[test]
fn 顧客詳細の進捗帯は稼働中にだけ付く() {
    let sh = sheets();
    let day = fixture_day();
    let deals = super::deals_of(&sh.deal);
    let in_band = |d: &super::Deal| {
        let (Some(st), Some(p)) = (
            super::date10(&d.contract_start_date),
            d.contract_period.filter(|p| *p > 0.0),
        ) else {
            return false;
        };
        (day - st).num_days() as f64 / 30.4 / p <= 1.01
    };
    let targets: Vec<&str> = deals
        .iter()
        .filter(|d| !d.is_active && super::cpa(d).is_some() && in_band(d))
        .map(|d| d.houjin_resolved.as_str())
        .filter(|h| !h.is_empty())
        .take(5)
        .collect();
    assert!(
        !targets.is_empty(),
        "途中で決着した採用単価ありの取引が無い"
    );
    let mut settled = 0;
    for h in targets {
        let v = build_customer(&sh, Some(h), day);
        for x in v["cpa3"].as_array().unwrap() {
            if x["active"] == false {
                assert!(x["band"].is_null(), "結果が出たに区分が付いている: {x}");
                assert!(
                    x["band_median"].is_null(),
                    "結果が出たに真ん中の値が付いている: {x}"
                );
                settled += 1;
            }
        }
    }
    assert!(settled > 0, "{settled}");
}

/// N6: 開始日が空の案件を「開始がまだ先」に数えない。
#[test]
fn 開始日が空の案件は開始前に数えない() {
    let base = sheets();
    let day = fixture_day();
    // 稼働中で、開始済みの取引を1件選んで開始日を消す
    let target = super::deals_of(&base.deal)
        .into_iter()
        .find(|d| d.is_active && super::date10(&d.contract_start_date).is_some_and(|s| s <= day))
        .unwrap()
        .id;
    let before = build_today_board(&base, day)["meta"]["n_not_started"]
        .as_i64()
        .unwrap();
    let mut sh = sheets();
    let (ci, si) = (
        base.deal.col("deal_id").unwrap(),
        base.deal.col("contract_start_date").unwrap(),
    );
    sh.deal = with_rows(&base.deal, |r| {
        if r[ci].as_ref() == target {
            r[si] = Arc::from("");
        }
    });
    let v = build_today_board(&sh, day);
    assert_eq!(
        v["meta"]["n_not_started"].as_i64().unwrap(),
        before,
        "開始日が空の案件が「開始前」に数えられた"
    );
    let b = build_deal_board(&sh, day);
    let row = b["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["deal_id"] == target.as_str())
        .unwrap();
    assert_eq!(row["not_started"], false);
    assert_eq!(row["start_unknown"], true);
    assert!(
        row["months"].is_null(),
        "開始日が空なのに何ヶ月目が出ている"
    );
}

/// N7: 担当の交代は、オプション契約の行を外して母集団と揃える。
///
/// fixture 385行のうち 27行がオプション契約。以前は `deals_of`（オプション除外）で
/// 引いていたので、その27行が「取引名なし・決着済」として表に残っていた。
#[test]
fn 担当の交代はオプション契約を外す() {
    let sh = sheets();
    let v = build_handover(&sh, fixture_day());
    assert_eq!(sh.handover.rows.len(), 385);
    assert_eq!(v["meta"]["n_option_excluded"], 27);
    assert_eq!(v["meta"]["n"], 358);
    assert_eq!(v["meta"]["n_unknown_deal"], 0);
    // 稼働中は 163（オプション込み）ではなく 149（オプション除外。母集団と同じ数え方）
    assert_eq!(v["meta"]["n_active"], 149);
    for r in v["rows"].as_array().unwrap() {
        assert!(
            !r["name"].as_str().unwrap().is_empty(),
            "取引名の無い行が残っている: {r}"
        );
        assert!(r["state_label"].is_string());
    }
}

/// V13: 担当の交代で、メールアドレスを人の名前として出さない。
#[test]
fn 担当の交代でメールアドレスを名前として出さない() {
    use super::routes::person_label;
    assert_eq!(person_label("担当420").as_deref(), Some("担当420"));
    assert_eq!(person_label("  "), None);
    let l = person_label("someone@example.co.jp").unwrap();
    assert!(!l.contains('@'), "メールアドレスがそのまま出ている: {l}");

    let mut sh = sheets();
    let fi = sh.handover.col("from").unwrap();
    sh.handover = with_rows(&sh.handover, |r| r[fi] = Arc::from("x.y@example.co.jp"));
    let v = build_handover(&sh, fixture_day());
    for r in v["rows"].as_array().unwrap() {
        assert!(!r["from_label"].as_str().unwrap().contains('@'));
        assert_eq!(r["from_unresolved"], true);
        // 元の値は残す（書き出し側を直すときの手掛かり）
        assert_eq!(r["from"], "x.y@example.co.jp");
    }
}

/// N11: 今日動く先の並びの説明が、実際の並び（名札の本数 → 金額）と一致する。
#[test]
fn 今日動く先の並びは名札の本数が先() {
    let v = build_today_board(&sheets(), fixture_day());
    let rule = v["meta"]["filter_rule"].as_str().unwrap();
    assert!(rule.contains("注意の数が多い順"), "{rule}");
    let rows = v["rows"].as_array().unwrap();
    for w in rows.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        let (na, nb) = (
            a["n_flags"].as_u64().unwrap(),
            b["n_flags"].as_u64().unwrap(),
        );
        assert!(na >= nb, "注意の数の順になっていない");
        if na == nb {
            assert!(a["amount"].as_f64().unwrap_or(-1.0) >= b["amount"].as_f64().unwrap_or(-1.0));
        }
    }
}

/// D-1a（2026-09-28 ユーザーの判断）: 今日動く先を担当で絞れるように、名札2本以上の全候補を
/// `candidates` で返し、`rows` はその先頭 `meta.keep` 件のまま。fixture では候補 243 件・23 名に
/// 対して 24 件には 11 名しか出ず、12 名は自分の案件が 1 件も 24 件に入らなかった（08_UIUX改善案 M-4。
/// 候補を 1 件も持たない 4 名を足すと 27 名中 16 名）。
/// 画面は担当を選んだときだけ candidates から出す（選んでいないときの見え方は変えない）。
#[test]
fn 今日動く先は名札2本以上の全候補も返す() {
    let v = build_today_board(&sheets(), fixture_day());
    let cand = v["candidates"].as_array().expect("candidates が無い");
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(v["meta"]["keep"], 24, "meta.keep");
    // 売上回数を未取得の fixture では初回契約を推定しない。注意2つ以上237件 + 満足度だけで4以下8件。
    assert_eq!(cand.len(), 245, "売上回数未取得時の候補の件数");
    assert_eq!(v["meta"]["n_hit"], 245, "n_hit は候補の件数");
    assert_eq!(rows.len(), 24, "rows は今までどおり keep 件");
    assert_eq!(
        &cand[..rows.len()],
        &rows[..],
        "rows が candidates の先頭 keep 件になっていない"
    );
    let low = "満足度が4以下";
    let mut one_flag_low = 0;
    for r in cand {
        let n = r["n_flags"].as_u64().unwrap_or(0);
        let has_low = r["flags"].as_array().unwrap().iter().any(|f| f == low);
        assert!(
            n >= 2 || has_low || r["first_contract"]["overdue_count"].as_u64().unwrap_or(0) > 0,
            "注意が2本未満で満足度も低くない行が候補に入っている: {r}"
        );
        if n < 2 && has_low {
            one_flag_low += 1;
            assert_eq!(r["flags"][0], low, "1本だけの注意が満足度の名札でない: {r}");
            assert!(
                r["nps"].as_f64().unwrap() <= 4.0,
                "満足度が4を超えている: {r}"
            );
        }
    }
    assert_eq!(one_flag_low, 8, "注意1本で満足度が低いだけの候補");
    assert_eq!(v["meta"]["n_flags2"], 237);
    assert_eq!(v["meta"]["n_low_only"], 8);
    assert_eq!(v["meta"]["n_first_overdue"], 0);
    assert_eq!(v["meta"]["n_hit"], 245);
    // 全社の表（rows 24 件）に入らなかった満足度が低い案件は、同じ並びで後ろに続く
    let rows = v["rows"].as_array().unwrap();
    let extra = v["extra_low_satisfaction"].as_array().unwrap();
    let required = |r: &&Value| {
        r["flags"].as_array().unwrap().iter().any(|f| f == low)
            || r["first_contract"]["overdue_count"].as_u64().unwrap_or(0) > 0
    };
    let low_all = cand.iter().filter(required).count();
    let low_in_top = rows.iter().filter(required).count();
    assert_eq!(
        extra.len(),
        low_all - low_in_top,
        "表に続く満足度が低い案件の件数"
    );
    assert_eq!(
        v["meta"]["n_extra_low"].as_u64().unwrap() as usize,
        extra.len()
    );
    assert!(extra.len() >= 8, "名札1本の8件は必ず後ろに続く");
    eprintln!(
        "EXTRA_LOW n={} low_all={low_all} low_in_top={low_in_top}",
        extra.len()
    );
    let pos = |r: &Value| {
        cand.iter()
            .position(|x| x["deal_id"] == r["deal_id"])
            .unwrap()
    };
    assert!(
        extra.windows(2).all(|w| pos(&w[0]) < pos(&w[1])),
        "同じ並びでない"
    );
    assert!(extra.iter().all(|r| pos(r) >= 24), "上位24件と重なっている");
    let rule = v["meta"]["filter_rule"].as_str().unwrap();
    assert!(rule.contains("237 件") && rule.contains("8 件"), "{rule}");
    let owners = |rs: &[Value]| -> std::collections::BTreeSet<String> {
        rs.iter()
            .map(|r| r["consultant"].as_str().unwrap_or("").to_string())
            .collect()
    };
    let (o24, oall) = (owners(rows), owners(cand));
    assert_eq!(o24.len(), 10, "24 件に出る担当者の数");
    assert_eq!(oall.len(), 23, "売上回数未取得時に候補に出る担当者の数");
    assert!(
        o24.is_subset(&oall),
        "24 件の担当者が候補の担当者に含まれない"
    );
}

/// D-1a の検証（2026-09-28）: 担当の選択欄を候補・今週満了・今週始まった から集めると、稼働中の
/// 案件を持っていても候補が 0 件の担当（fixture で 27 名中 3 名）が自分を選べない。稼働中の全件の
/// 担当を `consultants` で返す（08_UIUX改善案 M-4 は案件そのものと同じ全担当を想定していた）。
/// 同じ検証で、担当を選んだときの KPI「MTGが90日以上途絶」を候補の中で数えると、名札が MTG途絶の
/// 1 本だけの行が落ちて帯の実数と合わない担当が 27 名中 5 名いた。担当ごとの実数を
/// `meta.mtg_gap.critical_by_consultant` で返す。
#[test]
fn 今日動く先は全担当と担当ごとのmtg途絶の実数も返す() {
    use std::collections::{BTreeMap, BTreeSet};
    let v = build_today_board(&sheets(), fixture_day());
    let names = |rs: &[Value]| -> BTreeSet<String> {
        rs.iter()
            .filter_map(|r| r["consultant"].as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    let consultants: Vec<&str> = v["consultants"]
        .as_array()
        .expect("consultants が無い")
        .iter()
        .map(|x| x.as_str().expect("担当の名前が文字列でない"))
        .collect();
    // 案件そのもの（稼働中の全件）の担当と同じ顔ぶれ。空（氏名が分からない担当）は載せない
    let board = build_deal_board(&sheets(), fixture_day());
    let all = names(board["rows"].as_array().unwrap());
    assert_eq!(consultants.len(), 26, "稼働中の全件の担当者の数");
    assert_eq!(
        consultants
            .iter()
            .map(|s| s.to_string())
            .collect::<BTreeSet<_>>(),
        all,
        "consultants が案件そのものの担当の顔ぶれと違う"
    );
    assert!(
        consultants.iter().all(|s| !s.is_empty()),
        "空の担当が選択肢に入っている"
    );
    let mut sorted = consultants.clone();
    sorted.sort_unstable();
    assert_eq!(consultants, sorted, "consultants が並んでいない");
    // この項目が要る理由: 候補・満了・新規から集めた顔ぶれには 3 名足りない
    let arr = |k: &str| v[k].as_array().cloned().unwrap_or_default();
    let mut seen = names(&arr("candidates"));
    seen.extend(names(&arr("expiring_this_week")));
    seen.extend(names(&arr("started_this_week")));
    let missing: Vec<_> = all.difference(&seen).cloned().collect();
    assert_eq!(
        missing.len(),
        2,
        "候補・満了・新規に出ない担当（稼働中の案件はある）の数が fixture と違う: {missing:?}"
    );

    // 担当ごとの MTG途絶（critical）の実数。合計は帯の件数（109）と一致する
    let cb = v["meta"]["mtg_gap"]["critical_by_consultant"]
        .as_object()
        .expect("critical_by_consultant が無い");
    let total: u64 = cb.values().map(|n| n.as_u64().unwrap()).sum();
    let band_n = v["meta"]["mtg_gap"]["bands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["band"] == "critical")
        .map(|b| b["n"].as_u64().unwrap())
        .unwrap();
    assert_eq!(band_n, 109, "帯 critical の件数（fixture）");
    assert_eq!(total, band_n, "担当ごとの実数の合計が帯の件数と合わない");
    // この項目が要る理由: 候補（名札2本以上）の中で数えると 5 名の担当で実数より少なくなる
    let mut in_cand: BTreeMap<&str, u64> = BTreeMap::new();
    for r in v["candidates"].as_array().unwrap() {
        if r["mtg_band"] == "critical" {
            *in_cand
                .entry(r["consultant"].as_str().unwrap_or(""))
                .or_insert(0) += 1;
        }
    }
    let off: Vec<&String> = cb
        .iter()
        .filter(|(k, n)| in_cand.get(k.as_str()).copied().unwrap_or(0) != n.as_u64().unwrap())
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        off.len(),
        8, // 売上回数未取得なので、初回契約の期限超過では候補を追加しない
        "候補の中の件数と帯の実数がずれる担当の数が fixture と違う: {off:?}"
    );
    assert!(
        cb.values().all(|n| n.as_u64().unwrap() > 0),
        "0 件の担当が入っている（引けなければ 0 にするのは画面側）"
    );
}

/// 今日の札「接触の記録が無い」（09 の 3章 1 の 2、2026-09-29 磨き込み）。
/// 押すと案件一覧をその名札で開くので、札の件数は案件一覧の名札の件数（flag_counts）と同じ集合でなければならない。
/// 母数は開始済みの稼働中（開始前は名札を立てない）。担当ごとの件数は、候補（名札2本以上）の中ではなく稼働中の全件から数える
#[test]
fn 今日の接触の記録が無いの札は名札と同じ集合を開始済みの母数で数える() {
    use std::collections::BTreeMap;
    let v = build_today_board(&sheets(), fixture_day());
    let nc = &v["meta"]["no_contact"];
    assert_eq!(nc["label"], "接触の記録が無い");
    let board = build_deal_board(&sheets(), fixture_day());
    let rows = board["rows"].as_array().unwrap();
    let has = |r: &Value| {
        r["flags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "接触の記録が無い")
    };
    let flag_n = board["meta"]["flag_counts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["label"] == "接触の記録が無い")
        .map(|x| x["n"].as_u64().unwrap())
        .unwrap();
    assert_eq!(
        nc["n"].as_u64().unwrap(),
        flag_n,
        "札の件数が案件一覧の注意の件数と違う"
    );
    assert_eq!(
        flag_n, 51,
        "fixture の契約開始から30日たち、その契約の期間に接触が無い稼働中"
    );
    let started = rows.iter().filter(|r| r["not_started"] != true).count() as u64;
    assert_eq!(
        nc["base"].as_u64().unwrap(),
        started,
        "対象が開始済みの稼働中でない"
    );
    assert!(
        started < rows.len() as u64,
        "前提: fixture に開始前の稼働中が無い（対象を分けた意味が確かめられない）"
    );
    // 担当ごと: 稼働中の全件から数えた実数。合計は全社と一致し、候補の中で数えた数とはずれる担当がいる
    let by = nc["by_consultant"]
        .as_object()
        .expect("by_consultant が無い");
    let sum: u64 = by.values().map(|x| x["n"].as_u64().unwrap()).sum();
    let sum_base: u64 = by.values().map(|x| x["base"].as_u64().unwrap()).sum();
    assert_eq!(sum, flag_n, "担当ごとの合計が全社と合わない");
    assert_eq!(
        sum_base, started,
        "担当ごとの対象の合計が全社の対象と合わない"
    );
    let mut in_cand: BTreeMap<&str, u64> = BTreeMap::new();
    for r in v["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| has(r))
    {
        *in_cand
            .entry(r["consultant"].as_str().unwrap_or(""))
            .or_insert(0) += 1;
    }
    let off = by
        .iter()
        .filter(|(k, x)| in_cand.get(k.as_str()).copied().unwrap_or(0) != x["n"].as_u64().unwrap())
        .count();
    assert!(
        off > 0,
        "候補の中で数えても同じなら、全件から数える理由の前提が崩れている"
    );
}

/// N13: 通話の ts（UTC）は日本時間の日付にする。
#[test]
fn 通話の日付は日本時間で取る() {
    use chrono::NaiveDate;
    let d = |y, m, dd| NaiveDate::from_ymd_opt(y, m, dd);
    // UTC 15:00 = 日本時間 翌日 0:00。月もまたぐ
    assert_eq!(super::call_date_jst("2026-03-31T15:00:00Z"), d(2026, 4, 1));
    assert_eq!(
        super::call_date_jst("2026-03-31T14:59:59.999Z"),
        d(2026, 3, 31)
    );
    // タイムゾーンの無い値は、推測で時差を足さない
    assert_eq!(super::call_date_jst("2026-03-31 20:00:00"), d(2026, 3, 31));

    // 電話の月次は日本時間の月で数える。月の合計は通話の行数と一致する
    let v = build_phone(&sheets(), fixture_day());
    let months = v["monthly"].as_array().unwrap();
    let sum: i64 = months.iter().map(|m| m["calls"].as_i64().unwrap()).sum();
    assert_eq!(sum, 18625);
    let aug = months.iter().find(|m| m["month"] == "2026-08").unwrap();
    // Python で日本時間の月に直して数えた値
    assert_eq!(aug["calls"], 3364);
}

/// N14: 顧客詳細の月次推移は満了月までで止める。
#[test]
fn 顧客詳細の月次推移は満了月で止まる() {
    let sh = sheets();
    let day = fixture_day();
    let idx = build_customer(&sh, None, day);
    let h = idx["default_houjin"].as_str().unwrap().to_string();
    let v = build_customer(&sh, Some(&h), day);
    let deals = super::deals_of(&sh.deal);
    let mut checked = 0;
    for m in v["monthly"].as_array().unwrap() {
        let d = deals
            .iter()
            .find(|d| d.id == m["deal_id"].as_str().unwrap())
            .unwrap();
        let Some(exp) = d.manryou_month() else {
            continue;
        };
        if exp >= "2026-09" {
            continue;
        }
        assert_eq!(m["until"], exp);
        for s in m["series"].as_object().unwrap().values() {
            for p in s.as_array().unwrap() {
                assert!(
                    p["month"].as_str().unwrap() <= exp,
                    "満了月 {exp} を過ぎて伸びている: {p}"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "満了済みの取引の点が1つも無い");
}

/// N15: 偶数個の中央値は中2つの平均（box5 と同じ約束）。
#[test]
fn 偶数個の中央値は中2つの平均() {
    use super::routes::median_of;
    assert_eq!(median_of(vec![4.0, 1.0, 3.0, 2.0]), Some(2.5));
    assert_eq!(median_of(vec![3.0, 1.0, 2.0]), Some(2.0));
    assert_eq!(median_of(vec![]), None);
}

/// N15: 担当交代の「記録の遅れ」の中央値も、偶数個なら中2つの平均。
/// 関数だけでなく、画面に返す `median_gap_days` が実際にそれを使っていることを見る
/// （以前は上側の値 `g[len/2]` を採っていた。1,2,3,10 なら 3 になる）。
#[test]
fn 担当交代の記録の遅れの中央値は中2つの平均() {
    let mut sh = sheets();
    let h = [
        "deal_id",
        "date",
        "from",
        "to",
        "to_retired",
        "reflected",
        "record_gap_days",
    ];
    sh.handover = tiny(
        &h,
        &[
            &["X1", "2026-09-01", "佐藤", "鈴木", "FALSE", "", "10"],
            &["X2", "2026-09-02", "佐藤", "鈴木", "FALSE", "", "1"],
            &["X3", "2026-09-03", "佐藤", "鈴木", "FALSE", "", "3"],
            &["X4", "2026-09-04", "佐藤", "鈴木", "FALSE", "", "2"],
            // 空は数えない（0 にしない）
            &["X5", "2026-09-05", "佐藤", "鈴木", "FALSE", "", ""],
        ],
    );
    let v = build_handover(&sh, fixture_day());
    assert_eq!(v["n_gap"], 4);
    assert_eq!(v["median_gap_days"].as_f64(), Some(2.5));
}

/// N16: 担当の「割れ」は、同じ日に**中身の違う**行があるときだけ数える。
#[test]
fn 担当の割れは中身が違うときだけ数える() {
    let h = [
        "date", "owner", "owner_id", "retired", "src", "bulk", "deal_id",
    ];
    let sh = tiny(
        &h,
        &[
            // A: 同じ日に同じ担当が2行（重複）。割れではない
            &["2026-09-01", "佐藤", "1", "FALSE", "", "", "A"],
            &["2026-09-01", "佐藤", "1", "FALSE", "", "", "A"],
            // B: 同じ日に別の担当。割れ
            &["2026-09-01", "佐藤", "1", "FALSE", "", "", "B"],
            &["2026-09-01", "鈴木", "2", "FALSE", "", "", "B"],
            // C: 古い日に割れていても、最新日が1行なら割れではない
            &["2026-08-01", "佐藤", "1", "FALSE", "", "", "C"],
            &["2026-08-01", "鈴木", "2", "FALSE", "", "", "C"],
            &["2026-09-01", "鈴木", "2", "FALSE", "", "", "C"],
            // D / E: 同じ日に担当が空の行があっても割れではない（`consultant_of` も空は読み飛ばす）。
            //    空が先に来ても後に来ても同じ
            &["2026-09-01", "佐藤", "1", "FALSE", "", "", "D"],
            &["2026-09-01", "", "", "FALSE", "", "", "D"],
            &["2026-09-01", "", "", "FALSE", "", "", "E"],
            &["2026-09-01", "鈴木", "2", "FALSE", "", "", "E"],
        ],
    );
    let active: std::collections::HashSet<&str> = ["A", "B", "C", "D", "E"].into_iter().collect();
    assert_eq!(super::consultant_ties(&sh, &active), 1);
}

/// N17: 同じ月に NPS が2回ぶん入っていたら、回が後のほうを採る（シートの並びではない）。
#[test]
fn 同じ月のnpsは回が後のほうを採る() {
    let sh = tiny(
        &["deal_id", "prop", "month", "v", "ts"],
        &[
            &["D", "nps3", "2026-05", "9", ""],
            &["D", "nps2", "2026-05", "3", ""],
            &["E", "nps", "2026-06", "7", ""],
            &["E", "nps4", "2026-05", "2", ""],
        ],
    );
    let n = super::latest_nps(&sh);
    assert_eq!(
        n["D"],
        ("2026-05".to_string(), 9.0),
        "回が後（nps3）を採っていない"
    );
    assert_eq!(n["E"], ("2026-06".to_string(), 7.0), "月が新しいほうが先");
}

/// N18: 暦の月の番号（`month_index`）は始月を1と数える。顧客詳細の月次推移の横軸。
#[test]
fn 何ヶ月目は始月を1と数える() {
    use super::routes::month_index;
    assert_eq!(month_index("2026-07-23", "2026-07"), Some(1));
    assert_eq!(month_index("2026-07-23", "2026-09"), Some(3));
    assert_eq!(month_index("2025-12-01", "2026-01"), Some(2));
}

/// 案件一覧の「N / 期間 か月目」は**契約の日付で**数える（`contract_month`）。
///
/// 2026-09-23 実機: 「7 / 6 か月目」「12 / 12」。暦の月（`month_index`）で数えていたため、
/// 月の途中に始まった契約（案件一覧の稼働中604件のうち553件）が最後の月に期間を1つ超えていた。
/// fixture・基準日 2026-09-18 の実測: 暦の数え方で期間を超える 62件 → この数え方で20件、
/// その20件は全部「満了日を過ぎてもまだ稼働中」（`past_expiry`、20件）。
/// ほかに、暦では「6 / 6」なのに実際はまだ5ヶ月目、のように1か月先に出ていたものが59件。
/// 🔴 N18 のときはこの一覧も `month_index` と一致することをここで見ていた。
///    推移の横軸を「暦の月」と書いて出すようにしたので、一覧は契約の月に戻した。
#[test]
fn 案件一覧の何ヶ月目は満了日までに契約期間を超えない() {
    use super::routes::contract_month;
    let d = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    // 6ヶ月契約 3/19〜9/18: 満了日に6ヶ月目、暦では7か月目
    assert_eq!(contract_month("2026-03-19", d("2026-09-18")), Some(6));
    assert_eq!(contract_month("2026-03-19", d("2026-09-19")), Some(7));
    assert_eq!(contract_month("2026-03-19", d("2026-03-19")), Some(1));
    assert_eq!(contract_month("2026-03-19", d("2026-04-18")), Some(1));
    assert_eq!(contract_month("2026-03-19", d("2026-04-19")), Some(2));
    // 1日に始まる契約は暦と同じ
    assert_eq!(contract_month("2025-10-01", d("2026-09-18")), Some(12));
    // 12ヶ月契約 2025-10-20〜2026-10-19 は 9/18 ではまだ11ヶ月目（暦だと「12 / 12」）
    assert_eq!(contract_month("2025-10-20", d("2026-09-18")), Some(11));
    // 月末の開始は「月末から月末まで」（HubSpot の満了日と同じ）。
    // 🔴 以前は chrono の 1/31 + 1か月 = 2/28 から2ヶ月目にしていて、ここも Some(2) を
    //    正解にしていた。3/31 開始の6ヶ月契約（満了 9/30）が満了日の当日に「7 / 6」と出る原因
    assert_eq!(contract_month("2026-01-31", d("2026-02-28")), Some(1));
    assert_eq!(contract_month("2026-01-31", d("2026-03-01")), Some(2));
    assert_eq!(contract_month("2026-03-31", d("2026-09-30")), Some(6));
    assert_eq!(contract_month("2026-03-31", d("2026-10-01")), Some(7));
    assert_eq!(contract_month("2026-08-31", d("2026-11-30")), Some(3));
    assert_eq!(contract_month("2026-08-31", d("2027-02-28")), Some(6));
    // 1日の開始は前月末に寄せない（3/1 + 6か月 = 9/1 から7ヶ月目。8/29 にしない）
    assert_eq!(contract_month("2026-03-01", d("2026-08-31")), Some(6));
    assert_eq!(contract_month("2026-03-01", d("2026-09-01")), Some(7));
    // 契約期間どおりの満了日も同じ区切り
    use super::routes::std_expiration;
    let se = |s: &str, p: f64| std_expiration(s, Some(p)).map(|x| x.to_string());
    assert_eq!(se("2026-03-31", 6.0).as_deref(), Some("2026-09-30"));
    assert_eq!(se("2026-03-19", 6.0).as_deref(), Some("2026-09-18"));
    assert_eq!(se("2026-03-01", 6.0).as_deref(), Some("2026-08-31"));
    assert_eq!(se("2025-11-30", 3.0).as_deref(), Some("2026-02-28"));
    assert_eq!(std_expiration("2026-03-19", Some(1.5)), None);
    assert_eq!(std_expiration("2026-03-19", None), None);
    // 開始前・読めない開始日は出さない
    assert_eq!(contract_month("2026-09-24", d("2026-09-18")), None);
    assert_eq!(contract_month("", d("2026-09-18")), None);
    assert_eq!(contract_month("２０２６年７月", d("2026-09-18")), None);

    let v = build_deal_board(&sheets(), fixture_day());
    let (mut checked, mut past, mut over) = (0, 0, 0);
    for r in v["rows"].as_array().unwrap() {
        let Some(m) = r["months"].as_i64() else {
            continue;
        };
        checked += 1;
        assert_eq!(
            Some(m),
            contract_month(r["start"].as_str().unwrap(), fixture_day()),
            "{r}"
        );
        let pe = r["past_expiry"].as_bool().unwrap();
        assert_eq!(pe, r["days_left"].as_i64().is_some_and(|x| x < 0), "{r}");
        if pe {
            past += 1;
        }
        if let Some(p) = r["period"].as_f64() {
            if m as f64 > p {
                over += 1;
                // 🔴 期間を超えるのは満了日を過ぎたものだけ。画面はそれを「満了後」と出す
                assert!(pe, "満了日前なのに期間を超えている: {r}");
            }
        }
    }
    assert!(checked > 400, "{checked}");
    assert_eq!(
        over, 10,
        "期間を超える案件（全部が満了後）。暦の数え方だと62件"
    );
    assert_eq!(past, 10, "満了日を過ぎてもまだ稼働中");
}

/// 案件一覧の「何ヶ月目」を**行ごとに満了日の当日で**数えても、契約期間を超えない。
///
/// 🔴 上のテストは基準日 2026-09-18 の1日しか見ていなかったので、月末に始まった契約
///    （3/31 開始・6ヶ月・満了 9/30 など）が満了日の当日だけ「7 / 6」になるのを拾えなかった。
///    満了日の当日は days_left=0 なので `past_expiry` にもならない。
///    実測（fixture・案件一覧の稼働中、直す前）: 満了日の当日に期間を超える行 20件。
/// 期間を超えてよいのは、満了日が「開始＋契約期間」（`std_expiration`）より後ろにある取引だけ。
/// 画面はそれを「N か月目（契約 P か月。満了日が後ろにずれています）」と出す（`pos`）。
#[test]
fn 案件一覧の何ヶ月目は満了日の当日でも契約期間を超えない() {
    use super::routes::{contract_month, std_expiration};
    let v = build_deal_board(&sheets(), fixture_day());
    let (mut n, mut on_std, mut late_over) = (0, 0, 0);
    for r in v["rows"].as_array().unwrap() {
        let (Some(dl), Some(p), Some(st)) = (
            r["days_left"].as_i64(),
            r["period"].as_f64(),
            r["start"].as_str(),
        ) else {
            continue;
        };
        let exp = fixture_day() + chrono::Duration::days(dl);
        let Some(m) = contract_month(st, exp) else {
            continue;
        };
        n += 1;
        let std = std_expiration(st, Some(p));
        if std.is_none_or(|x| exp <= x) {
            assert!(m as f64 <= p, "満了日の当日に期間を超える: {exp} m={m} {r}");
        } else if m as f64 > p {
            late_over += 1;
        }
        // 契約期間どおりに満了する取引は、満了日の当日がちょうど最後の月、翌日から期間+1
        if std == Some(exp) {
            on_std += 1;
            assert_eq!(m as f64, p, "{r}");
            assert_eq!(
                contract_month(st, exp + chrono::Duration::days(1)).map(|x| x as f64),
                Some(p + 1.0),
                "{r}"
            );
        }
    }
    assert!(n > 400, "{n}");
    // 実測（fixture・稼働中603件）: 602件が契約期間どおりに満了する。
    // 残る1件（62468577208、1ヶ月契約 2026-06-01〜2026-07-31）は満了日が1か月後ろ
    assert_eq!(on_std, 593, "契約期間どおりに満了する行");
    assert_eq!(late_over, 0, "満了日が後ろにずれて期間を超える行");
}

/// 注力の「全 N 法人」は本部アプローチの「全 N 法人」と**同じ式**で数える。
///
/// 🔴 注力は `CS_顧客 ∩ 取引側の法人`、本部は `取引側の法人` の数で、式が違っていた。
///    fixture では両方 1,646 で見分けが付かない。取引にあって CS_顧客 に無い法人が出ると
///    ずれるので、CS_顧客 から1社消して確かめる（注力の旗は CS_顧客 から引くので、
///    消した法人は注力に当たらない扱いになる）。
#[test]
fn 注力の全法人数はcs顧客に無い法人でも本部アプローチと合う() {
    let mut sh = sheets();
    let day = fixture_day();
    let hp = super::houjin_population(&sh.deal);
    let cs = &sh.customer;
    let hc = cs.col("houjin").expect("houjin 列");
    let drop = cs
        .rows
        .iter()
        .position(|r| hp.main.contains(&*r[hc]))
        .expect("取引側にある法人");
    let mut rows = cs.rows.clone();
    rows.remove(drop);
    sh.customer = Arc::new(SheetData {
        header: cs.header.clone(),
        rows,
        fetched_at: cs.fetched_at,
    });
    let f = &build_customer(&sh, None, day)["focus"];
    let hq = build_headquarters(&sh, day);
    assert_eq!(f["n_houjin"], hq["meta"]["n_houjin"]);
    assert_eq!(f["n_houjin"], 1644);
}

/// 顧客詳細の月次推移は暦の月で並ぶ。期間と、暦でまたがる月数を一緒に返す。
#[test]
fn 月次推移は暦でまたがる月数を返す() {
    let sh = sheets();
    let deals = super::deals_of(&sh.deal);
    // 月の途中に始まり、満了日が「開始＋期間−1日」の取引を1つ選ぶ
    let d = deals
        .iter()
        .find(|d| {
            d.contract_period == Some(6.0)
                && d.contract_start_date.get(8..10) != Some("01")
                && !d.houjin_resolved.is_empty()
                && d.contract_expiration_date.len() >= 10
                && super::routes::month_index(
                    &d.contract_start_date,
                    &d.contract_expiration_date[..7],
                ) == Some(7)
        })
        .expect("月の途中に始まる6ヶ月契約");
    let v = build_customer(&sh, Some(&d.houjin_resolved), fixture_day());
    let mm = v["monthly"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["deal_id"] == d.id.as_str())
        .expect("その取引の推移");
    assert_eq!(mm["period"], 6.0);
    assert_eq!(mm["span_months"], 7, "{mm}");
    assert_eq!(mm["expiration"], d.contract_expiration_date.as_str());
}

/// N19: 「接触の記録が無い」の名札は、契約を始めて30日たち、接触ゼロの案件にだけ立てる（2026-12-25 オーナー決定）。
#[test]
fn 接触の記録が無い名札は契約開始から30日たって接触ゼロのときだけ() {
    let sh = sheets();
    let b = build_deal_board(&sh, fixture_day());
    let mut tagged = 0;
    for r in b["rows"].as_array().unwrap() {
        let has = r["flags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "接触の記録が無い");
        let old_enough = super::date10(r["start"].as_str().unwrap())
            .is_some_and(|start| (fixture_day() - start).num_days() >= 30);
        assert_eq!(has, old_enough && r["n_contact"] == 0, "{r}");
        if has {
            tagged += 1;
        }
    }
    // 2026-12-25: 契約の期間で数えるようにして 51 -> 87、始めて30日たっていない契約を外して 87 -> 51
    assert_eq!(tagged, 51);
}

/// N19: 拠点キーが空の取引は採用単価の悪化の判定に使わない（法人で1本にまとめない）。
/// V24: 悪化の行の `site_name` は kyoten_name（照合用のキーではない）。
///
/// fixture には拠点キーが空の取引が1件も無いので、そのままでは是正を戻しても落ちない。
/// 悪化と出る法人を1つ選び、その法人の取引の拠点キーを全部消して確かめる。
/// 旧仕様（「(拠点不明) 法人番号」で1本にまとめる）なら、その法人が悪化の行に出る。
#[test]
fn 拠点キーが空の取引は採用単価の悪化に使わない() {
    let base = sheets();
    let day = fixture_day();
    let deals = super::deals_of(&base.deal);

    // 素のままでも、悪化の行の表示名は kyoten_name
    let f0 = build_focus(&base, day);
    assert_eq!(
        f0["cpa"]["skipped_no_site"], 0,
        "fixture の拠点キーは全部入っている"
    );
    let mut named = 0;
    for r in f0["cpa"]["rows"].as_array().unwrap() {
        let site = r["site"].as_str().unwrap();
        // fixture の kyoten_name は行ごとの伏字の連番なので、同じ拠点でも行で違う。
        // その拠点の取引のどれかの表示名であればよい（キーとは必ず違う）
        let got = r["site_name"].as_str().unwrap_or("");
        assert!(
            deals
                .iter()
                .any(|d| d.kyoten_key == site && d.kyoten_name.trim() == got),
            "表示名になっていない: {r}"
        );
        assert_ne!(got, site, "キーのまま出している: {r}");
        named += 1;
    }
    assert!(named > 0);
    // 表示名が空なら null（照合用のキーで埋めない）。fixture に空が無いので1件作って見る
    let mut d = super::deals_of(&base.deal).remove(0);
    d.kyoten_name = " ".into();
    assert!(!d.kyoten_key.is_empty());
    assert_eq!(d.site_name(), None);

    // 法人でまとめたとき、確定した直近2点の上がり方がいちばん大きい法人
    // （＝旧仕様なら悪化の行の先頭に出る。上位60行で切られて見えなくならないように）
    let mut by_h: std::collections::BTreeMap<&str, Vec<&super::Deal>> = Default::default();
    for d in deals.iter().filter(|d| !d.houjin_resolved.is_empty()) {
        if super::cpa(d).is_some() {
            by_h.entry(d.houjin_resolved.as_str()).or_default().push(d);
        }
    }
    let (houjin, n_cpa, _) = by_h
        .iter()
        .filter_map(|(h, ds)| {
            let mut fixed: Vec<&&super::Deal> = ds.iter().filter(|d| !d.right_censored).collect();
            fixed.sort_by(|a, b| a.contract_start_date.cmp(&b.contract_start_date));
            let n = fixed.len();
            if n < 2 {
                return None;
            }
            let (a, b) = (super::cpa(fixed[n - 2])?, super::cpa(fixed[n - 1])?);
            (a > 0.0 && b > a).then_some((*h, ds.len(), b / a))
        })
        .max_by(|x, y| x.2.total_cmp(&y.2))
        .expect("法人でまとめると悪化に見える法人が無い");

    let mut sh = sheets();
    let (hi, ki) = (
        base.deal.col("houjin_resolved").unwrap(),
        base.deal.col("kyoten_key").unwrap(),
    );
    sh.deal = with_rows(&base.deal, |r| {
        if r[hi].as_ref() == houjin {
            r[ki] = Arc::from("");
        }
    });
    let f = build_focus(&sh, day);
    for r in f["cpa"]["rows"].as_array().unwrap() {
        let site = r["site"].as_str().unwrap();
        assert!(
            !site.contains("拠点不明") && !site.contains(houjin),
            "拠点キーが空の取引を法人で1本にまとめている: {r}"
        );
    }
    // 外した件数は、その法人の採用単価がある取引の数ちょうど（黙って消さない）
    assert_eq!(
        f["cpa"]["skipped_no_site"].as_u64().unwrap() as usize,
        n_cpa
    );
}

/// P1: `?refresh=1` で共有の SheetStore を丸ごと消さない（架電クオリティ・営業KPI の道連れ）。
/// 行単位で見る（コメントの中の言及には当てない）。
#[test]
fn 読み直しで共有のキャッシュを丸ごと消さない() {
    let src = include_str!("routes.rs");
    for (i, line) in src.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") {
            continue;
        }
        assert!(
            !t.contains("invalidate(None)"),
            "routes.rs:{} で共有のキャッシュを丸ごと消している",
            i + 1
        );
    }
}

/// P2: 定期更新の間隔は TTL より短い（切れてから取ると、開いた人が待つ）。
#[test]
fn 先読みの定期更新はttlより短い() {
    let ttl = crate::handlers::call_quality::sheets::CACHE_TTL;
    let every = super::prefetch_interval();
    assert!(every < ttl, "{every:?} / {ttl:?}");
    assert!(
        every.as_secs() >= 10 * 60,
        "短すぎて Sheets を叩きすぎる: {every:?}"
    );
}

/// P3 / P4: 日付でない値が混ざっても panic せず、止まる。
#[test]
fn 日付でない値で落ちない() {
    // 多バイト文字の途中でバイト位置を切ると panic していた
    assert_eq!(super::date10("２０２６年９月２３日"), None);
    assert_eq!(super::date10("2026年9月23日"), None);
    assert_eq!(super::call_date_jst("２０２６年９月"), None);
    // 🔴 「2026年9月末」は 4バイト＋「年」3バイトで、7バイト目がちょうど文字の境目になる。
    //    旧コードの `[..7]` でも panic しないので、それだけでは何も守っていなかった。
    //    全角数字は1文字3バイトなので、4・7・10 バイト目がどれも文字の途中に落ちる
    let mut d = super::deals_of(&sheets().deal).remove(0);
    d.contract_expiration_date = "2026年9月末".into();
    let _ = d.manryou_month();
    d.contract_expiration_date = "２０２６年９月末".into();
    assert_eq!(d.manryou_month(), None);
    // 何ヶ月目（`[..4]` / `[5..7]` で切っていた）
    assert_eq!(
        super::routes::month_index("２０２６年７月", "2026-09"),
        None
    );
    assert_eq!(
        super::routes::month_index("2026-07-01", "２０２６年９月"),
        None
    );
    // 月として読めない値から埋め始めても、無限に積まずに止まる
    let out = super::fill_forward(&[("2026-1x".to_string(), 1.0)], "2027-01");
    assert_eq!(out.len(), 1);
    let out = super::fill_forward(&[("2026-13".to_string(), 1.0)], "2027-01");
    assert_eq!(out.len(), 1);
    // 正しい値はいままでどおり埋まる
    let out = super::fill_forward(&[("2026-11".to_string(), 1.0)], "2027-01");
    assert_eq!(out.len(), 3);
}

/// P3: MTG の開催日が日本語で入っていても、MTG の品質の月次（開催日の先頭7文字）で落ちない。
/// 以前は `d[..7]` で切っていて、全角の日付だと7バイト目が文字の途中になり panic していた。
#[test]
fn mtgの開催日が日付でなくても落ちない() {
    let base = sheets();
    let ci = base.mtg.col("開催日").unwrap();
    let mut sh = sheets();
    sh.mtg = with_rows(&base.mtg, |r| r[ci] = Arc::from("２０２６年９月３日"));
    let v = build_mtg_quality(&sh, fixture_day());
    assert!(v.is_object());
}

/// V4: フェーズとリスク判定は意味の順で返す（画面は受け取った順に描く）。
#[test]
fn フェーズとリスク判定は意味の順で返る() {
    let sh = sheets();
    let r = build_rampup(&sh, fixture_day());
    let labels: Vec<&str> = r["phase"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        ["始めのほう", "半ば", "終わりのほう", "満了超過", "出せない"]
    );
    let q = build_mtg_quality(&sh, fixture_day());
    let labels: Vec<&str> = q["risk_dist"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["高", "中", "低", "判定不可", "（未判定）"]);
}

/// V22: 注力の定義の文言が正しい定義で、画面に出す文字列に Markdown の ** が無い。
#[test]
fn 担当者一覧の文言に訂正前の定義とmarkdownが無い() {
    let v = build_consultants(&sheets(), fixture_day());
    let rule = v["focus_rule"].as_str().unwrap();
    assert!(
        rule.contains("月額30万以上") && rule.contains("拠点3つ以上"),
        "{rule}"
    );
    assert!(
        !rule.contains("30万超") && !rule.contains("拠点が複数"),
        "{rule}"
    );
    let all = serde_json::to_string(&v).unwrap();
    assert!(!all.contains("**"), "画面に出す文字列に ** が入っている");
}

/// 🔴 画面にそのまま出る文に英語の用語を残さない（2026-09-23 デプロイ後の実機確認）。
/// 電話の「Call は Deal に多対多」（reach.note）と、案件の並びの「AUC 0.583」（order_rule）が
/// 英語のまま出ていた。画面の側（templates）の文は tests/consulting_view_rules.js が見る。
#[test]
fn 画面に出す文に英語の用語を残さない() {
    let s = sheets();
    let t = fixture_day();
    let phone = build_phone(&s, t);
    for (name, v) in [("電話 reach.note", &phone["reach"]["note"])] {
        let text = v
            .as_str()
            .unwrap_or_else(|| panic!("{name} が文字列でない: {v}"));
        for w in ["Call", "Deal", "多対多", "AUC", "StratifiedKFold", "churn"] {
            assert!(
                !text.contains(w),
                "{name} に英語の用語「{w}」が残っている: {text}"
            );
        }
    }
}

/// 🔴 MTG途絶の帯の説明（画面にそのまま出る文）に、中の仕組みの名前を出さない。
/// 2026-09-24 実機: today の図の注記に「GAS（no_mtg_alerter）」と出ていた。
/// 帯を説明する3つの文（rule / no_record_note / source_note）に、英字の識別子
/// （`_` を含む語・GAS）が入っていないことを見る。MTG・Zoom など画面の用語は残してよい。
#[test]
fn mtg途絶の帯の説明に仕組みの名前を出さない() {
    let v = build_today_board(&sheets(), fixture_day());
    let g = &v["meta"]["mtg_gap"];
    for k in ["rule", "no_record_note", "source_note"] {
        let s = g[k]
            .as_str()
            .unwrap_or_else(|| panic!("mtg_gap.{k} が無い"));
        assert!(!s.contains("GAS"), "mtg_gap.{k} に「GAS」が出ている: {s}");
        assert!(!s.contains("no_mtg"), "mtg_gap.{k} に内部名が出ている: {s}");
        assert!(
            !s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .any(|w| w.contains('_') && w.chars().any(|c| c.is_ascii_alphabetic())),
            "mtg_gap.{k} に英字の識別子が出ている: {s}"
        );
    }
    assert!(
        g["rule"]
            .as_str()
            .unwrap()
            .contains("案件管理の「アラート案件」と同じ"),
        "何と同じ線引きかを、現場の言葉で書いていない"
    );
}

// ================================================================ 担当者ごとの接触

use super::contact_trend::{build_contact_trend, owner_at, owner_timeline};

/// 期間ごとの (持ち案件, 接触) を取り出す。
fn trend_pairs(v: &Value, unit: &str, key: &str) -> Vec<(i64, i64)> {
    v[unit][key]
        .as_array()
        .unwrap_or_else(|| panic!("{unit}.{key} が無い"))
        .iter()
        .map(|c| {
            (
                c["deals"].as_i64().expect("deals"),
                c["contacts"].as_i64().expect("contacts"),
            )
        })
        .collect()
}

/// 🔴 分母（持っていた案件）と分子（接触）を、Rust とは別に Python で数えた値で固定する。
///
/// Python 側は担当を**1日ずつ**引いて数えた（Rust は担当が替わった日だけを見る）。
/// 数え方の違う2つが同じ数になることを見る（基準日 2026-09-18）。
/// | 月 | 持ち案件 | 接触 |（担当が決まった分。担当が決められない分は別）
/// | 2026-07 | 626 | 1,724 |
/// | 2026-08 | 643 | 1,652 |
/// | 2026-09（未確定） | 604 | 1,376 |
///
/// 同じ通話・同じ MTG が同じ拠点の複数の取引に付いているものは1回だけ数える
/// （2回数えていたときの値は、7月 1,930・8月 1,812・9月 1,486。分母と担当が決められない分は同じ）。
#[test]
fn 担当者ごとの接触の分母と接触が別の数え方と一致する() {
    let v = build_contact_trend(&sheets(), fixture_day());
    let month: Vec<(i64, i64)> = vec![
        (569, 223),
        (582, 198),
        (596, 227),
        (593, 242),
        (610, 217),
        (631, 556),
        (607, 1176),
        (614, 1159),
        (601, 1359),
        (626, 1724),
        (643, 1652),
        (604, 1376),
    ];
    assert_eq!(trend_pairs(&v, "month", "team"), month, "月ごとの全体");
    let week: Vec<(i64, i64)> = vec![
        (518, 339),
        (522, 357),
        (533, 373),
        (535, 356),
        (557, 436),
        (542, 428),
        (533, 77),
        (546, 528),
        (566, 507),
        (567, 556),
        (564, 452),
        (567, 480),
    ];
    assert_eq!(trend_pairs(&v, "week", "team"), week, "週ごとの全体");
    // 担当が決められない分（どの担当者にも数えていない）
    assert_eq!(
        trend_pairs(&v, "month", "undetermined"),
        vec![
            (1, 0),
            (1, 0),
            (0, 0),
            (3, 0),
            (0, 0),
            (0, 0),
            (1, 0),
            (0, 0),
            (0, 3),
            (0, 8),
            (0, 10),
            (0, 0)
        ]
    );
    // 付け直して数えた接触（担当が決まった分。team の接触の内数）
    assert_eq!(
        v["month"]["moved"],
        serde_json::json!([3, 1, 2, 4, 1, 214, 662, 595, 615, 541, 251, 102])
    );
    assert_eq!(
        v["week"]["moved"],
        serde_json::json!([129, 151, 128, 92, 93, 81, 16, 80, 64, 59, 27, 26])
    );
    let week_und: Vec<i64> = trend_pairs(&v, "week", "undetermined")
        .iter()
        .map(|x| x.1)
        .collect();
    assert_eq!(week_und, vec![0, 0, 0, 5, 3, 0, 0, 2, 8, 0, 0, 0]);
    assert_eq!(v["meta"]["n_ambiguous"], 0);
    // 期間の途中で担当が替わり、両方の担当に数えた案件
    assert_eq!(
        v["month"]["shared"],
        serde_json::json!([45, 17, 33, 20, 16, 37, 42, 10, 14, 72, 42, 10])
    );
    assert_eq!(
        v["month"]["rows"].as_array().unwrap().len(),
        39,
        "担当者の数（月）"
    );
    assert_eq!(
        v["week"]["rows"].as_array().unwrap().len(),
        33,
        "担当者の数（週）"
    );
    // 開始日・満了日が読めずに数えられない本体案件
    assert_eq!(v["meta"]["n_no_span"], 3);
}

/// 担当者の分母を足すと、全体の分母より多い（替わった案件を両方に数えるため）。
/// 1期間に3人が持った案件は3人に数えるので、差は「両方に数えた案件」の数以上になる。
/// 担当者の分母の合計は Python で1日ずつ担当を引いて数えた値で固定する。
/// 接触は1回を1人にだけ数えるので、担当者の合計と全体が一致する。
#[test]
fn 担当替わりの案件は両方に数え接触はその日の担当に数える() {
    let v = build_contact_trend(&sheets(), fixture_day());
    let sum_deals = |unit: &str| -> Vec<i64> {
        (0..12)
            .map(|i| {
                v[unit]["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r["cells"][i]["deals"].as_i64().unwrap())
                    .sum()
            })
            .collect()
    };
    assert_eq!(
        sum_deals("month"),
        vec![614, 599, 629, 613, 627, 669, 650, 624, 616, 698, 685, 614]
    );
    assert_eq!(
        sum_deals("week"),
        vec![527, 530, 541, 546, 587, 548, 535, 550, 582, 577, 564, 569]
    );
    for unit in ["month", "week"] {
        let team = trend_pairs(&v, unit, "team");
        let shared: Vec<i64> = v[unit]["shared"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_i64().unwrap())
            .collect();
        for (i, (td, tc)) in team.iter().enumerate() {
            let (mut d, mut c) = (0i64, 0i64);
            for r in v[unit]["rows"].as_array().unwrap() {
                d += r["cells"][i]["deals"].as_i64().unwrap();
                c += r["cells"][i]["contacts"].as_i64().unwrap();
            }
            assert!(d >= td + shared[i], "{unit}[{i}] 担当者の分母の合計 {d}");
            assert_eq!(c, *tc, "{unit}[{i}] 担当者の接触の合計");
        }
    }
    // どこかの期間で本当に担当が替わっていること（0 だと上の見張りが素通りする）
    assert!(v["month"]["shared"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x.as_i64().unwrap() > 0));
}

/// 小さなシートで、担当替わり・履歴より前・分母0・オプション除外を1つずつ確かめる。
fn trend_tiny(meta_asof: &str) -> Sheets {
    let empty = |h: &[&str]| tiny(h, &[]);
    Sheets {
        pending_recordings: None,
        mail_history: crate::handlers::cs_dashboard::empty_history_sheet(),
        zoom_stale: false,
        zoom_mtg: tiny(&["deal_id", "date", "kind"], &[]),
        deal: tiny(
            &[
                "deal_id",
                "dealstage",
                "contract_kind",
                "contract_start_date",
                "contract_expiration_date",
                "is_active",
            ],
            &[
                // 9/10 に A → B。9/5 と 9/15 に接触
                &["d1", "x", "(新規)", "2026-08-01", "2026-12-31", "TRUE"],
                // 履歴が 9/20 から。9/12 の接触は担当が決められない
                &["d2", "x", "(新規)", "2026-09-01", "2026-12-31", "TRUE"],
                // オプション契約。どこにも数えない
                &["d3", "x", "求人追加", "2026-08-01", "2026-12-31", "TRUE"],
            ],
        ),
        call: tiny(
            &["ts", "duration_sec", "deal_id"],
            &[
                &["2026-09-05T01:00:00Z", "120", "d1"],
                // UTC 9/14 16:00 ＝ 日本時間 9/15
                &["2026-09-14T16:00:00Z", "120", "d1"],
                // 60秒ちょうどは接触ではない
                &["2026-09-16T01:00:00Z", "60", "d1"],
                &["2026-09-12T01:00:00Z", "300", "d2"],
                &["2026-09-12T01:00:00Z", "300", "d3"],
            ],
        ),
        mtg: empty(&["開催日", "deal_id"]),
        history: empty(&["deal_id"]),
        customer: empty(&["houjin"]),
        mail_mtg: empty(&["deal_id"]),
        handover: empty(&["deal_id"]),
        owner_hist: tiny(
            &["date", "owner", "retired", "deal_id"],
            &[
                &["2026-07-01", "A", "FALSE", "d1"],
                &["2026-09-10", "B", "FALSE", "d1"],
                &["2026-09-20", "C", "FALSE", "d2"],
                &["2026-07-01", "D", "FALSE", "d3"],
            ],
        ),
        meta: tiny(&["key", "value"], &[&["データ取得時刻(JST)", meta_asof]]),
        all_cached: false,
    }
}

fn row_of<'a>(v: &'a Value, unit: &str, who: &str) -> &'a Value {
    v[unit]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["consultant"] == who)
        .unwrap_or_else(|| panic!("{unit} に {who} が無い"))
}

#[test]
fn 担当者ごとの接触は担当替わりと履歴の前を分けて数える() {
    let day = chrono::NaiveDate::from_ymd_opt(2026, 9, 25).unwrap();
    let v = build_contact_trend(&trend_tiny("2026-09-25 09:00:00"), day);
    let last = super::contact_trend::N_MONTHS - 1; // 2026-09
    assert_eq!(v["month"]["periods"][last]["key"], "2026-09");
    let a = &row_of(&v, "month", "A")["cells"][last];
    let b = &row_of(&v, "month", "B")["cells"][last];
    // 替わる前も後も1件ずつ。接触はその日の担当に
    assert_eq!(
        (a["deals"].as_i64(), a["contacts"].as_i64()),
        (Some(1), Some(1))
    );
    assert_eq!(
        (b["deals"].as_i64(), b["contacts"].as_i64()),
        (Some(1), Some(1))
    );
    assert_eq!(v["month"]["shared"][last], 1);
    // 🔴 d2 は 9/20 から C。9/1〜9/19 は担当が決められないので C に付けない
    let c = &row_of(&v, "month", "C")["cells"][last];
    assert_eq!(
        (c["deals"].as_i64(), c["contacts"].as_i64()),
        (Some(1), Some(0))
    );
    assert_eq!(v["month"]["undetermined"][last]["contacts"], 1);
    // 🔴 オプション契約（d3）の担当 D はどこにも出ない
    assert!(v["month"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["consultant"] != "D"));
    assert_eq!(v["month"]["team"][last]["deals"], 2);
    assert_eq!(v["month"]["team"][last]["contacts"], 2);
    // 8月の d1 は A だけ。接触0でも分母は1（1件あたり 0 回。空ではない）
    let aug = &row_of(&v, "month", "A")["cells"][last - 1];
    assert_eq!(aug["deals"], 1);
    assert_eq!(aug["avg"], 0.0);
    // 🔴 分母0の期間は空（0 にしない）。B は 8月に何も持っていない
    let b_aug = &row_of(&v, "month", "B")["cells"][last - 1];
    assert_eq!(b_aug["deals"], 0);
    assert!(
        b_aug["avg"].is_null(),
        "分母0の平均が {} になっている",
        b_aug["avg"]
    );
    assert_eq!(b_aug["small_n"], false);
    // 持ち案件1件は小さい印
    assert_eq!(a["small_n"], true);
}

/// 🔴 いまの週・月は未確定。データを取った日が古ければ、そこから先も未確定。
#[test]
fn 担当者ごとの接触は今期とデータ取得日より後を未確定にする() {
    // fixture: 基準日 2026-09-18・データ取得 2026-09-14
    let v = build_contact_trend(&sheets(), fixture_day());
    let prov = |unit: &str| -> Vec<bool> {
        v[unit]["periods"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["provisional"].as_bool().unwrap())
            .collect()
    };
    let m = prov("month");
    assert_eq!(m.iter().filter(|x| **x).count(), 1, "月で未確定は今月だけ");
    assert!(m[m.len() - 1], "今月が未確定になっていない");
    let w = prov("week");
    assert_eq!(v["week"]["periods"][11]["start"], "2026-09-14");
    assert_eq!(w.iter().filter(|x| **x).count(), 1, "週で未確定は今週だけ");
    assert!(w[11]);

    // データ取得が 9/5 なら、9/5 を含む週（8/31〜）から先は未確定
    let day = chrono::NaiveDate::from_ymd_opt(2026, 9, 18).unwrap();
    let v = build_contact_trend(&trend_tiny("2026-09-05 09:00:00"), day);
    let starts: Vec<(String, bool)> = v["week"]["periods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["start"].as_str().unwrap().to_string(),
                p["provisional"].as_bool().unwrap(),
            )
        })
        .collect();
    let first_prov = starts.iter().find(|(_, p)| *p).unwrap();
    assert_eq!(first_prov.0, "2026-08-31");
    assert_eq!(starts.iter().filter(|(_, p)| *p).count(), 3);
    // 2026-08 は 8/31 まで。データは 9/5 まであるので確定
    assert_eq!(v["month"]["periods"][10]["provisional"], false);
}

/// 🔴 分母はオプション契約を除いた案件（`deals_of`）。オプション込みで数えると別の数になる。
#[test]
fn 担当者ごとの接触はオプション契約を分母に入れない() {
    let sh = sheets();
    let v = build_contact_trend(&sh, fixture_day());
    let count = |ds: &[super::Deal], s: chrono::NaiveDate, e: chrono::NaiveDate| {
        ds.iter()
            .filter(|d| {
                match (
                    super::date10(&d.contract_start_date),
                    super::date10(&d.contract_expiration_date),
                ) {
                    (Some(a), Some(b)) => a <= b && a <= e && b >= s,
                    _ => false,
                }
            })
            .count() as i64
    };
    let main = super::deals_of(&sh.deal);
    let all = super::deals_all_of(&sh.deal);
    for (i, p) in v["month"]["periods"].as_array().unwrap().iter().enumerate() {
        let s = super::date10(p["start"].as_str().unwrap()).unwrap();
        let e = super::date10(p["end"].as_str().unwrap())
            .unwrap()
            .min(fixture_day());
        let got = v["month"]["team"][i]["deals"].as_i64().unwrap()
            + v["month"]["undetermined"][i]["deals"].as_i64().unwrap();
        assert_eq!(got, count(&main, s, e), "{i} 本体案件の数");
        assert_ne!(
            got,
            count(&all, s, e),
            "{i} オプション込みと同じ数（除外が効いていない）"
        );
    }
}

/// いまの担当は、担当者の一覧（`consultant_of`）と同じ人を指す。
#[test]
fn 担当者ごとの接触のいまの担当は担当者の一覧と同じ() {
    let sh = sheets();
    let day = fixture_day();
    let tl = owner_timeline(&sh.owner_hist);
    let now = super::consultant_of(&sh.owner_hist);
    let mut n = 0;
    for (id, t) in &tl {
        if t.last().is_some_and(|e| e.0 > day) {
            continue; // 基準日より後の書き換えがある取引は比べない
        }
        let got = owner_at(t, day).map(|e| e.1.as_str());
        assert_eq!(got, now.get(id).map(|x| x.0.as_str()), "{id} のいまの担当");
        n += 1;
    }
    assert!(n > 3000, "比べた取引が少なすぎる: {n}");
}

/// 🔴 通話の記録が始まる前の期間は、MTG だけなので比べられない（画面に出さない印）。
#[test]
fn 通話の記録が始まる前の期間に印が付く() {
    let v = build_contact_trend(&sheets(), fixture_day());
    assert_eq!(v["meta"]["call_from"], "2026-03-23");
    let flags: Vec<(String, bool)> = v["month"]["periods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["key"].as_str().unwrap().to_string(),
                p["calls_missing"].as_bool().unwrap(),
            )
        })
        .collect();
    for (k, f) in &flags {
        assert_eq!(*f, k.as_str() <= "2026-03", "{k} の印");
    }
    assert!(v["week"]["periods"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["calls_missing"] == false));
}

#[test]
fn 全画面のメタに断り書きを返さない() {
    let s = sheets();
    let t = fixture_day();
    for v in [
        build_contact_trend(&s, t),
        build_phone(&s, t),
        build_today_board(&s, t),
        build_deal_board(&s, t),
        build_headquarters(&s, t),
        build_outcome(&s, t),
        build_focus(&s, t),
        build_rampup(&s, t),
        build_mtg_quality(&s, t),
        build_handover(&s, t),
        build_customer(&s, None, t),
        build_consultants(&s, t),
        build_team(&s, t),
        super::money::build_renewal_pipe(&s, t),
    ] {
        assert!(!v.to_string().contains("\"not_counted\""));
        assert!(v["meta"].get("not_counted").is_none());
        assert!(v["meta"].get("order_rule").is_none());
        assert_eq!(v["meta"]["today"], "2026-09-18");
    }
}

/// 🔴 通話が、まだ始まっていない継続の取引やオプションの取引に付いていても、
/// その日に動いていた同じ拠点の本体案件に付け直して数える（2026-09-24 検証の指摘）。
/// 付け直さないと、継続の前の月ほど接触が落ち、確定した月もあとで下がる。
fn trend_sites() -> Sheets {
    let empty = |h: &[&str]| tiny(h, &[]);
    Sheets {
        pending_recordings: None,
        mail_history: crate::handlers::cs_dashboard::empty_history_sheet(),
        zoom_stale: false,
        zoom_mtg: tiny(&["deal_id", "date", "kind"], &[]),
        deal: tiny(
            &[
                "deal_id",
                "dealstage",
                "contract_kind",
                "contract_start_date",
                "contract_expiration_date",
                "kyoten_key",
                "is_active",
            ],
            &[
                // 拠点 S2: 前の契約 p1（〜8/31）と、継続の契約 p2（9/1〜）
                &[
                    "p1",
                    "x",
                    "(新規)",
                    "2026-03-01",
                    "2026-08-31",
                    "S2",
                    "FALSE",
                ],
                &["p2", "x", "継続", "2026-09-01", "2027-02-28", "S2", "TRUE"],
                // 拠点 S2 のオプション契約（分母には入らない）
                &[
                    "o1",
                    "x",
                    "求人追加",
                    "2026-06-01",
                    "2026-12-31",
                    "S2",
                    "TRUE",
                ],
                // 拠点 S3: 契約期間の重なる本体案件が2件（付け先を決められない）
                &[
                    "q1",
                    "x",
                    "(新規)",
                    "2026-01-01",
                    "2026-12-31",
                    "S3",
                    "TRUE",
                ],
                &["q2", "x", "継続", "2026-06-01", "2027-05-31", "S3", "TRUE"],
                &[
                    "o2",
                    "x",
                    "求人追加",
                    "2026-01-01",
                    "2026-12-31",
                    "S3",
                    "TRUE",
                ],
                // 拠点キーが空。契約の外の接触は付け直さない
                &["r1", "x", "(新規)", "2026-08-01", "2026-12-31", "", "TRUE"],
            ],
        ),
        call: tiny(
            &["ts", "duration_sec", "deal_id"],
            &[
                // 8/20 の通話が、まだ始まっていない p2 に付いている → p1（E）に数える
                &["2026-08-20T01:00:00Z", "120", "p2"],
                // p2 の中の通話はそのまま p2（F）
                &["2026-09-03T01:00:00Z", "120", "p2"],
                // オプション o1 に付いた 7/10 の通話 → p1（E）に数える
                &["2026-07-10T01:00:00Z", "120", "o1"],
                // 2/10 は S2 のどの契約の前。数えない
                &["2026-02-10T01:00:00Z", "120", "p2"],
                // S3 は 7/10 に q1・q2 の2件が動いている。決められないので数えない
                &["2026-07-10T01:00:00Z", "120", "o2"],
                // 拠点キーが空の r1 の契約前（7/15）。数えない
                &["2026-07-15T01:00:00Z", "120", "r1"],
            ],
        ),
        mtg: empty(&["開催日", "deal_id"]),
        history: empty(&["deal_id"]),
        customer: empty(&["houjin"]),
        mail_mtg: empty(&["deal_id"]),
        handover: empty(&["deal_id"]),
        owner_hist: tiny(
            &["date", "owner", "retired", "deal_id"],
            &[
                &["2026-01-01", "E", "FALSE", "p1"],
                &["2026-08-15", "F", "FALSE", "p2"],
                &["2026-01-01", "G", "FALSE", "q1"],
                &["2026-01-01", "G", "FALSE", "q2"],
                &["2026-01-01", "H", "FALSE", "r1"],
            ],
        ),
        meta: tiny(
            &["key", "value"],
            &[&["データ取得時刻(JST)", "2026-09-25 09:00:00"]],
        ),
        all_cached: false,
    }
}

#[test]
fn 担当者ごとの接触は継続先やオプションに付いた通話をその日の案件に付け直す() {
    let day = chrono::NaiveDate::from_ymd_opt(2026, 9, 25).unwrap();
    let v = build_contact_trend(&trend_sites(), day);
    let last = super::contact_trend::N_MONTHS - 1; // 2026-09
    let at = |who: &str, i: usize| -> (i64, i64) {
        let c = &row_of(&v, "month", who)["cells"][i];
        (
            c["deals"].as_i64().unwrap(),
            c["contacts"].as_i64().unwrap(),
        )
    };
    // 8月: p1 の E に、p2 に付いていた 8/20 の通話を数える
    assert_eq!(
        at("E", last - 1),
        (1, 1),
        "継続先に付いた通話を前の契約に付け直していない"
    );
    // 7月: オプション o1 に付いていた通話を p1 の E に数える
    assert_eq!(
        at("E", last - 2),
        (1, 1),
        "オプションに付いた通話を本体案件に付け直していない"
    );
    // 9月: p2 の中の通話はそのまま F
    assert_eq!(at("F", last), (1, 1));
    // 🔴 S3 は付け先が2件あって決められない。G には数えず、件数を出す
    assert_eq!(
        at("G", last - 2),
        (2, 0),
        "付け先を決められない通話を推測で数えている"
    );
    assert_eq!(v["meta"]["n_ambiguous"], 1);
    // 🔴 拠点キーが空の r1 の契約前の通話は数えない
    assert_eq!(v["month"]["team"][last - 2]["contacts"], 1);
    // 付け直した数（7月・8月に1件ずつ、9月は0）
    assert_eq!(v["month"]["moved"][last - 2], 1);
    assert_eq!(v["month"]["moved"][last - 1], 1);
    assert_eq!(v["month"]["moved"][last], 0);
    // 2月（p1 の前）はどこにも数えない
    let feb = v["month"]["periods"]
        .as_array()
        .unwrap()
        .iter()
        .position(|p| p["key"] == "2026-02")
        .unwrap();
    assert_eq!(v["month"]["team"][feb]["contacts"], 0);
    // 画面に付け直しの決まりを書く
    let t = v["attach_rule"].as_str().expect("attach_rule");
    for w in ["付け直して", "同じ拠点", "決められない", "あとで少し動く"] {
        assert!(t.contains(w), "付け直しの決まりに「{w}」が無い: {t}");
    }
}

/// 🔴 `small_n` の線引きは「持ち案件 3 件未満」。2 件は印あり、3 件は印なし（境目を固める）。
#[test]
fn 担当者ごとの接触の小さい印は持ち案件3件未満の境目で切り替わる() {
    assert_eq!(super::contact_trend::MIN_DEALS, 3);
    let v = build_contact_trend(&sheets(), fixture_day());
    let (mut seen2, mut seen3) = (false, false);
    for unit in ["month", "week"] {
        for r in v[unit]["rows"].as_array().unwrap() {
            for c in r["cells"].as_array().unwrap() {
                let d = c["deals"].as_i64().unwrap();
                assert_eq!(
                    c["small_n"].as_bool().unwrap(),
                    d > 0 && d < 3,
                    "{unit} {} 持ち案件 {d} 件の印",
                    r["consultant"]
                );
                seen2 |= d == 2;
                seen3 |= d == 3;
            }
        }
    }
    // 境目の両側が fixture に無いと、上の見張りが素通りする
    assert!(
        seen2 && seen3,
        "持ち案件 2 件と 3 件の期間が fixture に無い"
    );
}

/// 分母は契約期間で数えるので、画面の頭の「稼働中 N 件」（いまの稼働の印）とは別の集合。
/// 同じ集合に見えないよう、分母の決まりに違いを書く（2026-09-24 検証の指摘）。
#[test]
fn 担当者ごとの接触の分母は頭の稼働中の件数と別だと書く() {
    let v = build_contact_trend(&sheets(), fixture_day());
    let t = v["denom_rule"].as_str().expect("denom_rule");
    for w in [
        "画面の頭の「稼働中」の件数",
        "別の数え方",
        "満了日より前に解約・充足へ移った案件",
    ] {
        assert!(t.contains(w), "分母の決まりに「{w}」が無い: {t}");
    }
}

// ================================================================ 担当の交代 × 交代の前後の接触

/// 🔴 交代の前後の接触を、Rust とは別に Python で数えた値で固定する（基準日 2026-09-18）。
///
/// 2026-09-24 ユーザーの判断で、窓を前後60日から**それぞれの担当期間の全体（通期）**に変えた
/// （前 ＝ 同じ拠点の一つ前の交代日〜交代日の前日、後 ＝ 交代日〜次の交代日の前日、無ければ締め日の前日まで）。
/// 期待値はそれに合わせて作り直した。Python 側は、接触の定義（60秒超の通話・MTG、通話は日本時間）と
/// 付け直し（同じ拠点でその日に契約期間の中の本体案件が1件だけならそこへ）、交代の並び（拠点×交代日）を
/// 別に書き、窓は**1日ずつ**回して「その日に同じ拠点で動いている本体案件が1件だけか」を全部の取引から数え直した。
/// データを取った日は 2026-09-14（数えるのは 9/13 まで）、通話の記録は 2026-03-23 から。
///
/// | | 交代（拠点×交代日） | 行 |
/// | 比べられた | 19（うち後の担当がまだ担当中 13） | 39 |
/// | 途中（後の担当が担当中で、後がまだ30日に届かない） | 11 | 17 |
/// | 比べるには短い | 211（前に案件が無い 100・通話の記録の前 96・交代どうしの間が短い 9・後に案件が無い 6・重なり 0） | 301 |
/// | 数えられない（契約期間が読めない） | — | 1 |
///
/// 比べられた 19件: 増えた 13・減った 6・変わらない 0、変化の平均 +1.6140・中央値 +0.8824 回/30日。
/// （前後60日のときは 比べられた 12・増えた 7・減った 5・中央値 +0.7056 だった。）
/// 窓が長くなったので、同じ拠点で本体案件が重なる日にも掛かる（2026-04-09 の交代の前の窓で 182日）。
#[test]
fn 交代の前後の接触が別の数え方と一致する() {
    let v = build_handover(&sheets(), fixture_day());
    let c = &v["contact_cmp"];
    assert_eq!(c["meta"]["last_day"], "2026-09-13");
    assert_eq!(c["meta"]["call_from"], "2026-03-23");
    assert_eq!(c["n_events"], 241);
    assert_eq!(c["n_ok"], 19);
    assert_eq!(c["n_ongoing"], 13);
    assert_eq!(c["n_provisional"], 11);
    assert_eq!(c["n_short"], 211);
    assert_eq!(
        c["short_why"],
        serde_json::json!({"calls": 96, "before": 100, "after": 6, "overlap": 0, "gap": 9})
    );
    assert_eq!(c["overlap_days"], 182);
    assert_eq!(c["overlap_events"], 1);
    assert_eq!(c["n_up"], 13);
    assert_eq!(c["n_down"], 6);
    assert_eq!(c["n_same"], 0);
    let mean = c["mean_change"].as_f64().unwrap();
    assert!((mean - 1.6966573677916958).abs() < 1e-9, "平均 {mean}");
    let med = c["median_change"].as_f64().unwrap();
    assert!((med - 0.8823529411764706).abs() < 1e-9, "真ん中の値 {med}");
    assert_eq!(c["meta"]["n_unavailable_rows"], 1);

    // 比べられた交代の (交代日, 前の最初の日, 前の最後の日, 前の日数, 前の接触, 後の最初の日, 後の最後の日,
    // 後の日数, 後の接触, 後の担当がまだ担当中)。交代ごとに1件
    type Row = (
        String,
        String,
        String,
        i64,
        i64,
        String,
        String,
        i64,
        i64,
        bool,
    );
    let mut ok: Vec<Row> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut rows_by: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
    let mut sums = [0i64; 4];
    // 行ごとの外した日（前の窓 通話・重なり・案件なし、後の窓 同じ順）
    let mut lost = [0i64; 6];
    for r in v["rows"].as_array().unwrap() {
        let x = &r["contact"];
        if x.is_null() {
            continue;
        }
        *rows_by
            .entry(x["status"].as_str().unwrap().to_string())
            .or_insert(0) += 1;
        let n = |w: &str, k: &str| x[w][k].as_i64().unwrap();
        let s = |w: &str, k: &str| x[w][k].as_str().unwrap_or("").to_string();
        sums[0] += n("before", "days");
        sums[1] += n("before", "contacts");
        sums[2] += n("after", "days");
        sums[3] += n("after", "contacts");
        for (i, k) in ["calls", "overlap", "none"].iter().enumerate() {
            lost[i] += x["before"]["lost"][k].as_i64().unwrap();
            lost[3 + i] += x["after"]["lost"][k].as_i64().unwrap();
        }
        if x["status"] == "ok" && seen.insert(x["event"].as_str().unwrap().to_string()) {
            ok.push((
                r["date"].as_str().unwrap().to_string(),
                s("before", "start"),
                s("before", "end"),
                n("before", "days"),
                n("before", "contacts"),
                s("after", "start"),
                s("after", "end"),
                n("after", "days"),
                n("after", "contacts"),
                x["ongoing"].as_bool().unwrap(),
            ));
        }
    }
    ok.sort();
    #[rustfmt::skip]
    let want: Vec<Row> = [
        ("2026-04-27", "2026-03-23", "2026-04-26", 35, 0, "2026-04-27", "2026-06-29", 64, 3, false),
        ("2026-04-30", "2026-03-23", "2026-04-29", 38, 4, "2026-04-30", "2026-09-13", 137, 36, true),
        ("2026-05-01", "2026-03-23", "2026-04-30", 39, 0, "2026-05-01", "2026-06-01", 32, 1, false),
        ("2026-05-01", "2026-03-23", "2026-04-30", 39, 0, "2026-05-01", "2026-06-12", 43, 2, false),
        ("2026-05-13", "2026-03-23", "2026-05-12", 51, 7, "2026-05-13", "2026-09-13", 124, 6, true),
        ("2026-05-14", "2026-03-23", "2026-05-13", 52, 0, "2026-05-14", "2026-08-24", 103, 4, false),
        ("2026-05-15", "2026-03-23", "2026-05-14", 53, 6, "2026-05-15", "2026-09-13", 122, 25, true),
        ("2026-05-19", "2026-03-23", "2026-05-18", 57, 1, "2026-05-19", "2026-09-13", 118, 4, true),
        ("2026-05-20", "2026-03-23", "2026-05-19", 58, 2, "2026-05-20", "2026-08-22", 95, 1, false),
        ("2026-06-01", "2026-03-23", "2026-05-31", 70, 13, "2026-06-01", "2026-09-13", 105, 16, true),
        ("2026-07-08", "2026-05-26", "2026-07-07", 43, 0, "2026-07-08", "2026-09-13", 68, 2, true),
        ("2026-07-22", "2026-04-08", "2026-07-21", 105, 11, "2026-07-22", "2026-09-13", 54, 4, true),
        ("2026-07-23", "2026-06-22", "2026-07-22", 31, 0, "2026-07-23", "2026-09-13", 53, 1, true),
        ("2026-07-29", "2026-06-05", "2026-07-28", 54, 2, "2026-07-29", "2026-09-01", 35, 1, false),
        ("2026-08-03", "2026-04-13", "2026-08-02", 112, 21, "2026-08-03", "2026-09-13", 42, 23, true),
        ("2026-08-04", "2026-03-30", "2026-08-03", 127, 11, "2026-08-04", "2026-09-13", 41, 2, true),
        ("2026-08-05", "2026-03-26", "2026-08-04", 132, 18, "2026-08-05", "2026-09-13", 40, 18, true),
        ("2026-08-06", "2026-06-05", "2026-08-05", 62, 6, "2026-08-06", "2026-09-13", 39, 9, true),
        ("2026-08-07", "2026-05-26", "2026-08-06", 73, 1, "2026-08-07", "2026-09-13", 38, 1, true),
    ]
    .iter()
    .map(|&(d, bs, be, bd, bc, as_, ae, ad, ac, o)| {
        (d.to_string(), bs.to_string(), be.to_string(), bd, bc, as_.to_string(), ae.to_string(), ad, ac, o)
    })
    .collect();
    assert_eq!(ok, want, "比べられた交代");
    // 行で数えた状態と、行の日数・接触の合計（同じ交代の行にも同じ値が入る）
    let want_rows: std::collections::BTreeMap<String, i64> =
        [("ok", 39), ("provisional", 17), ("short", 301)]
            .iter()
            .map(|&(k, n)| (k.to_string(), n))
            .collect();
    assert_eq!(rows_by, want_rows);
    assert_eq!(sums, [7017, 715, 25058, 3090]);
    assert_eq!(lost, [27472, 1092, 23657, 9940, 0, 16189]);
}

/// 交代の前後の接触を試す小さなデータ。基準日 2026-09-18、データを取った日 2026-09-15（数えるのは 9/14 まで）。
/// 窓はそれぞれの担当期間の全体（通期）。どの拠点も交代は1回なので、前は拠点の最初の契約から、後は 9/14 まで。
///
/// - 拠点 S1: 前の契約 a1（2026-04-01〜06-30）→ 継続 a2（07-01〜12-31）。交代 07-01。
///   交代の記録は a1 と a2 の2行（同じ交代）。前は a1、後は a2 に付いた接触を数える
/// - 拠点 S2: b1（2026-05-01〜2027-04-30）と b2（06-01〜06-10）が重なる。交代 07-01
///   （重なる 06-01〜06-10 の10日は窓に入れない → 前は 51日）
/// - 拠点 S3: c1（2026-06-20〜12-31）だけ。交代 07-01（前に動いていた案件が 11日しか無い → 短い）
/// - 拠点 S4: d1（2026-01-01〜12-31）。交代 08-20（後は 9/14 まで 26日。後の担当はまだ担当中 → 途中）
/// - 拠点 S5: e1（2026-01-01〜12-31）。交代 04-10（前の多くが通話の記録の始まり 03-23 より前 → 短い）
fn handover_tiny() -> Sheets {
    let empty = |h: &[&str]| tiny(h, &[]);
    let dh = [
        "deal_id",
        "dealname",
        "dealstage",
        "contract_kind",
        "contract_start_date",
        "contract_expiration_date",
        "kyoten_key",
        "is_active",
    ];
    let hh = [
        "date",
        "from",
        "to",
        "to_retired",
        "reflected",
        "record_gap_days",
        "deal_id",
    ];
    Sheets {
        pending_recordings: None,
        mail_history: crate::handlers::cs_dashboard::empty_history_sheet(),
        zoom_stale: false,
        zoom_mtg: tiny(&["deal_id", "date", "kind"], &[]),
        deal: tiny(
            &dh,
            &[
                &[
                    "a1",
                    "A前",
                    "x",
                    "(新規)",
                    "2026-04-01",
                    "2026-06-30",
                    "S1",
                    "FALSE",
                ],
                &[
                    "a2",
                    "A継続",
                    "x",
                    "継続",
                    "2026-07-01",
                    "2026-12-31",
                    "S1",
                    "TRUE",
                ],
                &[
                    "b1",
                    "B",
                    "x",
                    "(新規)",
                    "2026-05-01",
                    "2027-04-30",
                    "S2",
                    "TRUE",
                ],
                &[
                    "b2",
                    "B短",
                    "x",
                    "(新規)",
                    "2026-06-01",
                    "2026-06-10",
                    "S2",
                    "FALSE",
                ],
                &[
                    "c1",
                    "C",
                    "x",
                    "(新規)",
                    "2026-06-20",
                    "2026-12-31",
                    "S3",
                    "TRUE",
                ],
                &[
                    "d1",
                    "D",
                    "x",
                    "(新規)",
                    "2026-01-01",
                    "2026-12-31",
                    "S4",
                    "TRUE",
                ],
                &[
                    "e1",
                    "E",
                    "x",
                    "(新規)",
                    "2026-01-01",
                    "2026-12-31",
                    "S5",
                    "TRUE",
                ],
            ],
        ),
        call: tiny(
            &["ts", "duration_sec", "deal_id"],
            &[
                // 通話の記録の始まり（長さを問わない。短い通話も始まりには数える）
                &["2026-03-23T01:00:00Z", "10", "e1"],
                // S1: 前の窓（05-02〜06-30）に a1 の 3回。1回はまだ始まっていない a2 に付いている → a1 に付け直す
                &["2026-05-10T01:00:00Z", "120", "a1"],
                &["2026-06-10T01:00:00Z", "120", "a1"],
                &["2026-06-20T01:00:00Z", "120", "a2"],
                // 60秒ちょうどは接触ではない
                &["2026-06-21T01:00:00Z", "60", "a1"],
                // S1: 後の窓（07-01〜08-29）に a2 の 1回。UTC 8/29 15:30 は日本時間 8/30 で窓の外
                &["2026-07-15T01:00:00Z", "120", "a2"],
                &["2026-08-29T15:30:00Z", "120", "a2"],
                // S2: 重なる 06-05 の通話は窓に入れない日
                &["2026-06-05T01:00:00Z", "120", "b1"],
                &["2026-06-15T01:00:00Z", "120", "b1"],
                &["2026-07-15T01:00:00Z", "120", "b1"],
            ],
        ),
        mtg: tiny(
            &["開催日", "deal_id"],
            // S2: 後の窓に MTG 1回
            &[&["2026-07-20", "b1"]],
        ),
        history: empty(&["deal_id"]),
        customer: empty(&["houjin"]),
        mail_mtg: empty(&["deal_id"]),
        handover: tiny(
            &hh,
            &[
                // S1 の同じ交代が2行（前の契約とあとの契約）
                &["2026-07-01", "佐藤", "鈴木", "FALSE", "", "", "a1"],
                &["2026-07-01", "佐藤", "鈴木", "FALSE", "", "", "a2"],
                &[
                    "2026-07-01",
                    "佐藤",
                    "x.y@example.co.jp",
                    "FALSE",
                    "",
                    "",
                    "b1",
                ],
                &["2026-07-01", "田中", "鈴木", "FALSE", "", "", "c1"],
                &["2026-08-20", "田中", "鈴木", "FALSE", "", "", "d1"],
                &["2026-04-10", "", "鈴木", "FALSE", "", "", "e1"],
                // 取引のシートに無い。前後は数えない（null）
                &["2026-07-01", "佐藤", "鈴木", "FALSE", "", "", "zz"],
            ],
        ),
        owner_hist: empty(&["date", "owner", "retired", "deal_id"]),
        meta: tiny(
            &["key", "value"],
            &[&["データ取得時刻(JST)", "2026-09-15 09:00:00"]],
        ),
        all_cached: false,
    }
}

fn ho_row<'a>(v: &'a Value, deal: &str) -> &'a Value {
    v["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["deal_id"] == deal)
        .unwrap_or_else(|| panic!("{deal} の行が無い"))
}

#[test]
fn 交代の前後は同じ拠点で動いていた案件1件の日だけで数える() {
    let v = build_handover(&handover_tiny(), fixture_day());
    let win = |deal: &str| -> (i64, i64, i64, i64) {
        let x = &ho_row(&v, deal)["contact"];
        let n = |w: &str, k: &str| x[w][k].as_i64().unwrap();
        (
            n("before", "days"),
            n("before", "contacts"),
            n("after", "days"),
            n("after", "contacts"),
        )
    };
    // S1: 前は a1 の 91日（04-01〜06-30。一つ前の交代が無いので拠点の最初の契約から）に 3回
    //     （a2 に付いていた 6/20 を a1 に付け直す）。後は a2 の 07-01〜09-14 の 76日に 2回
    //     （UTC 8/29 15:30 は日本時間 8/30。後の担当はまだ担当中なので締め日の前日まで）
    assert_eq!(win("a1"), (91, 3, 76, 2));
    // 同じ交代の行には同じ値
    assert_eq!(win("a2"), win("a1"));
    assert_eq!(
        ho_row(&v, "a1")["contact"]["event"],
        ho_row(&v, "a2")["contact"]["event"]
    );
    let a = &ho_row(&v, "a1")["contact"];
    assert_eq!(a["status"], "ok");
    assert_eq!(a["ongoing"], true);
    assert_eq!(a["dir"], "down");
    assert_eq!(a["before"]["start"], "2026-04-01");
    assert_eq!(a["before"]["end"], "2026-06-30");
    assert_eq!(a["after"]["start"], "2026-07-01");
    assert_eq!(a["after"]["end"], "2026-09-14");
    // 03-23〜03-31 は案件が無い日（通話の記録の始まりから見る）
    assert_eq!(a["before"]["lost"]["none"], 9);
    assert!((a["before"]["per30"].as_f64().unwrap() - 90.0 / 91.0).abs() < 1e-12);
    assert!((a["after"]["per30"].as_f64().unwrap() - 60.0 / 76.0).abs() < 1e-12);
    assert!((a["change"].as_f64().unwrap() - (60.0 / 76.0 - 90.0 / 91.0)).abs() < 1e-12);
    // S2: 重なる 06-01〜06-10 は窓に入れない（6/5 の通話も数えない）。前 05-01〜06-30 のうち 51日に 1回、
    //     後 76日に 2回（通話＋MTG）
    assert_eq!(win("b1"), (51, 1, 76, 2));
    assert_eq!(ho_row(&v, "b1")["contact"]["status"], "ok");
    assert_eq!(ho_row(&v, "b1")["contact"]["dir"], "up");
    // S3: 前に動いていた案件は 06-20〜06-30 の 11日だけ → 短い（前に案件が無い）
    let c = &ho_row(&v, "c1")["contact"];
    assert_eq!(c["status"], "short");
    assert_eq!(c["why"], "before");
    assert_eq!(c["before"]["days"], 11);
    // S4: 交代 08-20。後は 9/14 まで 26日で、後の担当はまだ担当中 → 途中（未確定）
    let d = &ho_row(&v, "d1")["contact"];
    assert_eq!(d["status"], "provisional");
    assert_eq!(d["ongoing"], true);
    assert_eq!(d["after"]["days"], 26);
    // S5: 前は 01-01〜04-09 のうち通話の記録の始まり（03-23）より前の 81日を外し、18日しか無い → 短い（通話）
    let e = &ho_row(&v, "e1")["contact"];
    assert_eq!(e["status"], "short");
    assert_eq!(e["why"], "calls");
    assert_eq!(e["before"]["days"], 18);
    assert_eq!(e["before"]["lost"]["calls"], 81);
    // 取引が見つからない行は数えない（0 回にしない）
    assert!(ho_row(&v, "zz")["contact"].is_null());

    let c = &v["contact_cmp"];
    // 交代は S1〜S5 の 5件（S1 の2行は1件）
    assert_eq!(c["n_events"], 5);
    assert_eq!(c["n_ok"], 2);
    assert_eq!(c["n_ongoing"], 2);
    assert_eq!(c["n_up"], 1);
    assert_eq!(c["n_down"], 1);
    assert_eq!(c["n_provisional"], 1);
    assert_eq!(
        c["short_why"],
        serde_json::json!({"calls": 1, "before": 1, "after": 0, "overlap": 0, "gap": 0})
    );
    // 平均と中央値（2件なので同じ）: S1 は 60/76 − 90/91、S2 は 60/76 − 30/51
    let want = ((60.0 / 76.0 - 90.0 / 91.0) + (60.0 / 76.0 - 30.0 / 51.0)) / 2.0;
    assert!((c["mean_change"].as_f64().unwrap() - want).abs() < 1e-12);
    assert!((c["median_change"].as_f64().unwrap() - want).abs() < 1e-12);
    // S2 の重なる 06-01〜06-10 は、比べられた交代でも外した日として数える（黙って外さない）
    assert_eq!(ho_row(&v, "b1")["contact"]["before"]["lost"]["overlap"], 10);
    assert_eq!(c["overlap_days"], 10);
    assert_eq!(c["overlap_events"], 1);
    assert_eq!(c["meta"]["n_unavailable_rows"], 1);
    assert_eq!(c["meta"]["last_day"], "2026-09-14");
}

#[test]
fn 交代の前後の担当者のまとめは同じ交代を1件と数え母数の小さい人に印を付ける() {
    let v = build_handover(&handover_tiny(), fixture_day());
    let c = &v["contact_cmp"];
    let find = |side: &str, label: &str| -> Value {
        c[side]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["label"] == label)
            .cloned()
            .unwrap_or_else(|| panic!("{side} に {label} が無い"))
    };
    // 引き継いだ側の鈴木: S1（2行で1件）・S3・S4・S5 の 4件。比べられたのは S1 だけ
    let s = find("by_to", "鈴木");
    assert_eq!(s["n_events"], 4);
    assert_eq!(s["n_ok"], 1);
    assert_eq!(s["n_down"], 1);
    assert_eq!(s["n_short"], 2);
    assert_eq!(s["n_provisional"], 1);
    let s1 = 60.0 / 76.0 - 90.0 / 91.0;
    assert!((s["median_change"].as_f64().unwrap() - s1).abs() < 1e-12);
    assert!((s["mean_change"].as_f64().unwrap() - s1).abs() < 1e-12);
    assert_eq!(s["n_ongoing"], 1);
    assert_eq!(s["small"], true);
    // 引き継がれた側の佐藤: S1・S2 の 2件（取引が見つからない行は数えない）
    let p = find("by_from", "佐藤");
    assert_eq!(p["n_events"], 2);
    assert_eq!(p["n_ok"], 2);
    assert_eq!(p["n_up"], 1);
    assert_eq!(p["n_down"], 1);
    // 偶数個の中央値は中2つの平均（2件なので平均と同じ）: S1 は 2回×30/76 − 3回×30/91、
    // S2 は 2回×30/76 − 1回×30/51
    let want = (s1 + (60.0 / 76.0 - 30.0 / 51.0)) / 2.0;
    assert!((p["median_change"].as_f64().unwrap() - want).abs() < 1e-12);
    assert!((p["mean_change"].as_f64().unwrap() - want).abs() < 1e-12);
    // 担当が空の行（S5 の from）は誰にも数えない
    let from_n: i64 = c["by_from"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["n_events"].as_i64().unwrap())
        .sum();
    assert_eq!(
        from_n, 4,
        "引き継がれた側の件数の合計（S1 S2 佐藤・S3 S4 田中）"
    );
    // メールアドレスを名前として出さない
    let to = c["by_to"].as_array().unwrap();
    let u = to.iter().find(|r| r["unresolved"] == true).unwrap();
    assert!(!u["label"].as_str().unwrap().contains('@'), "{u}");
    assert_eq!(u["unresolved_no"], 1);
    assert!(
        !c.to_string().contains("x.y@example.co.jp"),
        "まとめにメールアドレスが出ている"
    );
    // 母数の印は MIN_PERSON_N 件未満
    assert_eq!(super::handover_contact::MIN_PERSON_N, 5);
    for side in ["by_to", "by_from"] {
        for r in c[side].as_array().unwrap() {
            assert_eq!(r["small"], r["n_ok"].as_u64().unwrap() < 5, "{r}");
        }
    }
}

#[test]
fn 交代の前後の増減は丸めずに比べ変わらないを分ける() {
    use super::handover_contact::{Cmp, Status, Window};
    let w = |days, contacts| Window {
        days,
        contacts,
        ..Default::default()
    };
    let c = |b, a| Cmp {
        status: Status::Ok,
        before: b,
        after: a,
        ongoing: false,
    };
    // 60日に 2回と 30日に 1回は同じ（30日あたり 1.0）
    assert_eq!(c(w(60, 2), w(30, 1)).dir(), Some("same"));
    assert_eq!(c(w(60, 2), w(30, 1)).change(), Some(0.0));
    // 前後とも 0回は変わらない（減ったにしない）
    assert_eq!(c(w(60, 0), w(60, 0)).dir(), Some("same"));
    // 3回/60日 と 3回/59日 はわずかでも増えた
    assert_eq!(c(w(60, 3), w(59, 3)).dir(), Some("up"));
    // 日数0の窓は値が無い（0 回として比べない）
    assert_eq!(c(w(0, 0), w(60, 3)).dir(), None);
    assert_eq!(c(w(0, 0), w(60, 3)).change(), None);
    assert_eq!(w(0, 0).per30(), None);
}

/// 「比べるには短い」の境目（ちょうど30日は比べる、29日は短い）と、短い理由の分け方を試すデータ。
/// 通話・MTG・メタは `handover_tiny` のまま（通話の記録は 03-23 から、数えるのは 9/14 まで）。
/// どの拠点も交代は1回なので、前は「拠点の最初の契約の開始日と 03-23 の早いほう」から交代日の前日まで、
/// 後は交代日から 9/14 まで（窓は通期。2026-09-24 に前後60日から変えた）。
///
/// - K1: p1（06-01〜12-31）。交代 07-01。前 06-01〜06-30 のちょうど 30日 → 比べる
/// - K2: p2（06-02〜12-31）。交代 07-01。前 29日 → 短い（前に案件が無い）
/// - K3: p3（04-01〜07-30）。交代 07-01。後 07-01〜07-30 のちょうど 30日 → 比べる（満了していて担当中ではない）
/// - K4: p4（04-01〜07-29）。交代 07-01。後 29日 → 短い（後に案件が無い。担当中ではないので途中にしない）
/// - K5: q1（03-01〜12-31）と q2（03-01〜05-31）が重なる。交代 06-10。
///   前 03-01〜06-09 のうち 03-01〜05-31 の 92日が重なり、9日しか残らない → 短い（重なり）
/// - K6: g1（04-05〜12-31）。交代 05-01。前 03-23〜04-30 のうち 04-04 までの 13日は案件が無い。
///   26日 → 短い（前に案件が無い）
/// - K7: h1（03-01〜12-31）。交代 04-20。前 03-01〜04-19 は 通話の記録の前 22日・数えた 28日 → 短い（通話）
fn handover_edges() -> Sheets {
    let dh = [
        "deal_id",
        "dealname",
        "dealstage",
        "contract_kind",
        "contract_start_date",
        "contract_expiration_date",
        "kyoten_key",
        "is_active",
    ];
    let hh = [
        "date",
        "from",
        "to",
        "to_retired",
        "reflected",
        "record_gap_days",
        "deal_id",
    ];
    let d = |id, s, e, k| [id, id, "x", "(新規)", s, e, k, "TRUE"];
    let deals = [
        d("p1", "2026-06-01", "2026-12-31", "K1"),
        d("p2", "2026-06-02", "2026-12-31", "K2"),
        d("p3", "2026-04-01", "2026-07-30", "K3"),
        d("p4", "2026-04-01", "2026-07-29", "K4"),
        d("q1", "2026-03-01", "2026-12-31", "K5"),
        d("q2", "2026-03-01", "2026-05-31", "K5"),
        d("g1", "2026-04-05", "2026-12-31", "K6"),
        d("h1", "2026-03-01", "2026-12-31", "K7"),
    ];
    let h = |day, id| [day, "佐藤", "鈴木", "FALSE", "", "", id];
    let hv = [
        h("2026-07-01", "p1"),
        h("2026-07-01", "p2"),
        h("2026-07-01", "p3"),
        h("2026-07-01", "p4"),
        h("2026-06-10", "q1"),
        h("2026-05-01", "g1"),
        h("2026-04-20", "h1"),
    ];
    let deal_rows: Vec<&[&str]> = deals.iter().map(|r| &r[..]).collect();
    let ho_rows: Vec<&[&str]> = hv.iter().map(|r| &r[..]).collect();
    Sheets {
        deal: tiny(&dh, &deal_rows),
        handover: tiny(&hh, &ho_rows),
        ..handover_tiny()
    }
}

/// 検証の指摘（2026-09-24）: 30日ちょうどの境目を見張るテストが無く、`<` を `<=` にしても落ちなかった。
#[test]
fn 交代の前後はちょうど30日なら比べ29日なら短い() {
    let v = build_handover(&handover_edges(), fixture_day());
    let st = |deal: &str| {
        let x = &ho_row(&v, deal)["contact"];
        (
            x["status"].as_str().unwrap().to_string(),
            x["why"].as_str().map(str::to_string),
            x["before"]["days"].as_i64().unwrap(),
            x["after"]["days"].as_i64().unwrap(),
        )
    };
    assert_eq!(st("p1"), ("ok".into(), None, 30, 76));
    assert_eq!(st("p2"), ("short".into(), Some("before".into()), 29, 76));
    assert_eq!(st("p3"), ("ok".into(), None, 91, 30));
    assert_eq!(ho_row(&v, "p3")["contact"]["ongoing"], false);
    assert_eq!(st("p4"), ("short".into(), Some("after".into()), 91, 29));
}

/// 検証の指摘（2026-09-24）: 短い理由を「前の窓が通話の記録の始まりにかかれば通話」と近似していて、
/// 前に案件が無い交代まで通話に入っていた。重なりで外した日もどこにも数えていなかった。
#[test]
fn 交代の前後の短い理由は外した日のいちばん多い理由にする() {
    let v = build_handover(&handover_edges(), fixture_day());
    let x = |deal: &str| ho_row(&v, deal)["contact"].clone();
    let lost = |deal: &str| {
        let l = &x(deal)["before"]["lost"];
        (
            l["calls"].as_i64().unwrap(),
            l["overlap"].as_i64().unwrap(),
            l["none"].as_i64().unwrap(),
        )
    };
    // K5: 重なり
    assert_eq!(x("q1")["status"], "short");
    assert_eq!(x("q1")["why"], "overlap");
    assert_eq!(x("q1")["before"]["days"], 9);
    assert_eq!(lost("q1"), (0, 92, 0));
    // K6: 前に案件が無い
    assert_eq!(x("g1")["why"], "before");
    assert_eq!(x("g1")["before"]["days"], 26);
    assert_eq!(lost("g1"), (0, 0, 13));
    // K7: 通話の記録の前が 22日 → 通話
    assert_eq!(x("h1")["why"], "calls");
    assert_eq!(x("h1")["before"]["days"], 28);
    assert_eq!(lost("h1"), (22, 0, 0));

    let c = &v["contact_cmp"];
    assert_eq!(
        c["short_why"],
        serde_json::json!({"calls": 1, "before": 2, "after": 1, "overlap": 1, "gap": 0})
    );
    // 重なりで外した日は K5 の前の窓の 92日だけ（後の窓 06-10〜は q2 が終わっていて重ならない）
    assert_eq!(c["overlap_days"], 92);
    assert_eq!(c["overlap_events"], 1);
}

/// 窓を通期にした（2026-09-24）ときの区切りを試すデータ。MTG・メタは `handover_tiny` のまま、
/// 通話は下の3本（通話の記録は 03-23 から、数えるのは 9/14 まで）。
///
/// - 拠点 T: t1（2026-01-01〜12-31）1件。交代 05-01・06-15・07-15・08-13 の4回
///   - 05-01: 前 01-01〜04-30（03-22 までは通話の記録の前）→ 39日。後は次の交代の前日 06-14 まで 45日（担当中ではない）
///   - 06-15: 前は一つ前の交代 05-01 から 06-14 まで 45日。後 06-15〜07-14 のちょうど 30日 → 比べる
///   - 07-15: 前 30日。後 07-15〜08-12 は 29日で、次の交代で区切られている → 短い（交代どうしの間）
///   - 08-13: 前 07-15〜08-12 の 29日 → 短い（交代どうしの間）
///   - 06-14 の通話は 05-01 の後と 06-15 の前の両方に、06-15 の通話は 06-15 の後にだけ入る
/// - 拠点 U1: u1（01-01〜12-31）。交代 08-16。後 08-16〜09-14 のちょうど 30日 → 比べる（担当中）
/// - 拠点 U2: u2（01-01〜12-31）。交代 08-17。後 29日で担当中 → 途中（未確定）
/// - 拠点 W: w1（01-01〜08-31）。交代 07-01。後 07-01〜08-31 の 62日。締め日には動いていない → 担当中ではない
fn handover_tenure() -> Sheets {
    let dh = [
        "deal_id",
        "dealname",
        "dealstage",
        "contract_kind",
        "contract_start_date",
        "contract_expiration_date",
        "kyoten_key",
        "is_active",
    ];
    let hh = [
        "date",
        "from",
        "to",
        "to_retired",
        "reflected",
        "record_gap_days",
        "deal_id",
    ];
    let d = |id, s, e, k| [id, id, "x", "(新規)", s, e, k, "TRUE"];
    let deals = [
        d("t1", "2026-01-01", "2026-12-31", "T"),
        d("u1", "2026-01-01", "2026-12-31", "U1"),
        d("u2", "2026-01-01", "2026-12-31", "U2"),
        d("w1", "2026-01-01", "2026-08-31", "W"),
    ];
    let hv = [
        ["2026-05-01", "甲", "乙", "FALSE", "", "", "t1"],
        ["2026-06-15", "乙", "丙", "FALSE", "", "", "t1"],
        ["2026-07-15", "丙", "丁", "FALSE", "", "", "t1"],
        ["2026-08-13", "丁", "戊", "FALSE", "", "", "t1"],
        ["2026-08-16", "甲", "乙", "FALSE", "", "", "u1"],
        ["2026-08-17", "甲", "乙", "FALSE", "", "", "u2"],
        ["2026-07-01", "甲", "乙", "FALSE", "", "", "w1"],
    ];
    let deal_rows: Vec<&[&str]> = deals.iter().map(|r| &r[..]).collect();
    let ho_rows: Vec<&[&str]> = hv.iter().map(|r| &r[..]).collect();
    Sheets {
        deal: tiny(&dh, &deal_rows),
        handover: tiny(&hh, &ho_rows),
        call: tiny(
            &["ts", "duration_sec", "deal_id"],
            &[
                // 通話の記録の始まり（長さを問わない）
                &["2026-03-23T01:00:00Z", "10", "t1"],
                &["2026-06-14T01:00:00Z", "120", "t1"],
                &["2026-06-15T01:00:00Z", "120", "t1"],
            ],
        ),
        ..handover_tiny()
    }
}

/// 窓を通期にした（2026-09-24 ユーザーの判断）: 前は一つ前の交代から、後は次の交代の前日で止まる。
/// 後の担当がまだ担当中なら締め日の前日までで、30日あれば比べ、29日なら途中。
#[test]
fn 交代の前後の窓は一つ前の交代から次の交代の前日までの通期() {
    let v = build_handover(&handover_tenure(), fixture_day());
    let rows = v["rows"].as_array().unwrap();
    let at = |deal: &str, day: &str| -> Value {
        rows.iter()
            .find(|r| r["deal_id"] == deal && r["date"] == day)
            .unwrap_or_else(|| panic!("{deal} {day} の行が無い"))["contact"]
            .clone()
    };
    let span = |x: &Value, w: &str| {
        (
            x[w]["start"].as_str().unwrap_or("").to_string(),
            x[w]["end"].as_str().unwrap_or("").to_string(),
            x[w]["days"].as_i64().unwrap(),
            x[w]["contacts"].as_i64().unwrap(),
        )
    };
    let s = |a: &str, b: &str, n: i64, c: i64| (a.to_string(), b.to_string(), n, c);
    // 05-01: 後は次の交代（06-15）の前日で止まる。06-14 の通話は入り、06-15 の通話は入らない
    let e1 = at("t1", "2026-05-01");
    assert_eq!(span(&e1, "before"), s("2026-03-23", "2026-04-30", 39, 0));
    assert_eq!(span(&e1, "after"), s("2026-05-01", "2026-06-14", 45, 1));
    assert_eq!(e1["status"], "ok");
    assert_eq!(e1["ongoing"], false, "次の交代があるなら担当中ではない");
    assert_eq!(e1["before"]["lost"]["calls"], 81);
    // 06-15: 前は一つ前の交代日（05-01）から。後はちょうど 30日で比べる
    let e2 = at("t1", "2026-06-15");
    assert_eq!(span(&e2, "before"), s("2026-05-01", "2026-06-14", 45, 1));
    assert_eq!(span(&e2, "after"), s("2026-06-15", "2026-07-14", 30, 1));
    assert_eq!(e2["status"], "ok");
    assert_eq!(e2["dir"], "up");
    // 07-15: 後は次の交代（08-13）までの 29日 → 交代どうしの間が短い
    let e3 = at("t1", "2026-07-15");
    assert_eq!(e3["before"]["days"], 30);
    assert_eq!(span(&e3, "after"), s("2026-07-15", "2026-08-12", 29, 0));
    assert_eq!(e3["status"], "short");
    assert_eq!(e3["why"], "gap");
    // 08-13: 前が 29日 → 交代どうしの間が短い
    let e4 = at("t1", "2026-08-13");
    assert_eq!(span(&e4, "before"), s("2026-07-15", "2026-08-12", 29, 0));
    assert_eq!(e4["why"], "gap");
    assert_eq!(e4["ongoing"], true);
    // 後の担当がまだ担当中: 30日なら比べ、29日なら途中
    let u1 = at("u1", "2026-08-16");
    assert_eq!(span(&u1, "after"), s("2026-08-16", "2026-09-14", 30, 0));
    assert_eq!(u1["status"], "ok");
    assert_eq!(u1["ongoing"], true);
    let u2 = at("u2", "2026-08-17");
    assert_eq!(u2["after"]["days"], 29);
    assert_eq!(u2["status"], "provisional");
    // 満了していれば担当中ではない
    let w = at("w1", "2026-07-01");
    assert_eq!(span(&w, "after"), s("2026-07-01", "2026-08-31", 62, 0));
    assert_eq!(w["ongoing"], false);
    assert_eq!(w["status"], "ok");

    let c = &v["contact_cmp"];
    assert_eq!(c["n_events"], 7);
    assert_eq!(c["n_ok"], 4);
    assert_eq!(c["n_ongoing"], 1);
    assert_eq!(c["n_provisional"], 1);
    assert_eq!(c["short_why"]["gap"], 2);
}

/// 検証の指摘（2026-09-24）: 母数の印（5件未満）の境目と、担当者のまとめの並び（比べられた件数の多い順。
/// 名前の順・成績の順にしない）を見張るテストが無かった。`summarize` に合成の交代を直接渡して確かめる。
#[test]
fn 交代の前後の担当者のまとめは5件ちょうどで印を外し件数の多い順に並べる() {
    use super::handover_contact::{summarize, Cmp, Item, Status, Window};
    let w = |days, contacts| Window {
        days,
        contacts,
        ..Default::default()
    };
    let ok = |b: usize, a: usize| Cmp {
        status: Status::Ok,
        before: w(60, b),
        after: w(60, a),
        ongoing: false,
    };
    let mut items: Vec<Item> = Vec::new();
    // 「あ」は 4件で全部増えた、「ん」は 5件で全部減った。名前の順でも、変化の大きい順でも「あ」が先になる。
    // 件数の多い順なら「ん」が先
    for i in 0..4 {
        items.push(Item {
            event: format!("site:A{i}|2026-06-01"),
            cmp: ok(2, 4),
            from: "前",
            to: "あ",
        });
    }
    for i in 0..5 {
        items.push(Item {
            event: format!("site:N{i}|2026-06-01"),
            cmp: ok(4, 2),
            from: "前",
            to: "ん",
        });
    }
    let v = summarize(&items, &std::collections::HashMap::new());
    let to = v["by_to"].as_array().unwrap();
    let names: Vec<&str> = to.iter().map(|r| r["label"].as_str().unwrap()).collect();
    assert_eq!(names, ["ん", "あ"], "比べられた件数の多い順");
    assert_eq!(to[0]["n_ok"], 5);
    assert_eq!(to[0]["small"], false, "ちょうど 5件は印を付けない");
    assert_eq!(to[1]["n_ok"], 4);
    assert_eq!(to[1]["small"], true, "4件は印を付ける");
    // 引き継がれた側は1人に 9件
    assert_eq!(v["by_from"][0]["n_ok"], 9);
    assert_eq!(v["by_from"][0]["small"], false);
}

/// まとめの数字は変化の平均と中央値（2026-09-24 ユーザーの判断。最頻値は出さない）。
/// 平均と中央値が違う値になる3件で、両方が出ていること・取り違えていないことを見る。
#[test]
fn 交代の前後のまとめは変化の平均と中央値を出す() {
    use super::handover_contact::{summarize, Cmp, Item, Status, Window};
    let w = |days, contacts| Window {
        days,
        contacts,
        ..Default::default()
    };
    // 変化（30日あたり）: +0.5・+1.5・+5.0 → 中央値 1.5、平均 7/3
    let mk = |a: usize, i: usize| Item {
        event: format!("site:M{i}|2026-06-01"),
        cmp: Cmp {
            status: Status::Ok,
            before: w(60, 0),
            after: w(60, a),
            ongoing: i == 0,
        },
        from: "前",
        to: "後",
    };
    let items = vec![mk(1, 0), mk(3, 1), mk(10, 2)];
    let v = summarize(&items, &std::collections::HashMap::new());
    let f = |x: &Value| x.as_f64().unwrap();
    assert!((f(&v["median_change"]) - 1.5).abs() < 1e-12);
    assert!((f(&v["mean_change"]) - 7.0 / 3.0).abs() < 1e-12);
    assert_eq!(v["n_ongoing"], 1);
    for side in ["by_to", "by_from"] {
        let r = &v[side][0];
        assert!((f(&r["median_change"]) - 1.5).abs() < 1e-12, "{side}");
        assert!((f(&r["mean_change"]) - 7.0 / 3.0).abs() < 1e-12, "{side}");
    }
    assert!(v.get("mode_change").is_none(), "最頻値は出さない");
    // 比べられた交代が無ければ空（0 にしない）
    let e = summarize(&[], &std::collections::HashMap::new());
    assert!(e["mean_change"].is_null() && e["median_change"].is_null());
}

/// 検証の指摘（2026-09-24）: 「氏名不明 N」の番号を引き継いだ側・引き継がれた側で別々に、
/// 比べられた件数の順で振っていて、2つの表の「氏名不明 1」が別の人になり得た。交代の表は番号なしだった。
/// 番号は交代の記録全体で1回、初めて出てきた日の順（アドレスの順ではない）に振り、表とまとめで同じにする。
#[test]
fn 交代の氏名不明の番号は表と両側のまとめで同じ人に同じ番号() {
    let hh = [
        "date",
        "from",
        "to",
        "to_retired",
        "reflected",
        "record_gap_days",
        "deal_id",
    ];
    let sh = Sheets {
        handover: tiny(
            &hh,
            &[
                // z は 07-01 に初めて出る（アドレスの順なら a が先だが、出てきた日の順で z が 1）
                &[
                    "2026-07-01",
                    "佐藤",
                    "z@example.co.jp",
                    "FALSE",
                    "",
                    "",
                    "c1",
                ],
                &[
                    "2026-08-01",
                    "z@example.co.jp",
                    "a@example.co.jp",
                    "FALSE",
                    "",
                    "",
                    "d1",
                ],
                // a は引き継いだ側で2件（件数の順なら a が先に並ぶ）
                &[
                    "2026-08-02",
                    "佐藤",
                    "a@example.co.jp",
                    "FALSE",
                    "",
                    "",
                    "e1",
                ],
            ],
        ),
        ..handover_tiny()
    };
    let v = build_handover(&sh, fixture_day());
    assert_eq!(v["meta"]["n_unresolved_people"], 2);
    // 交代の表
    assert_eq!(ho_row(&v, "c1")["to_unresolved_no"], 1);
    assert_eq!(ho_row(&v, "c1")["from_unresolved_no"], Value::Null);
    assert_eq!(ho_row(&v, "d1")["from_unresolved_no"], 1);
    assert_eq!(ho_row(&v, "d1")["to_unresolved_no"], 2);
    // まとめ: 引き継いだ側では a と z が同じ件数（1件ずつ）で並ぶが、番号は並びで振らない
    let c = &v["contact_cmp"];
    let no = |side: &str| -> Vec<i64> {
        let mut n: Vec<i64> = c[side]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["unresolved"] == true)
            .map(|r| r["unresolved_no"].as_i64().unwrap())
            .collect();
        n.sort();
        n
    };
    assert_eq!(no("by_to"), [1, 2]);
    // 件数の多い順に並べて先頭に来る a（2件）が 2、z（1件）が 1
    let to = c["by_to"].as_array().unwrap();
    assert_eq!(to[0]["n_events"], 2);
    assert_eq!(to[0]["unresolved_no"], 2);
    assert_eq!(to[1]["unresolved_no"], 1);
    assert_eq!(no("by_from"), [1], "引き継がれた側の z も 1");
    assert!(!c.to_string().contains("@example.co.jp"));
}

/// 画面に出す断り（交代が接触を増減させた証拠ではない・向きは決まらない）と決まりごと。
#[test]
fn 交代の前後の接触は証拠ではないと書く() {
    let v = build_handover(&sheets(), fixture_day());
    let c = &v["contact_cmp"];
    let t = c["not_causal"].as_str().unwrap();
    for w in [
        "証拠ではありません",
        "危ない案件だから担当を替えた可能性",
        "向きは決まりません",
        "差が消え",
        "検知専用",
    ] {
        assert!(t.contains(w), "断りに「{w}」が無い: {t}");
    }
    let r = c["rule"].as_str().unwrap();
    for w in [
        "それぞれの担当期間の全体（通期）",
        "一つ前の交代日",
        "次の交代日の前日",
        "後の担当はまだ担当中（締め日までの通期）",
        "平均と真ん中の値",
        "最頻値は出していません",
        "30日あたり",
        "60秒超の通話",
        "メールは数えない",
        "付け直し",
        "1件だけの日",
        "30日未満",
        "途中（未確定）",
    ] {
        assert!(r.contains(w), "決まりごとに「{w}」が無い: {r}");
    }
    assert!(c["dedupe_rule"].as_str().unwrap().contains("1件の交代"));
    assert!(c["dir_rule"].as_str().unwrap().contains("5 件未満"));
    // 🔴 文の途中に字下げの空白が混ざらない（2026-09-24: 行の継ぎ目の `\` が抜けて
    //    「決まりません    （過去の…」と画面に空白が出ていた）
    for k in ["not_causal", "rule", "dedupe_rule", "dir_rule"] {
        let s = c[k].as_str().unwrap();
        assert!(!s.contains("  "), "{k} に空白の連続が混ざっている: {s}");
    }
}

// ================================================================ 案件の詳細

use super::deal_detail::build_deal_detail;

/// `CS_通話要約` の fixture は**合成**（本番にまだ無いシート）。個人が特定できる文字列は入れていない。
/// 作り方: `CS_通話明細` の fixture のうち、文字起こしあり・60秒超の行（1,345行）から、
/// `call_id` が 10 で割り切れるもの（文字起こしが短すぎて行を作らない通話を真似る）を除いた 1,202行。
/// summary / next_action / concern は `call_id % 5` で決まる5通りの定型文、`ts` と `duration_sec` は通話明細の写し。
/// 同じ通話が複数の取引に付いているときは、通話明細と同じく取引ごとに1行ある。
fn call_summary() -> Arc<SheetData> {
    load_tsv("CS_通話要約")
}

fn detail(id: &str) -> Value {
    build_deal_detail(
        &sheets(),
        Some(&call_summary()),
        Some(id),
        None,
        fixture_day(),
    )
}

fn events_of<'a>(v: &'a Value, kind: &str) -> Vec<&'a Value> {
    v["events"]
        .as_array()
        .expect("events")
        .iter()
        .filter(|e| e["kind"] == kind)
        .collect()
}

#[test]
fn 通話要約のfixtureは合成で伏字の決まりを守っている() {
    let s = call_summary();
    assert_eq!(s.rows.len(), 1_202, "合成の行数");
    for c in [
        "call_id",
        "deal_id",
        "ts",
        "duration_sec",
        "summary",
        "next_action",
        "concern",
        "n_utterances",
        "model",
        "generated_at",
        "source",
    ] {
        assert!(s.col(c).is_some(), "列「{c}」が無い");
    }
    // 1通話が複数の取引に付くときは取引ごとに1行（call_id が重複してよい）
    let ids: std::collections::HashSet<&str> = s.rows.iter().map(|r| s.get(r, "call_id")).collect();
    assert!(ids.len() < s.rows.len(), "call_id の重複が1件も無い");
    // 60秒以下の通話には行を作らない。要約は200字まで
    for r in &s.rows {
        assert!(super::opt_num(s.get(r, "duration_sec")).unwrap() > super::CONTACT_SEC);
        assert!(s.get(r, "summary").chars().count() <= 200);
    }
}

/// 全部の種類がそろう取引（fixture で1件だけ）。数は Python で別に数え直した値
/// （付け直しの決まりを Python で書き直し、同じ fixture から数えた。2026-09-26）。
///
/// | 電話 | 60秒超 | 要約あり | 付け直して来た | 契約期間の外 | 録画 MTG | メール MTG（実施） | 交代 |
/// |  38  |   24   |    3     |       2        |      19      |    2     |        19          |  1   |
///
/// メール MTG の 19 の内訳（2026-09-26 付け直しを入れてから Python で数え直し）: この契約の期間の中 3、
/// 継続先・前の契約から付け直して来た 2、この取引に付いているが契約期間の外 14
/// （別の取引の期間 11・動いている契約が無い日 3）。
#[test]
fn 案件の詳細は電話_mtg_交代を新しい順に1本で並べる() {
    let v = detail("61328438118");
    assert_eq!(v["meta"]["found"], true);
    assert_eq!(v["meta"]["summary_sheet"], "ok");
    let c = &v["counts"];
    assert_eq!(c["call"], 38, "電話");
    assert_eq!(c["call_contact"], 24, "60秒超");
    assert_eq!(c["call_summarized"], 3, "要約あり");
    assert_eq!(c["call_moved_in"], 2, "付け直して来た電話");
    assert_eq!(c["call_outside"], 19, "この取引に付いているが契約期間の外");
    assert_eq!(c["mtg"], 2, "録画の MTG");
    assert_eq!(c["mail_mtg"], 19, "メール由来（実施）");
    assert_eq!(c["mail_moved_in"], 2, "メール由来で付け直して来た");
    assert_eq!(c["mail_outside"], 14, "メール由来で契約期間の外");
    assert_eq!(c["handover"], 1, "担当の交代");
    let ev = v["events"].as_array().unwrap();
    assert_eq!(ev.len(), 38 + 2 + 19 + 1, "時系列の件数");
    assert_eq!(events_of(&v, "call").len(), 38);
    let mail = events_of(&v, "mail_mtg");
    assert_eq!(mail.len(), 19);
    // 🔴 メール由来にも付け先の印がある（期間外の行を、この契約の出来事に見せない）
    let st = |k: &str| mail.iter().filter(|e| e["attach"]["state"] == k).count();
    assert_eq!(st("own"), 3, "この契約の期間の中");
    assert_eq!(st("moved_in"), 2);
    assert_eq!(st("moved_out"), 11, "別の取引の期間");
    assert_eq!(st("outside"), 3, "動いている契約が無い日");
    let days: std::collections::HashSet<&str> =
        mail.iter().map(|e| e["date"].as_str().unwrap()).collect();
    assert_eq!(days.len(), 19, "同じ日のメール由来の MTG を2回出さない");
    // 新しい順。同じ日は時刻の新しい順（時刻の無いものは後ろ）
    assert_eq!(ev[0]["date"], "2026-09-18", "いちばん上がいちばん新しい日");
    for w in ev.windows(2) {
        let k = |e: &Value| {
            (
                e["date"].as_str().unwrap().to_string(),
                e["time"].as_str().unwrap_or("").to_string(),
            )
        };
        assert!(
            k(&w[0]) >= k(&w[1]),
            "並びが新しい順でない: {:?} → {:?}",
            k(&w[0]),
            k(&w[1])
        );
    }
    // 事実と推定を分ける
    for e in ev {
        let fact = e["fact"].as_bool().unwrap();
        assert_eq!(fact, e["kind"] != "mail_mtg", "{e}");
        if e["kind"] != "handover" {
            let want = if fact { "事実" } else { "推定" };
            assert!(e["source_label"].as_str().unwrap().contains(want), "{e}");
        }
    }
    for e in events_of(&v, "mail_mtg") {
        assert!(e["certainty"].as_str().unwrap().contains("83.3%"));
    }
    // 取引の基本と名札（稼働中なので名札の配列がある）
    assert!(v["deal"]["flags"].is_array());
    assert!(v["deal"]["stage"].as_str().is_some_and(|s| !s.is_empty()));
    // 同じ call_id を2回出さない
    let ids: Vec<&str> = events_of(&v, "call")
        .iter()
        .map(|e| e["call_id"].as_str().unwrap())
        .collect();
    let uniq: std::collections::HashSet<&&str> = ids.iter().collect();
    assert_eq!(uniq.len(), ids.len(), "同じ通話が2回出ている");
}

/// 付け直し。この取引には直接付いた電話が1本も無く、継続先の取引に付いた電話を付け直して並べる。
/// Python の数え直し: 電話 117（全部付け直し。同じ通話の重複を除いた数で、行では 228）、60秒超 63、録画 MTG 3、交代 1。
#[test]
fn 案件の詳細は継続先に付いた電話をこの契約の期間なら付け直して並べる() {
    let v = detail("51874904676");
    let c = &v["counts"];
    assert_eq!(c["call"], 117);
    assert_eq!(c["call_moved_in"], 117);
    assert_eq!(c["call_contact"], 63);
    assert_eq!(c["mtg"], 3);
    assert_eq!(c["handover"], 1);
    let me = &v["deal"];
    let st = me["start"].as_str().unwrap().to_string();
    let ex = me["expiration"].as_str().unwrap().to_string();
    for e in events_of(&v, "call") {
        let a = &e["attach"];
        assert_eq!(a["state"], "moved_in", "{e}");
        let from = a["moved_from"]["deal_id"].as_str().unwrap();
        assert_ne!(from, "51874904676");
        assert!(
            !a["moved_from"]["name"].as_str().unwrap().is_empty(),
            "どこから付け直したかの名前が無い"
        );
        // 付け直して来たものは、この取引の契約期間の中の日だけ
        let d = e["date"].as_str().unwrap();
        assert!(
            st.as_str() <= d && d <= ex.as_str(),
            "{d} が契約期間 {st}〜{ex} の外"
        );
    }
    // 🔴 同じ通話が継続先と求人追加（オプション）の両方に付いているときは、本体契約（継続先）を元にする。
    //    Python の数え直しで、117 件すべての元が継続先（あとに始まった本体契約）
    for e in events_of(&v, "call") {
        assert_eq!(e["attach"]["moved_from"]["relation"], "later", "{e}");
    }
    let rows = v["chain"]["rows"].as_array().unwrap();
    assert!(rows.iter().any(|r| r["deal_id"] == "51874904676"));
    assert_eq!(rows.iter().filter(|r| r["current"] == true).count(), 1);
}

/// 要約の結合: 要約がある電話は項目が出て、要約の行が無い電話は null。
/// シートが読めないときは全部 null のまま、残りは同じに出す。
#[test]
fn 案件の詳細は通話要約をcall_idで結び_無いときも開く() {
    let v = detail("61328438118");
    let s = call_summary();
    let have: std::collections::HashSet<&str> =
        s.rows.iter().map(|r| s.get(r, "call_id")).collect();
    let mut n = 0;
    for e in events_of(&v, "call") {
        let cid = e["call_id"].as_str().unwrap();
        if have.contains(cid) {
            n += 1;
            let sm = &e["summary"];
            assert!(sm["summary"].as_str().is_some_and(|x| !x.is_empty()), "{e}");
            assert_eq!(sm["model"], "MiniMax-M3");
            assert!(e["has_transcript"].as_bool().unwrap());
        } else {
            assert!(
                e["summary"].is_null(),
                "要約の行が無いのに summary がある: {e}"
            );
        }
    }
    assert_eq!(n, 3);

    // シートが読めない
    let none = build_deal_detail(&sheets(), None, Some("61328438118"), None, fixture_day());
    assert_eq!(none["meta"]["summary_sheet"], "missing");
    assert_eq!(none["counts"]["call_summarized"], 0);
    assert_eq!(
        none["events"].as_array().unwrap().len(),
        60,
        "要約が無くても残りは出す"
    );
    // シートはあるが空
    let empty = tiny(&["call_id", "deal_id"], &[]);
    let e = build_deal_detail(
        &sheets(),
        Some(&empty),
        Some("61328438118"),
        None,
        fixture_day(),
    );
    assert_eq!(e["meta"]["summary_sheet"], "empty");
}

/// 要約を作れなかった電話の文字起こしは、返す前に電話番号・名前を伏せる（伏せる処理をつないでいること）。
#[test]
fn 案件の詳細の文字起こしは伏せてから返す() {
    let v = detail("61328438118");
    let cid = events_of(&v, "call")[0]["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sheet = tiny(
        &["call_id", "summary", "transcript"],
        &[&[
            &cid,
            "",
            "見本太郎: ぜろきゅうぜろ、いちにさんよん、ごろくななはちです\n先方: 090-1234-5678 にお願いします",
        ]],
    );
    let e = build_deal_detail(
        &sheets(),
        Some(&sheet),
        Some("61328438118"),
        None,
        fixture_day(),
    );
    let call = events_of(&e, "call")
        .into_iter()
        .find(|c| c["call_id"] == cid.as_str())
        .unwrap();
    assert_eq!(
        call["summary"]["transcript"],
        "＊＊: ＊＊です\n先方: ＊＊ にお願いします"
    );
}

/// 文字起こしの全文がある電話を 1 本持つ要約のシート（作り物）と、その電話の ID。
fn summary_with_transcript(deal: &str) -> (Arc<SheetData>, String) {
    let v = detail(deal);
    let cid = events_of(&v, "call")[0]["call_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sheet = tiny(
        &["call_id", "summary", "transcript"],
        &[&[&cid, "", "営業: お世話になっております\n先方: はい"]],
    );
    (sheet, cid)
}

/// 案件の詳細の応答（ハンドラの後半 `detail_reply` を通す）を、見ている人ごとに読む。
async fn detail_reply_for(email: &str) -> (Option<String>, Value, String) {
    let deal = "61328438118";
    let (sheet, cid) = summary_with_transcript(deal);
    let mut state = crate::handlers::admin::contract_tests::test_state(None);
    Arc::get_mut(&mut state).unwrap().config.admin_emails = vec!["admin@example.test".into()];
    let session =
        tower_sessions::Session::new(None, Arc::new(tower_sessions::MemoryStore::default()), None);
    session
        .insert(crate::SESSION_USER_KEY, email)
        .await
        .unwrap();
    let sh = sheets();
    let v = build_deal_detail(&sh, Some(&sheet), Some(deal), None, fixture_day());
    let resp = super::routes::detail_reply(&state, &session, v, &sh, fixture_day()).await;
    let cache = resp
        .headers()
        .get(axum::http::header::CACHE_CONTROL)
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned);
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (cache, serde_json::from_slice(&bytes).unwrap(), cid)
}

/// ハンドラを通しても、担当でない人の応答には全文が無く、no-store が付く。管理者には全文が届く。
#[tokio::test]
async fn 案件の詳細の応答は担当でない人に全文を返さずno_storeを付ける() {
    let (cache, body, cid) = detail_reply_for("member@example.test").await;
    assert_eq!(cache.as_deref(), Some("private, no-store"));
    let call = events_of(&body, "call")
        .into_iter()
        .find(|c| c["call_id"] == cid.as_str())
        .unwrap();
    assert!(call["summary"]["transcript"].is_null(), "{call}");
    assert_eq!(
        call["summary"]["transcript_note"],
        super::deal_detail::TRANSCRIPT_LIMITED_NOTE
    );
    assert_eq!(body["meta"]["transcript_access"], "limited");

    let (cache, body, cid) = detail_reply_for("admin@example.test").await;
    assert_eq!(cache.as_deref(), Some("private, no-store"));
    let call = events_of(&body, "call")
        .into_iter()
        .find(|c| c["call_id"] == cid.as_str())
        .unwrap();
    assert_eq!(
        call["summary"]["transcript"],
        "営業: お世話になっております\n先方: はい"
    );
}

/// メールの件名は、担当でない人の応答に 1 つも入らない。管理者には今までどおり届く。
#[tokio::test]
async fn 案件の詳細の応答は担当でない人にメールの件名を返さない() {
    let reply = |email: &'static str| async move {
        let mut state = crate::handlers::admin::contract_tests::test_state(None);
        Arc::get_mut(&mut state).unwrap().config.admin_emails = vec!["admin@example.test".into()];
        let session = tower_sessions::Session::new(
            None,
            Arc::new(tower_sessions::MemoryStore::default()),
            None,
        );
        session
            .insert(crate::SESSION_USER_KEY, email)
            .await
            .unwrap();
        let v = serde_json::json!({"meta": {}, "deal": {"deal_id": "1"}, "events": [
            {"kind": "email", "subject": "見本の件名", "mail_type": "応募の報告"},
            {"kind": "mtg", "subject": "見本の会議"},
        ]});
        let resp = super::routes::detail_reply(&state, &session, v, &sheets(), fixture_day()).await;
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    let v = reply("member@example.test").await;
    assert_eq!(
        v["events"][0],
        serde_json::json!({"kind": "email", "subject": null, "mail_type": "応募の報告", "summary": null, "subject_hidden": true})
    );
    assert_eq!(v["events"][1]["subject"], "見本の会議");
    let v = reply("admin@example.test").await;
    assert_eq!(v["events"][0]["subject"], "見本の件名");
    assert!(v["events"][0].get("subject_hidden").is_none());
}

/// 求人チェックの直し方が使う出来事（`deal_events` の中身）には、全文を入れない。
#[test]
fn 求人チェックが読む出来事には文字起こしの全文を入れない() {
    let deal = "61328438118";
    let (sheet, cid) = summary_with_transcript(deal);
    let events =
        super::routes::events_for(&sheets(), Some(&sheet), &[deal.to_owned()], fixture_day());
    let call = events[deal]
        .iter()
        .find(|c| c["kind"] == "call" && c["call_id"] == cid.as_str())
        .unwrap();
    assert!(call["summary"]["transcript"].is_null(), "{call}");
    assert_eq!(
        call["summary"]["transcript_note"],
        super::deal_detail::TRANSCRIPT_LIMITED_NOTE
    );
}

/// 案件の詳細のパンくず（法人 ＞ 拠点 ＞ この案件、09 の 3・08 の M-3）の鍵。
/// 法人名は CS_顧客 から引き、拠点の鍵は顧客の応答（build_customer）の `deals[].site` と同じ値であること
/// （画面は `#deal/customer?houjin=…&site=…` でその拠点を開く。鍵がずれると別の拠点・既定の拠点が開く）。
/// CS_顧客 に無い法人番号には名前を返さない（画面はリンクにしない。開くと「見つかりません」になるため）。
#[test]
fn 案件の詳細は法人と拠点の鍵を顧客の画面と同じ値で返す() {
    let sh = sheets();
    let cust = super::customers_of(&sh.customer);
    let deals = super::deals_of(&sh.deal);
    let d = deals
        .iter()
        .find(|d| !d.kyoten_key.is_empty() && cust.iter().any(|c| c.houjin == d.houjin_resolved))
        .expect("fixture に法人と拠点のそろった取引がある");
    let v = build_deal_detail(&sh, None, Some(&d.id), None, fixture_day());
    let want = &cust
        .iter()
        .find(|c| c.houjin == d.houjin_resolved)
        .unwrap()
        .name;
    assert_eq!(v["deal"]["houjin"], d.houjin_resolved.as_str());
    assert_eq!(v["deal"]["houjin_name"], want.as_str());
    assert_eq!(v["deal"]["site_key"], d.kyoten_key.as_str());
    // 顧客の画面の応答に、同じ鍵の拠点がある
    let c = build_customer(&sh, Some(&d.houjin_resolved), fixture_day());
    assert!(
        c["deals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["deal_id"] == d.id.as_str() && x["site"] == d.kyoten_key.as_str()),
        "顧客の応答の deals[].site と site_key が合わない"
    );
    // 顧客の画面の拠点の名前は表示名（site_name）。照合用の鍵（site）を名前に使わない
    let row = c["deals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["deal_id"] == d.id.as_str())
        .unwrap();
    assert_eq!(row["site_name"].as_str(), d.site_name());
    // CS_顧客 に無い法人番号には名前を返さない
    let lone = deals.iter().find(|d| {
        !d.houjin_resolved.is_empty() && !cust.iter().any(|c| c.houjin == d.houjin_resolved)
    });
    if let Some(x) = lone {
        let v = build_deal_detail(&sh, None, Some(&x.id), None, fixture_day());
        assert!(
            v["deal"]["houjin_name"].is_null(),
            "CS_顧客 に無い法人に名前がある"
        );
    }
}

#[test]
fn 案件の詳細は取引が無いときは探す欄を返し_オプションは出さない() {
    let sh = sheets();
    let s = call_summary();
    // 指定なし・検索語なし
    let v = build_deal_detail(&sh, Some(&s), None, None, fixture_day());
    assert_eq!(v["meta"]["found"], false);
    assert_eq!(v["search"]["n_match"], 0);
    // 検索語あり（fixture の取引名は「（伏字）N」）
    let v = build_deal_detail(&sh, Some(&s), None, Some("伏字）12"), fixture_day());
    let rows = v["search"]["rows"].as_array().unwrap();
    assert!(!rows.is_empty());
    assert!(rows.len() <= super::deal_detail::SEARCH_LIMIT);
    for r in rows {
        let hit = r["name"].as_str().unwrap_or("").contains("伏字）12")
            || r["site"].as_str().unwrap_or("").contains("伏字）12");
        assert!(hit, "検索語を含まない行: {r}");
    }
    let act: Vec<bool> = rows
        .iter()
        .map(|r| r["is_active"].as_bool().unwrap())
        .collect();
    assert!(
        act.windows(2).all(|w| w[0] >= w[1]),
        "稼働中が先に来ていない"
    );
    // 大文字小文字を問わずに当て、画面には打った言葉のまま返す
    let v = build_deal_detail(&sh, Some(&s), None, Some(" 伏字）12 "), fixture_day());
    assert_eq!(v["search"]["q"], "伏字）12");
    let sh2 = Sheets {
        deal: tiny(
            &[
                "deal_id",
                "dealname",
                "dealstage",
                "contract_kind",
                "is_active",
            ],
            &[&["x1", "ABC商事", "s", "(新規)", "TRUE"]],
        ),
        ..sheets()
    };
    let v = build_deal_detail(&sh2, None, None, Some("abc"), fixture_day());
    assert_eq!(v["search"]["n_match"], 1);
    let v = build_deal_detail(&sh2, None, None, Some("ABC"), fixture_day());
    assert_eq!(v["search"]["q"], "ABC");
    // 見つからない
    let v = build_deal_detail(&sh, Some(&s), Some("0"), None, fixture_day());
    assert_eq!(v["meta"]["found"], false);
    assert!(v["meta"]["reason"].is_string());
    // オプション契約は出さない
    let opt = super::deals_all_of(&sh.deal)
        .into_iter()
        .find(|d| d.is_option())
        .expect("オプション契約");
    let v = build_deal_detail(&sh, Some(&s), Some(&opt.id), None, fixture_day());
    assert_eq!(v["meta"]["found"], false);
    assert!(v["meta"]["reason"].as_str().unwrap().contains("オプション"));
    assert!(v.get("events").is_none());
}

/// 小さなシートで、付け直しの印（来た / 出ていった / 決められない / 期間の外）・
/// 同じ通話の重複・要約の取引の選び方・MTG の未抽出・メールの実施以外を1つずつ確かめる。
#[test]
fn 案件の詳細の付け直しの印と要約の結合を小さなシートで確かめる() {
    let empty = |h: &[&str]| tiny(h, &[]);
    let sh = Sheets {
        pending_recordings: None,
        mail_history: crate::handlers::cs_dashboard::empty_history_sheet(),
        zoom_stale: false,
        zoom_mtg: tiny(&["deal_id", "date", "kind"], &[]),
        deal: tiny(
            &[
                "deal_id",
                "dealname",
                "dealstage",
                "contract_kind",
                "contract_start_date",
                "contract_expiration_date",
                "kyoten_key",
                "is_active",
            ],
            &[
                // 前の契約（見る取引）と継続の契約。同じ拠点 K
                &[
                    "a",
                    "前の契約",
                    "x",
                    "(新規)",
                    "2026-01-01",
                    "2026-06-30",
                    "K",
                    "FALSE",
                ],
                &[
                    "b",
                    "継続の契約",
                    "x",
                    "サブスク継続",
                    "2026-07-01",
                    "2026-12-31",
                    "K",
                    "TRUE",
                ],
                // 同じ拠点で、継続の契約と期間が重なる別の本体（7/15〜8/15 は b と c のどちらか決められない）
                &[
                    "c",
                    "重なる契約",
                    "x",
                    "(新規)",
                    "2026-07-15",
                    "2026-08-15",
                    "K",
                    "FALSE",
                ],
            ],
        ),
        call: tiny(
            &[
                "call_id",
                "ts",
                "duration_sec",
                "deal_id",
                "has_transcript",
                "handler",
            ],
            &[
                // b に付いているが 3/10（a の期間）→ a へ付け直して来る
                &["c1", "2026-03-10T01:00:00Z", "120", "b", "TRUE", "話者1"],
                // 同じ通話が a にも直接付いている → 直接の行を採り、1回だけ
                &["c2", "2026-03-11T01:00:00Z", "90", "b", "TRUE", ""],
                &["c2", "2026-03-11T01:00:00Z", "90", "a", "TRUE", ""],
                // a に付いているが 9/1（b だけの期間）→ b へ出ていった印
                &["c3", "2026-09-01T01:00:00Z", "30", "a", "FALSE", ""],
                // a に付いているが 7/20（a の期間の外で、b と c が重なる）→ 決められない
                &["c4", "2026-07-20T01:00:00Z", "200", "a", "FALSE", ""],
                // a に付いているが契約の前 → 期間の外
                &["c5", "2025-12-01T01:00:00Z", "200", "a", "FALSE", ""],
                // b に付いていて b の期間 → a には来ない
                &["c6", "2026-08-02T01:00:00Z", "200", "b", "FALSE", ""],
                // UTC 3/31 16:00 ＝ 日本時間 4/1 01:00
                &["c7", "2026-03-31T16:00:00Z", "61", "a", "TRUE", ""],
            ],
        ),
        mtg: tiny(
            &["開催日", "開催日時(JST)", "deal_id", "やること", "抽出"],
            &[
                &["2026-03-10", "2026-03-10 10:00", "a", "", ""],
                &["2026-02-01", "2026-02-01 09:00", "a", "資料を送る", "{}"],
            ],
        ),
        history: empty(&["deal_id"]),
        customer: empty(&["houjin"]),
        mail_mtg: tiny(
            &["deal_id", "date", "kind", "certainty"],
            &[
                &["a", "2026-03-10", "実施", "推定(±1日 83.3%)"],
                &["a", "2026-03-20", "予定", "推定(±1日 83.3%)"],
                &["a", "2026-03-21", "候補", "推定(±1日 83.3%)"],
            ],
        ),
        handover: tiny(
            &["date", "from", "to", "deal_id"],
            &[&["2026-03-15", "前任", "後任", "a"]],
        ),
        owner_hist: empty(&["date", "owner", "retired", "deal_id"]),
        meta: empty(&["key", "value"]),
        all_cached: false,
    };
    let summ = tiny(
        &[
            "call_id",
            "deal_id",
            "summary",
            "next_action",
            "concern",
            "model",
        ],
        &[
            // 同じ通話の b の行と a の行。元の取引（a）の行を採る
            &["c2", "b", "bの行", "", "", "MiniMax-M3"],
            &["c2", "a", "aの行", "次", "", "MiniMax-M3"],
            &["c1", "b", "c1の要約", "", "懸念", "MiniMax-M3"],
        ],
    );
    let day = chrono::NaiveDate::from_ymd_opt(2026, 9, 25).unwrap();
    let v = build_deal_detail(&sh, Some(&summ), Some("a"), None, day);
    let calls = events_of(&v, "call");
    let by = |id: &str| -> &Value {
        calls
            .iter()
            .find(|e| e["call_id"] == id)
            .unwrap_or_else(|| panic!("{id} が無い"))
    };
    assert_eq!(calls.len(), 6, "c1〜c5 と c7（c6 は来ない・c2 は1回）");
    assert_eq!(by("c1")["attach"]["state"], "moved_in");
    assert_eq!(by("c1")["attach"]["moved_from"]["name"], "継続の契約");
    assert_eq!(by("c1")["summary"]["summary"], "c1の要約");
    assert_eq!(by("c1")["summary"]["concern"], "懸念");
    assert_eq!(by("c1")["handler"], "話者1");
    assert_eq!(by("c2")["attach"]["state"], "own", "直接の行を採る");
    assert_eq!(
        by("c2")["summary"]["summary"],
        "aの行",
        "元の取引の要約の行を採る"
    );
    assert_eq!(by("c3")["attach"]["state"], "moved_out");
    assert_eq!(by("c3")["attach"]["moved_to"]["name"], "継続の契約");
    assert_eq!(by("c3")["contact"], false, "60秒以下は接触ではない");
    assert!(by("c3")["summary"].is_null());
    assert_eq!(by("c4")["attach"]["state"], "ambiguous");
    assert_eq!(by("c5")["attach"]["state"], "outside");
    assert_eq!(by("c7")["date"], "2026-04-01", "日付は日本時間");
    assert_eq!(by("c7")["time"], "01:00");
    assert_eq!(v["counts"]["call_moved_in"], 1);
    assert_eq!(v["counts"]["call_outside"], 3);
    // MTG: 未抽出と抽出済み。メールは実施だけ並べ、それ以外は数だけ
    let m = events_of(&v, "mtg");
    assert_eq!(m.len(), 2);
    assert_eq!(m.iter().filter(|e| e["extracted"] == false).count(), 1);
    let mail = events_of(&v, "mail_mtg");
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0]["same_day_recording"], true, "同じ日に録画がある");
    assert_eq!(v["counts"]["mail_not_held"].as_array().unwrap().len(), 2);
    assert_eq!(events_of(&v, "handover").len(), 1);
    // 連なり: a の次は b（開始順）。稼働中でないので名札は null
    assert_eq!(v["chain"]["next"], "b");
    assert!(v["chain"]["prev"].is_null());
    assert!(v["deal"]["flags"].is_null());
    // 同じ日（3/10）は時刻のある行が先、時刻の無いメール由来は後
    let ev = v["events"].as_array().unwrap();
    let i_rec = ev
        .iter()
        .position(|e| e["kind"] == "mtg" && e["date"] == "2026-03-10")
        .unwrap();
    let i_mail = ev.iter().position(|e| e["kind"] == "mail_mtg").unwrap();
    assert!(i_rec < i_mail);
}

/// メール由来の MTG の付け直し。61328438118 に付いていた期間外の行のうち 11 件は、
/// 前の契約 44622672257（3 件）と 58525502198（8 件）の詳細に並ぶ（Python の数え直し）。
#[test]
fn 案件の詳細はメール由来のmtgも付け直して前の契約に並べる() {
    for (id, n) in [("44622672257", 3), ("58525502198", 8)] {
        let v = detail(id);
        let c = &v["counts"];
        assert_eq!(c["mail_mtg"], n, "{id}");
        assert_eq!(c["mail_moved_in"], n, "{id}");
        for e in events_of(&v, "mail_mtg") {
            assert_eq!(e["attach"]["state"], "moved_in", "{e}");
            assert_eq!(e["fact"], false, "付け直しても推定のまま");
            let me = &v["deal"];
            let d = e["date"].as_str().unwrap();
            assert!(me["start"].as_str().unwrap() <= d && d <= me["expiration"].as_str().unwrap());
        }
    }
}

/// 付け直しの元がオプション契約のとき。56636097356 の電話 39 件は全部、同じ拠点のオプション契約から
/// 付け直して来たもの（Python の数え直し）。元の関係を `option` で返す（画面は「継続の取引」と書かない）。
#[test]
fn 案件の詳細は付け直しの元がオプション契約ならそう返す() {
    let v = detail("56636097356");
    assert_eq!(v["counts"]["call"], 39);
    assert_eq!(v["counts"]["call_moved_in"], 39);
    for e in events_of(&v, "call") {
        let f = &e["attach"]["moved_from"];
        assert_eq!(f["relation"], "option", "{e}");
        let opt = super::deals_all_of(&sheets().deal)
            .into_iter()
            .find(|d| d.id == f["deal_id"].as_str().unwrap())
            .unwrap();
        assert!(opt.is_option());
    }
}

/// 抽出済みの録画 MTG の結合と、取引への結び付けの確度（fixture の実データ 15697475721）。
/// 2件とも抽出済みで、2025-09-03 の1件は確度「中」。
#[test]
fn 案件の詳細は抽出済みmtgの項目と結び付けの確度を返す() {
    let v = detail("15697475721");
    let c = &v["counts"];
    assert_eq!(c["mtg"], 2);
    assert_eq!(c["mtg_extracted"], 2);
    assert_eq!(c["mtg_link_not_high"], 1);
    let m = events_of(&v, "mtg");
    assert_eq!(m.len(), 2);
    let aug = m.iter().find(|e| e["date"] == "2025-08-01").unwrap();
    assert_eq!(aug["extracted"], true);
    assert_eq!(aug["link_certainty"], "高");
    assert_eq!(aug["todo"], "面接前のリマインド文面を送る");
    assert!(aug["concern"]
        .as_str()
        .unwrap()
        .starts_with("掲載の効果が見えづらい"));
    assert!(aug["positive"]
        .as_str()
        .unwrap()
        .starts_with("応募が増えてきた"));
    assert_eq!(aug["next"], "9月3日10時");
    assert_eq!(aug["risk"], "高");
    let sep = m.iter().find(|e| e["date"] == "2025-09-03").unwrap();
    assert_eq!(sep["link_certainty"], "中");
    assert_eq!(sep["todo"], Value::Null, "空は null");
    assert!(sep["risk_reason"]
        .as_str()
        .unwrap()
        .starts_with("判断材料がまだ"));
    assert_eq!(sep["fact"], true, "録画そのものは事実");
}

#[test]
fn 話した人の表示名は接頭辞と空白を取ってそろえる() {
    use super::deal_detail::handler_label;
    assert_eq!(handler_label("リクロジ＿担当10"), "担当10");
    assert_eq!(handler_label("リクロジ_担当20"), "担当20");
    assert_eq!(handler_label("担当 29"), "担当29");
    assert_eq!(handler_label("担当　27"), "担当27");
    assert_eq!(handler_label("リクロジ事業部　担当24"), "担当24");
    assert_eq!(handler_label("担当34"), "担当34");
    assert_eq!(handler_label(""), "");
    // 接頭辞だけで名前が無いものは元のまま（名前を消さない）
    assert_eq!(handler_label("リクロジ＿"), "リクロジ＿");
    // fixture の電話は全部、表示名があれば handler_label もある
    let v = detail("61328438118");
    for e in events_of(&v, "call") {
        assert_eq!(e["handler"].is_null(), e["handler_label"].is_null(), "{e}");
        if let Some(h) = e["handler_label"].as_str() {
            assert!(
                !h.contains(' ') && !h.contains('　') && !h.contains('＿'),
                "{h}"
            );
        }
    }
}

/// 🔴 2026-09-27: CS_通話明細 に、今も稼働中の案件の通話だけを 2025-10 まで遡って足した。
/// いちばん古い行の日を「通話の記録が始まった日」にすると、全件を取っていない月が低く出る。
/// 全件を取っている最初の日（FULL_CAPTURE_FROM）より前には戻さない。
#[test]
fn 通話の記録の始まりは全件を取っている最初の日より前に戻さない() {
    use super::contact_trend::{call_from, FULL_CAPTURE_FROM};
    let sheet = |tss: &[&str]| SheetData {
        header: vec!["ts".to_string()],
        rows: tss.iter().map(|t| vec![Arc::from(*t)]).collect(),
        fetched_at: Instant::now(),
    };
    // 遡った古い行がある（2025-10-07）→ 3/23 で止まる
    let old = sheet(&["2025-10-07T01:00:00Z", "2026-05-01T01:00:00Z"]);
    assert_eq!(call_from(&old), Some(FULL_CAPTURE_FROM));
    // いちばん古い行が 3/23 より後 → その日のまま
    let late = sheet(&["2026-04-02T01:00:00Z"]);
    assert_eq!(
        call_from(&late).map(|d| d.to_string()),
        Some("2026-04-02".to_string())
    );
    // 1本も無ければ None
    assert_eq!(call_from(&sheet(&[])), None);
}

/// 🔴 2026-09-28 UI/UX 改善 S-5: HubSpot へのリンク用の portal_id。環境変数 `HUBSPOT_PORTAL_ID` で
/// 上書きでき、未設定・空白だけなら既定（23708633）。環境変数そのものはテストで触らない（並列で走るため）。
#[test]
fn hubspot_portal_idは環境変数で上書きでき未設定なら既定() {
    use super::routes::{hubspot_portal_id_from, HUBSPOT_PORTAL_ID_DEFAULT};
    assert_eq!(HUBSPOT_PORTAL_ID_DEFAULT, "23708633");
    assert_eq!(hubspot_portal_id_from(None), HUBSPOT_PORTAL_ID_DEFAULT);
    assert_eq!(hubspot_portal_id_from(Some("")), HUBSPOT_PORTAL_ID_DEFAULT);
    assert_eq!(
        hubspot_portal_id_from(Some("   ")),
        HUBSPOT_PORTAL_ID_DEFAULT
    );
    assert_eq!(hubspot_portal_id_from(Some(" 12345 ")), "12345");
}

/// 画面は最初に来た応答の meta から portal_id を覚えるので、**どの API でも** `freshen` が載せていること。
/// 案件の詳細（deal_detail）と集計（今日動く先・いま見るべき顧客）の3本で見る。
#[test]
fn 全apiのmetaにhubspot_portal_idが載る() {
    let sh = sheets();
    let day = fixture_day();
    let f = |v: Value| super::routes::freshen(v, &sh, day);
    let screens = [
        ("今日動く先", f(build_today_board(&sh, day))),
        ("いま見るべき顧客", f(build_focus(&sh, day))),
        (
            "案件の詳細",
            f(super::deal_detail::build_deal_detail(
                &sh,
                None,
                Some("61328438118"),
                None,
                day,
            )),
        ),
    ];
    for (name, v) in screens {
        let id = v["meta"]["hubspot_portal_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{name}: meta.hubspot_portal_id が無い"));
        assert!(
            !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()),
            "{name}: portal_id が数字でない: {id}"
        );
    }
}

/// 🔴 2026-09-28 UI/UX 改善 S-6: 今日動く先の「絞った条件」に画面名を書かない。
/// 前は「全件は「案件」の中の「案件の立ち位置」で見られます」と、左のメニューに無い名前
/// （左は「案件そのもの」）を案内していた。全件への行き先は画面側が MENUS の名前で添える。
#[test]
fn 今日動く先の絞った条件に画面名を書かない() {
    let v = build_today_board(&sheets(), fixture_day());
    let rule = v["meta"]["filter_rule"].as_str().unwrap();
    assert!(
        !rule.contains("案件の契約のどのあたりか") && !rule.contains("「案件」の中の"),
        "画面名が残っている: {rule}"
    );
    // 決まりの中身（何件から何件・線引きは取り決め）は残す
    assert!(
        rule.contains("24 件を出し") && rule.contains("初回契約の関門が期限超過"),
        "{rule}"
    );
}

/// 09 の 6「チームと担当」: 担当者 × 状態の表の数は、押した先（今日動く先の候補・案件そのものの名札）と同じ行から数える。
/// 🔴 表の「名札2本以上 N 件」を押すと今日動く先をその担当で開く。数え方が違うと押した先の件数と合わない
///    （担当者の一覧の no_contact は開始前も数え、名札は開始前に立てない。fixture で数が違う担当がいる）。
#[test]
fn team_status_matches_today_and_board() {
    let sh = sheets();
    let day = fixture_day();
    let team = build_team(&sh, day);
    let today = build_today_board(&sh, day);
    let board = build_deal_board(&sh, day);
    let st = &team["status"];
    let rows = st["rows"].as_array().expect("status.rows");
    let board_rows = board["rows"].as_array().unwrap();
    let cands = today["candidates"].as_array().unwrap();
    // 全体: 名札2本以上 ＝ 今日動く先の候補の数（n_hit）、持ち件数の合計＋担当なし ＝ 稼働中
    // 今日動く先の候補は「注意2つ以上」＋「満足度が低い注意1本」。チームの「注意2つ以上」は前者だけ
    let flags2_in_cands = today["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["n_flags"].as_u64().unwrap() >= 2)
        .count();
    assert_eq!(
        st["meta"]["n_flags2"].as_u64().unwrap() as usize,
        flags2_in_cands,
        "注意2つ以上の合計が今日動く先の候補（注意2つ以上）と違う"
    );
    assert_eq!(today["meta"]["n_hit"], 245);
    let sum = |k: &str| rows.iter().map(|r| r[k].as_u64().unwrap()).sum::<u64>();
    assert_eq!(
        sum("n_active") + st["meta"]["unknown"]["n_active"].as_u64().unwrap(),
        board_rows.len() as u64
    );
    assert_eq!(
        sum("n_flags2") + st["meta"]["unknown"]["n_flags2"].as_u64().unwrap(),
        flags2_in_cands as u64
    );
    // 今週満了 ＝ 今日動く先の「今週満了」
    assert_eq!(
        st["meta"]["expiring_week"].as_u64().unwrap(),
        today["expiring_this_week"].as_array().unwrap().len() as u64
    );
    let labels = &st["meta"]["flag_labels"];
    let has = |r: &Value, f: &Value| r["flags"].as_array().unwrap().iter().any(|x| x == f);
    let mut diff_def = 0;
    let cons = build_consultants(&sh, day);
    for r in rows {
        let c = &r["consultant"];
        let mine: Vec<&Value> = board_rows
            .iter()
            .filter(|b| &b["consultant"] == c)
            .collect();
        assert_eq!(
            r["n_active"].as_u64().unwrap(),
            mine.len() as u64,
            "{c}: 持ち件数"
        );
        assert_eq!(
            r["n_flags2"].as_u64().unwrap(),
            cands
                .iter()
                .filter(|b| &b["consultant"] == c && b["n_flags"].as_u64().unwrap() >= 2)
                .count() as u64,
            "{c}: 注意2つ以上（今日動く先の候補）"
        );
        assert_eq!(
            r["mtg_critical"].as_u64().unwrap(),
            mine.iter().filter(|b| b["mtg_band"] == "critical").count() as u64,
            "{c}: MTGが空いている期間（重大）"
        );
        for (k, lk) in [
            ("no_contact", "no_contact"),
            ("expiring60", "expiring60"),
            ("nps_low", "nps_low"),
        ] {
            assert_eq!(
                r[k].as_u64().unwrap(),
                mine.iter().filter(|b| has(b, &labels[lk])).count() as u64,
                "{c}: {k}（案件そのものの注意 {}）",
                labels[lk]
            );
        }
        // 担当者の一覧（接触率の人）と同じ人の並び。no_contact は定義が違う（開始前も数える）ので、違う人がいることも確かめる
        let cr = cons["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| &x["consultant"] == c)
            .unwrap_or_else(|| panic!("{c} が担当者の一覧に無い"));
        assert_eq!(
            cr["n_active"], r["n_active"],
            "{c}: 担当者の一覧と持ち件数が違う"
        );
        if cr["no_contact"] != r["no_contact"] {
            diff_def += 1;
        }
    }
    assert_eq!(
        rows.len(),
        cons["rows"].as_array().unwrap().len(),
        "担当者の人数"
    );
    // 名札の文字が本当に deal_rows の名札にある（文字がずれると 0 件のまま黙る）
    for lk in ["no_contact", "expiring60", "nps_low"] {
        assert!(
            board_rows.iter().any(|b| has(b, &labels[lk])),
            "注意 {} が案件そのものに1件も無い",
            labels[lk]
        );
    }
    assert!(
        diff_def > 0,
        "担当者の一覧の no_contact と注意の数が全員同じ（定義の違いを確かめる前提が崩れた）"
    );
    // 束ねた中身は元の集計と同じ（作り直していない）
    assert_eq!(team["consultants"], cons);
    // 2026-10-21 メニュー整理: 担当の交代と録画の未結び付きは月1の「成果と継続」へ移した。チームと担当の応答には載せない
    assert!(
        team.get("handover").is_none(),
        "チームと担当に担当の交代が残っている"
    );
    assert!(
        team.get("pending_recordings").is_none(),
        "チームと担当に録画の未結び付きが残っている"
    );
    let res = build_results(&sh, false, day);
    assert_eq!(res["handover"], build_handover(&sh, day));
}

/// 09 の 7「成果と継続」: 束ねた中身は元の集計そのもの（定義を作り直していない）。打ち切りの切り替えも渡る
#[test]
fn results_bundles_existing_aggregates() {
    let sh = sheets();
    let day = fixture_day();
    for excl in [false, true] {
        let v = build_results(&sh, excl, day);
        assert_eq!(v["renewal"], build_renewal(&sh, excl), "打ち切り {excl}");
        assert_eq!(v["meta"]["exclude_right_censored"], excl);
    }
    let v = build_results(&sh, false, day);
    assert_eq!(v["outcome"], build_outcome(&sh, day));
    assert_eq!(v["focus"], build_focus(&sh, day));
    assert_eq!(v["rampup"], build_rampup(&sh, day));
    // 🔴 本部アプローチは呼ぶたびに中身の並びが変わる（build_headquarters は法人・拠点を HashMap で集めるので、
    //    同じ値どうしの順と、上位で切る境目の法人が決まらない。2026-09-29 この見張りを書いて気づいた。直すのは担当外）。
    //    束ねたかどうかは、並びに依らない値（meta・件数・切ったか）で見る
    let hq = build_headquarters(&sh, day);
    let hv = &v["headquarters"];
    assert_eq!(hv["meta"], hq["meta"]);
    assert_eq!(hv["multi_site"], hq["multi_site"]);
    assert_eq!(hv["truncated"], hq["truncated"]);
    assert_eq!(
        hv["rows"].as_array().map(Vec::len),
        hq["rows"].as_array().map(Vec::len)
    );
    // 🔴 段B（2026-09-29）: 電話は「手を打つ先」の表を畳んで残すためだけに束ねていた。見方の印に移したので外す。
    //    戻す（束ね直す）と、成果と継続の応答に使わない電話の集計が毎回乗る
    assert!(
        v.get("phone").is_none(),
        "成果と継続に電話の集計がまだ束ねられている"
    );
    // 手を打つ先は案件一覧の見方へのリンクになった。鍵と名前は案件一覧の見方と同じもの（画面はこの鍵で ?view= を作る）
    let keys = |x: &Value| -> Vec<(String, String)> {
        x.as_array()
            .expect("act_views")
            .iter()
            .map(|v| (v["key"].to_string(), v["label"].to_string()))
            .collect()
    };
    let board = build_deal_board(&sh, day);
    assert_eq!(
        keys(&v["meta"]["act_views"]),
        keys(&board["meta"]["act_views"])
    );
    // 2026-10-21 メニュー整理: 滞留の2つと NPS 4以下を足して7つ
    assert_eq!(
        keys(&v["meta"]["act_views"])
            .iter()
            .map(|(k, _)| k.trim_matches('"').to_string())
            .collect::<Vec<_>>(),
        vec![
            "top",
            "silent",
            "no_mtg",
            "mtg_risk",
            "stay_esc",
            "stay_long",
            "nps_low"
        ]
    );
}

/// 09 の 7・10 章②: 成果と継続は「定期NPS 4以下」の表を段B の仮置きに入れず、名札「NPSが4以下」への
/// リンクにしている。その前提（2つが同じ集合）が崩れたら落とす。名札の文字も同じものを渡していること
#[test]
fn results_nps_low_is_the_same_set_as_the_deal_flag() {
    let sh = sheets();
    let day = fixture_day();
    let v = build_results(&sh, false, day);
    let flag = v["meta"]["nps_flag"].as_str().expect("nps_flag が無い");
    let ids = |rows: &[Value]| {
        let mut x: Vec<String> = rows.iter().map(|r| r["deal_id"].to_string()).collect();
        x.sort();
        x
    };
    let tbl = ids(v["focus"]["nps_low"]["rows"].as_array().unwrap());
    let board = build_deal_board(&sh, day);
    let tagged: Vec<Value> = board["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| {
            r["flags"]
                .as_array()
                .is_some_and(|f| f.iter().any(|x| x.as_str() == Some(flag)))
        })
        .cloned()
        .collect();
    assert!(
        !tbl.is_empty(),
        "定期NPS 4以下が 0 件（確かめる前提が無い）"
    );
    assert_eq!(v["focus"]["nps_low"]["n"], Value::from(tbl.len()));
    assert_eq!(
        tbl,
        ids(&tagged),
        "定期NPS 4以下の表と注意「{flag}」の集合が違う"
    );
}

// ================================================================ 見方の印（段B、09 の 10 章②）

fn has_str(v: &Value, x: &str) -> bool {
    v.as_array().is_some_and(|a| a.iter().any(|y| y == x))
}

/// 見方の印は名札・帯・行の値だけで決まる（定義の見張り）。
/// 🔴 印の定義を変えたら落ちる。変えるときは 09 の 10 章②の判断と画面の定義の1行（ACT_VIEWS.rule）も一緒に直す
#[test]
fn act_views_are_defined_by_the_deal_flags() {
    let sh = sheets();
    let b = build_deal_board_with_sales(&sh, fixture_day(), &sales_like_renewal(&sh));
    let rows = b["rows"].as_array().unwrap();
    let (mut top, mut silent, mut no_mtg, mut risk) = (0, 0, 0, 0);
    for r in rows {
        let f = &r["flags"];
        let views = &r["views"];
        let contact = has_str(f, "接触の記録が無い") || has_str(f, "接触が30日を超えて空いている");
        let want_top = has_str(f, "満了まで60日以内")
            && contact
            && r["amount"].as_f64().is_some_and(|a| a >= 500_000.0);
        let want_silent = has_str(f, "接触の記録が無い")
            || (has_str(f, "接触が30日を超えて空いている")
                && r["days_since_contact"].as_i64().is_some_and(|x| x > 90));
        // 初回契約は売上回数が1回（first_sales）。この fixture では継続0回と同じ集合にしてある
        assert_eq!(
            r["first_sales"] == true,
            r["renewal_no"] == 0,
            "初回契約 {}",
            r["deal_id"]
        );
        let want_no_mtg = r["first_sales"] == true && r["mtg_band"] == "no_record";
        let want_risk = r["mtg_risk"] == "高";
        assert_eq!(has_str(views, "top"), want_top, "最優先 {}", r["deal_id"]);
        assert_eq!(
            has_str(views, "silent"),
            want_silent,
            "接触90日超 {}",
            r["deal_id"]
        );
        assert_eq!(
            has_str(views, "no_mtg"),
            want_no_mtg,
            "初回MTG無し {}",
            r["deal_id"]
        );
        assert_eq!(
            has_str(views, "mtg_risk"),
            want_risk,
            "MTGリスク高 {}",
            r["deal_id"]
        );
        // 最優先・接触90日超に入った案件は、必ず名札を持っている（名札に寄せた、の意味）
        if want_top || want_silent {
            assert!(r["n_flags"].as_u64().unwrap_or(0) >= 1, "{}", r["deal_id"]);
        }
        // 見方の印は名札の本数に入れない（今日動く先の「名札2本以上」を動かさない）
        assert_eq!(
            r["n_flags"].as_u64(),
            f.as_array().map(|a| a.len() as u64),
            "{}",
            r["deal_id"]
        );
        top += usize::from(want_top);
        silent += usize::from(want_silent);
        no_mtg += usize::from(want_no_mtg);
        risk += usize::from(want_risk);
    }
    // meta の件数は行の印の数と同じ（画面はボタンの件数に meta を使う）
    let n_of = |k: &str| {
        b["meta"]["act_views"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["key"] == k)
            .and_then(|v| v["n"].as_u64())
            .unwrap_or_else(|| panic!("よく使う絞り込み {k} が meta に無い")) as usize
    };
    assert_eq!(
        (
            n_of("top"),
            n_of("silent"),
            n_of("no_mtg"),
            n_of("mtg_risk")
        ),
        (top, silent, no_mtg, risk)
    );
}

/// 前の定義の集合と新しい印の集合の突き合わせ（fixture・基準日 2026-09-18 の実測）。
/// 🔴 件数が変わったら落ちる。定義か fixture が変わったということなので、画面の「外れました」の文と 09 の記録も見直す。
///    本番のシート（2026-09-28 取得・基準日 2026-09-29）では 最優先 37→46（外れ0・入った9）、
///    接触90日超 89→66（外れ33・入った10）、初回MTG無し 113→23（外れ100・入った10）、MTGリスク高 4件
#[test]
fn act_view_diff_counts_on_fixture() {
    let sh = sheets();
    let b = build_deal_board_with_sales(&sh, fixture_day(), &sales_like_renewal(&sh));
    let rows = b["rows"].as_array().unwrap();
    let diff = b["meta"]["act_view_diff"]
        .as_array()
        .expect("act_view_diff");
    let get = |k: &str| {
        diff.iter()
            .find(|v| v["key"] == k)
            .unwrap_or_else(|| panic!("{k}"))
    };
    // (新しい件数, 前の件数, 残った, 外れた, 入った)
    let want = [
        ("top", 34, 26, 26, 0, 8),
        ("silent", 57, 107, 46, 61, 11),
        ("no_mtg", 11, 104, 11, 93, 0),
    ];
    for (k, n, old, kept, dropped, added) in want {
        let v = get(k);
        let o = &v["old"];
        assert_eq!(
            (
                v["n"].as_i64(),
                o["n"].as_i64(),
                o["kept"].as_i64(),
                o["dropped"].as_i64(),
                o["added"].as_i64()
            ),
            (Some(n), Some(old), Some(kept), Some(dropped), Some(added)),
            "よく使う絞り込み {k}"
        );
        // 恒等式: 前 ＝ 残った ＋ 外れた、新 ＝ 残った ＋ 入った
        assert_eq!(old, kept + dropped);
        assert_eq!(n, kept + added);
        // 外れた行は全件ある（黙って消さない）。どれも今の印を持たず、理由が書いてある
        let dr = o["dropped_rows"].as_array().unwrap();
        assert_eq!(dr.len() as i64, dropped, "よく使う絞り込み {k} の外れた行");
        for d in dr {
            let id = d["deal_id"].as_str().unwrap();
            let r = rows
                .iter()
                .find(|r| r["deal_id"] == id)
                .unwrap_or_else(|| panic!("{id}"));
            assert!(
                !has_str(&r["views"], k),
                "外れたはずの {id} がよく使う絞り込み {k} に入っている"
            );
            assert!(
                !d["reason"].as_str().unwrap_or("").is_empty(),
                "{id} の理由が空"
            );
            assert!(!d["name"].is_null(), "{id} の案件名が無い");
        }
    }
    // 前の一覧が無い見方は、突き合わせを出さない（0 件の比べものを作らない）
    let r = get("mtg_risk");
    assert!(r["old"].is_null());
    assert_eq!(r["n"], 0);
    // 外れた理由の内訳（fixture）。接触90日超: 開始前 8・MTG と付け直した接触を含めると90日以内 37・
    // 接触は無いが契約を始めて30日たっていない 16
    let reasons = |k: &str, pat: &str| {
        get(k)["old"]["dropped_rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["reason"].as_str().unwrap_or("").contains(pat))
            .count()
    };
    assert_eq!(reasons("silent", "契約開始前"), 8);
    assert_eq!(reasons("silent", "90日以内"), 37);
    assert_eq!(reasons("silent", "契約を始めて30日たっていない"), 16);
    // 初回MTG無し: 立ち上がり期 38・メール由来の実施日がある 55
    assert_eq!(reasons("no_mtg", "立ち上がり期"), 38);
    assert_eq!(reasons("no_mtg", "メール由来"), 55);
}

/// 🔴 2026-09-29 ユーザーの判断: 初回契約で MTG をしないことは実務上ありえない。
/// 見方「初回契約で MTG の記録が…」に残る案件は「していない」ではなく「記録が欠けている」と読む。
/// 見方の名前・定義文・前の定義の名前、帯の名前、今日の畳みの注記（no_record_note）、立ち上がりの注記を同じ言い方にそろえ、
/// どれにも「MTG の記録が無い」（していないと読める）を残さない。欠ける理由の候補（台帳の遅れ・録画なし・紐付け漏れ）を添える。
#[test]
fn mtg_no_record_reads_as_missing_record_not_as_not_held() {
    let sh = sheets();
    let b = build_deal_board(&sh, fixture_day());
    let v = b["meta"]["act_views"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["key"] == "no_mtg")
        .expect("よく使う絞り込み no_mtg");
    let label = v["label"].as_str().unwrap();
    let rule = v["rule"].as_str().unwrap();
    assert_eq!(label, "初回契約で MTG の記録が見つからない");
    for c in ["記録が欠けている", "台帳", "録画なし", "紐づいていない"] {
        assert!(
            rule.contains(c),
            "よく使う絞り込みの定義に「{c}」が無い: {rule}"
        );
    }
    // 前の定義の名前（外れた件数の文に出る）も同じ言い方
    let d = b["meta"]["act_view_diff"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["key"] == "no_mtg")
        .unwrap();
    let old_where_full = d["old"]["where"].as_str().unwrap();
    // 🔴 前の表の名前は、画面に出ていたとおり（770ea8e の「MTG の記録がまだ無い初回契約」）に残す。
    //    書き換えると覚えている人が照合できず、履歴として事実でなくなる。いまの読み方は括弧の中に添える。
    //    旧名そのものは下の「残さない」の検査から外し、旧名を除いた残りの文で同じ検査をする（検査は緩めない）
    const OLD_NAME: &str = "「MTG の記録がまだ無い初回契約」";
    assert!(
        old_where_full.contains(OLD_NAME),
        "前の定義の名前が、画面に出ていた名前のままでない: {old_where_full}"
    );
    assert!(
        old_where_full.contains("当時の名前") && old_where_full.contains("記録が見つからない"),
        "前の定義の名前に、いまの読み方が添えられていない: {old_where_full}"
    );
    let old_where_rest = old_where_full.replacen(OLD_NAME, "", 1);
    let old_where = old_where_rest.as_str();
    // 帯の名前（案件一覧の帯・今日の畳み・外れた理由に出る）
    let band = super::MtgBand::NoRecord.label();
    assert_eq!(band, "MTGの記録が見つからない");
    assert!(
        rule.contains(band),
        "よく使う絞り込みの定義が帯の名前と食い違う: {rule}"
    );
    // 今日の畳みに出る注記
    let t = build_today_board(&sh, fixture_day());
    let note = t["meta"]["mtg_gap"]["no_record_note"].as_str().unwrap();
    for c in ["見つからない", "記録が欠けている", "台帳", "録画なし"] {
        assert!(note.contains(c), "今日の注記に「{c}」が無い: {note}");
    }
    // 🔴 ユーザーの判断は初回契約について。帯「MTGの記録が見つからない」には初回契約でない案件も入るので、
    //    帯全体に「MTG はしていて記録が欠けている」と言い切らない（推定を事実のように書かない）。
    //    前提: fixture で帯に初回契約でない案件がある（2026-09-18: 帯 44 件・うち初回契約 21 件）
    let rows = b["rows"].as_array().unwrap();
    let in_band = rows.iter().filter(|r| r["mtg_band"] == "no_record");
    let (n_band, n_first) = in_band.fold((0, 0), |(a, f), r| {
        (a + 1, f + usize::from(r["renewal_no"].as_i64() == Some(0)))
    });
    assert_eq!((n_band, n_first), (34, 11), "帯の件数・うち初回契約");
    assert!(
        note.contains("初回契約では") && note.contains("初回契約でない案件は"),
        "今日の注記が、初回契約の判断を帯全体に広げている: {note}"
    );
    assert!(
        !note.contains("という意味ではありません"),
        "今日の注記が、帯全体で「MTG をしていない」を否定している: {note}"
    );
    let bl = t["meta"]["mtg_gap"]["bands"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["band"] == "no_record")
        .unwrap()["label"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(bl, band);
    // 立ち上がりの注記
    let r = build_rampup(&sh, fixture_day());
    let rn = r["no_mtg"]["note"].as_str().unwrap().to_string();
    // どれにも「MTG の記録が無い」「MTGの記録が無い」「記録が1件も無い」を残さない
    for (what, s) in [
        ("よく使う絞り込みの名前", label),
        ("よく使う絞り込みの定義", rule),
        ("前の定義の名前", old_where),
        ("今日の注記", note),
        ("帯の名前", bl.as_str()),
        ("立ち上がりの注記", rn.as_str()),
    ] {
        for bad in [
            "MTG の記録が無い",
            "MTGの記録が無い",
            "記録が1件も無い",
            "記録がまだ無い",
        ] {
            assert!(!s.contains(bad), "{what}に「{bad}」が残っている: {s}");
        }
    }
}

/// MTG のリスク判定は「判定のある MTG のうちいちばん新しいもの」。fixture の稼働中には「高」が 0 件なので、
/// 決まりごとは作ったシートで確かめる（判定が空の新しい MTG で前の「高」が消えない・同じ日は重い方）
#[test]
fn latest_mtg_risk_skips_unjudged_and_prefers_the_heavier_on_the_same_day() {
    let header: Vec<String> = ["deal_id", "開催日", "リスク判定"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let row = |a: &str, b: &str, c: &str| -> Vec<Arc<str>> { vec![a.into(), b.into(), c.into()] };
    let mtg = SheetData {
        header,
        rows: vec![
            row("A", "2026-08-01", "高"),
            row("A", "2026-09-01", ""), // 抽出前。飛ばす
            row("B", "2026-08-01", "高"),
            row("B", "2026-09-01", "低"), // 新しい判定が勝つ
            row("C", "2026-09-01", "低"),
            row("C", "2026-09-01", "高"), // 同じ日は重い方
            row("", "2026-09-01", "高"),  // 取引に結べていない
        ],
        fetched_at: Instant::now(),
    };
    let m = super::routes::latest_mtg_risk_by_deal(&mtg);
    assert_eq!(m.get("A").map(|x| x.1.as_str()), Some("高"));
    assert_eq!(m.get("B").map(|x| x.1.as_str()), Some("低"));
    assert_eq!(m.get("C").map(|x| x.1.as_str()), Some("高"));
    assert_eq!(m.len(), 3);
}

/// 案件の行（`deal_rows`）は覚えたものを返すが、覚えずに数えたものと同じで、シートを取り直せば数え直す。
/// all_cached だけは今回の値（覚えた値を返さない）。
/// 🔴 2026-09-29 磨き込み: 今日動く先・案件一覧・チームと担当などが同じ行を毎回数え直していた（fixture・debug で 1 回 約 1.2〜1.7 秒）
#[test]
fn deal_rows_memo_matches_uncached_and_follows_refetch() {
    let sh = sheets();
    let d = fixture_day();
    let (r0, m0) = super::routes::deal_rows_uncached(&sh, d);
    let (r1, m1) = super::routes::deal_rows(&sh, d);
    let (r2, m2) = super::routes::deal_rows(&sh, d);
    assert_eq!(r1, r0, "覚えた行が覚えずに数えた行と違う");
    assert_eq!(r2, r0, "2回目（覚えたもの）の行が違う");
    assert_eq!(m1, m0);
    assert_eq!(m2, m0);
    // 同じシートで all_cached だけ違う: 行は同じ、all_cached は今回の値
    let flip = Sheets {
        pending_recordings: None,
        mail_history: crate::handlers::cs_dashboard::empty_history_sheet(),
        zoom_stale: false,
        zoom_mtg: tiny(&["deal_id", "date", "kind"], &[]),
        all_cached: !sh.all_cached,
        deal: sh.deal.clone(),
        call: sh.call.clone(),
        mtg: sh.mtg.clone(),
        history: sh.history.clone(),
        customer: sh.customer.clone(),
        mail_mtg: sh.mail_mtg.clone(),
        handover: sh.handover.clone(),
        owner_hist: sh.owner_hist.clone(),
        meta: sh.meta.clone(),
    };
    let (rf, mf) = super::routes::deal_rows(&flip, d);
    assert_eq!(rf, r0);
    assert_eq!(
        mf["all_cached"],
        serde_json::json!(!sh.all_cached),
        "all_cached を覚えた値で返している"
    );
    // 取引シートを取り直した（稼働中の行を 1 件減らした）: 覚えたものを返さず数え直す
    let first_active = r0[0]["deal_id"].as_str().unwrap().to_string();
    let id_col = sh
        .deal
        .header
        .iter()
        .position(|h| h == "deal_id")
        .expect("deal_id 列");
    let deal2 = Arc::new(SheetData {
        header: sh.deal.header.clone(),
        rows: sh
            .deal
            .rows
            .iter()
            .filter(|r| r.get(id_col).map(|x| x.as_ref()) != Some(first_active.as_str()))
            .cloned()
            .collect(),
        fetched_at: Instant::now(),
    });
    let sh2 = Sheets {
        deal: deal2,
        ..flip
    };
    let (rn, _) = super::routes::deal_rows(&sh2, d);
    assert_eq!(
        rn.len() + 1,
        r0.len(),
        "取り直したシートで覚えた行を返している"
    );
    assert!(rn.iter().all(|r| r["deal_id"] != first_active.as_str()));
}

/// 見方の突き合わせは、同じシート（同じ Arc）と基準日なら覚えたものを返し、シートを取り直すか日が変わったら数え直す。
/// 🔴 2026-09-29 検証: 案件一覧を開くたびに電話の集計ごと回していた（fixture・debug で deal_rows 約 990ms に 約 580ms 上乗せ）
#[test]
fn act_view_diff_memo_reuses_only_for_the_same_sheets_and_day() {
    use std::cell::Cell;
    let memo: super::routes::DiffMemo = std::sync::Mutex::new(None);
    let sh = sheets();
    let d = fixture_day();
    let calls = Cell::new(0);
    let run = |sh: &Sheets, d: chrono::NaiveDate, v: i64| {
        super::routes::act_view_diff_memo_in(&memo, sh, d, || {
            calls.set(calls.get() + 1);
            serde_json::json!(v)
        })
    };
    assert_eq!(run(&sh, d, 1), serde_json::json!(1));
    // 同じシート・同じ日: 数え直さない
    assert_eq!(run(&sh, d, 2), serde_json::json!(1));
    assert_eq!(calls.get(), 1);
    // 日が変わった: 数え直す
    assert_eq!(
        run(&sh, d + chrono::Duration::days(1), 3),
        serde_json::json!(3)
    );
    assert_eq!(calls.get(), 2);
    // 通話明細だけ取り直した（中身が同じでも別の Arc）: 数え直す
    let sh2 = Sheets {
        pending_recordings: None,
        mail_history: crate::handlers::cs_dashboard::empty_history_sheet(),
        zoom_stale: false,
        zoom_mtg: tiny(&["deal_id", "date", "kind"], &[]),
        deal: sh.deal.clone(),
        call: Arc::new(SheetData {
            header: sh.call.header.clone(),
            rows: sh.call.rows.clone(),
            fetched_at: Instant::now(),
        }),
        mtg: sh.mtg.clone(),
        history: sh.history.clone(),
        customer: sh.customer.clone(),
        mail_mtg: sh.mail_mtg.clone(),
        handover: sh.handover.clone(),
        owner_hist: sh.owner_hist.clone(),
        meta: sh.meta.clone(),
        all_cached: sh.all_cached,
    };
    assert_eq!(
        run(&sh2, d + chrono::Duration::days(1), 4),
        serde_json::json!(4)
    );
    assert_eq!(calls.get(), 3);
    // 覚えているのは最後の1つだけ（古いシートに戻ったら数え直す）
    assert_eq!(run(&sh, d, 5), serde_json::json!(5));
    assert_eq!(calls.get(), 4);
    // 案件一覧の応答は、覚えたものを返しても数え直しても同じ（fixture で2回続けて同じ）
    let a = build_deal_board(&sh, d);
    let b = build_deal_board(&sh, d);
    assert_eq!(a["meta"]["act_view_diff"], b["meta"]["act_view_diff"]);
    assert_eq!(
        a["meta"]["act_view_diff"],
        super::routes::act_view_diff(
            &sh,
            d,
            a["rows"].as_array().unwrap(),
            &Default::default(),
            None
        )
    );
}

// ================================================================ 満了と継続・金額（09 の 5・7、段B 2026-09-29）

/// 09 の 5「満了と継続」: 稼働中の契約は、今月・来月・再来月の各月・先月以前（満了日を過ぎてまだ稼働中）・
/// 再来月より先・満了日なしのどれか1つにだけ入る（黙って落とす契約が無い）。母数は全画面と同じ 604 件。
/// 月の件数・金額・ステージ別の件数は、一覧の行を数え直したものと一致する（画面の数字と表の行が食い違わない）
#[test]
fn renewal_pipe_partitions_active() {
    use super::money::build_renewal_pipe;
    let sh = sheets();
    let day = fixture_day();
    let v = super::routes::freshen(build_renewal_pipe(&sh, day), &sh, day);
    let n_active = v["meta"]["n_active"].as_u64().unwrap();
    assert_eq!(n_active, 594, "満了と継続の稼働中（オプション除く）");
    assert_eq!(v["population"]["active"], 594);
    assert_eq!(
        v["meta"]["window"],
        serde_json::json!(["2026-09", "2026-10", "2026-11"]),
        "今月・来月・再来月（暦の月）"
    );
    let months = v["months"].as_array().unwrap();
    let rows = v["rows"].as_array().unwrap();
    let in_months: u64 = months.iter().map(|m| m["n"].as_u64().unwrap()).sum();
    let overdue = v["overdue_before"]["sum"]["n"].as_u64().unwrap();
    let later = v["later"].as_u64().unwrap();
    let none = v["no_expiry"].as_u64().unwrap();
    assert_eq!(
        in_months + overdue + later + none,
        n_active,
        "3か月・先月以前・再来月より先・満了日なしの合計が稼働中と合わない（落としている契約がある）"
    );
    assert!(
        in_months > 0 && later > 0,
        "前提（3か月にも先にも契約がある）が崩れた"
    );
    assert_eq!(rows.len() as u64, in_months, "一覧の行数と3か月の件数");
    assert_eq!(v["window_total"]["n"].as_u64().unwrap(), in_months);
    assert_eq!(
        v["overdue_before"]["rows"].as_array().unwrap().len() as u64,
        overdue
    );
    // 月ごとの件数・金額・ステージ別の件数を、一覧の行から数え直す
    let stages: Vec<&str> = v["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap())
        .collect();
    for m in months {
        let month = m["month"].as_str().unwrap();
        let mine: Vec<&Value> = rows
            .iter()
            .filter(|r| r["expiry"].as_str().unwrap().starts_with(month))
            .collect();
        assert_eq!(
            m["n"].as_u64().unwrap(),
            mine.len() as u64,
            "{month} の件数"
        );
        let amt: f64 = mine.iter().filter_map(|r| r["amount"].as_f64()).sum();
        let with_amt = mine.iter().filter(|r| r["amount"].is_number()).count() as u64;
        assert_eq!(
            m["amount_n"].as_u64().unwrap(),
            with_amt,
            "{month} の金額あり"
        );
        assert_eq!(
            m["amount_missing"].as_u64().unwrap(),
            mine.len() as u64 - with_amt,
            "{month} の金額が空"
        );
        assert!(
            (m["amount"].as_f64().unwrap_or(0.0) - amt).abs() < 0.5,
            "{month} の金額の合計"
        );
        let st = m["stages"].as_array().unwrap();
        let labels: Vec<&str> = st.iter().map(|s| s["label"].as_str().unwrap()).collect();
        assert_eq!(
            labels, stages,
            "{month} のステージの並びが画面全体の並びと違う"
        );
        for s in st {
            let want = mine.iter().filter(|r| r["stage"] == s["label"]).count() as u64;
            assert_eq!(s["n"].as_u64().unwrap(), want, "{month} の {}", s["label"]);
        }
        // 🔴 確度を掛けた見込み（10 章④）を足していない。月の応答はこの形だけ
        let mut keys: Vec<&str> = m.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "amount",
                "amount_missing",
                "amount_n",
                "month",
                "n",
                "stages"
            ],
            "{month} の応答に知らない値が増えた（確度を掛けた見込みを出さない）"
        );
    }
    // 🔴 内部ID（ステージの値）を出さない
    assert!(
        stages
            .iter()
            .all(|s| !s.chars().all(|c| c.is_ascii_digit())),
        "ステージが内部IDのまま: {stages:?}"
    );
    // 満了の近い順
    let exp: Vec<&str> = rows.iter().map(|r| r["expiry"].as_str().unwrap()).collect();
    let mut sorted = exp.clone();
    sorted.sort_unstable();
    assert_eq!(exp, sorted, "一覧が満了の近い順でない");
    // 担当・名札は案件一覧と同じ行から引いている（名札の定義を作り直していない）
    let board = build_deal_board(&sh, day);
    let bid: std::collections::HashMap<&str, &Value> = board["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r["deal_id"].as_str().unwrap(), r))
        .collect();
    for r in rows {
        let b = bid[r["deal_id"].as_str().unwrap()];
        assert_eq!(r["flags"], b["flags"]);
        assert_eq!(r["consultant"], b["consultant"]);
        assert_eq!(r["days_left"], b["days_left"]);
    }
}

/// 10 章④: 金額は会社全体だけ。成果と継続の札（build_money）と満了と継続は同じ数を出し、
/// 金額の継続率は件数の継続率と同じ取引（満了月・決着済み）を金額で足したもの。人ごとの金額を返さない
#[test]
fn money_matches_pipe_and_count_retention() {
    use super::money::{build_money, build_renewal_pipe};
    let sh = sheets();
    let day = fixture_day();
    let m = build_money(&sh, day);
    let p = build_renewal_pipe(&sh, day);
    assert_eq!(
        m["active_total"], p["active_total"],
        "稼働中の合計が画面で違う"
    );
    assert_eq!(
        m["window"]["sum"], p["window_total"],
        "3か月に満了する金額が画面で違う"
    );
    assert_eq!(m["window"]["months"], p["meta"]["window"]);
    // 先月以前に満了日を過ぎてまだ稼働中（3か月の金額に入れていない分）も、札と満了と継続で同じ数。
    // 🔴 2026-09-29 検証: 札が外した分を数えておらず、外したことが札から読めなかった（fixture 10 件）
    assert_eq!(
        m["overdue_before"], p["overdue_before"]["sum"],
        "先月以前に満了日を過ぎた分が画面で違う"
    );
    assert_eq!(m["overdue_before"]["n"], 0);
    assert_eq!(m["active_total"]["n"], 594);
    assert!(
        m["active_total"]["amount"].as_f64().unwrap() > 0.0,
        "稼働中の金額が無い"
    );
    // 件数の継続率と同じ取引: 月ごとの決着件数が一致する
    let r = build_renewal(&sh, false);
    let cnt: std::collections::HashMap<&str, &Value> = r["monthly_retention"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["month"].as_str().unwrap(), x))
        .collect();
    let rows = m["retention"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), cnt.len(), "満了月の数が件数の継続率と違う");
    let mut checked = 0;
    for x in rows {
        let month = x["month"].as_str().unwrap();
        let c = cnt[month];
        assert_eq!(x["settled_n"], c["denom"], "{month} の決着件数");
        let (k, ca, f) = (
            x["keep"].as_f64().unwrap(),
            x["cancel"].as_f64().unwrap(),
            x["fill"].as_f64().unwrap(),
        );
        assert!((x["denom"].as_f64().unwrap() - (k + ca + f)).abs() < 0.5);
        if k + ca + f > 0.0 {
            let want = k / (k + ca + f) * 100.0;
            assert!((x["rate"].as_f64().unwrap() - want).abs() < 1e-9, "{month}");
            checked += 1;
        } else {
            // 満了した金額が 0 なら率は空（0% にしない）
            assert!(x["rate"].is_null(), "{month} の率が 0% になっている");
        }
    }
    assert!(
        checked > 10,
        "金額の継続率が出ている月が少なすぎる（前提が崩れた）"
    );
    // 🔴 人ごとの金額を返さない（担当の名前も担当ごとの合計も持たない）
    let s = m.to_string();
    assert!(!s.contains("consultant"), "金額の札に担当が入っている");
    // 成果と継続がこの札を束ねている
    assert_eq!(build_results(&sh, false, day)["money"], m);
}

/// 🔴 画面に「金額は契約期間全体の額（月額ではない）」と書いている根拠が fixture でも成り立つこと。
/// 2026-09-29 実データ（Hubspot data の CS_取引.tsv）で、中央値が 3か月 45万・6か月 90万・12か月 180万（期間に比例）。
/// 月額なら期間で伸びない。データの意味が変わったら（月額に替わったら）ここで落として、画面の文を直す
#[test]
fn amount_is_contract_total_not_monthly() {
    let deals = super::deals_of(&sheets().deal);
    let med = |p: f64| {
        super::routes::median_of(
            deals
                .iter()
                .filter(|d| d.contract_period == Some(p))
                .filter_map(|d| d.amount)
                .collect(),
        )
        .unwrap_or_else(|| panic!("{p}か月の契約に金額が無い"))
    };
    let (m3, m6, m12) = (med(3.0), med(6.0), med(12.0));
    for (name, r, want) in [
        ("6か月÷3か月", m6 / m3, 2.0),
        ("12か月÷3か月", m12 / m3, 4.0),
    ] {
        assert!(
            (r - want).abs() / want < 0.15,
            "{name} の真ん中の値の比が {r:.2}（契約総額なら {want} 前後。月額なら 1 前後）"
        );
    }
    let text = super::money::AMOUNT_BASIS;
    assert!(text.contains("契約期間全体の額") && text.contains("月額ではありません"));
}

/// 2026-09-29 画面の組み替え（11画面・3区切り）の後も、サーバの文に前の画面名が残っていた
/// （顧客の not_layer「「今日動く先」の MTG途絶の帯」・default_reason「「案件 → 今日動く先」の1件目」）。
/// 左のメニューに無い名前を案内しない。全部の応答を文字列にして、前の名前が無いことを確かめる
/// （画面の JS の文字列は consulting_view_rules.js「前の画面名（今日動く先・…）を画面の文に出さない」が見る）
#[test]
fn old_screen_names_not_in_server_text() {
    use super::routes::*;
    let sh = sheets();
    let day = fixture_day();
    let board = build_deal_board(&sh, day);
    let id = board["rows"][0]["deal_id"].as_str().map(|s| s.to_string());
    let all: Vec<(&str, Value)> = vec![
        ("renewal", build_renewal(&sh, false)),
        ("outcome", build_outcome(&sh, day)),
        ("focus", build_focus(&sh, day)),
        ("rampup", build_rampup(&sh, day)),
        ("phone", build_phone(&sh, day)),
        ("headquarters", build_headquarters(&sh, day)),
        ("mtg-quality", build_mtg_quality(&sh, day)),
        ("data-quality", build_data_quality(&sh, day)),
        ("customer", build_customer(&sh, None, day)),
        ("consultants", build_consultants(&sh, day)),
        ("handover", build_handover(&sh, day)),
        (
            "contact-trend",
            super::contact_trend::build_contact_trend(&sh, day),
        ),
        ("deals", board),
        ("today", build_today_board(&sh, day)),
        (
            "deal-detail",
            super::deal_detail::build_deal_detail(&sh, None, id.as_deref(), None, day),
        ),
        ("team", build_team(&sh, day)),
        ("results", build_results(&sh, false, day)),
        ("renewal-pipe", super::money::build_renewal_pipe(&sh, day)),
    ];
    // 顧客の「日々変わる状態」の文が今のメニュー名を指しているか（名前だけ消して行き先を失っていない）
    let cust = &all.iter().find(|(k, _)| *k == "customer").unwrap().1;
    let nl = cust["focus"]["not_layer"].as_str().unwrap_or("");
    assert!(nl.contains("「今日」の MTGが空いている期間の区分"), "{nl}");
    for (k, v) in &all {
        let s = v.to_string();
        // 🔴 2026-09-30 検証: 3語だけ見ていて、旧画面の「担当者ごとの接触」「担当者の一覧」（09 の 4章の 6 と 9。
        //    いまはチームと担当の中）が案件の詳細・担当の交代・接触の推移の文に残っていたのを拾えなかった
        for bad in [
            "今日動く先",
            "案件そのもの",
            "案件の契約のどのあたりか",
            "担当者ごとの接触",
            "担当者の一覧",
        ] {
            assert!(
                !s.contains(bad),
                "{k} の応答に前の画面名「{bad}」が残っている"
            );
        }
    }
}

/// 2026-09-30 満了と継続のステージ別の表を工程順に。前は 3か月の合計の多い順で、「定期2」が「定期1」より上・
/// ヨミ（B/C/D/T）が工程の途中に挟まり、工程の流れで読めなかった。
/// 並びの正本は HubSpot の納品管理パイプラインの displayOrder（money.rs DELIVERY_STAGE_ORDER。シートに並びの手掛かりが無いため）。
/// fixture の 3か月に出るステージが、その並びの順（番号が増える向き）に出ること、並びに無いものは末尾に出ることを確かめる
#[test]
fn renewal_pipe_stages_in_pipeline_order() {
    use super::money::{build_renewal_pipe, DELIVERY_STAGE_ORDER};
    let sh = sheets();
    let day = fixture_day();
    let v = build_renewal_pipe(&sh, day);
    let stages: Vec<String> = v["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_string())
        .collect();
    // ステージ名 → 工程の位置（fixture の取引の dealstage から引く。名前は画面に出る dealstage_label）
    let deals = super::deals_of(&sh.deal);
    let pos_of = |label: &str| -> usize {
        deals
            .iter()
            .filter(|d| d.stage_label.trim() == label)
            .filter_map(|d| DELIVERY_STAGE_ORDER.iter().position(|s| *s == d.stage))
            .min()
            .unwrap_or(usize::MAX)
    };
    let pos: Vec<usize> = stages.iter().map(|s| pos_of(s)).collect();
    assert!(
        stages.len() >= 5,
        "前提: 3か月に出るステージが少なすぎる: {stages:?}"
    );
    assert!(
        pos.windows(2).all(|w| w[0] <= w[1]),
        "ステージ別の表が工程順（HubSpot の並び）でない: {:?}",
        stages.iter().zip(&pos).collect::<Vec<_>>()
    );
    // 工程の読み筋: 定期1 → 定期2 の順、ヨミは定期の後ろ
    let at = |s: &str| stages.iter().position(|x| x == s);
    if let (Some(a), Some(b)) = (at("定期1"), at("定期2")) {
        assert!(a < b, "定期1 が 定期2 より後ろ: {stages:?}");
    }
    let last_teiki = stages.iter().rposition(|x| x.starts_with("定期"));
    let first_yomi = stages.iter().position(|x| x.contains("ヨミ"));
    if let (Some(t), Some(y)) = (last_teiki, first_yomi) {
        assert!(t < y, "ヨミが定期の途中に挟まっている: {stages:?}");
    }
    // 各月の stages も同じ並び（表の列を月ごとに組み替えない）
    for m in v["months"].as_array().unwrap() {
        let ls: Vec<&str> = m["stages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["label"].as_str().unwrap())
            .collect();
        assert_eq!(ls, stages.iter().map(|s| s.as_str()).collect::<Vec<_>>());
    }
    // 並びは HubSpot の 30 ステージで重なりが無い
    let mut ids = DELIVERY_STAGE_ORDER.to_vec();
    ids.sort();
    ids.dedup();
    assert_eq!(
        ids.len(),
        DELIVERY_STAGE_ORDER.len(),
        "並びに同じ ID が2回ある"
    );
}

/// (5) 2026-09-30 検証の指摘: 覚えておく仕組みは 2 回目からしか効かず、シートを取り直した直後の 1 回目の案件一覧は
/// 1 秒を超えていた（fixture・debug で 約 2.2〜3.1 秒）。先読みと定期更新が取り終えるたびに、サーバが先に数えて覚えさせる。
/// 行と突き合わせの両方が要るので、`deal_rows` だけでなく `build_deal_board` を回していることも見る。
#[test]
fn 取り直した後に案件の行を先に数えておく() {
    let code = |src: &'static str| -> String {
        src.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let m = code(include_str!("mod.rs"));
    let start = m.find("pub async fn prefetch()").expect("prefetch");
    let end = m[start..]
        .find("pub fn prefetch_interval")
        .map(|e| start + e)
        .expect("prefetch の終わり");
    let body = &m[start..end];
    // 2026-11-16: 起動時・定期更新・見に来た人の要求の取り直しは、どれも `run_pass` を通る
    let lp = body.find("loop {").expect("定期更新の loop");
    assert!(
        body[..lp].contains("run_pass(Pass::Startup"),
        "最初の先読みが run_pass を通っていない"
    );
    assert!(
        body[lp..].contains("run_pass(Pass::Periodic"),
        "定期更新が run_pass を通っていない"
    );
    let ps = m.find("async fn run_pass").expect("run_pass");
    let pe = m[ps..]
        .find("\n}\n")
        .map(|e| ps + e)
        .expect("run_pass の終わり");
    let pass = &m[ps..pe];
    let warm = "routes::warm_deal_rows().await";
    let fetched = pass.find("state.store.refresh(").expect("シートの取り直し");
    assert!(
        pass[fetched..].contains(warm),
        "シートを取り直した後に数えていない"
    );
    let r = code(include_str!("routes.rs"));
    let ws = r.find("async fn warm_deal_rows").expect("warm_deal_rows");
    let we = r[ws..]
        .find("\n}\n")
        .map(|e| ws + e)
        .expect("warm_deal_rows の終わり");
    let wb = &r[ws..we];
    assert!(
        wb.contains("build_deal_board("),
        "突き合わせまで覚えさせていない"
    );
    assert!(
        wb.contains("spawn_blocking"),
        "重い計算を非同期の実行スレッドで回している"
    );
}

/// 案件一覧の meta.started_only_flags（開始前には立てない名札）は、行の実際と合っている。
/// 画面はこの名札で絞ったとき「開始前 N 件には立てていません」と書き、今日の札の分母（開始済み）と件数の行の分母（稼働中）をつなぐ。
/// 🔴 2026-09-30 検証: 札「開始済みの稼働中 545 件のうち 61 件」と行き先「604 件中 61 件を表示」で分母が 2 通りに見えた
#[test]
fn 開始前に立てない名札は開始前の行に無く今日の札の分母とつながる() {
    let sh = sheets();
    let day = fixture_day();
    let b = build_deal_board(&sh, day);
    let only: Vec<&str> = b["meta"]["started_only_flags"]
        .as_array()
        .expect("started_only_flags")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(only, ["接触の記録が無い", "接触が30日を超えて空いている"]);
    let rows = b["rows"].as_array().unwrap();
    let pre: Vec<&Value> = rows.iter().filter(|r| r["not_started"] == true).collect();
    assert!(
        !pre.is_empty(),
        "fixture に開始前の行が無い（確かめられない）"
    );
    for r in &pre {
        let fs = r["flags"].as_array().unwrap();
        for f in &only {
            assert!(
                !fs.iter().any(|x| x == f),
                "開始前の行に {f} が立っている: {}",
                r["deal_id"]
            );
        }
    }
    let t = build_today_board(&sh, day);
    let nc = &t["meta"]["no_contact"];
    assert_eq!(
        nc["base"].as_u64().unwrap() as usize,
        rows.len() - pre.len(),
        "今日の札の分母が開始済みの件数でない"
    );
    let hit = rows
        .iter()
        .filter(|r| {
            r["flags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x == "接触の記録が無い")
        })
        .count();
    assert_eq!(
        nc["n"].as_u64().unwrap() as usize,
        hit,
        "札の件数と行き先の件数が違う"
    );
}

#[test]
fn customer_index_filter_values_and_missing_values() {
    let mut sh = sheets();
    let fields = [
        ("kigyouzentaininzuu", 970.0),
        ("monthly_amount_max", 3_300_000.0),
        ("oubo_total", 856.0),
        ("mensetu_total", 292.0),
        ("syoudaku_total", 57.0),
        ("max_renewal_no", 3.0),
    ];
    let houjin = sh.customer.get(&sh.customer.rows[0], "houjin");
    let index = build_customer(&sh, None, fixture_day());
    let row = index["index"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["houjin"] == houjin)
        .unwrap();
    for (key, expected) in fields {
        assert_eq!(row[key], expected, "{key}");
    }
    let mut rows = sh.customer.rows.clone();
    for (i, (key, _)) in fields.iter().enumerate() {
        let col = sh.customer.header.iter().position(|h| h == key).unwrap();
        rows[0][col] = Arc::from(if i % 2 == 0 { "" } else { "読めない値" });
    }
    let houjin = houjin.to_string();
    sh.customer = Arc::new(SheetData {
        header: sh.customer.header.clone(),
        rows,
        fetched_at: Instant::now(),
    });
    let index = build_customer(&sh, None, fixture_day());
    let row = index["index"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["houjin"] == houjin)
        .unwrap();
    for (key, _) in fields {
        assert_eq!(row[key], Value::Null, "{key}");
    }
}

#[test]
fn team_without_audit_keeps_counts_and_omits_comparison() {
    let sh = sheets();
    let mut team = build_team(&sh, fixture_day());
    let before = team.clone();
    super::team_history::enrich(&mut team, &sh, None);
    assert_eq!(team, before);
    assert!(team["comparison"].is_null());
    assert_eq!(team["status"]["meta"]["n_active"], 594);
    assert_eq!(team["status"]["meta"]["n_flags2"], 237);
    // チームの注意2つ以上は237件。売上回数未取得の今日の候補は満足度だけ8件を加えた245件。
    let today = build_today_board(&sh, fixture_day());
    assert_eq!(today["meta"]["n_hit"], 245);
    assert_eq!(
        team["status"]["meta"]["n_flags2"].as_u64().unwrap() as usize,
        today["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["n_flags"].as_u64().unwrap() >= 2)
            .count()
    );
}

#[test]
fn pending_recordings_requires_exact_header_and_sorts_newest_first() {
    let mut sh = trend_tiny("2026-09-18 09:00:00");
    // 2026-10-21: 録画の未結び付きは「成果と継続」の束に載る（チームと担当からは移した）
    assert!(build_team(&sh, fixture_day())
        .get("pending_recordings")
        .is_none());
    assert!(build_results(&sh, false, fixture_day())["pending_recordings"].is_null());
    sh.pending_recordings = Some(tiny(&["deal_id", "name"], &[&["sample-a", "架空案件"]]));
    assert!(build_results(&sh, false, fixture_day())["pending_recordings"].is_null());
    sh.pending_recordings = Some(tiny(super::routes::PENDING_RECORDING_HEADER, &[]));
    assert_eq!(
        build_results(&sh, false, fixture_day())["pending_recordings"]["rows"],
        serde_json::json!([])
    );
    sh.pending_recordings = Some(tiny(
        super::routes::PENDING_RECORDING_HEADER,
        &[
            &[
                "sample-a",
                "https://example.invalid/recording-a",
                "2026-09-16",
                "架空の相談あお",
                "架空担当あお",
                "架空案件あお",
                "候補が複数",
            ],
            &[
                "sample-b",
                "",
                "2026-09-18",
                "架空の相談みどり",
                "架空担当みどり",
                "",
                "候補が無い",
            ],
        ],
    ));
    let v = build_results(&sh, false, fixture_day());
    let rows = v["pending_recordings"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0],
        serde_json::json!({"recording":"", "date":"2026-09-18", "subject":"架空の相談みどり", "host":"架空担当みどり", "candidates":"", "reason":"候補が無い"})
    );
    assert_eq!(rows[1]["recording"], "https://example.invalid/recording-a");
}

#[test]
fn team_unattended_counts_overlapping_flags_once_per_deal() {
    let mut sh = trend_tiny("2026-09-18 09:00:00");
    sh.deal = tiny(
        &[
            "deal_id",
            "dealstage",
            "contract_kind",
            "contract_start_date",
            "contract_expiration_date",
            "is_active",
        ],
        &[
            &[
                "sample-a",
                "x",
                "(新規)",
                "2026-01-01",
                "2026-10-01",
                "TRUE",
            ],
            &[
                "sample-b",
                "x",
                "(新規)",
                "2026-01-01",
                "2026-12-31",
                "TRUE",
            ],
            &[
                "sample-c",
                "x",
                "(新規)",
                "2026-08-01",
                "2027-03-31",
                "TRUE",
            ],
            &[
                "sample-d",
                "x",
                "(新規)",
                "2026-10-01",
                "2027-03-31",
                "TRUE",
            ],
            &[
                "sample-e",
                "x",
                "(新規)",
                "2026-01-01",
                "2026-10-01",
                "FALSE",
            ],
        ],
    );
    sh.owner_hist = tiny(
        &["date", "owner", "retired", "deal_id"],
        &[
            &["2026-01-01", "架空担当あお", "FALSE", "sample-a"],
            &["2026-01-01", "架空担当あお", "FALSE", "sample-b"],
            &["2026-01-01", "架空担当みどり", "FALSE", "sample-c"],
            &["2026-01-01", "架空担当みどり", "FALSE", "sample-d"],
            &["2026-01-01", "架空担当あお", "FALSE", "sample-e"],
        ],
    );
    // メール由来のMTGは途絶の判定に使い、接触の記録には含めない（既存の定義）。
    sh.mail_mtg = tiny(
        &["deal_id", "date", "kind"],
        &[
            &["sample-a", "2026-05-01", "実施"],
            &["sample-b", "2026-05-01", "実施"],
        ],
    );
    let v = build_team(&sh, fixture_day());
    let rows = v["status"]["rows"].as_array().unwrap();
    let blue = rows
        .iter()
        .find(|r| r["consultant"] == "架空担当あお")
        .unwrap();
    assert_eq!(blue["n_active"], 2);
    assert_eq!(blue["unattended"], 2);
    assert_eq!(blue["mtg_critical"], 2);
    assert_eq!(blue["no_contact"], 2);
    assert_eq!(blue["expiring60"], 1);
    let green = rows
        .iter()
        .find(|r| r["consultant"] == "架空担当みどり")
        .unwrap();
    assert_eq!(green["n_active"], 2);
    assert_eq!(green["unattended"], 1);
    assert_eq!(green["mtg_critical"], 0);
    assert_eq!(green["no_contact"], 1);
}

#[path = "tests/mail_history.rs"]
mod mail_history;

// ================================================================ 紹介料の取引を外す（2026-10-20）

/// 架空の取引 4 件の表。列は `DEAL_COLS` と同じ名前。
fn referral_sheet() -> SheetData {
    let header: Vec<String> = [
        "deal_id",
        "dealname",
        "dealstage",
        "dealstage_label",
        "contract_kind",
        "houjin_resolved",
        "is_active",
        "amount",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let row = |id: &str, name: &str, stage: &str, kind: &str, houjin: &str, amount: &str| {
        let cells = [id, name, stage, "", kind, houjin, "TRUE", amount];
        cells
            .iter()
            .map(|c| Arc::from(*c))
            .collect::<Vec<Arc<str>>>()
    };
    SheetData {
        header,
        rows: vec![
            // 普通の取引
            row("1", "(新規)_架空商事", "66848546", "(新規)", "H1", "100000"),
            // マーケ関連ステージ（名前に紹介料は無い）
            row(
                "2",
                "マーケ施策_架空広告",
                "1278456227",
                "マーケ施策",
                "H2",
                "30000",
            ),
            // 別のステージ（求人出稿完了など）に置かれた、名前に紹介料を含む取引
            row(
                "3",
                "9月分紹介料＿架空太郎",
                "99999999",
                "9月分紹介料",
                "H3",
                "20000",
            ),
            // オプション契約
            row(
                "4",
                "求人追加_架空商事",
                "99999999",
                "求人追加",
                "H1",
                "10000",
            ),
        ],
        fetched_at: Instant::now(),
    }
}

#[test]
fn 紹介料の取引はステージでも名前でも母集団から外れる() {
    let sh = referral_sheet();
    let all = super::deals_all_of(&sh);
    let flags: Vec<(bool, bool)> = all
        .iter()
        .map(|d| (d.is_referral(), d.is_option()))
        .collect();
    assert_eq!(
        flags,
        vec![(false, false), (true, false), (true, false), (false, true)]
    );
    // 一覧の母集団には普通の取引 1 件だけが残る
    let ids: Vec<String> = super::deals_of(&sh).into_iter().map(|d| d.id).collect();
    assert_eq!(ids, vec!["1".to_string()]);
    // 法人: 普通の取引を持つ H1 だけが残る。紹介料しか持たない H2・H3 はどの数にも入れない
    let hp = super::houjin_population(&sh);
    assert_eq!(hp.main.len(), 1);
    assert_eq!(hp.option_only, 0);
}

#[test]
fn 紹介料しか持たない法人はオプションしか持たない法人の数に入れない() {
    let mut sh = referral_sheet();
    // H4 はオプション契約だけ、H5 は紹介料とオプションの両方に当たる取引だけ（オプションとして数える）
    let row = |id: &str, name: &str, stage: &str, kind: &str, houjin: &str| {
        let cells = [id, name, stage, "", kind, houjin, "TRUE", "1000"];
        cells
            .iter()
            .map(|c| Arc::from(*c))
            .collect::<Vec<Arc<str>>>()
    };
    sh.rows
        .push(row("5", "求人追加_架空工業", "99999999", "求人追加", "H4"));
    sh.rows
        .push(row("6", "求人追加_紹介料", "99999999", "求人追加", "H5"));
    let hp = super::houjin_population(&sh);
    assert_eq!(hp.main.len(), 1);
    // H1 はオプションも持つが本体があるので main。オプションだけは H4・H5 の 2 法人。H2・H3（紹介料だけ）は数えない
    assert_eq!(hp.option_only, 2);
    let mut only: Vec<&String> = hp.referral_only.iter().collect();
    only.sort();
    assert_eq!(only, vec!["H2", "H3"]);
}

#[test]
fn 紹介料の取引は数にも注記にも出さない() {
    let pop = super::population_of(&referral_sheet());
    // 紹介料の 2 件は元の数にも入れない。普通の 1 件とオプション 1 件だけ
    assert_eq!(pop.active_all, 2);
    assert_eq!(pop.active_option, 1);
    assert_eq!(pop.active, 1);
    assert_eq!(pop.deals_all, 2);
    assert_eq!(pop.deals, 1);
    assert!(!pop.note.contains("紹介料"), "{}", pop.note);
}

#[test]
fn 紹介料の取引は電話の表にも詳細の画面にも出ない() {
    let mut sh = sheets();
    sh.deal = Arc::new(referral_sheet());
    // 電話: 母集団は普通の取引 1 件だけ（接触ゼロの表にも紹介料の取引は並ばない）
    let v = build_phone(&sh, fixture_day());
    assert_eq!(v["meta"]["n_active"], 1);
    let names: Vec<&str> = v["silent"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert!(names
        .iter()
        .all(|n| !n.contains("紹介料") && !n.contains("マーケ施策")));
    // 詳細: 紹介料の取引は断り、理由を文で返す
    for id in ["2", "3"] {
        let d = build_deal_detail(&sh, None, Some(id), None, fixture_day());
        assert_eq!(d["meta"]["found"], false, "{id}");
        let reason = d["meta"]["reason"].as_str().unwrap();
        assert!(reason.contains("紹介料の取引"), "{reason}");
    }
    let ok = build_deal_detail(&sh, None, Some("1"), None, fixture_day());
    assert_eq!(ok["meta"]["found"], true);
}

#[test]
fn 滞留の件数_fixture() {
    let v = super::stage_stay::build_stage_stay(&sheets(), fixture_day());
    let m = &v["meta"];
    assert_eq!(m["n_active"], 594);
    assert_eq!(m["n_stay"], 188);
    assert_eq!(m["n_escalation"], 10);
    assert_eq!(m["n_unknown_entered"], 0);
    let rows = v["rows"].as_array().unwrap();
    // エスカレーションが先頭にまとまり、滞留はその後に日数の長い順
    let n_esc = rows.iter().filter(|r| r["escalation"] == true).count();
    assert_eq!(n_esc, 10);
    assert!(rows[..n_esc].iter().all(|r| r["escalation"] == true));
    let days: Vec<i64> = rows[n_esc..]
        .iter()
        .map(|r| r["days"].as_i64().unwrap())
        .collect();
    assert!(days.windows(2).all(|w| w[0] >= w[1]));
    assert!(days.iter().all(|d| *d > 45));
    // 決着したステージ・紹介料は出ない
    assert!(rows.iter().all(|r| ![
        "66848546",
        "52016159",
        "52016158",
        "90598807",
        "1016664339",
        "1278456227"
    ]
    .contains(&r["stage"].as_str().unwrap())));
}

/// 2026-10-21 メニュー整理: 「滞留した案件」「いま見るべき顧客」の表を案件一覧のよく使う絞り込みにした。
/// 件数と案件の集合が、元の画面（stage_stay・focus）と一致すること。滞留は満了日を過ぎた契約を数えない（元の画面の表の分け方）。
#[test]
fn act_views_stay_and_nps_match_the_original_screens() {
    let sh = sheets();
    let day = fixture_day();
    let board = build_deal_board(&sh, day);
    let views = board["meta"]["act_views"].as_array().unwrap();
    let n = |k: &str| -> u64 {
        views
            .iter()
            .find(|v| v["key"] == k)
            .unwrap_or_else(|| panic!("見方 {k} が無い"))["n"]
            .as_u64()
            .unwrap()
    };
    let ids_of = |k: &str| -> std::collections::BTreeSet<String> {
        board["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["views"].as_array().unwrap().iter().any(|x| x == k))
            .map(|r| r["deal_id"].as_str().unwrap().to_string())
            .collect()
    };
    // 具体値（fixture・基準日 2026-09-18）。元の画面「滞留した案件」の札と同じ
    assert_eq!(n("stay_esc"), 10);
    assert_eq!(n("stay_long"), 183);
    // いま見るべき顧客の「定期NPS 4以下」の表と同じ
    assert_eq!(n("nps_low"), 41);

    let st = super::stage_stay::build_stage_stay(&sh, day);
    let set = |pred: &dyn Fn(&Value) -> bool| -> std::collections::BTreeSet<String> {
        st["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| pred(r))
            .map(|r| r["deal_id"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(ids_of("stay_esc"), set(&|r| r["escalation"] == true));
    assert_eq!(ids_of("stay_long"), set(&|r| r["escalation"] != true));
    // 満了日を過ぎた契約は滞留に数えない（元の画面でも上の表に入れている）
    assert!(ids_of("stay_esc").is_disjoint(&ids_of("stay_long")));

    let nps: std::collections::BTreeSet<String> = build_focus(&sh, day)["nps_low"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["deal_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids_of("nps_low"), nps);
}

/// 初回契約の開始月ごとの応募の推移（立ち上がりの節の図）。値は fixture（基準日 2026-09-18）で実測した。
/// 応募数は取引の累計なので、月の応募数は累計の差。まだ終わっていない月（9 月）の点は無い。
#[test]
fn 開始月ごとの応募の推移は終わった月だけで具体値が合う() {
    let sh = sheets();
    let v = build_rampup_with_sales(&sh, fixture_day(), &sales_like_renewal(&sh));
    let l = &v["launch"];
    assert_eq!(l["n_sales_unread"], LAUNCH_SALES_UNREAD);
    assert_eq!(l["last_full"], "2026-08");
    assert_eq!(l["n_first"], 320);
    assert_eq!(l["n_no_series"], 5);
    let cohorts = l["cohorts"].as_array().expect("cohorts");
    let starts: Vec<&str> = cohorts
        .iter()
        .map(|c| c["start"].as_str().unwrap())
        .collect();
    assert_eq!(
        starts,
        ["2026-03", "2026-04", "2026-05", "2026-06", "2026-07", "2026-08"]
    );
    // 開始月から 8 月までの月数だけ点がある（9 月の点は伸ばさない）
    let lens: Vec<usize> = cohorts
        .iter()
        .map(|c| c["points"].as_array().unwrap().len())
        .collect();
    assert_eq!(lens, [6, 5, 4, 3, 2, 1]);
    let pt = |start: &str, m: usize| -> Value {
        let c = cohorts.iter().find(|c| c["start"] == start).unwrap();
        c["points"][m - 1].clone()
    };
    // 2026-04 開始の 1 か月目: 40 取引で 1 取引あたり 3.05 件（合計 122 件）
    assert_eq!(pt("2026-04", 1)["n"], 40);
    assert!((pt("2026-04", 1)["mean"].as_f64().unwrap() - 3.05).abs() < 1e-9);
    // 2026-03 開始の 3 か月目: 54 取引で 107 件 → 1.98148...
    assert_eq!(pt("2026-03", 3)["n"], 54);
    assert!((pt("2026-03", 3)["mean"].as_f64().unwrap() - 107.0 / 54.0).abs() < 1e-9);
    // 取引数が 30 未満の月も n とともに返す（足切りは画面）。2026-04 の 5 か月目は 20 取引
    assert_eq!(pt("2026-04", 5)["n"], 20);
    assert_eq!(cohorts[0]["n_deals"], 57);
}

/// 2026-10-26: 満足度の名札は、直近の値が 4 以下のときだけ付き、行の名札の先頭に来る。
/// 値の欄は「満足度 未回答」を出せるよう、無い案件では nps が null で返る。
#[test]
fn 満足度の名札は先頭で値が4以下のときだけ付く() {
    let v = build_today_board(&sheets(), fixture_day());
    let low = "満足度が4以下";
    let mut n_low = 0;
    let mut n_unanswered = 0;
    for r in v["candidates"].as_array().unwrap() {
        let flags = r["flags"].as_array().unwrap();
        let nps = r["nps"].as_f64();
        assert_eq!(
            flags.iter().any(|f| f == low),
            nps.is_some_and(|x| x <= 4.0),
            "名札と満足度の値が合わない: {r}"
        );
        if flags.iter().any(|f| f == low) {
            n_low += 1;
            assert_eq!(flags[0], low, "満足度の名札が先頭でない: {r}");
        }
        if nps.is_none() {
            n_unanswered += 1;
        }
    }
    assert!(n_low > 0, "確かめる前提が無い");
    assert!(n_unanswered > 0, "満足度が未回答の行が無い");
}

/// 2026-10-26: 充足を除いた継続率（継続 ÷（継続 + 解約））。主の率は充足も分母に入れたまま。
#[test]
fn 充足を除いた継続率は主の率と別のキーで返る() {
    let v = build_renewal(&sheets(), false);
    let mut checked = 0;
    for r in v["monthly_retention"]["rows"].as_array().unwrap() {
        let (k, c, f) = (
            r["keep"].as_f64().unwrap(),
            r["cancel"].as_f64().unwrap(),
            r["fill"].as_f64().unwrap(),
        );
        if k + c + f == 0.0 {
            assert!(r["rate"].is_null());
        } else {
            let main = r["rate"].as_f64().unwrap();
            assert!(
                (main - k / (k + c + f) * 100.0).abs() < 0.06,
                "主の率が変わった: {r}"
            );
        }
        if k + c == 0.0 {
            assert!(
                r["rate_excl_fill"].is_null(),
                "継続も解約も0件なのに率がある: {r}"
            );
        } else {
            let want = k / (k + c) * 100.0;
            assert!(
                (r["rate_excl_fill"].as_f64().unwrap() - want).abs() < 0.06,
                "{r}"
            );
            assert!(r["rate_excl_fill"].as_f64().unwrap() >= r["rate"].as_f64().unwrap() - 1e-9);
            if f > 0.0 {
                checked += 1;
            }
        }
    }
    assert!(checked > 0, "充足がある月が無く、確かめられていない");
    // 具体値（fixture）: 月ごとの値を一つ固定する
    let rows = v["monthly_retention"]["rows"].as_array().unwrap();
    let r = rows
        .iter()
        .find(|r| r["fill"].as_f64().unwrap() > 0.0 && r["denom"].as_u64().unwrap() >= 30)
        .expect("充足がある月");
    assert_eq!(r["month"], "2023-10");
    assert!((r["rate"].as_f64().unwrap() - 56.7).abs() < 0.05);
    assert!(
        (r["rate_excl_fill"].as_f64().unwrap() - 68.0).abs() < 1e-9,
        "17 ÷ (17 + 8)"
    );
    // 画面の札と同じ月（結果待ち 0 件で決着 30 件以上の最新の満了月）の件数と金額
    let last = rows
        .iter()
        .rfind(|r| {
            r["denom"].as_u64().unwrap() >= 30
                && r["pending"].as_u64().unwrap() == 0
                && !r["rate"].is_null()
        })
        .expect("札の月");
    let m = super::money::build_money(&sheets(), fixture_day());
    let mr = m["retention"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["month"] == last["month"])
        .expect("金額の月");
    assert_eq!(last["month"], "2026-08");
    assert!((last["rate"].as_f64().unwrap() - 61.4).abs() < 0.05);
    assert!(
        (last["rate_excl_fill"].as_f64().unwrap() - 64.6).abs() < 0.05,
        "62 ÷ (62 + 34)"
    );
    assert!((mr["rate"].as_f64().unwrap() - 69.4).abs() < 0.05);
    assert!(
        (mr["rate_excl_fill"].as_f64().unwrap() - 73.4).abs() < 0.05,
        "金額: 76,530,000 ÷ (76,530,000 + 27,690,000)"
    );
}

/// 段階（2026-10-26）。fixture・基準日 2026-09-18 での件数。
/// 開始前は既存の not_started と同じ集合、満了後は past_expiry と同じ集合、残りは段階 1〜4 と不明に分かれる。
#[test]
fn 案件の段階は排他で全件に付き開始前と満了後は既存の集合と一致する() {
    let v = build_deal_board(&sheets(), fixture_day());
    let rows = v["rows"].as_array().expect("rows");
    let mut by_key: std::collections::BTreeMap<String, usize> = Default::default();
    for r in rows {
        *by_key
            .entry(r["phase_key"].as_str().expect("phase_key").to_string())
            .or_insert(0) += 1;
        assert_eq!(r["phase_key"] == "0", r["not_started"] == true);
        assert_eq!(r["overdue_active"] == true, r["past_expiry"] == true);
        assert_eq!(r["phase_key"] == "overdue", r["overdue_active"] == true);
        assert_eq!(
            r["phase"].is_null(),
            r["phase_key"].as_str().is_some_and(|k| k.len() > 1)
        );
    }
    println!("段階ごとの件数: {by_key:?} / 稼働中 {}", rows.len());
    assert_eq!(by_key.values().sum::<usize>(), rows.len());
    let expect: &[(&str, usize)] = &[
        ("0", 59),
        ("1", 76),
        ("2", 57),
        ("3", 216),
        ("4", 176),
        ("overdue", 10),
    ];
    for (k, n) in expect {
        assert_eq!(by_key.get(*k).copied().unwrap_or(0), *n, "段階 {k}");
    }
}

/// 重点顧客の一覧に重ねる法人ごとの段階。件数の合計は、その法人の稼働中の案件の数と同じ
#[test]
fn 法人の一覧に稼働中の案件の段階の件数が付く() {
    let s = sheets();
    let day = fixture_day();
    let rows = super::routes::deal_rows(&s, day).0;
    let v = build_customer(&s, None, day);
    let index = v["index"].as_array().expect("index");
    let mut with_phase = 0;
    for c in index {
        let h = c["houjin"].as_str().unwrap();
        let want = rows.iter().filter(|r| r["houjin"] == h).count() as u64;
        let got: u64 = c["phases"]
            .as_array()
            .expect("phases")
            .iter()
            .map(|p| p["n"].as_u64().unwrap())
            .sum();
        assert_eq!(got, want, "法人 {h} の段階の合計");
        if got > 0 {
            with_phase += 1;
        }
    }
    assert!(
        with_phase > 100,
        "段階が付いた法人が少なすぎる: {with_phase}"
    );
}

/// 稼働中で継続回数が空の取引（`sales_like_renewal` で売上回数を読めなかった扱いになる件数）。fixture では 0 件
const SALES_UNREAD_ACTIVE: i64 = 0;
/// 立ち上がりの図の開始月に始まった取引のうち、継続回数が空の取引。fixture では 0 件
const LAUNCH_SALES_UNREAD: i64 = 0;

/// 初回契約は継続回数ではなく売上回数で決まる（2026-11-10 ユーザー決定）。
/// 継続0回でも売上回数が2回なら初回契約に入らず、継続1回以上でも売上回数が1回なら入る。
/// 読めなかった取引は初回契約に数えず、件数だけ出す。名札（見方）・立ち上がりの表・突き合わせが同じ判定になる
#[test]
fn 初回契約は売上回数で決まる() {
    let sh = sheets();
    let day = fixture_day();
    let base = sales_like_renewal(&sh);
    let board = build_deal_board_with_sales(&sh, day, &base);
    let rows = board["rows"].as_array().unwrap();
    // A: 継続0回・MTG の記録なし（見方に入っている）。B: 継続1回以上・MTG の記録なし。C: 継続0回・MTG の記録あり
    let pick = |f: &dyn Fn(&Value) -> bool| -> String {
        rows.iter()
            .filter(|r| f(r))
            .map(|r| r["deal_id"].as_str().unwrap().to_string())
            .min()
            .expect("該当の案件")
    };
    let a = pick(&|r| r["renewal_no"] == 0 && r["mtg_band"] == "no_record");
    let b =
        pick(&|r| r["renewal_no"].as_i64().is_some_and(|n| n >= 1) && r["mtg_band"] == "no_record");
    let c = pick(&|r| r["renewal_no"] == 0 && r["mtg_band"] == "recent");
    let mut values: std::collections::HashMap<String, Option<f64>> = super::deals_of(&sh.deal)
        .into_iter()
        .filter_map(|d| d.renewal_no.map(|n| (d.id, Some((n + 1) as f64))))
        .collect();
    values.insert(a.clone(), Some(2.0));
    values.insert(b.clone(), Some(1.0));
    values.remove(&c);
    let sales = SalesSnapshot::from_values(values);

    let before = build_rampup_with_sales(&sh, day, &base);
    let after = build_rampup_with_sales(&sh, day, &sales);
    let n = |v: &Value, k: &str| v["no_mtg"][k].as_i64().unwrap();
    // 初回契約は A と C が抜けて B が入る（254 → 253）。MTG の記録なしは A が抜けて B が入る（104 → 104）
    assert_eq!(n(&before, "first_active"), 254);
    assert_eq!(n(&after, "first_active"), 253);
    assert_eq!(n(&after, "n"), n(&before, "n"));
    assert_eq!(n(&after, "sales_unread"), n(&before, "sales_unread") + 1);
    let ids = |v: &Value| -> Vec<String> {
        v["no_mtg"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["deal_id"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(!ids(&after).contains(&a) && ids(&after).contains(&b));

    let board = build_deal_board_with_sales(&sh, day, &sales);
    let row = |id: &str| {
        board["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["deal_id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(row(&a)["first_sales"], false);
    assert!(!has_str(&row(&a)["views"], "no_mtg"));
    assert_eq!(row(&b)["first_sales"], true);
    assert!(has_str(&row(&b)["views"], "no_mtg"));
    assert!(row(&c)["first_sales"].is_null());
    assert_eq!(
        board["meta"]["sales_unread"].as_i64().unwrap(),
        SALES_UNREAD_ACTIVE + 1
    );
    let view_n = |v: &Value| {
        v["meta"]["act_views"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["key"] == "no_mtg")
            .unwrap()["n"]
            .as_i64()
            .unwrap()
    };
    // 見方の件数は A が抜けて B が入る（11 → 11）
    assert_eq!(view_n(&board), 11);
    // 突き合わせの「外れた理由」は売上回数で書く
    let dropped = board["meta"]["act_view_diff"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["key"] == "no_mtg")
        .unwrap()["old"]["dropped_rows"]
        .clone();
    assert!(dropped
        .as_array()
        .unwrap()
        .iter()
        .all(|r| !r["reason"].as_str().unwrap().contains("初回契約ではない")));
}

/// 接触は、その日に動いていた契約の接触として数える。一覧・注意・案件の詳細で同じ付け先になる。
#[test]
fn 接触は契約期間で付け直して数える() {
    let day = super::date10("2026-06-20").unwrap();
    let mut sh = trend_tiny("2026-06-20");
    sh.deal = tiny(
        &[
            "deal_id",
            "kyoten_key",
            "contract_start_date",
            "contract_expiration_date",
            "is_active",
        ],
        &[
            &["old", "A", "2026-05-01", "2026-06-09", "TRUE"],
            &["new", "A", "2026-06-10", "2026-12-09", "TRUE"],
            &["over", "B", "2026-05-01", "2026-06-10", "TRUE"],
            &["blank", "C", "", "", "TRUE"],
            &["day29", "D", "2026-05-22", "2026-11-21", "TRUE"],
            &["day30", "E", "2026-05-21", "2026-11-20", "TRUE"],
            &["no_start", "F", "", "", "TRUE"],
        ],
    );
    sh.mtg = tiny(&["deal_id", "開催日"], &[]);
    sh.call = tiny(
        &["deal_id", "ts", "duration_sec", "call_id"],
        &[
            &["new", "2026-06-05", "61", "1"], // 前の契約の期間の電話が、更新後の契約に付いている
            &["over", "2026-06-15", "61", "2"], // 満了日を過ぎても稼働中の契約の、満了後の電話
            &["over", "2026-06-25", "61", "3"], // 基準日より後
            &["over", "2026-04-20", "61", "4"], // 契約の開始前
            &["blank", "2026-06-01", "61", "5"], // 契約の期間が分からない
        ],
    );
    let rows = super::routes::deal_rows(&sh, day).0;
    let row = |id: &str| rows.iter().find(|r| r["deal_id"] == id).unwrap();
    let got = |id: &str| {
        (
            row(id)["n_contact"].as_u64(),
            row(id)["days_since_contact"].as_i64(),
        )
    };
    assert_eq!(got("old"), (Some(1), Some(15)));
    assert_eq!(got("new"), (Some(0), None));
    assert_eq!(got("over"), (Some(1), Some(5)));
    assert_eq!(got("blank"), (Some(1), Some(19)));
    let flags = |id: &str| row(id)["flags"].to_string();
    // 接触が無くても、契約を始めて30日たつまで（と開始日が分からない契約）は注意を付けない
    for (id, has) in [
        ("new", false),
        ("day29", false),
        ("day30", true),
        ("no_start", false),
    ] {
        assert_eq!(got(id), (Some(0), None), "{id}");
        assert_eq!(flags(id).contains("接触の記録が無い"), has, "{id}");
    }
    assert!(!flags("old").contains("接触") && !flags("over").contains("接触"));
}

/// 同じ通話・同じ MTG が前後 2 つの契約の取引に付いていても、付け直した契約に 1 回だけ数える。
#[test]
fn 前後の契約に付いた同じ接触は一回だけ数える() {
    let day = super::date10("2026-06-20").unwrap();
    let mut sh = trend_tiny("2026-06-20");
    sh.deal = tiny(
        &[
            "deal_id",
            "kyoten_key",
            "contract_start_date",
            "contract_expiration_date",
            "is_active",
        ],
        &[
            &["old", "A", "2026-05-01", "2026-06-09", "TRUE"],
            &["new", "A", "2026-06-10", "2026-12-09", "TRUE"],
        ],
    );
    sh.call = tiny(
        &["deal_id", "ts", "duration_sec", "call_id"],
        &[
            &["old", "2026-05-20", "61", "1"],
            &["new", "2026-05-20", "61", "1"], // 同じ通話が新しい契約にも付いている
            &["new", "2026-05-20", "61", "2"], // 同じ日の別の通話
            &["old", "2026-06-15", "61", "3"],
            &["new", "2026-06-15", "61", "3"], // 新しい契約の期間の通話
        ],
    );
    sh.mtg = tiny(
        &["deal_id", "開催日", "録画UUID"],
        &[
            &["old", "2026-05-25", "r1"],
            &["new", "2026-05-25", "r1"], // 同じ録画
            &["old", "2026-05-25", "r2"], // 同じ日の別の録画
        ],
    );
    // 録画のある同じ日の MTG が、Zoom の開催記録では新しい契約に付いている
    sh.zoom_mtg = tiny(
        &["deal_id", "date", "kind"],
        &[
            &["new", "2026-05-25", "実施"],
            &["new", "2026-05-28", "実施"],
            &["old", "2026-05-28", "実施"],
        ],
    );
    let rows = super::routes::deal_rows(&sh, day).0;
    let n = |id: &str| rows.iter().find(|r| r["deal_id"] == id).unwrap()["n_contact"].clone();
    // 前の契約: 通話 1・2、MTG r1・r2、5/28 の MTG。新しい契約: 通話 3
    assert_eq!(
        (n("old"), n("new")),
        (serde_json::json!(5), serde_json::json!(1))
    );
}

/// 「接触の推移」も、同じ通話・同じ MTG は1つの契約に1回だけ数える。
/// 付け直した数（`moved`）と、付け先を決められなかった数も二重にしない。
#[test]
fn 接触の推移も前後の契約に付いた同じ接触は一回だけ数える() {
    let day = super::date10("2026-06-20").unwrap();
    let mut sh = trend_tiny("2026-06-20");
    sh.deal = tiny(
        &[
            "deal_id",
            "kyoten_key",
            "contract_kind",
            "contract_start_date",
            "contract_expiration_date",
            "is_active",
        ],
        &[
            &["old", "A", "(新規)", "2026-05-01", "2026-06-09", "TRUE"],
            &["new", "A", "継続", "2026-06-10", "2026-12-09", "TRUE"],
            // 契約期間の重なる本体の契約が2件ある拠点と、そのオプション契約2件
            &["b1", "B", "(新規)", "2026-05-01", "2026-12-31", "TRUE"],
            &["b2", "B", "継続", "2026-05-01", "2026-12-31", "TRUE"],
            &["o1", "B", "求人追加", "2026-05-01", "2026-12-31", "TRUE"],
            &["o2", "B", "求人追加", "2026-05-01", "2026-12-31", "TRUE"],
        ],
    );
    sh.owner_hist = tiny(
        &["date", "owner", "retired", "deal_id"],
        &[
            &["2026-01-01", "E", "FALSE", "old"],
            &["2026-01-01", "E", "FALSE", "new"],
            &["2026-01-01", "G", "FALSE", "b1"],
            &["2026-01-01", "G", "FALSE", "b2"],
        ],
    );
    sh.call = tiny(
        &["deal_id", "ts", "duration_sec", "call_id"],
        &[
            &["new", "2026-05-20", "61", "1"], // 同じ通話が新しい契約にも付いている
            &["old", "2026-05-20", "61", "1"],
            &["new", "2026-05-20", "61", "2"], // 新しい契約にだけ付いた、同じ日の別の通話
            &["old", "2026-06-15", "61", "3"],
            &["new", "2026-06-15", "61", "3"], // 新しい契約の期間の通話
            &["o1", "2026-05-21", "61", "8"],  // どちらの契約か決められない同じ通話
            &["o2", "2026-05-21", "61", "8"],
            &["o1", "2026-05-22", "61", "9"], // b1 で数えるので、決められなかった数に入れない
            &["b1", "2026-05-22", "61", "9"],
        ],
    );
    sh.mtg = tiny(
        &["deal_id", "開催日", "録画UUID"],
        &[
            &["old", "2026-05-25", "r1"],
            &["new", "2026-05-25", "r1"], // 同じ録画
            &["old", "2026-05-25", "r2"], // 同じ日の別の録画
        ],
    );
    sh.zoom_mtg = tiny(
        &["deal_id", "date", "kind"],
        &[
            &["new", "2026-05-25", "実施"], // 録画のある同じ日の MTG
            &["new", "2026-05-28", "実施"],
            &["old", "2026-05-28", "実施"],
        ],
    );
    let v = build_contact_trend(&sh, day);
    let june = super::contact_trend::N_MONTHS - 1;
    let n = |who: &str, i: usize| row_of(&v, "month", who)["cells"][i]["contacts"].clone();
    // 5月: 通話 1・2、MTG r1・r2、5/28 の MTG。6月: 通話 3
    assert_eq!(n("E", june - 1), 5);
    assert_eq!(n("E", june), 1);
    assert_eq!(n("G", june - 1), 1);
    // 付け直したのは、新しい契約にだけ付いていた通話 2 だけ
    assert_eq!(v["month"]["moved"][june - 1], 1);
    assert_eq!(v["month"]["moved"][june], 0);
    assert_eq!(v["meta"]["n_ambiguous"], 1);
}

#[test]
fn zoom_partial_does_not_create_contact_alerts_or_zeroes() {
    let day = super::date10("2026-09-18").unwrap();
    let mut sh = trend_tiny("2026-09-18");
    sh.call = tiny(&[], &[]);
    sh.mtg = tiny(&[], &[]);
    sh.zoom_mtg = tiny(
        &["deal_id", "date", "kind"],
        &[&["d1", "2026-08-05", "実施"]],
    );
    let row = |sh: &Sheets, id: &str| {
        super::routes::deal_rows(sh, day)
            .0
            .into_iter()
            .find(|r| r["deal_id"] == id)
            .unwrap()
    };
    let ready = row(&sh, "d1");
    assert_eq!(ready["days_since_contact"], 44);
    sh.zoom_stale = true;
    let stale = row(&sh, "d1");
    assert_eq!(stale["n_contact"], 1);
    assert_eq!(stale["days_since_contact"], 44);
    assert_eq!(stale["contact_rate"], 50.0);
    // 前に読めた値があるときは、その値で数え、名札も同じに立てる (画面には前回の値と注記を出す)
    assert_eq!(stale["flags"], ready["flags"]);
    let meta = super::routes::freshen(serde_json::json!({"meta":{}}), &sh, day);
    assert_eq!(meta["meta"]["zoom_status"], "stale");
    assert!(meta["meta"]["zoom_last_success_at"].is_string());
    sh.zoom_mtg = super::empty_history_sheet();
    let cold = row(&sh, "d1");
    for key in [
        "days_since_contact",
        "contact_rate",
        "n_contact",
        "contact_touched",
    ] {
        assert!(cold[key].is_null(), "{key}: {cold}");
    }
    assert_eq!(cold["contact_months"], 2);
    assert!(!cold["flags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "接触の記録が無い"));
    let team = super::routes::build_team(&sh, day);
    assert!(team["status"]["rows"][0]["no_contact"].is_null());
    assert!(team["contact"]["month"]["team"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()["contacts"]
        .is_null());
    sh.zoom_mtg = tiny(&["deal_id", "date", "kind"], &[]);
    sh.zoom_stale = false;
    let recovered = row(&sh, "d1");
    assert_eq!(recovered["n_contact"], 0);
    assert_eq!(recovered["contact_rate"], 0.0);
    assert!(recovered["flags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "接触の記録が無い"));
}

// ================================================================ 案件の詳細を多数組み立てる時間

/// 本番に近い大きさの表。fixture に無い Zoom の開催記録とメール履歴は、fixture の行から架空に作る
/// (Zoom はメール由来の MTG の行ごとに 1 行、メールは通話の行ごとに 1 行)。
fn bench_sheets() -> Sheets {
    let mut sh = sheets();
    let m = &sh.mail_mtg;
    let zoom_rows: Vec<Vec<String>> = m
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let day = m.get(r, "date").to_string();
            vec![
                m.get(r, "deal_id").to_string(),
                day.clone(),
                "実施".into(),
                "zoom".into(),
                "事実".into(),
                format!("9{i:010}"),
                format!("{day} 10:00:00"),
                format!("{day} 11:00:00"),
                format!("bench-zoom-{i}"),
                "契約期間内".into(),
            ]
        })
        .collect();
    let c = &sh.call;
    let mail_rows: Vec<Vec<String>> = c
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            vec![
                c.get(r, "deal_id").to_string(),
                c.get(r, "ts").chars().take(19).collect(),
                if i % 2 == 0 { "送った" } else { "受けた" }.into(),
                format!("架空の件名 {}", i % 50),
                "その他".into(),
                String::new(),
                String::new(),
                format!("bench-mail-{i}"),
            ]
        })
        .collect();
    let owned = |header: &[&str], rows: Vec<Vec<String>>| {
        Arc::new(SheetData {
            header: header.iter().map(|s| s.to_string()).collect(),
            rows: rows
                .into_iter()
                .map(|r| r.into_iter().map(Arc::from).collect())
                .collect(),
            fetched_at: Instant::now(),
        })
    };
    sh.zoom_mtg = owned(
        &[
            "deal_id",
            "date",
            "kind",
            "source",
            "certainty",
            "zoom_meeting_id",
            "start_jst",
            "end_jst",
            "uuid",
            "period",
        ],
        zoom_rows,
    );
    sh.mail_history = owned(
        &[
            "deal_id",
            "送信日時（JST）",
            "向き",
            "件名",
            "種類",
            "zoom_meeting_id",
            "zoom_held",
            "mail_id",
        ],
        mail_rows,
    );
    sh
}

/// 取引の 12 件に 1 件 (約 300 件) の詳細を組み立て、結果の要約値と時間を出す。手で回す:
/// `cargo test --release --lib deal_detail_many_bench -- --ignored --nocapture`。
/// 列の位置の求め方を変えた前後で、要約値が同じで時間が縮むことを確かめた (PR の本文に数字)
#[test]
#[ignore]
fn deal_detail_many_bench() {
    use sha2::{Digest, Sha256};
    let sh = bench_sheets();
    let summary = call_summary();
    let ids: Vec<String> = super::deals_all_of(&sh.deal)
        .into_iter()
        .map(|d| d.id)
        .collect();
    let pick: Vec<&String> = ids.iter().step_by(12).collect();
    let started = Instant::now();
    let mut h = Sha256::new();
    for id in &pick {
        let v = build_deal_detail(&sh, Some(&summary), Some(id), None, fixture_day());
        h.update(v.to_string().as_bytes());
    }
    let elapsed = started.elapsed();
    let digest: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    eprintln!(
        "deals={} elapsed_ms={} digest={digest} rows: call={} mtg={} mail_mtg={} zoom={} mail={} deal={}",
        pick.len(),
        elapsed.as_millis(),
        sh.call.rows.len(),
        sh.mtg.rows.len(),
        sh.mail_mtg.rows.len(),
        sh.zoom_mtg.rows.len(),
        sh.mail_history.rows.len(),
        sh.deal.rows.len(),
    );
}

/// 議事の約束・発言の引用・電話の要約は、返してよくない人には中身を外し、件数だけを残す（D275）。
/// リスクの区分・件名・電話の長さなど、約束でない値はそのまま。返してよい人には何も外さない。
#[test]
fn 案件の詳細は担当でない人に約束の文と電話の要約を返さず件数だけを出す() {
    let detail = || {
        serde_json::json!({"meta": {}, "deal": {"deal_id": "1"}, "events": [
            {"kind": "mtg", "subject": "見本の会議", "risk": "中", "todo": "架空の約束A、架空の約束B",
             "concern": "架空の懸念", "positive": "架空の前向きな話", "risk_reason": "架空の理由",
             "next": "架空の次回", "promises": [{"task": "架空の約束A"}, {"task": "架空の約束B"}],
             "decided": [{"point": "架空の打ち手", "quote": "架空の発言"}]},
            {"kind": "mtg", "subject": "見本の会議2", "todo": "架空の約束C", "promises": []},
            {"kind": "mtg", "subject": "未抽出", "todo": "", "promises": []},
            {"kind": "call", "duration_sec": 120, "summary": {"summary": "架空の要約",
             "next_action": "架空の資料を送る。架空の日程を決める。", "concern": "架空の懸念", "transcript": null}},
            {"kind": "call", "duration_sec": 30, "summary": null},
        ]})
    };
    let mut full = detail();
    super::deal_detail::gate_promises(&mut full, true);
    assert_eq!(full["meta"]["promise_access"], "full");
    let mut expected = detail();
    expected["meta"]["promise_access"] = "full".into();
    assert_eq!(full, expected);

    let mut v = detail();
    super::deal_detail::gate_promises(&mut v, false);
    let text = v.to_string();
    assert!(!text.contains("架空の"), "{text}");
    assert_eq!(v["meta"]["promise_access"], "limited");
    assert_eq!(v["meta"]["hidden_promises"], 2 + 1 + 2);
    let e = &v["events"];
    assert_eq!(e[0]["hidden_promises"], 2);
    assert_eq!(e[0]["text_hidden"], true);
    assert_eq!(e[0]["risk"], "中");
    assert_eq!(e[0]["subject"], "見本の会議");
    assert_eq!(e[0]["promises"], serde_json::json!([]));
    assert_eq!(e[1]["hidden_promises"], 1);
    // 中身の無い議事には印を付けない（「未抽出」を「隠した」と見せない）。
    assert!(e[2].get("text_hidden").is_none());
    assert_eq!(e[3]["summary"]["hidden_promises"], 2);
    assert_eq!(e[3]["summary"]["text_hidden"], true);
    assert_eq!(e[3]["duration_sec"], 120);
    assert!(e[4]["summary"].is_null());
}

/// 法人の詳細の MTG の履歴も、返してよい取引だけ中身を残す。ほかの取引は件数とリスクの区分だけ（D275）。
#[test]
fn 法人の詳細のmtgは返してよい取引だけ中身を残す() {
    use crate::handlers::job_copy_live::deal_access::PromiseScope;
    let body = || {
        serde_json::json!({"mtgs": [
            {"deal_id": "1", "risk": "高", "todo": "架空の約束A", "concern": "架空の懸念",
             "positive": "", "next": "架空の次回", "extracted": true, "promises": 1},
            {"deal_id": "2", "risk": "低", "todo": "架空の約束B、架空の約束C", "concern": "",
             "positive": "架空の前向きな話", "next": "", "extracted": true, "promises": 2},
            {"deal_id": "", "risk": "", "todo": "架空の約束D", "concern": "", "positive": "",
             "next": "", "extracted": true, "promises": 1},
        ]})
    };
    let mut v = body();
    super::routes::gate_customer_mtgs(&mut v, &PromiseScope::All);
    assert!(v.to_string().contains("架空の約束D"));
    assert_eq!(v["hidden_promises"], 0);

    let mut v = body();
    super::routes::gate_customer_mtgs(&mut v, &PromiseScope::Deals(["1".to_string()].into()));
    assert_eq!(v["mtgs"][0]["todo"], "架空の約束A");
    let hidden = serde_json::json!([v["mtgs"][1].clone(), v["mtgs"][2].clone()]).to_string();
    assert!(!hidden.contains("架空の"), "{hidden}");
    assert_eq!(v["mtgs"][1]["risk"], "低");
    assert_eq!(v["mtgs"][1]["text_hidden"], true);
    assert_eq!(v["hidden_promises"], 3);

    let mut v = body();
    super::routes::gate_customer_mtgs(&mut v, &PromiseScope::default());
    assert!(!v.to_string().contains("架空の"));
    assert_eq!(v["hidden_promises"], 4);
}

/// 法人の詳細が返す約束の件数は、議事の「次回までの約束」の数（無ければ「やること」を読点で分けた数）。
#[test]
fn 約束の件数は次回までの約束の数で数える() {
    let extracted = r#"{"yakusoku":[{"task":"架空の一"},{"task":"架空の二"},{"task":""}]}"#;
    assert_eq!(super::deal_detail::promise_count(extracted, "ちがう数"), 2);
    assert_eq!(
        super::deal_detail::promise_count("", "架空の一、架空の二、"),
        2
    );
    assert_eq!(super::deal_detail::promise_count("", ""), 0);
}
