//! 2-2 アポの会議と案内 (J06・J06b・J06c・J07)。
//!
//! アポが取れたら、商談に出る FS の案・取引の担当の付け替えの案・Zoom の会議の案・
//! 顧客への案内メールの下書きを先に作る。作るのは自動、押すのは人。
//!
//! ## どの行に何を出すか
//! - J06 (BPO のアポで、担当がまだ BPO の人): 付け替えの案・会議・案内
//! - J06b (BPO のアポで、担当がもう FS)・J06c (新規営業が取ったアポ): 担当がそのまま商談に出るので、
//!   付け替えの案は出さず、会議と案内だけ。担当が分からないときだけ付け替えの案に戻る
//! - J07 (商談の前日): 送った案内メールに会議の URL が見つからないときだけ、会議の案を出す
//!   (作った URL は、同じ行の前日の知らせの文に入る)
//! - J07 に J06b・J06c の行がまとまっているとき (`fold_into`): 消えた行と同じ会議の案と最初の案内を出す。
//!   案内は、前日の日時の確認を兼ねる文にする ([`DAY_BEFORE_TEMPLATE`]。前日の知らせの文は出ない。D209)。
//!   会議の URL の入ったメールを社外へ送ってあればどちらも出さず (前日の知らせだけになる)、
//!   会議だけ作ってあれば、その URL を入れた案内だけを出す
//!
//! アポ日確定に入った後に送ったメールに会議の URL があれば、案内の文に写し、会議の案に「もう 1 つできます」と出す。
//!
//! ## 担当の書き込みはしない (スイッチは常に off)
//! いまの HR_HR の決まりでは、ステージを移さない取引担当の書き込み (`hubspot_owner_id`) は断られる
//! (`crm::property_catalog` が `hubspot_*` を書き込み不可にしている。書けるのは「案件差戻」へ移すときだけ)。
//! この決まりは緩めない。**案と理由と HubSpot の取引を開くリンクまで**を出し、押すボタンは出さない。
//!
//! ## 割り当ては必ず理由を付ける
//! - 決まり (設定 `fs_assign`) で 1 人に決まればその人。理由は「決まり」
//! - 決まりが空・候補に無い・チームにいないときは **1 人に決めず**、候補を並べるだけ。理由は「なし (候補のみ)」
//! - 空いている枠は見ない。その日の商談の件数だけ参考で添える (読めたときだけ)
//!
//! ## 同じアポで会議を 2 つ作らない
//! 会議の下書きの名前には商談の日時を入れる ([`meeting_id`])。日時が変われば別の下書きになり、作り直せる。
//! 会議は `FLOW_ZOOM_CREATE` (既定 off) のときだけ作る。作る前に [`crate::flow::zoom_meeting`] が
//! 同じ時刻・同じ件名の会議を探し、あれば作らない。記録 (`flow_actions`) に結果があるときも作らない。
//! 会議の記録は取引と日時で 1 つなので、別の行 (J06 で作って J07 を開いたときなど) からも同じ結果が見える。

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, TimeZone};
use serde_json::{json, Value};

use super::premeeting::{folded_meeting_urls, newest_outside, short_day, unsure_text};
use super::settings::{check_count, check_text, fill, SettingSpec, FS_ASSIGN};
use super::switch::{FlowSwitch, FlowSwitchMode, Switch};
use super::*;
use crate::flow::actions::FlowActionState;
use crate::flow::detect::{jst, parse_hubspot_time};
use crate::flow::rules::CURRENT_STAGE_ENTERED;
use crate::flow::zoom_meeting::{self, MeetingCreator, MeetingError, MeetingRequest};
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::types::RecordType;
use crate::hubspot::HubSpotRecord;

pub static DRAFTER: ApoHandover = ApoHandover::new();

/// 会議を作るスイッチ (既定 off。`button` まで。`auto` は開けない)
pub static CREATE_ZOOM: Switch = Switch::button("FLOW_ZOOM_CREATE");
/// 取引の担当の書き込みのスイッチ。**開けられない** (環境変数に何を書いても off)。
/// 案と理由を見せるだけで、人が HubSpot で直す
pub static WRITE_OWNER: Switch = Switch::off_only("FLOW_WRITE_OWNER");

/// 会議の長さ (分)
pub static ZOOM_MINUTES: SettingSpec = SettingSpec {
    key: "zoom_minutes",
    label: "会議の長さ（分）",
    default: || json!(60),
    check: check_count,
};

/// FS のチーム名 (HubSpot のチームの名前)
pub static FS_TEAM: SettingSpec = SettingSpec {
    key: "fs_team",
    label: "FS のチーム名（HubSpot のチーム）",
    default: || json!("新規営業"),
    check: check_text,
};

/// 顧客への案内メールの文面
pub static MAIL_TEMPLATE: SettingSpec = SettingSpec {
    key: "mail_templates.apo_invite",
    label: "アポの案内メールの文面",
    default: || {
        json!(
            "{会社名} 御中\n\n\
             お世話になっております。{担当} と申します。\n\n\
             下記のとおり、商談のお時間をいただきます。よろしくお願いいたします。\n\n\
             日時：{日時}\n\
             担当：{担当}\n\
             会議の URL：{会議のURL}\n\n\
             どうぞよろしくお願いいたします。"
        )
    },
    check: check_text,
};

/// 商談の前日になっても案内を送っていないときの文面 (日時の確認を兼ねる)
pub static DAY_BEFORE_TEMPLATE: SettingSpec = SettingSpec {
    key: "mail_templates.apo_invite_day_before",
    label: "アポの案内メールの文面（前日の確認を兼ねるとき）",
    default: || {
        json!(
            "{会社名} 御中\n\n\
             お世話になっております。{担当} と申します。\n\n\
             お打ち合わせのご案内と、日時のご確認のため、ご連絡いたします。\n\n\
             日時：{日時}\n\
             担当：{担当}\n\
             会議の URL：{会議のURL}\n\
             当日のご連絡先：{連絡先}\n\n\
             ご都合が合わなくなった場合は、このメールへのご返信でご希望の日時をお知らせください。\n\n\
             どうぞよろしくお願いいたします。"
        )
    },
    check: check_text,
};
/// 連絡先が分からないときに本文に入れる文
const CONTACT_PLACEHOLDER: &str = "当日のご連絡先はここに入ります";

/// 取引から読む項目
const DEAL_PROPS: &[&str] = &[
    "dealname",
    "hubspot_owner_id",
    "bpo_26",
    "scheduled_business_meeting_date",
    "bpo_23",
    "jikan",
    "pipeline",
    "hs_v2_date_entered_1095457875",
    "hs_v2_date_entered_52035886",
    CURRENT_STAGE_ENTERED,
];
/// BPO のパイプライン
const BPO_PIPELINE: &str = "753186575";
/// リクロジエージェントのパイプライン (アポ確定の取引に J07 が出る。D197)
const AGENT_PIPELINE: &str = "681393283";
/// BPO のチーム。担当がこのチームの人なら、まだ FS に渡っていない (決まりの表の J06 と同じ)
const BPO_TEAM: &str = "BPO_リクロジ";
/// 担当者の一覧を読むページ数の上限 (1 ページ 100 人)
const MAX_OWNER_PAGES: usize = 5;
/// 候補者 1 人のその日の商談件数を数える検索の件数の上限
const COUNT_LIMIT: usize = 200;
/// 宛先として読むコンタクトの件数の上限
const MAX_CONTACTS: usize = 10;

/// 担当の書き込みを HR_HR からしない理由 (画面に出す文)
pub(crate) const OWNER_WRITE_REASON: &str =
    "HR_HR からは取引の担当を書きません（案だけです）。HubSpot で取引を開いて変えてください。";

/// 商談の開始が今より前のときに出す文
const PAST_MEETING: &str = "商談の日時が過ぎています。日時を直してください";

pub struct ApoHandover {
    /// 会議を作る部品 (試験で差し替える)。無ければ鍵から作る
    creator: Option<Arc<dyn MeetingCreator>>,
    /// 会議のスイッチの値 (試験で固定する)。無ければ環境変数から読む
    zoom_mode: Option<FlowSwitchMode>,
}

impl ApoHandover {
    pub const fn new() -> Self {
        Self {
            creator: None,
            zoom_mode: None,
        }
    }

    fn zoom_mode(&self) -> FlowSwitchMode {
        self.zoom_mode.unwrap_or_else(|| CREATE_ZOOM.mode())
    }

    fn zoom_switch(&self) -> FlowSwitch {
        FlowSwitch {
            name: CREATE_ZOOM.name.to_string(),
            mode: self.zoom_mode(),
        }
    }
}

// ---------------------------------------------------------------------------
// FS の割り当て (2-2 と 2-13 が使う)
// ---------------------------------------------------------------------------

/// 候補 1 人。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FsPerson {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    /// その日の商談の件数 (読めたときだけ)
    pub meetings: Option<u32>,
}

/// 何を根拠に決めたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FsBasis {
    /// 決まり (設定 `fs_assign`) で 1 人に決めた
    Rule,
    /// 1 人に決めていない (候補を並べただけ)
    CandidatesOnly,
}

/// 割り当ての案。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FsPlan {
    pub chosen: Option<FsPerson>,
    pub basis: FsBasis,
    /// 選んだ理由 (必ず付ける)
    pub reason: String,
    pub candidates: Vec<FsPerson>,
    pub warnings: Vec<String>,
    /// 有効な担当者 id → (名前, メール)
    pub owners: BTreeMap<String, (String, Option<String>)>,
}

impl FsPlan {
    /// 担当者の名前。有効な人の一覧に無ければ退職者も引く。それでも分からなければ番号のまま
    pub(crate) async fn owner_name(&self, hs: &HubSpotClient, id: Option<&str>) -> Option<String> {
        let id = id.map(str::trim).filter(|s| !s.is_empty())?;
        if let Some((name, _)) = self.owners.get(id) {
            return Some(name.clone());
        }
        let found = read_owner_label(hs, id).await.ok().flatten();
        Some(found.unwrap_or_else(|| id.to_string()))
    }
}

/// その日の商談を数えるパイプライン。新規営業の商談と BPO のアポの両方を数える
/// (BPO だけだと、新規営業が自分で取った商談が抜けて「空いている」ように見える)
const MEETING_PIPELINES: [&str; 2] = ["21724969", "753186575"];
/// 商談が無くなったステージ (先方都合キャンセル・当社都合キャンセル・商談未実施処理)。件数に入れない
const CANCELLED_STAGES: [&str; 3] = ["1422048803", "1422048804", "1330563334"];

#[derive(Debug, Clone)]
pub(crate) struct OwnerRow {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    pub teams: Vec<String>,
}

fn text_of(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 担当者 1 行を読む (`crm::owners` と同じ形)
fn parse_owner(v: &Value) -> Option<OwnerRow> {
    let id = match v.get("id") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return None,
    };
    if id.is_empty() {
        return None;
    }
    let email = text_of(v, "email");
    let full = [text_of(v, "lastName"), text_of(v, "firstName")]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let name = if !full.is_empty() {
        full
    } else {
        email
            .as_deref()
            .and_then(|e| e.split('@').next())
            .unwrap_or("(名前なし)")
            .to_string()
    };
    let teams = v
        .get("teams")
        .and_then(Value::as_array)
        .map(|ts| ts.iter().filter_map(|t| text_of(t, "name")).collect())
        .unwrap_or_default();
    Some(OwnerRow {
        id,
        name,
        email,
        teams,
    })
}

/// 有効な担当者の一覧。戻り値の bool は上限で切れたか
pub(crate) async fn read_owners(hs: &HubSpotClient) -> Result<(Vec<OwnerRow>, bool), DraftError> {
    let mut out = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..MAX_OWNER_PAGES {
        let page = hs.owners_page(false, after.as_deref()).await?;
        let results = page
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| DraftError("HubSpot の担当者の一覧が読めませんでした".into()))?;
        out.extend(results.iter().filter_map(parse_owner));
        match page
            .pointer("/paging/next/after")
            .and_then(Value::as_str)
            .filter(|a| !a.is_empty())
        {
            Some(a) => after = Some(a.to_string()),
            None => return Ok((out, false)),
        }
    }
    Ok((out, true))
}

/// 担当者 1 人の名前。退職者 (アーカイブ済み) は「（退職）」を添える。どちらにもいなければ `None`
pub(crate) async fn read_owner_label(
    hs: &HubSpotClient,
    id: &str,
) -> Result<Option<String>, DraftError> {
    for archived in [false, true] {
        match hs.owner_by_id(id, archived).await {
            Ok(v) => {
                return Ok(parse_owner(&v).map(|o| match archived {
                    true => format!("{}（退職）", o.name),
                    false => o.name,
                }))
            }
            Err(HubSpotError::NotFound) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}

/// 新規営業の候補に入れない、人でないアカウント (カンマ区切りの担当者 ID かメール)。
/// 人の名前と同じく公開リポジトリに書かないので、環境変数で渡す
const FS_EXCLUDE_ENV: &str = "FLOW_FS_EXCLUDE";

/// 候補から外すアカウントか
pub(crate) fn fs_excluded(o: &OwnerRow) -> bool {
    is_excluded(&std::env::var(FS_EXCLUDE_ENV).unwrap_or_default(), o)
}

fn is_excluded(list: &str, o: &OwnerRow) -> bool {
    list.split(',').map(str::trim).any(|x| {
        !x.is_empty()
            && (x == o.id
                || o.email
                    .as_deref()
                    .is_some_and(|e| x.eq_ignore_ascii_case(e)))
    })
}

/// その日の商談の件数の状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DayCounts {
    /// 数えて候補に添えた
    Shown,
    /// 数えようとしたが読めなかった
    Unreadable,
    /// 数えていない (この下書きでは数える対象の日が無い)
    NotCounted,
}

/// 選んだ理由の文 (必ず付ける)。空いている枠は見ないことを明記する
pub(crate) fn reason_text(basis: FsBasis, counts: DayCounts) -> String {
    let counts = match counts {
        DayCounts::Shown => "その日の商談の件数（新規営業と BPO の両方の取引の、商談予定日で数えたもの）は参考で添えていますが、件数では選んでいません。",
        DayCounts::Unreadable => "その日の商談の件数は読めませんでした。",
        DayCounts::NotCounted => "その日の商談の件数は数えていません。",
    };
    match basis {
        FsBasis::Rule => format!(
            "選んだ理由: 決まり（設定「新規営業の割り当て」）で 1 人に決めました。空いている枠は見ていません。{counts}"
        ),
        FsBasis::CandidatesOnly => format!(
            "選んだ理由: なし。決まり（設定「新規営業の割り当て」）で 1 人に決まらなかったので、候補を並べるだけにしました\
             （1 人には決めていません。人が選びます）。空いている枠は見ていません。{counts}"
        ),
    }
}

/// その日の商談の件数 (担当者ごと)。戻り値の bool は上限で切れたか
pub(crate) async fn meetings_on(
    hs: &HubSpotClient,
    day: NaiveDate,
    ids: &[String],
) -> Result<(BTreeMap<String, u32>, bool), DraftError> {
    let midnight = |d: NaiveDate| {
        jst()
            .from_local_datetime(&d.and_hms_opt(0, 0, 0).expect("0 時"))
            .single()
            .expect("JST は一意")
            .timestamp_millis()
    };
    // 日付の項目は時間帯でずれることがあるので、前後に 1 日ずつ広げてから値で絞る
    let from = midnight(day - Duration::days(1));
    let to = midnight(day + Duration::days(2));
    let body = json!({
        "filterGroups": [{"filters": [
            {"propertyName": "pipeline", "operator": "IN", "values": MEETING_PIPELINES},
            {"propertyName": "dealstage", "operator": "NOT_IN", "values": CANCELLED_STAGES},
            {"propertyName": "scheduled_business_meeting_date", "operator": "BETWEEN",
             "value": from.to_string(), "highValue": to.to_string()},
            {"propertyName": "hubspot_owner_id", "operator": "IN", "values": ids}
        ]}],
        "properties": ["hubspot_owner_id", "scheduled_business_meeting_date"],
        "limit": COUNT_LIMIT,
    });
    let v = hs.search("deals", body).await?;
    let results = v
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let total = v.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for r in &results {
        let props = r.get("properties").cloned().unwrap_or(Value::Null);
        let Some(owner) = text_of(&props, "hubspot_owner_id") else {
            continue;
        };
        let on_day = text_of(&props, "scheduled_business_meeting_date")
            .and_then(|s| parse_hubspot_time(&s))
            .is_some_and(|t| t.date_naive() == day);
        if on_day {
            *counts.entry(owner).or_insert(0) += 1;
        }
    }
    Ok((counts, total > results.len()))
}

/// FS の割り当ての案。**1 人に決めるのは決まり (`fs_assign`) のときだけ**
pub(crate) async fn plan_fs(
    ctx: &DraftCtx,
    team: &str,
    day: Option<NaiveDate>,
) -> Result<FsPlan, DraftError> {
    let exclude = std::env::var(FS_EXCLUDE_ENV).unwrap_or_default();
    plan_fs_without(ctx, team, day, &exclude).await
}

async fn plan_fs_without(
    ctx: &DraftCtx,
    team: &str,
    day: Option<NaiveDate>,
    exclude: &str,
) -> Result<FsPlan, DraftError> {
    let hs = ctx.hubspot()?;
    let (owners, truncated) = read_owners(hs).await?;
    let mut warnings = Vec::new();
    if truncated {
        warnings.push(format!(
            "担当者の一覧が {MAX_OWNER_PAGES} ページで切れています。候補が抜けているかもしれません"
        ));
    }
    let owners_map: BTreeMap<String, (String, Option<String>)> = owners
        .iter()
        .map(|o| (o.id.clone(), (o.name.clone(), o.email.clone())))
        .collect();
    let team = team.trim();
    let in_team = |o: &OwnerRow| o.teams.iter().any(|t| t == team);
    let mut candidates: Vec<FsPerson> = owners
        .iter()
        .filter(|o| in_team(o) && !is_excluded(exclude, o))
        .map(|o| FsPerson {
            id: o.id.clone(),
            name: o.name.clone(),
            email: o.email.clone(),
            meetings: None,
        })
        .collect();
    if candidates.is_empty() {
        warnings.push(format!(
            "HubSpot のチーム「{team}」の有効な担当者が見つかりませんでした（チーム名の設定と、候補から外すアカウントを確かめてください）"
        ));
    }

    let rule_id = ctx
        .setting(&FS_ASSIGN)
        .get("owner_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let mut chosen = None;
    if !rule_id.is_empty() {
        match owners.iter().find(|o| o.id == rule_id) {
            Some(o) if is_excluded(exclude, o) => warnings.push(format!(
                "設定「新規営業の割り当て」の担当者は、候補から外すアカウント（{FS_EXCLUDE_ENV}）に入っています。1 人に決めず、候補を並べます"
            )),
            Some(o) if in_team(o) => {
                chosen = Some(FsPerson {
                    id: o.id.clone(),
                    name: o.name.clone(),
                    email: o.email.clone(),
                    meetings: None,
                });
            }
            Some(_) => warnings.push(format!(
                "設定「新規営業の割り当て」の担当者はチーム「{team}」にいません。1 人に決めず、候補を並べます"
            )),
            None => warnings.push(
                "設定「新規営業の割り当て」の担当者番号が、有効な担当者の一覧に見つかりません。1 人に決めず、候補を並べます"
                    .to_string(),
            ),
        }
    }
    let basis = if chosen.is_some() {
        FsBasis::Rule
    } else {
        FsBasis::CandidatesOnly
    };

    // その日の商談の件数 (参考)。読めなければ警告だけ
    let mut counts_note = DayCounts::NotCounted;
    if let Some(day) = day {
        if !candidates.is_empty() {
            let ids: Vec<String> = candidates.iter().map(|c| c.id.clone()).collect();
            match meetings_on(hs, day, &ids).await {
                Ok((counts, cut)) => {
                    counts_note = DayCounts::Shown;
                    for c in candidates.iter_mut() {
                        c.meetings = counts.get(&c.id).copied().or(Some(0));
                    }
                    if cut {
                        warnings.push(format!(
                            "その日の商談の件数が {COUNT_LIMIT} 件で切れています。件数は参考にしてください"
                        ));
                    }
                }
                Err(_) => {
                    counts_note = DayCounts::Unreadable;
                    warnings.push(
                        "その日の商談の件数は読めませんでした（候補の件数は空のままです）"
                            .to_string(),
                    )
                }
            }
        }
    }
    // 候補は名前の順に並べる (HubSpot の返す順のままにしない)
    candidates.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));

    Ok(FsPlan {
        chosen,
        basis,
        reason: reason_text(basis, counts_note),
        candidates,
        warnings,
        owners: owners_map,
    })
}

/// 候補を並べる文 (1 人に決めないときの本文)
pub(crate) fn candidates_text(plan: &FsPlan) -> String {
    let mut out = String::new();
    out.push_str(&plan.reason);
    out.push_str("\n\n候補（名前順に並んでいます。選ぶのは人です）:\n");
    if plan.candidates.is_empty() {
        out.push_str("（候補がいません）\n");
    }
    for c in &plan.candidates {
        let meetings = match c.meetings {
            Some(n) => format!("その日の商談 {n} 件"),
            None => "その日の商談件数は不明".to_string(),
        };
        out.push_str(&format!("・{}（{}）\n", c.name, meetings));
    }
    out
}

// ---------------------------------------------------------------------------
// 2-2 の下書き
// ---------------------------------------------------------------------------

/// 取引に入っている商談の日・時刻 (0 時からの分)・開始
pub(crate) fn meeting_time(
    prop: impl Fn(&str) -> Option<String>,
) -> (
    Option<NaiveDate>,
    Option<i64>,
    Option<DateTime<FixedOffset>>,
) {
    let day = prop("scheduled_business_meeting_date")
        .or_else(|| prop("bpo_23"))
        .and_then(|s| parse_hubspot_time(&s))
        .map(|t| t.date_naive());
    let minutes = prop("jikan").and_then(|s| crate::deal_note::link::parse_jikan(&s));
    let start = day.zip(minutes).and_then(|(d, m)| {
        let at = d.and_time(NaiveTime::from_hms_opt(0, 0, 0).expect("0 時")) + Duration::minutes(m);
        jst().from_local_datetime(&at).single()
    });
    (day, minutes, start)
}

/// 取引の日時の文
fn when_text(day: Option<NaiveDate>, minutes: Option<i64>) -> String {
    match (day, minutes) {
        (Some(d), Some(m)) => {
            let t = NaiveTime::from_hms_opt(0, 0, 0).expect("0 時") + Duration::minutes(m);
            format!("{} {}", d.format("%Y/%m/%d"), t.format("%H:%M"))
        }
        (Some(d), None) => format!("{}（時刻は取引にありません）", d.format("%Y/%m/%d")),
        (None, _) => "（日時が取引にありません）".to_string(),
    }
}

/// 取引と関連 (1 回で読む)
struct DealRead {
    deal: HubSpotRecord,
    contacts: Vec<String>,
    /// コンタクトが [`MAX_CONTACTS`] 人より多い
    contacts_more: bool,
    /// 宛名に使う会社 (主の会社。印が無ければ最初の 1 社)
    company: Option<String>,
    /// 主の会社が分からないまま、2 社以上から選んだ
    company_unsure: bool,
    /// 取引に付いたメール (多すぎて読み切れなければ理由)
    emails: Result<Vec<String>, String>,
}

async fn read_deal(hs: &HubSpotClient, deal_id: &str) -> Result<DealRead, DraftError> {
    let (deal, mut assoc) = hs
        .get_object_with_associations(
            "deals",
            deal_id,
            DEAL_PROPS,
            &["contacts", "companies", "emails"],
        )
        .await?;
    let (contacts, more) = assoc.remove("contacts").unwrap_or_default();
    let (companies, _) = assoc.remove("companies").unwrap_or_default();
    let (emails, more_emails) = assoc.remove("emails").unwrap_or_default();
    // 2 社以上で主が決まっていなければ、会社は読まない (別の会社の名前を宛名に入れない)
    let company = super::cs_assigned::main_company(&companies).map(|c| c.id.clone());
    // 1 ページに収まらないときは続きも読む (前日の知らせの部品と同じメールを見る)
    let emails: Result<Vec<String>, String> = if more_emails {
        (hs.batch_association_ids_complete("deals", "emails", &[deal_id.to_string()]))
            .await
            .map(|mut m| m.remove(deal_id).unwrap_or_default())
            .map_err(|_| {
                "取引に付いたメールを読めなかったため、会議の URL があるかは見ていません".into()
            })
    } else {
        Ok(emails.into_iter().map(|e| e.id).collect())
    };
    Ok(DealRead {
        deal,
        contacts_more: more || contacts.len() > MAX_CONTACTS,
        contacts: contacts
            .into_iter()
            .take(MAX_CONTACTS)
            .map(|c| c.id)
            .collect(),
        company_unsure: company.is_none() && !companies.is_empty(),
        company,
        emails,
    })
}

/// 会社に付いたメールで、案内を送っていないかを見る件数の上限 (新しいものから)
const MAX_COMPANY_EMAILS: usize = 300;

/// 会社に付いたメールのうち、会議の URL の入った一番新しいものの時刻。取引に付いたメールは除く。
/// 会社のメールはほかの取引のものかもしれないので、時刻だけを返す (URL も本文も下書きに出さない)
async fn company_invite_at(
    hs: &HubSpotClient,
    company_id: &str,
    deal_emails: &[String],
    entered: DateTime<FixedOffset>,
    meeting: Option<NaiveDate>,
    domains: &[String],
) -> Result<Option<String>, ()> {
    let mut ids: Vec<String> = hs
        .batch_association_ids_complete("companies", "emails", &[company_id.to_string()])
        .await
        .map_err(|_| ())?
        .into_values()
        .flatten()
        .filter(|id| !deal_emails.contains(id))
        .collect();
    // 番号は作った順に増えるので、番号の大きいものから見る
    ids.sort_by_key(|id| std::cmp::Reverse(id.parse::<u64>().unwrap_or(0)));
    ids.dedup();
    ids.truncate(MAX_COMPANY_EMAILS);
    let found = super::premeeting::read_meeting_urls(hs, &ids, Some(entered), meeting, domains)
        .await
        .map_err(|_| ())?;
    Ok(newest_outside(&found.urls).map(|(at, _)| at.clone()))
}

/// メールがこの取引だけに付いているか。読めなければ、だけとは言わない
async fn only_this_deal(hs: &HubSpotClient, email_id: &str, deal_id: &str) -> bool {
    hs.batch_association_ids_complete("emails", "deals", &[email_id.to_string()])
        .await
        .ok()
        .and_then(|mut m| m.remove(email_id))
        .is_some_and(|deals| deals.iter().all(|d| d == deal_id) && !deals.is_empty())
}

/// 会議の URL の入ったメールが、どこに付いているか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InviteOn {
    /// この取引だけ
    Deal,
    /// この取引と、ほかの取引にも
    SharedDeal,
    /// 会社
    Company,
}

/// 案内をもう送っているかもしれないときに、先頭に出す文。`at` は `2026-12-14 11:00` の形。
/// この商談の案内と言い切れないときは「案内らしい」と書かない (読まずに済みにすると、案内が届かないままになる)
fn invite_sent_text(at: &str, on: InviteOn) -> String {
    let day = short_day(at);
    let place = match on {
        InviteOn::Deal => {
            return format!(
                "案内らしいメールがあります（{day} 送信）。確かめて済みにしてください。日時を変える前の案内かもしれないので、今の商談の日時かも見てください"
            )
        }
        InviteOn::SharedDeal => "この取引のほかに、別の取引にも付いています",
        InviteOn::Company => "会社に付いています",
    };
    format!(
        "会議の URL の入ったメールが、{place}（{day} 送信）。ほかの取引や定期の打ち合わせの案内かもしれません。中身を開いて、この商談の案内だと分かったときだけ済みにしてください"
    )
}

/// 取引の担当がそのまま商談に出る人なら、その人。まだ FS に渡っていない・担当が分からないときは None
async fn received_by(
    hs: &HubSpotClient,
    junction: &str,
    owner_id: Option<&str>,
    apo_id: Option<&str>,
    is_bpo: bool,
    team: &str,
) -> Result<Option<FsPerson>, DraftError> {
    let Some(id) = owner_id.filter(|_| !(is_bpo && owner_id == apo_id)) else {
        return Ok(None);
    };
    let row = match hs.owner_by_id(id, false).await {
        Ok(v) => parse_owner(&v),
        // 有効な担当者でない (辞めた人など)
        Err(HubSpotError::NotFound) => None,
        Err(e) => return Err(e.into()),
    };
    let in_team = |o: &OwnerRow, t: &str| o.teams.iter().any(|x| x == t.trim());
    Ok(row
        .filter(|o| !is_bpo || !in_team(o, BPO_TEAM))
        // J06 は「渡す」行なので、FS のチームの人と分かるときだけ
        .filter(|o| junction != "J06" || in_team(o, team))
        .map(|o| FsPerson {
            id: o.id,
            name: o.name,
            email: o.email,
            meetings: None,
        }))
}

impl Drafter for ApoHandover {
    fn id(&self) -> &'static str {
        "apo_handover"
    }

    fn label(&self) -> &'static str {
        "商談に出る人と、会議と案内メール"
    }

    fn junctions(&self) -> &'static [&'static str] {
        &["J06", "J06b", "J06c", "J07"]
    }

    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![
            &FS_ASSIGN,
            &FS_TEAM,
            &ZOOM_MINUTES,
            &MAIL_TEMPLATE,
            &DAY_BEFORE_TEMPLATE,
        ]
    }

    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let hs = ctx.hubspot()?;
            // J07 にまとまった J06b・J06c は、消えた行と同じ下書きにする
            let folded = ctx.folded_from.as_deref();
            let junction = folded.unwrap_or(&task.junction);
            let DealRead {
                deal,
                contacts: contact_ids,
                contacts_more,
                company,
                company_unsure,
                emails,
            } = read_deal(hs, &task.object_id).await?;
            let prop = |k: &str| {
                deal.properties
                    .get(k)
                    .cloned()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            };
            let deal_name = prop("dealname").unwrap_or_else(|| task.title.clone());
            let owner_id = prop("hubspot_owner_id");
            let apo_id = prop("bpo_26");
            let (day, minutes, start) = meeting_time(prop);

            let team = ctx
                .setting(&FS_TEAM)
                .as_str()
                .unwrap_or("新規営業")
                .to_string();
            let is_bpo = prop("pipeline").as_deref() == Some(BPO_PIPELINE);

            // 案内メールにもう会議の URL があるか (見分け方は `invite_mail`)
            let entered = prop(match prop("pipeline").as_deref() {
                Some(BPO_PIPELINE) => "hs_v2_date_entered_1095457875",
                // ステージごとの日時の項目が HubSpot に無い。行 (J07) が出るのはアポ確定にいる間だけ
                Some(AGENT_PIPELINE) => CURRENT_STAGE_ENTERED,
                _ => "hs_v2_date_entered_52035886",
            })
            .and_then(|s| parse_hubspot_time(&s));
            let domains = &ctx.state.config.allowed_domains;
            let invites = folded_meeting_urls(ctx, hs, emails.clone(), entered, day).await;
            // 案内らしいメールはあるが、この商談の案内とは言い切れない
            let unsure = (invites.as_ref().ok())
                .and_then(|i| i.unsure_day())
                .map(|d| unsure_text(&d));
            let sent_urls = invites.map(|i| i.urls);
            // まとまった行: 案内をもう送っていれば、顧客に送る文は前日の知らせだけ (読めないときは注意を付けて出す)
            if folded.is_some()
                && sent_urls
                    .as_deref()
                    .is_ok_and(|u| newest_outside(u).is_some())
            {
                return Ok(vec![]);
            }
            // 案内を送る行 (J06b・J06c) では、もう送ってあるかもしれないことを先頭で知らせる。自動では消さない
            let inviting = ["J06b", "J06c"].contains(&junction);
            let invite_notice = if !inviting || unsure.is_some() {
                None
            } else if let Some((at, id)) = sent_urls.as_deref().ok().and_then(newest_outside) {
                let on = if only_this_deal(hs, id, &task.object_id).await {
                    InviteOn::Deal
                } else {
                    InviteOn::SharedDeal
                };
                Some(invite_sent_text(at, on))
            } else if let (Some(company), Some(entered)) = (&company, entered) {
                let seen = emails.as_deref().unwrap_or_default();
                match company_invite_at(hs, company, seen, entered, day, domains).await {
                    Ok(at) => at.map(|at| {
                        let text = invite_sent_text(&at, InviteOn::Company);
                        // まとまった行は「済み」を押せない
                        match folded {
                            Some(_) => text.replace(
                                "この商談の案内だと分かったときだけ済みにしてください",
                                "この商談の案内でないか確かめてから、下の案内を送ってください",
                            ),
                            None => text,
                        }
                    }),
                    Err(()) => Some(
                        "会社に付いたメールを読めませんでした。案内をもう送っていないか、HubSpot で確かめてください"
                            .into(),
                    ),
                }
            } else if company.is_none() {
                Some(
                    "取引に会社が付いていないか、1 社に決まらないので、会社に付いたメールは見ていません。案内をもう送っていないか、HubSpot で確かめてください"
                        .into(),
                )
            } else {
                None
            };
            let day_before = junction == "J07";
            if day_before && !matches!(&sent_urls, Ok(v) if v.is_empty()) {
                return Ok(vec![]);
            }

            let deal_url = record_url(&hubspot_portal_id(), RecordType::Deal, &task.object_id);
            let source_deal = FlowDraftSource {
                label: "HubSpot の取引".into(),
                url: Some(deal_url),
                quote: None,
                at: None,
                ..Default::default()
            };

            let received = received_by(
                hs,
                junction,
                owner_id.as_deref(),
                apo_id.as_deref(),
                is_bpo,
                &team,
            )
            .await?;
            let host_source = if received.is_some() {
                "取引の担当"
            } else {
                "取引の担当（案）"
            };
            let mut owner_draft = None;
            let chosen = if received.is_some() || day_before {
                received
            } else {
                let plan = plan_fs(ctx, &team, day).await?;
                // ── 取引の担当の付け替えの案 (押すボタンは出さない) ──
                let owner_now = plan.owner_name(hs, owner_id.as_deref()).await;
                let mut owner_warnings = plan.warnings.clone();
                owner_warnings.push(OWNER_WRITE_REASON.to_string());
                if day.is_none() {
                    owner_warnings.push("取引に商談予定日がありません".into());
                }
                let chosen_name = plan
                    .chosen
                    .as_ref()
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "候補から人が選ぶ".to_string());
                let owner_fields = vec![
                    FlowDraftField {
                        label: "取引の担当（いま）".into(),
                        current: owner_now.clone(),
                        proposed: Some(chosen_name.clone()),
                        source: "取引の担当者".into(),
                    },
                    FlowDraftField {
                        label: "選んだ理由".into(),
                        current: None,
                        proposed: Some(plan.reason.clone()),
                        source: "設定「新規営業の割り当て」".into(),
                    },
                    FlowDraftField {
                        label: "アポ獲得者（BPO）".into(),
                        current: plan.owner_name(hs, apo_id.as_deref()).await,
                        proposed: None,
                        source: "取引のアポ獲得者".into(),
                    },
                    FlowDraftField {
                        label: "商談予定日時".into(),
                        current: Some(when_text(day, minutes)),
                        proposed: None,
                        source: "取引の商談予定日と時刻".into(),
                    },
                ];
                let owner_write = match &plan.chosen {
                    Some(c) => vec![WouldWrite {
                        label: "取引の担当".into(),
                        object: "deals".into(),
                        id: task.object_id.clone(),
                        property: "hubspot_owner_id".into(),
                        from: owner_id.clone(),
                        to: c.id.clone(),
                        from_text: owner_now,
                        to_text: Some(c.name.clone()),
                        pipeline_id: None,
                    }],
                    None => Vec::new(),
                };
                owner_draft = Some(FlowDraft {
                    id: "owner".into(),
                    kind: FlowDraftKind::Reassign,
                    title: "取引の担当を FS に替える案".into(),
                    body_text: Some(candidates_text(&plan)),
                    fields: owner_fields,
                    warnings: owner_warnings,
                    would_write: owner_write,
                    sources: vec![source_deal.clone()],
                    switch: Some(WRITE_OWNER.read()),
                    ..Default::default()
                });
                plan.chosen
            };

            // ── Zoom の会議の案 ──
            let minutes_setting = ctx
                .setting(&ZOOM_MINUTES)
                .as_u64()
                .filter(|m| *m > 0 && *m <= 24 * 60)
                .unwrap_or(60) as u32;
            let topic: String = deal_name.chars().take(200).collect();
            // 日時が変われば名前も変わる (前の日時で作った会議の URL は使わない)
            let zoom_id = start.map_or_else(|| "zoom".to_string(), |st| meeting_id("zoom", st));
            let before = ctx.action(self.id(), &zoom_id);
            let made_url = before
                .filter(|a| a.state == FlowActionState::Done)
                .map(|a| a.result.clone());
            // もう会議がある商談に、前日の行で会議の案は要らない (URL は前日の知らせに入る)
            if day_before && made_url.is_some() {
                return Ok(vec![]);
            }
            let mut zoom_warnings = Vec::new();
            if before.is_some_and(|a| {
                matches!(
                    a.state,
                    FlowActionState::Unknown | FlowActionState::Reserved
                )
            }) {
                zoom_warnings.push(
                    "この商談の会議を前に作ろうとしましたが、できたかどうか分かりません。Zoom の予定で確かめるまで、もう 1 つは作れません"
                        .into(),
                );
            }
            let mut zoom_send = Vec::new();
            let mut zoom_fields = Vec::new();
            // 過ぎた日時の会議は作らない
            let past = start.is_some_and(|st| st <= ctx.now);
            match (&chosen, start) {
                _ if past => {
                    if made_url.is_none() {
                        zoom_warnings.push(PAST_MEETING.into());
                    }
                }
                (Some(c), Some(st)) => {
                    if c.email.is_none() {
                        zoom_warnings.push(
                            "選んだ FS のメールが HubSpot の担当者情報に無いため、会議のホストにできません"
                                .into(),
                        );
                    } else {
                        zoom_fields = vec![
                            FlowDraftField {
                                label: "件名".into(),
                                current: None,
                                proposed: Some(topic.clone()),
                                source: "取引名".into(),
                            },
                            FlowDraftField {
                                label: "開始".into(),
                                current: None,
                                proposed: Some(when_text(day, minutes)),
                                source: "取引の商談予定日と時刻".into(),
                            },
                            FlowDraftField {
                                label: "長さ".into(),
                                current: None,
                                proposed: Some(format!("{minutes_setting} 分")),
                                source: "設定「会議の長さ」".into(),
                            },
                            FlowDraftField {
                                label: "ホスト".into(),
                                current: None,
                                proposed: Some(c.name.clone()),
                                source: host_source.into(),
                            },
                        ];
                        zoom_send = vec![WouldSend {
                            channel: FlowChannel::Zoom,
                            to: format!("{} の Zoom", c.name),
                            summary: format!(
                                "{} から {minutes_setting} 分「{topic}」",
                                when_text(day, minutes)
                            ),
                            // ホストのメールは入れない (send が担当者の番号から引き直す)
                            data: json!({
                                "owner_id": c.id,
                                "topic": topic,
                                "start": st.to_rfc3339(),
                                "minutes": minutes_setting,
                            }),
                        }];
                        if made_url.is_some() {
                            zoom_warnings
                                .push("この会議はすでに作ってあります（下の URL）。同じアポで 2 つ目は作りません".into());
                        }
                    }
                }
                (Some(_), None) => zoom_warnings.push(
                    "取引に商談の時刻が無いか読めないので、会議の案は作りません".into(),
                ),
                (None, _) => zoom_warnings.push(
                    "商談に出る人が 1 人に決まっていないので、会議の案は作りません（決まりが空のときは人が選びます）"
                        .into(),
                ),
            }
            if made_url.is_none() && !zoom_send.is_empty() {
                match &sent_urls {
                    Ok(v) if !v.is_empty() => zoom_warnings.push(
                        "送った案内メールに、会議の URL がもうあります（根拠）。作ると会議が 2 つになります"
                            .into(),
                    ),
                    Ok(_) => zoom_warnings.extend(unsure.clone()),
                    Err(why) => zoom_warnings.push(format!(
                        "{why}。会議がもう無いかを Zoom で確かめてください"
                    )),
                }
            }
            if day_before && zoom_send.is_empty() && !past {
                return Ok(vec![]);
            }
            let url_sources: Vec<FlowDraftSource> = sent_urls
                .iter()
                .flatten()
                .map(|f| FlowDraftSource {
                    label: "送った案内メール（Zoom の参加 URL）".into(),
                    url: Some(f.url.clone()),
                    at: f.at.clone(),
                    ..Default::default()
                })
                .collect();
            let zoom_draft = FlowDraft {
                id: zoom_id,
                kind: FlowDraftKind::Zoom,
                title: "Zoom の会議の案".into(),
                body_text: made_url.clone().map(|u| format!("会議の URL: {u}")),
                fields: zoom_fields,
                warnings: zoom_warnings,
                would_send: zoom_send,
                sources: [vec![source_deal.clone()], url_sources.clone()].concat(),
                switch: Some(self.zoom_switch()),
                ..Default::default()
            };
            if day_before {
                return Ok(vec![zoom_draft]);
            }

            // ── 顧客への案内メールの下書き (表示とコピーだけ) ──
            let mut mail_warnings = Vec::new();
            let mut to: Vec<String> = Vec::new();
            if contact_ids.is_empty() {
                mail_warnings.push(
                    "取引に担当者（コンタクト）が紐づいていないので、宛先が分かりません".into(),
                );
            } else {
                match hs.batch_read("contacts", &contact_ids, &["email"]).await {
                    Ok(rows) => {
                        to = rows
                            .iter()
                            .filter_map(|c| c.properties.get("email").cloned().flatten())
                            .map(|e| e.trim().to_string())
                            .filter(|e| e.contains('@'))
                            .collect();
                        if to.is_empty() {
                            mail_warnings
                                .push("取引の担当者（コンタクト）にメールがありません。宛先を入れてください".into());
                        }
                        if to.len() > 1 {
                            mail_warnings.push(format!(
                                "取引に付いた担当者 {} 人のメールが宛先に入っています。送る相手を選んでください",
                                to.len()
                            ));
                        }
                        if contacts_more {
                            mail_warnings.push(format!(
                                "担当者が多すぎて {MAX_CONTACTS} 件までしか見ていません"
                            ));
                        }
                    }
                    Err(_) => mail_warnings
                        .push("取引の担当者（コンタクト）のメールを読めませんでした".into()),
                }
            }
            let company_name = match company {
                Some(cid) => match hs.get_object("companies", &cid, &["name"]).await {
                    Ok(c) => c
                        .properties
                        .get("name")
                        .cloned()
                        .flatten()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                    Err(_) => None,
                },
                None => None,
            };
            if company_unsure {
                mail_warnings.push(
                    "取引に会社が 2 社以上付いていて、主の会社が決まっていません。宛名の会社名は取引名にしています。合っているか確かめてください"
                        .into(),
                );
            } else if company_name.is_none() {
                mail_warnings
                    .push("会社の名前が読めなかったので、宛名の会社名は取引名にしています".into());
            }
            if past {
                mail_warnings.push(PAST_MEETING.into());
            }
            if start.is_none() {
                mail_warnings.push(
                    "商談の日時がそろっていません。本文と件名の日時を直してから使ってください"
                        .into(),
                );
            }
            let company = company_name.unwrap_or_else(|| deal_name.clone());
            let fs_name = chosen
                .as_ref()
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "（商談に出る人は決まり次第）".to_string());
            if chosen.is_none() {
                mail_warnings.push(
                    "商談に出る人が 1 人に決まっていません。決まってから送ってください".into(),
                );
            }
            let contact = (chosen.as_ref())
                .and_then(|c| Some(format!("{}（{}）", c.name, c.email.as_deref()?)))
                .unwrap_or_else(|| CONTACT_PLACEHOLDER.to_string());
            if folded.is_some() {
                mail_warnings.push(if contact == CONTACT_PLACEHOLDER {
                    "当日の連絡先が分かりません。本文に入れてから送ってください".into()
                } else {
                    "当日の連絡先は、商談に出る人のメールです。電話番号は入っていないので、要るときは足してください".into()
                });
                if let Err(why) = &sent_urls {
                    mail_warnings.push(format!(
                        "{why}。案内をもう送っていないか、HubSpot で確かめてください"
                    ));
                }
            }
            let template = ctx
                .setting(match folded {
                    Some(_) => &DAY_BEFORE_TEMPLATE,
                    None => &MAIL_TEMPLATE,
                })
                .as_str()
                .unwrap_or("")
                .to_string();
            let when = when_text(day, minutes);
            let url_text = match (&made_url, sent_urls.as_deref()) {
                (Some(u), _) => u.clone(),
                (None, Ok([one])) => {
                    mail_warnings.push(
                        "会議の URL は、前に送った案内メールから写しました。この日時の会議か確かめてください"
                            .into(),
                    );
                    one.url.clone()
                }
                (None, Ok([_, _, ..])) => {
                    mail_warnings.push(
                        "送った案内メールに別々の会議の URL があります。根拠に並べたので、この商談のものを入れてください"
                            .into(),
                    );
                    super::premeeting::URL_PLACEHOLDER.to_string()
                }
                _ => super::premeeting::URL_PLACEHOLDER.to_string(),
            };
            if folded.is_some() && url_text == super::premeeting::URL_PLACEHOLDER {
                mail_warnings
                    .push("会議の URL がまだ入っていません。URL を入れてから送ってください".into());
            }
            let body = fill(
                &template,
                &[
                    ("会社名", company.as_str()),
                    ("日時", when.as_str()),
                    ("担当", fs_name.as_str()),
                    ("会議のURL", url_text.as_str()),
                    ("連絡先", contact.as_str()),
                ],
            );
            let mail_draft = FlowDraft {
                id: "mail".into(),
                kind: FlowDraftKind::Mail,
                title: "顧客への案内メールの下書き".into(),
                body_text: Some(body),
                mail: Some(FlowMail {
                    to,
                    cc: Vec::new(),
                    subject: match start {
                        Some(_) if folded.is_some() => {
                            format!("お打ち合わせのご案内と日時のご確認（{when}）")
                        }
                        Some(_) => format!("商談のご案内（{when}）"),
                        None => "商談のご案内".to_string(),
                    },
                }),
                warnings: mail_warnings,
                sources: [vec![source_deal], url_sources].concat(),
                ..Default::default()
            };

            // まとまった行: 会議をもう作っていれば、会議の案は要らない (URL は案内の文に入る)
            let zoom_draft = Some(zoom_draft).filter(|_| folded.is_none() || made_url.is_none());
            let mut drafts: Vec<FlowDraft> = (owner_draft.into_iter())
                .chain(zoom_draft)
                .chain([mail_draft])
                .collect();
            drafts[0].warnings.splice(0..0, invite_notice);
            // 言い切れないときは、確かめることを先に出す (2 通目の案内を先に見せない)
            if let Some(text) = unsure {
                let check = FlowDraft {
                    id: "invite_check".into(),
                    kind: FlowDraftKind::Checklist,
                    title: "案内を送ったかの確かめ".into(),
                    body_text: Some(format!(
                        "{text}。\n下の会議の案と案内は、この商談の案内をまだ送っていないと分かったときだけ使ってください。"
                    )),
                    ..Default::default()
                };
                drafts.insert(0, check);
            }
            Ok(drafts)
        })
    }

    fn send<'a>(
        &'a self,
        _task: &'a FlowTask,
        draft: &'a FlowDraft,
        item: &'a WouldSend,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, SendOutcome> {
        Box::pin(async move {
            if self.zoom_mode() == FlowSwitchMode::Off {
                return SendOutcome::Failed(
                    "会議を作るスイッチが off です（作りません）".to_string(),
                );
            }
            // 一度だけ。前の結果があれば Zoom を呼ばない (共通口が予約するが、記録が失われても二重に作らない)
            match ctx.action(self.id(), &draft.id) {
                Some(a) if a.state == FlowActionState::Done => {
                    return SendOutcome::Done(a.result.clone())
                }
                Some(a) if a.state == FlowActionState::Unknown => {
                    return SendOutcome::Unknown(
                        "前に作ったかどうか分かりません。Zoom の予定で確かめてください".to_string(),
                    )
                }
                _ => {}
            }
            let data = &item.data;
            let (Some(owner_id), Some(topic), Some(start), Some(minutes)) = (
                data.get("owner_id").and_then(Value::as_str),
                data.get("topic").and_then(Value::as_str),
                data.get("start").and_then(Value::as_str),
                data.get("minutes").and_then(Value::as_u64),
            ) else {
                return SendOutcome::Failed("会議の案の値が読めません".to_string());
            };
            let Ok(start) = DateTime::parse_from_rfc3339(start) else {
                return SendOutcome::Failed("会議の開始時刻が読めません".to_string());
            };
            // 下書きを開いたまま時刻が過ぎることがある
            if start <= ctx.now {
                return SendOutcome::Failed(PAST_MEETING.to_string());
            }
            let Ok(hs) = ctx.hubspot() else {
                return SendOutcome::Failed("HubSpot の鍵がありません".to_string());
            };
            // ホストのメールは画面に出さないので、担当者の番号から引き直す
            let host_email = match hs.owner_by_id(owner_id, false).await {
                Ok(o) => text_of(&o, "email"),
                Err(_) => None,
            };
            let Some(host_email) = host_email else {
                return SendOutcome::Failed(
                    "ホストにする人のメールが HubSpot で読めませんでした".to_string(),
                );
            };
            let creator = match self.creator.clone().or_else(zoom_meeting::from_env) {
                Some(c) => c,
                None => return SendOutcome::Failed("Zoom の鍵がありません".to_string()),
            };
            let req = MeetingRequest {
                host_email,
                topic: topic.to_string(),
                start,
                minutes: minutes as u32,
            };
            match creator.create_or_find(&req).await {
                Ok(m) => SendOutcome::Done(m.join_url),
                Err(MeetingError::NotConfigured) => {
                    SendOutcome::Failed("Zoom の鍵がありません".to_string())
                }
                Err(MeetingError::Rejected(m)) => SendOutcome::Failed(m),
                Err(MeetingError::Unknown(m)) => SendOutcome::Unknown(m),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::zoom_meeting::CreatedMeeting;
    use axum::{
        extract::{Path, State},
        response::{IntoResponse, Response},
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;
    use std::sync::Mutex;

    // ── 偽の HubSpot ──

    #[derive(Default)]
    struct Fake {
        /// 取引の項目
        deal: Value,
        /// 取引の関連 (contacts / companies)
        associations: Value,
        contacts: Vec<Value>,
        emails: Vec<Value>,
        /// メールが付いている取引。None なら読めない
        email_deals: Option<Vec<String>>,
        /// 会社に付いたメールの番号。None なら読めない
        company_emails: Option<Vec<String>>,
        company: Value,
        owners: Vec<Value>,
        /// 検索で返す取引
        search: Vec<Value>,
        /// 検索に渡された条件
        searched: Vec<Value>,
        /// 呼ばれた回数 (HubSpot を呼んでいないことの確かめ)
        calls: Vec<String>,
    }

    type Shared = Arc<Mutex<Fake>>;

    fn record(id: &str, props: Value) -> Value {
        json!({"id": id, "properties": props, "archived": false})
    }

    async fn hs_get(
        State(st): State<Shared>,
        Path((object, id)): Path<(String, String)>,
    ) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push(format!("GET {object}/{id}"));
        match object.as_str() {
            "deals" => Json(json!({
                "id": id,
                "properties": s.deal.clone(),
                "associations": s.associations.clone(),
                "archived": false
            }))
            .into_response(),
            "companies" => Json(json!({
                "id": id,
                "properties": s.company.clone(),
                "archived": false
            }))
            .into_response(),
            _ => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
        }
    }

    async fn hs_owner(State(st): State<Shared>, Path(id): Path<String>) -> Response {
        let s = st.lock().unwrap();
        match s.owners.iter().find(|o| o["id"] == id.as_str()) {
            Some(o) => Json(o.clone()).into_response(),
            None => (axum::http::StatusCode::NOT_FOUND, "no").into_response(),
        }
    }

    async fn hs_owners(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("GET owners".into());
        Json(json!({"results": s.owners.clone()})).into_response()
    }

    async fn hs_contacts(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("POST contacts/batch/read".into());
        Json(json!({"results": s.contacts.clone()})).into_response()
    }

    async fn hs_emails(State(st): State<Shared>, Json(body): Json<Value>) -> Response {
        let s = st.lock().unwrap();
        let asked = body["inputs"].as_array().cloned().unwrap_or_default();
        let rows: Vec<&Value> = s
            .emails
            .iter()
            .filter(|e| asked.iter().any(|a| a["id"] == e["id"]))
            .collect();
        Json(json!({ "results": rows })).into_response()
    }

    async fn hs_email_deals(State(st): State<Shared>, Json(body): Json<Value>) -> Response {
        let s = st.lock().unwrap();
        let Some(ids) = &s.email_deals else {
            return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "no").into_response();
        };
        let to: Vec<Value> = ids.iter().map(|i| json!({"toObjectId": i})).collect();
        let from = body["inputs"][0]["id"].clone();
        Json(json!({"results": [{"from": {"id": from}, "to": to}]})).into_response()
    }

    async fn hs_company_emails(State(st): State<Shared>) -> Response {
        let mut s = st.lock().unwrap();
        s.calls.push("POST companies/emails".into());
        let Some(ids) = &s.company_emails else {
            return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "no").into_response();
        };
        let to: Vec<Value> = ids.iter().map(|i| json!({"toObjectId": i})).collect();
        Json(json!({"results": [{"from": {"id": "601"}, "to": to}]})).into_response()
    }

    async fn hs_search(State(st): State<Shared>, Json(body): Json<Value>) -> Response {
        let mut s = st.lock().unwrap();
        s.searched.push(body);
        s.calls.push("POST deals/search".into());
        Json(json!({"total": s.search.len(), "results": s.search.clone()})).into_response()
    }

    async fn start(fake: Fake) -> (Arc<HubSpotClient>, Shared) {
        let st: Shared = Arc::new(Mutex::new(fake));
        let router = Router::new()
            .route("/crm/v3/objects/{o}/{id}", get(hs_get))
            .route("/crm/v3/objects/contacts/batch/read", post(hs_contacts))
            .route("/crm/v3/objects/emails/batch/read", post(hs_emails))
            .route(
                "/crm/v4/associations/emails/deals/batch/read",
                post(hs_email_deals),
            )
            .route(
                "/crm/v4/associations/companies/emails/batch/read",
                post(hs_company_emails),
            )
            .route("/crm/v3/objects/deals/search", post(hs_search))
            .route("/crm/v3/owners/{id}", get(hs_owner))
            .route("/crm/v3/owners", get(hs_owners))
            .with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let opts = crate::hubspot::ClientOptions {
            timeout: std::time::Duration::from_secs(3),
            max_retries: 0,
            retry_base_delay: std::time::Duration::from_millis(1),
            search_min_interval: std::time::Duration::from_millis(1),
            rate_limited_min_wait: std::time::Duration::from_millis(1),
        };
        let client =
            HubSpotClient::new("test-token".into(), &format!("http://{addr}"), opts).unwrap();
        (Arc::new(client), st)
    }

    fn owner(id: &str, name: &str, team: &str) -> Value {
        json!({
            "id": id, "email": format!("{name}@example.com"),
            "lastName": name, "firstName": "担当",
            "teams": [{"name": team}], "archived": false
        })
    }

    fn base_fake() -> Fake {
        Fake {
            deal: json!({
                "dealname": "架空取引1001",
                "pipeline": "753186575",
                "dealstage": "1095457875",
                "hubspot_owner_id": "301",
                "bpo_26": "301",
                "scheduled_business_meeting_date": "2026-12-20",
                "jikan": "10:00"
            }),
            associations: json!({
                "contacts": {"results": [{"id": "501", "type": "deal_to_contact"}]},
                "companies": {"results": [{"id": "601", "type": "deal_to_company"}]}
            }),
            contacts: vec![record("501", json!({"email": "customer@example.com"}))],
            emails: vec![],
            email_deals: Some(vec!["1001".into()]),
            company_emails: Some(vec![]),
            company: json!({"name": "架空株式会社"}),
            owners: vec![
                owner("301", "bpo1", "BPO_リクロジ"),
                owner("101", "fs1", "新規営業"),
                owner("102", "fs2", "新規営業"),
            ],
            search: vec![
                json!({"id": "1", "properties": {"hubspot_owner_id": "101", "scheduled_business_meeting_date": "2026-12-20"}}),
                json!({"id": "2", "properties": {"hubspot_owner_id": "101", "scheduled_business_meeting_date": "2026-12-20"}}),
                json!({"id": "3", "properties": {"hubspot_owner_id": "102", "scheduled_business_meeting_date": "2026-12-21"}}),
            ],
            searched: Vec::new(),
            calls: Vec::new(),
        }
    }

    fn task() -> FlowTask {
        FlowTask {
            key: "J06:1001:2026-12-18T10:00:00+09:00".into(),
            junction: "J06".into(),
            junction_label: "BPO のアポを FS に渡す".into(),
            step_from: "BPO がアポを取った".into(),
            action: "取引の担当を FS に付け替え、会議と案内を用意する".into(),
            assignee_email: Some("sv@example.com".into()),
            assignee_name: Some("SV".into()),
            assignee_missing: false,
            assignee_source: crate::flow::AssigneeSource::Confirmed,
            has_draft: true,
            object_type: crate::flow::FlowObjectType::Deal,
            object_id: "1001".into(),
            title: "架空取引1001".into(),
            started_at: "2026-12-18T10:00:00+09:00".into(),
            due_on: "2026-12-19".into(),
            overdue_days: 0,
            count: None,
            carried_count: None,
            meeting_on: None,
            ends_on: None,
            can_mark_done: false,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/1001/".into(),
            app_url: Some("/app/crm".into()),
        }
    }

    fn ctx_with(hs: Arc<HubSpotClient>, settings: &[(&str, Value)]) -> DraftCtx {
        let mut ctx = DraftCtx::for_test(Some(hs), None);
        if !settings.is_empty() {
            let mut m = BTreeMap::new();
            for (k, v) in settings {
                m.insert((*k).to_string(), v.clone());
            }
            ctx.stored_settings = Arc::new(m);
        }
        ctx
    }

    /// 前に押して、12/20 10:00 の会議を作った記録
    fn made_before() -> crate::flow::actions::FlowActionStatus {
        crate::flow::actions::FlowActionStatus {
            drafter: "apo_handover".into(),
            draft_id: "zoom@2026-12-20T10:00".into(),
            state: FlowActionState::Done,
            by: "sv@example.com".into(),
            at: "2026-12-18T11:00:00+09:00".into(),
            result: "https://example.zoom.us/j/9".into(),
            choice: None,
            choice_label: String::new(),
            settled_by: None,
            settled_at: None,
            can_settle: false,
        }
    }

    fn find<'a>(drafts: &'a [FlowDraft], id: &str) -> &'a FlowDraft {
        drafts
            .iter()
            .find(|d| d.id == id || d.id.starts_with(&format!("{id}@")))
            .unwrap_or_else(|| panic!("下書き {id} が無い"))
    }

    /// 偽の会議作成 (同じ時刻・同じ件名なら作らない)。Zoom を呼んだ回数も数える
    #[derive(Default)]
    struct FakeZoom {
        made: Mutex<Vec<MeetingRequest>>,
        calls: Mutex<usize>,
    }

    impl MeetingCreator for FakeZoom {
        fn create_or_find<'a>(
            &'a self,
            req: &'a MeetingRequest,
        ) -> zoom_meeting::MeetingFuture<'a, Result<CreatedMeeting, MeetingError>> {
            Box::pin(async move {
                *self.calls.lock().unwrap() += 1;
                let mut made = self.made.lock().unwrap();
                if made
                    .iter()
                    .any(|m| m.topic == req.topic && m.start == req.start)
                {
                    return Ok(CreatedMeeting {
                        id: "1".into(),
                        join_url: "https://example.zoom.us/j/1".into(),
                    });
                }
                made.push(req.clone());
                Ok(CreatedMeeting {
                    id: format!("{}", made.len()),
                    join_url: format!("https://example.zoom.us/j/{}", made.len()),
                })
            })
        }
    }

    #[test]
    fn 担当の書き込みのスイッチは開かない() {
        // 環境変数に何を書いても off (取引の担当は HR_HR から書かない)
        assert_eq!(WRITE_OWNER.mode_from(None), FlowSwitchMode::Off);
        assert_eq!(WRITE_OWNER.mode_from(Some("off")), FlowSwitchMode::Off);
        assert_eq!(WRITE_OWNER.mode_from(Some("button")), FlowSwitchMode::Off);
        assert_eq!(WRITE_OWNER.mode_from(Some("auto")), FlowSwitchMode::Off);
        assert_eq!(CREATE_ZOOM.mode_from(None), FlowSwitchMode::Off);
        assert_eq!(CREATE_ZOOM.mode_from(Some("off")), FlowSwitchMode::Off);
        assert_eq!(
            CREATE_ZOOM.mode_from(Some("button")),
            FlowSwitchMode::Button
        );
        // 会議の作成は auto まで開けない
        assert_eq!(CREATE_ZOOM.mode_from(Some("auto")), FlowSwitchMode::Off);
    }

    #[test]
    fn 理由の文は空いている枠を見ていないと書く() {
        let rule = reason_text(FsBasis::Rule, DayCounts::Shown);
        assert!(rule.contains("決まり"), "{rule}");
        assert!(rule.contains("空いている枠は見ていません"), "{rule}");
        let none = reason_text(FsBasis::CandidatesOnly, DayCounts::NotCounted);
        assert!(none.contains("1 人には決めていません"), "{none}");
        assert!(none.contains("空いている枠は見ていません"), "{none}");
        assert!(none.contains("数えていません"), "{none}");
    }

    /// 理由の文が合っていること (取引担当の書き込みは「案件差戻」へ移すときだけ)
    #[test]
    fn 取引担当を書けるのは案件差戻だけ() {
        let rules = crate::crm::stage_rules::rules();
        let stages: Vec<String> = rules
            .all()
            .filter(|r| {
                rules
                    .shown(&r.stage_id)
                    .iter()
                    .any(|n| n == "hubspot_owner_id")
            })
            .filter_map(|r| r.label.clone())
            .collect();
        assert_eq!(stages, vec!["案件差戻".to_string()], "{stages:?}");
    }

    #[tokio::test]
    async fn 決まりが空なら1人に決めず候補を並べる() {
        let (hs, _st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let owner = find(&drafts, "owner");
        assert!(owner.would_write.is_empty(), "書く値は出さない");
        assert_eq!(
            owner.switch.as_ref().map(|s| s.mode),
            Some(FlowSwitchMode::Off),
            "押すボタンは出さない"
        );
        let body = owner.body_text.clone().unwrap();
        assert!(body.contains("1 人には決めていません"), "{body}");
        assert!(body.contains("fs1") && body.contains("fs2"), "{body}");
        assert!(body.contains("その日の商談 2 件"), "{body}");
        assert!(body.contains("その日の商談 0 件"), "{body}");
        assert!(
            owner.warnings.iter().any(|w| w.contains("書きません")),
            "{:?}",
            owner.warnings
        );
        // 会議はホストが決まらないので作らない
        let zoom = find(&drafts, "zoom");
        assert!(zoom.would_send.is_empty());
        assert!(zoom
            .warnings
            .iter()
            .any(|w| w.contains("1 人に決まっていない")));
        // 宛先と会社名は取引と合う
        let mail = find(&drafts, "mail");
        assert_eq!(mail.mail.as_ref().unwrap().to, vec!["customer@example.com"]);
        let text = mail.body_text.clone().unwrap();
        assert!(text.contains("架空株式会社"), "{text}");
        assert!(text.contains("2026/12/20 10:00"), "{text}");
        assert!(text.contains("会議の URL はここに入ります"), "{text}");
        assert!(mail.switch.is_none(), "顧客への送信にボタンは出さない");
    }

    #[tokio::test]
    async fn 決まりで決まれば1人に決める() {
        let (hs, _st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "102"}))]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let owner = find(&drafts, "owner");
        assert_eq!(owner.would_write.len(), 1);
        let w = &owner.would_write[0];
        assert_eq!(w.property, "hubspot_owner_id");
        assert_eq!(w.from.as_deref(), Some("301"));
        assert_eq!(w.to, "102");
        assert_eq!(w.to_text.as_deref(), Some("fs2 担当"));
        assert_eq!(
            owner.switch.as_ref().map(|s| s.mode),
            Some(FlowSwitchMode::Off)
        );
        let reason = owner
            .fields
            .iter()
            .find(|f| f.label == "選んだ理由")
            .and_then(|f| f.proposed.clone())
            .unwrap();
        assert!(reason.contains("決まり"), "{reason}");
        // 会議の案はホスト・件名・開始が埋まる
        let zoom = find(&drafts, "zoom");
        assert_eq!(zoom.would_send.len(), 1);
        assert_eq!(zoom.would_send[0].channel, FlowChannel::Zoom);
        assert_eq!(zoom.would_send[0].data["owner_id"], "102");
        assert_eq!(
            zoom.would_send[0].data["start"],
            "2026-12-20T10:00:00+09:00"
        );
        assert_eq!(zoom.would_send[0].data["minutes"], 60);
        assert!(
            zoom.would_send[0].data.get("email").is_none(),
            "ホストのメールは画面に返さない"
        );
        // 案の値は同じでも、押せるのはスイッチが button のときだけ
        assert_eq!(
            zoom.switch.as_ref().map(|s| s.mode),
            Some(FlowSwitchMode::Off)
        );
    }

    #[tokio::test]
    async fn 決まりの担当がチームにいないときは決めない() {
        let (hs, _st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "301"}))]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let owner = find(&drafts, "owner");
        assert!(owner.would_write.is_empty());
        assert!(owner.warnings.iter().any(|w| w.contains("チーム")));
    }

    #[tokio::test]
    async fn スイッチがoffなら会議を作らない() {
        let (hs, _st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "102"}))]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let zoom = find(&drafts, "zoom");
        let fake = Arc::new(FakeZoom::default());
        let drafter = ApoHandover {
            creator: Some(fake.clone()),
            zoom_mode: Some(FlowSwitchMode::Off),
        };
        let out = drafter.send(&task(), zoom, &zoom.would_send[0], &ctx).await;
        assert!(matches!(out, SendOutcome::Failed(_)), "{out:?}");
        assert_eq!(*fake.calls.lock().unwrap(), 0, "Zoom を 1 回も呼ばない");
    }

    #[tokio::test]
    async fn 同じアポで会議を2つ作らない() {
        let (hs, _st) = start(base_fake()).await;
        let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "102"}))]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let zoom = find(&drafts, "zoom");
        let fake = Arc::new(FakeZoom::default());
        let drafter = ApoHandover {
            creator: Some(fake.clone()),
            zoom_mode: Some(FlowSwitchMode::Button),
        };
        let first = drafter.send(&task(), zoom, &zoom.would_send[0], &ctx).await;
        let second = drafter.send(&task(), zoom, &zoom.would_send[0], &ctx).await;
        assert_eq!(
            first,
            SendOutcome::Done("https://example.zoom.us/j/1".into())
        );
        assert_eq!(second, first, "2 回目は同じ会議");
        assert_eq!(fake.made.lock().unwrap().len(), 1, "作るのは 1 つだけ");
    }

    #[tokio::test]
    async fn 記録に結果があれば会議を作らない() {
        let (hs, _st) = start(base_fake()).await;
        let mut ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "102"}))]);
        ctx.actions = vec![made_before()];
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let zoom = find(&drafts, "zoom");
        // 下書きの本文に、作った会議の URL が入る
        assert_eq!(
            zoom.body_text.as_deref(),
            Some("会議の URL: https://example.zoom.us/j/9")
        );
        let mail = find(&drafts, "mail");
        assert!(mail
            .body_text
            .clone()
            .unwrap()
            .contains("https://example.zoom.us/j/9"));
        let fake = Arc::new(FakeZoom::default());
        let drafter = ApoHandover {
            creator: Some(fake.clone()),
            zoom_mode: Some(FlowSwitchMode::Button),
        };
        let out = drafter.send(&task(), zoom, &zoom.would_send[0], &ctx).await;
        assert_eq!(out, SendOutcome::Done("https://example.zoom.us/j/9".into()));
        assert_eq!(*fake.calls.lock().unwrap(), 0, "Zoom を呼ばない");
    }

    /// 「13時30分」を 13:00 と読んで作った前の会議は、消さずに「残っています」と知らせ、案内は 13:30 にする
    #[tokio::test]
    async fn 分のある時刻は会議と案内の両方に効き_前の会議が残っていると出す() {
        let mut made = made_before();
        made.draft_id = "zoom@2026-12-20T13:00".into();
        for time in [
            "13時30分",
            "13時半",
            "13時30分〜",
            "午後1時30分",
            "１３時３０分",
        ] {
            let mut fake = base_fake();
            fake.deal["jikan"] = json!(time);
            let (hs, _st) = start(fake).await;
            let mut ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "102"}))]);
            ctx.actions = vec![made.clone()];
            let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
            let zoom = find(&drafts, "zoom");
            assert_eq!(zoom.id, "zoom@2026-12-20T13:30", "{time}");
            assert!(zoom.body_text.is_none(), "13:00 の会議の URL は使わない");
            let mail = drafts.iter().find_map(|d| d.mail.as_ref()).unwrap();
            assert!(mail.subject.contains("13:30"), "{time}: {}", mail.subject);
        }
        // 分が読めなければ、会議の案を作らず、案内にも時刻を入れない
        let mut fake = base_fake();
        fake.deal["jikan"] = json!("13時三十分");
        let (hs, _st) = start(fake).await;
        let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "102"}))]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let zoom = find(&drafts, "zoom");
        assert!(zoom.would_send.is_empty());
        assert!(
            zoom.warnings
                .iter()
                .any(|w| w.contains("時刻が無いか読めない")),
            "{:?}",
            zoom.warnings
        );
    }

    #[tokio::test]
    async fn 時刻が無ければ会議の案を作らない() {
        let mut fake = base_fake();
        fake.deal["jikan"] = json!("");
        let (hs, _st) = start(fake).await;
        let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "102"}))]);
        let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
        let zoom = find(&drafts, "zoom");
        assert!(zoom.would_send.is_empty());
        assert!(zoom.warnings.iter().any(|w| w.contains("時刻")));
    }

    /// 会議の下書きの名前に日時が入り、共通の口の形の検査を通る。日時が変われば別の下書きになる
    #[tokio::test]
    async fn 会議の下書きの名前に日時が入り_日時が変われば作り直せる() {
        let made = made_before();
        for (time, id, reused) in [
            ("10:00", "zoom@2026-12-20T10:00", true),
            ("15:00", "zoom@2026-12-20T15:00", false),
            ("１５：００", "zoom@2026-12-20T15:00", false),
            ("13時30分", "zoom@2026-12-20T13:30", false),
            ("13時半", "zoom@2026-12-20T13:30", false),
            ("13時30分〜", "zoom@2026-12-20T13:30", false),
            ("午後1時30分", "zoom@2026-12-20T13:30", false),
            ("１３時３０分", "zoom@2026-12-20T13:30", false),
        ] {
            let mut fake = base_fake();
            fake.deal["jikan"] = json!(time);
            let (hs, _st) = start(fake).await;
            let mut ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "102"}))]);
            ctx.actions = vec![made.clone()];
            let drafts = DRAFTER.build(&task(), &ctx).await.unwrap();
            assert_eq!(super::super::build::check(&task(), &drafts), Ok(()));
            let zoom = find(&drafts, "zoom");
            assert_eq!(zoom.id, id);
            assert_eq!(
                zoom.body_text.is_some(),
                reused,
                "前の日時の URL は使わない"
            );
        }
    }

    /// 新規営業と BPO の両方のパイプラインで数え、取りやめた商談は数えない
    #[tokio::test]
    async fn その日の商談は新規営業とbpoの両方で数える() {
        let (hs, st) = start(base_fake()).await;
        DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        let body = st.lock().unwrap().searched[0].clone();
        let filter = |name: &str| {
            body["filterGroups"][0]["filters"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["propertyName"] == name)
                .cloned()
                .unwrap()
        };
        assert_eq!(filter("pipeline")["operator"], "IN");
        assert_eq!(
            filter("pipeline")["values"],
            json!(["21724969", "753186575"])
        );
        assert_eq!(filter("dealstage")["operator"], "NOT_IN");
    }

    #[tokio::test]
    async fn 宛先が2人以上_会社が2社以上_日時が無いときは注意を出す() {
        let mut fake = base_fake();
        fake.contacts
            .push(record("502", json!({"email": "second@example.com"})));
        fake.deal["scheduled_business_meeting_date"] = json!("");
        fake.associations["companies"] = json!({"results": [
            {"id": "601", "type": "deal_to_company_unlabeled"},
            {"id": "602", "type": "deal_to_company_unlabeled"}
        ]});
        let (hs, st) = start(fake).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        let mail = find(&drafts, "mail");
        // 主の会社が決まっていなければ、1 社目の名前を使わない・読みに行かない
        let body = mail.body_text.as_deref().unwrap();
        assert!(!body.contains("架空株式会社"), "{body}");
        let calls = st.lock().unwrap().calls.clone();
        assert!(!calls.iter().any(|c| c.contains("companies/")), "{calls:?}");
        for text in ["送る相手を選んで", "2 社以上", "日時がそろっていません"]
        {
            assert!(
                mail.warnings.iter().any(|w| w.contains(text)),
                "{text}: {:?}",
                mail.warnings
            );
        }
        assert_eq!(mail.mail.as_ref().unwrap().subject, "商談のご案内");

        // 主の会社があれば、それを使う (注意は出さない)
        let mut fake = base_fake();
        fake.associations["companies"] = json!({"results": [
            {"id": "601", "type": "deal_to_company_unlabeled"},
            {"id": "602", "type": "deal_to_company_unlabeled"},
            {"id": "602", "type": "deal_to_company"}
        ]});
        let (hs, st) = start(fake).await;
        let drafts = DRAFTER.build(&task(), &ctx_with(hs, &[])).await.unwrap();
        let mail = find(&drafts, "mail");
        assert!(!mail.warnings.iter().any(|w| w.contains("2 社以上")));
        assert!(st
            .lock()
            .unwrap()
            .calls
            .contains(&"GET companies/602".to_string()));
    }

    // ── FS が受け取ったアポ・新規営業のアポ ──

    /// 担当が 101 (新規営業) の取引。送った案内メールの会議 URL を `urls` の数だけ付ける
    fn received_fake(sales: bool, urls: &[&str]) -> Fake {
        let mut f = base_fake();
        f.deal["hubspot_owner_id"] = json!("101");
        if sales {
            f.deal["pipeline"] = json!("21724969");
            f.deal["dealstage"] = json!("52035886");
            f.deal["bpo_26"] = Value::Null;
            f.deal["hs_v2_date_entered_52035886"] = json!("2026-12-14T01:00:00Z");
        } else {
            f.deal["hs_v2_date_entered_1095457875"] = json!("2026-12-14T01:00:00Z");
        }
        let ids: Vec<String> = (0..urls.len()).map(|i| format!("70{i}")).collect();
        f.associations["emails"] = json!({"results": ids
            .iter()
            .map(|i| json!({"id": i, "type": "deal_to_email"}))
            .collect::<Vec<_>>()});
        f.emails = ids
            .iter()
            .zip(urls)
            .map(|(id, url)| {
                record(
                    id,
                    json!({
                        "hs_email_direction": "EMAIL",
                        "hs_email_status": "SENT",
                        "hs_timestamp": "2026-12-14T02:00:00Z",
                        "hs_email_html": format!("<p>参加 URL: {url}</p>"),
                        "hs_email_text": format!("参加 URL: {url}")
                    }),
                )
            })
            .collect();
        f
    }

    async fn build_as(junction: &str, fake: Fake) -> (Vec<FlowDraft>, Shared) {
        let (hs, st) = start(fake).await;
        let mut t = task();
        t.junction = junction.into();
        let drafts = DRAFTER.build(&t, &ctx_with(hs, &[])).await.unwrap();
        (drafts, st)
    }

    #[tokio::test]
    async fn 担当がもうfsなら_担当を選ぶ案を出さず会議と案内だけを出す() {
        for (junction, sales) in [("J06b", false), ("J06c", true)] {
            let (drafts, st) = build_as(junction, received_fake(sales, &[])).await;
            assert!(!drafts.iter().any(|d| d.id == "owner"), "{junction}");
            let zoom = find(&drafts, "zoom");
            assert_eq!(zoom.would_send.len(), 1, "{junction}: {:?}", zoom.warnings);
            assert_eq!(zoom.switch.as_ref().unwrap().mode, FlowSwitchMode::Off);
            let shown = serde_json::to_string(zoom).unwrap();
            assert!(shown.contains("fs1"), "ホストは取引の担当: {shown}");
            let body = find(&drafts, "mail").body_text.clone().unwrap();
            assert!(body.contains("fs1"), "{body}");
            // 候補を選ばないので、同じ日の商談は数えない
            assert!(st.lock().unwrap().searched.is_empty());
        }
    }

    /// 今は 2026-12-15 10:00
    #[tokio::test]
    async fn 商談の日時が過ぎていれば会議を作る案を出さない() {
        for (day, time, send) in [
            ("2026-12-14", "10:00", false),
            ("2026-12-15", "10:00", false),
            ("2026-12-15", "10:30", true),
        ] {
            for (junction, sales) in [("J06b", false), ("J07", true)] {
                let mut fake = received_fake(sales, &[]);
                fake.deal["scheduled_business_meeting_date"] = json!(day);
                fake.deal["jikan"] = json!(time);
                let (drafts, _) = build_as(junction, fake).await;
                let zoom = find(&drafts, "zoom");
                assert_eq!(!zoom.would_send.is_empty(), send, "{junction} {day} {time}");
                let past = zoom.warnings.iter().any(|w| w == PAST_MEETING);
                assert_eq!(past, !send, "{:?}", zoom.warnings);
            }
        }
    }

    #[tokio::test]
    async fn 下書きを開いた後に時刻が過ぎたら会議を作らない() {
        let zoom = Arc::new(FakeZoom::default());
        let d = ApoHandover {
            creator: Some(zoom.clone()),
            zoom_mode: Some(FlowSwitchMode::Button),
        };
        let (hs, _st) = start(received_fake(false, &[])).await;
        let mut t = task();
        t.junction = "J06b".into();
        let mut ctx = ctx_with(hs, &[]);
        let drafts = d.build(&t, &ctx).await.unwrap();
        let draft = find(&drafts, "zoom");
        ctx.now += Duration::days(30);
        let out = d.send(&t, draft, &draft.would_send[0], &ctx).await;
        assert_eq!(out, SendOutcome::Failed(PAST_MEETING.into()));
        assert_eq!(*zoom.calls.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn 人でないアカウントは新規営業の候補に入れない() {
        let mut fake = base_fake();
        fake.owners.push(owner("190", "shared", "新規営業"));
        let (hs, _st) = start(fake).await;
        let ctx = ctx_with(hs, &[("fs_assign", json!({"owner_id": "190"}))]);
        let ids = |p: &FsPlan| {
            p.candidates
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>()
        };
        // ID でもメールでも外せる。空なら誰も外さない
        for list in ["190", " , SHARED@example.com "] {
            let p = plan_fs_without(&ctx, "新規営業", None, list).await.unwrap();
            assert_eq!(ids(&p), ["101", "102"], "{list}");
            assert!(p.chosen.is_none());
            assert!(p.warnings.iter().any(|w| w.contains(FS_EXCLUDE_ENV)));
        }
        let p = plan_fs_without(&ctx, "新規営業", None, " ,").await.unwrap();
        assert_eq!(p.candidates.len(), 3);
        assert_eq!(p.chosen.unwrap().id, "190");
    }

    #[tokio::test]
    async fn 担当がアポを取った人のままなら候補を並べる() {
        let (drafts, _) = build_as("J06b", base_fake()).await;
        assert!(drafts.iter().any(|d| d.id == "owner"));
    }

    #[tokio::test]
    async fn 送った案内に会議のurlがあれば本文に写す() {
        let url = "https://example.zoom.us/j/1234567890";
        let (drafts, _) = build_as("J06b", received_fake(false, &[url])).await;
        let body = find(&drafts, "mail").body_text.clone().unwrap();
        assert!(body.contains(url), "{body}");
        assert!(find(&drafts, "zoom")
            .warnings
            .iter()
            .any(|w| w.contains("2 つ")));
    }

    /// 案内を送る行だけ、先頭の下書きの一番上に出す。自動では消さない
    #[tokio::test]
    async fn もう送った案内らしいメールがあれば先頭で知らせる() {
        const NOTICE: &str = "案内らしいメールがあります（12/14 送信）。確かめて済みにしてください";
        let url = "https://example.zoom.us/j/1234567890";
        let company_only = |sales: bool, at: &str, text: &str| {
            let mut f = received_fake(sales, &[]);
            f.company_emails = Some(vec!["801".into()]);
            f.emails = vec![record(
                "801",
                json!({"hs_email_direction": "EMAIL", "hs_timestamp": at, "hs_email_text": text}),
            )];
            f
        };
        let first = |drafts: &[FlowDraft]| drafts[0].warnings.first().cloned().unwrap_or_default();
        for (junction, sales) in [("J06b", false), ("J06c", true)] {
            // 取引に付いたメール。会社のメールは読まない
            let (drafts, st) = build_as(junction, received_fake(sales, &[url])).await;
            assert!(first(&drafts).starts_with(NOTICE), "{junction}");
            assert!(first(&drafts).contains("今の商談の日時か"));
            assert!(!drafts[0].would_send.is_empty(), "案は消さない");
            let calls = st.lock().unwrap().calls.clone();
            assert!(!calls.contains(&"POST companies/emails".to_string()));

            // 会社にだけ付いたメール。日付だけを出し、URL も本文も出さない
            let text = format!("架空の本文 {url}");
            let fake = company_only(sales, "2026-12-14T02:00:00Z", &text);
            let (drafts, _) = build_as(junction, fake).await;
            let got = first(&drafts);
            assert!(
                got.contains("会社に付いています（12/14 送信）")
                    && got.contains("定期の打ち合わせ")
                    && !got.contains("案内らしい"),
                "{got}"
            );
            let shown = serde_json::to_string(&drafts).unwrap();
            assert!(!shown.contains("1234567890") && !shown.contains("架空の本文"));

            // 日の書いていない前のメール・URL の無いメール・メールが無いときは出さない
            for fake in [
                company_only(sales, "2026-12-13T02:00:00Z", &text),
                company_only(sales, "2026-12-14T02:00:00Z", "URL はありません"),
                received_fake(sales, &[]),
            ] {
                let (drafts, _) = build_as(junction, fake).await;
                let shown = serde_json::to_string(&drafts).unwrap();
                assert!(
                    !shown.contains("案内らしい") && !shown.contains("メールが、"),
                    "{shown}"
                );
            }

            // 会社のメールを読めなければ、見ていないことを書く
            let mut fake = received_fake(sales, &[]);
            fake.company_emails = None;
            let (drafts, _) = build_as(junction, fake).await;
            assert!(first(&drafts).contains("会社に付いたメールを読めませんでした"));

            // 会社が 1 社に決まらないときも、見ていないことを書く
            let mut fake = received_fake(sales, &[]);
            fake.associations["companies"] = json!({"results": [
                {"id": "601", "type": "deal_to_company_unlabeled"},
                {"id": "602", "type": "deal_to_company_unlabeled"}
            ]});
            let (drafts, _) = build_as(junction, fake).await;
            assert!(first(&drafts).contains("会社に付いたメールは見ていません"));
        }
    }

    /// 架空の社内のドメインは `test_state` の `ALLOWED_DOMAINS`
    #[tokio::test]
    async fn 社内あてだけのメールは案内とみなさない() {
        let url = "https://example.zoom.us/j/1234567890";
        let (hs, _st) = start(base_fake()).await;
        let inside = ctx_with(hs, &[]).state.config.allowed_domains[0].clone();
        let a = format!("a@{inside}");
        let notice = |drafts: &[FlowDraft]| {
            let w = drafts[0].warnings.first().cloned().unwrap_or_default();
            w.contains("案内らしい") || w.contains("メールが、")
        };
        for (to, cc, want) in [
            (a.clone(), String::new(), false),
            (
                format!("{a}; 担当 <B@{}>", inside.to_uppercase()),
                a.clone(),
                false,
            ),
            (a.clone(), "customer@example.com".into(), true),
            (format!("{a};customer@example.com"), String::new(), true),
            // 社内のドメインに似た、別のドメイン
            (format!("x@not-{inside}"), String::new(), true),
            // 宛先が分からなければ、社内だけとは言わない
            (String::new(), String::new(), true),
        ] {
            for company in [false, true] {
                let mut fake = received_fake(false, &[url]);
                fake.emails[0]["properties"]["hs_email_to_email"] = json!(to);
                fake.emails[0]["properties"]["hs_email_cc_email"] = json!(cc);
                if company {
                    fake.associations["emails"] = json!({"results": []});
                    fake.company_emails = Some(vec!["700".into()]);
                }
                let (drafts, _) = build_as("J06b", fake).await;
                assert_eq!(notice(&drafts), want, "{to} / {cc} / {company}");
            }
        }
        // 同じ会議の新しいメールが社内あてでも、前に社外へ送っていれば出す
        let mut fake = received_fake(false, &[url, url]);
        fake.emails[0]["properties"]["hs_email_to_email"] = json!(a);
        fake.emails[0]["properties"]["hs_timestamp"] = json!("2026-12-15T00:00:00Z");
        let (drafts, _) = build_as("J06b", fake).await;
        assert!(
            drafts[0].warnings[0].contains("12/14 送信"),
            "{:?}",
            drafts[0].warnings
        );
    }

    #[tokio::test]
    async fn 別の取引にも付いたメールは案内らしいと言い切らない() {
        let url = "https://example.zoom.us/j/1234567890";
        for (deals, sure) in [
            (Some(vec!["1001"]), true),
            (Some(vec!["1001", "1002"]), false),
            (None, false),
        ] {
            let mut fake = received_fake(false, &[url]);
            fake.email_deals = deals.map(|d| d.into_iter().map(String::from).collect());
            let (drafts, _) = build_as("J06b", fake).await;
            let got = &drafts[0].warnings[0];
            assert_eq!(got.contains("案内らしい"), sure, "{got}");
            assert_eq!(got.contains("ほかの取引や定期の打ち合わせ"), !sure, "{got}");
        }
    }

    #[tokio::test]
    async fn 前日の行では_会議のurlが無いときだけ会議の案を出す() {
        let (drafts, _) = build_as("J07", received_fake(true, &[])).await;
        assert_eq!(drafts.len(), 1);
        assert!(drafts[0].id.starts_with("zoom@"), "{}", drafts[0].id);
        let url = "https://example.zoom.us/j/1234567890";
        let (drafts, _) = build_as("J07", received_fake(true, &[url])).await;
        assert!(drafts.is_empty());
    }

    /// J06b・J06c の行が J07 にまとまっているときは、消えた行と同じ会議の案と最初の案内を出す
    #[tokio::test]
    async fn まとまった前日の行には_会議の案と最初の案内を出す() {
        let build = |from: &'static str, urls: &'static [&'static str], made: bool| async move {
            let (hs, _st) = start(received_fake(from == "J06c", urls)).await;
            let mut t = task();
            t.junction = "J07".into();
            let mut ctx = ctx_with(hs, &[]);
            ctx.folded_from = Some(from.into());
            if made {
                ctx.actions = vec![made_before()];
            }
            let drafts = DRAFTER.build(&t, &ctx).await.unwrap();
            assert_eq!(super::super::build::check(&t, &drafts), Ok(()));
            drafts
        };
        let ids = |d: &[FlowDraft]| -> Vec<String> { d.iter().map(|d| d.id.clone()).collect() };
        for (from, sales) in [("J06b", false), ("J06c", true)] {
            let got = build(from, &[], false).await;
            assert_eq!(ids(&got), ["zoom@2026-12-20T10:00", "mail"], "{from}");
            // 会議の案は消えた行と同じ。案内は、前日の日時の確認を兼ねる文にする (D209)
            let (own, _) = build_as(from, received_fake(sales, &[])).await;
            assert_eq!(
                serde_json::to_value(&got[0]).unwrap(),
                serde_json::to_value(&own[0]).unwrap(),
                "{from}"
            );
            let body = got[1].body_text.as_deref().unwrap();
            for want in [
                "日時のご確認",
                "日時：2026/12/20 10:00",
                "会議の URL：",
                "当日のご連絡先：",
                "@",
            ] {
                assert!(body.contains(want), "{want}: {body}");
            }
            assert!(!body.contains('{'), "{body}");
            assert!(got[1]
                .warnings
                .iter()
                .any(|w| w.contains("URL がまだ入っていません")));
            assert!(!own[1]
                .body_text
                .as_deref()
                .unwrap()
                .contains("当日のご連絡先"));
            // 会議だけ作ってある: その URL を入れた案内だけ
            let got = build(from, &[], true).await;
            assert_eq!(ids(&got), ["mail"], "{from}");
            let body = got[0].body_text.as_deref().unwrap();
            assert!(body.contains("https://example.zoom.us/j/9"), "{body}");
            // 案内をもう送ってある: 出さない
            let got = build(from, &["https://example.zoom.us/j/1234567890"], false).await;
            assert!(got.is_empty(), "{from}");
        }
        // 前日の知らせの部品より先に並ぶ
        let order: Vec<&str> = super::super::for_junction("J07").map(|d| d.id()).collect();
        let at = |id: &str| order.iter().position(|x| *x == id).unwrap();
        assert!(at("apo_handover") < at("premeeting"), "{order:?}");
    }

    /// 案内らしいが URL の無いメールがあるときは、確かめることを先に出す
    #[tokio::test]
    async fn 案内を送ったと言い切れないときは_確かめることを先に出す() {
        const TEXT: &str = "案内らしいメールを 12/14 に送っています。日時と URL を確かめてください";
        for (from, sales) in [("J06b", false), ("J06c", true)] {
            for folded in [false, true] {
                let mut fake = received_fake(sales, &[""]);
                fake.emails[0]["properties"]["hs_email_subject"] = json!("お打ち合わせのご案内");
                let (hs, st) = start(fake).await;
                let mut t = task();
                t.junction = if folded { "J07" } else { from }.into();
                let mut ctx = ctx_with(hs, &[]);
                ctx.folded_from = folded.then(|| from.into());
                let got = DRAFTER.build(&t, &ctx).await.unwrap();
                assert_eq!(super::super::build::check(&t, &got), Ok(()));
                let ids: Vec<&str> = got.iter().map(|d| d.id.as_str()).collect();
                assert_eq!(ids, ["invite_check", "zoom@2026-12-20T10:00", "mail"]);
                assert!(got[0].body_text.as_deref().unwrap().starts_with(TEXT));
                assert!(got[1].warnings.iter().any(|w| w == TEXT));
                let calls = st.lock().unwrap().calls.clone();
                assert!(!calls.contains(&"POST companies/emails".to_string()));
            }
        }
    }

    /// ステージを移す直前の案内は送ったとみなし、別の日時の案内は外す (取引のメールも会社のメールも)
    #[tokio::test]
    async fn 直前に送った案内を数え_別の日時の案内は外す() {
        let url = "https://us06web.zoom.us/s/1234567890";
        for (at, text, want) in [
            ("2026-12-14T00:55:00Z", String::new(), true),
            ("2026-12-10T01:00:00Z", "12月20日（日）10:00".into(), true),
            ("2026-12-14T00:55:00Z", "12月18日（金）10:00".into(), false),
            ("2026-12-14T02:00:00Z", "12月18日（金）10:00".into(), false),
        ] {
            for company in [false, true] {
                let mut fake = received_fake(true, &[url]);
                let mail = &mut fake.emails[0]["properties"];
                mail["hs_timestamp"] = json!(at);
                mail["hs_email_text"] = json!(format!("{text}\n{url}"));
                if company {
                    fake.associations["emails"] = json!({"results": []});
                    fake.company_emails = Some(vec!["700".into()]);
                }
                let (drafts, _) = build_as("J06c", fake).await;
                let first = drafts[0].warnings.first().cloned().unwrap_or_default();
                let got = first.contains("案内らしい") || first.contains("会社に付いています");
                assert_eq!(got, want, "{at} {text} {company}: {first}");
                assert_ne!(drafts[0].id, "invite_check");
            }
        }
    }

    /// 会議の記録は行をまたいで見える (`actions::load`)。前の行で作った商談に、もう 1 つの案を出さない
    #[tokio::test]
    async fn 前の行で会議を作った商談には_もう1つ作る案を出さない() {
        for (junction, state, send) in [
            // 作ってある: 前日の行には出さない。J06b では作った URL を本文に出す
            ("J07", FlowActionState::Done, None),
            ("J06b", FlowActionState::Done, Some("すでに作ってあります")),
            // 分からない・予約中: 理由を出す (押す所は前の結果で閉じる)
            (
                "J07",
                FlowActionState::Unknown,
                Some("できたかどうか分かりません"),
            ),
            (
                "J06b",
                FlowActionState::Reserved,
                Some("できたかどうか分かりません"),
            ),
        ] {
            let (hs, _st) = start(received_fake(junction == "J07", &[])).await;
            let mut t = task();
            t.junction = junction.into();
            let mut ctx = ctx_with(hs, &[]);
            let mut a = made_before();
            a.state = state;
            ctx.actions = vec![a];
            let drafts = DRAFTER.build(&t, &ctx).await.unwrap();
            let zoom = drafts.iter().find(|d| d.id.starts_with("zoom@"));
            let Some(want) = send else {
                assert!(drafts.is_empty(), "{junction} {state:?}");
                continue;
            };
            let zoom = zoom.unwrap_or_else(|| panic!("{junction} {state:?}"));
            assert!(
                zoom.warnings.iter().any(|w| w.contains(want)),
                "{junction} {state:?}: {:?}",
                zoom.warnings
            );
        }
    }
}
