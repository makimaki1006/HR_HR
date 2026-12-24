//! 求人の自動作成 (2026-12-15、設計: `docs/architecture/jobgen-auto-draft-plan.html`)。
//!
//! 決定 (12-15 ユーザー): 2 段 (顧客の求人票だけで初稿 → 初回MTGを経て完全体)。完全体は初稿を土台に MTG で直す。
//! 裏で回し、結果は既存の監査 Turso の表 `jobgen_auto_runs` に置く。モデルは MiniMax (今の求人票生成の画面は Gemini のまま)。
//! 作るのは HRハッカー84列の本文だけ。速さは問わず、分担と再レビューで呼び出しを使ってよい。
//!
//! 工程: ①抜き書き (MTG を 1 万字ずつ並列) → ②事実 (8 項目、引用をコードで照合) → ③条件の言葉を整える・訴求 5 列を書く
//! → ④再レビュー (コードの検査 + LLM の指摘、引っかかった列は 2 回まで書き直す) → ⑤保存。
//! MiniMax は JSON の形を守らず、答える前に長く考えるので、答えは「行の形」で受け、上限を大きく取る (比較の実測、12-15)。
//! 単一インスタンス前提 (進み具合・同時実行の枠はプロセス内)。
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{Mutex, Semaphore};
use tower_sessions::Session;

use super::{fact_extract, hrhacker, mtg_digest, types as job_types};
use crate::{audit::AuditDb, crm::pending, AppState};

const BASE_URL: &str = "https://api.minimax.io/v1";
const DEFAULT_MODEL: &str = "MiniMax-M3";
/// MiniMax-M3 は答える前に 1 万トークン以上考えることがある。上限が小さいと考えるだけで尽きて答えが空になる (12-15 実測)。
/// 考えた分も含む上限。自動作成・案件からの初稿はこの値 (main と同じ)。
const MAX_TOKENS: u32 = 40_000;
/// 応募者ジャーニー診断だけの上限。長い答え (ペルソナ6人分) が 4 万で切れた (12-17) ため 8 万にする
/// (12-23 レビュー指摘 8: ほかの機能には効かせない)。
pub(super) const JOURNEY_MAX_TOKENS: u32 = 80_000;

/// 1 回の作成 (1 つの要求) で AI を呼べる回数と時間の上限 (12-23 レビュー指摘 8)。
/// 応募者ジャーニー診断の各要求だけが `CALL_BUDGET` を置く。置いていない機能には効かない。
pub(crate) struct CallBudget {
    used: std::sync::atomic::AtomicUsize,
    max_calls: usize,
    deadline: Instant,
}

impl CallBudget {
    pub(crate) fn new(max_calls: usize, max_time: Duration) -> Self {
        Self {
            used: std::sync::atomic::AtomicUsize::new(0),
            max_calls,
            deadline: Instant::now() + max_time,
        }
    }

    pub(crate) fn used(&self) -> usize {
        self.used.load(std::sync::atomic::Ordering::SeqCst)
    }
}

tokio::task_local! {
    pub(crate) static CALL_BUDGET: std::sync::Arc<CallBudget>;
}

/// AI を 1 回呼ぶ前に上限を確かめて数える。上限を置いていない要求では何もしない。
pub(crate) fn take_call_budget() -> Result<(), String> {
    CALL_BUDGET
        .try_with(|budget| {
            if Instant::now() >= budget.deadline {
                return Err("1 回の作成にかけてよい時間の上限を超えました".to_string());
            }
            let used = budget
                .used
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if used >= budget.max_calls {
                return Err(format!(
                    "1 回の作成で AI を呼べる回数の上限 ({} 回) を超えました",
                    budget.max_calls
                ));
            }
            Ok(())
        })
        .unwrap_or(Ok(()))
}
const CALL_TIMEOUT: Duration = Duration::from_secs(900);
/// これを過ぎても返らない呼び出しは、同じ依頼をもう 1 本送って先に返った方を使う。
const HEDGE_AFTER: Duration = Duration::from_secs(90);
const CHUNK_CHARS: usize = 10_000;
/// 指摘の箇所だけ直す回数。直す 1 回は数秒〜十数秒 (12-15 実測) なので 3 回まで。
const MAX_REWRITES: usize = 3;
/// 同時に回す件数 (MiniMax の枠を食い尽くさないように)。
const CONCURRENT_RUNS: usize = 2;
const POSTING_LIMIT: usize = 30_000;
const MTG_LIMIT: usize = 200_000;
const TITLE_LIMIT: usize = 60;

const FACT_LABELS: [(&str, &str); 8] = [
    ("salary", "給与・賃金"),
    ("working_hours", "勤務時間・就業時間"),
    ("holidays", "休日"),
    ("work_location", "所在地・就業場所"),
    ("employment_type", "雇用形態"),
    ("insurance", "保険"),
    ("allowances", "手当"),
    ("required_qualifications", "必須資格・応募資格"),
];

// ───────── MiniMax ─────────

/// 考える量。どの工程も「深く」を明示する (既定のままだと 9 分考えて答えが空になることがあった。
/// 浅くすると英語や記号が混じり、考えさせないと長い MTG から料金の話などを拾った。12-15 実測)。
#[derive(Clone, Copy)]
pub(super) enum Think {
    #[allow(dead_code)]
    Off,
    High,
}

pub(super) struct MiniMax {
    http: reqwest::Client,
    key: String,
    model: String,
    base_url: String,
    /// OpenAI の chat completions として送る (温度・max_tokens を送らず、使った量をログに出す)。
    openai: bool,
    /// 試し: Anthropic の Messages API として送る。
    anthropic: bool,
    /// OpenAI の考える量 (無ければ `JOURNEY_OPENAI_EFFORT`、既定 medium)。
    effort: Option<String>,
    /// 答えの上限 (考えた分を含む)。既定は `MAX_TOKENS`、ジャーニーだけ `JOURNEY_MAX_TOKENS`。
    max_tokens: u32,
}

impl MiniMax {
    /// モデルだけを替える (応募者ジャーニー診断は MiniMax-M4 を使う。12-19 手元の比べ方で、
    /// M3 は同じ依頼で3回とも韓国語・中国語が混じり、M4 は6回で簡体字1字だけだった)。
    /// 考える量を変える (OpenAI のモデルのときだけ効く)。
    pub(super) fn with_effort(mut self, effort: &str) -> Self {
        self.effort = Some(effort.to_string());
        self
    }

    pub(super) fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = max_tokens;
        self
    }

    /// ログに出す送り先の名前。
    fn provider_name(&self) -> &'static str {
        if self.openai {
            "OpenAI"
        } else if self.anthropic {
            "Claude"
        } else {
            "MiniMax"
        }
    }

    pub(super) fn with_model(mut self, model: &str) -> Self {
        self.model = model.to_string();
        self
    }

    pub(super) fn from_env() -> Option<Self> {
        let key = std::env::var("MINIMAX_API_KEY").ok()?.trim().to_string();
        if key.is_empty() {
            return None;
        }
        Some(Self {
            http: reqwest::Client::builder()
                .timeout(CALL_TIMEOUT)
                .build()
                .ok()?,
            key,
            model: std::env::var("JOBGEN_AUTO_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into()),
            base_url: BASE_URL.into(),
            openai: false,
            anthropic: false,
            effort: None,
            max_tokens: MAX_TOKENS,
        })
    }

    /// 試し: OpenAI のモデルで下書きを作る (`OPENAI_API_KEY`・`JOURNEY_OPENAI_MODEL`、既定 gpt-6-luna)。
    pub(super) fn openai_from_env() -> Option<Self> {
        let key = std::env::var("OPENAI_API_KEY").ok()?.trim().to_string();
        if key.is_empty() {
            return None;
        }
        Some(Self {
            http: reqwest::Client::builder()
                .timeout(CALL_TIMEOUT)
                .build()
                .ok()?,
            key,
            model: std::env::var("JOURNEY_OPENAI_MODEL").unwrap_or_else(|_| "gpt-6-luna".into()),
            base_url: "https://api.openai.com/v1".into(),
            openai: true,
            anthropic: false,
            effort: None,
            max_tokens: MAX_TOKENS,
        })
    }

    /// OpenAI のモデルで作っているか (このときジャーニー診断は Gemini を使わない、12-21 ユーザー決定)。
    pub(crate) fn is_openai(&self) -> bool {
        self.openai
    }

    /// 試し: Claude のモデルで下書きを作る (`ANTHROPIC_API_KEY`・`JOURNEY_CLAUDE_MODEL`、既定 claude-haiku-5-5)。
    pub(super) fn anthropic_from_env() -> Option<Self> {
        let key = std::env::var("ANTHROPIC_API_KEY").ok()?.trim().to_string();
        if key.is_empty() {
            return None;
        }
        Some(Self {
            http: reqwest::Client::builder()
                .timeout(CALL_TIMEOUT)
                .build()
                .ok()?,
            key,
            model: std::env::var("JOURNEY_CLAUDE_MODEL")
                .unwrap_or_else(|_| "claude-haiku-5-5".into()),
            base_url: "https://api.anthropic.com/v1".into(),
            openai: false,
            anthropic: true,
            effort: None,
            max_tokens: MAX_TOKENS,
        })
    }

    /// 1 回の呼び出し。MiniMax はときどき 1 回の応答が数分以上止まる (12-15、初稿 1 件で 19.5 分)。
    /// HEDGE_AFTER たっても返らなければ同じ依頼をもう 1 本送り、先に返った答えを使う。
    /// 有料の OpenAI・Claude では同じ依頼を二重に送らない (12-23 レビュー指摘 8)。
    pub(super) async fn chat(&self, prompt: &str, think: Think) -> Result<String, String> {
        let t0 = Instant::now();
        if self.openai || self.anthropic {
            let out = self.chat_once(prompt, think).await;
            tracing::info!(target: "jobgen_auto", provider = self.provider_name(), ms = t0.elapsed().as_millis() as u64, ok = out.is_ok(), prompt_chars = prompt.chars().count(), "AI call");
            return out;
        }
        let first = self.chat_once(prompt, think);
        tokio::pin!(first);
        let out = tokio::select! {
            r = &mut first => r,
            _ = tokio::time::sleep(HEDGE_AFTER) => {
                tracing::info!(target: "jobgen_auto", "MiniMax の応答が遅いので同じ依頼をもう 1 本送る");
                let second = self.chat_once(prompt, think);
                tokio::pin!(second);
                tokio::select! {
                    r = &mut first => match r { Ok(v) => Ok(v), Err(_) => second.await },
                    r = &mut second => match r { Ok(v) => Ok(v), Err(_) => first.await },
                }
            }
        };
        tracing::info!(target: "jobgen_auto", provider = self.provider_name(), ms = t0.elapsed().as_millis() as u64, ok = out.is_ok(), prompt_chars = prompt.chars().count(), "AI call");
        out
    }

    /// 混雑・通信の失敗・空の答えは 3 回まで間を空けて試し直す。考えた部分 (<think>) は捨てる。
    async fn chat_once(&self, prompt: &str, think: Think) -> Result<String, String> {
        let mut body = json!({"model": self.model, "temperature": 0, "max_tokens": self.max_tokens,
            "messages": [{"role": "user", "content": prompt}]});
        match think {
            Think::Off => body["thinking"] = json!({"type": "disabled"}),
            Think::High => body["reasoning_effort"] = json!("high"),
        }
        if self.openai {
            let effort = self.effort.clone().unwrap_or_else(|| {
                std::env::var("JOURNEY_OPENAI_EFFORT").unwrap_or_else(|_| "medium".into())
            });
            body = json!({"model": self.model, "reasoning_effort": effort,
                "messages": [{"role": "user", "content": prompt}]});
        }
        if self.anthropic {
            let effort = std::env::var("JOURNEY_CLAUDE_EFFORT").unwrap_or_else(|_| "medium".into());
            body = json!({"model": self.model, "max_tokens": self.max_tokens.min(32_000),
                "output_config": {"effort": effort},
                "messages": [{"role": "user", "content": prompt}]});
        }
        let mut last = String::new();
        for attempt in 0..3u64 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_secs(10 * attempt)).await;
            }
            // 上限は実際に送る回数で数える (送り直し・二重送信も 1 回ずつ。12-23 再レビュー 1-8)
            take_call_budget()?;
            let req = if self.anthropic {
                self.http
                    .post(format!("{}/messages", self.base_url))
                    .header("x-api-key", &self.key)
                    .header("anthropic-version", "2023-06-01")
            } else {
                self.http
                    .post(format!("{}/chat/completions", self.base_url))
                    .bearer_auth(&self.key)
            };
            let r = match req.json(&body).send().await {
                Ok(r) => r,
                Err(e) => {
                    last = format!("通信: {}", e.without_url());
                    continue;
                }
            };
            let st = r.status().as_u16();
            if !r.status().is_success() {
                last = format!("http {st}");
                if matches!(st, 429 | 500 | 502 | 503 | 504) {
                    continue;
                }
                return Err(last);
            }
            let v: Value = match r.json().await {
                Ok(v) => v,
                Err(_) => {
                    last = "応答を読めない".into();
                    continue;
                }
            };
            if self.openai {
                let n = |p: &str| v.pointer(p).and_then(Value::as_u64).unwrap_or(0);
                tracing::info!(target: "jobgen_openai", model = %self.model,
                    input = n("/usage/prompt_tokens"),
                    cached = n("/usage/prompt_tokens_details/cached_tokens"),
                    output = n("/usage/completion_tokens"),
                    reasoning = n("/usage/completion_tokens_details/reasoning_tokens"),
                    "OpenAI usage");
            }
            if self.anthropic {
                let n = |p: &str| v.pointer(p).and_then(Value::as_u64).unwrap_or(0);
                let stop = v
                    .pointer("/stop_reason")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                tracing::info!(target: "jobgen_claude", model = %self.model,
                    input = n("/usage/input_tokens"),
                    cached = n("/usage/cache_read_input_tokens"),
                    output = n("/usage/output_tokens"),
                    stop = %stop,
                    "Claude usage");
                let text: String = v
                    .pointer("/content")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter(|b| b["type"] == "text")
                            .filter_map(|b| b["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("")
                    })
                    .unwrap_or_default();
                if text.trim().is_empty() {
                    last = "答えが空".into();
                    continue;
                }
                return Ok(strip_think(&text));
            }
            let content = v
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .unwrap_or("");
            if v.pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
                == Some("length")
            {
                tracing::warn!(target: "jobgen_auto", "MiniMax の答えが長さの上限で切れた");
            }
            let text = strip_think(content);
            if text.trim().is_empty() {
                last = "答えが空".into();
                continue;
            }
            return Ok(text);
        }
        Err(last)
    }
}

fn strip_think(s: &str) -> String {
    let mut out = s.to_string();
    while let Some(a) = out.find("<think>") {
        match out[a..].find("</think>") {
            Some(b) => out.replace_range(a..a + b + "</think>".len(), ""),
            None => out.truncate(a),
        }
    }
    out
}

/// 「a<TAB>b<TAB>c」の行を分ける (前後の説明・コードブロックの行は捨てる)。
pub(super) fn tab_lines(text: &str, min_cols: usize) -> Vec<Vec<String>> {
    text.lines()
        .filter(|l| !l.trim_start().starts_with("```"))
        .map(|l| {
            l.split('\t')
                .map(|c| c.trim().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|cols| cols.len() >= min_cols && !cols[0].is_empty())
        .collect()
}

// ───────── 工程 ─────────

/// ① 抜き書き: MTG の記録を 1 万字ずつ (行の切れ目で) 分けて並列に抜き出し、記録にある引用だけ残す。
async fn digest(mm: &MiniMax, mtg: &str) -> Result<mtg_digest::Digest, String> {
    let mut chunks = Vec::new();
    let mut cur = String::new();
    for line in mtg.lines() {
        if !cur.is_empty() && cur.chars().count() + line.chars().count() > CHUNK_CHARS {
            chunks.push(std::mem::take(&mut cur));
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        chunks.push(cur);
    }
    let topics = mtg_digest::TOPICS.join(" / ");
    let calls = chunks.iter().map(|c| {
        let prompt = format!(
            "次は、採用支援の担当者と顧客企業の初回打ち合わせの記録の一部です。\n\
この記録から、求人票を作るのに使える発言だけを抜き出してください。\n\n\
ルール:\n\
- 引用は記録から一字一句そのまま抜き出す。要約・言い換え・つなぎ合わせは禁止。\n\
- 1 つの引用は記録の連続した一節にする (長くても 200 字まで)。話し手の名前は含めない。\n\
- 顧客企業の側が言った事実・条件・希望を優先する。担当者の提案は、顧客が受け入れた発言があるときだけ入れる。\n\
- 雑談・あいさつ・日程調整・料金の話は入れない。\n\
- 話題は次から選ぶ: {topics}\n\
- 多くても 15 件まで。\n\n\
出力の形: 1 行に 1 件、「話題<TAB>引用」。前置きや説明は書かない。\n\n【打ち合わせの記録】\n{c}"
        );
        async move { mm.chat(&prompt, Think::High).await }
    });
    let outs = futures::future::join_all(calls).await;
    let ok: Vec<String> = outs
        .iter()
        .filter_map(|r| r.as_ref().ok().cloned())
        .collect();
    if ok.is_empty() {
        let why = outs.into_iter().find_map(Result::err).unwrap_or_default();
        return Err(format!("初回MTGの記録を読めませんでした（{why}）"));
    }
    let items: Vec<Value> = ok
        .iter()
        .flat_map(|t| tab_lines(t, 2))
        .map(|c| json!({"topic": c[0], "quote": c[1]}))
        .collect();
    let d = mtg_digest::verify(mtg, &json!({ "items": items }));
    if d.quoted == 0 {
        return Err("初回MTGの記録から、求人に使える発言を抜き出せませんでした".into());
    }
    Ok(d)
}

/// ①-2 MTG の要点 (12-16)。聞き間違いの多い会話の抜き書きから直接書かせると、主語や場所を取り違えた。
/// 先に「誰が・何を・どこで」をはっきりさせた仕事の要点を、根拠の発言付きで整理させ、文章はこの要点から書かせる。
async fn mtg_points(mm: &MiniMax, digest_text: &str) -> Result<String, String> {
    let prompt = format!(
        "次は、採用支援の担当者と顧客企業の初回打ち合わせから抜き出した発言です (文字起こしなので聞き間違いがある)。\n\
求人票を書くための「仕事の要点」を整理してください。\n\n\
ルール:\n\
- 1 行に 1 つ。誰が (乗務員・作業者・配送先など)・何を・どこで・どのくらい、が分かる短い文にする。\n\
- 発言からはっきり言える事実だけを書く。推測・言い換えで意味を変えない。否定 (〜しない) は否定のまま書く。\n\
- 聞き間違いは、前後から明らかな場合だけ直す (例: 会場コンテナ→海上コンテナ)。明らかでなければその点は書かない。\n\
- 料金・契約・社内の人事・採用の課題の話は書かない。年齢・性別の希望は書かない。\n\
- 出力の形: 1 行に 1 件、「要点の文<TAB>根拠の発言 (抜き出しから短く)」。例: 「コイルは天井クレーンで積み込む<TAB>天井クレーンで積んでくれる」。「要点」という語は書かない。前置きは書かない。\n\n\
【抜き出した発言】\n{digest_text}"
    );
    let text = mm.chat(&prompt, Think::High).await?;
    let points: Vec<String> = tab_lines(&text, 2)
        .into_iter()
        .filter(|c| !c[0].is_empty())
        .map(|c| {
            // 「要点<TAB>本文」と項目名を書いてきたときは、2 列目を要点として使う。
            if c[0].trim_matches(['・', ' ']) == "要点" {
                format!("・{}", c[1])
            } else {
                format!("・{}（根拠: {}）", c[0], c[1])
            }
        })
        .collect();
    if points.is_empty() {
        return Err("MTG の要点を整理できなかった".into());
    }
    Ok(points.join("\n"))
}

/// MiniMax に JSON で答えさせる (既存の求人票生成の指示をそのまま使うため)。答えから JSON を取り出し、
/// 必要なキーがそろわなければ 1 回だけやり直す。
async fn minimax_json(mm: &MiniMax, prompt: &str, schema: &Value) -> Result<Value, String> {
    let full = format!(
        "{prompt}\n\n# 出力の形 (JSON Schema。キー名は 1 文字も変えない)\n{}\n説明やコードブロックは付けず、JSON だけを出力してください。",
        serde_json::to_string(schema).unwrap_or_default()
    );
    let required: Vec<String> = schema["required"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let mut last = String::new();
    for _ in 0..2 {
        let text = mm.chat(&full, Think::High).await?;
        match crate::crm::talk_review::judge::extract_json(&text) {
            Some(v) if required.iter().all(|k| v.get(k).is_some()) => return Ok(v),
            Some(v) => {
                last = format!(
                    "答えの形が崩れた (キー: {})",
                    v.as_object()
                        .map(|o| o.keys().cloned().collect::<Vec<_>>().join(","))
                        .unwrap_or_default()
                )
            }
            None => {
                last = format!(
                    "JSON が読めない: {}",
                    text.chars().take(200).collect::<String>()
                )
            }
        }
    }
    Err(last)
}

/// ②-2 市場分析とペルソナ (12-16 ユーザー決定: 既存の求人票生成のように、ペルソナに合わせて打ち出しを変えるくらいは変えてよい)。
/// 今の求人票生成の指示 (strategy.rs) と職種ごとの知識をそのまま使い、MiniMax で答えさせる。
/// 失敗しても作成は止めない (分析なしで書く)。
pub(super) async fn analysis_and_persona(mm: &MiniMax, source: &str, title: &str) -> Value {
    let bundle = super::knowledge::lookup_default(title).ok();
    let knowledge = bundle
        .as_ref()
        .filter(|b| !b.sections.is_empty())
        .map(super::knowledge::bundle_to_text)
        .unwrap_or_default();
    let analysis = match minimax_json(
        mm,
        &super::strategy::build_analyze_prompt(source, &knowledge),
        &super::strategy::analyze_schema(),
    )
    .await
    {
        Ok(v) => v,
        Err(e) => return json!({"error": format!("市場分析: {e}")}),
    };
    let personas = minimax_json(
        mm,
        &super::strategy::build_personas_prompt(source, &analysis, 3),
        &super::strategy::personas_schema(),
    )
    .await
    .map(|v| v["personas"].clone())
    .unwrap_or(Value::Null);
    json!({
        "category": bundle.map(|b| b.category).unwrap_or_default(),
        "knowledge_used": !knowledge.is_empty(),
        "analysis": analysis,
        "personas": personas,
    })
}

/// 文章の工程に渡す、市場分析と主な対象のペルソナの説明。
pub(super) fn strategy_brief(strategy: &Value) -> String {
    let list = |k: &str| {
        strategy["analysis"][k]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str())
                    .map(|t| format!("・{t}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    };
    if strategy.get("analysis").is_none() {
        return String::new();
    }
    let mut out = format!(
        "【市場分析】\n目に見える強み:\n{}\n隠れた強み (求職者にとっての本当の価値):\n{}\n応募をためらわせそうな点:\n{}\n",
        list("surface_strengths"),
        list("hidden_strengths"),
        list("bottlenecks")
    );
    if let Some(p) = strategy["personas"].as_array().and_then(|a| a.first()) {
        out.push_str(&format!(
            "\n【主な対象 (ペルソナ)】{}\n人物像: {}\n今の不満: {}\n悩み: {}\n",
            p["label"].as_str().unwrap_or(""),
            p["profile"].as_str().unwrap_or(""),
            p["dissatisfaction"].as_str().unwrap_or(""),
            p["pain"].as_str().unwrap_or("")
        ));
    }
    out
}

/// ② 事実: 8 項目を「項目<TAB>値<TAB>引用」で受け、引用が原文にあるかをコードで照合する。
async fn facts(mm: &MiniMax, source: &str) -> Result<job_types::ExtractedFacts, String> {
    let labels = FACT_LABELS
        .iter()
        .map(|(k, l)| format!("- {k}: {l}"))
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = format!(
        "次の求人の資料から、労働条件の項目だけを抜き出してください。\n\n\
ルール:\n\
- 各項目について、根拠になる資料の一節を 1 か所だけ書く (一字一句そのまま、連続した一節。離れた行や箇条書きをつなげない)。\n\
- 値は、その一節の中から一字一句そのまま写す (要約・言い換えをしない。言葉を整えるのは別の工程で行う)。\n\
- 値は項目の意味に合うものだけ (雇用形態に試用期間を入れない、など)。会話から写すときは、言い淀み (えー、あの、〜ですかね) を含めず、中心の語句の部分だけを写す。\n\
- 【初回MTGで話したこと】の段落があり、上の求人と食い違うときは、MTG で話した内容を選ぶ。\n\
- 資料に根拠のない項目は書かない。推測・数字の追加は禁止。\n\n\
項目:\n{labels}\n\n\
出力の形: 1 行に 1 項目、「項目のキー<TAB>値<TAB>根拠の一節」。前置きや説明は書かない。\n\n\
【資料】\n{}",
        source.chars().take(40_000).collect::<String>()
    );
    let text = mm.chat(&prompt, Think::High).await?;
    let mut raw = serde_json::Map::new();
    for c in tab_lines(&text, 3) {
        if FACT_LABELS.iter().any(|(k, _)| *k == c[0]) && !raw.contains_key(&c[0]) {
            raw.insert(c[0].clone(), json!({"value": c[1], "evidence_quote": c[2]}));
        }
    }
    Ok(fact_extract::verify(source, &Value::Object(raw)))
}

/// コードの検査に足す 3 つ: 中国語・作り方の説明の漏れ・NGワード (年齢・性別など、既存の規則)。
fn extra_issues(text: &str, source: &str, ng: &super::ng_words::NgRules) -> Vec<String> {
    let mut out = Vec::new();
    // 中国語・韓国語・意味のない英単語 (トークの振り返りと同じ検査。原文にある英単語は許す)。
    if let Some(w) = crate::crm::talk_review::lang::find_foreign(text, source) {
        out.push(format!("日本語以外の混じり: {w}"));
    }
    // 原文に無い記号 (崩れた出力に出る) は通さない。
    for c in ['“', '”', '＝', '\u{fffd}'] {
        if text.contains(c) && !source.contains(c) {
            out.push(format!("崩れた記号: {c}"));
        }
    }
    for leak in [
        "検証済み",
        "記載はありません",
        "未設定",
        "確認できます",
        "判断する材料",
        "資料には",
        "原文に",
    ] {
        if text.contains(leak) {
            out.push(format!("作り方の説明: {leak}"));
        }
    }
    for v in ng.detect(text) {
        out.push(format!("NGワード: {}（{}）", v.matched, v.reason));
    }
    if let Some(w) = age_or_gender(text) {
        out.push(format!("年齢・性別の条件: {w}"));
    }
    out
}

/// 訴求の列のコードの検査 (日本語以外・記号・NGワード・繰り返し・仕事内容に書かせないもの)。
pub(super) fn appeal_issues(
    key: &str,
    text: &str,
    source: &str,
    ng: &super::ng_words::NgRules,
) -> Vec<String> {
    let mut more = extra_issues(text, source, ng);
    if let Some(r) = repeated(text) {
        more.push(format!("同じ言い回しの繰り返し: 「{r}」"));
    }
    for w in ["承担", "，承", "的工作", "岗位"] {
        if text.contains(w) {
            more.push(format!("日本語以外の混じり: {w}"));
        }
    }
    for w in ["今の文", "指摘:", "ペルソナ", "主な対象"] {
        if text.contains(w) {
            more.push(format!("作り方の言葉が混じった: {w}"));
        }
    }
    // 採用の法令で求人広告に使えない言葉のうち、共通の NG 一覧に無いもの (12-16 ユーザー指定のページから)。
    for w in [
        "若者",
        "若い方",
        "ミセス",
        "外国人不可",
        "日本国籍",
        "在住の方",
        "身長",
        "根性",
        "女性でも",
        "男性でも",
        "女性が活躍",
        "男性が活躍",
        "女性スタッフ",
        "男性スタッフ",
    ] {
        if text.contains(w) {
            more.push(format!("求人広告に使えない言葉: {w}"));
        }
    }
    // キャッチコピー・メリットに給与の数字を入れない (条件は別の欄にある)。
    if key == "catch_copy" || key == "merit" {
        for w in ["月給", "日給", "時給", "年収", "万円", "000円"] {
            if text.contains(w) {
                more.push(format!("キャッチコピー・メリットに給与を書かない: {w}"));
                break;
            }
        }
    }
    if key == "job_description" {
        for w in [
            "変更範囲",
            "担当範囲は",
            "会社の定める",
            "所在地は",
            "勤務地は",
            "〒",
            "月給",
            "日給",
            "時給",
            "年収",
            "試用期間",
            "面接",
            "応募は",
            "賞与",
            "残業",
            "週休",
            "年間休日",
            "社会保険",
            "手当",
        ] {
            if text.contains(w) {
                more.push(format!("仕事内容に書かない内容: {w}"));
            }
        }
    }
    more
}

/// 1 回目の文章の候補の点数 (検査で引っかかった列の数。少ないほど良い)。
fn appeal_score(raw: &Value, source: &str, ng: &super::ng_words::NgRules) -> usize {
    hrhacker::validate_generated(source, raw, ng)
        .iter()
        .filter(|(k, g)| {
            g.status != "generated_verified" || !appeal_issues(k, &g.value, source, ng).is_empty()
        })
        .count()
}

/// 同じ言い回しの繰り返し (12-16: 仕事内容で「シートがけが重いコイル」を 3 回書く等)。
/// 同じ文が 2 回、または同じ 12 字の並びが 3 回以上あれば、その並びを返す。
fn repeated(text: &str) -> Option<String> {
    let sentences: Vec<String> = text
        .split(['。', '\n'])
        .map(|t| t.trim().to_string())
        .filter(|t| t.chars().count() >= 10)
        .collect();
    for (i, a) in sentences.iter().enumerate() {
        if sentences[i + 1..].contains(a) {
            return Some(a.clone());
        }
    }
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    const N: usize = 12;
    let mut seen: HashMap<String, usize> = HashMap::new();
    for w in chars.windows(N) {
        let k: String = w.iter().collect();
        let c = seen.entry(k.clone()).or_insert(0);
        *c += 1;
        if *c >= 3 {
            return Some(k);
        }
    }
    None
}

/// 年齢・性別の条件 (既存の NGワードの規則は「〇歳まで」などの形しか見ないため、自動作成では広く止める)。
/// 「年齢、経験により変動」のような給与の決め方は止めない。
fn age_or_gender(text: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"[0-9０-９一二三四五六七八九十]+\s*(歳|才|代)|若い方|若手限定|年齢(上限|制限|不問ではない)|男性|女性")
            .expect("regex")
    });
    re.find(text).map(|m| m.as_str().to_string())
}

/// ③-1 条件の言葉を整える: 事実の値 (会話の言葉のことがある) を求人の言葉にする。数字は値・原文にあるものだけ。
/// 検査に落ちた値は元のまま残し、理由を返す (人が確かめる)。
async fn tidy_facts(
    mm: &MiniMax,
    source: &str,
    facts: &mut job_types::ExtractedFacts,
    ng: &super::ng_words::NgRules,
) -> Vec<String> {
    let targets: Vec<(String, String)> = FACT_LABELS
        .iter()
        .filter_map(|(k, _)| {
            let f = facts.get(*k)?;
            (f.status == "verified" && !f.value.trim().is_empty())
                .then(|| (k.to_string(), f.value.clone()))
        })
        .collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let list = targets
        .iter()
        .map(|(k, v)| format!("{k}\t{}", v.replace('\n', " ")))
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = format!(
        "次は求人の労働条件の項目です。会話の言葉や崩れた言い回しを、求人票にそのまま載せられる簡潔な書き言葉に直してください。\n\n\
ルール:\n\
- 意味・条件を変えない。数字はそのまま使い、新しい数字を足さない。\n\
- 年齢・性別の条件や希望 (「若い方」「男性」「〇歳まで」など) は書かない。\n\
- 言い淀み・相づち (えー、あの、〜ですかね、〜みたいな) は除く。\n\
- 申込書・求人票の欄の残り (単独の「その他」「あり」、「（ａ＋ｂ）」「＝」のような記号) は除く。\n\
- 値だけでは何のことか分からないときは、資料にある項目の名前を前に付ける (例: 「実費支給」→「通勤手当 実費支給」)。\n\
- 社内だけの呼び名 (人名を付けた「〇〇乗務員」など) は使わない。同じ数字の範囲 (40,000円〜40,000円) は 1 つの数字にする。\n\
- 手当・保険・資格などの名前は資料の書き方のまま使い、言い換えたり作ったりしない。略さずに残す (「雇用・労災」のように縮めない。「各種手当 40,000円」の手当の名前を落とさない)。\n\
- 条件の意味を変えない (「経験がなくても可」を「経験なし」にしない、「必須」と「歓迎」を入れ替えない)。\n\
- 意味が決められない項目は書かない (その行を出さない)。\n\n\
出力の形: 1 行に 1 項目、「項目のキー<TAB>直した値」。値の中の改行は「／」にする。前置きや説明は書かない。\n\n{list}"
    );
    let mut issues = Vec::new();
    let Ok(text) = mm.chat(&prompt, Think::High).await else {
        issues.push("条件の言葉を整えられませんでした（元の値のまま）".into());
        return issues;
    };
    for c in tab_lines(&text, 2) {
        let Some(f) = facts.get_mut(&c[0]) else {
            continue;
        };
        if f.status != "verified" {
            continue;
        }
        let new = c[1].replace('／', "\n");
        let mut why = extra_issues(&new, source, ng);
        // 会話の言い淀みが残った値は写さない (「大型。えー。牽引フォークですかね」のような崩れ)。
        for w in [
            "えー",
            "えっと",
            "ですかね",
            "ますかね",
            "みたいな",
            "かなと",
            "っていう",
            "としては",
            "ですね",
            "んですよ",
        ] {
            if new.contains(w) {
                why.push(format!("会話の言葉: {w}"));
            }
        }
        // 元の値にあった数字が消えたもの (「月給円〜円」のような崩れ) は使わない。
        let digits = |t: &str| -> Vec<String> {
            t.replace([',', '，'], "")
                .split(|c: char| !c.is_ascii_digit())
                .filter(|d| !d.is_empty())
                .map(str::to_string)
                .collect()
        };
        // 元の値より大幅に短くなったもの (名前を略した疑い。「雇用保険 労災保険…」→「雇用・労災…」) は使わない。
        let has_filler = [
            "えー",
            "えっと",
            "ですかね",
            "ますかね",
            "みたいな",
            "かなと",
            "っていう",
            "としては",
            "ですね",
            "んですよ",
        ]
        .iter()
        .any(|w| f.value.contains(*w));
        if !has_filler
            && f.value.chars().count() >= 15
            && new.chars().count() * 10 < f.value.chars().count() * 6
        {
            why.push("短くしすぎ（名前を略した疑い）".into());
        }
        // 整えた値の「〜保険」「〜手当」の名前が原文に無ければ使わない (「公災保険」「厚生保険」のように作ってしまう)。
        let norm_src = super::fact_extract::normalize_text(source);
        for word in new.split(|c: char| c.is_whitespace() || "・、,，/／()（）「」".contains(c))
        {
            let w = word.trim();
            if (w.ends_with("保険") || w.ends_with("手当"))
                && w.chars().count() >= 3
                && !norm_src.contains(&super::fact_extract::normalize_text(w))
            {
                why.push(format!("資料に無い名前: {w}"));
            }
        }
        let now = digits(&new);
        let lost: Vec<String> = digits(&f.value)
            .into_iter()
            .filter(|d| !now.contains(d))
            .collect();
        if !lost.is_empty() {
            why.push(format!("数字が消えた: {}", lost.join(",")));
        }
        let nums = super::validate::find_unsupported_numbers(source, &new);
        if !nums.is_empty() {
            why.push(format!("原文に無い数字: {}", nums.join(",")));
        }
        if new.trim().is_empty() || !why.is_empty() {
            issues.push(format!("{}: {}", c[0], why.join(" / ")));
            continue;
        }
        f.value = new;
    }
    // 給与に数字が 1 つも無い値 (「月給：円〜円」。ハローワークの求人票は金額が別の欄にある) は写さない。
    if let Some(f) = facts.get_mut("salary") {
        if f.status == "verified"
            && !f
                .value
                .chars()
                .any(|c| c.is_ascii_digit() || ('０'..='９').contains(&c))
        {
            issues.push(format!(
                "salary: 金額が無いため外しました（{}）",
                f.value.trim()
            ));
            f.status = "rejected".into();
            f.value.clear();
        }
    }
    // 元の値そのものに NGワード (年齢など) があれば、写す前に外す。
    for (k, _) in FACT_LABELS {
        if let Some(f) = facts.get_mut(k) {
            let bad = ng
                .detect(&f.value)
                .first()
                .map(|v| v.matched.clone())
                .or_else(|| age_or_gender(&f.value))
                .or_else(|| {
                    // 整えられずに会話の言い淀みが残った値も写さない。
                    [
                        "えー",
                        "えっと",
                        "ですかね",
                        "ますかね",
                        "みたいな",
                        "かなと",
                        "っていう",
                        "としては",
                        "ですね",
                        "んですよ",
                    ]
                    .iter()
                    .find(|w| f.value.contains(**w))
                    .map(|w| format!("会話の言葉「{w}」"))
                });
            if f.status == "verified" {
                if let Some(w) = bad {
                    issues.push(format!("{k}: 年齢・性別などの条件のため外しました（{w}）"));
                    f.status = "rejected".into();
                    f.value.clear();
                }
            }
        }
    }
    issues
}

/// ③-2 訴求 5 列を書く。`base` は完全体の段の土台 (初稿の 5 列)、`notes` は前回の問題点。
async fn write_appeal(
    mm: &MiniMax,
    source: &str,
    facts_text: &str,
    digest_text: &str,
    brief: &str,
    base: &BTreeMap<String, String>,
    notes: &[String],
) -> Result<Value, String> {
    let mut hint = format!(
        "書き方:\n\
- 案件名と Indeed表示職種名は職種で書く (会社名だけにしない)。\n\
- 仕事内容は、どんな仕事を・どんな流れで・誰と行うか、この求人ならではの魅力 (未経験からの育て方、資格取得の支援など、資料にあるもの) を書く。\n\
- 仕事内容に書かないもの: 給与・休日・保険・手当などの条件、会社の住所、業務の変更範囲、応募方法・選考、年齢。会社の紹介は 1 文までにする。\n\
- 初回MTGの話から書くときは、顧客がはっきり言った事実だけを書く。割合や数字は、何を指すかが資料で分かるときだけ書く。否定 (〜しない・〜ではない) を肯定に言い換えない。分からないことは書かない。\n\
- キャッチコピーは、求職者が読んで自然な求人の言葉にする (「〜が主仕事」のような崩れた言い方をしない)。\n\
- 募集と関係の薄い話 (組織の役職の名前の並び、ほかの部署の話など) や、求職者向けでない社内の話 (採用の課題、配車の偏り、社内の人数構成など) は書かない。\n\
- メリットは 1 行に 1 つ、行の頭に「・」を付け、項目ごとに改行で区切る (1 行に「・」で項目を続けて並べない)。応募条件 (必須の免許など)・選考・休日などの条件・社内の役職の話はメリットに書かない。\n\
- 文末は「です・ます」にそろえる。話し言葉 (「ポンと」「〜してくれる」「〜っていう」) は書き言葉に直す。文頭の飾り (「舞台は」など) は使わない。\n\
- メリットは仕事内容と食い違わないようにする (誰が何をするかを仕事内容と同じにする)。\n\
- 地名は、資料に勤務地として書かれているものだけを勤務地として書く (「〇〇から通勤」の〇〇を勤務地にしない)。\n\
- 仕事内容は段落の文章で書き、1 文ごとに改行しない。応募条件 (必須の免許、経験不問など) は仕事内容に書かない。\n\
- 仕事内容は 400〜800 字程度にする。同じことを繰り返して字数を埋めない。同じ言葉 (「確認する」など) を何度も使わない。\n\
- 年数・期間・人数は、資料 (要点) に、その意味ではっきり書かれているものだけを使う。\n\
- 研修・見学など入社後の流れは、仕事の中身と分けて書く (「見学する仕事」のように読めないようにする)。\n\
- 初回MTGの文字起こしには聞き間違いがある。前後から明らかな場合だけ直す (例: 「会場コンテナ」→「海上コンテナ」)。明らかでなければその語は使わない。\n\
- 何が・誰が・何をするか (主語と対象) は資料どおりにする。会社全体の話を、この職種の話に言い換えない。\n\
- メリットは求職者にとっての良さを短く並べる。\n\n\
【資料 (訴求の材料。事実・数字は資料にあるものだけを使う)】\n{}\n\n",
        source.chars().take(15_000).collect::<String>()
    );
    if !brief.is_empty() {
        hint.push_str(&format!(
            "{brief}\n上の市場分析と主な対象に向けて書く (12-16: 元の求人を並べ替えただけにしない)。\n\
- 求職者の目線で書く (「会社が何をするか」ではなく「どんな仕事で、何が得られ、どんな人に合うか」)。\n\
- 主な対象の悩みに答える打ち出しにし、隠れた強みを言葉にする。応募をためらわせそうな点には、資料にある事実で安心材料を示す。\n\
- 仕事内容は、どんな仕事か・1日や入社後の流れ・向いている人、のように区切って書く (資料にある範囲で)。\n\
- 市場分析とペルソナは打ち出しの方向にだけ使う。資料に無い事実・数字・待遇は足さない。\n\
- ペルソナの年齢・性別・家族構成・国籍・住んでいる所は文章に書かない (「20代の」「主婦の方」「ママ」「若い方」「男性が活躍」なども不可。法令で求人広告に使えない)。\
ペルソナには、年齢や性別ではなく、悩み・今の状況・得たいもの (例: 未経験から手に職をつけたい、夜勤をやめたい、大型免許を活かしたい) で語りかける。\n\
- 「明るい方」「元気な方」「体力に自信」「やりがい」「成長できる環境」「福利厚生充実」のような抽象的な言葉は使わず、具体的な仕事・制度で書く。\n\n"
        ));
    }
    if !digest_text.is_empty() && !source.contains(digest_text) {
        hint.push_str(&format!(
            "初回MTGで話したこと (求める人物・職場の様子・採用の背景・魅力を訴求に生かす。年齢・性別の希望は書かない。\
仕事の要点があるときは、MTG から書く内容は要点に書かれたことだけにし、資料の発言を自分で読み替えない):\n{digest_text}\n"
        ));
    }
    if !base.is_empty() {
        let b = base
            .iter()
            .map(|(k, v)| format!("{k}: {}", v.replace('\n', " ")))
            .collect::<Vec<_>>()
            .join("\n");
        hint.push_str(&format!(
            "\n初稿 (これを土台に、MTG で分かったことを反映して直す。初稿の良い部分は残す):\n{b}\n"
        ));
    }
    if !notes.is_empty() {
        hint.push_str(&format!(
            "\n# 前回の問題点 (必ず直すこと)\n{}\n",
            notes.join("\n")
        ));
    }
    let keys: Vec<String> = hrhacker::response_schema()["properties"]
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    let prompt = hrhacker::build_generation_prompt(facts_text, &hint).replace(
        "- JSONのみ出力。",
        &format!(
            "- 年齢・性別の条件や希望を書かない。作り方の説明 (「資料には」「確認できます」など) を書かない。日本語だけで書く。\n\
- 出力の形: 1 行に 1 項目、「キー<TAB>本文」。キーは {}。本文の改行は「／」にする。前置きや説明は書かない。",
            keys.join(" / ")
        ),
    );
    let text = mm.chat(&prompt, Think::High).await?;
    let mut raw = serde_json::Map::new();
    for c in tab_lines(&text, 2) {
        if keys.contains(&c[0]) {
            raw.insert(c[0].clone(), Value::String(c[1].replace('／', "\n")));
        }
    }
    Ok(Value::Object(raw))
}

/// ④-3 指摘された箇所だけ直す (12-15)。列ごと作り直すと長い仕事内容が毎回どこかで引っかかり、往復で時間を使っていた。
/// 今の文と指摘を渡し、指摘の箇所だけ直した全文を「キー<TAB>本文」で受ける。
pub(super) async fn fix_fields(
    mm: &MiniMax,
    source: &str,
    targets: &[(String, String, Vec<String>)],
) -> Result<Value, String> {
    let list = targets
        .iter()
        .map(|(k, text, issues)| {
            format!(
                "■{k}\n今の文: {}\n指摘: {}",
                text.replace('\n', "／"),
                issues.join(" / ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let prompt = format!(
        "次の求人の文章には指摘があります。指摘の箇所だけを直してください。\n\n\
ルール:\n\
- 指摘に関係しない文は一字一句変えない。\n\
- 事実・数字は資料にあるものだけを使う。資料と食い違う内容は資料に合わせるか削る。\n\
- 日本語だけで書く。年齢・性別の条件や作り方の説明は書かない。\n\
- 出力の形: 1 行に 1 項目、「キー<TAB>直した全文」。本文の改行は「／」にする。前置きや説明は書かない。\n\n\
【直す文章と指摘】\n{list}\n\n【資料】\n{}",
        source.chars().take(15_000).collect::<String>()
    );
    let text = mm.chat(&prompt, Think::High).await?;
    let mut out = serde_json::Map::new();
    for c in tab_lines(&text, 2) {
        if targets.iter().any(|(k, _, _)| *k == c[0]) {
            out.insert(c[0].clone(), Value::String(c[1].replace('／', "\n")));
        }
    }
    if out.is_empty() {
        return Err("直した文が返ってこなかった".into());
    }
    Ok(Value::Object(out))
}

/// ③-3 条件の列の再レビュー (12-15)。整えた条件を原文と照らし、意味の取り違え (「必須」を「尚可」にした等) を指摘させる。
/// 指摘された条件は写さない (空欄にして人が書く)。
async fn review_conditions(
    mm: &MiniMax,
    source: &str,
    facts: &job_types::ExtractedFacts,
) -> HashMap<String, String> {
    let body = FACT_LABELS
        .iter()
        .filter_map(|(k, label)| {
            let f = facts.get(*k)?;
            (f.status == "verified" && !f.value.trim().is_empty())
                .then(|| format!("{k}\t{label}\t{}", f.value.replace('\n', "／")))
        })
        .collect::<Vec<_>>()
        .join("\n");
    if body.is_empty() {
        return HashMap::new();
    }
    let prompt = format!(
        "次の求人の条件の項目を、元の資料と照らして点検してください。\n\n\
指摘すること:\n\
- 資料と意味が違う (「必須」と「歓迎・尚可」の取り違え、否定と肯定の取り違え、数字の違い)\n\
- 項目に合わない内容 (雇用形態の欄に試用期間、など)\n\
- 求人票にそのまま載せられない言葉 (会話の言葉、用紙の記号、年齢・性別の条件)\n\
- 資料に書かれていることの一部だけを書いている (情報が足りないだけ) のは問題にしない。意味が違うときだけ指摘する。\n\n\
問題のある項目だけを、1 行に 1 件「キー<TAB>問題 (短く)」で書く。問題が無ければ「なし」とだけ書く。\n\n\
【元の資料】\n{}\n\n【点検する条件 (キー<TAB>項目<TAB>値)】\n{body}",
        source.chars().take(40_000).collect::<String>()
    );
    let Ok(text) = mm.chat(&prompt, Think::High).await else {
        return HashMap::new();
    };
    tab_lines(&text, 2)
        .into_iter()
        .filter(|c| facts.contains_key(&c[0]))
        .map(|c| (c[0].clone(), c[1].clone()))
        .collect()
}

/// ④-2 LLM の再レビュー: 原文と照らして根拠の無い記述・不自然な文を指摘させる (「キー<TAB>問題」)。
pub(super) async fn llm_review(
    mm: &MiniMax,
    source: &str,
    generated: &BTreeMap<String, hrhacker::GeneratedField>,
) -> HashMap<String, (bool, String)> {
    let body = generated
        .iter()
        .filter(|(_, g)| g.status == "generated_verified")
        .map(|(k, g)| format!("{k}\t{}", g.value.replace('\n', "／")))
        .collect::<Vec<_>>()
        .join("\n");
    if body.is_empty() {
        return HashMap::new();
    }
    let prompt = format!(
        "次の求人の文章を、元の資料と照らして点検してください。\n\n\
指摘すること:\n\
- 資料に根拠の無い事実・待遇・数字\n\
- 資料と食い違う内容\n\
- 年齢・性別の条件や希望\n\
- 何を指すか分からない数字・割合、資料の話の意味の取り違え、場所や主語の取り違え (積む場所・誰がするか)\n\
- 会話の言葉のまま、作り方の説明、文字化け・崩れた語 (「マンツーン」のような語の崩れ、不要な記号)\n\
- (軽微) 同じことの繰り返し、硬い・不自然な言い回し、話し言葉 (「ポンと」「〜してくれる」)、1 文ごとの改行\n\
- メリットと仕事内容の食い違い (誰が何をするか) は重大\n\
- (軽微) 仕事内容に応募条件 (必須の免許・経験不問) が入っている、メリットに休日などの条件や社内の役職の話が入っている\n\
- 元の資料の言い回し・案件名と違うことは問題にしない (求人として書き直すのが目的)。\n\n\
問題のある項目だけを、1 行に 1 件「キー<TAB>重さ<TAB>問題 (短く)」で書く。重さは、事実の誤り・資料との食い違い・意味や場所・主語の取り違え・文字化け・載せられない言葉なら「重大」、上の (軽微) なら「軽微」。問題が無ければ「なし」とだけ書く。\n\n\
【元の資料】\n{}\n\n【点検する文章】\n{body}",
        source.chars().take(40_000).collect::<String>()
    );
    let Ok(text) = mm.chat(&prompt, Think::High).await else {
        return HashMap::new();
    };
    tab_lines(&text, 2)
        .into_iter()
        .filter(|c| generated.contains_key(&c[0]))
        .map(|c| {
            // 重さが書かれていなければ重大として扱う (止める側に倒す)。
            let minor = c.len() >= 3 && c[1].contains("軽微");
            let why = if c.len() >= 3 {
                c[2].clone()
            } else {
                c[1].clone()
            };
            (c[0].clone(), (!minor, why))
        })
        .collect()
}

pub struct RunInput {
    pub stage: String,
    pub title: String,
    pub posting: String,
    pub mtg: String,
    /// 完全体の段の土台 (初稿の結果)
    pub base: Option<Value>,
}

async fn run_pipeline(
    mm: &MiniMax,
    input: &RunInput,
    progress: &(dyn Fn(&str) + Send + Sync),
) -> Result<Value, String> {
    let t0 = Instant::now();
    let ng =
        super::handlers::load_ng_rules().map_err(|e| format!("NGワードの規則を読めません: {e}"))?;
    let base_source = input
        .base
        .as_ref()
        .and_then(|b| b.get("source_text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let posting = if input.posting.trim().is_empty() {
        base_source
    } else {
        input.posting.clone()
    };

    // 工程ごとにかかった秒数 (どこが遅いかを結果で見るため)。
    let mut timings: Vec<(String, u64)> = Vec::new();
    let mut mark = Instant::now();
    let mut lap = |name: &str, timings: &mut Vec<(String, u64)>| {
        timings.push((name.to_string(), mark.elapsed().as_secs()));
        mark = Instant::now();
    };
    let mut digest_text = String::new();
    let mut digest_info = Value::Null;
    if !input.mtg.trim().is_empty() {
        progress("初回MTGの記録から抜き書き");
        let d = digest(mm, &input.mtg).await?;
        lap("抜き書き", &mut timings);
        digest_info = json!({"quoted": d.quoted, "dropped": d.dropped});
        digest_text = d.text;
    }
    let source = [posting.trim(), digest_text.trim()]
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n\n");
    if source.is_empty() {
        return Err("顧客の求人票か初回MTGの記録が必要です".into());
    }

    progress("労働条件の抜き出し");
    // 労働条件の抜き出しは同じ依頼を 2 本同時に回し、照合を通った項目を合わせる (12-16: 求人票の PDF の表から
    // 読むと、回ごとに雇用形態・勤務時間が抜けたり入ったりした)。同時なので時間は増えない。
    let (facts_r, facts_r2, strategy, points) = tokio::join!(
        facts(mm, &source),
        facts(mm, &source),
        analysis_and_persona(mm, &source, &input.title),
        async {
            if digest_text.is_empty() {
                String::new()
            } else {
                mtg_points(mm, &digest_text).await.unwrap_or_default()
            }
        }
    );
    let mut facts = match (facts_r, facts_r2) {
        (Ok(a), Ok(b)) => {
            let mut merged = a;
            for (k, f) in b {
                let take = merged
                    .get(&k)
                    .map(|m| m.status != "verified")
                    .unwrap_or(true);
                if take && f.status == "verified" {
                    merged.insert(k, f);
                }
            }
            merged
        }
        (Ok(a), Err(_)) | (Err(_), Ok(a)) => a,
        (Err(e), Err(_)) => return Err(e),
    };
    lap("労働条件の抜き出し・MTG の要点", &mut timings);
    let brief = strategy_brief(&strategy);
    // 文章の工程には、抜き書きの代わりに整理した要点を渡す (要点が作れなければ抜き書きのまま)。
    let digest_for_writing = if points.is_empty() {
        digest_text.clone()
    } else {
        format!("【初回MTGで分かった仕事の要点】\n{points}")
    };

    let base_appeal: BTreeMap<String, String> = input
        .base
        .as_ref()
        .and_then(|b| b.pointer("/hrhacker/generated_fields"))
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, g)| {
                    let v = g.get("value")?.as_str()?;
                    (!v.trim().is_empty()).then(|| (k.clone(), v.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();

    // 「条件の言葉を整える」と 1 回目の「書く」は互いに待たないので同時に回す (12-15「時間かかりすぎ」)。
    // 書く工程の材料は整える前の事実 (値は原文の写し) で足りる。数字は今までどおり原文と照合する。
    progress("条件の言葉を整える・求人の文章を書く");
    let raw_facts_text = job_types::facts_to_text(&facts);
    let mut tidied = facts.clone();
    // 1 回目の文章は 2 本同時に作り、検査で引っかかる列が少ない方を使う (12-16: 回ごとのぶれが大きい)。
    let (tidy_notes, first_raw, second_raw) = tokio::join!(
        async {
            let mut notes = tidy_facts(mm, &source, &mut tidied, &ng).await;
            for (k, why) in review_conditions(mm, &source, &tidied).await {
                if let Some(f) = tidied.get_mut(&k) {
                    if f.status == "verified" {
                        notes.push(format!("{k}: 再レビューで外しました（{why}）"));
                        f.status = "rejected".into();
                        f.value.clear();
                    }
                }
            }
            notes
        },
        write_appeal(
            mm,
            &source,
            &raw_facts_text,
            &digest_for_writing,
            &brief,
            &base_appeal,
            &[]
        ),
        write_appeal(
            mm,
            &source,
            &raw_facts_text,
            &digest_for_writing,
            &brief,
            &base_appeal,
            &[]
        ),
    );
    facts = tidied;
    let facts_text = job_types::facts_to_text(&facts);
    let first_raw = match (first_raw, second_raw) {
        (Ok(a), Ok(b)) => {
            if appeal_score(&b, &source, &ng) < appeal_score(&a, &source, &ng) {
                b
            } else {
                a
            }
        }
        (Ok(a), Err(_)) | (Err(_), Ok(a)) => a,
        (Err(e), Err(_)) => return Err(e),
    };
    let mut first_raw = Some(first_raw);
    lap("条件を整える・文章を書く（同時）", &mut timings);

    // 列ごとに、検査と再レビューを通った版を残す。残りの列だけ理由を添えて書き直す (最大 MAX_REWRITES 回)。
    let mut accepted: BTreeMap<String, hrhacker::GeneratedField> = BTreeMap::new();
    let mut last: BTreeMap<String, hrhacker::GeneratedField> = BTreeMap::new();
    let mut last_raw = json!({});
    let mut notes: Vec<String> = Vec::new();
    let mut review_notes: HashMap<String, String> = HashMap::new();
    for round in 0..=MAX_REWRITES {
        progress(if round == 0 {
            "求人の文章を書く"
        } else {
            "指摘を直して書き直す"
        });
        let raw = match first_raw.take() {
            Some(raw) => raw,
            None => {
                // 通らなかった列だけ、今の文と指摘を渡して指摘の箇所を直させる。返らなければ列ごと書き直す。
                let targets: Vec<(String, String, Vec<String>)> = last
                    .iter()
                    .filter(|(k, _)| !accepted.contains_key(*k))
                    .filter_map(|(k, g)| {
                        let text = last_raw.get(k)?.as_str()?.to_string();
                        (!text.trim().is_empty()).then(|| (k.clone(), text, g.issues.clone()))
                    })
                    .collect();
                let fixed = if targets.is_empty() {
                    Err(String::new())
                } else {
                    fix_fields(mm, &source, &targets).await
                };
                let raw = match fixed {
                    Ok(fixed) => {
                        let mut merged = last_raw.clone();
                        if let (Some(m), Some(f)) = (merged.as_object_mut(), fixed.as_object()) {
                            for (k, v) in f {
                                m.insert(k.clone(), v.clone());
                            }
                        }
                        merged
                    }
                    Err(_) => {
                        write_appeal(
                            mm,
                            &source,
                            &facts_text,
                            &digest_for_writing,
                            &brief,
                            &base_appeal,
                            &notes,
                        )
                        .await?
                    }
                };
                lap(&format!("指摘の箇所を直す{round}回目"), &mut timings);
                raw
            }
        };
        last_raw = raw.clone();
        let mut generated = hrhacker::validate_generated(&source, &raw, &ng);
        for (k, g) in generated.iter_mut() {
            let more = appeal_issues(k, &g.value, &source, &ng);
            if g.status == "generated_verified" && !more.is_empty() {
                g.status = "review_required".into();
                g.issues.extend(more);
                g.value.clear();
            }
        }
        progress("再レビュー");
        let pending_review: BTreeMap<String, hrhacker::GeneratedField> = generated
            .iter()
            .filter(|(k, _)| !accepted.contains_key(*k))
            .map(|(k, g)| (k.clone(), g.clone()))
            .collect();
        let found = llm_review(mm, &source, &pending_review).await;
        lap(&format!("再レビュー{}回目", round + 1), &mut timings);
        // 重大な指摘は直るまで通さない。軽微な指摘 (冗長・言い回し) は 1 回だけ直させ、それ以降は文章を残す
        // (12-15: 言い回しの指摘で 9 割できた仕事内容が空欄になっていた)。
        for (k, (severe, why)) in &found {
            if !severe && round > 0 {
                continue;
            }
            if let Some(g) = generated.get_mut(k) {
                if g.status == "generated_verified" {
                    let tag = if *severe {
                        "再レビュー"
                    } else {
                        "再レビュー（軽微）"
                    };
                    g.issues.push(format!("{tag}: {why}"));
                }
            }
            review_notes.insert(k.clone(), why.clone());
        }
        for (k, g) in &generated {
            if !accepted.contains_key(k) && g.status == "generated_verified" && g.issues.is_empty()
            {
                accepted.insert(k.clone(), g.clone());
                review_notes.remove(k);
            }
        }
        last = generated;
        if accepted.len() == last.len() {
            break;
        }
        notes = last
            .iter()
            .filter(|(k, _)| !accepted.contains_key(*k))
            .flat_map(|(k, g)| g.issues.iter().map(move |i| format!("{k}: {i}")))
            .collect();
        if !accepted.is_empty() {
            notes.push(format!(
                "次の項目は今の案で確定 (書き直さなくてよい): {}",
                accepted.keys().cloned().collect::<Vec<_>>().join(" / ")
            ));
        }
    }
    // 書き直しても通らなかった列は、空欄にして人が確かめる (それっぽい値で埋めない)。
    let mut generated = last;
    for (k, g) in generated.iter_mut() {
        if let Some(ok) = accepted.get(k) {
            *g = ok.clone();
        } else {
            g.status = "review_required".into();
            g.value.clear();
        }
    }
    progress("ペルソナ向けに書き直す");
    // ④⑤ は共通の部品 (finish) を使う (12-17: どの作り方でも同じ一連にする)。
    let no_extra = super::finish::no_extra();
    let mut slots: Vec<super::finish::Slot> = super::finish::hrhacker_slots(&json!(generated
        .iter()
        .filter(|(_, g)| g.status == "generated_verified")
        .map(|(k, g)| (k.clone(), Value::String(g.value.clone())))
        .collect::<serde_json::Map<String, Value>>()));
    slots.retain(|s| !s.text.trim().is_empty());
    let rewrite =
        super::finish::rewrite_for_persona(mm, &source, &brief, &mut slots, &ng, &no_extra).await;
    lap("ペルソナ向けに書き直す", &mut timings);
    progress("仕上げ (Gemini)");
    let polish = super::finish::polish(&source, &mut slots, &ng, &no_extra).await;
    for sl in &slots {
        if let Some(g) = generated.get_mut(&sl.key) {
            g.value = sl.text.clone();
        }
    }
    lap("仕上げ（Gemini）", &mut timings);
    // メリットは 1 行に 1 つ、行の頭に「・」をそろえる (最初の行にしか付かないことがあった)。
    if let Some(g) = generated.get_mut("merit") {
        if g.status == "generated_verified" {
            g.value = g
                .value
                .lines()
                .map(|l| {
                    l.trim()
                        .trim_start_matches(['・', '-', '●', '■'])
                        .trim()
                        .to_string()
                })
                .filter(|l| !l.is_empty())
                .map(|l| format!("・{l}"))
                .collect::<Vec<_>>()
                .join("\n");
        }
    }
    let hr = super::handlers::hrhacker_ok_response(&source, &facts, &generated, 1);
    Ok(json!({
        "stage": input.stage,
        "source_text": source,
        "facts": facts,
        "facts_text": facts_text,
        "digest": digest_info,
        "mtg_points": points,
        "polish": polish,
        "strategy": strategy,
        "persona_rewrite": rewrite,
        "tidy_notes": tidy_notes,
        "review_notes": review_notes,
        "hrhacker": hr,
        "elapsed_sec": t0.elapsed().as_secs(),
        "timings": timings.iter().map(|(k, v)| json!({"step": k, "sec": v})).collect::<Vec<_>>(),
    }))
}

// ───────── 保存 (監査 Turso の表 jobgen_auto_runs) と HTTP ─────────

fn progress_map() -> &'static std::sync::Mutex<HashMap<String, String>> {
    static P: OnceLock<std::sync::Mutex<HashMap<String, String>>> = OnceLock::new();
    P.get_or_init(Default::default)
}
fn slots() -> &'static Semaphore {
    static S: OnceLock<Semaphore> = OnceLock::new();
    S.get_or_init(|| Semaphore::new(CONCURRENT_RUNS))
}
/// 案件を指定しない一覧の控え。鍵は案件の実行も含むか (見てよい人と、そうでない人で中身が違う)。
type ListCache = Mutex<HashMap<bool, (Instant, Value)>>;
static LIST_CACHE: OnceLock<ListCache> = OnceLock::new();
fn list_cache() -> &'static ListCache {
    LIST_CACHE.get_or_init(Default::default)
}

fn err(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"status": "error", "message": msg}))).into_response()
}

async fn session_email(session: &Session) -> Option<String> {
    session
        .get::<String>(crate::auth::SESSION_USER_KEY)
        .await
        .ok()
        .flatten()
        .map(|e| e.to_lowercase())
}

/// 実行に結び付いた取引 ID (無ければ空文字)。
const DEAL_ID_COLUMN: &str = "COALESCE(d.deal_id,'') AS deal_id";
const RUNS_WITH_DEAL: &str =
    "jobgen_auto_runs r LEFT JOIN jobgen_auto_run_deals d ON d.run_id=r.id";

/// HubSpot の取引 ID の形 (案件管理の `valid_id` と同じ)。
fn valid_deal_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 30 && id.bytes().all(|b| b.is_ascii_digit())
}

fn deal_of(row: &HashMap<String, Value>) -> &str {
    row.get("deal_id").and_then(Value::as_str).unwrap_or("")
}

/// 案件に結び付いた実行を見てよい人か。案件そのものを読む決まり (`/api/crm/*` と同じ) に合わせる:
/// 会社ドメインの Google ログインで、無効化されていない人。担当者では絞らない (2026-10-07 の決定: 全員が全件を読める)。
/// さらに、試しているテスターだけに絞る (`auth::consulting_testers`)。
/// 案件なしの実行には使わない (従来どおり求人票生成の画面に入れる人)。
async fn may_read_deals(
    session: &Session,
    state: &Arc<AppState>,
    access: &crate::crm::rbac::CrmAccess,
) -> Result<(), Response> {
    let principal = crate::crm::rbac::authorize(
        session,
        state,
        access,
        Some(crate::hubspot::RecordType::Deal),
    )
    .await
    .map_err(|_| {
        err(
            StatusCode::FORBIDDEN,
            "案件の求人は、会社の Google アカウントでログインした人だけが使えます",
        )
    })?;
    if !crate::crm::rbac::resolve_role(&principal).reads_all_records() {
        return Err(err(
            StatusCode::FORBIDDEN,
            "この案件を見る権限を確かめられませんでした",
        ));
    }
    crate::auth::consulting_testers::require(session, state)
        .await
        .map_err(IntoResponse::into_response)
}

fn crm_access() -> crate::crm::rbac::CrmAccess {
    crate::crm::rbac::CrmAccess::from_env()
}

async fn load_run(audit: &AuditDb, id: &str) -> Result<Option<HashMap<String, Value>>, String> {
    let id = id.to_string();
    pending::blocking(audit, move |db| {
        db.query(
            &format!("SELECT r.id,r.stage,r.title,r.created_by,r.created_at,r.updated_at,r.status,r.base_run_id,r.error,r.result,{DEAL_ID_COLUMN} FROM {RUNS_WITH_DEAL} WHERE r.id=?1"),
            &[&id],
        )
    })
    .await?
    .map(|mut rows| rows.pop())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartBody {
    stage: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    posting_text: String,
    #[serde(default)]
    mtg_text: String,
    #[serde(default)]
    base_run_id: String,
    /// 案件管理の案件から始めたときの取引 ID。空なら案件なし (従来どおり)。
    #[serde(default)]
    deal_id: String,
}

/// `POST /api/jobgen/auto/runs` — 裏で作り始める。すぐ id を返す。
pub async fn api_start(
    State(state): State<Arc<AppState>>,
    session: Session,
    headers: HeaderMap,
    Json(body): Json<StartBody>,
) -> Response {
    start_run(
        state,
        session,
        headers,
        body,
        &crm_access(),
        MiniMax::from_env(),
    )
    .await
}

async fn start_run(
    state: Arc<AppState>,
    session: Session,
    headers: HeaderMap,
    body: StartBody,
    access: &crate::crm::rbac::CrmAccess,
    mm: Option<MiniMax>,
) -> Response {
    if headers
        .get("x-requested-with")
        .and_then(|v| v.to_str().ok())
        != Some("fetch")
    {
        return err(StatusCode::FORBIDDEN, "csrf_required");
    }
    let Some(email) = session_email(&session).await else {
        return err(StatusCode::UNAUTHORIZED, "ログインしてください");
    };
    let mut deal_id = body.deal_id.clone();
    if !deal_id.is_empty() {
        if !valid_deal_id(&deal_id) {
            return err(StatusCode::BAD_REQUEST, "案件の ID が不正です");
        }
        if let Err(denied) = may_read_deals(&session, &state, access).await {
            return denied;
        }
    }
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "結果の置き場 (監査DB) が使えません",
        );
    };
    let Some(mm) = mm else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "MINIMAX_API_KEY が設定されていません",
        );
    };
    if body.title.chars().count() > TITLE_LIMIT
        || body.posting_text.chars().count() > POSTING_LIMIT
        || body.mtg_text.chars().count() > MTG_LIMIT
    {
        return err(StatusCode::PAYLOAD_TOO_LARGE, "入力が長すぎます");
    }
    let mut base = None;
    match body.stage.as_str() {
        "first" => {
            if body.posting_text.trim().is_empty() {
                return err(StatusCode::BAD_REQUEST, "顧客の求人票を貼ってください");
            }
        }
        "full" => {
            if body.mtg_text.trim().is_empty() {
                return err(StatusCode::BAD_REQUEST, "初回MTGの記録を貼ってください");
            }
            if !body.base_run_id.is_empty() {
                let row = match load_run(&audit, &body.base_run_id).await {
                    Ok(Some(r)) => r,
                    Ok(None) => return err(StatusCode::NOT_FOUND, "土台の初稿が見つかりません"),
                    Err(_) => return err(StatusCode::SERVICE_UNAVAILABLE, "監査DBを読めません"),
                };
                // 土台が案件の実行なら、同じ案件の実行として残す。別の案件へは持ち出さない。
                let base_deal = deal_of(&row);
                if !base_deal.is_empty() {
                    if deal_id.is_empty() {
                        if let Err(denied) = may_read_deals(&session, &state, access).await {
                            return denied;
                        }
                        deal_id = base_deal.to_string();
                    } else if deal_id != base_deal {
                        return err(StatusCode::BAD_REQUEST, "土台の初稿は別の案件のものです");
                    }
                }
                let result = row.get("result").and_then(Value::as_str).unwrap_or("");
                match serde_json::from_str::<Value>(result) {
                    Ok(v) if v.get("hrhacker").is_some() => base = Some(v),
                    _ => return err(StatusCode::BAD_REQUEST, "土台の初稿がまだできていません"),
                }
            }
        }
        _ => return err(StatusCode::BAD_REQUEST, "stage は first か full"),
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = Utc::now().to_rfc3339();
    let title: String = body.title.trim().chars().take(TITLE_LIMIT).collect();
    let (rid, rstage, rtitle, remail, rnow, rbase) = (
        id.clone(),
        body.stage.clone(),
        title.clone(),
        email.clone(),
        now.clone(),
        body.base_run_id.clone(),
    );
    let rdeal = deal_id;
    let inserted = pending::blocking(&audit, move |db| {
        // 結び付けを先に書く。後の INSERT が失敗しても、実行の無い結び付けは一覧に出ない。
        // 逆の順だと、案件の実行が「案件なし」として残ることがある。
        if !rdeal.is_empty() {
            db.execute(
                "INSERT INTO jobgen_auto_run_deals(run_id,deal_id) VALUES(?1,?2)",
                &[&rid, &rdeal],
            )?;
        }
        db.execute(
            "INSERT INTO jobgen_auto_runs(id,stage,title,created_by,created_at,updated_at,status,base_run_id,error,result) VALUES(?1,?2,?3,?4,?5,?5,'running',?6,'','')",
            &[&rid, &rstage, &rtitle, &remail, &rnow, &rbase],
        )
    })
    .await;
    if !matches!(inserted, Ok(Ok(()))) {
        return err(StatusCode::SERVICE_UNAVAILABLE, "監査DBに書けません");
    }
    list_cache().lock().await.clear();
    progress_map()
        .lock()
        .unwrap()
        .insert(id.clone(), "順番待ち".into());
    let input = RunInput {
        stage: body.stage,
        title,
        posting: body.posting_text,
        mtg: body.mtg_text,
        base,
    };
    let rid = id.clone();
    tokio::spawn(async move {
        let _permit = slots().acquire().await;
        let pid = rid.clone();
        let progress = move |step: &str| {
            progress_map()
                .lock()
                .unwrap()
                .insert(pid.clone(), step.to_string());
        };
        let outcome = run_pipeline(&mm, &input, &progress).await;
        let (status, error, result) = match outcome {
            Ok(v) => ("done", String::new(), v.to_string()),
            Err(e) => {
                tracing::warn!(target: "jobgen_auto", run = %rid, "failed: {e}");
                ("failed", e, String::new())
            }
        };
        let now = Utc::now().to_rfc3339();
        let wid = rid.clone();
        let saved = pending::blocking(&audit, move |db| {
            db.execute(
                "UPDATE jobgen_auto_runs SET status=?1,error=?2,result=?3,updated_at=?4 WHERE id=?5",
                &[&status.to_string(), &error, &result, &now, &wid],
            )
        })
        .await;
        if !matches!(saved, Ok(Ok(()))) {
            tracing::warn!(target: "jobgen_auto", run = %rid, "結果を監査DBに書けませんでした");
        }
        progress_map().lock().unwrap().remove(&rid);
        list_cache().lock().await.clear();
    });
    (
        StatusCode::ACCEPTED,
        Json(json!({"status": "ok", "id": id})),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct ListQuery {
    /// 案件 (取引 ID)。指定したらその案件の実行だけを返す。
    #[serde(default)]
    deal: String,
}

/// `GET /api/jobgen/auto/runs[?deal=取引ID]` — 直近 50 件 (全員分)。結果の本文は含めない。
/// 案件に結び付いた実行は、案件を読める人にだけ出す。
pub async fn api_list(
    State(state): State<Arc<AppState>>,
    session: Session,
    axum::extract::Query(query): axum::extract::Query<ListQuery>,
) -> Response {
    list_runs(state, session, query, &crm_access()).await
}

async fn list_runs(
    state: Arc<AppState>,
    session: Session,
    query: ListQuery,
    access: &crate::crm::rbac::CrmAccess,
) -> Response {
    let deal = query.deal;
    if !deal.is_empty() {
        if !valid_deal_id(&deal) {
            return err(StatusCode::BAD_REQUEST, "案件の ID が不正です");
        }
        if let Err(denied) = may_read_deals(&session, &state, access).await {
            return denied;
        }
    }
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "結果の置き場 (監査DB) が使えません",
        );
    };
    // 案件を読めない人には、案件なしの実行だけで 50 件を取る (取った後で除くと、古い実行が押し出されて消える)。
    // テスターでなければログイン情報だけで決まるので、無効化・役割の照会はしない (案件なしの使い方に照会を足さない)。
    let everything = deal.is_empty()
        && crate::auth::consulting_testers::require(&session, &state)
            .await
            .is_ok()
        && may_read_deals(&session, &state, access).await.is_ok();
    let cached = if deal.is_empty() {
        list_cache().lock().await.get(&everything).cloned()
    } else {
        None
    };
    let rows = match cached {
        Some((at, v)) if at.elapsed() < Duration::from_secs(10) => v,
        _ => {
            let wanted = deal.clone();
            let r = pending::blocking(&audit, move |db| {
                let select = format!("SELECT r.id,r.stage,r.title,r.created_by,r.created_at,r.updated_at,r.status,r.base_run_id,r.error,{DEAL_ID_COLUMN} FROM {RUNS_WITH_DEAL}");
                let order = "ORDER BY r.created_at DESC LIMIT 50";
                if everything {
                    db.query(&format!("{select} {order}"), &[])
                } else if wanted.is_empty() {
                    db.query(&format!("{select} WHERE d.deal_id IS NULL {order}"), &[])
                } else {
                    db.query(
                        &format!("{select} WHERE d.deal_id=?1 {order}"),
                        &[&wanted],
                    )
                }
            })
            .await;
            let Ok(Ok(rows)) = r else {
                return err(StatusCode::SERVICE_UNAVAILABLE, "監査DBを読めません");
            };
            let v = json!(rows);
            if deal.is_empty() {
                list_cache()
                    .lock()
                    .await
                    .insert(everything, (Instant::now(), v.clone()));
            }
            v
        }
    };
    let rows = rows.as_array().cloned().unwrap_or_default();
    let progress = progress_map().lock().unwrap().clone();
    let runs: Vec<Value> = rows
        .into_iter()
        .map(|mut r| {
            if let Some(id) = r.get("id").and_then(Value::as_str) {
                if let Some(p) = progress.get(id) {
                    r["step"] = json!(p);
                }
            }
            r
        })
        .collect();
    Json(json!({"status": "ok", "runs": runs})).into_response()
}

/// `GET /api/jobgen/auto/runs/{id}` — 1 件の結果。
pub async fn api_get(
    State(state): State<Arc<AppState>>,
    session: Session,
    Path(id): Path<String>,
) -> Response {
    get_run(state, session, id, &crm_access()).await
}

async fn get_run(
    state: Arc<AppState>,
    session: Session,
    id: String,
    access: &crate::crm::rbac::CrmAccess,
) -> Response {
    if uuid::Uuid::parse_str(&id).is_err() {
        return err(StatusCode::BAD_REQUEST, "id が不正です");
    }
    let Some(audit) = state.audit.clone() else {
        return err(
            StatusCode::SERVICE_UNAVAILABLE,
            "結果の置き場 (監査DB) が使えません",
        );
    };
    match load_run(&audit, &id).await {
        Ok(Some(mut row)) => {
            if !deal_of(&row).is_empty() {
                if let Err(denied) = may_read_deals(&session, &state, access).await {
                    return denied;
                }
            }
            let result = row
                .remove("result")
                .and_then(|v| v.as_str().map(str::to_owned))
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .unwrap_or(Value::Null);
            let mut v = json!(row);
            v["result"] = result;
            if let Some(p) = progress_map().lock().unwrap().get(&id) {
                v["step"] = json!(p);
            }
            Json(json!({"status": "ok", "run": v})).into_response()
        }
        Ok(None) => err(StatusCode::NOT_FOUND, "見つかりません"),
        Err(_) => err(StatusCode::SERVICE_UNAVAILABLE, "監査DBを読めません"),
    }
}

/// 起動時: 前のプロセスで作成中のまま止まった行を「止まった」にする (再起動で裏の処理は消えるため)。
pub fn spawn_recover(state: Arc<AppState>) {
    let Some(audit) = state.audit.clone() else {
        return;
    };
    tokio::spawn(async move {
        let now = Utc::now().to_rfc3339();
        let _ = pending::blocking(&audit, move |db| {
            db.execute(
                "UPDATE jobgen_auto_runs SET status='failed',error='アプリの再起動で止まりました。もう一度作ってください。',updated_at=?1 WHERE status='running'",
                &[&now],
            )
        })
        .await;
    });
}

/// MiniMax に1回だけ答えさせ、読めた JSON (必要なキーがそろったもの) と答えの文をそのまま返す。
/// 応募者ジャーニー診断で、崩れた答えを Gemini に直させるために使う (12-17)。
pub(super) async fn minimax_draft(
    mm: &MiniMax,
    prompt: &str,
    schema: &Value,
) -> Result<(Option<Value>, String), String> {
    let full = format!(
        "{prompt}\n\n# 出力の形 (JSON Schema。キー名は 1 文字も変えない)\n{}\n説明やコードブロックは付けず、JSON だけを出力してください。",
        serde_json::to_string(schema).unwrap_or_default()
    );
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let text = mm.chat(&full, Think::High).await?;
    let parsed = crate::crm::talk_review::judge::extract_json(&text)
        .filter(|v| required.iter().all(|k| v.get(*k).is_some()));
    Ok((parsed, text))
}

#[cfg(test)]
#[path = "auto_tests.rs"]
mod tests;
