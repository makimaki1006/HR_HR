//! 下書きをだれに見せるか。
//!
//! - 管理者: 全部
//! - コンサル側の行 (J19・J20・J22〜J24 と、番号の分からない行): 案件管理の「自分の担当」と同じ判定
//!   (`deal_access`、ADR-046。取引のコンサル担当。取引の担当者 (営業) は入らない)
//! - 営業側の行 (J01〜J18・J19e・J25・J26) と、取引が 1 件に決まらない行・応募の行: その「やること」の担当と、
//!   取引の HubSpot の担当 (`hubspot_owner_id`)
//! - ユニットごとの行 (J05b): **今の**そのユニットのユニット長だけ。一覧や覚えている下書きが前の人のままでも、
//!   見せる直前に保存された役割を読んで確かめる
//! - 取引の担当だけの根拠 (`FlowDraftSource::deal_owner_only`。アポの判定に使ったお客様の発言): 取引の HubSpot の担当と
//!   管理者だけ。「やること」の担当でも、取引の担当でなければ見せない ([`is_deal_owner`])
//! - 決まらない・読めないときは見せない側に倒す
//!
//! HubSpot への書き込みと Zoom の会議のボタンは、上に加えて、押せる人の一覧
//! (`FLOW_WRITE_ALLOWED_EMAILS`) にいる人だけ。一覧に無い人には、スイッチが切のときと同じに見せる。
//! 下書きは人をまたいで覚えるので、覚えている分は変えず、人ごとの応答 ([`view`]) だけを直す

use std::sync::Arc;

use super::build::is_deal;
use super::*;
use crate::flow::detect::unit_of_key;
use crate::flow::worker::FlowState;
use crate::flow::AssigneeSource;
use crate::handlers::job_copy_live::deal_access::deal_access;

/// 見ている人
#[derive(Debug, Clone)]
pub(super) struct Viewer {
    pub email: String,
    pub admin: bool,
    /// 押せる人の一覧 (`FLOW_WRITE_ALLOWED_EMAILS`) にいるか。管理者でも、一覧に無ければ false
    pub writer: bool,
}

/// 押せる人の一覧で絞るボタンのスイッチ
const WRITER_SWITCHES: [&str; 5] = [
    "FLOW_WRITE_REPORT_DRAFT",
    "FLOW_WRITE_YOMI",
    "FLOW_WRITE_STAGES",
    "FLOW_ZOOM_CREATE",
    "FLOW_ZOOM_CREATE_FIRST_MTG",
];

/// 押せる人の一覧で絞る下書きか。上の名前に足し忘れても、HubSpot に書くもの・会議を作るものは必ず絞る。
/// 社内の Slack への投稿 (前日確認のまとめ) は絞らない
pub(in crate::flow) fn writers_only(d: &FlowDraft) -> bool {
    !d.would_write.is_empty()
        || d.would_send.iter().any(|s| s.channel == FlowChannel::Zoom)
        || d.switch
            .as_ref()
            .is_some_and(|s| WRITER_SWITCHES.contains(&s.name.as_str()))
}

/// 全社の売上・請求・入金が並ぶ決まり。確かめた担当と管理者だけに見せる
/// (担当が決まらず回った先の人には見せない)
const COMPANY_WIDE: [&str; 4] = ["J16b", "J16c", "J16d", "J16f"];

/// 営業側の決まりか (枝 `J15b` は元の番号で見る)
fn sales_side(junction: &str) -> bool {
    #[cfg(test)]
    if junction == "TEST1" {
        return true;
    }
    // 初回 MTG の日が未定の行は、取引の担当 (FS) に出す
    if junction == "J19e" {
        return true;
    }
    let n: String = junction
        .strip_prefix('J')
        .unwrap_or("")
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    matches!(n.parse::<u32>(), Ok(1..=18 | 25 | 26))
}

fn same(a: Option<&str>, email: &str) -> bool {
    !email.trim().is_empty() && a.is_some_and(|a| a.trim().eq_ignore_ascii_case(email.trim()))
}

/// 「やること」の担当か。役割の候補 (まだ確かめていない人) と、担当が退職・空のため代わりに受けた人 (D194) は担当とみなさない
pub(super) fn assignee_is(task: &FlowTask, email: &str) -> bool {
    !matches!(
        task.assignee_source,
        AssigneeSource::Candidate | AssigneeSource::Instead
    ) && same(task.assignee_email.as_deref(), email)
}

/// 請求・入金の額が並ぶ行か
pub(in crate::flow) fn shows_money(task: &FlowTask) -> bool {
    COMPANY_WIDE.contains(&task.junction.as_str())
        || (task.junction == "J16e" && task.key.ends_with(":to:ops"))
}

/// 確かめた役割の担当か (担当が決まらず回った先の人は入れない)
pub(in crate::flow) fn confirmed_only(task: &FlowTask, email: &str) -> bool {
    task.assignee_source == AssigneeSource::Confirmed && assignee_is(task, email)
}

/// 担当か管理者か (担当だけの下書きを見られる・押せる)
pub(super) async fn is_owner(
    state: &Arc<AppState>,
    flow: &FlowState,
    task: &FlowTask,
    v: &Viewer,
) -> bool {
    if v.admin {
        return true;
    }
    if let Some(unit) = unit_of_key(&task.junction, &task.key) {
        let lead = flow.unit_lead_now(state.audit.as_ref(), unit).await;
        return same(lead.as_deref(), &v.email);
    }
    if is_deal(task) && !sales_side(&task.junction) {
        return deal_access(state, &task.object_id, &v.email)
            .await
            .is_full();
    }
    // 入金の期日を過ぎた行 (J16e) の業務管理部向けは請求・入金の額が並ぶので、4-4 と同じ範囲にする。
    // CS 向け (`:to:cs`) は額を出さないので、ほかの営業側の行と同じ
    if shows_money(task) {
        return confirmed_only(task, &v.email);
    }
    assignee_is(task, &v.email) || same(flow.deal_owner_email(&task.key).as_deref(), &v.email)
}

/// 取引の HubSpot の担当か管理者か。担当を読めない・古いときは false (見せない側)
pub(super) fn is_deal_owner(flow: &FlowState, task: &FlowTask, v: &Viewer) -> bool {
    v.admin || same(flow.deal_owner_email(&task.key).as_deref(), &v.email)
}

/// 見ている人に合わせた応答。担当でなければ、担当だけの下書き・根拠・その結果を外す。
/// 押せる人の一覧に無ければ、スイッチを切として返す (下書きの中身は変えない)
pub(super) fn view(
    mut body: FlowDraftResponse,
    owner: bool,
    deal_owner: bool,
    v: &Viewer,
) -> FlowDraftResponse {
    body.viewer_is_owner = owner;
    body.viewer_can_settle = v.admin;
    if !v.writer {
        for d in body.groups.iter_mut().flat_map(|g| &mut g.drafts) {
            if writers_only(d) {
                if let Some(s) = &mut d.switch {
                    s.mode = switch::FlowSwitchMode::Off;
                }
            }
        }
    }
    if !deal_owner {
        for d in body.groups.iter_mut().flat_map(|g| &mut g.drafts) {
            let before = d.sources.len();
            d.sources.retain(|s| !s.deal_owner_only);
            d.hidden_sources = (before - d.sources.len()) as u32;
        }
    }
    if owner {
        return body;
    }
    // 記録の値・入れた人のメールは、入力の欄と同じく担当と管理者だけ
    body.records.clear();
    for g in &mut body.groups {
        let before = g.drafts.len();
        g.drafts.retain(|d| d.audience == FlowAudience::All);
        g.hidden_drafts = (before - g.drafts.len()) as u32;
        for d in &mut g.drafts {
            let before = d.sources.len();
            d.sources.retain(|s| s.audience == FlowAudience::All);
            d.hidden_sources += (before - d.sources.len()) as u32;
        }
        // 結果の文 (会議の URL など) も、見せている下書きの分だけ
        g.actions
            .retain(|a| g.drafts.iter().any(|d| d.id == a.draft_id));
    }
    body
}

/// 取引のコンサル担当か (案件管理の「自分の担当」と同じ判定)
pub(super) async fn consultant_of(state: &Arc<AppState>, deal_id: &str, email: &str) -> bool {
    deal_access(state, deal_id, email).await.is_full()
}
