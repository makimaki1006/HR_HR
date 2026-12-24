//! アイデムの毎朝の取得を手で 1 回回す（2026-12-14）。普段はアプリの中で毎朝 8:00 すぎに動く（`job_copy_live::jobgear_patrol`）。
//! 使う環境変数はアプリと同じ: GOOGLE_SA_KEY_B64・LISTING_PATROL_SHEET_ID（専用PC のタブ「アイデム 元データ」が無いときだけ JOBGEAR_LOGIN_ID・JOBGEAR_PASSWORD・JOBGEAR_BASE_URL）。今日の分が済んでいてもやり直す。
//!   cargo run --bin jobgear_patrol_once
#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().init();
    match rust_dashboard::handlers::job_copy_live::jobgear_patrol::run_once_from_env().await {
        Ok(s) => println!("{s}"),
        Err(e) => {
            eprintln!("失敗: {e}");
            std::process::exit(1);
        }
    }
}
