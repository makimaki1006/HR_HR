//! 録画と会議の案内の受け渡しを取り込む（RL40）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL40-meeting-handoff-import.md`
//! 受け渡しの形: `docs/rikurozi_ops/data-request.md` 7 章
//!
//! 読むのは手元の受け渡しのディレクトリだけ（外部サービスにはつながらない）。
//! 書く先は RL07 の表（`ops_meeting_recordings`・`ops_meeting_participants`・`ops_meeting_segments`・
//! `ops_meeting_invitations`）と、台帳 `ops_meeting_handoff_imports`。結び付け（`link-recordings`）は流さない。
//!
//! - 1 回の取り込みは 1 トランザクション。ファイルを全部読んで検査してから書く。1 行でも形が違えば何も書かない。
//! - エラーに入力の中身（件名・参加者名・宛名）は出さない。出すのはファイル名・何件目・理由だけ。
//! - 件名・参加者名・宛名・取引名は結び付けにだけ使い、ここから書き出しはしない（RL07 と同じ）。
//!   取引名は `ops_meeting_deal_names` に置き、RL07 の `link.rs` が `ops_deals.name` の代わりに読む。

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

use super::db::sqlite_reason;
use super::time;

/// 受け渡しの形の版（`manifest.json` の `format`）。
pub const FORMAT: i64 = 1;
/// 録画の受け渡しの `manifest.json` の `kind`。
pub const KIND_RECORDINGS: &str = "zoom_meetings";
/// 案内の受け渡しの `manifest.json` の `kind`。
pub const KIND_INVITATIONS: &str = "hubspot_invitations";
/// 台帳の source。
const SOURCE_RECORDINGS: &str = "zoom_meeting";
const SOURCE_INVITATIONS: &str = "hubspot_invitation";
/// `ops_meeting_invitations.source`（メールから作った案内 / HubSpot の会議）。
pub const INVITATION_SOURCE_EMAIL: &str = "hubspot_email";
pub const INVITATION_SOURCE_MEETING: &str = "hubspot_meeting";
/// 宛名をつなぐ区切り（RL07 の `recipient_names` と同じ）。
const RECIPIENT_SEP: &str = "、";

const MANIFEST_FILE: &str = "manifest.json";

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 取り込みの結果（件数だけ）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportSummary {
    /// 新しく入れた録画。
    pub recordings_new: i64,
    /// 前からあって値を入れ直した録画。
    pub recordings_updated: i64,
    /// 今回入れた参加者の行（参加者を入れ直した録画の分だけ）。
    pub participants: i64,
    /// 主催者がメンバーに結び付かなかった録画。
    pub hosts_unmapped: i64,
    /// 書いた案内の行（新しい行と、入れ直した行）。
    pub invitations: i64,
    /// 取引が DB に無くて入れなかった案内の行。
    pub invitations_missing_deal: i64,
    /// 時刻が読めず、日本時間の 0 時にした案内の回（メールから作ったもの）。案内の行を入れた取引の回だけ数える
    /// （DB に無い取引・会議 ID の無い取引の回は数えない。RL40b）。
    pub occurrences_without_time: i64,
    /// 書いた取引名（結び付けの判定にだけ使う。取引が DB に無いものは数えない）。
    pub deal_names: i64,
    /// 台帳にあって取り込まなかった受け渡し（`zoom_meeting` / `hubspot_invitation`）。
    pub skipped: Vec<&'static str>,
}

/// 受け渡しを取り込む。`recordings_dir`・`invitations_dir` の少なくとも一方が要る。
///
/// - 台帳に同じ受け渡し（期間・`fetched_at`・`manifest.json` の SHA-256 が同じ）があれば、その受け渡しは飛ばす。
/// - 期間と `fetched_at` が同じで SHA-256 だけ違えばエラー（何も書かない）。
pub fn import_meetings(
    conn: &mut Connection,
    recordings_dir: Option<&Path>,
    invitations_dir: Option<&Path>,
    now: &str,
) -> Result<ImportSummary> {
    time::parse_utc(now)?;
    if recordings_dir.is_none() && invitations_dir.is_none() {
        bail!("--recordings か --invitations のどちらか（または両方）を指定してください");
    }

    // 先に全部読んで検査する（書く前に止める）。
    let recordings = match recordings_dir {
        Some(dir) => Some(read_recordings_handoff(dir)?),
        None => None,
    };
    let invitations = match invitations_dir {
        Some(dir) => Some(read_invitations_handoff(dir)?),
        None => None,
    };

    let mut summary = ImportSummary::default();
    let tx = conn.transaction()?;
    if let Some(handoff) = recordings {
        if ledger_imported(&tx, SOURCE_RECORDINGS, &handoff.manifest)? {
            summary.skipped.push(SOURCE_RECORDINGS);
        } else {
            write_recordings(&tx, &handoff.rows, &mut summary)?;
            write_ledger(&tx, SOURCE_RECORDINGS, &handoff.manifest, now)?;
        }
    }
    if let Some(handoff) = invitations {
        if ledger_imported(&tx, SOURCE_INVITATIONS, &handoff.manifest)? {
            summary.skipped.push(SOURCE_INVITATIONS);
        } else {
            write_invitations(&tx, &handoff, &mut summary)?;
            write_ledger(&tx, SOURCE_INVITATIONS, &handoff.manifest, now)?;
        }
    }
    tx.commit()?;
    Ok(summary)
}

// ---------------------------------------------------------------------------
// 受け渡しの読み取り（DB を使わない）
// ---------------------------------------------------------------------------

/// `manifest.json` の中身。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub since: String,
    pub until: String,
    pub fetched_at: String,
    pub sha256: String,
    pub counts: Map<String, Value>,
}

/// 録画 1 本（検査を通ったもの）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordingIn {
    pub uuid: String,
    pub meeting_id: String,
    pub host_id: Option<String>,
    pub host_hubspot_owner_id: Option<String>,
    pub topic: Option<String>,
    /// UTC の `YYYY-MM-DDTHH:MM:SSZ`。
    pub start_at: String,
    pub start_date: String,
    pub duration_sec: Option<i64>,
    pub participants_fetched: bool,
    /// (表示名, 社内か)。参加者を取れていなければ空。
    pub participants: Vec<(Option<String>, bool)>,
}

/// 案内の 1 行（`ops_meeting_invitations` に書く形。取引はまだ HubSpot の ID）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitationRow {
    pub hubspot_deal_id: String,
    pub zoom_meeting_id: String,
    pub occurrence_key: String,
    pub scheduled_at: String,
    pub scheduled_date: String,
    /// 予定の時刻が分かるか。メールの案内で時刻が読めない回は false（`scheduled_at` の 0 時は仮の値。RL40c）。
    pub scheduled_time_known: bool,
    pub recipient_names: Option<String>,
    pub sent_at: Option<String>,
    pub source_updated_at: Option<String>,
    pub source: &'static str,
    pub source_key: String,
}

struct RecordingsHandoff {
    manifest: Manifest,
    rows: Vec<RecordingIn>,
}

/// 案内の受け渡し（読んで組み立てたもの）。
pub struct InvitationsHandoff {
    pub manifest: Manifest,
    pub rows: Vec<InvitationRow>,
    /// (HubSpot の取引 ID, 取引名)。🔒 結び付けの判定にだけ使う。
    pub deal_names: Vec<(String, String)>,
    /// (HubSpot の取引 ID, 時刻が読めず 0 時にした回の数)。案内の行ができる取引（`rooms` がある取引）だけ。
    /// 取り込みでは、DB にある取引の分だけを `occurrences_without_time` に足す（RL40b）。
    pub without_time_by_deal: Vec<(String, i64)>,
}

fn read_recordings_handoff(dir: &Path) -> Result<RecordingsHandoff> {
    let manifest = read_manifest(dir, KIND_RECORDINGS)?;
    let mut rows = Vec::new();
    for (file, value) in read_data_files(dir, "recordings-")? {
        let list = value
            .get("recordings")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("{file} の形が違います（recordings がありません）"))?;
        for (index, item) in list.iter().enumerate() {
            let row = parse_recording(item)
                .map_err(|reason| anyhow!("{file} の {} 件目: {reason}", index + 1))?;
            rows.push(row);
        }
    }
    check_count(&manifest, "recordings", rows.len())?;
    let participants: usize = rows.iter().map(|row| row.participants.len()).sum();
    check_count(&manifest, "participants", participants)?;
    // 同じ録画が 2 つのファイルに出たら、後のファイルのものを使う（ページの境目の重なり）。
    let mut by_uuid: BTreeMap<String, RecordingIn> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for row in rows {
        if !by_uuid.contains_key(&row.uuid) {
            order.push(row.uuid.clone());
        }
        by_uuid.insert(row.uuid.clone(), row);
    }
    let rows = order
        .into_iter()
        .filter_map(|uuid| by_uuid.remove(&uuid))
        .collect();
    Ok(RecordingsHandoff { manifest, rows })
}

/// 案内の受け渡しを読み、`ops_meeting_invitations` に書く行を組み立てる。
pub fn read_invitations_handoff(dir: &Path) -> Result<InvitationsHandoff> {
    let manifest = read_manifest(dir, KIND_INVITATIONS)?;
    let mut deals: BTreeMap<String, DealIn> = BTreeMap::new();
    let mut deal_count = 0usize;
    for (file, value) in read_data_files(dir, "invitations-")? {
        let list = value
            .get("deals")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("{file} の形が違います（deals がありません）"))?;
        for (index, item) in list.iter().enumerate() {
            let deal = parse_deal(item)
                .map_err(|reason| anyhow!("{file} の {} 件目: {reason}", index + 1))?;
            deal_count += 1;
            // 同じ取引が 2 つのファイルに出たら、後のファイルのものを使う。
            deals.insert(deal.deal_id.clone(), deal);
        }
    }
    let mut meetings: BTreeMap<String, MeetingIn> = BTreeMap::new();
    let mut meeting_count = 0usize;
    for (file, value) in read_data_files(dir, "meetings-")? {
        let list = value
            .get("meetings")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("{file} の形が違います（meetings がありません）"))?;
        for (index, item) in list.iter().enumerate() {
            let meeting = parse_meeting(item)
                .map_err(|reason| anyhow!("{file} の {} 件目: {reason}", index + 1))?;
            meeting_count += 1;
            meetings.insert(meeting.id.clone(), meeting);
        }
    }
    check_count(&manifest, "deals", deal_count)?;
    check_count(&manifest, "meetings", meeting_count)?;

    let mut rows = Vec::new();
    let mut without_time_by_deal = Vec::new();
    let deal_names = deals
        .values()
        .filter_map(|deal| {
            deal.deal_name
                .clone()
                .map(|name| (deal.deal_id.clone(), name))
        })
        .collect();
    for deal in deals.values() {
        let (deal_rows, without_time) = email_invitations(deal);
        rows.extend(deal_rows);
        if without_time > 0 {
            without_time_by_deal.push((deal.deal_id.clone(), without_time));
        }
    }
    for meeting in meetings.values() {
        rows.extend(meeting_invitations(meeting));
    }
    Ok(InvitationsHandoff {
        manifest,
        rows,
        deal_names,
        without_time_by_deal,
    })
}

/// `manifest.json` を読んで検査する（`format`・`kind`・期間・`fetched_at`・`counts`）。
fn read_manifest(dir: &Path, kind: &str) -> Result<Manifest> {
    let bytes = std::fs::read(dir.join(MANIFEST_FILE)).map_err(|_| {
        anyhow!("{MANIFEST_FILE} がありません（途中で止まった受け渡しは取り込みません）")
    })?;
    let sha256: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow!("{MANIFEST_FILE} を JSON として読めません"))?;
    let object = value
        .as_object()
        .ok_or_else(|| anyhow!("{MANIFEST_FILE} の形が違います"))?;
    if object.get("format").and_then(Value::as_i64) != Some(FORMAT) {
        bail!("{MANIFEST_FILE} の format が {FORMAT} ではありません");
    }
    if object.get("kind").and_then(Value::as_str) != Some(kind) {
        bail!("{MANIFEST_FILE} の kind が {kind} ではありません（ディレクトリの取り違え）");
    }
    let date = |key: &str| -> Result<String> {
        let text = object
            .get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("{MANIFEST_FILE} の {key} がありません"))?;
        NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .ok()
            .filter(|_| text.len() == 10)
            .ok_or_else(|| anyhow!("{MANIFEST_FILE} の {key} の形が違います（YYYY-MM-DD）"))?;
        Ok(text.to_string())
    };
    let since = date("since")?;
    let until = date("until")?;
    if since > until {
        bail!("{MANIFEST_FILE} の期間が逆です（since <= until）");
    }
    let fetched_at = object
        .get("fetched_at")
        .and_then(Value::as_str)
        .filter(|text| DateTime::parse_from_rfc3339(text).is_ok())
        .ok_or_else(|| anyhow!("{MANIFEST_FILE} の fetched_at の形が違います（UTC の ISO 8601）"))?
        .to_string();
    let counts = object
        .get("counts")
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| anyhow!("{MANIFEST_FILE} の counts がありません"))?;
    Ok(Manifest {
        since,
        until,
        fetched_at,
        sha256,
        counts,
    })
}

/// `manifest.json` の `counts.<key>` と数が合うか。合わなければエラー（途中で切れたファイルを取り込まない）。
fn check_count(manifest: &Manifest, key: &str, actual: usize) -> Result<()> {
    let expected = manifest
        .counts
        .get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| anyhow!("{MANIFEST_FILE} の counts.{key} がありません"))?;
    if expected != actual as i64 {
        bail!("{MANIFEST_FILE} の counts.{key} とファイルの中身の数が合いません");
    }
    Ok(())
}

/// `prefix` で始まり `.json` で終わるファイルを名前の順に読む。
fn read_data_files(dir: &Path, prefix: &str) -> Result<Vec<(String, Value)>> {
    let entries =
        std::fs::read_dir(dir).map_err(|_| anyhow!("受け渡しのディレクトリを開けません"))?;
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.starts_with(prefix) && name.ends_with(".json"))
        .collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let bytes = std::fs::read(dir.join(&name)).map_err(|_| anyhow!("{name} を開けません"))?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow!("{name} を JSON として読めません"))?;
        out.push((name, value));
    }
    Ok(out)
}

// ---- 録画 ----

/// 録画 1 本を検査する。理由は中身を含まない短い文。
pub fn parse_recording(value: &Value) -> std::result::Result<RecordingIn, String> {
    let object = value.as_object().ok_or("形が違います")?;
    let uuid = required_text(object, "uuid")?;
    let meeting_id = meeting_id_of(object.get("meeting_id")).ok_or("meeting_id の形が違います")?;
    let host_id = optional_text(object, "host_id")?;
    let host_hubspot_owner_id = optional_id(object, "host_hubspot_owner_id")?;
    let topic = optional_text(object, "topic")?;
    let start_at = object
        .get("start_time")
        .and_then(Value::as_str)
        .and_then(utc_seconds)
        .ok_or("start_time の形が違います")?;
    let start_date = time::jst_date(&start_at).map_err(|_| "start_time の形が違います")?;
    let duration_sec = match object.get("duration") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let minutes = value
                .as_i64()
                .filter(|minutes| *minutes >= 0)
                .ok_or("duration の形が違います（0 以上の整数の分）")?;
            Some(minutes * 60)
        }
    };
    let participants_fetched = match object.get("participants_status").and_then(Value::as_str) {
        Some("fetched") => true,
        Some("not_fetched") => false,
        _ => return Err("participants_status が fetched / not_fetched ではありません".into()),
    };
    let list = match object.get("participants") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => list.clone(),
        Some(_) => return Err("participants の形が違います".into()),
    };
    if !participants_fetched && !list.is_empty() {
        return Err("not_fetched なのに participants があります".into());
    }
    let mut participants = Vec::new();
    for item in &list {
        let person = item.as_object().ok_or("参加者の形が違います")?;
        let name = optional_text(person, "name")?;
        let internal = person
            .get("internal")
            .and_then(Value::as_bool)
            .ok_or("参加者の internal が true / false ではありません")?;
        participants.push((name, internal));
    }
    Ok(RecordingIn {
        uuid,
        meeting_id,
        host_id,
        host_hubspot_owner_id,
        topic,
        start_at,
        start_date,
        duration_sec,
        participants_fetched,
        participants,
    })
}

// ---- 案内（メールから作るもの） ----

/// 取引 1 件の、案内の元（会議 ID の入ったメールと、商談日・時刻の履歴）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DealIn {
    pub deal_id: String,
    /// 取引名（🔒）。結び付けの判定にだけ使う（2026-12-21 オーナー決定）。
    pub deal_name: Option<String>,
    /// (会議 ID, 最後にその会議 ID を含むメールの時刻)。
    pub rooms: Vec<(String, Option<String>)>,
    pub recipients: Vec<String>,
    /// (値 YYYY-MM-DD か空, 変わった時刻 UTC)。
    pub schedule: Vec<(String, String)>,
    /// (値, 変わった時刻 UTC)。
    pub jikan: Vec<(String, String)>,
}

pub fn parse_deal(value: &Value) -> std::result::Result<DealIn, String> {
    let object = value.as_object().ok_or("形が違います")?;
    let deal_id = optional_id(object, "deal_id")?.ok_or("deal_id がありません")?;
    // 取引名は結び付けの判定にだけ使う（2026-12-21 オーナー決定。書き出し・ログには出さない）。
    let deal_name = optional_text(object, "deal_name")?
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    let mut rooms = Vec::new();
    for item in array_of(object, "rooms")? {
        let room = item.as_object().ok_or("rooms の形が違います")?;
        let meeting_id =
            meeting_id_of(room.get("meeting_id")).ok_or("rooms の meeting_id の形が違います")?;
        let last = match room.get("last_email_at") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_str()
                    .and_then(utc_seconds)
                    .ok_or("rooms の last_email_at の形が違います")?,
            ),
        };
        rooms.push((meeting_id, last));
    }
    let mut recipients = Vec::new();
    for item in array_of(object, "recipients")? {
        let name = item.as_str().ok_or("recipients の形が違います")?.trim();
        if !name.is_empty() && !recipients.iter().any(|seen: &String| seen == name) {
            recipients.push(name.to_string());
        }
    }
    let history =
        |key: &str, date_only: bool| -> std::result::Result<Vec<(String, String)>, String> {
            let mut out = Vec::new();
            for item in array_of(object, key)? {
                let entry = item.as_object().ok_or(format!("{key} の形が違います"))?;
                let value = match entry.get("value") {
                    None | Some(Value::Null) => String::new(),
                    Some(value) => value
                        .as_str()
                        .ok_or(format!("{key} の value の形が違います"))?
                        .trim()
                        .to_string(),
                };
                if date_only && !value.is_empty() && parse_ymd(&value).is_none() {
                    return Err(format!("{key} の value の形が違います（YYYY-MM-DD か空）"));
                }
                let at = entry
                    .get("at")
                    .and_then(Value::as_str)
                    .and_then(utc_seconds)
                    .ok_or(format!("{key} の at の形が違います"))?;
                out.push((value, at));
            }
            Ok(out)
        };
    let schedule = history("schedule", true)?;
    let jikan = history("jikan", false)?;
    Ok(DealIn {
        deal_id,
        deal_name,
        rooms,
        recipients,
        schedule,
        jikan,
    })
}

/// 商談日の履歴から会議の **回** を作る（設計役の案、オーナー未合意）。
///
/// - 回 ＝ 商談日の履歴の値（空でないもの）ごと。同じ日付が何度も出たら、いちばん後の記録を使う。
/// - 回の時刻 ＝ その日付が有効だった間の最後の時刻の値（その日付の次の値に変わった時点より前に入った
///   いちばん新しい時刻の記録。今の値ならいちばん新しい時刻の記録）。読めなければ日本時間の 0 時（数を返す）。
///   0 時は仮の値で、案内の行に時刻が分からない印を付け、結び付けでは時刻の手がかりに使わない（#577 と同じ。RL40c）。
/// - 回の新しさ（`source_updated_at`）＝ その日付が入った時刻。
///
/// - 履歴の時刻が同じ記録どうしは、値の順に並べる（受け渡しのファイルの順で結果が変わらないように。RL40b）。
///
/// 戻り値は (日付, 予定の時刻 UTC, 時刻を読めたか, 日付が入った時刻)。日付の順。
pub fn occurrences(deal: &DealIn) -> Vec<(String, String, bool, String)> {
    let by_time_then_value =
        |a: &(String, String), b: &(String, String)| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0));
    let mut schedule = deal.schedule.clone();
    schedule.sort_by(by_time_then_value);
    let mut jikan = deal.jikan.clone();
    jikan.sort_by(by_time_then_value);
    let mut by_date: BTreeMap<String, (String, bool, String)> = BTreeMap::new();
    for (index, (value, at)) in schedule.iter().enumerate() {
        if value.is_empty() {
            continue;
        }
        let end = schedule.get(index + 1).map(|(_, next_at)| next_at.as_str());
        let time_text = jikan
            .iter()
            .rfind(|(_, jikan_at)| end.is_none_or(|end| jikan_at.as_str() < end))
            .map(|(text, _)| text.as_str());
        let minutes = time_text.and_then(crate::deal_note::link::parse_jikan);
        let Some(date) = parse_ymd(value) else {
            continue;
        };
        let local = date.and_time(
            NaiveTime::from_hms_opt(0, 0, 0).expect("0 時は作れる")
                + Duration::minutes(minutes.unwrap_or(0)),
        );
        let scheduled_at = (Utc.from_utc_datetime(&local) - Duration::hours(9))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        // 後の記録で上書きする（同じ日付に戻したときは後の記録を使う）。
        by_date.insert(value.clone(), (scheduled_at, minutes.is_some(), at.clone()));
    }
    by_date
        .into_iter()
        .map(|(date, (scheduled_at, timed, at))| (date, scheduled_at, timed, at))
        .collect()
}

/// メールから作る案内の行（会議 ID × 回）と、時刻を読めなかった回の数。
/// 会議 ID が無い（`rooms` が空の）取引は行ができないので、回の数も 0。
pub fn email_invitations(deal: &DealIn) -> (Vec<InvitationRow>, i64) {
    if deal.rooms.is_empty() {
        return (Vec::new(), 0);
    }
    let occurrences = occurrences(deal);
    let without_time = occurrences.iter().filter(|(_, _, timed, _)| !timed).count() as i64;
    let recipients = if deal.recipients.is_empty() {
        None
    } else {
        Some(deal.recipients.join(RECIPIENT_SEP))
    };
    let mut rows = Vec::new();
    for (meeting_id, last_email_at) in &deal.rooms {
        for (date, scheduled_at, timed, at) in &occurrences {
            rows.push(InvitationRow {
                hubspot_deal_id: deal.deal_id.clone(),
                zoom_meeting_id: meeting_id.clone(),
                occurrence_key: format!("{INVITATION_SOURCE_EMAIL}:{}:{date}", deal.deal_id),
                scheduled_at: scheduled_at.clone(),
                scheduled_date: date.clone(),
                scheduled_time_known: *timed,
                recipient_names: recipients.clone(),
                sent_at: last_email_at.clone(),
                source_updated_at: Some(at.clone()),
                source: INVITATION_SOURCE_EMAIL,
                source_key: format!("{}:{meeting_id}:{date}", deal.deal_id),
            });
        }
    }
    (rows, without_time)
}

// ---- 案内（HubSpot の会議） ----

/// HubSpot の会議 1 件（Zoom の会議 ID があり、取引に付いているもの）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeetingIn {
    pub id: String,
    pub meeting_id: String,
    pub start_at: String,
    pub updated_at: Option<String>,
    pub deal_ids: Vec<String>,
}

pub fn parse_meeting(value: &Value) -> std::result::Result<MeetingIn, String> {
    let object = value.as_object().ok_or("形が違います")?;
    let id = optional_id(object, "id")?.ok_or("id がありません")?;
    let meeting_id = meeting_id_of(object.get("meeting_id")).ok_or("meeting_id の形が違います")?;
    let start_at = object
        .get("start_time")
        .and_then(Value::as_str)
        .and_then(utc_seconds)
        .ok_or("start_time の形が違います")?;
    let updated_at = match object.get("updated_at") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .and_then(utc_seconds)
                .ok_or("updated_at の形が違います")?,
        ),
    };
    let mut deal_ids = Vec::new();
    for item in array_of(object, "deal_ids")? {
        let id = id_text(item).ok_or("deal_ids の形が違います")?;
        if !deal_ids.contains(&id) {
            deal_ids.push(id);
        }
    }
    Ok(MeetingIn {
        id,
        meeting_id,
        start_at,
        updated_at,
        deal_ids,
    })
}

/// HubSpot の会議から作る案内の行（取引ごとに 1 行。回 ＝ 会議の ID）。
pub fn meeting_invitations(meeting: &MeetingIn) -> Vec<InvitationRow> {
    let date = time::jst_date(&meeting.start_at).unwrap_or_default();
    meeting
        .deal_ids
        .iter()
        .map(|deal_id| InvitationRow {
            hubspot_deal_id: deal_id.clone(),
            zoom_meeting_id: meeting.meeting_id.clone(),
            occurrence_key: format!("{INVITATION_SOURCE_MEETING}:{}", meeting.id),
            scheduled_at: meeting.start_at.clone(),
            scheduled_date: date.clone(),
            scheduled_time_known: true,
            recipient_names: None,
            sent_at: None,
            source_updated_at: meeting.updated_at.clone(),
            source: INVITATION_SOURCE_MEETING,
            source_key: format!("{}:{deal_id}", meeting.id),
        })
        .collect()
}

// ---- 値の検査（共通） ----

/// 時刻を UTC の `YYYY-MM-DDTHH:MM:SSZ` にそろえる（RFC 3339 を受ける。秒未満は切り捨て）。
pub fn utc_seconds(text: &str) -> Option<String> {
    let parsed = DateTime::parse_from_rfc3339(text).ok()?;
    Some(
        parsed
            .with_timezone(&Utc)
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string(),
    )
}

fn parse_ymd(text: &str) -> Option<NaiveDate> {
    if text.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

/// Zoom の会議 ID（数字 9〜12 桁。文字列でも数でもよい）。
fn meeting_id_of(value: Option<&Value>) -> Option<String> {
    let text = id_text(value?)?;
    (text.len() >= 9 && text.len() <= 12 && text.bytes().all(|b| b.is_ascii_digit()))
        .then_some(text)
}

/// ID（空でない文字列か、0 以上の整数）を文字列にする。
fn id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_string()),
        Value::Number(number) => number.as_u64().map(|n| n.to_string()),
        _ => None,
    }
}

fn required_text(object: &Map<String, Value>, key: &str) -> std::result::Result<String, String> {
    match object.get(key).and_then(Value::as_str) {
        Some(text) if !text.is_empty() => Ok(text.to_string()),
        _ => Err(format!("{key} がありません")),
    }
}

fn optional_text(
    object: &Map<String, Value>,
    key: &str,
) -> std::result::Result<Option<String>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(format!("{key} の形が違います")),
    }
}

fn optional_id(
    object: &Map<String, Value>,
    key: &str,
) -> std::result::Result<Option<String>, String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => id_text(value)
            .map(Some)
            .ok_or_else(|| format!("{key} の形が違います")),
    }
}

fn array_of<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> std::result::Result<&'a [Value], String> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(list)) => Ok(list.as_slice()),
        Some(_) => Err(format!("{key} の形が違います")),
    }
}

// ---------------------------------------------------------------------------
// DB への書き込み
// ---------------------------------------------------------------------------

/// 台帳に同じ受け渡しがあるか。期間と `fetched_at` が同じで SHA-256 だけ違えばエラー。
fn ledger_imported(tx: &Transaction, source: &str, manifest: &Manifest) -> Result<bool> {
    let existing: Option<String> = tx
        .query_row(
            "SELECT manifest_sha256 FROM ops_meeting_handoff_imports
              WHERE source = ?1 AND since = ?2 AND until = ?3 AND fetched_at = ?4",
            params![source, manifest.since, manifest.until, manifest.fetched_at],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("台帳を読めません（{}）", sqlite_reason(&e)))?;
    match existing {
        Some(sha256) if sha256 == manifest.sha256 => Ok(true),
        Some(_) => bail!(
            "同じ受け渡し（{source}: {}〜{}、{}）の中身が前に取り込んだものと違います（出し直すときは fetched_at を変えてください）",
            manifest.since,
            manifest.until,
            manifest.fetched_at
        ),
        None => Ok(false),
    }
}

fn write_ledger(tx: &Transaction, source: &str, manifest: &Manifest, now: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO ops_meeting_handoff_imports
           (source, since, until, fetched_at, manifest_sha256, imported_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            source,
            manifest.since,
            manifest.until,
            manifest.fetched_at,
            manifest.sha256,
            now
        ],
    )
    .map_err(|e| anyhow!("台帳を書けません（{}）", sqlite_reason(&e)))?;
    Ok(())
}

/// 主催者のメンバー（HubSpot の担当者 → Zoom のユーザー → Zoom Phone のユーザーの順に探す）。
fn host_member(tx: &Transaction, row: &RecordingIn) -> Result<Option<String>> {
    let mut keys: Vec<(&str, &str)> = Vec::new();
    if let Some(owner) = &row.host_hubspot_owner_id {
        keys.push(("hubspot_owner", owner));
    }
    if let Some(host) = &row.host_id {
        keys.push(("zoom_user", host));
        keys.push(("zoom_phone_user", host));
    }
    for (source, external_id) in keys {
        let member: Option<String> = tx
            .query_row(
                "SELECT member_id FROM ops_member_identities WHERE source = ?1 AND external_id = ?2",
                params![source, external_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| anyhow!("メンバーを読めません（{}）", sqlite_reason(&e)))?;
        if member.is_some() {
            return Ok(member);
        }
    }
    Ok(None)
}

/// 録画を入れる（`zoom_meeting_uuid` で同じ録画を探し、あれば値を入れ直す）。
///
/// - 区切りは録画ごとに 1 つ（seq 1）。前からあれば作り直さない（結び付けを残すため）。
/// - 参加者は、今回 `fetched` なら入れ直す。今回 `not_fetched` で前に取れていれば前のまま（取れた参加者を消さない）。
fn write_recordings(
    tx: &Transaction,
    rows: &[RecordingIn],
    summary: &mut ImportSummary,
) -> Result<()> {
    let err = |e: rusqlite::Error| anyhow!("録画を書けません（{}）", sqlite_reason(&e));
    for row in rows {
        let host = host_member(tx, row)?;
        if host.is_none() {
            summary.hosts_unmapped += 1;
        }
        let existing: Option<(i64, String)> = tx
            .query_row(
                "SELECT recording_id, participants_status FROM ops_meeting_recordings
                  WHERE zoom_meeting_uuid = ?1",
                params![row.uuid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        let replace_participants = row.participants_fetched
            || existing
                .as_ref()
                .is_none_or(|(_, status)| status != "fetched");
        let status = if replace_participants {
            if row.participants_fetched {
                "fetched"
            } else {
                "not_fetched"
            }
        } else {
            "fetched"
        };
        let recording_id = match existing {
            Some((recording_id, _)) => {
                tx.execute(
                    "UPDATE ops_meeting_recordings
                        SET zoom_meeting_id = ?1, host_member_id = ?2, topic = ?3, start_at = ?4,
                            start_date = ?5, duration_sec = ?6, participants_status = ?7
                      WHERE recording_id = ?8",
                    params![
                        row.meeting_id,
                        host,
                        row.topic,
                        row.start_at,
                        row.start_date,
                        row.duration_sec,
                        status,
                        recording_id
                    ],
                )
                .map_err(err)?;
                summary.recordings_updated += 1;
                recording_id
            }
            None => {
                tx.execute(
                    "INSERT INTO ops_meeting_recordings
                       (zoom_meeting_uuid, zoom_meeting_id, host_member_id, topic, start_at, start_date,
                        duration_sec, participants_status, raw_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
                    params![
                        row.uuid,
                        row.meeting_id,
                        host,
                        row.topic,
                        row.start_at,
                        row.start_date,
                        row.duration_sec,
                        status
                    ],
                )
                .map_err(err)?;
                summary.recordings_new += 1;
                tx.last_insert_rowid()
            }
        };
        if replace_participants {
            tx.execute(
                "DELETE FROM ops_meeting_participants WHERE recording_id = ?1",
                params![recording_id],
            )
            .map_err(err)?;
            for (seq, (name, internal)) in row.participants.iter().enumerate() {
                tx.execute(
                    "INSERT INTO ops_meeting_participants (recording_id, seq, display_name, is_internal)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![recording_id, seq as i64 + 1, name, i64::from(*internal)],
                )
                .map_err(err)?;
                summary.participants += 1;
            }
        }
        tx.execute(
            "INSERT INTO ops_meeting_segments (recording_id, seq, start_offset_sec, end_offset_sec)
             SELECT ?1, 1, 0, NULL
              WHERE NOT EXISTS (SELECT 1 FROM ops_meeting_segments WHERE recording_id = ?1)",
            params![recording_id],
        )
        .map_err(err)?;
    }
    Ok(())
}

/// 案内を入れる（(source, source_key) が同じ行は値を入れ直す）。取引が DB に無い行は入れずに数える。
fn write_invitations(
    tx: &Transaction,
    handoff: &InvitationsHandoff,
    summary: &mut ImportSummary,
) -> Result<()> {
    let err = |e: rusqlite::Error| anyhow!("案内を書けません（{}）", sqlite_reason(&e));
    for row in &handoff.rows {
        let deal_id: Option<i64> = tx
            .query_row(
                "SELECT deal_id FROM ops_deals WHERE hubspot_deal_id = ?1",
                params![row.hubspot_deal_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        let Some(deal_id) = deal_id else {
            summary.invitations_missing_deal += 1;
            continue;
        };
        tx.execute(
            "INSERT INTO ops_meeting_invitations
               (deal_id, zoom_meeting_id, occurrence_key, scheduled_at, scheduled_date, recipient_names,
                sent_at, source_updated_at, source, source_key, scheduled_time_known)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT (source, source_key) DO UPDATE SET
               deal_id = excluded.deal_id, zoom_meeting_id = excluded.zoom_meeting_id,
               occurrence_key = excluded.occurrence_key, scheduled_at = excluded.scheduled_at,
               scheduled_date = excluded.scheduled_date,
               scheduled_time_known = excluded.scheduled_time_known,
               recipient_names = excluded.recipient_names,
               sent_at = excluded.sent_at, source_updated_at = excluded.source_updated_at",
            params![
                deal_id,
                row.zoom_meeting_id,
                row.occurrence_key,
                row.scheduled_at,
                row.scheduled_date,
                row.recipient_names,
                row.sent_at,
                row.source_updated_at,
                row.source,
                row.source_key,
                i64::from(row.scheduled_time_known)
            ],
        )
        .map_err(err)?;
        summary.invitations += 1;
    }
    for (hubspot_deal_id, name) in &handoff.deal_names {
        let deal_id: Option<i64> = tx
            .query_row(
                "SELECT deal_id FROM ops_deals WHERE hubspot_deal_id = ?1",
                params![hubspot_deal_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        let Some(deal_id) = deal_id else {
            continue;
        };
        tx.execute(
            "INSERT INTO ops_meeting_deal_names (deal_id, name) VALUES (?1, ?2)
             ON CONFLICT (deal_id) DO UPDATE SET name = excluded.name",
            params![deal_id, name],
        )
        .map_err(err)?;
        summary.deal_names += 1;
    }
    // 時刻が読めず 0 時にした回は、案内の行を入れた取引（DB にある取引）の分だけ数える。
    for (hubspot_deal_id, without_time) in &handoff.without_time_by_deal {
        let exists: Option<i64> = tx
            .query_row(
                "SELECT deal_id FROM ops_deals WHERE hubspot_deal_id = ?1",
                params![hubspot_deal_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        if exists.is_some() {
            summary.occurrences_without_time += without_time;
        }
    }
    Ok(())
}
