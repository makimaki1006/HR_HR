//! 見る人ごとのフォルダに、主な数だけのまとめ（`overview.csv`）を足す（RL32）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL32-views-overview.md`
//! 決定: `docs/architecture/rikurozi-ops-jan-mock-plan.md` §5 の項目 30（2026-12-19 オーナー:
//!       各シートの先頭の「まとめ」タブを作る（主な数だけ））。ファイル名・行の形・「主な数」の
//!       選び方・`label` と `note` の文は設計役の案（未合意）
//!
//! - 作るのは `all/`・`units/<unit_id>/`・`members/<member_id>/` の全部のフォルダ（1 フォルダに 1 つ）。
//!   中身はそのフォルダに置かれたファイルだけから作る（別のフォルダのファイルを読まない。
//!   管理向けだけのファイルはユニット・メンバーのまとめに出ない）。
//! - 節の元のファイルがそのフォルダに無ければ、その節の行は出さない。
//! - 自分の範囲の行が無い・値が空でも、`label`・`note` は同じ文を出し、`value`・`target` だけ空にする
//!   （行の有る日と無い日でシートの形を変えないため）。
//! - `label` と `note` は固定の文（元の `metric_label` は使わない。`,` を含めない）。
//! - メンバーのまとめには `stale` の節を出さない（更新漏れの候補は元の計画ではユニット長・管理向けで、
//!   メンバーのシートに出すかは見せる側が決める。まとめは先頭のタブに必ず貼るので、
//!   まとめに入れるとその判断が残らない）。
//! - 値は元の文字列のまま（読み直して書き直さない）。合計だけ整数として足す。
//! - 名前は一切出さない（名前は `index.csv` にあり、`index.csv` は共有しない決まり）。
//! - RL37: RL33〜35 の書き出し（遅れの印・比べる値・ヨミの区分・アポのランク・CS の流れ）の主な数を
//!   RL32 の節の後ろに足す（仕様: `docs/rikurozi_ops/tasks/RL37-overview-more.md`。足す数・
//!   `label`・`note` の文は設計役の案（オーナー未合意））。比べる値はメンバーのまとめにだけ、
//!   割り振り待ちの案件は `all/` のまとめにだけ出す。
//! - RL37b: CS の 2 節は、ユニット・メンバーではそのフォルダに CS の案件か段の行があるときだけ出す
//!   （FS の人・ユニットのまとめに CS の 0 の行を並べない）。割り振り待ちは `unassigned` だけを数える
//!   （`cs-suggest` が候補を出す対象と同じ。`unmapped` は HubSpot に担当がいるので待ちに入れない）。

use anyhow::{anyhow, bail, Result};
use std::collections::{BTreeMap, BTreeSet};

use super::calls_check_export::hubspot_per_zoom_pct;
use super::summary_export::csv_line;
use super::views_export::{Content, Files, Plan};

/// 作るファイルの名前。
const FILE_NAME: &str = "overview.csv";

/// まとめの見出し。
const HEADER: &str = "section,item,label,scope_type,scope_id,value,target,note";

// ---------------------------------------------------------------------------
// 元のファイルと列の名前
// ---------------------------------------------------------------------------

const PROGRESS_FILE: &str = "progress.csv";
const CALLS_SOURCE_FILE: &str = "calls_source.csv";
const MEETINGS_LEVEL_FILE: &str = "meetings_level.csv";
const BATCHES_FILE: &str = "batches.csv";
const BATCHES_OLD_FILE: &str = "batches_old.csv";
const CALLS_CHECK_FILE: &str = "calls_check.csv";
const STALE_SUMMARY_FILE: &str = "stale_summary.csv";
const CS_FILE: &str = "cs.csv";
// RL37 で読むファイル（RL33〜35 の書き出し）。
const PACE_ALERTS_FILE: &str = "pace_alerts.csv";
const BENCHMARKS_FILE: &str = "benchmarks.csv";
const YOMI_LEVEL_FILE: &str = "yomi_level.csv";
const APPOINTMENTS_QUALITY_FILE: &str = "appointments_quality.csv";
const CS_ENGAGEMENTS_FILE: &str = "cs_engagements.csv";
const CS_STEPS_FILE: &str = "cs_steps.csv";

/// `all/` の部署の集まりを読む順（この順に、初めて出てきた部署を並べる）。
///
/// RL37 のファイルは RL32 のファイルの後ろ（RL32 の部署の順を変えない）。
const DEPARTMENT_FILES: [&str; 8] = [
    PROGRESS_FILE,
    CALLS_SOURCE_FILE,
    MEETINGS_LEVEL_FILE,
    CALLS_CHECK_FILE,
    STALE_SUMMARY_FILE,
    PACE_ALERTS_FILE,
    YOMI_LEVEL_FILE,
    APPOINTMENTS_QUALITY_FILE,
];

const COLUMN_SCOPE_TYPE: &str = "scope_type";
const COLUMN_SCOPE_ID: &str = "scope_id";
const COLUMN_METRIC: &str = "metric";
const COLUMN_ACTUAL: &str = "actual";
const COLUMN_TARGET: &str = "target";
const COLUMN_BUSINESS_DAY_SEQ: &str = "business_day_seq";
const COLUMN_BUSINESS_DAYS_IN_MONTH: &str = "business_days_in_month";
const COLUMN_CALLS_FROM_FALLBACK: &str = "calls_from_fallback";
const COLUMN_DEALS_TOTAL: &str = "deals_total";
const COLUMN_DEALS_CALLED: &str = "deals_called";
const COLUMN_APPOINTMENTS: &str = "appointments";
const COLUMN_WON: &str = "won";
const COLUMN_DEALS_CALLED_IN_MONTH: &str = "deals_called_in_month";
const COLUMN_RECEIVED: &str = "received";
const COLUMN_ASSIGNED: &str = "assigned";
const COLUMN_AVG_DAYS_TO_FIRST_ASSIGN: &str = "avg_days_to_first_assign";
const COLUMN_STATUS: &str = "status";
const COLUMN_PEER_MEDIAN: &str = "peer_median";
const COLUMN_PEER_TOP_QUARTILE: &str = "peer_top_quartile";
const COLUMN_ASSIGNMENT_STATE: &str = "assignment_state";
const COLUMN_STEPS_OVERDUE: &str = "steps_overdue";
const COLUMN_OVERDUE: &str = "overdue";

/// 範囲の種類（元の CSV の値と、まとめの `scope_type`）。
const SCOPE_DEPARTMENT: &str = "department";
const SCOPE_UNIT: &str = "unit";
const SCOPE_MEMBER: &str = "member";
/// `member_id` で分けるファイルと `cs.csv` の行の、`all/` での範囲。
const SCOPE_ALL: &str = "all";

// ---------------------------------------------------------------------------
// 節・項目・固定の文
// ---------------------------------------------------------------------------

const SECTION_AS_OF: &str = "as_of";
const SECTION_PROGRESS: &str = "progress";
const SECTION_MEETINGS_LEVEL: &str = "meetings_level";
const SECTION_BATCHES: &str = "batches";
const SECTION_BATCHES_OLD: &str = "batches_old";
const SECTION_CALLS_CHECK: &str = "calls_check";
const SECTION_STALE: &str = "stale";
const SECTION_CS: &str = "cs";
const SECTION_PACE: &str = "pace";
const SECTION_BENCHMARKS: &str = "benchmarks";
const SECTION_YOMI_LEVEL: &str = "yomi_level";
const SECTION_APPOINTMENTS_QUALITY: &str = "appointments_quality";
const SECTION_CS_ENGAGEMENTS: &str = "cs_engagements";
const SECTION_CS_STEPS: &str = "cs_steps";

const ITEM_AS_OF: &str = "as_of";
const ITEM_BUSINESS_DAY_SEQ: &str = "business_day_seq";
const ITEM_BUSINESS_DAYS_IN_MONTH: &str = "business_days_in_month";
const ITEM_CALLS_FROM_FALLBACK: &str = "calls_from_fallback";
const ITEM_BATCH_COUNT: &str = "batch_count";
const ITEM_DEALS_TOTAL: &str = "deals_total";
const ITEM_DEALS_CALLED: &str = "deals_called";
const ITEM_CONSUMPTION_PCT: &str = "consumption_pct";
const ITEM_APPOINTMENTS: &str = "appointments";
const ITEM_WON: &str = "won";
const ITEM_DEALS_CALLED_IN_MONTH: &str = "deals_called_in_month";

const LABEL_AS_OF: &str = "見る日";
const LABEL_BUSINESS_DAY_SEQ: &str = "営業日（何日目）";
const LABEL_BUSINESS_DAYS_IN_MONTH: &str = "月の営業日";
const LABEL_CALLS_FROM_FALLBACK: &str = "うち HubSpot の通話で補った発信";
const LABEL_BATCH_COUNT: &str = "配った回";
const LABEL_DEALS_TOTAL: &str = "配った取引";
const LABEL_DEALS_CALLED: &str = "架電した取引";
const LABEL_CONSUMPTION_PCT: &str = "消化の割合（%）";
const LABEL_BATCH_APPOINTMENTS: &str = "回のアポ";
const LABEL_BATCH_WON: &str = "回の成約";
const LABEL_OLD_BATCH_COUNT: &str = "今月も使った古い回";
const LABEL_DEALS_CALLED_IN_MONTH: &str = "そのうち今月架電した取引";

/// 予実の 6 指標（`metric`, `label`）。
///
/// RL31 の横長の表（`views_wide.rs` の `VALUE_ROWS`）と同じ並びと文（12 月の見本のユニット長向けの並び）。
/// `views_wide.rs` は触らないので、同じ文をここに持つ（食い違いに気づいたらテストで確かめる）。
const PROGRESS_METRICS: [(&str, &str); 6] = [
    ("calls", "発信"),
    ("connected_calls", "架電"),
    ("contacts", "接触"),
    ("appointments", "アポ"),
    ("meetings_held", "商談"),
    ("won", "成約"),
];

/// 補った発信の `note`。
const NOTE_CALLS_FROM_FALLBACK: &str =
    "Zoom のデータが無い日・人の発信を HubSpot の通話で補った分（2026-12-19 仮決定）";

/// 商談の役職の行（列の名前, `label`, `note`）。`note` は `unknown_level` だけ。
const MEETINGS_LEVEL_ITEMS: [(&str, &str, &str); 3] = [
    ("decision_maker", "商談（決裁者）", ""),
    ("non_decision_maker", "商談（決裁者以外）", ""),
    (
        "unknown_level",
        "商談（役職不明）",
        "商談属性の入力は 2026-10 から。それより前は不明が多い",
    ),
];

/// 配った回の `note`。
const NOTE_BATCH_COUNT: &str = "list_batch.export_from（既定 2026-09-01）から見る日までに配った回のうち今月に数が動きうる回（今月配った回だけではない）";
const NOTE_DEALS_CALLED: &str = "Zoom Phone の架電だけで数える（HubSpot の通話では補わない）";
const NOTE_BATCH_APPOINTMENTS: &str =
    "配った日から数えるので今月の予実のアポとは合わない（理由は metrics の batches.appointments）";
const NOTE_BATCH_WON: &str = "同じ理由で今月の予実の成約とは合わない";

/// 古い回の `note`。
const NOTE_OLD_BATCH_COUNT: &str = "消化の割合には入れない";

/// 遅れの印の行（`status` の値 = `item`, `label`, `note`）。`not_checked`（判定しない指標）は出さない。
const PACE_ITEMS: [(&str, &str, &str); 3] = [
    (
        "behind",
        "遅れている指標",
        "営業日の進みに対して実績が pace_target を下回った指標の数（判定するのは設定 pace.alert_metrics の指標）",
    ),
    ("on_pace", "進みどおりの指標", ""),
    (
        "no_target",
        "目標が無く判定しない指標",
        "月の目標が空の指標の数（目標が入れば判定する）",
    ),
];

/// `pace_alerts.csv` の `status` に出てよい値（`PACE_ITEMS` と `not_checked`）。
const PACE_STATUS_NOT_CHECKED: &str = "not_checked";

/// 比べる値の行の `note`（中央の値・上位 4 分の 1）。
const NOTE_PEER_MEDIAN: &str = "同じ部署の人の中央の値（名前なし）。比べる相手が少ないときと設定 benchmark.enabled が 0 のときは空";
const NOTE_PEER_TOP_QUARTILE: &str = "同じ部署の人の上位 4 分の 1 の値（名前なし）";

/// ヨミの区分の行（列の名前 = `item`, `label`, `note`）。
const YOMI_ITEMS: [(&str, &str, &str); 6] = [
    (
        "yomi",
        "ヨミ（合計）",
        "その月にヨミのステージに入った数（今ヨミにいる数ではない）",
    ),
    ("yomi_a", "ヨミ A", ""),
    ("yomi_b", "ヨミ B", ""),
    ("yomi_c", "ヨミ C", ""),
    ("yomi_d", "ヨミ D", ""),
    ("yomi_unknown", "ヨミ（区分不明）", ""),
];

/// アポのランクの行（列の名前 = `item`, `label`, `note`）。自動判定の区分（`ai_*`）は出さない
/// （モック版ではアポの質をランクで見る。§5 の項目 35）。
const APPOINTMENT_RANK_ITEMS: [(&str, &str, &str); 8] = [
    (
        "appointments",
        "アポ（ランクの内訳の合計）",
        "ランクは取引の今の値（同じ取引の前のアポにも今のランクが付く）",
    ),
    ("rank_s", "ランク S", ""),
    ("rank_a", "ランク A", ""),
    ("rank_b", "ランク B", ""),
    ("rank_c", "ランク C", ""),
    ("rank_no_call", "ランク 電話なし", ""),
    ("rank_unavailable", "ランク 取れない", ""),
    (
        "rank_unknown",
        "ランク 不明",
        "ランクが空の取引・まだ受け渡しで項目を読んでいない取引（受け渡しに項目が無いときは全部）",
    ),
];

/// CS の流れの項目と文。
const ITEM_ENGAGEMENTS: &str = "engagements";
const ITEM_UNASSIGNED: &str = "unassigned";
const ITEM_WITH_OVERDUE_STEPS: &str = "with_overdue_steps";
const ITEM_OPEN_STEPS: &str = "open_steps";
const ITEM_OVERDUE_STEPS: &str = "overdue_steps";
const LABEL_ENGAGEMENTS: &str = "CS の案件";
const LABEL_UNASSIGNED: &str = "割り振り待ちの案件";
const LABEL_WITH_OVERDUE_STEPS: &str = "期限切れの段がある案件";
const LABEL_OPEN_STEPS: &str = "まだ済んでいない段";
const LABEL_OVERDUE_STEPS: &str = "期限切れの段";
const NOTE_ENGAGEMENTS: &str = "受注日が直近の案件（設定 cs_export.recent_days。既定 180 日）";
const NOTE_UNASSIGNED: &str = "担当のいない案件（unassigned。cs-suggest が割り振りの候補を出す対象と同じ）。HubSpot に担当はいるが対応表に無い案件（unmapped）は入れない。管理のまとめにだけ出す";
const NOTE_OVERDUE_STEPS: &str =
    "1 月は段の済みを付けないので期限の来た段は全部期限切れに数える（§5 の項目 31）";
/// `cs_engagements.csv` の `assignment_state` の値。
const STATE_ASSIGNED: &str = "assigned";
const STATE_UNMAPPED: &str = "unmapped";
const STATE_UNASSIGNED: &str = "unassigned";

/// 架電数の照合の行（列の名前, `label`）。
const CALLS_CHECK_ITEMS: [(&str, &str, &str); 4] = [
    ("zoom_calls", "Zoom の発信", ""),
    ("hubspot_calls", "HubSpot の通話", ""),
    ("hubspot_per_zoom_pct", "HubSpot ÷ Zoom（%）", ""),
    ("member_days_flagged", "印の付いた人 × 日", ""),
];

/// 更新漏れの行（列の名前, `label`）。
const STALE_ITEMS: [(&str, &str, &str); 2] = [
    ("meeting_overdue", "予定日を過ぎた", ""),
    ("meeting_date_missing", "予定日が無い", ""),
];

/// CS の行（列の名前, `label`）。
const CS_ITEMS: [(&str, &str); 3] = [
    (COLUMN_RECEIVED, "受注"),
    (COLUMN_ASSIGNED, "割り振り済み"),
    (COLUMN_AVG_DAYS_TO_FIRST_ASSIGN, "割り振りまでの平均日数"),
];

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

/// `plan` の全部のフォルダに `overview.csv` を足す。
///
/// - 入力に同じ名前のファイルがあればエラー（何も書かない。呼び出すのは書く前）。
/// - 途中でエラーになっても `plan` を変えない（全部作ってから足す）。
pub(super) fn add_overview(plan: &mut Plan, as_of: &str) -> Result<()> {
    if plan.all.contains_key(FILE_NAME) {
        bail!(
            "入力に {FILE_NAME} があります。export-views が作るファイルと同じ名前なので、入力から外してください"
        );
    }

    // 先に全部作る（どれか 1 つでエラーになったら、計画を中途半端に変えない）。
    let all = overview_content(Folder::All, "", &plan.all, as_of)?;
    let mut unit_contents: Vec<(String, Content)> = Vec::with_capacity(plan.units.len());
    for (unit_id, files) in &plan.units {
        unit_contents.push((
            unit_id.clone(),
            overview_content(Folder::Unit, unit_id, files, as_of)?,
        ));
    }
    let mut member_contents: Vec<(String, Content)> = Vec::with_capacity(plan.members.len());
    for (member_id, files) in &plan.members {
        member_contents.push((
            member_id.clone(),
            overview_content(Folder::Member, member_id, files, as_of)?,
        ));
    }

    plan.all.insert(FILE_NAME.to_string(), all);
    for (unit_id, content) in unit_contents {
        if let Some(files) = plan.units.get_mut(&unit_id) {
            files.insert(FILE_NAME.to_string(), content);
        }
    }
    for (member_id, content) in member_contents {
        if let Some(files) = plan.members.get_mut(&member_id) {
            files.insert(FILE_NAME.to_string(), content);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 1 つのフォルダの中身（純粋な計算）
// ---------------------------------------------------------------------------

/// まとめを作るフォルダの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Folder {
    /// `all/`（部署ごとに 1 組）。
    All,
    /// `units/<unit_id>/`。
    Unit,
    /// `members/<member_id>/`。
    Member,
}

/// まとめの 1 行の、範囲（`scope_type`・`scope_id`）以外の欄。
#[derive(Debug, Clone, Copy)]
struct Fields<'a> {
    section: &'a str,
    item: &'a str,
    label: &'a str,
    value: &'a str,
    target: &'a str,
    note: &'a str,
}

impl Fields<'_> {
    /// 範囲を足して 1 行にする。
    fn line(&self, scope_type: &str, scope_id: &str) -> String {
        csv_line(&[
            self.section,
            self.item,
            self.label,
            scope_type,
            scope_id,
            self.value,
            self.target,
            self.note,
        ])
    }
}

/// 1 つのフォルダの `overview.csv` の中身。
///
/// - `id` はユニットの ID かメンバーの ID（`all/` では使わない）。
fn overview_content(folder: Folder, id: &str, files: &Files, as_of: &str) -> Result<Content> {
    // `scope_type`/`scope_id` で分ける節の組（`all/` は部署の集まり、ほかは自分の ID）。
    let groups = scope_groups(folder, id, files)?;
    // `member_id` で分けるファイルの行の範囲（`all/` は `all`・空）。
    let (folder_type, folder_id) = match folder {
        Folder::All => (SCOPE_ALL, ""),
        Folder::Unit => (SCOPE_UNIT, id),
        Folder::Member => (SCOPE_MEMBER, id),
    };

    let mut rows: Vec<String> = Vec::new();
    rows.push(
        Fields {
            section: SECTION_AS_OF,
            item: ITEM_AS_OF,
            label: LABEL_AS_OF,
            value: as_of,
            target: "",
            note: "",
        }
        .line("", ""),
    );
    progress_rows(files, &groups, &mut rows)?;
    scope_section_rows(
        files,
        &groups,
        &mut rows,
        &ScopeSection {
            section: SECTION_MEETINGS_LEVEL,
            file: MEETINGS_LEVEL_FILE,
            items: &MEETINGS_LEVEL_ITEMS,
        },
    )?;
    batches_rows(files, folder_type, folder_id, &mut rows)?;
    batches_old_rows(files, folder_type, folder_id, &mut rows)?;
    scope_section_rows(
        files,
        &groups,
        &mut rows,
        &ScopeSection {
            section: SECTION_CALLS_CHECK,
            file: CALLS_CHECK_FILE,
            items: &CALLS_CHECK_ITEMS,
        },
    )?;
    // メンバーのまとめには更新漏れの節を出さない。
    if folder != Folder::Member {
        scope_section_rows(
            files,
            &groups,
            &mut rows,
            &ScopeSection {
                section: SECTION_STALE,
                file: STALE_SUMMARY_FILE,
                items: &STALE_ITEMS,
            },
        )?;
    }
    cs_rows(files, &mut rows)?;

    // RL37: RL33〜35 の書き出しの主な数（RL32 の節の後ろ。RL32 の行の位置を変えない）。
    pace_rows(files, &groups, &mut rows)?;
    if folder == Folder::Member {
        // 比べる値は見る人ごとの値なので、メンバーのまとめにだけ出す。
        benchmarks_rows(files, folder_id, &mut rows)?;
    }
    scope_section_rows(
        files,
        &groups,
        &mut rows,
        &ScopeSection {
            section: SECTION_YOMI_LEVEL,
            file: YOMI_LEVEL_FILE,
            items: &YOMI_ITEMS,
        },
    )?;
    scope_section_rows(
        files,
        &groups,
        &mut rows,
        &ScopeSection {
            section: SECTION_APPOINTMENTS_QUALITY,
            file: APPOINTMENTS_QUALITY_FILE,
            items: &APPOINTMENT_RANK_ITEMS,
        },
    )?;
    // ユニット・メンバーでは、CS の案件か段の行があるフォルダ（CS の案件を担当している人・ユニット）
    // だけに CS の節を出す。`all/` はファイルがあればいつも出す。
    if folder == Folder::All
        || has_rows(files, CS_ENGAGEMENTS_FILE)
        || has_rows(files, CS_STEPS_FILE)
    {
        cs_engagements_rows(files, folder, folder_type, folder_id, &mut rows)?;
        cs_steps_rows(files, folder_type, folder_id, &mut rows)?;
    }

    Ok(Content {
        header: HEADER.to_string(),
        rows,
    })
}

/// `scope_type`/`scope_id` で分ける節の組（`scope_type`・`scope_id`）。
///
/// - `all/`: `all/` のファイルに出てくる部署（初めて出てきた順）。どのファイルにも部署の行が無ければ、
///   部署が空の 1 組。
/// - ユニット・メンバー: 自分の ID の 1 組。
fn scope_groups(folder: Folder, id: &str, files: &Files) -> Result<Vec<(String, String)>> {
    match folder {
        Folder::All => {
            let departments = departments(files)?;
            if departments.is_empty() {
                Ok(vec![(SCOPE_DEPARTMENT.to_string(), String::new())])
            } else {
                Ok(departments
                    .into_iter()
                    .map(|scope_id| (SCOPE_DEPARTMENT.to_string(), scope_id))
                    .collect())
            }
        }
        Folder::Unit => Ok(vec![(SCOPE_UNIT.to_string(), id.to_string())]),
        Folder::Member => Ok(vec![(SCOPE_MEMBER.to_string(), id.to_string())]),
    }
}

/// `all/` の部署の集まり（初めて出てきた順）。
///
/// `DEPARTMENT_FILES` の順に、各ファイルの `scope_type = 'department'` の行の `scope_id` を読む。
/// ふつうは `progress.csv` で全部の部署が出そろい、ほかのファイルにだけある部署は後ろに足される
/// （どのファイルの部署の行も落とさないため）。
fn departments(files: &Files) -> Result<Vec<String>> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut order: Vec<String> = Vec::new();
    for file in DEPARTMENT_FILES {
        let Some(content) = files.get(file) else {
            continue;
        };
        let table = Table::parse(file, content)?;
        let scope_type_index = table.index(file, COLUMN_SCOPE_TYPE)?;
        let scope_id_index = table.index(file, COLUMN_SCOPE_ID)?;
        for record in &table.records {
            if field(record, scope_type_index) != SCOPE_DEPARTMENT {
                continue;
            }
            let scope_id = field(record, scope_id_index).to_string();
            if seen.insert(scope_id.clone()) {
                order.push(scope_id);
            }
        }
    }
    Ok(order)
}

/// 予実の節（`progress.csv`）と、補った発信の行（`calls_source.csv`）。
///
/// 営業日は自分の範囲の最初の行から、6 指標は自分の範囲のその `metric` の行から読む。
/// 補った発信の行は `calls_source.csv` の自分の範囲の行から読む（元のファイルが無ければ出さない）。
fn progress_rows(files: &Files, groups: &[(String, String)], rows: &mut Vec<String>) -> Result<()> {
    let progress = match files.get(PROGRESS_FILE) {
        Some(content) => Some(ProgressSource::parse(content)?),
        None => None,
    };
    let calls_source = match files.get(CALLS_SOURCE_FILE) {
        Some(content) => Some(CallsSource::parse(content)?),
        None => None,
    };
    // 元のファイルがどちらも無ければ、この節は出さない。
    if progress.is_none() && calls_source.is_none() {
        return Ok(());
    }

    for (scope_type, scope_id) in groups {
        if let Some(source) = &progress {
            let scope_rows = source.file.rows(scope_type, scope_id);
            let first = scope_rows.first().copied();
            let business_day_seq = first
                .map(|record| field(record, source.business_day_seq))
                .unwrap_or("");
            let business_days_in_month = first
                .map(|record| field(record, source.business_days_in_month))
                .unwrap_or("");
            rows.push(
                Fields {
                    section: SECTION_PROGRESS,
                    item: ITEM_BUSINESS_DAY_SEQ,
                    label: LABEL_BUSINESS_DAY_SEQ,
                    value: business_day_seq,
                    target: "",
                    note: "",
                }
                .line(scope_type, scope_id),
            );
            rows.push(
                Fields {
                    section: SECTION_PROGRESS,
                    item: ITEM_BUSINESS_DAYS_IN_MONTH,
                    label: LABEL_BUSINESS_DAYS_IN_MONTH,
                    value: business_days_in_month,
                    target: "",
                    note: "",
                }
                .line(scope_type, scope_id),
            );
            for (metric, label) in PROGRESS_METRICS {
                let record = scope_rows
                    .iter()
                    .copied()
                    .find(|record| field(record, source.metric) == metric);
                rows.push(
                    Fields {
                        section: SECTION_PROGRESS,
                        item: metric,
                        label,
                        value: record
                            .map(|record| field(record, source.actual))
                            .unwrap_or(""),
                        target: record
                            .map(|record| field(record, source.target))
                            .unwrap_or(""),
                        note: "",
                    }
                    .line(scope_type, scope_id),
                );
            }
        }
        if let Some(source) = &calls_source {
            let record = source.file.first_row(scope_type, scope_id);
            rows.push(
                Fields {
                    section: SECTION_PROGRESS,
                    item: ITEM_CALLS_FROM_FALLBACK,
                    label: LABEL_CALLS_FROM_FALLBACK,
                    value: record
                        .map(|record| field(record, source.fallback))
                        .unwrap_or(""),
                    target: "",
                    note: NOTE_CALLS_FROM_FALLBACK,
                }
                .line(scope_type, scope_id),
            );
        }
    }
    Ok(())
}

/// 範囲ごとに 1 組を出す節（`scope_type`/`scope_id` で分けるファイル）。
struct ScopeSection<'a> {
    /// 節の名前（`section`）。
    section: &'a str,
    /// 元のファイル名。
    file: &'a str,
    /// 出す行（列の名前 = `item`, `label`, `note`）。
    items: &'a [(&'a str, &'a str, &'a str)],
}

/// 範囲ごとに 1 組を出す節の行を足す（自分の範囲の行が無ければ `value` は空）。
///
/// 元のファイルがそのフォルダに無ければ、何も足さない。
fn scope_section_rows(
    files: &Files,
    groups: &[(String, String)],
    rows: &mut Vec<String>,
    section: &ScopeSection,
) -> Result<()> {
    let Some(content) = files.get(section.file) else {
        return Ok(());
    };
    let file = ScopedFile::parse(section.file, content, None)?;
    let indexes: Vec<usize> = section
        .items
        .iter()
        .map(|(column, _, _)| file.index(section.file, column))
        .collect::<Result<Vec<usize>>>()?;

    for (scope_type, scope_id) in groups {
        let record = file.first_row(scope_type, scope_id);
        for (index, (item, label, note)) in indexes.iter().zip(section.items.iter()) {
            rows.push(
                Fields {
                    section: section.section,
                    item,
                    label,
                    value: record.map(|record| field(record, *index)).unwrap_or(""),
                    target: "",
                    note,
                }
                .line(scope_type, scope_id),
            );
        }
    }
    Ok(())
}

/// 配った回の節（`batches.csv`）。フォルダのファイルの全部の行を数える。
///
/// 元のファイルがそのフォルダに無ければ、何も足さない。
fn batches_rows(
    files: &Files,
    scope_type: &str,
    scope_id: &str,
    rows: &mut Vec<String>,
) -> Result<()> {
    let Some(content) = files.get(BATCHES_FILE) else {
        return Ok(());
    };
    let table = Table::parse(BATCHES_FILE, content)?;
    let total_index = table.index(BATCHES_FILE, COLUMN_DEALS_TOTAL)?;
    let called_index = table.index(BATCHES_FILE, COLUMN_DEALS_CALLED)?;
    let appointments_index = table.index(BATCHES_FILE, COLUMN_APPOINTMENTS)?;
    let won_index = table.index(BATCHES_FILE, COLUMN_WON)?;

    let mut deals_total: i64 = 0;
    let mut deals_called: i64 = 0;
    let mut appointments: i64 = 0;
    let mut won: i64 = 0;
    for record in &table.records {
        deals_total += sum_field(BATCHES_FILE, COLUMN_DEALS_TOTAL, field(record, total_index))?;
        deals_called += sum_field(
            BATCHES_FILE,
            COLUMN_DEALS_CALLED,
            field(record, called_index),
        )?;
        appointments += sum_field(
            BATCHES_FILE,
            COLUMN_APPOINTMENTS,
            field(record, appointments_index),
        )?;
        won += sum_field(BATCHES_FILE, COLUMN_WON, field(record, won_index))?;
    }

    let batch_count = table.records.len().to_string();
    let deals_total_value = deals_total.to_string();
    let deals_called_value = deals_called.to_string();
    let appointments_value = appointments.to_string();
    let won_value = won.to_string();
    // 消化の割合（`deals_called` の合計 ÷ `deals_total` の合計 × 100 の小数 1 桁。0 で割るときは空）。
    let consumption = hubspot_per_zoom_pct(deals_total, deals_called).unwrap_or_default();

    for (item, label, value, note) in [
        (
            ITEM_BATCH_COUNT,
            LABEL_BATCH_COUNT,
            batch_count.as_str(),
            NOTE_BATCH_COUNT,
        ),
        (
            ITEM_DEALS_TOTAL,
            LABEL_DEALS_TOTAL,
            deals_total_value.as_str(),
            "",
        ),
        (
            ITEM_DEALS_CALLED,
            LABEL_DEALS_CALLED,
            deals_called_value.as_str(),
            NOTE_DEALS_CALLED,
        ),
        (
            ITEM_CONSUMPTION_PCT,
            LABEL_CONSUMPTION_PCT,
            consumption.as_str(),
            "",
        ),
        (
            ITEM_APPOINTMENTS,
            LABEL_BATCH_APPOINTMENTS,
            appointments_value.as_str(),
            NOTE_BATCH_APPOINTMENTS,
        ),
        (
            ITEM_WON,
            LABEL_BATCH_WON,
            won_value.as_str(),
            NOTE_BATCH_WON,
        ),
    ] {
        rows.push(
            Fields {
                section: SECTION_BATCHES,
                item,
                label,
                value,
                target: "",
                note,
            }
            .line(scope_type, scope_id),
        );
    }
    Ok(())
}

/// 古い回の節（`batches_old.csv`）。フォルダのファイルの全部の行を数える。
///
/// 元のファイルがそのフォルダに無ければ、何も足さない。
fn batches_old_rows(
    files: &Files,
    scope_type: &str,
    scope_id: &str,
    rows: &mut Vec<String>,
) -> Result<()> {
    let Some(content) = files.get(BATCHES_OLD_FILE) else {
        return Ok(());
    };
    let table = Table::parse(BATCHES_OLD_FILE, content)?;
    let called_in_month_index = table.index(BATCHES_OLD_FILE, COLUMN_DEALS_CALLED_IN_MONTH)?;

    let mut deals_called_in_month: i64 = 0;
    for record in &table.records {
        deals_called_in_month += sum_field(
            BATCHES_OLD_FILE,
            COLUMN_DEALS_CALLED_IN_MONTH,
            field(record, called_in_month_index),
        )?;
    }

    let batch_count = table.records.len().to_string();
    let deals_called_in_month_value = deals_called_in_month.to_string();
    for (item, label, value, note) in [
        (
            ITEM_BATCH_COUNT,
            LABEL_OLD_BATCH_COUNT,
            batch_count.as_str(),
            NOTE_OLD_BATCH_COUNT,
        ),
        (
            ITEM_DEALS_CALLED_IN_MONTH,
            LABEL_DEALS_CALLED_IN_MONTH,
            deals_called_in_month_value.as_str(),
            "",
        ),
    ] {
        rows.push(
            Fields {
                section: SECTION_BATCHES_OLD,
                item,
                label,
                value,
                target: "",
                note,
            }
            .line(scope_type, scope_id),
        );
    }
    Ok(())
}

/// CS の節（`cs.csv` の 1 行目）。範囲は `all`・空。
///
/// 元のファイルがそのフォルダに無ければ、何も足さない。行が無ければ `value` は空。
fn cs_rows(files: &Files, rows: &mut Vec<String>) -> Result<()> {
    let Some(content) = files.get(CS_FILE) else {
        return Ok(());
    };
    let table = Table::parse(CS_FILE, content)?;
    let indexes: Vec<usize> = CS_ITEMS
        .iter()
        .map(|(column, _)| table.index(CS_FILE, column))
        .collect::<Result<Vec<usize>>>()?;

    let record = table.records.first();
    for (index, (item, label)) in indexes.iter().zip(CS_ITEMS.iter()) {
        rows.push(
            Fields {
                section: SECTION_CS,
                item,
                label,
                value: record.map(|record| field(record, *index)).unwrap_or(""),
                target: "",
                note: "",
            }
            .line(SCOPE_ALL, ""),
        );
    }
    Ok(())
}

/// 遅れの印の節（`pace_alerts.csv`）。範囲ごとに `status` の数を数える。
///
/// - 元のファイルがそのフォルダに無ければ、何も足さない。
/// - 自分の範囲の行が無ければ `value` は空（数えられる行があれば 0 も出す）。
/// - `status` が知らない値ならエラー（黙って数えから落とさない）。
fn pace_rows(files: &Files, groups: &[(String, String)], rows: &mut Vec<String>) -> Result<()> {
    let Some(content) = files.get(PACE_ALERTS_FILE) else {
        return Ok(());
    };
    let file = ScopedFile::parse(PACE_ALERTS_FILE, content, Some(COLUMN_METRIC))?;
    let status_index = file.index(PACE_ALERTS_FILE, COLUMN_STATUS)?;
    for record in &file.table.records {
        let status = field(record, status_index);
        let known = status == PACE_STATUS_NOT_CHECKED
            || PACE_ITEMS.iter().any(|(item, _, _)| *item == status);
        if !known {
            bail!("{PACE_ALERTS_FILE} の {COLUMN_STATUS} に知らない値があります");
        }
    }

    for (scope_type, scope_id) in groups {
        let scope_rows = file.rows(scope_type, scope_id);
        for (item, label, note) in PACE_ITEMS {
            let value = if scope_rows.is_empty() {
                String::new()
            } else {
                scope_rows
                    .iter()
                    .filter(|record| field(record, status_index) == item)
                    .count()
                    .to_string()
            };
            rows.push(
                Fields {
                    section: SECTION_PACE,
                    item,
                    label,
                    value: &value,
                    target: "",
                    note,
                }
                .line(scope_type, scope_id),
            );
        }
    }
    Ok(())
}

/// 比べる値の節（`benchmarks.csv`、メンバーのまとめだけ）。予実の 6 指標の中央の値と上位 4 分の 1。
///
/// 元のファイルがそのフォルダに無ければ、何も足さない。本人の行が無い・値が空なら `value` は空。
fn benchmarks_rows(files: &Files, member_id: &str, rows: &mut Vec<String>) -> Result<()> {
    let Some(content) = files.get(BENCHMARKS_FILE) else {
        return Ok(());
    };
    let file = ScopedFile::parse(BENCHMARKS_FILE, content, Some(COLUMN_METRIC))?;
    let metric_index = file.index(BENCHMARKS_FILE, COLUMN_METRIC)?;
    let median_index = file.index(BENCHMARKS_FILE, COLUMN_PEER_MEDIAN)?;
    let top_index = file.index(BENCHMARKS_FILE, COLUMN_PEER_TOP_QUARTILE)?;

    let scope_rows = file.rows(SCOPE_MEMBER, member_id);
    for (metric, label) in PROGRESS_METRICS {
        let record = scope_rows
            .iter()
            .copied()
            .find(|record| field(record, metric_index) == metric);
        for (suffix, label_suffix, index, note) in [
            (
                "peer_median",
                "部署の中央の値",
                median_index,
                NOTE_PEER_MEDIAN,
            ),
            (
                "peer_top_quartile",
                "部署の上位 4 分の 1",
                top_index,
                NOTE_PEER_TOP_QUARTILE,
            ),
        ] {
            let item = format!("{metric}_{suffix}");
            let row_label = format!("{label}（{label_suffix}）");
            rows.push(
                Fields {
                    section: SECTION_BENCHMARKS,
                    item: &item,
                    label: &row_label,
                    value: record.map(|record| field(record, index)).unwrap_or(""),
                    target: "",
                    note,
                }
                .line(SCOPE_MEMBER, member_id),
            );
        }
    }
    Ok(())
}

/// CS の案件の節（`cs_engagements.csv`）。フォルダのファイルの全部の行を数える。
///
/// - 元のファイルがそのフォルダに無ければ、何も足さない。
/// - 割り振り待ちの案件（`unassigned`）は `all/` のまとめにだけ出す（担当のいない案件は `all/` にだけ置かれるので、
///   ユニット・メンバーではいつも 0 になり、見る人に意味が無い）。
/// - `assignment_state` が知らない値ならエラー。`steps_overdue` が整数として読めなければエラー。
/// - `steps_overdue` の列が無い（RL38: `cs_export.step_deadlines` = `0` で段の期限を出さない書き出し）ときは、
///   「期限切れの段がある案件」の行を出さない（0 と見せない）。
fn cs_engagements_rows(
    files: &Files,
    folder: Folder,
    scope_type: &str,
    scope_id: &str,
    rows: &mut Vec<String>,
) -> Result<()> {
    let Some(content) = files.get(CS_ENGAGEMENTS_FILE) else {
        return Ok(());
    };
    let table = Table::parse(CS_ENGAGEMENTS_FILE, content)?;
    let state_index = table.index(CS_ENGAGEMENTS_FILE, COLUMN_ASSIGNMENT_STATE)?;
    let overdue_index = table
        .headers
        .iter()
        .position(|header| header == COLUMN_STEPS_OVERDUE);

    let mut unassigned: usize = 0;
    let mut with_overdue: usize = 0;
    for record in &table.records {
        match field(record, state_index) {
            STATE_ASSIGNED => {}
            // `unmapped` は HubSpot に担当がいるので割り振り待ちに入れない（`cs-suggest` と同じ）。
            STATE_UNMAPPED => {}
            STATE_UNASSIGNED => unassigned += 1,
            _ => bail!("{CS_ENGAGEMENTS_FILE} の {COLUMN_ASSIGNMENT_STATE} に知らない値があります"),
        }
        if let Some(overdue_index) = overdue_index {
            let overdue = sum_field(
                CS_ENGAGEMENTS_FILE,
                COLUMN_STEPS_OVERDUE,
                field(record, overdue_index),
            )?;
            if overdue > 0 {
                with_overdue += 1;
            }
        }
    }

    let engagements_value = table.records.len().to_string();
    let unassigned_value = unassigned.to_string();
    let with_overdue_value = with_overdue.to_string();
    let mut items: Vec<(&str, &str, &str, &str)> = vec![(
        ITEM_ENGAGEMENTS,
        LABEL_ENGAGEMENTS,
        engagements_value.as_str(),
        NOTE_ENGAGEMENTS,
    )];
    if folder == Folder::All {
        items.push((
            ITEM_UNASSIGNED,
            LABEL_UNASSIGNED,
            unassigned_value.as_str(),
            NOTE_UNASSIGNED,
        ));
    }
    if overdue_index.is_some() {
        items.push((
            ITEM_WITH_OVERDUE_STEPS,
            LABEL_WITH_OVERDUE_STEPS,
            with_overdue_value.as_str(),
            "",
        ));
    }
    for (item, label, value, note) in items {
        rows.push(
            Fields {
                section: SECTION_CS_ENGAGEMENTS,
                item,
                label,
                value,
                target: "",
                note,
            }
            .line(scope_type, scope_id),
        );
    }
    Ok(())
}

/// CS のまだ済んでいない段の節（`cs_steps.csv`）。フォルダのファイルの全部の行を数える。
///
/// 元のファイルがそのフォルダに無ければ、何も足さない。`overdue` は 0/1 を整数として足す。
fn cs_steps_rows(
    files: &Files,
    scope_type: &str,
    scope_id: &str,
    rows: &mut Vec<String>,
) -> Result<()> {
    let Some(content) = files.get(CS_STEPS_FILE) else {
        return Ok(());
    };
    let table = Table::parse(CS_STEPS_FILE, content)?;
    let overdue_index = table.index(CS_STEPS_FILE, COLUMN_OVERDUE)?;
    let mut overdue: i64 = 0;
    for record in &table.records {
        overdue += sum_field(CS_STEPS_FILE, COLUMN_OVERDUE, field(record, overdue_index))?;
    }

    let open_value = table.records.len().to_string();
    let overdue_value = overdue.to_string();
    for (item, label, value, note) in [
        (ITEM_OPEN_STEPS, LABEL_OPEN_STEPS, open_value.as_str(), ""),
        (
            ITEM_OVERDUE_STEPS,
            LABEL_OVERDUE_STEPS,
            overdue_value.as_str(),
            NOTE_OVERDUE_STEPS,
        ),
    ] {
        rows.push(
            Fields {
                section: SECTION_CS_STEPS,
                item,
                label,
                value,
                target: "",
                note,
            }
            .line(scope_type, scope_id),
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 元のファイルを読む
// ---------------------------------------------------------------------------

/// フォルダの 1 つの CSV を読んだもの（見出しの列の名前で読む）。
struct Table {
    headers: csv::StringRecord,
    records: Vec<csv::StringRecord>,
}

impl Table {
    fn parse(file: &str, content: &Content) -> Result<Table> {
        // 見出しと行を 1 つの CSV として読む（行の文字列は元のまま）。
        let mut text = String::new();
        text.push_str(&content.header);
        text.push('\n');
        for row in &content.rows {
            text.push_str(row);
            text.push('\n');
        }

        let mut reader = csv::ReaderBuilder::new()
            .has_headers(true)
            .from_reader(text.as_bytes());
        let headers = reader
            .headers()
            .map_err(|_| anyhow!("{file} を読めません"))?
            .clone();
        let mut records = Vec::with_capacity(content.rows.len());
        for record in reader.records() {
            records.push(record.map_err(|_| anyhow!("{file} を読めません"))?);
        }
        Ok(Table { headers, records })
    }

    /// 列の位置。列が無ければエラー。
    fn index(&self, file: &str, column: &str) -> Result<usize> {
        self.headers
            .iter()
            .position(|header| header == column)
            .ok_or_else(|| anyhow!("{file} に {column} の列がありません"))
    }
}

/// 行の欄（列が無ければ空）。
fn field(record: &csv::StringRecord, index: usize) -> &str {
    record.get(index).unwrap_or("")
}

/// `scope_type`/`scope_id` で分けるファイルを読んだもの。
struct ScopedFile {
    table: Table,
    /// 範囲（`scope_type`・`scope_id`）→ 行の位置（元の順）。
    by_scope: BTreeMap<(String, String), Vec<usize>>,
}

impl ScopedFile {
    /// - `scope_type`・`scope_id` の列が無ければエラー。
    /// - `metric_column` を渡すと、同じ範囲と指標の行が 2 つあればエラー。
    ///   渡さないときは、同じ範囲の行が 2 つあればエラー。
    fn parse(file: &str, content: &Content, metric_column: Option<&str>) -> Result<ScopedFile> {
        let table = Table::parse(file, content)?;
        let scope_type_index = table.index(file, COLUMN_SCOPE_TYPE)?;
        let scope_id_index = table.index(file, COLUMN_SCOPE_ID)?;
        let metric_index = match metric_column {
            Some(column) => Some(table.index(file, column)?),
            None => None,
        };

        let mut by_scope: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
        let mut seen: BTreeSet<(String, String, String)> = BTreeSet::new();
        for (position, record) in table.records.iter().enumerate() {
            let scope_type = field(record, scope_type_index).to_string();
            let scope_id = field(record, scope_id_index).to_string();
            let metric = metric_index
                .map(|index| field(record, index).to_string())
                .unwrap_or_default();
            if !seen.insert((scope_type.clone(), scope_id.clone(), metric)) {
                if metric_index.is_some() {
                    bail!("{file} に同じ範囲と指標の行が 2 つあります");
                }
                bail!("{file} に同じ範囲の行が 2 つあります");
            }
            by_scope
                .entry((scope_type, scope_id))
                .or_default()
                .push(position);
        }
        Ok(ScopedFile { table, by_scope })
    }

    /// 列の位置。列が無ければエラー。
    fn index(&self, file: &str, column: &str) -> Result<usize> {
        self.table.index(file, column)
    }

    /// その範囲の行（元の順）。
    fn rows(&self, scope_type: &str, scope_id: &str) -> Vec<&csv::StringRecord> {
        self.by_scope
            .get(&(scope_type.to_string(), scope_id.to_string()))
            .map(|positions| {
                positions
                    .iter()
                    .map(|&position| &self.table.records[position])
                    .collect()
            })
            .unwrap_or_default()
    }

    /// その範囲の最初の行。
    fn first_row(&self, scope_type: &str, scope_id: &str) -> Option<&csv::StringRecord> {
        self.rows(scope_type, scope_id).first().copied()
    }
}

/// 予実のファイル（`progress.csv`）と、読む列の位置。
struct ProgressSource {
    file: ScopedFile,
    metric: usize,
    actual: usize,
    target: usize,
    business_day_seq: usize,
    business_days_in_month: usize,
}

impl ProgressSource {
    fn parse(content: &Content) -> Result<ProgressSource> {
        let file = ScopedFile::parse(PROGRESS_FILE, content, Some(COLUMN_METRIC))?;
        let metric = file.index(PROGRESS_FILE, COLUMN_METRIC)?;
        let actual = file.index(PROGRESS_FILE, COLUMN_ACTUAL)?;
        let target = file.index(PROGRESS_FILE, COLUMN_TARGET)?;
        let business_day_seq = file.index(PROGRESS_FILE, COLUMN_BUSINESS_DAY_SEQ)?;
        let business_days_in_month = file.index(PROGRESS_FILE, COLUMN_BUSINESS_DAYS_IN_MONTH)?;
        Ok(ProgressSource {
            file,
            metric,
            actual,
            target,
            business_day_seq,
            business_days_in_month,
        })
    }
}

/// 発信の元の内訳のファイル（`calls_source.csv`）と、読む列の位置。
struct CallsSource {
    file: ScopedFile,
    fallback: usize,
}

impl CallsSource {
    fn parse(content: &Content) -> Result<CallsSource> {
        let file = ScopedFile::parse(CALLS_SOURCE_FILE, content, None)?;
        let fallback = file.index(CALLS_SOURCE_FILE, COLUMN_CALLS_FROM_FALLBACK)?;
        Ok(CallsSource { file, fallback })
    }
}

/// そのフォルダにそのファイルがあり、行が 1 つ以上あるか。
fn has_rows(files: &Files, file: &str) -> bool {
    files
        .get(file)
        .is_some_and(|content| !content.rows.is_empty())
}

/// 合計に入れる 1 つの値（空は 0。整数として読めなければエラー）。
fn sum_field(file: &str, column: &str, value: &str) -> Result<i64> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(0);
    }
    value
        .parse::<i64>()
        .map_err(|_| anyhow!("{file} の {column} に整数として読めない値があります"))
}
