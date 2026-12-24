//! コンサルKPI の夜の更新の C6 (AI を使う段) の共通部分。MiniMax の呼び方は非公開リポジトリの夜の更新と同じ
//! (`extract_consulting.minimax_call_checked`・`minimax_gateway`・`minimax_quota`)。
//!
//! - モデルは `MINIMAX_MODEL` (既定 `MiniMax-M3`)、`max_tokens` 24000、`temperature` 0、`response_format` json_object。
//! - 本文の `base_resp.status_code` まで見て成否を決める。500・502・503・504・529・通信の失敗・`base_resp` の失敗は
//!   待って投げ直す (最大 5 回)。429 は投げ直さず、その回はもう呼ばない。それ以外の HTTP の失敗はその場で諦める。
//! - JSON が取り出せない・キーが半分以上違う・日本語以外が混ざったときは、プロンプトに一言足して投げ直す。
//! - 枠の歯止め (Python の `minimax_quota`、2026-12-24 のオーナー指示の形): 次のどれかで、その回はもう呼ばない。
//!   投げる前の毎回 (`QUOTA_EVERY` に 1 回だけ読み直す) と、新しい件を投げる前に見る。
//!   - 1 週間の枠の残り (`GET /token_plan/remains`、枠は使わない) が下限 (`CONSULTING_MINIMAX_MIN_WEEKLY_PCT`、既定 40) 未満
//!   - 5 時間の枠の残りが下限 (`CONSULTING_MINIMAX_MIN_INTERVAL_PCT`、既定 30) 未満
//!   - 残りを読めない
//!   - MiniMax が 429 (利用の上限) を返した
//! - 呼び出しの回数の上限 (`max_calls`) を超える呼び出しはしない (試しで回数を決めて回すため。0 は上限なし)。
//! - M4 に向けた呼び方 (どちらも既定では使わない。今の夜の更新の呼び方は変わらない):
//!   どちらも `call_checked` の系統 (議事・通話の要約・メールの読み・初回MTGの目標) だけに効く。種別・会社名・取引の選択 (`ask_plain`) は Python と同じく今のまま。
//!   - `MINIMAX_STREAM=1`: 答えを少しずつ受け取る (`stream`)。受け取り終えたら、普通の応答と同じ形に組み立てて同じ検査を通す。
//!   - `MINIMAX_REASONING_EFFORT` (`low`・`medium`・`high`・`xhigh`・`max`): 考える量を指定する。M3 では効かない (MiniMax の案内)。

pub mod lang;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

pub const DEFAULT_MODEL: &str = "MiniMax-M3";
/// 少しずつ受け取るとき、1 回の応答で持つ上限 (これを超えたら通信の失敗として投げ直す)
const STREAM_MAX_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_BASE_URL: &str = "https://api.minimax.io/v1";
const MAX_TOKENS: u32 = 24000;
const MAX_RETRIES: u32 = 5;
/// 1 週間の枠の残りの下限 (%)
const DEFAULT_MIN_WEEKLY_PCT: f64 = 40.0;
/// 5 時間の枠の残りの下限 (%)
const DEFAULT_MIN_INTERVAL_PCT: f64 = 30.0;
/// 枠の残りを読み直す間隔
const QUOTA_EVERY: Duration = Duration::from_secs(120);

/// MiniMax の呼び出し
pub struct MiniMax {
    http: reqwest::Client,
    key: String,
    base: String,
    pub model: String,
    min_weekly_pct: f64,
    min_interval_pct: f64,
    /// 429 (利用の上限) が返った。この回はもう呼ばない
    hit: std::sync::atomic::AtomicBool,
    /// 呼び出しの回数の上限 (0 は上限なし)
    max_calls: u64,
    /// 送った回数 (失敗した試行も含む)
    pub calls: AtomicU64,
    /// 返ってきた usage の合計 (失敗した試行の分も含む)
    pub tokens_in: AtomicU64,
    pub tokens_out: AtomicU64,
    /// 再試行・失敗の内訳 (Python の `MINIMAX_STATS`)
    pub stats: Mutex<Vec<(String, u64)>>,
    /// 最後に読んだ枠の残りから決めた、呼ばない理由 (呼んでよければ None)
    quota: Mutex<Option<(Instant, Option<String>)>>,
    /// 答えを少しずつ受け取るか (`MINIMAX_STREAM=1`)
    pub stream: bool,
    /// 考える量 (`MINIMAX_REASONING_EFFORT`。無ければ送らない)
    pub reasoning_effort: Option<String>,
}

/// `MINIMAX_REASONING_EFFORT` の値 (決まった値だけ。ほかは使わない)
fn effort_of(v: Option<String>) -> Option<String> {
    let v = v?.trim().to_lowercase();
    if ["low", "medium", "high", "xhigh", "max"].contains(&v.as_str()) {
        Some(v)
    } else {
        tracing::warn!(value = %v, "consulting_sync: MINIMAX_REASONING_EFFORT の値が違うので使いません");
        None
    }
}

/// 少しずつ受け取った応答 (`data: {...}` の行) を、普通の応答と同じ形 (choices・usage・base_resp) に組み立てる
/// (非公開リポジトリの試しの `stream_call` と同じ)
pub fn assemble_stream(raw: &[u8]) -> Value {
    let (mut content, mut finish, mut usage, mut base) =
        (String::new(), Value::Null, Value::Null, Value::Null);
    for line in raw.split(|b| *b == b'\n') {
        let line = String::from_utf8_lossy(line);
        let line = line.trim_end_matches('\r');
        let Some(data) = line.strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data == "[DONE]" {
            break;
        }
        let Ok(ch) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if let Some(b) = ch.get("base_resp").filter(|b| !b.is_null()) {
            base = b.clone();
        }
        if let Some(u) = ch
            .get("usage")
            .filter(|u| u.as_object().is_some_and(|m| !m.is_empty()))
        {
            usage = u.clone();
        }
        for c in ch
            .get("choices")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(piece) = c.pointer("/delta/content").and_then(Value::as_str) {
                content.push_str(piece);
            }
            if let Some(f) = c
                .get("finish_reason")
                .filter(|f| !f.is_null() && f.as_str() != Some(""))
            {
                finish = f.clone();
            }
        }
    }
    json!({"choices": [{"message": {"content": content}, "finish_reason": finish}],
           "usage": usage, "base_resp": base})
}

fn env_text(k: &str) -> Option<String> {
    std::env::var(k)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// AI を使う段を動かすか (Python の `ai_stage_enabled`。`CONSULTING_NIGHTLY_AI` が `1`)
pub fn enabled() -> bool {
    env_text("CONSULTING_NIGHTLY_AI").as_deref() == Some("1")
}

fn pct_env(name: &str, default: f64) -> f64 {
    env_text(name)
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// `CS_メタ` の「MiniMax の枠」に出す下限の説明 (Python の `minimax_quota.limit_text`)
pub fn limit_text() -> String {
    format!(
        "下限 1 週間 {}%・5 時間 {}%",
        pct_env("CONSULTING_MINIMAX_MIN_WEEKLY_PCT", DEFAULT_MIN_WEEKLY_PCT),
        pct_env(
            "CONSULTING_MINIMAX_MIN_INTERVAL_PCT",
            DEFAULT_MIN_INTERVAL_PCT
        )
    )
}

/// 枠を切って止めたときの `CS_メタ` の文 (Python の `minimax_quota.stopped_text`)
pub fn stopped_text(reason: &str) -> String {
    format!(
        "{reason}、MiniMax を使う段 (要約・メールの読み取り・種別判定) を止めました。次の夜以降に続きを読みます"
    )
}

impl MiniMax {
    /// 鍵 (`MINIMAX_API_KEY`) が無ければ None
    pub fn from_env(max_calls: u64) -> Option<Self> {
        let key = env_text("MINIMAX_API_KEY")?;
        Some(Self {
            http: reqwest::Client::builder().build().ok()?,
            key,
            base: env_text("MINIMAX_BASE_URL")
                .unwrap_or_else(|| DEFAULT_BASE_URL.into())
                .trim_end_matches('/')
                .to_string(),
            model: env_text("MINIMAX_MODEL").unwrap_or_else(|| DEFAULT_MODEL.into()),
            min_weekly_pct: env_text("CONSULTING_MINIMAX_MIN_WEEKLY_PCT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_MIN_WEEKLY_PCT),
            min_interval_pct: env_text("CONSULTING_MINIMAX_MIN_INTERVAL_PCT")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_MIN_INTERVAL_PCT),
            hit: std::sync::atomic::AtomicBool::new(false),
            max_calls,
            calls: AtomicU64::new(0),
            tokens_in: AtomicU64::new(0),
            tokens_out: AtomicU64::new(0),
            stats: Mutex::new(Vec::new()),
            quota: Mutex::new(None),
            stream: env_text("MINIMAX_STREAM").as_deref() == Some("1"),
            reasoning_effort: effort_of(env_text("MINIMAX_REASONING_EFFORT")),
        })
    }

    pub fn min_weekly_pct(&self) -> f64 {
        self.min_weekly_pct
    }

    fn count(&self, k: &str) {
        let mut s = self.stats.lock().expect("stats");
        match s.iter_mut().find(|(x, _)| x == k) {
            Some((_, n)) => *n += 1,
            None => s.push((k.to_string(), 1)),
        }
    }

    /// 回数の上限に達したか
    pub fn exhausted(&self) -> bool {
        self.max_calls > 0 && self.calls.load(Ordering::Relaxed) >= self.max_calls
    }

    /// 1 週間の枠の残り (%)。読めなければ None (枠は使わない)
    pub async fn weekly_remaining_percent(&self) -> Option<f64> {
        self.remaining().await.ok().map(|(w, _)| w)
    }

    /// (1 週間の枠の残り %, 5 時間の枠の残り %)。読めなければ理由 (Python の `remaining`)
    pub async fn remaining(&self) -> Result<(f64, Option<f64>), String> {
        let r = self
            .http
            .get(format!("{}/token_plan/remains", self.base))
            .bearer_auth(&self.key)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|_| "通信の失敗".to_string())?;
        let st = r.status().as_u16();
        let b = crate::mem_watch::read_body(crate::mem_watch::Peer::MiniMax, r)
            .await
            .map_err(|_| "通信の失敗".to_string())?;
        let d: Value =
            serde_json::from_slice(&b).map_err(|_| format!("HTTP {st} / 本文が読めません"))?;
        let code = d.pointer("/base_resp/status_code");
        if !matches!(code, None | Some(Value::Null)) && code.and_then(Value::as_i64) != Some(0) {
            return Err(format!(
                "HTTP {st} / {}",
                code.map(Value::to_string).unwrap_or_default()
            ));
        }
        let num = |v: Option<&Value>| match v {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(s)) => s.trim().parse().ok(),
            _ => None,
        };
        let rows = d
            .get("model_remains")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let row = rows
            .iter()
            .find(|r| r.get("model_name").and_then(Value::as_str) == Some("general"))
            .or_else(|| rows.first());
        let Some(weekly) = row.and_then(|r| num(r.get("current_weekly_remaining_percent"))) else {
            return Err(format!("HTTP {st} / 残りの欄がありません"));
        };
        Ok((
            weekly,
            row.and_then(|r| num(r.get("current_interval_remaining_percent"))),
        ))
    }

    /// 呼ばない理由。呼んでよければ None (Python の `reason_to_stop`)
    pub async fn reason_to_stop(&self) -> Option<String> {
        if self.hit.load(Ordering::Relaxed) {
            return Some("MiniMax が利用の上限 (429) を返したため".into());
        }
        let g = |p: f64| format!("{p}").trim_end_matches(".0").to_string();
        match self.remaining().await {
            Err(why) => {
                tracing::warn!(reason = %why, "consulting_sync: MiniMax の枠の残りを読めませんでした。MiniMax の段を止めます");
                Some("MiniMax の枠の残りを読めないため".into())
            }
            Ok((w, _)) if w < self.min_weekly_pct => Some(format!(
                "MiniMax の 1 週間の枠の残りが {}% で、下限 {}% を切ったため",
                g(w),
                g(self.min_weekly_pct)
            )),
            Ok((_, Some(i))) if i < self.min_interval_pct => Some(format!(
                "MiniMax の 5 時間の枠の残りが {}% で、下限 {}% を切ったため",
                g(i),
                g(self.min_interval_pct)
            )),
            Ok(_) => None,
        }
    }

    /// 新しい件を投げてよいか。残りは `QUOTA_EVERY` に 1 回だけ読む (Python の `ok`)
    pub async fn ok(&self) -> bool {
        self.stop_reason().await.is_none()
    }

    /// 今の呼ばない理由 (`QUOTA_EVERY` に 1 回だけ読み直す)
    pub async fn stop_reason(&self) -> Option<String> {
        if self.hit.load(Ordering::Relaxed) {
            return Some("MiniMax が利用の上限 (429) を返したため".into());
        }
        let cached = self.quota.lock().expect("quota").clone();
        match cached {
            Some((at, why)) if at.elapsed() < QUOTA_EVERY => why,
            _ => {
                let why = self.reason_to_stop().await;
                *self.quota.lock().expect("quota") = Some((Instant::now(), why.clone()));
                why
            }
        }
    }

    /// 呼んで、使える JSON を返す。使えなければ None (理由は `stats` に数える)。
    /// `prompt` はスキーマの指示文を足す前のもの (日本語の検査で元の文章として使う)
    pub async fn call_checked(
        &self,
        prompt: &str,
        instruction: &str,
        keys: &[&str],
        timeout: Duration,
    ) -> Option<Map<String, Value>> {
        self.call_checked_with(prompt, instruction, keys, timeout, None)
            .await
    }

    /// `call_checked` に、答えの検査を 1 つ足したもの。`extra` が (数える名前, やり直しの一言) を返したら、
    /// その一言を足して投げ直す。キーの検査の後、日本語の検査の前に見る
    pub async fn call_checked_with(
        &self,
        prompt: &str,
        instruction: &str,
        keys: &[&str],
        timeout: Duration,
        extra: Option<&(dyn Fn(&Map<String, Value>) -> Option<(String, String)> + Sync)>,
    ) -> Option<Map<String, Value>> {
        self.call_checked_full(prompt, instruction, keys, timeout, extra, 0.0)
            .await
    }

    /// `call_checked_with` の温度を決めるもの (通話の要約は Python の `default_llm` と同じ 0.01)
    pub async fn call_checked_full(
        &self,
        prompt: &str,
        instruction: &str,
        keys: &[&str],
        timeout: Duration,
        extra: Option<&(dyn Fn(&Map<String, Value>) -> Option<(String, String)> + Sync)>,
        temperature: f64,
    ) -> Option<Map<String, Value>> {
        self.call_inner(
            prompt,
            instruction,
            keys,
            timeout,
            extra,
            temperature,
            MAX_TOKENS,
            true,
        )
        .await
    }

    /// 答えの形を付けずに呼ぶ (初回MTGの目標。Python の `llm_call_minimax(strict_keys=False, max_tokens=…)`。
    /// 答えの形を渡さないので `response_format` も付けない)
    pub async fn call_text_json(
        &self,
        prompt: &str,
        timeout: Duration,
        max_tokens: u32,
    ) -> Option<Map<String, Value>> {
        self.call_inner(prompt, "", &[], timeout, None, 0.0, max_tokens, false)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn call_inner(
        &self,
        prompt: &str,
        instruction: &str,
        keys: &[&str],
        timeout: Duration,
        extra: Option<&(dyn Fn(&Map<String, Value>) -> Option<(String, String)> + Sync)>,
        temperature: f64,
        max_tokens: u32,
        json_format: bool,
    ) -> Option<Map<String, Value>> {
        let body_prompt = format!("{prompt}{instruction}");
        let mut content = body_prompt.clone();
        for i in 0..MAX_RETRIES {
            if self.exhausted() {
                self.count("回数の上限");
                return None;
            }
            // 枠の歯止め (Python の `MQ.blocked()`。投げ直す前にも見る)
            if !self.ok().await {
                return None;
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            let mut payload = json!({
                "model": self.model, "max_tokens": max_tokens, "temperature": temperature,
                "messages": [{"role": "user", "content": content}],
            });
            if json_format {
                payload["response_format"] = json!({"type": "json_object"});
            }
            if let Some(e) = &self.reasoning_effort {
                payload["reasoning_effort"] = json!(e);
            }
            if self.stream {
                payload["stream"] = json!(true);
            }
            let wait = |s: f64| tokio::time::sleep(Duration::from_secs_f64(s));
            let r = match self
                .http
                .post(format!("{}/chat/completions", self.base))
                .bearer_auth(&self.key)
                .timeout(timeout)
                .json(&payload)
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    self.count(if e.is_timeout() {
                        "接続_Timeout"
                    } else {
                        "接続_失敗"
                    });
                    wait((3.0 * (i + 1) as f64).min(20.0)).await;
                    continue;
                }
            };
            let st = r.status().as_u16();
            if st == 429 {
                // 利用の上限。この回はもう呼ばない (Python の `MQ.hit_limit()`。2026-12-24)
                self.count("HTTP429");
                self.hit.store(true, Ordering::Relaxed);
                return None;
            }
            if [500, 502, 503, 504, 529].contains(&st) {
                self.count(&format!("HTTP{st}"));
                wait((3.0 * (i + 1) as f64).min(20.0)).await;
                continue;
            }
            if !r.status().is_success() {
                self.count(&format!("HTTP{st}"));
                tracing::warn!("consulting_sync: MiniMax HTTP {st}");
                return None;
            }
            let d = if self.stream {
                let mut r = r;
                let mut raw: Vec<u8> = Vec::new();
                let mut broken = false;
                loop {
                    match r.chunk().await {
                        Ok(Some(c)) => {
                            crate::mem_watch::received(crate::mem_watch::Peer::MiniMax, c.len());
                            raw.extend_from_slice(&c);
                            if raw.len() > STREAM_MAX_BYTES {
                                broken = true;
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            self.count(if e.is_timeout() {
                                "接続_Timeout"
                            } else {
                                "接続_失敗"
                            });
                            broken = true;
                            break;
                        }
                    }
                }
                if broken {
                    wait((3.0 * (i + 1) as f64).min(20.0)).await;
                    continue;
                }
                assemble_stream(&raw)
            } else {
                let Ok(b) = crate::mem_watch::read_body(crate::mem_watch::Peer::MiniMax, r).await
                else {
                    self.count("JSONでない応答");
                    continue;
                };
                let Ok(d) = serde_json::from_slice::<Value>(&b) else {
                    self.count("JSONでない応答");
                    continue;
                };
                d
            };
            let u = d.get("usage").cloned().unwrap_or(json!({}));
            let num = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            self.tokens_in
                .fetch_add(num("prompt_tokens"), Ordering::Relaxed);
            self.tokens_out
                .fetch_add(num("completion_tokens"), Ordering::Relaxed);
            let code = d.pointer("/base_resp/status_code").cloned();
            if !matches!(code, None | Some(Value::Null))
                && code.as_ref().and_then(Value::as_i64) != Some(0)
            {
                self.count(&format!(
                    "base_resp_{}",
                    code.map(|c| c.to_string()).unwrap_or_default()
                ));
                wait((5.0 * (i + 1) as f64).min(30.0)).await;
                continue;
            }
            let Some(choice) = d.pointer("/choices/0") else {
                self.count("choicesが無い");
                continue;
            };
            let text = choice
                .pointer("/message/content")
                .and_then(Value::as_str)
                .unwrap_or("");
            let Some(mut obj) = extract_json(text) else {
                let cut = choice.get("finish_reason").and_then(Value::as_str) == Some("length");
                self.count(if cut {
                    "出力が上限で切れた"
                } else {
                    "JSONを取り出せない"
                });
                if cut {
                    content = format!(
                        "{body_prompt}\n\n【重要】考える過程は書かずに、指定の JSON だけを出力すること。"
                    );
                }
                continue;
            };
            let miss: Vec<&str> = keys
                .iter()
                .copied()
                .filter(|k| !obj.contains_key(*k))
                .collect();
            if !keys.is_empty() && miss.len() as f64 > keys.len() as f64 / 2.0 {
                self.count("キーが指示と違う");
                let mut m = miss.clone();
                m.sort();
                content = format!(
                    "{body_prompt}\n\n【やり直し】前回の出力はキー名が指示と違った。次のキーを必ずそのまま使うこと: {}",
                    m.join(", ")
                );
                continue;
            }
            if let Some((label, note)) = extra.and_then(|f| f(&obj)) {
                self.count(&label);
                content = format!("{body_prompt}{note}");
                continue;
            }
            if let Some((_, bad)) = lang::scan_obj(&Value::Object(obj.clone()), prompt) {
                self.count("日本語以外の混入");
                content = format!("{body_prompt}{}", lang::retry_note(&bad));
                continue;
            }
            obj.insert(
                "_usage".into(),
                json!({"prompt_tokens": u.get("prompt_tokens").cloned().unwrap_or(Value::Null),
                       "completion_tokens": u.get("completion_tokens").cloned().unwrap_or(Value::Null)}),
            );
            if i > 0 {
                self.count(&format!("{}回目で成功", i + 1));
            }
            return Some(obj);
        }
        self.count("最終的に失敗");
        None
    }
}

/// `ask_plain` が返せなかった理由
#[derive(Debug, Clone, PartialEq)]
pub enum AskFail {
    /// 新しい件を投げるのをやめる (Python の `ProviderStop` の種類)
    Stop(&'static str),
    /// 答えが JSON の辞書でない・上限で切れた (Python の `ValueError("invalid model response")`)
    Invalid,
}

impl MiniMax {
    /// 1 回呼ぶ (録画の種別・会社名・取引の選択。Python の `classify_recordings.ask`)。
    /// `content` は指示の文 + 答えの形。キー・日本語の検査はしない (呼ぶ側が答えを検査する)。
    /// 通信の失敗だけ 2 秒あけて 3 回まで試す。429・1002・1008 は利用の上限、401・403・1004 は認証、
    /// それ以外の失敗は接続先の問題として、この回はもう投げない
    pub async fn ask_plain(
        &self,
        content: &str,
        model: &str,
        timeout: Duration,
    ) -> Result<(Map<String, Value>, Value), AskFail> {
        for attempt in 0..3 {
            if self.exhausted() {
                return Err(AskFail::Stop("run_limit"));
            }
            if !self.ok().await {
                return Err(AskFail::Stop("provider_limit"));
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            let payload = json!({
                "model": model, "max_tokens": MAX_TOKENS, "temperature": 0.0,
                "messages": [{"role": "user", "content": content}],
                "response_format": {"type": "json_object"},
            });
            let sent = self
                .http
                .post(format!("{}/chat/completions", self.base))
                .bearer_auth(&self.key)
                .timeout(timeout)
                .json(&payload)
                .send()
                .await;
            let got = match sent {
                Ok(r) => {
                    let st = r.status().as_u16();
                    crate::mem_watch::read_body(crate::mem_watch::Peer::MiniMax, r)
                        .await
                        .map(|b| (st, b))
                        .map_err(|_| ())
                }
                Err(_) => Err(()),
            };
            let Ok((st, body)) = got else {
                self.count("接続_失敗");
                if attempt == 2 {
                    return Err(AskFail::Stop("connection_error"));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            };
            let d: Value = serde_json::from_slice(&body)
                .ok()
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            let code = d
                .pointer("/base_resp/status_code")
                .filter(|v| !v.is_null())
                .and_then(Value::as_f64);
            let has_code = d
                .pointer("/base_resp/status_code")
                .is_some_and(|v| !v.is_null());
            if st == 429 || matches!(code, Some(c) if c == 1002.0 || c == 1008.0) {
                if st == 429 {
                    self.hit.store(true, Ordering::Relaxed);
                }
                self.count("利用の上限");
                return Err(AskFail::Stop("provider_limit"));
            }
            if st == 401 || st == 403 || code == Some(1004.0) {
                self.count("認証");
                return Err(AskFail::Stop("authentication_error"));
            }
            if st >= 400 || (has_code && code != Some(0.0)) {
                self.count(&format!("HTTP{st}"));
                return Err(AskFail::Stop("provider_error"));
            }
            let u = d.get("usage").cloned().unwrap_or(json!({}));
            let num = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            self.tokens_in
                .fetch_add(num("prompt_tokens"), Ordering::Relaxed);
            self.tokens_out
                .fetch_add(num("completion_tokens"), Ordering::Relaxed);
            let choice = d.pointer("/choices/0");
            let obj = choice
                .and_then(|c| c.pointer("/message/content"))
                .and_then(Value::as_str)
                .and_then(extract_json);
            let cut = choice
                .and_then(|c| c.get("finish_reason"))
                .and_then(Value::as_str)
                == Some("length");
            return match obj {
                Some(o) if !o.is_empty() && !cut => {
                    let usage = match u {
                        Value::Object(m) if !m.is_empty() => Value::Object(m),
                        _ => json!({}),
                    };
                    Ok((o, usage))
                }
                _ => {
                    self.count("JSONを取り出せない");
                    Err(AskFail::Invalid)
                }
            };
        }
        Err(AskFail::Stop("connection_error"))
    }
}

/// `<think>` やコードブロックを剥がして JSON の辞書を取り出す (Python の `_extract_json`)
pub fn extract_json(text: &str) -> Option<Map<String, Value>> {
    static THINK: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)<think>.*?</think>").expect("re"));
    static FENCE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)```(?:json)?\s*(.*?)```").expect("re"));
    let s = THINK.replace_all(text, "");
    let mut s = s.trim().to_string();
    if let Some(c) = FENCE.captures(&s) {
        s = c
            .get(1)
            .map(|m| m.as_str().trim().to_string())
            .unwrap_or_default();
    }
    let i = s.find('{')?;
    let j = s.rfind('}')?;
    if j <= i {
        return None;
    }
    let obj = |t: &str| match serde_json::from_str::<Value>(t) {
        Ok(Value::Object(m)) => Some(Some(m)),
        // Python は辞書でない JSON もそのまま返すが、呼び出し側が辞書として使うので使えない扱いにする
        Ok(_) => Some(None),
        Err(_) => None,
    };
    if let Some(r) = obj(&s[i..=j]) {
        return r;
    }
    // 末尾が切れている場合に備えて、対応が取れる最大の範囲を試す
    for (end, ch) in s[..j].char_indices().rev() {
        if end <= i {
            break;
        }
        if ch == '}' {
            if let Some(r) = obj(&s[i..=end]) {
                return r;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 少しずつ受け取った応答を普通の応答の形に組み立てる() {
        let raw = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"考え\"}}]}\n\n\
data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"a\\\": \"}}]}\n\
data: {\"choices\":[{\"delta\":{\"content\":\"1}\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2},\"base_resp\":{\"status_code\":0}}\r\n\
data: [DONE]\n";
        let d = assemble_stream(raw.as_bytes());
        assert_eq!(
            d.pointer("/choices/0/message/content"),
            Some(&json!("{\"a\": 1}"))
        );
        assert_eq!(d.pointer("/choices/0/finish_reason"), Some(&json!("stop")));
        assert_eq!(d.pointer("/usage/prompt_tokens"), Some(&json!(3)));
        assert_eq!(d.pointer("/base_resp/status_code"), Some(&json!(0)));
        // 途中で切れた答え (finish_reason が length) もそのまま渡す
        let cut = assemble_stream(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"{\"},\"finish_reason\":\"length\"}]}\n",
        );
        assert_eq!(
            cut.pointer("/choices/0/finish_reason"),
            Some(&json!("length"))
        );
    }

    #[test]
    fn 考える量は決まった値だけ使い_既定では送らない() {
        assert_eq!(effort_of(None), None);
        assert_eq!(effort_of(Some(" LOW ".into())), Some("low".into()));
        assert_eq!(effort_of(Some("fast".into())), None);
    }

    #[test]
    fn 考えとコードブロックを剥がしてjsonを取り出す() {
        let t = "<think>x { y }</think>\n```json\n{\"a\": 1}\n```";
        assert_eq!(extract_json(t).unwrap()["a"], 1);
        assert_eq!(
            extract_json("前置き {\"a\": {\"b\": 2}} 後ろ").unwrap()["a"]["b"],
            2
        );
        assert_eq!(extract_json("{\"a\": 1}} }").unwrap()["a"], 1);
        assert!(extract_json("なし").is_none());
    }
}
