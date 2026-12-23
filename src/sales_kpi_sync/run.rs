//! 営業KPI の日次同期: 1 回の実行 (Python `sync_daily.py` の `main`)。
//!
//! **全部を数え終えてから書く**。途中で失敗したら何も書かない (前回の表が残る)。
//! 取得条件 (`KPI営業_取得条件`) は最後に書くので、画面の「取得時刻」は書けた所までを指す。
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
}

impl Plan {
    /// 朝 (Python の既定): 全部。架電は前日と当日。
    pub fn morning(today: NaiveDate) -> Self {
        Self {
            shodan: true,
            kaden_days: vec![today - Duration::days(1), today],
            weekly: true,
            owner_full_scan: false,
        }
    }

    /// 夕方 (Python `--skip-shodan --kaden-from 当日`): 当日の架電と週次だけ。
    pub fn evening(today: NaiveDate) -> Self {
        Self {
            shodan: false,
            kaden_days: vec![today],
            weekly: true,
            owner_full_scan: false,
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
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Sheet(e) => write!(f, "シート: {e}"),
            RunError::HubSpot(e) => write!(f, "HubSpot: {e}"),
            RunError::Zoom(e) => write!(f, "Zoom: {e}"),
            RunError::Input(e) => write!(f, "{e}"),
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

/// 追記する。キー列が同じ行は差し替える (Python `upsert_sheet`)
async fn upsert(
    io: &mut SheetIo,
    name: &str,
    header: &[String],
    rows: Vec<Row>,
    keys: &[usize],
) -> Result<Vec<Row>, SheetError> {
    let old = rows_of(io.read_table(name).await?.1);
    let merged = merge_rows(old, rows, keys);
    io.write_sheet(name, header, merged.clone()).await?;
    Ok(merged)
}

/// 追記の予定 (シート名, 見出し, 行, キー列)
type Upsert = (String, Vec<String>, Vec<Row>, Vec<usize>);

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

    // 書く予定 (シート名, 見出し, 行)。全部数え終えてから書く。
    let mut writes: Vec<(String, Vec<String>, Vec<Row>)> = Vec::new();
    // 追記 (シート名, 見出し, 行, キー)
    let mut upserts: Vec<Upsert> = Vec::new();
    let mut meta: Vec<Row> = Vec::new();
    // 週次の材料 (今回作ったものはそれ、無ければシートから読む)
    let mut fresh: BTreeMap<&'static str, SheetData> = BTreeMap::new();

    if plan.shodan {
        // --- 材料: 集計除外・名簿・前回の担当別・リスト区分
        let excl_sheet = if titles.contains(SHEET_EXCLUDE) {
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
            vec![text("取得元"), text("HR_HR sales_kpi_sync")],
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

        writes.push((SHEET_SHODAN.into(), hdr(&DEAL_HEADER), shodan));
        writes.push((SHEET_APO.into(), hdr(&DEAL_HEADER), apo));
        writes.push((SHEET_CYOMI.into(), hdr(&DEAL_HEADER), cyomi));
        upserts.push((SHEET_KETTEI.into(), hdr(&KETTEI_HEADER), kettei, vec![0, 1]));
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
    let mut kaden_archive: BTreeMap<String, Vec<Row>> = BTreeMap::new();
    if let (Some(first), Some(last)) = (plan.kaden_days.first(), plan.kaden_days.last()) {
        let owners = hs.owners().await?;
        let mail = email_owner_map(&owners);
        let (rows, days) = fetch::kaden_rows(zoom, &plan.kaden_days, &mail).await?;
        sum.kaden_days = days
            .into_iter()
            .map(|(d, c, k, n)| (d.format("%Y-%m-%d").to_string(), c, k, n))
            .collect();
        let old = rows_of(io.read_table(SHEET_KADEN).await?.1);
        let merged = merge_rows(old, rows, &[0, 2]);
        let cutoff = (today - Duration::days(KADEN_KEEP_DAYS))
            .format("%Y-%m-%d")
            .to_string();
        let (keep, old_years) = split_kaden(merged, &cutoff);
        kaden_archive = old_years;
        kaden_merged = Some(keep);
        let partial = *last == today;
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
    let mut weekly_upsert: Option<Vec<Row>> = None;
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
        let weekly_sheet = read_sheet(io, SHEET_WEEKLY).await?;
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
            let (rows, refilled) = weekly_rows(today, &inp, &weekly_sheet);
            sum.weekly_refilled_prev = refilled;
            weekly_upsert = Some(rows);
        }
    }

    // ---------------------------------------------------------------- 書く
    for (name, header, rows) in writes {
        sum.rows.insert(name.clone(), rows.len());
        io.write_sheet(&name, &header, rows).await?;
    }
    for (name, header, rows, keys) in upserts {
        let merged = upsert(io, &name, &header, rows, &keys).await?;
        sum.rows.insert(name, merged.len());
    }
    if let Some(keep) = kaden_merged {
        // 保管用に書けたのを確かめてから本のシートを縮める (途中で落ちても行を失わない)
        for (year, rows) in kaden_archive {
            let name = format!("{SHEET_KADEN}_{year}");
            let merged = upsert(io, &name, &hdr(&KADEN_HEADER), rows, &[0, 2]).await?;
            sum.rows.insert(name, merged.len());
        }
        sum.rows.insert(SHEET_KADEN.into(), keep.len());
        io.write_sheet(SHEET_KADEN, &hdr(&KADEN_HEADER), keep)
            .await?;
    }
    if let Some(rows) = weekly_upsert {
        let merged = upsert(io, SHEET_WEEKLY, &weekly_header(), rows, &[0]).await?;
        sum.rows.insert(SHEET_WEEKLY.into(), merged.len());
    }
    // 取得条件は最後 (画面の取得時刻は、書けた所まで)。前回の失敗の記録はここで消す。
    meta.push(vec![text("同期の失敗"), text("")]);
    upsert(io, SHEET_META, &hdr(&["項目", "値"]), meta, &[0]).await?;

    sum.hubspot_requests += hs.requests;
    sum.took_secs = started.elapsed().as_secs();
    Ok(sum)
}

/// 失敗を取得条件に残す (ほかの行は触らない)。これ自体が失敗してもログに出すだけ。
pub async fn record_failure(io: &mut SheetIo, now: DateTime<FixedOffset>, what: &str) {
    let row = vec![
        text("同期の失敗"),
        text(format!("{} {what}", now.format("%Y-%m-%d %H:%M"))),
    ];
    if let Err(e) = upsert(io, SHEET_META, &hdr(&["項目", "値"]), vec![row], &[0]).await {
        tracing::error!(error = %e, "sales kpi sync: 失敗の記録も書けませんでした");
    }
}
