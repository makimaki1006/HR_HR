//! 拾えなかった録画の拾い直し (救済)。2026-12-23 オーナー決定。
//!
//! 1 回目の周回 (`process_once`) の時刻と順番は変えず、次の 3 つで終わった録画だけを後から拾い直す。
//! 1. 文字起こし無し (`no_vtt`)。録画の直後は Zoom の文字起こしがまだできていないことが多い
//! 2. AI の読み取りに `DONE_MAX_ATTEMPTS` 回失敗して打ち切ったもの
//! 3. 取引を決められない保留 (`hold:中` / `hold:低`)。予定や取引名が後から入って決まることがある
//!
//! - 録画が終わってから 24 時間は 1 時間おき。24 時間を過ぎた最初の回で最後にし、理由を残す
//!   (アプリが止まっていて遅れても、必ず 1 回は拾い直してから終える)。
//! - AI の読み取りまで進んで失敗した録画だけは、`AI_WAITS_MIN` の間を空けて 1 録画 3 回まで。
//!   MiniMax の枠の上限 (429) は回数に数えず、枠が戻るまで待つ (その間は 24 時間を過ぎても終えない)。
//!   録画から 24 時間が過ぎていても、AI の失敗で終えるのは 2 回試してから。
//! - 対象と回数は状態シートのタブ `hrhr_rescue` に置く。対象は行列と done (読むだけのときは `hrhr_dryrun`) から
//!   毎回見つけるので、1 回目の直後に落ちても漏れない。
//! - 1 回目とは別の流れで 1 本ずつ動く。1 回目が動いている間は次の録画を始めない。
//! - 人が管理画面で取引 (または「付けない」) を選んだ録画は拾い直さない (`holds`)。
//! - 再起動などで途中のまま結果が残らなかった回は、AI の回数から戻す (1 録画 3 回まで)。
//! - 読むだけの間に終わった記録は、書き込みに切り替わったとき、メモが無く 48 時間以内なら対象に戻す。
//! - 1 回目に HR_HR が決めた取引はそのまま使う。GAS が付けた取引は今の決め方で決め直し、合わなければ保留にして
//!   人が選ぶ一覧 (`holds`) に出す。保留は、今の HubSpot の値で直した対応表で同じ決まり (`link`) に当てる。
//! - メモの作成は 1 回目と同じ `publish_note` (送信の予約・done と既存メモの読み直し) を通る。
//!   行列と done は、メモが決まるまで 1 回目の結果のままにする。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use futures::StreamExt;
use serde_json::{json, Value};

use super::super::holds::{self, HoldRow};
use super::super::link::{self, Cand, LinkResult};
use super::super::note::M3_MODEL;
use super::super::sheet::{self, a1};
use super::super::zoom;
use super::{
    dry_limited, guests_of, hold_relinkable, sheet_str, Ctx, DoneRec, Fetch, Outcome, QItem,
    Roster, AI_WAIT, DONE_MAX_ATTEMPTS, NOTE_WRITE_PENDING, NOTE_WRITE_REVIEW,
};

/// 対象を見つけて、時間の来たものがあるか見る間隔
const TICK: Duration = Duration::from_secs(600);
/// 拾い直しの間隔
const EVERY_MIN: i64 = 60;
/// 同じ回にまとめる幅。これより最近に試した録画は次の回に回す (途中で再起動したとき二度続けて試さない)
const SAME_ROUND_MIN: i64 = 30;
/// 録画が終わってから拾い直す時間
const WINDOW_HOURS: i64 = 24;
/// 見つけてからこの時間を過ぎた録画は、新しく対象にしない (切り替えのときに昔の分をまとめて拾わない)
const REGISTER_HOURS: i64 = 48;

/// 拾い直しで AI の読み取りを試すまでに空ける分 (前の失敗から)。並びの数が 1 録画の上限の回数。
/// 文字起こし無し・保留から進んだ録画の 1 回目は、AI の失敗のあとではないので待たない
const AI_WAITS_MIN: [i64; 3] = [60, 240, 720];
/// AI の失敗で終える前に、期限が来ていても試す回数
const AI_MIN_TRIES: usize = 2;
/// 結果が残らなかった回を、AI の回数から戻す上限 (1 録画)
const AI_BACK_MAX: usize = 3;
/// AI は読めたが、メモの送信を確かめられなかった
const NOTE_WAIT: &str = "note_wait";
/// 人が選んだ録画を対象から外したときに残す文
const PICKED: &str = "人が管理画面で選んだため、拾い直さない";

/// 拾い直しの間も行列に書く状態 (メモの送信に関わるものだけ)
pub(super) fn settles(status: &str) -> bool {
    matches!(
        status,
        "ok" | "already_has_note" | "already_done" | NOTE_WRITE_PENDING | NOTE_WRITE_REVIEW
    )
}

fn ai_failed(status: &str) -> bool {
    matches!(status, "stage1_failed" | "extract_failed")
}

pub(super) fn has_note(status: &str) -> bool {
    matches!(status, "ok" | "already_has_note" | "ok(読むだけ)")
}

/// 1 回目の処理から見た録画の今
#[derive(Debug, Clone, PartialEq)]
enum Now {
    /// 拾えずに終わっている (1 回目の結果)
    Missed(String),
    /// メモがある
    Noted,
    /// 送信の結果を人が確かめる
    Review,
    /// 1 回目が処理中・別の理由で終わった など
    Other,
}

/// 本番: 行列と done から見た今
fn now_of(status: &str, attempts: i64, done: Option<&DoneRec>) -> Now {
    if done.is_some_and(|d| has_note(&d.status) || !d.note_id.is_empty()) {
        return Now::Noted;
    }
    if status == NOTE_WRITE_REVIEW {
        return Now::Review;
    }
    let done_missed = |d: &DoneRec| {
        d.status == "no_vtt" || (d.status == "extract_failed" && d.attempts >= DONE_MAX_ATTEMPTS)
    };
    if status == "no_vtt"
        || hold_relinkable(status)
        || (ai_failed(status) && attempts >= DONE_MAX_ATTEMPTS)
    {
        return Now::Missed(status.into());
    }
    match done {
        Some(d) if status == "already_done" && done_missed(d) => Now::Missed(d.status.clone()),
        _ => Now::Other,
    }
}

struct Seen {
    item: QItem,
    first_seen: Option<DateTime<Utc>>,
    now: Now,
    /// 1 回目に決まった取引 (ID, 名前)
    deal: Option<(String, String)>,
    /// `deal` は GAS が付けたものか (そのままは使わず、決め直して照らす)
    by_gas: bool,
}

/// タブ `hrhr_rescue` の 1 行
#[derive(Debug, Clone, Default)]
struct Row {
    row: usize,
    uuid: String,
    start_jst: String,
    topic: String,
    first_status: String,
    registered_at: String,
    tries: i64,
    last_try_at: String,
    last_status: String,
    last_reason: String,
    until: String,
    finished_at: String,
    result: String,
    /// 拾い直しで AI の読み取りを試した回数 (枠の上限で見送ったものは数えない)
    ai_tries: usize,
    last_ai_at: String,
    /// いま試している回の時刻。結果を書くときに消すので、残っていれば途中で落ちた回
    running_at: String,
    /// 途中で落ちた回を AI の回数から戻した数
    ai_back: usize,
    /// 終えたときの設定 (`live` / `dry`)。空は、この列ができる前に読むだけで終えたもの
    finished_mode: String,
    /// GAS が付けていた取引。今の決め方と合うかを毎回照らす
    gas_deal: (String, String),
}

fn time(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

fn stamp(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// 拾い直しを終える時刻。長さが分からなければ 1 時間の商談と見る
fn until_of(start_jst: &str, duration_min: Option<i64>) -> Option<DateTime<Utc>> {
    Some(
        zoom::jst_to_utc(start_jst)?
            + chrono::Duration::minutes(duration_min.unwrap_or(60))
            + chrono::Duration::hours(WINDOW_HOURS),
    )
}

impl Row {
    fn active(&self) -> bool {
        self.finished_at.is_empty()
    }

    /// 最後に試してからの分 (まだ試していなければ、対象にしてからの分)
    fn waited(&self, now: DateTime<Utc>) -> i64 {
        time(&self.last_try_at)
            .or_else(|| time(&self.registered_at))
            .map_or(i64::MAX, |t| (now - t).num_minutes())
    }

    /// 次に試すと AI を呼ぶことが分かっている録画か
    fn needs_ai(&self) -> bool {
        let st = if self.last_status.is_empty() {
            &self.first_status
        } else {
            &self.last_status
        };
        ai_failed(st) || st == AI_WAIT || st == NOTE_WAIT
    }

    /// AI を試す間が空いたか
    fn ai_due(&self, now: DateTime<Utc>) -> bool {
        let Some(wait) = AI_WAITS_MIN.get(self.ai_tries) else {
            return true; // 使い切った行は、AI を呼ばずに終える
        };
        time(&self.last_ai_at)
            .or_else(|| time(&self.registered_at))
            .is_none_or(|t| (now - t).num_minutes() >= *wait)
    }

    fn over(&self, now: DateTime<Utc>) -> bool {
        time(&self.until)
            .or_else(|| until_of(&self.start_jst, None))
            .is_none_or(|t| now >= t)
    }

    fn cells(&self) -> Vec<Value> {
        vec![
            json!(self.uuid),
            json!(self.start_jst),
            json!(self.topic),
            json!(self.first_status),
            json!(self.registered_at),
            json!(self.tries),
            json!(self.last_try_at),
            json!(self.last_status),
            json!(self.last_reason),
            json!(self.until),
            json!(self.finished_at),
            json!(self.result),
            json!(self.ai_tries),
            json!(self.last_ai_at),
            json!(self.running_at),
            json!(self.ai_back),
            json!(self.finished_mode),
            json!(self.gas_deal.0),
            json!(self.gas_deal.1),
        ]
    }
}

/// GAS が付けた取引と、今の決め方の結果を照らす。同じ取引に決まったときだけ結び付け、ほかは保留にする
fn check_gas(l: &mut LinkResult, gas: &(String, String)) {
    if l.linked() && l.deal_id == gas.0 {
        return;
    }
    if !l.linked() {
        l.reason = format!(
            "GAS は「{}」に付けたが、今の決め方では決まらない: {}",
            gas.1, l.reason
        );
        return;
    }
    *l = LinkResult {
        zoom_id_check: "GAS の結果と合わない".into(),
        confidence: "中".into(),
        reason: format!(
            "GAS は「{}」に付けたが、今の決め方では「{}」になる",
            gas.1, l.dealname
        ),
        candidates: format!("{}:{} / {}:{}", gas.0, gas.1, l.deal_id, l.dealname),
        ..Default::default()
    };
}

/// 拾えなかった理由 (タブと行列に残す文)
fn reason_of(status: &str, out: &Outcome) -> String {
    let dry = out.dry.as_ref();
    match status {
        "no_vtt" => format!(
            "文字起こしが無いか短すぎる ({} 字)",
            dry.map_or(0, |d| d.vtt_chars)
        ),
        "stage1_failed" | "extract_failed" => format!("AI の読み取りに失敗: {}", out.note),
        "hold:out_of_pipeline" => "メモを書かないパイプラインの取引".into(),
        "hold:out_of_stage" => "メモを書かないステージの取引".into(),
        s if s.starts_with("hold:") => format!(
            "取引を決められない: {}",
            dry.and_then(|d| d.link.as_ref())
                .map_or("", |l| l.reason.as_str())
        ),
        "no_recording_files" => "Zoom の録画の詳細を取れない".into(),
        s if s.starts_with("skipped:") => format!("社外の商談と確かめられない ({})", &s[8..]),
        _ => out.note.clone(),
    }
}

pub(super) async fn run(ctx: Arc<Ctx>) {
    loop {
        ctx.wait_first_pass().await;
        let roster = ctx.roster().await;
        if let Err(e) = ctx.rescue_round(Utc::now(), &roster).await {
            ctx.log(format!("救済: 拾い直しに失敗: {e}")).await;
        }
        tokio::time::sleep(TICK).await;
    }
}

impl Ctx {
    /// 1 回目の処理が終わるまで待つ
    async fn wait_first_pass(&self) {
        while self.busy.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }

    async fn rescue_rows(&self) -> Result<Vec<Row>, String> {
        let rows = self
            .sheet
            .read(sheet::RESCUE, sheet::RESCUE_HEADERS.len())
            .await
            .map_err(|e| format!("{} を読めない {e:?}", sheet::RESCUE))?;
        let mut seen = HashSet::new();
        Ok(rows
            .into_iter()
            .enumerate()
            .filter(|(_, r)| !r[0].is_empty() && seen.insert(r[0].clone()))
            .map(|(i, r)| Row {
                row: i + 2,
                uuid: r[0].clone(),
                start_jst: zoom::queue_time(&r[1]),
                topic: r[2].clone(),
                first_status: r[3].clone(),
                registered_at: r[4].clone(),
                tries: r[5].trim().parse().unwrap_or(0),
                last_try_at: r[6].clone(),
                last_status: r[7].clone(),
                last_reason: r[8].clone(),
                until: r[9].clone(),
                finished_at: r[10].clone(),
                result: r[11].clone(),
                ai_tries: r[12].trim().parse().unwrap_or(0),
                last_ai_at: r[13].clone(),
                running_at: r[14].clone(),
                ai_back: r[15].trim().parse().unwrap_or(0),
                finished_mode: r[16].clone(),
                gas_deal: (r[17].clone(), r[18].clone()),
            })
            .collect())
    }

    /// 拾い直しの対象にした録画 (終わったものも)
    pub(super) async fn rescue_uuids(&self) -> HashSet<String> {
        match self.rescue_rows().await {
            Ok(rows) => rows.into_iter().map(|r| r.uuid).collect(),
            Err(e) => {
                self.log(e).await;
                HashSet::new()
            }
        }
    }

    async fn save_row(&self, r: &Row) -> Result<(), String> {
        self.sheet
            .update(vec![(
                a1(sheet::RESCUE, &format!("A{0}:S{0}", r.row)),
                vec![r.cells()],
            )])
            .await
            .map_err(|e| format!("{} に書けない {e:?}", sheet::RESCUE))
    }

    /// 録画ごとの今。本番は行列と done、読むだけのときは `hrhr_dryrun` の最後の行から
    async fn rescue_seen(&self) -> Result<HashMap<String, Seen>, String> {
        let mut out = HashMap::new();
        let item =
            |row, uuid: &str, meeting_id: &str, start: &str, host: &str, topic: &str| QItem {
                row,
                uuid: uuid.into(),
                meeting_id: meeting_id.into(),
                start_jst: zoom::queue_time(start),
                host_email: host.into(),
                topic: topic.into(),
                attempts: 0,
                status: String::new(),
                last_error: String::new(),
                stage1: String::new(),
                rescue: true,
            };
        if self.live() {
            self.load_done().await?;
            // stage1 の列は大きいので、要る録画の分だけ後で読む
            let rows = self
                .sheet
                .read(sheet::REC_QUEUE, 9)
                .await
                .map_err(|e| format!("rec_queue を読めない {e:?}"))?;
            let done = self.done.lock().await;
            for (i, r) in rows.iter().enumerate() {
                if r[0].is_empty() || out.contains_key(&r[0]) {
                    continue;
                }
                let d = done.get(&r[0]);
                let mut it = item(i + 2, &r[0], &r[1], &r[2], &r[3], &r[4]);
                it.status = r[5].clone();
                it.attempts = r[6].trim().parse().unwrap_or(0);
                it.last_error = r[8].clone();
                let now = now_of(&it.status, it.attempts, d);
                let deal = d
                    .filter(|d| !d.deal_id.is_empty() && !d.status.starts_with("hold:"))
                    .map(|d| (d.deal_id.clone(), d.dealname.clone()));
                out.insert(
                    r[0].clone(),
                    Seen {
                        item: it,
                        first_seen: time(&r[7]),
                        now,
                        by_gas: deal.is_some() && !d.is_some_and(|d| d.by_hrhr),
                        deal,
                    },
                );
            }
            return Ok(out);
        }
        let rows = self
            .sheet
            .read(sheet::DRYRUN, 17)
            .await
            .map_err(|e| format!("{} を読めない {e:?}", sheet::DRYRUN))?;
        let mut fails: HashMap<String, i64> = HashMap::new();
        for r in &rows {
            if r[1].is_empty() || (ai_failed(&r[6]) && dry_limited(&r[16])) {
                continue;
            }
            let st = r[6].as_str();
            let n = fails.entry(r[1].clone()).or_insert(0);
            *n += i64::from(ai_failed(st));
            let now = if has_note(st) {
                Now::Noted
            } else if st == "no_vtt"
                || hold_relinkable(st)
                || (ai_failed(st) && *n >= DONE_MAX_ATTEMPTS)
            {
                Now::Missed(st.into())
            } else {
                Now::Other
            };
            let deal = (!r[7].is_empty() && !st.starts_with("hold:"))
                .then(|| (r[7].clone(), r[8].clone()));
            let first_seen = out
                .get(&r[1])
                .map_or_else(|| time(&r[0]), |s: &Seen| s.first_seen);
            out.insert(
                r[1].clone(),
                Seen {
                    item: item(0, &r[1], "", &r[2], &r[3], &r[4]),
                    first_seen,
                    now,
                    deal,
                    by_gas: false,
                },
            );
        }
        Ok(out)
    }

    /// 保留を人が選ぶタブ (uuid → 行)
    async fn hold_rows(&self) -> Result<HashMap<String, HoldRow>, String> {
        let rows = holds::read_rows(&self.sheet).await?;
        Ok(rows.into_iter().map(|h| (h.uuid.clone(), h)).collect())
    }

    /// 1 回分。拾い直した録画の数を返す
    pub(super) async fn rescue_round(
        &self,
        now: DateTime<Utc>,
        roster: &Roster,
    ) -> Result<usize, String> {
        let mut rows = self.rescue_rows().await?;
        let mut seen = self.rescue_seen().await?;
        let reservations = if self.live() {
            self.sheet
                .note_reservations()
                .await
                .map_err(|e| format!("メモ送信予約を読めない {e:?}"))?
        } else {
            HashMap::new()
        };

        // 人が管理画面で取引 (または「付けない」) を選んだ録画は拾い直さない。
        // 読めない回は、選んだことを知らずに別の取引へ付けないよう、保留だった録画に触らず、新しい対象も足さない
        let (mut holds, readable) = match self.hold_rows().await {
            Ok(h) => (h, true),
            Err(e) => {
                self.log(format!("救済: {e}。保留だった録画は次の回に回す"))
                    .await;
                (HashMap::new(), false)
            }
        };
        let chosen: HashSet<String> = holds
            .values()
            .filter(|h| h.picked())
            .map(|h| h.uuid.clone())
            .collect();
        let picked = |uuid: &str| chosen.contains(uuid);

        // 1. 新しい対象を足す
        let known: HashSet<&str> = rows.iter().map(|r| r.uuid.as_str()).collect();
        let since = now - chrono::Duration::hours(REGISTER_HOURS);
        let recent = |s: &Seen| {
            s.first_seen
                .or_else(|| zoom::jst_to_utc(&s.item.start_jst))
                .is_some_and(|t| t >= since)
        };
        let mut add: Vec<Row> = seen
            .values()
            .filter(|_| readable)
            .filter(|s| !known.contains(s.item.uuid.as_str()) && !picked(&s.item.uuid))
            .filter(|s| recent(s))
            .filter_map(|s| match &s.now {
                Now::Missed(st) => Some(Row {
                    uuid: s.item.uuid.clone(),
                    start_jst: s.item.start_jst.clone(),
                    topic: s.item.topic.clone(),
                    first_status: st.clone(),
                    registered_at: stamp(now),
                    until: until_of(&s.item.start_jst, None)
                        .map(stamp)
                        .unwrap_or_default(),
                    ..Default::default()
                }),
                _ => None,
            })
            .collect();
        add.sort_by(|a, b| a.start_jst.cmp(&b.start_jst));
        if !add.is_empty() {
            let first = self
                .sheet
                .append(sheet::RESCUE, add.iter().map(Row::cells).collect())
                .await
                .map_err(|e| format!("{} に書けない {e:?}", sheet::RESCUE))?
                .ok_or("拾い直しの行の番号が分からない (次の回で読み直す)")?;
            for (i, r) in add.iter_mut().enumerate() {
                r.row = first + i;
            }
            self.log(format!("救済: 拾い直しの対象に {}件を足した", add.len()))
                .await;
            rows.extend(add);
        }

        // 読むだけの間に終わった記録は、書き込みに切り替わったら初めからやり直す (メモはまだ無い)
        let mut back = 0;
        for r in rows.iter_mut().filter(|r| {
            self.live()
                && readable
                && !r.active()
                && r.finished_mode != "live"
                && !picked(&r.uuid)
                && !reservations.contains_key(&r.uuid)
        }) {
            let Some(s) = seen.get(&r.uuid).filter(|s| recent(s)) else {
                continue;
            };
            let Now::Missed(st) = &s.now else { continue };
            *r = Row {
                row: r.row,
                uuid: r.uuid.clone(),
                start_jst: r.start_jst.clone(),
                topic: r.topic.clone(),
                first_status: st.clone(),
                registered_at: stamp(now),
                until: r.until.clone(),
                ai_back: r.ai_back,
                ..Default::default()
            };
            self.save_row(r).await?;
            back += 1;
        }
        if back > 0 {
            self.log(format!(
                "救済: 読むだけの間に終わった {back}件を対象に戻した"
            ))
            .await;
        }

        // 2. 前の回のあとに決着したもの (送信の途中で落ちた・1 回目の確認で決まった など)
        let mut work = Vec::new();
        for mut r in rows.into_iter().filter(Row::active) {
            if reservations.contains_key(&r.uuid) {
                // メモの送信結果を 1 回目の周回が確かめる。ここでは触らない
                let review = seen.get(&r.uuid).is_some_and(|s| s.now == Now::Review);
                if review {
                    self.finish_row(
                        &mut r,
                        now,
                        "メモの送信結果を人が確かめる (rec_queue の note_write_review)",
                    )
                    .await?;
                }
                continue;
            }
            if picked(&r.uuid) {
                self.finish_row(&mut r, now, PICKED).await?;
                continue;
            }
            if !readable && (hold_relinkable(&r.first_status) || hold_relinkable(&r.last_status)) {
                continue;
            }
            // 途中で落ちて結果が残らなかった回
            if !r.running_at.is_empty() {
                r.running_at.clear();
                if r.ai_back < AI_BACK_MAX {
                    r.ai_tries = r.ai_tries.saturating_sub(1);
                    r.ai_back += 1;
                }
                self.save_row(&r).await?;
            }
            match seen.get(&r.uuid).map(|s| &s.now) {
                Some(Now::Noted) => self.finish_row(&mut r, now, "メモがある").await?,
                Some(Now::Review) => {
                    self.finish_row(
                        &mut r,
                        now,
                        "メモの送信結果を人が確かめる (rec_queue の note_write_review)",
                    )
                    .await?
                }
                Some(Now::Missed(_)) => work.push(r),
                _ if r.over(now) => {
                    self.finish_row(&mut r, now, "1 回目の記録が変わったため終えた")
                        .await?
                }
                _ => {}
            }
        }
        // AI を呼ぶと分かっているものは、枠があって間が空いたものだけ
        let resting = self.ai_resting().await;
        work.retain(|r| !r.needs_ai() || (!resting && r.ai_due(now)));
        if !work
            .iter()
            .any(|r| r.needs_ai() || r.waited(now) >= EVERY_MIN)
        {
            return Ok(0);
        }
        // 時間の来たものがあれば、まだのものも同じ回にまとめる (同じ取引に付く録画どうしを比べるため)
        work.retain(|r| {
            r.needs_ai() || r.last_try_at.is_empty() || r.waited(now) >= SAME_ROUND_MIN
        });
        // AI の失敗は時間がかかるので後ろに回す
        work.sort_by_key(|r| (r.needs_ai(), r.start_jst.clone()));

        // 3. 録画の詳細を取り、取引を決める
        let mut found: Vec<(Row, Seen, Fetch)> = Vec::new();
        for mut r in work {
            let Some(mut s) = seen.remove(&r.uuid) else {
                continue;
            };
            let f = self.fetch_meta(&s.item, now).await;
            if let Ok(f) = &f {
                s.item.meeting_id = f.meeting_id.clone();
            }
            if s.by_gas {
                r.gas_deal = s.deal.take().unwrap_or_default();
            } else if s.deal.is_some() {
                r.gas_deal = Default::default();
            }
            found.push((r, s, f));
        }
        let zmap = self
            .load_zmap()
            .await
            .ok_or("取引と会議IDの対応を読めない")?;
        let undecided: Vec<(String, String)> = found
            .iter()
            .filter(|(_, s, _)| s.deal.is_none())
            .filter_map(|(_, _, f)| f.as_ref().ok())
            .filter_map(|f| Some((f.meeting_id.clone(), link::day_of(&f.start_jst)?)))
            .collect();
        let zmap = self.fresh_zmap(zmap, &undecided).await;
        let mut links: Vec<Option<(String, LinkResult)>> = found
            .iter()
            .map(|(_, s, f)| {
                let f = f.as_ref().ok().filter(|f| f.kind == "社外商談")?;
                let l = match &s.deal {
                    Some((id, name)) => LinkResult {
                        deal_id: id.clone(),
                        dealname: name.clone(),
                        zoom_id_check: "1回目に決めた取引".into(),
                        confidence: "高".into(),
                        reason: "1回目に結び付けた取引 (拾い直し)".into(),
                        strength: 3,
                        ..Default::default()
                    },
                    None => Self::link_for(f, &zmap),
                };
                Some((link::day_of(&f.start_jst).unwrap_or_default(), l))
            })
            .collect();
        let decided: HashSet<(String, String)> = seen
            .values()
            .filter_map(|s| {
                let (id, _) = s.deal.as_ref()?;
                Some((id.clone(), link::day_of(&s.item.start_jst)?))
            })
            .collect();
        {
            let mut refs: Vec<(String, &mut LinkResult)> = links
                .iter_mut()
                .filter_map(|x| x.as_mut().map(|(d, l)| (d.clone(), l)))
                .collect();
            link::resolve_same_day(&mut refs, &decided);
        }
        for ((r, _, _), l) in found.iter().zip(&mut links) {
            if let Some((_, l)) = l.as_mut().filter(|_| !r.gas_deal.0.is_empty()) {
                check_gas(l, &r.gas_deal);
            }
        }

        // 4. 1 本ずつ拾い直す
        let (mut n, mut ok) = (0, 0);
        let mut decided = decided;
        for ((mut r, s, f), l) in found.into_iter().zip(links) {
            self.wait_first_pass().await;
            if r.needs_ai() && self.ai_resting().await {
                continue; // この回の途中で枠の上限に当たった
            }
            if r.ai_tries >= AI_WAITS_MIN.len() {
                // 最後の回の途中で落ちた
                self.finish_row(&mut r, now, "AI の読み取りを決めた回数まで拾い直した")
                    .await?;
                continue;
            }
            let duration = f.as_ref().ok().map(|f| f.duration);
            // 管理画面で選ぶのを待たせてから、選ばれていないことを確かめ直して処理中の印を付ける
            let mut working = self.hold_api.working.lock().await;
            if holds.contains_key(&r.uuid) {
                match self.hold_rows().await {
                    Ok(h) if !h.get(&r.uuid).is_some_and(HoldRow::picked) => {}
                    Ok(_) => {
                        drop(working);
                        self.finish_row(&mut r, now, PICKED).await?;
                        continue;
                    }
                    Err(e) => {
                        drop(working);
                        self.log(format!("救済: {e}。保留だった録画は次の回に回す"))
                            .await;
                        continue;
                    }
                }
            }
            let Some(l) = self.rescue_claim(&s, l, &decided).await else {
                continue; // 1 回目がいま触っている
            };
            working.insert(r.uuid.clone());
            drop(working);
            n += 1;
            r.tries += 1;
            r.last_try_at = stamp(now);
            if let Some(t) = until_of(&s.item.start_jst, duration.filter(|d| *d > 0)) {
                r.until = stamp(t);
            }
            // 途中で落ちても回数が残るように、始める前に書く。AI まで進まなければ `rescue_one` で戻す
            let ai_before = (r.ai_tries, std::mem::take(&mut r.last_ai_at));
            r.ai_tries += 1;
            r.last_ai_at = stamp(now);
            r.running_at = stamp(now);
            let saved = self.save_row(&r).await;
            let res = match saved {
                Ok(()) => {
                    let hold = holds.get(&r.uuid);
                    self.rescue_one(&mut r, ai_before, s, f, l, now, &zmap, roster, hold)
                        .await
                }
                Err(e) => Err(e),
            };
            self.inflight.lock().await.remove(&r.uuid);
            // 選ばれる前にメモが決まったら、保留の一覧からも済みにする
            if let (Ok(Some(_)), Some(h)) = (&res, holds.get_mut(&r.uuid)) {
                let text = holds::result_text(&r.last_status, self.live(), false);
                if let Err(e) = holds::mark_result(&self.sheet, h, self.live(), &text).await {
                    self.log(e).await;
                }
            }
            self.hold_api.working.lock().await.remove(&r.uuid);
            if let Some(key) = res? {
                ok += 1;
                decided.insert(key);
            }
        }
        self.log(format!("救済: 拾い直し: {n}件を試して {ok}件を拾えた"))
            .await;
        Ok(n)
    }

    /// この録画を自分の処理中にする。結び付けは、いまの done と 1 回目の処理中のものにもう一度照らす。
    /// 1 回目が触っている録画なら None
    async fn rescue_claim(
        &self,
        s: &Seen,
        link: Option<(String, LinkResult)>,
        decided: &HashSet<(String, String)>,
    ) -> Option<Option<LinkResult>> {
        let mut inflight = self.inflight.lock().await;
        if inflight.contains_key(&s.item.uuid) {
            return None;
        }
        let Some((day, mut l)) = link else {
            inflight.insert(s.item.uuid.clone(), Default::default());
            return Some(None);
        };
        let mut taken = decided.clone();
        taken.extend(inflight.values().filter(|(d, _)| !d.is_empty()).cloned());
        taken.extend(
            self.done
                .lock()
                .await
                .iter()
                .filter(|(u, d)| {
                    **u != s.item.uuid && !d.deal_id.is_empty() && !d.status.starts_with("hold:")
                })
                .map(|(_, d)| (d.deal_id.clone(), d.day.clone())),
        );
        link::resolve_same_day(&mut [(day.clone(), &mut l)], &taken);
        let key = if l.linked() {
            (l.deal_id.clone(), day)
        } else {
            Default::default()
        };
        inflight.insert(s.item.uuid.clone(), key);
        Some(Some(l))
    }

    /// 1 本を拾い直して行に結果を書く。メモが決まったら (取引ID, 日) を返す
    #[allow(clippy::too_many_arguments)]
    async fn rescue_one(
        &self,
        r: &mut Row,
        ai_before: (usize, String),
        s: Seen,
        f: Fetch,
        link: Option<LinkResult>,
        now: DateTime<Utc>,
        zmap: &HashMap<String, Vec<Cand>>,
        roster: &Roster,
        hold: Option<&HoldRow>,
    ) -> Result<Option<(String, String)>, String> {
        let mut item = s.item;
        if self.live() {
            item.stage1 = self
                .sheet
                .read_cell(sheet::REC_QUEUE, &format!("J{}", item.row))
                .await
                .unwrap_or_default();
        }
        let key = link.as_ref().map(|l| {
            (
                l.deal_id.clone(),
                link::day_of(&item.start_jst).unwrap_or_default(),
            )
        });
        let zoom_busy = f.is_err();
        let listing = f
            .as_ref()
            .ok()
            .filter(|_| !r.gas_deal.0.is_empty())
            .map(|f| HoldRow {
                uuid: item.uuid.clone(),
                start_jst: f.start_jst.clone(),
                meeting_id: f.meeting_id.clone(),
                host_email: item.host_email.clone(),
                topic: f.topic.clone(),
                guests: guests_of(&f.participants),
                ..Default::default()
            });
        let out = self.process_item(item.clone(), f, link, zmap, roster).await;
        let prev = r.last_status.clone();
        let status = match &out {
            Some(o) => o.status.clone().unwrap_or_else(|| "extract_failed".into()),
            None => String::new(),
        };
        if let Some(h) = listing.filter(|_| self.live() && status == "hold:中") {
            let reason = out
                .as_ref()
                .and_then(|o| o.dry.as_ref()?.link.as_ref())
                .map(|l| l.reason.clone())
                .unwrap_or_default();
            self.list_gas_hold(&item, HoldRow { reason, ..h }, hold)
                .await;
        }
        let done = self.done_status(&item.uuid).await.unwrap_or_default();
        let noted = if self.live() {
            has_note(&done)
        } else {
            has_note(&status)
        };
        // AI を呼んだのは、読み取りの失敗・読むだけの成功と、結果を返さない送信の段まで進んだもの
        let sent = status.is_empty() && !zoom_busy;
        if !(ai_failed(&status) || sent || status == "ok(読むだけ)") {
            (r.ai_tries, r.last_ai_at) = ai_before;
        }
        r.running_at.clear();
        let mut out = out.unwrap_or_default();
        if noted {
            r.last_status = if self.live() { done } else { status.clone() };
            if self.live() {
                self.mark_queue(&item, &r.last_status, "").await;
            }
        } else if status.is_empty() {
            (r.last_status, r.last_reason) = if sent {
                (NOTE_WAIT.into(), "メモの送信を確かめられなかった".into())
            } else {
                ("waiting".into(), "Zoom が録画を処理中".into())
            };
        } else {
            r.last_reason = reason_of(&status, &out);
            r.last_status = status.clone();
        }
        if !self.live()
            && status != prev
            && (noted || status == "no_vtt" || hold_relinkable(&status) || ai_failed(&status))
        {
            out.note = format!("拾い直し{}回目 {}", r.tries, out.note);
            self.write_dry(&item, &out).await;
        }
        if noted {
            r.last_reason.clear();
            let text = if r.last_status == "already_has_note" {
                "メモがすでにあった".to_string()
            } else {
                format!("拾い直し {}回目でメモを作った", r.tries)
            };
            self.finish_row(r, now, &text).await?;
            self.fails.lock().await.remove(&item.uuid);
            return Ok(key);
        }
        // 送信の結果が分からないものは、1 回目の周回の確認を待つ
        let sending = self.live()
            && r.last_status == NOTE_WAIT
            && self
                .sheet
                .note_reservations()
                .await
                .map_or(true, |m| m.contains_key(&item.uuid));
        let used_up = r.ai_tries >= AI_WAITS_MIN.len();
        // AI を 1 回しか試せていないものは、期限が来ていてももう 1 回試す
        let once_more = ai_failed(&status) && r.ai_tries < AI_MIN_TRIES;
        if !(r.over(now) || used_up) || once_more || sending || r.last_status == AI_WAIT {
            self.save_row(r).await?;
            return Ok(None);
        }
        let text = if used_up {
            format!(
                "AI の読み取りを {}回拾い直しても拾えなかった: {}",
                r.ai_tries, r.last_reason
            )
        } else {
            format!(
                "録画の終わりから {WINDOW_HOURS} 時間、{}回拾い直しても拾えなかった: {}",
                r.tries, r.last_reason
            )
        };
        self.finish_row(r, now, &text).await?;
        if self.live() {
            let _ = self
                .sheet
                .update(vec![(
                    a1(sheet::REC_QUEUE, &format!("I{}", item.row)),
                    vec![vec![json!(text.chars().take(300).collect::<String>())]],
                )])
                .await;
        }
        self.fails.lock().await.insert(
            item.uuid.clone(),
            format!(
                "{text}: {}",
                item.topic.chars().take(30).collect::<String>()
            ),
        );
        Ok(None)
    }

    /// GAS が付けた取引と合わず保留にした録画を、人が選ぶ一覧に出す。
    /// done と行列も保留に直す (GAS の結果のままだと、周回が「もう決まった」と見て一覧から済みにする)
    async fn list_gas_hold(&self, item: &QItem, h: HoldRow, listed: Option<&HoldRow>) {
        let st = "hold:中";
        if self.done_status(&item.uuid).await.as_deref() != Some(st) {
            if !self
                .append_done(&item.uuid, "", "", "", &h.start_jst, M3_MODEL, st)
                .await
            {
                return; // 次の回でやり直す
            }
            let first = QItem {
                rescue: false,
                ..item.clone()
            };
            self.mark_queue(&first, st, &h.reason).await;
        }
        match listed {
            None => self.add_hold(h).await,
            Some(old) if !old.applied_at.is_empty() && !old.picked() => {
                if let Err(e) = holds::relist(&self.sheet, old, &h.reason).await {
                    self.log(e).await;
                }
            }
            Some(_) => {}
        }
    }

    async fn finish_row(&self, r: &mut Row, now: DateTime<Utc>, text: &str) -> Result<(), String> {
        r.running_at.clear();
        r.finished_mode = if self.live() { "live" } else { "dry" }.into();
        r.finished_at = stamp(now);
        r.result = text.into();
        self.save_row(r).await
    }

    /// 保留の録画のために、対応表のうち関わる取引だけを今の HubSpot の値に直す (対応表そのものは毎朝 1 回しか作らない)。
    /// - 録画の日に商談の予定がある取引: 案内メールの会議IDと宛名も読み直す (当日に入った予定・メール)
    /// - 同じ会議IDの候補の取引: 取引名・予定日・時刻・ステージを読み直す
    ///
    /// 読めなかった分は元の対応表のまま。結び付けの決まりは変えない
    async fn fresh_zmap(
        &self,
        mut zmap: HashMap<String, Vec<Cand>>,
        recs: &[(String, String)],
    ) -> HashMap<String, Vec<Cand>> {
        let ms = |day: &str| {
            chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
                .ok()
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|d| d.and_utc().timestamp_millis())
        };
        let mids: HashSet<&str> = recs.iter().map(|(m, _)| m.as_str()).collect();
        let days: HashSet<&str> = recs.iter().map(|(_, d)| d.as_str()).collect();
        for day in days {
            let Some(from) = ms(day) else { continue };
            for pid in self.cfg.search_pipelines.keys() {
                let deals = self.search_deals(pid, from, from + 86_400_000 - 1).await;
                let ids: Vec<String> = deals
                    .iter()
                    .map(|d| d.get("deal_id").map(sheet_str).unwrap_or_default())
                    .collect();
                let mails: Vec<(Vec<String>, Vec<String>)> = futures::stream::iter(ids)
                    .map(|id| async move { self.deal_meeting_ids(&id).await })
                    .buffered(4)
                    .collect()
                    .await;
                for (d, (ids, persons)) in deals.iter().zip(mails) {
                    let g = |k: &str| d.get(k).map(sheet_str).unwrap_or_default();
                    for mid in ids.into_iter().filter(|m| mids.contains(m.as_str())) {
                        let c = Cand {
                            deal_id: g("deal_id"),
                            dealname: g("dealname"),
                            meeting_date: g("scheduled_business_meeting_date"),
                            pipeline: g("pipeline"),
                            mail_persons: persons.clone(),
                            owner_id: g("hubspot_owner_id"),
                            dealstage: g("dealstage"),
                            jikan: g("jikan"),
                        };
                        let list = zmap.entry(mid).or_default();
                        match list.iter_mut().find(|x| x.deal_id == c.deal_id) {
                            Some(x) => *x = c,
                            None => list.push(c),
                        }
                    }
                }
            }
        }
        let mut ids: Vec<String> = mids
            .iter()
            .filter_map(|m| zmap.get(*m))
            .flatten()
            .map(|c| c.deal_id.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        ids.sort_unstable();
        let mut props: HashMap<String, Value> = HashMap::new();
        for chunk in ids.chunks(100) {
            let body = json!({
                "properties": ["dealname", "scheduled_business_meeting_date", "jikan", "hubspot_owner_id", "dealstage", "pipeline"],
                "inputs": chunk.iter().map(|id| json!({"id": id})).collect::<Vec<_>>(),
            });
            let Some(v) = self
                .hs_read(true, "/crm/v3/objects/deals/batch/read", &[], Some(&body))
                .await
            else {
                continue;
            };
            for d in v["results"].as_array().into_iter().flatten() {
                props.insert(sheet_str(&d["id"]), d["properties"].clone());
            }
        }
        for m in mids {
            for c in zmap.get_mut(m).into_iter().flatten() {
                let Some(p) = props.get(&c.deal_id) else {
                    continue;
                };
                c.dealname = sheet_str(&p["dealname"]);
                c.meeting_date = sheet_str(&p["scheduled_business_meeting_date"]);
                c.jikan = sheet_str(&p["jikan"]);
                c.owner_id = sheet_str(&p["hubspot_owner_id"]);
                c.dealstage = sheet_str(&p["dealstage"]);
                c.pipeline = sheet_str(&p["pipeline"]);
            }
        }
        zmap
    }
}
