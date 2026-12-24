//! Zoom の録画と取引の結び付け（RL07、版 `link:v1`）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL07-recording-deal-linking.md`
//! 設計: `docs/architecture/rikurozi-ops-data-foundation.md` §3.6・§5
//!
//! - 判定は HR_HR の商談メモの結び付け（`crate::deal_note::link`、PR #577）の `link_one` と
//!   `resolve_same_day` を **そのまま呼ぶ**。社名の比べ方・予定の 30 分・宛名の決まりはここに書き写さない。
//! - ここに書くのは、表から `link_one` の入力を作ること、結果をこの基盤の値に読み替えること、
//!   この基盤が足す 3 つの決まり（社内だけ・同じ日の案内が無い社名・参加者を取れていない）だけ。
//! - 人が決めた結び付け（`method = 'manual'`）は自動で上書きしない。
//! - 件名・参加者名・宛名はエラーにもログにも出さない（ID と理由コードだけ）。

use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::deal_note::link::{link_one, resolve_same_day, Cand, LinkInput, LinkResult};

use super::db::sqlite_reason;
use super::time;

/// 結び付けの決まりの版（`ops_segment_links.rule`）。
pub const RULE: &str = "link:v1";
/// 自動で決めたときの `decided_by`。
const DECIDED_BY_AUTO: &str = "auto:link:v1";
/// 人が決めたときの `rule`。
const RULE_MANUAL: &str = "manual";

/// CS の MTG と録画の開始の差がこれ以内なら対応させる（ちょうど 2 時間は入る）。
const CS_MEETING_WINDOW_SEC: i64 = 2 * 60 * 60;

/// `link_one` の `zoom_id_check` のうち、この基盤が足す決まりに使う文言。
const CHECK_COMPANY: &str = "社名で特定";

/// この基盤が足す理由コード。
pub const REASON_INTERNAL_ONLY: &str = "internal_only";
pub const REASON_COMPANY_WITHOUT_SAME_DAY: &str = "company_without_same_day_invitation";
pub const REASON_PARTICIPANTS_NOT_FETCHED: &str = "participants_not_fetched";
pub const REASON_NO_INVITATION: &str = "no_invitation";
pub const REASON_MANUAL: &str = "manual";
pub const REASON_MANUAL_INTERNAL: &str = "manual_internal";

/// 区切りの状態（`ops_segment_links.status`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkStatus {
    Linked,
    Pending,
    InternalOnly,
}

impl LinkStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            LinkStatus::Linked => "linked",
            LinkStatus::Pending => "pending",
            LinkStatus::InternalOnly => "internal_only",
        }
    }
}

/// 読み替えの表（`zoom_id_check` → status・reason_code）。#577 の文言と同じ 14 個。
const CHECK_TABLE: [(&str, LinkStatus, &str); 14] = [
    ("社名で特定", LinkStatus::Linked, "company"),
    ("社名と予定で特定", LinkStatus::Linked, "company_schedule"),
    ("予定と宛名で特定", LinkStatus::Linked, "schedule_recipient"),
    ("予定で特定", LinkStatus::Linked, "schedule"),
    ("同日と宛名で特定", LinkStatus::Linked, "same_day_recipient"),
    (
        "会議IDが表に無い",
        LinkStatus::Pending,
        REASON_NO_INVITATION,
    ),
    (
        "社名と予定が別の取引",
        LinkStatus::Pending,
        "company_schedule_conflict",
    ),
    ("社名が複数", LinkStatus::Pending, "company_multiple"),
    (
        "同じ社名の取引が複数",
        LinkStatus::Pending,
        "same_company_multiple",
    ),
    (
        "社名が候補に無い",
        LinkStatus::Pending,
        "company_not_in_candidates",
    ),
    (
        "予定と宛名が別の取引",
        LinkStatus::Pending,
        "schedule_recipient_conflict",
    ),
    (
        "同じ時刻の候補が複数",
        LinkStatus::Pending,
        "schedule_multiple",
    ),
    ("決め手が無い", LinkStatus::Pending, "no_decisive_clue"),
    (
        "同じ取引に別の録画",
        LinkStatus::Pending,
        "same_day_duplicate",
    ),
];

/// `zoom_id_check` をこの基盤の status・reason_code に読み替える。表に無い文言はエラー
/// （#577 の文言が変わったことに気づくため。文言そのものはエラーに出さない）。
pub fn map_check(check: &str) -> Result<(LinkStatus, &'static str)> {
    CHECK_TABLE
        .iter()
        .find(|(text, _, _)| *text == check)
        .map(|(_, status, reason)| (*status, *reason))
        .ok_or_else(|| {
            anyhow!("結び付けの結果の読み替えの表に無い文言です（#577 の決まりが変わった可能性）")
        })
}

/// `link_segments` の件数（`ops_segment_links` の全部。人が決めた行も入る）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LinkSummary {
    pub linked: usize,
    pub pending: usize,
    pub internal_only: usize,
    /// CS の MTG が同じ近さで 2 つ以上あって対応させなかった区切りの数。
    pub cs_meeting_ambiguous: usize,
}

// ---------------------------------------------------------------------------
// 読んだ行
// ---------------------------------------------------------------------------

/// 結び付ける区切り 1 つ（録画の情報つき）。
#[derive(Debug, Clone)]
struct SegmentRow {
    segment_id: i64,
    recording_id: i64,
    zoom_meeting_id: String,
    topic: Option<String>,
    start_at: String,
    start_date: String,
    participants_fetched: bool,
}

/// 参加者 1 人。
#[derive(Debug, Clone)]
pub(super) struct Participant {
    pub display_name: Option<String>,
    pub is_internal: bool,
}

/// `LinkInput` の中身（`LinkInput` は借用なので、持ち主の値をここに置く）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InputParts {
    pub meeting_id: String,
    pub start_jst: String,
    pub topic: String,
    pub guest_names: Vec<String>,
}

impl InputParts {
    fn as_input(&self) -> LinkInput<'_> {
        LinkInput {
            meeting_id: &self.meeting_id,
            start_jst: &self.start_jst,
            topic: &self.topic,
            guest_names: self.guest_names.clone(),
        }
    }
}

/// 録画から `link_one` の入力を作る。`guest_names` は社外の参加者の表示名（参加者を取れていなければ空）。
pub(super) fn input_parts(
    zoom_meeting_id: &str,
    topic: Option<&str>,
    start_at: &str,
    participants_fetched: bool,
    participants: &[Participant],
) -> Result<InputParts> {
    let guest_names = if participants_fetched {
        participants
            .iter()
            .filter(|p| !p.is_internal)
            .filter_map(|p| p.display_name.clone())
            .collect()
    } else {
        Vec::new()
    };
    Ok(InputParts {
        meeting_id: zoom_meeting_id.to_string(),
        start_jst: jst_minute(start_at)?,
        topic: topic.unwrap_or("").to_string(),
        guest_names,
    })
}

/// 案内 1 通。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Invitation {
    pub invitation_id: i64,
    pub deal_id: i64,
    pub occurrence_key: String,
    pub scheduled_at: String,
    pub scheduled_date: String,
    pub recipient_names: Option<String>,
    pub sent_at: Option<String>,
    pub source_updated_at: Option<String>,
    /// 予定の時刻が分かるか（`scheduled_time_known`）。false なら `scheduled_at` の 0 時は仮の値（RL40c）。
    pub time_known: bool,
}

/// 取引の今の値（`Cand` に使う）。
#[derive(Debug, Clone)]
pub(super) struct DealInfo {
    pub name: String,
    pub pipeline: String,
    pub stage: String,
}

/// 1 つの区切りの決定。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decision {
    segment_id: i64,
    status: LinkStatus,
    deal_id: Option<i64>,
    reason_code: String,
    candidates: BTreeSet<i64>,
}

// ---------------------------------------------------------------------------
// 純粋な計算（DB を使わない）
// ---------------------------------------------------------------------------

/// 同じ (取引, 回) の案内のうち最新の 1 通だけを残す。
///
/// 最新は `source_updated_at`（無ければ `sent_at`）がいちばん新しいもの、同じ・両方無いなら
/// `invitation_id` が最大のもの。値の無い案内は値のある案内より古いとみなす（設計役の案）。
pub(super) fn latest_per_occurrence(invitations: &[Invitation]) -> Vec<&Invitation> {
    let mut best: BTreeMap<(i64, &str), &Invitation> = BTreeMap::new();
    for inv in invitations {
        let key = (inv.deal_id, inv.occurrence_key.as_str());
        let newer = match best.get(&key) {
            None => true,
            Some(current) => freshness(inv) > freshness(current),
        };
        if newer {
            best.insert(key, inv);
        }
    }
    best.into_values().collect()
}

/// 案内の新しさの比べ方（`None` は `Some` より小さい）。
fn freshness(inv: &Invitation) -> (Option<&str>, i64) {
    (
        inv.source_updated_at.as_deref().or(inv.sent_at.as_deref()),
        inv.invitation_id,
    )
}

/// 1 つの取引の回（最新の案内）の中から、その録画に当てる回を 1 つ選ぶ。
///
/// 録画と同じ業務日の回があれば、予定の時刻が録画の開始にいちばん近い回（同じなら `occurrence_key` の順）。
/// 時刻が分からない回（仮の 0 時）は、同じ日の時刻が分かる回より後に回す（RL40c）。
/// 無ければ予定がいちばん新しい回（同じなら `occurrence_key` の順）。録画より後の回が選ばれることもあるが、
/// `link_one` は同じ日の回しか予定・宛名に使わず、決まり 5 も日付が違えば同じ結果になるので、結果は変わらない。
pub(super) fn choose_occurrence<'a>(
    occurrences: &[&'a Invitation],
    start_at: &str,
    start_date: &str,
) -> Result<Option<&'a Invitation>> {
    let start = time::parse_utc(start_at)?;
    let mut same_day: Option<(i64, &'a Invitation)> = None;
    for inv in occurrences.iter().copied() {
        if inv.scheduled_date != start_date {
            continue;
        }
        // 時刻が分からない回の差は使わない（どれも同じ差として扱い、`occurrence_key` の順にする）。
        let gap = if inv.time_known {
            (time::parse_utc(&inv.scheduled_at)? - start)
                .num_seconds()
                .abs()
        } else {
            i64::MAX
        };
        let better = match same_day {
            None => true,
            Some((best_gap, best)) => {
                gap < best_gap || (gap == best_gap && inv.occurrence_key < best.occurrence_key)
            }
        };
        if better {
            same_day = Some((gap, inv));
        }
    }
    if let Some((_, inv)) = same_day {
        return Ok(Some(inv));
    }
    let mut latest: Option<&'a Invitation> = None;
    for inv in occurrences.iter().copied() {
        let better = match latest {
            None => true,
            Some(best) => {
                let a = time::parse_utc(&inv.scheduled_at)?;
                let b = time::parse_utc(&best.scheduled_at)?;
                a > b || (a == b && inv.occurrence_key < best.occurrence_key)
            }
        };
        if better {
            latest = Some(inv);
        }
    }
    Ok(latest)
}

/// UTC の時刻を日本時間にする。
fn to_jst(s: &str) -> Result<DateTime<Utc>> {
    Ok(time::parse_utc(s)? + Duration::hours(9))
}

/// UTC の時刻を日本時間の `HH:MM` にする（`Cand.jikan`）。
pub(super) fn jst_hhmm(s: &str) -> Result<String> {
    Ok(to_jst(s)?.format("%H:%M").to_string())
}

/// UTC の時刻を日本時間の `YYYY-MM-DDTHH:MM` にする（`LinkInput.start_jst`）。
pub(super) fn jst_minute(s: &str) -> Result<String> {
    Ok(to_jst(s)?.format("%Y-%m-%dT%H:%M").to_string())
}

/// 選んだ回から `link_one` の候補 `Cand` を作る。
///
/// 時刻が分からない回は `jikan` を空にする。#577 は時刻が読めない取引を予定の手がかりに使わない
/// （`time_diff_min` が `None`）ので、仮の 0 時で「予定が合う」にならないようにそろえる（RL40c）。
pub(super) fn build_cand(deal_id: i64, deal: &DealInfo, occurrence: &Invitation) -> Result<Cand> {
    let mail_persons = occurrence
        .recipient_names
        .as_deref()
        .map(|names| {
            names
                .split('、')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    Ok(Cand {
        deal_id: deal_id.to_string(),
        dealname: deal.name.clone(),
        meeting_date: occurrence.scheduled_date.clone(),
        pipeline: deal.pipeline.clone(),
        mail_persons,
        owner_id: String::new(),
        dealstage: deal.stage.clone(),
        jikan: if occurrence.time_known {
            jst_hhmm(&occurrence.scheduled_at)?
        } else {
            String::new()
        },
    })
}

/// `LinkResult.candidates`（`"id:取引名 / id:取引名"`）から deal_id を読む。
///
/// 文字列を ` / ` で区切らず、その部屋の候補 `pool`（`link_one` に渡した `Cand`）から
/// #577 の `short_list` と同じ `id:取引名の先頭 20 文字` を作り、先頭から当てはまるものを順に取る
/// （取引名に ` / ` や `:` が入っていても読み違えない）。当てはまる候補が無ければエラー（取引名はエラーに出さない）。
pub fn parse_candidates(text: &str, pool: &[Cand]) -> Result<BTreeSet<i64>> {
    let mut out = BTreeSet::new();
    if text.is_empty() {
        return Ok(out);
    }
    let labels: Vec<(String, &str)> = pool
        .iter()
        .map(|c| {
            (
                format!(
                    "{}:{}",
                    c.deal_id,
                    c.dealname.chars().take(20).collect::<String>()
                ),
                c.deal_id.as_str(),
            )
        })
        .collect();
    let mut rest = text;
    loop {
        // 当てはまる候補のうち、いちばん長いもの（後ろが終わりか ` / `）。
        let found = labels
            .iter()
            .filter(|(label, _)| {
                rest.strip_prefix(label.as_str())
                    .is_some_and(|after| after.is_empty() || after.starts_with(" / "))
            })
            .max_by_key(|(label, _)| label.len());
        let Some((label, deal_id)) = found else {
            bail!("結び付けの候補がこの部屋の取引に当てはまりません");
        };
        let id: i64 = deal_id
            .parse()
            .map_err(|_| anyhow!("結び付けの候補の取引 ID が読めません"))?;
        out.insert(id);
        rest = &rest[label.len()..];
        match rest.strip_prefix(" / ") {
            Some(next) => rest = next,
            None => break,
        }
    }
    Ok(out)
}

/// 区切りの結果 1 つ（社内だけ、または `link_one` の結果と付け足しの決まりの上書き）。
#[derive(Debug, Clone)]
enum Outcome {
    InternalOnly,
    Linked {
        result: Box<LinkResult>,
        /// 上書き（この基盤の決まりで保留にしたときの理由と候補）。
        override_: Option<(String, BTreeSet<i64>)>,
        /// その部屋の候補（`link_one` に渡した `Cand`。保留の候補を読むのに使う）。
        pool: Vec<Cand>,
    },
}

/// `link_one` の結果に、この基盤が足す 2 つの決まり（社名だけで同じ日の案内が無い・参加者を取れていない）を当てる。
///
/// 戻り値は上書き（無ければ `link_one` の結果のまま）。`chosen_date` は社名で決めた取引に当てた回の業務日。
fn local_rules(
    result: &LinkResult,
    start_date: &str,
    chosen_date: Option<&str>,
    participants_fetched: bool,
    known: &HashSet<i64>,
    pool: &[Cand],
) -> Result<Option<(String, BTreeSet<i64>)>> {
    let mut override_: Option<(String, BTreeSet<i64>)> = None;
    // 5. 社名だけで同じ日の案内が無い。
    if result.zoom_id_check == CHECK_COMPANY && chosen_date != Some(start_date) {
        let deal_id = parse_deal_id(&result.deal_id, known)?;
        override_ = Some((
            REASON_COMPANY_WITHOUT_SAME_DAY.to_string(),
            BTreeSet::from([deal_id]),
        ));
    }
    // 6. 参加者を取れていない（ここまでの結果が保留なら。案内の無い部屋も含む。設計 §5 の 4）。
    if !participants_fetched {
        let pending_now = override_.is_some() || !result.linked();
        if pending_now {
            let candidates = match override_.take() {
                Some((_, candidates)) => candidates,
                None => parse_candidates(&result.candidates, pool)?,
            };
            override_ = Some((REASON_PARTICIPANTS_NOT_FETCHED.to_string(), candidates));
        }
    }
    Ok(override_)
}

/// `LinkResult.deal_id` を数に戻す（知らない取引ならエラー）。
fn parse_deal_id(text: &str, known: &HashSet<i64>) -> Result<i64> {
    let id: i64 = text
        .parse()
        .map_err(|_| anyhow!("結び付けの結果の取引 ID が読めません"))?;
    if !known.contains(&id) {
        bail!("結び付けの結果が知らない取引です（deal_id={id}）");
    }
    Ok(id)
}

/// 結果を決定にする。読み替えの表と `linked()` が食い違えばエラー。
fn to_decision(segment_id: i64, outcome: &Outcome, known: &HashSet<i64>) -> Result<Decision> {
    match outcome {
        Outcome::InternalOnly => Ok(Decision {
            segment_id,
            status: LinkStatus::InternalOnly,
            deal_id: None,
            reason_code: REASON_INTERNAL_ONLY.to_string(),
            candidates: BTreeSet::new(),
        }),
        Outcome::Linked {
            result,
            override_,
            pool,
        } => {
            let (status, reason) = map_check(&result.zoom_id_check)?;
            if (status == LinkStatus::Linked) != result.linked() {
                bail!(
                    "結び付けの結果の読み替えと確からしさが食い違います（segment_id={segment_id}）"
                );
            }
            if let Some((reason, candidates)) = override_ {
                return Ok(Decision {
                    segment_id,
                    status: LinkStatus::Pending,
                    deal_id: None,
                    reason_code: reason.clone(),
                    candidates: candidates.clone(),
                });
            }
            if status == LinkStatus::Linked {
                return Ok(Decision {
                    segment_id,
                    status,
                    deal_id: Some(parse_deal_id(&result.deal_id, known)?),
                    reason_code: reason.to_string(),
                    candidates: BTreeSet::new(),
                });
            }
            let candidates = if reason == REASON_NO_INVITATION {
                BTreeSet::new()
            } else {
                parse_candidates(&result.candidates, pool)?
            };
            Ok(Decision {
                segment_id,
                status,
                deal_id: None,
                reason_code: reason.to_string(),
                candidates,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// DB
// ---------------------------------------------------------------------------

/// 録画の区切りを取引に結び付ける（版 `link:v1`）。
///
/// - 1 トランザクションで、自動の結び付けとその候補を全部消してから作り直す。人が決めた区切りには触らない。
/// - 最後に CS の MTG と区切りの対応（`ops_cs_meeting_segments`）を全部作り直す。
/// - 読み替えの表に無い文言・知らない取引が出たらエラーで、何も書かない。
/// - 戻り値の件数は `ops_segment_links` の全部（人が決めた行も入る）。
pub fn link_segments(conn: &mut Connection, now: &str) -> Result<LinkSummary> {
    time::parse_utc(now)?;
    let tx = conn.transaction()?;
    let db_err = |what: &str, e: rusqlite::Error| anyhow!("{what}（{}）", sqlite_reason(&e));

    tx.execute(
        "DELETE FROM ops_segment_link_candidates
          WHERE segment_id NOT IN (SELECT segment_id FROM ops_segment_links WHERE method = 'manual')",
        [],
    )
    .map_err(|e| db_err("結び付けの候補を消せません", e))?;
    tx.execute("DELETE FROM ops_segment_links WHERE method = 'auto'", [])
        .map_err(|e| db_err("自動の結び付けを消せません", e))?;

    let segments = read_segments(&tx)?;
    let participants = read_participants(&tx)?;
    let invitations = read_invitations(&tx)?;
    let deals = read_deals(&tx, &invitations)?;
    let known: HashSet<i64> = deals.keys().copied().collect();
    let existing = read_manual_linked(&tx)?;

    // 区切りごとに link_one まで。
    let mut outcomes: Vec<(SegmentRow, Outcome)> = Vec::with_capacity(segments.len());
    for seg in segments {
        let people = participants
            .get(&seg.recording_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        // 1. 社内だけ。
        if seg.participants_fetched && !people.is_empty() && people.iter().all(|p| p.is_internal) {
            outcomes.push((seg, Outcome::InternalOnly));
            continue;
        }
        // 2. 回を選ぶ・3. 入力を作る。
        let room_invitations = invitations
            .get(&seg.zoom_meeting_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let latest = latest_per_occurrence(room_invitations);
        let mut by_deal: BTreeMap<i64, Vec<&Invitation>> = BTreeMap::new();
        for inv in latest {
            by_deal.entry(inv.deal_id).or_default().push(inv);
        }
        let mut cands = Vec::with_capacity(by_deal.len());
        let mut chosen_dates: HashMap<i64, String> = HashMap::new();
        for (deal_id, occurrences) in &by_deal {
            let Some(occurrence) = choose_occurrence(occurrences, &seg.start_at, &seg.start_date)?
            else {
                continue;
            };
            let deal = deals
                .get(deal_id)
                .ok_or_else(|| anyhow!("案内の取引がありません（deal_id={deal_id}）"))?;
            cands.push(build_cand(*deal_id, deal, occurrence)?);
            chosen_dates.insert(*deal_id, occurrence.scheduled_date.clone());
        }
        let mut zmap: HashMap<String, Vec<Cand>> = HashMap::new();
        if !cands.is_empty() {
            zmap.insert(seg.zoom_meeting_id.clone(), cands.clone());
        }
        let parts = input_parts(
            &seg.zoom_meeting_id,
            seg.topic.as_deref(),
            &seg.start_at,
            seg.participants_fetched,
            people,
        )?;
        // 4. link_one。
        let result = link_one(&parts.as_input(), &zmap);
        // 読み替えの表に無い文言はここで止める（何も書かない）。
        map_check(&result.zoom_id_check)?;
        // 5・6. この基盤の決まり。
        let chosen_date = result
            .deal_id
            .parse::<i64>()
            .ok()
            .and_then(|id| chosen_dates.get(&id))
            .map(String::as_str);
        let override_ = local_rules(
            &result,
            &seg.start_date,
            chosen_date,
            seg.participants_fetched,
            &known,
            &cands,
        )?;
        outcomes.push((
            seg,
            Outcome::Linked {
                result: Box::new(result),
                override_,
                pool: cands,
            },
        ));
    }

    // 同じ日の重複（上書きで保留にした区切りは渡さない。resolve_same_day は結び付いた結果しか見ない）。
    {
        let mut links: Vec<(String, &mut LinkResult)> = outcomes
            .iter_mut()
            .filter_map(|(seg, outcome)| match outcome {
                Outcome::Linked {
                    result,
                    override_: None,
                    ..
                } => Some((seg.start_date.clone(), result.as_mut())),
                _ => None,
            })
            .collect();
        resolve_same_day(&mut links, &existing);
    }

    let decisions = outcomes
        .iter()
        .map(|(seg, outcome)| to_decision(seg.segment_id, outcome, &known))
        .collect::<Result<Vec<_>>>()?;
    write_decisions(&tx, &decisions, now)?;
    let cs_meeting_ambiguous = rebuild_cs_meeting_segments(&tx)?;
    let mut summary = count_links(&tx)?;
    summary.cs_meeting_ambiguous = cs_meeting_ambiguous;
    tx.commit()
        .map_err(|e| db_err("結び付けを確定できません", e))?;
    Ok(summary)
}

/// 人が区切りの結び付けを決める。
///
/// `deal_id` があれば linked（`manual`）、無ければ internal_only（`manual_internal`）。候補は消す。
/// 知らない区切り・取引・メンバーはエラー。
pub fn set_link_manual(
    conn: &mut Connection,
    segment_id: i64,
    deal_id: Option<i64>,
    member_id: &str,
    now: &str,
) -> Result<()> {
    time::parse_utc(now)?;
    let tx = conn.transaction()?;
    if !exists(
        &tx,
        "SELECT 1 FROM ops_meeting_segments WHERE segment_id = ?1",
        segment_id,
    )? {
        bail!("知らない区切りです（segment_id={segment_id}）");
    }
    if let Some(deal_id) = deal_id {
        if !exists(&tx, "SELECT 1 FROM ops_deals WHERE deal_id = ?1", deal_id)? {
            bail!("知らない取引です（deal_id={deal_id}）");
        }
    }
    let member: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM ops_members WHERE member_id = ?1",
            params![member_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("メンバーを読めません（{}）", sqlite_reason(&e)))?;
    if member.is_none() {
        bail!("知らないメンバーです");
    }
    let (status, reason) = match deal_id {
        Some(_) => (LinkStatus::Linked, REASON_MANUAL),
        None => (LinkStatus::InternalOnly, REASON_MANUAL_INTERNAL),
    };
    tx.execute(
        "DELETE FROM ops_segment_link_candidates WHERE segment_id = ?1",
        params![segment_id],
    )
    .map_err(|e| anyhow!("候補を消せません（{}）", sqlite_reason(&e)))?;
    tx.execute(
        "INSERT INTO ops_segment_links
           (segment_id, deal_id, status, reason_code, method, rule, decided_by, decided_at)
         VALUES (?1, ?2, ?3, ?4, 'manual', ?5, ?6, ?7)
         ON CONFLICT (segment_id) DO UPDATE SET
           deal_id = excluded.deal_id, status = excluded.status, reason_code = excluded.reason_code,
           method = excluded.method, rule = excluded.rule, decided_by = excluded.decided_by,
           decided_at = excluded.decided_at",
        params![
            segment_id,
            deal_id,
            status.as_str(),
            reason,
            RULE_MANUAL,
            member_id,
            now
        ],
    )
    .map_err(|e| anyhow!("結び付けを書けません（{}）", sqlite_reason(&e)))?;
    tx.commit()?;
    Ok(())
}

/// `sql`（`?1` に id）が 1 行でも返すか。
fn exists(tx: &Transaction, sql: &str, id: i64) -> Result<bool> {
    tx.query_row(sql, params![id], |_| Ok(()))
        .optional()
        .map(|row| row.is_some())
        .map_err(|e| anyhow!("読めません（{}）", sqlite_reason(&e)))
}

/// 人が決めていない区切り（区切りの番号の順）。
fn read_segments(tx: &Transaction) -> Result<Vec<SegmentRow>> {
    let mut stmt = tx
        .prepare(
            "SELECT s.segment_id, r.recording_id, r.zoom_meeting_id, r.topic, r.start_at, r.start_date,
                    r.participants_status
               FROM ops_meeting_segments s
               JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
              WHERE s.segment_id NOT IN (SELECT segment_id FROM ops_segment_links WHERE method = 'manual')
              ORDER BY s.segment_id",
        )
        .map_err(|e| anyhow!("録画を読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SegmentRow {
                segment_id: row.get(0)?,
                recording_id: row.get(1)?,
                zoom_meeting_id: row.get(2)?,
                topic: row.get(3)?,
                start_at: row.get(4)?,
                start_date: row.get(5)?,
                participants_fetched: row.get::<_, String>(6)? == "fetched",
            })
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| anyhow!("録画を読めません（{}）", sqlite_reason(&e)))?;
    Ok(rows)
}

/// 参加者（録画ごと、seq の順）。
fn read_participants(tx: &Transaction) -> Result<HashMap<i64, Vec<Participant>>> {
    let mut stmt = tx
        .prepare(
            "SELECT recording_id, display_name, is_internal
               FROM ops_meeting_participants ORDER BY recording_id, seq",
        )
        .map_err(|e| anyhow!("参加者を読めません（{}）", sqlite_reason(&e)))?;
    let mut out: HashMap<i64, Vec<Participant>> = HashMap::new();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                Participant {
                    display_name: row.get(1)?,
                    is_internal: row.get::<_, i64>(2)? == 1,
                },
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| anyhow!("参加者を読めません（{}）", sqlite_reason(&e)))?;
    for (recording_id, participant) in rows {
        out.entry(recording_id).or_default().push(participant);
    }
    Ok(out)
}

/// 案内（部屋の番号ごと）。
fn read_invitations(tx: &Transaction) -> Result<HashMap<String, Vec<Invitation>>> {
    let mut stmt = tx
        .prepare(
            "SELECT invitation_id, deal_id, zoom_meeting_id, occurrence_key, scheduled_at, scheduled_date,
                    recipient_names, sent_at, source_updated_at, scheduled_time_known
               FROM ops_meeting_invitations ORDER BY invitation_id",
        )
        .map_err(|e| anyhow!("案内を読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(2)?,
                Invitation {
                    invitation_id: row.get(0)?,
                    deal_id: row.get(1)?,
                    occurrence_key: row.get(3)?,
                    scheduled_at: row.get(4)?,
                    scheduled_date: row.get(5)?,
                    recipient_names: row.get(6)?,
                    sent_at: row.get(7)?,
                    source_updated_at: row.get(8)?,
                    time_known: row.get::<_, i64>(9)? != 0,
                },
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| anyhow!("案内を読めません（{}）", sqlite_reason(&e)))?;
    let mut out: HashMap<String, Vec<Invitation>> = HashMap::new();
    for (room, inv) in rows {
        out.entry(room).or_default().push(inv);
    }
    Ok(out)
}

/// 案内のある取引の今の値。
fn read_deals(
    tx: &Transaction,
    invitations: &HashMap<String, Vec<Invitation>>,
) -> Result<HashMap<i64, DealInfo>> {
    let ids: BTreeSet<i64> = invitations
        .values()
        .flatten()
        .map(|inv| inv.deal_id)
        .collect();
    let mut stmt = tx
        // RL40: 受け渡しの取引名（`ops_meeting_deal_names`）があればそれを使う。無ければ `ops_deals.name`。
        .prepare(
            "SELECT COALESCE(n.name, d.name), d.pipeline, d.stage
               FROM ops_deals d LEFT JOIN ops_meeting_deal_names n ON n.deal_id = d.deal_id
              WHERE d.deal_id = ?1",
        )
        .map_err(|e| anyhow!("取引を読めません（{}）", sqlite_reason(&e)))?;
    let mut out = HashMap::with_capacity(ids.len());
    for id in ids {
        let deal = stmt
            .query_row(params![id], |row| {
                Ok(DealInfo {
                    name: row.get(0)?,
                    pipeline: row.get(1)?,
                    stage: row.get(2)?,
                })
            })
            .map_err(|e| anyhow!("取引を読めません（deal_id={id}、{}）", sqlite_reason(&e)))?;
        out.insert(id, deal);
    }
    Ok(out)
}

/// 人が決めた linked の (deal_id, 録画の業務日)。`resolve_same_day` の `existing` に渡す。
fn read_manual_linked(tx: &Transaction) -> Result<HashSet<(String, String)>> {
    let mut stmt = tx
        .prepare(
            "SELECT l.deal_id, r.start_date
               FROM ops_segment_links l
               JOIN ops_meeting_segments s ON s.segment_id = l.segment_id
               JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
              WHERE l.method = 'manual' AND l.status = 'linked'",
        )
        .map_err(|e| anyhow!("人が決めた結び付けを読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?.to_string(), row.get::<_, String>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<HashSet<_>>>())
        .map_err(|e| anyhow!("人が決めた結び付けを読めません（{}）", sqlite_reason(&e)))?;
    Ok(rows)
}

/// 決定を書く（自動の行と候補）。
fn write_decisions(tx: &Transaction, decisions: &[Decision], now: &str) -> Result<()> {
    let mut link = tx
        .prepare(
            "INSERT INTO ops_segment_links
               (segment_id, deal_id, status, reason_code, method, rule, decided_by, decided_at)
             VALUES (?1, ?2, ?3, ?4, 'auto', ?5, ?6, ?7)",
        )
        .map_err(|e| anyhow!("結び付けを書けません（{}）", sqlite_reason(&e)))?;
    let mut candidate = tx
        .prepare("INSERT INTO ops_segment_link_candidates (segment_id, deal_id) VALUES (?1, ?2)")
        .map_err(|e| anyhow!("候補を書けません（{}）", sqlite_reason(&e)))?;
    for d in decisions {
        link.execute(params![
            d.segment_id,
            d.deal_id,
            d.status.as_str(),
            d.reason_code,
            RULE,
            DECIDED_BY_AUTO,
            now
        ])
        .map_err(|e| {
            anyhow!(
                "結び付けを書けません（segment_id={}、{}）",
                d.segment_id,
                sqlite_reason(&e)
            )
        })?;
        for deal_id in &d.candidates {
            candidate
                .execute(params![d.segment_id, deal_id])
                .map_err(|e| {
                    anyhow!(
                        "候補を書けません（segment_id={}、{}）",
                        d.segment_id,
                        sqlite_reason(&e)
                    )
                })?;
        }
    }
    Ok(())
}

/// CS の MTG と区切りの対応を全部作り直す。同じ近さの MTG が 2 つ以上で付けなかった区切りの数を返す。
fn rebuild_cs_meeting_segments(tx: &Transaction) -> Result<usize> {
    tx.execute("DELETE FROM ops_cs_meeting_segments", [])
        .map_err(|e| anyhow!("CS の MTG の対応を消せません（{}）", sqlite_reason(&e)))?;
    // linked の区切り × その取引の案件の MTG（同じ業務日で実施の時刻があるもの）。
    // 継続の取引の記録から作り、元の契約の案件に付けた継続 MTG（RL45）は、継続の取引からも探す。
    let mut stmt = tx
        .prepare(
            "SELECT l.segment_id, r.start_at, m.cs_meeting_id, m.held_at
               FROM ops_segment_links l
               JOIN ops_meeting_segments s ON s.segment_id = l.segment_id
               JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
               JOIN ops_cs_engagements e ON e.deal_id = l.deal_id
               JOIN ops_cs_meetings m ON m.engagement_id = e.engagement_id
              WHERE l.status = 'linked'
                AND m.held_at IS NOT NULL
                AND m.held_date = r.start_date
             UNION
             SELECT l.segment_id, r.start_at, m.cs_meeting_id, m.held_at
               FROM ops_segment_links l
               JOIN ops_meeting_segments s ON s.segment_id = l.segment_id
               JOIN ops_meeting_recordings r ON r.recording_id = s.recording_id
               JOIN ops_deals d ON d.deal_id = l.deal_id
               JOIN ops_deal_links n ON n.to_deal_id = l.deal_id AND n.link_type = 'renewal'
               JOIN ops_cs_engagements e ON e.deal_id = n.from_deal_id
               JOIN ops_cs_meetings m ON m.engagement_id = e.engagement_id
              WHERE l.status = 'linked'
                AND m.kind = 'renewal'
                AND m.held_at IS NOT NULL
                AND m.held_date = r.start_date
                AND CASE WHEN m.source = 'hubspot' THEN m.source_key ELSE m.held_source_key END
                    LIKE 'stage:' || d.hubspot_deal_id || ':%'
              ORDER BY 1, 3",
        )
        .map_err(|e| anyhow!("CS の MTG を読めません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| anyhow!("CS の MTG を読めません（{}）", sqlite_reason(&e)))?;
    let mut per_segment: BTreeMap<i64, Vec<(i64, i64)>> = BTreeMap::new();
    for (segment_id, start_at, cs_meeting_id, held_at) in rows {
        let gap = (time::parse_utc(&held_at)? - time::parse_utc(&start_at)?)
            .num_seconds()
            .abs();
        if gap <= CS_MEETING_WINDOW_SEC {
            per_segment
                .entry(segment_id)
                .or_default()
                .push((gap, cs_meeting_id));
        }
    }
    let mut ambiguous = 0;
    let mut insert = tx
        .prepare("INSERT INTO ops_cs_meeting_segments (segment_id, cs_meeting_id) VALUES (?1, ?2)")
        .map_err(|e| anyhow!("CS の MTG の対応を書けません（{}）", sqlite_reason(&e)))?;
    for (segment_id, meetings) in per_segment {
        match pick_nearest(&meetings) {
            Some(cs_meeting_id) => {
                insert
                    .execute(params![segment_id, cs_meeting_id])
                    .map_err(|e| {
                        anyhow!("CS の MTG の対応を書けません（{}）", sqlite_reason(&e))
                    })?;
            }
            None => ambiguous += 1,
        }
    }
    Ok(ambiguous)
}

/// (差, MTG) の中からいちばん近い MTG。同じ近さが 2 つ以上なら `None`（空でも `None`）。
pub(super) fn pick_nearest(meetings: &[(i64, i64)]) -> Option<i64> {
    let best = meetings.iter().map(|(gap, _)| *gap).min()?;
    let mut nearest = meetings.iter().filter(|(gap, _)| *gap == best);
    let first = nearest.next()?;
    if nearest.next().is_some() {
        return None;
    }
    Some(first.1)
}

/// `ops_segment_links` の状態ごとの数。
fn count_links(tx: &Transaction) -> Result<LinkSummary> {
    let mut summary = LinkSummary::default();
    let mut stmt = tx
        .prepare("SELECT status, COUNT(*) FROM ops_segment_links GROUP BY status")
        .map_err(|e| anyhow!("結び付けを数えられません（{}）", sqlite_reason(&e)))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(|e| anyhow!("結び付けを数えられません（{}）", sqlite_reason(&e)))?;
    for (status, n) in rows {
        let n = usize::try_from(n).unwrap_or(0);
        match status.as_str() {
            "linked" => summary.linked = n,
            "pending" => summary.pending = n,
            "internal_only" => summary.internal_only = n,
            _ => {}
        }
    }
    Ok(summary)
}

/// RL07 の架空のサンプル（`fixtures/sample_rl07.sql`）。
const SAMPLE_RL07_SQL: &str = include_str!("fixtures/sample_rl07.sql");

/// RL07 の架空のサンプルを 1 トランザクションで足す。
///
/// - `ops_members` が空ならエラー（先に `load-sample`）。
/// - 録画が既にあればエラー。
pub fn load_sample_rl07(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    let members: i64 = tx
        .query_row("SELECT COUNT(*) FROM ops_members", [], |row| row.get(0))
        .map_err(|e| anyhow!("ops_members を読めません（{}）", sqlite_reason(&e)))?;
    if members == 0 {
        bail!("先に load-sample を流してください");
    }
    let recordings: i64 = tx
        .query_row("SELECT COUNT(*) FROM ops_meeting_recordings", [], |row| {
            row.get(0)
        })
        .map_err(|e| anyhow!("録画を読めません（{}）", sqlite_reason(&e)))?;
    if recordings > 0 {
        bail!("既に録画があります（ops_meeting_recordings に {recordings} 行）");
    }
    tx.execute_batch(SAMPLE_RL07_SQL)
        .map_err(|e| anyhow!("RL07 のサンプルを読み込めません（{}）", sqlite_reason(&e)))?;
    tx.commit()?;
    Ok(())
}
