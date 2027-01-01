//! 「やること」の行の行き先 (`app_url`)。画面と朝の知らせ (DM) が同じ行き先を使う。
//!
//! 決まりの表の `app_url` は、管理者が保存した表があるとそちらが使われる。行の形 (取引 1 件・
//! 担当ごとの件数・暦) から決まる行き先はここで決め、保存した表が古くても同じ所を開くようにする。

use std::collections::BTreeSet;

use serde_json::json;

use super::members::parse_key;
use super::rules::{Aggregate, Condition, ObjectKind, ResolvedRule};
use crate::crm::queue_pipelines::{find_pipeline, StageRule};

/// 取引・応募・一覧を開く CRM
const CRM: &str = "/app/crm";
/// 架電一覧の中の「再契約の先」の一覧
pub const WINBACK_LIST: &str = "/app/crm?list=winback";
/// 再契約の先の決まり。行は取引 1 件でも、仕事 (かける人を決める) は一覧でする (D173)
const WINBACK_RULE: &str = "J25";
/// 架電一覧の中の「再架電日が来た」の並び (D195・D200)。担当ごとの件数の行は、その担当の並びを開く
pub const RECALL_LIST: &str = "/app/crm?list=recall";

/// 「やること」の画面で、その行を開いた形
pub fn row_url(key: &str) -> String {
    format!("/app/flow?task={}", urlencoding::encode(key))
}

/// 朝の知らせから開く URL に「やることから開いた」印を付ける (画面の行は `backToFlow.tsx` が付ける)。
/// 行った先に「やることへ戻る」が出て、架電一覧はつながりやすさ順が使えないとき今の順で出る
pub fn with_back(url: &str) -> String {
    if !url.starts_with("/app/") || url.starts_with("/app/flow") {
        return url.to_string();
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}back=flow")
}

/// 行の行き先。`id` は取引・応募の番号 (集計・暦の行は空)
pub fn app_url(rule: &ResolvedRule, key: &str, id: &str) -> String {
    if rule.rule.id == WINBACK_RULE {
        return WINBACK_LIST.to_string();
    }
    // 架電禁止・契約が続いている会社を外したのは、行を開いた一覧 (「取引を並べる」) だけ (D152)。
    // 架電一覧には外した会社の取引も並ぶので、件数の行はその行を開いた形にする
    if rule.rule.aggregate.is_some() && rule.rule.checks_no_call() {
        return row_url(key);
    }
    if let Some(list) = (rule.rule.app_url.as_deref()).filter(|u| u.starts_with(RECALL_LIST)) {
        // 「前から残っているもの」の行は古い分が多いので、30 日より前の並びを開く (開いた先から 30 日以内にも戻れる)
        return match parse_key(key) {
            Some((_, owner, carried)) => {
                let old = if carried { "&old=1" } else { "" };
                match owner {
                    // 全部で 1 行の決まりは、行き先に担当も書いてある (D247)
                    "none" | super::detect::TOTAL_KEY => format!("{list}{old}"),
                    o => format!("{list}&owner={o}{old}"),
                }
            }
            None => list.to_string(),
        };
    }
    if let Some(url) = owner_list(rule, key) {
        return url;
    }
    let one = !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
    match rule.rule.app_url.as_deref() {
        Some(t) if t.contains("{id}") && !id.is_empty() => t.replace("{id}", id),
        None | Some(CRM) if one && rule.rule.object == ObjectKind::Deal => {
            format!("{CRM}?deal={id}")
        }
        // CRM の入口だけでは自分の行を探し直すので、行を開いた形にする
        Some(t) if !t.contains("{id}") && t != CRM => t.to_string(),
        _ => row_url(key),
    }
}

/// 担当ごとの件数の行: 担当・ステージ・空の項目を付けた架電一覧。
/// 一覧で選べないパイプラインの決まりと、担当の項目が取引の担当者でない決まりは `None`
fn owner_list(rule: &ResolvedRule, key: &str) -> Option<String> {
    let r = &rule.rule;
    if !matches!(r.aggregate, Some(Aggregate::Owner | Aggregate::OwnerRows))
        || r.object != ObjectKind::Deal
        || r.aggregate_owner_property() != Some("hubspot_owner_id")
    {
        return None;
    }
    let (_, owner, _) = parse_key(key)?;
    let all = if rule.stages.is_empty() {
        &rule.entered_stages
    } else {
        &rule.stages
    };
    let known: Vec<(&str, &str, StageRule)> = all
        .iter()
        .filter(|s| !rule.not_stages.contains(*s))
        .filter_map(|(p, s)| Some((p.as_str(), s.as_str(), find_pipeline(p)?.rule(s)?)))
        .collect();
    if known.is_empty() {
        return None;
    }
    let mut q: Vec<(&str, String)> = Vec::new();
    let pipelines: BTreeSet<&str> = known.iter().map(|(p, _, _)| *p).collect();
    q.push((
        "pipelines",
        pipelines.into_iter().collect::<Vec<_>>().join(","),
    ));
    // いつも架電対象に出るステージ (未済) だけなら架電対象のまま、つながりやすさ順で並べる。
    // 次回日が来るまで架電対象に出ないステージがあれば「すべての取引」で、次回日の古い順
    let ready = known.iter().all(|(_, _, s)| *s == StageRule::All);
    if !ready {
        q.push(("scope", "all".into()));
    }
    q.extend(known.iter().map(|(_, s, _)| ("stage", s.to_string())));
    q.push((
        "owner",
        if owner == "none" { "unassigned" } else { owner }.into(),
    ));
    let empty: Vec<_> = r
        .conditions
        .iter()
        .filter_map(|c| match c {
            Condition::Empty { property } => {
                Some(json!({ "property": property, "operator": "NOT_HAS_PROPERTY", "values": [] }))
            }
            _ => None,
        })
        .collect();
    if !empty.is_empty() {
        q.push(("conditions", json!(empty).to_string()));
    }
    q.push((
        "sort",
        if ready {
            "contact_score_desc"
        } else {
            "next_call_asc"
        }
        .into(),
    ));
    let query: Vec<String> = q
        .iter()
        .map(|(k, v)| format!("{k}={}", urlencoding::encode(v)))
        .collect();
    Some(format!("{CRM}?{}", query.join("&")))
}
