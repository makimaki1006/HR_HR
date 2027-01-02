//! アポの質の判定 (MiniMax)。プロンプトは `prompt.md` (差し替え用)、出力の読み取りと区分の決定はここ。
//!
//! 点数と区分は MiniMax の自己申告を使わず、条件の有無から決める (点数 = 該当した条件の数、区分は下の規則)。
//!
//! 揺れを抑えるために (2026-12-30):
//! - 同じ文字起こしを最大 3 回判定し (`VOTES`)、条件と層を 1 つずつ数えて 2 回以上出たものだけを採る (多数決)。
//!   最初の 2 回が条件・層とも全部同じなら、3 回目は結果を変えないので呼ばない。
//! - 判定できた回が 2 回だけなら、2 回とも出たものだけを採る (割れたら出ていない扱い)。1 回以下なら判定できない (後でやり直す)。
//! - 条件・層を「ある」と答えるときは先方の発言の番号 (`turn`) を必ず付けさせ、その番号の発言が
//!   渡した文字起こしにあり、先方の発言であることをコードで確かめる。合わなければその回は「ない」と数える。

use serde_json::Value;

use crate::crm::talk_review::judge::{Completer, JudgeError};
use crate::crm::talk_review::lang::{find_foreign, FALLBACK_TEXT};
use crate::crm::talk_review::types::TalkTurn;

pub const PROMPT: &str = include_str!("prompt.md");

/// 区分が「同席推奨」になる点数 (仮。2026-12-30 に 4 から 3 へ)
pub const ATTEND_MIN_SCORE: u32 = 3;
/// 1 件の判定で MiniMax を呼ぶ回数の上限 (多数決の票の数)
pub const VOTES: usize = 3;
/// 文字起こしを前から切る文字数
pub const MAX_TRANSCRIPT_CHARS: usize = 20_000;
const MAX_QUOTE_CHARS: usize = 80;
const MAX_REASON_CHARS: usize = 300;

/// (キー, 通知に出す表示名)
pub const CONDITIONS: [(&str, &str); 5] = [
    ("budget", "予算の金額の目安"),
    ("timing", "入社時期が3か月以内"),
    ("decision_maker", "経営層・部長所長級"),
    ("vacancy_reason", "募集背景が欠員"),
    ("competing", "検討中の他サービスあり"),
];

/// (キー, 表示名)
pub const LAYERS: [(&str, &str); 5] = [
    ("not_recruiting", "募集していない"),
    ("no_budget", "費用をかけられない"),
    ("hq_managed", "本社一括管理"),
    ("success_fee_only", "成果報酬型のみ"),
    ("no_issue", "課題なし"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grade {
    Warning,
    Normal,
    Attend,
}

impl Grade {
    /// HubSpot の選択肢の内部値 (`scripts/ensure_apo_ai_properties.py` と同じ)
    pub fn value(self) -> &'static str {
        match self {
            Grade::Warning => "warning",
            Grade::Normal => "normal",
            Grade::Attend => "attend",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Grade::Warning => "警告",
            Grade::Normal => "通常",
            Grade::Attend => "同席推奨",
        }
    }
}

/// アポ化しない層があれば警告、点数が `ATTEND_MIN_SCORE` 以上なら同席推奨、それ以外は通常
pub fn grade_of(score: u32, excluded: &[&'static str]) -> Grade {
    if !excluded.is_empty() {
        Grade::Warning
    } else if score >= ATTEND_MIN_SCORE {
        Grade::Attend
    } else {
        Grade::Normal
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConditionResult {
    pub key: &'static str,
    pub label: &'static str,
    pub present: bool,
    pub quote: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApoJudgement {
    pub conditions: Vec<ConditionResult>,
    /// 該当したアポ化しない層のキー (`LAYERS` の順)
    pub excluded_keys: Vec<&'static str>,
    /// 上の層の根拠にした先方の発言 (`excluded_keys` と同じ並び)
    pub excluded_quotes: Vec<String>,
    pub score: u32,
    pub grade: Grade,
    pub reason: String,
    /// 票の割れ方 (記録用。書き込みには使わない)
    pub tally: Tally,
}

/// 判定に失敗した種類
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailKind {
    /// MiniMax の枠切れ・混雑 (429・402・`base_resp` の 2056 など)。間をあけて後でやり直す
    Quota,
    /// 通信の失敗・5xx・応答が読めない。間をあけて後でやり直す
    Connection,
    /// 答えの形が崩れた (JSON が読めない・項目が欠ける)
    Shape,
}

impl FailKind {
    pub fn key(self) -> &'static str {
        match self {
            FailKind::Quota => "quota",
            FailKind::Connection => "connection",
            FailKind::Shape => "shape",
        }
    }
}

/// `JudgeError` の種類を分ける (理由の文字は `MiniMaxJudge::complete_json` が作る)
pub fn classify(e: &JudgeError) -> FailKind {
    match e {
        JudgeError::NotConfigured => FailKind::Connection,
        JudgeError::Transient(m) => {
            let m = m.trim();
            if m.starts_with("http 429")
                || m.starts_with("http 402")
                || m.starts_with("base_resp 2056")
                || m.starts_with("base_resp 1002")
                || m.starts_with("base_resp 1008")
            {
                FailKind::Quota
            } else if m == "json" || m.contains("shape") {
                FailKind::Shape
            } else {
                FailKind::Connection
            }
        }
    }
}

/// 票の割れ方と失敗の内訳
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tally {
    /// 判定できた回の数
    pub votes: u8,
    /// MiniMax を呼んだ回数
    pub calls: u8,
    /// 条件ごとに「ある」と数えた回の数 (`CONDITIONS` の順)
    pub present: [u8; 5],
    /// 層ごとに「ある」と数えた回の数 (`LAYERS` の順)
    pub layers: [u8; 5],
    /// 根拠の発言番号が合わず「ない」と数え直した数 (全部の回の合計)
    pub dropped: u32,
    /// 失敗した回の種類
    pub failures: Vec<FailKind>,
}

impl Tally {
    /// 記録に出す票の割れ方 (例: `budget:2/3 timing:0/3 ... no_issue:1/3`)。層は 1 票以上のものだけ
    pub fn votes_text(&self) -> String {
        let n = self.votes;
        let mut parts: Vec<String> = CONDITIONS
            .iter()
            .zip(self.present)
            .map(|((k, _), c)| format!("{k}:{c}/{n}"))
            .collect();
        parts.extend(
            LAYERS
                .iter()
                .zip(self.layers)
                .filter(|(_, c)| *c > 0)
                .map(|((k, _), c)| format!("{k}:{c}/{n}")),
        );
        parts.join(" ")
    }

    /// 記録に出す失敗の内訳 (例: `shape:1 quota:1`)。無ければ空
    pub fn failures_text(&self) -> String {
        failures_text(&self.failures)
    }
}

pub fn failures_text(f: &[FailKind]) -> String {
    [FailKind::Quota, FailKind::Connection, FailKind::Shape]
        .iter()
        .filter_map(|k| {
            let n = f.iter().filter(|x| *x == k).count();
            (n > 0).then(|| format!("{}:{n}", k.key()))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 判定できなかった (2 票そろわなかった)
#[derive(Debug, Clone, PartialEq)]
pub struct JudgeFailure {
    /// やり直しの扱いを決める種類。枠切れ > 接続 > 形 の順で 1 つ
    pub kind: FailKind,
    pub tally: Tally,
}

impl ApoJudgement {
    /// HubSpot の `apo_ai_reason` (複数行テキスト) に書く文面
    pub fn reason_text(&self) -> String {
        let mut s = format!("区分: {} / 点数: {}/5\n", self.grade.label(), self.score);
        for c in &self.conditions {
            s.push_str(if c.present { "○ " } else { "× " });
            s.push_str(c.label);
            if let Some(q) = c.quote.as_deref().filter(|_| c.present) {
                s.push_str(&format!("「{q}」"));
            }
            s.push('\n');
        }
        if !self.excluded_keys.is_empty() {
            let names: Vec<&str> = LAYERS
                .iter()
                .filter(|(k, _)| self.excluded_keys.contains(k))
                .map(|(_, n)| *n)
                .collect();
            s.push_str(&format!("アポ化しない層: {}\n", names.join("、")));
        }
        s.push_str(&format!("理由: {}", self.reason));
        s
    }
}

fn clip(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

/// 1 回の判定 (1 票)
#[derive(Debug, Clone, PartialEq)]
pub struct Vote {
    pub present: [bool; 5],
    pub quotes: [Option<String>; 5],
    pub layers: [bool; 5],
    pub layer_quotes: [Option<String>; 5],
    pub reason: String,
    /// 根拠の番号が合わず「ない」とした数
    pub dropped: u32,
}

fn turn_no(v: Option<&Value>) -> Option<u32> {
    match v? {
        Value::Number(n) => n.as_u64().and_then(|n| u32::try_from(n).ok()),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// 根拠の発言番号が、渡した文字起こしの先方の発言か。合えばその発言を返す
fn customer_turn(turns: &[TalkTurn], n: Option<u32>) -> Option<&TalkTurn> {
    let n = n?;
    turns.iter().find(|t| t.n == n && t.speaker == "customer")
}

/// モデルの JSON を 1 票として読む。条件が欠けている・present が真偽値でない・JSON の形が違うときは `None`。
/// `turns` はモデルに渡した (切った後の) 文字起こし。「ある」でも根拠の番号が先方の発言でなければ「ない」にする
pub fn parse_vote(v: &Value, turns: &[TalkTurn]) -> Option<Vote> {
    let conds = v.get("conditions")?.as_object()?;
    let mut vote = Vote {
        present: [false; 5],
        quotes: Default::default(),
        layers: [false; 5],
        layer_quotes: Default::default(),
        reason: clip(
            v.get("reason").and_then(Value::as_str).unwrap_or(""),
            MAX_REASON_CHARS,
        ),
        dropped: 0,
    };
    for (i, (key, _)) in CONDITIONS.iter().enumerate() {
        let c = conds.get(*key)?;
        if !c.get("present")?.as_bool()? {
            continue;
        }
        let Some(t) = customer_turn(turns, turn_no(c.get("turn"))) else {
            vote.dropped += 1;
            continue;
        };
        vote.present[i] = true;
        // 引用はその発言の中にあればそのまま、無ければ発言そのもの
        let q = c
            .get("quote")
            .and_then(Value::as_str)
            .map(|q| clip(q, MAX_QUOTE_CHARS))
            .filter(|q| !q.is_empty() && t.text.contains(q.as_str()));
        vote.quotes[i] = Some(q.unwrap_or_else(|| clip(&t.text, MAX_QUOTE_CHARS)));
    }
    let layers = v.get("excluded_layers")?.as_array()?;
    for l in layers {
        // 知らない名前は無視する (絞り込みすぎない)。根拠の番号の無い答え (名前だけ) も数えない
        let Some(name) = l.get("layer").and_then(Value::as_str) else {
            vote.dropped += 1;
            continue;
        };
        let Some(i) = LAYERS.iter().position(|(k, _)| *k == name) else {
            continue;
        };
        if let Some(t) = customer_turn(turns, turn_no(l.get("turn"))) {
            vote.layers[i] = true;
            // 層は引用を答えさせていないので、その番号の発言そのものを残す
            vote.layer_quotes[i].get_or_insert_with(|| clip(&t.text, MAX_QUOTE_CHARS));
        } else {
            vote.dropped += 1;
        }
    }
    Some(vote)
}

/// 判定できた票から結果を決める。2 票以上で「ある」のものだけを採る
pub fn decide(votes: &[Vote], source: &str, calls: u8, failures: Vec<FailKind>) -> ApoJudgement {
    let mut tally = Tally {
        votes: votes.len() as u8,
        calls,
        dropped: votes.iter().map(|v| v.dropped).sum(),
        failures,
        ..Default::default()
    };
    for v in votes {
        for i in 0..5 {
            tally.present[i] += u8::from(v.present[i]);
            tally.layers[i] += u8::from(v.layers[i]);
        }
    }
    let present: Vec<bool> = tally.present.iter().map(|c| *c >= 2).collect();
    let layers: Vec<bool> = tally.layers.iter().map(|c| *c >= 2).collect();
    let conditions: Vec<ConditionResult> = CONDITIONS
        .iter()
        .enumerate()
        .map(|(i, (key, label))| ConditionResult {
            key,
            label,
            present: present[i],
            quote: present[i]
                .then(|| votes.iter().find_map(|v| v.quotes[i].clone()))
                .flatten(),
        })
        .collect();
    let excluded_keys: Vec<&'static str> = LAYERS
        .iter()
        .zip(&layers)
        .filter(|(_, on)| **on)
        .map(|((k, _), _)| *k)
        .collect();
    let excluded_quotes = (0..LAYERS.len())
        .filter(|&i| layers[i])
        .map(|i| (votes.iter().find_map(|v| v.layer_quotes[i].clone())).unwrap_or_default())
        .collect();
    // 理由の文は、結果と食い違いの少ない回で、日本語だけのもの
    let distance = |v: &Vote| {
        (0..5)
            .filter(|&i| v.present[i] != present[i] || v.layers[i] != layers[i])
            .count()
    };
    let reason = votes
        .iter()
        .filter(|v| !v.reason.is_empty() && find_foreign(&v.reason, source).is_none())
        .min_by_key(|v| distance(v))
        .map(|v| v.reason.clone())
        .unwrap_or_else(|| FALLBACK_TEXT.to_string());
    let score = present.iter().filter(|p| **p).count() as u32;
    ApoJudgement {
        grade: grade_of(score, &excluded_keys),
        conditions,
        excluded_keys,
        excluded_quotes,
        score,
        reason,
        tally,
    }
}

/// モデルに渡す文字起こし (前から `MAX_TRANSCRIPT_CHARS` 字まで)。
/// 入りきらない発言は、残りの字数に収まるところで切って入れ、そこで終える
/// (最初の発言 1 つで上限を超えても、空の文字起こしを渡さない)
pub fn included_turns(turns: &[TalkTurn]) -> Vec<TalkTurn> {
    let mut len = 0;
    let mut out = Vec::new();
    for t in turns {
        let line = turn_line(t).chars().count();
        if len + line <= MAX_TRANSCRIPT_CHARS {
            len += line;
            out.push(t.clone());
            continue;
        }
        // 番号・話し手・改行の分を除いた、本文に使える残りの字数
        let overhead = line - t.text.chars().count();
        let room = MAX_TRANSCRIPT_CHARS.saturating_sub(len + overhead);
        if room > 0 {
            out.push(TalkTurn {
                text: t.text.chars().take(room).collect(),
                ..t.clone()
            });
        }
        break;
    }
    out
}

fn turn_line(t: &TalkTurn) -> String {
    format!(
        "{}. {}: {}\n",
        t.n,
        if t.speaker == "rep" { "営" } else { "先" },
        t.text
    )
}

pub fn build_prompt(turns: &[TalkTurn]) -> String {
    let tr: String = included_turns(turns).iter().map(turn_line).collect();
    PROMPT.replace("{{TRANSCRIPT}}", tr.trim_end())
}

fn same(a: &Vote, b: &Vote) -> bool {
    a.present == b.present && a.layers == b.layers
}

/// 同じ文字起こしを最大 `VOTES` 回判定して多数決で決める。
/// - 最初の 2 票が条件・層とも全部同じなら 3 回目は呼ばない。
/// - 枠切れ (`FailKind::Quota`) か接続の失敗 (`FailKind::Connection`) が出たらそこで呼ぶのをやめる
///   (枠切れは残りの呼び出しで枠を使わないため。接続の失敗は、応答が無いと 1 回で最大約 15 分
///   (`complete_json` の 300 秒 × 3 回) かかり、残りの票も同じになりやすいため)。
///   それまでに 2 票そろっていれば、その 2 票で決める (2 回とも出たものだけを採る)。
/// - 判定できた票が 2 票以上なら決める。1 票以下なら `JudgeFailure` (種類は 枠切れ > 接続 > 形 の順で 1 つ)
pub async fn judge_apo<C: Completer>(
    c: &C,
    turns: &[TalkTurn],
) -> Result<ApoJudgement, JudgeFailure> {
    let prompt = build_prompt(turns);
    let included = included_turns(turns);
    let source: String = turns
        .iter()
        .map(|t| t.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let mut votes: Vec<Vote> = Vec::new();
    let mut failures: Vec<FailKind> = Vec::new();
    let mut calls: u8 = 0;
    for _ in 0..VOTES {
        if votes.len() == 2 && same(&votes[0], &votes[1]) {
            break;
        }
        calls += 1;
        match c.complete(&prompt).await {
            Ok(v) => match parse_vote(&v, &included) {
                Some(vote) => votes.push(vote),
                None => failures.push(FailKind::Shape),
            },
            Err(e) => {
                let k = classify(&e);
                failures.push(k);
                if matches!(k, FailKind::Quota | FailKind::Connection) {
                    break;
                }
            }
        }
    }
    if votes.len() >= 2 {
        return Ok(decide(&votes, &source, calls, failures));
    }
    let kind = [FailKind::Quota, FailKind::Connection, FailKind::Shape]
        .into_iter()
        .find(|k| failures.contains(k))
        .unwrap_or(FailKind::Shape);
    let tally = Tally {
        votes: votes.len() as u8,
        calls,
        failures,
        ..Default::default()
    };
    Err(JudgeFailure { kind, tally })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    fn turns() -> Vec<TalkTurn> {
        let t = |n, sp: &str, text: &str| TalkTurn {
            n,
            speaker: sp.into(),
            text: text.into(),
        };
        vec![
            t(1, "rep", "採用の背景を教えてください"),
            t(
                2,
                "customer",
                "退職者が出たので補充です。予算は月30万円ほど",
            ),
            t(3, "rep", "社長様でいらっしゃいますか"),
            t(
                4,
                "customer",
                "はい、代表の者です。ほかの会社にも話を聞いています",
            ),
            t(5, "customer", "いまは特に困っていないです"),
        ]
    }

    /// 予算・決裁者・欠員・他社検討が「ある」(根拠はどれも先方の発言)
    fn good() -> Value {
        json!({
            "conditions": {
                "budget": {"present": true, "turn": 2, "quote": "予算は月30万円ほど"},
                "timing": {"present": false, "turn": null, "quote": null},
                "decision_maker": {"present": true, "turn": 4, "quote": "代表の者です"},
                "vacancy_reason": {"present": true, "turn": 2, "quote": "退職者が出た"},
                "competing": {"present": true, "turn": 4, "quote": "ほかの会社にも話を聞いています"}
            },
            "excluded_layers": [],
            "reason": "予算と背景が具体的に出ています。"
        })
    }

    fn vote(v: &Value) -> Vote {
        parse_vote(v, &turns()).unwrap()
    }

    fn src() -> String {
        turns()
            .iter()
            .map(|t| t.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn score_and_grade_come_from_conditions() {
        let j = decide(&[vote(&good()), vote(&good())], &src(), 2, vec![]);
        assert_eq!(j.score, 4);
        assert_eq!(j.grade, Grade::Attend);
        assert_eq!(j.grade.value(), "attend");
        assert_eq!(j.conditions[1].quote, None);
        assert_eq!(
            j.tally.votes_text(),
            "budget:2/2 timing:0/2 decision_maker:2/2 vacancy_reason:2/2 competing:2/2"
        );
    }

    #[test]
    fn grade_thresholds() {
        // 2026-12-30: 同席推奨は 3 点から。層があれば点数によらず警告
        assert_eq!(grade_of(2, &[]), Grade::Normal);
        assert_eq!(grade_of(3, &[]), Grade::Attend);
        assert_eq!(grade_of(5, &["no_issue"]), Grade::Warning);
        assert_eq!(grade_of(3, &["no_issue"]), Grade::Warning);
        assert_eq!(grade_of(0, &[]), Grade::Normal);
    }

    #[test]
    fn a_condition_needs_a_customer_turn_that_exists() {
        let mut v = good();
        // 営業の発言を根拠にした
        v["conditions"]["decision_maker"]["turn"] = json!(3);
        // 無い番号
        v["conditions"]["budget"]["turn"] = json!(99);
        // 番号が無い
        v["conditions"]["competing"]["turn"] = json!(null);
        // 番号は文字でも読む
        v["conditions"]["vacancy_reason"]["turn"] = json!("2");
        let x = vote(&v);
        assert_eq!(x.present, [false, false, false, true, false]);
        assert_eq!(x.dropped, 3);
        assert_eq!(x.quotes[3].as_deref(), Some("退職者が出た"));
    }

    #[test]
    fn a_quote_not_in_the_turn_is_replaced_by_the_turn_itself() {
        let mut v = good();
        v["conditions"]["budget"]["quote"] = json!("月100万円まで出せます");
        let x = vote(&v);
        assert!(x.present[0]);
        assert_eq!(
            x.quotes[0].as_deref(),
            Some("退職者が出たので補充です。予算は月30万円ほど")
        );
    }

    #[test]
    fn a_layer_needs_a_customer_turn_and_unknown_or_bare_names_are_ignored() {
        let mut v = good();
        v["excluded_layers"] = json!([
            {"layer": "no_issue", "turn": 5},
            {"layer": "hq_managed", "turn": 3},
            {"layer": "something_new", "turn": 5},
            "not_recruiting"
        ]);
        let x = vote(&v);
        assert_eq!(x.layers, [false, false, false, false, true]);
        // 営業の発言を根拠にした層と、番号の無い層
        assert_eq!(x.dropped, 2);
        let j = decide(&[x.clone(), x], &src(), 2, vec![]);
        assert_eq!(j.excluded_keys, vec!["no_issue"]);
        assert_eq!(j.grade, Grade::Warning);
        assert!(j.reason_text().contains("アポ化しない層: 課題なし"));
    }

    #[test]
    fn majority_takes_what_appears_two_or_more_times() {
        let mut a = good();
        a["excluded_layers"] = json!([{"layer": "no_issue", "turn": 5}]);
        let mut b = good();
        b["conditions"]["competing"] = json!({"present": false, "turn": null, "quote": null});
        let mut c = good();
        c["conditions"]["competing"] = json!({"present": false, "turn": null, "quote": null});
        c["conditions"]["timing"] = json!({"present": true, "turn": 4, "quote": "代表"});
        let j = decide(&[vote(&a), vote(&b), vote(&c)], &src(), 3, vec![]);
        // 他社検討は 1/3、時期は 1/3、層は 1/3 なので採らない
        let on: Vec<bool> = j.conditions.iter().map(|c| c.present).collect();
        assert_eq!(on, [true, false, true, true, false]);
        assert!(j.excluded_keys.is_empty());
        assert_eq!(j.score, 3);
        assert_eq!(j.grade, Grade::Attend);
        assert_eq!(
            j.tally.votes_text(),
            "budget:3/3 timing:1/3 decision_maker:3/3 vacancy_reason:3/3 competing:1/3 no_issue:1/3"
        );
    }

    #[test]
    fn with_two_votes_a_split_counts_as_absent() {
        let mut b = good();
        b["conditions"]["budget"] = json!({"present": false, "turn": null, "quote": null});
        let j = decide(&[vote(&good()), vote(&b)], &src(), 3, vec![FailKind::Shape]);
        assert!(!j.conditions[0].present);
        assert_eq!(j.score, 3);
        assert_eq!(j.tally.failures_text(), "shape:1");
    }

    #[test]
    fn reason_comes_from_a_japanese_vote_closest_to_the_result() {
        let mut a = good();
        a["reason"] = json!("这个电话很好");
        let mut b = good();
        b["reason"] = json!("理由その二");
        let j = decide(&[vote(&a), vote(&b)], &src(), 2, vec![]);
        assert_eq!(j.reason, "理由その二");
        let j = decide(&[vote(&a), vote(&a)], &src(), 2, vec![]);
        assert_eq!(j.reason, FALLBACK_TEXT);
    }

    #[test]
    fn reason_text_has_marks_quotes_and_reason() {
        let t = decide(&[vote(&good()), vote(&good())], &src(), 2, vec![]).reason_text();
        assert_eq!(
            t,
            "区分: 同席推奨 / 点数: 4/5\n○ 予算の金額の目安「予算は月30万円ほど」\n× 入社時期が3か月以内\n○ 経営層・部長所長級「代表の者です」\n○ 募集背景が欠員「退職者が出た」\n○ 検討中の他サービスあり「ほかの会社にも話を聞いています」\n理由: 予算と背景が具体的に出ています。"
        );
    }

    #[test]
    fn invalid_shapes_are_rejected() {
        let mut v = good();
        v["conditions"]["budget"]["present"] = json!("yes");
        assert!(parse_vote(&v, &turns()).is_none());
        let mut v = good();
        v["conditions"].as_object_mut().unwrap().remove("timing");
        assert!(parse_vote(&v, &turns()).is_none());
        let mut v = good();
        v["excluded_layers"] = json!("none");
        assert!(parse_vote(&v, &turns()).is_none());
        assert!(parse_vote(&json!([]), &turns()).is_none());
    }

    #[test]
    fn prompt_embeds_the_transcript_and_asks_for_turns() {
        let p = build_prompt(&turns());
        assert!(p.contains("2. 先: 退職者が出たので補充です。予算は月30万円ほど"));
        assert!(p.contains("\"turn\""));
        assert!(!p.contains("{{TRANSCRIPT}}"));
    }

    #[test]
    fn turns_cut_from_the_prompt_cannot_be_evidence() {
        let long = "あ".repeat(MAX_TRANSCRIPT_CHARS);
        let mut t = turns();
        t.push(TalkTurn {
            n: 6,
            speaker: "customer".into(),
            text: long,
        });
        t.push(TalkTurn {
            n: 7,
            speaker: "customer".into(),
            text: "来月入社予定です".into(),
        });
        // 6 は残りの字数で切って入り、7 は入らない
        let inc = included_turns(&t);
        assert_eq!(inc.len(), 6);
        let mut v = good();
        v["conditions"]["timing"] = json!({"present": true, "turn": 7, "quote": null});
        assert!(!parse_vote(&v, &inc).unwrap().present[1]);
    }

    #[test]
    fn errors_are_classified() {
        let t = |m: &str| classify(&JudgeError::Transient(m.into()));
        assert_eq!(t("http 429"), FailKind::Quota);
        assert_eq!(t("http 402"), FailKind::Quota);
        assert_eq!(t("base_resp 2056"), FailKind::Quota);
        assert_eq!(t("base_resp 1002"), FailKind::Quota);
        assert_eq!(t("json"), FailKind::Shape);
        assert_eq!(t("send: connection reset"), FailKind::Connection);
        assert_eq!(t("http 503"), FailKind::Connection);
        assert_eq!(t("body"), FailKind::Connection);
        assert_eq!(classify(&JudgeError::NotConfigured), FailKind::Connection);
    }

    /// 返す答えを順に並べた偽の MiniMax。呼ばれた回数を数える
    struct Fake(Mutex<Vec<Result<Value, JudgeError>>>, Mutex<usize>);
    impl Fake {
        fn new(v: Vec<Result<Value, JudgeError>>) -> Self {
            Self(Mutex::new(v), Mutex::new(0))
        }
        fn calls(&self) -> usize {
            *self.1.lock().unwrap()
        }
    }
    impl Completer for Fake {
        async fn complete(&self, _: &str) -> Result<Value, JudgeError> {
            *self.1.lock().unwrap() += 1;
            let mut q = self.0.lock().unwrap();
            if q.is_empty() {
                return Err(JudgeError::Transient("send: empty".into()));
            }
            q.remove(0)
        }
    }

    fn quota() -> Result<Value, JudgeError> {
        Err(JudgeError::Transient("base_resp 2056".into()))
    }

    #[tokio::test]
    async fn two_agreeing_votes_skip_the_third_call() {
        let f = Fake::new(vec![Ok(good()), Ok(good()), Ok(json!({}))]);
        let j = judge_apo(&f, &turns()).await.unwrap();
        assert_eq!(f.calls(), 2);
        assert_eq!((j.score, j.tally.votes, j.tally.calls), (4, 2, 2));
    }

    #[tokio::test]
    async fn disagreeing_votes_call_a_third_time_and_take_the_majority() {
        let mut b = good();
        b["conditions"]["budget"] = json!({"present": false, "turn": null, "quote": null});
        let f = Fake::new(vec![Ok(good()), Ok(b), Ok(good())]);
        let j = judge_apo(&f, &turns()).await.unwrap();
        assert_eq!(f.calls(), 3);
        assert!(j.conditions[0].present);
        assert_eq!(j.tally.present[0], 2);
    }

    #[tokio::test]
    async fn one_broken_answer_is_outvoted_by_two_good_ones() {
        let f = Fake::new(vec![Ok(json!({})), Ok(good()), Ok(good())]);
        let j = judge_apo(&f, &turns()).await.unwrap();
        assert_eq!(f.calls(), 3);
        assert_eq!((j.score, j.tally.votes), (4, 2));
        assert_eq!(j.tally.failures_text(), "shape:1");
    }

    #[tokio::test]
    async fn only_one_good_vote_is_a_failure_to_retry_later() {
        let f = Fake::new(vec![Ok(json!({})), Ok(good()), Ok(json!({}))]);
        let e = judge_apo(&f, &turns()).await.unwrap_err();
        assert_eq!(e.kind, FailKind::Shape);
        assert_eq!((e.tally.votes, e.tally.calls), (1, 3));
        let f = Fake::new(vec![
            Ok(good()),
            Err(JudgeError::Transient("http 503".into())),
            Err(JudgeError::Transient("send: reset".into())),
        ]);
        let e = judge_apo(&f, &turns()).await.unwrap_err();
        assert_eq!(e.kind, FailKind::Connection);
        // 接続の失敗が出たら残りの票は呼ばない
        assert_eq!(f.calls(), 2);
        assert_eq!(e.tally.failures_text(), "connection:1");
    }

    #[tokio::test]
    async fn a_connection_failure_stops_the_remaining_votes() {
        let f = Fake::new(vec![
            Err(JudgeError::Transient("send: timeout".into())),
            Ok(good()),
            Ok(good()),
        ]);
        let e = judge_apo(&f, &turns()).await.unwrap_err();
        assert_eq!(f.calls(), 1);
        assert_eq!(e.kind, FailKind::Connection);
        // 2 票そろった後の接続の失敗は、その 2 票で決める (2 回とも出たものだけを採る)
        let mut b = good();
        b["conditions"]["budget"] = json!({"present": false, "turn": null, "quote": null});
        let f = Fake::new(vec![
            Ok(good()),
            Ok(b),
            Err(JudgeError::Transient("http 503".into())),
        ]);
        let j = judge_apo(&f, &turns()).await.unwrap();
        assert_eq!(f.calls(), 3);
        assert!(!j.conditions[0].present);
        assert_eq!(j.tally.failures_text(), "connection:1");
    }

    #[test]
    fn a_first_turn_longer_than_the_limit_is_cut_not_dropped() {
        let t = vec![
            TalkTurn {
                n: 1,
                speaker: "customer".into(),
                text: "い".repeat(MAX_TRANSCRIPT_CHARS + 500),
            },
            TalkTurn {
                n: 2,
                speaker: "rep".into(),
                text: "はい".into(),
            },
        ];
        let inc = included_turns(&t);
        assert_eq!(inc.len(), 1);
        assert!(!inc[0].text.is_empty());
        assert!(build_prompt(&t).contains("1. 先: いい"));
        let total: usize = inc.iter().map(|t| turn_line(t).chars().count()).sum();
        assert!(total <= MAX_TRANSCRIPT_CHARS);
    }

    #[tokio::test]
    async fn quota_stops_calling_at_once() {
        let f = Fake::new(vec![quota(), Ok(good()), Ok(good())]);
        let e = judge_apo(&f, &turns()).await.unwrap_err();
        assert_eq!(f.calls(), 1);
        assert_eq!(e.kind, FailKind::Quota);
        // 形の崩れと枠切れが混ざっても、やり直しの扱いは枠切れ
        let f = Fake::new(vec![Ok(json!({})), quota(), Ok(good())]);
        let e = judge_apo(&f, &turns()).await.unwrap_err();
        assert_eq!(f.calls(), 2);
        assert_eq!(e.kind, FailKind::Quota);
    }

    #[tokio::test]
    async fn quota_after_two_split_votes_decides_with_the_two() {
        let mut b = good();
        b["conditions"]["budget"] = json!({"present": false, "turn": null, "quote": null});
        let f = Fake::new(vec![Ok(good()), Ok(b), quota()]);
        let j = judge_apo(&f, &turns()).await.unwrap();
        assert_eq!(f.calls(), 3);
        assert!(!j.conditions[0].present);
        assert_eq!(j.tally.failures_text(), "quota:1");
    }
}
