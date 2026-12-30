//! 決まりの種類 `external`（ほかの部品が出す一覧を「やること」にする）の純粋な部分。
//!
//! - 入力: MTG の前の知らせ（ADR-048）の部品が作る「決まったこと」。
//!   `mtg_reminder::promises_of` が一覧（[`ExternalPromise`]）にして返す
//! - 出力: 担当の「やること」（[`FlowTask`]）
//!
//! 決まり:
//! - 弊社の分で、期限があるものだけを出す。お客様の約束は出さない（MTG の前の知らせに参考として出るまま）
//! - 予定を書いただけの文（「25日10時に打ち合わせ」）は出さない
//! - 「記録あり」の手がかりがあっても「済み」にしない（人が押す）
//! - 応募者・顧客の担当者の名前は扱わない。受け取る文は、部品の側で `mask_names` を通した伏せ済みの文だけ
//!
//! 周回へのつなぎ（いつ・どの取引について一覧を引くか）は、1-1 の 2 本目が main に入ってから足す。

use std::collections::BTreeMap;

use chrono::NaiveDate;
use sha2::{Digest, Sha256};

use super::detect::BusinessCalendar;
use super::{AssigneeSource, FlowObjectType, FlowTask};

/// だれがやるか（MTG の前の知らせの「だれ」）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalWho {
    /// 弊社
    Ours,
    /// お客様
    Customer,
    /// 両方
    Both,
    /// 分からない
    Unknown,
}

/// ほかの部品が出す「約束」1 件。名前は伏せた文だけを受け取る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalPromise {
    /// 取引の番号
    pub deal_id: String,
    /// 取引名
    pub deal_name: String,
    /// 約束の文（応募者・顧客の担当者の名前は伏せてある）
    pub text: String,
    /// だれがやるか
    pub who: ExternalWho,
    /// 期限（YYYY-MM-DD）。読めなければ None
    pub due: Option<String>,
    /// 決まった日（MTG・電話の日、YYYY-MM-DD）
    pub said_on: String,
    /// 議事からか（false なら電話の要約から）
    pub from_minutes: bool,
    /// 終わった手がかりの記録がある（中身が合っているかは人が確かめる）
    pub recorded: bool,
    /// 予定を書いただけの文（やることではない）
    pub event: bool,
}

/// 「やること」にするときの周り（今日・暦・決まりの文面・担当）。
pub struct ExternalCtx<'a> {
    /// 今日（JST）
    pub today: NaiveDate,
    /// 営業日の暦（期限を過ぎた営業日数を数える）
    pub cal: &'a BusinessCalendar,
    /// 決まりID（決まりの表から渡す）
    pub junction: &'a str,
    /// 決まりの見出し
    pub junction_label: &'a str,
    /// HubSpot のポータル ID
    pub portal_id: &'a str,
    /// 取引の番号 → 担当（メール, 名前）。引くのは周回の側
    pub assignees: &'a BTreeMap<String, (String, String)>,
    /// 担当が決まらないときの宛先（空なら誰にも出さない）
    pub fallback_email: &'a str,
}

fn short_hash(s: &str) -> String {
    let h = Sha256::digest(s.as_bytes());
    h.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// 約束の一覧を「やること」にする（純粋関数。HubSpot も時計も読まない）。
pub fn tasks_from(promises: &[ExternalPromise], ctx: &ExternalCtx) -> Vec<FlowTask> {
    promises
        .iter()
        .filter(|p| p.who == ExternalWho::Ours && !p.event)
        .filter_map(|p| task_of(p, ctx))
        .collect()
}

fn task_of(p: &ExternalPromise, ctx: &ExternalCtx) -> Option<FlowTask> {
    // 期限と、決まった日のどちらかが読めなければ出さない（推測で埋めない）。
    let due = NaiveDate::parse_from_str(p.due.as_deref()?, "%Y-%m-%d").ok()?;
    let said_on = NaiveDate::parse_from_str(&p.said_on, "%Y-%m-%d").ok()?;
    let (email, name, missing, source) = match ctx.assignees.get(&p.deal_id) {
        Some((email, name)) if !email.trim().is_empty() => (
            Some(email.clone()),
            Some(name.clone()),
            false,
            AssigneeSource::DealField,
        ),
        _ => {
            let fb = ctx.fallback_email.trim();
            (
                (!fb.is_empty()).then(|| fb.to_string()),
                None,
                true,
                AssigneeSource::Fallback,
            )
        }
    };
    let action = if p.recorded {
        // 記録があっても「済み」にはしない。人が確かめて押す。
        format!("{}（記録あり）", p.text)
    } else {
        p.text.clone()
    };
    Some(FlowTask {
        // 同じ約束は同じ key（取引・決まった日・文で決まる）
        key: format!(
            "{}:{}:{}:{}",
            ctx.junction,
            p.deal_id,
            said_on.format("%Y-%m-%d"),
            short_hash(&p.text)
        ),
        junction: ctx.junction.to_string(),
        junction_label: ctx.junction_label.to_string(),
        step_from: format!(
            "{} の{}",
            said_on.format("%Y-%m-%d"),
            if p.from_minutes {
                "議事"
            } else {
                "電話の要約"
            }
        ),
        action,
        assignee_email: email,
        assignee_name: name,
        assignee_missing: missing,
        assignee_source: source,
        has_draft: super::drafts::has_draft(ctx.junction),
        object_type: FlowObjectType::Deal,
        object_id: p.deal_id.clone(),
        title: p.deal_name.clone(),
        started_at: format!("{}T00:00:00+09:00", said_on.format("%Y-%m-%d")),
        due_on: due.format("%Y-%m-%d").to_string(),
        overdue_days: ctx.cal.between(due, ctx.today),
        count: None,
        // 「済み」は人が押す
        can_mark_done: true,
        hubspot_url: crate::hubspot::deep_link::record_url(
            ctx.portal_id,
            crate::hubspot::RecordType::Deal,
            &p.deal_id,
        ),
        app_url: Some(format!("/app/job-copy?deal={}", p.deal_id)),
    })
}

#[cfg(test)]
mod tests {
    //! 値はすべて架空。対象の絞り込みと、行の形を確かめる。

    use std::collections::BTreeMap;

    use chrono::NaiveDate;

    use super::*;

    const TODAY: &str = "2026-12-16";

    /// 試験で上書きしたい項目だけ（`None` は既定のまま）。
    #[derive(Default)]
    struct Over {
        deal_id: Option<String>,
        text: Option<String>,
        who: Option<ExternalWho>,
        /// `Some(None)` で「期限なし」
        due: Option<Option<String>>,
        said_on: Option<String>,
        from_minutes: Option<bool>,
        recorded: Option<bool>,
        event: Option<bool>,
    }

    fn row(over: Over) -> ExternalPromise {
        ExternalPromise {
            deal_id: over.deal_id.unwrap_or_else(|| "7001".into()),
            deal_name: "架空取引".into(),
            text: over.text.unwrap_or_else(|| "求人票を直す".into()),
            who: over.who.unwrap_or(ExternalWho::Ours),
            due: over.due.unwrap_or_else(|| Some("2026-12-14".into())),
            said_on: over.said_on.unwrap_or_else(|| "2026-12-10".into()),
            from_minutes: over.from_minutes.unwrap_or(true),
            recorded: over.recorded.unwrap_or(false),
            event: over.event.unwrap_or(false),
        }
    }

    fn ctx<'a>(
        cal: &'a BusinessCalendar,
        assignees: &'a BTreeMap<String, (String, String)>,
    ) -> ExternalCtx<'a> {
        ExternalCtx {
            today: NaiveDate::parse_from_str(TODAY, "%Y-%m-%d").unwrap(),
            cal,
            junction: "J20b",
            junction_label: "議事の約束",
            portal_id: "0",
            assignees,
            fallback_email: "",
        }
    }

    #[test]
    fn 弊社の分で期限があるものだけ出す() {
        let cal = BusinessCalendar::default();
        let assignees = BTreeMap::new();
        let promises = vec![
            row(Over::default()),
            row(Over {
                who: Some(ExternalWho::Customer),
                ..Default::default()
            }),
            row(Over {
                who: Some(ExternalWho::Both),
                ..Default::default()
            }),
            row(Over {
                who: Some(ExternalWho::Unknown),
                ..Default::default()
            }),
            // 予定を書いただけの文
            row(Over {
                event: Some(true),
                ..Default::default()
            }),
            // 期限が読めない
            row(Over {
                due: Some(None),
                ..Default::default()
            }),
            // 期限の形が違う
            row(Over {
                due: Some(Some("12/14".into())),
                ..Default::default()
            }),
            // 決まった日が読めない
            row(Over {
                said_on: Some("いつか".into()),
                ..Default::default()
            }),
        ];
        let tasks = tasks_from(&promises, &ctx(&cal, &assignees));
        assert_eq!(tasks.len(), 1, "{tasks:?}");
        assert_eq!(tasks[0].action, "求人票を直す");
    }

    #[test]
    fn 行の形は決まりの表の行と同じ() {
        let cal = BusinessCalendar::default();
        let assignees = BTreeMap::from([(
            "7001".to_string(),
            ("synthetic@example.test".to_string(), "合成担当".to_string()),
        )]);
        let tasks = tasks_from(&[row(Over::default())], &ctx(&cal, &assignees));
        let t = &tasks[0];
        assert_eq!(t.junction, "J20b");
        assert_eq!(t.junction_label, "議事の約束");
        assert_eq!(t.step_from, "2026-12-10 の議事");
        assert_eq!(t.action, "求人票を直す");
        assert_eq!(t.assignee_email.as_deref(), Some("synthetic@example.test"));
        assert_eq!(t.assignee_name.as_deref(), Some("合成担当"));
        assert!(!t.assignee_missing);
        assert_eq!(t.assignee_source, AssigneeSource::DealField);
        assert_eq!(t.object_type, FlowObjectType::Deal);
        assert_eq!(t.object_id, "7001");
        assert_eq!(t.title, "架空取引");
        assert_eq!(t.started_at, "2026-12-10T00:00:00+09:00");
        assert_eq!(t.due_on, "2026-12-14");
        // 12/14（月）の期限を 12/16（水）に見た: 15・16 の 2 営業日
        assert_eq!(t.overdue_days, 2);
        assert_eq!(t.count, None);
        assert!(t.can_mark_done);
        assert_eq!(
            t.hubspot_url,
            "https://app.hubspot.com/contacts/0/record/0-3/7001/"
        );
        assert_eq!(t.app_url.as_deref(), Some("/app/job-copy?deal=7001"));
        // 下書きは、この決まりにはまだ無い
        assert!(!t.has_draft);
    }

    #[test]
    fn 電話の要約からの約束は前の工程が違う() {
        let cal = BusinessCalendar::default();
        let assignees = BTreeMap::new();
        let tasks = tasks_from(
            &[row(Over {
                from_minutes: Some(false),
                ..Default::default()
            })],
            &ctx(&cal, &assignees),
        );
        assert_eq!(tasks[0].step_from, "2026-12-10 の電話の要約");
    }

    #[test]
    fn 記録ありでも出し済みにはしない() {
        let cal = BusinessCalendar::default();
        let assignees = BTreeMap::new();
        let tasks = tasks_from(
            &[row(Over {
                recorded: Some(true),
                ..Default::default()
            })],
            &ctx(&cal, &assignees),
        );
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].action, "求人票を直す（記録あり）");
        assert!(tasks[0].can_mark_done);
    }

    #[test]
    fn 担当が引けなければ決まっていないとして出す() {
        let cal = BusinessCalendar::default();
        let assignees = BTreeMap::new();
        let mut c = ctx(&cal, &assignees);
        c.fallback_email = "synthetic-fallback@example.test";
        let tasks = tasks_from(&[row(Over::default())], &c);
        assert_eq!(
            tasks[0].assignee_email.as_deref(),
            Some("synthetic-fallback@example.test")
        );
        assert!(tasks[0].assignee_missing);
        assert_eq!(tasks[0].assignee_source, AssigneeSource::Fallback);
        // 宛先も空なら、誰にも出さない
        let tasks = tasks_from(&[row(Over::default())], &ctx(&cal, &assignees));
        assert_eq!(tasks[0].assignee_email, None);
        assert!(tasks[0].assignee_missing);
    }

    #[test]
    fn keyは取引と決まった日と文で決まる() {
        let cal = BusinessCalendar::default();
        let assignees = BTreeMap::new();
        let c = ctx(&cal, &assignees);
        let a = tasks_from(&[row(Over::default())], &c)[0].key.clone();
        // 同じ約束は同じ key
        let again = tasks_from(&[row(Over::default())], &c)[0].key.clone();
        assert_eq!(a, again);
        // 文が違えば別の key
        let other = tasks_from(
            &[row(Over {
                text: Some("別の約束".into()),
                ..Default::default()
            })],
            &c,
        )[0]
        .key
        .clone();
        assert_ne!(a, other);
        assert!(a.starts_with("J20b:7001:2026-12-10:"));
        // URL にそのまま使える形
        assert!(a
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_')));
    }

    #[test]
    fn 期限が過ぎていなければ0日() {
        let cal = BusinessCalendar::default();
        let assignees = BTreeMap::new();
        let tasks = tasks_from(
            &[row(Over {
                due: Some(Some("2026-12-18".into())),
                ..Default::default()
            })],
            &ctx(&cal, &assignees),
        );
        assert_eq!(tasks[0].overdue_days, 0);
    }

    #[test]
    fn 休みを数えない() {
        // 12/11（金）の期限を 12/16（水）に見た: 14・15・16 の 3 営業日（土日の 12・13 は数えない）
        let cal = BusinessCalendar::default();
        let assignees = BTreeMap::new();
        let tasks = tasks_from(
            &[row(Over {
                due: Some(Some("2026-12-11".into())),
                ..Default::default()
            })],
            &ctx(&cal, &assignees),
        );
        assert_eq!(tasks[0].overdue_days, 3);
    }
}
