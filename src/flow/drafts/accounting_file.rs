//! 4-3 会計ソフトに取り込むファイル (J16b、月末の 3 営業日前)。
//!
//! 入れるのは、**前の回の日から今回の日の前の日までに「計上済み」に入り、今も「計上済み」にいる取引** (D105)。
//! 回の日は決まりの表と暦から計算し、ファイルを作ったかどうかには頼らない (隣の回と抜けも重なりも無い)。
//! もう「MF計上済み」へ移った取引は、会計ソフトに入れ終えているので入れない (売上が二重に立つ)。件数だけを出す。
//! 前の回より前から残っている取引・次の回に入る取引・「計上待ち」は、件数だけを出す。
//! 会計ソフトには登録しない (経理が取り込む)。
//!
//! 売上額が税抜かは、作るたびに HubSpot の債権管理の請求金額 (税込) の合計と突き合わせ、合う割合と合わない取引を出す。

use std::collections::{BTreeMap, HashMap};

use chrono::{Duration, NaiveDate};

use super::settings::SettingSpec;
use super::*;
use crate::flow::detect::BusinessCalendar;
use crate::flow::order::accounting_file::{self, AccountingFile};
use crate::flow::order::{billing::yen_text, settings as order_settings, source};
use crate::flow::order::{AmountBasis, MoneySettings};
use crate::flow::receivables::{self, Receivable};
use crate::flow::rules::{CalendarSpec, FlowConfig};

pub static DRAFTER: Accounting = Accounting;
const RULE: &str = "J16b";
const STAGES: [&str; 3] = ["計上済み", "MF計上済み", "計上待ち"];

pub struct Accounting;

/// その回のファイルに入れる期間 (両端を含む。日本時間の日付)
fn period(
    cfg: &FlowConfig,
    cal: &BusinessCalendar,
    occ: NaiveDate,
) -> Option<(NaiveDate, NaiveDate)> {
    let rule = cfg.rules.iter().find(|r| r.id == RULE)?;
    let Some(CalendarSpec::BeforeMonthEnd(n)) = rule.calendar else {
        return None;
    };
    Some((cal.prev_before_month_end(occ, n)?, occ - Duration::days(1)))
}

/// HubSpot から読んだもの
struct Read {
    /// 期間のうちに「計上済み」に入り、今も「計上済み」にいる取引 (ファイルに入れる)
    list: source::BookedList,
    /// 期間のうちに「計上済み」に入り、もう「MF計上済み」へ移った件数
    moved: usize,
    /// 今「計上済み」「計上待ち」にいる取引 (件数を出すためだけ)
    now: source::BookedList,
    /// [`STAGES`] の ID
    stages: Vec<String>,
}

impl Read {
    fn new(mut list: source::BookedList, now: source::BookedList, stages: Vec<String>) -> Self {
        let all = list.deals.len();
        // 「計上済み」と言い切れるものだけを残す (二重に入れないため)
        list.deals.retain(|d| d.stage == stages[0]);
        let moved = all - list.deals.len();
        Self {
            list,
            moved,
            now,
            stages,
        }
    }
}

fn month_of(d: NaiveDate) -> String {
    d.format("%Y-%m").to_string()
}

fn notes(read: &Read, (from, to): (NaiveDate, NaiveDate)) -> Vec<String> {
    let mut out = Vec::new();
    let [done, waiting] = [0, 2].map(|i| read.stages[i].as_str());
    let current = month_of(to + Duration::days(1));
    let mut earlier: BTreeMap<String, usize> = BTreeMap::new();
    for m in read
        .list
        .deals
        .iter()
        .filter_map(|d| d.entered)
        .map(month_of)
    {
        if m < current {
            *earlier.entry(m).or_default() += 1;
        }
    }
    if !earlier.is_empty() {
        let list: Vec<String> = earlier
            .iter()
            .map(|(m, n)| format!("{m} が {n} 件"))
            .collect();
        out.push(format!(
            "前の月の分が入っています（{}）。前の回のファイルを作る日より後に計上した取引です。取引日と計上月は、前の月のままです",
            list.join("、")
        ));
    }
    if read.moved > 0 {
        out.push(format!(
            "この期間の取引のうち {} 件は、もう「MF計上済み」（会計ソフトに計上済み）なので入れていません",
            read.moved
        ));
    }
    let in_done = |f: &dyn Fn(NaiveDate) -> bool| -> Vec<NaiveDate> {
        let deals = read.now.deals.iter().filter(|d| d.stage == done);
        deals.filter_map(|d| d.entered).filter(|d| f(*d)).collect()
    };
    let old = in_done(&|d| d < from);
    if let Some(first) = old.iter().min() {
        out.push(format!(
            "前の回までの分で「計上済み」に残っている取引が {} 件あります（一番古いのは {}）。ファイルには入れていません",
            old.len(),
            month_of(*first)
        ));
    }
    let next = in_done(&|d| d > to).len();
    if next > 0 {
        out.push(format!(
            "{} 以降に計上した取引が {next} 件あります。次の回のファイルに入ります",
            (to + Duration::days(1)).format("%Y-%m-%d")
        ));
    }
    let waiting = read.now.deals.iter().filter(|d| d.stage == waiting).count();
    if waiting > 0 {
        out.push(format!(
            "「計上待ち」の取引が {waiting} 件あります。「計上済み」に入った日の回に入ります"
        ));
    }
    if read.now.truncated {
        out.push("取引が多く、残っている取引・次の回の取引の件数は、途中までの数です".into());
    }
    out
}

/// 売上額と、債権管理の請求金額 (税込) の突き合わせ
#[derive(Debug, Default, PartialEq)]
struct Cross {
    /// 税抜とみなすと合う・税込とみなすと合う
    exclusive: usize,
    inclusive: usize,
    /// 今の設定で合わない取引 (人に見せる文)
    differ: Vec<String>,
    /// 請求がまだ無い・請求金額が空
    none: usize,
}

fn cross(
    deals: &[source::Booked],
    bills: &HashMap<String, Vec<Receivable>>,
    money: &MoneySettings,
) -> Cross {
    let rate = money.class("").map_or(0, |c| c.rate_bp);
    let as_basis = |amount_basis| MoneySettings {
        amount_basis,
        ..money.clone()
    };
    let (ex, inc) = (
        as_basis(AmountBasis::Exclusive),
        as_basis(AmountBasis::Inclusive),
    );
    let mut out = Cross::default();
    for d in deals {
        let Some(amount) = d.amount else {
            continue;
        };
        let billed: Vec<i64> = (bills.get(&d.deal_id).into_iter().flatten())
            .filter(|r| !r.stage.contains("キャンセル") && !r.stage.contains("請求無し"))
            .filter_map(|r| r.amount)
            .collect();
        if billed.is_empty() {
            out.none += 1;
            continue;
        }
        // 分割の 1 回ごとに 1 円までの端数を許す
        let (sum, slack) = (billed.iter().sum::<i64>(), billed.len() as i64);
        let fits = |m: &MoneySettings| (m.split_amount(amount, rate).2 - sum).abs() <= slack;
        out.exclusive += usize::from(fits(&ex));
        out.inclusive += usize::from(fits(&inc));
        if !fits(money) {
            out.differ.push(format!(
                "{}: 売上額 {} 円（税込にすると {} 円）・請求金額の合計 {} 円（{} 回分）",
                d.company,
                yen_text(amount),
                yen_text(money.split_amount(amount, rate).2),
                yen_text(sum),
                billed.len()
            ));
        }
    }
    out
}

/// 本文に足す、突き合わせの結果
fn cross_text(c: &Cross, n: usize) -> String {
    const SHOWN: usize = 20;
    let seen = n - c.none;
    let mut t = format!(
        "\nHubSpot の債権管理の請求金額（税込）との突き合わせ:\n・売上額を税抜とみなすと合う: {seen} 件中 {} 件\n・税込とみなすと合う: {seen} 件中 {} 件\n",
        c.exclusive, c.inclusive
    );
    if c.none > 0 {
        t.push_str(&format!("・請求がまだ無い・金額が空: {} 件\n", c.none));
    }
    if !c.differ.is_empty() {
        t.push_str(&format!("合わない取引 {} 件:\n", c.differ.len()));
        for d in c.differ.iter().take(SHOWN) {
            t.push_str(&format!("・{d}\n"));
        }
        if c.differ.len() > SHOWN {
            t.push_str(&format!("（ほかに {} 件）\n", c.differ.len() - SHOWN));
        }
    }
    t
}

/// 仮の値で入れている所 (経理が決めるまで)
fn provisional(s: &accounting_file::AccountingSettings) -> String {
    use accounting_file::{Bookkeeping, DatePolicy};
    let day = match s.date_policy {
        DatePolicy::MonthEnd => "計上月の末日",
        DatePolicy::FirstDay => "計上月の初日",
    };
    let books = match s.bookkeeping {
        Bookkeeping::TaxInclusive => "税込",
        Bookkeeping::TaxExclusiveInner => "税抜（内税）",
        Bookkeeping::TaxExclusiveSeparate => "税抜（別記）",
    };
    format!(
        "\n仮の値で入れている所（経理が決めたら設定で直します）:\n・借方勘定科目: {}（税区分 {}）\n・貸方勘定科目: {}（税区分 {}）\n・取引日: {day}\n・経理方式: {books}\n・文字コード: {}\n",
        s.debit_account,
        s.debit_tax_class,
        s.credit_account,
        s.money.class("").map_or("未設定", |c| c.name.as_str()),
        s.encoding.label(),
    )
}

fn draft(
    read: &Read,
    range: (NaiveDate, NaiveDate),
    settings: &accounting_file::AccountingSettings,
    bills: Option<&HashMap<String, Vec<Receivable>>>,
) -> Result<FlowDraft, DraftError> {
    let list = &read.list;
    let (entries, skipped) = source::accounting_entries(&list.deals);
    let file: AccountingFile = accounting_file::build(&entries, settings);
    let mut warnings = Vec::new();
    if list.truncated {
        warnings.push(
            "取引が多く、読み取りの上限までしか読めていません。このファイルは使わないでください"
                .to_string(),
        );
    }
    warnings.push(
        "計上月は仮に、「計上済み」に入った日の月にしています（HubSpot に計上月の項目はありません。会計ソフトへ移すのも、ほぼその月のうちか翌月の初めです）".into(),
    );
    warnings.extend(notes(read, range));
    warnings.extend(skipped);
    warnings.extend(file.warnings.iter().cloned());
    let mut body = format!(
        "{} から {} までに「計上済み」に入り、今も「計上済み」にいる取引 {} 件のうち、{} 件をファイルにしました。\n合計 {} 円（うち消費税 {} 円）\n\n計上月ごと（1 件ごとの計上月は、ファイルの「摘要」「仕訳メモ」にあります）:\n",
        range.0,
        range.1,
        list.deals.len(),
        file.count,
        yen_text(file.total),
        yen_text(file.tax_total),
    );
    let mut months: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &entries {
        *months.entry(&e.accounting_month).or_default() += 1;
    }
    for (m, n) in &months {
        body.push_str(&format!("・{m}: {n} 件\n"));
    }
    match bills {
        Some(b) => {
            let c = cross(&list.deals, b, &settings.money);
            if !c.differ.is_empty() {
                warnings.push(format!(
                    "売上額が、債権管理の請求金額と合わない取引が {} 件あります（本文に並べています）",
                    c.differ.len()
                ));
            }
            body.push_str(&cross_text(
                &c,
                list.deals.iter().filter(|d| d.amount.is_some()).count(),
            ));
        }
        None => warnings.push(
            "HubSpot の債権管理を読めなかったので、請求金額との突き合わせはしていません".into(),
        ),
    }
    body.push_str(&provisional(settings));
    body.push_str(&format!("\n列の形（仮）: {}\n", file.format_source));
    if !file.undecided.is_empty() {
        body.push_str("\n空のままの列:\n");
        for u in &file.undecided {
            body.push_str(&format!("・{}: {}\n", u.column, u.reason));
        }
    }
    // 途中までしか読めていないファイルは渡さない
    let files = if file.count == 0 || list.truncated {
        vec![]
    } else {
        vec![FlowDraftFile::new(
            // 前の月の分も入るので、名前は回の日で付ける
            format!("accounting-{}.csv", range.1 + Duration::days(1)),
            FlowFileKind::Csv,
            file.bytes(),
        )?]
    };
    Ok(FlowDraft {
        id: "file".into(),
        kind: FlowDraftKind::File,
        title: format!(
            "会計ソフトに取り込むファイル（{} 件・合計 {} 円）",
            file.count,
            yen_text(file.total)
        ),
        body_text: Some(body.trim_end().to_string()),
        files,
        warnings,
        ..Default::default()
    })
}

/// 「やること」の回の日 (暦の決まりの始まり)
pub(super) fn task_month(task: &FlowTask) -> Result<chrono::NaiveDate, DraftError> {
    chrono::DateTime::parse_from_rfc3339(&task.started_at)
        .map(|t| t.date_naive())
        .map_err(|_| DraftError("いつの分か読めないため、作れません".into()))
}

/// 名前のステージの ID。1 つでも見つからなければ断る (足りない一覧で合計を出さない)
pub(super) async fn stage_ids(
    hs: &crate::hubspot::HubSpotClient,
    names: &[&str],
) -> Result<Vec<String>, DraftError> {
    let all = source::stages(hs).await?;
    names
        .iter()
        .map(|n| {
            source::stage_id(&all, n).ok_or_else(|| {
                DraftError(format!(
                    "HubSpot の計上に「{n}」というステージが見つからないため、作れません"
                ))
            })
        })
        .collect()
}

impl Drafter for Accounting {
    fn id(&self) -> &'static str {
        "accounting_file"
    }
    fn label(&self) -> &'static str {
        "会計ソフトのファイル"
    }
    fn junctions(&self) -> &'static [&'static str] {
        &[RULE]
    }
    fn settings(&self) -> Vec<&'static SettingSpec> {
        vec![&order_settings::MONEY, &order_settings::ACCOUNTING]
    }
    fn build<'a>(
        &'a self,
        task: &'a FlowTask,
        ctx: &'a DraftCtx,
    ) -> DraftFuture<'a, Result<Vec<FlowDraft>, DraftError>> {
        Box::pin(async move {
            let (cfg, cal) = ctx.flow_rules().await;
            let range = period(&cfg, &cal, task_month(task)?).ok_or_else(|| {
                DraftError("前の回の日を決まりの表から計算できないため、作れません".into())
            })?;
            let hs = ctx.hubspot()?;
            let stages = stage_ids(hs, &STAGES).await?;
            let list = source::entered_done_between(hs, &stages[0], &stages[1], range).await?;
            let now = source::booked_now(hs, &[stages[0].clone(), stages[2].clone()]).await?;
            let read = Read::new(list, now, stages);
            let ids: Vec<String> = (read.list.deals.iter())
                .map(|d| d.deal_id.clone())
                .collect();
            let bills = match receivables::stages(hs).await {
                Ok(Some(s)) => receivables::bills_of(hs, &s, &ids).await.ok(),
                _ => None,
            };
            let settings = order_settings::accounting(ctx);
            Ok(vec![draft(&read, range, &settings, bills.as_ref())?])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    fn deal(id: &str, amount: Option<i64>, entered: &str, stage: &str) -> source::Booked {
        source::Booked {
            deal_id: id.into(),
            company: "株式会社架空".into(),
            plan: "架空プラン".into(),
            amount,
            entered: entered.parse().ok(),
            stage: stage.into(),
        }
    }

    fn rules(extra: &[&str]) -> (FlowConfig, BusinessCalendar) {
        let mut cfg = FlowConfig::default_rules();
        cfg.holidays.extend(extra.iter().map(|h| h.to_string()));
        let (days, yearly) = cfg.holiday_set();
        (cfg, BusinessCalendar::new(days, yearly))
    }

    fn memo_has_no(file: &AccountingFile, text: &str) -> bool {
        let memo = |r: &Vec<String>| file.value(r, "仕訳メモ").unwrap_or_default().to_string();
        file.rows.iter().all(|r| !memo(r).contains(text))
    }

    #[test]
    fn 隣り合う回の期間は抜けも重なりも無い() {
        // 予定日がずれる月 (月末の前に休みが入る) も混ぜる
        for extra in [&[][..], &["2026-11-26", "2026-11-27", "2027-03-29"][..]] {
            let (cfg, cal) = rules(extra);
            let occs: Vec<NaiveDate> = (0..30)
                .map(|i| {
                    cal.before_month_end(2026 + i / 12, 1 + (i % 12) as u32, 3)
                        .unwrap()
                })
                .collect();
            for w in occs.windows(2) {
                let (_, end) = period(&cfg, &cal, w[0]).unwrap();
                let (from, to) = period(&cfg, &cal, w[1]).unwrap();
                assert_eq!(from, w[0]);
                assert_eq!(from, end + Duration::days(1), "{w:?}");
                assert_eq!(to, w[1] - Duration::days(1));
            }
        }
        // 日付そのものも確かめる。11 月の回は 11/25、年末年始の休みがある 12 月の回は 12/23
        let (cfg, cal) = rules(&[]);
        let of = |occ: &str| period(&cfg, &cal, d(occ)).unwrap();
        assert_eq!(of("2026-12-23"), (d("2026-11-25"), d("2026-12-22")));
        assert_eq!(of("2027-01-26"), (d("2026-12-23"), d("2027-01-25")));
        // 11/26・27 が休みなら、11 月の回は 11/20 に早まる (11/23 は祝日)。12 月の回はそこから始まる
        let (cfg, cal) = rules(&["2026-11-26", "2026-11-27"]);
        let nov = cal.before_month_end(2026, 11, 3).unwrap();
        assert!(nov < d("2026-11-25"), "{nov}");
        assert_eq!(period(&cfg, &cal, d("2026-12-23")).unwrap().0, nov);
        // 11/27 に入った取引は、12 月の回だけに入る
        let (cfg, cal) = rules(&[]);
        let hit = ["2026-11-25", "2026-12-23", "2027-01-26"].map(|occ| {
            let (a, b) = period(&cfg, &cal, d(occ)).unwrap();
            (a..=b).contains(&d("2026-11-27"))
        });
        assert_eq!(hit, [false, true, false]);
    }

    #[test]
    fn 前の月の分は計上月つきで入り_残り_次の回_計上待ちは件数を出す() {
        let mut read = Read::new(
            source::BookedList {
                deals: vec![
                    deal("1", Some(110_000), "2026-11-27", "done"),
                    deal("2", Some(220_000), "2026-12-20", "done"),
                    // もう会計ソフトに入れた取引
                    deal("8", Some(880_000), "2026-12-02", "mf"),
                    deal("3", None, "2026-12-20", "done"),
                ],
                truncated: false,
            },
            source::BookedList {
                deals: vec![
                    deal("1", Some(110_000), "2026-11-27", "done"),
                    deal("3", None, "2026-12-20", "done"),
                    deal("4", Some(990_000), "2023-01-10", "done"),
                    deal("5", Some(990_000), "2026-11-24", "done"),
                    deal("6", Some(990_000), "2026-12-23", "done"),
                    deal("7", Some(990_000), "2026-12-01", "waiting"),
                ],
                truncated: false,
            },
            vec!["done".into(), "mf".into(), "waiting".into()],
        );
        let range = (d("2026-11-25"), d("2026-12-22"));
        let out = draft(&read, range, &Default::default(), None).unwrap();
        assert!(
            out.title.contains("2 件") && out.title.contains("363,000"),
            "{}",
            out.title
        );
        let body = out.body_text.as_deref().unwrap();
        assert!(body.contains("・2026-11: 1 件\n・2026-12: 1 件"), "{body}");
        for want in [
            "前の月の分が入っています（2026-11 が 1 件）",
            "取引のうち 1 件は、もう「MF計上済み」",
            "残っている取引が 2 件あります（一番古いのは 2023-01）",
            "2026-12-23 以降に計上した取引が 1 件",
            "「計上待ち」の取引が 1 件",
            "取引 3: 売上額が空",
        ] {
            assert!(
                out.warnings.iter().any(|w| w.contains(want)),
                "{want}: {:?}",
                out.warnings
            );
        }
        assert_eq!(out.files[0].name, "accounting-2026-12-23.csv");
        // 1 件ごとに計上月の欄がある
        let (entries, _) = source::accounting_entries(&read.list.deals);
        let file = accounting_file::build(&entries, &Default::default());
        assert!(memo_has_no(&file, "取引 8"));
        let memo: Vec<_> = file
            .rows
            .iter()
            .map(|r| file.value(r, "仕訳メモ"))
            .collect();
        assert!(memo[0].unwrap().contains("計上月 2026"), "{memo:?}");
        assert_eq!(file.value(&file.rows[0], "取引日"), Some("2026/11/30"));
        assert_eq!(out.audience, FlowAudience::Owner);
        // 読み切れていないファイルは渡さない
        read.list.truncated = true;
        assert!(draft(&read, range, &Default::default(), None)
            .unwrap()
            .files
            .is_empty());
    }

    #[test]
    fn 売上額を税抜とみなすと請求金額の合計と合うかを数える() {
        use crate::flow::receivables::tests::bill;
        let deal = |id: &str, amount: i64| source::Booked {
            company: format!("架空{id}"),
            ..deal(id, Some(amount), "2026-12-01", "done")
        };
        // 1 = 3 回の分割で税抜と合う、2 = 税込と合う、3 = どちらでもない、4 = 請求がまだ無い
        let deals = [
            deal("1", 100_000),
            deal("2", 110_000),
            deal("3", 50_000),
            deal("4", 1),
        ];
        let bills = HashMap::from([
            (
                "1".to_string(),
                vec![bill(36_666), bill(36_666), bill(36_667)],
            ),
            ("2".to_string(), vec![bill(110_000)]),
            ("3".to_string(), vec![bill(70_000)]),
            ("4".to_string(), vec![]),
        ]);
        let c = cross(&deals, &bills, &MoneySettings::default());
        assert_eq!(
            (c.exclusive, c.inclusive, c.none, c.differ.len()),
            (1, 1, 1, 2)
        );
        let t = cross_text(&c, deals.len());
        assert!(t.contains("税抜とみなすと合う: 3 件中 1 件"), "{t}");
        assert!(
            t.contains(
                "架空3: 売上額 50,000 円（税込にすると 55,000 円）・請求金額の合計 70,000 円"
            ),
            "{t}"
        );
    }
}
