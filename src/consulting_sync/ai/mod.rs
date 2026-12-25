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
//!   - MiniMax が 429 (利用の上限)・401 (鍵を受け付けない)・402 (枠切れ・支払い) を返した。
//!     どの段で返っても、その夜は議事・種別・通話の要約・メールのどれも新しく呼ばない (403 は「そのモデルだけ使えない」
//!     ことがあるので止めない)。止めた理由はログに 1 回出し、`CS_メタ` の「MiniMax の枠」にも出る (`reason_to_stop`)
//! - 呼び出しの回数の上限 (`max_calls`) を超える呼び出しはしない (試しで回数を決めて回すため。0 は上限なし)。
//! - M4 に向けた呼び方 (どちらも既定では使わない。今の夜の更新の呼び方は変わらない):
//!   どちらも `call_checked` の系統 (議事・通話の要約・メールの読み・初回MTGの目標) だけに効く。種別・会社名・取引の選択 (`ask_plain`) は Python と同じく今のまま。
//!   - `MINIMAX_STREAM=1`: 答えを少しずつ受け取る (`stream`)。受け取り終えたら、普通の応答と同じ形に組み立てて同じ検査を通す。
//!   - `MINIMAX_REASONING_EFFORT` (`low`・`medium`・`high`・`xhigh`・`max`): 考える量を指定する。M3 では効かない (MiniMax の案内)。
//! - その夜に読めた答えは、夜の更新のときだけ覚えておく (`night_memo`)。段のやり直し (HubSpot・Zoom の一時的な失敗) や
//!   その夜の次の回で同じ問いを送るときは、MiniMax を呼ばずに覚えた答えを使う。日本時間の日が変わったら捨てる。
//! - 1 回の呼び出しだけモデル・受け取り方・考える量を替えられる (`CallOpts`。議事のモデルの設定に使う)。

pub mod lang;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

pub const DEFAULT_MODEL: &str = "MiniMax-M3";
/// 少しずつ受け取るとき、1 回の応答で持つ上限 (これを超えたら通信の失敗として投げ直す)
const STREAM_MAX_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_BASE_URL: &str = "https://api.minimax.io/v1";
const MAX_TOKENS: u32 = 24000;
const MAX_RETRIES: u32 = 5;
/// その夜の覚えに置く「答えが上限で切れて読めなかった」の印
const CUT_MARK: &str = "__cut__";
/// 1 週間の枠の残りの下限 (%)
const DEFAULT_MIN_WEEKLY_PCT: f64 = 40.0;
/// 5 時間の枠の残りの下限 (%)
const DEFAULT_MIN_INTERVAL_PCT: f64 = 30.0;
/// 枠の残りを読み直す間隔
const QUOTA_EVERY: Duration = Duration::from_secs(120);
/// その夜に覚える答えの数の上限 (これを超えたら新しくは覚えない)
const MEMO_MAX: usize = 50_000;

/// その夜に読めた答え (問いの印 → 答え)。段のやり直しや同じ夜の次の回で、同じ問いを MiniMax に送り直さない
pub struct Memo {
    day: String,
    answers: Mutex<HashMap<String, Value>>,
}

impl Memo {
    pub fn new(day: &str) -> Self {
        Self {
            day: day.to_string(),
            answers: Mutex::new(HashMap::new()),
        }
    }

    fn get(&self, key: &str) -> Option<Value> {
        self.answers.lock().expect("memo").get(key).cloned()
    }

    fn put(&self, key: String, v: Value) {
        let mut m = self.answers.lock().expect("memo");
        if m.len() < MEMO_MAX || m.contains_key(&key) {
            m.insert(key, v);
        }
    }

    pub fn len(&self) -> usize {
        self.answers.lock().expect("memo").len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

static NIGHT_MEMO: Mutex<Option<Arc<Memo>>> = Mutex::new(None);

/// 夜の更新の答えの控え。`day` (日本時間の日) が前と違えば作り直す (前の日の答えは捨てる)
pub fn night_memo(day: &str) -> Arc<Memo> {
    let mut g = NIGHT_MEMO.lock().expect("night memo");
    match g.as_ref() {
        Some(m) if m.day == day => m.clone(),
        _ => {
            let m = Arc::new(Memo::new(day));
            *g = Some(m.clone());
            m
        }
    }
}

fn memo_key(parts: &[&str]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.len().to_le_bytes());
        h.update(p.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 1 回の呼び出しだけ替える設定 (無い項目は `MiniMax` の値のまま)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CallOpts {
    pub model: Option<String>,
    pub stream: Option<bool>,
    pub effort: Option<String>,
    /// 答えが上限で切れたら、同じモデルで試し直さずにすぐ返す (切れた議事を別のモデルで読み直すとき)
    pub stop_on_cut: bool,
}

/// `call_checked_reply` の結果。`cut` は試した回のどれかで答えが上限で切れたか
#[derive(Debug, Default)]
pub struct Reply {
    pub obj: Option<Map<String, Value>>,
    pub cut: bool,
    /// 読めなかったとき、答えは返ってきたのに使えなかった (上限で切れた・JSON にならない・キーが違う・検査に合わない)
    /// ことだけで終わったか。MiniMax 側の都合 (429・401・402 などの HTTP の失敗・通信の失敗・`base_resp` の失敗・
    /// 枠の歯止め・回数の上限) が途中に一度でもあれば false (どちらか分けにくいときは false に倒す)
    pub answered: bool,
}

/// MiniMax の呼び出し
pub struct MiniMax {
    http: reqwest::Client,
    key: String,
    base: String,
    pub model: String,
    min_weekly_pct: f64,
    min_interval_pct: f64,
    /// 429・401・402 が返った (その理由)。この回はもう呼ばない
    halt: Mutex<Option<String>>,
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
    /// 1 週間の枠の残り (%) を読んだ時刻と値 (`QUOTA_EVERY` に 1 回だけ読み直す)
    weekly: Mutex<Option<(Instant, Option<f64>)>>,
    /// 答えを少しずつ受け取るか (`MINIMAX_STREAM=1`)
    pub stream: bool,
    /// 考える量 (`MINIMAX_REASONING_EFFORT`。無ければ送らない)
    pub reasoning_effort: Option<String>,
    /// その夜に読めた答えの控え (夜の更新のときだけ)
    memo: Option<Arc<Memo>>,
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
    // `choices` が一度でも届いたか。届かなければ答えは無い (HTTP 200 のまま中身でエラー・空の本文)
    let mut got_choice = false;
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
            got_choice = true;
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
    if !got_choice {
        // 少しずつの形でなく、普通の JSON で返ってきたとき (中身の `base_resp` でエラーなど) はそのまま渡す。
        // どちらでもなければ `choices` を付けずに渡す。呼ぶ側は「MiniMax 側の都合」として扱い、答えが使えなかったとは数えない
        if let Ok(d @ Value::Object(_)) = serde_json::from_slice::<Value>(raw) {
            return d;
        }
        return json!({"usage": usage, "base_resp": base});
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
            halt: Mutex::new(None),
            max_calls,
            calls: AtomicU64::new(0),
            tokens_in: AtomicU64::new(0),
            tokens_out: AtomicU64::new(0),
            stats: Mutex::new(Vec::new()),
            quota: Mutex::new(None),
            weekly: Mutex::new(None),
            stream: env_text("MINIMAX_STREAM").as_deref() == Some("1"),
            reasoning_effort: effort_of(env_text("MINIMAX_REASONING_EFFORT")),
            memo: None,
        })
    }

    /// 試験用: 決まった接続先と既定の設定で作る (環境変数を読まない)
    #[cfg(test)]
    pub fn for_test(base: &str) -> Self {
        Self {
            http: reqwest::Client::new(),
            key: "k".into(),
            base: base.trim_end_matches('/').to_string(),
            model: DEFAULT_MODEL.into(),
            min_weekly_pct: DEFAULT_MIN_WEEKLY_PCT,
            min_interval_pct: DEFAULT_MIN_INTERVAL_PCT,
            halt: Mutex::new(None),
            max_calls: 0,
            calls: AtomicU64::new(0),
            tokens_in: AtomicU64::new(0),
            tokens_out: AtomicU64::new(0),
            stats: Mutex::new(Vec::new()),
            quota: Mutex::new(None),
            weekly: Mutex::new(None),
            stream: false,
            reasoning_effort: None,
            memo: None,
        }
    }

    /// その夜に読めた答えを覚えて使い回す
    pub fn with_memo(mut self, memo: Arc<Memo>) -> Self {
        self.memo = Some(memo);
        self
    }

    /// 回数の内訳の 1 つ (試験・ログ用)
    pub fn stat(&self, k: &str) -> u64 {
        self.stats
            .lock()
            .expect("stats")
            .iter()
            .find(|(x, _)| x == k)
            .map_or(0, |(_, n)| *n)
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

    /// 429・401・402 で止めた理由 (止めていなければ None)
    pub fn halted(&self) -> Option<String> {
        self.halt.lock().expect("halt").clone()
    }

    /// 429・401・402 が返ったら、その夜は新しく呼ばない。理由はログに 1 回だけ出す。止める状態なら true
    fn halt_on(&self, st: u16) -> bool {
        let why = match st {
            429 => "MiniMax が利用の上限 (429) を返したため",
            401 => "MiniMax が鍵を受け付けなかった (401) ため",
            402 => "MiniMax が枠切れ・支払いの失敗 (402) を返したため",
            _ => return false,
        };
        let mut h = self.halt.lock().expect("halt");
        if h.is_none() {
            tracing::warn!(
                status = st,
                reason = why,
                "consulting_sync: MiniMax の呼び出しをこの夜は止めます"
            );
            *h = Some(why.to_string());
        }
        true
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
        if let Some(why) = self.halted() {
            return Some(why);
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

    /// 1 週間の枠の残り (%)。`QUOTA_EVERY` に 1 回だけ読み直す。読めなければ None
    pub async fn weekly_left(&self) -> Option<f64> {
        let cached = *self.weekly.lock().expect("weekly");
        match cached {
            Some((at, w)) if at.elapsed() < QUOTA_EVERY => w,
            _ => {
                let w = self.weekly_remaining_percent().await;
                *self.weekly.lock().expect("weekly") = Some((Instant::now(), w));
                w
            }
        }
    }

    /// 新しい件を投げてよいか。残りは `QUOTA_EVERY` に 1 回だけ読む (Python の `ok`)
    pub async fn ok(&self) -> bool {
        self.stop_reason().await.is_none()
    }

    /// 今の呼ばない理由 (`QUOTA_EVERY` に 1 回だけ読み直す)
    pub async fn stop_reason(&self) -> Option<String> {
        if let Some(why) = self.halted() {
            return Some(why);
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

    /// `call_checked_full` と同じで、答えが使えなかったか (`Reply::answered`) も返す (通話の要約の失敗の数え方に使う)
    pub async fn call_checked_full_reply(
        &self,
        prompt: &str,
        instruction: &str,
        keys: &[&str],
        timeout: Duration,
        temperature: f64,
    ) -> Reply {
        self.call_reply(
            prompt,
            instruction,
            keys,
            timeout,
            None,
            temperature,
            MAX_TOKENS,
            true,
            &CallOpts::default(),
        )
        .await
    }

    /// `call_checked_with` と同じ検査で、1 回だけモデルなどを替えて呼ぶ。答えが上限で切れたかも返す
    pub async fn call_checked_reply(
        &self,
        prompt: &str,
        instruction: &str,
        keys: &[&str],
        timeout: Duration,
        extra: Option<&(dyn Fn(&Map<String, Value>) -> Option<(String, String)> + Sync)>,
        opts: &CallOpts,
    ) -> Reply {
        self.call_reply(
            prompt,
            instruction,
            keys,
            timeout,
            extra,
            0.0,
            MAX_TOKENS,
            true,
            opts,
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
        self.call_reply(
            prompt,
            instruction,
            keys,
            timeout,
            extra,
            temperature,
            max_tokens,
            json_format,
            &CallOpts::default(),
        )
        .await
        .obj
    }

    #[allow(clippy::too_many_arguments)]
    async fn call_reply(
        &self,
        prompt: &str,
        instruction: &str,
        keys: &[&str],
        timeout: Duration,
        extra: Option<&(dyn Fn(&Map<String, Value>) -> Option<(String, String)> + Sync)>,
        temperature: f64,
        max_tokens: u32,
        json_format: bool,
        opts: &CallOpts,
    ) -> Reply {
        let model = opts.model.as_deref().unwrap_or(&self.model);
        let stream = opts.stream.unwrap_or(self.stream);
        let effort = opts.effort.as_deref().or(self.reasoning_effort.as_deref());
        let body_prompt = format!("{prompt}{instruction}");
        let key = memo_key(&[
            "checked",
            model,
            effort.unwrap_or(""),
            if opts.stop_on_cut { "cut1" } else { "" },
            &temperature.to_string(),
            &max_tokens.to_string(),
            if json_format { "json" } else { "text" },
            &keys.join("\u{1f}"),
            &body_prompt,
        ]);
        match self.memo.as_ref().and_then(|m| m.get(&key)) {
            Some(Value::Object(o)) => {
                self.count("その夜に読んだ答えを使った");
                return Reply {
                    obj: Some(o),
                    ..Default::default()
                };
            }
            // その夜に答えが上限で切れて読めなかった問い (段のやり直しで同じ回数を使い直さない)
            Some(Value::String(m)) if m == CUT_MARK => {
                self.count("その夜に切れた問いを呼び直さなかった");
                return Reply {
                    obj: None,
                    cut: true,
                    answered: true,
                };
            }
            _ => {}
        }
        let mut cut_seen = false;
        // 答えは返ったが使えなかった回があったか / MiniMax 側の都合で失敗した回があったか
        let mut bad_answer = false;
        let mut side_fail = false;
        let mut content = body_prompt.clone();
        for i in 0..MAX_RETRIES {
            let none = Reply {
                obj: None,
                cut: cut_seen,
                answered: false,
            };
            if self.exhausted() {
                self.count("回数の上限");
                return none;
            }
            // 枠の歯止め (Python の `MQ.blocked()`。投げ直す前にも見る)
            if !self.ok().await {
                return none;
            }
            self.calls.fetch_add(1, Ordering::Relaxed);
            let mut payload = json!({
                "model": model, "max_tokens": max_tokens, "temperature": temperature,
                "messages": [{"role": "user", "content": content}],
            });
            if json_format {
                payload["response_format"] = json!({"type": "json_object"});
            }
            if let Some(e) = effort {
                payload["reasoning_effort"] = json!(e);
            }
            if stream {
                payload["stream"] = json!(true);
                // 使った量 (トークン数) を最後の行に入れてもらう
                payload["stream_options"] = json!({"include_usage": true});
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
                    side_fail = true;
                    wait((3.0 * (i + 1) as f64).min(20.0)).await;
                    continue;
                }
            };
            let st = r.status().as_u16();
            if [429, 401, 402].contains(&st) {
                // 利用の上限・鍵・枠切れ。この回はもう呼ばない (429 は Python の `MQ.hit_limit()`。2026-12-24)
                self.count(&format!("HTTP{st}"));
                self.halt_on(st);
                return Reply {
                    obj: None,
                    cut: cut_seen,
                    answered: false,
                };
            }
            if [500, 502, 503, 504, 529].contains(&st) {
                self.count(&format!("HTTP{st}"));
                side_fail = true;
                wait((3.0 * (i + 1) as f64).min(20.0)).await;
                continue;
            }
            if !r.status().is_success() {
                self.count(&format!("HTTP{st}"));
                tracing::warn!("consulting_sync: MiniMax HTTP {st}");
                return Reply {
                    obj: None,
                    cut: cut_seen,
                    answered: false,
                };
            }
            let d = if stream {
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
                    side_fail = true;
                    wait((3.0 * (i + 1) as f64).min(20.0)).await;
                    continue;
                }
                assemble_stream(&raw)
            } else {
                let Ok(b) = crate::mem_watch::read_body(crate::mem_watch::Peer::MiniMax, r).await
                else {
                    self.count("JSONでない応答");
                    side_fail = true;
                    continue;
                };
                let Ok(d) = serde_json::from_slice::<Value>(&b) else {
                    self.count("JSONでない応答");
                    side_fail = true;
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
                side_fail = true;
                wait((5.0 * (i + 1) as f64).min(30.0)).await;
                continue;
            }
            let Some(choice) = d.pointer("/choices/0") else {
                self.count("choicesが無い");
                side_fail = true;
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
                bad_answer = true;
                if cut {
                    cut_seen = true;
                    if opts.stop_on_cut {
                        // 覚えた問いは段のやり直しで「答えが使えなかった」として返す。MiniMax 側の失敗も挟んだ問いは覚えない
                        if !side_fail {
                            self.remember_cut(&key);
                        }
                        return Reply {
                            obj: None,
                            cut: true,
                            answered: !side_fail,
                        };
                    }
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
                bad_answer = true;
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
                bad_answer = true;
                content = format!("{body_prompt}{note}");
                continue;
            }
            if let Some((_, bad)) = lang::scan_obj(&Value::Object(obj.clone()), prompt) {
                self.count("日本語以外の混入");
                bad_answer = true;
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
            if let Some(m) = &self.memo {
                m.put(key, Value::Object(obj.clone()));
            }
            return Reply {
                obj: Some(obj),
                cut: cut_seen,
                answered: false,
            };
        }
        self.count("最終的に失敗");
        if cut_seen && !side_fail {
            self.remember_cut(&key);
        }
        Reply {
            obj: None,
            cut: cut_seen,
            answered: bad_answer && !side_fail,
        }
    }

    /// 答えが上限で切れて読めなかった問いを、その夜の間だけ覚える
    fn remember_cut(&self, key: &str) {
        if let Some(m) = &self.memo {
            m.put(key.to_string(), Value::String(CUT_MARK.into()));
        }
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
        let key = memo_key(&["plain", model, content]);
        if let Some(Value::Array(a)) = self.memo.as_ref().and_then(|m| m.get(&key)) {
            if let [Value::Object(o), usage] = a.as_slice() {
                self.count("その夜に読んだ答えを使った");
                return Ok((o.clone(), usage.clone()));
            }
        }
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
                self.halt_on(st);
                self.count("利用の上限");
                return Err(AskFail::Stop("provider_limit"));
            }
            if st == 401 || st == 403 || code == Some(1004.0) {
                self.halt_on(st);
                self.count("認証");
                return Err(AskFail::Stop("authentication_error"));
            }
            if st >= 400 || (has_code && code != Some(0.0)) {
                // 402 (枠切れ・支払い) はその夜のほかの段も止める
                self.halt_on(st);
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
                    if let Some(m) = &self.memo {
                        m.put(key, json!([Value::Object(o.clone()), usage.clone()]));
                    }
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

/// 試験用の偽の MiniMax (枠の残りは 90%。答えは渡した関数が決め、決めた長さだけ待ってから返す)
#[cfg(test)]
pub(crate) mod fake {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use axum::{
        body::Body,
        extract::State,
        http::Request,
        response::{IntoResponse, Response},
        Json, Router,
    };
    use serde_json::{json, Value};

    /// 送られた本文 → (待つ長さ, 返す内容の文字, finish_reason)
    pub type Answer = dyn Fn(&Value) -> (Duration, String, &'static str) + Send + Sync;

    pub struct Fake {
        pub answer: Box<Answer>,
        pub chats: AtomicUsize,
        pub bodies: Mutex<Vec<Value>>,
        /// `/token_plan/remains` が返す 1 週間の枠の残り (%)
        pub weekly: AtomicUsize,
    }

    impl Fake {
        pub fn chats(&self) -> usize {
            self.chats.load(Ordering::SeqCst)
        }
    }

    async fn handle(State(f): State<Arc<Fake>>, req: Request<Body>) -> Response {
        let path = req.uri().path().to_string();
        if path.ends_with("/token_plan/remains") {
            let w = f.weekly.load(Ordering::SeqCst);
            return Json(json!({"model_remains": [{"model_name": "general",
                "current_weekly_remaining_percent": w, "current_interval_remaining_percent": 90}],
                "base_resp": {"status_code": 0}}))
            .into_response();
        }
        let b = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap_or_default();
        let body: Value = serde_json::from_slice(&b).unwrap_or(json!({}));
        f.chats.fetch_add(1, Ordering::SeqCst);
        f.bodies.lock().unwrap().push(body.clone());
        let (wait, content, finish) = (f.answer)(&body);
        tokio::time::sleep(wait).await;
        if body["stream"] == json!(true) {
            let chunk = json!({"choices": [{"delta": {"content": content}, "finish_reason": finish}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1}, "base_resp": {"status_code": 0}});
            return format!("data: {chunk}\n\ndata: [DONE]\n").into_response();
        }
        Json(
            json!({"choices": [{"message": {"content": content}, "finish_reason": finish}],
                    "usage": {"prompt_tokens": 1, "completion_tokens": 1},
                    "base_resp": {"status_code": 0}}),
        )
        .into_response()
    }

    /// 決めた順に HTTP の状態と答えを返す偽の MiniMax (使い切ったら最後の段を返す。枠の残りは `weekly` %)。
    /// 答えが `EMPTY` なら HTTP 200 で空の本文を返す。(送られた回数, URL)
    pub async fn scripted(
        steps: Vec<(u16, &'static str, &'static str)>,
        weekly: usize,
    ) -> (Arc<AtomicUsize>, String) {
        use axum::http::StatusCode;
        let n = Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let app = Router::new().fallback(move |req: Request<Body>| {
            let n = n2.clone();
            let steps = steps.clone();
            async move {
                if req.uri().path().ends_with("/token_plan/remains") {
                    return Json(json!({"model_remains": [{"model_name": "general",
                        "current_weekly_remaining_percent": weekly,
                        "current_interval_remaining_percent": 90}],
                        "base_resp": {"status_code": 0}}))
                    .into_response();
                }
                let i = n.fetch_add(1, Ordering::SeqCst).min(steps.len() - 1);
                let (st, content, finish) = steps[i];
                if st != 200 {
                    return (StatusCode::from_u16(st).unwrap(), "{}").into_response();
                }
                if content == EMPTY {
                    return "".into_response();
                }
                Json(
                    json!({"choices": [{"message": {"content": content}, "finish_reason": finish}],
                    "usage": {"prompt_tokens": 1, "completion_tokens": 1},
                    "base_resp": {"status_code": 0}}),
                )
                .into_response()
            }
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (n, url)
    }

    /// `scripted` で HTTP 200 の空の本文を返す印
    pub const EMPTY: &str = "<empty>";

    pub async fn start(answer: Box<Answer>) -> (Arc<Fake>, String) {
        let f = Arc::new(Fake {
            answer,
            chats: AtomicUsize::new(0),
            bodies: Mutex::new(Vec::new()),
            weekly: AtomicUsize::new(90),
        });
        let app = Router::new().fallback(handle).with_state(f.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        (f, url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn その夜に読めた答えは同じ問いで使い回し_切れた答えは知らせる() {
        let (f, url) = fake::start(Box::new(|b: &Value| {
            let text = b
                .pointer("/messages/0/content")
                .and_then(Value::as_str)
                .unwrap_or("");
            if text.contains("切れる") {
                (Duration::ZERO, "{\"a\": ".into(), "length")
            } else {
                (Duration::ZERO, "{\"a\": \"はい\"}".into(), "stop")
            }
        }))
        .await;
        let memo = Arc::new(Memo::new("2026-12-25"));
        let mm = MiniMax::for_test(&url).with_memo(memo.clone());
        let t = Duration::from_secs(5);
        assert!(mm.call_checked("問い", "", &["a"], t).await.is_some());
        assert_eq!(f.chats(), 1);
        // 段のやり直しで作り直した呼び出しでも、同じ控えなら送らない
        let again = MiniMax::for_test(&url).with_memo(memo.clone());
        assert_eq!(
            again.call_checked("問い", "", &["a"], t).await.unwrap()["a"],
            "はい"
        );
        assert_eq!(f.chats(), 1);
        assert_eq!(again.stat("その夜に読んだ答えを使った"), 1);
        // モデルを替えた問いは別の問い
        let opts = CallOpts {
            model: Some("MiniMax-M4".into()),
            stream: None,
            effort: Some("low".into()),
            ..Default::default()
        };
        let r = again
            .call_checked_reply("問い", "", &["a"], t, None, &opts)
            .await;
        assert!(r.obj.is_some() && !r.cut);
        assert_eq!(f.chats(), 2);
        let sent = f.bodies.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent["model"], "MiniMax-M4");
        assert_eq!(sent["reasoning_effort"], "low");
        // 切れた答えは使えず、切れたことを返す。答えは控えに入れず、切れた印だけを覚える
        let r = again
            .call_checked_reply("切れる問い", "", &["a"], t, None, &CallOpts::default())
            .await;
        assert!(r.obj.is_none() && r.cut);
        assert_eq!(memo.len(), 3);
        let sent = f.chats();
        let r = again
            .call_checked_reply("切れる問い", "", &["a"], t, None, &CallOpts::default())
            .await;
        assert!(r.obj.is_none() && r.cut);
        assert_eq!(f.chats(), sent);
        // 日が変われば控えを作り直す
        let a = night_memo("2026-12-25");
        a.put("x".into(), json!(1));
        assert_eq!(night_memo("2026-12-25").len(), 1);
        assert!(night_memo("2026-12-26").is_empty());
    }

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

    /// 読めなかった理由ごとに、「答えは返ったのに使えなかった」(議事の読めなかった夜に数える) かどうか
    #[tokio::test]
    async fn 読めなかった理由ごとに_答えが使えなかったかを分ける() {
        let t = Duration::from_secs(5);
        let ask = |url: String| async move {
            MiniMax::for_test(&url)
                .call_checked_reply("問い", "", &["a"], t, None, &CallOpts::default())
                .await
        };
        // MiniMax 側の都合: 数えない
        for st in [401u16, 402, 403, 429] {
            let (n, url) = fake::scripted(vec![(st, "", "")], 90).await;
            let r = ask(url).await;
            assert!(r.obj.is_none() && !r.answered, "HTTP {st}");
            assert_eq!(n.load(Ordering::SeqCst), 1, "HTTP {st} は投げ直さない");
        }
        // 枠の残りが下限を切った: 送らずに終わる。数えない
        let (n, url) = fake::scripted(vec![(200, "{\"a\": \"はい\"}", "stop")], 10).await;
        let r = ask(url).await;
        assert!(r.obj.is_none() && !r.answered);
        assert_eq!(n.load(Ordering::SeqCst), 0);
        // 答えが上限で切れ続けた: 数える
        let (_, url) = fake::scripted(vec![(200, "{\"a\": ", "length")], 90).await;
        let r = ask(url).await;
        assert!(r.obj.is_none() && r.cut && r.answered);
        // 形が合わない (JSON にならない・キーが違う) が続いた: 数える
        let (_, url) = fake::scripted(
            vec![(200, "答えです", "stop"), (200, "{\"b\": 1}", "stop")],
            90,
        )
        .await;
        let r = ask(url).await;
        assert!(r.obj.is_none() && !r.cut && r.answered);
        // 使えない答えのあとに 429・402: 分けにくいので数えない
        for st in [429u16, 402] {
            let (_, url) = fake::scripted(vec![(200, "答えです", "stop"), (st, "", "")], 90).await;
            let r = ask(url).await;
            assert!(
                r.obj.is_none() && !r.answered,
                "使えない答えのあと HTTP {st}"
            );
        }
        // 500 (投げ直す失敗) をはさんで使えない答えが続いた: 数えない
        let (_, url) = fake::scripted(vec![(500, "", ""), (200, "答えです", "stop")], 90).await;
        let r = ask(url).await;
        assert!(r.obj.is_none() && !r.answered);
        // 使えない答えのあとに回数の上限: 数えない
        let (_, url) = fake::scripted(vec![(200, "答えです", "stop")], 90).await;
        let mut mm = MiniMax::for_test(&url);
        mm.max_calls = 2;
        let r = mm
            .call_checked_reply("問い", "", &["a"], t, None, &CallOpts::default())
            .await;
        assert!(r.obj.is_none() && !r.answered);
        // 読めたとき
        let (_, url) = fake::scripted(vec![(200, "{\"a\": \"はい\"}", "stop")], 90).await;
        let r = ask(url).await;
        assert!(r.obj.is_some());
    }

    /// 401・402 (と 429) が返ったら、その夜は新しく呼ばない。403 は止めない
    #[tokio::test]
    async fn 鍵の誤りと枠切れはその夜の呼び出しを止める() {
        let t = Duration::from_secs(5);
        for (st, word) in [(401u16, "401"), (402, "402"), (429, "429")] {
            let (n, url) =
                fake::scripted(vec![(st, "", ""), (200, "{\"a\": \"はい\"}", "stop")], 90).await;
            let mm = MiniMax::for_test(&url);
            assert!(mm.halted().is_none());
            let r = mm
                .call_checked_reply("問い", "", &["a"], t, None, &CallOpts::default())
                .await;
            assert!(r.obj.is_none());
            let why = mm.halted().expect("止めた理由");
            assert!(why.contains(word), "{why}");
            // CS_メタ の「MiniMax の枠」と、段ごとの新しい件の確かめに同じ理由が出る
            assert_eq!(mm.reason_to_stop().await.as_deref(), Some(why.as_str()));
            assert_eq!(mm.stop_reason().await.as_deref(), Some(why.as_str()));
            assert!(!mm.ok().await);
            // 次の問い (別の段) も送らない
            let again = mm.call_checked("別の問い", "", &["a"], t).await;
            assert!(again.is_none());
            assert!(matches!(
                mm.ask_plain("別の問い", DEFAULT_MODEL, t).await,
                Err(AskFail::Stop(_))
            ));
            assert_eq!(n.load(Ordering::SeqCst), 1, "HTTP {st} のあとは送らない");
        }
        // 403 は「そのモデルだけ使えない」ことがあるので止めない
        let (n, url) =
            fake::scripted(vec![(403, "", ""), (200, "{\"a\": \"はい\"}", "stop")], 90).await;
        let mm = MiniMax::for_test(&url);
        assert!(mm.call_checked("問い", "", &["a"], t).await.is_none());
        assert!(mm.halted().is_none());
        assert!(mm.call_checked("問い", "", &["a"], t).await.is_some());
        assert_eq!(n.load(Ordering::SeqCst), 2);
        // 種別・会社名・取引の選択 (ask_plain) で返っても止める
        for st in [401u16, 402] {
            let (n, url) =
                fake::scripted(vec![(st, "", ""), (200, "{\"a\": \"はい\"}", "stop")], 90).await;
            let mm = MiniMax::for_test(&url);
            assert!(mm.ask_plain("問い", DEFAULT_MODEL, t).await.is_err());
            assert!(mm.halted().is_some(), "ask_plain の HTTP {st}");
            assert!(mm.call_checked("問い", "", &["a"], t).await.is_none());
            assert_eq!(n.load(Ordering::SeqCst), 1);
        }
    }

    /// 少しずつ受け取る形で、HTTP 200 のまま中身でエラー・空の本文が来たら、答えが使えなかったとは数えない
    #[test]
    fn 少しずつの形で答えが届かなければchoicesを付けない() {
        // 普通の JSON で中身のエラー (残高不足 1008): そのまま渡す (呼ぶ側は base_resp の失敗として扱う)
        let d = assemble_stream(br#"{"base_resp": {"status_code": 1008, "status_msg": "x"}}"#);
        assert_eq!(d.pointer("/base_resp/status_code"), Some(&json!(1008)));
        assert!(d.get("choices").is_none());
        // data: の行でエラー
        let d = assemble_stream(b"data: {\"error\": {\"message\": \"x\"}}\n\ndata: [DONE]\n");
        assert!(d.get("choices").is_none());
        // 空の本文
        assert!(assemble_stream(b"").get("choices").is_none());
        // 中身が空でも choices が届いた答えは、今までどおり組み立てる
        let d = assemble_stream(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"\"},\"finish_reason\":\"stop\"}]}\n",
        );
        assert_eq!(d.pointer("/choices/0/message/content"), Some(&json!("")));
    }

    #[tokio::test]
    async fn 少しずつの形で空の本文が続いても数えない() {
        let (_, url) = fake::scripted(vec![(200, fake::EMPTY, "")], 90).await;
        let mut mm = MiniMax::for_test(&url);
        mm.stream = true;
        let r = mm
            .call_checked_reply(
                "問い",
                "",
                &["a"],
                Duration::from_secs(5),
                None,
                &CallOpts::default(),
            )
            .await;
        assert!(r.obj.is_none() && !r.answered);
        assert!(mm.stat("choicesが無い") >= 1);
    }
}
