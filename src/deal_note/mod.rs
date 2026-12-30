//! 商談後メモの自動投稿 (GAS `scripts/gas/deal_note` の移植。2026-12-06 ユーザー決定「まずはGASを移すだけ」)。
//!
//! 新規営業の Zoom 商談の録画を見つけ、案内メールの会議IDで HubSpot の取引に結び付け、
//! MiniMax で2段 (読み解き → ヨミ表) に読んで、取引にメモ (Note) を書く。
//! 判定・確度・メモの中身は本番の GAS と同じ。変えたのは実行の仕方だけ:
//! - 前段と後段を同じ周回で続ける (GAS は 30 分ずれる)
//! - 録画を同時に `DEAL_NOTE_CONCURRENCY` 本処理する (GAS は 1 本ずつ・1 回 20 件まで)
//! - 時間の打ち切り・使い捨てトリガーの自己連鎖・Qwen の並列レーン (2026-09-08 から全件失敗) は持たない
//!
//! 状態は GAS と同じ状態シート (9 枚) に置く (2026-11-15 決定)。
//! `DEAL_NOTE_MODE=live` 以外は「読むだけ」: HubSpot にも GAS のシートにも書かず、結果をタブ `hrhr_dryrun` に出す
//! (GAS と並べて突き合わせるため)。**単一インスタンス前提** (他の worker と同じ)。
//!
//! - `note`: プロンプト・応答の判定・引用の照合・日本語以外の検査・HTML
//! - `link`: 取引との結び付け
//! - `holds`: 保留 (hold:中) の録画の取引を管理画面で人が選ぶ (タブ `hrhr_hold_pick`)
//! - `zoom`: 会議の録画の読み取り
//! - `sheet`: 状態シート
//! - `worker`: 周回

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

pub mod holds;
pub mod link;
pub mod note;
pub mod sheet;
pub mod talk_share;
pub mod worker;
pub mod zoom;

pub use worker::spawn_worker;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// HubSpot にメモを書き、状態シートを更新する (GAS を止めてから)
    Live,
    /// 読むだけ。結果をタブ `hrhr_dryrun` に出す
    DryRun,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub mode: Mode,
    pub spreadsheet_id: String,
    /// 取引を探す範囲 {パイプラインID: 名前}
    pub search_pipelines: BTreeMap<String, String>,
    /// メモを書いてよい範囲 (探す範囲の部分集合)
    pub write_pipelines: BTreeSet<String>,
    /// 書かないステージ
    pub out_of_scope_stages: BTreeSet<String>,
    /// 対象の役割 (roster の role)
    pub target_roles: BTreeSet<String>,
    pub slack_webhook: Option<String>,
    pub concurrency: usize,
    /// 録画を見つける間隔
    pub discover_every: Duration,
    /// 処理する録画が無いときに待つ時間
    pub idle: Duration,
    /// 知らせ (Slack) をまとめる間隔
    pub notify_every: Duration,
    pub minimax_base_url: String,
}

fn json_keys(raw: &str, name: &str) -> Result<BTreeMap<String, String>, String> {
    let v: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("{name} のパース失敗: {e}"))?;
    let m = v
        .as_object()
        .ok_or_else(|| format!("{name} は JSON のオブジェクトにする"))?;
    Ok(m.iter()
        .map(|(k, v)| {
            (
                k.clone(),
                v.as_str()
                    .map(String::from)
                    .unwrap_or_else(|| v.to_string()),
            )
        })
        .collect())
}

impl Config {
    /// `DEAL_NOTE_ENABLED=1` でなければ Ok(None)。必須の設定が欠けていれば Err (起動しない)
    pub fn from_env() -> Result<Option<Self>, String> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let text = |k: &str| {
            get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        if text("DEAL_NOTE_ENABLED").as_deref() != Some("1") {
            return Ok(None);
        }
        let need = |k: &str| text(k).ok_or_else(|| format!("{k} が未設定"));
        let num = |k: &str, lo: u64, hi: u64, d: u64| {
            text(k)
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|n| (lo..=hi).contains(n))
                .unwrap_or(d)
        };
        let search = json_keys(
            &need("DEAL_NOTE_SEARCH_PIPELINES_JSON")?,
            "DEAL_NOTE_SEARCH_PIPELINES_JSON",
        )?;
        let write = json_keys(
            &need("DEAL_NOTE_WRITE_PIPELINES_JSON")?,
            "DEAL_NOTE_WRITE_PIPELINES_JSON",
        )?;
        let strays: Vec<&String> = write.keys().filter(|k| !search.contains_key(*k)).collect();
        if !strays.is_empty() {
            return Err(format!(
                "DEAL_NOTE_WRITE_PIPELINES_JSON に、探す範囲(SEARCH)へ入っていないパイプラインがあります: {strays:?}"
            ));
        }
        let stages = json_keys(
            &need("DEAL_NOTE_OUT_OF_SCOPE_STAGES_JSON")?,
            "DEAL_NOTE_OUT_OF_SCOPE_STAGES_JSON",
        )?;
        let roles = json_keys(
            &need("DEAL_NOTE_TARGET_ROLES_JSON")?,
            "DEAL_NOTE_TARGET_ROLES_JSON",
        )?;
        Ok(Some(Self {
            mode: if text("DEAL_NOTE_MODE").as_deref() == Some("live") {
                Mode::Live
            } else {
                Mode::DryRun
            },
            spreadsheet_id: need("DEAL_NOTE_SPREADSHEET_ID")?,
            search_pipelines: search,
            write_pipelines: write.into_keys().collect(),
            out_of_scope_stages: stages.into_keys().collect(),
            target_roles: roles.into_keys().collect(),
            slack_webhook: text("DEAL_NOTE_SLACK_WEBHOOK_URL"),
            concurrency: num("DEAL_NOTE_CONCURRENCY", 1, 8, 2) as usize,
            discover_every: Duration::from_secs(num("DEAL_NOTE_DISCOVER_SECS", 60, 3600, 600)),
            idle: Duration::from_secs(60),
            notify_every: Duration::from_secs(num("DEAL_NOTE_NOTIFY_SECS", 300, 86400, 1800)),
            minimax_base_url: text("MINIMAX_BASE_URL")
                .unwrap_or_else(|| crate::crm::talk_review::config::DEFAULT_BASE_URL.to_string())
                .trim_end_matches('/')
                .to_string(),
        }))
    }
}
