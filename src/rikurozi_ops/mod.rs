//! リクロジ FS・CS データ基盤（モック版）。
//!
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md`、決まり: ADR-041。
//! アプリ（`src/main.rs`・ルーター）にはつながない。DB は手元の SQLite。

pub mod batches;
pub mod benchmark_departments;
pub mod call_match;
pub mod calls_check_export;
pub mod check;
pub mod cli;
pub mod consumption;
pub mod cs;
pub mod cs_export;
pub mod cs_meetings;
pub mod cs_steps;
pub mod daily;
pub mod db;
pub mod derive;
pub mod hubspot_export;
pub mod ingest;
pub mod link;
pub mod link_export;
pub mod meeting_import;
pub mod night;
pub mod org;
pub mod pace_export;
pub mod quality_export;
pub mod readonly;
pub mod report;
pub mod stage_map;
pub mod stale_export;
pub mod summary_export;
pub mod targets;
pub mod time;
pub mod views_export;
pub mod watch_export;
pub mod zoom_export;

mod renewal_links;
mod views_overview;
mod views_wide;

#[cfg(test)]
mod tests_fs_exclude;
#[cfg(test)]
mod tests_night;
#[cfg(test)]
mod tests_rl01;
#[cfg(test)]
mod tests_rl02;
#[cfg(test)]
mod tests_rl03;
#[cfg(test)]
mod tests_rl04;
#[cfg(test)]
mod tests_rl05;
#[cfg(test)]
mod tests_rl06;
#[cfg(test)]
mod tests_rl06a;
#[cfg(test)]
mod tests_rl07;
#[cfg(test)]
mod tests_rl08;
#[cfg(test)]
mod tests_rl09;
#[cfg(test)]
mod tests_rl10;
#[cfg(test)]
mod tests_rl11;
#[cfg(test)]
mod tests_rl12;
#[cfg(test)]
mod tests_rl13;
#[cfg(test)]
mod tests_rl14;
#[cfg(test)]
mod tests_rl16;
#[cfg(test)]
mod tests_rl17;
#[cfg(test)]
mod tests_rl18;
#[cfg(test)]
mod tests_rl19;
#[cfg(test)]
mod tests_rl20;
#[cfg(test)]
mod tests_rl21;
#[cfg(test)]
mod tests_rl22;
#[cfg(test)]
mod tests_rl23;
#[cfg(test)]
mod tests_rl24;
#[cfg(test)]
mod tests_rl25;
#[cfg(test)]
mod tests_rl26;
#[cfg(test)]
mod tests_rl27;
#[cfg(test)]
mod tests_rl28;
#[cfg(test)]
mod tests_rl29;
#[cfg(test)]
mod tests_rl30;
#[cfg(test)]
mod tests_rl31;
#[cfg(test)]
mod tests_rl32;
#[cfg(test)]
mod tests_rl33;
#[cfg(test)]
mod tests_rl34;
#[cfg(test)]
mod tests_rl35;
#[cfg(test)]
mod tests_rl36;
#[cfg(test)]
mod tests_rl37;
#[cfg(test)]
mod tests_rl38;
#[cfg(test)]
mod tests_rl39;
#[cfg(test)]
mod tests_rl40;
#[cfg(test)]
mod tests_rl41;
#[cfg(test)]
mod tests_rl42;
#[cfg(test)]
mod tests_rl44;
#[cfg(test)]
mod tests_rl45;
