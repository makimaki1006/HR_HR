//! 「試しの判定」の控え。アポの自動判定の結果を、HubSpot に書く前でも「やること」で見られるようにする。
//!
//! - 判定の中身・HubSpot への書き込みには関わらない。判定が終わった後の結果を写すだけ
//! - 監査 Turso の `apo_judge_trials` に取引 1 件 1 行で残す (再起動しても消えないように)。読むのは起動の後の 1 回
//! - 再起動の後は同じアポがもう一度判定され、答えが揺れることがある。**最初に出た点数を残す**
//!   (文字起こしなし・判定失敗だったものだけ、後から出た点数に置き換える)
//! - どのアポの判定かは、アポ日確定に入った時刻で見分ける。入り直したら前の分は使わない

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, RwLock};

use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde_json::Value;

use super::judge::Grade;
use super::worker::{props_for, Verdict};
use super::{PROP_GRADE, PROP_REASON, PROP_SCORE};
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
    pub score: Option<u32>,
    /// 区分・点数・条件ごとの ○× と引用・理由 (`apo_ai_reason` に書くはずの文)
    pub detail: String,
    pub judged_at: String,
}

impl ApoTrial {
    pub(super) fn new(deal_id: &str, entered_ms: i64, v: &Verdict, now: DateTime<Utc>) -> Self {
        let props = props_for(v, now);
        let text = |k: &str| props.get(k).cloned().flatten();
        Self {
            deal_id: deal_id.to_string(),
            entered_ms,
            grade: text(PROP_GRADE).unwrap_or_default(),
            score: text(PROP_SCORE).and_then(|s| s.parse().ok()),
            detail: text(PROP_REASON).unwrap_or_default(),
            judged_at: now.to_rfc3339(),
        }
    }

    /// 点数が付いたか (文字起こしなし・判定失敗ではない)
    pub fn scored(&self) -> bool {
        self.score.is_some()
    }

    pub fn attend(&self) -> bool {
        self.grade == Grade::Attend.value()
    }

    pub fn normal(&self) -> bool {
        self.grade == Grade::Normal.value()
    }

    /// 一覧に添える短い文。点数が無ければ None
    pub fn short(&self) -> Option<String> {
        let score = self.score?;
        let label = [Grade::Warning, Grade::Normal, Grade::Attend]
            .into_iter()
            .find(|g| g.value() == self.grade)?
            .label();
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
            "SELECT deal_id, entered_ms, grade, score, detail, judged_at FROM apo_judge_trials WHERE judged_at >= ?1",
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
                score: s("score").parse().ok(),
                detail: s("detail"),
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
        let score = t.score.map(|s| s.to_string()).unwrap_or_default();
        db.execute(
            "INSERT INTO apo_judge_trials (deal_id, entered_ms, grade, score, detail, judged_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT (deal_id) DO UPDATE SET entered_ms = excluded.entered_ms, grade = excluded.grade, \
             score = excluded.score, detail = excluded.detail, judged_at = excluded.judged_at",
            &[&t.deal_id, &entered, &t.grade, &score, &t.detail, &t.judged_at],
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trial(entered_ms: i64, grade: &str, score: Option<u32>) -> ApoTrial {
        ApoTrial {
            deal_id: "1".into(),
            entered_ms,
            grade: grade.into(),
            score,
            detail: format!("{grade} の理由"),
            judged_at: Utc::now().to_rfc3339(),
        }
    }

    fn at(ms: i64) -> DateTime<FixedOffset> {
        DateTime::from_timestamp_millis(ms).unwrap().fixed_offset()
    }

    #[test]
    fn 最初に出た点数を残し_入り直したら新しい分に替える() {
        let mut t = Trials::default();
        t.add(trial(1_000_000, "no_transcript", None), false);
        t.add(trial(1_000_000, "attend", Some(3)), false);
        // 再起動の後にもう一度判定して揺れても、行は動かない
        t.add(trial(1_000_500, "normal", Some(2)), false);
        t.add(trial(1_000_000, "judge_failed", None), false);
        let got = t.of("1", at(1_000_000)).unwrap();
        assert!(got.attend());
        assert_eq!(got.short().as_deref(), Some("試しの判定 同席推奨 3/5 点"));
        t.add(trial(9_000_000, "no_transcript", None), false);
        assert!(t.of("1", at(1_000_000)).is_none(), "前のアポの分は使わない");
        assert_eq!(t.of("1", at(9_000_000)).unwrap().short(), None);
    }

    #[tokio::test]
    async fn 書いた控えをそのまま読み戻す() {
        let (audit, _conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let want = trial(1_767_000_000_123, "warning", Some(1));
        save(&audit, want.clone()).await.unwrap();
        save(&audit, want.clone()).await.unwrap();
        assert_eq!(read(&audit).await.unwrap(), vec![want]);
    }
}
