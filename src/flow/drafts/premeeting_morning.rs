//! 前確のまとめを、営業日の朝に 1 日 1 通だけ Slack のチャンネルへ送る周回。
//!
//! `FLOW_ENABLED=1` かつ `FLOW_MAEKAKU_SLACK=auto` のときだけ動く。どちらかが違えば HubSpot を 1 回も読まない。
//!
//! - 対象: BPO のアポ日確定にいて、商談予定日が今日か翌営業日の取引。予定日が空・読めない・過ぎたまま・その前の休みの日の取引は、件数だけを添える
//! - 時刻: 設定 `maekaku.slack_time` (既定 08:00)。再起動などで過ぎても 2 時間以内なら送る
//! - 1 日 1 通: 送る前に `flow_actions` の行を取る ([`actions::once_auto`])。届いたか分からないときは送り直さない
//! - 失敗は 10 分あけて 3 回まで。3 回目か、送る時間の最後の回でも HubSpot を読めなければ「作れませんでした」と
//!   1 通送る (「対象なし」と読ませない)
//! - その日の 1 通を送れずに終わったら、裏の処理の状態 ([`crate::bg_retry`]) に「止まっている」と残す
//!   (管理者の見張りの表と、オーナーの朝の知らせに出る。HSA の見張りの代わり)
//! - 1 つの取引の通話だけ読めないときは、その取引を「確かめられない」の行にして続ける

use std::time::Duration as StdDuration;

use super::*;
use crate::crm::talk_review::slack_bot::{chat_post, escape, SLACK_API};
use crate::flow::actions::{self, ActionId};
use crate::flow::detect::BusinessCalendar;
use crate::flow::worker::FlowState;
use crate::hubspot::deep_link::{hubspot_portal_id, record_url};
use crate::hubspot::types::RecordType;

/// 裏の処理の状態の名前
const TASK: &str = "flow.maekaku_morning";
const TICK: StdDuration = StdDuration::from_secs(300);
/// 送る時刻を過ぎても取り返す長さ (分)
const CATCH_UP_MINUTES: i64 = 120;
const RETRY_MINUTES: i64 = 10;
const ATTEMPTS: u32 = 3;
/// 1 回の Search で読む件数
const PAGE: usize = 200;
/// 読むページの上限 (これを超えたら、全部読めたように見せず失敗にする)
const MAX_PAGES: usize = 25;

pub(super) static SLACK_TIME: SettingSpec = SettingSpec {
    key: "maekaku.slack_time",
    label: "前確のまとめを送る時刻 (営業日の朝)",
    default: || json!("08:00"),
    check: |v| match v.as_str().and_then(minutes_of) {
        Some(_) => Ok(()),
        None => Err("08:00 のように、時刻を 1 つ書いてください".into()),
    },
};

fn minutes_of(s: &str) -> Option<i64> {
    let t = chrono::NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()?;
    Some(chrono::Timelike::num_seconds_from_midnight(&t) as i64 / 60)
}

/// いま送る時間か (営業日で、送る時刻から 2 時間以内)
fn due(now: DateTime<FixedOffset>, at: i64, cal: &BusinessCalendar) -> bool {
    let m = chrono::Timelike::num_seconds_from_midnight(&now) as i64 / 60;
    cal.is_business_day(now.date_naive()) && (at..at + CATCH_UP_MINUTES).contains(&m)
}

/// 次にやり直すころには、送る時間が終わっているか
fn last_slot(now: DateTime<FixedOffset>, at: i64) -> bool {
    let m = chrono::Timelike::num_seconds_from_midnight(&now) as i64 / 60;
    // 周回の間隔の分だけ遅れることがある
    m + RETRY_MINUTES + TICK.as_secs() as i64 / 60 >= at + CATCH_UP_MINUTES
}

/// 今日の試し方 (プロセス内だけ。一度だけ送る記録は監査 DB にある)
#[derive(Default)]
struct Today {
    day: Option<NaiveDate>,
    tries: u32,
    last: Option<DateTime<FixedOffset>>,
    done: bool,
}

impl Today {
    /// 試すなら回数を足して true
    fn take(&mut self, now: DateTime<FixedOffset>) -> bool {
        if self.day != Some(now.date_naive()) {
            *self = Self {
                day: Some(now.date_naive()),
                ..Default::default()
            };
        }
        let waited = self
            .last
            .is_none_or(|t| now - t >= Duration::minutes(RETRY_MINUTES));
        if self.done || self.tries >= ATTEMPTS || !waited {
            return false;
        }
        self.tries += 1;
        self.last = Some(now);
        true
    }
}

/// 朝の周回を始める。動かす設定でなければ何もしない
pub fn spawn_worker(state: Arc<crate::AppState>) {
    if !FlowState::global().enabled || SLACK.mode() != FlowSwitchMode::Auto {
        tracing::info!("前確のまとめ: 無効 (FLOW_ENABLED=1 と FLOW_MAEKAKU_SLACK=auto のときだけ)");
        return;
    }
    let (Some(hubspot), Some(audit)) = (state.crm_hubspot(), state.audit.clone()) else {
        tracing::warn!("前確のまとめ: 無効 (HubSpot の鍵か監査 DB が無い)");
        return;
    };
    let hubspot = Arc::new(hubspot.background());
    tracing::info!("前確のまとめ: 有効");
    tokio::spawn(async move {
        let mut today = Today::default();
        loop {
            tick(&state, &hubspot, &audit, &mut today).await;
            tokio::time::sleep(TICK).await;
        }
    });
}

async fn tick(
    state: &Arc<crate::AppState>,
    hubspot: &Arc<HubSpotClient>,
    audit: &crate::audit::AuditDb,
    today: &mut Today,
) {
    let now = chrono::Utc::now().with_timezone(&jst());
    // 設定を読めないと、送る時刻も送り先も決められない。次の周回で読み直す
    let stored = match super::super::settings::load(audit).await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "前確のまとめ: 設定を読めませんでした");
            return;
        }
    };
    let ctx = DraftCtx {
        state: state.clone(),
        hubspot: Some(hubspot.clone()),
        audit: Some(audit.clone()),
        now,
        actions: vec![],
        records: vec![],
        unread: false,
        stored_settings: Arc::new(stored),
        folded_from: None,
        sent_urls: Arc::default(),
    };
    let cfg = FlowState::effective(&FlowState::global().settings(Some(audit)).await);
    let (days, yearly) = cfg.holiday_set();
    let cal = BusinessCalendar::new(days, yearly);
    let at = minutes_of(&setting_text(&ctx, &SLACK_TIME)).unwrap_or(8 * 60);
    if !due(now, at, &cal) || !today.take(now) {
        return;
    }
    let _task = crate::mem_watch::task(TASK);
    let last_try = today.tries >= ATTEMPTS || last_slot(now, at);
    match send_today(&ctx, audit, &cal, last_try).await {
        Ok(done) => {
            today.done = done;
            crate::bg_retry::report(TASK, 0, 1, None, Some(chrono::Utc::now()));
        }
        Err(e) => {
            tracing::warn!(error = %e, tries = today.tries, "前確のまとめ: 送れませんでした");
            if last_try {
                crate::bg_retry::report(TASK, 1, 1, Some(chrono::Utc::now()), None);
                crate::bg_retry::describe(
                    TASK,
                    format!("今日の前確のまとめを送れていません（{e}）"),
                );
            }
        }
    }
}

/// 今日の 1 通を作って送る。`Ok(true)` は今日はもうしない、`Ok(false)` は後でやり直す
async fn send_today(
    ctx: &DraftCtx,
    audit: &crate::audit::AuditDb,
    cal: &BusinessCalendar,
    last_try: bool,
) -> Result<bool, String> {
    let channel = slack_channel(ctx);
    let token = ["FLOW_MAEKAKU_SLACK_TOKEN", "TALK_REVIEW_SLACK_BOT_TOKEN"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .map(|v| v.trim().to_string());
    let Some(token) = token else {
        return Err("Slack の Bot のトークンがありません".into());
    };
    if channel.is_empty() {
        return Err("投稿先のチャンネルが設定されていません".into());
    }
    let day = ctx.now.date_naive();
    // もう送った・届いたか分からないなら、HubSpot を読まずに終わる
    let id = ActionId::new(&format!("MAEKAKU:{day}"), "premeeting", "slack");
    let before = actions::load(audit, &id.task_key, ctx.now.with_timezone(&chrono::Utc)).await?;
    if before.iter().any(|a| a.state != FlowActionState::Failed) {
        return Ok(true);
    }
    let target = cal.add(day + Duration::days(1), 0);
    let text = match compose(&DRAFTER, ctx, target).await {
        Ok(t) => t,
        Err(e) if last_try => {
            tracing::warn!(error = %e.0, "前確のまとめ: 作れませんでした");
            escape(&failed_text(target))
        }
        Err(e) => return Err(e.0),
    };
    let sent = actions::once_auto(audit, &id, &SLACK, move || async move {
        post(SLACK_API, &token, &channel, &text).await
    })
    .await?;
    match sent {
        // スイッチが閉じていた
        None => Ok(true),
        Some(r) if r.action.state == FlowActionState::Failed => Err(r.action.result),
        Some(r) => {
            tracing::info!(state = ?r.action.state, "前確のまとめ: 送りました");
            Ok(true)
        }
    }
}

fn failed_text(target: NaiveDate) -> String {
    format!(
        "前確チェック（今日と{}の商談）を作れませんでした。HubSpot の取引を読めていません。該当 0 件という意味ではありません。HubSpot で今日と翌営業日の商談を確かめてください。",
        target.format("%m/%d")
    )
}

/// 投稿を 1 回だけする (`text` は [`escape`] 済み)。届いたか分からないときは「分からない」(送り直さない)
async fn post(api: &str, token: &str, channel: &str, text: &str) -> SendOutcome {
    let http = match reqwest::Client::builder()
        .timeout(StdDuration::from_secs(20))
        .build()
    {
        Ok(h) => h,
        Err(_) => return SendOutcome::Failed("通信の用意ができませんでした".into()),
    };
    let body = json!({
        "channel": channel,
        "text": text,
        "unfurl_links": false,
        "unfurl_media": false
    });
    match chat_post(&http, api, token, &body).await {
        Ok(_) => SendOutcome::Done("チャンネルへ送りました".into()),
        Err(e) if e.maybe_sent => {
            SendOutcome::Unknown(format!("届いたか分かりません（{}）", e.reason))
        }
        Err(e) => SendOutcome::Failed(format!("送れませんでした（{}）", e.reason)),
    }
}

/// アポ日確定にいる取引を全部読む (ID の順に続きを読む)。
/// 途中のページが少なく返ることがあるので、0 件のページが返るまで続け、最初の `total` に足りなければ失敗にする
async fn read_deals(hs: &HubSpotClient) -> Result<Vec<HubSpotRecord>, DraftError> {
    let entered = maekaku::entered_prop();
    let mut out: Vec<HubSpotRecord> = Vec::new();
    let mut last = "0".to_string();
    let mut total: Option<u64> = None;
    for _ in 0..MAX_PAGES {
        let v = hs
            .search(
                "deals",
                json!({
                    "filterGroups": [{"filters": [
                        {"propertyName": "dealstage", "operator": "EQ", "value": maekaku::APPO_STAGE},
                        {"propertyName": "hs_object_id", "operator": "GT", "value": last}
                    ]}],
                    "sorts": [{"propertyName": "hs_object_id", "direction": "ASCENDING"}],
                    "properties": [
                        "dealname", "hubspot_owner_id",
                        maekaku::DATE_PROPS[0], maekaku::DATE_PROPS[1], entered
                    ],
                    "limit": PAGE
                }),
            )
            .await?;
        // 形が違う応答を「0 件」と読まない
        let rows = v
            .get("results")
            .and_then(Value::as_array)
            .and_then(|r| {
                r.iter()
                    .map(|x| crate::hubspot::client::parse_record(x).ok())
                    .collect::<Option<Vec<HubSpotRecord>>>()
            })
            .ok_or_else(|| DraftError("取引の検索の応答を読めませんでした".into()))?;
        let all = match total {
            Some(t) => t,
            None => v
                .get("total")
                .and_then(Value::as_u64)
                .ok_or_else(|| DraftError("取引の検索の応答を読めませんでした".into()))?,
        };
        total = Some(all);
        let Some(r) = rows.last() else {
            if (out.len() as u64) < all {
                return Err(DraftError(format!(
                    "アポ日確定の取引 {all} 件のうち {} 件しか読めませんでした",
                    out.len()
                )));
            }
            return Ok(out);
        };
        last = r.id.clone();
        out.extend(rows);
    }
    Err(DraftError(
        "アポ日確定の取引が多すぎて、全部は読めませんでした".into(),
    ))
}

/// まとめの 1 通の文を作る (読むだけ)。そのまま Slack に渡せる形 ([`escape`] 済み・取引へのリンクつき)
async fn compose(
    drafter: &Premeeting,
    ctx: &DraftCtx,
    target: NaiveDate,
) -> Result<String, DraftError> {
    let hs = ctx.hubspot()?;
    let today = ctx.now.date_naive();
    let (mut undated, mut unreadable, mut stale, mut holiday) = (0, 0, 0, 0);
    // (取引, 商談の日)
    let mut targets = Vec::new();
    for d in read_deals(hs).await? {
        let written = maekaku::DATE_PROPS
            .iter()
            .any(|p| !text_of(&d.properties, p).is_empty());
        match maekaku::meeting_date(&d.properties) {
            None if written => unreadable += 1,
            None => undated += 1,
            Some(m) if m < today => stale += 1,
            Some(m) if m == target || m == today => targets.push((d, m)),
            // 今日と翌営業日の間 (土日・祝日)
            Some(m) if m > today && m < target => holiday += 1,
            Some(_) => {}
        }
    }

    let ids: Vec<String> = targets.iter().map(|(d, _)| d.id.clone()).collect();
    let (mut calls_of, mut contacts_of) = if ids.is_empty() {
        Default::default()
    } else {
        (
            hs.batch_association_ids_complete("deals", "calls", &ids)
                .await?,
            hs.batch_association_ids_complete("deals", "contacts", &ids)
                .await?,
        )
    };
    let judge = drafter.judge();
    let cutoff = setting_u64(ctx, &CUTOFF_MINUTES) as i64;
    let max_calls = setting_u64(ctx, &MAX_CALLS) as usize;
    let mut owners: BTreeMap<String, Option<String>> = BTreeMap::new();
    let portal = hubspot_portal_id();
    let (mut lines, mut today_lines) = (Vec::new(), Vec::new());
    for (d, meeting) in &targets {
        let out = if *meeting == today {
            &mut today_lines
        } else {
            &mut lines
        };
        let owner_id = text_of(&d.properties, "hubspot_owner_id");
        if !owners.contains_key(&owner_id) {
            owners.insert(owner_id.clone(), read_owner_name(hs, &owner_id).await);
        }
        let name = text_of(&d.properties, "dealname");
        let name = if name.is_empty() {
            "（取引名なし）".to_string()
        } else {
            name
        };
        // 取引へのリンク。「|」は Slack のリンクの区切りなので置き換える
        let link = format!(
            "<{}|{}>",
            record_url(&portal, RecordType::Deal, &d.id),
            escape(&name).replace('|', "｜")
        );
        let base = match &owners[&owner_id] {
            Some(o) => format!("{link}（担当: {}）", escape(o)),
            None => format!("{link}（担当が分かりません）"),
        };
        let direct = calls_of.remove(&d.id).unwrap_or_default();
        let contacts = contacts_of.remove(&d.id).unwrap_or_default();
        // 1 件の失敗で全体を止めない。「未実施」にもしない
        let Ok(calls) = read_calls(hs, direct, &contacts).await else {
            out.push((
                Status::Unverified,
                format!("{base} — 通話の記録を読めませんでした → 記録を確かめてください"),
            ));
            continue;
        };
        let entered = maekaku::entered_at(&d.properties);
        let after = maekaku::calls_after_cutoff(entered, &calls, cutoff);
        let untimed = calls.iter().filter(|c| c.at.is_none()).count();
        let judged = maekaku::judge_calls(
            judge.as_ref(),
            &drafter.memory,
            *meeting,
            &after,
            max_calls,
            drafter.judge_limit,
        )
        .await;
        let mut o = maekaku::decide(entered, &after, &judged, untimed);
        if judge.is_none() {
            if let Some(r) = maekaku::unjudged_reason(&o) {
                o.reason = r;
            }
        }
        o.reason = escape(&o.reason);
        out.push((o.status, o.line(&base)));
    }
    let at = ctx.now.format("%Y-%m-%d %H:%M").to_string();
    let mut text = maekaku::summary_text(&maekaku::Summary {
        today,
        target,
        today_lines: &today_lines,
        lines: &lines,
        undated,
        stale,
        at: &at,
        ai: judge.is_some(),
    });
    if holiday > 0 {
        text.push_str(&format!(
            "\nその前の休みの日に商談予定の取引が {holiday} 件あります。対象に入れていません（日付が正しいか確かめてください）"
        ));
    }
    if unreadable > 0 {
        text.push_str(&format!(
            "\n商談予定日を読めない取引が {unreadable} 件あります。対象に入れていません"
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{client, spawn_fake};
    use super::*;

    fn at(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(s).unwrap()
    }

    #[test]
    fn 営業日の送る時刻から2時間だけ動く() {
        let cal = cs_assigned::calendar(&[]);
        for (now, want) in [
            ("2026-12-15T07:59:00+09:00", false),
            ("2026-12-15T08:00:00+09:00", true),
            ("2026-12-15T09:59:00+09:00", true),
            ("2026-12-15T10:00:00+09:00", false),
            // 土曜・元日
            ("2026-12-19T08:00:00+09:00", false),
            ("2027-01-01T08:00:00+09:00", false),
        ] {
            assert_eq!(due(at(now), 8 * 60, &cal), want, "{now}");
        }
        // 送る時間の最後の回 (次にやり直すころには時間が終わっている)
        assert!(!last_slot(at("2026-12-15T09:40:00+09:00"), 8 * 60));
        assert!(last_slot(at("2026-12-15T09:46:00+09:00"), 8 * 60));
        assert!((SLACK_TIME.check)(&json!("08:30")).is_ok());
        assert!((SLACK_TIME.check)(&json!("朝")).is_err());
    }

    #[test]
    fn やり直しは10分あけて3回まで_日が変われば戻る() {
        let mut t = Today::default();
        assert!(t.take(at("2026-12-15T08:00:00+09:00")));
        assert!(!t.take(at("2026-12-15T08:05:00+09:00")));
        assert!(t.take(at("2026-12-15T08:10:00+09:00")));
        assert!(t.take(at("2026-12-15T08:20:00+09:00")));
        assert!(!t.take(at("2026-12-15T08:30:00+09:00")));
        assert!(t.take(at("2026-12-16T08:00:00+09:00")));
        t.done = true;
        assert!(!t.take(at("2026-12-16T08:30:00+09:00")));
    }

    fn deal(id: &str, name: &str, day: &str) -> Value {
        json!({"id": id, "properties": {
            "dealname": name,
            "hubspot_owner_id": "9",
            "scheduled_business_meeting_date": day,
            (maekaku::entered_prop()): "2026-12-10T01:00:00Z"
        }})
    }

    /// 11 = 架電なし、12 = 通話の本文を読めない、ほかは対象外
    fn deals() -> Vec<Value> {
        vec![
            deal("11", "架空A & B", "2026-12-16"),
            deal("12", "架空C", "2026-12-16"),
            deal("13", "予定日なし", ""),
            deal("14", "読めない", "いつか"),
            deal("15", "過ぎた", "2026-12-01"),
            deal("16", "先の日", "2026-12-20"),
            deal("17", "今日の<社|名>", "2026-12-15"),
        ]
    }

    /// 関連が無いことの答え
    fn none(ids: &[&str]) -> Value {
        json!([{
            "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
            "context": {"fromObjectId": ids}
        }])
    }

    /// 検索の続き (ID の順)。1 回に `page` 件まで返す
    fn page_of(deals: &[Value], total: usize, page: usize, b: &Value) -> Value {
        let after: u64 = b["filterGroups"][0]["filters"][1]["value"]
            .as_str()
            .and_then(|v| v.parse().ok())
            .unwrap();
        let rows: Vec<&Value> = deals
            .iter()
            .filter(|d| d["id"].as_str().unwrap().parse::<u64>().unwrap() > after)
            .take(page)
            .collect();
        json!({"total": total, "results": rows})
    }

    #[tokio::test]
    async fn 途中のページが少なくても最後まで読み_足りなければ失敗にする() {
        let all: Vec<Value> = (1000..1201)
            .map(|i| deal(&i.to_string(), "架空", "2026-12-16"))
            .collect();
        for (have, total, ok) in [(201, 201, true), (199, 201, false)] {
            let rows = all[..have].to_vec();
            let (base, seen) = spawn_fake(Arc::new(move |_: &str, _: &str, b: &Value| {
                page_of(&rows, total, 150, b)
            }))
            .await;
            let r = read_deals(&client(&base)).await;
            assert_eq!(seen.lock().unwrap().len(), 3, "0 件のページまで読む");
            match r {
                Ok(v) => assert!(ok && v.len() == 201),
                Err(e) => assert!(!ok && e.0.contains("201 件のうち 199 件"), "{}", e.0),
            }
        }
    }

    async fn text_with(deals: Vec<Value>) -> Result<String, DraftError> {
        let (base, seen) = spawn_fake(Arc::new(
            move |_m: &str, path: &str, b: &Value| match path {
                "/crm/v3/objects/deals/search" => page_of(&deals, deals.len(), 200, b),
                "/crm/v3/owners/9" => json!({"id": "9", "lastName": "担当", "firstName": "一号"}),
                "/crm/v4/associations/deals/calls/batch/read" => json!({"results": [
                    {"from": {"id": "12"}, "to": [{"toObjectId": "501"}]}
                ], "errors": none(&["11", "17"])}),
                "/crm/v4/associations/deals/contacts/batch/read" => {
                    json!({"results": [], "errors": none(&["11", "12", "17"])})
                }
                // 形が違う応答 = 読めない
                "/crm/v3/objects/calls/batch/read" => json!("壊れた応答"),
                _ => json!({"results": []}),
            },
        ))
        .await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let p = Premeeting {
            judge: None,
            memory: JudgeMemory::new(),
            judge_limit: StdDuration::from_secs(1),
            zoom: Some(ZoomState::NotConfigured),
        };
        let r = compose(&p, &ctx, NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()).await;
        assert!(seen.lock().unwrap().iter().all(|(m, _)| m != "PATCH"));
        r
    }

    #[tokio::test]
    async fn 翌営業日の商談だけを並べ_数えられないものは分けて出す() {
        let t = text_with(deals()).await.unwrap();
        assert!(t.contains("12/16の商談 2件"), "{t}");
        // 今日の商談が先に並ぶ。取引名は HubSpot へのリンクで、Slack の記号は置き換える
        assert!(t.starts_with("📅 今日の商談(12/15 1件)"), "{t}");
        assert!(
            t.contains("/record/0-3/17/|今日の&lt;社｜名&gt;>（担当: 担当一号） — アポ確定"),
            "{t}"
        );
        assert!(t.contains("→ 商談の前に前確を"), "{t}");
        assert!(
            t.contains("/record/0-3/11/|架空A &amp; B>（担当: 担当一号） — アポ確定"),
            "{t}"
        );
        assert!(
            t.contains("|架空C>（担当: 担当一号） — 通話の記録を読めませんでした"),
            "{t}"
        );
        assert!(t.contains("未入力のアポ確定 1件"), "{t}");
        assert!(t.contains("過去のままステージ残留 1件"), "{t}");
        assert!(t.contains("読めない取引が 1 件"), "{t}");
        assert!(!t.contains("先の日"), "{t}");

        let none = text_with(vec![]).await.unwrap();
        assert!(
            none.contains("翌営業日に商談予定の案件はありません"),
            "{none}"
        );
    }

    #[tokio::test]
    async fn 取引を読めなければ対象なしと言わない() {
        let (base, _) =
            spawn_fake(Arc::new(|_m: &str, _p: &str, _b: &Value| json!({"x": 1}))).await;
        let ctx = DraftCtx::for_test(Some(client(&base)), None);
        let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        assert!(compose(&DRAFTER, &ctx, day).await.is_err());
        assert!(failed_text(day).contains("該当 0 件という意味ではありません"));
    }

    #[tokio::test]
    async fn 送った結果を分ける() {
        let ok = spawn_fake(Arc::new(|_: &str, _: &str, b: &Value| {
            assert_eq!(b["channel"], "C1");
            // 文は作る側で置き換え済み。リンクを壊さないよう、そのまま送る
            assert_eq!(b["text"], "<https://x|A &amp; B>");
            json!({"ok": true, "ts": "1.2"})
        }))
        .await
        .0;
        assert!(matches!(
            post(&ok, "t", "C1", "<https://x|A &amp; B>").await,
            SendOutcome::Done(_)
        ));
        let ng = spawn_fake(Arc::new(
            |_: &str, _: &str, _: &Value| json!({"ok": false, "error": "channel_not_found"}),
        ))
        .await
        .0;
        assert!(matches!(
            post(&ng, "t", "C1", "x").await,
            SendOutcome::Failed(_)
        ));
        // 応答が読めない = 届いたかもしれない
        let odd = spawn_fake(Arc::new(|_: &str, _: &str, _: &Value| json!({"ok": true})))
            .await
            .0;
        assert!(matches!(
            post(&odd, "t", "C1", "x").await,
            SendOutcome::Unknown(_)
        ));
    }
}
