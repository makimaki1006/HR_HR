//! 背景の worker。`SHEET_SYNC_ENABLED=1` のときだけ動く。
//!
//! 起動の 2 分後に、対象のシートを全部 1 回ずつ読む (前回の停止中の変更を拾う)。以後は `SHEET_SYNC_INTERVAL_SECS`
//! (既定 5 分) おきに Drive の変更一覧を 1 回読み、変わった対象のシートだけを読む。シートは 1 分に
//! `SHEET_SYNC_SHEETS_PER_MIN` 枚 (既定 15 枚 = Sheets の読み取り 30 回) までに抑える。
//! 失敗したシートは次の周回で読み直す (5 回まで)。HubSpot の呼び出しはすべて背景の優先度 (関所、§18)。
//!
//! 自分が応募 ID を書いたシートも変更一覧に出るので、次の周回でもう 1 回読む (差分が無いので何も書かない)。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, Utc};

use super::google::SyncGoogle;
use super::normalize::{Field, Hold};
use super::plan::{self, SheetPlan};
use super::{candidates, prepare, SheetSyncConfig, ENV_SA_KEY};
use crate::hubspot::HubSpotClient;
use crate::AppState;

const MAX_RETRIES: u32 = 5;

/// 1 枚のシートの結果 (件数だけ。値はログに出さない)
#[derive(Debug, Default)]
pub struct Report {
    pub rows: usize,
    pub skipped_tabs: usize,
    pub id_writes: usize,
    pub ids_written: usize,
    pub patches: usize,
    pub patched: usize,
    pub patch_failed: usize,
    pub unchanged: usize,
    pub unresolved: usize,
    pub holds: usize,
    /// 保留の内訳 (項目, 理由) → 件数
    pub hold_kinds: BTreeMap<(Field, &'static str), usize>,
}

impl Report {
    fn from_plan(p: &SheetPlan, rows: usize, skipped_tabs: usize) -> Self {
        let mut hold_kinds = BTreeMap::new();
        for (_, Hold { field, reason }) in &p.holds {
            *hold_kinds.entry((*field, *reason)).or_insert(0) += 1;
        }
        Self {
            rows,
            skipped_tabs,
            id_writes: p.id_writes.len(),
            patches: p.patches.len(),
            unchanged: p.unchanged,
            unresolved: p.unresolved.len(),
            holds: p.holds.len(),
            hold_kinds,
            ..Default::default()
        }
    }
}

fn today_jst() -> NaiveDate {
    (Utc::now() + chrono::Duration::hours(9)).date_naive()
}

/// 1 枚のシートを読み、計画を作り、`cfg.write` なら書く
pub async fn sync_one(
    google: &SyncGoogle,
    client: &HubSpotClient,
    spreadsheet: &str,
    write: bool,
) -> Result<Report, String> {
    let tabs = google
        .read_tabs(spreadsheet, super::normalize::is_target_tab)
        .await
        .map_err(|e| format!("シートを読めません ({e:?})"))?;
    if tabs.is_empty() {
        return Err("採用管理表のタブがありません".into());
    }
    let grids: Vec<(String, Vec<Vec<super::normalize::Cell>>)> = tabs
        .iter()
        .map(|t| (t.title.clone(), t.grid.clone()))
        .collect();
    let prepared = prepare(&grids, today_jst());
    for (tab, e) in &prepared.skipped {
        tracing::warn!(spreadsheet, tab = %tab, reason = %e, "sheet sync: タブを対象外にしました");
    }
    for (tab, layout) in &prepared.layouts {
        if !layout.ambiguous.is_empty() {
            let fields: Vec<&str> = layout.ambiguous.iter().map(|f| f.label()).collect();
            tracing::warn!(spreadsheet, tab = %tab, ?fields, "sheet sync: 見出しが2か所以上あるので読まなかった項目があります");
        }
    }
    let written: HashSet<String> = prepared
        .rows
        .iter()
        .filter_map(|r| r.applicant_id.clone())
        .collect();
    let apps = candidates(client, spreadsheet, &written)
        .await
        .map_err(|e| format!("HubSpot の応募を読めません ({e})"))?;
    let p = plan::plan(&prepared.rows, &apps, today_jst());
    let mut report = Report::from_plan(&p, prepared.rows.len(), prepared.skipped.len());
    if !write {
        return Ok(report);
    }

    // 応募 ID をシートに書く (タブごとに 1 回。列が無ければ先に足す)
    let mut by_tab: HashMap<&str, Vec<(usize, String)>> = HashMap::new();
    for (at, id) in &p.id_writes {
        by_tab
            .entry(at.tab.as_str())
            .or_default()
            .push((at.row, id.clone()));
    }
    let mut errors = Vec::new();
    for (tab_title, cells) in by_tab {
        let Some(tab) = tabs.iter().find(|t| t.title == tab_title) else {
            continue;
        };
        let Some((_, layout)) = prepared.layouts.iter().find(|(t, _)| t == tab_title) else {
            continue;
        };
        // 応募 ID の見出しが 2 か所あると、どちらに書くか決められない。列を足し続けないよう書かない
        if layout.ambiguous.contains(&Field::ApplicantId) {
            errors.push(format!("タブ「{tab_title}」に応募IDの列が 2 つあるため、応募IDを書きません"));
            continue;
        }
        let col = match layout.cols.get(&Field::ApplicantId) {
            Some(&c) => Ok(c),
            None => {
                google
                    .add_id_column(spreadsheet, tab, layout.header_row)
                    .await
            }
        };
        match col {
            Ok(col) => match google.write_ids(spreadsheet, tab_title, col, &cells).await {
                Ok(()) => report.ids_written += cells.len(),
                Err(e) => errors.push(format!("応募IDを書けません ({e:?})")),
            },
            Err(e) => errors.push(format!("応募IDの列を足せません ({e:?})")),
        }
    }

    // HubSpot に差分を書く (1 件 1 回の PATCH)
    for patch in &p.patches {
        match client
            .patch_object("0-421", &patch.applicant_id, &patch.properties)
            .await
        {
            Ok(_) => report.patched += 1,
            Err(e) => {
                report.patch_failed += 1;
                errors.push(format!("応募 {} に書けません ({e})", patch.applicant_id));
            }
        }
    }
    if errors.is_empty() {
        Ok(report)
    } else {
        Err(errors.join(" / "))
    }
}

pub fn spawn_worker(state: Arc<AppState>) {
    let cfg = SheetSyncConfig::from_env();
    if !cfg.enabled {
        return;
    }
    if cfg.spreadsheets.is_empty() {
        tracing::warn!("sheet sync: SHEET_SYNC_SPREADSHEETS が空のため起動しません");
        return;
    }
    let Some(client) = state.crm_hubspot() else {
        tracing::warn!("sheet sync: HubSpot が未接続のため起動しません");
        return;
    };
    let Some(google) = SyncGoogle::from_env_var(ENV_SA_KEY) else {
        tracing::warn!("sheet sync: {ENV_SA_KEY} が未設定のため起動しません");
        return;
    };
    tracing::info!(
        sheets = cfg.spreadsheets.len(),
        write = cfg.write,
        sa = google.client_email(),
        "sheet sync worker started"
    );
    let bg = client.background();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        let targets: HashSet<String> = cfg.spreadsheets.iter().cloned().collect();
        let mut queue: VecDeque<String> = cfg.spreadsheets.iter().cloned().collect();
        let mut retries: HashMap<String, u32> = HashMap::new();
        let mut token: Option<String> = None;
        let gap = Duration::from_secs_f64(60.0 / f64::from(cfg.sheets_per_min.max(1)));
        loop {
            // 変更一覧 (シートの枚数によらず 1 回)
            match &token {
                None => match google.start_page_token().await {
                    Ok(t) => token = Some(t),
                    Err(e) => tracing::warn!(error = ?e, "sheet sync: 変更一覧の印を取れません"),
                },
                Some(t) => match google.changed_files(t).await {
                    Ok((ids, next)) => {
                        for id in ids.into_iter().filter(|id| targets.contains(id)) {
                            if !queue.contains(&id) {
                                queue.push_back(id);
                            }
                        }
                        token = Some(next);
                    }
                    Err(e) => tracing::warn!(error = ?e, "sheet sync: 変更一覧を読めません"),
                },
            }
            let mut again = Vec::new();
            while let Some(sid) = queue.pop_front() {
                match sync_one(&google, &bg, &sid, cfg.write).await {
                    Ok(r) => {
                        retries.remove(&sid);
                        tracing::info!(
                            spreadsheet = %sid,
                            write = cfg.write,
                            rows = r.rows,
                            id_writes = r.id_writes,
                            ids_written = r.ids_written,
                            patches = r.patches,
                            patched = r.patched,
                            unchanged = r.unchanged,
                            unresolved = r.unresolved,
                            holds = r.holds,
                            hold_kinds = ?r.hold_kinds,
                            skipped_tabs = r.skipped_tabs,
                            "sheet sync"
                        );
                    }
                    Err(e) => {
                        let n = retries.entry(sid.clone()).or_insert(0);
                        *n += 1;
                        tracing::warn!(spreadsheet = %sid, attempt = *n, error = %e, "sheet sync failed");
                        if *n < MAX_RETRIES {
                            again.push(sid);
                        } else {
                            retries.remove(&sid);
                        }
                    }
                }
                tokio::time::sleep(gap).await;
            }
            queue.extend(again);
            tokio::time::sleep(cfg.interval).await;
        }
    });
}
