//! 5-5 求人の初稿に、応募数の見込みを幅つきで添える。
//!
//! - きっかけ: J20（掲載）の「やること」。初稿の横に並ぶ
//! - 入力: 質問の画面の「近い顧客の実績」（`similar::run`。数え方は ADR-044 のまま）
//! - 出力: 見込みの幅（会社ごとの値の下限・真ん中・上限）と、根拠の会社数・求人数
//! - 1 つの数で言い切らない。1 社からでも出し、何社から出したかを書く（2027-01-03 のオーナーの答え。D65 を変えた。
//!   下限は設定で上げられる）
//! - 過去の実績は**会社の名前を出さない**。出すのは数だけ
//! - 道具: 過去の求人で幅に入った割合を数える [`coverage`]（出すたびに社数だけをログに残す。会社名・値は出さない）
//!
//! 読み取りは、案件管理が起動時に作ったもの (`deal_access::registered`) を使う。求人の一覧と会社名の控えは
//! その中にだけあり、新しく作ると空のままになるため。

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::settings::{check_count, SettingSpec};
use super::*;
use crate::flow::FlowObjectType;
use crate::handlers::job_copy_live::{deal_access, similar, JobReadService, ToolError};

pub static DRAFTER: ListingForecast = ListingForecast;

/// 見込みを出すのに要る会社の数。
pub static MIN_COMPANIES: SettingSpec = SettingSpec {
    key: "listing_forecast.min_companies",
    label: "見込みを出すのに要る会社の数",
    default: || json!(1),
    check: check_companies,
};

/// 会社が 0 社なら見込みは作れない
fn check_companies(v: &Value) -> Result<(), String> {
    check_count(v)?;
    if v.as_u64() == Some(0) {
        return Err("1 以上にしてください".into());
    }
    Ok(())
}

/// 見込みを出すのに要る求人数。
pub static MIN_LISTINGS: SettingSpec = SettingSpec {
    key: "listing_forecast.min_listings",
    label: "見込みを出すのに要る求人数",
    default: || json!(1),
    check: check_count,
};

/// 会社ごとの値を出すのに要る掲載の週数（短い掲載 1 件で値が跳ねるのを防ぐ）。
pub static MIN_COMPANY_WEEKS: SettingSpec = SettingSpec {
    key: "listing_forecast.min_company_weeks",
    label: "会社ごとの値を出すのに要る掲載の週数",
    default: || json!(8),
    check: check_count,
};

/// 見込みの幅の位置（%）。下限 50 以下・上限 50 以上（真ん中は必ず幅の中）。
pub static BAND_PERCENTILES: SettingSpec = SettingSpec {
    key: "listing_forecast.band_percentiles",
    label: "見込みの幅の位置（%・下限と上限）",
    default: || json!([25, 75]),
    check: check_percentiles,
};

fn check_percentiles(v: &Value) -> Result<(), String> {
    let ok = (|| {
        let a = v.as_array()?;
        if a.len() != 2 {
            return None;
        }
        let (low, high) = (a.first()?.as_f64()?, a.get(1)?.as_f64()?);
        ((0.0..=100.0).contains(&low)
            && (0.0..=100.0).contains(&high)
            && low <= 50.0
            && high >= 50.0)
            .then_some(())
    })();
    ok.ok_or_else(|| {
        "下限と上限の 2 つを、0〜100 の数（下限は 50 以下・上限は 50 以上）で入れてください".into()
    })
}

fn tool_error(e: ToolError) -> String {
    match e {
        ToolError::Preparing => {
            "近くの実績を準備しています。少し待ってから作り直してください".into()
        }
        // 取引が見つからない・比べられない理由（取引の番号しか入っていない）
        ToolError::Cannot(message) => message,
        ToolError::Read(_) => {
            "近くの実績を読めませんでした。少し待ってから作り直してください".into()
        }
    }
}

/// 幅の計算に使った求人（掲載が短い会社は、会社ごと外す）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Used {
    /// 会社ごとの値（求人 1 つを 4 週間出したときの応募の数）
    pub rates: Vec<f64>,
    pub listings: usize,
    pub weeks: u64,
}

/// 会社ごとにまとめる。会社名はまとめる鍵に使うだけで、画面には出さない。
pub(crate) fn used(rows: &[similar::SimilarRow], min_weeks: u64) -> Used {
    let mut by: BTreeMap<&str, (u64, u64, usize)> = BTreeMap::new();
    for r in rows {
        let sum = by.entry(r.company.as_str()).or_default();
        sum.0 += r.weeks as u64;
        sum.1 += r.applications as u64;
        sum.2 += 1;
    }
    let mut out = Used::default();
    for (weeks, apps, listings) in by.into_values() {
        if weeks == 0 || weeks < min_weeks {
            continue;
        }
        out.rates.push(apps as f64 / weeks as f64 * 4.0);
        out.listings += listings;
        out.weeks += weeks;
    }
    out
}

/// 何と比べたか（職種・媒体・期間・外した条件）。
fn compared(answer: &similar::SimilarAnswer) -> String {
    let relaxed: Vec<&str> = answer
        .conditions
        .iter()
        .filter(|c| c.state == similar::ConditionState::Relaxed)
        .map(|c| c.name.as_str())
        .collect();
    format!(
        "比べた求人：職種「{}」・{}・{}〜{}。{}",
        answer.occupation,
        answer.media,
        answer.from,
        answer.to,
        if relaxed.is_empty() {
            "条件は外していません".to_string()
        } else {
            format!("足りないため外した条件：{}", relaxed.join("・"))
        }
    )
}

/// 昇順に並べた値の位置（%）。値は 0〜100。
pub fn quantile(sorted: &[f64], pct: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    if sorted.len() == 1 {
        return Some(sorted[0]);
    }
    let pos = pct.clamp(0.0, 100.0) / 100.0 * (sorted.len() - 1) as f64;
    let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
    let w = pos - lo as f64;
    Some(sorted[lo] * (1.0 - w) + sorted[hi] * w)
}

/// 見込みの幅。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Band {
    pub low: f64,
    pub mid: f64,
    pub high: f64,
}

/// 会社ごとの値から幅を作る（真ん中は 50% の位置）。
pub fn band(rates: &[f64], low_pct: f64, high_pct: f64) -> Option<Band> {
    if rates.is_empty() {
        return None;
    }
    let mut v = rates.to_vec();
    v.sort_by(|a, b| a.total_cmp(b));
    Some(Band {
        low: quantile(&v, low_pct)?,
        mid: quantile(&v, 50.0)?,
        high: quantile(&v, high_pct)?,
    })
}

/// 過去の求人で幅に入った割合を数える道具の結果（数だけ）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coverage {
    /// 比べられた会社の数
    pub measured: usize,
    /// そのうち、幅の中だった会社の数
    pub inside: usize,
}

/// 会社ごとの値のうち、その会社を外して作った幅に入ったものの数を数える。
/// 自分の値で作った幅に自分が必ず入ってしまうのを避けるため、1 件ずつ外して作り直す。
pub fn coverage(rates: &[f64], low_pct: f64, high_pct: f64, min_others: usize) -> Coverage {
    let mut out = Coverage {
        measured: 0,
        inside: 0,
    };
    for (i, value) in rates.iter().enumerate() {
        let others: Vec<f64> = rates
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, x)| *x)
            .collect();
        if others.len() < min_others {
            continue;
        }
        let Some(b) = band(&others, low_pct, high_pct) else {
            continue;
        };
        out.measured += 1;
        if *value >= b.low && *value <= b.high {
            out.inside += 1;
        }
    }
    out
}

/// 下書きの組み立てに使う設定の値。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForecastCfg {
    pub min_companies: usize,
    pub min_listings: usize,
    pub min_weeks: u64,
    pub low_pct: f64,
    pub high_pct: f64,
}

impl ForecastCfg {
    fn from_ctx(ctx: &DraftCtx) -> Self {
        let count = |spec: &SettingSpec| ctx.setting(spec).as_u64().unwrap_or(1);
        let pcts = ctx.setting(&BAND_PERCENTILES);
        let pair = pcts
            .as_array()
            .map(|a| {
                (
                    a.first().and_then(Value::as_f64).unwrap_or(25.0),
                    a.get(1).and_then(Value::as_f64).unwrap_or(75.0),
                )
            })
            .unwrap_or((25.0, 75.0));
        Self {
            min_companies: count(&MIN_COMPANIES) as usize,
            min_listings: count(&MIN_LISTINGS) as usize,
            min_weeks: count(&MIN_COMPANY_WEEKS),
            low_pct: pair.0,
            high_pct: pair.1,
        }
    }
}

/// これより少ない会社から出したときは、幅に入る割合を書かず、目安だと断る
const FEW_COMPANIES: usize = 3;

/// 会社数・求人数を「N 社」「M 件」の形にする。
fn count_text(n: usize, unit: &str) -> String {
    format!("{n} {unit}")
}

/// 近い顧客の実績から、下書きを作る（純粋関数。HubSpot も時計も読まない）。
/// 過去の実績は数だけ。会社名は出さない。
pub(crate) fn draft_of(
    answer: &similar::SimilarAnswer,
    task: &FlowTask,
    cfg: &ForecastCfg,
) -> FlowDraft {
    let Used {
        rates,
        listings,
        weeks,
    } = used(&answer.rows, cfg.min_weeks);
    // 見せる範囲は既定（担当と管理者だけ）のまま
    let mut sources = vec![FlowDraftSource {
        label: "質問の画面（近い顧客の実績）".into(),
        url: Some("/app/ask".into()),
        quote: None,
        at: None,
        ..Default::default()
    }];
    if !task.hubspot_url.is_empty() {
        sources.push(FlowDraftSource {
            label: "この取引".into(),
            url: Some(task.hubspot_url.clone()),
            quote: None,
            at: None,
            ..Default::default()
        });
    }
    let base = FlowDraft {
        id: "forecast".into(),
        kind: FlowDraftKind::Doc,
        title: "応募数の見込み（求人 1 つを 4 週間出したとき）".into(),
        sources,
        ..Default::default()
    };
    if rates.len() < cfg.min_companies || listings < cfg.min_listings {
        // 根拠が少なければ数字を出さない（何も言わないより、足りないと言ったほうが安全）。
        return FlowDraft {
            warnings: vec![format!(
                "近くの実績が足りないため、見込みは出しません（会社 {}・求人 {}。下限は会社 {}・求人 {}）。",
                count_text(rates.len(), "社"),
                count_text(listings, "件"),
                count_text(cfg.min_companies, "社"),
                count_text(cfg.min_listings, "件"),
            )],
            ..base
        };
    }
    let Some(b) = band(&rates, cfg.low_pct, cfg.high_pct) else {
        return FlowDraft {
            warnings: vec!["近くの実績から幅を作れませんでした。見込みは出しません。".into()],
            ..base
        };
    };
    let few = rates.len() < FEW_COMPANIES;
    let mut warnings = vec![
        format!(
            "会社ごとの値は、掲載が {} 週以上ある会社だけで計算しています。",
            cfg.min_weeks
        ),
        compared(answer),
        "数え方の注意（媒体ごとの記録の期間など）は、質問の画面の「近い顧客の実績」に出ています。"
            .to_string(),
    ];
    // 記録のある期間が短い媒体の断り（質問の画面と同じ文）
    warnings.extend(
        answer
            .notes
            .iter()
            .filter(|n| n.starts_with("AirWork"))
            .cloned(),
    );
    if few {
        warnings.insert(
            0,
            format!(
                "{}だけから出した目安です。その会社の事情で大きく変わります。",
                count_text(rates.len(), "社")
            ),
        );
    }
    if answer.swing.is_some() {
        warnings.push("比べた条件を 1 つ外すと、見込みが変わります。".into());
    }
    FlowDraft {
        body_text: Some(format!(
            "応募数の見込み：{}\n{}根拠：会社 {}・求人 {}（掲載 {}の実績）",
            if rates.len() == 1 {
                format!("{:.1} 件", b.mid)
            } else {
                format!("{:.1}〜{:.1} 件（真ん中 {:.1} 件）", b.low, b.high, b.mid)
            },
            if few {
                String::new()
            } else {
                format!(
                    "近い会社のうち、およそ {:.0}% がこの幅に入ります。\n",
                    cfg.high_pct - cfg.low_pct
                )
            },
            count_text(rates.len(), "社"),
            count_text(listings, "件"),
            count_text(weeks as usize, "週"),
        )),
        fields: vec![
            FlowDraftField {
                label: "見込み（下限）".into(),
                current: Some(format!("{:.1} 件", b.low)),
                proposed: None,
                source: "近い顧客の実績（会社ごとの値）".into(),
            },
            FlowDraftField {
                label: "見込み（真ん中）".into(),
                current: Some(format!("{:.1} 件", b.mid)),
                proposed: None,
                source: "近い顧客の実績（会社ごとの値）".into(),
            },
            FlowDraftField {
                label: "見込み（上限）".into(),
                current: Some(format!("{:.1} 件", b.high)),
                proposed: None,
                source: "近い顧客の実績（会社ごとの値）".into(),
            },
            FlowDraftField {
                label: "根拠の会社数".into(),
                current: Some(count_text(rates.len(), "社")),
                proposed: None,
                source: "近い顧客の実績".into(),
            },
            FlowDraftField {
                label: "根拠の求人数".into(),
                current: Some(count_text(listings, "件")),
                proposed: None,
                source: "近い顧客の実績".into(),
            },
        ],
        warnings,
        ..base
    }
}

/// 見込みを出さない下書き（理由だけ）。
fn without(reasons: Vec<String>) -> Vec<FlowDraft> {
    vec![FlowDraft {
        id: "forecast".into(),
        kind: FlowDraftKind::Doc,
        title: "応募数の見込み（求人 1 つを 4 週間出したとき）".into(),
        warnings: reasons,
        ..Default::default()
    }]
}

pub(crate) async fn forecast(
    service: &JobReadService,
    task: &FlowTask,
    cfg: &ForecastCfg,
) -> Result<Vec<FlowDraft>, DraftError> {
    const LATER: &str = "この取引に求人が付いて職種が分かると、見込みを出せます。";
    let query = similar::SimilarQuery {
        deal_id: Some(task.object_id.clone()),
        ..Default::default()
    };
    let answer = match similar::run(service, &query).await {
        Ok(a) => a,
        // 比べられない理由（求人が無い・職種が分からない）は、失敗ではなく理由として出す
        Err(ToolError::Cannot(why)) => return Ok(without(vec![why, LATER.into()])),
        Err(e) => return Err(DraftError(tool_error(e))),
    };
    if !answer.choices.is_empty() {
        // 契約が切り替わった取引。求人がまだ前の契約に付いている
        return Ok(without(vec![
            format!(
                "この取引にはまだ求人が付いていません。同じ会社の別の契約 {} 件に付いています。",
                answer.choices.len()
            ),
            LATER.into(),
        ]));
    }
    // 近い会社どうしで、1 社ずつ外して作った幅に入った割合（社数だけ）
    let rates = used(&answer.rows, cfg.min_weeks).rates;
    let c = coverage(&rates, cfg.low_pct, cfg.high_pct, cfg.min_companies);
    tracing::info!(
        measured = c.measured,
        inside = c.inside,
        "flow: 応募数の見込みの幅に入った会社"
    );
    Ok(vec![draft_of(&answer, task, cfg)])
}

pub struct ListingForecast;

impl Drafter for ListingForecast {
    fn id(&self) -> &'static str {
        "listing_forecast"
    }
    fn label(&self) -> &'static str {
        "応募数の見込み"
    }
    fn junctions(&self) -> &'static [&'static str] {
        // 初回 MTG の準備 (D214) と、初稿を作る行
        &["J19d", "J19", "J19b", "J20"]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![
            &MIN_COMPANIES,
            &MIN_LISTINGS,
            &MIN_COMPANY_WEEKS,
            &BAND_PERCENTILES,
        ]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            // 取引の「やること」だけに付く（応募の番号では読まない）。
            if task.object_type != FlowObjectType::Deal || task.object_id.is_empty() {
                return Ok(vec![]);
            }
            let service = deal_access::registered()
                .ok_or_else(|| DraftError("案件管理の読み取りがまだ始まっていません".into()))?;
            forecast(&service, task, &ForecastCfg::from_ctx(ctx)).await
        })
    }
}

/// 試験の「やること」（値は架空）。
#[cfg(test)]
pub(crate) fn test_task(deal: &str) -> FlowTask {
    FlowTask {
        key: format!("J20:{deal}:1"),
        junction: "J20".into(),
        junction_label: "掲載".into(),
        step_from: "初回 MTG が済んだ".into(),
        action: "求人を出す".into(),
        assignee_email: None,
        assignee_name: None,
        assignee_missing: true,
        assignee_source: crate::flow::AssigneeSource::Fallback,
        has_draft: true,
        object_type: FlowObjectType::Deal,
        object_id: deal.into(),
        title: "架空取引".into(),
        started_at: "2026-12-15T10:00:00+09:00".into(),
        due_on: "2026-12-20".into(),
        overdue_days: 0,
        count: None,
        carried_count: None,
        meeting_on: None,
        ends_on: None,
        can_mark_done: false,
        hubspot_url: format!("https://app.hubspot.com/contacts/0/record/0-3/{deal}/"),
        app_url: None,
    }
}

#[cfg(test)]
mod tests {
    //! 値はすべて架空。幅の計算・下限・道具を確かめる（HubSpot は読まない）。

    use super::*;

    fn row(company: &str, weeks: usize, applications: usize) -> similar::SimilarRow {
        similar::SimilarRow {
            id: format!("{company}-{weeks}"),
            url: String::new(),
            company: company.into(),
            occupation: None,
            place: None,
            employment: None,
            pay: None,
            weeks,
            impressions: 0,
            clicks: 0,
            applications,
            cost_yen: 0,
            active: true,
            deal_url: String::new(),
        }
    }

    fn task() -> FlowTask {
        test_task("7001")
    }

    fn cfg() -> ForecastCfg {
        ForecastCfg {
            min_companies: 3,
            min_listings: 3,
            min_weeks: 8,
            low_pct: 25.0,
            high_pct: 75.0,
        }
    }

    /// 会社 4 社・求人 4 件（各 10 週）。応募は会社ごとに 2・4・6・8 件。
    /// 会社ごとの値（4 週間あたり）は 0.8・1.6・2.4・3.2 件。
    fn answer(enough: bool) -> similar::SimilarAnswer {
        similar::SimilarAnswer {
            enough,
            stats: similar::SimilarStats {
                companies: 4,
                listings: 4,
                weeks: 40,
                applications: 20,
                ..Default::default()
            },
            rows: vec![
                row("合成会社ア", 10, 2),
                row("合成会社イ", 10, 4),
                row("合成会社ウ", 10, 6),
                row("合成会社エ", 10, 8),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn 会社ごとの値は4週間の応募数で短い掲載は外す() {
        let rows = vec![
            row("合成会社ア", 10, 5), // 4 週間で 2 件
            row("合成会社イ", 10, 5), // 4 週間で 2 件
            row("合成会社ウ", 4, 8),  // 8 週未満なので外す
        ];
        let rates = used(&rows, 8).rates;
        assert_eq!(rates.len(), 2);
        assert!((rates[0] - 2.0).abs() < 1e-9, "{rates:?}");
        // 同じ会社の求人は合算する
        let rows = vec![row("合成会社ア", 5, 1), row("合成会社ア", 5, 2)];
        let rates = used(&rows, 8).rates;
        assert_eq!(rates.len(), 1);
        // 10 週で 3 件 → 4 週間で 1.2 件
        assert!((rates[0] - 1.2).abs() < 1e-9, "{rates:?}");
    }

    #[test]
    fn 幅は下限と真ん中と上限で1つの数にしない() {
        // 4 社なので、25% は 1 件目と 2 件目の間（2 と 4 の 4 分の 3）、75% は 3 件目と 4 件目の間
        let b = band(&[2.0, 4.0, 6.0, 8.0], 25.0, 75.0).unwrap();
        assert!((b.low - 3.5).abs() < 1e-9, "{b:?}");
        assert!((b.mid - 5.0).abs() < 1e-9, "{b:?}");
        assert!((b.high - 6.5).abs() < 1e-9, "{b:?}");
        assert!(b.low <= b.mid && b.mid <= b.high);
        // 1 社だけでも幅は作れる（0 件は作れない）
        assert!(band(&[], 25.0, 75.0).is_none());
        let one = band(&[2.0], 25.0, 75.0).unwrap();
        assert_eq!((one.low, one.mid, one.high), (2.0, 2.0, 2.0));
    }

    #[test]
    fn 見込みは幅と根拠の数で出し会社名は出さない() {
        let draft = draft_of(&answer(true), &task(), &cfg());
        let body = draft.body_text.clone().unwrap();
        // 0.8・1.6・2.4・3.2 の 25% と 75% の位置
        assert!(body.contains("1.4〜2.6 件（真ん中 2.0 件）"), "{body}");
        assert!(body.contains("掲載 40 週の実績"), "{body}");
        assert!(body.contains("およそ 50% がこの幅に入ります"), "{body}");
        assert!(body.contains("会社 4 社・求人 4 件"), "{body}");
        // 過去の実績の会社名は出さない
        for name in ["合成会社ア", "合成会社イ", "合成会社ウ", "合成会社エ"] {
            assert!(!body.contains(name), "{name} が出た: {body}");
            assert!(
                !draft
                    .fields
                    .iter()
                    .any(|f| f.current.as_deref().is_some_and(|c| c.contains(name))),
                "{name} が項目に出た"
            );
            assert!(
                !draft.warnings.iter().any(|w| w.contains(name)),
                "{name} が警告に出た"
            );
        }
        assert!(draft.would_write.is_empty());
        assert!(draft.would_send.is_empty());
        assert!(draft.switch.is_none());
        // 出どころ
        assert!(draft
            .sources
            .iter()
            .any(|s| s.url.as_deref() == Some("/app/ask")));
    }

    #[test]
    fn 根拠が少なければ数字を出さない() {
        // 求人数が下限より少ない
        let mut few = answer(true);
        few.rows.truncate(2);
        let draft = draft_of(&few, &task(), &cfg());
        assert!(draft.body_text.is_none());
        assert!(
            draft.warnings[0].contains("求人 2 件"),
            "{:?}",
            draft.warnings
        );
        // 会社ごとの値に使える会社が下限より少ない（掲載が短い会社だけ）
        let mut short = answer(true);
        short.rows = vec![row("合成会社ア", 4, 8), row("合成会社イ", 4, 8)];
        let draft = draft_of(&short, &task(), &cfg());
        assert!(draft.body_text.is_none());
        assert!(
            draft.warnings[0].contains("会社 0 社"),
            "{:?}",
            draft.warnings
        );
    }

    #[test]
    fn 根拠の数は幅の計算に使った求人だけで_何と比べたかも出す() {
        let mut a = answer(true);
        // 掲載の短い会社は、会社数にも求人数にも週数にも入れない
        a.rows.push(row("合成会社オ", 4, 9));
        a.occupation = "配送".into();
        a.media = "AirWork".into();
        a.notes = vec![
            "AirWork の週ごとの実績は一部だけです。".into(),
            "ほか".into(),
        ];
        a.conditions = vec![similar::SimilarCondition {
            name: "都道府県".into(),
            value: "架空県".into(),
            state: similar::ConditionState::Relaxed,
        }];
        let draft = draft_of(&a, &task(), &cfg());
        let body = draft.body_text.clone().unwrap();
        assert!(body.contains("会社 4 社・求人 4 件（掲載 40 週"), "{body}");
        let w = draft.warnings.join("／");
        assert!(w.contains("職種「配送」・AirWork"), "{w}");
        assert!(w.contains("外した条件：都道府県"), "{w}");
        assert!(w.contains("AirWork の週ごとの実績は一部だけ"), "{w}");
        assert!(!w.contains("ほか"), "{w}");
    }

    /// 1 社でも出し、会社の名前は出さず、何社からかを書く。質問の画面が「足りない」としていても出す
    #[test]
    fn 一社からでも出し_何社からかを書く() {
        let c = ForecastCfg {
            min_companies: 1,
            min_listings: 1,
            ..cfg()
        };
        let mut one = answer(false);
        one.rows.truncate(1);
        let draft = draft_of(&one, &task(), &c);
        let body = draft.body_text.clone().unwrap();
        assert!(body.contains("応募数の見込み：0.8 件\n"), "{body}");
        assert!(body.contains("会社 1 社・求人 1 件"), "{body}");
        assert!(!body.contains('%'), "{body}");
        assert!(draft.warnings[0].starts_with("1 社だけから"));
        assert!(!serde_json::to_string(&draft).unwrap().contains("合成会社"));
        // 0 社なら出さない
        one.rows.clear();
        assert!(draft_of(&one, &task(), &c).body_text.is_none());
        assert!(check_companies(&json!(0)).is_err() && check_companies(&json!(1)).is_ok());
        assert_eq!((MIN_COMPANIES.default)(), json!(1));
        assert_eq!((MIN_LISTINGS.default)(), json!(1));
    }

    #[test]
    fn 下限は設定で変えられる() {
        let mut c = cfg();
        c.min_companies = 10;
        let draft = draft_of(&answer(true), &task(), &c);
        assert!(draft.body_text.is_none());
        assert!(
            draft.warnings[0].contains("下限は会社 10 社"),
            "{:?}",
            draft.warnings
        );
    }

    #[test]
    fn 幅の位置は設定で変えられる() {
        let mut c = cfg();
        c.low_pct = 0.0;
        c.high_pct = 100.0;
        let draft = draft_of(&answer(true), &task(), &c);
        let body = draft.body_text.clone().unwrap();
        assert!(body.contains("0.8〜3.2 件（真ん中 2.0 件）"), "{body}");
    }

    #[test]
    fn 道具は自分の値を外して作った幅に入る数を数える() {
        // 2・4・6・8 の 4 社。1 件ずつ外して幅（25〜75%）を作り、その値が入るか
        let rates = vec![2.0, 4.0, 6.0, 8.0];
        let c = coverage(&rates, 25.0, 75.0, 3);
        assert_eq!(c.measured, 4);
        // 2 を外した幅は 4・6・8 → 5.0〜7.0。2 は外れる
        // 4 を外した幅は 2・6・8 → 4.0〜7.0。4 は入る
        // 6 を外した幅は 2・4・8 → 3.0〜6.0。6 は入る
        // 8 を外した幅は 2・4・6 → 3.0〜5.0。8 は外れる
        assert_eq!(c.inside, 2);
        // 比べられる他社が下限より少なければ数えない
        let c = coverage(&rates, 25.0, 75.0, 5);
        assert_eq!(
            c,
            Coverage {
                measured: 0,
                inside: 0
            }
        );
    }

    #[test]
    fn 設定の形を検査する() {
        assert!(check_percentiles(&json!([25, 75])).is_ok());
        assert!(check_percentiles(&json!([0, 100])).is_ok());
        assert!(check_percentiles(&json!([60, 80])).is_err());
        assert!(check_percentiles(&json!([25])).is_err());
        assert!(check_percentiles(&json!("25")).is_err());
        assert_eq!(DRAFTER.junctions(), &["J19d", "J19", "J19b", "J20"]);
        assert_eq!(DRAFTER.id(), "listing_forecast");
    }
}
