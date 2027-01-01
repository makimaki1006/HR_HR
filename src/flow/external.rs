//! 決まりの種類 `external`（ほかの部品が出す一覧を「やること」にする）の純粋な部分。
//!
//! - 入力: MTG の前の知らせ（ADR-048）の部品が作る「決まったこと」。
//!   `mtg_reminder::promises_of` が一覧（[`ExternalPromise`]）にして返す
//! - 出力: 担当の「やること」（[`FlowTask`]）
//!
//! 決まり:
//! - 弊社の分で、期限があるものだけを出す。お客様の約束は、期限を過ぎたものを取引ごとにまとめ、
//!   催促の行 (J20f、[`super::feeds`]) にする (D218)
//! - 予定を書いただけの文（「25日10時に打ち合わせ」）は出さない
//! - 古い宿題（決まって 2 週間・期限から 1 週間を過ぎたもの）は出さない（MTG の前の知らせに畳んで出るまま）
//! - 「記録あり」の手がかりがあっても「済み」にしない（人が押す）
//! - **約束の文は一覧に出さない**。一覧はテスター全員に見えるので、文は下書きの側
//!   (`drafts::mtg_promise`) で、担当と管理者だけに見せる (D53)
//! - 受け取る文は、部品の側で `mask_names` を通した伏せ済みの文だけ
//!
//! 周回 (`worker`) は手元の値 (案件管理が持っている取引の一覧と、コンサルKPI のシート) だけを使い、
//! 期限を過ぎていても取りに行かない。取り直すのは営業日の朝 7 時からの 1 回 (朝の知らせの前。
//! 失敗したら 9 時までに 2 回までやり直す) と、起動の 5 分後の 1 回 (営業日の 7〜19 時だけ。
//! 取引の全件の検索と担当者の一覧、シート 13 枚)。人が画面を開いて手元の値が新しくなれば、次の周回でそれを使う。

use chrono::NaiveDate;
use sha2::{Digest, Sha256};

/// この決まりの番号（議事の約束）。
/// `J20b` は「掲載前の確認」(決まりの表・`drafts::prepublish`) が使う (D97)
pub const JUNCTION: &str = "J20c";
/// この決まりの見出し。
pub const LABEL: &str = "議事の約束";

use super::detect::BusinessCalendar;
use super::{AssigneeSource, FlowObjectType, FlowTask};
use crate::handlers::job_copy_live::PromiseStamp;

/// 期限の無い「顧客の約束」を、決まった日から何営業日で期限とみなすか (D218)
pub const HOMEWORK_DAYS: u32 = 5;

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
    /// 終わった手がかりの記録（中身が合っているかは人が確かめる）
    pub evidence: Option<String>,
    /// 予定を書いただけの文（やることではない）
    pub event: bool,
    /// 古い宿題（MTG の前の知らせが畳むもの）
    pub old: bool,
    /// 期限が「次の MTG まで」（日付では数えられない）
    pub due_next_mtg: bool,
    /// 約束を見分ける印（伏せる前の文の要約値の頭）
    pub mark: String,
    /// 議事の発言の引用
    pub quote: Option<String>,
    /// 元の記録へのリンク
    pub link: Option<String>,
    pub link_label: String,
    /// 古いかもしれない理由
    pub stale: Option<String>,
    /// 取引のコンサル担当（メール, 名前）。決まらなければ None
    pub assignee: Option<(String, String)>,
    /// 元の記録を読んだ時刻（`MM/DD HH:MM`）
    pub as_of: Option<String>,
}

/// 約束の番号。「やること」の「済み」の印はこの番号で残るので、「今日の MTG」も同じ番号で印を見る (D159)
pub(crate) fn promise_key(deal_id: &str, said_on: &str, mark: &str) -> String {
    format!("{JUNCTION}:{deal_id}:{said_on}:{mark}")
}

impl ExternalPromise {
    fn source(&self) -> &'static str {
        if self.from_minutes {
            "議事"
        } else {
            "電話の要約"
        }
    }

    /// どこで決まったか（「2026-12-10 の議事」）
    pub fn origin(&self) -> String {
        format!("{} の{}", self.said_on, self.source())
    }

    /// 「やること」の番号。同じ約束は同じ番号になる（取引・決まった日・印で決まる）
    pub fn key(&self) -> String {
        promise_key(&self.deal_id, &self.said_on, &self.mark)
    }

    /// 「やること」に出すか: 弊社の分で、期限があり、古くなく、予定だけの文でないもの
    pub fn is_task(&self) -> bool {
        self.who == ExternalWho::Ours && !self.event && !self.old && self.due.is_some()
    }

    /// 議事に残っている「顧客の約束」(宿題) を催促する日 (D218): 期限の翌営業日。期限が無ければ、決まった日の
    /// [`HOMEWORK_DAYS`] 営業日後を期限とみなす。「次の MTG まで」の約束・予定だけの文・お客様だけの分でないものは無し
    pub fn remind_on(&self, cal: &BusinessCalendar) -> Option<NaiveDate> {
        if !self.is_homework() {
            return None;
        }
        let day = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
        let due = match &self.due {
            Some(d) => day(d)?,
            None => cal.add(day(&self.said_on)?, HOMEWORK_DAYS),
        };
        Some(cal.add(due, 1))
    }

    fn is_homework(&self) -> bool {
        self.who == ExternalWho::Customer
            && self.from_minutes
            && !self.event
            && !(self.due.is_none() && self.due_next_mtg)
    }
}

/// 「やること」にするときの周り（今日・暦・決まりの文面・担当）。
pub struct ExternalCtx<'a> {
    /// 今日（JST）
    pub today: NaiveDate,
    /// 営業日の暦（期限を過ぎた営業日数を数える）
    pub cal: &'a BusinessCalendar,
    /// 決まりの見出し
    pub junction_label: &'a str,
    /// HubSpot のポータル ID
    pub portal_id: &'a str,
    /// 担当が決まらないときの宛先（空なら担当なしで出す）
    pub fallback_email: &'a str,
    /// コンサル担当が退職した・空のときに代わりに出す、確かめたマネージャーのメール (D193。確かめていなければ空)
    pub instead_email: &'a str,
}

/// コンサル担当が退職した・空のときに代わりに出す役割 (D193)
pub const INSTEAD_ROLE: &str = "マネージャー";

pub(crate) fn short_hash(s: &str) -> String {
    let h = Sha256::digest(s.as_bytes());
    h.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// 電話の要約（電話の約束の元）を読めたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PhoneRead {
    /// 取り直して読めた
    Read,
    /// 取り直したが読めなかった
    Failed,
    /// 取り直していない（手元の値）
    Held,
}

/// 引き直した結果。
pub(crate) struct PromiseRead {
    pub list: Vec<ExternalPromise>,
    pub stamp: Option<PromiseStamp>,
    pub phone: PhoneRead,
    /// 手元に電話の要約があるか（無ければ `list` に電話の約束は入っていない）
    pub has_phone: bool,
    /// 電話の要約・MTG の議事が、いつの分まであるか
    pub days: crate::handlers::job_copy_live::SourceDays,
}

/// 元の記録を取り直す。(全部読めたか, 電話の要約を読めたか) を返す
pub(crate) async fn refresh() -> (bool, PhoneRead) {
    use crate::handlers::job_copy_live::{deal_access, refresh_promise_sources};
    /// 取り直しを待つ上限。過ぎたら手元の値で出す
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(150);
    let Some(service) = deal_access::registered() else {
        return (false, PhoneRead::Failed);
    };
    match tokio::time::timeout(LIMIT, refresh_promise_sources(&service)).await {
        Ok((all, true)) => (all, PhoneRead::Read),
        _ => (false, PhoneRead::Failed),
    }
}

/// 電話の要約が手元に無ければ読みに行く（営業日の朝を待たない。起動の後はまだ手元に無いため）。
/// 手元にあれば読まない
pub(crate) async fn read_phone_if_missing() -> PhoneRead {
    /// 読むのを待つ上限。過ぎたら次の周回でまた試す
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(90);
    match tokio::time::timeout(
        LIMIT,
        crate::handlers::job_copy_live::load_phone_if_missing(),
    )
    .await
    {
        Ok(None) => PhoneRead::Held,
        Ok(Some(true)) => PhoneRead::Read,
        Ok(Some(false)) | Err(_) => PhoneRead::Failed,
    }
}

/// 稼働中の取引の約束を引く（周回が裏で走らせる組み立てから）。失敗は人に見せる文で返す。
/// 手元の記録が `since` から変わっていなければ `None`。`phone` は、直前の取り直しの結果 (していなければ `Held`)
pub(crate) async fn read(
    phone: PhoneRead,
    since: Option<PromiseStamp>,
) -> Result<Option<PromiseRead>, String> {
    use crate::handlers::job_copy_live::{deal_access, mtg_promises, ToolError};
    /// 数百件の取引の記録を組み立てるので、数分かかることがある。周回は待たず裏で走らせる (`worker`)。
    /// これは止まったときに「組み立て中」を戻すための上限 (仮。組み立て自体は途中で止められない)
    const LIMIT: std::time::Duration = std::time::Duration::from_secs(20 * 60);
    let Some(service) = deal_access::registered() else {
        return Err("案件管理の読み取りが始まっていません".into());
    };
    // 取り直した回は、結果 (電話の要約を読めたか) を必ず伝える
    let since = since.filter(|_| phone == PhoneRead::Held);
    match tokio::time::timeout(LIMIT, mtg_promises(&service, None, since.as_ref())).await {
        Ok(Ok(None)) => Ok(None),
        Ok(Ok(Some((list, stamp)))) => Ok(Some(PromiseRead {
            list: (list.into_iter())
                .filter(|p| p.is_task() || p.is_homework())
                .collect(),
            phone,
            has_phone: stamp.summary.is_some(),
            stamp: Some(stamp),
            days: crate::handlers::job_copy_live::promise_source_days().await,
        })),
        Ok(Err(ToolError::Preparing)) => Err("案件の一覧を準備しています".into()),
        Ok(Err(ToolError::Cannot(why))) => Err(why),
        Ok(Err(ToolError::Read(_))) => Err("案件の記録を読めませんでした".into()),
        Err(_) => Err("20 分たっても組み立て終わりませんでした".into()),
    }
}

/// 約束の一覧を「やること」にする（純粋関数。HubSpot も時計も読まない）。
pub fn tasks_from(promises: &[ExternalPromise], ctx: &ExternalCtx) -> Vec<FlowTask> {
    let mut seen = std::collections::HashSet::new();
    promises
        .iter()
        // 同じ取引・同じ日の同じ文は 1 つにまとめる (番号が同じで「済み」も両方に効くため)
        .filter(|p| p.is_task() && seen.insert(p.key()))
        .filter_map(|p| task_of(p, ctx))
        .collect()
}

fn task_of(p: &ExternalPromise, ctx: &ExternalCtx) -> Option<FlowTask> {
    // 期限と、決まった日のどちらかが読めなければ出さない（推測で埋めない）。
    let due = NaiveDate::parse_from_str(p.due.as_deref()?, "%Y-%m-%d").ok()?;
    let said_on = NaiveDate::parse_from_str(&p.said_on, "%Y-%m-%d").ok()?;
    let instead = ctx.instead_email.trim();
    let substitute = p
        .assignee
        .as_ref()
        .is_none_or(|(email, _)| email.trim().is_empty())
        && !instead.is_empty();
    let (email, name, missing, source) = match &p.assignee {
        Some((email, name)) if !email.trim().is_empty() => (
            Some(email.clone()),
            Some(name.clone()),
            false,
            AssigneeSource::DealField,
        ),
        _ if substitute => (
            Some(instead.to_string()),
            Some(INSTEAD_ROLE.to_string()),
            false,
            AssigneeSource::Instead,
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
    // 約束の文は入れない（一覧はテスター全員に見える）。中身は下書きの欄に出す
    let recorded = if p.evidence.is_some() {
        "。終わったかもしれない記録あり"
    } else {
        ""
    };
    let as_of = p
        .as_of
        .as_ref()
        .map(|t| format!("。{t} に読んだ記録"))
        .unwrap_or_default();
    Some(FlowTask {
        key: p.key(),
        junction: JUNCTION.to_string(),
        junction_label: if substitute {
            format!("{}{}", ctx.junction_label, super::detect::INSTEAD_LABEL)
        } else {
            ctx.junction_label.to_string()
        },
        step_from: p.origin(),
        // 担当が退職・空のため代わりに受けた行は、担当を付け直してもらうだけ (D194。約束の中身は見せない)
        action: if substitute {
            super::detect::INSTEAD_ACTION.to_string()
        } else {
            format!("約束したことを期限までにする（中身は下書きの欄{recorded}{as_of}）")
        },
        assignee_email: email,
        assignee_name: name,
        assignee_missing: missing,
        assignee_source: source,
        has_draft: !substitute && super::drafts::has_draft(JUNCTION),
        object_type: FlowObjectType::Deal,
        object_id: p.deal_id.clone(),
        title: p.deal_name.clone(),
        started_at: format!("{}T00:00:00+09:00", said_on.format("%Y-%m-%d")),
        due_on: due.format("%Y-%m-%d").to_string(),
        overdue_days: ctx.cal.between(due, ctx.today),
        count: None,
        carried_count: None,
        meeting_on: None,
        ends_on: None,
        // 「済み」は人が押す (代わりに受けた人は、担当を付け直すまで押さない。D194)
        can_mark_done: !substitute,
        hubspot_url: crate::hubspot::deep_link::record_url(
            ctx.portal_id,
            crate::hubspot::RecordType::Deal,
            &p.deal_id,
        ),
        app_url: Some(if substitute {
            super::links::row_url(&p.key())
        } else {
            format!("/app/job-copy?deal={}", p.deal_id)
        }),
    })
}

#[cfg(test)]
mod tests {
    //! 値はすべて架空。対象の絞り込みと、行の形を確かめる。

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
        evidence: Option<String>,
        event: Option<bool>,
        old: bool,
    }

    fn row(over: Over) -> ExternalPromise {
        let text = over.text.unwrap_or_else(|| "求人票を直す".into());
        ExternalPromise {
            mark: short_hash(&text),
            old: over.old,
            due_next_mtg: false,
            quote: None,
            link: None,
            link_label: String::new(),
            stale: None,
            assignee: None,
            as_of: None,
            deal_id: over.deal_id.unwrap_or_else(|| "7001".into()),
            deal_name: "架空取引".into(),
            text,
            who: over.who.unwrap_or(ExternalWho::Ours),
            due: over.due.unwrap_or_else(|| Some("2026-12-14".into())),
            said_on: over.said_on.unwrap_or_else(|| "2026-12-10".into()),
            from_minutes: over.from_minutes.unwrap_or(true),
            evidence: over.evidence,
            event: over.event.unwrap_or(false),
        }
    }

    fn ctx(cal: &BusinessCalendar) -> ExternalCtx<'_> {
        ExternalCtx {
            today: NaiveDate::parse_from_str(TODAY, "%Y-%m-%d").unwrap(),
            cal,
            junction_label: "議事の約束",
            portal_id: "0",
            fallback_email: "",
            instead_email: "",
        }
    }

    #[test]
    fn 弊社の分で期限があるものだけ出す() {
        let cal = BusinessCalendar::default();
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
            // 古い宿題
            row(Over {
                old: true,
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
        let tasks = tasks_from(&promises, &ctx(&cal));
        assert_eq!(tasks.len(), 1, "{tasks:?}");
        // 約束の文は、テスター全員に見える一覧に出さない
        let shown = serde_json::to_string(&tasks[0]).unwrap();
        assert!(!shown.contains("求人票を直す"), "{shown}");
    }

    #[test]
    fn 行の形は決まりの表の行と同じ() {
        let cal = BusinessCalendar::default();
        let mut p = row(Over::default());
        p.assignee = Some(("synthetic@example.test".into(), "合成担当".into()));
        let tasks = tasks_from(&[p], &ctx(&cal));
        let t = &tasks[0];
        assert_eq!(t.junction, "J20c");
        assert_eq!(t.junction_label, "議事の約束");
        assert_eq!(t.step_from, "2026-12-10 の議事");
        assert!(t.action.contains("中身は下書きの欄"), "{}", t.action);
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
        // 中身は下書きの側にある
        assert!(t.has_draft);
    }

    #[test]
    fn 電話の要約からの約束は前の工程が違う() {
        let cal = BusinessCalendar::default();
        let tasks = tasks_from(
            &[row(Over {
                from_minutes: Some(false),
                ..Default::default()
            })],
            &ctx(&cal),
        );
        assert_eq!(tasks[0].step_from, "2026-12-10 の電話の要約");
    }

    #[test]
    fn 記録ありでも出し済みにはしない() {
        let cal = BusinessCalendar::default();
        let tasks = tasks_from(
            &[row(Over {
                evidence: Some("12/11 に電話をかけた記録があります（60 秒）".into()),
                ..Default::default()
            })],
            &ctx(&cal),
        );
        assert_eq!(tasks.len(), 1);
        assert!(tasks[0].action.contains("記録あり"), "{}", tasks[0].action);
        assert!(tasks[0].can_mark_done);
    }

    /// D193: コンサル担当が退職・空なら、確かめたマネージャーに出し、文の頭にそう書く
    #[test]
    fn 担当が退職空なら確かめたマネージャーに出す() {
        let cal = BusinessCalendar::default();
        let mut c = ctx(&cal);
        c.fallback_email = "synthetic-fallback@example.test";
        c.instead_email = "synthetic-manager@example.test";
        let tasks = tasks_from(&[row(Over::default())], &c);
        assert_eq!(
            tasks[0].assignee_email.as_deref(),
            Some("synthetic-manager@example.test")
        );
        assert!(!tasks[0].assignee_missing);
        assert_eq!(
            tasks[0].action,
            "担当が退職・空です。HubSpot で担当を付け直してください"
        );
        assert_eq!(tasks[0].assignee_source, AssigneeSource::Instead);
        assert!(!tasks[0].has_draft && !tasks[0].can_mark_done);
        // 開くのはこの行。HubSpot へは「HubSpot で開く」の 1 つだけ
        assert!(
            (tasks[0].app_url.as_deref()).is_some_and(|u| u.starts_with("/app/flow?task=")),
            "{:?}",
            tasks[0].app_url
        );
        assert_eq!(tasks[0].junction_label, "議事の約束（担当の付け直し）");

        // 担当がいれば、その人に出し、文はそのまま
        let mut p = row(Over::default());
        p.assignee = Some(("synthetic@example.test".into(), "合成担当".into()));
        let tasks = tasks_from(&[p], &c);
        assert_eq!(
            tasks[0].assignee_email.as_deref(),
            Some("synthetic@example.test")
        );
        assert!(!tasks[0].action.contains("担当が退職・空"));
        assert!(tasks[0].can_mark_done);
    }

    #[test]
    fn 担当が引けなければ決まっていないとして出す() {
        let cal = BusinessCalendar::default();
        let mut c = ctx(&cal);
        c.fallback_email = "synthetic-fallback@example.test";
        let tasks = tasks_from(&[row(Over::default())], &c);
        assert_eq!(
            tasks[0].assignee_email.as_deref(),
            Some("synthetic-fallback@example.test")
        );
        assert!(tasks[0].assignee_missing);
        assert_eq!(tasks[0].assignee_source, AssigneeSource::Fallback);
        // 宛先も空なら、担当なしで出す
        let tasks = tasks_from(&[row(Over::default())], &ctx(&cal));
        assert_eq!(tasks[0].assignee_email, None);
        assert!(tasks[0].assignee_missing);
    }

    #[test]
    fn keyは取引と決まった日と文で決まる() {
        let cal = BusinessCalendar::default();
        let c = ctx(&cal);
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
        // 伏せ方が変わって文が変わっても、印（伏せる前の文）が同じなら同じ key
        let mut masked = row(Over::default());
        masked.text = "（名前）さんの求人票を直す".into();
        assert_eq!(masked.key(), a);
        assert!(a.starts_with("J20c:7001:2026-12-10:"));
        // URL にそのまま使える形
        assert!(a
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_')));
    }

    #[test]
    fn 期限が過ぎていなければ0日() {
        let cal = BusinessCalendar::default();
        let tasks = tasks_from(
            &[row(Over {
                due: Some(Some("2026-12-18".into())),
                ..Default::default()
            })],
            &ctx(&cal),
        );
        assert_eq!(tasks[0].overdue_days, 0);
    }

    #[test]
    fn 休みを数えない() {
        // 12/11（金）の期限を 12/16（水）に見た: 14・15・16 の 3 営業日（土日の 12・13 は数えない）
        let cal = BusinessCalendar::default();
        let tasks = tasks_from(
            &[row(Over {
                due: Some(Some("2026-12-11".into())),
                ..Default::default()
            })],
            &ctx(&cal),
        );
        assert_eq!(tasks[0].overdue_days, 3);
    }
}
