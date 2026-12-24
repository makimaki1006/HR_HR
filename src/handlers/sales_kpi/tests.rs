//! 営業KPI: 実データでの突き合わせ
//!
//! 🔴 2026-10-09: 公開リポジトリに置くため、実データを仮名化した（列・行数・数値・日付は元のまま）。
//!   ID（取引・担当・通話・録画）は桁数をそろえた別の値に、伏字のハッシュも別の値に置き換え、
//!   ファイルをまたいだ対応（結合）は保っている。人名は「担当NN」、チーム名は「第Nチーム」、
//!   MTG の自由記述と抽出結果は短い作文に置き換えた。実データを fixture に戻さないこと。
//!
//! `tests/fixtures/sales_kpi/` にある TSV は、本番のスプレッドシートから
//! そのまま落としたもの。ただし **このリポジトリは public** なので、
//! 集計に使っていない列は落としてある（取引名＝顧客の会社名、
//! Zoomメール／メール＝社員のメールアドレス、在籍／出どころ）。
//! 落とす列は Hubspot リポジトリ `scripts/sales_kpi/make_fixture.py` の
//! `DROP_COLUMNS` にある。
//!
//! なぜ自作のテストデータを使わないか:
//!   架電クオリティを Rust へ移したとき、テストデータを自作していたせいで
//!   「存在しない列名を読んで常に 0」というバグを検出できなかった。
//!   列名の取り違えは実データでしか見つからない。
//!
//! 期待値は Python 版（これまで現場に見せていた画面 `genba_data.json`）の実測値。
//! 2026-09-04 時点のもので、シートも同じ日の内容。

use std::sync::Arc;

use chrono::NaiveDate;
use serde_json::{json, Value};

use super::routes::build_payload;
use super::{members_of, Counts, Sheets};
use crate::handlers::call_quality::sheets::SheetData;

/// Python 版を動かした日。ここを変えると期待値も変わる。
///
/// 🔴 **fixture を取り直しても、ここは 2026-09-04 に固定したままにする**
/// （期待値が動かない方が安定するため。2026-09-07 ユーザー判断）。
/// そのぶん、取り直した fixture は判定日より新しい行を含むことがある。
/// 実際に 2026-09-06 まで架電が入った fixture で「9/04 時点」を判定した
/// ことがある。**判定日と fixture の最終日が一致する前提で書かないこと。**
/// 日付や件数は直書きせず、シートから引いて期待値にする。
fn fixture_day() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 9, 4).unwrap()
}

/// シートの列を数字として足す。fixture の取り直しで動く値を、
/// 直書きせずシートから作るために使う。
fn sum_col(sheet: &SheetData, col: &str, keep: impl Fn(&[Arc<str>]) -> bool) -> i64 {
    sheet
        .rows
        .iter()
        .filter(|r| keep(r))
        .map(|r| {
            sheet
                .get(r, col)
                .replace(',', "")
                .parse::<i64>()
                .unwrap_or(0)
        })
        .sum()
}

fn fixture_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sales_kpi")
}

fn load_tsv(name: &str) -> Arc<SheetData> {
    super::fixture::load_tsv(&fixture_dir(), name).unwrap_or_else(|e| panic!("{e:#}"))
}

/// タブ区切りの文字列を1枚のシートにする（`fixture::sheet_from_tsv` と同じ）。
fn sheet_from_tsv(text: &str) -> SheetData {
    super::fixture::sheet_from_tsv(text)
}

/// struct を JSON (`Value`) にする。テストはキー名で引くので、struct 化の前と同じ書き方で読める。
fn payload_of(sheets: &Sheets, day: NaiveDate) -> Value {
    serde_json::to_value(build_payload(sheets, day)).expect("JSON 化")
}

/// `snapshots_of` を JSON の配列にする（同上）。
fn snapshots_json(sheet: &SheetData) -> Vec<Value> {
    super::snapshots_of(sheet)
        .iter()
        .map(|s| serde_json::to_value(s).expect("JSON 化"))
        .collect()
}

fn fixture_sheets() -> Sheets {
    Sheets {
        shodan: load_tsv("KPI営業_商談"),
        apo: load_tsv("KPI営業_アポ"),
        cyomi: load_tsv("KPI営業_Cヨミ"),
        kaden: load_tsv("KPI営業_架電日次"),
        kaden_list: load_tsv("KPI営業_架電リスト"),
        kaden_by_owner: load_tsv("KPI営業_架電リスト_担当別"),
        member: load_tsv("KPI営業_メンバー"),
        meta: load_tsv("KPI営業_取得条件"),
        weekly: load_tsv("KPI営業_週次"),
        kettei: load_tsv("KPI営業_決定者"),
        // 🔴 これだけは本番から落としていない。「内訳」に実名が入るので
        //    `make_fixture.py` の対象に入れておらず、2026-09-29 の実測値（HubSpot を
        //    読み取りで数えたもの）から、内訳の実名を「保管担当01」等に置き換えて置いた。
        list_stock: load_tsv("KPI営業_リスト在庫"),
        all_cached: true,
    }
}

/// `集計対象` 列を落としたメンバーシート。列を足す前の環境の再現で、
/// 「誰も外さない」ときの数字を作るのにも使う。
fn fixture_sheets_counting_everyone() -> Sheets {
    let text = std::fs::read_to_string(format!(
        "{}/tests/fixtures/sales_kpi/KPI営業_メンバー.tsv",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("メンバーの fixture が読めません");
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().expect("見出し").split('\t').collect();
    let keep: Vec<usize> = (0..head.len()).filter(|i| head[*i] != "集計対象").collect();
    let pick = |line: &str| {
        let cells: Vec<&str> = line.split('\t').collect();
        keep.iter()
            .map(|i| cells.get(*i).copied().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\t")
    };
    let mut out = vec![keep.iter().map(|i| head[*i]).collect::<Vec<_>>().join("\t")];
    out.extend(lines.filter(|l| !l.trim().is_empty()).map(pick));
    Sheets {
        member: Arc::new(sheet_from_tsv(&out.join("\n"))),
        ..fixture_sheets()
    }
}

/// 週次シートがまだ無いとき（初回）。落ちずに空配列を返せることを見る。
fn fixture_sheets_without_weekly() -> Sheets {
    Sheets {
        weekly: super::empty_sheet(),
        ..fixture_sheets()
    }
}

/// 決定者・決裁者シートがまだ無いとき（日次同期が新しい版で1度も走っていない環境）。
fn fixture_sheets_without_kettei() -> Sheets {
    Sheets {
        kettei: super::empty_sheet(),
        ..fixture_sheets()
    }
}

fn payload() -> Value {
    payload_of(&fixture_sheets(), fixture_day())
}

/// チーム別の数え上げを全チーム分足す。
fn team_sum(body: &Value, key: &str) -> i64 {
    body["by_team"]
        .as_object()
        .expect("by_team")
        .values()
        .map(|c| c.get(key).and_then(Value::as_i64).unwrap_or(0))
        .sum()
}

#[test]
fn 当月の母集団がpython版と一致する() {
    // Python 版の実測: 当月に商談予定日があるもの 537件
    assert_eq!(team_sum(&payload(), "pool"), 537);
}

#[test]
fn 取ったアポがpython版と一致する() {
    // Python 版の実測: ①取得アポ 245件
    assert_eq!(team_sum(&payload(), "apo"), 245);
}

#[test]
fn cヨミと置きっぱなしがpython版と一致する() {
    let body = payload();
    // Python 版の実測: ⑨Cヨミ 127件（30日以上 39件）
    //
    // 🔴 この 39 は 2026-09-05 に両者を揃えたあとの値。
    // それまで Python は「今日0時 − 突入日時」をミリ秒で引いていたため
    // 2026-08-05 16:31 に入った1件が 29.31日と出て 38件だった。
    // 日付で数える（時刻を見ない）方に統一している。現場は
    // 「8/5に入って今日9/4だから30日」と日付で数えるため。
    // 🔴 127 は「誰も外さない」ときの値。2026-09-08 に集計対象外
    // （HubSpotチーム＝コンサル営業）を入れたので、画面はそのぶん減る。
    // 数を直書きし直すのではなく、除外を無かったことにした版と突き合わせる。
    let all_in = payload_of(&fixture_sheets_counting_everyone(), fixture_day());
    assert_eq!(team_sum(&all_in, "cyomi"), 127);
    assert_eq!(
        team_sum(&body, "cyomi"),
        127 - count_owned(&fixture_sheets().cyomi, &excluded_owners(&fixture_sheets())),
        "Cヨミの減り方が、集計対象外の担当者が持っている件数と合わない"
    );
    assert_eq!(team_sum(&all_in, "cyomi_stale"), 39);
    assert_eq!(
        body["cyomi_stale"].as_array().unwrap().len() as i64,
        team_sum(&body, "cyomi_stale")
    );
}

#[test]
fn 今週と来週の件数がpython版と一致する() {
    let body = payload();
    // Python 版の実測: 今週 260件 / 来週 213件 / アンケート未回収 267件
    assert_eq!(body["week_deals"].as_array().unwrap().len(), 260);
    assert_eq!(body["next_week_deals"].as_array().unwrap().len(), 213);
    assert_eq!(body["anq_missing"].as_array().unwrap().len(), 267);
}

#[test]
fn 仕分けの合計が母集団と一致する() {
    let body = payload();
    let parts: i64 = ["実施", "未実施", "未処理", "これから", "要判定"]
        .iter()
        .map(|k| team_sum(&body, k))
        .sum();
    assert_eq!(
        parts,
        team_sum(&body, "pool"),
        "仕分けの合計が母集団と合わない＝どれにも入らない取引がある"
    );
}

#[test]
fn 個人別の合計がチーム別の合計と一致する() {
    let body = payload();
    for key in [
        "pool",
        "実施",
        "未実施",
        "未処理",
        "これから",
        "apo",
        "cyomi",
    ] {
        let by_person: i64 = body["by_person"]
            .as_object()
            .unwrap()
            .values()
            .map(|c| c.get(key).and_then(Value::as_i64).unwrap_or(0))
            .sum();
        assert_eq!(
            by_person,
            team_sum(&body, key),
            "{key} がチームと個人で食い違う"
        );
    }
}

#[test]
fn bpoは当月と前月の窓でしか数えない() {
    let body = payload();
    let bpo_pool = body["bpo_total"]["pool"].as_i64().unwrap_or(0);
    let pool = team_sum(&body, "pool");
    // Python 版の実測: BPO 129件。窓を外して「値の有無」で数えると 200件中71件が
    // 2025年まで遡る古い日付を拾い、過大になる（2026-09-04 に実データで確認）。
    assert_eq!(bpo_pool, 129);
    assert!(bpo_pool < pool, "BPO が母集団を超えている");
}

/// 現場が数えている実数と、Zoom から作った架電数が合うこと。
///
/// 2026-09-04 に本人へ確認した実数は 206件。判定を "Auto Recorded" だけにして
/// 205件（差 -1）。この1件差は許容している。
///
/// 🔴 以前は**実名の部分一致**で人を引いていたが、**このリポジトリは public** なので
/// fixture から実名を外した（2026-09-11）。氏名で引く書き方自体にも穴があり、
/// 同じ姓の人が名簿に複数いるとどれを掴むかが `people` の並び順に依存する。
/// 架電の行を持たない同姓の人を掴めば 0件で落ちる（実際、名簿には同姓が3名いた）。
/// ownerId は HubSpot の内部IDで、fixture 全体で既に使っている。
const KADEN_ACTUAL_OWNER: &str = "96001782";

#[test]
fn 架電数が現場の実数と合う() {
    let body = payload();
    let today = &body["calls"]["periods"]["today"]["by_person"][KADEN_ACTUAL_OWNER];
    let connected = today["connected"].as_i64().unwrap_or(0);
    assert!(
        (200..=210).contains(&connected),
        "架電数が実数(206)から離れすぎ: {connected}（ownerId {KADEN_ACTUAL_OWNER}）"
    );
    // 名簿に居ること（居ないと画面に ID がそのまま出る）。
    assert!(
        body["people"]
            .as_array()
            .expect("people")
            .iter()
            .any(|p| p["id"].as_str() == Some(KADEN_ACTUAL_OWNER)),
        "実数を突き合わせた担当者が名簿から消えている"
    );
}

#[test]
fn 架電リストの内訳が母数と一致する() {
    let body = payload();
    let cls = &body["kaden"]["cls"];
    let sum: i64 = ["未架電", "未接触", "接触済み"]
        .iter()
        .map(|k| cls[k].as_i64().unwrap_or(0))
        .sum();
    assert_eq!(sum, body["kaden"]["base"].as_i64().unwrap());
    assert!(body["kaden"]["total"].as_i64().unwrap() >= sum);
}

#[test]
fn 予定日が未来のものを未処理にしない() {
    // 当日を境目に入れると、まだ終わっていない商談が「未処理」に落ちて
    // 商談化率が下がる（実際に 41.0% と出て、正しくは 65.2% だった）。
    let body = payload();
    for row in body["week_deals"].as_array().unwrap() {
        if row["past"] == Value::Bool(false) {
            assert_ne!(
                row["kind"], "未処理",
                "予定日が未来なのに未処理になっている: {row}"
            );
        }
    }
}

// ---------------------------------------------------------------- 週次の記録

/// 週次シートは Python 側（Hubspot リポジトリ `scripts/sales_kpi/sync_daily.py`）が
/// 集計して書く唯一のシート。テストデータもその `weekly_cells()` に
/// **上の TSV をそのまま食わせて**作ってあるので、ここで一致を見るということは
/// Python の `classify()` と Rust の `classify()` が同じ判定かを見ていることになる。
///
/// 🔴 `make_fixture.py` が落とすのは7枚（週次を除く全部）。取り直したら、**必ず**
/// `python scripts/sales_kpi/make_weekly_fixture.py <fixtureのディレクトリ>`
/// を続けて流して週次も作り直すこと。片方だけ新しいとここが落ちる。
#[test]
fn 週次の行が画面側の集計と一致する() {
    // 🔴 **両側に集計対象外が入っている前提で比べる**（2026-09-08 に揃えた）。
    // 週次シートを書く Python の `weekly_cells()` も、画面（ここ）も、同じ
    // `KPI営業_メンバー` の `集計対象` 列から同じ相手を落としている。
    // 片方だけに入れると、ここが落ちる（実際に一度そうなって気づいた）。
    // このテストの目的は「Python の classify() と Rust の classify() が同じ判定か」。
    let body = payload();
    let snaps = body["snapshots"]
        .as_array()
        .expect("snapshots が配列でない");
    let cur = snaps
        .iter()
        .find(|s| s["week"] == "2026-W36")
        .expect("fixture の当週（2026-W36）が無い");
    let t = &cur["totals"];

    for (key, got) in [
        ("pool", team_sum(&body, "pool")),
        ("実施", team_sum(&body, "実施")),
        ("未実施", team_sum(&body, "未実施")),
        ("未処理", team_sum(&body, "未処理")),
        ("これから", team_sum(&body, "これから")),
        ("要判定", team_sum(&body, "要判定")),
        ("apo", team_sum(&body, "apo")),
        ("cyomi", team_sum(&body, "cyomi")),
        ("bpo_pool", body["bpo_total"]["pool"].as_i64().unwrap_or(0)),
    ] {
        assert_eq!(
            t[key].as_i64().unwrap_or(-1),
            got,
            "{key} が週次シートと画面の集計で食い違う＝Python と Rust の判定がずれている"
        );
    }
    assert_eq!(
        cur["stale"].as_i64().unwrap_or(-1),
        body["stale"].as_array().unwrap().len() as i64
    );
    assert_eq!(
        cur["anq_missing"].as_i64().unwrap_or(-1),
        body["anq_missing"].as_array().unwrap().len() as i64
    );
    assert_eq!(
        cur["cyomi_stale"].as_i64().unwrap_or(-1),
        body["cyomi_stale"].as_array().unwrap().len() as i64
    );
}

#[test]
fn 週次は古い順に並び画面が要る項目がそろっている() {
    let body = payload();
    let snaps = body["snapshots"].as_array().unwrap();
    assert_eq!(snaps.len(), 2, "fixture は2週ぶん");
    assert_eq!(snaps[0]["week"], "2026-W35");
    assert_eq!(snaps[1]["week"], "2026-W36");
    // 画面（templates/tabs/sales_kpi.html の「先週との比べ方」）が触るキー。
    for s in snaps {
        for key in [
            "week",
            "taken_at",
            "week_start",
            "totals",
            "week_totals",
            "week_partial",
            "stale",
            "zoom_days",
        ] {
            assert!(!s[key].is_null(), "{key} が無い: {s}");
        }
    }
    assert_eq!(snaps[0]["week_start"], "2026-08-24");
    assert_eq!(snaps[0]["taken_at"], "2026-08-28");
    // 週が終わった行は「確定」、まだ途中の行は「集計中」。
    assert_eq!(snaps[0]["zoom_partial"], serde_json::Value::Bool(false));
    assert_eq!(snaps[1]["zoom_partial"], serde_json::Value::Bool(true));

    // 🔴 件数を直書きしない。架電シートをその週で足したものと突き合わせる。
    let sheets = fixture_sheets();
    let monday = NaiveDate::from_ymd_opt(2026, 8, 31).unwrap();
    let week: Vec<String> = (0..7)
        .map(|i| {
            (monday + chrono::Duration::days(i))
                .format("%Y-%m-%d")
                .to_string()
        })
        .collect();
    let want = sum_col(&sheets.kaden, "架電数", |r| {
        week.iter().any(|d| d == sheets.kaden.get(r, "日付"))
    });
    assert!(want > 0, "架電の fixture にその週の行が無い");
    assert_eq!(
        snaps[1]["zoom_called"].as_i64().unwrap(),
        want,
        "週次の架電数が架電シートの合計と合わない。\
         6枚を取り直したなら make_weekly_fixture.py も流し直すこと"
    );
}

/// その週に予定された商談の列（`週_`）が、当月ベースの列とは別の窓で数えられていること。
///
/// 当月ベースだけを週次表に並べると、月初の行で 1,064 → 537 と半減して見える
/// （8月と9月を比べているだけで、減ってはいない）。週ベースはそれが起きない。
#[test]
fn 週ベースの列は当月ベースと別の窓で数えている() {
    let body = payload();
    let snaps = body["snapshots"].as_array().unwrap();
    let w35 = &snaps[0];
    let w36 = &snaps[1];

    // 当月ベースは 8月（W35 の記録日）と 9月（W36 の記録日）で丸ごと入れ替わる。
    // 🔴 件数を直書きしない。集計対象外（2026-09-08）を入れた時点で 1,064 → 1,063 に
    //    動き、このテストが落ちた。見たいのは「月をまたぐと半分に見える」という
    //    関係であって、その日の件数ではない。
    //    参考: 2026-09-08 時点で W35=1,063 / W36=537。
    let (aug, sep) = (
        w35["totals"]["pool"].as_i64().unwrap(),
        w36["totals"]["pool"].as_i64().unwrap(),
    );
    assert!(
        aug > sep * 3 / 2,
        "当月ベースが月をまたいで大きく落ちていない（{aug} → {sep}）。\
         この落ち方こそが週次表に並べてはいけない理由なので、消えたら前提が変わっている"
    );

    // 週ベースは同じ長さの窓なので、そこまで飛ばない
    for s in [w35, w36] {
        assert!(
            !s["week_totals"].is_null(),
            "週ベースの列が読めていない: {s}"
        );
        let wt = &s["week_totals"];
        let parts: i64 = ["実施", "未実施", "未処理", "これから", "要判定"]
            .iter()
            .map(|k| wt[*k].as_i64().unwrap_or(-1))
            .sum();
        assert_eq!(
            parts,
            wt["pool"].as_i64().unwrap(),
            "週ベースの仕分けの合計が母集団と合わない: {s}"
        );
    }

    // 🔴 件数を直書きしない。商談シートをその週で切ったものと突き合わせる。
    let sheets = fixture_sheets();
    for (s, monday) in [(w35, "2026-08-24"), (w36, "2026-08-31")] {
        let lo = format!("{monday} 00:00");
        let hi = {
            let d =
                NaiveDate::parse_from_str(monday, "%Y-%m-%d").unwrap() + chrono::Duration::days(7);
            format!("{} 00:00", d.format("%Y-%m-%d"))
        };
        let want = sheets
            .shodan
            .rows
            .iter()
            .filter(|r| {
                let v = sheets.shodan.get(r, "商談予定日時");
                lo.as_str() <= v && v < hi.as_str()
            })
            .count() as i64;
        assert!(want > 0, "商談の fixture に {monday} の週の行が無い");
        assert_eq!(
            s["week_totals"]["pool"].as_i64().unwrap(),
            want,
            "週ベースの母集団が商談シートのその週の件数と合わない（{monday} の週）。\
             fixture を取り直したなら make_weekly_fixture.py も流し直すこと"
        );
    }

    // 週が終わった行は「確定」、まだ途中の行は「集計中」
    assert_eq!(w35["week_partial"], serde_json::Value::Bool(false));
    assert_eq!(w36["week_partial"], serde_json::Value::Bool(true));
}

/// 「週_」列が無い古い行。2026-09-07 より前に書かれた行がこれになる。
/// 0 で埋めると画面が「その週は0件だった」と嘘をつくので、null にして「—」を出させる。
#[test]
fn 週ベースの列が無い古い行でも落ちない() {
    let text = "週\t記録日\t週はじまり\t母集団\t実施\t未実施\t未処理\tこれから\t要判定\t\
                取ったアポ\tCヨミ\tBPO母集団\t止まっている\tアンケート未回収\tCヨミ置きっぱなし\t\
                架電リスト手をつけた\t架電リスト母数\tZoom架電数\tZoom日数\tZoom集計中\n\
                2026-W37\t2026-09-07\t2026-09-07\t537\t166\t54\t8\t304\t5\t245\t126\t129\t\
                13\t280\t41\t32817\t129867\t\t0\t集計中\n";
    let snaps = snapshots_json(&sheet_from_tsv(text));
    assert_eq!(snaps.len(), 1);
    assert!(
        snaps[0]["week_totals"].is_null(),
        "週ベースの列が無い行を0件として出している: {}",
        snaps[0]
    );
    assert_eq!(snaps[0]["week_partial"], serde_json::Value::Bool(false));
    // 当月ベースの列は今まで通り読める
    assert_eq!(snaps[0]["totals"]["pool"].as_i64(), Some(537));
}

/// 架電がまだ1日も入っていない週の行。本番の KPI営業_週次 から取った実物
/// （2026-09-07 月曜、その週の初回。Zoom架電数の欄が空で書かれる）。
/// 空欄を 0 にすると画面が「0件」と嘘をつくので、null にして「—」を出させる。
#[test]
fn 架電がまだ無い週は0でなく空で返す() {
    let text = "週\t記録日\t週はじまり\t母集団\t実施\t未実施\t未処理\tこれから\t要判定\t\
                取ったアポ\tCヨミ\tBPO母集団\t止まっている\tアンケート未回収\tCヨミ置きっぱなし\t\
                架電リスト手をつけた\t架電リスト母数\tZoom架電数\tZoom日数\tZoom集計中\n\
                2026-W37\t2026-09-07\t2026-09-07\t537\t166\t54\t8\t304\t5\t245\t126\t129\t\
                13\t280\t41\t32817\t129867\t\t0\t集計中\n";
    let snaps = snapshots_json(&sheet_from_tsv(text));
    assert_eq!(snaps.len(), 1);
    assert!(
        snaps[0]["zoom_called"].is_null(),
        "架電が無い週を0件として出している: {}",
        snaps[0]
    );
    assert_eq!(snaps[0]["zoom_days"].as_i64(), Some(0));
    assert_eq!(snaps[0]["totals"]["pool"].as_i64(), Some(537));
    assert_eq!(snaps[0]["kaden_base"].as_i64(), Some(129867));
}

// ------------------------------------------------ 架電リストの担当者別
//
// 🔴 `KPI営業_架電リスト`（全社）と `KPI営業_架電リスト_担当別` は取った日が違う
// （全社は 2026-09-05、担当別は 2026-09-07 に足したので 09-07）。**両者の合計が
// ぴったり一致することは期待しない。** ここで見るのは、画面が絞り込んだときに
// 数字が破綻しないこと ―― 内訳が合計を超えない・チームと個人で食い違わない ―― の方。

/// 担当者別シートの分類ごとの合計。
fn by_owner_sum(body: &Value, scope: &str, class: &str) -> i64 {
    body["kaden"][scope]
        .as_object()
        .unwrap_or_else(|| panic!("kaden.{scope} が無い"))
        .values()
        .map(|c| c.get(class).and_then(Value::as_i64).unwrap_or(0))
        .sum()
}

#[test]
fn 架電リストの担当者別はチームと個人で食い違わない() {
    let body = payload();
    // どちらも担当なしを含まないので、そのまま一致するはず
    for class in ["未架電", "未接触", "接触済み", "対象外", "base"] {
        assert_eq!(
            by_owner_sum(&body, "by_person", class),
            by_owner_sum(&body, "by_team", class),
            "{class} がチームと個人で食い違う"
        );
    }
}

#[test]
fn 架電リストの担当者別がリスト全体を超えない() {
    let body = payload();
    // 🔴 比べる相手は `all.base`（アポ前リスト全体）。`base` は 2026-09-08 から
    //    「営業チームの合計」になったので、担当者別の合計より小さくて当たり前。
    let base = body["kaden"]["all"]["base"].as_i64().unwrap();
    let counted = body["kaden"]["counted_base"].as_i64().unwrap();
    let no_owner = body["kaden"]["no_owner"]["base"].as_i64().unwrap_or(0);
    assert_eq!(
        counted,
        by_owner_sum(&body, "by_person", "base") + no_owner,
        "counted_base が「個人別の合計＋担当なし」と合わない"
    );
    assert!(counted > 0, "担当者別が空");
    assert!(
        counted <= base,
        "担当者別の合計 {counted} がリスト全体の母数 {base} を超えている"
    );
    // どのチームもリスト全体を超えない
    for (team, counts) in body["kaden"]["by_team"].as_object().unwrap() {
        let n = counts["base"].as_i64().unwrap_or(0);
        assert!(
            n <= base,
            "{team} の {n} がリスト全体の {base} を超えている"
        );
    }
}

// ------------------------------------------------ 営業チームと未配布の切り分け
//
// 🔴 2026-09-08 ユーザー判断。アポ前リスト全体で数えると「74.5%が未着手」に
// なるが、それは名簿に載っていない人が持っている在庫（名簿に無い一人の 70,176件 ほか）に
// 引きずられた数字だった。営業チームだけで数えると 72.8% が着手済み。
// 現場が見たいのは後者で、在庫は別枠で配布の判断に使う。

/// 「すべて」で出す架電リストは、営業チームの合計であってリスト全体ではない。
#[test]
fn 全社の架電リストは営業チームの合計になる() {
    let body = payload();
    let k = &body["kaden"];
    let sales = by_owner_sum(&body, "by_team", "base")
        - k["by_team"]["チーム未設定"]["base"].as_i64().unwrap_or(0);
    assert_eq!(
        k["base"].as_i64().unwrap(),
        sales,
        "「すべて」の母数が営業チームの合計になっていない"
    );
    for class in ["未架電", "未接触", "接触済み"] {
        let want: i64 = k["by_team"]
            .as_object()
            .unwrap()
            .iter()
            .filter(|(t, _)| t.as_str() != "チーム未設定")
            .map(|(_, c)| c[class].as_i64().unwrap_or(0))
            .sum();
        assert_eq!(
            k["cls"][class].as_i64().unwrap_or(0),
            want,
            "{class} が合わない"
        );
    }
    // リスト全体は別のキーに残っていること（注記と母数の推移がこちらを使う）
    assert!(k["base"].as_i64().unwrap() < k["all"]["base"].as_i64().unwrap());
}

/// 営業チームぶんと未配布ぶんを足すと、数えられた合計に戻る。
/// どこかで取りこぼすと、画面から静かに件数が消える。
#[test]
fn 営業チームと未配布を足すと元に戻る() {
    let body = payload();
    let k = &body["kaden"];
    let (sales, un) = (
        k["base"].as_i64().unwrap(),
        k["unassigned"]["base"].as_i64().unwrap(),
    );
    let counted = k["counted_base"].as_i64().unwrap();
    assert_eq!(
        sales + un,
        counted,
        "営業チーム {sales} ＋ 未配布 {un} が、数えられた合計 {counted} に戻らない"
    );
    assert!(un > 0, "未配布が空。fixture に名簿外の担当者が居ない");
    // 担当者が入っていない分は未配布側に入れる（どのチームにも属さないため）
    assert_eq!(
        k["unassigned"]["no_owner"].as_i64().unwrap(),
        k["no_owner"]["base"].as_i64().unwrap()
    );
}

/// 未配布は「誰が持っているか」まで出す。配る判断に使うため。
#[test]
fn 未配布は誰が持っているかまで出す() {
    let body = payload();
    let people = body["kaden"]["unassigned"]["people"].as_array().unwrap();
    assert!(!people.is_empty(), "未配布の内訳が空");
    let bases: Vec<i64> = people.iter().map(|p| p["base"].as_i64().unwrap()).collect();
    assert!(bases.windows(2).all(|w| w[0] >= w[1]), "件数の多い順でない");
    for p in people {
        assert_eq!(
            p["team"], "チーム未設定",
            "営業チームの人が未配布に混ざっている: {p}"
        );
        assert!(
            !p["name"].as_str().unwrap().starts_with("owner_"),
            "名前が引けていない: {p}"
        );
    }
    // 上位1名だけで未配布の半分を超える（2026-09-07 実測: 70,176 / 86,168）。
    // この偏りこそが「配る判断に使う」材料なので、消えていないことを見る。
    let total = body["kaden"]["unassigned"]["base"].as_i64().unwrap();
    assert!(
        bases[0] * 2 > total,
        "上位1名の偏りが出ていない: {}/{total}",
        bases[0]
    );
}

/// 担当者別シートが無い環境では、これまでどおりリスト全体を出す（分けようがない）。
#[test]
fn 担当者別シートが無ければリスト全体を出す() {
    let body = payload_of(
        &Sheets {
            kaden_by_owner: super::empty_sheet(),
            ..fixture_sheets()
        },
        fixture_day(),
    );
    let k = &body["kaden"];
    assert_eq!(k["has_by_owner"], Value::Bool(false));
    assert_eq!(k["base"].as_i64(), k["all"]["base"].as_i64());
    assert_eq!(k["unassigned"]["base"].as_i64(), Some(0));
}

/// 担当者が入っていない取引は、どのチームにも個人にも混ぜない。
/// 混ぜると「チームの合計＝全社」に見えてしまい、7千件の持ち主不明が隠れる。
#[test]
fn 担当なしはチームにも個人にも入れない() {
    let body = payload();
    let no_owner = body["kaden"]["no_owner"]["base"].as_i64().unwrap_or(0);
    assert!(no_owner > 0, "fixture に担当なしの行が無い");
    assert!(
        body["kaden"]["by_person"].get("").is_none(),
        "空の ownerId が個人別に入っている"
    );
    for team in body["kaden"]["by_team"].as_object().unwrap().keys() {
        assert_ne!(team, "", "空のチーム名がある");
    }
}

/// 架電リストにしか出てこない担当者（商談が1件も無い BPO など）も個人プルダウンに載せる。
/// 載せないと「チームの合計は出るのに、中の誰も選べない」ことが起きる。
#[test]
fn 架電リストにしかいない担当者も個人で選べる() {
    let body = payload();
    let listed: std::collections::HashSet<&str> = body["people"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    let owners: Vec<&str> = body["kaden"]["by_person"]
        .as_object()
        .unwrap()
        .keys()
        .map(|s| s.as_str())
        .collect();
    assert!(!owners.is_empty(), "fixture に担当者別の行が無い");
    let missing: Vec<&&str> = owners.iter().filter(|o| !listed.contains(**o)).collect();
    assert!(
        missing.is_empty(),
        "架電リストに居るのに個人で選べない担当者: {missing:?}"
    );
    // 商談にしか出てこない人も消えていないこと
    assert!(
        listed.len() >= owners.len(),
        "個人プルダウンが架電リストの担当者だけになっている"
    );
}

/// 画面に数字が出る担当者は、全員が名前を持っていること。
/// 🔴 `owner_96400001` のような ID がそのまま出ていた（2026-09-07 現場指摘）。
/// 直したあとも Zoom の架電表だけ別の一覧を見ていて ID が残っていた。
#[test]
fn 画面に出る担当者はすべて名前が引ける() {
    let body = payload();
    let listed: std::collections::HashMap<&str, &str> = body["people"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["id"].as_str().unwrap(), p["name"].as_str().unwrap()))
        .collect();
    for (p, name) in &listed {
        assert!(
            !name.starts_with("owner_"),
            "{p} の名前が ID のまま: {name}"
        );
    }
    // Zoom の架電で人別に数字が出る担当者が、全員この一覧に載っていること
    for period in ["today", "this_week", "prev_week", "this_month"] {
        for owner in body["calls"]["periods"][period]["by_person"]
            .as_object()
            .unwrap()
            .keys()
        {
            assert!(
                listed.contains_key(owner.as_str()),
                "{period} の架電表に出る {owner} が people に無い＝画面で owner_ 表示になる"
            );
        }
    }
}

/// 担当者別シートが無くても（足す前の環境）画面は出る。
#[test]
fn 架電リストの担当者別が無くても画面は出る() {
    let body = payload_of(
        &Sheets {
            kaden_by_owner: super::empty_sheet(),
            ..fixture_sheets()
        },
        fixture_day(),
    );
    assert_eq!(body["kaden"]["has_by_owner"], Value::Bool(false));
    assert_eq!(body["kaden"]["by_person"].as_object().unwrap().len(), 0);
    // リスト全体の数字は変わらない（営業チームぶんは分けようがないので出せない）
    assert_eq!(
        body["kaden"]["all"]["base"].as_i64(),
        payload()["kaden"]["all"]["base"].as_i64()
    );
}

// ------------------------------------------------ 母数の動き
//
// 🔴 架電リストの母数は毎月大きく動く。異常ではなくリストマネジメントの正常な運用
// （2026-09-07 ユーザー確認）。実測では 09-01 に BPO→アポ前 7,360件、09-02 に
// アポ前→BPO 6,663件が動き、母数は 136,518 → 129,790 になった。
// 率だけ見て「進んだ／戻った」と読まれないよう、動いた事実を画面に出す。

/// 週次シートを1行ぶん作る。母数以外は画面が触らないので固定でよい。
fn weekly_row(week: &str, taken_at: &str, week_start: &str, kaden_base: i64) -> String {
    format!(
        "{week}\t{taken_at}\t{week_start}\t537\t166\t54\t8\t304\t5\t245\t126\t129\t\
         13\t280\t41\t32817\t{kaden_base}\t1000\t5\t確定\n"
    )
}

const WEEKLY_HEAD: &str =
    "週\t記録日\t週はじまり\t母集団\t実施\t未実施\t未処理\tこれから\t要判定\t\
     取ったアポ\tCヨミ\tBPO母集団\t止まっている\tアンケート未回収\tCヨミ置きっぱなし\t\
     架電リスト手をつけた\t架電リスト母数\tZoom架電数\tZoom日数\tZoom集計中\n";

/// 週次シートを差し替えて payload を作る。fixture_day() は 2026-09-04（金）、
/// その週のはじまりは 2026-08-31。
fn payload_with_weekly(rows: &str) -> Value {
    payload_of(
        &Sheets {
            weekly: Arc::new(sheet_from_tsv(&format!("{WEEKLY_HEAD}{rows}"))),
            ..fixture_sheets()
        },
        fixture_day(),
    )
}

#[test]
fn 母数が動いたことを前の週の記録と比べて出す() {
    let body = payload_with_weekly(&format!(
        "{}{}",
        weekly_row("2026-W35", "2026-08-28", "2026-08-24", 136_518),
        // 今週（2026-08-31 はじまり）の行。これ自身とは比べない
        weekly_row("2026-W36", "2026-09-04", "2026-08-31", 999_999),
    ));
    let t = &body["kaden"]["base_trend"];
    // 🔴 比べるのは `all.base`（アポ前リスト全体）。週次シートに残っているのが
    //    その数え方なので、営業チームの合計（`base`）と比べると桁が合わない。
    let base = body["kaden"]["all"]["base"].as_i64().unwrap();
    assert_eq!(t["week"], "2026-W35", "今週の行と比べてしまっている");
    assert_eq!(t["base"].as_i64(), Some(136_518));
    assert_eq!(
        t["diff"].as_i64(),
        Some(base - 136_518),
        "差が「リスト全体の今の母数 − 前の記録」になっていない"
    );
    assert!(
        t["diff"].as_i64().unwrap() < 0,
        "減っているのに増えて見える"
    );
}

#[test]
fn 前の週の記録が無ければ母数の比較を出さない() {
    // 今週の行しか無い（本番の 2026-09-07 がこの状態だった）
    let body = payload_with_weekly(&weekly_row("2026-W36", "2026-09-04", "2026-08-31", 129_869));
    assert_eq!(
        body["kaden"]["base_trend"],
        Value::Null,
        "比べる相手が無いのに前週比を出している"
    );
    // 週次シートが丸ごと無くても落ちない
    let body = payload_of(&fixture_sheets_without_weekly(), fixture_day());
    assert_eq!(body["kaden"]["base_trend"], Value::Null);
}

#[test]
fn 母数の比較は今週でない一番新しい記録を使う() {
    // 週が飛んでいても、今週でない最新の記録と比べる
    let body = payload_with_weekly(&format!(
        "{}{}{}",
        weekly_row("2026-W30", "2026-07-24", "2026-07-20", 100_000),
        weekly_row("2026-W34", "2026-08-21", "2026-08-17", 136_518),
        weekly_row("2026-W36", "2026-09-04", "2026-08-31", 999_999),
    ));
    assert_eq!(body["kaden"]["base_trend"]["week"], "2026-W34");
    // 母数が空の行（架電がまだ入っていない週）は比較相手にしない
    let body = payload_with_weekly(&format!(
        "{}{}",
        weekly_row("2026-W34", "2026-08-21", "2026-08-17", 136_518),
        weekly_row("2026-W35", "2026-08-28", "2026-08-24", 0),
    ));
    assert_eq!(body["kaden"]["base_trend"]["week"], "2026-W34");
}

// ------------------------------------------------ 商談の集計から外す
//
// 🔴 2026-09-08 ユーザー判断。HubSpotチームが「コンサル営業」の人だけを
// **商談の集計から**外す。BPO と 新規営業（名簿に無い人）は残す。
// 一律に「営業5チームだけ」にはしない。理由は落ちる中身の性質が違うため:
//   コンサル営業  営業KPIの対象ではない          → 落とす
//   BPO_リクロジ  画面に「内BPO」表示があり不整合 → 残す
//   新規営業      今月378架電・商談75件の現役     → 残す
// 🔴 外すのは商談だけ。架電と架電リストは外さない（コンサル営業も架電している）。

/// 誰を外すかは `KPI営業_メンバー` の `集計対象` 列にしか無い。
/// テストでもチーム名を書かず、シートから「対象外」の人を引いて期待値にする。
fn excluded_owners(sheets: &Sheets) -> std::collections::HashSet<String> {
    super::members_of(&sheets.member)
        .into_iter()
        .filter(|(_, p)| !p.counted)
        .map(|(id, _)| id)
        .collect()
}

/// シートの ownerId 列を数える（除外対象の人が何件持っているか）。
fn count_owned(sheet: &SheetData, owners: &std::collections::HashSet<String>) -> i64 {
    sheet
        .rows
        .iter()
        .filter(|r| owners.contains(sheet.get(r, "ownerId")))
        .count() as i64
}

#[test]
fn 集計対象外の担当者ぶんだけ商談が減る() {
    let sheets = fixture_sheets();
    let out = excluded_owners(&sheets);
    assert!(!out.is_empty(), "fixture に集計対象外の担当者が居ない");

    // 除外を無かったことにした版と比べる。差＝除外で落ちた件数のはず。
    let all_in = payload_of(&fixture_sheets_counting_everyone(), fixture_day());
    let body = payload();

    for (key, sheet) in [("apo", &sheets.apo), ("cyomi", &sheets.cyomi)] {
        let want = count_owned(sheet, &out);
        assert_eq!(
            team_sum(&all_in, key) - team_sum(&body, key),
            want,
            "{key} の減り方が、集計対象外の担当者が持っている件数と合わない"
        );
    }
    // 当月の母集団も同じ関係
    assert!(team_sum(&all_in, "pool") >= team_sum(&body, "pool"));
    // 落とした件数を画面に出していること（黙って減らさない）
    let dropped = body["excluded"]["件数"].as_i64().unwrap_or(0);
    assert!(dropped > 0, "落とした件数が出ていない");
    // 内訳は HubSpotチーム 別。テスト側でもチーム名は直書きしない
    let by_team: i64 = body["excluded"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| k.as_str() != "件数")
        .map(|(_, v)| v.as_i64().unwrap_or(0))
        .sum();
    assert_eq!(dropped, by_team, "件数と内訳の合計が合わない");
}

/// 除外しても「内BPO」は壊れない。BPO の人は外さないので数は変わらないはず。
#[test]
fn 除外しても内bpoの表示は変わらない() {
    let all_in = payload_of(&fixture_sheets_counting_everyone(), fixture_day());
    let body = payload();
    for key in ["pool", "実施"] {
        assert_eq!(
            body["bpo_total"][key].as_i64(),
            all_in["bpo_total"][key].as_i64(),
            "内BPO の {key} が除外で変わっている＝BPO を巻き込んでいる"
        );
    }
    assert!(body["bpo_total"]["pool"].as_i64().unwrap_or(0) > 0);
}

/// 商談から外した人でも、架電と架電リストからは外さない。
#[test]
fn 集計対象外でも架電と架電リストには残る() {
    let sheets = fixture_sheets();
    let out = excluded_owners(&sheets);
    let body = payload();
    let in_kaden = body["kaden"]["by_person"]
        .as_object()
        .unwrap()
        .keys()
        .filter(|o| out.contains(o.as_str()))
        .count();
    assert!(
        in_kaden > 0,
        "集計対象外の担当者が架電リストからも消えている（外すのは商談だけ）"
    );
}

/// `集計対象` 列が無い古いシートでは、これまでどおり全員を数える。
#[test]
fn 集計対象の列が無ければ全員数える() {
    let body = payload_of(&fixture_sheets_counting_everyone(), fixture_day());
    assert_eq!(body["excluded"]["件数"].as_i64().unwrap_or(0), 0);
    // Python 版の実測（除外を入れる前の値）に戻ること
    assert_eq!(team_sum(&body, "pool"), 537);
    assert_eq!(team_sum(&body, "apo"), 245);
    assert_eq!(team_sum(&body, "cyomi"), 127);
}

// ------------------------------------------------ メンバー

/// 名簿に載っていない人（BPO など）も名前で出す。
/// 画面に `owner_62889014` と出ていたのを直したぶん（2026-09-07 現場指摘）。
#[test]
fn 名簿にない担当者もhubspotの氏名で出す() {
    let sheets = fixture_sheets();
    let members = super::members_of(&sheets.member);
    // 現場が「名前が分からない」と言った3人。いずれも BPO で名簿に無い。
    for id in ["71583573", "62889014", "96400001"] {
        let p = members
            .get(id)
            .unwrap_or_else(|| panic!("{id} が名簿に無い"));
        assert!(
            !p.name.starts_with("owner_") && !p.name.is_empty(),
            "{id} の氏名が入っていない: {}",
            p.name
        );
        // チームは名簿が正。名簿に無い人は「チーム未設定」のまま
        assert_eq!(p.team, "チーム未設定");
        // 代わりに HubSpot 側のチームを持たせて、誰なのかが分かるようにする
        assert!(!p.hs_team.is_empty(), "{id} の HubSpotチームが空");
    }
    // 名簿に載っている人は名簿のチームが勝つ（HubSpot は「新規営業」までしか無い）
    let member = members
        .get("615075002")
        .expect("第1チームの見本の人が名簿に無い");
    assert_eq!(member.team, "第1チーム");
    assert_eq!(member.hs_team, "新規営業");
}

#[test]
fn 名簿にもhubspotにも無いownerはidのまま出す() {
    let members = std::collections::HashMap::new();
    assert_eq!(super::person_of(&members, "999").name, "owner_999");
    assert_eq!(super::person_of(&members, "999").team, "チーム未設定");
    assert_eq!(super::person_of(&members, "").name, "担当なし");
}

#[test]
fn 週次シートがまだ無くても画面は出る() {
    // 初回は Python がまだ1度も書いていないのでシート自体が存在しない。
    // ここで落とすと画面ごと出なくなる。
    let body = payload_of(&fixture_sheets_without_weekly(), fixture_day());
    assert_eq!(body["snapshots"].as_array().unwrap().len(), 0);
    // 週次が無いだけで、他の数字は変わらない
    assert_eq!(team_sum(&body, "pool"), 537);
}

// ---------------------------------------------------------------- 架電の週

/// 🔴 2026-09-07（月）の本番で見つかった不具合の再現。
/// 架電の週頭をシートの最終日から求めていたため、月曜の朝は最終日が
/// 金曜（＝先週）になり、「今週」として 8/31〜9/06 が丸ごと出ていた。
/// fixture の架電は 8/25〜9/04 なので、今日を 9/07（月）にすると
/// 今週（9/07〜）には1日も無い。0件と正直に出るのが正しい。
#[test]
fn 月曜に開いても先週を今週として出さない() {
    let monday = NaiveDate::from_ymd_opt(2026, 9, 7).unwrap();
    let body = payload_of(&fixture_sheets(), monday);
    let periods = &body["calls"]["periods"];

    let this_week: Vec<&str> = periods["this_week"]["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap())
        .collect();
    assert!(
        this_week.is_empty(),
        "今週に架電の行は無いはずなのに入っている: {this_week:?}"
    );
    assert_eq!(
        periods["this_week"]["total"]["connected"]
            .as_i64()
            .unwrap_or(0),
        0,
        "先週の架電を今週として数えている"
    );

    // 先週は 8/31〜9/06。fixture のある日（8/31〜9/04）が入る。
    let prev: Vec<&str> = periods["prev_week"]["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap())
        .collect();
    assert_eq!(prev.first(), Some(&"2026-08-31"));
    assert_eq!(prev.last(), Some(&"2026-09-06"));
    assert!(
        periods["prev_week"]["total"]["connected"]
            .as_i64()
            .unwrap_or(0)
            > 0,
        "先週の架電が0になっている"
    );

    // 今日（9/07）の行はまだ無い。空で返す。
    assert_eq!(periods["today"]["days"].as_array().unwrap().len(), 1);
    assert_eq!(periods["today"]["days"][0], "2026-09-07");
    assert_eq!(
        periods["today"]["total"]["connected"].as_i64().unwrap_or(0),
        0
    );
    // 今週ぶんが無いので、比較相手の「先週の同じところまで」も空
    assert!(periods["prev_week_same"]["days"]
        .as_array()
        .unwrap()
        .is_empty());
}

/// 「先週の同じところまで」は曜日をそろえる（頭から件数ぶん取らない）。
#[test]
fn 先週の比較は曜日をそろえる() {
    let body = payload(); // 2026-09-04（金）。今週は 8/31〜9/04 の5日
    let periods = &body["calls"]["periods"];
    let this_week: Vec<&str> = periods["this_week"]["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap())
        .collect();
    let prev_same: Vec<&str> = periods["prev_week_same"]["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d.as_str().unwrap())
        .collect();
    assert_eq!(
        this_week,
        [
            "2026-08-31",
            "2026-09-01",
            "2026-09-02",
            "2026-09-03",
            "2026-09-04"
        ]
    );
    assert_eq!(
        prev_same,
        [
            "2026-08-24",
            "2026-08-25",
            "2026-08-26",
            "2026-08-27",
            "2026-08-28"
        ]
    );
}

/// 架電の最終日がまだ途中かどうかを、取得条件から拾って画面に渡す。
#[test]
fn 架電の最終日が途中かどうかを取得条件から渡す() {
    // 🔴 日付を直書きしない。fixture を取り直すと架電の最終日が動くのに
    //    `fixture_day()` は 9/04 で固定なので、両者が一致する保証は無い。
    //    シートから引いた最終日を期待値にする。
    let sheets = fixture_sheets();
    let last = sheets
        .kaden
        .rows
        .iter()
        .map(|r| sheets.kaden.get(r, "日付").to_string())
        .max()
        .expect("架電の fixture が空");
    let today = fixture_day().format("%Y-%m-%d").to_string();

    let body = payload();
    assert_eq!(body["calls"]["last_day"], last);
    // fixture の取得条件には「架電の最終日」がまだ無い。
    // その場合は「最終日＝今日なら途中」に落とす。
    assert_eq!(
        body["calls"]["last_day_partial"],
        serde_json::Value::Bool(last == today)
    );

    let with_meta = |text: String| {
        payload_of(
            &Sheets {
                meta: Arc::new(sheet_from_tsv(&text)),
                ..fixture_sheets()
            },
            fixture_day(),
        )
    };
    // 取得条件が同じ日について言っていれば、そちらが勝つ
    for (says, want) in [("はい", true), ("いいえ", false)] {
        let body = with_meta(format!(
            "項目\t値\n架電の最終日\t{last}\n架電の最終日は途中\t{says}\n"
        ));
        assert_eq!(
            body["calls"]["last_day_partial"],
            serde_json::Value::Bool(want),
            "取得条件が「{says}」なのに従っていない"
        );
    }
    // 別の日について言っているなら使わない（最終日＝今日かどうかに落とす）
    let body = with_meta("項目\t値\n架電の最終日\t1999-01-01\n架電の最終日は途中\tはい\n".into());
    assert_eq!(
        body["calls"]["last_day_partial"],
        serde_json::Value::Bool(last == today)
    );
}

/// 「何時時点の数か」を画面に渡す。
///
/// 🔴 これが空だと、画面は当日の数を「集計中」としか言えない。
/// 取り直しは平日 6:30 と 18:00 の2回だけなので、その間は数字が止まっている。
/// 2026-09-08 に、朝 8:41 に取った 22件 が一日中出ていた（実数は 10,410件）。
#[test]
fn 架電をいつ取ったかを画面に渡す() {
    let with_meta = |text: &str| {
        payload_of(
            &Sheets {
                meta: Arc::new(sheet_from_tsv(text)),
                ..fixture_sheets()
            },
            fixture_day(),
        )
    };

    let body = with_meta("項目\t値\n架電の取得時刻\t2026-09-08 08:41\n");
    assert_eq!(
        body["calls"]["fetched_at"], "2026-09-08 08:41",
        "取得条件の「架電の取得時刻」がそのまま渡っていない"
    );

    // 取得条件に無いときは空文字。画面はこれを見て時刻の表示をやめる
    // （null にすると画面側で "null 時点" と出る事故が起きる）。
    let body = with_meta("項目\t値\n取得時刻\t2026-09-08 08:41\n");
    assert_eq!(
        body["calls"]["fetched_at"], "",
        "取得時刻が無いときは空文字にする"
    );
}

#[test]
fn 止まっている取引はすべて予定日を過ぎている() {
    let body = payload();
    let cutoff = fixture_day().format("%Y-%m-%d").to_string();
    for row in body["stale"].as_array().unwrap() {
        let date = row["date"].as_str().unwrap_or("");
        assert!(
            date < cutoff.as_str(),
            "予定日が未来なのに止まっている扱い: {row}"
        );
    }
}

/// 週の日別サマリーが成り立つための約束。
///
/// 画面（`.wkstrip`）は `week.start`〜`week.end` の7日を自分で作り、
/// `week_deals` をその日に振り分けて「どの日に何件あるか」を出す。
/// だから **範囲が7日ぶんであること**と、**商談がその範囲から外れないこと**が要る。
/// ここが崩れると、画面はどこにも出ない商談を持つか、日が足りなくなる。
#[test]
fn 週の範囲は7日で商談はその中に収まる() {
    let body = payload();
    for key in ["week", "next_week"] {
        let start = body[key]["start"]
            .as_str()
            .expect("start が無い")
            .to_string();
        let end = body[key]["end"].as_str().expect("end が無い").to_string();
        let s = chrono::NaiveDate::parse_from_str(&start, "%Y-%m-%d").expect("start の形");
        let e = chrono::NaiveDate::parse_from_str(&end, "%Y-%m-%d").expect("end の形");
        assert_eq!(
            (e - s).num_days(),
            6,
            "{key} が7日ぶんではない（{start}〜{end}）"
        );

        let rows_key = if key == "week" {
            "week_deals"
        } else {
            "next_week_deals"
        };
        for r in body[rows_key].as_array().expect("一覧が配列でない") {
            let d = r["date"].as_str().unwrap_or_default();
            assert!(
                !d.is_empty() && d >= start.as_str() && d <= end.as_str(),
                "{rows_key} に範囲外の日がある: {d}（{start}〜{end}）"
            );
        }
    }
}

/// 画面の見た目を確かめるために、fixture から作った JSON をファイルへ書き出す。
///
/// 普段は走らせない（`#[ignore]`）。実データの資格情報がローカルに無くても
/// 画面を実際に描かせたいときに使う:
/// ```text
/// cargo test --lib payload_を書き出す -- --ignored --nocapture
/// → target/sales_kpi_payload.json を Playwright の route() で返す
/// ```
#[test]
#[ignore]
fn payload_を書き出す() {
    let body = payload();
    // 🔴 **リポジトリ直下に書かない。** 以前はカレントに書いていたので、
    //    このテストを流したあと `git add -A` すると 264KB の生成物が
    //    そのままコミットに混ざった（2026-09-11 に実際に起きた）。
    //    `target/` は .gitignore に入っているのでそこへ置く。
    //    CARGO_TARGET_DIR を指している環境（OneDrive 配下で cargo build が
    //    通らないため、この repo では指すことがある）ではそちらを使う。
    let dir = std::path::PathBuf::from(
        std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".into()),
    );
    std::fs::create_dir_all(&dir).expect("書き出し先が作れません");
    let path = dir.join("sales_kpi_payload.json");
    std::fs::write(&path, serde_json::to_string(&body).expect("JSON 化")).expect("書き出し");
    println!("書き出した: {}", path.display());
}

/// ⑤アンケートの分母は ④「日が過ぎた分」と同じ（2026-09-10 ユーザー指示）。
///
/// 🔴 日付（商談予定日時 < 今日）で切ってはいけない。予定日はまだ先なのに
/// もう実施した／やらないと決まったものが漏れる。2026-09-10 実測で48件。
/// 逆に「これから」は入れてはいけない（まだ回収する時間がある）。
#[test]
fn アンケートの分母は日が過ぎた分と同じ() {
    let body = payload();
    let sum = |key: &str| -> i64 {
        body["by_team"]
            .as_object()
            .expect("by_team")
            .values()
            .map(|c| c[key].as_i64().unwrap_or(0))
            .sum()
    };
    let den: i64 = ["実施", "未実施", "未処理", "要判定"]
        .iter()
        .map(|k| sum(k))
        .sum();
    assert_eq!(
        sum("anq_den"),
        den,
        "⑤の分母が④と違う（これから {} 件を入れていないか）",
        sum("これから")
    );
    assert!(
        sum("anq_num") <= sum("anq_den"),
        "回収済みが分母を超えている"
    );
    // 「これから」は分母に入れない
    assert!(
        sum("これから") > 0,
        "fixture に『これから』が無く、この検査が効かない"
    );
}

// ---------------------------------------------------------------- 決定者・決裁者

/// 決定者・決裁者の fixture は `tests/fixtures/sales_kpi/KPI営業_決定者.tsv`。
/// 3日ぶん入っていて、いちばん古い 2026-09-04 は**使われない**（最新日と前日だけ）。
/// 実名は入っていない（ownerId と件数だけのシートなので、名前は名簿から引く）。
///
/// 🔴 日付は **09-05(土) → [09-06(日) は無い] → 09-07(月)** にしてある。
/// 本番の朝の便の cron は JST 月〜土 6:30 なので、**日曜の行は永久に作られない**
/// （2026-09-11 に `.github/workflows/sales_kpi_daily.yml` で確認）。
/// 連続した3日にすると、前日比を「日付 − 1日」で引く実装が素通りしてしまう。
/// この形なら月曜に日曜を引きにいって空振りし、増加が全部 null になって落ちる。
fn kettei(body: &Value) -> &Value {
    &body["kettei"]
}

/// 決定者の fixture から、指定した日の行だけを残した TSV を作る。
/// 本番の初日（1日ぶんしか無い）を再現するのに使う。
fn keep_kettei_days(days: &[&str]) -> String {
    let text = std::fs::read_to_string(format!(
        "{}/tests/fixtures/sales_kpi/KPI営業_決定者.tsv",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("決定者の fixture が読めません");
    let mut lines = text.lines();
    let mut out = vec![lines.next().expect("見出し").to_string()];
    out.extend(
        lines
            .filter(|l| !l.trim().is_empty())
            .filter(|l| days.contains(&l.split('\t').next().unwrap_or("")))
            .map(|l| l.to_string()),
    );
    out.join("\n")
}

fn kettei_row<'a>(body: &'a Value, owner: &str) -> &'a Value {
    kettei(body)["rows"]
        .as_array()
        .expect("rows が配列でない")
        .iter()
        .find(|r| r["owner"].as_str() == Some(owner))
        .unwrap_or_else(|| panic!("ownerId {owner} の行が無い"))
}

/// 最新日とその1つ前の日だけを使う。それより古い行は混ぜない。
///
/// 🔴 シートは日付が違う行が積み上がる（キー = 日付 + ownerId）。全部を足すと
/// 同じ取引を日数ぶん数えることになるので、必ず1日を切り出す。
#[test]
fn 決定者は最新日と前日だけを使う() {
    let body = payload();
    let k = kettei(&body);
    assert_eq!(k["date"].as_str(), Some("2026-09-07"), "最新日");
    assert_eq!(
        k["prev_date"].as_str(),
        Some("2026-09-05"),
        "その1つ前の**記録**"
    );
    // いちばん古い 2026-09-04 は全員 1件ずつ（合計4）。混ざっていればここで落ちる。
    let r = kettei_row(&body, "615075002");
    assert_eq!(r["合計"].as_i64(), Some(289), "最新日の合計だけを出す");
}

/// fixture の最新2日が「土 → 月」の形（日曜が抜けている）に保たれていること。
///
/// 判定そのものは `決定者は日が飛んでいても前の記録と比べる` が専用のシートで見る。
/// こちらは **fixture の形**を留めるためのもので、誰かが日付を連続3日に
/// 「揃える」と落ちる。連続にしてしまうと、この fixture を使う他の検査
/// （増加・担当者なし・ブラウザ確認）が週またぎを踏まなくなる。
///
/// 実際に実装を「日付 − 1日」に変えて確かめたところ、この形なら
/// 決定者まわり5件が落ちた（2026-09-11）。
#[test]
fn 決定者のfixtureは日曜が抜けた形を保つ() {
    let body = payload();
    let k = kettei(&body);
    let d = |key: &str| {
        NaiveDate::parse_from_str(k[key].as_str().expect(key), "%Y-%m-%d").expect("日付の形")
    };
    let (latest, prev) = (d("date"), d("prev_date"));
    assert_eq!(
        (latest - prev).num_days(),
        2,
        "fixture の最新2日が連続してしまっている。日曜が抜ける形（土→月）にしておかないと、
         前日比を日付の引き算で書いた実装をここで捕まえられない"
    );
    assert_eq!(
        latest.format("%a").to_string(),
        "Mon",
        "最新日を月曜にしてある（1つ前が土曜になる形）"
    );
    // その形でも増加はちゃんと出ること。
    assert_eq!(kettei_row(&body, "615075002")["増加"].as_i64(), Some(31));
}

/// 「本日増加」は 最新日の合計 − 前日の合計。
#[test]
fn 決定者の増加は前日との差() {
    let body = payload();
    // 258 → 289
    assert_eq!(kettei_row(&body, "615075002")["増加"].as_i64(), Some(31));
    // 157 → 181
    assert_eq!(kettei_row(&body, "97642762")["増加"].as_i64(), Some(24));
    // 88 → 158
    assert_eq!(kettei_row(&body, "79895902")["増加"].as_i64(), Some(70));
    // 前日と同じ。0 は null ではない（画面は ±0 と出す）
    assert_eq!(kettei_row(&body, "79645855")["増加"].as_i64(), Some(0));
    // 減ることもある。45 → 42
    assert_eq!(kettei_row(&body, "94159703")["増加"].as_i64(), Some(-3));
}

/// 前日の行が無い担当者は増加を出さない（0 と言い切らない）。
///
/// 🔴 0 と書くと「今日は1件も増えなかった」と断定することになる。
/// 前日も入力が無かったのか、前日はそもそも記録されていなかったのかは
/// この材料からは分からない。画面は null を「—」で出す。
///
/// この担当者（1300567242）は `集計対象` が「対象外」でもある。
/// **決定者・決裁者は外さない**（外すのは商談だけ。架電・架電リストと同じ扱い）ので、
/// 対象外でもこの表には出る。
#[test]
fn 前日の行が無ければ増加はnull() {
    let body = payload();
    let r = kettei_row(&body, "1300567242");
    assert_eq!(r["合計"].as_i64(), Some(15));
    assert!(r["増加"].is_null(), "前日の行が無いのに増加が出ている: {r}");
    assert!(
        !members_of(&fixture_sheets().member)["1300567242"].counted,
        "この検査は『集計対象外の人』で行う前提。名簿の fixture が変わっている"
    );
}

/// シートがまだ無い環境でも落ちない。空配列を返して、画面はタブごと出さない。
#[test]
fn 決定者シートが無くても落ちない() {
    let body = payload_of(&fixture_sheets_without_kettei(), fixture_day());
    let k = kettei(&body);
    assert!(
        k["rows"].as_array().expect("rows が配列でない").is_empty(),
        "シートが空なのに行が出ている"
    );
    assert!(k["date"].is_null(), "行が無いのに日付が出ている");
    assert!(k["prev_date"].is_null());
    // 他の数字は今までどおり出ること（決定者シートの有無に巻き込まれない）
    assert_eq!(
        body["by_team"],
        payload()["by_team"],
        "決定者シートの有無で商談の数字が変わっている"
    );
}

/// 合計の多い順に並べる（画面はそのまま出すだけ）。
#[test]
fn 決定者は合計の多い順に並ぶ() {
    let body = payload();
    let totals: Vec<i64> = kettei(&body)["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["合計"].as_i64().unwrap_or(0))
        .collect();
    assert!(
        totals.len() >= 2,
        "fixture の行が足りず、この検査が効かない"
    );
    assert!(
        totals.windows(2).all(|w| w[0] >= w[1]),
        "合計の多い順になっていない: {totals:?}"
    );
}

/// 担当者が入っていない行は、担当者の行に混ぜないが**落としもしない**。
///
/// 🔴 落とすと表の合計がシートの合計より少なくなる。日次同期は
/// 「担当者が入っていない取引」を ownerId が空の1行にまとめて書く
/// （`KPI営業_架電リスト_担当別` と同じ）。画面は別の行として出す。
#[test]
fn 担当者なしは人の行に混ぜず別に返す() {
    let body = payload();
    for r in kettei(&body)["rows"].as_array().expect("rows") {
        assert!(
            !r["owner"].as_str().unwrap_or("").is_empty(),
            "担当者なしが人の行に混ざっている: {r}"
        );
    }
    let no = &kettei(&body)["no_owner"];
    assert!(!no.is_null(), "担当者なしの行が落とされている");
    assert_eq!(no["合計"].as_i64(), Some(29), "8+8+6+7");
    assert_eq!(no["増加"].as_i64(), Some(3), "前日 26 → 29");
    // 人ではないので、個人プルダウンには出さない（空の項目になる）。
    assert!(
        !body["people"]
            .as_array()
            .expect("people")
            .iter()
            .any(|p| p["id"].as_str() == Some("")),
        "担当者なしが個人プルダウンに出ている"
    );
}

/// 本番の初日（1日ぶんしか書かれていない日）。増加は全部出せない。
///
/// 🔴 2026-09-11 に本番シートが初めて書かれた時点がこの状態だった。
/// 前日の行が1つも無いので `prev_date` が null になり、画面は全行に「—」を出す。
/// ここで 0 を返すと「今朝は誰も1件も増やさなかった」と嘘をつく。
#[test]
fn 決定者が1日ぶんしか無ければ増加は全部出せない() {
    let one_day = Sheets {
        kettei: Arc::new(sheet_from_tsv(&keep_kettei_days(&["2026-09-07"]))),
        ..fixture_sheets()
    };
    let body = payload_of(&one_day, fixture_day());
    let k = kettei(&body);
    assert_eq!(k["date"].as_str(), Some("2026-09-07"));
    assert!(k["prev_date"].is_null(), "前日が無いのに日付が出ている");
    let rows = k["rows"].as_array().expect("rows");
    assert!(!rows.is_empty(), "行そのものは出る");
    for r in rows {
        assert!(r["増加"].is_null(), "前日が無いのに増加が出ている: {r}");
    }
    assert!(k["no_owner"]["増加"].is_null(), "担当者なしも同じ");
    // 件数は最新日ぶんそのまま出る（増加が出せないだけ）。
    assert_eq!(kettei_row(&body, "615075002")["合計"].as_i64(), Some(289));
}

/// この表にだけ出てくる担当者も、チーム・個人・チェックボックスの絞り込みに載せる。
///
/// 🔴 載せないと「表には出るのに、その人を外せない／選べない」ことが起きる
/// （架電リスト・Zoom架電と同じ扱い）。
#[test]
fn 決定者だけに出る担当者も絞り込みに載る() {
    let body = payload();
    let ids: Vec<&str> = body["people"]
        .as_array()
        .expect("people")
        .iter()
        .filter_map(|p| p["id"].as_str())
        .collect();
    for r in kettei(&body)["rows"].as_array().expect("rows") {
        let owner = r["owner"].as_str().unwrap_or("");
        assert!(
            ids.contains(&owner),
            "決定者の表に出る {owner} が people に居ない（絞り込みから漏れる）"
        );
    }
}

/// 画面が出す列は、サーバが返す `cols` と行のキーが一致していること。
/// 見出しを2か所に書くと、シートの列名が変わったときに片方だけ直して
/// 「見出しはあるのに中身が 0」になる。
#[test]
fn 決定者の列は表と行で揃っている() {
    let body = payload();
    let cols: Vec<&str> = kettei(&body)["cols"]
        .as_array()
        .expect("cols")
        .iter()
        .filter_map(|c| c.as_str())
        .collect();
    assert_eq!(
        cols,
        super::KETTEI_COLS
            .iter()
            .map(|(_, k)| *k)
            .collect::<Vec<_>>()
    );
    let row = kettei_row(&body, "615075002");
    let mut sum = 0i64;
    for c in &cols {
        sum += row[*c]
            .as_i64()
            .unwrap_or_else(|| panic!("行に列 {c} が無い: {row}"));
    }
    assert_eq!(sum, row["合計"].as_i64().unwrap(), "4列の和が合計と違う");
}

/// fixture の見出しが、本番シートの見出しと1文字も違わないこと。
///
/// 🔴 2026-09-11 に本番の `KPI営業_決定者` を読み取り専用で見た実物がこれ:
///   日付 / ownerId / 決定者名 / 決定者の役職 / 決裁者名 / 決裁者の役職 / 合計
/// （33行・日付は 2026-09-11 の1日ぶん・合計 1,650 で4列の和と一致）。
/// **「決定者の役職」の `の` は実在する。**
///
/// ここが1文字ずれても `SheetData::get()` は "" を返すだけで落ちない。
/// 落ちないぶん気づきにくく、画面には**全員 0 が並ぶ**。
/// 定数と fixture が別々に書き換わるのを防ぐため、両方をここで留める。
#[test]
fn 決定者の見出しは本番シートと同じ() {
    let sheet = load_tsv("KPI営業_決定者");
    let head: Vec<&str> = sheet.header.iter().map(|s| s.as_str()).collect();
    assert_eq!(
        head,
        vec![
            "日付",
            "ownerId",
            "決定者名",
            "決定者の役職",
            "決裁者名",
            "決裁者の役職",
            "合計"
        ],
        "fixture の見出しが本番シートと違う"
    );
    for (col, _) in super::KETTEI_COLS {
        assert!(
            sheet.col(col).is_some(),
            "定数が指す列「{col}」がシートに無い（落ちずに全員0で並ぶ）"
        );
    }
}

/// 日が飛んでいても「前の記録」との差が出る。
///
/// 🔴 前日を **日付の引き算で求めてはいけない**。決定者シートを書くのは朝の便だけで、
/// 朝の便は月〜土（cron `30 21 * * 0-5`）。**日曜の行は存在しない**ので、月曜に
/// 「昨日＝日曜」を探すと毎週かならず空振りし、増加が出せなくなる。
/// 正しくは「シートに実際にある直近2つの日付」を使う。
#[test]
fn 決定者は日が飛んでいても前の記録と比べる() {
    let sheet = sheet_from_tsv(
        "日付\townerId\t決定者名\t決定者の役職\t決裁者名\t決裁者の役職\t合計\n\
         2026-09-12\tA\t10\t10\t10\t10\t40\n\
         2026-09-14\tA\t12\t11\t10\t10\t43\n",
    );
    let body = payload_of(
        &Sheets {
            kettei: Arc::new(sheet),
            ..fixture_sheets()
        },
        fixture_day(),
    );
    let k = kettei(&body);
    assert_eq!(k["date"], "2026-09-14", "最新日が違う");
    assert_eq!(
        k["prev_date"], "2026-09-12",
        "日曜を飛ばした前の記録（土）を見ていない。日付の引き算になっていないか"
    );
    assert_eq!(
        kettei_row(&body, "A")["増加"].as_i64(),
        Some(3),
        "43 - 40 = 3 になっていない"
    );
}

// ---------------------------------------------------------------- リストの在庫
//
// 新規営業のリスト（リクロジ／大分）を、誰が持っているか（アクティブ／保管）×
// 企業人数で数えたもの（2026-09-29 現場要望）。「その他」はシートに無く、
// Rust が 合計 − 内訳の和 で出す。そこが崩れると内訳の和が全体に届かない理由が
// 画面から消えるので、ここで見張る。

fn list_stock(body: &Value) -> &Value {
    &body["list_stock"]
}

/// シートから、あるリスト・区分・帯の件数を足す（期待値を直書きしないため）。
fn stock_sum(sheet: &SheetData, list: &str, kind: &str, band: &str) -> i64 {
    sum_col(sheet, "件数", |r| {
        sheet.get(r, "リスト") == list
            && sheet.get(r, "区分") == kind
            && sheet.get(r, "企業人数") == band
    })
}

#[test]
fn リストの在庫は内訳とその他で全体に一致する() {
    let sheets = fixture_sheets();
    let body = payload_of(&sheets, fixture_day());
    let ls = list_stock(&body);
    let lists = ls["lists"].as_array().expect("lists");
    let names: Vec<&str> = lists.iter().map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        ["リクロジ", "大分"],
        "リストの並びがシートの順になっていない"
    );

    let mut bands: Vec<String> = vec![ls["all_band"].as_str().unwrap().to_string()];
    bands.extend(
        ls["bands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b.as_str().unwrap().to_string()),
    );
    assert_eq!(bands.len(), 7, "帯は「すべて」＋6つ");

    for l in lists {
        let name = l["name"].as_str().unwrap();
        for band in &bands {
            let total = l["total"][band].as_i64().unwrap();
            assert_eq!(total, stock_sum(&sheets.list_stock, name, "合計", band));
            let parts: i64 = l["groups"]
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g["counts"][band].as_i64().unwrap())
                .sum();
            let want_parts = stock_sum(&sheets.list_stock, name, "アクティブ", band)
                + stock_sum(&sheets.list_stock, name, "保管", band);
            assert_eq!(
                parts, want_parts,
                "{name}/{band}: 内訳の和がシートと合わない"
            );
            assert_eq!(
                l["other"][band].as_i64().unwrap(),
                total - parts,
                "{name}/{band}: その他が 合計 − 内訳の和 になっていない"
            );
        }
        // 本番の実測では帯の合計と「すべて」がぴったり一致した（差 0）
        assert_eq!(
            l["band_gap"].as_i64(),
            Some(0),
            "{name}: 帯の合計が全体と合わない"
        );
    }

    // 2026-09-29 実測（HubSpot を読み取りで数えた値）。上の検算とは別に、
    // その他が本当に出ていること（0 に潰れていないこと）を実数で押さえる。
    let rikuroji = &lists[0];
    assert_eq!(rikuroji["total"]["すべて"].as_i64(), Some(164_159));
    assert_eq!(rikuroji["other"]["すべて"].as_i64(), Some(30_784));
    let oita = &lists[1];
    assert_eq!(oita["total"]["すべて"].as_i64(), Some(96_105));
    assert_eq!(oita["other"]["すべて"].as_i64(), Some(6_548));
}

#[test]
fn 担当者名ありも内訳とその他で全体に一致する() {
    let sheets = fixture_sheets();
    let body = payload_of(&sheets, fixture_day());
    let ls = list_stock(&body);
    assert_eq!(ls["has_named"], true);
    let named = |list: &str, kind: &str, band: &str| -> i64 {
        sum_col(&sheets.list_stock, "担当者名あり", |r| {
            sheets.list_stock.get(r, "リスト") == list
                && sheets.list_stock.get(r, "区分") == kind
                && sheets.list_stock.get(r, "企業人数") == band
        })
    };
    for l in ls["lists"].as_array().unwrap() {
        let name = l["name"].as_str().unwrap();
        for band in ["すべて", "未入力", "50〜99人"] {
            let total = l["total_named"][band].as_i64().unwrap();
            assert_eq!(total, named(name, "合計", band));
            let parts: i64 = l["groups"]
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g["named"][band].as_i64().unwrap())
                .sum();
            assert_eq!(l["other_named"][band].as_i64().unwrap(), total - parts);
            // 担当者名ありは件数の内側に収まる
            assert!(total <= l["total"][band].as_i64().unwrap(), "{name}/{band}");
        }
        assert_eq!(l["band_gap_named"].as_i64(), Some(0));
    }
    // 2026-09-29 実測。リクロジ 164,159件のうち人の名前が入っているのは 92,442件
    assert_eq!(
        ls["lists"][0]["total_named"]["すべて"].as_i64(),
        Some(92_442)
    );
}

#[test]
fn 担当者名あり列が無い古いシートでは絞り込みを出さない() {
    let text = "リスト	区分	内訳	企業人数	件数
                リクロジ	合計		すべて	100
";
    let body = payload_of(
        &Sheets {
            list_stock: Arc::new(sheet_from_tsv(text)),
            ..fixture_sheets()
        },
        fixture_day(),
    );
    assert_eq!(list_stock(&body)["has_named"], false);
}

#[test]
fn リストの在庫の内訳はシートの並びと区分のまま出す() {
    let body = payload();
    let g = &list_stock(&body)["lists"][0]["groups"];
    let got: Vec<(&str, &str)> = g
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["kind"].as_str().unwrap(), x["name"].as_str().unwrap()))
        .collect();
    assert_eq!(
        got,
        [
            ("アクティブ", "FSメンバー"),
            ("アクティブ", "パートナー"),
            ("保管", "保管担当01"),
            ("保管", "保管担当02"),
            ("保管", "保管担当03"),
        ]
    );
}

#[test]
fn リストの在庫は帯と区分のどちら向きに足しても全体に一致する() {
    // 画面は 行=区分・内訳 × 列=企業人数の帯 の表を、件数と名前ありの2段で出す
    // （2026-09-29「切り替えだと比較できない」を受けて並べる形にした）。
    // 縦に足しても（区分の計＋その他）横に足しても（帯の和）全体に戻ること、
    // 名前ありが件数を超えないことを、升目1つずつ見る。
    let body = payload();
    let ls = list_stock(&body);
    let all = ls["all_band"].as_str().unwrap();
    let bands: Vec<&str> = ls["bands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .collect();
    let n = |c: &Value, b: &str| c[b].as_i64().unwrap_or(0);
    for l in ls["lists"].as_array().unwrap() {
        let name = l["name"].as_str().unwrap();
        // 行: 内訳ごと＋その他。(件数, 名前あり) の組。
        let mut rows: Vec<(String, &Value, &Value)> = l["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| {
                (
                    format!(
                        "{}/{}",
                        g["kind"].as_str().unwrap(),
                        g["name"].as_str().unwrap()
                    ),
                    &g["counts"],
                    &g["named"],
                )
            })
            .collect();
        rows.push(("その他".into(), &l["other"], &l["other_named"]));
        rows.push(("全体".into(), &l["total"], &l["total_named"]));
        for (row, counts, named) in &rows {
            for pick in [counts, named] {
                let across: i64 = bands.iter().map(|b| n(pick, b)).sum();
                assert_eq!(
                    across,
                    n(pick, all),
                    "{name}/{row}: 帯の和が「計」と合わない"
                );
            }
            for b in bands.iter().copied().chain([all]) {
                assert!(
                    n(named, b) <= n(counts, b),
                    "{name}/{row}/{b}: 名前ありが件数を超えている"
                );
                assert!(n(counts, b) >= 0, "{name}/{row}/{b}: 件数がマイナス");
            }
        }
        // 縦: 内訳（アクティブ・保管）＋その他 ＝ 全体。帯ごと・件数と名前ありの両方。
        let parts = &rows[..rows.len() - 1];
        for b in bands.iter().copied().chain([all]) {
            let down: i64 = parts.iter().map(|(_, c, _)| n(c, b)).sum();
            assert_eq!(
                down,
                n(&l["total"], b),
                "{name}/{b}: 区分の和が全体と合わない"
            );
            let down_named: i64 = parts.iter().map(|(_, _, m)| n(m, b)).sum();
            assert_eq!(
                down_named,
                n(&l["total_named"], b),
                "{name}/{b}: 名前ありの区分の和が全体と合わない"
            );
        }
    }
}

#[test]
fn リストの在庫の画面は切り替えでなく並べて出す() {
    // 🔴 2026-09-29「これだと比較できないよね」。企業人数の帯と担当者名を
    //    ボタンで切り替える作りだと、押した1つの状態しか見えなかった。
    //    帯は列に、名前ありは升目の2段目に並べる。ボタンを戻したら落とす。
    let html = include_str!("../../../templates/tabs/sales_kpi.html");
    let start = html
        .find("// ---- リストの在庫 ----")
        .expect("在庫の JS が無い");
    let end = html
        .find("// ---- タブの切り替え ----")
        .expect("タブの JS が無い");
    let js = &html[start..end];
    for bad in [
        "chip(",
        "onclick",
        "aria-pressed",
        "stockNamed",
        "stockBands",
    ] {
        assert!(!js.contains(bad), "在庫の画面に切り替えが戻っている: {bad}");
    }
    assert!(
        !html.contains("id=\"stockbands\""),
        "帯の切り替えの置き場が残っている"
    );
    for need in [
        "id=\"stockbox\"",
        "id=\"stockbybands\"",
        // 帯の表の列 = 帯＋計（すべて）
        "LS_BANDS.concat([LS_ALL])",
        // 全体の比較の表で、件数と名前ありを並べた列
        "<th class=\"n\">件数</th><th class=\"n\">名前あり</th>",
        // 1列目を止める（400px で横に流したとき区分が見えなくなる）
        ".stk .fc{position:sticky",
    ] {
        assert!(html.contains(need), "在庫の画面の形が崩れている: {need}");
    }
}

#[test]
fn リスト区分がまだ空なら全部その他に入る() {
    // 区分シートが見出しだけのとき、同期は「合計」の行しか書かない
    let text = "リスト\t区分\t内訳\t企業人数\t件数\n\
                リクロジ\t合計\t\tすべて\t100\n\
                リクロジ\t合計\t\t未入力\t30\n\
                リクロジ\t合計\t\t〜49人\t60\n";
    let body = payload_of(
        &Sheets {
            list_stock: Arc::new(sheet_from_tsv(text)),
            ..fixture_sheets()
        },
        fixture_day(),
    );
    let l = &list_stock(&body)["lists"][0];
    assert_eq!(l["groups"].as_array().map(Vec::len), Some(0));
    assert_eq!(l["other"]["すべて"].as_i64(), Some(100));
    // 帯の合計（90）が全体（100）に届かない。黙って落とさず差として出す
    assert_eq!(l["band_gap"].as_i64(), Some(10));
}

#[test]
fn リストの在庫のシートが無くても落ちない() {
    let body = payload_of(
        &Sheets {
            list_stock: super::empty_sheet(),
            weekly: super::empty_sheet(),
            ..fixture_sheets()
        },
        fixture_day(),
    );
    let ls = list_stock(&body);
    assert_eq!(
        ls["lists"].as_array().map(Vec::len),
        Some(0),
        "無いのに行を作っている"
    );
    assert_eq!(ls["trend"], Value::Null);
}

/// 週次に「リスト_」列がある版の見出しと行。fixture_day() の週は 2026-08-31 はじまり。
fn weekly_with_stock(rows: &[(&str, &str, &str, &str)]) -> Value {
    let head = WEEKLY_HEAD.trim_end_matches('\n').to_string()
        + "\tリスト_リクロジ_全体\tリスト_リクロジ_アクティブ\tリスト_リクロジ_保管\
           \tリスト_大分_全体\tリスト_大分_アクティブ\tリスト_大分_保管\n";
    let body: String = rows
        .iter()
        .map(|(week, taken, start, stock)| {
            weekly_row(week, taken, start, 129_869)
                .trim_end_matches('\n')
                .to_string()
                + stock
                + "\n"
        })
        .collect();
    payload_of(
        &Sheets {
            weekly: Arc::new(sheet_from_tsv(&format!("{head}{body}"))),
            ..fixture_sheets()
        },
        fixture_day(),
    )
}

#[test]
fn リストの在庫は前の週の記録と並べる() {
    let body = weekly_with_stock(&[
        (
            "2026-W35",
            "2026-08-28",
            "2026-08-24",
            "\t160000\t50000\t80000\t90000\t40000\t20000",
        ),
        // 今週の行。これ自身とは比べない
        ("2026-W36", "2026-09-04", "2026-08-31", "\t1\t1\t1\t1\t1\t1"),
    ]);
    let t = &list_stock(&body)["trend"];
    assert_eq!(t["week"], "2026-W35", "今週の行と比べてしまっている");
    assert_eq!(t["lists"]["リクロジ"]["全体"].as_i64(), Some(160_000));
    assert_eq!(t["lists"]["大分"]["保管"].as_i64(), Some(20_000));
}

#[test]
fn リスト列が無い古い週次の行は在庫を出さない() {
    // 🔴 2026-09-29 より前の行には「リスト_」列が無い（または空）。
    //    0 と読むと「在庫が0だった」と嘘をつくので、在庫の記録は無いものとして扱う。
    let body = weekly_with_stock(&[("2026-W35", "2026-08-28", "2026-08-24", "\t\t\t\t\t\t")]);
    assert_eq!(list_stock(&body)["trend"], Value::Null);
    let snaps = body["snapshots"].as_array().unwrap();
    assert_eq!(snaps[0]["list_stock"], Value::Null);

    // 列そのものが無い今の fixture でも同じ
    let body = payload();
    for s in body["snapshots"].as_array().unwrap() {
        assert_eq!(
            s["list_stock"],
            Value::Null,
            "{}: 列が無いのに在庫を作った",
            s["week"]
        );
    }
}

// ---------------------------------------------------------------- カードの内訳（2026-10-02）
/// 「今月の成績」カードの内訳。実装前に書いた、落ちるテスト（設計書
/// `claudedocs/SALES_KPI_CARD_BREAKDOWN_DESIGN_2026-10-02.md`）。
mod card_breakdown;
mod deal_attr;
mod hubspot_direct;

// ------------------------------------------------ JSON の形（struct 化・React 移行 W2、2026-09-30）
//
// `build_payload()` は `serde_json::Value` から `payload::SalesKpiData` に置き換えた。
// 置き換えで JSON が変わっていないこと（スナップショット）と、React 画面
// （`frontend/src/screens/sales-kpi/`）が頼るキー・具体値（契約）をここで留める。

/// 🔴 `serde_json::Value` → struct の置き換えで JSON を **1 バイトも変えていない**ことの証明。
///
/// 期待値は置き換える**前**のコード（origin/main 8d6590f = カード内訳 #45・担当なしの選択 #46 取り込み後）で
/// `examples/dump_sales_kpi` が書き出したもの（2026-10-02、判定日 2026-09-04。HEAD のバイナリの出力と
/// sha256 まで一致を確認済み）。
/// 2026-10-03: 営業KPI「商談属性」(#49、b78bd8e) を取り込んだ版で取り直した（b78bd8e の `Value` 実装の出力）。キーの並び・数値・省略されるキー（`hsTeam` 等）まで
/// 丸ごと一致しないと落ちる。fixture を取り直したときは、このファイルも
/// `payload_を書き出す` で作り直す（置き換え前のコードはもう無いので、そのときは差分を目で確かめる）。
#[test]
fn payloadのjsonは置換前のスナップショットと一致する() {
    let path = fixture_dir().join("payload_2026-09-04.json");
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("スナップショットが読めません {}: {e}", path.display()));
    let actual =
        serde_json::to_string(&build_payload(&fixture_sheets(), fixture_day())).expect("JSON 化");
    if actual != expected {
        let a = actual.as_bytes();
        let e = expected.as_bytes();
        let at = a
            .iter()
            .zip(e.iter())
            .position(|(x, y)| x != y)
            .unwrap_or(a.len().min(e.len()));
        let show = |s: &[u8]| {
            let lo = at.saturating_sub(120);
            let hi = (at + 120).min(s.len());
            String::from_utf8_lossy(&s[lo..hi]).to_string()
        };
        panic!(
            "JSON が置換前と違う（{at} バイト目。actual {} / expected {} バイト）\n actual:   …{}…\n expected: …{}…",
            a.len(),
            e.len(),
            show(a),
            show(e)
        );
    }
}

/// 契約: トップレベルのキーの並びと基本の値。React 側の `SalesKpiData` はこの並びで生成される。
#[test]
fn 契約_トップレベルのキーと基本値() {
    let body = payload();
    let keys: Vec<&str> = body
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "generated_at",
            "week",
            "next_week",
            "stale_days",
            "bpo_rule",
            "teams",
            "by_team",
            "by_person",
            "people",
            "bpo_total",
            "stale",
            "week_deals",
            "next_week_deals",
            "anq_missing",
            "cyomi_stale",
            "card_deals",
            "deal_attr_available",
            "deal_attr_sheets",
            "deal_attr_order",
            "deal_attr_fixed",
            "excluded",
            "kaden",
            "kaden_base",
            "kettei",
            "list_stock",
            "calls",
            "snapshots",
            "meta",
            "from_cache",
        ]
    );
    assert_eq!(body["generated_at"], "2026-09-05 19:08");
    assert_eq!(
        body["week"],
        json!({"start": "2026-08-31", "end": "2026-09-06"})
    );
    assert_eq!(
        body["next_week"],
        json!({"start": "2026-09-07", "end": "2026-09-13"})
    );
    assert_eq!(body["stale_days"], 60);
    assert_eq!(
        body["teams"],
        json!([
            "チーム未設定",
            "第1チーム",
            "第2チーム",
            "第3チーム",
            "第4チーム",
            "第5チーム"
        ])
    );
    assert_eq!(body["by_team"]["第1チーム"]["apo"], 31);
    assert_eq!(body["by_team"]["第1チーム"]["pool"], 66);
    assert_eq!(body["by_team"]["第1チーム"]["実施"], 19);
    let len = |key: &str| body[key].as_array().expect(key).len();
    assert_eq!(len("people"), 109);
    assert_eq!(len("stale"), 9);
    assert_eq!(len("week_deals"), 260);
    assert_eq!(len("next_week_deals"), 213);
    assert_eq!(len("anq_missing"), 267);
    assert_eq!(len("cyomi_stale"), 36);
    // カード内訳の行（#45）。件数は fixture の実測値。各行に HubSpot の取引ページ url が付く
    let deals = |key: &str| body["card_deals"][key].as_array().expect(key).len();
    assert_eq!(deals("pool"), 537);
    assert_eq!(deals("apo"), 245);
    assert_eq!(deals("cyomi"), 123);
    assert_eq!(
        body["card_deals"]["pool"][0]["url"],
        "https://app.hubspot.com/contacts/23708633/record/0-3/13076144265/"
    );
    assert_eq!(body["excluded"], json!({"コンサル営業": 7, "件数": 7}));
    assert_eq!(body["kaden_base"], 129869);
    assert_eq!(body["from_cache"], true);
}

/// 契約: 担当者と取引の行。無いときにキーごと出さない項目（`hsTeam` / `days` / `anq` / `past`）。
#[test]
fn 契約_担当者と取引の行() {
    let body = payload();
    let people = body["people"].as_array().expect("people");
    assert_eq!(
        people[0],
        json!({"id": "81715367", "name": "担当074", "team": "チーム未設定", "hsTeam": "BPO_リクロジ"})
    );
    assert_eq!(
        people.iter().filter(|p| p.get("hsTeam").is_some()).count(),
        103,
        "hsTeam は空なら出さない"
    );
    assert!(
        people.iter().all(|p| p.get("counted").is_none()),
        "counted は画面に出さない"
    );
    let stale = &body["stale"][0];
    assert_eq!(stale["id"], "15676657489");
    assert_eq!(stale["date"], "2026-07-10");
    assert_eq!(stale["ownerName"], "担当006");
    assert_eq!(stale["team"], "第1チーム");
    assert_eq!(stale["kind"], "未処理");
    assert_eq!(stale["why"], "アポ日確定のまま");
    for absent in ["days", "anq", "past"] {
        assert!(
            stale.get(absent).is_none(),
            "{absent} は止まっている取引には無い"
        );
    }
    let wk = &body["week_deals"][0];
    assert_eq!(wk["date"], "2026-08-31");
    assert_eq!(wk["anq"], false);
    assert_eq!(wk["past"], true);
    assert!(wk.get("days").is_none());
    assert_eq!(body["cyomi_stale"][0]["days"], 282);
    assert!(body["cyomi_stale"][0].get("past").is_none());
}

/// 契約: 架電リスト・決定者・在庫・架電・週次のキーの並びと値。
#[test]
fn 契約_架電リストと決定者と在庫と架電と週次() {
    let body = payload();
    let keys_of =
        |v: &Value| -> Vec<String> { v.as_object().expect("object").keys().cloned().collect() };

    let k = &body["kaden"];
    assert_eq!(
        keys_of(k),
        [
            "composition",
            "base",
            "cls",
            "total",
            "fill",
            "all",
            "unassigned",
            "by_person",
            "by_team",
            "no_owner",
            "counted_base",
            "has_by_owner",
            "base_trend"
        ]
    );
    assert_eq!(k["base"], 43613);
    assert_eq!(k["total"], 169549);
    assert_eq!(k["has_by_owner"], true);
    assert_eq!(
        k["base_trend"],
        json!({"week": "2026-W35", "week_start": "2026-08-24", "base": 129869, "diff": 0})
    );
    let p0 = &k["unassigned"]["people"][0];
    assert_eq!(
        keys_of(p0),
        [
            "id",
            "name",
            "team",
            "hsTeam",
            "base",
            "未架電",
            "未接触",
            "接触済み"
        ]
    );
    assert_eq!(p0["base"], 70176);

    let ke = &body["kettei"];
    assert_eq!(ke["date"], "2026-09-07");
    assert_eq!(ke["prev_date"], "2026-09-05");
    assert_eq!(
        ke["cols"],
        json!(["決定者名", "決定者役職", "決裁者名", "決裁者役職"])
    );
    assert_eq!(ke["rows"].as_array().expect("rows").len(), 6);
    assert_eq!(
        keys_of(&ke["rows"][0]),
        [
            "決定者名",
            "決定者役職",
            "決裁者名",
            "決裁者役職",
            "合計",
            "増加",
            "owner",
            "ownerName",
            "team",
            "hsTeam"
        ]
    );
    assert_eq!(ke["no_owner"]["合計"], 29);
    assert_eq!(ke["no_owner"]["増加"], 3);

    let ls = &body["list_stock"];
    assert_eq!(
        keys_of(ls),
        ["all_band", "bands", "has_named", "lists", "trend"]
    );
    assert_eq!(ls["all_band"], "すべて");
    assert_eq!(ls["has_named"], true);
    let names: Vec<&str> = ls["lists"]
        .as_array()
        .expect("lists")
        .iter()
        .map(|l| l["name"].as_str().expect("name"))
        .collect();
    assert_eq!(names, ["リクロジ", "大分"]);
    assert_eq!(ls["lists"][0]["groups"][0]["counts"]["すべて"], 48868);
    assert!(ls["trend"].is_null());

    let c = &body["calls"];
    assert_eq!(
        keys_of(&c["periods"]),
        [
            "today",
            "yesterday",
            "this_week",
            "prev_week_same",
            "prev_week",
            "this_month"
        ]
    );
    let tw = &c["periods"]["this_week"];
    assert_eq!(
        tw["days"],
        json!([
            "2026-08-31",
            "2026-09-01",
            "2026-09-02",
            "2026-09-03",
            "2026-09-04"
        ])
    );
    assert_eq!(
        tw["total"],
        json!({"calls": 54098, "connected": 46137, "long": 1157})
    );
    assert_eq!(tw["matched"], 34295);
    assert_eq!(
        c["daily"][0],
        json!({"date": "2026-08-25", "calls": 12291, "connected": 10528, "long": 246})
    );
    assert_eq!(c["last_day_partial"], true);

    let s0 = &body["snapshots"][0];
    assert_eq!(
        keys_of(s0),
        [
            "week",
            "taken_at",
            "week_start",
            "totals",
            "stale",
            "anq_missing",
            "cyomi_stale",
            "kaden_called",
            "kaden_base",
            "zoom_called",
            "zoom_days",
            "zoom_partial",
            "week_totals",
            "week_partial",
            "list_stock"
        ]
    );
    assert_eq!(
        keys_of(&s0["totals"]),
        [
            "pool",
            "実施",
            "未実施",
            "未処理",
            "これから",
            "要判定",
            "apo",
            "cyomi",
            "bpo_pool"
        ]
    );
    assert_eq!(s0["week"], "2026-W35");
    assert_eq!(s0["kaden_base"], 129869);
}

/// `KetteiCells` のキーは `KETTEI_COLS` の右側と同じ並び + 合計 + 増加。
/// 列を足すときは両方を直す（片方だけだと画面の表と行がずれる）。
#[test]
fn 決定者の升目のキーは列定数と同じ並び() {
    let cells = super::KetteiCells::from_counts(&Counts::new(), None);
    let v = serde_json::to_value(cells).expect("JSON 化");
    let keys: Vec<&str> = v
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    let expect: Vec<&str> = super::KETTEI_COLS
        .iter()
        .map(|(_, k)| *k)
        .chain(["合計", "増加"])
        .collect();
    assert_eq!(keys, expect);
}

/// ts-rs が出す TS 型。React 側はこの名前・型で読む（`frontend/src/screens/sales-kpi/types.ts`）。
/// 生成物そのものは `app_api::tests::export_ts_bindings` が書き、CI が差分ゼロを見る。
#[test]
fn ts型の宣言は画面が読む形になっている() {
    use ts_rs::TS;
    // i64 は JSON では普通の数。bigint にすると画面の足し算ができない。
    let cfg = ts_rs::Config::new().with_large_int("number");
    let d = super::SalesKpiData::decl(&cfg);
    assert!(d.starts_with("type SalesKpiData = {"), "{d}");
    for want in [
        "generated_at: string,",
        "stale_days: number,",
        "teams: Array<string>,",
        "by_team: { [key in string]: { [key in string]: number } },",
        "people: Array<SalesKpiPerson>,",
        "stale: Array<SalesKpiDealRow>,",
        "kaden: SalesKpiKaden,",
        "kettei: SalesKpiKettei,",
        "list_stock: SalesKpiListStock,",
        "calls: SalesKpiCalls,",
        "snapshots: Array<SalesKpiSnapshot>,",
        "from_cache: boolean,",
    ] {
        assert!(d.contains(want), "「{want}」が無い: {d}");
    }
    let p = super::Person::decl(&cfg);
    assert!(p.contains("hsTeam?: string"), "{p}");
    assert!(!p.contains("counted"), "{p}");
    let r = super::DealRow::decl(&cfg);
    assert!(r.contains("days?: number"), "{r}");
    assert!(r.contains("past?: boolean"), "{r}");
    let k = super::Kettei::decl(&cfg);
    assert!(k.contains("no_owner: SalesKpiKetteiCells | null"), "{k}");
    let s = super::Snapshot::decl(&cfg);
    assert!(
        s.contains("list_stock: { [key in string]: SalesKpiStockTrendList } | null"),
        "{s}"
    );
    let row = super::KetteiRow::decl(&cfg);
    assert!(row.contains("決定者名"), "{row}");
    assert!(row.contains("ownerName: string"), "{row}");
}

/// `/api/sales-kpi/data` を fixture 経路（`SALES_KPI_FIXTURE_DIR`）で叩く。
/// fixture の環境変数はプロセス全体で共有されるので、触るテストはこのロックで直列にする
/// (並列実行だと片方の remove_var がもう片方の set_var を消し、たまに落ちていた)。
static FIXTURE_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Sheets が無くても 200 の JSON になり、中身はスナップショットと同じバイト列。
/// 旧画面 `/sales-kpi` と React 画面 `/app/sales-kpi` はどちらもこの JSON を読む。
#[tokio::test]
async fn fixture経路でapiがスナップショットと同じjsonを返す() {
    use axum::body::{to_bytes, Body};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let _env = FIXTURE_ENV_LOCK.lock().await;
    std::env::set_var(super::fixture::ENV_DIR, fixture_dir());
    std::env::set_var(super::fixture::ENV_TODAY, "2026-09-04");
    let app: axum::Router = super::routes::router().with_state(test_state());
    let res = app
        .oneshot(
            Request::builder()
                .uri("/api/sales-kpi/data")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    std::env::remove_var(super::fixture::ENV_DIR);
    std::env::remove_var(super::fixture::ENV_TODAY);

    assert_eq!(res.status(), StatusCode::OK);
    let ct = res
        .headers()
        .get("content-type")
        .expect("content-type")
        .to_str()
        .unwrap()
        .to_string();
    assert!(ct.starts_with("application/json"), "{ct}");
    let body = to_bytes(res.into_body(), 4 * 1024 * 1024).await.unwrap();
    let expected = std::fs::read(fixture_dir().join("payload_2026-09-04.json")).unwrap();
    assert!(
        body.as_ref() == expected.as_slice(),
        "API の JSON がスナップショットと違う（{} / {} バイト）",
        body.len(),
        expected.len()
    );
}

/// `SALES_KPI_FIXTURE_TODAY` が無ければ実際の今日で組む（fixture の日付から外れるので数字は変わる）。
/// ここでは「落ちずに JSON が返る」ことだけを見る。
#[test]
fn fixtureの判定日は環境変数が無ければ読めない() {
    let _env = FIXTURE_ENV_LOCK.blocking_lock();
    std::env::remove_var(super::fixture::ENV_TODAY);
    assert!(super::fixture::today_from_env().is_none());
    std::env::set_var(super::fixture::ENV_TODAY, "2026-09-04");
    assert_eq!(
        super::fixture::today_from_env(),
        Some(chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap())
    );
    std::env::remove_var(super::fixture::ENV_TODAY);
    assert!(
        super::fixture::dir_from_env().is_none() || std::env::var(super::fixture::ENV_DIR).is_ok()
    );
}

/// fixture 経路は、あとから足したシートのファイルが無くても空で通す（`load()` と同じ）。
#[test]
fn fixture経路は任意のシートが無くても組める() {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in [
        super::SHEET_SHODAN,
        super::SHEET_APO,
        super::SHEET_CYOMI,
        super::SHEET_KADEN,
        super::SHEET_KADEN_LIST,
        super::SHEET_MEMBER,
        super::SHEET_META,
    ] {
        std::fs::copy(
            fixture_dir().join(format!("{name}.tsv")),
            dir.path().join(format!("{name}.tsv")),
        )
        .expect("copy");
    }
    let sheets = super::fixture::sheets_from_dir(dir.path()).expect("sheets");
    assert!(sheets.weekly.rows.is_empty());
    assert!(sheets.kettei.rows.is_empty());
    let body = serde_json::to_value(build_payload(&sheets, fixture_day())).expect("JSON 化");
    assert_eq!(body["by_team"]["第1チーム"]["apo"], 31);
    assert!(body["snapshots"].as_array().expect("snapshots").is_empty());
    assert!(body["kettei"]["rows"].as_array().expect("rows").is_empty());
    // 必須のシートが無ければ Err
    std::fs::remove_file(dir.path().join(format!("{}.tsv", super::SHEET_SHODAN))).unwrap();
    assert!(super::fixture::sheets_from_dir(dir.path()).is_err());
}

fn test_state() -> std::sync::Arc<crate::AppState> {
    let config = crate::config::AppConfig::from_env();
    let cache = crate::db::cache::AppCache::new(60, 10);
    let rate_limiter = crate::auth::session::RateLimiter::new(5, 60);
    std::sync::Arc::new(crate::AppState {
        config,
        hw_db: None,
        indeed_db: None,
        turso_db: None,
        salesnow_db: None,
        scout_db: None,
        cache,
        rate_limiter,
        company_geo_cache: None,
        audit: None,
        google_oidc: None,
        crm_hubspot: None,
        hubspot: None,
    })
}

/// React 側の Vitest fixture（`frontend/src/screens/sales-kpi/__fixtures__/payload_2026-09-04.ts`）は
/// この JSON を TS の文字列にしたもの。両方が同じ材料であることを、ここで留める
/// （fixture を取り直したら両方を作り直す。片方だけだと画面のテストが古い形を通してしまう）。
#[test]
fn frontendのfixtureはスナップショットと同じjson() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("frontend/src/screens/sales-kpi/__fixtures__/payload_2026-09-04.ts");
    let ts = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("React 側の fixture が読めません {}: {e}", path.display()));
    let start = ts
        .find("FIXTURE_PAYLOAD_TEXT")
        .expect("FIXTURE_PAYLOAD_TEXT");
    let open = ts[start..].find('`').expect("開き `") + start + 1;
    let close = ts.rfind('`').expect("閉じ `");
    // テンプレート文字列のエスケープを戻す（\\ → \、\` → `、\${ → ${）
    let text = ts[open..close]
        .replace("\\\\", "\\")
        .replace("\\`", "`")
        .replace("\\${", "${");
    let expected = std::fs::read_to_string(fixture_dir().join("payload_2026-09-04.json")).unwrap();
    assert!(
        text == expected,
        "React 側の fixture が Rust のスナップショットと違う（{} / {} 文字）",
        text.chars().count(),
        expected.chars().count()
    );
}

#[test]
fn 見出しの月は固定文字でなく取得日から作る() {
    // 🔴 2026-10-02: 見出しが '2026年9月' の固定文字で、10 月になっても 9 月と出ていた。
    //    月は TODAY(generated_at の日付)から作る。固定の年月を書き戻したら落とす。
    let html = include_str!("../../../templates/tabs/sales_kpi.html");
    let line = html
        .lines()
        .find(|l| l.contains("$('range').textContent="))
        .expect("見出しの期間を書く行が無い");
    assert!(
        !line.contains("年9月") && !line.contains("'2026年"),
        "見出しの月が固定文字に戻っている: {line}"
    );
    assert!(
        line.contains("TODAY"),
        "見出しの月を TODAY から作っていない: {line}"
    );
}

/// 「直す場所」のリンクは環境変数から作る。無い・形が違うときは null で、シートの ID はコードに無い。
#[test]
fn 直す場所のリンクは環境変数から作る() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |k: &str| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| v.to_string())
        }
    };
    let l = super::SheetLinks::from_lookup(env(&[]));
    assert_eq!((l.roster, l.exclude, l.list_groups), (None, None, None));

    let l = super::SheetLinks::from_lookup(env(&[
        ("SALES_KPI_ROSTER_SPREADSHEET_ID", " roster-id "),
        ("SPREADSHEET_ID", "ops_id"),
    ]));
    assert_eq!(
        l.roster.as_deref(),
        Some("https://docs.google.com/spreadsheets/d/roster-id/edit")
    );
    assert_eq!(
        l.exclude.as_deref(),
        Some("https://docs.google.com/spreadsheets/d/ops_id/edit")
    );
    assert_eq!(l.list_groups, l.exclude);

    // 日次同期の書き先があればそちら (集計除外・リスト区分は日次同期が読むシートにある)
    let l = super::SheetLinks::from_lookup(env(&[
        ("SALES_KPI_SYNC_SPREADSHEET_ID", "sync-id"),
        ("SPREADSHEET_ID", "ops-id"),
    ]));
    assert_eq!(
        l.exclude.as_deref(),
        Some("https://docs.google.com/spreadsheets/d/sync-id/edit")
    );

    // href にそのまま入るので、ID に使わない文字があれば出さない
    let l = super::SheetLinks::from_lookup(env(&[
        ("SALES_KPI_ROSTER_SPREADSHEET_ID", "x\"><script>"),
        ("SPREADSHEET_ID", "a/b"),
    ]));
    assert_eq!((l.roster, l.exclude), (None, None));
}

/// `build_payload` は環境変数を読まず、`sheet_links` のキーを出さない (旧 JSON と同じ形)。
#[test]
fn build_payloadは直す場所のキーを出さない() {
    let body = payload();
    assert!(body.get("sheet_links").is_none());
}
