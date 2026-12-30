//! 周回。GAS の `Main.gs` / `Sync.gs` の流れを、時間の打ち切りなしで並列に回す。
//!
//! - 毎朝 7 時 (JST) に 1 回: 取引と会議IDの対応 (mapping) を作り直す (`runDealNoteMappingDaily`)
//! - `discover_every` ごと: 録画を見つけて行列 (rec_queue) に積む (`discoverRecordingsHs_`)
//! - 行列に残りがあれば続けて、無ければ `idle` 待って: 1 件ずつ (同時に `concurrency` 本) 処理する
//! - 拾えなかった録画は、別の流れ (`rescue`) が 1 時間おきに拾い直す

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures::StreamExt;
use regex::Regex;
use serde_json::{json, Map, Value};
use tokio::sync::Mutex;

use super::holds::{self, HoldApi, HoldRow};
use super::link::{self, Cand, LinkInput, LinkResult};
use super::note::{self, Judged, Meta, NoteRow, Stage, M3_MODEL};
use super::sheet::{self, a1, NoteReservation, Sheet};
use super::talk_share;
use super::zoom::{self, Zoom};
use super::{Config, Mode};
use crate::handlers::portal_test::google::GoogleSa;
use crate::hubspot::{HubSpotClient, HubSpotError};
use crate::AppState;

mod rescue;
#[cfg(test)]
mod rescue_tests;

const RECENT_DAYS: i64 = 4;
const WINDOW_DAYS: i64 = 60;
const DONE_MAX_ATTEMPTS: i64 = 3;
const RELINK_MAX_TIMES: i64 = 1;
const BACKLOG_WARN: usize = 100;
const MAPPING_CHUNK: usize = 150;
const M3_MAX_RETRIES: usize = 5;
/// 1 回の応答を待つ長さ。計測では長いもので 7 分ほど
const M3_TIMEOUT: Duration = Duration::from_secs(900);
/// 日本語以外が混ざった項目を作り直させる回数と、1 回の中で聞き直す回数
const REDO_TRIES: usize = 3;
const REDO_ASKS: usize = 2;
const NOTE_CHECK_WAIT: &str = "note_check_wait";
const NOTE_WRITE_PENDING: &str = "note_write_pending";
const NOTE_WRITE_REVIEW: &str = "note_write_review";
const NOTE_RECHECK_SECS: i64 = 60;
/// 行列では終わっているが、人が管理画面で取引を選んだので処理する (シートには書かない)
const PICKED: &str = "picked";
/// AI (MiniMax) の枠の上限で読み取りを見送った。失敗の回数に数えない
const AI_WAIT: &str = "ai_wait";
/// 枠の上限に当たったあと、1 回目も拾い直しも AI を呼ばない時間。過ぎたら呼んで確かめ、まだ上限ならまた休む
const AI_REST: Duration = Duration::from_secs(30 * 60);

// ─── 状態の値 ─────────────────────────────

fn retriable(st: &str) -> bool {
    matches!(
        st,
        "extract_failed" | "stage1_failed" | "fetch_failed" | "error" | "no_recording_files"
    )
}

fn hold_relinkable(st: &str) -> bool {
    st == "hold:中" || st == "hold:低"
}

#[derive(Debug, Clone, Default)]
struct DoneRec {
    row: usize,
    status: String,
    attempts: i64,
    note_id: String,
    deal_id: String,
    dealname: String,
    /// 録画の日 (YYYY-MM-DD)
    day: String,
    /// 最後に書いたのが HR_HR か。GAS は `hrhr_at` の列を知らないので、書いた時刻と食い違う
    by_hrhr: bool,
}

/// 429 の応答 (HTTP が 200 で、本文や途中の行だけが上限のものも)。Some(true) は契約の枠を使い切った、Some(false) は短い間の呼びすぎ
fn ai_limited(code: u16, text: &str) -> Option<bool> {
    let v = serde_json::from_str::<Value>(text).unwrap_or_default();
    let base = v.pointer("/base_resp/status_code").and_then(Value::as_i64);
    let e = &v["error"];
    let message = sheet_str(&e["message"]);
    let by_error = e["type"] == "rate_limit_error"
        || ["http_code", "code"]
            .iter()
            .any(|k| sheet_str(&e[*k]) == "429")
        || message.contains("(2056)")
        || message.contains("(1002)");
    if code != 429 && !by_error && !matches!(base, Some(1002 | 2056)) {
        return None;
    }
    Some(base == Some(2056) || text.contains("(2056)") || text.contains("usage limit"))
}

/// 枠の上限だけで失敗した、前の版の `hrhr_dryrun` の行か (失敗の回数に数えない)
fn dry_limited(note: &str) -> bool {
    note.ends_with("HTTP 429")
}

/// 済みか (`doneIsTerminalGas_`)
fn done_terminal(rec: Option<&DoneRec>, queue_status: &str) -> bool {
    let Some(rec) = rec else { return false };
    if queue_status == PICKED && !rescue::has_note(&rec.status) {
        return false;
    }
    if rec.status == "extract_failed" {
        return rec.attempts >= DONE_MAX_ATTEMPTS;
    }
    if hold_relinkable(&rec.status)
        && (matches!(queue_status, "relink" | "s1_done" | NOTE_CHECK_WAIT)
            || retriable(queue_status))
    {
        return false;
    }
    true
}

#[derive(Debug, Clone)]
struct QItem {
    /// 状態シートの行 (読むだけのときは 0)
    row: usize,
    uuid: String,
    meeting_id: String,
    start_jst: String,
    host_email: String,
    topic: String,
    attempts: i64,
    status: String,
    last_error: String,
    stage1: String,
    /// 拾い直し (救済) の 1 回か。行列と done の状態は、メモが決まるまで 1 回目の結果のままにする
    rescue: bool,
}

#[derive(Default, Clone)]
struct Roster {
    role: HashMap<String, String>,
    name: HashMap<String, String>,
}

/// 録画の詳細と参加者 (周回の初めにまとめて取り、結び付けの重なりを解いてから処理する)
struct Fetched {
    meeting_id: String,
    files: Vec<Value>,
    topic: String,
    duration: i64,
    start_jst: String,
    /// 社外商談 / 社内MTG / 不成立 など
    kind: String,
    /// (表示名, メール)
    participants: Vec<(String, String)>,
}

/// 録画の詳細の取得結果。Zoom がまだ処理中なら Err(None)、録画が取れなければ Err(Some(結果))
type Fetch = Result<Fetched, Option<Box<Outcome>>>;

/// 社外の参加者の表示名 (「、」区切り)
fn guests_of(participants: &[(String, String)]) -> String {
    let names: Vec<&str> = participants
        .iter()
        .filter(|(_, e)| e.is_empty())
        .map(|(n, _)| n.trim())
        .filter(|n| !n.is_empty())
        .collect();
    names.join("、")
}

/// 1 件の処理の結果 (`settleQueueResultGas_` に渡すもの)
#[derive(Default)]
struct Outcome {
    /// 行列への写し・成功の数え上げをするか (社外商談でない・録画詳細が取れないものは GAS も数えない)
    settle: bool,
    success: bool,
    note: String,
    /// 行列に書く状態 (done に書いた状態。無ければ success で ok / extract_failed)
    status: Option<String>,
    /// 読むだけの出力
    dry: Option<DryRow>,
}

#[derive(Default, Clone)]
struct DryRow {
    kind: String,
    link: Option<LinkResult>,
    has_note: bool,
    vtt_chars: usize,
    model: String,
    html: String,
}

struct Ctx {
    cfg: Config,
    sheet: Arc<Sheet>,
    /// 保留の録画と人が選んだ取引 (タブ `hrhr_hold_pick`、uuid → 行)。周回の初めに読み直す
    holds: Mutex<HashMap<String, HoldRow>>,
    hold_api: Arc<HoldApi>,
    zoom: Zoom,
    hs: HubSpotClient,
    http: reqwest::Client,
    minimax_key: String,
    /// done シート (uuid → 行・状態)。live のときだけ使う
    done: Mutex<HashMap<String, DoneRec>>,
    /// この周回で積み上げる log シートの行
    logs: Mutex<Vec<String>>,
    /// まとめて知らせる「手当てが要るもの」(uuid → 文)
    fails: Mutex<HashMap<String, String>>,
    ok_count: Mutex<usize>,
    /// 読むだけ: 見つけた録画と、処理を終えた録画
    dry_queue: Mutex<HashMap<String, QItem>>,
    dry_done: Mutex<HashSet<String>>,
    /// 読むだけ: メモリに持つ mapping
    dry_zmap: Mutex<HashMap<String, Vec<Cand>>>,
    /// 読むだけ: AI の読み取りに失敗した回数 (本番と同じ回数で打ち切り、拾い直しに回す)
    dry_fails: Mutex<HashMap<String, i64>>,
    /// AI の枠の上限で休む終わり。1 回目と拾い直しで共有する
    ai_rest: Mutex<Option<Instant>>,
    /// 枠が戻るのを待っている録画 (1 回目)。休む間は Zoom から取り直さない
    ai_waiting: Mutex<HashSet<String>>,
    /// いま処理している録画 → (取引ID, 録画の日)。1 回目と拾い直しが同じ録画を同時に触らない
    inflight: Mutex<HashMap<String, (String, String)>>,
    /// 1 回目の処理中か。拾い直しはこの間は次の録画を始めない
    busy: AtomicBool,
    /// 話した秒数を残す先 (D129)。無ければ残さない (商談メモは今までどおり作る)
    audit: Option<crate::audit::AuditDb>,
}

impl Ctx {
    fn live(&self) -> bool {
        self.cfg.mode == Mode::Live
    }

    async fn log(&self, msg: String) {
        tracing::info!(target: "deal_note", "{msg}");
        if self.live() {
            self.logs.lock().await.push(msg);
        }
    }

    async fn flush_logs(&self) {
        let lines: Vec<String> = std::mem::take(&mut *self.logs.lock().await);
        if lines.is_empty() {
            return;
        }
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let rows = lines
            .into_iter()
            .map(|m| {
                vec![
                    json!(now),
                    json!("INFO"),
                    json!(m.chars().take(8000).collect::<String>()),
                ]
            })
            .collect();
        if let Err(e) = self.sheet.append(sheet::LOG, rows).await {
            tracing::warn!(error = ?e, "deal note: log シートに書けない");
        }
    }

    async fn beat(&self, func: &str, phase: &str, detail: &str) {
        if !self.live() {
            return;
        }
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let _ = self
            .sheet
            .update(vec![(
                a1(sheet::HEARTBEAT, "A2:D2"),
                vec![vec![json!(now), json!(func), json!(phase), json!(detail)]],
            )])
            .await;
    }

    // ─── HubSpot の読み取り (`_hsFetch_`: 429・5xx は 1・2・3 秒待って最大 3 回) ─────

    async fn hs_read(
        &self,
        post: bool,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Option<Value> {
        for i in 0..3u64 {
            match self.hs.read_raw(post, path, query, body).await {
                Ok(r) if r.status == 200 => return r.body,
                Ok(r) if r.status == 429 || r.status >= 500 => {}
                Ok(_) => return None,
                Err(crate::hubspot::HubSpotError::Busy)
                | Err(crate::hubspot::HubSpotError::Timeout) => {}
                Err(_) => return None,
            }
            tokio::time::sleep(Duration::from_secs(i + 1)).await;
        }
        None
    }

    async fn roster(&self) -> Roster {
        let mut r = Roster::default();
        let Ok(rows) = self.sheet.read(sheet::ROSTER, 4).await else {
            return r;
        };
        for row in rows {
            let e = row[0].trim().to_lowercase();
            if e.is_empty() {
                continue;
            }
            r.role.insert(e.clone(), row[1].trim().to_string());
            if !row[2].trim().is_empty() {
                r.name.insert(e, row[2].trim().to_string());
            }
        }
        r
    }

    // ─── MiniMax (`callM3_`) ─────────────────────────────

    /// AI の枠の上限で休んでいるか
    async fn ai_resting(&self) -> bool {
        self.ai_rest
            .lock()
            .await
            .is_some_and(|t| Instant::now() < t)
    }

    async fn rest_ai(&self) {
        *self.ai_rest.lock().await = Some(Instant::now() + AI_REST);
        self.log(format!(
            "M3 枠の上限 (429)。AI の読み取りを {}分休む",
            AI_REST.as_secs() / 60
        ))
        .await;
    }

    /// (出力, 最後の失敗の理由)。枠の上限なら理由は `AI_WAIT`
    async fn call_m3(&self, stage: Stage, body: String) -> (Option<Value>, String) {
        // 前段は 1 回切れたら飛ばして後段に進む
        let slow_tries = if stage == Stage::One { 1 } else { 2 };
        self.ask_m3(&stage.keys(), body, M3_MAX_RETRIES, slow_tries)
            .await
    }

    /// `keys` の JSON を `tries` 回まで頼む。
    /// 上限で切れる・途中で途切れる・JSON が壊れる失敗は 1 回に何分もかかるので、`slow_tries` 回で止める
    async fn ask_m3(
        &self,
        keys: &[&str],
        body: String,
        tries: usize,
        slow_tries: usize,
    ) -> (Option<Value>, String) {
        let mut content = body.clone();
        let mut last_err = String::new();
        let mut slow = 0;
        let url = format!("{}/chat/completions", self.cfg.minimax_base_url);
        for attempt in 0..tries {
            if self.ai_resting().await {
                return (None, AI_WAIT.into());
            }
            if slow >= slow_tries {
                break;
            }
            let resp = self
                .http
                .post(&url)
                .bearer_auth(&self.minimax_key)
                .timeout(M3_TIMEOUT)
                .json(&note::m3_payload(&content))
                .send()
                .await;
            let mut r = match resp {
                Ok(r) => r,
                Err(e) if e.is_timeout() => {
                    last_err = note::AI_BROKEN.into();
                    slow += 1;
                    continue;
                }
                Err(e) => {
                    last_err = format!("接続エラー {}", e.without_url());
                    tokio::time::sleep(Duration::from_millis(
                        (2000 * (attempt as u64 + 1)).min(20000),
                    ))
                    .await;
                    continue;
                }
            };
            let code = r.status().as_u16();
            if matches!(code, 500 | 502 | 503 | 504) {
                last_err = format!("HTTP {code}");
                tokio::time::sleep(Duration::from_millis(
                    (3000 * (attempt as u64 + 1)).min(20000),
                ))
                .await;
                continue;
            }
            let mut stream = note::StreamJoin::default();
            let broken = loop {
                match r.chunk().await {
                    Ok(Some(c)) => {
                        crate::mem_watch::received(crate::mem_watch::Peer::MiniMax, c.len());
                        stream.push(&c);
                    }
                    Ok(None) => break false,
                    Err(_) => break true,
                }
            };
            let (text, error) = stream.end();
            // 途中まで届いてから上限のエラーが来ることもある
            let limited = ai_limited(code, error.as_deref().unwrap_or(&text));
            if let Some(used_up) = limited {
                // 短い間の呼びすぎなら少し待って続ける。最後まで続けば枠の上限と同じに扱う
                if used_up || attempt + 1 == tries {
                    self.rest_ai().await;
                    return (None, AI_WAIT.into());
                }
                last_err = "HTTP 429".into();
                tokio::time::sleep(Duration::from_millis(3000 * (attempt as u64 + 1))).await;
                continue;
            }
            if broken {
                last_err = note::AI_BROKEN.into();
                slow += 1;
                continue;
            }
            if code != 200 {
                self.log(format!(
                    "M3 HTTP {code} {}",
                    text.chars().take(200).collect::<String>()
                ))
                .await;
                return (None, format!("HTTP {code}"));
            }
            match note::judge_response(&text, &body, keys) {
                Judged::Ok(v) => {
                    if attempt > 0 {
                        self.log(format!(
                            "M3 {}回目で成功(直前の失敗: {last_err})",
                            attempt + 1
                        ))
                        .await;
                    }
                    return (Some(v), String::new());
                }
                Judged::Fail { err, retry_body } => {
                    if note::ai_slow(&err) {
                        slow += 1;
                    }
                    last_err = err;
                    if let Some(b) = retry_body {
                        content = b;
                    }
                }
            }
        }
        self.log(format!("M3 を {tries}回まで試して失敗: {last_err}"))
            .await;
        (None, last_err)
    }

    /// 日本語以外が混ざった項目だけを、3 回まで作り直させる。直らなかった項目はそのまま残す (呼び出し側で外す)。
    /// 返すのは、2 つ以上の項目に出るか、作り直しても同じに出た英字 (本物の名前とみなす)
    async fn redo_mixed(&self, out: &mut Value, body: &str, source: &str) -> Vec<String> {
        let mut names = note::repeated_words(out, source);
        for _ in 0..REDO_TRIES {
            let known = format!("{source}\n{}", names.join("\n"));
            let found = note::foreign_in_note(out, &known);
            if found.is_empty() {
                break;
            }
            let keys: Vec<&str> = found.iter().map(|f| f.key).collect();
            let (redo, err) = self
                .ask_m3(&keys, note::redo_body(body, &found), REDO_ASKS, 1)
                .await;
            match redo {
                Some(redo) => names.extend(note::take_redo(out, &redo, &found, &known)),
                None if err == AI_WAIT => break,
                None => {}
            }
        }
        names
    }

    /// 見出しの「顧客」に出す名前。取引の会社が 1 社 (2 社以上なら主の 1 社) に決まればその名前、
    /// 決まらない・読めないときは取引名
    async fn customer_of(&self, deal_id: &str, dealname: &str) -> String {
        let path = format!("/crm/v4/objects/deals/{deal_id}/associations/companies");
        let page = self
            .hs_read(false, &path, &[("limit", "100".into())], None)
            .await
            .unwrap_or_default();
        let rows = page["results"].as_array().cloned().unwrap_or_default();
        let id_of = |r: &Value| numeric_id(&sheet_str(&r["toObjectId"])).map(|n| n.to_string());
        let primary = |r: &&Value| {
            r["associationTypes"]
                .as_array()
                .is_some_and(|t| t.iter().any(|t| t["label"] == "Primary"))
        };
        let id = match rows.as_slice() {
            [one] => id_of(one),
            many => match many.iter().filter(primary).collect::<Vec<_>>()[..] {
                [one] => id_of(one),
                _ => None,
            },
        };
        let mut name = String::new();
        if let Some(id) = id {
            let path = format!("/crm/v3/objects/companies/{id}");
            name = self
                .hs_read(false, &path, &[("properties", "name".into())], None)
                .await
                .map(|c| sheet_str(&c["properties"]["name"]).trim().to_string())
                .unwrap_or_default();
        }
        if name.is_empty() {
            dealname.trim().to_string()
        } else {
            name
        }
    }

    // ─── 状態シートの書き込み ─────────────────────────────

    /// 行列の状態を書く。Zoom の処理中・メモの確認待ちは回数を維持し、再挑戦できる失敗は +1。
    async fn mark_queue(&self, item: &QItem, status: &str, err: &str) -> bool {
        if !self.live() {
            return false;
        }
        // 拾い直しの途中の状態は行列に写さない (写すと 1 回目の周回が拾ってしまう)。
        // 送信を見送ったときだけ、送信待ちにした行を元の状態に戻す
        let restore = item.rescue && !rescue::settles(status);
        if restore && status != NOTE_CHECK_WAIT {
            return true;
        }
        let at = if restore
            || matches!(
                status,
                "processing" | NOTE_CHECK_WAIT | NOTE_WRITE_PENDING | NOTE_WRITE_REVIEW
            ) {
            item.attempts
        } else if retriable(status) {
            item.attempts + 1
        } else {
            0
        };
        let status = if restore {
            item.status.as_str()
        } else {
            status
        };
        let r = item.row;
        let res = self
            .sheet
            .update(vec![
                (
                    a1(sheet::REC_QUEUE, &format!("F{r}:G{r}")),
                    vec![vec![json!(status), json!(at)]],
                ),
                (
                    a1(sheet::REC_QUEUE, &format!("I{r}")),
                    vec![vec![json!(err.chars().take(300).collect::<String>())]],
                ),
            ])
            .await;
        if let Err(e) = res {
            tracing::warn!(error = ?e, uuid = %item.uuid, "deal note: rec_queue に書けない");
            return false;
        }
        true
    }

    /// AI の枠の上限で見送る。行列の状態と回数は変えず、理由だけ書く (枠が戻ったら続きから)
    async fn wait_for_ai(&self, item: &QItem, dry: DryRow) -> Outcome {
        let why = "MiniMax の枠の上限 (429)。枠が戻ってから続ける";
        if !item.rescue {
            self.ai_waiting.lock().await.insert(item.uuid.clone());
            if self.live() {
                let _ = self
                    .sheet
                    .update(vec![(
                        a1(sheet::REC_QUEUE, &format!("I{}", item.row)),
                        vec![vec![json!(why)]],
                    )])
                    .await;
            }
        }
        Outcome {
            note: why.into(),
            status: Some(AI_WAIT.into()),
            dry: Some(dry),
            ..Default::default()
        }
    }

    async fn give_up(&self, item: &QItem, err: &str) {
        if !self.live() || item.rescue {
            return;
        }
        let r = item.row;
        let _ = self
            .sheet
            .update(vec![
                (
                    a1(sheet::REC_QUEUE, &format!("F{r}:G{r}")),
                    vec![vec![json!("no_recording_files"), json!(DONE_MAX_ATTEMPTS)]],
                ),
                (
                    a1(sheet::REC_QUEUE, &format!("I{r}")),
                    vec![vec![json!(err.chars().take(300).collect::<String>())]],
                ),
            ])
            .await;
    }

    /// done に書く (`appendDoneGas_`)。uuid で上書き、無ければ追記。extract_failed 以外の行を extract_failed で塗り替えない
    #[allow(clippy::too_many_arguments)]
    async fn append_done(
        &self,
        uuid: &str,
        deal_id: &str,
        dealname: &str,
        note_id: &str,
        start_jst: &str,
        model: &str,
        status: &str,
    ) -> bool {
        if !self.live() || uuid.is_empty() {
            return false;
        }
        let mut done = self.done.lock().await;
        let prev = done.get(uuid).cloned();
        let attempts = if status == "extract_failed" {
            prev.as_ref().map(|p| p.attempts).unwrap_or(0) + 1
        } else {
            0
        };
        if let Some(p) = &prev {
            if matches!(p.status.as_str(), "ok" | "already_has_note") {
                return !note_id.is_empty() && p.note_id == note_id;
            }
            if status == "extract_failed" && !p.status.is_empty() && p.status != "extract_failed" {
                return false;
            }
        }
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let row: Vec<Value> = vec![
            json!(uuid),
            json!(deal_id),
            json!(dealname),
            json!(note_id),
            json!(start_jst),
            json!(model),
            json!(now),
            json!(status),
            json!(attempts),
            json!(now),
        ];
        let written = match &prev {
            Some(p) if p.row > 0 => self
                .sheet
                .update(vec![(
                    a1(sheet::DONE, &format!("A{0}:J{0}", p.row)),
                    vec![row],
                )])
                .await
                .map(|_| Some(p.row)),
            _ => self.sheet.append(sheet::DONE, vec![row]).await,
        };
        match written {
            Ok(r) => {
                done.insert(
                    uuid.to_string(),
                    DoneRec {
                        row: r.unwrap_or(0),
                        status: status.into(),
                        attempts,
                        note_id: note_id.to_string(),
                        deal_id: deal_id.to_string(),
                        dealname: dealname.to_string(),
                        day: link::day_of(start_jst).unwrap_or_default(),
                        by_hrhr: true,
                    },
                );
                true
            }
            Err(e) => {
                tracing::warn!(error = ?e, %uuid, "deal note: done に書けない");
                false
            }
        }
    }

    async fn done_status(&self, uuid: &str) -> Option<String> {
        self.done.lock().await.get(uuid).map(|d| d.status.clone())
    }

    // ─── ① 取引と会議IDの対応 ─────────────────────────────

    async fn search_deals(
        &self,
        pid: &str,
        since_ms: i64,
        until_ms: i64,
    ) -> Vec<Map<String, Value>> {
        let mut out = Vec::new();
        let mut after: Option<String> = None;
        for _ in 0..50 {
            let mut body = json!({
                "filterGroups": [{"filters": [
                    {"propertyName": "pipeline", "operator": "EQ", "value": pid},
                    {"propertyName": "scheduled_business_meeting_date", "operator": "BETWEEN",
                     "value": since_ms.to_string(), "highValue": until_ms.to_string()}]}],
                "properties": ["dealname", "scheduled_business_meeting_date", "jikan", "hubspot_owner_id", "dealstage", "pipeline", "hs_lastmodifieddate"],
                "limit": 100,
            });
            if let Some(a) = &after {
                body["after"] = json!(a);
            }
            let Some(v) = self
                .hs_read(true, "/crm/v3/objects/deals/search", &[], Some(&body))
                .await
            else {
                break;
            };
            for r in v
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let mut m = r
                    .get("properties")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                m.insert(
                    "deal_id".into(),
                    r.get("id").cloned().unwrap_or(Value::Null),
                );
                out.push(m);
            }
            let next = v
                .pointer("/paging/next/after")
                .and_then(Value::as_str)
                .map(String::from);
            if next.is_none() || next == after {
                break;
            }
            after = next;
        }
        out
    }

    /// 取引のメールから会議ID・宛名・件名を取る (`processMappingChunkHs_` の 1 件)
    async fn deal_meeting_ids(&self, deal_id: &str) -> (Vec<String>, Vec<String>) {
        if deal_id.is_empty() || !deal_id.bytes().all(|b| b.is_ascii_digit()) {
            return (Vec::new(), Vec::new());
        }
        let path = format!("/crm/v4/objects/deals/{deal_id}/associations/emails");
        let Some(v) = self
            .hs_read(false, &path, &[("limit", "100".into())], None)
            .await
        else {
            return (Vec::new(), Vec::new());
        };
        let ids: Vec<String> = v
            .get("results")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.get("toObjectId").map(sheet_str))
                    .collect()
            })
            .unwrap_or_default();
        let mut meeting: Vec<String> = Vec::new();
        let mut persons: Vec<String> = Vec::new();
        for chunk in ids.chunks(100) {
            let body = json!({
                "properties": ["hs_email_text", "hs_email_html", "hs_email_subject", "hs_timestamp", "hs_email_direction"],
                "inputs": chunk.iter().map(|id| json!({"id": id})).collect::<Vec<_>>(),
            });
            let Some(v) = self
                .hs_read(true, "/crm/v3/objects/emails/batch/read", &[], Some(&body))
                .await
            else {
                continue;
            };
            for e in v
                .get("results")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
            {
                let p = e.get("properties").cloned().unwrap_or(Value::Null);
                let g = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let blob = format!(
                    "{} {} {}",
                    g("hs_email_text"),
                    g("hs_email_html"),
                    g("hs_email_subject")
                );
                for id in find_zoom_ids(&blob) {
                    if !meeting.contains(&id) {
                        meeting.push(id);
                    }
                }
                if meeting.is_empty() || g("hs_email_direction") != "EMAIL" {
                    continue;
                }
                let src = if g("hs_email_text").is_empty() {
                    g("hs_email_html")
                } else {
                    g("hs_email_text")
                };
                let text = TAG_RE.replace_all(&src, " ");
                let head = js_slice(&text, 400);
                if let Some(c) = ATENA_RE.captures(&head).and_then(|c| c.get(2)) {
                    let n = c.as_str().to_string();
                    if !persons.contains(&n) {
                        persons.push(n);
                    }
                }
            }
        }
        (meeting, persons)
    }

    async fn run_mapping(&self, now: DateTime<Utc>) -> Result<(), String> {
        self.log("① 開始".into()).await;
        self.beat("runDealNoteMappingDaily", "行列を作る", "").await;
        let since = (now - chrono::Duration::days(WINDOW_DAYS)).timestamp_millis();
        let until = (now + chrono::Duration::days(1)).timestamp_millis();
        let mut deals: Vec<Map<String, Value>> = Vec::new();
        let mut seen = HashSet::new();
        for pid in self.cfg.search_pipelines.keys() {
            for d in self.search_deals(pid, since, until).await {
                let id = sheet_str(d.get("deal_id").unwrap_or(&Value::Null));
                if seen.insert(id) {
                    deals.push(d);
                }
            }
        }
        let g = |d: &Map<String, Value>, k: &str| d.get(k).map(sheet_str).unwrap_or_default();
        let queue_rows: Vec<Vec<Value>> = deals
            .iter()
            .map(|d| {
                vec![
                    json!(g(d, "deal_id")),
                    json!(g(d, "dealname")),
                    json!(g(d, "pipeline")),
                    json!(g(d, "scheduled_business_meeting_date")),
                    json!(""),
                    json!(""),
                    json!(g(d, "hubspot_owner_id")),
                    json!(g(d, "dealstage")),
                    json!(g(d, "jikan")),
                ]
            })
            .collect();
        if self.live() {
            self.sheet
                .clear(vec![a1(sheet::QUEUE, "A2:I")])
                .await
                .map_err(|e| format!("queue を消せない {e:?}"))?;
            if !queue_rows.is_empty() {
                let end = queue_rows.len() + 1;
                self.sheet
                    .update(vec![(
                        a1(sheet::QUEUE, &format!("A2:I{end}")),
                        queue_rows.clone(),
                    )])
                    .await
                    .map_err(|e| format!("queue に書けない {e:?}"))?;
            }
        }
        self.log(format!("① 行列を作成: {}件", deals.len())).await;

        // mapping の既存の行 (deal_id|meeting_id → 行)
        let mut existing: HashMap<String, usize> = HashMap::new();
        if self.live() {
            if let Ok(rows) = self.sheet.read(sheet::MAPPING, 11).await {
                for (i, r) in rows.iter().enumerate() {
                    let k = format!("{}|{}", r[0], r[4]);
                    if k != "|" {
                        existing.insert(k, i + 2);
                    }
                }
            }
        }
        let mut dry_zmap: HashMap<String, Vec<Cand>> = HashMap::new();
        let mut found_total = 0usize;
        for (ci, chunk) in deals.chunks(MAPPING_CHUNK).enumerate() {
            let stamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let ids: Vec<String> = chunk.iter().map(|d| g(d, "deal_id")).collect();
            let results: Vec<(Vec<String>, Vec<String>)> = futures::stream::iter(ids)
                .map(|id| async move { self.deal_meeting_ids(&id).await })
                .buffered(4)
                .collect()
                .await;
            let mut updates: Vec<(String, Vec<Vec<Value>>)> = Vec::new();
            let mut appends: Vec<Vec<Value>> = Vec::new();
            for (d, (ids, persons)) in chunk.iter().zip(results) {
                if ids.is_empty() {
                    continue;
                }
                found_total += 1;
                for mid in &ids {
                    let row = vec![
                        json!(g(d, "deal_id")),
                        json!(g(d, "dealname")),
                        json!(g(d, "scheduled_business_meeting_date")),
                        json!(g(d, "pipeline")),
                        json!(mid),
                        json!(persons.join(",")),
                        json!(g(d, "dealname")),
                        json!(stamp),
                        json!(g(d, "hubspot_owner_id")),
                        json!(g(d, "dealstage")),
                        json!(g(d, "jikan")),
                    ];
                    let k = format!("{}|{}", g(d, "deal_id"), mid);
                    match existing.get(&k) {
                        Some(r) => {
                            updates.push((a1(sheet::MAPPING, &format!("A{r}:K{r}")), vec![row]))
                        }
                        None => appends.push(row),
                    }
                    dry_zmap.entry(mid.clone()).or_default().push(Cand {
                        deal_id: g(d, "deal_id"),
                        dealname: g(d, "dealname"),
                        meeting_date: g(d, "scheduled_business_meeting_date"),
                        pipeline: g(d, "pipeline"),
                        mail_persons: persons.clone(),
                        owner_id: g(d, "hubspot_owner_id"),
                        dealstage: g(d, "dealstage"),
                        jikan: g(d, "jikan"),
                    });
                }
            }
            if self.live() {
                let start = ci * MAPPING_CHUNK + 2;
                let end = start + chunk.len() - 1;
                let done_cells: Vec<Vec<Value>> = chunk
                    .iter()
                    .map(|_| vec![json!("done"), json!(stamp)])
                    .collect();
                updates.push((a1(sheet::QUEUE, &format!("E{start}:F{end}")), done_cells));
                self.sheet
                    .update(updates)
                    .await
                    .map_err(|e| format!("mapping に書けない {e:?}"))?;
                if let Ok(Some(first)) = self.sheet.append(sheet::MAPPING, appends.clone()).await {
                    for (i, r) in appends.iter().enumerate() {
                        existing.insert(
                            format!("{}|{}", sheet_str(&r[0]), sheet_str(&r[4])),
                            first + i,
                        );
                    }
                }
            }
            let done_n = ci * MAPPING_CHUNK + chunk.len();
            self.log(format!(
                "① 処理 {done_n}件(Zoom ID あり {found_total}件) / 残り {}件",
                deals.len() - done_n
            ))
            .await;
        }
        if !self.live() {
            *self.dry_zmap.lock().await = dry_zmap;
            return Ok(());
        }
        // ①-C 再突合待ち (relink) にする
        let min_day = zoom::jst_day(now, -WINDOW_DAYS);
        let stamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let rows = self
            .sheet
            .read(sheet::REC_QUEUE, 14)
            .await
            .map_err(|e| format!("rec_queue を読めない {e:?}"))?;
        // 拾い直しの対象にした録画は、そちらが最新の対応表で見ている (終わったものも戻さない)
        let mut rescued = self.rescue_uuids().await;
        // 人が選んだ録画も戻さない (選んだ取引、または「付けない」のとおりにする)
        match holds::read_rows(&self.sheet).await {
            Ok(rows) => {
                rescued.extend(rows.into_iter().filter(HoldRow::picked).map(|h| h.uuid));
            }
            Err(e) => self.log(e).await,
        }
        let (mut flipped, mut old, mut skipped) = (0, 0, 0);
        let mut ups = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            let st = r[5].as_str();
            if !hold_relinkable(st) || rescued.contains(&r[0]) {
                continue;
            }
            let cnt: i64 = r[12].trim().parse().unwrap_or(0);
            if cnt >= RELINK_MAX_TIMES {
                skipped += 1;
                continue;
            }
            let day: String = zoom::queue_time(&r[2]).chars().take(10).collect();
            if !day.is_empty() && day < min_day {
                old += 1;
                continue;
            }
            let n = i + 2;
            ups.push((
                a1(sheet::REC_QUEUE, &format!("F{n}:G{n}")),
                vec![vec![json!("relink"), json!(0)]],
            ));
            ups.push((
                a1(sheet::REC_QUEUE, &format!("I{n}")),
                vec![vec![json!(format!(
                    "mapping更新({stamp})後の再突合待ち(元 {st})"
                ))]],
            ));
            ups.push((
                a1(sheet::REC_QUEUE, &format!("L{n}:M{n}")),
                vec![vec![json!(stamp), json!(cnt + 1)]],
            ));
            flipped += 1;
        }
        for chunk in ups.chunks(300) {
            self.sheet
                .update(chunk.to_vec())
                .await
                .map_err(|e| format!("relink を書けない {e:?}"))?;
        }
        self.log(format!(
            "① 完了。hold:中/低 {flipped}件を再突合待ち(relink)にした{}{}",
            if old > 0 {
                format!(" / 窓の外で対象外 {old}件")
            } else {
                String::new()
            },
            if skipped > 0 {
                format!(" / 再突合済みで打ち切り {skipped}件")
            } else {
                String::new()
            }
        ))
        .await;
        Ok(())
    }

    // ─── ② 録画を見つける ─────────────────────────────

    async fn discover(&self, now: DateTime<Utc>, roster: &Roster) -> Result<(), String> {
        if roster.role.is_empty() {
            return Err("roster シートが空です。email / role を入れてください / 空のまま通すとコンサル・BPO の商談も処理してしまいます".into());
        }
        let users = self.zoom.users().await;
        let targets: Vec<&Value> = users
            .iter()
            .filter(|u| {
                let em = u
                    .get("email")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_lowercase();
                roster
                    .role
                    .get(&em)
                    .is_some_and(|r| self.cfg.target_roles.contains(r))
            })
            .collect();
        let from = zoom::jst_day(now, -RECENT_DAYS);
        let to = zoom::jst_day(now, RECENT_DAYS);
        let owned: Vec<(String, String)> = targets
            .iter()
            .map(|u| {
                let g = |k: &str| u.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                (g("email"), g("id"))
            })
            .collect();
        let lists: Vec<(String, Result<Vec<Value>, String>)> = futures::stream::iter(owned)
            .map(|(email, id)| {
                let (from, to) = (from.clone(), to.clone());
                async move {
                    let r = self.zoom.user_recordings(&id, &from, &to).await;
                    (email, r)
                }
            })
            .buffered(4)
            .collect()
            .await;
        let mut all: Vec<(Value, String)> = Vec::new();
        let mut processing = 0;
        for (email, r) in lists {
            match r {
                Ok(ms) => {
                    for m in ms {
                        if zoom::listing_still_processing(&m) {
                            processing += 1;
                        } else {
                            all.push((m, email.clone()));
                        }
                    }
                }
                Err(e) => {
                    self.log(format!("Zoom 録画一覧を取れず: {email} {e}"))
                        .await
                }
            }
        }
        let stamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let item_of = |m: &Value, email: &str| {
            let g = |k: &str| m.get(k).map(sheet_str).unwrap_or_default();
            QItem {
                row: 0,
                uuid: g("uuid"),
                meeting_id: g("id"),
                start_jst: zoom::to_jst_minute(&g("start_time")),
                host_email: email.to_string(),
                topic: g("topic").chars().take(120).collect(),
                attempts: 0,
                status: String::new(),
                last_error: String::new(),
                stage1: String::new(),
                rescue: false,
            }
        };
        let added = if self.live() {
            let known: HashSet<String> = self
                .sheet
                .read(sheet::REC_QUEUE, 1)
                .await
                .map_err(|e| format!("rec_queue を読めない {e:?}"))?
                .into_iter()
                .map(|r| r[0].clone())
                .collect();
            let mut seen = known;
            let mut add = Vec::new();
            for (m, email) in &all {
                let it = item_of(m, email);
                if it.uuid.is_empty() || !seen.insert(it.uuid.clone()) {
                    continue;
                }
                add.push(vec![
                    json!(it.uuid),
                    json!(it.meeting_id),
                    json!(it.start_jst),
                    json!(it.host_email),
                    json!(it.topic),
                    json!(""),
                    json!(0),
                    json!(stamp),
                    json!(""),
                ]);
            }
            let n = add.len();
            self.sheet
                .append(sheet::REC_QUEUE, add)
                .await
                .map_err(|e| format!("rec_queue に積めない {e:?}"))?;
            n
        } else {
            let done = self.dry_done.lock().await;
            let mut q = self.dry_queue.lock().await;
            let mut n = 0;
            for (m, email) in &all {
                let it = item_of(m, email);
                if it.uuid.is_empty() || done.contains(&it.uuid) || q.contains_key(&it.uuid) {
                    continue;
                }
                q.insert(it.uuid.clone(), it);
                n += 1;
            }
            n
        };
        self.log(format!(
            "② 発見: {}名 / 録画 {}件 → 行列に新規 {added}件{}",
            targets.len(),
            all.len() + processing,
            if processing > 0 {
                format!(" / 処理中 {processing}件は次回")
            } else {
                String::new()
            }
        ))
        .await;
        Ok(())
    }

    // ─── ③④ 1 件を処理する ─────────────────────────────

    /// 録画の詳細と参加者を取る
    async fn fetch_meta(&self, item: &QItem, now: DateTime<Utc>) -> Fetch {
        // 録画の詳細 (`materializeQueueItemHs_`)
        let one = self
            .zoom
            .get(
                &format!("/meetings/{}/recordings", zoom::encode_uuid(&item.uuid)),
                &[],
            )
            .await;
        let (meeting_id, files, duration, topic, start_time) = match &one {
            Some(r) if r.status == 200 => {
                let b = &r.body;
                (
                    b.get("id").map(sheet_str).unwrap_or_default(),
                    b.get("recording_files")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                    b.get("duration").and_then(Value::as_i64).unwrap_or(0),
                    b.get("topic")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .unwrap_or(item.topic.clone()),
                    b.get("start_time")
                        .and_then(Value::as_str)
                        .map(String::from),
                )
            }
            _ if zoom::is_processing_404(&one) => {
                let min_day = zoom::jst_day(now, -RECENT_DAYS);
                let day: String = item.start_jst.chars().take(10).collect();
                if !day.is_empty() && day < min_day {
                    self.give_up(item, &format!(
                        "処理中(HTTP 404 code {})のまま発見窓 {RECENT_DAYS}日を過ぎた({day} < {min_day})ので諦めた",
                        zoom::CODE_PROCESSING
                    ))
                    .await;
                } else {
                    self.mark_queue(
                        item,
                        "processing",
                        &format!(
                            "Zoom が処理中(HTTP 404 code {})。次の回に持ち越し",
                            zoom::CODE_PROCESSING
                        ),
                    )
                    .await;
                }
                return Err(None);
            }
            _ => {
                self.mark_queue(item, "no_recording_files", &zoom::error_text(&one))
                    .await;
                return Err(Some(Box::new(Outcome {
                    settle: false,
                    status: Some("no_recording_files".into()),
                    dry: Some(DryRow {
                        kind: "録画詳細なし".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                })));
            }
        };
        let participants = self.zoom.participants(&item.uuid).await;
        let start_jst = start_time
            .map(|s| zoom::to_jst_minute(&s))
            .unwrap_or(item.start_jst.clone());
        let (kind, _reason) = zoom::classify(&topic, duration, &participants);
        Ok(Fetched {
            meeting_id: if item.meeting_id.is_empty() {
                meeting_id
            } else {
                item.meeting_id.clone()
            },
            files,
            topic,
            duration,
            start_jst,
            kind,
            participants,
        })
    }

    /// 録画を取引に結び付ける (社外商談だけ)
    fn link_for(f: &Fetched, zmap: &HashMap<String, Vec<Cand>>) -> LinkResult {
        let guest_names: Vec<String> = f
            .participants
            .iter()
            .filter(|(_, e)| e.is_empty())
            .map(|(n, _)| n.trim().to_string())
            .collect();
        link::link_one(
            &LinkInput {
                meeting_id: &f.meeting_id,
                start_jst: &f.start_jst,
                topic: &f.topic,
                guest_names,
            },
            zmap,
        )
    }

    async fn process_item(
        &self,
        item: QItem,
        fetched: Fetch,
        link: Option<LinkResult>,
        zmap: &HashMap<String, Vec<Cand>>,
        roster: &Roster,
    ) -> Option<Outcome> {
        let f = match fetched {
            Ok(f) => f,
            Err(out) => return out.map(|b| *b),
        };
        let link = link.unwrap_or_else(|| Self::link_for(&f, zmap));
        let Fetched {
            meeting_id,
            files,
            topic,
            duration,
            start_jst,
            kind,
            participants,
        } = f;
        // 発言の時刻と話し手は、話した秒数 (D129) にだけ使う。メモの読み取りには今までどおり文だけを渡す
        let (raw_vtt, _vtt_state) = self.zoom.transcript_vtt(&files).await;
        let vtt = raw_vtt.as_deref().map(zoom::vtt_to_text);
        let vtt_chars = vtt.as_deref().map(note::js_len).unwrap_or(0);
        if kind != "社外商談" {
            self.mark_queue(&item, &format!("skipped:{kind}"), "").await;
            return Some(Outcome {
                settle: false,
                success: true,
                status: Some(format!("skipped:{kind}")),
                dry: Some(DryRow {
                    kind,
                    vtt_chars,
                    ..Default::default()
                }),
                ..Default::default()
            });
        }
        if self.live()
            && !item.rescue
            && done_terminal(self.done.lock().await.get(&item.uuid), &item.status)
        {
            self.mark_queue(&item, "already_done", "").await;
            return None;
        }
        let mut dry = DryRow {
            kind: kind.clone(),
            vtt_chars,
            ..Default::default()
        };

        // 仕分け (`prepareTargetGas_`)
        let uuid = item.uuid.as_str();
        let uuid12: String = uuid.chars().take(12).collect();
        let host_email = item.host_email.to_lowercase();
        let mut host_name = roster.name.get(&host_email).cloned().unwrap_or_default();
        dry.link = Some(link.clone());
        let held: Option<String> = if !link.linked() {
            Some(format!("hold:{}", link.confidence))
        } else if !link.pipeline_id.is_empty()
            && !self.cfg.write_pipelines.contains(&link.pipeline_id)
        {
            Some("hold:out_of_pipeline".into())
        } else if !link.dealstage.is_empty()
            && self.cfg.out_of_scope_stages.contains(&link.dealstage)
        {
            Some("hold:out_of_stage".into())
        } else {
            None
        };
        if let Some(st) = held {
            // 候補のある保留は、管理画面で人が取引を選べるようにタブに足す
            if st == "hold:中" && !item.rescue {
                self.add_hold(HoldRow {
                    uuid: item.uuid.clone(),
                    start_jst: start_jst.clone(),
                    meeting_id,
                    host_email: item.host_email.clone(),
                    topic: topic.clone(),
                    guests: guests_of(&participants),
                    reason: link.reason.clone(),
                    ..Default::default()
                })
                .await;
            }
            if !item.rescue {
                self.append_done(
                    uuid,
                    &link.deal_id,
                    &link.dealname,
                    "",
                    &start_jst,
                    M3_MODEL,
                    &st,
                )
                .await;
            }
            return Some(Outcome {
                settle: true,
                success: true,
                status: Some(st),
                dry: Some(dry),
                ..Default::default()
            });
        }
        let deal_id = link.deal_id.clone();
        match self.deal_note_ids(&deal_id, &uuid12).await {
            Ok(ids) if ids.is_empty() => {}
            Ok(ids) if ids.len() == 1 => {
                dry.has_note = true;
                let status = "already_has_note";
                let settle = !self.live()
                    || self
                        .append_done(
                            uuid,
                            &deal_id,
                            &link.dealname,
                            &ids[0],
                            &start_jst,
                            M3_MODEL,
                            status,
                        )
                        .await;
                return Some(Outcome {
                    settle,
                    success: true,
                    status: Some(status.into()),
                    dry: Some(dry),
                    ..Default::default()
                });
            }
            result => {
                let (status, reason) = match result {
                    Ok(_) => {
                        dry.has_note = true;
                        (NOTE_WRITE_REVIEW, "同じ録画の既存メモが複数")
                    }
                    Err(reason) => (NOTE_CHECK_WAIT, reason),
                };
                self.mark_queue(&item, status, reason).await;
                return Some(Outcome {
                    status: Some(status.into()),
                    note: reason.into(),
                    dry: Some(dry),
                    ..Default::default()
                });
            }
        }
        let Some(vtt) = vtt.filter(|_| vtt_chars >= 200) else {
            // 拾い直しで保留の取引が決まったときは、決まった取引を done に残す
            if !item.rescue || hold_relinkable(&self.done_status(uuid).await.unwrap_or_default()) {
                self.append_done(
                    uuid,
                    &deal_id,
                    &link.dealname,
                    "",
                    &start_jst,
                    M3_MODEL,
                    "no_vtt",
                )
                .await;
            }
            return Some(Outcome {
                settle: true,
                success: true,
                note: format!(
                    "VTT無し/短すぎ: {}",
                    topic.chars().take(30).collect::<String>()
                ),
                status: Some("no_vtt".into()),
                dry: Some(dry),
            });
        };
        let meta = Meta {
            topic: topic.clone(),
            start_jst: start_jst.clone(),
            duration_min: duration,
            participants: participants.clone(),
        };

        // 前段 (行列に前段の結果があれば使う)
        let mut s1 = serde_json::from_str::<Value>(&item.stage1)
            .ok()
            .filter(Value::is_object);
        if s1.is_none() {
            let (out, err) = self
                .call_m3(Stage::One, note::stage1_body(&meta, &vtt))
                .await;
            if err == AI_WAIT {
                return Some(self.wait_for_ai(&item, dry).await);
            }
            let skip = out.is_none() && note::ai_slow(&err);
            if skip {
                // 前段で切れる録画も、後段だけなら読めることが多い (2026-12-27 計測)
                self.log(format!(
                    "前段(読み解き)を飛ばして後段だけで読む: {} {err}",
                    topic.chars().take(30).collect::<String>()
                ))
                .await;
            }
            let Some(out) = out.or(skip.then_some(Value::Null)) else {
                // GAS は stage1_failed (+1) の後に extract_failed (+1) で上書きしていた。ここは stage1_failed だけにする
                self.mark_queue(&item, "stage1_failed", "読み解きに失敗")
                    .await;
                dry.model = M3_MODEL.into();
                return Some(Outcome {
                    settle: true,
                    success: false,
                    note: format!(
                        "前段(読み解き)に失敗: {} {err}",
                        topic.chars().take(30).collect::<String>()
                    ),
                    status: Some("stage1_failed".into()),
                    dry: Some(dry),
                });
            };
            if out.is_null() {
                // 読み解きは残さない (次に読むときは前段から試す)
            } else if self.live() {
                let r = item.row;
                let at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                let mut cells = vec![
                    (
                        a1(sheet::REC_QUEUE, &format!("J{r}:K{r}")),
                        vec![vec![json!(note::stage1_for_sheet(&out)), json!(at)]],
                    ),
                    (
                        a1(sheet::REC_QUEUE, &format!("N{r}")),
                        vec![vec![json!(M3_MODEL)]],
                    ),
                ];
                if !item.rescue {
                    cells.push((
                        a1(sheet::REC_QUEUE, &format!("F{r}:G{r}")),
                        vec![vec![json!("s1_done"), json!(0)]],
                    ));
                }
                let _ = self.sheet.update(cells).await;
            } else if let Some(q) = self.dry_queue.lock().await.get_mut(uuid) {
                q.stage1 = out.to_string();
            }
            s1 = Some(out);
        }
        let s1 = s1.unwrap_or(Value::Null);

        // 後段
        let body2 = note::stage2_body(&meta, &vtt, &s1);
        let (out, err) = self.call_m3(Stage::Two, body2.clone()).await;
        if err == AI_WAIT {
            return Some(self.wait_for_ai(&item, dry).await);
        }
        dry.model = M3_MODEL.into();
        let Some(mut out) = out.filter(Value::is_object) else {
            self.append_done(
                uuid,
                &deal_id,
                &link.dealname,
                "",
                &start_jst,
                M3_MODEL,
                "extract_failed",
            )
            .await;
            return Some(Outcome {
                settle: true,
                success: false,
                note: format!(
                    "後段(メモの読み取り)に失敗: {} {err}",
                    topic.chars().take(30).collect::<String>()
                ),
                status: None,
                dry: Some(dry),
            });
        };
        note::verify(&mut out, &vtt);
        let customer = self.customer_of(&deal_id, &link.dealname).await;
        // 件名・参加者・会社の名前の英字は、混ざりとみなさない
        let mut source = format!("{vtt}\n{topic}\n{customer}\n{}", link.dealname);
        for (name, _) in &participants {
            source.push('\n');
            source.push_str(name);
        }
        for name in self.redo_mixed(&mut out, &body2, &source).await {
            source.push('\n');
            source.push_str(&name);
        }
        out["customer_name"] = json!(customer);
        let ms = note::js_str(s1.get("main_speaker"));
        if !ms.is_empty() && note::find_foreign(&ms, &source).is_none() {
            host_name = ms;
        }
        let dropped = note::drop_foreign(&mut out, &source);
        if !dropped.is_empty() {
            self.log(format!(
                "日本語以外が混入した項目を外した: {} / {}",
                dropped.join("、"),
                if link.dealname.is_empty() {
                    &deal_id
                } else {
                    &link.dealname
                }
            ))
            .await;
        }
        let html = note::render_note_html(
            &NoteRow {
                uuid,
                start_jst: &start_jst,
                duration_min: duration,
                host_name: &host_name,
                vtt_chars,
            },
            out.as_object().unwrap_or(&Map::new()),
            &link.confidence,
            &link.reason,
            M3_MODEL,
            &dropped,
        );
        if !self.live() {
            dry.html = html;
            return Some(Outcome {
                settle: true,
                success: true,
                status: Some("ok(読むだけ)".into()),
                dry: Some(dry),
                ..Default::default()
            });
        }
        let ts = zoom::jst_to_utc(&start_jst)
            .unwrap_or_else(Utc::now)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let reservation = NoteReservation::new(uuid, &deal_id);
        let saved = self
            .publish_note(&item, &reservation, &link.dealname, &start_jst, &html, &ts)
            .await;
        if saved {
            *self.ok_count.lock().await += 1;
            self.fails.lock().await.remove(uuid);
            // 読むだけ (DEAL_NOTE_MODE が live でない) のときと、メモを保存できなかったときは残さない
            self.save_talk_share(
                uuid,
                &deal_id,
                &start_jst,
                raw_vtt.as_deref(),
                &participants,
                roster,
            )
            .await;
        }
        None
    }

    /// 商談で話した秒数を残す (D129)。メモを保存できた後に呼ぶので、残せなくてもメモはもうできている (ログに残すだけ)
    async fn save_talk_share(
        &self,
        uuid: &str,
        deal_id: &str,
        start_jst: &str,
        raw_vtt: Option<&str>,
        participants: &[(String, String)],
        roster: &Roster,
    ) {
        let (Some(audit), Some(raw)) = (&self.audit, raw_vtt) else {
            return;
        };
        // 名簿を読めなかった回 (名前が 1 件も無い) は、ログインせずに入った社員を先方に数えてしまうので残さない
        let staff: Vec<String> = roster
            .name
            .values()
            .filter(|n| !n.trim().is_empty())
            .cloned()
            .collect();
        if staff.is_empty() {
            tracing::info!("deal note: 社員の名簿が無いため、話した秒数を残しません");
            return;
        }
        let seconds = talk_share::measure(raw, participants, &staff);
        if seconds.total() == 0 {
            return;
        }
        let row = talk_share::TalkShareRow {
            recording: uuid.to_string(),
            deal_id: deal_id.to_string(),
            met_at: start_jst.to_string(),
            seconds,
        };
        match tokio::time::timeout(Duration::from_secs(10), talk_share::save(audit, &row)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(error = %e, "deal note: 話した秒数を残せませんでした"),
            Err(_) => tracing::warn!("deal note: 話した秒数を残せませんでした (時間切れ)"),
        }
    }

    /// GAS と同じ録画の印で照合する。一覧の全ページとすべての本文を確認してから結果を返す。
    async fn deal_note_ids(
        &self,
        deal_id: &str,
        uuid12: &str,
    ) -> Result<Vec<String>, &'static str> {
        const RELATIONS: &str = "HubSpot のメモ関連を確認できない";
        const BODIES: &str = "HubSpot のメモ本文を確認できない";
        if uuid12.is_empty() || numeric_id(deal_id).is_none() {
            return Err(RELATIONS);
        }
        let path = format!("/crm/v4/objects/deals/{deal_id}/associations/notes");
        let mut query = vec![("limit", "100".into())];
        let mut cursors = HashSet::new();
        let mut ids = HashSet::new();
        loop {
            let page = self
                .hs_read(false, &path, &query, None)
                .await
                .ok_or(RELATIONS)?;
            let results = page["results"].as_array().ok_or(RELATIONS)?;
            for row in results {
                let id = sheet_str(&row["toObjectId"]);
                ids.insert(numeric_id(&id).ok_or(RELATIONS)?.to_string());
            }
            let Some(next) = page.pointer("/paging/next") else {
                break;
            };
            let cursor = sheet_str(&next["after"]);
            if cursor.is_empty() || !cursors.insert(cursor.clone()) {
                return Err(RELATIONS);
            }
            query.truncate(1);
            query.push(("after", cursor));
        }
        let mut ids: Vec<_> = ids.into_iter().collect();
        ids.sort_unstable();
        let mut matching = Vec::new();
        for chunk in ids.chunks(100) {
            let body = json!({"properties": ["hs_note_body"], "inputs": chunk.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()});
            let page = self
                .hs_read(true, "/crm/v3/objects/notes/batch/read", &[], Some(&body))
                .await
                .ok_or(BODIES)?;
            if page["status"].as_str().is_some_and(|s| s != "COMPLETE")
                || page["numErrors"].as_u64().unwrap_or(0) != 0
                || page["errors"].as_array().is_some_and(|e| !e.is_empty())
            {
                return Err(BODIES);
            }
            let mut missing: HashSet<_> = chunk.iter().cloned().collect();
            for note in page["results"].as_array().ok_or(BODIES)? {
                let id = sheet_str(&note["id"]);
                if !missing.remove(&id) {
                    return Err(BODIES);
                }
                match note.pointer("/properties/hs_note_body") {
                    Some(Value::String(text)) if text.contains(uuid12) => matching.push(id),
                    Some(Value::String(_) | Value::Null) => {}
                    _ => return Err(BODIES),
                }
            }
            if !missing.is_empty() {
                return Err(BODIES);
            }
        }
        Ok(matching)
    }

    /// 予約を取った処理だけが送信する。応答不明の POST はここからも次の周回からも再送しない。
    async fn publish_note(
        &self,
        item: &QItem,
        reservation: &NoteReservation,
        dealname: &str,
        start_jst: &str,
        html: &str,
        ts: &str,
    ) -> bool {
        let deal_id = &reservation.deal_id;
        if let Err(error) = self.sheet.reserve_note(reservation).await {
            tracing::warn!(?error, uuid = %item.uuid, "deal note: 送信予約を取れない");
            self.mark_queue(item, NOTE_CHECK_WAIT, "送信予約を確認できない")
                .await;
            return false;
        }

        // 別プロセスが古い行列を読んでいた場合も、予約後に完了済みと既存メモを確かめる。
        let Ok(done) = self.sheet.read(sheet::DONE, 10).await else {
            self.defer_note(item, reservation, "done を読み直せない")
                .await;
            return false;
        };
        if done.iter().any(|r| {
            r[0] == item.uuid
                && (matches!(r[7].as_str(), "ok" | "already_has_note") || !r[3].is_empty())
        }) {
            if self.mark_queue(item, "already_done", "").await {
                self.release_note(reservation).await;
            }
            return false;
        }
        let uuid12: String = item.uuid.chars().take(12).collect();
        match self.deal_note_ids(deal_id, &uuid12).await {
            Ok(ids) if ids.is_empty() => {}
            Ok(ids) if ids.len() == 1 => {
                self.finish_note(
                    item,
                    reservation,
                    dealname,
                    start_jst,
                    &ids[0],
                    "already_has_note",
                )
                .await;
                return false;
            }
            Ok(_) => {
                self.review_note(item, reservation, "同じ録画の既存メモが複数")
                    .await;
                return false;
            }
            Err(reason) => {
                self.defer_note(item, reservation, reason).await;
                return false;
            }
        }
        if Utc::now()
            .timestamp()
            .saturating_sub(reservation.reserved_at)
            >= NOTE_RECHECK_SECS
        {
            self.defer_note(item, reservation, "送信前の再確認に時間がかかった")
                .await;
            return false;
        }
        if !self
            .mark_queue(
                item,
                NOTE_WRITE_PENDING,
                &format!("取引 {deal_id} のメモ送信を予約"),
            )
            .await
        {
            return false;
        }

        let response = self.hs.create_note(html, ts, deal_id).await;
        let reason = match response {
            Ok(r) if matches!(r.status, 200 | 201) => {
                let id = r
                    .body
                    .as_ref()
                    .map(|b| sheet_str(&b["id"]))
                    .unwrap_or_default();
                if numeric_id(&id).is_some() && self.note_is_associated(&id, deal_id).await {
                    return self
                        .finish_note(item, reservation, dealname, start_jst, &id, "ok")
                        .await;
                }
                if numeric_id(&id).is_some() {
                    format!("メモ作成後の取引への関連を確認できない (Note {id})")
                } else {
                    "メモ作成後の ID を確認できない".into()
                }
            }
            Ok(r) if r.status == 429 => {
                self.defer_note(item, reservation, "HubSpot HTTP 429。次の巡回で確認")
                    .await;
                return false;
            }
            Err(HubSpotError::Busy) => {
                self.defer_note(item, reservation, "HubSpot 混雑。次の巡回で確認")
                    .await;
                return false;
            }
            Ok(r) => format!("メモの作成結果を確認できない (HTTP {})", r.status),
            Err(_) => "メモの作成結果を確認できない (通信・応答)".to_string(),
        };
        self.mark_queue(
            item,
            NOTE_WRITE_PENDING,
            &format!("{reason} / 取引 {deal_id}"),
        )
        .await;
        false
    }

    async fn note_is_associated(&self, note_id: &str, deal_id: &str) -> bool {
        let path = format!("/crm/v3/objects/notes/{note_id}");
        self.hs_read(false, &path, &[("associations", "deals".into())], None)
            .await
            .is_some_and(|note| {
                sheet_str(&note["id"]) == note_id
                    && note
                        .pointer("/associations/deals/results")
                        .and_then(Value::as_array)
                        .is_some_and(|rows| rows.iter().any(|r| sheet_str(&r["id"]) == deal_id))
            })
    }

    async fn reconcile_note(&self, item: &QItem, reservation: &NoteReservation) {
        let uuid12: String = item.uuid.chars().take(12).collect();
        match self.deal_note_ids(&reservation.deal_id, &uuid12).await {
            Ok(ids) if ids.len() == 1 => {
                let dealname = self
                    .hs_read(
                        false,
                        &format!("/crm/v3/objects/deals/{}", reservation.deal_id),
                        &[("properties", "dealname".into())],
                        None,
                    )
                    .await
                    .map(|d| sheet_str(&d["properties"]["dealname"]))
                    .unwrap_or_default();
                if self
                    .finish_note(item, reservation, &dealname, &item.start_jst, &ids[0], "ok")
                    .await
                {
                    *self.ok_count.lock().await += 1;
                }
            }
            Ok(ids) => {
                let reason = if ids.is_empty() {
                    "送信予約後のメモを取引で確認できない"
                } else {
                    "同じ録画の既存メモが複数"
                };
                self.review_note(item, reservation, reason).await;
            }
            Err(reason) => {
                self.review_note(item, reservation, reason).await;
            }
        }
    }

    async fn finish_note(
        &self,
        item: &QItem,
        reservation: &NoteReservation,
        dealname: &str,
        start_jst: &str,
        note_id: &str,
        status: &str,
    ) -> bool {
        if !self
            .append_done(
                &item.uuid,
                &reservation.deal_id,
                dealname,
                note_id,
                start_jst,
                M3_MODEL,
                status,
            )
            .await
            || !self.mark_queue(item, status, "").await
        {
            return false;
        }
        self.release_note(reservation).await;
        true
    }

    async fn defer_note(&self, item: &QItem, reservation: &NoteReservation, reason: &str) {
        if self.mark_queue(item, NOTE_CHECK_WAIT, reason).await {
            self.release_note(reservation).await;
        }
    }

    async fn review_note(&self, item: &QItem, reservation: &NoteReservation, reason: &str) {
        let mut detail = format!("{reason} / 取引 {}", reservation.deal_id);
        if item.status == NOTE_WRITE_PENDING && !item.last_error.is_empty() {
            detail.push_str(" / 前回 ");
            detail.push_str(&item.last_error);
        }
        self.mark_queue(item, NOTE_WRITE_REVIEW, &detail).await;
        self.log(format!(
            "NOTE_REVIEW uuid={} deal={} {reason}",
            item.uuid, reservation.deal_id
        ))
        .await;
    }

    async fn release_note(&self, reservation: &NoteReservation) {
        if let Err(error) = self.sheet.release_note(reservation).await {
            tracing::warn!(?error, uuid = %reservation.uuid, "deal note: 送信予約を解除できない");
        }
    }

    // ─── 1 周 ─────────────────────────────

    /// 会議ID → 候補の取引。表を読めない・空のときは None (候補が無いこととは分ける)
    async fn load_zmap(&self) -> Option<HashMap<String, Vec<Cand>>> {
        let mut out = self.read_mapping_sheet().await?;
        if self.live() {
            return Some(out).filter(|z| !z.is_empty());
        }
        // 読むだけ: 本番と同じく状態シートの mapping (前の日に取った行も残る) を読み、
        // 今日取り直した行で (取引ID, 会議ID) ごとに上書きする (本番の ① の upsert と同じ結果)
        for (mid, fresh) in self.dry_zmap.lock().await.iter() {
            let list = out.entry(mid.clone()).or_default();
            for c in fresh {
                match list.iter_mut().find(|x| x.deal_id == c.deal_id) {
                    Some(x) => *x = c.clone(),
                    None => list.push(c.clone()),
                }
            }
        }
        Some(out).filter(|z| !z.is_empty())
    }

    async fn read_mapping_sheet(&self) -> Option<HashMap<String, Vec<Cand>>> {
        let mut out: HashMap<String, Vec<Cand>> = HashMap::new();
        let Ok(rows) = self.sheet.read(sheet::MAPPING, 11).await else {
            return None;
        };
        for r in rows {
            if r[4].is_empty() {
                continue;
            }
            out.entry(r[4].clone()).or_default().push(Cand {
                deal_id: r[0].clone(),
                dealname: r[1].clone(),
                meeting_date: r[2].clone(),
                pipeline: r[3].clone(),
                mail_persons: r[5]
                    .split(['、', ',', ' ', '\t', '\n'])
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect(),
                owner_id: r[8].clone(),
                dealstage: r[9].clone(),
                jikan: r[10].clone(),
            });
        }
        Some(out)
    }

    async fn load_done(&self) -> Result<(), String> {
        // 読んでいる間に、もう片方の流れが書いた行を古い内容で上書きしない
        let mut done = self.done.lock().await;
        let rows = self
            .sheet
            .read(sheet::DONE, 10)
            .await
            .map_err(|e| format!("done を読めない {e:?}"))?;
        let mut m = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            if r[0].is_empty() {
                continue;
            }
            m.insert(
                r[0].clone(),
                DoneRec {
                    row: i + 2,
                    status: r[7].clone(),
                    attempts: r[8].trim().parse().unwrap_or(0),
                    note_id: r[3].clone(),
                    deal_id: r[1].clone(),
                    dealname: r[2].clone(),
                    day: link::day_of(&r[4]).unwrap_or_default(),
                    by_hrhr: !r[9].is_empty() && r[9] == r[6],
                },
            );
        }
        *done = m;
        Ok(())
    }

    /// 行列から処理する録画を取り出す (`takeRecordingQueueGas_`)。(処理するもの, 未処理の数)
    async fn take_queue(
        &self,
        reservations: &HashMap<String, NoteReservation>,
    ) -> Result<(Vec<QItem>, usize, usize), String> {
        if !self.live() {
            let q = self.dry_queue.lock().await;
            let mut v: Vec<QItem> = q.values().cloned().collect();
            v.sort_by(|a, b| a.start_jst.cmp(&b.start_jst));
            let n = v.len();
            return Ok((v, n, 0));
        }
        let rows = self
            .sheet
            .read(sheet::REC_QUEUE, 11)
            .await
            .map_err(|e| format!("rec_queue を読めない {e:?}"))?;
        let (mut pend, mut relinks) = (Vec::new(), Vec::new());
        let mut seen = HashSet::new();
        let picked = self.picked_uuids().await;
        let mut stuck = Vec::new();
        for (i, r) in rows.iter().enumerate() {
            if r[0].is_empty() || !seen.insert(&r[0]) {
                continue;
            }
            let mut st = r[5].clone();
            // 管理画面で取引を選んだ保留は、再突合と同じに扱う (done が hold:中 のままでも済みにしない)
            if picked.contains(&r[0]) && hold_relinkable(&st) {
                st = "relink".into();
            }
            let at: i64 = r[6].trim().parse().unwrap_or(0);
            let pending = (st != NOTE_WRITE_REVIEW && reservations.contains_key(&r[0]))
                || st.is_empty()
                || matches!(
                    st.as_str(),
                    "s1_done" | "processing" | NOTE_CHECK_WAIT | NOTE_WRITE_PENDING
                )
                || (retriable(&st) && at < DONE_MAX_ATTEMPTS);
            let mut relink = st == "relink";
            if !pending && !relink {
                if !picked.contains(&r[0]) {
                    continue;
                }
                // 選ばれたが、もう処理に回らない行。理由を残して待ちを終える
                if rescue::has_note(&st)
                    || matches!(st.as_str(), "no_recording_files" | NOTE_WRITE_REVIEW)
                {
                    stuck.push((r[0].clone(), st));
                    continue;
                }
                // メモの無いまま終わっていた (読むだけの間に GAS が終えた など)。選んだとおりに処理する
                st = PICKED.into();
                relink = true;
            }
            let it = QItem {
                row: i + 2,
                uuid: r[0].clone(),
                meeting_id: r[1].clone(),
                start_jst: zoom::queue_time(&r[2]),
                host_email: r[3].clone(),
                topic: r[4].clone(),
                attempts: at,
                status: st,
                last_error: r[8].clone(),
                stage1: r[9].clone(),
                rescue: false,
            };
            if relink {
                relinks.push(it)
            } else {
                pend.push(it)
            }
        }
        pend.sort_by(|a, b| a.start_jst.cmp(&b.start_jst));
        relinks.sort_by(|a, b| a.start_jst.cmp(&b.start_jst));
        let (np, nr) = (pend.len(), relinks.len());
        pend.extend(relinks);
        for (uuid, st) in stuck {
            let as_picked = !rescue::has_note(&st);
            self.close_hold(&uuid, &holds::result_text(&st, true, as_picked))
                .await;
        }
        // 読むだけの間に見つけて、行列に入らないまま選ばれた録画を行列に足す (次の周回で処理する)
        let stamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let add: Vec<Vec<Value>> = self
            .holds
            .lock()
            .await
            .values()
            .filter(|h| picked.contains(&h.uuid) && !seen.contains(&h.uuid))
            .map(|h| {
                vec![
                    json!(h.uuid),
                    json!(h.meeting_id),
                    json!(h.start_jst),
                    json!(h.host_email),
                    json!(h.topic),
                    json!("relink"),
                    json!(0),
                    json!(stamp),
                    json!(""),
                ]
            })
            .collect();
        self.sheet
            .append(sheet::REC_QUEUE, add)
            .await
            .map_err(|e| format!("rec_queue に積めない {e:?}"))?;
        Ok((pend, np, nr))
    }

    // ─── 保留を人が選ぶ (タブ hrhr_hold_pick) ─────────────────────────────

    /// 取引を選ばれ、まだ反映していない録画
    async fn picked_uuids(&self) -> HashSet<String> {
        self.holds
            .lock()
            .await
            .values()
            .filter(|h| h.todo(self.live()))
            .map(|h| h.uuid.clone())
            .collect()
    }

    /// 周回の初めにタブを読み直す。「付けない」と、すでに決着した録画はここで済みにし、
    /// 読むだけのときは取引を選ばれた録画を行列に戻す (本番は take_queue が再突合として拾う)。
    /// 読めなければ Err (前に読めた内容は残す)
    async fn load_holds(&self, now: DateTime<Utc>) -> Result<(), String> {
        let mut rows = holds::read_rows(&self.sheet).await?;
        let expired: Vec<usize> = rows
            .iter_mut()
            .filter(|h| h.guests_expired(now))
            .map(|h| {
                h.guests.clear();
                h.row
            })
            .collect();
        if let Err(e) = holds::clear_guests(&self.sheet, &expired).await {
            tracing::warn!("deal note: {e}");
        }
        let known: HashSet<&str> = rows.iter().map(|h| h.uuid.as_str()).collect();
        let missed: Vec<HoldRow> = {
            let mut all = self.holds.lock().await;
            let old = std::mem::take(&mut *all);
            *all = rows.iter().map(|h| (h.uuid.clone(), h.clone())).collect();
            old.into_values()
                .filter(|h| h.row == 0 && !known.contains(h.uuid.as_str()))
                .collect()
        };
        // 前の周回でタブに足せなかった保留
        for h in missed {
            self.add_hold(h).await;
        }
        for h in rows.into_iter().filter(|h| h.applied_at.is_empty()) {
            if h.pick == holds::PICK_NONE {
                // 読むだけの間は確定させない (選び直せる)
                if self.live() {
                    self.close_hold(&h.uuid, "付けない (人が選んだ)").await;
                }
                continue;
            }
            if self.live() {
                // 前の周回・拾い直しで決着したのに、済みを書けていない行
                let done = self.done.lock().await.get(&h.uuid).cloned();
                let Some(d) = done.filter(|d| {
                    !d.status.is_empty()
                        && !hold_relinkable(&d.status)
                        && !holds::transient(&d.status)
                }) else {
                    continue;
                };
                // 選んだ取引と違う取引で先に決まっていたら、選んだとおりになったとは書かない
                let as_picked = h.picked() && d.deal_id == h.pick;
                // 選んだとおりに処理する前の記録で、メモが無ければ、選んだ取引で処理する
                if h.picked()
                    && !rescue::has_note(&d.status)
                    && (!as_picked || !h.dry_at.is_empty())
                {
                    continue;
                }
                self.close_hold(&h.uuid, &holds::result_text(&d.status, true, as_picked))
                    .await;
            } else if h.todo(false) {
                self.dry_done.lock().await.remove(&h.uuid);
                self.dry_queue
                    .lock()
                    .await
                    .entry(h.uuid.clone())
                    .or_insert_with(|| QItem {
                        row: 0,
                        uuid: h.uuid.clone(),
                        meeting_id: h.meeting_id.clone(),
                        start_jst: h.start_jst.clone(),
                        host_email: h.host_email.clone(),
                        topic: h.topic.clone(),
                        attempts: 0,
                        status: "relink".into(),
                        last_error: String::new(),
                        stage1: String::new(),
                        rescue: false,
                    });
            }
        }
        Ok(())
    }

    /// hold:中 にした録画をタブに足す (すでにあれば何もしない)
    async fn add_hold(&self, mut h: HoldRow) {
        if self.holds.lock().await.contains_key(&h.uuid) {
            return;
        }
        if h.held_at.is_empty() {
            h.held_at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        }
        match holds::append_row(&self.sheet, &h).await {
            Ok(row) => h.row = row.unwrap_or(0),
            // 行の番号が 0 のまま覚えておき、次にタブを読めた周回で足す
            Err(e) => tracing::warn!("deal note: {e}"),
        }
        self.holds.lock().await.insert(h.uuid.clone(), h);
    }

    /// タブの行に処理の結果を書く (本番は済みにする。読むだけのときは試した時刻だけ)
    async fn close_hold(&self, uuid: &str, text: &str) {
        let mut all = self.holds.lock().await;
        let Some(h) = all.get_mut(uuid).filter(|h| h.row > 0) else {
            return;
        };
        if let Err(e) = holds::mark_result(&self.sheet, h, self.live(), text).await {
            tracing::warn!("deal note: {e}");
        }
    }

    /// 処理を終えた録画がタブにあれば、反映した時刻と結果を書く。
    /// 選ばれた録画は一時的な失敗以外で、選ばれていない録画は保留以外の結果になったら (自動で結び付いた等) 済みにする
    async fn settle_hold(&self, uuid: &str, status: &str) {
        let Some(h) = self.holds.lock().await.get(uuid).cloned() else {
            return;
        };
        if !h.applied_at.is_empty() || h.row == 0 {
            return;
        }
        // 選んだ録画は拾い直しに回らないので、AI の読み取りの失敗はここで数えて打ち切る
        if h.picked() && matches!(status, "stage1_failed" | "extract_failed") {
            let n = h.ai_fails + 1;
            if let Err(e) = holds::save_ai_fails(&self.sheet, h.row, n).await {
                tracing::warn!("deal note: {e}");
            }
            if let Some(x) = self.holds.lock().await.get_mut(uuid) {
                x.ai_fails = n;
            }
            if n >= DONE_MAX_ATTEMPTS {
                self.close_hold(
                    uuid,
                    &format!("AI の読み取りに {n} 回失敗したため、メモを作れなかった"),
                )
                .await;
            }
            return;
        }
        if h.picked() && hold_relinkable(status) {
            if let Some(x) = self.holds.lock().await.get_mut(uuid) {
                if let Err(e) = holds::reopen(&self.sheet, x).await {
                    tracing::warn!("deal note: {e}");
                }
            }
            return;
        }
        if holds::transient(status)
            || hold_relinkable(status)
            // 本番は行列の回数まで取り直す。使い切ったら take_queue が済みにする
            || (self.live() && status == "no_recording_files")
        {
            return;
        }
        self.close_hold(uuid, &holds::result_text(status, self.live(), h.picked()))
            .await;
    }

    /// 1 件の処理の結果をタブに写す。結果が無いのは、本番でメモの送信まで進んだときと Zoom の処理待ち
    async fn settle_out(&self, uuid: &str, out: Option<&Outcome>) {
        let raw = match out {
            Some(o) => o
                .status
                .clone()
                .unwrap_or_else(|| if o.success { "ok" } else { "extract_failed" }.into()),
            None => match self.done_status(uuid).await {
                Some(st) if matches!(st.as_str(), "ok" | "already_has_note") => st,
                _ => return,
            },
        };
        self.settle_hold(uuid, &raw).await;
    }

    /// 管理画面に出す候補の表。再起動の直後や処理する録画が無い間も、選ぶ録画があれば 1 時間おきに読み直す
    async fn refresh_hold_cands(&self) {
        let open = self
            .holds
            .lock()
            .await
            .values()
            .any(|h| h.applied_at.is_empty());
        if open && self.hold_api.cands_stale().await {
            if let Some(zmap) = self.load_zmap().await {
                self.hold_api.set_zmap(&zmap).await;
            }
        }
    }

    /// 1 周。処理した件数を返す
    async fn process_once(&self, now: DateTime<Utc>, roster: &Roster) -> Result<usize, String> {
        let reservations = if self.live() {
            self.load_done().await?;
            self.sheet
                .note_reservations()
                .await
                .map_err(|e| format!("メモ送信予約を読めない {e:?}"))?
        } else {
            HashMap::new()
        };
        // ここから処理中の印を付けるまで、管理画面で選ぶのを待たせる (選んだ直後に自動で結び付けないため)
        let mut working = self.hold_api.working.lock().await;
        // done を読んだ後に読む (反映済みを書けなかった行を done の状態で直すため)
        let readable = match self.load_holds(now).await {
            Ok(()) => true,
            Err(e) => {
                self.log(format!("{e}。保留になったことの無い録画だけを処理する"))
                    .await;
                false
            }
        };
        self.refresh_hold_cands().await;
        let (items, np, nr) = self.take_queue(&reservations).await?;
        // 照会待ちは発見の周回に合わせる。直前に入った予約には送信側が書き戻す時間を置く。
        let items: Vec<QItem> = items
            .into_iter()
            .filter(|item| {
                if let Some(reservation) = reservations.get(&item.uuid) {
                    return now.timestamp().saturating_sub(reservation.reserved_at)
                        >= NOTE_RECHECK_SECS
                        && self.due_processing();
                }
                item.status != NOTE_WRITE_PENDING
                    && (!matches!(item.status.as_str(), "processing" | NOTE_CHECK_WAIT)
                        || self.due_processing())
            })
            .collect();
        let mut items = items;
        {
            // 人の選択が済んだ録画 (「付けない」も) は、二度と自動で結び付けない。送信の確認だけは続ける。
            // タブを読めない回は、人が選んだか分からない録画 (保留の一覧にある・処理の記録がある) を次に回す
            let holds = self.holds.lock().await;
            let done = self.done.lock().await;
            items.retain(|i| {
                reservations.contains_key(&i.uuid)
                    || match holds.get(&i.uuid) {
                        Some(h) => readable && (!h.picked() || h.todo(self.live())),
                        None => readable || !done.contains_key(&i.uuid),
                    }
            });
        }
        // 拾い直しがいま触っている録画は次の周回に回す
        {
            let mut waiting = self.ai_waiting.lock().await;
            if self.ai_resting().await {
                items.retain(|i| !waiting.contains(&i.uuid) || reservations.contains_key(&i.uuid));
            } else {
                waiting.clear();
            }
        }
        {
            let mut inflight = self.inflight.lock().await;
            items.retain(|i| !inflight.contains_key(&i.uuid));
            inflight.extend(items.iter().map(|i| (i.uuid.clone(), Default::default())));
        }
        working.extend(items.iter().map(|i| i.uuid.clone()));
        drop(working);
        if items.is_empty() {
            return Ok(0);
        }
        self.busy.store(true, Ordering::Relaxed);
        self.log(format!(
            "② 行列: 未処理 {np}件 / 再突合待ち {nr}件 / 最古 {} / 今回 {}件",
            items.first().map(|i| i.start_jst.as_str()).unwrap_or("-"),
            items.len()
        ))
        .await;
        self.beat(
            "runDealNoteProcess",
            "録画を処理",
            &format!("{}件", items.len()),
        )
        .await;
        let zmap = match self.load_zmap().await {
            Some(z) => {
                // 管理画面に出す候補を、周回が結び付けに使う表とそろえる
                self.hold_api.set_zmap(&z).await;
                z
            }
            None => {
                // 候補が無いと取り違えないよう、送信の確認だけをして、残りは次の周回でやり直す
                self.log("取引と会議IDの対応を読めない。次の周回でやり直す".into())
                    .await;
                let mut working = self.hold_api.working.lock().await;
                let mut inflight = self.inflight.lock().await;
                items.retain(|i| {
                    let keep = reservations.contains_key(&i.uuid);
                    if !keep {
                        inflight.remove(&i.uuid);
                        working.remove(&i.uuid);
                    }
                    keep
                });
                HashMap::new()
            }
        };
        let picks: HashMap<String, HoldRow> = self
            .holds
            .lock()
            .await
            .values()
            .filter(|h| h.waiting())
            .map(|h| (h.uuid.clone(), h.clone()))
            .collect();
        let n = items.len();
        let (recon, work): (Vec<QItem>, Vec<QItem>) = items
            .into_iter()
            .partition(|i| reservations.contains_key(&i.uuid));
        futures::stream::iter(recon)
            .for_each_concurrent(self.cfg.concurrency, |item| {
                let reservations = &reservations;
                async move {
                    if let Some(reservation) = reservations.get(&item.uuid) {
                        self.reconcile_note(&item, reservation).await;
                    }
                    self.inflight.lock().await.remove(&item.uuid);
                    self.hold_api.working.lock().await.remove(&item.uuid);
                }
            })
            .await;
        // 結び付けの前に今回の録画の詳細と参加者をまとめて取り、同じ日・同じ取引への重なりを解く
        let fetched: Vec<(QItem, Fetch)> = futures::stream::iter(work)
            .map(|item| async move {
                let f = self.fetch_meta(&item, now).await;
                (item, f)
            })
            .buffered(self.cfg.concurrency.max(1))
            .collect()
            .await;
        let mut links: Vec<Option<(String, LinkResult)>> = fetched
            .iter()
            .map(|(item, f)| match f {
                Ok(f) if f.kind == "社外商談" => Some((
                    link::day_of(&f.start_jst).unwrap_or_default(),
                    match picks.get(&item.uuid) {
                        Some(h) => holds::picked_link(&f.meeting_id, h, &zmap),
                        None => Self::link_for(f, &zmap),
                    },
                )),
                _ => None,
            })
            .collect();
        {
            let here: HashSet<&str> = fetched.iter().map(|(i, _)| i.uuid.as_str()).collect();
            // 拾い直しが処理中の (取引, 日) も「すでに付いた録画」に数える
            let mut inflight = self.inflight.lock().await;
            let mut existing: HashSet<(String, String)> = self
                .done
                .lock()
                .await
                .iter()
                .filter(|(u, d)| {
                    !here.contains(u.as_str())
                        && !d.deal_id.is_empty()
                        && !d.day.is_empty()
                        && !d.status.is_empty()
                        && !d.status.starts_with("hold:")
                })
                .map(|(_, d)| (d.deal_id.clone(), d.day.clone()))
                .collect();
            // 人が選んだ録画は、同じ日・同じ取引の重なりを解く対象から外し (選んだとおりにする)、
            // 自動で結び付ける録画がその取引に重ならないようにする
            let taken: Vec<(String, String)> = links
                .iter()
                .zip(fetched.iter())
                .filter(|(_, (item, _))| picks.contains_key(&item.uuid))
                .filter_map(|(l, _)| l.as_ref().filter(|(_, l)| l.linked()))
                .map(|(day, l)| (l.deal_id.clone(), day.clone()))
                .collect();
            let mut refs: Vec<(String, &mut LinkResult)> = links
                .iter_mut()
                .zip(fetched.iter())
                .filter(|(_, (item, _))| !picks.contains_key(&item.uuid))
                .filter_map(|(x, _)| x.as_mut().map(|(day, l)| (day.clone(), l)))
                .collect();
            existing.extend(inflight.values().filter(|(d, _)| !d.is_empty()).cloned());
            existing.extend(taken);
            link::resolve_same_day(&mut refs, &existing);
            for ((item, _), l) in fetched.iter().zip(&links) {
                if let Some((day, l)) = l.as_ref().filter(|(_, l)| l.linked()) {
                    inflight.insert(item.uuid.clone(), (l.deal_id.clone(), day.clone()));
                }
            }
        }
        let work: Vec<(QItem, Fetch, Option<LinkResult>)> = fetched
            .into_iter()
            .zip(links)
            .map(|((item, f), l)| (item, f, l.map(|(_, l)| l)))
            .collect();
        futures::stream::iter(work)
            .for_each_concurrent(self.cfg.concurrency, |(item, fetched, link)| {
                let zmap = &zmap;
                async move {
                    let uuid = item.uuid.clone();
                    let out = self
                        .process_item(item.clone(), fetched, link, zmap, roster)
                        .await;
                    self.inflight.lock().await.remove(&uuid);
                    // 結果を書き終えるまで、管理画面で選び直せないようにする
                    self.settle_out(&uuid, out.as_ref()).await;
                    self.hold_api.working.lock().await.remove(&uuid);
                    let Some(out) = out else {
                        // Zoom がまだ処理中など。読むだけのときは発見の周回まで待つ
                        if !self.live() {
                            if let Some(q) = self.dry_queue.lock().await.get_mut(&uuid) {
                                q.status = "processing".into();
                            }
                        }
                        return;
                    };
                    if self.live() {
                        if !out.settle {
                            return;
                        }
                        // 結果を行列に写す (`settleQueueResultGas_`)。前段の失敗は stage1_failed を書いてある
                        if out.status.as_deref() != Some("stage1_failed") {
                            let st = self.done_status(&uuid).await.unwrap_or_else(|| {
                                if out.success {
                                    "ok".into()
                                } else {
                                    "extract_failed".into()
                                }
                            });
                            self.mark_queue(&item, &st, &out.note).await;
                        }
                        if out.success {
                            *self.ok_count.lock().await += 1;
                            self.fails.lock().await.remove(&uuid);
                        }
                        if !out.note.is_empty() {
                            self.fails
                                .lock()
                                .await
                                .insert(uuid.clone(), out.note.clone());
                        }
                    } else if out.status.as_deref() != Some(AI_WAIT) {
                        self.write_dry(&item, &out).await;
                    }
                }
            })
            .await;
        self.busy.store(false, Ordering::Relaxed);
        self.log(format!("② 完了: {n}件を処理")).await;
        Ok(n)
    }

    fn due_processing(&self) -> bool {
        // 発見の直後の周回だけ processing の行も見る (呼び出し側で発見の直後に true にする)
        PROCESSING_TICK.load(std::sync::atomic::Ordering::Relaxed)
    }

    async fn write_dry(&self, item: &QItem, out: &Outcome) {
        let d = out.dry.clone().unwrap_or_default();
        let l = d.link.clone().unwrap_or_default();
        let status = out.status.clone().unwrap_or_else(|| {
            if out.success {
                "ok".into()
            } else {
                "extract_failed".into()
            }
        });
        let now = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let row = vec![
            json!(now),
            json!(item.uuid),
            json!(item.start_jst),
            json!(item.host_email),
            json!(item.topic),
            json!(d.kind),
            json!(status),
            json!(l.deal_id),
            json!(l.dealname),
            json!(l.confidence),
            json!(l.zoom_id_check),
            json!(l.reason),
            json!(l.candidates),
            json!(if d.has_note { "あり" } else { "" }),
            json!(d.vtt_chars),
            json!(d.model),
            json!(out.note),
            json!(d.html.chars().take(45000).collect::<String>()),
        ];
        if status == NOTE_CHECK_WAIT {
            if let Some(pending) = self.dry_queue.lock().await.get_mut(&item.uuid) {
                pending.status = status.clone();
            }
        }
        if let Err(e) = self.sheet.append(sheet::DRYRUN, vec![row]).await {
            tracing::warn!(error = ?e, "deal note: hrhr_dryrun に書けない");
            return;
        }
        // AI の読み取りに失敗したものは本番と同じ回数まで次の周回でもう一度。それ以外は済み
        let again = if matches!(status.as_str(), "stage1_failed" | "extract_failed") {
            let mut fails = self.dry_fails.lock().await;
            let n = fails.entry(item.uuid.clone()).or_insert(0);
            *n += 1;
            *n < DONE_MAX_ATTEMPTS
        } else {
            status == NOTE_CHECK_WAIT
        };
        if !again {
            self.dry_queue.lock().await.remove(&item.uuid);
            self.dry_done.lock().await.insert(item.uuid.clone());
        }
    }

    /// ⑤ 録画が無い商談 (`recordMissingRecordingsHs_`)。GAS は見つかった会議IDを渡していない (空) ので、
    /// 窓の中の取引を全部「録画なし」に upsert する。移すだけなので同じにする
    async fn record_missing(&self, now: DateTime<Utc>, zmap: &HashMap<String, Vec<Cand>>) {
        if !self.live() {
            return;
        }
        let min_day = zoom::jst_day(now, -RECENT_DAYS);
        let max_day = zoom::jst_day(now, 0);
        let Ok(rows) = self.sheet.read(sheet::NO_REC, 5).await else {
            return;
        };
        let mut idx: HashMap<String, usize> = HashMap::new();
        for (i, r) in rows.iter().enumerate() {
            idx.insert(format!("{}|{}", r[1], r[3]), i + 2);
        }
        let stamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let (mut ups, mut adds) = (Vec::new(), Vec::new());
        for (mid, deals) in zmap {
            for d in deals {
                if d.meeting_date.is_empty() {
                    continue;
                }
                let day: String = d.meeting_date.chars().take(10).collect();
                if day < min_day || day > max_day {
                    continue;
                }
                let row = vec![
                    json!(d.meeting_date),
                    json!(d.deal_id),
                    json!(d.dealname),
                    json!(mid),
                    json!(stamp),
                ];
                match idx.get(&format!("{}|{}", d.deal_id, mid)) {
                    Some(r) => ups.push((a1(sheet::NO_REC, &format!("A{r}:E{r}")), vec![row])),
                    None => adds.push(row),
                }
            }
        }
        for chunk in ups.chunks(300) {
            let _ = self.sheet.update(chunk.to_vec()).await;
        }
        let _ = self.sheet.append(sheet::NO_REC, adds).await;
    }

    async fn notify(&self, pending_after: usize, oldest: &str) {
        let mut lines: Vec<String> = self.fails.lock().await.drain().map(|(_, v)| v).collect();
        let ok = std::mem::take(&mut *self.ok_count.lock().await);
        if pending_after > BACKLOG_WARN {
            lines.push(format!("⚠️ 行列が {pending_after}件たまっています(最古 {oldest})。処理が追いついていません"));
        }
        self.log(format!(
            "② まとめ: 成功 {ok}件 / 手当て要 {}件 / 行列の残り {pending_after}件",
            lines.len()
        ))
        .await;
        if lines.is_empty() || !self.live() {
            return;
        }
        let Some(url) = &self.cfg.slack_webhook else {
            self.log(format!(
                "[slack] Webhook 未設定のため投稿しません: 商談後メモ: 手当てが要るもの {}件",
                lines.len()
            ))
            .await;
            return;
        };
        let head: Vec<String> = lines
            .iter()
            .take(10)
            .enumerate()
            .map(|(i, l)| format!("{}. {l}", i + 1))
            .collect();
        let mut text = format!(
            "商談後メモ: 手当てが要るもの\n書き込み成功 *{ok}件* / 手当てが要るもの *{}件*\n{}",
            lines.len(),
            head.join("\n")
        );
        if lines.len() > 10 {
            text += &format!("\n…ほか {}件", lines.len() - 10);
        }
        if let Err(e) = self
            .http
            .post(url)
            .json(&json!({"text": text}))
            .send()
            .await
        {
            self.log(format!("[slack] 投稿失敗: {}", e.without_url()))
                .await;
        }
    }
}

static PROCESSING_TICK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

static ZOOM_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:[a-z0-9-]+\.)?zoom\.us/(?:j|w|s)/(\d{9,12})").unwrap());
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap());
static ATENA_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[　\s]*((?:株式会社|有限会社|合同会社|医療法人|社会福祉法人|一般社団法人|協同組合).{0,20}?)?[　\s]*([^\s　]{1,12})(様|御中)").unwrap()
});

/// メール本文から Zoom 会議IDを全部取る (500 件まで)
pub fn find_zoom_ids(blob: &str) -> Vec<String> {
    ZOOM_ID_RE
        .captures_iter(blob)
        .take(500)
        .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
        .collect()
}

/// JS の `slice(0, n)` (UTF-16 で n 個)
fn js_slice(s: &str, n: usize) -> String {
    let mut out = String::new();
    let mut count = 0;
    for c in s.chars() {
        count += c.len_utf16();
        if count > n {
            break;
        }
        out.push(c);
    }
    out
}

/// JSON の値をシートの文字列に (数値の ID も文字列にする)
fn sheet_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn numeric_id(value: &str) -> Option<&str> {
    (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())).then_some(value)
}

fn jst_now_hour(now: DateTime<Utc>) -> u32 {
    use chrono::Timelike;
    (now + chrono::Duration::hours(9)).hour()
}

pub fn spawn_worker(state: Arc<AppState>) {
    let cfg = match Config::from_env() {
        Ok(Some(c)) => c,
        Ok(None) => return,
        Err(e) => {
            tracing::warn!("deal note: 設定が足りないため起動しません: {e}");
            return;
        }
    };
    let Some(hs) = state.crm_hubspot() else {
        tracing::warn!("deal note: HubSpot が未接続のため起動しません");
        return;
    };
    let Some(zoom) = Zoom::from_env() else {
        tracing::warn!("deal note: ZOOM_ACCOUNT_ID / ZOOM_CLIENT_ID / ZOOM_CLIENT_SECRET が未設定のため起動しません");
        return;
    };
    let Some(minimax_key) = std::env::var("MINIMAX_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        tracing::warn!("deal note: MINIMAX_API_KEY が未設定のため起動しません");
        return;
    };
    let Some(sa) = GoogleSa::from_env_var("DEAL_NOTE_SA_KEY_B64")
        .or_else(|| GoogleSa::from_env_var("GOOGLE_SA_KEY_B64"))
    else {
        tracing::warn!(
            "deal note: DEAL_NOTE_SA_KEY_B64 (または GOOGLE_SA_KEY_B64) が未設定のため起動しません"
        );
        return;
    };
    let Ok(http) = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .build()
    else {
        return;
    };
    let sheet = Arc::new(Sheet::new(sa, cfg.spreadsheet_id.clone()));
    let hold_api = HoldApi::install(sheet.clone(), cfg.mode == Mode::Live);
    let ctx = Arc::new(Ctx {
        sheet,
        holds: Mutex::new(HashMap::new()),
        hold_api,
        zoom,
        hs: hs.background(),
        http,
        minimax_key,
        done: Mutex::new(HashMap::new()),
        logs: Mutex::new(Vec::new()),
        fails: Mutex::new(HashMap::new()),
        ok_count: Mutex::new(0),
        dry_queue: Mutex::new(HashMap::new()),
        dry_done: Mutex::new(HashSet::new()),
        dry_zmap: Mutex::new(HashMap::new()),
        dry_fails: Mutex::new(HashMap::new()),
        ai_rest: Mutex::new(None),
        ai_waiting: Mutex::new(HashSet::new()),
        inflight: Mutex::new(HashMap::new()),
        busy: AtomicBool::new(false),
        audit: state.audit.clone(),
        cfg,
    });
    tracing::info!(
        mode = ?ctx.cfg.mode,
        concurrency = ctx.cfg.concurrency,
        sheet_account = %ctx.sheet.client_email(),
        "deal note worker started (状態シートにこのアドレスを編集者で共有する)"
    );
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(120)).await;
        run(ctx).await;
    });
}

async fn run(ctx: Arc<Ctx>) {
    // シートの準備
    let mut defs = sheet::defs();
    if !ctx.live() {
        defs = vec![(sheet::DRYRUN, sheet::DRYRUN_HEADERS.to_vec())];
    }
    // 保留を人が選ぶタブ (HR_HR だけが使う。読むだけのときも使う)
    defs.push((holds::TAB, holds::HEADERS.to_vec()));
    defs.push((sheet::RESCUE, sheet::RESCUE_HEADERS.to_vec()));
    // 一時的な失敗で止まらないよう、開けるまで間を空けてやり直す (`bg_retry`)。
    // 共有の設定の誤りなどで直らないときは、5 回目から error のログが出続ける
    crate::bg_retry::until_ok("deal_note.sheet_ensure", || async {
        ctx.sheet.ensure(&defs).await.map_err(|e| {
            format!("{e:?} (状態シートを開けない。サービスアカウントを編集者で共有しているか)")
        })
    })
    .await;
    // 読むだけ: 前に出した録画は飛ばす
    if !ctx.live() {
        if let Ok(rows) = ctx.sheet.read(sheet::DRYRUN, 17).await {
            let mut d = ctx.dry_done.lock().await;
            let mut fails = ctx.dry_fails.lock().await;
            for r in rows {
                if r[1].is_empty() || r[6] == NOTE_CHECK_WAIT {
                    continue;
                }
                if matches!(r[6].as_str(), "stage1_failed" | "extract_failed") {
                    if dry_limited(&r[16]) {
                        continue;
                    }
                    let n = fails.entry(r[1].clone()).or_insert(0);
                    *n += 1;
                    if *n < DONE_MAX_ATTEMPTS {
                        continue;
                    }
                }
                d.insert(r[1].clone());
            }
        }
    }
    tokio::spawn(rescue::run(ctx.clone()));
    let mut last_mapping_day: Option<String> = if ctx.live() {
        mapping_done_today(&ctx).await
    } else {
        None
    };
    let mut next_discover = Instant::now();
    let mut next_notify = Instant::now() + ctx.cfg.notify_every;
    loop {
        let now = Utc::now();
        let today = zoom::jst_day(now, 0);
        // ① 毎朝 7 時に 1 回 (読むだけのときは起動直後にも作る)
        let need_map = last_mapping_day.as_deref() != Some(today.as_str())
            && (jst_now_hour(now) >= 7 || (!ctx.live() && last_mapping_day.is_none()));
        if need_map {
            match ctx.run_mapping(now).await {
                Ok(()) => last_mapping_day = Some(today.clone()),
                Err(e) => ctx.log(format!("① 失敗: {e}")).await,
            }
            ctx.flush_logs().await;
        }
        let roster = ctx.roster().await;
        let discovered = Instant::now() >= next_discover;
        if discovered {
            next_discover = Instant::now() + ctx.cfg.discover_every;
            if let Err(e) = ctx.discover(now, &roster).await {
                ctx.log(format!("② 発見に失敗: {e}")).await;
            }
        }
        PROCESSING_TICK.store(discovered, std::sync::atomic::Ordering::Relaxed);
        let processed = match ctx.process_once(now, &roster).await {
            Ok(n) => n,
            Err(e) => {
                ctx.log(format!("② 失敗: {e}")).await;
                0
            }
        };
        if discovered {
            let zmap = ctx.load_zmap().await.unwrap_or_default();
            ctx.record_missing(now, &zmap).await;
        }
        if Instant::now() >= next_notify {
            next_notify = Instant::now() + ctx.cfg.notify_every;
            let (pending, oldest) = match ctx.take_queue(&HashMap::new()).await {
                Ok((v, np, _)) => (
                    np,
                    v.first().map(|i| i.start_jst.clone()).unwrap_or("-".into()),
                ),
                Err(_) => (0, "-".into()),
            };
            ctx.notify(pending, &oldest).await;
        }
        ctx.beat("runDealNoteProcess", "終了", &format!("{processed}件"))
            .await;
        ctx.flush_logs().await;
        if processed == 0 {
            tokio::time::sleep(ctx.cfg.idle).await;
        }
    }
}

/// queue シートが全部 done で、最後の checked_at が今日 (JST) なら、今日の ① は済んでいる
async fn mapping_done_today(ctx: &Ctx) -> Option<String> {
    let rows = ctx.sheet.read(sheet::QUEUE, 9).await.ok()?;
    if rows.is_empty() || rows.iter().any(|r| !r[0].is_empty() && r[4] != "done") {
        return None;
    }
    let last = rows.iter().map(|r| r[5].clone()).max()?;
    let d = DateTime::parse_from_rfc3339(&last)
        .ok()?
        .with_timezone(&Utc);
    Some(zoom::jst_day(d, 0))
}
