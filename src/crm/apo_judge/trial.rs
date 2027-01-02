//! 「試しの判定」の控え。アポの自動判定の結果を、HubSpot に書く前でも「やること」で見られるようにする。
//!
//! - 判定の中身・HubSpot への書き込みには関わらない。判定が終わった後の結果を写すだけ
//! - 監査 Turso の `apo_judge_trials` に取引 1 件 1 行で残す (再起動しても消えないように)。読むのは起動の後の 1 回
//! - **先方の発言の引用と AI の理由の文は持たない** (この型に入れない)。残すのは、取引の番号・アポに入った時刻・区分・
//!   当たった条件の名前・電話の日時だけ。元の会話は、取引の通話を開いて見る
//! - 再起動の後は同じアポがもう一度判定され、答えが揺れることがある。**最初に出た点数を残す**
//!   (文字起こしなし・判定失敗だったものだけ、後から出た点数に置き換える)
//! - どのアポの判定かは、アポ日確定に入った時刻で見分ける。入り直したら前の分は使わない

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, RwLock};

use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde_json::Value;

use super::judge::{Grade, CONDITIONS, LAYERS};
use super::worker::{Verdict, GRADE_JUDGE_FAILED, GRADE_NO_TRANSCRIPT};
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;

/// 起動の後に読む日数 (商談がこれより先になることは少ない)
const LOAD_DAYS: i64 = 90;

/// 取引 1 件の試しの判定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApoTrial {
    pub deal_id: String,
    /// アポ日確定に入った時刻 (ミリ秒)
    pub entered_ms: i64,
    /// `apo_ai_grade` と同じ値
    pub grade: String,
    /// 当たった条件とアポ化しない層のキー ([`CONDITIONS`]・[`LAYERS`])
    pub met: Vec<String>,
    /// 判定に使った電話の時刻 (ミリ秒)
    pub call_ms: Option<i64>,
    pub judged_at: String,
}

fn labels(list: &[(&str, &str)], keep: impl Fn(&str) -> bool) -> String {
    let v: Vec<&str> = (list.iter())
        .filter(|(k, _)| keep(k))
        .map(|(_, l)| *l)
        .collect();
    if v.is_empty() {
        "なし".into()
    } else {
        v.join("・")
    }
}

impl ApoTrial {
    pub(super) fn new(deal_id: &str, entered_ms: i64, v: &Verdict, now: DateTime<Utc>) -> Self {
        let (grade, met, call_ms) = match v {
            Verdict::Scored { j, call_ms, .. } => {
                let met = (j.conditions.iter().filter(|c| c.present).map(|c| c.key))
                    .chain(j.excluded_keys.iter().copied())
                    .map(str::to_string)
                    .collect();
                (j.grade.value(), met, Some(*call_ms))
            }
            Verdict::NoTranscript(_) => (GRADE_NO_TRANSCRIPT, vec![], None),
            Verdict::JudgeFailed => (GRADE_JUDGE_FAILED, vec![], None),
        };
        Self {
            deal_id: deal_id.to_string(),
            entered_ms,
            grade: grade.to_string(),
            met,
            call_ms,
            judged_at: now.to_rfc3339(),
        }
    }

    fn graded(&self) -> Option<Grade> {
        [Grade::Warning, Grade::Normal, Grade::Attend]
            .into_iter()
            .find(|g| g.value() == self.grade)
    }

    /// 点数が付いたか (文字起こしなし・判定失敗ではない)
    pub fn scored(&self) -> bool {
        self.graded().is_some()
    }

    fn has(&self, key: &str) -> bool {
        self.met.iter().any(|m| m == key)
    }

    /// 根拠の文: 条件の名前と、どの電話か (引用は出さない)。点数が無ければ None
    pub fn basis(&self) -> Option<String> {
        self.graded()?;
        let call = self
            .call_ms
            .and_then(DateTime::from_timestamp_millis)
            .map(|t| {
                t.with_timezone(&crate::flow::detect::jst())
                    .format("%-m月%-d日 %-H時")
                    .to_string()
            });
        Some(format!(
            "当たった条件: {}\n当たらなかった条件: {}\nアポにしない方がよい理由: {}\n読んだ電話: {}",
            labels(&CONDITIONS, |k| self.has(k)),
            labels(&CONDITIONS, |k| !self.has(k)),
            labels(&LAYERS, |k| self.has(k)),
            call.map_or("分かりません".into(), |c| format!("{c}の電話")),
        ))
    }

    pub fn attend(&self) -> bool {
        self.grade == Grade::Attend.value()
    }

    pub fn normal(&self) -> bool {
        self.grade == Grade::Normal.value()
    }

    /// 一覧に添える短い文。点数が無ければ None
    pub fn short(&self) -> Option<String> {
        let label = self.graded()?.label();
        let score = CONDITIONS.iter().filter(|(k, _)| self.has(k)).count();
        Some(format!("試しの判定 {label} {score}/5 点"))
    }

    /// この時刻に入ったアポの判定か (HubSpot の時刻のずれは 1 秒まで同じとみなす)
    fn is_for(&self, entered: DateTime<FixedOffset>) -> bool {
        (entered.timestamp_millis() - self.entered_ms).abs() <= 1000
    }

    /// 前の控えを置き換えてよいか
    fn replaces(&self, old: &ApoTrial) -> bool {
        if (self.entered_ms - old.entered_ms).abs() <= 1000 {
            self.scored() && !old.scored()
        } else {
            self.entered_ms > old.entered_ms
        }
    }
}

/// 控えの全部 (プロセス内)
#[derive(Debug, Default)]
pub struct Trials {
    loaded: bool,
    by_deal: HashMap<String, ApoTrial>,
    unsaved: HashSet<String>,
}

impl Trials {
    fn add(&mut self, t: ApoTrial, save: bool) {
        if self.by_deal.get(&t.deal_id).is_some_and(|o| !t.replaces(o)) {
            return;
        }
        if save {
            self.unsaved.insert(t.deal_id.clone());
        }
        self.by_deal.insert(t.deal_id.clone(), t);
    }

    /// 今のアポの判定。前のアポの分しか無ければ None
    pub fn of(&self, deal_id: &str, entered: DateTime<FixedOffset>) -> Option<&ApoTrial> {
        self.by_deal.get(deal_id).filter(|t| t.is_for(entered))
    }

    pub fn is_empty(&self) -> bool {
        self.by_deal.is_empty()
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    #[cfg(test)]
    pub(crate) fn for_test(list: Vec<ApoTrial>) -> Self {
        let mut out = Self {
            loaded: true,
            ..Default::default()
        };
        list.into_iter().for_each(|t| out.add(t, false));
        out
    }
}

static TRIALS: LazyLock<RwLock<Trials>> = LazyLock::new(RwLock::default);

/// 今の控えを見る
pub fn with<R>(f: impl FnOnce(&Trials) -> R) -> R {
    f(&TRIALS.read().unwrap_or_else(|e| e.into_inner()))
}

fn change<R>(f: impl FnOnce(&mut Trials) -> R) -> R {
    f(&mut TRIALS.write().unwrap_or_else(|e| e.into_inner()))
}

/// 前に残した控えを読む (読めるまで、呼ばれるたびに試す)
pub async fn load(audit: Option<&AuditDb>) {
    if with(Trials::is_loaded) {
        return;
    }
    let Some(audit) = audit else {
        return;
    };
    match read(audit).await {
        Ok(rows) => change(|t| {
            rows.into_iter().for_each(|r| t.add(r, false));
            t.loaded = true;
        }),
        Err(e) => tracing::warn!(error = %e, "apo judge: trials not loaded"),
    }
}

async fn read(audit: &AuditDb) -> Result<Vec<ApoTrial>, String> {
    let since = (Utc::now() - Duration::days(LOAD_DAYS)).to_rfc3339();
    let rows = blocking(audit, move |t| {
        t.query(
            "SELECT deal_id, entered_ms, grade, met, call_ms, judged_at FROM apo_judge_trials WHERE judged_at >= ?1",
            &[&since],
        )
    })
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            // 時刻は文字で持つ (Turso の整数は応答によって文字で返る)
            Some(ApoTrial {
                deal_id: s("deal_id"),
                entered_ms: s("entered_ms").parse().ok()?,
                grade: s("grade"),
                met: (s("met").split(',').filter(|m| !m.is_empty()))
                    .map(str::to_string)
                    .collect(),
                call_ms: s("call_ms").parse().ok(),
                judged_at: s("judged_at"),
            })
        })
        .collect())
}

/// 判定の結果を控える。書けなかった分は次に呼ばれたときにもう一度書く
pub(super) async fn record(audit: Option<&AuditDb>, new: Vec<ApoTrial>) {
    // 前の控えを先に読む (読めないまま書くと、先に出た点数を上書きするため、書くのは読めてから)
    load(audit).await;
    change(|t| new.into_iter().for_each(|n| t.add(n, true)));
    let Some(audit) = audit.filter(|_| with(Trials::is_loaded)) else {
        return;
    };
    let rows: Vec<ApoTrial> = with(|t| {
        (t.unsaved.iter())
            .filter_map(|id| t.by_deal.get(id).cloned())
            .collect()
    });
    for row in rows {
        let id = row.deal_id.clone();
        match save(audit, row).await {
            Ok(()) => change(|t| t.unsaved.remove(&id)),
            Err(e) => {
                tracing::warn!(error = %e, "apo judge: trial not saved; will retry");
                return;
            }
        };
    }
}

async fn save(audit: &AuditDb, t: ApoTrial) -> Result<(), String> {
    blocking(audit, move |db| {
        let entered = t.entered_ms.to_string();
        let met = t.met.join(",");
        let call = t.call_ms.map(|s| s.to_string()).unwrap_or_default();
        db.execute(
            "INSERT INTO apo_judge_trials (deal_id, entered_ms, grade, met, call_ms, judged_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (deal_id) DO UPDATE SET entered_ms = excluded.entered_ms, grade = excluded.grade, \
             met = excluded.met, call_ms = excluded.call_ms, judged_at = excluded.judged_at",
            &[&t.deal_id, &entered, &t.grade, &met, &call, &t.judged_at],
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trial(entered_ms: i64, grade: &str, met: &[&str]) -> ApoTrial {
        ApoTrial {
            deal_id: "1".into(),
            entered_ms,
            grade: grade.into(),
            met: met.iter().map(|m| m.to_string()).collect(),
            call_ms: Some(1_767_243_600_000),
            judged_at: Utc::now().to_rfc3339(),
        }
    }

    fn at(ms: i64) -> DateTime<FixedOffset> {
        DateTime::from_timestamp_millis(ms).unwrap().fixed_offset()
    }

    #[test]
    fn 最初に出た点数を残し_入り直したら新しい分に替える() {
        let mut t = Trials::default();
        t.add(trial(1_000_000, "no_transcript", &[]), false);
        t.add(
            trial(1_000_000, "attend", &["budget", "timing", "competing"]),
            false,
        );
        // 再起動の後にもう一度判定して揺れても、行は動かない
        t.add(trial(1_000_500, "normal", &["budget"]), false);
        t.add(trial(1_000_000, "judge_failed", &[]), false);
        let got = t.of("1", at(1_000_000)).unwrap();
        assert!(got.attend());
        assert_eq!(got.short().as_deref(), Some("試しの判定 同席推奨 3/5 点"));
        t.add(trial(9_000_000, "no_transcript", &[]), false);
        assert!(t.of("1", at(1_000_000)).is_none(), "前のアポの分は使わない");
        assert_eq!(t.of("1", at(9_000_000)).unwrap().short(), None);
    }

    #[tokio::test]
    async fn 書いた控えをそのまま読み戻す() {
        let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let want = trial(1_767_000_000_123, "warning", &["budget", "no_issue"]);
        save(&audit, want.clone()).await.unwrap();
        save(&audit, want.clone()).await.unwrap();
        assert_eq!(read(&audit).await.unwrap(), vec![want.clone()]);
        assert_eq!(
            want.basis().unwrap(),
            "当たった条件: 予算の金額の目安\n当たらなかった条件: 入社時期が3か月以内・経営層・部長所長級・募集背景が欠員・検討中の他サービスあり\nアポにしない方がよい理由: 課題なし\n読んだ電話: 1月1日 14時の電話"
        );
    }
}
