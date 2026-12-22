//! 業務の決まりの見張り（R1〜R26 の 19 個）を CSV に書き出す（RL44）。
//!
//! 仕様: `docs/rikurozi_ops/tasks/RL44-watch-rules.md`
//! 決定: 見張り 19 個（場面・破られたら誰に印を出すか・元のデータ）は 2026-12-22 オーナー決定（暫定）。
//!       日数・割合の境目の既定、データが無い見張りの扱い（「データ待ち」と書く）、FB の記録の列、
//!       向け先ごとの分け方（1 つの印を向け先ごとの行にする）は設計役の判断（オーナー未合意）。
//!
//! - `watch_alerts.csv`: 印 1 つ × 向け先 1 つ ＝ 1 行。向け先の列（`audience`）で絞って見る。
//!   データが無くて判定できない見張りは、件数 0 ではなく `status = data_pending` の行を向け先ごとに 1 行出す。
//!   `scope_type`/`scope_id` は RL21 の決まりのまま（`member` ならその人とユニットのフォルダ、`unit` ならその
//!   ユニットのフォルダにも入る。空なら `all/` だけ）。
//! - `watch_summary.csv`: 見張り 1 つ ＝ 1 行（状態・件数・一部だけ判定したか）。
//! - `watch_feedback.csv`: R18 の FB の記録の入力の型（今入っている記録を書き、シートで足して `feedback-import` で戻す）。
//! - DB には書かない（読み取り専用の接続で動く）。書き出したファイルは手元にだけ置く（コミットしない）。
//! - DB を読む処理と、純粋な計算（営業日の数え方・判定・CSV の 1 行）を分ける。

use anyhow::{anyhow, bail, Result};
use chrono::{Datelike, Duration, NaiveDate, Weekday};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::Path;

use super::benchmark_departments;
use super::consumption::{self, parse_day};
use super::cs::{self, AssignmentState};
use super::cs_export::expiration_date;
use super::db::sqlite_reason;
use super::hubspot_export::{is_property_name, EXTRA_PREFIX};
use super::pace_export::{self, PaceStatus};
use super::stale_export::parse_meeting_date;
use super::summary_export::csv_line;

/// 書き出した結果（CLI の出力に使う数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchExport {
    /// 印の数（向け先ごとに分ける前。データ待ちの行は入らない）。
    pub alerts: usize,
    /// 印の出た見張りの数。
    pub rules_alert: usize,
    /// データ待ちの見張りの数。
    pub rules_data_pending: usize,
    /// `watch_feedback.csv` の行の数。
    pub feedback_rows: usize,
}

/// 書くファイルの名前。途中で失敗したときに、この 3 つを消す。
pub(crate) const FILE_NAMES: [&str; 3] = [
    "watch_alerts.csv",
    "watch_summary.csv",
    "watch_feedback.csv",
];

/// 表計算で文字化けしないよう、ファイルの先頭に付ける BOM。
const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

pub(crate) const ALERTS_HEADER: &str = "rule,rule_label,audience,status,scope_type,scope_id,hubspot_deal_id,since_date,value,threshold,days_over,unit,note";
pub(crate) const SUMMARY_HEADER: &str =
    "rule,rule_label,audience,cadence,status,coverage,alerts,period,note";
pub(crate) const FEEDBACK_HEADER: &str = "day,target_member_id,issue,next_action";

/// パイプラインとステージ（HubSpot の ID。`data-request.md` 3.1 と同じ扱い）。
const PIPELINE_FS: &str = "default";
const PIPELINE_BPO: &str = "753186575";
const PIPELINE_ACCOUNTING: &str = "22417753";
const STAGE_BPO_APO_FIXED: &str = "1095457875";
const STAGE_FIRST_CHECK: &str = "53282375";
const STAGE_CANCEL_OCCURRED: &str = "53292313";
const STAGE_CANCEL_WAITING: &str = "53282379";

/// 取引の項目（`ops_deal_properties` の名前）。
const PROP_MEETING_DATE: &str = "scheduled_business_meeting_date";
const PROP_CONTRACT_START: &str = "contract_start_date";
const PROP_EXPIRATION: &str = "contract_expiration_date";
const PROP_TEIAN: &str = "teian";
const PROP_APO_AI_GRADE: &str = "apo_ai_grade";
/// アポの自動判定の区分のうち「同席推奨」の値（`src/crm/apo_judge` の `attend`）。
const GRADE_ATTEND: &str = "attend";

/// 判定の範囲（どこまで見たか）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coverage {
    /// 決まりどおりに全部判定した。
    Full,
    /// 一部のデータだけで判定した（足りないデータは `note`）。
    Partial,
}

impl Coverage {
    fn as_str(self) -> &'static str {
        match self {
            Coverage::Full => "full",
            Coverage::Partial => "partial",
        }
    }
}

/// 見張り 1 つの定義（2026-12-22 オーナー決定の表のとおり）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RuleDef {
    pub(crate) id: &'static str,
    pub(crate) label: &'static str,
    pub(crate) audiences: &'static [&'static str],
    pub(crate) cadence: &'static str,
}

/// 見張り 19 個（並びは番号の順）。
pub(crate) const RULES: [RuleDef; 19] = [
    RuleDef {
        id: "R1",
        label: "商談日を過ぎてもアポ日確定のままの BPO の取引",
        audiences: &["SV"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R2",
        label: "1次チェック待ちが 2 営業日を超えた取引",
        audiences: &["業務管理部"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R3",
        label: "成約から 1 営業日たっても CS の担当が空",
        audiences: &["マネージャー"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R4",
        label: "配った回の消化の割合・FS と BPO の両方に入った先",
        audiences: &["事業部長"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R5",
        label: "毎朝の数の自動実行の成否",
        audiences: &["オーナー"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R6",
        label: "アポ日確定なのに担当が BPO のままの取引",
        audiences: &["SV"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R8",
        label: "契約開始日から 3 営業日目を過ぎて初回 MTG が無い",
        audiences: &["CS", "マネージャー"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R10",
        label: "掲載したのに AI の OK の日が無い求人",
        audiences: &["CS"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R11",
        label: "応募から 1 営業日たっても一次対応の記録が無い",
        audiences: &["SV", "CS"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R12",
        label: "満了 60 日前を過ぎて継続 MTG が無い",
        audiences: &["CS", "マネージャー"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R13",
        label: "キャンセル発生から 5 営業日たってもキャンセル計上待ちのまま",
        audiences: &["経理"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R14",
        label: "Zoom の発信数と HubSpot の通話の数の差が 20 件以上の人",
        audiences: &["ユニット長"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R15",
        label: "商談の録画の結び付けで保留になった割合",
        audiences: &["ユニット長"],
        cadence: "毎週",
    },
    RuleDef {
        id: "R16",
        label: "満了 90 日前で CS 提案内容メモが空",
        audiences: &["CS"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R18",
        label: "FB の記録が 0 件のユニット",
        audiences: &["管理"],
        cadence: "月末",
    },
    RuleDef {
        id: "R21",
        label: "予実の遅れ（事業部・ユニット・個人）",
        audiences: &["ユニット長"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R23",
        label: "大分 BPO のパートナーごとの数の遅れ",
        audiences: &["SV"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R24",
        label: "同席推奨で同席が決まっていない商談",
        audiences: &["ユニット長"],
        cadence: "毎朝",
    },
    RuleDef {
        id: "R26",
        label: "入金の期日を過ぎた取引",
        audiences: &["業務管理部", "CS"],
        cadence: "月末",
    },
];

/// 印 1 つ（向け先ごとに分ける前）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Alert {
    /// `member` / `unit` / 空（`all/` だけ）。
    pub(crate) scope_type: String,
    pub(crate) scope_id: String,
    pub(crate) hubspot_deal_id: String,
    /// 数え始めの日（商談日・ステージに入った日・契約開始日など）。
    pub(crate) since_date: String,
    /// 測った値（営業日数・件数・割合など）。
    pub(crate) value: String,
    /// 決まりの境目。
    pub(crate) threshold: String,
    /// 境目を何日（営業日）超えたか。日数の見張りでないときは空。
    pub(crate) days_over: String,
    /// `value`・`threshold` の単位（`営業日`・`日`・`件`・`%`）。
    pub(crate) unit: String,
    pub(crate) note: String,
}

/// 見張り 1 つの結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// 判定した（印は 0 件のこともある）。
    Judged {
        alerts: Vec<Alert>,
        coverage: Coverage,
        /// 見た期間（月末・毎週の見張り）。
        period: String,
        note: String,
    },
    /// データが無いので判定できない（件数 0 ではない）。
    DataPending(String),
}

impl Outcome {
    fn judged(alerts: Vec<Alert>) -> Self {
        Outcome::Judged {
            alerts,
            coverage: Coverage::Full,
            period: String::new(),
            note: String::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// 設定
// ---------------------------------------------------------------------------

/// RL44 の設定（`ops_settings` の `watch.*`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WatchSettings {
    pub(crate) recent_days: i64,
    pub(crate) r1_grace: i64,
    pub(crate) r2_limit: i64,
    pub(crate) r3_limit: i64,
    pub(crate) r4_recent_days: i64,
    pub(crate) r4_batch_age: i64,
    pub(crate) r4_min_pct: i64,
    pub(crate) r6_grace: i64,
    pub(crate) r8_limit: i64,
    pub(crate) r8_schedule_property: String,
    pub(crate) r10_property: String,
    pub(crate) r11_property: String,
    pub(crate) r12_due_days: i64,
    pub(crate) r12_window_days: i64,
    pub(crate) r13_limit: i64,
    pub(crate) r14_min_gap: i64,
    pub(crate) r15_window_days: i64,
    pub(crate) r15_max_pct: i64,
    pub(crate) r15_min_segments: i64,
    pub(crate) r16_due_days: i64,
    pub(crate) r24_upcoming_days: i64,
    pub(crate) r24_attend_property: String,
}

fn read_setting(conn: &Connection, key: &str) -> Result<String> {
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM ops_settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| anyhow!("設定 {key} を読めません（{}）", sqlite_reason(&e)))?;
    value.ok_or_else(|| anyhow!("設定 {key} がありません。init-db を流してください"))
}

/// 0 以上の整数の設定（上限 36500）。
fn read_count(conn: &Connection, key: &str) -> Result<i64> {
    let raw = read_setting(conn, key)?;
    let value = raw.trim();
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        bail!("設定 {key} の形が違います（0 以上の整数で指定してください）");
    }
    value
        .parse::<i64>()
        .ok()
        .filter(|v| *v <= 36_500)
        .ok_or_else(|| anyhow!("設定 {key} が大きすぎます"))
}

/// HubSpot の内部名の設定（空なら未設定）。
fn read_property_name(conn: &Connection, key: &str) -> Result<String> {
    let value = read_setting(conn, key)?.trim().to_string();
    if !value.is_empty() && !is_property_name(&value) {
        bail!("設定 {key} の形が違います（HubSpot の内部名: 英小文字・数字・_ だけ）");
    }
    Ok(value)
}

pub(crate) fn read_settings(conn: &Connection) -> Result<WatchSettings> {
    Ok(WatchSettings {
        recent_days: read_count(conn, "watch.recent_days")?,
        r1_grace: read_count(conn, "watch.r1_grace_business_days")?,
        r2_limit: read_count(conn, "watch.r2_limit_business_days")?,
        r3_limit: read_count(conn, "watch.r3_limit_business_days")?,
        r4_recent_days: read_count(conn, "watch.r4_recent_days")?,
        r4_batch_age: read_count(conn, "watch.r4_batch_age_business_days")?,
        r4_min_pct: read_count(conn, "watch.r4_min_consumption_pct")?,
        r6_grace: read_count(conn, "watch.r6_grace_business_days")?,
        r8_limit: read_count(conn, "watch.r8_limit_business_days")?,
        r8_schedule_property: read_property_name(conn, "watch.r8_schedule_property")?,
        r10_property: read_property_name(conn, "watch.r10_ai_ok_property")?,
        r11_property: read_property_name(conn, "watch.r11_first_response_property")?,
        r12_due_days: read_count(conn, "watch.r12_due_days")?,
        r12_window_days: read_count(conn, "watch.r12_window_days")?,
        r13_limit: read_count(conn, "watch.r13_limit_business_days")?,
        r14_min_gap: read_count(conn, "watch.r14_min_gap")?,
        r15_window_days: read_count(conn, "watch.r15_window_days")?,
        r15_max_pct: read_count(conn, "watch.r15_max_pending_pct")?,
        r15_min_segments: read_count(conn, "watch.r15_min_segments")?,
        r16_due_days: read_count(conn, "watch.r16_due_days")?,
        r24_upcoming_days: read_count(conn, "watch.r24_upcoming_days")?,
        r24_attend_property: read_property_name(conn, "watch.r24_attend_property")?,
    })
}

// ---------------------------------------------------------------------------
// 営業日（純粋な計算）
// ---------------------------------------------------------------------------

/// 営業日の暦。`ops_calendar_days` にある日はその行の `is_business_day`、無い日は土日だけ休み
/// （祝日は暦を入れないと分からない。`calendar-fill --holidays`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BusinessCalendar {
    pub(crate) days: HashMap<NaiveDate, bool>,
}

impl BusinessCalendar {
    pub(crate) fn is_business_day(&self, day: NaiveDate) -> bool {
        match self.days.get(&day) {
            Some(flag) => *flag,
            None => !matches!(day.weekday(), Weekday::Sat | Weekday::Sun),
        }
    }

    /// `start` の翌日から `end` まで（両端: 翌日を含み `end` を含む）の営業日の数。
    /// 「`start` から何営業日たったか」。`end <= start` なら 0。
    pub(crate) fn business_days_after(&self, start: NaiveDate, end: NaiveDate) -> i64 {
        let mut count = 0;
        let mut day = start + Duration::days(1);
        while day <= end {
            if self.is_business_day(day) {
                count += 1;
            }
            day += Duration::days(1);
        }
        count
    }

    /// `start` から `end` まで（両端を含む）の営業日の数。`start` が営業日なら `start` を 1 営業日目と数える。
    pub(crate) fn business_days_from(&self, start: NaiveDate, end: NaiveDate) -> i64 {
        if end < start {
            return 0;
        }
        let first = i64::from(self.is_business_day(start));
        first + self.business_days_after(start, end)
    }

    /// その月の最後の営業日（無ければ月の最後の日）。
    pub(crate) fn last_business_day_of_month(&self, day: NaiveDate) -> NaiveDate {
        let first_next = first_of_next_month(day);
        let mut last = first_next - Duration::days(1);
        let month_last = last;
        while last.month() == day.month() {
            if self.is_business_day(last) {
                return last;
            }
            last -= Duration::days(1);
        }
        month_last
    }
}

fn first_of_month(day: NaiveDate) -> NaiveDate {
    NaiveDate::from_ymd_opt(day.year(), day.month(), 1).expect("月の 1 日")
}

fn first_of_next_month(day: NaiveDate) -> NaiveDate {
    if day.month() == 12 {
        NaiveDate::from_ymd_opt(day.year() + 1, 1, 1).expect("翌年の 1 月 1 日")
    } else {
        NaiveDate::from_ymd_opt(day.year(), day.month() + 1, 1).expect("翌月の 1 日")
    }
}

/// 月末の見張りで見る月（`as_of` がその月の最後の営業日以降ならその月、前なら前の月）。
pub(crate) fn month_end_target(cal: &BusinessCalendar, as_of: NaiveDate) -> NaiveDate {
    if as_of >= cal.last_business_day_of_month(as_of) {
        first_of_month(as_of)
    } else {
        first_of_month(first_of_month(as_of) - Duration::days(1))
    }
}

fn ymd(day: NaiveDate) -> String {
    day.format("%Y-%m-%d").to_string()
}

/// 日付の項目（`YYYY-MM-DD` か、その頭 10 文字）を読む。読めなければ `None`。
fn date_of(value: Option<&str>) -> Option<NaiveDate> {
    let text = expiration_date(value);
    if text.is_empty() {
        None
    } else {
        parse_day(&text).ok()
    }
}

/// 日数の見張りの印（`value` = たった営業日数、`threshold` = 境目）。
fn days_alert(
    scope: (&str, &str),
    hubspot_deal_id: &str,
    since: NaiveDate,
    elapsed: i64,
    limit: i64,
    unit: &str,
    note: &str,
) -> Alert {
    Alert {
        scope_type: scope.0.to_string(),
        scope_id: scope.1.to_string(),
        hubspot_deal_id: hubspot_deal_id.to_string(),
        since_date: ymd(since),
        value: elapsed.to_string(),
        threshold: limit.to_string(),
        days_over: (elapsed - limit).to_string(),
        unit: unit.to_string(),
        note: note.to_string(),
    }
}

/// 担当の人がいれば `member`、いなければ空（`all/` だけ）。
fn member_scope(member_id: Option<&str>) -> (&'static str, String) {
    match member_id.filter(|m| !m.is_empty()) {
        Some(member_id) => ("member", member_id.to_string()),
        None => ("", String::new()),
    }
}

// ---------------------------------------------------------------------------
// 本体
// ---------------------------------------------------------------------------

/// 見張りの結果を `out_dir` に 3 つの CSV として書き出す。
///
/// - `as_of` は `YYYY-MM-DD`（受け渡しの `until`。形が違えばエラー）。
/// - `run_status` は R5（毎朝の自動実行の成否）の受け取り口。CSV（見出し `job,status,finished_at,note`、
///   `status` は `ok` / それ以外）。渡さなければ R5 はデータ待ち。
/// - `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。
/// - 設定 `watch.*` が無い・形が違うときはエラーで、何も書かない。
pub fn export_watch(
    conn: &Connection,
    as_of: &str,
    run_status: Option<&Path>,
    out_dir: &Path,
) -> Result<WatchExport> {
    let as_of_day = parse_day(as_of)?;
    let settings = read_settings(conn)?;
    let run_status_rows = match run_status {
        Some(path) => Some(read_run_status(path)?),
        None => None,
    };
    check_out_dir(out_dir)?;

    let outcomes = evaluate_all(conn, as_of_day, &settings, run_status_rows.as_deref())?;
    let feedback = read_feedback(conn)?;

    let (alert_lines, summary_lines, counts) = render(&outcomes);
    let feedback_lines: Vec<String> = feedback
        .iter()
        .map(|row| {
            csv_line(&[
                &row.day,
                &row.target_member_id,
                &row.issue,
                &row.next_action,
            ])
        })
        .collect();

    let created_dir = !out_dir.exists();
    let written = (|| -> Result<()> {
        fs::create_dir_all(out_dir).map_err(|_| anyhow!("出力先を作れません"))?;
        write_csv(&out_dir.join(FILE_NAMES[0]), ALERTS_HEADER, &alert_lines)?;
        write_csv(&out_dir.join(FILE_NAMES[1]), SUMMARY_HEADER, &summary_lines)?;
        write_csv(
            &out_dir.join(FILE_NAMES[2]),
            FEEDBACK_HEADER,
            &feedback_lines,
        )?;
        Ok(())
    })();
    if let Err(e) = written {
        for name in FILE_NAMES {
            let _ = fs::remove_file(out_dir.join(name));
        }
        if created_dir {
            let _ = fs::remove_dir(out_dir);
        }
        return Err(e);
    }
    Ok(WatchExport {
        alerts: counts.0,
        rules_alert: counts.1,
        rules_data_pending: counts.2,
        feedback_rows: feedback_lines.len(),
    })
}

/// 19 個の見張りを判定する（`RULES` の順）。
pub(crate) fn evaluate_all(
    conn: &Connection,
    as_of: NaiveDate,
    s: &WatchSettings,
    run_status: Option<&[RunStatusRow]>,
) -> Result<Vec<(RuleDef, Outcome)>> {
    let cal = read_calendar(conn)?;
    let mut out = Vec::with_capacity(RULES.len());
    for rule in RULES {
        let outcome = match rule.id {
            "R1" => r1(conn, &cal, as_of, s)?,
            "R2" => r2(conn, &cal, as_of, s)?,
            "R3" => r3(conn, &cal, as_of, s)?,
            "R4" => r4(conn, &cal, as_of, s)?,
            "R5" => r5(run_status),
            "R6" => r6(conn, &cal, as_of, s)?,
            "R8" => r8(conn, &cal, as_of, s)?,
            "R10" => r10(s),
            "R11" => r11(s),
            "R12" => r12(conn, as_of, s)?,
            "R13" => r13(conn, &cal, as_of, s)?,
            "R14" => r14(conn, &cal, as_of, s)?,
            "R15" => r15(conn, as_of, s)?,
            "R16" => r16(conn, as_of, s)?,
            "R18" => r18(conn, &cal, as_of)?,
            "R21" => r21(conn, as_of)?,
            "R23" => r23(conn, as_of)?,
            "R24" => r24(conn, as_of, s)?,
            "R26" => r26(),
            other => bail!("知らない見張りです（{other}）"),
        };
        out.push((rule, outcome));
    }
    Ok(out)
}

/// 書き出す行（印・まとめ）と数（印の数・印の出た見張り・データ待ちの見張り）。
pub(crate) fn render(
    outcomes: &[(RuleDef, Outcome)],
) -> (Vec<String>, Vec<String>, (usize, usize, usize)) {
    let mut alert_lines = Vec::new();
    let mut summary_lines = Vec::new();
    let (mut alerts_total, mut rules_alert, mut rules_pending) = (0, 0, 0);
    for (rule, outcome) in outcomes {
        let audience_all = rule.audiences.join("・");
        match outcome {
            Outcome::DataPending(note) => {
                rules_pending += 1;
                for audience in rule.audiences {
                    alert_lines.push(csv_line(&[
                        rule.id,
                        rule.label,
                        audience,
                        "data_pending",
                        "",
                        "",
                        "",
                        "",
                        "",
                        "",
                        "",
                        "",
                        note,
                    ]));
                }
                summary_lines.push(csv_line(&[
                    rule.id,
                    rule.label,
                    &audience_all,
                    rule.cadence,
                    "data_pending",
                    "",
                    "",
                    "",
                    note,
                ]));
            }
            Outcome::Judged {
                alerts,
                coverage,
                period,
                note,
            } => {
                let mut sorted = alerts.clone();
                sorted.sort_by(|a, b| {
                    (
                        &a.scope_type,
                        &a.scope_id,
                        &a.since_date,
                        &a.hubspot_deal_id,
                        &a.note,
                    )
                        .cmp(&(
                            &b.scope_type,
                            &b.scope_id,
                            &b.since_date,
                            &b.hubspot_deal_id,
                            &b.note,
                        ))
                });
                alerts_total += sorted.len();
                if !sorted.is_empty() {
                    rules_alert += 1;
                }
                for audience in rule.audiences {
                    for alert in &sorted {
                        alert_lines.push(csv_line(&[
                            rule.id,
                            rule.label,
                            audience,
                            "alert",
                            &alert.scope_type,
                            &alert.scope_id,
                            &alert.hubspot_deal_id,
                            &alert.since_date,
                            &alert.value,
                            &alert.threshold,
                            &alert.days_over,
                            &alert.unit,
                            &alert.note,
                        ]));
                    }
                }
                let status = if sorted.is_empty() { "ok" } else { "alert" };
                let count = sorted.len().to_string();
                summary_lines.push(csv_line(&[
                    rule.id,
                    rule.label,
                    &audience_all,
                    rule.cadence,
                    status,
                    coverage.as_str(),
                    &count,
                    period,
                    note,
                ]));
            }
        }
    }
    (
        alert_lines,
        summary_lines,
        (alerts_total, rules_alert, rules_pending),
    )
}

// ---------------------------------------------------------------------------
// DB を読む道具
// ---------------------------------------------------------------------------

fn reason(what: &'static str) -> impl Fn(rusqlite::Error) -> anyhow::Error {
    move |e| anyhow!("{what}を読めません（{}）", sqlite_reason(&e))
}

fn read_calendar(conn: &Connection) -> Result<BusinessCalendar> {
    let mut stmt = conn
        .prepare("SELECT day, is_business_day FROM ops_calendar_days")
        .map_err(reason("暦"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(reason("暦"))?;
    let mut cal = BusinessCalendar::default();
    for row in rows {
        let (day, flag) = row.map_err(reason("暦"))?;
        if let Ok(day) = parse_day(&day) {
            cal.days.insert(day, flag == 1);
        }
    }
    Ok(cal)
}

/// 今そのステージにいる取引の 1 行（`deal_id`, HubSpot の ID, 担当, ステージ）。
type StageDeal = (i64, String, Option<String>, String);

/// 今そのパイプラインのステージにいる取引（`deal_id`, HubSpot の ID, 担当）。
fn deals_in_stage(conn: &Connection, pipeline: &str, stages: &[&str]) -> Result<Vec<StageDeal>> {
    let mut stmt = conn
        .prepare(
            "SELECT deal_id, COALESCE(hubspot_deal_id, ''), owner_member_id, stage
               FROM ops_deals WHERE pipeline = ?1 ORDER BY deal_id",
        )
        .map_err(reason("取引"))?;
    let rows = stmt
        .query_map(params![pipeline], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .map_err(reason("取引"))?;
    let mut out = Vec::new();
    for row in rows {
        let row = row.map_err(reason("取引"))?;
        if stages.contains(&row.3.as_str()) {
            out.push(row);
        }
    }
    Ok(out)
}

fn pipeline_has_deals(conn: &Connection, pipeline: &str) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_deals WHERE pipeline = ?1)",
        params![pipeline],
        |r| r.get(0),
    )
    .map_err(reason("取引"))
}

/// 取引がそのステージに最後に入った業務日（`entered_date`）。記録が無ければ `None`。
fn last_entered(conn: &Connection, deal_id: i64, stage: &str) -> Result<Option<NaiveDate>> {
    let day: Option<String> = conn
        .query_row(
            "SELECT entered_date FROM ops_deal_stage_history
              WHERE deal_id = ?1 AND stage = ?2
              ORDER BY entered_at DESC LIMIT 1",
            params![deal_id, stage],
            |r| r.get(0),
        )
        .optional()
        .map_err(reason("ステージの記録"))?;
    Ok(day.and_then(|d| parse_day(&d).ok()))
}

fn deal_property(conn: &Connection, deal_id: i64, name: &str) -> Result<Option<String>> {
    let value: Option<Option<String>> = conn
        .query_row(
            "SELECT value FROM ops_deal_properties WHERE deal_id = ?1 AND name = ?2",
            params![deal_id, name],
            |r| r.get(0),
        )
        .optional()
        .map_err(reason("取引の項目"))?;
    Ok(value.flatten().filter(|v| !v.trim().is_empty()))
}

/// その名前の項目が 1 件でも取り込まれているか（受け渡しに入っているか）。
fn property_present(conn: &Connection, name: &str, non_null: bool) -> Result<bool> {
    let sql = if non_null {
        "SELECT EXISTS (SELECT 1 FROM ops_deal_properties WHERE name = ?1 AND value IS NOT NULL AND trim(value) <> '')"
    } else {
        "SELECT EXISTS (SELECT 1 FROM ops_deal_properties WHERE name = ?1)"
    };
    conn.query_row(sql, params![name], |r| r.get(0))
        .map_err(reason("取引の項目"))
}

/// 取引の役割の今の値（いちばん新しい行の外部の担当者 ID と人）。
fn current_role(
    conn: &Connection,
    deal_id: i64,
    role: &str,
) -> Result<Option<(Option<String>, Option<String>)>> {
    conn.query_row(
        "SELECT external_owner_id, member_id FROM ops_deal_roles
          WHERE deal_id = ?1 AND role = ?2
          ORDER BY valid_from_at DESC LIMIT 1",
        params![deal_id, role],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(reason("取引の役割"))
}

/// 人の部署（部署分けの表があればそれ、無ければ `as_of` の所属のユニットの部署）。
fn member_departments(conn: &Connection, as_of: &str) -> Result<HashMap<String, String>> {
    let mut out = pace_export::read_member_departments(conn, as_of)?;
    for (member_id, department) in benchmark_departments::read_departments(conn)? {
        out.insert(member_id, department);
    }
    Ok(out)
}

/// 人の `as_of` の所属のユニット。
fn member_units(conn: &Connection, day: &str) -> Result<HashMap<String, String>> {
    let mut stmt = conn
        .prepare(
            "SELECT member_id, unit_id FROM ops_unit_memberships
              WHERE valid_from <= ?1 AND (valid_to IS NULL OR valid_to > ?1)",
        )
        .map_err(reason("所属"))?;
    let rows = stmt
        .query_map(params![day], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(reason("所属"))?;
    let mut out = HashMap::new();
    for row in rows {
        let (member_id, unit_id) = row.map_err(reason("所属"))?;
        out.insert(member_id, unit_id);
    }
    Ok(out)
}

/// 見る範囲の始まり（`as_of` − `days` 日）。
fn recent_from(as_of: NaiveDate, days: i64) -> NaiveDate {
    as_of - Duration::days(days)
}

// ---------------------------------------------------------------------------
// 見張り 1 つずつ
// ---------------------------------------------------------------------------

/// R1: 商談日を過ぎてもアポ日確定のままの BPO の取引 → SV。
fn r1(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    s: &WatchSettings,
) -> Result<Outcome> {
    if !pipeline_has_deals(conn, PIPELINE_BPO)? {
        return Ok(Outcome::DataPending(
            "受け渡しに bpo_リクロジ の取引がありません".to_string(),
        ));
    }
    let from = recent_from(as_of, s.recent_days);
    let mut alerts = Vec::new();
    let mut no_date = 0usize;
    let fixed = deals_in_stage(conn, PIPELINE_BPO, &[STAGE_BPO_APO_FIXED])?;
    let fixed_count = fixed.len();
    for (deal_id, hubspot_id, owner, _) in fixed {
        let meeting =
            parse_meeting_date(deal_property(conn, deal_id, PROP_MEETING_DATE)?.as_deref());
        let Some(meeting) = meeting else {
            no_date += 1;
            continue;
        };
        if meeting < from || meeting >= as_of {
            continue;
        }
        let elapsed = cal.business_days_after(meeting, as_of);
        if elapsed > s.r1_grace {
            let setter = current_role(conn, deal_id, "bpo_appointment_setter")?
                .and_then(|(_, member)| member);
            let (scope_type, scope_id) = member_scope(setter.as_deref().or(owner.as_deref()));
            alerts.push(days_alert(
                (scope_type, &scope_id),
                &hubspot_id,
                meeting,
                elapsed,
                s.r1_grace,
                "営業日",
                "商談日の後もアポ日確定のまま（商談実施処理・未実施処理が付いていない）",
            ));
        }
    }
    // アポ日確定の取引があるのに商談日がどれにも無いときは、見ていないので 0 件と書かない。
    if fixed_count > 0 && no_date == fixed_count {
        return Ok(Outcome::DataPending(format!(
            "アポ日確定の取引 {fixed_count} 件のどれにも商談予定日（scheduled_business_meeting_date）がありません"
        )));
    }
    let note = if no_date > 0 {
        format!("商談日が空のアポ日確定の取引 {no_date} 件は見ていない")
    } else {
        String::new()
    };
    Ok(Outcome::Judged {
        alerts,
        coverage: Coverage::Full,
        period: String::new(),
        note,
    })
}

/// R2: 1次チェック待ちが 2 営業日を超えた取引 → 業務管理部。
fn r2(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    s: &WatchSettings,
) -> Result<Outcome> {
    stage_wait_rule(
        conn,
        cal,
        as_of,
        s.recent_days,
        &[STAGE_FIRST_CHECK],
        &[STAGE_FIRST_CHECK],
        s.r2_limit,
        "1次チェック待ちのまま",
    )
}

/// R13: キャンセル発生から 5 営業日たってもキャンセル計上済に進んでいない取引 → 経理。
fn r13(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    s: &WatchSettings,
) -> Result<Outcome> {
    stage_wait_rule(
        conn,
        cal,
        as_of,
        s.recent_days,
        &[STAGE_CANCEL_OCCURRED, STAGE_CANCEL_WAITING],
        &[STAGE_CANCEL_OCCURRED, STAGE_CANCEL_WAITING],
        s.r13_limit,
        "キャンセル発生の後、キャンセル計上済に進んでいない",
    )
}

/// 計上のパイプラインで「今 `current` のどれかにいて、`start_stages` に（先に書いたものを優先して）
/// 最後に入った日から `limit` 営業日を超えた」取引の印。
#[allow(clippy::too_many_arguments)]
fn stage_wait_rule(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    recent_days: i64,
    current: &[&str],
    start_stages: &[&str],
    limit: i64,
    note: &str,
) -> Result<Outcome> {
    if !pipeline_has_deals(conn, PIPELINE_ACCOUNTING)? {
        return Ok(Outcome::DataPending(
            "受け渡しに計上（商談管理_計上）の取引がありません".to_string(),
        ));
    }
    let from = recent_from(as_of, recent_days);
    let mut alerts = Vec::new();
    for (deal_id, hubspot_id, owner, _) in deals_in_stage(conn, PIPELINE_ACCOUNTING, current)? {
        let mut since = None;
        for stage in start_stages {
            if let Some(day) = last_entered(conn, deal_id, stage)? {
                since = Some(day);
                break;
            }
        }
        let Some(since) = since else { continue };
        if since < from || since > as_of {
            continue;
        }
        let elapsed = cal.business_days_after(since, as_of);
        if elapsed > limit {
            let (scope_type, scope_id) = member_scope(owner.as_deref());
            alerts.push(days_alert(
                (scope_type, &scope_id),
                &hubspot_id,
                since,
                elapsed,
                limit,
                "営業日",
                note,
            ));
        }
    }
    Ok(Outcome::judged(alerts))
}

/// R3: 成約（CS の受付）から 1 営業日たっても CS の担当が空 → マネージャー。
fn r3(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    s: &WatchSettings,
) -> Result<Outcome> {
    let as_of_text = ymd(as_of);
    let from = recent_from(as_of, s.recent_days);
    let status = cs::assignment_status(conn, &as_of_text)?;
    if status.is_empty() {
        return Ok(Outcome::DataPending(
            "CS の案件がありません（cs-sync を流してください）".to_string(),
        ));
    }
    let mut alerts = Vec::new();
    for row in status {
        if row.state != AssignmentState::Unassigned {
            continue;
        }
        let Ok(received) = parse_day(&row.received_date) else {
            continue;
        };
        if received < from {
            continue;
        }
        let elapsed = cal.business_days_after(received, as_of);
        if elapsed > s.r3_limit {
            alerts.push(days_alert(
                ("", ""),
                &hubspot_id_of(conn, row.deal_id)?,
                received,
                elapsed,
                s.r3_limit,
                "営業日",
                "CS の担当（コンサル担当）が空",
            ));
        }
    }
    Ok(Outcome::judged(alerts))
}

fn hubspot_id_of(conn: &Connection, deal_id: i64) -> Result<String> {
    conn.query_row(
        "SELECT COALESCE(hubspot_deal_id, '') FROM ops_deals WHERE deal_id = ?1",
        params![deal_id],
        |r| r.get(0),
    )
    .map_err(reason("取引"))
}

/// R4: 配った回の消化の割合と、FS と BPO の両方に入った先 → 事業部長。
fn r4(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    s: &WatchSettings,
) -> Result<Outcome> {
    let any: bool = conn
        .query_row("SELECT EXISTS (SELECT 1 FROM ops_list_batches)", [], |r| {
            r.get(0)
        })
        .map_err(reason("配布の回"))?;
    if !any {
        return Ok(Outcome::DataPending(
            "配布の回がありません（detect-batches を流してください）".to_string(),
        ));
    }
    let as_of_text = ymd(as_of);
    let from = ymd(recent_from(as_of, s.r4_recent_days));
    let mut stmt = conn
        .prepare(
            "SELECT b.batch_id, b.batch_key, b.distributed_on, l.list_key
               FROM ops_list_batches b JOIN ops_lists l ON l.list_id = b.list_id
              WHERE b.distributed_on >= ?1 AND b.distributed_on <= ?2
                AND (b.closes_on IS NULL OR b.closes_on > ?2)
              ORDER BY b.distributed_on, b.batch_id",
        )
        .map_err(reason("配布の回"))?;
    let batches: Vec<(i64, String, String, String)> = stmt
        .query_map(params![from, as_of_text], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .map_err(reason("配布の回"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(reason("配布の回"))?;

    let mut alerts = Vec::new();
    for (batch_id, batch_key, distributed_on, list_key) in &batches {
        let Ok(day) = parse_day(distributed_on) else {
            continue;
        };
        if cal.business_days_after(day, as_of) <= s.r4_batch_age {
            continue;
        }
        let rows = consumption::list_consumption(conn, *batch_id, &as_of_text)?;
        let Some(total) = rows.iter().find(|row| row.scope == "total") else {
            continue;
        };
        if total.deals_total <= 0 {
            continue;
        }
        let pct = consumption_pct(total.deals_called, total.deals_total);
        if pct < s.r4_min_pct {
            let members: BTreeSet<&str> = rows
                .iter()
                .filter(|row| row.scope == "member")
                .map(|row| row.scope_id.as_str())
                .collect();
            let (scope_type, scope_id) = if members.len() == 1 {
                member_scope(members.iter().next().copied())
            } else {
                ("", String::new())
            };
            alerts.push(Alert {
                scope_type: scope_type.to_string(),
                scope_id,
                hubspot_deal_id: String::new(),
                since_date: distributed_on.clone(),
                value: pct.to_string(),
                threshold: s.r4_min_pct.to_string(),
                days_over: String::new(),
                unit: "%".to_string(),
                note: format!(
                    "消化が少ない回（回 {batch_id}・{list_key}・{batch_key}、架電 {} / 配った {}）",
                    total.deals_called, total.deals_total
                ),
            });
        }
    }

    // FS と BPO の両方に入った先（同じ会社の取引が、どちらのパイプラインの回にも入っている）。
    let mut stmt = conn
        .prepare(
            "WITH recent AS (
               SELECT batch_id FROM ops_list_batches
                WHERE distributed_on >= ?1 AND distributed_on <= ?2
                  AND (closes_on IS NULL OR closes_on > ?2)
             ),
             bd AS (
               SELECT d.company_id, d.pipeline, d.hubspot_deal_id
                 FROM ops_list_batch_deals x
                 JOIN recent r ON r.batch_id = x.batch_id
                 JOIN ops_deals d ON d.deal_id = x.deal_id
                WHERE d.company_id IS NOT NULL
             )
             SELECT bd.company_id, COALESCE(c.hubspot_company_id, ''),
                    MIN(CASE WHEN bd.pipeline = ?3 THEN bd.hubspot_deal_id END),
                    MIN(CASE WHEN bd.pipeline = ?4 THEN bd.hubspot_deal_id END)
               FROM bd LEFT JOIN ops_companies c ON c.company_id = bd.company_id
              GROUP BY bd.company_id
             HAVING SUM(bd.pipeline = ?3) > 0 AND SUM(bd.pipeline = ?4) > 0
              ORDER BY bd.company_id",
        )
        .map_err(reason("配布の回"))?;
    let overlaps: Vec<(i64, String, Option<String>, Option<String>)> = stmt
        .query_map(params![from, as_of_text, PIPELINE_FS, PIPELINE_BPO], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .map_err(reason("配布の回"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(reason("配布の回"))?;
    for (_, company, fs_deal, bpo_deal) in overlaps {
        alerts.push(Alert {
            hubspot_deal_id: fs_deal.unwrap_or_default(),
            note: format!(
                "FS と BPO の両方に配った先（会社 {company}、BPO の取引 {}）",
                bpo_deal.unwrap_or_default()
            ),
            ..Alert::default()
        });
    }
    Ok(Outcome::Judged {
        alerts,
        coverage: Coverage::Full,
        period: format!("{from}〜{as_of_text} に配った回"),
        note: String::new(),
    })
}

/// 消化の割合（%、切り捨て）。
pub(crate) fn consumption_pct(called: i64, total: i64) -> i64 {
    if total <= 0 {
        return 0;
    }
    called * 100 / total
}

/// R5 の受け取り口の 1 行（RL43 の自動実行が書く）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunStatusRow {
    pub(crate) job: String,
    pub(crate) status: String,
    pub(crate) finished_at: String,
    pub(crate) note: String,
}

const RUN_STATUS_HEADER: [&str; 4] = ["job", "status", "finished_at", "note"];

fn read_run_status(path: &Path) -> Result<Vec<RunStatusRow>> {
    let bytes = fs::read(path).map_err(|_| anyhow!("自動実行の成否のファイルを読めません"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow!("自動実行の成否のファイルが UTF-8 ではありません"))?;
    parse_run_status(&text)
}

/// 自動実行の成否の CSV（見出し `job,status,finished_at,note`）を読む（純粋な計算）。
pub(crate) fn parse_run_status(text: &str) -> Result<Vec<RunStatusRow>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers = reader
        .headers()
        .map_err(|_| anyhow!("自動実行の成否のファイルの見出しを読めません"))?;
    let actual: Vec<&str> = headers.iter().map(str::trim).collect();
    if actual.as_slice() != RUN_STATUS_HEADER {
        bail!(
            "自動実行の成否のファイルの見出しが違います（{} にしてください）",
            RUN_STATUS_HEADER.join(",")
        );
    }
    let mut out = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|_| anyhow!("自動実行の成否のファイルを読めません"))?;
        if record.iter().all(|cell| cell.trim().is_empty()) {
            continue;
        }
        let cell = |i: usize| record.get(i).unwrap_or("").trim().to_string();
        if cell(0).is_empty() || cell(1).is_empty() {
            bail!("自動実行の成否のファイルに job か status の空の行があります");
        }
        out.push(RunStatusRow {
            job: cell(0),
            status: cell(1),
            finished_at: cell(2),
            note: cell(3),
        });
    }
    Ok(out)
}

/// R5: 毎朝の数の自動実行の成否 → オーナー。
fn r5(run_status: Option<&[RunStatusRow]>) -> Outcome {
    let Some(rows) = run_status else {
        return Outcome::DataPending(
            "自動実行の成否を受け取っていません（RL43 の自動実行が --run-status に渡す）"
                .to_string(),
        );
    };
    let alerts = rows
        .iter()
        .filter(|row| row.status != "ok")
        .map(|row| Alert {
            since_date: row.finished_at.chars().take(10).collect(),
            value: row.status.clone(),
            threshold: "ok".to_string(),
            note: if row.note.is_empty() {
                format!("{} が失敗", row.job)
            } else {
                format!("{} が失敗（{}）", row.job, row.note)
            },
            ..Alert::default()
        })
        .collect();
    Outcome::Judged {
        alerts,
        coverage: Coverage::Full,
        period: String::new(),
        note: format!("{} 件の実行を見た", rows.len()),
    }
}

/// R6: アポ日確定なのに担当が BPO のままの取引 → SV。
fn r6(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    s: &WatchSettings,
) -> Result<Outcome> {
    if !pipeline_has_deals(conn, PIPELINE_BPO)? {
        return Ok(Outcome::DataPending(
            "受け渡しに bpo_リクロジ の取引がありません".to_string(),
        ));
    }
    let as_of_text = ymd(as_of);
    let departments = member_departments(conn, &as_of_text)?;
    let from = recent_from(as_of, s.recent_days);
    let mut alerts = Vec::new();
    for (deal_id, hubspot_id, owner, _) in
        deals_in_stage(conn, PIPELINE_BPO, &[STAGE_BPO_APO_FIXED])?
    {
        let Some(entered) = last_entered(conn, deal_id, STAGE_BPO_APO_FIXED)? else {
            continue;
        };
        if entered < from || entered > as_of {
            continue;
        }
        let elapsed = cal.business_days_after(entered, as_of);
        if elapsed <= s.r6_grace {
            continue;
        }
        let owner_role = current_role(conn, deal_id, "owner")?;
        let setter = current_role(conn, deal_id, "bpo_appointment_setter")?;
        let owner_external = owner_role.as_ref().and_then(|(ext, _)| ext.clone());
        let setter_external = setter.as_ref().and_then(|(ext, _)| ext.clone());
        let owner_is_setter = owner_external.is_some() && owner_external == setter_external;
        let owner_is_bpo = owner
            .as_deref()
            .and_then(|m| departments.get(m))
            .is_some_and(|d| d == "bpo");
        if owner_is_setter || owner_is_bpo {
            let (scope_type, scope_id) = member_scope(owner.as_deref());
            alerts.push(days_alert(
                (scope_type, &scope_id),
                &hubspot_id,
                entered,
                elapsed,
                s.r6_grace,
                "営業日",
                if owner_is_setter {
                    "取引の担当がアポ獲得者（BPO）のまま"
                } else {
                    "取引の担当が BPO の人のまま"
                },
            ));
        }
    }
    Ok(Outcome::judged(alerts))
}

/// CS の進行中の案件（取引・担当の人・状態）。
fn active_engagements(conn: &Connection, as_of: &str) -> Result<Vec<cs::AssignmentStatusRow>> {
    cs::assignment_status(conn, as_of)
}

fn consultant_of(row: &cs::AssignmentStatusRow) -> Option<&str> {
    match row.state {
        AssignmentState::Assigned => row.consultant_member_id.as_deref(),
        _ => None,
    }
}

/// R8: 契約開始日から 3 営業日目を過ぎて初回 MTG が無い → CS とマネージャー。
fn r8(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    s: &WatchSettings,
) -> Result<Outcome> {
    if !property_present(conn, PROP_CONTRACT_START, true)? {
        return Ok(Outcome::DataPending(
            "受け渡しに契約開始日（contract_start_date）がありません".to_string(),
        ));
    }
    let as_of_text = ymd(as_of);
    let from = recent_from(as_of, s.recent_days);
    let schedule_name = (!s.r8_schedule_property.is_empty())
        .then(|| format!("{EXTRA_PREFIX}{}", s.r8_schedule_property));
    let mut alerts = Vec::new();
    for row in active_engagements(conn, &as_of_text)? {
        let Some(start) =
            date_of(deal_property(conn, row.deal_id, PROP_CONTRACT_START)?.as_deref())
        else {
            continue;
        };
        if start < from || start > as_of {
            continue;
        }
        let elapsed = cal.business_days_from(start, as_of);
        if elapsed <= s.r8_limit {
            continue;
        }
        let kickoff: bool = conn
            .query_row(
                // 初回 MTG のステージを通らずに定期 MTG から記録する案件が多いので、
                // 種類を問わず MTG が 1 件でもあれば初回は済んだとみなす（設計役の判断）。
                // MTG は受注した案件ごとの記録なので、契約開始日より前に開いた MTG も数える。
                // 別の取引として作った継続（RL45）は、元の契約の継続 MTG に数えた自分の記録も見る。
                "SELECT EXISTS (SELECT 1 FROM ops_cs_meetings
                  WHERE engagement_id = ?1
                    AND held_date IS NOT NULL AND held_date <= ?2)
                 OR EXISTS (SELECT 1 FROM ops_deal_links l
                  JOIN ops_deal_stage_history h ON h.deal_id = l.to_deal_id
                  JOIN ops_cs_meeting_stage_map s ON s.stage = h.stage AND s.kind = 'renewal'
                  WHERE l.to_deal_id = ?3 AND l.link_type = 'renewal' AND h.entered_date <= ?2)",
                params![row.engagement_id, as_of_text, row.deal_id],
                |r| r.get(0),
            )
            .map_err(reason("CS の MTG"))?;
        if kickoff {
            continue;
        }
        // MTG が無く、予定日も無い（または予定日を過ぎた）取引に印。予定日が先にあれば待つ。
        let note = match &schedule_name {
            None => "MTG の記録が無い",
            Some(name) => match deal_property(conn, row.deal_id, name)?.as_deref() {
                None => "MTG の記録も予定日も無い",
                Some(text) => match date_of(Some(text)) {
                    Some(day) if day >= as_of => continue,
                    Some(_) => "予定日を過ぎても MTG の記録が無い",
                    None => "MTG の記録が無く、予定日が日付として読めない",
                },
            },
        };
        let (scope_type, scope_id) = member_scope(consultant_of(&row));
        alerts.push(days_alert(
            (scope_type, &scope_id),
            &hubspot_id_of(conn, row.deal_id)?,
            start,
            elapsed,
            s.r8_limit,
            "営業日",
            note,
        ));
    }
    let (coverage, note) = if schedule_name.is_some() {
        (Coverage::Full, String::new())
    } else {
        (
            Coverage::Partial,
            "初回 MTG の予定日の項目が HubSpot に無いので、MTG の記録だけで判定（設定 watch.r8_schedule_property）"
                .to_string(),
        )
    };
    Ok(Outcome::Judged {
        alerts,
        coverage,
        period: String::new(),
        note,
    })
}

/// R10: 掲載したのに AI の OK の日が無い求人 → CS。求人は受け渡しに無い。
fn r10(s: &WatchSettings) -> Outcome {
    Outcome::DataPending(if s.r10_property.is_empty() {
        "AI の OK の日の項目が HubSpot に無い・求人が受け渡しに無い".to_string()
    } else {
        "求人（0-420）が受け渡しに無い".to_string()
    })
}

/// R11: 応募から 1 営業日たっても一次対応の記録が無い → SV と CS。応募は受け渡しに無い。
fn r11(s: &WatchSettings) -> Outcome {
    Outcome::DataPending(if s.r11_property.is_empty() {
        "一次対応の記録の項目が HubSpot に無い・応募が受け渡しに無い".to_string()
    } else {
        "応募（0-421）が受け渡しに無い".to_string()
    })
}

/// 元の契約の継続として作った別の取引（`renewal_links`、`cs-meetings-sync` が結び付ける）があるか（RL45）。
fn continued_by_other_deal(conn: &Connection, deal_id: i64, as_of: NaiveDate) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM ops_deal_links l
           JOIN ops_deals d ON d.deal_id = l.to_deal_id
          WHERE l.from_deal_id = ?1 AND l.link_type = 'renewal'
            AND date(d.created_at, '+9 hours') <= ?2)",
        params![deal_id, ymd(as_of)],
        |r| r.get(0),
    )
    .map_err(reason("継続の取引"))
}

/// R12: 満了 60 日前を過ぎて、満了 180 日前以降に継続 MTG が無い → CS とマネージャー（RL42 の案）。
fn r12(conn: &Connection, as_of: NaiveDate, s: &WatchSettings) -> Result<Outcome> {
    if !property_present(conn, PROP_EXPIRATION, true)? {
        return Ok(Outcome::DataPending(
            "受け渡しに契約満了日（contract_expiration_date）がありません".to_string(),
        ));
    }
    let as_of_text = ymd(as_of);
    let mut alerts = Vec::new();
    for row in active_engagements(conn, &as_of_text)? {
        let Some(expiration) =
            date_of(deal_property(conn, row.deal_id, PROP_EXPIRATION)?.as_deref())
        else {
            continue;
        };
        let due = expiration - Duration::days(s.r12_due_days);
        // 満了日の 60 日前から満了日までだけを見る。満了日を過ぎても「動いている」案件は
        // 満了日を直していないことが多いので、満了後は出さない（設計役の判断）。
        if as_of <= due || as_of > expiration {
            continue;
        }
        let window_from = ymd(expiration - Duration::days(s.r12_window_days));
        let renewal: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM ops_cs_meetings
                  WHERE engagement_id = ?1 AND kind = 'renewal'
                    AND held_date IS NOT NULL AND held_date >= ?2 AND held_date <= ?3)",
                params![row.engagement_id, window_from, as_of_text],
                |r| r.get(0),
            )
            .map_err(reason("CS の MTG"))?;
        if renewal {
            continue;
        }
        // 別の取引として継続を作った（見る日までに作られた）契約は、継続したものとして外す（RL45）。
        if continued_by_other_deal(conn, row.deal_id, as_of)? {
            continue;
        }
        let over = (as_of - due).num_days();
        let (scope_type, scope_id) = member_scope(consultant_of(&row));
        alerts.push(Alert {
            scope_type: scope_type.to_string(),
            scope_id,
            hubspot_deal_id: hubspot_id_of(conn, row.deal_id)?,
            since_date: ymd(expiration),
            value: (expiration - as_of).num_days().to_string(),
            threshold: s.r12_due_days.to_string(),
            days_over: over.to_string(),
            unit: "日".to_string(),
            note: "満了前の継続 MTG が無い（since_date は満了日、value は満了までの日数）"
                .to_string(),
        });
    }
    Ok(Outcome::judged(alerts))
}

/// R14: 見る日の Zoom の発信数と HubSpot の通話の数の差が 20 件以上の人 → ユニット長。
fn r14(
    conn: &Connection,
    cal: &BusinessCalendar,
    as_of: NaiveDate,
    s: &WatchSettings,
) -> Result<Outcome> {
    let as_of_text = ymd(as_of);
    let any_zoom: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_activities WHERE source = 'zoom_phone')",
            [],
            |r| r.get(0),
        )
        .map_err(reason("活動"))?;
    if !any_zoom {
        return Ok(Outcome::DataPending(
            "受け渡しに Zoom Phone の通話がありません".to_string(),
        ));
    }
    // RL04 の `ops_v_call_reconciliation` と同じ数え方（発信の通話）。見る日だけを索引で読む。
    let mut stmt = conn
        .prepare(
            "SELECT member_id,
                    SUM(CASE WHEN source = 'zoom_phone' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN source = 'hubspot' THEN 1 ELSE 0 END)
               FROM ops_activities
              WHERE occurred_date = ?1 AND activity_type = 'call' AND direction = 'outbound'
                AND source IN ('zoom_phone', 'hubspot') AND member_id IS NOT NULL
              GROUP BY member_id ORDER BY member_id",
        )
        .map_err(reason("活動"))?;
    let rows: Vec<(String, i64, i64)> = stmt
        .query_map(params![as_of_text], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(reason("活動"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(reason("活動"))?;
    // 見る日の Zoom の通話がまだ取り込まれていなければ、0 件と書かない。
    if rows.iter().all(|(_, zoom, _)| *zoom == 0) {
        if cal.is_business_day(as_of) {
            return Ok(Outcome::DataPending(
                "見る日の Zoom Phone の通話がまだ取り込まれていません".to_string(),
            ));
        }
        return Ok(Outcome::Judged {
            alerts: Vec::new(),
            coverage: Coverage::Full,
            period: as_of_text,
            note: "休みの日で Zoom Phone の通話が無い".to_string(),
        });
    }
    let mut alerts = Vec::new();
    for (member_id, zoom, hubspot) in rows {
        let gap = (zoom - hubspot).abs();
        if gap >= s.r14_min_gap {
            alerts.push(Alert {
                scope_type: "member".to_string(),
                scope_id: member_id,
                since_date: as_of_text.clone(),
                value: gap.to_string(),
                threshold: s.r14_min_gap.to_string(),
                unit: "件".to_string(),
                note: format!("Zoom {zoom} 件・HubSpot {hubspot} 件"),
                ..Alert::default()
            });
        }
    }
    Ok(Outcome::Judged {
        alerts,
        coverage: Coverage::Full,
        period: as_of_text,
        note: String::new(),
    })
}

/// R15: 直近の録画の結び付けで保留になった割合（ユニットごと） → ユニット長。
fn r15(conn: &Connection, as_of: NaiveDate, s: &WatchSettings) -> Result<Outcome> {
    let any: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_meeting_recordings)",
            [],
            |r| r.get(0),
        )
        .map_err(reason("録画"))?;
    if !any {
        return Ok(Outcome::DataPending(
            "録画の受け渡しがありません（meetings-import・link-recordings）".to_string(),
        ));
    }
    let as_of_text = ymd(as_of);
    let from = ymd(as_of - Duration::days((s.r15_window_days - 1).max(0)));
    let units = member_units(conn, &as_of_text)?;
    let mut stmt = conn
        .prepare(
            "SELECT host_member_id, COALESCE(SUM(linked), 0), COALESCE(SUM(pending), 0)
               FROM ops_v_recording_link_rate
              WHERE day >= ?1 AND day <= ?2
              GROUP BY host_member_id",
        )
        .map_err(reason("録画の結び付け"))?;
    let rows: Vec<(Option<String>, i64, i64)> = stmt
        .query_map(params![from, as_of_text], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(reason("録画の結び付け"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(reason("録画の結び付け"))?;
    // ユニット → (結び付いた, 保留)。ホストのユニットが分からない録画は空のユニット（全体）にまとめる。
    let mut by_unit: BTreeMap<String, (i64, i64)> = BTreeMap::new();
    for (host, linked, pending) in rows {
        let unit = host
            .and_then(|h| units.get(&h).cloned())
            .unwrap_or_default();
        let entry = by_unit.entry(unit).or_default();
        entry.0 += linked;
        entry.1 += pending;
    }
    let mut alerts = Vec::new();
    for (unit, (linked, pending)) in by_unit {
        let total = linked + pending;
        if total < s.r15_min_segments || total == 0 {
            continue;
        }
        // 「割合が境目を超えた」を切り捨てずに比べる（pending / total > pct / 100）。
        if pending * 100 > s.r15_max_pct * total {
            // 表示は小数 1 桁（切り捨て）。
            let tenths = pending * 1000 / total;
            alerts.push(Alert {
                scope_type: if unit.is_empty() {
                    String::new()
                } else {
                    "unit".to_string()
                },
                scope_id: unit,
                since_date: from.clone(),
                value: format!("{}.{}", tenths / 10, tenths % 10),
                threshold: s.r15_max_pct.to_string(),
                unit: "%".to_string(),
                note: format!("保留 {pending} / 結び付けた {linked}（社内だけの会議は除く）"),
                ..Alert::default()
            });
        }
    }
    Ok(Outcome::Judged {
        alerts,
        coverage: Coverage::Full,
        period: format!("{from}〜{as_of_text}"),
        note: String::new(),
    })
}

/// R16: 満了 90 日前を過ぎて CS 提案内容メモが空 → CS。
fn r16(conn: &Connection, as_of: NaiveDate, s: &WatchSettings) -> Result<Outcome> {
    if !property_present(conn, PROP_TEIAN, false)? {
        return Ok(Outcome::DataPending(
            "受け渡しに CS 提案内容メモ（teian）がありません".to_string(),
        ));
    }
    if !property_present(conn, PROP_EXPIRATION, true)? {
        return Ok(Outcome::DataPending(
            "受け渡しに契約満了日（contract_expiration_date）がありません".to_string(),
        ));
    }
    let as_of_text = ymd(as_of);
    let mut alerts = Vec::new();
    for row in active_engagements(conn, &as_of_text)? {
        let Some(expiration) =
            date_of(deal_property(conn, row.deal_id, PROP_EXPIRATION)?.as_deref())
        else {
            continue;
        };
        let due = expiration - Duration::days(s.r16_due_days);
        if as_of <= due || as_of > expiration {
            continue;
        }
        if deal_property(conn, row.deal_id, PROP_TEIAN)?.is_some() {
            continue;
        }
        let (scope_type, scope_id) = member_scope(consultant_of(&row));
        alerts.push(Alert {
            scope_type: scope_type.to_string(),
            scope_id,
            hubspot_deal_id: hubspot_id_of(conn, row.deal_id)?,
            since_date: ymd(expiration),
            value: (expiration - as_of).num_days().to_string(),
            threshold: s.r16_due_days.to_string(),
            days_over: (as_of - due).num_days().to_string(),
            unit: "日".to_string(),
            note: "CS 提案内容メモが空（since_date は満了日、value は満了までの日数）".to_string(),
        });
    }
    Ok(Outcome::judged(alerts))
}

/// R18 の FB の記録の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FeedbackRow {
    pub(crate) day: String,
    pub(crate) target_member_id: String,
    pub(crate) issue: String,
    pub(crate) next_action: String,
}

fn read_feedback(conn: &Connection) -> Result<Vec<FeedbackRow>> {
    let mut stmt = conn
        .prepare(
            "SELECT day, target_member_id, issue, next_action
               FROM ops_unit_feedback_records ORDER BY day, record_no",
        )
        .map_err(reason("FB の記録"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(FeedbackRow {
                day: r.get(0)?,
                target_member_id: r.get(1)?,
                issue: r.get(2)?,
                next_action: r.get(3)?,
            })
        })
        .map_err(reason("FB の記録"))?;
    rows.collect::<rusqlite::Result<_>>()
        .map_err(reason("FB の記録"))
}

/// R18: 月末: FB の記録が 0 件のユニット → 管理。
fn r18(conn: &Connection, cal: &BusinessCalendar, as_of: NaiveDate) -> Result<Outcome> {
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM ops_unit_feedback_records", [], |r| {
            r.get(0)
        })
        .map_err(reason("FB の記録"))?;
    if total == 0 {
        return Ok(Outcome::DataPending(
            "FB の記録がまだ 1 件もありません（watch_feedback.csv をシートで入れて feedback-import）".to_string(),
        ));
    }
    let month = month_end_target(cal, as_of);
    let month_from = ymd(month);
    let month_to = ymd(first_of_next_month(month) - Duration::days(1));
    // その月に動いていたユニット。
    let mut stmt = conn
        .prepare(
            "SELECT unit_id FROM ops_units
              WHERE active_from <= ?2 AND (active_to IS NULL OR active_to > ?1)
              ORDER BY unit_id",
        )
        .map_err(reason("ユニット"))?;
    let units: Vec<String> = stmt
        .query_map(params![month_from, month_to], |r| r.get(0))
        .map_err(reason("ユニット"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(reason("ユニット"))?;
    // その月の記録を、相手のその日の所属のユニットで数える。
    let mut stmt = conn
        .prepare(
            "SELECT um.unit_id, COUNT(*)
               FROM ops_unit_feedback_records f
               JOIN ops_unit_memberships um
                 ON um.member_id = f.target_member_id
                AND um.valid_from <= f.day AND (um.valid_to IS NULL OR um.valid_to > f.day)
              WHERE f.day >= ?1 AND f.day <= ?2
              GROUP BY um.unit_id",
        )
        .map_err(reason("FB の記録"))?;
    let counts: HashMap<String, i64> = stmt
        .query_map(params![month_from, month_to], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(reason("FB の記録"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(reason("FB の記録"))?;
    let alerts = units
        .into_iter()
        .filter(|unit| counts.get(unit).copied().unwrap_or(0) == 0)
        .map(|unit| Alert {
            scope_type: "unit".to_string(),
            scope_id: unit,
            since_date: month_from.clone(),
            value: "0".to_string(),
            threshold: "1".to_string(),
            unit: "件".to_string(),
            note: "その月の FB の記録が 0 件".to_string(),
            ..Alert::default()
        })
        .collect();
    Ok(Outcome::Judged {
        alerts,
        coverage: Coverage::Full,
        period: format!("{month_from}〜{month_to}"),
        note: String::new(),
    })
}

fn pace_alert(row: &pace_export::PaceRow, as_of: &str) -> Alert {
    let pace = row.pace.unwrap_or(0);
    Alert {
        scope_type: row.scope_type.clone(),
        scope_id: row.scope_id.clone().unwrap_or_default(),
        since_date: as_of.to_string(),
        value: row.actual.to_string(),
        threshold: pace.to_string(),
        unit: "件".to_string(),
        note: format!(
            "{}がその日までに届いていたい数より {} 少ない",
            if row.metric_label.is_empty() {
                &row.metric
            } else {
                &row.metric_label
            },
            pace - row.actual
        ),
        ..Alert::default()
    }
}

fn read_pace(conn: &Connection, as_of: NaiveDate) -> Result<Option<Vec<pace_export::PaceRow>>> {
    let as_of_text = ymd(as_of);
    let in_calendar: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM ops_calendar_days WHERE day = ?1)",
            params![as_of_text],
            |r| r.get(0),
        )
        .map_err(reason("暦"))?;
    if !in_calendar {
        return Ok(None);
    }
    Ok(Some(pace_export::pace_rows(conn, &as_of_text)?))
}

/// R21: 予実の遅れ（ユニット・個人） → ユニット長（RL35 の `pace_alerts.csv` と同じ判定）。
fn r21(conn: &Connection, as_of: NaiveDate) -> Result<Outcome> {
    let Some(rows) = read_pace(conn, as_of)? else {
        return Ok(Outcome::DataPending(
            "暦に見る日がありません（calendar-fill）".to_string(),
        ));
    };
    let judged = rows
        .iter()
        .any(|row| matches!(row.status, PaceStatus::Behind | PaceStatus::OnPace));
    if !judged {
        return Ok(Outcome::DataPending(
            "月の目標がまだありません（目標の CSV を org-import で入れると判定する）".to_string(),
        ));
    }
    let as_of_text = ymd(as_of);
    let alerts = rows
        .iter()
        // 事業部（`department`）・ユニット・個人の遅れ。事業部の行は `export-views` で `all/` にだけ入る。
        .filter(|row| row.status == PaceStatus::Behind)
        .map(|row| pace_alert(row, &as_of_text))
        .collect();
    Ok(Outcome::judged(alerts))
}

/// R23: 大分 BPO のパートナーごとの数の遅れ → SV。
fn r23(conn: &Connection, as_of: NaiveDate) -> Result<Outcome> {
    let Some(rows) = read_pace(conn, as_of)? else {
        return Ok(Outcome::DataPending(
            "暦に見る日がありません（calendar-fill）".to_string(),
        ));
    };
    let as_of_text = ymd(as_of);
    let departments = member_departments(conn, &as_of_text)?;
    let bpo: Vec<&pace_export::PaceRow> = rows
        .iter()
        .filter(|row| row.scope_type == "member")
        .filter(|row| {
            row.scope_id
                .as_deref()
                .and_then(|m| departments.get(m))
                .is_some_and(|d| d == "bpo")
        })
        .collect();
    if !bpo
        .iter()
        .any(|row| matches!(row.status, PaceStatus::Behind | PaceStatus::OnPace))
    {
        return Ok(Outcome::DataPending(
            "BPO のパートナーの月の目標か、部署分け（BPO の人）がまだありません".to_string(),
        ));
    }
    let alerts = bpo
        .into_iter()
        .filter(|row| row.status == PaceStatus::Behind)
        .map(|row| pace_alert(row, &as_of_text))
        .collect();
    Ok(Outcome::judged(alerts))
}

/// R24: 同席推奨で同席が決まっていない商談 → ユニット長。
fn r24(conn: &Connection, as_of: NaiveDate, s: &WatchSettings) -> Result<Outcome> {
    if !property_present(conn, PROP_APO_AI_GRADE, true)? {
        return Ok(Outcome::DataPending(
            "受け渡しにアポの自動判定の区分（apo_ai_grade）がありません".to_string(),
        ));
    }
    let attend_name = (!s.r24_attend_property.is_empty())
        .then(|| format!("{EXTRA_PREFIX}{}", s.r24_attend_property));
    let to = as_of + Duration::days(s.r24_upcoming_days);
    let mut stmt = conn
        .prepare(
            "SELECT d.deal_id, COALESCE(d.hubspot_deal_id, ''), d.owner_member_id
               FROM ops_deal_properties p JOIN ops_deals d ON d.deal_id = p.deal_id
              WHERE p.name = ?1 AND p.value = ?2
              ORDER BY d.deal_id",
        )
        .map_err(reason("取引の項目"))?;
    let deals: Vec<(i64, String, Option<String>)> = stmt
        .query_map(params![PROP_APO_AI_GRADE, GRADE_ATTEND], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(reason("取引の項目"))?
        .collect::<rusqlite::Result<_>>()
        .map_err(reason("取引の項目"))?;
    let mut alerts = Vec::new();
    for (deal_id, hubspot_id, owner) in deals {
        let Some(meeting) =
            parse_meeting_date(deal_property(conn, deal_id, PROP_MEETING_DATE)?.as_deref())
        else {
            continue;
        };
        if meeting < as_of || meeting > to {
            continue;
        }
        if let Some(name) = &attend_name {
            if deal_property(conn, deal_id, name)?.is_some() {
                continue;
            }
        }
        let (scope_type, scope_id) = member_scope(owner.as_deref());
        alerts.push(Alert {
            scope_type: scope_type.to_string(),
            scope_id,
            hubspot_deal_id: hubspot_id,
            since_date: ymd(meeting),
            value: (meeting - as_of).num_days().to_string(),
            unit: "日".to_string(),
            note: "同席推奨の商談（since_date は商談日、value は商談までの日数）".to_string(),
            ..Alert::default()
        });
    }
    let (coverage, note) = if attend_name.is_some() {
        (Coverage::Full, String::new())
    } else {
        (
            Coverage::Partial,
            "同席が決まったかの項目が HubSpot に無いので、同席推奨の商談をすべて出す（設定 watch.r24_attend_property）"
                .to_string(),
        )
    };
    Ok(Outcome::Judged {
        alerts,
        coverage,
        period: format!("{}〜{}", ymd(as_of), ymd(to)),
        note,
    })
}

/// R26: 入金の期日を過ぎた取引 → 業務管理部と CS。会計ソフト（MF）は読めない。
fn r26() -> Outcome {
    Outcome::DataPending(
        "入金の期日は会計ソフト（MF）にあり、受け渡しに無い（HubSpot の債権管理は使わない）"
            .to_string(),
    )
}

// ---------------------------------------------------------------------------
// FB の記録の取り込み（R18）
// ---------------------------------------------------------------------------

/// FB の記録の取り込みの結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedbackImport {
    pub rows: usize,
    /// 相手がその日にどのユニットにも所属していない記録の数（R18 でどこにも数えられない）。
    pub no_unit: usize,
}

/// FB の記録の CSV（見出し `day,target_member_id,issue,next_action`）を取り込む（表を丸ごと入れ替える）。
///
/// - 空行は読み飛ばす。欄の数が違う・空の欄・日付の形が違う・対応表に無い人はエラーで、何も変えない。
/// - 行が 0 件（見出しだけ）のときは、`allow_empty` でなければエラーで、既存の記録を残す
///   （タブの取り違え・空の書き出しで記録が全部消えないように）。
pub fn import_feedback(
    conn: &mut Connection,
    path: &Path,
    allow_empty: bool,
) -> Result<FeedbackImport> {
    let bytes = fs::read(path).map_err(|_| anyhow!("FB の記録のファイルを読めません"))?;
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow!("FB の記録のファイルが UTF-8 ではありません"))?;
    let rows = parse_feedback(&text)?;
    if rows.is_empty() && !allow_empty {
        bail!(
            "FB の記録の行が 0 件です。既存の記録は変えていません（全部消すときは --allow-empty を付ける）"
        );
    }
    let tx = conn
        .transaction()
        .map_err(|e| anyhow!("FB の記録を書けません（{}）", sqlite_reason(&e)))?;
    for (line, row) in &rows {
        let known: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM ops_members WHERE member_id = ?1)",
                params![row.target_member_id],
                |r| r.get(0),
            )
            .map_err(|e| anyhow!("人を読めません（{}）", sqlite_reason(&e)))?;
        if !known {
            bail!("FB の記録の {line} 行目: target_member_id が対応表にありません");
        }
    }
    tx.execute("DELETE FROM ops_unit_feedback_records", [])
        .map_err(|e| anyhow!("FB の記録を書けません（{}）", sqlite_reason(&e)))?;
    for (_, row) in &rows {
        tx.execute(
            "INSERT INTO ops_unit_feedback_records (day, target_member_id, issue, next_action)
             VALUES (?1, ?2, ?3, ?4)",
            params![row.day, row.target_member_id, row.issue, row.next_action],
        )
        .map_err(|e| anyhow!("FB の記録を書けません（{}）", sqlite_reason(&e)))?;
    }
    let no_unit: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM ops_unit_feedback_records f
              WHERE NOT EXISTS (
                SELECT 1 FROM ops_unit_memberships um
                 WHERE um.member_id = f.target_member_id
                   AND um.valid_from <= f.day AND (um.valid_to IS NULL OR um.valid_to > f.day))",
            [],
            |r| r.get(0),
        )
        .map_err(|e| anyhow!("FB の記録を読めません（{}）", sqlite_reason(&e)))?;
    tx.commit()
        .map_err(|e| anyhow!("FB の記録を書けません（{}）", sqlite_reason(&e)))?;
    Ok(FeedbackImport {
        rows: rows.len(),
        no_unit: usize::try_from(no_unit).unwrap_or(0),
    })
}

/// FB の記録の CSV を行にする（純粋な計算）。戻り値は（行番号, 行）。
pub(crate) fn parse_feedback(text: &str) -> Result<Vec<(usize, FeedbackRow)>> {
    const LABEL: &str = "FB の記録";
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers = reader
        .headers()
        .map_err(|_| anyhow!("{LABEL}の 1 行目: 見出しを読めません"))?;
    let actual: Vec<&str> = headers.iter().map(str::trim).collect();
    let expected: Vec<&str> = FEEDBACK_HEADER.split(',').collect();
    if actual != expected {
        bail!("{LABEL}の 1 行目: 見出しが違います（{FEEDBACK_HEADER} にしてください）");
    }
    let mut out = Vec::new();
    for record in reader.records() {
        let record = record.map_err(|e| {
            let line = e.position().map(|p| p.line()).unwrap_or(0);
            anyhow!("{LABEL}の {line} 行目: 読めません")
        })?;
        let line = record.position().map(|p| p.line()).unwrap_or(0) as usize;
        if record.iter().all(|cell| cell.trim().is_empty()) {
            continue;
        }
        if record.len() != expected.len() {
            bail!("{LABEL}の {line} 行目: 欄の数が違います");
        }
        let cell = |i: usize| record.get(i).unwrap_or("").trim().to_string();
        let row = FeedbackRow {
            day: cell(0),
            target_member_id: cell(1),
            issue: cell(2),
            next_action: cell(3),
        };
        if row.day.is_empty()
            || row.target_member_id.is_empty()
            || row.issue.is_empty()
            || row.next_action.is_empty()
        {
            bail!("{LABEL}の {line} 行目: 空の欄があります");
        }
        if parse_day(&row.day).is_err() {
            bail!("{LABEL}の {line} 行目: day の形が違います（YYYY-MM-DD）");
        }
        out.push((line, row));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 書く
// ---------------------------------------------------------------------------

fn check_out_dir(out_dir: &Path) -> Result<()> {
    if out_dir.exists() {
        if !out_dir.is_dir() {
            bail!("出力先がディレクトリではありません");
        }
        let mut entries = fs::read_dir(out_dir).map_err(|_| anyhow!("出力先を読めません"))?;
        if entries.next().is_some() {
            bail!("出力先が空ではありません（空のディレクトリか、無い場所を指定してください）");
        }
    }
    Ok(())
}

fn write_csv(path: &Path, header: &str, lines: &[String]) -> Result<()> {
    let mut body = Vec::with_capacity(
        BOM.len() + header.len() + 1 + lines.iter().map(|l| l.len() + 1).sum::<usize>(),
    );
    body.extend_from_slice(BOM);
    body.extend_from_slice(header.as_bytes());
    body.push(b'\n');
    for line in lines {
        body.extend_from_slice(line.as_bytes());
        body.push(b'\n');
    }
    fs::write(path, body).map_err(|_| anyhow!("CSV を書けません"))
}
