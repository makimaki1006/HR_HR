//! 求人修正巡回を手で 1 回回す（2026-12-05）。普段はアプリの中で週 1 回動く（`job_copy_live::listing_patrol`）。
//! 使う環境変数はアプリと同じ: HUBSPOT_ACCESS_TOKEN・GOOGLE_SA_KEY_B64・LISTING_PATROL_SHEET_ID。
//!   cargo run --bin listing_patrol_once -- "巡回 2026-12-07"   # タブの名前（省略するとその週の名前）
//! 同じ名前のタブがすでにあれば何もしない。HubSpot には書かない。
#[tokio::main]
async fn main() {
    let title = std::env::args().nth(1);
    match rust_dashboard::handlers::job_copy_live::listing_patrol::run_once_from_env(title).await {
        Ok(summary) => println!("書いた: {summary}"),
        Err(e) => {
            eprintln!("できなかった: {e}");
            std::process::exit(1);
        }
    }
}
