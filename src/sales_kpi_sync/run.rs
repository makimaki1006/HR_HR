//! 営業KPI の日次同期: 1 回の実行 (Python `sync_daily.py` の `main`)。
//!
//! **全部を数え・読み終えて、確かめてから書く**。途中で失敗したら何も書かない (前回の表が残る)。
//! 取得条件 (`KPI営業_取得条件`) は最後に書くので、画面の「取得時刻」は書けた所までを指す。
//!
//! 書く前に止めるもの (2026-12-23 のレビュー):
//! - 前から持つ表 (決定者・週次・架電日次・保管用・架電の取得) を読んだ行数が、前回書いた行数より大きく減っている
//! - 商談・メンバー・架電リスト・リスト在庫が 0 行
//! - 別の書き手 (Actions の Python など) が、前回 HR_HR が書いた後に取得条件を書いている、
//!   または実行中に書いた (`allow_other_writer` で外せる。最初の 1 回は止めない)
//! - 書き先を編集できない (Drive の canEdit)
//!
//! `KPI営業_` で始まるシートしか確かめない・書かない (`_consulting_nightly_lock` のように、
//! 正しく空のシートを失敗と数えた 12/22・12/23 の誤判定を持ち込まない)。

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use chrono::{DateTime, Duration, FixedOffset, NaiveDate};
use serde::Serialize;
use serde_json::Value;

use super::fetch::{self, email_owner_map, roster_from_values, Hs};
use super::rows::*;
use super::sheet::{SheetError, SheetIo};
use crate::crm::talk_review::zoom::{ZoomClient, ZoomError};
use crate::handlers::call_quality::sheets::SheetData;
use crate::handlers::sales_kpi::hubspot_direct::SHEET_EXCLUDE;
use crate::handlers::sales_kpi::hubspot_source::{
    exclusions_from_sheet, fetch_blocks, FetchError, RosterEntry, DEAL_HEADER, KADEN_LIST_HEADER,
    KETTEI_HEADER, MEMBER_HEADER,
};
use crate::handlers::sales_kpi::{
    SHEET_APO, SHEET_CYOMI, SHEET_KADEN, SHEET_KADEN_BY_OWNER, SHEET_KADEN_LIST, SHEET_KETTEI,
    SHEET_LIST_STOCK, SHEET_MEMBER, SHEET_META, SHEET_SHODAN, SHEET_WEEKLY,
};
use crate::hubspot::{HubSpotClient, HubSpotError};

pub const SHEET_LIST_GROUPS: &str = "KPI営業_リスト区分";
/// 日ごとに架電を最後に取った時刻 (止まっていた日・途中の数のまま残った日を見つけるため)
pub const SHEET_KADEN_FETCHED: &str = "KPI営業_架電の取得";
pub const KADEN_FETCHED_HEADER: [&str; 2] = ["日付", "取得時刻"];
/// 取得条件の「取得元」に書く名前
pub const OUR_SOURCE: &str = "HR_HR sales_kpi_sync";
/// 取得条件に残す、HR_HR が最後に書いた時刻 (別の書き手に気づくため)
pub const OUR_MARK: &str = "HR_HRの最後の書き込み";
/// 取得条件に残す、前回書いた行数 (`行数:シート名`)
const COUNT_PREFIX: &str = "行数:";
/// 架電を取り直す日数 (直近)。Zoom の通話ログは 1 日ずつ読む
pub const KADEN_REDO_DAYS: i64 = 14;
/// 架電の取得の記録を残す日数
const KADEN_FETCHED_KEEP_DAYS: i64 = 60;
pub const KADEN_HEADER: [&str; 7] = [
    "日付",
    "ownerId",
    "Zoomメール",
    "部署",
    "発信",
    "架電数",
    "5分超",
];
pub const KADEN_BY_OWNER_HEADER: [&str; 3] = ["ownerId", "分類", "件数"];
pub const EXCLUDE_HEADER: [&str; 3] = ["種別", "値", "理由"];
/// 本のシートに残す架電の日数。古い日は年ごとのシートへ移す (Python `KADEN_KEEP_DAYS`)
pub const KADEN_KEEP_DAYS: i64 = 120;
/// 全社の母数と担当者別の合計の差として許す幅 (Python `report_kaden_gap`)
const GAP_TOLERANCE: i64 = 50;

/// 1 回の実行で何をするか (Python の引数)。
#[derive(Debug, Clone)]
pub struct Plan {
    /// 商談・決定者・メンバー・架電リスト・リスト在庫 (`--skip-shodan` の逆)
    pub shodan: bool,
    /// 架電を取る日 (空なら架電を取らない)
    pub kaden_days: Vec<NaiveDate>,
    pub weekly: bool,
    /// 架電リスト担当別を全担当者で数え直す (`--kaden-owner-full-scan`)
    pub owner_full_scan: bool,
    /// 架電を取るとき、直近この日数のうち取れていない日・途中の日も取り直す (0 なら取り直さない)
    pub redo_days: i64,
    /// 別の書き手が書いていても止めない (手で確かめたときだけ)
    pub allow_other_writer: bool,
}

impl Plan {
    /// 朝 (Python の既定): 全部。架電は前日と当日。
    pub fn morning(today: NaiveDate) -> Self {
        Self {
            shodan: true,
            kaden_days: vec![today - Duration::days(1), today],
            weekly: true,
            owner_full_scan: false,
            redo_days: KADEN_REDO_DAYS,
            allow_other_writer: false,
        }
    }

    /// 夕方 (Python `--skip-shodan --kaden-from 当日`): 当日の架電と週次だけ。
    pub fn evening(today: NaiveDate) -> Self {
        Self {
            shodan: false,
            kaden_days: vec![today],
            weekly: true,
            owner_full_scan: false,
            redo_days: KADEN_REDO_DAYS,
            allow_other_writer: false,
        }
    }
}

#[derive(Debug)]
pub enum RunError {
    Sheet(SheetError),
    HubSpot(FetchError),
    Zoom(String),
    /// 設定・材料の不足 (名簿が読めない等)
    Input(String),
    /// 書く前の確かめで止めた (`kind` はログ・取得条件に残す短い種類)
    Stopped {
        kind: &'static str,
        why: String,
    },
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Sheet(e) => write!(f, "シート: {e}"),
            RunError::HubSpot(e) => write!(f, "HubSpot: {e}"),
            RunError::Zoom(e) => write!(f, "Zoom: {e}"),
            RunError::Input(e) => write!(f, "{e}"),
            RunError::Stopped { why, .. } => write!(f, "{why}"),
        }
    }
}

impl std::error::Error for RunError {}

impl RunError {
    /// ログ・取得条件に残す短い種類 (本文・鍵は含めない)
    pub fn kind(&self) -> String {
        match self {
            RunError::Sheet(SheetError::Google { kind, .. }) => format!("sheet_{kind}"),
            RunError::Sheet(SheetError::NotOurs(_)) => "sheet_not_ours".into(),
            RunError::HubSpot(e) => e.kind.to_string(),
            RunError::Zoom(_) => "zoom".into(),
            RunError::Input(_) => "input".into(),
            RunError::Stopped { kind, .. } => (*kind).into(),
        }
    }
}

impl RunError {
    /// 取得条件の「同期の失敗」に書く、画面に出してよい短い文
    pub fn label(&self) -> &'static str {
        match self {
            RunError::Stopped { kind: "shrank", .. } => {
                "前回より行が大きく減った表があったため、書かずに止めました"
            }
            RunError::Stopped { kind: "empty", .. } => {
                "0 行になった表があったため、書かずに止めました"
            }
            RunError::Stopped {
                kind: "other_writer",
                ..
            } => "別の仕組みが書いていたため、書かずに止めました",
            RunError::Stopped {
                kind: "cannot_edit",
                ..
            } => "書き先のシートを編集する権限がありません",
            RunError::Stopped { .. } => "書く前の確かめで止めました",
            RunError::Sheet(_) => "シートの読み書きに失敗しました",
            RunError::HubSpot(_) => "HubSpot の読み取りに失敗しました",
            RunError::Zoom(_) => "Zoom の読み取りに失敗しました",
            RunError::Input(_) => "名簿などの材料を読めませんでした",
        }
    }
}

impl From<SheetError> for RunError {
    fn from(e: SheetError) -> Self {
        RunError::Sheet(e)
    }
}

impl From<FetchError> for RunError {
    fn from(e: FetchError) -> Self {
        RunError::HubSpot(e)
    }
}

impl From<HubSpotError> for RunError {
    fn from(e: HubSpotError) -> Self {
        RunError::HubSpot(e.into())
    }
}

impl From<ZoomError> for RunError {
    fn from(e: ZoomError) -> Self {
        RunError::Zoom(format!("{e:?}"))
    }
}

/// 実行の要約 (ログ・CLI の出力。実データの中身は含めない)
#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub hubspot_requests: u32,
    pub took_secs: u64,
    pub rows: BTreeMap<String, usize>,
    pub kaden_list_gap: Option<i64>,
    pub kaden_owner_skipped: Option<usize>,
    pub list_stock_gap: Vec<(String, i64)>,
    pub list_stock_deals: Option<usize>,
    pub list_group_conflicts: Vec<String>,
    pub kaden_days: Vec<(String, i64, i64, usize)>,
    pub weekly_refilled_prev: bool,
    /// 取り直した過去の日 (予定の日に足したもの)
    pub kaden_redo: Vec<String>,
    pub warnings: Vec<String>,
}

/// 名簿の置き場所 (公開リポジトリに ID を書かないため環境変数から)
#[derive(Debug, Clone)]
pub struct Roster {
    pub spreadsheet_id: String,
    pub sheet: String,
}

fn rows_of(vals: Vec<Vec<String>>) -> Vec<Row> {
    vals.into_iter()
        .map(|r| r.into_iter().map(Value::String).collect())
        .collect()
}

/// 文字の行 (fetch_blocks の値) を、数の列だけ数にして書く行にする。
fn typed(rows: &[Vec<String>], numeric_from: usize) -> Vec<Row> {
    rows.iter()
        .map(|r| {
            r.iter()
                .enumerate()
                .map(|(i, c)| {
                    if i >= numeric_from {
                        c.parse::<i64>()
                            .map(num)
                            .unwrap_or_else(|_| text(c.as_str()))
                    } else {
                        text(c.as_str())
                    }
                })
                .collect()
        })
        .collect()
}

fn string_rows(s: &SheetData) -> Vec<Row> {
    s.rows
        .iter()
        .map(|r| r.iter().map(|c| text(c.to_string())).collect())
        .collect()
}

async fn read_sheet(io: &mut SheetIo, name: &str) -> Result<SheetData, SheetError> {
    let (head, rows) = io.read_table(name).await?;
    Ok(sheet_data(&head, &rows))
}

fn hdr(h: &[&str]) -> Vec<String> {
    h.iter().map(|s| s.to_string()).collect()
}

/// 取得条件の (項目 → 値)
fn kv(s: &SheetData) -> BTreeMap<String, String> {
    s.rows
        .iter()
        .map(|r| {
            (
                s.get(r, "項目").trim().to_string(),
                s.get(r, "値").trim().to_string(),
            )
        })
        .collect()
}

/// 前回 HR_HR が書いた後に、別の書き手が取得条件を書いたか (Actions の止め忘れ)。
/// HR_HR がまだ 1 度も書いていなければ (印が無い) 止めない。
pub fn other_writer(meta: &BTreeMap<String, String>) -> Option<String> {
    let mark = meta.get(OUR_MARK).filter(|s| !s.is_empty())?;
    let source = meta.get("取得元").map(String::as_str).unwrap_or("");
    let newer = |k: &str| meta.get(k).is_some_and(|v| v.as_str() > mark.as_str());
    (source != OUR_SOURCE || newer("取得時刻") || newer("架電の取得時刻")).then(|| {
        format!(
            "HR_HR が {mark} に書いた後に、別の書き手 (取得元「{source}」) が書いています。\
             Actions のワークフローが止まっているかを確かめる"
        )
    })
}

fn fingerprint(meta: &BTreeMap<String, String>) -> [String; 3] {
    ["取得元", "取得時刻", "架電の取得時刻"].map(|k| meta.get(k).cloned().unwrap_or_default())
}

/// 前から持っている表を読む。前回書いた行数より大きく減っていたら止める。
async fn read_kept(
    io: &mut SheetIo,
    name: &str,
    recorded: &BTreeMap<String, String>,
) -> Result<Vec<Row>, RunError> {
    let rows = rows_of(io.read_table(name).await?.1);
    let rec = recorded
        .get(&format!("{COUNT_PREFIX}{name}"))
        .and_then(|v| v.parse::<usize>().ok());
    if let Some(why) = shrank(name, rows.len(), rec) {
        return Err(RunError::Stopped {
            kind: "shrank",
            why,
        });
    }
    Ok(rows)
}

fn stop_if_empty(name: &str, rows: &[Row]) -> Result<(), RunError> {
    if rows.is_empty() {
        return Err(RunError::Stopped {
            kind: "empty",
            why: format!("{name} が 0 行になりました。書かずに止めます"),
        });
    }
    Ok(())
}

/// 1 回分を実行する。`now` は JST。
pub async fn run(
    io: &mut SheetIo,
    hubspot: &HubSpotClient,
    zoom: &ZoomClient,
    roster: &Roster,
    plan: &Plan,
    now: DateTime<FixedOffset>,
) -> Result<Summary, RunError> {
    let started = Instant::now();
    let today = now.date_naive();
    let stamp = now.format("%Y-%m-%d %H:%M").to_string();
    let mut sum = Summary::default();
    let mut hs = Hs::new(hubspot);
    let dry = io.dry_run();
    let titles = io.titles().await?;
    if !dry && !io.can_edit().await? {
        return Err(RunError::Stopped {
            kind: "cannot_edit",
            why: format!(
                "書き先を編集できません ({} に編集者の権限が要る)",
                io.client_email()
            ),
        });
    }

    // --- 取得条件: 別の書き手・前回の行数
    let meta_start = kv(&read_sheet(io, SHEET_META).await?);
    if !plan.allow_other_writer {
        if let Some(why) = other_writer(&meta_start) {
            return Err(RunError::Stopped {
                kind: "other_writer",
                why,
            });
        }
    }
    let recorded = meta_start.clone();

    // 全部書き換える表 (シート名, 見出し, 行)。全部数え・読み終えてから書く。
    let mut writes: Vec<(String, Vec<String>, Vec<Row>)> = Vec::new();
    let mut meta: Vec<Row> = Vec::new();
    // 週次の材料 (今回作ったものはそれ、無ければシートから読む)
    let mut fresh: BTreeMap<&'static str, SheetData> = BTreeMap::new();
    let mut checks_members: Vec<Row> = Vec::new();
    let mut checks_owner_rows: Vec<Row> = Vec::new();
    let mut checks_deals: Vec<Row> = Vec::new();
    let mut excl_sheet = sheet_data(&[], &[]);

    if plan.shodan {
        // --- 材料: 集計除外・名簿・前回の担当別・リスト区分
        excl_sheet = if titles.contains(SHEET_EXCLUDE) {
            read_sheet(io, SHEET_EXCLUDE).await?
        } else {
            if !dry {
                writes.push((SHEET_EXCLUDE.into(), hdr(&EXCLUDE_HEADER), Vec::new()));
            }
            sum.warnings.push(format!(
                "{SHEET_EXCLUDE} が無いため見出しだけ作り、除外なしで集計"
            ));
            sheet_data(&[], &[])
        };
        let excl = exclusions_from_sheet(&excl_sheet);
        let roster_vals = io
            .values(&roster.spreadsheet_id, &format!("'{}'", roster.sheet))
            .await?;
        let roster_map: BTreeMap<String, RosterEntry> = roster_from_values(&roster_vals)
            .into_iter()
            .map(|(id, (name, team))| (id, RosterEntry { name, team }))
            .collect();
        drop(roster_vals);
        if roster_map.is_empty() {
            return Err(RunError::Input(
                "名簿が空か読めません (列の見出し・共有を確かめる)".into(),
            ));
        }
        let prev_owners: BTreeSet<String> = {
            let s = read_sheet(io, SHEET_KADEN_BY_OWNER).await?;
            s.rows
                .iter()
                .map(|r| s.get(r, "ownerId").to_string())
                .filter(|o| !o.is_empty())
                .collect()
        };
        let groups_sheet = if titles.contains(SHEET_LIST_GROUPS) {
            read_sheet(io, SHEET_LIST_GROUPS).await?
        } else {
            if !dry {
                writes.push((
                    SHEET_LIST_GROUPS.into(),
                    hdr(&LIST_GROUPS_HEADER),
                    Vec::new(),
                ));
            }
            sheet_data(&[], &[])
        };

        // --- HubSpot: 商談・アポ・Cヨミ・決定者・メンバー・架電リスト (画面の直読みと同じ関数)
        let blocks = fetch_blocks(hubspot, now, &roster_map, &excl).await?;
        sum.hubspot_requests += blocks.requests;
        for name in &blocks.truncated {
            sum.warnings.push(format!(
                "{name}: 1万件の上限に当たりました。範囲を分けて取る必要があります"
            ));
        }
        let w = blocks.windows;
        let shodan = string_rows(&blocks.shodan);
        let apo = string_rows(&blocks.apo);
        let cyomi = string_rows(&blocks.cyomi);
        let member = string_rows(&blocks.member);
        let kaden_list = typed(
            &blocks
                .kaden_list
                .rows
                .iter()
                .map(|r| r.iter().map(|c| c.to_string()).collect())
                .collect::<Vec<Vec<String>>>(),
            3,
        );
        let kettei = typed(&blocks.kettei_rows, 2);

        // --- 架電リスト担当別
        let stage_ids = hs.default_stage_ids().await?;
        let owners = hs.owners().await?;
        let owner_flags: Vec<(String, bool)> =
            owners.iter().map(|(id, _, a)| (id.clone(), *a)).collect();
        let t0 = Instant::now();
        let before = hs.requests;
        let (owner_rows, skipped) = fetch::kaden_by_owner_rows(
            &mut hs,
            &stage_ids,
            &owner_flags,
            &prev_owners,
            plan.owner_full_scan,
        )
        .await?;
        let gap = kaden_gap(&kaden_list, &owner_rows);
        if gap.abs() > GAP_TOLERANCE {
            sum.warnings.push(if gap > 0 && skipped > 0 {
                format!("架電リスト担当別の差 {gap} 件。今回 {skipped} 名を数えていません (全担当者で数え直せる)")
            } else {
                format!("架電リスト担当別の差 {gap} 件は大きすぎます。ステージ構成を確かめる")
            });
        }
        sum.kaden_list_gap = Some(gap);
        sum.kaden_owner_skipped = Some(skipped);
        let owner_took = t0.elapsed().as_secs();
        // Python と同じく件数の問い合わせだけを数える (全社のステージ別 + 担当別)
        let count_requests = kaden_list.len() as u32 + (hs.requests - before);

        // --- リストの在庫
        let t1 = Instant::now();
        let (groups, conflicts) = list_groups(&groups_sheet, &member);
        sum.list_group_conflicts = conflicts;
        let deals = hs.list_deals().await?;
        let stock = list_stock_rows(&groups, &deals);
        let stock_gap = fetch::list_stock_gap(&mut hs, &deals).await?;
        sum.list_stock_deals = Some(deals.len());
        let n_deals = deals.len();
        drop(deals);
        if stock_gap.iter().any(|(_, n)| n.abs() > GAP_TOLERANCE) {
            sum.warnings.push(
                "リスト在庫: 全件取りの件数が件数だけの問い合わせと大きくずれています".into(),
            );
        }
        let gap_text = stock_gap
            .iter()
            .map(|(name, n)| format!("{name} {n:+}"))
            .collect::<Vec<_>>()
            .join(" / ");
        sum.list_stock_gap = stock_gap;
        let stock_took = t1.elapsed().as_secs();

        for (name, rows) in [
            (SHEET_SHODAN, &shodan),
            (SHEET_MEMBER, &member),
            (SHEET_KADEN_LIST, &kaden_list),
            (SHEET_LIST_STOCK, &stock),
        ] {
            stop_if_empty(name, rows)?;
        }

        meta.extend([
            vec![
                text("商談の範囲"),
                text(format!(
                    "{} 〜 {}",
                    w.lo.format("%Y-%m-%d"),
                    w.hi.format("%Y-%m-%d")
                )),
            ],
            vec![text("当月"), text(today.format("%Y-%m").to_string())],
            vec![
                text("今週のはじまり"),
                text(w.week_start.format("%Y-%m-%d").to_string()),
            ],
            vec![text("取得時刻"), text(stamp.clone())],
            vec![
                text("架電リストの集計"),
                text(format!("{count_requests}リクエスト / {owner_took}秒")),
            ],
            vec![text("架電リスト担当別の差"), text(gap.to_string())],
            vec![
                text("架電リスト担当別の未集計担当者"),
                text(skipped.to_string()),
            ],
            vec![
                text("リスト在庫の集計"),
                text(format!("取引 {n_deals}件 / {stock_took}秒")),
            ],
            vec![text("リスト在庫の全件取りの差"), text(gap_text)],
        ]);

        fresh.insert(SHEET_SHODAN, sheet_of_rows(&DEAL_HEADER, &shodan));
        fresh.insert(SHEET_APO, sheet_of_rows(&DEAL_HEADER, &apo));
        fresh.insert(SHEET_CYOMI, sheet_of_rows(&DEAL_HEADER, &cyomi));
        fresh.insert(
            SHEET_KADEN_LIST,
            sheet_of_rows(&KADEN_LIST_HEADER, &kaden_list),
        );
        fresh.insert(SHEET_MEMBER, sheet_of_rows(&MEMBER_HEADER, &member));
        fresh.insert(SHEET_LIST_STOCK, sheet_of_rows(&LIST_STOCK_HEADER, &stock));

        // 決定者は前からの行に重ねる (過去の日は HubSpot から作り直せない)
        let old = read_kept(io, SHEET_KETTEI, &recorded).await?;
        let kettei = merge_rows(old, kettei, &[0, 1]);

        checks_members = member.clone();
        checks_owner_rows = owner_rows.clone();
        checks_deals = shodan.clone();
        writes.push((SHEET_SHODAN.into(), hdr(&DEAL_HEADER), shodan));
        writes.push((SHEET_APO.into(), hdr(&DEAL_HEADER), apo));
        writes.push((SHEET_CYOMI.into(), hdr(&DEAL_HEADER), cyomi));
        writes.push((SHEET_KETTEI.into(), hdr(&KETTEI_HEADER), kettei));
        writes.push((SHEET_MEMBER.into(), hdr(&MEMBER_HEADER), member));
        writes.push((SHEET_KADEN_LIST.into(), hdr(&KADEN_LIST_HEADER), kaden_list));
        writes.push((
            SHEET_KADEN_BY_OWNER.into(),
            hdr(&KADEN_BY_OWNER_HEADER),
            owner_rows,
        ));
        writes.push((SHEET_LIST_STOCK.into(), hdr(&LIST_STOCK_HEADER), stock));
    }

    // --- 架電 (Zoom)
    let mut kaden_merged: Option<Vec<Row>> = None;
    // 保管用 (シート名, 行)。本のシートより先に書く
    let mut kaden_archive: Vec<(String, Vec<Row>)> = Vec::new();
    let mut redo_weeks: BTreeSet<NaiveDate> = BTreeSet::new();
    // 日ごとに取った時刻。本のシートを書いた後に書く (先に書いて落ちると、途中の日が済みに見える)
    let mut kaden_fetched: Option<Vec<Row>> = None;
    if !plan.kaden_days.is_empty() {
        let old = read_kept(io, SHEET_KADEN, &recorded).await?;
        let fetched_old = read_kept(io, SHEET_KADEN_FETCHED, &recorded).await?;
        let day_of = |r: &Row| {
            r.first()
                .map(cell_text)
                .and_then(|s| NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok())
        };
        let mut days: BTreeSet<NaiveDate> = plan.kaden_days.iter().copied().collect();
        if plan.redo_days > 0 {
            let present: BTreeSet<NaiveDate> = old.iter().filter_map(day_of).collect();
            let fetched: BTreeMap<NaiveDate, String> = fetched_old
                .iter()
                .filter_map(|r| Some((day_of(r)?, r.get(1).map(cell_text)?)))
                .collect();
            for d in kaden_redo_days(today, plan.redo_days, &fetched, &present) {
                if days.insert(d) {
                    sum.kaden_redo.push(d.format("%Y-%m-%d").to_string());
                }
            }
        }
        let days: Vec<NaiveDate> = days.into_iter().collect();
        let prev_wk = week_start(today) - Duration::days(7);
        redo_weeks = days
            .iter()
            .map(|d| week_start(*d))
            .filter(|w| *w < prev_wk)
            .collect();
        let (first, last) = (days[0], days[days.len() - 1]);
        let owners = hs.owners().await?;
        let mail = email_owner_map(&owners);
        let (rows, got) = fetch::kaden_rows(zoom, &days, &mail).await?;
        sum.kaden_days = got
            .into_iter()
            .map(|(d, c, k, n)| (d.format("%Y-%m-%d").to_string(), c, k, n))
            .collect();
        sum.warnings.extend(blank_mail_increase(&old, &rows));
        let merged = merge_rows(old, rows, &[0, 2]);
        let cutoff = (today - Duration::days(KADEN_KEEP_DAYS))
            .format("%Y-%m-%d")
            .to_string();
        let (keep, old_years) = split_kaden(merged, &cutoff);
        for (year, rows) in old_years {
            let name = format!("{SHEET_KADEN}_{year}");
            let prev = read_kept(io, &name, &recorded).await?;
            kaden_archive.push((name, merge_rows(prev, rows, &[0, 2])));
        }
        kaden_merged = Some(keep);
        // 日ごとに最後に取った時刻
        let fetched_new: Vec<Row> = days
            .iter()
            .map(|d| vec![text(d.format("%Y-%m-%d").to_string()), text(stamp.clone())])
            .collect();
        let keep_from = (today - Duration::days(KADEN_FETCHED_KEEP_DAYS))
            .format("%Y-%m-%d")
            .to_string();
        let fetched_rows: Vec<Row> = merge_rows(fetched_old, fetched_new, &[0])
            .into_iter()
            .filter(|r| r.first().map(cell_text).unwrap_or_default() >= keep_from)
            .collect();
        kaden_fetched = Some(fetched_rows);
        let partial = last == today;
        meta.extend([
            vec![
                text("架電の範囲"),
                text(format!(
                    "{} 〜 {}",
                    first.format("%Y-%m-%d"),
                    last.format("%Y-%m-%d")
                )),
            ],
            vec![
                text("架電の最終日"),
                text(last.format("%Y-%m-%d").to_string()),
            ],
            vec![
                text("架電の最終日は途中"),
                text(if partial { "はい" } else { "いいえ" }),
            ],
            vec![text("架電の取得時刻"), text(stamp.clone())],
        ]);
    }

    // --- 週次 (材料は今回作ったもの、無いものはシートから読む)
    let mut weekly_merged: Option<Vec<Row>> = None;
    if plan.weekly {
        let mut load = Vec::new();
        for name in [
            SHEET_SHODAN,
            SHEET_APO,
            SHEET_CYOMI,
            SHEET_KADEN_LIST,
            SHEET_MEMBER,
            SHEET_LIST_STOCK,
        ] {
            let s = match fresh.remove(name) {
                Some(s) => s,
                None => read_sheet(io, name).await?,
            };
            load.push(s);
        }
        let kaden = match &kaden_merged {
            Some(rows) => sheet_of_rows(&KADEN_HEADER, rows),
            None => read_sheet(io, SHEET_KADEN).await?,
        };
        let (wh, wr) = io.read_table(SHEET_WEEKLY).await?;
        let weekly_sheet = sheet_data(&wh, &wr);
        let old = rows_of(wr);
        let rec = recorded
            .get(&format!("{COUNT_PREFIX}{SHEET_WEEKLY}"))
            .and_then(|v| v.parse::<usize>().ok());
        // 週次は作り直せない表なので、1 行でも減ったら止める
        if let Some(why) = shrank_any(SHEET_WEEKLY, old.len(), rec) {
            return Err(RunError::Stopped {
                kind: "shrank",
                why,
            });
        }
        if load[0].rows.is_empty() {
            sum.warnings
                .push(format!("{SHEET_SHODAN} が空です。週次は書きません"));
        } else {
            let inp = WeeklyInputs {
                deals: &load[0],
                apo: &load[1],
                cyomi: &load[2],
                kaden: &kaden,
                kaden_list: &load[3],
                member: &load[4],
                list_stock: &load[5],
            };
            let (rows, refilled) = weekly_rows(today, &inp, &weekly_sheet, &redo_weeks);
            sum.weekly_refilled_prev = refilled;
            weekly_merged = Some(merge_rows(old, rows, &[0]));
        }
    }

    // --- 書く前の確かめ (Python verify_sheets.py から。止めずに残す)
    let empty: Vec<Row> = Vec::new();
    sum.warnings.extend(sanity_warnings(
        &Sanity {
            deals: &checks_deals,
            kaden: kaden_merged.as_deref().unwrap_or(&empty),
            weekly: weekly_merged.as_deref().unwrap_or(&empty),
            members: &checks_members,
            owner_rows: &checks_owner_rows,
            exclusions: &excl_sheet,
        },
        &DEAL_HEADER,
        &MEMBER_HEADER,
    ));

    // --- 書く直前に、実行中に別の書き手が書いていないかをもう一度見る
    if !plan.allow_other_writer {
        let meta_now = kv(&read_sheet(io, SHEET_META).await?);
        if fingerprint(&meta_now) != fingerprint(&meta_start) {
            return Err(RunError::Stopped {
                kind: "other_writer",
                why: "実行中に別の書き手が取得条件を書きました。書かずに止めます".into(),
            });
        }
    }

    // ---------------------------------------------------------------- 書く
    let mut counts: Vec<Row> = Vec::new();
    let mut put = |name: &str, n: usize, sum: &mut Summary| {
        sum.rows.insert(name.to_string(), n);
        counts.push(vec![
            text(format!("{COUNT_PREFIX}{name}")),
            text(n.to_string()),
        ]);
    };
    for (name, header, rows) in writes {
        put(&name, rows.len(), &mut sum);
        io.write_sheet(&name, &header, rows).await?;
    }
    if let Some(keep) = kaden_merged {
        // 保管用に書けたのを確かめてから本のシートを縮める (途中で落ちても行を失わない)
        for (name, rows) in kaden_archive {
            put(&name, rows.len(), &mut sum);
            io.write_sheet(&name, &hdr(&KADEN_HEADER), rows).await?;
        }
        put(SHEET_KADEN, keep.len(), &mut sum);
        io.write_sheet(SHEET_KADEN, &hdr(&KADEN_HEADER), keep)
            .await?;
    }
    if let Some(rows) = kaden_fetched {
        put(SHEET_KADEN_FETCHED, rows.len(), &mut sum);
        io.write_sheet(SHEET_KADEN_FETCHED, &hdr(&KADEN_FETCHED_HEADER), rows)
            .await?;
    }
    if let Some(rows) = weekly_merged {
        put(SHEET_WEEKLY, rows.len(), &mut sum);
        io.write_sheet(SHEET_WEEKLY, &weekly_header(), rows).await?;
    }
    // 取得条件は最後 (画面の取得時刻は、書けた所まで)。前回の失敗の記録はここで消す。
    meta.push(vec![text("同期の失敗"), text("")]);
    meta.push(vec![
        text("同期の注意"),
        text(if sum.warnings.is_empty() {
            String::new()
        } else {
            sum.warnings.join(" ／ ")
        }),
    ]);
    // 取得元はどの便でも書く (架電だけの便でも、次の便が自分を別の書き手と見ないように)
    meta.push(vec![text("取得元"), text(OUR_SOURCE)]);
    meta.push(vec![text(OUR_MARK), text(stamp.clone())]);
    meta.extend(counts);
    upsert_meta(io, meta).await?;

    sum.hubspot_requests += hs.requests;
    sum.took_secs = started.elapsed().as_secs();
    Ok(sum)
}

/// 取得条件に行を重ねて書く (ほかの行は残す)
async fn upsert_meta(io: &mut SheetIo, rows: Vec<Row>) -> Result<(), SheetError> {
    let old = rows_of(io.read_table(SHEET_META).await?.1);
    let merged = merge_rows(old, rows, &[0]);
    io.write_sheet(SHEET_META, &hdr(&["項目", "値"]), merged)
        .await?;
    Ok(())
}

/// 失敗を取得条件に残す (ほかの行は触らない)。これ自体が失敗してもログに出すだけ。
pub async fn record_failure(io: &mut SheetIo, now: DateTime<FixedOffset>, what: &str) {
    let row = vec![
        text("同期の失敗"),
        text(format!("{} {what}", now.format("%Y-%m-%d %H:%M"))),
    ];
    if let Err(e) = upsert_meta(io, vec![row]).await {
        tracing::error!(error = %e, "sales kpi sync: 失敗の記録も書けませんでした");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn 別の書き手は_hr_hr_が書いた後に書いたときだけ止める() {
        // HR_HR がまだ書いていない (最初の 1 回) は止めない
        assert!(other_writer(&meta(&[("取得元", "scripts/sales_kpi/sync_daily.py")])).is_none());
        let ours = [
            ("取得元", OUR_SOURCE),
            ("取得時刻", "2026-12-24 06:41"),
            ("架電の取得時刻", "2026-12-24 18:09"),
            (OUR_MARK, "2026-12-24 18:09"),
        ];
        assert!(other_writer(&meta(&ours)).is_none());
        // 取得元が変わった
        let mut m = meta(&ours);
        m.insert("取得元".into(), "scripts/sales_kpi/sync_daily.py".into());
        assert!(other_writer(&m).is_some());
        // 夕方の便 (Python は取得元を書かない) が HR_HR の後に架電だけ書いた
        let mut m = meta(&ours);
        m.insert("架電の取得時刻".into(), "2026-12-25 01:28".into());
        assert!(other_writer(&m).is_some());
    }
}
