//! 求人の文章の仕上げの一連 (2026-12-17 藤巻さん: 既存の求人作成のロジックも、自動作成と一連の同じ動きができるようにする)。
//!
//! どの作り方 (自動作成・84列・競合比較・動線からの求人案・リクロジ一斉作成) でも、できた文章をここに通す:
//! ① コードの検査 (原文に無い数字・文字数・NGワード・求人広告に使えない言葉・日本語以外・繰り返し・作り方の言葉)
//! → ② 再レビュー (MiniMax、元の資料と照らす) → ③ 指摘の箇所を直す (最大 2 回)
//! → ④ ペルソナ向けの書き直し (主な対象に向けて。年齢・性別などは文言に書かない)
//! → ⑤ Gemini の仕上げ (混じり・不自然な日本語だけ。無料の枠の内、使えなければ飛ばす)。
//! 書き直し・仕上げは、検査と再レビューを通った列だけ差し替え、外れたら元の版を残す。
//! 直しても通らなかった列は文章を残して `issues` に理由を付ける (消すかどうかは呼び出し側が決める)。

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::auto::{self, MiniMax, Think};
use super::{hrhacker, ng_words::NgRules};

/// 仕上げる文章 1 つ。
#[derive(Clone, Debug)]
pub struct Slot {
    /// 呼び出し側が書き戻すための名前 (例: "job_description"、"/headline")。
    pub key: String,
    /// LLM に見せる名前 (例: "仕事内容")。検査の種類 ("job_description" 扱いか) もこれで決める。
    pub label: String,
    pub text: String,
    pub max_len: Option<usize>,
    /// ペルソナ向けの書き直しの対象か (キャッチコピー・本文・メリットなど訴求の列)。
    pub persona: bool,
    /// 直しても通らなかった理由。空なら通った。
    pub issues: Vec<String>,
}

impl Slot {
    pub fn new(key: &str, label: &str, text: &str, max_len: Option<usize>, persona: bool) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            text: text.into(),
            max_len,
            persona,
            issues: Vec::new(),
        }
    }
    /// 仕事内容 (本文) として検査するか。
    fn kind(&self) -> &str {
        // 条件の節を含めてよい本文 (競合比較の求人本文など) は、仕事内容の「条件を書かない」検査をしない。
        if self.label.contains("条件の節を含む") {
            return "body_with_conditions";
        }
        if self.key == "job_description"
            || ["仕事内容", "本文", "求人本文"]
                .iter()
                .any(|w| self.label.contains(w))
        {
            "job_description"
        } else if self.key == "merit" || self.label.contains("メリット") {
            "merit"
        } else if self.key == "catch_copy"
            || ["キャッチ", "見出し", "タイトル", "冒頭"]
                .iter()
                .any(|w| self.label.contains(w))
        {
            "catch_copy"
        } else {
            self.key.as_str()
        }
    }
}

/// 呼び出し側の追加の検査 (例: リクロジの「掲載中の AirWork と重ならない」)。問題があれば理由を返す。
pub type ExtraCheck<'a> = &'a (dyn Fn(&str, &str) -> Vec<String> + Send + Sync);

/// コードの検査。
pub fn check(
    slot_key: &str,
    kind: &str,
    text: &str,
    max_len: Option<usize>,
    source: &str,
    ng: &NgRules,
    extra: ExtraCheck<'_>,
) -> Vec<String> {
    let mut out = Vec::new();
    if text.trim().is_empty() {
        out.push("空".into());
        return out;
    }
    let nums = super::validate::find_unsupported_numbers(source, text);
    if !nums.is_empty() {
        out.push(format!("原文に無い数字: {}", nums.join(",")));
    }
    if let Some(m) = max_len {
        let n = text.chars().count();
        if n > m {
            out.push(format!("長すぎる ({n}>{m} 字)"));
        }
    }
    for v in ng.detect(text) {
        out.push(format!("NGワード: {}", v.matched));
    }
    out.extend(auto::appeal_issues(kind, text, source, ng));
    out.extend(extra(slot_key, text));
    out.sort();
    out.dedup();
    out
}

fn as_fields(slots: &[&Slot]) -> BTreeMap<String, hrhacker::GeneratedField> {
    slots
        .iter()
        .map(|s| {
            (
                s.label.clone(),
                hrhacker::GeneratedField {
                    column: s.label.clone(),
                    value: s.text.clone(),
                    status: "generated_verified".into(),
                    issues: Vec::new(),
                },
            )
        })
        .collect()
}

/// 仕上げの一連を通す。`brief` は市場分析と主な対象 (ペルソナ) の説明 (空なら書き直しを飛ばす)。
pub async fn finish(
    mm: &MiniMax,
    source: &str,
    brief: &str,
    slots: &mut [Slot],
    ng: &NgRules,
    extra: ExtraCheck<'_>,
) -> Value {
    let originals: Vec<String> = slots.iter().map(|s| s.text.clone()).collect();
    // ①②③ 検査・再レビュー・直し
    let mut fixed_rounds = 0;
    for round in 0..3 {
        for s in slots.iter_mut() {
            let kind = s.kind().to_string();
            s.issues = check(&s.key, &kind, &s.text, s.max_len, source, ng, extra);
        }
        let to_review: Vec<&Slot> = slots
            .iter()
            .filter(|s| s.issues.is_empty() && !s.text.trim().is_empty())
            .collect();
        let found = auto::llm_review(mm, source, &as_fields(&to_review)).await;
        for s in slots.iter_mut() {
            if let Some((severe, why)) = found.get(&s.label) {
                if *severe || round == 0 {
                    s.issues.push(format!("再レビュー: {why}"));
                }
            }
        }
        let targets: Vec<(String, String, Vec<String>)> = slots
            .iter()
            .filter(|s| !s.issues.is_empty() && !s.text.trim().is_empty())
            .map(|s| (s.label.clone(), s.text.clone(), s.issues.clone()))
            .collect();
        if targets.is_empty() || round == 2 {
            break;
        }
        let Ok(fixed) = auto::fix_fields(mm, source, &targets).await else {
            break;
        };
        fixed_rounds += 1;
        for s in slots.iter_mut() {
            if let Some(t) = fixed.get(&s.label).and_then(Value::as_str) {
                if !t.trim().is_empty() {
                    s.text = t.to_string();
                }
            }
        }
    }
    // 直しきれなかった文章は、仕上げる前の文章に戻す (直しの途中で英単語などが混じったまま残さない)。
    let mut restored = Vec::new();
    for (s, orig) in slots.iter_mut().zip(originals.iter()) {
        if !s.issues.is_empty() && s.text != *orig {
            s.text = orig.clone();
            restored.push(s.key.clone());
        }
    }
    // ④ ペルソナ向けの書き直し
    let rewrite = rewrite_for_persona(mm, source, brief, slots, ng, extra).await;
    // ⑤ Gemini の仕上げ (OpenAI のモデルで作るときは Gemini を使わない。混じりもほぼ出ない、12-21 手元)
    let polish = if mm.is_openai() {
        json!({"used": false, "reason": "openai"})
    } else {
        polish(source, slots, ng, extra).await
    };
    // メリットは 1 行に 1 つ、行の頭に「・」をそろえる (「- 」や頭の無い行が混じることがある)。
    for s in slots.iter_mut().filter(|s| s.kind() == "merit") {
        s.text = s
            .text
            .lines()
            .map(|l| {
                l.trim()
                    .trim_start_matches(['・', '-', '●', '■', '*'])
                    .trim()
                    .to_string()
            })
            .filter(|l| !l.is_empty())
            .map(|l| format!("・{l}"))
            .collect::<Vec<_>>()
            .join("\n");
    }
    json!({
        "fixed_rounds": fixed_rounds,
        "restored": restored,
        "persona_rewrite": rewrite,
        "polish": polish,
        "remaining": slots
            .iter()
            .filter(|s| !s.issues.is_empty())
            .map(|s| json!({"key": s.key, "issues": s.issues}))
            .collect::<Vec<_>>(),
    })
}

/// 「か月」「ヶ月」などの書き方を元の資料にそろえる (数字の照合で外れないように)。
fn align_month_form(text: &str, source: &str) -> String {
    let forms = ["カ月", "ヶ月", "か月", "ケ月"];
    let mut t = text.to_string();
    if let Some(form) = forms.iter().find(|f| source.contains(**f)) {
        for other in forms {
            if other != *form && !source.contains(other) {
                t = t.replace(other, form);
            }
        }
    }
    t
}

/// ④ ペルソナ向けの書き直し (12-16 藤巻さん: 元の求人を少し変えただけでは AI を通した意味が無い)。
/// 検査を通った訴求の列を主な対象に向けて書き直させ、検査と再レビューを通った列だけ差し替える。
/// コードの検査で外れた列は、理由を添えて 1 回だけやり直す。
pub async fn rewrite_for_persona(
    mm: &MiniMax,
    source: &str,
    brief: &str,
    slots: &mut [Slot],
    ng: &NgRules,
    extra: ExtraCheck<'_>,
) -> Value {
    if brief.trim().is_empty() {
        return json!({"used": false, "reason": "no_persona"});
    }
    let mut current: Vec<usize> = (0..slots.len())
        .filter(|&i| {
            slots[i].persona && slots[i].issues.is_empty() && !slots[i].text.trim().is_empty()
        })
        .collect();
    if current.is_empty() {
        return json!({"used": false, "reason": "empty"});
    }
    let mut changed = Vec::new();
    let mut last_rejected: Vec<String> = Vec::new();
    let mut notes = String::new();
    for _attempt in 0..2 {
        if current.is_empty() {
            break;
        }
        let body = current
            .iter()
            .map(|&i| format!("{}\t{}", slots[i].label, slots[i].text.replace('\n', "／")))
            .collect::<Vec<_>>()
            .join("\n");
        let limits = current
            .iter()
            .filter_map(|&i| {
                slots[i]
                    .max_len
                    .map(|m| format!("{} は {m} 字以内", slots[i].label))
            })
            .collect::<Vec<_>>()
            .join("、");
        let prompt = format!(
            "次は求人票の文章です。事実の確認は済んでいます。これを、下の主な対象 (ペルソナ) に届くように書き直してください。\n\n\
{brief}\n\
書き直し方:\n\
- 会社の説明から始めない。対象の悩みや望みに応える一言から始め、本文は「どんな仕事か」「入社後の流れ」「こんな方に合います」の順に、【】の小見出しを付けて区切る (資料に材料が無い見出しは作らない)。\n\
- 求職者に語りかける書き方 (です・ます) にする。応募をためらわせそうな点には、資料にある事実を安心材料として添える。\n\
- キャッチコピー・見出しは対象の望みに刺さる短い一文にする。給与・金額・日数などの数字はキャッチコピーとメリットに入れない。\n\
- メリットは 3〜4 行、1 行 30 字程度まで、1 行 1 つ、行の頭に「・」、対象にとっての良さが分かる言い方にする。\n\
- 期間・人数などの数字は、今の文章と同じ書き方のまま使う (「3カ月」を「3か月」にしない)。今の文章に無い数字を作らない。{}\n\
守ること:\n\
- 事実・数字・条件は今の文章と元の資料にあるものだけ。足さない・変えない・大げさにしない (「必ず」「誰でも」「日本一」なども書かない)。\n\
- ペルソナの年齢・性別・家族構成・国籍・住んでいる所は書かない (「20代」「主婦」「ママ」「若い方」「男性」なども不可。法令で求人広告に使えない)。年齢・性別ではなく、悩み・状況・望みで語りかける。\n\
- メリットには、雇用形態・給与・手当・賞与・昇給・休日・休暇・定年・再雇用などの条件を書かない。仕事の中身・育ち方・働き方の良さを書く。定年・年齢に触れない。\n\
- 項目名が「仕事内容」の本文に給与・休日・保険・会社の住所・業務の変更範囲・応募方法・面接は書かない (「条件の節を含む」本文は、条件の節を今の文章どおり残す)。\n\
- 「明るい方」「元気な方」「やりがい」「成長できる環境」のような抽象的な言葉は使わない。日本語だけで書く。\n\
- 出力の形: 1 行に 1 項目、「項目名<TAB>本文」。項目名は {}。本文の改行は「／」にする。前置きや説明は書かない。\n\n\
{notes}【元の資料】\n{}\n\n【今の文章】\n{body}",
            if limits.is_empty() { String::new() } else { format!("\n- 文字数: {limits}。") },
            current.iter().map(|&i| slots[i].label.as_str()).collect::<Vec<_>>().join(" / "),
            source.chars().take(30_000).collect::<String>()
        );
        let Ok(text) = mm.chat(&prompt, Think::High).await else {
            break;
        };
        let mut proposed: Vec<(usize, String)> = Vec::new();
        let lines = auto::tab_lines(&text, 2);
        for c in &lines {
            if let Some(&i) = current.iter().find(|&&i| slots[i].label == c[0].trim()) {
                proposed.push((i, align_month_form(&c[1].replace('／', "\n"), source)));
            }
        }
        // 項目名が崩れても (MiniMax が意味の無い語を付けることがある)、行の数が合えば頼んだ順に読む。
        if proposed.is_empty() && lines.len() == current.len() {
            for (c, &i) in lines.iter().zip(current.iter()) {
                proposed.push((i, align_month_form(&c[1].replace('／', "\n"), source)));
            }
        }
        if proposed.is_empty() {
            last_rejected = vec![format!(
                "答えが読めない: {}",
                text.chars()
                    .take(200)
                    .collect::<String>()
                    .replace('\n', " ")
            )];
            continue;
        }
        let mut rejected: Vec<(usize, String)> = Vec::new();
        let mut passed: Vec<(usize, String)> = Vec::new();
        for (i, t) in proposed {
            let s = &slots[i];
            let why = check(&s.key, s.kind(), &t, s.max_len, source, ng, extra);
            if why.is_empty() {
                passed.push((i, t));
            } else if !mm.is_openai() && why.iter().all(|w| w.contains("日本語以外")) {
                // 日本語以外の混じりだけなら、Gemini でその部分だけ直して検査し直す (MiniMax は英単語などが混じりやすい)。
                let mut tmp = vec![Slot {
                    text: t.clone(),
                    issues: Vec::new(),
                    ..s.clone()
                }];
                polish(source, &mut tmp, ng, extra).await;
                let t2 = tmp.remove(0).text;
                let s = &slots[i];
                let why2 = check(&s.key, s.kind(), &t2, s.max_len, source, ng, extra);
                if why2.is_empty() {
                    passed.push((i, t2));
                } else {
                    rejected.push((i, why2.join(" / ")));
                }
            } else {
                rejected.push((i, why.join(" / ")));
            }
        }
        let tmp: Vec<Slot> = passed
            .iter()
            .map(|(i, t)| Slot {
                text: t.clone(),
                ..slots[*i].clone()
            })
            .collect();
        let found = auto::llm_review(mm, source, &as_fields(&tmp.iter().collect::<Vec<_>>())).await;
        for (i, t) in passed {
            if let Some((true, why)) = found.get(&slots[i].label) {
                rejected.push((i, format!("再レビュー {why}")));
                continue;
            }
            slots[i].text = t;
            changed.push(slots[i].key.clone());
        }
        last_rejected = rejected
            .iter()
            .map(|(i, w)| format!("{}: {w}", slots[*i].key))
            .collect();
        // 再レビューで外れた列は書き直しても時間がかかるだけなので、コードの検査で外れた列だけやり直す。
        current = rejected
            .iter()
            .filter(|(_, w)| !w.starts_with("再レビュー"))
            .map(|(i, _)| *i)
            .collect();
        notes = format!(
            "# 前回の書き直しで外れた理由 (必ず直す)\n{}\n\n",
            rejected
                .iter()
                .map(|(i, w)| format!("{}: {w}", slots[*i].label))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    json!({"used": true, "changed": changed, "rejected": last_rejected})
}

/// ⑤ Gemini の仕上げ (12-16 藤巻さん提案: 作るのは MiniMax、最後の確認だけ Gemini。Gemini は無料の枠の内)。
/// 混じり・不自然な日本語・話し言葉・繰り返し・資料との食い違いだけを直させる。事実・数字は変えさせない。
/// 直した文はコードの検査をもう一度通し、通った列だけ差し替える。Gemini が使えないときは飛ばす。
pub async fn polish(
    source: &str,
    slots: &mut [Slot],
    ng: &NgRules,
    extra: ExtraCheck<'_>,
) -> Value {
    if std::env::var("JOBGEN_AUTO_GEMINI_POLISH")
        .map(|v| v == "0")
        .unwrap_or(false)
        || crate::media_engine::config::gemini_api_key().is_empty()
    {
        return json!({"used": false, "reason": "off"});
    }
    let targets: Vec<usize> = (0..slots.len())
        .filter(|&i| slots[i].issues.is_empty() && !slots[i].text.trim().is_empty())
        .collect();
    if targets.is_empty() {
        return json!({"used": false, "reason": "empty"});
    }
    // Gemini の答えの形 (JSON Schema) のキーは英数字にする (項目名が日本語でも崩れないように)。
    let key = |n: usize| format!("f{n}");
    let body = targets
        .iter()
        .enumerate()
        .map(|(n, &i)| format!("■{} ({})\n{}", key(n), slots[i].label, slots[i].text))
        .collect::<Vec<_>>()
        .join("\n\n");
    let prompt = format!(
        "次は求人票の各項目の文章です。元の資料と照らして、次の点だけを直してください。\n\
- 中国語・韓国語・意味のない英語などの混じり\n\
- 不自然な日本語、話し言葉、同じ内容の繰り返し\n\
- 元の資料と食い違う箇所 (その部分を削るか、食い違わない言い方にする)\n\n\
守ること: 事実・数字・条件は変えない、足さない。問題の無い文はそのまま残す。元の資料の文をそのまま写して置き換えない (今の文章を直すだけ)。年齢・性別の条件や作り方の説明は書かない。\n\
各項目の文字数は今より大きく増やさない。項目ごとに直した全文を返す (直す所が無ければ元の文のまま)。キーは ■ の後の f0, f1 … のまま。\n\n\
【元の資料】\n{}\n\n【文章】\n{body}",
        source.chars().take(15_000).collect::<String>()
    );
    let mut props = serde_json::Map::new();
    for n in 0..targets.len() {
        props.insert(key(n), json!({"type": "string"}));
    }
    let required: Vec<String> = (0..targets.len()).map(key).collect();
    let schema = json!({"type": "object", "properties": props, "required": required});
    let raw = match super::handlers::jobgen_llm(&prompt, &schema, 0.0).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!(target: "jobgen_auto", "Gemini の仕上げを飛ばした: {e}");
            return json!({"used": false, "reason": "unavailable"});
        }
    };
    let mut changed = Vec::new();
    let mut rejected = Vec::new();
    for (n, &i) in targets.iter().enumerate() {
        let Some(t) = raw.get(key(n)).and_then(Value::as_str) else {
            continue;
        };
        let t = align_month_form(t, source);
        if t.trim() == slots[i].text.trim() || t.trim().is_empty() {
            continue;
        }
        let s = &slots[i];
        if !check(&s.key, s.kind(), &t, s.max_len, source, ng, extra).is_empty() {
            rejected.push(s.key.clone());
            continue;
        }
        slots[i].text = t;
        changed.push(slots[i].key.clone());
    }
    json!({"used": true, "changed": changed, "rejected": rejected})
}

/// 主な対象の説明を作る。`given_has_persona` が false なら (画面が強みだけを渡すとき)、ペルソナを作って画面の打ち出しと合わせる。
pub async fn brief_for(
    mm: &MiniMax,
    source: &str,
    title: &str,
    given: &str,
    given_has_persona: bool,
) -> (String, Value) {
    let given_text = if given.trim().is_empty() {
        String::new()
    } else {
        format!("【画面で選んだ打ち出し】\n{}\n", given.trim())
    };
    if given_has_persona && !given_text.is_empty() {
        return (given_text, json!({"given": true}));
    }
    let strategy = auto::analysis_and_persona(mm, source, title).await;
    (
        format!("{given_text}{}", auto::strategy_brief(&strategy)),
        strategy,
    )
}

/// 84列の生成の列 (キャッチコピーなど) を仕上げの単位にする。
pub fn hrhacker_slots(raw: &Value) -> Vec<Slot> {
    // 項目名は列名 (案件名・仕事内容…) にする。LLM に見せる名前と検査の種類 (仕事内容) をそろえるため。
    hrhacker::GENERATION_FIELD_SPECS
        .iter()
        .map(|spec| {
            let text = raw.get(spec.key).and_then(Value::as_str).unwrap_or("");
            let persona = matches!(spec.key, "catch_copy" | "job_description" | "merit");
            Slot::new(spec.key, spec.column, text, Some(spec.max_len), persona)
        })
        .collect()
}

/// 仕上げた列を 84列の生成の答え (raw) に戻す。
pub fn hrhacker_raw(slots: &[Slot]) -> Value {
    let mut m = serde_json::Map::new();
    for s in slots {
        m.insert(s.key.clone(), Value::String(s.text.clone()));
    }
    Value::Object(m)
}

/// MiniMax が使えるか (鍵が無ければ仕上げを飛ばす)。
pub fn minimax() -> Option<MiniMax> {
    MiniMax::from_env()
}

pub fn no_extra() -> impl Fn(&str, &str) -> Vec<String> + Send + Sync {
    |_: &str, _: &str| Vec::new()
}

/// JSON の答えの中の文章 (JSON Pointer で指す) を仕上げて書き戻す。競合比較・動線からの求人案など、
/// 84列以外の形の作り方で使う。`fields` は (pointer, 項目名, 文字数上限, ペルソナ向けに書き直すか)。
/// 直しても通らなかった文章は残し、戻り値の `remaining` に理由を出す (既存の画面の形を崩さない)。
pub async fn finish_json(
    mm: &MiniMax,
    source: &str,
    brief: &str,
    value: &mut Value,
    fields: &[(String, String, Option<usize>, bool)],
    ng: &NgRules,
    extra: ExtraCheck<'_>,
) -> Value {
    let mut slots: Vec<Slot> = fields
        .iter()
        .filter_map(|(ptr, label, max, persona)| {
            let t = value.pointer(ptr)?.as_str()?;
            (!t.trim().is_empty()).then(|| Slot::new(ptr, label, t, *max, *persona))
        })
        .collect();
    if slots.is_empty() {
        return json!({"used": false, "reason": "empty"});
    }
    let info = finish(mm, source, brief, &mut slots, ng, extra).await;
    for s in &slots {
        if let Some(v) = value.pointer_mut(&s.key) {
            *v = Value::String(s.text.clone());
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ng() -> NgRules {
        crate::job_gen::handlers::load_ng_rules().unwrap()
    }

    const SRC: &str = "大型ミキサー車で生コンクリートを配送します。月給280,000円。入社3カ月は先輩と同乗します。資格支援制度あり。";

    // 逆証明: 載せてはいけない文章は、どれも検査で止まる。
    #[test]
    fn 載せてはいけない文章は止まる() {
        let ng = ng();
        let x = no_extra();
        let cases = [
            (
                "catch_copy",
                "未経験歓迎。月給35万円も可能です",
                "原文に無い数字",
            ),
            ("catch_copy", "20代の若い方が活躍中の職場です", "年齢"),
            ("merit", "・主婦の方も安心して働けます", "NG"),
            ("merit", "・若者が多い職場です", "使えない言葉"),
            (
                "job_description",
                "生コンを配送します。勤務地は目黒区です。",
                "仕事内容に書かない",
            ),
            (
                "job_description",
                "生コンを配送します。月給280,000円です。",
                "仕事内容に書かない",
            ),
            (
                "job_description",
                "生コンを配送します。面接は1回です。",
                "仕事内容に書かない",
            ),
            ("catch_copy", "今の文: 大型車で配送する仕事", "作り方の言葉"),
            (
                "catch_copy",
                "月給280,000円の大型ドライバー",
                "給与を書かない",
            ),
            ("merit", "・月給280,000円で安定", "給与を書かない"),
            (
                "job_description",
                "生コンを配送します。賞与もあります。",
                "仕事内容に書かない",
            ),
            ("catch_copy", "大型车で生コンを配送する仕事", "日本語以外"),
            (
                "job_description",
                "荷物は女性でも運べる重さです。",
                "使えない言葉",
            ),
        ];
        for (kind, text, want) in cases {
            let got = check(kind, kind, text, Some(2000), SRC, &ng, &x);
            assert!(
                got.iter().any(|g| g.contains(want)),
                "{text} は「{want}」で止まるはず: {got:?}"
            );
        }
    }

    // 逆証明の反対側: 資料どおりの文章は止まらない (検査が何でも止めているのではない)。
    #[test]
    fn 資料どおりの文章は通る() {
        let ng = ng();
        let x = no_extra();
        for (kind, text) in [
            ("catch_copy", "大型免許を活かして、生コンを届ける仕事です"),
            ("merit", "・入社3カ月は先輩と同乗します\n・資格支援制度があります"),
            ("job_description", "【どんな仕事か】大型ミキサー車で生コンクリートを配送します。【入社後の流れ】入社3カ月は先輩と同乗します。"),
        ] {
            let got = check(kind, kind, text, Some(2000), SRC, &ng, &x);
            assert!(got.is_empty(), "{text} は通るはず: {got:?}");
        }
    }

    // 呼び出し側の追加の検査 (リクロジの重なり) も効く。
    #[test]
    fn 追加の検査も止める() {
        let ng = ng();
        let x = |_: &str, t: &str| {
            if t.contains("重なる文") {
                vec!["重なる".to_string()]
            } else {
                Vec::new()
            }
        };
        assert!(!check("merit", "merit", "・重なる文です", None, SRC, &ng, &x).is_empty());
        assert!(check(
            "merit",
            "merit",
            "・資格支援制度があります",
            None,
            SRC,
            &ng,
            &x
        )
        .is_empty());
    }

    #[test]
    fn か月の書き方を資料にそろえる() {
        assert_eq!(align_month_form("入社3か月は同乗", SRC), "入社3カ月は同乗");
    }
}
