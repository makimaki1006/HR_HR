//! 入金の照らし（4-4 の後半）。口座の明細と請求を突き合わせ、合ったもの・決めきれないもの・合わないものを返す。
//!
//! 入力は値の一覧（入金明細と請求）。**ここでは何も読み書きしない・送らない**（照らした結果を人が見るだけ）。
//!
//! ## 決め方
//!
//! 1 つの入金に 1 つの請求が**一意に**決まって、金額も合うときだけ「合った」にする。
//! 決めきれないものは「要確認」（候補つき）で人に渡す。**こちらでは 1 つに決めない。**
//!
//! | 状況 | 結果 |
//! |---|---|
//! | 請求書番号が 1 件だけ一致し、金額も合う | 合った（`InvoiceNumber`） |
//! | 請求先コードと金額が一致する先が 1 件 | 合った（`BillingCodeAndAmount`） |
//! | 名称が法人格と拠点名を除いて同じで、金額が一致する先が 1 件（ほかに合う組が無い） | 合った（`NameAndAmount`） |
//! | 1 回の入金 = 複数の請求の合計（組が 1 通り） | 合った（`CombinedDeposit`） |
//! | 複数の入金 = 1 件の請求（組が 1 通り） | 合った（`SplitDeposit`） |
//! | 金額は合うが名义が違う | 要確認（`NameDiffers`） |
//! | 名称は合うが金額が合わない | 要確認（`AmountDiffers`） |
//! | 手数料の差し引きの可能性 | 要確認（`FeeSuspected`） |
//! | 金額だけ合う（名称の裏付けなし） | 要確認（`AmountOnly`） |
//! | 候補が 2 件以上ある / 組が 2 通り以上ある | 要確認（`MultipleCandidates`） |
//! | 候補なし | 合わない（`NoCandidate`） |
//!
//! ## 仮で決めた所（設定で変えられる）
//!
//! - 名称のしきい値: 一致 0.85 / 候補 0.55
//! - 手数料の差し引きとみなす差額の上限: 1,000 円
//! - 合算・分割で組む最大の件数: 8 件
//! - 分割入金で組むとき、入金日の幅: 30 日
//!
//! ## 参照した入金突合の GAS（読むだけ）との違い
//!
//! - 名称の正規化と類似度の考え方は同じ流れ（法人格を落とす、カナの大小・長音をそろえる、包含・先頭一致・
//!   2 文字組・最長共通部分列）。**値（社名・金額・番号）は写していない。**
//! - GAS は同点候補を「請求日の古い順」で 1 つに決める。ここでは独断で決めない
//!   （同じ強さの候補が 2 件以上・合計が合う組が 2 通り以上は要確認）。
//! - GAS の「請求月が入金月以降の債権は対象外」の絞り込みは入れない（前払いもあるため、候補として見せる）。
//! - GAS の「振込人名が請求書番号だけで、その番号が未登録なら不一致」は入れない（番号は一致の材料にだけ使う）。
//! - 法人格だけ同じ社名は高得点にしない（共通の先頭文字による救済は入れない）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Instant;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

use super::Yen;

/// 入金の明細 1 件（口座の明細。取り方は変えない）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Deposit {
    /// 明細の ID（同じ明細を 2 度見ないための鍵）
    pub id: String,
    pub date: NaiveDate,
    /// 入金額（円）
    pub amount: Yen,
    /// 振込人名
    pub payer_name: String,
    /// 摘要（原文）
    pub memo: String,
    /// 請求先コード（明細にあれば）
    pub billing_code: Option<String>,
    /// 請求書番号（明細にあれば）
    pub invoice_no: Option<String>,
}

/// 請求 1 件（入金待ち）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Receivable {
    pub deal_id: String,
    pub company: String,
    /// 会社名のカナ（あれば。名称の照合に使う）
    pub company_kana: Option<String>,
    /// 請求金額（円）
    pub amount: Yen,
    /// 既に照らした入金（円）
    pub paid: Yen,
    /// 請求書番号（複数は `,` 区切り）
    pub invoice_no: Option<String>,
    /// 請求先コード
    pub billing_code: Option<String>,
    /// 請求月（`YYYY-MM`）
    pub billing_month: Option<String>,
    /// 期日
    pub due_on: Option<NaiveDate>,
    /// 請求書の発行日。これより前の入金は、この請求の支払いとみなさない (分からなければ全部の入金を見る)
    pub issued_on: Option<NaiveDate>,
}

/// 照らしの設定（**仮**の値はすべて設定で変えられる）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MatchSettings {
    /// 名称がこれ以上なら「一致」（仮: 0.85）
    pub name_match_threshold: f64,
    /// 名称がこれ以上なら候補に含める（仮: 0.55）
    pub name_candidate_threshold: f64,
    /// 入金不足がこれ以下なら、手数料の差し引きの可能性として見せる（仮: 1,000 円）
    pub fee_tolerance: Yen,
    /// 合算・分割で組む最大の件数（仮: 8）
    pub max_combination: usize,
    /// 分割入金で組むとき、入金日の幅（日。仮: 30）
    pub split_window_days: i64,
    /// 1 回の探索で集める組の上限（仮: 20）。上限に達したら「2 通り以上」として扱う
    pub max_solutions: usize,
    /// 1 回の探索で試す回数の上限（仮: 200,000）
    pub search_budget: usize,
}

impl Default for MatchSettings {
    fn default() -> Self {
        Self {
            name_match_threshold: 0.85,
            name_candidate_threshold: 0.55,
            fee_tolerance: 1_000,
            max_combination: 8,
            split_window_days: 30,
            max_solutions: 20,
            search_budget: 200_000,
        }
    }
}

/// 照らした結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// 合った（1 つに決まり、金額も合う）
    Matched,
    /// 決めきれない（候補つきで人に渡す）
    Review,
    /// 合わない（候補なし）
    Unmatched,
}

impl Verdict {
    /// 画面に見せる文
    pub fn label(self) -> &'static str {
        match self {
            Verdict::Matched => "合った",
            Verdict::Review => "要確認",
            Verdict::Unmatched => "合わない",
        }
    }
}

/// どう照らしたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    /// 請求書番号が一致
    InvoiceNumber,
    /// 請求先コードと金額が一致
    BillingCodeAndAmount,
    /// 名称と金額が一致
    NameAndAmount,
    /// 1 回の入金で複数の請求をまとめて払った
    CombinedDeposit,
    /// 複数の入金で 1 件の請求を払った
    SplitDeposit,
    /// 金額は合うが名义が違う
    NameDiffers,
    /// 名称は合うが金額が合わない
    AmountDiffers,
    /// 手数料の差し引きの可能性
    FeeSuspected,
    /// 金額だけ合う（名称の裏付けなし）
    AmountOnly,
    /// 候補が複数（組が 2 通り以上を含む）
    MultipleCandidates,
    /// 候補なし
    NoCandidate,
}

impl MatchKind {
    pub fn label(self) -> &'static str {
        match self {
            MatchKind::InvoiceNumber => "請求書番号が一致",
            MatchKind::BillingCodeAndAmount => "請求先コードと金額が一致",
            MatchKind::NameAndAmount => "名称と金額が一致",
            MatchKind::CombinedDeposit => "合算入金（1 回で複数の請求）",
            MatchKind::SplitDeposit => "分割入金（複数回で 1 件の請求）",
            MatchKind::NameDiffers => "金額は合うが名义が違う",
            MatchKind::AmountDiffers => "名称は合うが金額が合わない",
            MatchKind::FeeSuspected => "手数料の差し引きの可能性",
            MatchKind::AmountOnly => "金額だけ合う（名称の裏付けなし）",
            MatchKind::MultipleCandidates => "候補が複数",
            MatchKind::NoCandidate => "候補なし",
        }
    }
}

/// 候補 1 件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub deal_id: String,
    pub company: String,
    /// 未入金の残り（円）
    pub remaining: Yen,
    /// 名称の類似度（0〜1。漢字や数字を落とした形も含む。候補の並び用）
    pub name_score: f64,
    /// 法人格と拠点名を除いて同じ（「合った」の根拠になる）
    #[serde(default)]
    pub name_exact: bool,
    pub amount_matches: bool,
    pub billing_code_matches: bool,
    pub invoice_matches: bool,
    /// 入金 − 残り（負なら不足）
    pub difference: Yen,
    /// 人に見せる短い説明
    pub note: String,
}

impl Candidate {
    /// 名前 (法人格と拠点名を除いて同じ)・請求先コード・請求書番号のどれかで結び付いているか
    fn linked(&self) -> bool {
        self.name_exact || self.billing_code_matches || self.invoice_matches
    }
}

/// 当てた金額。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Allocation {
    pub deal_id: String,
    pub amount: Yen,
}

/// 入金 1 件の結果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchResult {
    pub deposit_id: String,
    pub deposit_amount: Yen,
    pub verdict: Verdict,
    pub kind: MatchKind,
    /// 合った請求（合算・分割のときは複数）
    pub deal_ids: Vec<String>,
    /// 分割のとき、組んだ入金（自分を含む）
    pub group_deposit_ids: Vec<String>,
    /// どの請求にいくら当てたか（合ったときだけ）
    pub allocations: Vec<Allocation>,
    /// 候補（要確認のときの材料）
    pub candidates: Vec<Candidate>,
    /// 入金 − 請求（負なら不足。合ったときは 0）
    pub difference: Yen,
    /// 人に見せる文
    pub notes: Vec<String>,
}

/// まだ入金が残っている請求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unpaid {
    pub deal_id: String,
    pub company: String,
    pub invoice_no: Option<String>,
    pub billing_month: Option<String>,
    pub due_on: Option<NaiveDate>,
    /// 請求金額
    pub amount: Yen,
    /// 入金済み（最初から分かっていた分 + 今回の照らしで合った分）
    pub paid: Yen,
    /// 未入金
    pub remaining: Yen,
    /// **入金の候補がある**（要確認の入金で、この請求が候補に入っているもの）。
    /// 入金があるのに「払っていない」と催促しないための印
    #[serde(default)]
    pub pending_deposit_ids: Vec<String>,
}

/// 入金側の状態（未入金の知らせに渡す）。
///
/// 「入金が無いと言い切れるときだけ催促の文面を作る」ために、照らしの結果からこれを作って渡す。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DepositState {
    /// 明細をいつまで読めたか（明細の最終日）。期日より後まで読めていない間は催促の文面を作らない
    pub read_until: Option<NaiveDate>,
    /// 要確認の入金で候補になっている請求（取引 ID → 入金 ID）
    pub pending: BTreeMap<String, Vec<String>>,
    /// どの請求にも当たらない入金（残っている間は、どの請求にも催促の文面を作らない）
    pub unmatched_deposit_ids: Vec<String>,
}

/// 照らしの結果の全体。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MatchReport {
    /// 入金 1 件ごとの結果（日付順）
    pub results: Vec<MatchResult>,
    /// まだ入金が残っている請求
    pub unpaid: Vec<Unpaid>,
    /// 読んだ明細の最終日（渡された入金の中で一番新しい日）
    pub last_deposit_date: Option<NaiveDate>,
    /// 全体についての注記（探索の上限に達した等）
    pub notes: Vec<String>,
}

impl MatchReport {
    pub fn count(&self, verdict: Verdict) -> usize {
        self.results.iter().filter(|r| r.verdict == verdict).count()
    }

    /// 未入金の知らせに渡す入金側の状態を作る。
    ///
    /// `read_until` は「明細をいつまで読めたか」。読み取り側が分かる値を渡す
    /// （渡された入金の一番新しい日は `last_deposit_date` に入れてある）。
    pub fn deposit_state(&self, read_until: Option<NaiveDate>) -> DepositState {
        let mut pending: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut unmatched: Vec<String> = Vec::new();
        let add = |m: &mut BTreeMap<String, Vec<String>>, deal: &str, deposit: &str| {
            let v = m.entry(deal.to_string()).or_default();
            if !v.iter().any(|x| x == deposit) {
                v.push(deposit.to_string());
            }
        };
        for u in &self.unpaid {
            for id in &u.pending_deposit_ids {
                add(&mut pending, &u.deal_id, id);
            }
        }
        for res in &self.results {
            // 出金など 0 円以下の行は入金ではない（これで全部の催促が止まらないように）
            if res.deposit_amount <= 0 {
                continue;
            }
            match res.verdict {
                Verdict::Matched => {}
                Verdict::Review => {
                    // 名前・請求先コード・請求書番号のどれでも結び付かない入金 (金額がたまたま合う・名前が少し似ているだけ) は、
                    // 候補に出ていない会社の入金かもしれないので、「当たらない入金」にも数える
                    if !res.candidates.iter().any(Candidate::linked) {
                        unmatched.push(res.deposit_id.clone());
                    }
                    for c in &res.candidates {
                        add(&mut pending, &c.deal_id, &res.deposit_id);
                    }
                }
                Verdict::Unmatched => unmatched.push(res.deposit_id.clone()),
            }
        }
        DepositState {
            read_until: read_until.or(self.last_deposit_date),
            pending,
            unmatched_deposit_ids: unmatched,
        }
    }
}

// ---------------------------------------------------------------------------
// 照らし
// ---------------------------------------------------------------------------

/// 照合に使う請求 1 件（未入金が残っているものだけ）
struct Rec<'a> {
    src: &'a Receivable,
    /// 照合に使う名前の番号 (名前が同じ請求は同じ番号)
    name: usize,
    /// 「合った」の根拠に使う形（法人格と拠点名だけ外した形。漢字・数字は残す）
    exact: BTreeSet<String>,
    inv: BTreeSet<String>,
    code: Option<String>,
    remaining: Yen,
}

/// 照合に使う入金 1 件
struct Dep<'a> {
    src: &'a Deposit,
    keys: Vec<Key>,
    exact: BTreeSet<String>,
    inv: BTreeSet<String>,
    code: Option<String>,
}

/// 入金と請求の組 1 つ（候補）
struct Cand {
    rec: usize,
    /// 候補を挙げるための名称の類似度（0〜1。漢字や数字を落とした形も含む）
    name: f64,
    /// 法人格と拠点名を除いて同じ（これと金額が合うときだけ「合った」にする）
    exact: bool,
    amount_ok: bool,
    code_ok: bool,
    inv_ok: bool,
    /// 入金 − 残り（負なら不足）
    diff: Yen,
}

impl Cand {
    /// 候補の並び（強い順）。番号 > コード > 金額と名称
    fn score(&self) -> f64 {
        let inv = if self.inv_ok { 100.0 } else { 0.0 };
        let code = if self.code_ok { 10.0 } else { 0.0 };
        let amount = if self.amount_ok { 1.0 } else { 0.0 };
        inv + code + (amount + self.name).min(2.0)
    }
}

/// 計算をやめる時刻 (無ければ終わるまで続ける)
#[derive(Clone, Copy)]
struct Until(Option<Instant>);

impl Until {
    fn over(self) -> bool {
        self.0.is_some_and(|t| Instant::now() >= t)
    }
    /// 探索の途中で、ときどきだけ時計を見る
    fn over_at(self, budget: usize) -> bool {
        budget.is_multiple_of(4096) && self.over()
    }
}

/// 入金と請求を照らす (時間の上限なし)。
pub fn match_deposits(
    deposits: &[Deposit],
    receivables: &[Receivable],
    settings: &MatchSettings,
) -> MatchReport {
    match_until(deposits, receivables, settings, Until(None)).expect("上限が無いので必ず終わる")
}

/// 入金と請求を照らす。`until` を過ぎたら計算をやめて None (途中の結果は返さない)
pub fn match_deposits_until(
    deposits: &[Deposit],
    receivables: &[Receivable],
    settings: &MatchSettings,
    until: Instant,
) -> Option<MatchReport> {
    match_until(deposits, receivables, settings, Until(Some(until)))
}

fn match_until(
    deposits: &[Deposit],
    receivables: &[Receivable],
    settings: &MatchSettings,
    until: Until,
) -> Option<MatchReport> {
    let mut notes: Vec<String> = Vec::new();
    let th_match = settings.name_match_threshold.clamp(0.0, 1.0);
    let th_candidate = settings.name_candidate_threshold.clamp(0.0, 1.0);
    if th_candidate > th_match {
        notes.push(
            "候補のしきい値が一致のしきい値より大きいです。設定を見直してください".to_string(),
        );
    }
    let max_combination = settings.max_combination.clamp(2, 12);
    let max_solutions = settings.max_solutions.max(1);
    let mut exhausted_any = false;

    // 請求の準備（未入金が残っているものだけ）
    let mut names = Names::default();
    let mut recs: Vec<Rec> = receivables
        .iter()
        .filter(|r| r.amount - r.paid > 0)
        .map(|r| {
            let mut exact = exact_keys(&r.company);
            if let Some(k) = &r.company_kana {
                exact.extend(exact_keys(k));
            }
            Rec {
                src: r,
                name: names.add(r),
                exact,
                inv: invoice_list(r.invoice_no.as_deref().unwrap_or("")),
                code: clean_opt(r.billing_code.as_deref()),
                remaining: r.amount - r.paid,
            }
        })
        .collect();

    // 入金の準備（日付順）
    let mut order: Vec<usize> = (0..deposits.len()).collect();
    order.sort_by(|&a, &b| {
        deposits[a]
            .date
            .cmp(&deposits[b].date)
            .then_with(|| deposits[a].id.cmp(&deposits[b].id))
    });
    let deps: Vec<Dep> = order
        .iter()
        .map(|&i| {
            let d = &deposits[i];
            let mut keys = name_keys(&d.payer_name);
            keys.extend(name_keys(&payer_from_memo(&d.memo)));
            keys.extend(name_keys(&d.memo));
            let mut exact = exact_keys(&d.payer_name);
            exact.extend(exact_keys(&payer_from_memo(&d.memo)));
            let mut inv = extract_invoice_tokens(&d.memo);
            inv.extend(extract_invoice_tokens(&d.payer_name));
            if let Some(n) = &d.invoice_no {
                inv.extend(invoice_list(n));
            }
            Dep {
                src: d,
                keys: Key::list(&dedup(keys)),
                exact,
                inv,
                code: clean_opt(d.billing_code.as_deref()),
            }
        })
        .collect();
    let last_deposit_date = deps.iter().map(|d| d.src.date).max();

    let mut results: Vec<MatchResult> = Vec::with_capacity(deps.len());
    // 入金ごとの、候補に挙げるほど似た名前か (請求の名前の番号で引く)。類似度そのものは大きいので残さない
    let mut near: Vec<Vec<bool>> = Vec::with_capacity(deps.len());

    for dep in &deps {
        if until.over() {
            return None;
        }
        let scores = names.similarity(&dep.keys);
        let cands = cands_of(dep, &recs, &scores, th_candidate);
        near.push(scores.iter().map(|s| *s >= th_candidate).collect());
        let mut result = MatchResult {
            deposit_id: dep.src.id.clone(),
            deposit_amount: dep.src.amount,
            verdict: Verdict::Unmatched,
            kind: MatchKind::NoCandidate,
            deal_ids: Vec::new(),
            group_deposit_ids: Vec::new(),
            allocations: Vec::new(),
            candidates: Vec::new(),
            difference: 0,
            notes: Vec::new(),
        };
        if dep.src.amount <= 0 {
            result.notes.push("入金額が 0 以下です".to_string());
            results.push(result);
            continue;
        }

        let inv_hits: Vec<&Cand> = cands.iter().filter(|c| c.inv_ok).collect();
        let code_hits: Vec<&Cand> = cands.iter().filter(|c| c.code_ok && c.amount_ok).collect();
        // 「合った」にできるのは、法人格と拠点名を除いて同じときだけ（漢字や数字を落とした形は候補にだけ使う）
        let name_hits: Vec<&Cand> = cands.iter().filter(|c| c.exact && c.amount_ok).collect();

        // 同じ強さの候補が 2 件以上あるときは、組を探す前に「候補が複数」とする
        let ties = inv_hits.len() > 1 || code_hits.len() > 1 || name_hits.len() > 1;
        let single: Option<(MatchKind, usize)> = if inv_hits.len() == 1 {
            Some((MatchKind::InvoiceNumber, inv_hits[0].rec))
        } else if ties {
            None
        } else if code_hits.len() == 1 {
            Some((MatchKind::BillingCodeAndAmount, code_hits[0].rec))
        } else if name_hits.len() == 1 {
            Some((MatchKind::NameAndAmount, name_hits[0].rec))
        } else {
            None
        };

        // 合算入金（1 回の入金 = 複数の請求の合計）。
        // 1 件で合うときでも、ほかに合計が合う組が無いか確かめる（1 件とも合算とも読めるなら人に渡す）
        let pool: Vec<(usize, Yen)> = cands
            .iter()
            .filter(|c| (c.exact || c.code_ok || c.inv_ok) && c.diff >= 0)
            .map(|c| (c.rec, recs[c.rec].remaining))
            .collect();
        let mut solutions: Vec<Vec<usize>> = Vec::new();
        let mut combined_exhausted = false;
        if pool.len() >= 2 {
            let mut budget = settings.search_budget;
            find_subsets(
                &pool,
                dep.src.amount,
                max_combination,
                max_solutions,
                &mut budget,
                &mut combined_exhausted,
                &mut solutions,
                until,
            );
        }
        exhausted_any |= combined_exhausted;

        if ties {
            result.verdict = Verdict::Review;
            result.kind = MatchKind::MultipleCandidates;
            result.candidates = candidates_of(&cands, &recs);
            result.notes.push(format!(
                "同じ強さの候補が複数あります（番号 {} 件・コードと金額 {} 件・名称と金額 {} 件）。1 つには決めません",
                inv_hits.len(),
                code_hits.len(),
                name_hits.len()
            ));
        } else if let Some((kind, ri)) = single {
            let c = cands.iter().find(|c| c.rec == ri).expect("候補にある");
            // 番号・コードが指す先と、**別の会社**の請求が名称で一致していないか
            // （同じ会社のもう 1 件は矛盾ではない。2 か月分残る会社が毎回人に回らないように）
            let contradict = match kind {
                MatchKind::InvoiceNumber => cands.iter().any(|x| {
                    x.rec != ri
                        && (x.exact || x.name >= th_match)
                        && !same_company(&recs[x.rec].exact, &recs[ri].exact)
                }),
                MatchKind::BillingCodeAndAmount => cands.iter().any(|x| {
                    x.rec != ri
                        && x.exact
                        && x.amount_ok
                        && !same_company(&recs[x.rec].exact, &recs[ri].exact)
                }),
                _ => false,
            };
            // 請求書番号が指す請求と金額が合うなら、ほかの組では迷わない（番号が決め手）
            let by_number = kind == MatchKind::InvoiceNumber && c.amount_ok;
            if !by_number && (!solutions.is_empty() || combined_exhausted) {
                result.verdict = Verdict::Review;
                result.kind = MatchKind::MultipleCandidates;
                result.candidates = candidates_of(&cands, &recs);
                result.difference = c.diff;
                for (i, g) in solutions.iter().enumerate().take(5) {
                    result.notes.push(format!(
                        "組 {}: {}",
                        i + 1,
                        g.iter()
                            .map(|&x| recs[x].src.deal_id.as_str())
                            .collect::<Vec<_>>()
                            .join(" + ")
                    ));
                }
                if combined_exhausted {
                    result.notes.push(
                        "1 件で合いますが、合計が合う組を探索の上限までで確かめ切れませんでした。1 つには決めません"
                            .to_string(),
                    );
                } else {
                    result.notes.push(format!(
                        "{}で 1 件でも合い、合計が合う組（{} 通り）もあります。1 つには決めません",
                        kind.label(),
                        solutions.len()
                    ));
                }
            } else if contradict {
                result.verdict = Verdict::Review;
                result.kind = MatchKind::MultipleCandidates;
                result.candidates = candidates_of(&cands, &recs);
                result.difference = c.diff;
                result.notes.push(format!(
                    "{}で指す先と、名称が一致する別の会社の請求があります。どちらが正しいか確かめてください",
                    kind.label()
                ));
            } else if !c.amount_ok {
                result.verdict = Verdict::Review;
                result.kind = if fee_like(c.diff, settings.fee_tolerance) {
                    MatchKind::FeeSuspected
                } else {
                    MatchKind::AmountDiffers
                };
                result.candidates = candidates_of(&cands, &recs);
                result.difference = c.diff;
                result.notes.push(format!(
                    "{}ですが、金額が違います（差額 {} 円）",
                    kind.label(),
                    c.diff
                ));
            } else {
                result.verdict = Verdict::Matched;
                result.kind = kind;
                result.deal_ids = vec![recs[ri].src.deal_id.clone()];
                result.allocations = vec![Allocation {
                    deal_id: recs[ri].src.deal_id.clone(),
                    amount: dep.src.amount,
                }];
                recs[ri].remaining -= dep.src.amount;
            }
        } else if solutions.len() == 1 && !combined_exhausted {
            let group = &solutions[0];
            result.verdict = Verdict::Matched;
            result.kind = MatchKind::CombinedDeposit;
            for &ri in group {
                let amount = recs[ri].remaining;
                result.deal_ids.push(recs[ri].src.deal_id.clone());
                result.allocations.push(Allocation {
                    deal_id: recs[ri].src.deal_id.clone(),
                    amount,
                });
                recs[ri].remaining -= amount;
            }
            result.notes.push(format!(
                "1 回の入金（{} 円）を {} 件の請求の合計に合わせました",
                dep.src.amount,
                group.len()
            ));
        } else if !solutions.is_empty() || combined_exhausted {
            result.verdict = Verdict::Review;
            result.kind = MatchKind::MultipleCandidates;
            result.candidates = candidates_of(&cands, &recs);
            for (i, g) in solutions.iter().enumerate().take(5) {
                result.notes.push(format!(
                    "組 {}: {}",
                    i + 1,
                    g.iter()
                        .map(|&x| recs[x].src.deal_id.as_str())
                        .collect::<Vec<_>>()
                        .join(" + ")
                ));
            }
            if combined_exhausted {
                result.notes.push(
                    "合計が合う組を探索の上限までで確かめ切れませんでした。1 つには決めません"
                        .to_string(),
                );
            } else {
                result.notes.push(format!(
                    "合計が合う組が {} 通りあります。1 つには決めません",
                    solutions.len()
                ));
            }
        } else if cands.is_empty() {
            result.verdict = Verdict::Unmatched;
            result.kind = MatchKind::NoCandidate;
            result.notes.push("候補がありません".to_string());
        } else if cands.len() == 1 {
            let c = &cands[0];
            result.verdict = Verdict::Review;
            result.kind = if c.amount_ok && c.name >= th_candidate {
                MatchKind::NameDiffers
            } else if c.amount_ok {
                MatchKind::AmountOnly
            } else if (c.exact || c.name >= th_match) && fee_like(c.diff, settings.fee_tolerance) {
                MatchKind::FeeSuspected
            } else {
                MatchKind::AmountDiffers
            };
            result.candidates = candidates_of(&cands, &recs);
            result.difference = c.diff;
        } else {
            result.verdict = Verdict::Review;
            result.kind = MatchKind::MultipleCandidates;
            result.candidates = candidates_of(&cands, &recs);
            result.notes.push(format!(
                "候補が {} 件あります。1 つには決めません",
                cands.len()
            ));
        }
        results.push(result);
    }

    // 分割入金（複数の入金 = 1 件の請求）
    // 1 件ずつでは決まらなかった入金のうち、法人格と拠点名を除いて同じ会社のものを組んで、請求の残額に合わせる
    let mut proposals: BTreeMap<usize, Vec<Vec<usize>>> = BTreeMap::new();
    let mut exhausted_recs: BTreeSet<usize> = BTreeSet::new();
    for (ri, r) in recs.iter().enumerate() {
        if r.remaining <= 0 {
            continue;
        }
        if until.over() {
            return None;
        }
        let mut pool: Vec<(usize, Yen)> = Vec::new();
        for (di, dep) in deps.iter().enumerate() {
            if results[di].verdict == Verdict::Matched
                || dep.src.amount <= 0
                || dep.src.amount > r.remaining
            {
                continue;
            }
            if !same_company(&dep.exact, &r.exact) {
                continue;
            }
            pool.push((di, dep.src.amount));
        }
        if pool.len() < 2 {
            continue;
        }
        let mut budget = settings.search_budget;
        let mut exhausted = false;
        let mut solutions: Vec<Vec<usize>> = Vec::new();
        find_subsets(
            &pool,
            r.remaining,
            max_combination,
            max_solutions,
            &mut budget,
            &mut exhausted,
            &mut solutions,
            until,
        );
        exhausted_any |= exhausted;
        if exhausted {
            // 探索が上限で止まったら、見つかった組が 1 つでも「合った」にしない
            exhausted_recs.insert(ri);
        }
        // 入金日の幅で絞る
        solutions.retain(|sol| {
            let dates: Vec<NaiveDate> = sol.iter().map(|&di| deps[di].src.date).collect();
            match (dates.iter().min(), dates.iter().max()) {
                (Some(lo), Some(hi)) => (*hi - *lo).num_days() <= settings.split_window_days,
                _ => false,
            }
        });
        if !solutions.is_empty() {
            proposals.insert(ri, solutions);
        }
    }
    if !proposals.is_empty() {
        // 同じ入金が複数の組に入っていたら、どちらとも決めない
        let mut claims: BTreeMap<usize, usize> = BTreeMap::new();
        for sols in proposals.values() {
            for sol in sols {
                for &di in sol {
                    *claims.entry(di).or_insert(0) += 1;
                }
            }
        }
        let mut ambiguous: BTreeSet<usize> = BTreeSet::new();
        for (ri, sols) in &proposals {
            let unique = sols.len() == 1
                && !exhausted_recs.contains(ri)
                && sols[0]
                    .iter()
                    .all(|di| claims.get(di).copied().unwrap_or(0) == 1)
                // 組の入金が、ほかの請求の支払いとも読めるなら決めない
                && !fits_elsewhere(&sols[0], *ri, &deps, &recs, max_combination, settings, until);
            if !unique {
                for sol in sols {
                    for &di in sol {
                        ambiguous.insert(di);
                    }
                }
                continue;
            }
            let sol = &sols[0];
            let total: Yen = sol.iter().map(|&di| deps[di].src.amount).sum();
            for &di in sol {
                let res = &mut results[di];
                res.verdict = Verdict::Matched;
                res.kind = MatchKind::SplitDeposit;
                res.deal_ids = vec![recs[*ri].src.deal_id.clone()];
                res.group_deposit_ids = sol.iter().map(|&x| deps[x].src.id.clone()).collect();
                res.allocations = vec![Allocation {
                    deal_id: recs[*ri].src.deal_id.clone(),
                    amount: deps[di].src.amount,
                }];
                res.candidates.clear();
                res.difference = 0;
                res.notes.clear();
                res.notes.push(format!(
                    "{} 件の入金（合計 {} 円）で 1 件の請求の残額に合わせました",
                    sol.len(),
                    total
                ));
            }
            recs[*ri].remaining -= total;
        }
        for di in ambiguous {
            let res = &mut results[di];
            if res.verdict == Verdict::Matched {
                continue;
            }
            res.verdict = Verdict::Review;
            res.kind = MatchKind::MultipleCandidates;
            res.notes.push(
                "分割入金として合計が合いますが、ほかの組・ほかの請求の支払いとも読めるか、探索の上限で確かめ切れませんでした。1 つには決めません"
                    .to_string(),
            );
        }
    }

    if exhausted_any {
        notes.push(
            "組み合わせの探索が上限に達しました。組を全部は調べていません（設定の search_budget / max_solutions）"
                .to_string(),
        );
    }

    // 要確認の入金で候補になっている請求に印を付ける（入金があるのに「払っていない」と催促しないため）
    let mut pending: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for res in &results {
        if res.verdict != Verdict::Review {
            continue;
        }
        for c in &res.candidates {
            let v = pending.entry(c.deal_id.clone()).or_default();
            if !v.contains(&res.deposit_id) {
                v.push(res.deposit_id.clone());
            }
        }
    }

    // まだ決まっていない入金 (要確認・合わない)
    let floating: Vec<bool> = (results.iter())
        .map(|r| r.verdict != Verdict::Matched && r.deposit_amount > 0)
        .collect();
    let floating_ids = || (0..floating.len()).filter(|&i| floating[i]);
    let same = SameCompany::new(&recs);
    // どの請求の会社の名義でもない入金
    let stranger: Vec<bool> = (deps.iter())
        .map(|d| same.of(&d.exact).is_empty())
        .collect();
    let mut groups = OtherCompanies::new(&floating, &results, &recs, &same, settings, until);
    // 催促してよいのは「どう割り当てても払われていない」と言える請求だけ。
    // ほかの請求に割り当てた分も含めて、この会社かもしれない入金を集め、足し合わせがこの請求の額になるか見る
    for (ri, r) in recs.iter().enumerate().filter(|(_, r)| r.remaining > 0) {
        if until.over() {
            return None;
        }
        let readable = readable(r);
        // ほかの会社の名義とはっきり同じ入金だけを外す (名義を照らせないときは外さない)
        let may_be_from =
            |i: usize, d: &Dep| !readable || stranger[i] || near[i][r.name] || linked(d, r);
        let pool: Vec<(usize, Yen)> = deps
            .iter()
            .enumerate()
            .filter(|(_, d)| d.src.amount > 0)
            .filter(|(_, d)| r.src.issued_on.is_none_or(|on| d.src.date >= on))
            .filter(|(i, d)| floating[*i] || may_be_from(*i, d))
            .map(|(i, d)| (i, d.src.amount))
            .collect();
        let mut ids: Vec<usize> = Vec::new();
        if !readable {
            // 振込の名義 (カナ) と照らせない会社は、決まっていない入金のどれもこの会社の支払いかもしれない
            ids.extend(floating_ids());
        }
        // 同じ会社の請求 (自分を含む)。ほかの請求とまとめて払ったかもしれない
        let mine = same.of(&r.exact);
        let others: Vec<Yen> = (mine.iter())
            .filter(|i| **i != ri)
            .map(|&i| recs[i].src.amount - recs[i].src.paid)
            .collect();
        match could_pay(
            r.src.amount - r.src.paid,
            &pool,
            &others,
            settings.fee_tolerance,
            settings.search_budget,
            until,
        ) {
            CouldPay::No => {}
            CouldPay::Yes(found) => ids.extend(found),
            CouldPay::TooMany => {
                notes.push(format!(
                    "取引 {}: 入金の組み合わせが多く、払われていないと言い切れませんでした",
                    r.src.deal_id
                ));
                ids.extend(pool.iter().take(5).map(|(i, _)| *i));
            }
        }
        ids.extend(groups.paid_with(r.src.amount - r.src.paid, &pool, &others, &mine));
        ids.sort_unstable();
        ids.dedup();
        for i in ids {
            let id = &results[i].deposit_id;
            let v = pending.entry(r.src.deal_id.clone()).or_default();
            if !v.contains(id) {
                v.push(id.clone());
            }
        }
    }

    let mut unpaid: Vec<Unpaid> = recs
        .iter()
        .filter(|r| r.remaining > 0)
        .map(|r| Unpaid {
            deal_id: r.src.deal_id.clone(),
            company: r.src.company.clone(),
            invoice_no: r.src.invoice_no.clone(),
            billing_month: r.src.billing_month.clone(),
            due_on: r.src.due_on,
            amount: r.src.amount,
            paid: r.src.amount - r.remaining,
            remaining: r.remaining,
            pending_deposit_ids: pending.get(&r.src.deal_id).cloned().unwrap_or_default(),
        })
        .collect();
    unpaid.sort_by(|a, b| a.deal_id.cmp(&b.deal_id));

    // 探索が時間で止まっていたら、途中の答えを返さない
    (!until.over()).then_some(MatchReport {
        results,
        unpaid,
        last_deposit_date,
        notes,
    })
}

/// 振込の名義 (カナ) と照らせる名前か。漢字・ひらがな・英字だけの会社はカナが要る
fn readable(r: &Rec) -> bool {
    r.exact
        .iter()
        .any(|k| k.chars().all(|c| ('\u{30A1}'..='\u{30FC}').contains(&c)))
}

/// 「同じ会社」の請求を、全部を比べずに引く表
struct SameCompany<'a>(HashMap<&'a str, Vec<usize>>);

impl<'a> SameCompany<'a> {
    fn new(recs: &'a [Rec]) -> Self {
        let mut by_key: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, r) in recs.iter().enumerate() {
            for k in &r.exact {
                by_key.entry(k).or_default().push(i);
            }
        }
        Self(by_key)
    }
    /// [`same_company`] が成り立つ請求 (番号の小さい順)
    fn of(&self, exact: &BTreeSet<String>) -> Vec<usize> {
        let hits = exact.iter().filter_map(|k| self.0.get(k.as_str()));
        let mut out: Vec<usize> = hits.flatten().copied().collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// ほかの会社の名義で、その会社の請求とまとめて払われたかもしれない入金 (親会社・グループ会社の一括払い)。
/// 名義の会社の候補がある、まだ決まっていない入金だけを見る
struct OtherCompanies<'a> {
    /// 入金ごとの、候補の会社の請求 (番号の小さい順)。請求ごとに作り直すと件数の 3 乗の手間になるので、先に 1 回だけ作る
    related: Vec<Vec<usize>>,
    floating: &'a [bool],
    /// 請求ごとの額
    owed: Vec<Yen>,
    /// (入金, 候補から外す請求) → 候補の会社の請求の一番小さい額と、それだけで入金を説明できるか (見ていなければ None)
    seen: HashMap<(usize, Vec<usize>), (Option<Yen>, Option<bool>)>,
    settings: &'a MatchSettings,
    until: Until,
}

impl<'a> OtherCompanies<'a> {
    fn new(
        floating: &'a [bool],
        results: &[MatchResult],
        recs: &[Rec],
        same: &SameCompany,
        settings: &'a MatchSettings,
        until: Until,
    ) -> Self {
        let mut by_deal: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, r) in recs.iter().enumerate() {
            by_deal.entry(&r.src.deal_id).or_default().push(i);
        }
        let related = (results.iter().zip(floating))
            .map(|(res, floating)| {
                if !floating {
                    return vec![];
                }
                let of = (res.candidates.iter())
                    .filter_map(|c| by_deal.get(c.deal_id.as_str()))
                    .flatten();
                let mut out: Vec<usize> = of.flat_map(|&k| same.of(&recs[k].exact)).collect();
                out.sort_unstable();
                out.dedup();
                out
            })
            .collect();
        Self {
            related,
            floating,
            owed: (recs.iter().map(|r| r.src.amount - r.src.paid)).collect(),
            seen: HashMap::new(),
            settings,
            until,
        }
    }

    /// `target` はこの請求の額、`mine` はこの請求と同じ会社の請求 (候補の会社から外す)
    fn paid_with(
        &mut self,
        target: Yen,
        pool: &[(usize, Yen)],
        others: &[Yen],
        mine: &[usize],
    ) -> Vec<usize> {
        let fee = self.settings.fee_tolerance.max(0);
        let budget = self.settings.search_budget;
        let floats: Vec<(usize, Yen)> = (pool.iter().copied())
            .filter(|(i, _)| self.floating[*i])
            .collect();
        let mut ids = Vec::new();
        // 足し合わせると、この請求と候補の会社の請求の合計になる
        let mut theirs = vec![false; self.owed.len()];
        for (i, _) in &floats {
            for &o in &self.related[*i] {
                theirs[o] = true;
            }
        }
        for &o in mine {
            theirs[o] = false;
        }
        if theirs.contains(&true) {
            let room =
                floats.iter().map(|(_, a)| a).sum::<Yen>() + fee * floats.len() as Yen - target;
            let mut with = others.to_vec();
            with.extend((self.owed.iter().zip(&theirs)).filter_map(|(a, t)| t.then_some(*a)));
            // 足すだけで入金を超える請求は、一緒には払えない
            with.retain(|o| *o <= room);
            match could_pay(target, &floats, &with, fee, budget, self.until) {
                CouldPay::No => {}
                CouldPay::Yes(found) => ids.extend(found),
                CouldPay::TooMany => ids.extend(floats.iter().take(5).map(|(i, _)| *i)),
            }
        }
        // 候補の会社の請求だけでは説明できない余りがあり、その中にこの請求が入る (3 社分をまとめたときなど)
        for &(i, amount) in &floats {
            let related = &self.related[i];
            let out: Vec<usize> = (mine.iter().copied())
                .filter(|o| related.binary_search(o).is_ok())
                .collect();
            let owed = |out: &[usize]| -> Vec<Yen> {
                let left = related.iter().filter(|o| !out.contains(o));
                left.map(|&o| self.owed[o]).collect()
            };
            let (least, explained) = (self.seen.entry((i, out.clone())))
                .or_insert_with(|| (owed(&out).into_iter().min(), None));
            if least.is_none_or(|least| target + least > amount + fee) {
                continue;
            }
            let until = self.until;
            if !*explained.get_or_insert_with(|| explains(amount, &owed(&out), fee, budget, until))
            {
                ids.push(i);
            }
        }
        ids
    }
}

/// 請求のどれか、または足し合わせが、入金 1 件の額になるか (探索の上限までで見つからなければ「ならない」)
fn explains(amount: Yen, owed: &[Yen], fee: Yen, budget: usize, until: Until) -> bool {
    (0..owed.len()).any(|k| {
        let one = [(0, amount)];
        !until.over()
            && matches!(
                could_pay(owed[k], &one, &owed[k + 1..], fee, budget, until),
                CouldPay::Yes(_)
            )
    })
}

/// 入金の足し合わせが請求の額になるか
enum CouldPay {
    No,
    /// 足すと額が合う入金
    Yes(Vec<usize>),
    /// 組み合わせが多すぎて数えきれない
    TooMany,
}

/// `deposits` のどれか、または足し合わせが、`target` か「`target` + 同じ会社のほかの請求 (`others`) のどれか」になるか。
/// 入金 1 件につき `fee` 円までの差 (振込手数料) を許す
fn could_pay(
    target: Yen,
    deposits: &[(usize, Yen)],
    others: &[Yen],
    fee: Yen,
    budget: usize,
    until: Until,
) -> CouldPay {
    struct Search<'a> {
        items: &'a [(usize, Yen)],
        /// `items[i..]` の合計
        rest: Vec<Yen>,
        fee: Yen,
        budget: usize,
        picked: Vec<usize>,
        until: Until,
    }
    impl Search<'_> {
        /// `items[i..]` から選んで、残り `left` を 0 (手数料の差を含む) にできるか。数えきれなければ Err
        fn deposits(&mut self, i: usize, left: Yen) -> Result<bool, ()> {
            self.budget = self.budget.checked_sub(1).ok_or(())?;
            if self.until.over_at(self.budget) {
                return Err(());
            }
            let n = self.picked.len() as Yen;
            if n > 0 && left.abs() <= self.fee * n {
                return Ok(true);
            }
            let more = (self.items.len() - i) as Yen;
            // これ以上足しても届かない・引き過ぎている
            if left > self.rest[i] + self.fee * (n + more) || left < -self.fee * (n + more) {
                return Ok(false);
            }
            for k in i..self.items.len() {
                self.picked.push(self.items[k].0);
                if self.deposits(k + 1, left - self.items[k].1)? {
                    return Ok(true);
                }
                self.picked.pop();
            }
            Ok(false)
        }
        /// ほかの請求をどれだけ一緒に払ったかを全部試す
        fn invoices(&mut self, others: &[Yen], target: Yen) -> Result<bool, ()> {
            if target > self.rest[0] + self.fee * self.items.len() as Yen {
                // 入金の全部でも届かない。請求を足しても増えるだけなので、残りの 2^n 通りは
                // 試さず、試したときと同じ回数だけ引く (上限に達するかどうかも変えない)
                let all = 1usize.checked_shl(others.len() as u32).ok_or(())?;
                self.budget = self.budget.checked_sub(all).ok_or(())?;
                return Ok(false);
            }
            if self.deposits(0, target)? {
                return Ok(true);
            }
            for (k, o) in others.iter().enumerate() {
                if self.invoices(&others[k + 1..], target + o)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
    let mut items = deposits.to_vec();
    items.sort_by_key(|(_, a)| std::cmp::Reverse(*a));
    let mut rest = vec![0; items.len() + 1];
    for i in (0..items.len()).rev() {
        rest[i] = rest[i + 1] + items[i].1;
    }
    let mut s = Search {
        items: &items,
        rest,
        fee: fee.max(0),
        budget,
        picked: Vec::new(),
        until,
    };
    match s.invoices(others, target) {
        Ok(true) => CouldPay::Yes(s.picked),
        Ok(false) => CouldPay::No,
        Err(()) => CouldPay::TooMany,
    }
}

/// 名前・請求先コード・請求書番号のどれかで結び付くか
fn linked(dep: &Dep, r: &Rec) -> bool {
    same_company(&dep.exact, &r.exact)
        || (dep.code.is_some() && dep.code == r.code)
        || !dep.inv.is_disjoint(&r.inv)
}

/// 2 件以上で合計が `target` になる組と、探索が上限で止まったか
fn subsets(
    items: &[(usize, Yen)],
    target: Yen,
    max_len: usize,
    settings: &MatchSettings,
    until: Until,
) -> (Vec<Vec<usize>>, bool) {
    let (mut out, mut exhausted) = (Vec::new(), false);
    if items.len() >= 2 {
        let mut budget = settings.search_budget;
        find_subsets(
            items,
            target,
            max_len,
            settings.max_solutions.max(1),
            &mut budget,
            &mut exhausted,
            &mut out,
            until,
        );
    }
    (out, exhausted)
}

/// 分割の組 `sol` (請求 `ri` に合う) の入金が、ほかの請求の支払いとも読めるか。
/// 1 件ずつでも、組の合計でも見る。確かめ切れなければ「読める」とする
fn fits_elsewhere(
    sol: &[usize],
    ri: usize,
    deps: &[Dep],
    recs: &[Rec],
    max_len: usize,
    settings: &MatchSettings,
    until: Until,
) -> bool {
    let fits = |ids: &[usize]| {
        let total: Yen = ids.iter().map(|&d| deps[d].src.amount).sum();
        let others: Vec<(usize, Yen)> = recs
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                *i != ri && r.remaining > 0 && ids.iter().any(|&d| linked(&deps[d], r))
            })
            .map(|(i, r)| (i, r.remaining))
            .collect();
        if others.iter().any(|(_, a)| *a == total) {
            return true;
        }
        let (sols, exhausted) = subsets(&others, total, max_len, settings, until);
        exhausted || !sols.is_empty()
    };
    sol.iter().any(|d| fits(std::slice::from_ref(d))) || fits(sol)
}

/// 入金 1 件に対する候補（強い順）
/// `scores` は請求の名前の番号 → 名称の類似度
fn cands_of(dep: &Dep, recs: &[Rec], scores: &[f64], th_candidate: f64) -> Vec<Cand> {
    let mut out = Vec::new();
    for (i, r) in recs.iter().enumerate() {
        if r.remaining <= 0 {
            continue;
        }
        let name = scores[r.name];
        let exact = same_company(&dep.exact, &r.exact);
        let amount_ok = dep.src.amount == r.remaining;
        let code_ok = match (&dep.code, &r.code) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        let inv_ok = !dep.inv.is_empty() && dep.inv.iter().any(|t| r.inv.contains(t));
        if name >= th_candidate || amount_ok || code_ok || inv_ok {
            out.push(Cand {
                rec: i,
                name,
                exact,
                amount_ok,
                code_ok,
                inv_ok,
                diff: dep.src.amount - r.remaining,
            });
        }
    }
    out.sort_by(|a, b| {
        b.score()
            .partial_cmp(&a.score())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| recs[a.rec].src.deal_id.cmp(&recs[b.rec].src.deal_id))
    });
    out
}

/// 候補を画面・人向けの形にする
fn candidates_of(cands: &[Cand], recs: &[Rec]) -> Vec<Candidate> {
    cands
        .iter()
        .map(|c| {
            let r = &recs[c.rec];
            Candidate {
                deal_id: r.src.deal_id.clone(),
                company: r.src.company.clone(),
                remaining: r.remaining,
                name_score: c.name,
                name_exact: c.exact,
                amount_matches: c.amount_ok,
                billing_code_matches: c.code_ok,
                invoice_matches: c.inv_ok,
                difference: c.diff,
                note: candidate_note(c),
            }
        })
        .collect()
}

fn candidate_note(c: &Cand) -> String {
    let mut parts = Vec::new();
    if c.inv_ok {
        parts.push("請求書番号が一致".to_string());
    }
    if c.code_ok {
        parts.push("請求先コードが一致".to_string());
    }
    if c.amount_ok {
        parts.push("金額が一致".to_string());
    } else if c.diff < 0 {
        parts.push(format!("{} 円不足", -c.diff));
    } else {
        parts.push(format!("{} 円多い", c.diff));
    }
    if c.exact {
        parts.push("名称が一致（法人格と拠点名を除いて同じ）".to_string());
    } else if c.name >= 0.85 {
        parts.push("名称が近いが一致ではない".to_string());
    } else if c.name >= 0.55 {
        parts.push("名称が近い".to_string());
    } else {
        parts.push("名称は不一致".to_string());
    }
    parts.join("・")
}

/// 入金不足が手数料の差し引きとみなせるか（不足が上限以下）
fn fee_like(diff: Yen, tolerance: Yen) -> bool {
    diff < 0 && -diff <= tolerance
}

/// 合計が `target` になる組（2 件以上）を集める。探索の上限に達したら `exhausted` を立てる
#[allow(clippy::too_many_arguments)]
fn find_subsets(
    items: &[(usize, Yen)],
    target: Yen,
    max_len: usize,
    max_solutions: usize,
    budget: &mut usize,
    exhausted: &mut bool,
    out: &mut Vec<Vec<usize>>,
    until: Until,
) {
    #[allow(clippy::too_many_arguments)]
    fn dfs(
        items: &[(usize, Yen)],
        start: usize,
        remain: Yen,
        picked: &mut Vec<usize>,
        max_len: usize,
        max_solutions: usize,
        budget: &mut usize,
        exhausted: &mut bool,
        out: &mut Vec<Vec<usize>>,
        until: Until,
    ) {
        if *budget == 0 || until.over_at(*budget) {
            *exhausted = true;
            return;
        }
        *budget -= 1;
        if remain == 0 {
            if picked.len() >= 2 {
                out.push(picked.clone());
                if out.len() >= max_solutions {
                    *exhausted = true;
                }
            }
            return;
        }
        if remain < 0 || picked.len() >= max_len {
            return;
        }
        for j in start..items.len() {
            let (idx, amount) = items[j];
            if amount <= 0 || amount > remain {
                continue;
            }
            picked.push(idx);
            dfs(
                items,
                j + 1,
                remain - amount,
                picked,
                max_len,
                max_solutions,
                budget,
                exhausted,
                out,
                until,
            );
            picked.pop();
            if *exhausted {
                return;
            }
        }
    }
    let mut picked: Vec<usize> = Vec::new();
    dfs(
        items,
        0,
        target,
        &mut picked,
        max_len,
        max_solutions,
        budget,
        exhausted,
        out,
        until,
    );
}

// ---------------------------------------------------------------------------
// 名称の正規化と類似度
// ---------------------------------------------------------------------------

/// 法人格（漢字）。公開の「法人格 略称一覧」に沿ったもの
const CORPORATE_FORMS: &[&str] = &[
    "株式会社",
    "有限会社",
    "合名会社",
    "合資会社",
    "合同会社",
    "医療法人社団",
    "医療法人財団",
    "社会医療法人",
    "医療法人",
    "一般財団法人",
    "公益財団法人",
    "財団法人",
    "一般社団法人",
    "公益社団法人",
    "社団法人",
    "宗教法人",
    "学校法人",
    "社会福祉法人",
    "更生保護法人",
    "相互会社",
    "特定非営利活動法人",
    "独立行政法人",
    "地方独立行政法人",
    "弁護士法人",
    "有限責任中間法人",
    "無限責任中間法人",
    "行政書士法人",
    "司法書士法人",
    "税理士法人",
    "国立大学法人",
    "公立大学法人",
    "農事組合法人",
    "管理組合法人",
    "社会保険労務士法人",
];

/// 法人格（カナ）。[`kana_base`] で小書きを大書きに直した後の形（シャ→シヤ、チュウ→チユウ）
const CORPORATE_FORMS_KANA: &[&str] = &[
    "カブシキガイシヤ",
    "ユウゲンガイシヤ",
    "ゴウメイガイシヤ",
    "ゴウシガイシヤ",
    "ゴウドウガイシヤ",
    "イリヨウホウジンシヤダン",
    "イリヨウホウジンザイダン",
    "シヤイリヨウホウジン",
    "イリヨウホウジン",
    "イツパンザイダンホウジン",
    "コウエキザイダンホウジン",
    "ザイダンホウジン",
    "イツパンシヤダンホウジン",
    "コウエキシヤダンホウジン",
    "シヤダンホウジン",
    "シユウキヨウホウジン",
    "ガツコウホウジン",
    "シヤカイフクシホウジン",
    "コウセイホゴホウジン",
    "ソウゴウガイシヤ",
    "トクテイヒエイリカツドウホウジン",
    "ドクリツギヨウホウジン",
    "チホウドクリツギヨウホウジン",
    "ペンゴシホウジン",
    "ユウゲンセキニンチユウカンホウジン",
    "ムゲンセキニンチユウカンホウジン",
    "ギヨウセイシヨシホウジン",
    "シホウシヨシホウジン",
    "ゼイリシホウジン",
    "コクリツダイガクホウジン",
    "コウリツダイガクホウジン",
    "ノウジクミアイホウジン",
    "カンリクミアイホウジン",
    "シヤカイホケンロウムシホウジン",
];

/// 法人格の略号（カナ・先頭か末尾に付くもの。残りが 2 文字以上になるときだけ外す）
const KANA_ABBR: &[&str] = &[
    "カブ",
    "カ",
    "ユウ",
    "ユ",
    "ド",
    "メ",
    "シ",
    "ギ",
    "ソ",
    "イ",
    "ベ",
    "ダイ",
    "ノウ",
    "ウム",
    "エイ",
    "シツ",
    "ガク",
    "フク",
    "ホゴ",
    "ザイ",
    "シヤ",
    "シユウ",
    "トクヒ",
    "ドク",
    "チドク",
    "チユウ",
    "シホウ",
    "ゼイ",
];

/// 拠点（漢字）。末尾に付くときだけ外す
const BRANCH_KANJI: &[&str] = &[
    "工場",
    "営業所",
    "支店",
    "事業所",
    "出張所",
    "本社",
    "本部",
    "統括本部",
    "センター",
    "事務所",
    "製作所",
    "営業本部",
    "支社",
    "営業部",
    "工房",
];

/// 拠点（カナ・[`kana_base`] 後の形）
const BRANCH_KANA: &[&str] = &[
    "コウジヨウ",
    "エイギヨウシヨ",
    "エギヨウシヨ",
    "シテン",
    "ジギヨウシヨ",
    "ホンシヤ",
    "ホンブ",
    "センタ",
    "シユツチヨウシヨ",
    "トウカツホンブ",
    "ホンテン",
];

/// 候補を挙げるのに使う正規化した名称の一覧（重複なし・2 文字以上）。
///
/// 漢字や数字を落とした形も含むので、**「合った」の根拠には使わない**（[`exact_keys`] を使う）。
pub fn name_keys(raw: &str) -> Vec<String> {
    let mut keys: BTreeSet<String> = BTreeSet::new();
    for src in sources_of(raw) {
        for base in [kana_base(&src), kanji_base(&src)] {
            if base.is_empty() {
                continue;
            }
            let stripped = strip_forms(&base);
            for v in [
                base.clone(),
                stripped.clone(),
                strip_branch(&base),
                strip_branch(&stripped),
            ] {
                add_key(&mut keys, v);
            }
            for v in strip_abbr(&base) {
                add_key(&mut keys, v);
            }
            for v in strip_abbr(&stripped) {
                add_key(&mut keys, v);
            }
        }
    }
    keys.into_iter().collect()
}

/// 2 文字以上で、法人格だけ・拠点名だけにならないものだけを鍵にする
fn add_key(keys: &mut BTreeSet<String>, v: String) {
    if v.chars().count() < 2 {
        return;
    }
    let core = strip_forms(&v);
    if core.chars().count() < 2 || strip_branch(&core).chars().count() < 2 {
        return;
    }
    keys.insert(v);
}

/// 名前から照合の出どころを作る（そのままの形 + 空白で区切られた先頭側の語だけをつないだ形）
///
/// 振込人名に担当者名などが付く場合に、先頭側の語だけで照合できるようにする。
fn sources_of(raw: &str) -> Vec<String> {
    let mut sources = vec![raw.to_string()];
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.len() > 1 {
        for i in 1..tokens.len() {
            let joined = tokens[..i].join("");
            if joined.chars().count() >= 4 {
                sources.push(joined);
            }
        }
    }
    sources
}

/// 法人格の略号（漢字）。**括弧が付くときだけ**外す
const KANJI_ABBR: &[&str] = &["株", "有", "同", "合", "資", "名", "医", "社", "財"];

/// 「合った」の根拠に使う形の一覧。
///
/// 法人格（正式名）と末尾の拠点名、**括弧の付いた略号**（「カ）」「（カ」「(株)」）だけ外す。
/// 漢字・数字・カタカナ・英字は残す（「テスト1ゴウテン」と「テスト2ゴウテン」、「鈴木」と「佐藤」は別になる）。
pub fn exact_keys(raw: &str) -> BTreeSet<String> {
    // 空白の後ろを落とした形は使わない（「アオゾラ サービス」と「アオゾラ」を同じ会社にしないため。候補には挙がる）
    exact_key(raw).into_iter().collect()
}

/// 「合った」の根拠で外してよい拠点名。社名の一部になる語（製作所・センター・事務所・工房など）は入れない
const EXACT_BRANCHES: &[&str] = &[
    "支店",
    "営業所",
    "出張所",
    "支社",
    "本社",
    "本店",
    "工場",
    "シテン",
    "エイギヨウシヨ",
    "シユツチヨウシヨ",
    "シシヤ",
    "ホンシヤ",
    "ホンテン",
    "コウジヨウ",
];

/// 法人格と拠点名を除いた形（2 文字未満なら None）
fn exact_key(raw: &str) -> Option<String> {
    let s = nfkc_upper(raw);
    let s: String = s.chars().map(to_large_kana).collect();
    let s = strip_bracketed_abbr(&s);
    let s = strip_forms(&s);
    let s = drop_punct(&s);
    let s = EXACT_BRANCHES
        .iter()
        .find_map(|b| s.strip_suffix(b).filter(|x| x.chars().count() >= 2))
        .map(str::to_string)
        .unwrap_or(s);
    if s.chars().count() >= 2 {
        Some(s)
    } else {
        None
    }
}

/// 2 つの会社名が、法人格と拠点名を除いて同じか
pub fn same_company(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    !a.is_disjoint(b)
}

/// 2 つの会社名が、法人格と拠点名を除いて同じか（生の名前で比べる）
pub fn is_same_company(a: &str, b: &str) -> bool {
    same_company(&exact_keys(a), &exact_keys(b))
}

/// 小書きのカナを大書きに直す（シヤ⇔シャ、ツ⇔ッの揺れ）
fn to_large_kana(c: char) -> char {
    match c {
        'ァ' => 'ア',
        'ィ' => 'イ',
        'ゥ' => 'ウ',
        'ェ' => 'エ',
        'ォ' => 'オ',
        'ャ' => 'ヤ',
        'ュ' => 'ユ',
        'ョ' => 'ヨ',
        'ッ' => 'ツ',
        'ヴ' => 'ブ',
        _ => c,
    }
}

/// 括弧の付いた略号だけ外す（「カ）テスト」「テスト（カ」「(株)テスト」「テスト（株）」）。
/// 括弧の無い略号（「カトウ」の先頭の「カ」）は外さない。
fn strip_bracketed_abbr(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // （略号） / (略号) / （略号 で終わる形
        if matches!(c, '(' | '（') {
            if let Some(len) = abbr_len(&chars, i + 1) {
                let close = i + 1 + len;
                if close < chars.len() && matches!(chars[close], ')' | '）') {
                    i = close + 1;
                    continue;
                }
                if close == chars.len() {
                    break;
                }
            }
        }
        // 略号） / 略号)  — 先頭か、開き括弧・空白の直後だけ
        if let Some(len) = abbr_len(&chars, i) {
            let close = i + len;
            if close < chars.len() && matches!(chars[close], ')' | '）') {
                let prev_ok = i == 0 || matches!(chars[i - 1], '(' | '（' | ' ');
                if prev_ok {
                    i = close + 1;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// 位置 `at` から始まる略号（最長一致）の文字数
fn abbr_len(chars: &[char], at: usize) -> Option<usize> {
    let mut best: Option<usize> = None;
    for a in KANA_ABBR.iter().chain(KANJI_ABBR.iter()) {
        let a: Vec<char> = a.chars().collect();
        if a.is_empty() || at + a.len() > chars.len() {
            continue;
        }
        if chars[at..at + a.len()] == a[..] && best.is_none_or(|b| a.len() > b) {
            best = Some(a.len());
        }
    }
    best
}

/// 空白・括弧・記号・句読点を落とす（漢字・数字・カナ・英字は残す）
fn drop_punct(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn nfkc_upper(raw: &str) -> String {
    raw.nfkc().collect::<String>().to_uppercase()
}

/// カナの照合用の形（英字とカタカナだけ。数字・漢字・記号・長音は落とす）
fn kana_base(raw: &str) -> String {
    let s = nfkc_upper(raw);
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let c = if ('\u{3041}'..='\u{3096}').contains(&c) {
            char::from_u32(c as u32 + 0x60).unwrap_or(c)
        } else {
            c
        };
        let c = to_large_kana(c);
        if c.is_ascii_uppercase() || ('\u{30A1}'..='\u{30F6}').contains(&c) {
            out.push(c);
        }
    }
    out
}

/// 漢字の照合用の形（空白・括弧・記号を落とし、4 桁以上の数字は番号として落とす）
fn kanji_base(raw: &str) -> String {
    let mut s = nfkc_upper(raw);
    for form in [
        "(株)", "(有)", "(同)", "(合)", "(資)", "(名)", "(医)", "(社)", "(財)",
    ] {
        s = s.replace(form, "");
    }
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() {
            continue;
        }
        if matches!(
            c,
            '(' | ')'
                | '['
                | ']'
                | '「'
                | '」'
                | '・'
                | '.'
                | '。'
                | '、'
                | ','
                | '/'
                | '／'
                | '_'
                | '＿'
        ) {
            continue;
        }
        out.push(c);
    }
    drop_long_digits(&out, 4)
}

/// 連続する数字が `min_len` 文字以上なら落とす（請求書番号・参照番号）。短い数字は残す
fn drop_long_digits(s: &str, min_len: usize) -> String {
    let mut out = String::with_capacity(s.len());
    let mut run: Vec<char> = Vec::new();
    let flush = |run: &mut Vec<char>, out: &mut String| {
        if !run.is_empty() {
            if run.len() < min_len {
                out.extend(run.iter());
            }
            run.clear();
        }
    };
    for c in s.chars() {
        if c.is_ascii_digit() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// 法人格を落とす（文中でも落とす）
fn strip_forms(s: &str) -> String {
    let mut out = s.to_string();
    for f in CORPORATE_FORMS.iter().chain(CORPORATE_FORMS_KANA.iter()) {
        if out.contains(f) {
            out = out.replace(f, "");
        }
    }
    out
}

/// 先頭・末尾の略号を外した形（残りが 2 文字以上のときだけ）
fn strip_abbr(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for a in KANA_ABBR {
        if let Some(rest) = s.strip_prefix(a) {
            if rest.chars().count() >= 2 {
                out.push(rest.to_string());
            }
        }
        if let Some(rest) = s.strip_suffix(a) {
            if rest.chars().count() >= 2 {
                out.push(rest.to_string());
            }
        }
    }
    out
}

/// 末尾の拠点名を外した形（残りが 2 文字以上のときだけ）
fn strip_branch(s: &str) -> String {
    for b in BRANCH_KANJI.iter().chain(BRANCH_KANA.iter()) {
        if let Some(rest) = s.strip_suffix(b) {
            if rest.chars().count() >= 2 {
                return rest.to_string();
            }
        }
    }
    s.to_string()
}

/// 2 つの名称の類似度（0〜1）
pub fn name_similarity(a: &str, b: &str) -> f64 {
    best_similarity(&Key::list(&name_keys(a)), &Key::list(&name_keys(b)))
}

/// 請求の名前の一覧。同じ名前は 1 つにまとめ、類似度を名前ごとに 1 回だけ計算する
#[derive(Default)]
struct Names<'a> {
    of: HashMap<(&'a str, Option<&'a str>), usize>,
    keys: Vec<Vec<Key>>,
}

impl<'a> Names<'a> {
    fn add(&mut self, r: &'a Receivable) -> usize {
        let kana = r.company_kana.as_deref();
        *self.of.entry((&r.company, kana)).or_insert_with(|| {
            let mut keys = name_keys(&r.company);
            keys.extend(kana.map(name_keys).unwrap_or_default());
            self.keys.push(Key::list(&dedup(keys)));
            self.keys.len() - 1
        })
    }
    fn similarity(&self, keys: &[Key]) -> Vec<f64> {
        (self.keys.iter())
            .map(|k| best_similarity(keys, k))
            .collect()
    }
}

/// 類似度の計算に何度も使う形にした名称
struct Key {
    text: String,
    chars: Vec<char>,
    /// 2 文字組 (並べ替え済み)
    pairs: Vec<(char, char)>,
    /// 含まれる文字の印。重ならなければ、同じ文字が 1 つも無い
    mask: u128,
}

impl Key {
    fn list(keys: &[String]) -> Vec<Key> {
        keys.iter().map(|k| Key::new(k)).collect()
    }
    fn new(text: &str) -> Key {
        let chars: Vec<char> = text.chars().collect();
        let mut pairs: Vec<(char, char)> = chars.windows(2).map(|w| (w[0], w[1])).collect();
        pairs.sort_unstable();
        Key {
            text: text.to_string(),
            mask: chars.iter().fold(0, |m, c| m | 1 << (*c as u32 % 128)),
            chars,
            pairs,
        }
    }
}

/// 正規化した一覧どうしの類似度（一番高い組）
fn best_similarity(a: &[Key], b: &[Key]) -> f64 {
    let mut best = 0.0f64;
    for x in a {
        for y in b {
            let s = similarity(x, y);
            if s > best {
                best = s;
            }
        }
    }
    best
}

/// 正規化した 2 つの文字列の類似度（0〜1）
///
/// - 同じなら 1
/// - 短い方が長い方に含まれる（3 文字以上）: 0.55〜1.0
/// - 短い方が長い方の先頭（3 文字以上）: 残りが拠点名なら 0.92、そうでなければ 0.55〜0.8
/// - 2 文字組の一致率と、最長共通部分列の割合のうち高い方
///
/// 法人格だけ一致する社名は高得点にしない（共通の先頭文字による救済は入れない）。
fn similarity(a: &Key, b: &Key) -> f64 {
    if a.mask & b.mask == 0 {
        return 0.0;
    }
    if a.text == b.text {
        return 1.0;
    }
    let (short, long) = if a.chars.len() <= b.chars.len() {
        (a, b)
    } else {
        (b, a)
    };
    let n = short.chars.len() as f64;
    let m = long.chars.len() as f64;
    let mut score = 0.0f64;
    if n >= 3.0 && long.text.contains(&short.text) {
        score = if n >= 4.0 && n / m >= 0.6 {
            0.6 + 0.4 * (n / m)
        } else {
            0.55
        };
        if let Some(rest) = long.text.strip_prefix(short.text.as_str()) {
            let branch = BRANCH_KANJI
                .iter()
                .chain(BRANCH_KANA.iter())
                .any(|s| rest.ends_with(s));
            let s = if branch { 0.92 } else { 0.55 + 0.25 * (n / m) };
            if s > score {
                score = s;
            }
        }
    }
    let d = dice(a, b);
    if d > score {
        score = d;
    }
    let l = 2.0 * lcs(&a.chars, &b.chars) as f64 / (n + m);
    if l > score {
        score = l;
    }
    score.min(1.0)
}

/// 2 文字組の一致率（Sørensen–Dice）
fn dice(a: &Key, b: &Key) -> f64 {
    let (x, y) = (&a.pairs, &b.pairs);
    if x.is_empty() || y.is_empty() {
        return if a.text == b.text { 1.0 } else { 0.0 };
    }
    let (mut i, mut j, mut common) = (0, 0, 0);
    while i < x.len() && j < y.len() {
        match x[i].cmp(&y[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => (i, j, common) = (i + 1, j + 1, common + 1),
        }
    }
    2.0 * common as f64 / ((x.len() + y.len()) as f64)
}

/// 最長共通部分列の長さ
fn lcs(x: &[char], y: &[char]) -> usize {
    let mut dp = vec![0usize; y.len() + 1];
    for a in x {
        let mut prev = 0usize;
        for (j, b) in y.iter().enumerate() {
            let tmp = dp[j + 1];
            dp[j + 1] = if a == b { prev + 1 } else { tmp.max(dp[j]) };
            prev = tmp;
        }
    }
    dp[y.len()]
}

// ---------------------------------------------------------------------------
// 請求書番号・振込人名
// ---------------------------------------------------------------------------

/// 請求書番号の正規化（全角→半角、大文字、ハイフン類をそろえ、空白を落とす）
pub fn normalize_invoice(raw: &str) -> String {
    let s = nfkc_upper(raw);
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '‐' | '‑' | '‒' | '–' | '—' | '―' | 'ー' | '－' => out.push('-'),
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

/// 請求の請求書番号（`,` などで区切られた複数）
fn invoice_list(raw: &str) -> BTreeSet<String> {
    raw.split([',', '、', ';', '；', '/', '／', ' ', '\u{3000}'])
        .map(normalize_invoice)
        .filter(|t| !t.is_empty())
        .collect()
}

/// 摘要や振込人名から請求書番号らしきものを拾う（数字を含む 4 文字以上の英数字の並び）
///
/// 一致の材料にだけ使う。拾った番号が未登録でも「合わない」とはしない。
pub fn extract_invoice_tokens(raw: &str) -> BTreeSet<String> {
    let s = nfkc_upper(raw);
    let mut out = BTreeSet::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut BTreeSet<String>| {
        if cur.chars().count() >= 4 && cur.chars().any(|c| c.is_ascii_digit()) {
            out.insert(normalize_invoice(cur));
        }
        cur.clear();
    };
    for c in s.chars() {
        let is_token = c.is_ascii_alphanumeric() || matches!(c, '-' | '/' | '#' | '.');
        if is_token {
            cur.push(c);
        } else {
            flush(&mut cur, &mut out);
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// 摘要から振込人名らしい部分を抜く（「振込入金」「振込出金」「振込」「入金」「出金」の後ろ）
fn payer_from_memo(memo: &str) -> String {
    let s = nfkc_upper(memo);
    let mut best: Option<usize> = None;
    for kw in ["振込入金", "振込出金", "振込", "入金", "出金"] {
        if let Some(i) = s.find(kw) {
            let end = i + kw.len();
            if best.is_none_or(|b| end > b) {
                best = Some(end);
            }
        }
    }
    match best {
        Some(end) => s[end..]
            .trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ')
            .to_string(),
        None => s,
    }
}

fn clean_opt(v: Option<&str>) -> Option<String> {
    v.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn dedup(v: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    v.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

#[cfg(test)]
#[path = "payments_speed_tests.rs"]
mod speed_tests;

#[cfg(test)]
mod tests {
    use super::*;

    // 社名はすべて架空（テスト用）。実在の会社名・金額・番号は使わない
    const MIDORI: &str = "株式会社テストミドリ";
    const MIDORI_KANA: &str = "カブシキガイシャテストミドリ";
    const SORA: &str = "有限会社テストソラ";
    const SORA_KANA: &str = "ユウゲンガイシャテストソラ";

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).expect("日付")
    }

    fn dep(id: &str, date: NaiveDate, amount: Yen, payer: &str) -> Deposit {
        Deposit {
            id: id.to_string(),
            date,
            amount,
            payer_name: payer.to_string(),
            memo: format!("振込入金 {payer}"),
            ..Deposit::default()
        }
    }

    fn rec(id: &str, company: &str, kana: &str, amount: Yen) -> Receivable {
        Receivable {
            deal_id: id.to_string(),
            company: company.to_string(),
            company_kana: Some(kana.to_string()),
            amount,
            ..Receivable::default()
        }
    }

    fn run(deposits: &[Deposit], receivables: &[Receivable]) -> MatchReport {
        match_deposits(deposits, receivables, &MatchSettings::default())
    }

    #[test]
    fn 名義のゆれを吸収して金額で一致する() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let payers = [
            "カ）テストミドリ",
            "(株)テストミドリ",
            "カブシキガイシャテストミドリ",
            "テストミドリ",
            "株式会社テストミドリ工場",
        ];
        for (i, payer) in payers.iter().enumerate() {
            let deps = vec![dep(&format!("d{i}"), day(2026, 12, 1), 110_000, payer)];
            let rep = run(&deps, &recs);
            let res = &rep.results[0];
            assert_eq!(res.verdict, Verdict::Matched, "{payer}: {res:?}");
            assert_eq!(res.kind, MatchKind::NameAndAmount, "{payer}");
            assert_eq!(res.deal_ids, vec!["1001".to_string()]);
            assert!(rep.unpaid.is_empty(), "{payer}");
        }
    }

    #[test]
    fn 請求書番号で一致する() {
        let mut r = rec("1001", MIDORI, MIDORI_KANA, 110_000);
        r.invoice_no = Some("T-90001".to_string());
        let mut d = dep("d1", day(2026, 12, 1), 110_000, "ヤマダ タロウ");
        d.memo = "振込入金 ヤマダ タロウ T-90001".to_string();
        let rep = run(&[d], &[r]);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Matched, "{res:?}");
        assert_eq!(res.kind, MatchKind::InvoiceNumber);
        assert_eq!(res.deal_ids, vec!["1001".to_string()]);
    }

    #[test]
    fn 請求先コードと金額で一致する() {
        let mut r = rec("1001", MIDORI, MIDORI_KANA, 110_000);
        r.billing_code = Some("C-001".to_string());
        let mut d = dep("d1", day(2026, 12, 1), 110_000, "ヤマダ タロウ");
        d.billing_code = Some("C-001".to_string());
        let rep = run(&[d], &[r]);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Matched, "{res:?}");
        assert_eq!(res.kind, MatchKind::BillingCodeAndAmount);
    }

    #[test]
    fn 番号が指す先と名称が指す先が違えば要確認() {
        let mut r1 = rec("1001", MIDORI, MIDORI_KANA, 110_000);
        r1.invoice_no = Some("T-90001".to_string());
        let r2 = rec("1002", SORA, SORA_KANA, 110_000);
        let mut d = dep("d1", day(2026, 12, 1), 110_000, "カ）テストソラ");
        d.memo = "振込入金 カ）テストソラ T-90001".to_string();
        let rep = run(&[d], &[r1, r2]);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Review, "{res:?}");
        assert_eq!(res.kind, MatchKind::MultipleCandidates);
        assert!(res.deal_ids.is_empty());
        assert_eq!(res.candidates.len(), 2);
    }

    #[test]
    fn 合算入金は1回で複数の請求に合わせる() {
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 110_000),
            rec("1002", MIDORI, MIDORI_KANA, 55_000),
        ];
        let deps = vec![dep("d1", day(2026, 12, 1), 165_000, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Matched, "{res:?}");
        assert_eq!(res.kind, MatchKind::CombinedDeposit);
        assert_eq!(res.deal_ids.len(), 2);
        assert_eq!(
            res.allocations.iter().map(|a| a.amount).sum::<Yen>(),
            165_000
        );
        assert!(rep.unpaid.is_empty());
    }

    #[test]
    fn 合算の組が2通りあると候補が複数になる() {
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 50_000),
            rec("1002", MIDORI, MIDORI_KANA, 30_000),
            rec("1003", MIDORI, MIDORI_KANA, 50_000),
        ];
        let deps = vec![dep("d1", day(2026, 12, 1), 80_000, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Review, "{res:?}");
        assert_eq!(res.kind, MatchKind::MultipleCandidates);
        assert!(res.deal_ids.is_empty());
        assert!(
            res.notes.iter().any(|n| n.contains("2 通り")),
            "{:?}",
            res.notes
        );
        // どれも未入金のまま
        assert_eq!(rep.unpaid.len(), 3);
    }

    #[test]
    fn 分割入金は複数の入金で1件の請求に合わせる() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 220_000)];
        let deps = vec![
            dep("d1", day(2026, 12, 1), 110_000, "カ）テストミドリ"),
            dep("d2", day(2026, 12, 3), 110_000, "カ）テストミドリ"),
        ];
        let rep = run(&deps, &recs);
        for res in &rep.results {
            assert_eq!(res.verdict, Verdict::Matched, "{res:?}");
            assert_eq!(res.kind, MatchKind::SplitDeposit);
            assert_eq!(res.deal_ids, vec!["1001".to_string()]);
            assert_eq!(res.group_deposit_ids.len(), 2);
        }
        assert!(rep.unpaid.is_empty());
    }

    #[test]
    fn 分割の組が2通りあると1つに決めない() {
        // 同じ会社の同じ金額の請求が 2 件。50,000 円 × 2 はどちらの請求にも合う
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 100_000),
            rec("1002", MIDORI, MIDORI_KANA, 100_000),
        ];
        let deps = vec![
            dep("d1", day(2026, 12, 1), 50_000, "カ）テストミドリ"),
            dep("d2", day(2026, 12, 2), 50_000, "カ）テストミドリ"),
        ];
        let rep = run(&deps, &recs);
        for res in &rep.results {
            assert_eq!(res.verdict, Verdict::Review, "{res:?}");
            assert_eq!(res.kind, MatchKind::MultipleCandidates);
            assert!(res.deal_ids.is_empty());
        }
        assert!(rep
            .results
            .iter()
            .any(|r| r.notes.iter().any(|n| n.contains("分割入金"))));
        assert_eq!(rep.unpaid.len(), 2);
    }

    #[test]
    fn 入金日が離れすぎた分割は組まない() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 220_000)];
        let deps = vec![
            dep("d1", day(2026, 12, 1), 110_000, "カ）テストミドリ"),
            dep("d2", day(2027, 2, 1), 110_000, "カ）テストミドリ"),
        ];
        let rep = run(&deps, &recs);
        for res in &rep.results {
            assert_eq!(res.verdict, Verdict::Review, "{res:?}");
            assert_eq!(res.kind, MatchKind::AmountDiffers);
        }
        assert_eq!(rep.unpaid.len(), 1);
        assert_eq!(rep.unpaid[0].remaining, 220_000);
    }

    #[test]
    fn 手数料の差し引きは要確認で差額を見せる() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 109_560, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Review, "{res:?}");
        assert_eq!(res.kind, MatchKind::FeeSuspected);
        assert_eq!(res.difference, -440);
        assert_eq!(res.candidates.len(), 1);
        assert!(res.candidates[0].note.contains("440 円不足"));
        // 決まったわけではないので未入金のまま
        assert_eq!(rep.unpaid[0].remaining, 110_000);
    }

    #[test]
    fn 手数料の上限を超える不足はただの金額不一致() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 105_000, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.kind, MatchKind::AmountDiffers);
        assert_eq!(res.difference, -5_000);
    }

    #[test]
    fn 同額の別の会社は1つに決めない() {
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 110_000),
            rec("1002", SORA, SORA_KANA, 110_000),
        ];
        let deps = vec![dep("d1", day(2026, 12, 1), 110_000, "カ）テストナギ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Review, "{res:?}");
        assert_eq!(res.kind, MatchKind::MultipleCandidates);
        assert!(res.deal_ids.is_empty());
        assert_eq!(res.candidates.len(), 2);
        assert_eq!(rep.unpaid.len(), 2);
    }

    #[test]
    fn 同じ会社の同額の請求が2件あると1つに決めない() {
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 110_000),
            rec("1002", MIDORI, MIDORI_KANA, 110_000),
        ];
        let deps = vec![dep("d1", day(2026, 12, 1), 110_000, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Review, "{res:?}");
        assert_eq!(res.kind, MatchKind::MultipleCandidates);
        assert!(res.deal_ids.is_empty());
        assert_eq!(res.candidates.len(), 2);
    }

    #[test]
    fn 金額は合うが名义が違うときは要確認() {
        // 名称は「テストミドリ」に近い（0.55 以上）いが、一致（0.85 以上）ではない
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep(
            "d1",
            day(2026, 12, 1),
            110_000,
            "カ）テストミドリホールディングス",
        )];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Review, "{res:?}");
        assert_eq!(res.kind, MatchKind::NameDiffers);
        assert!(res.deal_ids.is_empty());
    }

    #[test]
    fn 過入金は要確認() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 120_000, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Review, "{res:?}");
        assert_eq!(res.kind, MatchKind::AmountDiffers);
        assert_eq!(res.difference, 10_000);
        assert!(
            res.candidates[0].note.contains("10,000 円多い")
                || res.candidates[0].note.contains("10000 円多い")
        );
    }

    #[test]
    fn 候補が無ければ合わない() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 77_777, "ヤマダ タロウ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Unmatched, "{res:?}");
        assert_eq!(res.kind, MatchKind::NoCandidate);
        assert_eq!(rep.unpaid.len(), 1);
        assert_eq!(rep.count(Verdict::Matched), 0);
        assert_eq!(rep.count(Verdict::Unmatched), 1);
    }

    #[test]
    fn 同じ請求に2件の入金を当てない() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![
            dep("d1", day(2026, 12, 1), 110_000, "カ）テストミドリ"),
            dep("d2", day(2026, 12, 2), 110_000, "カ）テストミドリ"),
        ];
        let rep = run(&deps, &recs);
        assert_eq!(rep.results[0].verdict, Verdict::Matched);
        assert_eq!(
            rep.results[1].verdict,
            Verdict::Unmatched,
            "{:?}",
            rep.results[1]
        );
        assert!(rep.unpaid.is_empty());
    }

    #[test]
    fn 入金済みの請求は候補にしない() {
        let mut r = rec("1001", MIDORI, MIDORI_KANA, 110_000);
        r.paid = 110_000;
        let deps = vec![dep("d1", day(2026, 12, 1), 110_000, "カ）テストミドリ")];
        let rep = run(&deps, &[r]);
        assert_eq!(rep.results[0].verdict, Verdict::Unmatched);
        assert!(rep.unpaid.is_empty());
    }

    #[test]
    fn 一部入金済みの請求は残りで比べる() {
        let mut r = rec("1001", MIDORI, MIDORI_KANA, 110_000);
        r.paid = 40_000;
        let deps = vec![dep("d1", day(2026, 12, 1), 70_000, "カ）テストミドリ")];
        let rep = run(&deps, &[r]);
        assert_eq!(rep.results[0].verdict, Verdict::Matched);
        assert_eq!(rep.results[0].kind, MatchKind::NameAndAmount);
        assert!(rep.unpaid.is_empty());
    }

    #[test]
    fn 入金額が0なら合わない() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 0, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        assert_eq!(rep.results[0].verdict, Verdict::Unmatched);
        assert!(rep.results[0].notes.iter().any(|n| n.contains("0 以下")));
    }

    #[test]
    fn 名称の正規化() {
        // 法人格・括弧・カナの大小・長音が違うだけで同じ会社
        assert_eq!(name_similarity(MIDORI, "(株)テストミドリ"), 1.0);
        assert_eq!(name_similarity(MIDORI_KANA, "テストミドリ"), 1.0);
        assert_eq!(name_similarity(MIDORI, "カ）テストミドリ"), 1.0);
        assert_eq!(name_similarity(MIDORI, "株式会社テストミドリ"), 1.0);
        // 拠点違いは同じ会社として扱う
        assert!(name_similarity(MIDORI, "株式会社テストミドリ工場") >= 0.85);
        // 別の会社は一致しない（法人格が同じでも）
        assert!(name_similarity(MIDORI, SORA) < 0.85);
        assert!(name_similarity("株式会社テストミドリ", "株式会社テストソラ") < 0.85);
        // 法人格だけ同じものは鍵にしない
        assert!(!name_keys("株式会社").iter().any(|k| k.contains("カブシキ")));
        // 空は 0
        assert_eq!(name_similarity("", MIDORI), 0.0);
    }

    #[test]
    fn 請求書番号の抽出と正規化() {
        let t = extract_invoice_tokens("振込入金 カ）テストミドリ T-90001 2026/11/30");
        assert!(t.contains("T-90001"));
        assert!(t.contains("2026/11/30"));
        // 短い数字や名前は拾わない
        assert!(!t.contains("11"));
        assert_eq!(normalize_invoice("ｔ－９０００１"), "T-90001");
        let list = invoice_list("T-90001、T-90002");
        assert_eq!(list.len(), 2);
        assert!(list.contains("T-90002"));
        // 摘要から振込人名を抜く（全角は半角に直してから返す）
        assert_eq!(
            payer_from_memo("振込入金 カ）テストミドリ"),
            "カ)テストミドリ"
        );
        assert_eq!(payer_from_memo("摘要なし"), "摘要なし");
    }

    #[test]
    fn 結果は入金日の順で並ぶ() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![
            dep("d2", day(2026, 12, 5), 110_000, "カ）テストミドリ"),
            dep("d1", day(2026, 12, 1), 110_000, "カ）テストミドリ"),
        ];
        let rep = run(&deps, &recs);
        assert_eq!(rep.results[0].deposit_id, "d1");
        assert_eq!(rep.results[1].deposit_id, "d2");
    }

    #[test]
    fn 設定は_json_で往復できる() {
        let s = MatchSettings::default();
        let json = serde_json::to_string(&s).unwrap();
        let back: MatchSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
        let empty: MatchSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, MatchSettings::default());
    }

    #[test]
    fn 別の会社の入金を合ったにしない() {
        // レビューで挙がった 6 通り（社名はすべて架空）。どれも「合った」にしてはいけない
        let cases = [
            ("カトウ", "イトウ株式会社"),
            ("カ）シマダ", "株式会社カマダ"),
            ("スズキクリニック", "佐藤クリニック"),
            ("鈴木サービス", "佐藤サービス"),
            ("カ）アオイサンギョウ", "株式会社アオキサンギョウ"),
            ("テスト1ゴウテン", "テスト2ゴウテン"),
        ];
        for (payer, company) in cases {
            let recs = vec![rec("1001", company, "", 110_000)];
            let deps = vec![dep("d1", day(2026, 12, 1), 110_000, payer)];
            let rep = run(&deps, &recs);
            let res = &rep.results[0];
            assert_ne!(
                res.verdict,
                Verdict::Matched,
                "{payer} → {company}: {res:?}"
            );
            assert!(res.deal_ids.is_empty(), "{payer} → {company}");
            assert_eq!(rep.unpaid.len(), 1, "{payer} → {company}");
        }
    }

    #[test]
    fn 社名の一部だけが同じ入金は人に渡す() {
        // 空白の後ろ（担当者名か、社名の続きか分からない）・社名の一部になる語が違えば「合った」にしない
        for (payer, company) in [
            ("テストミドリ ヤマダ タロウ", MIDORI),
            ("カ）アオゾラ サービス", "株式会社アオゾラ"),
            ("架空製作所", "株式会社架空"),
            ("架空事務所", "架空センター"),
        ] {
            let recs = vec![rec("1001", company, "", 110_000)];
            let deps = vec![dep("d1", day(2026, 12, 1), 110_000, payer)];
            let rep = run(&deps, &recs);
            let res = &rep.results[0];
            assert_eq!(res.verdict, Verdict::Review, "{payer} → {company}: {res:?}");
            assert_eq!(res.candidates.len(), 1, "{payer} → {company}");
            assert_eq!(rep.unpaid[0].pending_deposit_ids, vec!["d1".to_string()]);
        }
    }

    #[test]
    fn 請求書番号と金額が合えば_同じ会社のほかの請求では迷わない() {
        let mut a = rec("1001", MIDORI, MIDORI_KANA, 200_000);
        a.invoice_no = Some("T-90001".to_string());
        let recs = vec![
            a,
            rec("1002", MIDORI, MIDORI_KANA, 100_000),
            rec("1003", MIDORI, MIDORI_KANA, 100_000),
        ];
        let mut d = dep("d1", day(2026, 12, 1), 200_000, "カ）テストミドリ");
        d.invoice_no = Some("T-90001".to_string());
        let rep = run(&[d], &recs);
        assert_eq!(
            rep.results[0].verdict,
            Verdict::Matched,
            "{:?}",
            rep.results[0]
        );
        assert_eq!(rep.results[0].deal_ids, vec!["1001".to_string()]);
    }

    #[test]
    fn 出金の行は当たらない入金に数えない() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), -5_000, "フリカエ")];
        let rep = run(&deps, &recs);
        assert!(rep.deposit_state(None).unmatched_deposit_ids.is_empty());
    }

    #[test]
    fn 括弧の無い略号は外さない() {
        // 略号は「カ）」「（カ」のように括弧が付くときだけ外す
        assert!(is_same_company(MIDORI, "カ）テストミドリ"));
        assert!(is_same_company(MIDORI, "(株)テストミドリ"));
        assert!(is_same_company(MIDORI, "テストミドリ（カ"));
        assert!(!is_same_company("カトウ", "トウ"));
        assert!(!is_same_company("カ）トウ", "カトウ"));
    }

    #[test]
    fn 漢字と数字を落とした形では合ったにしない() {
        // 候補には挙がるが、「合った」にはしない
        let recs = vec![rec("1001", "佐藤クリニック", "", 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 110_000, "スズキクリニック")];
        let rep = run(&deps, &recs);
        assert_eq!(rep.results[0].verdict, Verdict::Review);
        assert!(!rep.results[0].candidates.is_empty());
        assert!(!rep.results[0].candidates[0].name_exact);
    }

    #[test]
    fn 単独でも合算でも読める入金は1つに決めない() {
        // 同じ会社に 10 月 100,000・11 月 100,000・12 月 200,000。200,000 円が入ると
        // 12 月 1 件でも、10 月 + 11 月でも読める
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 100_000),
            rec("1002", MIDORI, MIDORI_KANA, 100_000),
            rec("1003", MIDORI, MIDORI_KANA, 200_000),
        ];
        let deps = vec![dep("d1", day(2026, 12, 20), 200_000, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        let res = &rep.results[0];
        assert_eq!(res.verdict, Verdict::Review, "{res:?}");
        assert_eq!(res.kind, MatchKind::MultipleCandidates);
        assert!(res.deal_ids.is_empty());
        assert!(res
            .notes
            .iter()
            .any(|n| n.contains("組 1") && n.contains("1001") && n.contains("1002")));
        // どれも未入金のまま
        assert_eq!(rep.unpaid.len(), 3);
    }

    #[test]
    fn 探索が上限で止まったら要確認にする() {
        let settings = MatchSettings {
            max_solutions: 1,
            ..MatchSettings::default()
        };
        // 合算: 組は 1 つだが、上限で止まったので確かめ切れない
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 110_000),
            rec("1002", MIDORI, MIDORI_KANA, 55_000),
        ];
        let deps = vec![dep("d1", day(2026, 12, 1), 165_000, "カ）テストミドリ")];
        let rep = match_deposits(&deps, &recs, &settings);
        assert_eq!(
            rep.results[0].verdict,
            Verdict::Review,
            "{:?}",
            rep.results[0]
        );
        assert!(rep.notes.iter().any(|n| n.contains("上限")));
        assert_eq!(rep.unpaid.len(), 2);

        // 分割: 同じく組は 1 つだが、上限で止まった
        let recs = vec![rec("1003", MIDORI, MIDORI_KANA, 220_000)];
        let deps = vec![
            dep("d2", day(2026, 12, 1), 110_000, "カ）テストミドリ"),
            dep("d3", day(2026, 12, 3), 110_000, "カ）テストミドリ"),
        ];
        let rep = match_deposits(&deps, &recs, &settings);
        for res in &rep.results {
            assert_eq!(res.verdict, Verdict::Review, "{res:?}");
            assert_eq!(res.kind, MatchKind::MultipleCandidates);
        }
        assert_eq!(rep.unpaid.len(), 1);
    }

    #[test]
    fn 要確認の入金の候補になっている請求に印が付く() {
        // 手数料を引かれた形の入金があるのに、「払っていない」と催促しないための印
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 109_560, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        assert_eq!(rep.results[0].kind, MatchKind::FeeSuspected);
        assert_eq!(rep.unpaid.len(), 1);
        assert_eq!(rep.unpaid[0].pending_deposit_ids, vec!["d1".to_string()]);

        let state = rep.deposit_state(None);
        assert_eq!(state.read_until, Some(day(2026, 12, 1)));
        assert_eq!(state.pending.get("1001").map(|v| v.len()), Some(1));
        assert!(state.unmatched_deposit_ids.is_empty());
    }

    #[test]
    fn どの請求にも当たらない入金は_deposit_state_に出る() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 77_777, "ヤマダ タロウ")];
        let rep = run(&deps, &recs);
        assert_eq!(rep.results[0].verdict, Verdict::Unmatched);
        assert!(rep.unpaid[0].pending_deposit_ids.is_empty());

        let state = rep.deposit_state(None);
        assert_eq!(state.unmatched_deposit_ids, vec!["d1".to_string()]);
        assert!(state.pending.is_empty());

        // 読み取りの範囲を明示することもできる（渡さなければ入金の一番新しい日）
        let state = rep.deposit_state(Some(day(2026, 12, 31)));
        assert_eq!(state.read_until, Some(day(2026, 12, 31)));
    }

    #[test]
    fn 結果の型は_json_で往復できる() {
        let recs = vec![rec("1001", MIDORI, MIDORI_KANA, 110_000)];
        let deps = vec![dep("d1", day(2026, 12, 1), 109_560, "カ）テストミドリ")];
        let rep = run(&deps, &recs);
        let json = serde_json::to_string(&rep).unwrap();
        let back: MatchReport = serde_json::from_str(&json).unwrap();
        assert_eq!(rep, back);
        assert!(json.contains("\"verdict\":\"review\""));
        assert!(json.contains("\"kind\":\"fee_suspected\""));
    }

    /// 照らした結果から未入金の知らせまで通し、催促の文面が出た請求を返す
    fn reminded(deposits: &[Deposit], receivables: &[Receivable]) -> Vec<String> {
        use crate::flow::order::billing::{self, BillingSettings};
        let rep = run(deposits, receivables);
        let list: Vec<billing::Receivable> = rep
            .unpaid
            .iter()
            .map(|u| billing::Receivable {
                deal_id: u.deal_id.clone(),
                company: u.company.clone(),
                invoice_no: Some("T-1".into()),
                amount: u.amount,
                paid: u.paid,
                due_on: day(2026, 11, 30),
                billing_month: "2026-10".into(),
                ..Default::default()
            })
            .collect();
        billing::overdue_notices(
            &list,
            day(2026, 12, 10),
            &crate::flow::detect::BusinessCalendar::default(),
            &BillingSettings {
                issuer: "架空の発行元".into(),
                ..Default::default()
            },
            &rep.deposit_state(Some(day(2026, 12, 9))),
        )
        .into_iter()
        .filter(|n| n.reminder_text.is_some())
        .map(|n| n.deal_id)
        .collect()
    }

    #[test]
    fn 一件ずつ払った入金を分割の組に取らない() {
        // 5 万・5 万・10 万の請求に、5 万が 2 回。2 件とも 5 万の支払いかもしれない
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 50_000),
            rec("1002", MIDORI, MIDORI_KANA, 50_000),
            rec("1003", MIDORI, MIDORI_KANA, 100_000),
        ];
        let deps = vec![
            dep("d1", day(2026, 12, 1), 50_000, "カ）テストミドリ"),
            dep("d2", day(2026, 12, 2), 50_000, "カ）テストミドリ"),
        ];
        let rep = run(&deps, &recs);
        for r in &rep.results {
            assert_eq!(r.verdict, Verdict::Review, "{r:?}");
            assert!(!r.candidates.is_empty(), "{r:?}");
        }
        assert_eq!(rep.unpaid.len(), 3);
        assert!(reminded(&deps, &recs).is_empty());
    }

    #[test]
    fn 分割の合計がほかの請求の組とも合えば決めない() {
        // 5 万 + 5 万 = 10 万 だが、3 万 + 7 万 の 2 件の支払いとも読める
        let recs = vec![
            rec("1001", MIDORI, MIDORI_KANA, 100_000),
            rec("1002", MIDORI, MIDORI_KANA, 30_000),
            rec("1003", MIDORI, MIDORI_KANA, 70_000),
        ];
        let deps = vec![
            dep("d1", day(2026, 12, 1), 50_000, "カ）テストミドリ"),
            dep("d2", day(2026, 12, 2), 50_000, "カ）テストミドリ"),
        ];
        assert!(run(&deps, &recs)
            .results
            .iter()
            .all(|r| r.verdict == Verdict::Review));
        assert!(reminded(&deps, &recs).is_empty());
    }

    #[test]
    fn 払った会社が候補に入らないときは催促を止める() {
        // 払ったのは漢字でカナの無い会社。候補に挙がるのは、金額が合う・名前が少し似た別の会社だけ
        let paid = |id: &str, amount| rec(id, "株式会社架空緑化", "", amount);
        let cases = [
            // 一部だけ払った
            (vec![paid("1", 220_000)], 110_000, SORA, SORA_KANA, 110_000),
            // 2 件をまとめて払った
            (
                vec![paid("1", 110_000), paid("2", 55_000)],
                165_000,
                SORA,
                SORA_KANA,
                165_000,
            ),
            // 手数料を引いて払った (似た名前の会社だけが候補)
            (
                vec![paid("1", 110_000)],
                109_560,
                "株式会社カクウリヨクチ",
                "カクウリヨクチ",
                300_000,
            ),
        ];
        for (mut recs, amount, other, kana, other_amount) in cases {
            recs.push(rec("9", other, kana, other_amount));
            let deps = vec![dep("d1", day(2026, 12, 1), amount, "カ）カクウリヨクカ")];
            let rep = run(&deps, &recs);
            assert_ne!(rep.results[0].verdict, Verdict::Matched, "{amount}");
            assert!(reminded(&deps, &recs).is_empty(), "{amount}");
        }
        // 入金が 1 件も無ければ、文面は出る (止めすぎていない)
        assert_eq!(reminded(&[], &[paid("1", 110_000)]), ["1"]);
    }

    #[test]
    fn カナの無い会社は_ほかの会社の決まっていない入金でも止める() {
        // d1 はソラの一部入金 (名前で結び付く)。ハナミチはカナで照らせて額も違うので出る。漢字だけの会社は出さない
        let recs = vec![
            rec("1", "株式会社架空緑化", "", 80_000),
            rec("2", "株式会社ハナミチ", "ハナミチ", 70_000),
            rec("3", SORA, SORA_KANA, 200_000),
        ];
        let deps = vec![dep("d1", day(2026, 12, 1), 60_000, "ユ）テストソラ")];
        assert_eq!(reminded(&deps, &recs), ["2"]);
    }

    #[test]
    fn 宙に浮いた入金と同じ額か足して同じ額なら止める() {
        let recs = vec![
            rec("2", "株式会社ハナミチ", "ハナミチ", 70_000),
            rec("3", SORA, SORA_KANA, 200_000),
        ];
        let sora = |id: &str, amount| dep(id, day(2026, 12, 1), amount, "ユ）テストソラ");
        assert!(reminded(&[sora("d1", 70_000)], &recs).is_empty());
        assert!(reminded(&[sora("d1", 40_000), sora("d2", 30_000)], &recs).is_empty());
        assert_eq!(reminded(&[sora("d1", 40_000)], &recs), ["2"]);
    }

    #[test]
    fn ほかの請求に割り当てた入金でも_足して合えば催促しない() {
        // 11 万と 16.5 万の 2 件を払ったとも、27.5 万を 2 回に分けて払ったとも読める
        let recs = vec![
            rec("1", MIDORI, MIDORI_KANA, 275_000),
            rec("2", MIDORI, MIDORI_KANA, 110_000),
            rec("3", MIDORI, MIDORI_KANA, 165_000),
        ];
        let deps = |fee: Yen| {
            vec![
                dep("d1", day(2026, 12, 1), 110_000 - fee, "カ）テストミドリ"),
                dep("d2", day(2026, 12, 2), 165_000 - fee, "カ）テストミドリ"),
            ]
        };
        assert!(reminded(&deps(0), &recs).is_empty());
        assert!(reminded(&deps(440), &recs).is_empty());
        // 発行日より前の入金なら、この請求の支払いではない
        let mut later = recs.clone();
        later[0].issued_on = Some(day(2026, 12, 5));
        assert_eq!(reminded(&deps(0), &later), ["1"]);
    }

    #[test]
    fn 払っていない会社には_ほかの会社の入金があっても催促の文面が出る() {
        let mut paid = rec("2", SORA, SORA_KANA, 110_000);
        paid.invoice_no = Some("T-90002".into());
        let recs = vec![rec("1", "株式会社ハナミチ", "ハナミチ", 110_000), paid];
        let deps = vec![dep("d1", day(2026, 12, 1), 110_000, "ユ）テストソラ")];
        assert_eq!(reminded(&deps, &recs), ["1"]);
        // 同じ会社でも、足して合わない額なら出る
        let recs = vec![
            rec("1", MIDORI, MIDORI_KANA, 70_000),
            rec("2", MIDORI, MIDORI_KANA, 110_000),
        ];
        let deps = vec![dep("d1", day(2026, 12, 1), 110_000, "カ）テストミドリ")];
        assert_eq!(reminded(&deps, &recs), ["1"]);
    }

    #[test]
    fn 別の会社の名義でまとめて払った分には催促しない() {
        let sora = |id: &str, amount| rec(id, SORA, SORA_KANA, amount);
        let hana = |id: &str, amount| rec(id, "株式会社ハナミチ", "ハナミチ", amount);
        let paid = |id: &str, amount| dep(id, day(2026, 12, 1), amount, "ユ）テストソラ");
        // ソラの名義で、ソラとハナミチの 2 社分 (手数料を引いた形・同じ額どうしも)
        for (s, h, amount) in [
            (110_000, 330_000, 440_000),
            (110_000, 330_000, 439_560),
            (330_000, 330_000, 660_000),
        ] {
            let recs = [sora("s", s), hana("h", h)];
            assert!(
                reminded(&[paid("d1", amount)], &recs).is_empty(),
                "{amount}"
            );
        }
        // 2 回に分けて払っても同じ
        let recs = [sora("s", 110_000), hana("h", 330_000)];
        assert!(reminded(&[paid("d1", 200_000), paid("d2", 240_000)], &recs).is_empty());
        // 3 社分
        let recs = [
            sora("s", 110_000),
            hana("h", 330_000),
            rec("m", MIDORI, MIDORI_KANA, 220_000),
        ];
        assert!(reminded(&[paid("d1", 660_000)], &recs).is_empty());
        // ソラの払い過ぎの余りにハナミチの請求が入らなければ、ハナミチの分は払われていない
        let recs = [sora("s", 110_000), hana("h", 330_000)];
        assert_eq!(reminded(&[paid("d1", 150_000)], &recs), ["h"]);
        // ソラの請求どうしのまとめ払いで説明できるときも、ハナミチには出す
        let recs = [
            sora("s1", 110_000),
            sora("s2", 220_000),
            sora("s3", 330_000),
            hana("h", 70_000),
        ];
        assert_eq!(reminded(&[paid("d1", 330_000)], &recs), ["h"]);
    }

    #[test]
    fn 数えきれないときは催促しない() {
        let recs = vec![rec("1", MIDORI, MIDORI_KANA, 999_999_999)];
        let deps: Vec<Deposit> = (0..40)
            .map(|i| {
                dep(
                    &format!("d{i}"),
                    day(2026, 12, 1),
                    50_000_000 + i * 10_007,
                    "ヤマダ タロウ",
                )
            })
            .collect();
        let pool: Vec<(usize, Yen)> = deps.iter().map(|d| d.amount).enumerate().collect();
        assert!(matches!(
            could_pay(999_999_999, &pool, &[], 0, 1_000, Until(None)),
            CouldPay::TooMany
        ));
        assert!(reminded(&deps, &recs).is_empty());
    }

    /// 架空の請求と払い方を作り、払った請求に催促の文面が出ないことを数で確かめる
    #[test]
    fn 払った請求には催促の文面が出ない_乱数() {
        let mut seed: u64 = 20_261_230;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) as usize % n
        };
        let names = [
            (MIDORI, MIDORI_KANA, "カ）テストミドリ"),
            ("株式会社ハナミチ", "ハナミチ", "カ）ハナミチ"),
            ("株式会社架空緑化", "", "カ）カクウリヨクカ"),
        ];
        let mut shown = 0;
        for round in 0..3_000 {
            let (mut recs, mut deps, mut paid) = (vec![], vec![], vec![]);
            // 会社ごとの、払っていない請求の 1 件目 (番号, 額, 名義)
            let mut open: Vec<(String, Yen, &str)> = vec![];
            for (c, (company, kana, payer)) in names.iter().enumerate().take(1 + next(3)) {
                let amounts: Vec<Yen> = (0..1 + next(3))
                    .map(|_| 55_000 * (1 + next(6)) as Yen)
                    .collect();
                for (k, a) in amounts.iter().enumerate() {
                    recs.push(rec(&format!("{c}{k}"), company, kana, *a));
                }
                let payer = match next(4) {
                    0 => format!("{payer} ヤマダ"),
                    1 => "ヤマダ タロウ".to_string(),
                    _ => payer.to_string(),
                };
                let mut pay = |amount: Yen| {
                    let id = format!("d{}", deps.len());
                    deps.push(dep(&id, day(2026, 12, 1), amount, &payer));
                };
                let mut k = 0;
                while k < amounts.len() {
                    let fee = [0, 440, 880][next(3)];
                    match next(4) {
                        // 払っていない
                        0 => {
                            let id = format!("{c}{k}");
                            if !open.iter().any(|o| o.2 == names[c].2) {
                                open.push((id, amounts[k], names[c].2));
                            }
                        }
                        1 => {
                            pay(amounts[k] - fee);
                            paid.push(format!("{c}{k}"));
                        }
                        // 2 回に分ける
                        2 => {
                            let part = 11_000 * (1 + next(4)) as Yen;
                            pay(part - fee);
                            pay(amounts[k] - part);
                            paid.push(format!("{c}{k}"));
                        }
                        // 次の 1 件とまとめる
                        _ => {
                            let more = amounts.get(k + 1).copied();
                            pay(amounts[k] + more.unwrap_or(0) - fee);
                            paid.push(format!("{c}{k}"));
                            if more.is_some() {
                                k += 1;
                                paid.push(format!("{c}{k}"));
                            }
                        }
                    }
                    k += 1;
                }
            }
            // 残った会社の分を、1 社の名義でまとめて払う。合計が、名義の会社の請求 (か、その足し算) と
            // 同じ額になる形は作らない (名義も額も合うので、その請求の入金と見分けられない)
            let full = open.iter().map(|o| o.1).sum::<Yen>();
            let own_sum = open.first().is_some_and(|o| {
                recs.iter()
                    .filter(|r| r.deal_id[..1] == o.0[..1])
                    .fold(vec![0], |sums: Vec<Yen>, r| {
                        let more: Vec<Yen> = sums.iter().map(|s| s + r.amount).collect();
                        [sums, more].concat()
                    })
                    .contains(&full)
            });
            if open.len() >= 2 && !own_sum && next(2) == 0 {
                let total = full - [0, 440][next(2)];
                deps.push(dep("x", day(2026, 12, 2), total, open[0].2));
                paid.extend(open.into_iter().map(|o| o.0));
            }
            let out = reminded(&deps, &recs);
            shown += out.len();
            for id in &out {
                assert!(!paid.contains(id), "{round}: {id} {recs:?} {deps:?}");
            }
        }
        // 止めすぎて 1 件も出ない、ではない
        assert!(shown > 100, "{shown}");
    }
}
