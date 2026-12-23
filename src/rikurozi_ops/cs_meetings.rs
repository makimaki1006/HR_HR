//! CS の MTG・準備・議事データ・宿題タスク。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL06-cs-meeting-minutes-followups.md`
//!       （人が「実施した」と付ける直し: `docs/rikurozi_ops/tasks/RL06a-meeting-held-mark.md`）
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.5・§6.8
//!
//! CS の流れのうち「案件進行方法出し（MTG 資料・初稿）→ MTG 実施」と、その後の
//! 「議事データ（社内向け）」「宿題（修正）タスク（対顧客）」の記録の置き場所と状態を支える。
//!
//! 構成:
//! - 純粋な計算（準備の状態の順・外部の参照の形・期限切れの判定・一覧の並び）: DB を使わない。
//!   単体テストで確かめる。
//! - DB への読み書き: 1 トランザクション。途中で失敗したら何も残さない。
//!
//! 準備の種類（`ops_cs_prep_kinds`）と MTG のステージの対応（`ops_cs_meeting_stage_map`）は
//! 表の行で持つ（種類・ステージを足すときは行を足すだけ）。
//! 準備は中身を持たず、既存の成果物（求人の自動作成の実行・報告書のスライド・URL）を参照するだけ。
//! 議事と宿題はモック版では下書きとしてこの DB に持つ。本番の置き場所は HubSpot のメモ・タスクを
//! 第一候補にする（設計 §3.5）。HubSpot には書かない。
//! エラーに、入力の本文や個人情報は出さない（出すのは ID と理由だけ）。

use anyhow::{anyhow, bail, Result};
use chrono::NaiveDate;
use rusqlite::{params, Connection, OptionalExtension};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use super::db::sqlite_reason;
use super::renewal_links::{self, Carry};
use super::time;

/// 実施の記録のキー（`stage:{hubspot_deal_id}:{stage}:{entered_at}`）。
const RECORD_KEY_PREFIX: &str = "stage";

/// 継続 MTG の種類（`ops_cs_meetings.kind`）。契約の回ごとに 1 件にする（RL42）。
const KIND_RENEWAL: &str = "renewal";

// ---------------------------------------------------------------------------
// 型
// ---------------------------------------------------------------------------

/// `sync_meetings` の結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SyncMeetingsSummary {
    /// 新しく作った MTG の数。
    pub created: usize,
    /// 実施の記録を入れた数（人が入れた予定の行に入れた数と、人が実施を付けた行に記録のキーを
    /// 結び付けた数）。
    pub filled: usize,
}

/// 未完了の宿題 1 件（`ops_v_cs_open_followups` の行に、期限切れの印を付けたもの）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFollowup {
    pub task_id: i64,
    pub engagement_id: i64,
    pub cs_meeting_id: i64,
    pub party: String,
    pub title: String,
    pub due_date: Option<String>,
    pub status: String,
    pub issued_at: Option<String>,
    /// `due_date` があって `due_date < as_of` なら true（当日は期限切れでない）。
    pub overdue: bool,
}

/// MTG の実施の記録 1 件（`ops_deal_stage_history` の行と、ステージの対応）。
struct HeldRecord {
    /// MTG を付ける案件（継続の取引の記録を元の契約に数えるときは、元の契約の案件。RL45）。
    engagement_id: i64,
    /// 記録のある取引の案件。
    recorded_engagement_id: i64,
    /// 継続 MTG の契約の回の番号（`engagement_id` の案件の中の番号。ほかの種類では使わない）。
    round: usize,
    hubspot_deal_id: String,
    stage: String,
    entered_at: String,
    kind: String,
    seq: Option<i64>,
}

// ---------------------------------------------------------------------------
// 公開する関数
// ---------------------------------------------------------------------------

/// 納品管理のステージの記録から、CS の MTG を作る。
///
/// - CS の案件がある取引の `ops_deal_stage_history` のうち、`ops_cs_meeting_stage_map` にある
///   ステージに入った記録ごとに 1 件。記録のキーは `stage:{hubspot_deal_id}:{stage}:{entered_at}`。
/// - 段の順:
///   1. そのキーが既に使われている（`source = 'hubspot'` の `source_key`、または `held_source_key`）なら
///      何もしない。
///   2. 同じ案件・同じ `kind`・同じ `seq`（NULL どうしも同じとみなす。定期 MTG `regular` は
///      回の番号を見ない。RL41）で、`held_at` が入っていて、
///      `held_source_key` が NULL で、`ops_cs_meeting_held_marks` に行がある MTG を探す。あれば
///      `held_at` のいちばん早い行（同じなら `cs_meeting_id` の小さい行）の `held_source_key` に
///      記録のキーを入れる（filled）。`held_at`・`held_date` は人が入れた値のまま変えない
///      （ステージは後でまとめて移すことが多いので、人の時刻を正とする）。
///   3. 無ければ、同じ案件・同じ `kind`・同じ `seq` で `source = 'manual'`・`held_at` が NULL の
///      予定の行を探す。あれば `scheduled_at` がいちばん早い行（同じなら `cs_meeting_id` の小さい行）に
///      `held_at`・`held_date`・`held_source_key` を入れる（filled）。
///   4. 無ければ新しく作る（created）。`scheduled_at` は NULL、`source = 'hubspot'`、`source_key` は記録のキー。
/// - 既にある MTG のほかの列は変えない。何度流しても同じ。
/// - 継続 MTG（`renewal`。継続MTG のステージとヨミ 4 段。RL42）は、契約の回ごとに 1 件だけ:
///   - 契約の回は、`ops_cs_renewal_round_ends` のステージ（継続済・解約済）に入った記録で区切る。
///     記録の時刻より前（同じ時刻は含めない）に入った回の終わりの数が、その記録の回の番号。
///   - 同じ案件・同じ回の継続 MTG の記録のうち、いちばん早い 1 件だけを使う（ヨミが T→D→C→B と
///     動いても、継続MTG とヨミの両方があっても 1 件）。
///   - 上の段 1. の前に、同じ回の別の記録に結び付いた継続 MTG の行があれば、その行を早い記録に
///     付け替える（filled。新しい行は作らない）。付け替える行が 2 件以上あれば、残す行の順
///     （下）でいちばん先の行。`source = 'hubspot'` の行は `source_key`・`held_at`・`held_date` を、
///     人の行は `held_source_key` を付け替える（人が実施を付けた行の `held_at`・`held_date` は変えない）。
///   - 最後に、同じ回に記録へ結び付いた継続 MTG が 2 件以上あれば（前の数え方（RL41 まで）で作った行）、
///     1 件にそろえる。残す行の順: 人の予定の行（`source = 'manual'`）→ ほかの表から参照されている行
///     （準備・議事・宿題・実施の印・録画の区切り・MTG ごとの段階の記録）→ `cs_meeting_id` の小さい行。
///     残さない行のうち、参照の無い `source = 'hubspot'` の行を消す。残した行が使う記録（回のいちばん早い
///     記録）に結び付いていなければ、消した行から空いた記録のキーに付け替える。人の予定の行と参照のある
///     行は消さない（その回は 2 件以上のまま残る。数は `renewal_duplicates`）。
/// - 別の取引として作った継続（RL45、`renewal_links`）: 継続の取引の契約開始日（作成日の方が遅ければ
///   作成日）までの継続 MTG の記録は、元の契約の案件の、その満了に向けた回に数える。人の行・参照のある行は
///   別の取引の記録に付け替えず（`LinkedRenewal::can_relink`）、移した行は `moved_from_engagement_id` に
///   もともとの案件を残すので、結び付けが消えたら元の形に戻る。
pub fn sync_meetings(conn: &mut Connection) -> Result<SyncMeetingsSummary> {
    let tx = conn.transaction()?;
    let mut summary = SyncMeetingsSummary::default();
    renewal_links::rebuild(&tx)?;
    let rounds = Rounds::load(&tx)?;
    move_renewals_to_owner(&tx, &rounds)?;
    let records = first_renewal_per_round(held_records(&tx, &rounds)?);
    // 契約の回ごとの使う記録（キーと入った時刻）。
    let chosen: HashMap<(i64, usize), (String, String)> = records
        .iter()
        .filter(|r| r.kind == KIND_RENEWAL)
        .map(|r| {
            (
                (r.engagement_id, r.round),
                (
                    record_key(&r.hubspot_deal_id, &r.stage, &r.entered_at),
                    r.entered_at.clone(),
                ),
            )
        })
        .collect();

    for record in records {
        let key = record_key(&record.hubspot_deal_id, &record.stage, &record.entered_at);
        if key_used(&tx, &key)? {
            continue;
        }

        // 継続 MTG: 同じ回の別の記録に結び付いた行があれば、早い記録に付け替える（RL42）。
        if record.kind == KIND_RENEWAL {
            if let Some(relinked) = repoint_renewal(&tx, &record, &rounds, &key)? {
                summary.filled += usize::from(relinked);
                continue;
            }
            // 継続の取引に人が入れた予定・実施の行（日付が元の契約に数える期限までのもの）があれば、元の契約の案件に移してから結び付ける（RL45）。
            if record.engagement_id != record.recorded_engagement_id
                && marked_meeting(&tx, record.engagement_id, &record.kind, record.seq)?.is_none()
                && planned_meeting(&tx, record.engagement_id, &record.kind, record.seq)?.is_none()
            {
                if let Some(id) = manual_until(&tx, &record, &rounds)? {
                    move_meeting(&tx, id, record.engagement_id)?;
                }
            }
        }

        // 人が実施を付けた行には、記録のキーだけを結び付ける（実施の時刻は人が入れた値のまま）。
        if let Some(cs_meeting_id) =
            marked_meeting(&tx, record.engagement_id, &record.kind, record.seq)?
        {
            tx.execute(
                "UPDATE ops_cs_meetings
                    SET held_source_key = ?2
                  WHERE cs_meeting_id = ?1",
                params![cs_meeting_id, key],
            )?;
            summary.filled += 1;
            continue;
        }

        let held_date = time::jst_date(&record.entered_at)?;
        match planned_meeting(&tx, record.engagement_id, &record.kind, record.seq)? {
            Some(cs_meeting_id) => {
                tx.execute(
                    "UPDATE ops_cs_meetings
                        SET held_at = ?2, held_date = ?3, held_source_key = ?4
                      WHERE cs_meeting_id = ?1",
                    params![cs_meeting_id, record.entered_at, held_date, key],
                )?;
                summary.filled += 1;
            }
            None => {
                tx.execute(
                    "INSERT INTO ops_cs_meetings
                       (engagement_id, kind, seq, scheduled_at, held_at, held_date,
                        source, source_key, held_source_key)
                     VALUES (?1, ?2, ?3, NULL, ?4, ?5, 'hubspot', ?6, NULL)",
                    params![
                        record.engagement_id,
                        record.kind,
                        record.seq,
                        record.entered_at,
                        held_date,
                        key
                    ],
                )?;
                summary.created += 1;
            }
        }
    }

    settle_renewal_rounds(&tx, &rounds, &chosen)?;
    tx.commit()?;
    Ok(summary)
}

/// 人が MTG の予定を足す（`source = 'manual'`、`held_at` は NULL）。`cs_meeting_id` を返す。
///
/// 同じ `source_key` が既にあればエラーで、何も足さない。
pub fn add_meeting(
    conn: &mut Connection,
    engagement_id: i64,
    kind: &str,
    seq: Option<i64>,
    scheduled_at: &str,
    source_key: &str,
) -> Result<i64> {
    time::parse_utc(scheduled_at)?;

    let tx = conn.transaction()?;
    if !engagement_exists(&tx, engagement_id)? {
        bail!("知らない案件です（engagement_id {engagement_id}）");
    }
    if manual_key_exists(&tx, source_key)? {
        bail!("同じ source_key の予定がすでにあります");
    }
    // 種類（kind）は表の CHECK で確かめる（値の一覧をコードに書かない）。
    tx.execute(
        "INSERT INTO ops_cs_meetings
           (engagement_id, kind, seq, scheduled_at, held_at, held_date,
            source, source_key, held_source_key)
         VALUES (?1, ?2, ?3, ?4, NULL, NULL, 'manual', ?5, NULL)",
        params![engagement_id, kind, seq, scheduled_at, source_key],
    )
    .map_err(|e| anyhow!("予定を入れられません（{}）", sqlite_reason(&e)))?;
    let cs_meeting_id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(cs_meeting_id)
}

/// 人が「この MTG を実施した」と付ける。戻り値は実施の業務日（`held_date`）。
///
/// - `held_at`・`now` は `time::parse_utc` で検査する。`held_at > now` はエラー
///   （「実施の時刻が今より後です」）。
/// - 1 トランザクション。エラーのときは何も変えない。
/// - MTG が無い、その MTG の `held_at` が既に入っている（上書きしない）、`member_id` が
///   `ops_members` に無いときはエラー。
/// - `ops_cs_meetings` の `held_at`・`held_date` を更新する。`held_source_key` は NULL のまま、
///   `source`・`scheduled_at` は変えない。`ops_cs_meeting_held_marks` に 1 行入れる。
/// - 予定なしで実施だけ付けたいときは、先に `add_meeting`（`scheduled_at` に実施の時刻を入れる）で
///   行を作ってから呼ぶ。
pub fn mark_meeting_held(
    conn: &mut Connection,
    cs_meeting_id: i64,
    held_at: &str,
    member_id: &str,
    now: &str,
) -> Result<String> {
    let held = time::parse_utc(held_at)?;
    let marked = time::parse_utc(now)?;
    if held > marked {
        bail!("実施の時刻が今より後です");
    }
    let held_date = time::jst_date(held_at)?;

    let tx = conn.transaction()?;
    match meeting_held_at(&tx, cs_meeting_id)? {
        None => bail!("知らない MTG です（cs_meeting_id {cs_meeting_id}）"),
        Some(Some(_)) => bail!("既に実施の記録があります"),
        Some(None) => {}
    }
    if !member_exists(&tx, member_id)? {
        bail!("知らないメンバーです");
    }

    tx.execute(
        "UPDATE ops_cs_meetings
            SET held_at = ?2, held_date = ?3
          WHERE cs_meeting_id = ?1",
        params![cs_meeting_id, held_at, held_date],
    )?;
    tx.execute(
        "INSERT INTO ops_cs_meeting_held_marks (cs_meeting_id, member_id, held_at, marked_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![cs_meeting_id, member_id, held_at, now],
    )?;
    tx.commit()?;
    Ok(held_date)
}

/// 準備（案件進行方法出し・引き継ぎの材料）を作る・更新する。`prep_id` を返す。
///
/// - (engagement_id, `COALESCE(cs_meeting_id, 0)`, kind) で 1 行。無ければ作り、あれば更新する。
/// - 状態の順は `not_started` → `drafting` → `ready` → `used`。先へ進む（飛ばしてもよい）か同じ状態だけ。
///   戻すとエラーで何も変えない。
/// - `external_kind` と `external_ref`: `none` なら `external_ref` は NULL。`url` なら `https://` で
///   始まる文字列だけ。`jobgen_auto_run`・`report_slides` なら空でない文字列。それ以外はエラー。
/// - `cs_meeting_id` を渡すときは、同じ案件の MTG でなければエラー。
/// - `kind` が `ops_cs_prep_kinds` に無ければエラー。
/// - `member_id`（`updated_by`）は実在するメンバーだけ（PR #612 のレビューで足した。打ち間違いの
///   `updated_by` が残ると、誰が準備を進めたかを後で辿れないため）。
// 引数の数は仕様書の関数の形（`docs/rikurozi_ops/tasks/RL06-*.md`）で決まっている。
#[allow(clippy::too_many_arguments)]
pub fn upsert_prep(
    conn: &mut Connection,
    engagement_id: i64,
    cs_meeting_id: Option<i64>,
    kind: &str,
    status: &str,
    external_kind: &str,
    external_ref: Option<&str>,
    member_id: &str,
    now: &str,
) -> Result<i64> {
    time::parse_utc(now)?;
    let new_rank = prep_status_rank(status)
        .ok_or_else(|| anyhow!("準備の状態が違います（not_started / drafting / ready / used）"))?;
    check_external(external_kind, external_ref)?;

    let tx = conn.transaction()?;
    // 更新した人（updated_by）は実在するメンバーだけ。エラー文に ID は出さない。
    if !member_exists(&tx, member_id)? {
        bail!("知らないメンバーです");
    }
    if !engagement_exists(&tx, engagement_id)? {
        bail!("知らない案件です（engagement_id {engagement_id}）");
    }
    if !prep_kind_exists(&tx, kind)? {
        bail!("準備の種類が ops_cs_prep_kinds にありません");
    }
    if let Some(meeting_id) = cs_meeting_id {
        match meeting_engagement(&tx, meeting_id)? {
            None => bail!("知らない MTG です（cs_meeting_id {meeting_id}）"),
            Some(owner) if owner != engagement_id => {
                bail!("別の案件の MTG です（cs_meeting_id {meeting_id}）")
            }
            Some(_) => {}
        }
    }

    let current: Option<(i64, String)> = tx
        .query_row(
            "SELECT prep_id, status FROM ops_cs_prep_items
              WHERE engagement_id = ?1 AND COALESCE(cs_meeting_id, 0) = COALESCE(?2, 0) AND kind = ?3",
            params![engagement_id, cs_meeting_id, kind],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    let prep_id = match current {
        Some((prep_id, current_status)) => {
            let current_rank = prep_status_rank(&current_status).ok_or_else(|| {
                anyhow!("保存済みの準備の状態が壊れています（prep_id {prep_id}）")
            })?;
            if new_rank < current_rank {
                bail!("準備の状態は戻せません（prep_id {prep_id}）");
            }
            tx.execute(
                "UPDATE ops_cs_prep_items
                    SET status = ?2, external_kind = ?3, external_ref = ?4,
                        updated_at = ?5, updated_by = ?6
                  WHERE prep_id = ?1",
                params![prep_id, status, external_kind, external_ref, now, member_id],
            )?;
            prep_id
        }
        None => {
            tx.execute(
                "INSERT INTO ops_cs_prep_items
                   (engagement_id, cs_meeting_id, kind, status, external_kind, external_ref,
                    updated_at, updated_by)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    engagement_id,
                    cs_meeting_id,
                    kind,
                    status,
                    external_kind,
                    external_ref,
                    now,
                    member_id
                ],
            )?;
            tx.last_insert_rowid()
        }
    };

    tx.commit()?;
    Ok(prep_id)
}

/// 議事データ（社内向け）の下書きを書く。
///
/// - 無ければ `draft` で作り、`draft` なら書き換える。`confirmed` ならエラーで変えない。
/// - `produced_by` は member_id か `auto:v{数字}` の形だけ（それ以外はエラー）。
pub fn save_minutes_draft(
    conn: &mut Connection,
    cs_meeting_id: i64,
    summary: &str,
    decisions: &str,
    risks: &str,
    produced_by: &str,
    now: &str,
) -> Result<()> {
    time::parse_utc(now)?;

    let tx = conn.transaction()?;
    if !meeting_exists(&tx, cs_meeting_id)? {
        bail!("知らない MTG です（cs_meeting_id {cs_meeting_id}）");
    }
    if !is_auto_produced_by(produced_by) && !member_exists(&tx, produced_by)? {
        bail!("produced_by は member_id か auto:v{{数字}} の形で指定してください");
    }

    match minutes_status(&tx, cs_meeting_id)?.as_deref() {
        None => {
            tx.execute(
                "INSERT INTO ops_cs_minutes
                   (cs_meeting_id, summary, decisions, risks, status, produced_by,
                    confirmed_by, confirmed_at, updated_at, hubspot_note_id)
                 VALUES (?1, ?2, ?3, ?4, 'draft', ?5, NULL, NULL, ?6, NULL)",
                params![cs_meeting_id, summary, decisions, risks, produced_by, now],
            )?;
        }
        Some("draft") => {
            tx.execute(
                "UPDATE ops_cs_minutes
                    SET summary = ?2, decisions = ?3, risks = ?4, produced_by = ?5, updated_at = ?6
                  WHERE cs_meeting_id = ?1",
                params![cs_meeting_id, summary, decisions, risks, produced_by, now],
            )?;
        }
        Some(_) => bail!("確定済みの議事は書き換えられません（cs_meeting_id {cs_meeting_id}）"),
    }

    tx.commit()?;
    Ok(())
}

/// 議事データを確定する（`draft` → `confirmed`）。
///
/// `confirmed_by` に `member_id`、`confirmed_at` に `now` を入れる。`produced_by` は書き換えない
/// （作った人を残す）。`updated_at` は `now`。無い・既に確定・知らないメンバーはエラー。
pub fn confirm_minutes(
    conn: &mut Connection,
    cs_meeting_id: i64,
    member_id: &str,
    now: &str,
) -> Result<()> {
    time::parse_utc(now)?;

    let tx = conn.transaction()?;
    if !member_exists(&tx, member_id)? {
        bail!("知らないメンバーです");
    }
    match minutes_status(&tx, cs_meeting_id)?.as_deref() {
        Some("draft") => {
            tx.execute(
                "UPDATE ops_cs_minutes
                    SET status = 'confirmed', confirmed_by = ?2, confirmed_at = ?3, updated_at = ?3
                  WHERE cs_meeting_id = ?1",
                params![cs_meeting_id, member_id, now],
            )?;
        }
        None => bail!("議事がありません（cs_meeting_id {cs_meeting_id}）"),
        Some(_) => bail!("既に確定しています（cs_meeting_id {cs_meeting_id}）"),
    }

    tx.commit()?;
    Ok(())
}

/// 宿題（修正）タスク（対顧客）を作る（`status = 'draft'`）。`task_id` を返す。
///
/// - `engagement_id` は MTG から決める。
/// - 同じ `source_key` はエラー。`due_date` は業務日の形だけ。
// 引数の数は仕様書の関数の形（`docs/rikurozi_ops/tasks/RL06-*.md`）で決まっている。
#[allow(clippy::too_many_arguments)]
pub fn create_followup(
    conn: &mut Connection,
    cs_meeting_id: i64,
    party: &str,
    title: &str,
    detail: &str,
    due_date: Option<&str>,
    source_key: &str,
    now: &str,
) -> Result<i64> {
    time::parse_utc(now)?;
    if let Some(due_date) = due_date {
        parse_business_date(due_date)?;
    }

    let tx = conn.transaction()?;
    let Some(engagement_id) = meeting_engagement(&tx, cs_meeting_id)? else {
        bail!("知らない MTG です（cs_meeting_id {cs_meeting_id}）");
    };
    if followup_key_exists(&tx, source_key)? {
        bail!("同じ source_key の宿題がすでにあります");
    }
    // 相手（party）は表の CHECK で確かめる（値の一覧をコードに書かない）。
    tx.execute(
        "INSERT INTO ops_cs_followup_tasks
           (cs_meeting_id, engagement_id, party, title, detail, due_date, status,
            issued_at, closed_at, hubspot_task_id, source_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'draft', NULL, NULL, NULL, ?7)",
        params![
            cs_meeting_id,
            engagement_id,
            party,
            title,
            detail,
            due_date,
            source_key
        ],
    )
    .map_err(|e| anyhow!("宿題を入れられません（{}）", sqlite_reason(&e)))?;
    let task_id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(task_id)
}

/// 宿題を発行する（`draft` → `issued`、`issued_at = now`）。
pub fn issue_followup(conn: &mut Connection, task_id: i64, now: &str) -> Result<()> {
    time::parse_utc(now)?;
    change_followup_status(conn, task_id, &["draft"], "issued", Some(now), None)
}

/// 宿題を完了にする（`issued` → `done`、`closed_at = now`）。
pub fn complete_followup(conn: &mut Connection, task_id: i64, now: &str) -> Result<()> {
    time::parse_utc(now)?;
    change_followup_status(conn, task_id, &["issued"], "done", None, Some(now))
}

/// 宿題を取りやめる（`draft`・`issued` → `cancelled`、`closed_at = now`）。
pub fn cancel_followup(conn: &mut Connection, task_id: i64, now: &str) -> Result<()> {
    time::parse_utc(now)?;
    change_followup_status(
        conn,
        task_id,
        &["draft", "issued"],
        "cancelled",
        None,
        Some(now),
    )
}

/// 下書き（`draft`）の宿題を書き換える。それ以外の状態・知らない宿題はエラーで何も変えない。
pub fn edit_followup(
    conn: &mut Connection,
    task_id: i64,
    title: &str,
    detail: &str,
    due_date: Option<&str>,
) -> Result<()> {
    if let Some(due_date) = due_date {
        parse_business_date(due_date)?;
    }

    let tx = conn.transaction()?;
    match followup_status(&tx, task_id)?.as_deref() {
        Some("draft") => {
            tx.execute(
                "UPDATE ops_cs_followup_tasks SET title = ?2, detail = ?3, due_date = ?4
                  WHERE task_id = ?1",
                params![task_id, title, detail, due_date],
            )?;
        }
        None => bail!("知らない宿題です（task_id {task_id}）"),
        Some(_) => bail!("下書き以外の宿題は書き換えられません（task_id {task_id}）"),
    }

    tx.commit()?;
    Ok(())
}

/// 未完了の宿題（`draft`・`issued`）に期限切れの印を付けて返す。
///
/// - `overdue`: `due_date` があって `due_date < as_of` なら true（当日は期限切れでない）。
/// - 並び: `due_date` の早い順（NULL は最後）、同じなら `task_id` の順。
pub fn open_followups(conn: &Connection, as_of: &str) -> Result<Vec<OpenFollowup>> {
    parse_business_date(as_of)?;

    let mut stmt = conn.prepare(
        "SELECT task_id, engagement_id, cs_meeting_id, party, title, due_date, status, issued_at
           FROM ops_v_cs_open_followups",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(OpenFollowup {
            task_id: row.get(0)?,
            engagement_id: row.get(1)?,
            cs_meeting_id: row.get(2)?,
            party: row.get(3)?,
            title: row.get(4)?,
            due_date: row.get(5)?,
            status: row.get(6)?,
            issued_at: row.get(7)?,
            overdue: false,
        })
    })?;

    let mut out = Vec::new();
    for row in rows {
        let mut item = row?;
        item.overdue = is_overdue(item.due_date.as_deref(), as_of);
        out.push(item);
    }
    sort_open_followups(&mut out);
    Ok(out)
}

/// 見る日（`YYYY-MM-DD`）の形を検査する（CLI が DB を開く前に呼ぶ）。
pub fn check_as_of(as_of: &str) -> Result<()> {
    parse_business_date(as_of).map(|_| ())
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 実施の記録のキー。
fn record_key(hubspot_deal_id: &str, stage: &str, entered_at: &str) -> String {
    format!("{RECORD_KEY_PREFIX}:{hubspot_deal_id}:{stage}:{entered_at}")
}

/// 準備の状態の順（小さい方が前）。知らない状態は `None`。
fn prep_status_rank(status: &str) -> Option<u8> {
    match status {
        "not_started" => Some(0),
        "drafting" => Some(1),
        "ready" => Some(2),
        "used" => Some(3),
        _ => None,
    }
}

/// 外部の参照（`external_kind` と `external_ref` の組み合わせ）が許されるか。
///
/// - `none`: `external_ref` は NULL。
/// - `url`: `https://` で始まる文字列だけ。
/// - `jobgen_auto_run`・`report_slides`: 空でない文字列。
/// - それ以外の `external_kind` はエラー。
fn check_external(external_kind: &str, external_ref: Option<&str>) -> Result<()> {
    match external_kind {
        "none" => {
            if external_ref.is_some() {
                bail!("external_kind が none のときは external_ref を渡せません");
            }
        }
        "url" => {
            if !external_ref.is_some_and(|reference| reference.starts_with("https://")) {
                bail!("external_kind が url のときは https:// で始まる external_ref が必要です");
            }
        }
        "jobgen_auto_run" | "report_slides" => {
            if !external_ref.is_some_and(|reference| !reference.is_empty()) {
                bail!("external_kind が jobgen_auto_run / report_slides のときは空でない external_ref が必要です");
            }
        }
        _ => bail!("external_kind が違います（none / url / jobgen_auto_run / report_slides）"),
    }
    Ok(())
}

/// `auto:v{数字}` の形か（議事を作った人が自動の手順のとき）。
fn is_auto_produced_by(value: &str) -> bool {
    match value.strip_prefix("auto:v") {
        Some(version) => !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

/// `YYYY-MM-DD` の業務日として読む。それ以外はエラー（入力の本文は出さない）。
fn parse_business_date(text: &str) -> Result<NaiveDate> {
    let bytes = text.as_bytes();
    let shape = bytes.len() == 10
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&i| bytes[i].is_ascii_digit())
        && bytes[4] == b'-'
        && bytes[7] == b'-';
    if !shape {
        return Err(anyhow!(
            "業務日の形が違います（YYYY-MM-DD で指定してください）"
        ));
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map_err(|_| anyhow!("業務日の形が違います（YYYY-MM-DD で指定してください）"))
}

/// 期限切れか。`due_date` があって `due_date < as_of` なら true（当日は期限切れでない）。
///
/// どちらも `YYYY-MM-DD` の形（`open_followups` が先に検査する）なので、文字列の比較でよい。
fn is_overdue(due_date: Option<&str>, as_of: &str) -> bool {
    due_date.is_some_and(|due_date| due_date < as_of)
}

/// 契約の回の番号 ＝ `entered_at` より前（同じ時刻は含めない）に入った回の終わりの数（RL42）。
///
/// 時刻はどちらも UTC の `YYYY-MM-DDTHH:MM:SSZ` なので、文字の順が時刻の順。
fn round_index(ends: &[String], entered_at: &str) -> usize {
    ends.iter().filter(|end| end.as_str() < entered_at).count()
}

/// 継続 MTG の記録を、同じ案件・同じ契約の回の中でいちばん早い 1 件だけにする（RL42）。
///
/// `records` は `engagement_id`・時刻・ステージの順（`held_records` の並び）。継続 MTG 以外は
/// そのまま残す。並びは変えない。
fn first_renewal_per_round(records: Vec<HeldRecord>) -> Vec<HeldRecord> {
    let mut seen: HashSet<(i64, usize)> = HashSet::new();
    records
        .into_iter()
        .filter(|r| r.kind != KIND_RENEWAL || seen.insert((r.engagement_id, r.round)))
        .collect()
}

/// 実施の記録のキーから取引と入った時刻を取り出す（`stage:{deal}:{stage}:{entered_at}`）。
/// 形が違えば `None`。
fn key_parts(key: &str) -> Option<(&str, &str)> {
    let mut parts = key.splitn(4, ':');
    if parts.next()? != RECORD_KEY_PREFIX {
        return None;
    }
    let deal = parts.next()?;
    parts.next()?;
    Some((deal, parts.next()?))
}

/// `due_date` の早い順（NULL は最後）、同じなら `task_id` の順。
fn sort_open_followups(rows: &mut [OpenFollowup]) {
    rows.sort_by(|left, right| {
        let by_due_date = match (&left.due_date, &right.due_date) {
            (Some(left), Some(right)) => left.cmp(right),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        by_due_date.then_with(|| left.task_id.cmp(&right.task_id))
    });
}

// ---------------------------------------------------------------------------
// DB への読み書き
// ---------------------------------------------------------------------------

/// 継続 MTG の記録をどの案件のどの回に数えるか（RL42・RL45）。
struct Rounds {
    /// 案件ごとの回の終わり。
    ends: HashMap<i64, Vec<String>>,
    /// 継続の取引（`hubspot_deal_id`）ごとの、元の契約に数える決まり。
    carries: HashMap<String, Carry>,
    /// 継続の取引（`hubspot_deal_id`）ごとの、元の契約に数える記録の回の番号。
    carried_rounds: HashMap<String, usize>,
}

impl Rounds {
    fn load(conn: &Connection) -> Result<Self> {
        let mut rounds = Self {
            ends: round_ends(conn)?,
            carries: renewal_links::carries(conn)?,
            carried_rounds: HashMap::new(),
        };
        let records = renewal_entries(conn)?;
        for (deal, carry) in &rounds.carries {
            let round = rounds.carried_round(carry, &records)?;
            rounds.carried_rounds.insert(deal.clone(), round);
        }
        Ok(rounds)
    }

    /// 元の契約に数える記録の回の番号。次の 2 つの大きい方。
    ///
    /// - 満了日の `watch.r12_due_days` 日前より前に閉じた回の数（それ以降に閉じた回は、この満了で閉じた回）。
    /// - 元の契約そのものの継続 MTG の記録（`Carry::until` まで）のうち、いちばん後の回の番号。
    ///   短い契約では、前の満了で閉じた日も期限の内側に入り日数では見分けられないので、記録の回に合わせる。
    fn carried_round(
        &self,
        carry: &Carry,
        records: &HashMap<i64, Vec<(String, String)>>,
    ) -> Result<usize> {
        let ends = self.ends_of(carry.origin_engagement_id);
        let mut round = 0;
        for end in ends {
            if time::jst_date(end)? < carry.closing_from {
                round += 1;
            }
        }
        for (deal, at) in records
            .get(&carry.origin_engagement_id)
            .map_or(&[][..], Vec::as_slice)
        {
            if time::jst_date(at)? <= carry.until && self.carry_of(deal, at)?.is_none() {
                round = round.max(round_index(ends, at));
            }
        }
        Ok(round)
    }

    /// 記録を元の契約に数えるなら、その決まり。
    fn carry_of(&self, deal: &str, entered_at: &str) -> Result<Option<&Carry>> {
        Ok(match self.carries.get(deal) {
            Some(carry) if time::jst_date(entered_at)? <= carry.until => Some(carry),
            _ => None,
        })
    }

    /// 記録を数える案件と回の番号。`engagement_id` は記録のある取引の案件。
    ///
    /// 元の契約に数える記録の回は、その満了に向けた回（`carried_round`）。元の契約が継続済・解約済で
    /// 閉じたあとの記録でも、同じ満了の継続なので新しい回にしない。
    fn place(&self, engagement_id: i64, deal: &str, entered_at: &str) -> Result<(i64, usize)> {
        if let Some(carry) = self.carry_of(deal, entered_at)? {
            return Ok((carry.origin_engagement_id, self.carried_rounds[deal]));
        }
        Ok((
            engagement_id,
            round_index(self.ends_of(engagement_id), entered_at),
        ))
    }

    fn ends_of(&self, engagement_id: i64) -> &[String] {
        self.ends.get(&engagement_id).map_or(&[], Vec::as_slice)
    }
}

/// 記録に結び付いた継続 MTG の行を、記録を数える案件にそろえる（RL45）。
///
/// - ステージの記録から作った行: 記録を数える案件へ移す。
/// - 人の行で、記録のある取引に入れたもの: 同じく移す（結び付けが消えたら、もともとの案件に戻る）。
///   日付が元の契約に数える期限より後なら、もともとの案件に置いて記録との結び付きだけを外す。
/// - 人の行で、ほかの案件に入れたもの（元の契約の予定・実施に、継続の取引の記録が結び付いたもの）:
///   動かさない。その案件に数えなくなったら、記録との結び付きだけを外す。議事のある行は外さない。
///
/// 準備・宿題・段階の記録も一緒に移す。
fn move_renewals_to_owner(conn: &Connection, rounds: &Rounds) -> Result<()> {
    struct Row {
        id: i64,
        current: i64,
        home: i64,
        manual: bool,
        link: String,
        recorded: i64,
    }
    let rows: Vec<Row> = {
        let mut stmt = conn.prepare(
            "SELECT m.cs_meeting_id, m.engagement_id, m.home, m.manual, m.link, e.engagement_id
               FROM (SELECT cs_meeting_id, engagement_id, source = 'manual' AS manual,
                            COALESCE(moved_from_engagement_id, engagement_id) AS home,
                            CASE WHEN source = 'hubspot' THEN source_key ELSE held_source_key END AS link
                       FROM ops_cs_meetings WHERE kind = 'renewal') m
               JOIN ops_deals d
                 ON d.hubspot_deal_id = substr(m.link, 7, instr(substr(m.link, 7), ':') - 1)
               JOIN ops_cs_engagements e ON e.deal_id = d.deal_id
              WHERE m.link LIKE 'stage:%'
              ORDER BY m.cs_meeting_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(Row {
                id: row.get(0)?,
                current: row.get(1)?,
                home: row.get(2)?,
                manual: row.get(3)?,
                link: row.get(4)?,
                recorded: row.get(5)?,
            })
        })?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for row in rows {
        let Some((deal, at)) = key_parts(&row.link) else {
            continue;
        };
        let (owner, _) = rounds.place(row.recorded, deal, at)?;
        if owner == row.current {
            continue;
        }
        if !row.manual {
            // 移す先に、まだ記録の付いていない人の行があれば、記録はその行に結び付ける（2 件にしない）。
            let free = marked_meeting(conn, owner, KIND_RENEWAL, None)?.is_some()
                || planned_meeting(conn, owner, KIND_RENEWAL, None)?.is_some();
            if free && !meeting_referenced(conn, row.current, row.id)? {
                conn.execute(
                    "DELETE FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
                    params![row.id],
                )?;
            } else {
                move_meeting(conn, row.id, owner)?;
            }
        } else if row.home != row.recorded {
            release_record(conn, row.id)?;
        } else {
            let until = rounds.carry_of(deal, at)?.map(|carry| carry.until.as_str());
            let later = match (until, manual_date(conn, row.id)?) {
                (Some(until), Some(date)) => date.as_str() > until,
                _ => false,
            };
            if later {
                move_meeting(conn, row.id, row.home)?;
                release_record(conn, row.id)?;
            } else {
                move_meeting(conn, row.id, owner)?;
            }
        }
    }
    Ok(())
}

/// MTG と、その MTG の準備・宿題・段階の記録を別の案件に移す（`cs_meeting_id` は変えない）。
/// もともとの案件を `moved_from_engagement_id` に残す（もともとの案件に戻したら NULL）。
fn move_meeting(conn: &Connection, cs_meeting_id: i64, engagement_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE ops_cs_step_marks SET engagement_id = ?2
          WHERE engagement_id = (SELECT engagement_id FROM ops_cs_meetings WHERE cs_meeting_id = ?1)
            AND scope_ref = CAST(?1 AS TEXT)
            AND step_key IN (SELECT step_key FROM ops_cs_step_defs WHERE scope = 'meeting')",
        params![cs_meeting_id, engagement_id],
    )?;
    for table in ["ops_cs_prep_items", "ops_cs_followup_tasks"] {
        conn.execute(
            &format!("UPDATE {table} SET engagement_id = ?2 WHERE cs_meeting_id = ?1"),
            params![cs_meeting_id, engagement_id],
        )?;
    }
    conn.execute(
        "UPDATE ops_cs_meetings
            SET moved_from_engagement_id =
                  NULLIF(COALESCE(moved_from_engagement_id, engagement_id), ?2),
                engagement_id = ?2
          WHERE cs_meeting_id = ?1",
        params![cs_meeting_id, engagement_id],
    )?;
    Ok(())
}

/// 人の行の日付（実施を付けた行・議事のある行は実施の業務日、ほかの予定の行は予定の業務日）。
/// 人の行でなければ `None`。
fn manual_date(conn: &Connection, cs_meeting_id: i64) -> Result<Option<String>> {
    let row: Option<(Option<String>, Option<String>, bool)> = conn
        .query_row(
            "SELECT m.scheduled_at, m.held_date,
                    EXISTS (SELECT 1 FROM ops_cs_meeting_held_marks k
                             WHERE k.cs_meeting_id = m.cs_meeting_id)
                 OR EXISTS (SELECT 1 FROM ops_cs_minutes n
                             WHERE n.cs_meeting_id = m.cs_meeting_id)
               FROM ops_cs_meetings m
              WHERE m.cs_meeting_id = ?1 AND m.source = 'manual'",
            params![cs_meeting_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    Ok(match row {
        Some((_, Some(held_date), true)) => Some(held_date),
        Some((Some(scheduled_at), _, _)) => Some(time::jst_date(&scheduled_at)?),
        _ => None,
    })
}

/// 継続の取引の案件にある人の行のうち、元の契約に移してよいもの（実施を付けた行 → 予定の行）。
///
/// 日付が、元の契約に数える期限（`Carry::until`）までのものだけ。どちらの探し方も日付の早い順なので、
/// 先頭の 1 件を見ればよい。
fn manual_until(conn: &Connection, record: &HeldRecord, rounds: &Rounds) -> Result<Option<i64>> {
    let Some(carry) = rounds.carries.get(&record.hubspot_deal_id) else {
        return Ok(None);
    };
    let engagement_id = record.recorded_engagement_id;
    for id in [
        marked_meeting(conn, engagement_id, &record.kind, record.seq)?,
        planned_meeting(conn, engagement_id, &record.kind, record.seq)?,
    ]
    .into_iter()
    .flatten()
    {
        if manual_date(conn, id)?.is_some_and(|date| date <= carry.until) {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// 人の行から、結び付いた記録を外す。
///
/// - 人が実施を付けた行: 結び付きだけを外す（`held_at`・`held_date` は変えない）。
/// - 議事のある行: 何もしない（実施の日がその記録から来ていて、実施前には戻せない。記録は使ったままなので、
///   ほかの案件に同じ記録の MTG はできない）。
/// - ほかの予定の行: 実施前に戻す。
fn release_record(conn: &Connection, cs_meeting_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE ops_cs_meetings SET held_source_key = NULL
          WHERE cs_meeting_id = ?1
            AND EXISTS (SELECT 1 FROM ops_cs_meeting_held_marks WHERE cs_meeting_id = ?1)",
        params![cs_meeting_id],
    )?;
    conn.execute(
        "UPDATE ops_cs_meetings SET held_source_key = NULL, held_at = NULL, held_date = NULL
          WHERE cs_meeting_id = ?1
            AND NOT EXISTS (SELECT 1 FROM ops_cs_meeting_held_marks WHERE cs_meeting_id = ?1)
            AND NOT EXISTS (SELECT 1 FROM ops_cs_minutes WHERE cs_meeting_id = ?1)",
        params![cs_meeting_id],
    )?;
    Ok(())
}

/// MTG の実施の記録（CS の案件がある取引の、ステージの対応があるもの）。
///
/// ステージ ID だけで見る（対応表にパイプラインの列が無い）。`engagement_id`・時刻・ステージの順。
fn held_records(conn: &Connection, rounds: &Rounds) -> Result<Vec<HeldRecord>> {
    let mut stmt = conn.prepare(
        "SELECT e.engagement_id, d.hubspot_deal_id, h.stage, h.entered_at, m.kind, m.seq
           FROM ops_deal_stage_history h
           JOIN ops_cs_meeting_stage_map m ON m.stage = h.stage
           JOIN ops_cs_engagements e ON e.deal_id = h.deal_id
           JOIN ops_deals d ON d.deal_id = h.deal_id
          ORDER BY e.engagement_id, h.entered_at, h.stage",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(HeldRecord {
            engagement_id: row.get(0)?,
            recorded_engagement_id: row.get(0)?,
            round: 0,
            hubspot_deal_id: row.get(1)?,
            stage: row.get(2)?,
            entered_at: row.get(3)?,
            kind: row.get(4)?,
            seq: row.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        let mut record: HeldRecord = row?;
        if record.kind == KIND_RENEWAL {
            (record.engagement_id, record.round) = rounds.place(
                record.engagement_id,
                &record.hubspot_deal_id,
                &record.entered_at,
            )?;
        }
        out.push(record);
    }
    // 元の契約に数える記録が混ざるので、並べ直す（同じ時刻ならステージの順。並べ替えは安定）。
    out.sort_by(|a, b| {
        (a.engagement_id, &a.entered_at, &a.stage).cmp(&(b.engagement_id, &b.entered_at, &b.stage))
    });
    Ok(out)
}

/// 継続 MTG の記録（取引の `hubspot_deal_id`・入った時刻）を、記録のある取引の案件ごとに。
fn renewal_entries(conn: &Connection) -> Result<HashMap<i64, Vec<(String, String)>>> {
    let mut stmt = conn.prepare(
        "SELECT e.engagement_id, d.hubspot_deal_id, h.entered_at
           FROM ops_deal_stage_history h
           JOIN ops_cs_meeting_stage_map m ON m.stage = h.stage
           JOIN ops_cs_engagements e ON e.deal_id = h.deal_id
           JOIN ops_deals d ON d.deal_id = h.deal_id
          WHERE m.kind = 'renewal'",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, (row.get(1)?, row.get(2)?)))
    })?;
    let mut out: HashMap<i64, Vec<(String, String)>> = HashMap::new();
    for row in rows {
        let (engagement_id, record) = row?;
        out.entry(engagement_id).or_default().push(record);
    }
    Ok(out)
}

/// 契約の回の終わり（`ops_cs_renewal_round_ends` のステージに入った時刻）を案件ごとに、古い順に（RL42）。
fn round_ends(conn: &Connection) -> Result<HashMap<i64, Vec<String>>> {
    let mut stmt = conn.prepare(
        "SELECT e.engagement_id, h.entered_at
           FROM ops_deal_stage_history h
           JOIN ops_cs_renewal_round_ends r ON r.stage = h.stage
           JOIN ops_cs_engagements e ON e.deal_id = h.deal_id
          ORDER BY e.engagement_id, h.entered_at",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out: HashMap<i64, Vec<String>> = HashMap::new();
    for row in rows {
        let (engagement_id, entered_at) = row?;
        out.entry(engagement_id).or_default().push(entered_at);
    }
    Ok(out)
}

/// 記録に結び付いた継続 MTG の行（RL42）。
struct LinkedRenewal {
    cs_meeting_id: i64,
    /// `hubspot`（ステージの記録から作った行）か `manual`（人の予定の行）。
    source: String,
    /// 結び付いた記録のキー（`hubspot` の行は `source_key`、人の行は `held_source_key`）。
    link: String,
    /// 人の実施の印（`ops_cs_meeting_held_marks`）があるか。
    marked: bool,
    /// ほかの表から参照されているか（`meeting_referenced`）。
    referenced: bool,
    /// 議事があるか。
    minutes: bool,
    /// もともとの案件の取引（`hubspot_deal_id`）。
    home_deal: Option<String>,
}

impl LinkedRenewal {
    /// `key` の記録に付け替えてよいか（RL45）。
    ///
    /// 今と同じ取引の記録ならよい。別の取引の記録には、参照の無い `hubspot` の行と、もともとその取引の
    /// 案件にあった人の行（議事のあるものを除く）だけを付け替える。それ以外を付け替えると、結び付けが
    /// 消えたときに、準備や議事が別の案件へ動く。
    fn can_relink(&self, key: &str) -> bool {
        let deal = key_parts(key).map(|(deal, _)| deal);
        key_parts(&self.link).map(|(deal, _)| deal) == deal
            || if self.source == "hubspot" {
                !self.referenced
            } else {
                !self.minutes && self.home_deal.as_deref() == deal
            }
    }
}

/// 案件の継続 MTG のうち、ステージの記録に結び付いた行を、残す行の順に並べる
/// （人の予定の行 → 参照のある行 → `cs_meeting_id` の小さい行）。
fn linked_renewals(conn: &Connection, engagement_id: i64) -> Result<Vec<LinkedRenewal>> {
    let mut stmt = conn.prepare(
        "SELECT m.cs_meeting_id, m.source,
                CASE WHEN m.source = 'hubspot' THEN m.source_key ELSE m.held_source_key END,
                EXISTS (SELECT 1 FROM ops_cs_meeting_held_marks k
                         WHERE k.cs_meeting_id = m.cs_meeting_id),
                EXISTS (SELECT 1 FROM ops_cs_minutes n WHERE n.cs_meeting_id = m.cs_meeting_id),
                (SELECT d.hubspot_deal_id FROM ops_cs_engagements e
                   JOIN ops_deals d ON d.deal_id = e.deal_id
                  WHERE e.engagement_id = COALESCE(m.moved_from_engagement_id, m.engagement_id))
           FROM ops_cs_meetings m
          WHERE m.engagement_id = ?1 AND m.kind = 'renewal'
            AND (m.source = 'hubspot' OR m.held_source_key IS NOT NULL)
          ORDER BY m.cs_meeting_id",
    )?;
    let rows = stmt.query_map(params![engagement_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, bool>(3)?,
            row.get::<_, bool>(4)?,
            row.get::<_, Option<String>>(5)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (cs_meeting_id, source, link, marked, minutes, home_deal) = row?;
        let referenced = meeting_referenced(conn, engagement_id, cs_meeting_id)?;
        out.push(LinkedRenewal {
            cs_meeting_id,
            source,
            link,
            marked,
            referenced,
            minutes,
            home_deal,
        });
    }
    out.sort_by_key(|row| (row.source != "manual", !row.referenced, row.cs_meeting_id));
    Ok(out)
}

/// 記録に結び付いた継続 MTG を、契約の回ごとに分ける（回の番号 → 残す行の順の行）。
fn linked_by_round(
    conn: &Connection,
    engagement_id: i64,
    rounds: &Rounds,
) -> Result<HashMap<usize, Vec<LinkedRenewal>>> {
    let mut by_round: HashMap<usize, Vec<LinkedRenewal>> = HashMap::new();
    for row in linked_renewals(conn, engagement_id)? {
        if let Some((deal, at)) = key_parts(&row.link) {
            let (_, round) = rounds.place(engagement_id, deal, at)?;
            by_round.entry(round).or_default().push(row);
        }
    }
    Ok(by_round)
}

/// 継続 MTG の行を、記録（`key`・`entered_at`）に結び付け直す（RL42）。
///
/// `hubspot` の行は `source_key`・`held_at`・`held_date` を、人の行は `held_source_key` を変える。
/// 人が実施を付けた行は人の時刻を正とし、`held_at`・`held_date` を変えない。
fn relink_renewal(
    conn: &Connection,
    row: &LinkedRenewal,
    key: &str,
    entered_at: &str,
) -> Result<()> {
    let held_date = time::jst_date(entered_at)?;
    if row.source == "hubspot" {
        conn.execute(
            "UPDATE ops_cs_meetings
                SET source_key = ?2, held_at = ?3, held_date = ?4
              WHERE cs_meeting_id = ?1",
            params![row.cs_meeting_id, key, entered_at, held_date],
        )?;
    } else if row.marked {
        conn.execute(
            "UPDATE ops_cs_meetings SET held_source_key = ?2 WHERE cs_meeting_id = ?1",
            params![row.cs_meeting_id, key],
        )?;
    } else {
        conn.execute(
            "UPDATE ops_cs_meetings
                SET held_source_key = ?2, held_at = ?3, held_date = ?4
              WHERE cs_meeting_id = ?1",
            params![row.cs_meeting_id, key, entered_at, held_date],
        )?;
    }
    Ok(())
}

/// 同じ回の別の記録に結び付いた継続 MTG の行があれば、`key` の記録に付け替える（RL42）。
/// 付け替える行は残す行の順でいちばん先の行。
///
/// 戻り値: その回の行が無ければ `None`、付け替えたら `Some(true)`、付け替えてはいけない行
/// （`LinkedRenewal::can_relink`）なら、その行をその回の 1 件としてそのまま残して `Some(false)`。
fn repoint_renewal(
    conn: &Connection,
    record: &HeldRecord,
    rounds: &Rounds,
    key: &str,
) -> Result<Option<bool>> {
    let mut by_round = linked_by_round(conn, record.engagement_id, rounds)?;
    let Some(target) = by_round
        .remove(&record.round)
        .and_then(|rows| rows.into_iter().next())
    else {
        return Ok(None);
    };
    if !target.can_relink(key) {
        return Ok(Some(false));
    }
    relink_renewal(conn, &target, key, &record.entered_at)?;
    Ok(Some(true))
}

/// 同じ契約の回に記録へ結び付いた継続 MTG が 2 件以上あれば、1 件にそろえる（RL42）。
///
/// 残す行は残す行の順でいちばん先の行。残さない行のうち参照の無い `hubspot` の行を消し、
/// 残した行が回の使う記録（`chosen`）に結び付いていなければ、空いた使う記録のキーに付け替える。
fn settle_renewal_rounds(
    conn: &Connection,
    rounds: &Rounds,
    chosen: &HashMap<(i64, usize), (String, String)>,
) -> Result<()> {
    for engagement_id in renewal_engagements(conn)? {
        for (round, rows) in linked_by_round(conn, engagement_id, rounds)? {
            if rows.len() < 2 {
                continue;
            }
            let mut rows = rows.into_iter();
            let Some(keep) = rows.next() else {
                continue;
            };
            for row in rows {
                if row.source == "hubspot" && !row.referenced {
                    conn.execute(
                        "DELETE FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
                        params![row.cs_meeting_id],
                    )?;
                }
            }
            if let Some((key, entered_at)) = chosen.get(&(engagement_id, round)) {
                if keep.link != *key && keep.can_relink(key) && !key_used(conn, key)? {
                    relink_renewal(conn, &keep, key, entered_at)?;
                }
            }
        }
    }
    Ok(())
}

/// 継続 MTG が記録に結び付いている案件（`engagement_id` の順）。
fn renewal_engagements(conn: &Connection) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT engagement_id FROM ops_cs_meetings
          WHERE kind = 'renewal' AND (source = 'hubspot' OR held_source_key IS NOT NULL)
          ORDER BY engagement_id",
    )?;
    let rows = stmt.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
}

/// 同じ契約の回に、記録へ結び付いた継続 MTG が 2 件以上残っている回の数（RL42）。
///
/// `sync_meetings` は人の予定の行と参照のある行を消さないので、そうした行が同じ回に重なると
/// 2 件以上のまま残る。CLI と毎日の取り込みが、0 でないときだけ出力する。
pub fn renewal_duplicates(conn: &Connection) -> Result<usize> {
    let rounds = Rounds::load(conn)?;
    let mut count = 0;
    for engagement_id in renewal_engagements(conn)? {
        count += linked_by_round(conn, engagement_id, &rounds)?
            .values()
            .filter(|rows| rows.len() >= 2)
            .count();
    }
    Ok(count)
}

/// 出力の末尾に足す ` renewal_duplicates=回の数`（0 なら空）。
pub fn duplicates_suffix(duplicates: usize) -> String {
    if duplicates == 0 {
        String::new()
    } else {
        format!(" renewal_duplicates={duplicates}")
    }
}

/// MTG がほかの表から参照されているか（準備・議事・宿題・実施の印・録画の区切り・MTG ごとの段階の記録）。
fn meeting_referenced(conn: &Connection, engagement_id: i64, cs_meeting_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_cs_prep_items WHERE cs_meeting_id = ?1)
             OR EXISTS (SELECT 1 FROM ops_cs_minutes WHERE cs_meeting_id = ?1)
             OR EXISTS (SELECT 1 FROM ops_cs_followup_tasks WHERE cs_meeting_id = ?1)
             OR EXISTS (SELECT 1 FROM ops_cs_meeting_held_marks WHERE cs_meeting_id = ?1)
             OR EXISTS (SELECT 1 FROM ops_cs_meeting_segments WHERE cs_meeting_id = ?1)
             OR EXISTS (SELECT 1 FROM ops_cs_step_marks s
                          JOIN ops_cs_step_defs d ON d.step_key = s.step_key
                         WHERE d.scope = 'meeting' AND s.engagement_id = ?2
                           AND s.scope_ref = CAST(?1 AS TEXT))",
        params![cs_meeting_id, engagement_id],
        |row| row.get(0),
    )?)
}

/// 実施の記録のキーが既に使われているか。
fn key_used(conn: &Connection, key: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM ops_cs_meetings
            WHERE (source = 'hubspot' AND source_key = ?1) OR held_source_key = ?1
         )",
        params![key],
        |row| row.get(0),
    )?)
}

/// 同じ案件・種類・回で、人が実施を付けた行（`held_at` が入っていて、`held_source_key` が NULL で、
/// `ops_cs_meeting_held_marks` に行があるもの）のうち、`held_at` がいちばん早い行。
///
/// `seq` は NULL どうしも同じとみなす。定期 MTG（`regular`）は回の番号を見ない（RL41）。
/// 同じ `held_at` なら `cs_meeting_id` の小さい行。
fn marked_meeting(
    conn: &Connection,
    engagement_id: i64,
    kind: &str,
    seq: Option<i64>,
) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT m.cs_meeting_id FROM ops_cs_meetings m
               JOIN ops_cs_meeting_held_marks k ON k.cs_meeting_id = m.cs_meeting_id
              WHERE m.engagement_id = ?1 AND m.kind = ?2 AND (m.seq IS ?3 OR m.kind = 'regular')
                AND m.held_at IS NOT NULL AND m.held_source_key IS NULL
              ORDER BY m.held_at, m.cs_meeting_id
              LIMIT 1",
            params![engagement_id, kind, seq],
            |row| row.get(0),
        )
        .optional()?)
}

/// 同じ案件・種類・回で、実施がまだ入っていない人の予定の行（`scheduled_at` がいちばん早い行）。
///
/// `seq` は NULL どうしも同じとみなす。定期 MTG（`regular`）は回の番号を見ない（RL41）。
/// `scheduled_at` が NULL の行は後ろに回す。
fn planned_meeting(
    conn: &Connection,
    engagement_id: i64,
    kind: &str,
    seq: Option<i64>,
) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT cs_meeting_id FROM ops_cs_meetings
              WHERE engagement_id = ?1 AND kind = ?2 AND (seq IS ?3 OR kind = 'regular')
                AND source = 'manual' AND held_at IS NULL
              ORDER BY scheduled_at IS NULL, scheduled_at, cs_meeting_id
              LIMIT 1",
            params![engagement_id, kind, seq],
            |row| row.get(0),
        )
        .optional()?)
}

fn engagement_exists(conn: &Connection, engagement_id: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_cs_engagements WHERE engagement_id = ?1)",
        params![engagement_id],
        |row| row.get(0),
    )?)
}

fn member_exists(conn: &Connection, member_id: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_members WHERE member_id = ?1)",
        params![member_id],
        |row| row.get(0),
    )?)
}

fn prep_kind_exists(conn: &Connection, kind: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_cs_prep_kinds WHERE kind = ?1)",
        params![kind],
        |row| row.get(0),
    )?)
}

fn meeting_exists(conn: &Connection, cs_meeting_id: i64) -> Result<bool> {
    Ok(meeting_engagement(conn, cs_meeting_id)?.is_some())
}

/// MTG が属する案件（知らない MTG なら `None`）。
fn meeting_engagement(conn: &Connection, cs_meeting_id: i64) -> Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT engagement_id FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
            params![cs_meeting_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// MTG の `held_at`（知らない MTG なら `None`、実施がまだ入っていなければ `Some(None)`）。
fn meeting_held_at(conn: &Connection, cs_meeting_id: i64) -> Result<Option<Option<String>>> {
    Ok(conn
        .query_row(
            "SELECT held_at FROM ops_cs_meetings WHERE cs_meeting_id = ?1",
            params![cs_meeting_id],
            |row| row.get(0),
        )
        .optional()?)
}

fn manual_key_exists(conn: &Connection, source_key: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM ops_cs_meetings WHERE source = 'manual' AND source_key = ?1
         )",
        params![source_key],
        |row| row.get(0),
    )?)
}

fn followup_key_exists(conn: &Connection, source_key: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_cs_followup_tasks WHERE source_key = ?1)",
        params![source_key],
        |row| row.get(0),
    )?)
}

/// 議事の状態（議事が無ければ `None`）。
fn minutes_status(conn: &Connection, cs_meeting_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT status FROM ops_cs_minutes WHERE cs_meeting_id = ?1",
            params![cs_meeting_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// 宿題の状態（宿題が無ければ `None`）。
fn followup_status(conn: &Connection, task_id: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT status FROM ops_cs_followup_tasks WHERE task_id = ?1",
            params![task_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// 宿題の状態を変える（1 トランザクション）。許されない変更はエラーで何も変えない。
///
/// `issued_at`・`closed_at` は、渡したときだけ書き換える（渡さなければ今の値を残す）。
fn change_followup_status(
    conn: &mut Connection,
    task_id: i64,
    allowed_from: &[&str],
    to: &str,
    issued_at: Option<&str>,
    closed_at: Option<&str>,
) -> Result<()> {
    let tx = conn.transaction()?;
    let Some(current) = followup_status(&tx, task_id)? else {
        bail!("知らない宿題です（task_id {task_id}）");
    };
    if !allowed_from.contains(&current.as_str()) {
        bail!("この状態からは変更できません（task_id {task_id}・今の状態 {current}）");
    }
    tx.execute(
        "UPDATE ops_cs_followup_tasks
            SET status = ?2, issued_at = COALESCE(?3, issued_at), closed_at = COALESCE(?4, closed_at)
          WHERE task_id = ?1",
        params![task_id, to, issued_at, closed_at],
    )?;
    tx.commit()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 単体テスト（DB を使わない純粋な計算）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn followup(task_id: i64, due_date: Option<&str>) -> OpenFollowup {
        OpenFollowup {
            task_id,
            engagement_id: 1,
            cs_meeting_id: 1,
            party: "us".to_string(),
            title: "架空の宿題".to_string(),
            due_date: due_date.map(str::to_string),
            status: "draft".to_string(),
            issued_at: None,
            overdue: false,
        }
    }

    #[test]
    fn 実施の記録のキーの形() {
        assert_eq!(
            record_key("r5-d-1", "52016154", "2027-01-20T05:00:00Z"),
            "stage:r5-d-1:52016154:2027-01-20T05:00:00Z"
        );
    }

    #[test]
    fn 準備の状態の順() {
        assert_eq!(prep_status_rank("not_started"), Some(0));
        assert_eq!(prep_status_rank("drafting"), Some(1));
        assert_eq!(prep_status_rank("ready"), Some(2));
        assert_eq!(prep_status_rank("used"), Some(3));
        assert_eq!(prep_status_rank("xyz"), None);
        assert_eq!(prep_status_rank(""), None);
    }

    #[test]
    fn 外部の参照の組み合わせ() {
        assert!(check_external("none", None).is_ok());
        assert!(check_external("none", Some("https://example.invalid/")).is_err());
        assert!(check_external("url", Some("https://example.invalid/deck")).is_ok());
        assert!(check_external("url", Some("http://example.invalid/")).is_err());
        assert!(check_external("url", Some("")).is_err());
        assert!(check_external("url", None).is_err());
        assert!(check_external("jobgen_auto_run", Some("run-1")).is_ok());
        assert!(check_external("jobgen_auto_run", Some("")).is_err());
        assert!(check_external("jobgen_auto_run", None).is_err());
        assert!(check_external("report_slides", Some("slides-1")).is_ok());
        assert!(check_external("report_slides", Some("")).is_err());
        assert!(check_external("xyz", None).is_err());
    }

    #[test]
    fn 議事を作った人の形() {
        assert!(is_auto_produced_by("auto:v1"));
        assert!(is_auto_produced_by("auto:v12"));
        assert!(!is_auto_produced_by("auto:v"));
        assert!(!is_auto_produced_by("auto:v1a"));
        assert!(!is_auto_produced_by("auto:1"));
        assert!(!is_auto_produced_by("bot"));
        assert!(!is_auto_produced_by("m-006"));
    }

    #[test]
    fn 業務日の形() {
        assert!(parse_business_date("2027-01-27").is_ok());
        assert!(parse_business_date("2027-1-27").is_err());
        assert!(parse_business_date("2027-02-30").is_err());
        assert!(parse_business_date("2027-01-27T00:00:00Z").is_err());
        assert!(parse_business_date("").is_err());
    }

    #[test]
    fn 当日は期限切れでない() {
        assert!(!is_overdue(Some("2027-01-27"), "2027-01-27"));
        assert!(is_overdue(Some("2027-01-27"), "2027-01-28"));
        assert!(!is_overdue(Some("2027-01-27"), "2027-01-26"));
        assert!(!is_overdue(None, "2027-01-28"));
    }

    #[test]
    fn 未完了の宿題は期限の早い順で期限なしは最後() {
        let mut rows = vec![
            followup(3, None),
            followup(2, Some("2027-01-27")),
            followup(1, Some("2027-01-27")),
            followup(5, Some("2027-01-22")),
            followup(4, None),
        ];
        sort_open_followups(&mut rows);
        assert_eq!(
            rows.iter().map(|row| row.task_id).collect::<Vec<_>>(),
            vec![5, 1, 2, 3, 4]
        );
    }
}
