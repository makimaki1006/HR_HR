//! Zoom の文字起こしが日本語になっていない電話を、録音から日本語で起こし直す (2026-12-22 ユーザー決定)。
//!
//! Zoom は夕方以降の電話や自動の案内で言語を取り違え、日本語の通話をローマ字・英語で起こすことがある
//! (12/1〜21 の「取れない」2,770 本のうち約 2,570 本)。そのまま接触の判定に渡すと、留守番電話や受付で
//! 止まった電話まで「接触」になり、9 項目の判定では「取れない」になっていた。
//!
//! 1. 録音 (mp3) を MiniMax の音声認識 (`asr-1.0`、日本語、区切りごとの時刻) で起こす
//! 2. 区切りに番号を付け、MiniMax に区切りごとに「営業」か「先方」かだけを答えさせる (文の中身は書き換えさせない)
//! 3. 答えの数が区切りの数と合わなければ、Zoom の文字起こしの話者の時間帯に区切りの時刻を重ねて決める
//!
//! 録音 1 本は 500 秒まで (音声認識の上限)。それより長い録音は起こし直さない。

use serde_json::Value;
use std::time::Duration;

use super::judge::{JudgeError, MiniMaxJudge};
use super::types::TalkTurn;

/// 音声認識に渡せる長さ (秒)。上限 500 秒より少し短くする
pub const MAX_AUDIO_SECS: f64 = 480.0;
/// 録音のファイルの大きさの上限 (バイト)。480 秒の mp3 (128kbps) で約 7.7MB
pub const MAX_AUDIO_BYTES: usize = 12 * 1024 * 1024;

/// 音声認識の区切り 1 つ
#[derive(Debug, Clone, PartialEq)]
pub struct Seg {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Zoom の文字起こしの話者の時間帯 (秒)。`rep` は営業
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub start: f64,
    pub end: f64,
    pub rep: bool,
}

#[derive(Debug)]
pub enum AsrError {
    /// 混雑・通信の失敗 (後でやり直す)
    Transient(String),
    /// 起こし直しても使えない (音が無い・日本語にならない・形が違う)
    Unusable(&'static str),
}

pub struct Asr {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    labeler: MiniMaxJudge,
}

impl Asr {
    /// `MINIMAX_API_KEY` が無ければ None。話者分けのモデルは判定と同じ (`CALL_REVIEW_MODEL`)
    pub fn from_env() -> Option<Self> {
        let text = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let base_url =
            text("MINIMAX_BASE_URL").unwrap_or_else(|| "https://api.minimax.io/v1".into());
        let model =
            text("CALL_REVIEW_MODEL").unwrap_or_else(|| super::config::DEFAULT_MODEL.into());
        Some(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(180))
                .build()
                .ok()?,
            api_key: text("MINIMAX_API_KEY")?,
            labeler: MiniMaxJudge::new(&base_url, &model)?,
            base_url: base_url.trim_end_matches('/').to_string(),
        })
    }

    /// 録音を日本語の発言にする。`spans` は Zoom の話者の時間帯 (答えの数が合わないときに使う)
    pub async fn turns(&self, audio: &[u8], spans: &[Span]) -> Result<Vec<TalkTurn>, AsrError> {
        let segs = self.recognize(audio).await?;
        if segs.is_empty() {
            return Err(AsrError::Unusable("asr_empty"));
        }
        let labels = match self.label(&segs).await {
            Ok(l) => l,
            Err(AsrError::Transient(e)) => return Err(AsrError::Transient(e)),
            Err(AsrError::Unusable(_)) => align(&segs, spans),
        };
        Ok(merge(&segs, &labels))
    }

    async fn recognize(&self, audio: &[u8]) -> Result<Vec<Seg>, AsrError> {
        let boundary = "hrhrasrboundary7d1e";
        let mut body: Vec<u8> = Vec::with_capacity(audio.len() + 1024);
        for (k, v) in [
            ("model", "asr-1.0"),
            ("response_format", "verbose_json"),
            ("timestamp_level", "word"),
        ] {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"
                )
                .as_bytes(),
            );
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"call.mp3\"\r\nContent-Type: audio/mpeg\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(audio);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut last = String::new();
        for attempt in 0..3u64 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_secs(5 * attempt)).await;
            }
            let r = match self
                .http
                .post(format!("{}/speech_to_text", self.base_url))
                .bearer_auth(&self.api_key)
                .header("language", "ja")
                .header(
                    "Content-Type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(body.clone())
                .send()
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    last = format!("asr send: {}", e.without_url());
                    continue;
                }
            };
            let st = r.status().as_u16();
            if matches!(st, 429 | 500 | 502 | 503 | 504) {
                last = format!("asr http {st}");
                continue;
            }
            if !r.status().is_success() {
                // 400 など: 形が受け付けられない録音。やり直しても変わらない
                return Err(AsrError::Unusable("asr_rejected"));
            }
            let b = crate::mem_watch::read_body(crate::mem_watch::Peer::MiniMax, r)
                .await
                .map_err(|_| AsrError::Transient("asr body".into()))?;
            let v: Value =
                serde_json::from_slice(&b).map_err(|_| AsrError::Transient("asr body".into()))?;
            return Ok(segs_from(&v));
        }
        Err(AsrError::Transient(last))
    }

    /// 区切りごとに営業か先方か。答えの数が合わなければ 2 回まで聞き直す
    async fn label(&self, segs: &[Seg]) -> Result<Vec<bool>, AsrError> {
        let prompt = label_prompt(segs);
        for _ in 0..3 {
            match self.labeler.complete_json(&prompt).await {
                Ok(v) => {
                    if let Some(l) = parse_labels(&v, segs.len()) {
                        return Ok(l);
                    }
                }
                Err(JudgeError::Transient(m)) if m.starts_with("http 429") => {
                    return Err(AsrError::Transient("label 429".into()))
                }
                Err(_) => {}
            }
        }
        Err(AsrError::Unusable("label_mismatch"))
    }
}

/// 音声認識の応答 → 区切り (空の区切りは捨てる)
pub fn segs_from(v: &Value) -> Vec<Seg> {
    v.get("segments")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|s| {
                    let text = s.get("text")?.as_str()?.trim().to_string();
                    if text.is_empty() {
                        return None;
                    }
                    Some(Seg {
                        start: s.get("start").and_then(Value::as_f64).unwrap_or(0.0),
                        end: s.get("end").and_then(Value::as_f64).unwrap_or(0.0),
                        text,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn label_prompt(segs: &[Seg]) -> String {
    let lines: Vec<String> = segs
        .iter()
        .enumerate()
        .map(|(i, s)| format!("{}: {}", i + 1, s.text))
        .collect();
    format!(
        "営業の電話 (採用支援の会社の営業が、会社・病院・施設などに電話をかけた) の音声認識の結果です。区切りごとに番号を付けています。\n\
各区切りを話したのが「営業」(電話をかけた側。「株式会社◯◯の△△と申します」「ご担当の方いらっしゃいますか」など) か、\
「先方」(電話を受けた側。最初に社名・施設名を名乗る、取り次ぐ、断る、留守番電話や自動の案内) かを決めてください。\n\
1 つの区切りの中で話者が変わっていても、多く話している方にしてください。\n\
区切りの数は {n} です。答えも同じ {n} 個にしてください。\n\
返す形: {{\"labels\": [\"rep\" または \"customer\" を番号の順に {n} 個]}}\n\n{body}",
        n = segs.len(),
        body = lines.join("\n")
    )
}

/// 答え → 区切りごとの「営業か」。数が合わない・値が違えば None
pub fn parse_labels(v: &Value, n: usize) -> Option<Vec<bool>> {
    let a = v.get("labels")?.as_array()?;
    if a.len() != n {
        return None;
    }
    a.iter()
        .map(|x| match x.as_str()? {
            "rep" => Some(true),
            "customer" => Some(false),
            _ => None,
        })
        .collect()
}

/// Zoom の話者の時間帯に区切りの時刻を重ねて、営業か先方かを決める (重なりが最も長い時間帯。無ければ近い方)
pub fn align(segs: &[Seg], spans: &[Span]) -> Vec<bool> {
    segs.iter()
        .map(|s| {
            let mid = (s.start + s.end) / 2.0;
            spans
                .iter()
                .max_by(|a, b| {
                    let ov = |x: &Span| s.end.min(x.end) - s.start.max(x.start);
                    let near = |x: &Span| -((x.start + x.end) / 2.0 - mid).abs();
                    ov(a)
                        .partial_cmp(&ov(b))
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then(
                            near(a)
                                .partial_cmp(&near(b))
                                .unwrap_or(std::cmp::Ordering::Equal),
                        )
                })
                .is_some_and(|x| x.rep)
        })
        .collect()
}

/// 区切りと話者 → 発言 (続く同じ話者はまとめ、1 から番号)
pub fn merge(segs: &[Seg], rep: &[bool]) -> Vec<TalkTurn> {
    let mut out: Vec<TalkTurn> = Vec::new();
    for (s, r) in segs.iter().zip(rep) {
        let speaker = if *r { "rep" } else { "customer" };
        match out.last_mut() {
            Some(last) if last.speaker == speaker => last.text.push_str(&s.text),
            _ => out.push(TalkTurn {
                n: 0,
                speaker: speaker.to_string(),
                text: s.text.clone(),
            }),
        }
    }
    for (i, t) in out.iter_mut().enumerate() {
        t.n = i as u32 + 1;
    }
    out
}

/// Zoom の文字起こしの `timeline` → 話者の時間帯 (`ts` / `end_ts` は `HH:MM:SS.mmm`)
pub fn spans_from(tx: &Value) -> Vec<Span> {
    fn sec(t: &str) -> Option<f64> {
        let mut it = t.split(':');
        let (h, m, s) = (it.next()?, it.next()?, it.next()?);
        Some(
            h.parse::<f64>().ok()? * 3600.0
                + m.parse::<f64>().ok()? * 60.0
                + s.parse::<f64>().ok()?,
        )
    }
    tx.get("timeline")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    let user = t
                        .pointer("/users/0/username")
                        .and_then(Value::as_str)
                        .or_else(|| t.get("username").and_then(Value::as_str))
                        .unwrap_or("");
                    Some(Span {
                        start: sec(t.get("ts")?.as_str()?)?,
                        end: sec(t.get("end_ts")?.as_str()?)?,
                        rep: super::transcript::is_rep(user),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 32 桁の録音 ID → 通話ログ ID の形 (8-4-4-4-12)。録音 ID はダッシュを除いた通話ログ ID と同じ (2026-12-22 確認)
pub fn call_log_uuid(rec: &str) -> Option<String> {
    let h = rec.trim();
    if h.len() != 32 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

/// 起こし直しの結果を覚えておく鍵 (通話ログ ID と録音 ID のどちらでも同じ鍵になる: ダッシュと印を除いて小文字)
pub fn cache_key(id: &str) -> String {
    id.trim_start_matches(super::zoom::REC_PREFIX)
        .chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
