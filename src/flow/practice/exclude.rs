//! 練習の取引を、HR_HR の中の数 (アポ数・成績・営業KPI・コンサルKPI・朝の知らせなど) から外す。
//!
//! 練習の一覧の番号をプロセス内に持ち、数える所が番号で外す。`FLOW_PRACTICE=1` のときだけ読む。
//! 切なら一覧は空のままで、どの数え方も今までと変わらない (HubSpot へ送る検索も同じ)。

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::Notify;

use super::config::PracticeEnv;
use super::store;
use crate::audit::AuditDb;
use crate::hubspot::HubSpotClient;

/// 一覧が変わったことは [`changed`] で知る。これは読めなかったときなどの備え
const RELOAD: Duration = Duration::from_secs(60);
/// 起動のときに、最初の一覧を待つ上限
const FIRST_WAIT: Duration = Duration::from_secs(10);
/// HubSpot の検索の、1 まとまりの条件の上限と、全部の条件の上限
const MAX_PER_GROUP: usize = 6;
const MAX_FILTERS: usize = 18;

static IDS: LazyLock<RwLock<Arc<BTreeSet<String>>>> = LazyLock::new(RwLock::default);
static CHANGED: Notify = Notify::const_new();

/// 数から外す取引の番号
pub fn ids() -> Arc<BTreeSet<String>> {
    #[cfg(test)]
    if let Ok(v) = tests::ONLY.try_with(Arc::clone) {
        return v;
    }
    IDS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn is_out(deal_id: &str) -> bool {
    ids().contains(deal_id.trim())
}

fn set(v: BTreeSet<String>) {
    *IDS.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(v);
}

/// 一覧を保存した後に呼ぶ。すぐ読み直す
pub(super) fn changed() {
    CHANGED.notify_one();
}

async fn reload(audit: &AuditDb) {
    match store::load(audit).await {
        Ok(s) => set(s.deals.into_iter().map(|d| d.id).collect()),
        // 読めない間は、前に読めた一覧で外し続ける
        Err(e) => {
            tracing::warn!(error = %e, "練習の一覧を読めず、数から外す取引を更新できませんでした")
        }
    }
}

/// 起動のときに 1 回呼ぶ。最初の一覧を読むまで (上限つきで) 待ち、後は裏で読み直す
pub async fn start(audit: Option<AuditDb>) {
    let Some(audit) = audit.filter(|_| PracticeEnv::from_env().on) else {
        return;
    };
    if (tokio::time::timeout(FIRST_WAIT, reload(&audit)).await).is_err() {
        tracing::warn!("練習の一覧を時間内に読めませんでした。裏で読み直します");
    }
    tokio::spawn(async move {
        loop {
            let _ = tokio::time::timeout(RELOAD, CHANGED.notified()).await;
            reload(&audit).await;
        }
    });
}

/// 取引の検索の応答から、練習の取引の行を除く (続きの位置と総数は変えない)
pub fn rows(mut v: Value) -> Value {
    let out = ids();
    if !out.is_empty() {
        if let Some(a) = v.get_mut("results").and_then(Value::as_array_mut) {
            a.retain(|r| !r["id"].as_str().is_some_and(|id| out.contains(id)));
        }
    }
    v
}

/// 同じ条件の検索を、練習の取引だけに絞った本文。練習の取引が無い・条件の上限を超えるなら `None`
fn only_practice(body: &Value) -> Option<Value> {
    let ids = ids();
    if ids.is_empty() {
        return None;
    }
    let mut b = body.clone();
    let mut all = 0;
    for g in b.get_mut("filterGroups")?.as_array_mut()? {
        let f = g.get_mut("filters")?.as_array_mut()?;
        f.push(json!({"propertyName": "hs_object_id", "operator": "IN", "values": *ids}));
        all += f.len();
        if f.len() > MAX_PER_GROUP {
            return None;
        }
    }
    b["limit"] = json!(1);
    (all <= MAX_FILTERS).then_some(b)
}

/// 件数だけを見る検索 (取引) の `total` から引く、練習の取引の数。練習の取引が無ければ HubSpot を呼ばない
pub async fn in_total(client: &HubSpotClient, body: &Value) -> u64 {
    let Some(b) = only_practice(body) else {
        return 0;
    };
    match client.search("deals", b).await {
        Ok(v) => v["total"].as_u64().unwrap_or(0),
        Err(e) => {
            tracing::warn!(error = %e, "件数に入る練習の取引を数えられませんでした");
            0
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    tokio::task_local! {
        /// 試験の間だけの一覧 (プロセスの一覧に入れると、並んで走るほかの試験の検索の数が変わる)
        pub(crate) static ONLY: Arc<BTreeSet<String>>;
    }

    pub(crate) fn these(ids: &[&str]) -> Arc<BTreeSet<String>> {
        Arc::new(ids.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn 切なら一覧は空で_何も変えない() {
        assert!(ids().is_empty() && !is_out("71"));
        let v = json!({"results": [{"id": "71"}]});
        assert_eq!(rows(v.clone()), v);
        assert!(only_practice(&json!({"filterGroups": [{"filters": []}]})).is_none());
    }

    #[test]
    fn 練習の取引の行だけを除く() {
        ONLY.sync_scope(these(&["71"]), || {
            assert!(is_out("71") && !is_out("72") && !is_out(""));
            let v = json!({"total": 2, "results": [{"id": "71"}, {"id": "72"}], "paging": {"next": {"after": "2"}}});
            let v = rows(v);
            assert_eq!(v["results"], json!([{"id": "72"}]));
            assert_eq!(v["paging"]["next"]["after"], "2");
        });
    }

    #[test]
    fn 件数の検索は_同じ条件に番号を足す_上限を超えるなら足さない() {
        ONLY.sync_scope(these(&["71"]), || {
            let f = json!({"propertyName": "pipeline", "operator": "EQ", "value": "1"});
            let b = json!({"filterGroups": [{"filters": [f]}, {"filters": [f, f]}], "limit": 200});
            let x = only_practice(&b).unwrap();
            let id = json!({"propertyName": "hs_object_id", "operator": "IN", "values": ["71"]});
            assert_eq!(
                x["filterGroups"],
                json!([{"filters": [f, id]}, {"filters": [f, f, id]}])
            );
            let full = json!({"filterGroups": [{"filters": vec![f; 6]}]});
            assert!(only_practice(&full).is_none());
        });
    }

    /// 数える所が、番号で外す関数を通っていること (外し忘れると、数に練習の取引が混ざる)
    #[test]
    fn 数える所は_練習の取引を外す() {
        for (name, code, n) in [
            ("今日の成績", include_str!("../../crm/caller_metrics.rs"), 2),
            (
                "今月の成績",
                include_str!("../../crm/caller_metrics_month.rs"),
                1,
            ),
            ("自分の項目", include_str!("../../crm/custom_metrics.rs"), 1),
            ("アポ数", include_str!("../../crm/talk_review/counts.rs"), 1),
            (
                "アポの控え",
                include_str!("../../crm/talk_review/apo_events.rs"),
                1,
            ),
            (
                "営業KPI",
                include_str!("../../handlers/sales_kpi/hubspot_source.rs"),
                2,
            ),
            (
                "営業KPI のシート",
                include_str!("../../sales_kpi_sync/fetch.rs"),
                2,
            ),
            (
                "リストの在庫",
                include_str!("../../crm/list_segments.rs"),
                1,
            ),
            (
                "コンサルKPI の夜の更新",
                include_str!("../../consulting_sync/mod.rs"),
                1,
            ),
            (
                "コンサルKPI の電話",
                include_str!("../../consulting_sync/calls.rs"),
                1,
            ),
            (
                "コンサルKPI の台帳",
                include_str!("../../consulting_snapshot/run.rs"),
                1,
            ),
            (
                "コンサルKPI の画面",
                include_str!("../../handlers/cs_dashboard/mod.rs"),
                1,
            ),
            ("計上の一覧", include_str!("../order/source.rs"), 1),
            (
                "朝の知らせのやること",
                include_str!("../../handlers/job_copy_live/notice_dm/flow_section.rs"),
                1,
            ),
            (
                "週 1 の見直し",
                include_str!("../../handlers/job_copy_live/weekly_review.rs"),
                1,
            ),
        ] {
            assert_eq!(code.matches("practice::exclude::").count(), n, "{name}");
        }
    }
}
