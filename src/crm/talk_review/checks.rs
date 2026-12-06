//! 判定項目の定義。`checks.json` がトークの振り返りの唯一の定義 (判定は `graph`、試作 graph_judge.py v12)。
//! 電話の練習 (`call_practice`) は前の 9 項目の 1 回呼び出しの判定のまま残すので、その定義は `checks_practice.json`
//! (2026-12-04 にトークの振り返りを 10 項目へ替えたときの前の `checks.json`)。

use std::sync::OnceLock;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::types::TalkCheckDef;

const RAW: &str = include_str!("checks.json");
const RAW_PRACTICE: &str = include_str!("checks_practice.json");

#[derive(Debug, Clone, Deserialize)]
pub struct Baseline {
    pub pct: f64,
    pub basis: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Check {
    pub id: String,
    pub stage: String,
    pub title: String,
    pub rule: String,
    pub na_when: String,
    pub baseline: Option<Baseline>,
    /// 先方の答えの選択肢 (空なら答えを残さない項目)
    #[serde(default)]
    pub answers: Vec<String>,
    /// できていないときに出す助言 (決まった言い方。モデルには書かせない)
    #[serde(default)]
    pub advice: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Checks {
    pub min_talk_sec: u32,
    pub checks: Vec<Check>,
}

pub struct Loaded {
    pub checks: Checks,
    /// 内容のハッシュ (先頭 8 文字)
    pub version: String,
}

pub fn version_of(raw: &str) -> String {
    let d = Sha256::digest(raw.as_bytes());
    format!("{d:x}").chars().take(8).collect()
}

pub fn loaded() -> &'static Loaded {
    static L: OnceLock<Loaded> = OnceLock::new();
    L.get_or_init(|| Loaded {
        checks: serde_json::from_str(RAW).expect("checks.json が読めない"),
        version: version_of(RAW),
    })
}

/// 電話の練習の判定項目 (前の 9 項目 + ヒアリング)
pub fn practice() -> &'static Loaded {
    static L: OnceLock<Loaded> = OnceLock::new();
    L.get_or_init(|| Loaded {
        checks: serde_json::from_str(RAW_PRACTICE).expect("checks_practice.json が読めない"),
        version: version_of(RAW_PRACTICE),
    })
}

pub fn defs() -> Vec<TalkCheckDef> {
    loaded()
        .checks
        .checks
        .iter()
        .map(|c| TalkCheckDef {
            id: c.id.clone(),
            stage: c.stage.clone(),
            title: c.title.clone(),
            rule: c.rule.clone(),
            baseline_pct: c.baseline.as_ref().map(|b| b.pct),
            baseline_basis: c.baseline.as_ref().map(|b| b.basis.clone()),
            answers: c.answers.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_json_is_the_single_definition() {
        let l = loaded();
        assert_eq!(l.checks.min_talk_sec, 70);
        assert_eq!(l.checks.checks.len(), 16);
        // 時期改めの項目は本番から外した (呼び出しが増えるため)
        assert!(l.checks.checks.iter().all(|c| c.stage != "時期改め"));
        assert!(l.checks.checks.iter().all(|c| !c.advice.is_empty()));
        assert_eq!(l.checks.checks[0].id, "intro_prev_and_purpose");
        let d = defs();
        assert_eq!(d[2].id, "first_offer_near");
        assert_eq!(d[0].baseline_pct, None);
        // 判定 (`graph`) の 10 項目と同じ順
        let ids: Vec<&str> = l
            .checks
            .checks
            .iter()
            .filter(|c| c.answers.is_empty())
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(ids, super::super::graph::ITEMS);
        assert_eq!(practice().checks.checks[0].id, "reception_name");
        assert_eq!(l.version.len(), 8);
    }

    #[test]
    fn version_changes_with_content() {
        assert_ne!(version_of("a"), version_of("b"));
        assert_eq!(version_of("a"), version_of("a"));
    }
}
