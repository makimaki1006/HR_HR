//! 採用管理表 → HubSpot の応募の同期を、書かずに試す (計画だけ出す)。
//!
//! 使い方: `HUBSPOT_ACCESS_TOKEN=... cargo run --bin sheet_sync_plan -- <dir>`
//! `<dir>` には、Sheets の `values.get` (`valueRenderOption=UNFORMATTED_VALUE`、`dateTimeRenderOption=SERIAL_NUMBER`)
//! の応答を `<スプレッドシートID>.raw.json` の名前で置く。HubSpot は読むだけ。シートにも HubSpot にも書かない。
//! 出すのは件数・行番号・項目名・理由・ステージだけ (氏名・電話番号などの値は出さない)。

use std::collections::{BTreeMap, HashSet};

use rust_dashboard::hubspot::{ClientOptions, HubSpotClient};
use rust_dashboard::sheet_sync::{self, normalize, plan};
use serde_json::Value;

const STAGE_LABELS: [(&str, &str); 13] = [
    (plan::stage::WAITING_CONTACT, "応募者連絡待ち"),
    (plan::stage::DOC_SCREENING, "書類選考中"),
    (plan::stage::SCHEDULING, "面接日程調整中"),
    (plan::stage::INTERVIEW_FIXED, "面接日確定"),
    (plan::stage::INTERVIEWING, "面接進行中"),
    (plan::stage::OUT_OF_PERSONA, "ペルソナ外"),
    (plan::stage::DOC_REJECTED, "書類不採用"),
    (plan::stage::INTERVIEW_REJECTED, "面接不採用"),
    (plan::stage::DECLINED_BEFORE, "面接前辞退"),
    (plan::stage::DECLINED_AFTER, "面接後辞退"),
    (plan::stage::OFFER, "内定"),
    (plan::stage::OFFER_DECLINED, "内定辞退"),
    (plan::stage::HIRED, "採用"),
];

fn stage_label(id: &str) -> &str {
    STAGE_LABELS
        .iter()
        .find(|(s, _)| *s == id)
        .map(|(_, l)| *l)
        .unwrap_or(id)
}

#[tokio::main]
async fn main() {
    let dir = std::env::args()
        .nth(1)
        .expect("引数にフォルダを指定してください");
    let token = std::env::var("HUBSPOT_ACCESS_TOKEN").expect("HUBSPOT_ACCESS_TOKEN が必要です");
    let client =
        HubSpotClient::for_production(token, ClientOptions::default()).expect("HubSpot client");
    let today = (chrono::Utc::now() + chrono::Duration::hours(9)).date_naive();

    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("フォルダを読めません")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().ends_with(".raw.json"))
        .collect();
    files.sort();

    let mut total: BTreeMap<&str, usize> = BTreeMap::new();
    let mut props_total: BTreeMap<String, usize> = BTreeMap::new();
    let mut stages_total: BTreeMap<String, usize> = BTreeMap::new();
    let mut holds_total: BTreeMap<String, usize> = BTreeMap::new();
    let mut unresolved_total: BTreeMap<&str, usize> = BTreeMap::new();
    for path in files {
        let sid = path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .trim_end_matches(".raw.json")
            .to_string();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let tab = v
            .get("range")
            .and_then(Value::as_str)
            .and_then(|r| r.rsplit_once('!'))
            .map(|(t, _)| t.trim_matches('\'').to_string())
            .unwrap_or_else(|| sheet_sync::TAB_PREFIX.to_string());
        let grid = normalize::grid_from_json(v.get("values").unwrap_or(&Value::Null));
        let prepared = sheet_sync::prepare(&[(tab, grid)]);
        for (t, e) in &prepared.skipped {
            println!("{sid}: タブ「{t}」は対象外 ({e})");
        }
        let written: HashSet<String> = prepared
            .rows
            .iter()
            .filter_map(|r| r.applicant_id.clone())
            .collect();
        let apps = match sheet_sync::candidates(&client, &sid, &written).await {
            Ok(a) => a,
            Err(e) => {
                println!("{sid}: HubSpot を読めません ({e})");
                continue;
            }
        };
        let p = plan::plan(&prepared.rows, &apps, today);
        println!(
            "{sid}: 行 {} / 応募 {} / ID を書く {} / 差分 {} / 同じ {} / 結び付かない {} / 保留 {}",
            p.rows,
            apps.len(),
            p.id_writes.len(),
            p.patches.len(),
            p.unchanged,
            p.unresolved.len(),
            p.holds.len()
        );
        for (at, h) in &p.holds {
            println!(
                "    保留 {}!{}行目 {}: {}",
                at.tab,
                at.row,
                h.field.label(),
                h.reason
            );
            *holds_total
                .entry(format!("{}: {}", h.field.label(), h.reason))
                .or_default() += 1;
        }
        for patch in &p.patches {
            let mut parts = Vec::new();
            for (k, v) in &patch.properties {
                let v = v.as_deref().unwrap_or("");
                if k == sheet_sync::PROP_PIPELINE {
                    continue;
                }
                if k == sheet_sync::PROP_STAGE {
                    parts.push(format!("ステージ→{}", stage_label(v)));
                    *stages_total.entry(stage_label(v).to_string()).or_default() += 1;
                } else {
                    parts.push(format!("{k}→{v}"));
                    *props_total.entry(k.clone()).or_default() += 1;
                }
            }
            println!(
                "    差分 {}行目 応募 {}: {}",
                patch.at.row,
                patch.applicant_id,
                parts.join(", ")
            );
        }
        for (_, u) in &p.unresolved {
            *unresolved_total.entry(u.label()).or_default() += 1;
        }
        for (k, n) in [
            ("行", p.rows),
            ("HubSpotの応募", apps.len()),
            ("IDを書く", p.id_writes.len()),
            ("差分のある応募", p.patches.len()),
            ("同じ", p.unchanged),
            ("結び付かない", p.unresolved.len()),
            ("保留", p.holds.len()),
        ] {
            *total.entry(k).or_default() += n;
        }
    }
    println!("\n== 合計 ==\n{total:?}\n項目: {props_total:?}\nステージ: {stages_total:?}\n結び付かない理由: {unresolved_total:?}\n保留: {holds_total:?}");
}
