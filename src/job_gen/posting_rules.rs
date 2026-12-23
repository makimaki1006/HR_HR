//! 求人票案のレビュー基準 (2026-12-22 ユーザー提示、`assets/posting_review_criteria.md`) のうち、
//! コードで決め切れる部分。
//!
//! - 必須記載事項: 元の求人から決まった形で抜き出し、画面の募集要項に出す。元の求人に無い項目は
//!   取材で確かめる項目に回す (LLM には書かせない。変えられない条件を誤らせないため)。
//! - 職種名 (headline): 38 字以内、給与・勤務地・雇用形態・応募要件・記号を入れない。
//! - 禁止表現: 最上級表現・他社の商標・お祝い金・クリック誘発・環境依存文字。
//! - 1 求人 1 勤務地: 勤務地の住所と違う市を本文に書かない。
//!
//! 残り (文脈で決まるもの) は確認役が基準を読んで指摘する (`review_prompt`)。最終の合否はユーザーが決める。

use regex::Regex;
use serde_json::{json, Value};

/// レビュー基準の全文 (確認役に渡す)。
pub const REVIEW_CRITERIA: &str = include_str!("../../assets/posting_review_criteria.md");

/// 職種名の上限 (Indeed の表示職種名)。
pub const HEADLINE_MAX_CHARS: usize = 38;

/// 必須記載事項 1 件。`value` が None なら元の求人に記載が無い (取材で確かめる)。
#[derive(Debug, Clone, PartialEq)]
pub struct RequiredTerm {
    pub label: &'static str,
    pub value: Option<String>,
}

fn first_capture(re: &str, text: &str, group: usize) -> Option<String> {
    let re = Regex::new(re).ok()?;
    let caps = re.captures(text)?;
    let value = caps.get(group)?.as_str().trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// 元の求人の本文から必須記載事項を抜き出す。表記は元の求人のまま (言い換えない)。
pub fn extract_required_terms(source: &str) -> Vec<RequiredTerm> {
    let text = source.replace('\r', "");
    // 住所は元の求人に何度か出る (見出しの短い形・所在地の欄の番地まで) ので、いちばん詳しいものを使う。
    let address = Regex::new(r"(\d{3}-\d{4})\s*([^\s\n]*?(?:都|道|府|県)[^\n]{2,60})")
        .ok()
        .and_then(|re| {
            re.find_iter(&text)
                .map(|m| {
                    let line = m.as_str();
                    // 「勤務地備考」など、住所の後ろに続く欄の名前は落とす。
                    let cut = ["勤務地備考", "仕事内容", "アクセス", "最寄"]
                        .iter()
                        .filter_map(|w| line.find(w))
                        .min()
                        .unwrap_or(line.len());
                    line[..cut].split_whitespace().collect::<Vec<_>>().join(" ")
                })
                .max_by_key(|a| a.chars().filter(|c| !c.is_whitespace()).count())
        });
    let fixed_overtime = first_capture(r"固定残業代\s*[:：]?\s*([^\s\n。]{1,40})", &text, 1);
    let probation = first_capture(
        r"試用期間\s*[:：]?\s*(?:試用期間)?\s*((?:なし|無し|あり|有り|有)[^\n]{0,40}|\d+\s*[ヶかカケ]?月[^\n]{0,40})",
        &text,
        1,
    );
    let annual_holidays = first_capture(r"年間休日\s*[:：]?\s*(\d{2,3})\s*日", &text, 1)
        .map(|n| format!("年間休日{n}日"));
    let smoking = first_capture(
        r"(敷地内(?:全面)?禁煙|屋内(?:原則)?禁煙[^\n]{0,20}|原則屋内禁煙[^\n]{0,20}|受動喫煙[^\n]{0,40}|喫煙(?:室|所|スペース)[^\n]{0,20})",
        &text,
        1,
    );
    let transfer = first_capture(
        r"(転勤[^\n。]{0,30}|配置転換[^\n。]{0,30}|異動[^\n。]{0,30})",
        &text,
        1,
    );
    let qualifications = first_capture(
        r"(?:応募資格|必須(?:条件|資格|スキル))\s*[:：]?\s*([^\n]{2,80})",
        &text,
        1,
    );
    let retirement = first_capture(r"(定年\s*\d+\s*歳[^\n、。]{0,20})", &text, 1);
    vec![
        RequiredTerm {
            label: "勤務地（住所）",
            value: address,
        },
        RequiredTerm {
            label: "固定残業代",
            value: fixed_overtime,
        },
        RequiredTerm {
            label: "試用期間",
            value: probation,
        },
        RequiredTerm {
            label: "年間休日",
            value: annual_holidays,
        },
        RequiredTerm {
            label: "受動喫煙の防止措置",
            value: smoking,
        },
        RequiredTerm {
            label: "転勤・配置転換の範囲",
            value: transfer,
        },
        RequiredTerm {
            label: "応募資格",
            value: qualifications,
        },
        RequiredTerm {
            label: "定年",
            value: retirement,
        },
    ]
}

/// キャッチコピーは 1 行にする (改行が入ると媒体に貼ったとき崩れる)。
pub fn tidy_catch_copies(result: &mut Value) {
    if let Some(list) = result
        .get_mut("catch_copy_options")
        .and_then(Value::as_array_mut)
    {
        for item in list {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                let joined = text
                    .split(['\n', '\r'])
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("・");
                item["text"] = Value::String(joined);
            }
        }
    }
}

/// 画面と応答に載せる形。
pub fn required_terms_json(terms: &[RequiredTerm]) -> Value {
    Value::Array(
        terms
            .iter()
            .map(|t| json!({"label": t.label, "value": t.value, "status": if t.value.is_some() {"from_source"} else {"missing"}}))
            .collect(),
    )
}

/// 元の求人に記載が無い必須事項を、取材で確かめる項目に足す (重複は足さない)。定年は任意なので足さない。
pub fn add_missing_terms_to_interview(result: &mut Value, terms: &[RequiredTerm]) {
    let Some(obj) = result.as_object_mut() else {
        return;
    };
    let items = obj
        .entry("interview_items")
        .or_insert_with(|| Value::Array(Vec::new()));
    let Some(list) = items.as_array_mut() else {
        return;
    };
    for term in terms
        .iter()
        .filter(|t| t.value.is_none() && t.label != "定年")
    {
        let line = format!(
            "【必須記載】{}を確認してください (元の求人に記載がありません)。",
            term.label
        );
        if !list.iter().any(|v| v.as_str() == Some(line.as_str())) {
            list.push(Value::String(line));
        }
    }
}

/// 確認役と求人票案の指示に渡す、必須記載事項の一覧。
pub fn required_terms_prompt_block(terms: &[RequiredTerm]) -> String {
    let mut out = String::from(
        "\n# 必須記載事項 (元の求人から機械で抜き出した値。画面の募集要項にこのまま出る)\n\
- 下の値と食い違うことを本文に書かない。「確認後に」などと取材項目に回さない (値がある項目は確定している)。\n\
- 勤務地は下の住所の 1 か所だけ。元の求人にほかの工場・拠点があっても本文に書かない (別の求人にする)。\n",
    );
    for term in terms {
        match &term.value {
            Some(value) => out.push_str(&format!("- {}: {}\n", term.label, value)),
            None => out.push_str(&format!(
                "- {}: (元の求人に記載なし。本文で触れない)\n",
                term.label
            )),
        }
    }
    out.push_str(
        "\n# 職種名 (headline) の決まり (媒体の掲載ルール)\n\
- headline は職種名だけを書く。38 字以内の一般的な職種名 (例: 「金属リサイクルプラントの機械オペレーター」)。\n\
- 給与・休日・勤務地・勤務時間・シフト・雇用形態・応募要件 (未経験歓迎など)・「急募」などの誘いの言葉・記号 (｜・【】！？★ など)・句読点を入れない。\n\
- 給与と休日はキャッチコピー (catch_copy_options) で伝える。\n\
- 仕事内容は元の求人の業務に合う職種名にする (元の求人がリサイクルの業務なら「金属加工」と書かない)。\n\
- 本文 (仕事内容と各節の合計) は 1,000 字以上を目安に、1 日の流れ・業務量・勤務時間・休日を具体的に書く。\n\
\n# 本文に書かないこと・置き場所 (12-22 ユーザー決定)\n\
- 本文・キャッチ・節は求職者がそのまま読む文だけ。「元の求人には」「求人情報に記載がありません」「確認できません」など、作成者に向けた説明は limitations にだけ書く (本文はそのまま媒体へ貼り付けられる)。\n\
- 残業・休日出勤は元の求人の記載どおりに書く (取材項目に回さない)。画面で「掲載前に実態を確かめる」注意を別に出す。\n\
- 給与・休日の訴求はキャッチコピー (原稿の先頭) にまとめ、本文・節の見出しや書き出しで同じ訴求を繰り返さない (募集要項の欄にも出る)。\n\
\n# 審査で直すよう言われたこと (12-23)\n\
- 本文・節・キャッチに「【取材で確認: 】」を書かない (そのままコピーすると求人に載る)。上の指示で【取材で確認】に置くとあるもの・確認が要ることは、本文では触れず interview_items にだけ書く。\n\
- 元の求人に無い費用の負担 (会社負担・全額負担・無料・自己負担なし など) を言い切らない。分からないことは interview_items へ。\n\
- 担当業務の一覧 (例: 受入・出荷、プラント操作、機械メンテナンス) は仕事内容で 1 回だけ書く。節では同じ一覧をくり返さず、1日の流れ・身につくこと・職場の様子など別の内容を書く。\n\
- キャッチコピー案は案ごとに別の訴求にする (案1 は給与、案2 は休日、案3 は仕事内容 のように)。同じ言葉 (土日休み など) を 2 つの案に入れない。1 つの案の中でも同じ言葉をくり返さない。\n",
    );
    out
}

/// 職種名の検査。
pub fn headline_issues(headline: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let count = headline.chars().count();
    if count > HEADLINE_MAX_CHARS {
        issues.push(format!(
            "職種名 (headline) が {count} 字です。{HEADLINE_MAX_CHARS} 字以内の職種名だけにしてください。"
        ));
    }
    let symbols: Vec<char> = headline
        .chars()
        .filter(|c| "｜|【】[]！!？?★☆♪◆◇■□●○◎※＜＞<>、。・/／〜~「」『』#＃♡♥".contains(*c))
        .collect();
    if !symbols.is_empty() {
        let shown: String = symbols.iter().collect();
        issues.push(format!(
            "職種名 (headline) に記号・句読点「{shown}」があります。職種名だけにしてください。"
        ));
    }
    const CONDITION_WORDS: &[&str] = &[
        "万円",
        "円",
        "月給",
        "時給",
        "日給",
        "年収",
        "年俸",
        "休日",
        "休み",
        "土日",
        "週休",
        "正社員",
        "契約社員",
        "パート",
        "アルバイト",
        "派遣",
        "未経験",
        "経験者",
        "歓迎",
        "急募",
        "今すぐ",
        "祝い金",
        "日勤",
        "夜勤",
        "シフト",
        "残業",
    ];
    let hits: Vec<&str> = CONDITION_WORDS
        .iter()
        .copied()
        .filter(|w| headline.contains(w))
        .collect();
    if !hits.is_empty() {
        issues.push(format!(
            "職種名 (headline) に職種以外の条件「{}」が入っています。給与・休日・雇用形態・応募要件はキャッチコピーへ移し、職種名だけにしてください。",
            hits.join("・")
        ));
    }
    if let Some(place) = place_names(headline).into_iter().next() {
        issues.push(format!(
            "職種名 (headline) に地名「{place}」が入っています。職種名だけにしてください。"
        ));
    }
    issues
}

/// 文中の地名 (都道府県・市・郡)。「市場」「都市」などの一般語は除く。
fn place_names(text: &str) -> Vec<String> {
    let Ok(re) = Regex::new(r"北海道|[一-龥]{2,3}(?:都|府|県)|[一-龥]{1,4}(?:市|郡)")
    else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for m in re.find_iter(text) {
        let place = m.as_str();
        let next: String = text[m.end()..].chars().take(2).collect();
        if place.ends_with("都市")
            || ["場", "販", "況", "民", "区町", "町村", "街"]
                .iter()
                .any(|w| next.starts_with(w))
        {
            continue;
        }
        if !out.iter().any(|o| o == place) {
            out.push(place.to_string());
        }
    }
    out
}

/// 禁止表現の検査 (最上級表現・他社の商標・お祝い金・クリック誘発・環境依存文字)。
pub fn banned_expression_issues(text: &str) -> Vec<String> {
    let mut issues = Vec::new();
    const BANNED: &[(&str, &str)] = &[
        ("No.1", "根拠のない最上級表現"),
        ("NO.1", "根拠のない最上級表現"),
        ("No1", "根拠のない最上級表現"),
        ("ナンバーワン", "根拠のない最上級表現"),
        ("トップクラス", "根拠のない最上級表現"),
        ("業界トップ", "根拠のない最上級表現"),
        ("最高峰", "根拠のない最上級表現"),
        ("最大級", "根拠のない最上級表現"),
        ("日本一", "根拠のない最上級表現"),
        ("急募", "クリック誘発の文言"),
        ("今すぐ応募", "クリック誘発の文言"),
        ("祝い金", "お祝い金での応募の誘い"),
        ("楽して", "誇大な金銭のアピール"),
        ("即日高収入", "誇大な金銭のアピール"),
        ("人生変わ", "誇大な金銭のアピール"),
        ("Indeed", "他社の商標"),
        ("TikTok", "他社の商標"),
        ("Zoom", "他社の商標"),
        ("Suica", "他社の商標"),
        ("PayPay", "他社の商標"),
        ("USJ", "他社の商標"),
        ("ディズニー", "他社の商標"),
        ("Instagram", "他社の商標"),
        ("YouTube", "他社の商標"),
        ("LINE", "他社の商標"),
    ];
    for (word, reason) in BANNED {
        if text.contains(word) {
            issues.push(format!(
                "求人票に使ってはいけない表現「{word}」({reason}) があります。削除するか言い換えてください。"
            ));
        }
    }
    let env_chars: String = text
        .chars()
        .filter(|c| {
            ('①'..='⑳').contains(c)
                || ('㈱'..='㈱').contains(c)
                || "★☆♪♡♥※".contains(*c)
                || ('\u{1F300}'..='\u{1FAFF}').contains(c)
                || ('\u{2600}'..='\u{27BF}').contains(c)
        })
        .collect();
    if !env_chars.is_empty() {
        issues.push(format!(
            "求人票に環境依存文字・絵文字「{env_chars}」があります。使わないでください。"
        ));
    }
    issues
}

/// 1 求人 1 勤務地の検査: 勤務地の住所と違う市・区・郡を本文に書いていないか。
pub fn location_issues(posting_text: &str, address: Option<&str>) -> Vec<String> {
    let Some(address) = address else {
        return Vec::new();
    };
    let address_places = place_names(address);
    let others: Vec<String> = place_names(posting_text)
        .into_iter()
        .filter(|place| {
            // 「東京都千代田区」の前の漢字を拾った「都千代田区」なども、住所の地名で終われば同じ場所。
            !address.contains(place.as_str())
                && !address_places.iter().any(|a| place.ends_with(a.as_str()))
        })
        .collect();
    if others.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "勤務地の住所 ({address}) と違う地名「{}」が書かれています。1 つの求人は 1 つの勤務地だけにし、ほかの拠点は書かないでください。",
        others.join("・")
    )]
}

/// 本文に残った作成者向けの説明 (コピーして媒体に貼ると、そのまま載ってしまう)。【取材で確認…】の中は見ない。
pub fn writer_note_issues(text: &str) -> Vec<String> {
    let mut public = String::new();
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '【' => depth += 1,
            '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => public.push(c),
            _ => {}
        }
    }
    const WORDS: &[&str] = &[
        "元の求人",
        "元求人",
        "求人情報に記載",
        "求人票に記載",
        "記載がありません",
        "記載はありません",
        "記載されていません",
        "確認できません",
        "提供情報",
        "提供された情報",
        "顧客確認",
        "原稿",
    ];
    let hits: Vec<&str> = WORDS
        .iter()
        .copied()
        .filter(|w| public.contains(w))
        .collect();
    if hits.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "本文に作成者向けの説明「{}」が残っています。求職者に向けた文だけにし、説明は limitations に移してください。",
        hits.join("・")
    )]
}

/// 作成したうえで掲載前に確かめてほしい箇所 (12-22 ユーザー決定: 残業・休日出勤は書いたうえで注意を出す)。
pub fn confirm_notices(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    if text.contains("残業") || text.contains("休日出勤") {
        out.push(
            "残業・休日出勤の記載は元の求人をもとに作成した文です。頻度・時間の実態を顧客に確かめてから掲載してください。"
                .to_string(),
        );
    }
    out
}

/// 公開する文から【取材で確認: …】の部分を除いた文。
fn without_placeholders(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '【' => depth += 1,
            '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// 本文から【取材で確認: …】を含む文を取り除き、中身を取材で確認すること (interview_items) に移す
/// (12-23 審査: そのままコピーすると求人に載ってしまう)。節が空になったら節ごと外す。
pub fn move_placeholders_to_interview(result: &mut Value) {
    const MARK: &str = "【取材で確認";
    let mut moved: Vec<String> = Vec::new();
    let mut strip = |text: &str| -> String {
        if !text.contains(MARK) {
            return text.to_string();
        }
        let mut kept = String::new();
        let mut sentence = String::new();
        let mut depth = 0usize;
        let flush = |sentence: &mut String, kept: &mut String, moved: &mut Vec<String>| {
            if sentence.contains(MARK) {
                let mut rest = sentence.as_str();
                while let Some(start) = rest.find(MARK) {
                    let after = &rest[start + MARK.len()..];
                    let end = after.find('】').unwrap_or(after.len());
                    let item = after[..end]
                        .trim_start_matches([':', '：', ' ', '　'])
                        .trim()
                        .to_string();
                    if !item.is_empty() {
                        moved.push(item);
                    }
                    rest = &after[end..];
                }
                // 文の終わりの改行は残す (段落の区切りを崩さない)
                if sentence.ends_with('\n') {
                    kept.push('\n');
                }
            } else {
                kept.push_str(sentence);
            }
            sentence.clear();
        };
        for c in text.chars() {
            sentence.push(c);
            match c {
                '【' => depth += 1,
                '】' => depth = depth.saturating_sub(1),
                '。' | '！' | '？' | '\n' if depth == 0 => {
                    flush(&mut sentence, &mut kept, &mut moved)
                }
                _ => {}
            }
        }
        flush(&mut sentence, &mut kept, &mut moved);
        // 取り除いたあとに残った 3 行以上の空行は 2 行にそろえる
        let mut tidy = kept;
        while tidy.contains("\n\n\n") {
            tidy = tidy.replace("\n\n\n", "\n\n");
        }
        tidy.trim().to_string()
    };
    if let Some(text) = result
        .get("job_description_markdown")
        .and_then(Value::as_str)
    {
        let cleaned = strip(text);
        result["job_description_markdown"] = Value::String(cleaned);
    }
    if let Some(sections) = result.get_mut("sections").and_then(Value::as_array_mut) {
        for section in sections.iter_mut() {
            if let Some(body) = section.get("body_markdown").and_then(Value::as_str) {
                let cleaned = strip(body);
                section["body_markdown"] = Value::String(cleaned);
            }
        }
        sections.retain(|section| {
            section
                .get("body_markdown")
                .and_then(Value::as_str)
                .is_some_and(|body| !body.trim().is_empty())
        });
    }
    if moved.is_empty() {
        return;
    }
    let Some(obj) = result.as_object_mut() else {
        return;
    };
    let list = obj
        .entry("interview_items")
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(list) = list.as_array_mut() {
        for item in moved {
            let key: String = item.chars().filter(|c| !c.is_whitespace()).collect();
            let exists = list.iter().filter_map(Value::as_str).any(|v| {
                let v: String = v.chars().filter(|c| !c.is_whitespace()).collect();
                v.contains(&key) || key.contains(&v)
            });
            if !exists {
                list.push(Value::String(item));
            }
        }
    }
}

/// 元の求人に根拠の無い費用負担の言い切り (12-23 審査: 「会社負担の資格取得支援」と書きながら
/// 取材で費用の負担を確かめていた)。
pub fn unsupported_cost_claim_issues(
    public_text: &str,
    source: &str,
    interview_items: &[String],
) -> Vec<String> {
    const WORDS: &[&str] = &[
        "会社負担",
        "全額負担",
        "全額支給",
        "全額補助",
        "費用負担なし",
        "自己負担なし",
        "自己負担ゼロ",
        "負担なし",
        "無料",
    ];
    let text = without_placeholders(public_text);
    let mut issues: Vec<String> = WORDS
        .iter()
        .filter(|w| text.contains(*w) && !source.contains(*w))
        .map(|w| {
            format!(
                "「{w}」は元の求人に書かれていません。費用の負担は言い切らず、本文から外して取材で確認する項目にしてください。"
            )
        })
        .collect();
    // 本文で費用の負担を言い切りながら、取材でも費用の負担を聞いている (食い違い。12-23 審査)
    let asked = interview_items
        .iter()
        .any(|item| item.contains("負担") || item.contains("費用"));
    if asked {
        for w in WORDS.iter().filter(|w| text.contains(*w)) {
            issues.push(format!(
                "本文で「{w}」と言い切りながら、取材で確認する項目でも費用の負担を聞いています。元の求人に書かれていれば取材の項目から外し、書かれていなければ本文から外してください。"
            ));
        }
    }
    issues
}

/// 同じ説明の繰り返し (12-23 審査: 「受入・出荷、プラント操作、機械メンテナンス」が本文で 5 回)。
/// 記号・空白を除いた 12 字の並びが 3 回以上出たら差し戻す。
pub fn repeated_content_issues(public_text: &str) -> Vec<String> {
    const SPAN: usize = 12;
    const LIMIT: usize = 3;
    let mut text: String = without_placeholders(public_text)
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !"、。・,.:：;；■□●○◆◇-*＊#＃()（）「」『』【】<>＜＞!！?？/／".contains(*c)
        })
        .collect();
    let mut issues = Vec::new();
    loop {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() < SPAN {
            break;
        }
        let mut found: Option<String> = None;
        for start in 0..=chars.len() - SPAN {
            let window: String = chars[start..start + SPAN].iter().collect();
            if window.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            if text.matches(window.as_str()).count() >= LIMIT {
                found = Some(window);
                break;
            }
        }
        let Some(window) = found else {
            break;
        };
        issues.push(format!(
            "同じ説明「{window}…」が本文で {} 回くり返されています。業務の一覧は1か所にまとめ、ほかの節では別の内容を書いてください。",
            text.matches(window.as_str()).count()
        ));
        // 同じ繰り返しを何度も数えないよう、見つけた並びの前後を含めて消してから次を探す
        text = text.replace(window.as_str(), "|");
        if issues.len() >= 3 {
            break;
        }
    }
    issues
}

/// キャッチコピー案どうしで同じ訴求が重なっていないか (12-23 審査: 冒頭の「土日休み」が重複)。
pub fn catch_overlap_issues(catches: &[String]) -> Vec<String> {
    let tokens = |text: &str| -> Vec<String> {
        text.split(|c: char| {
            c.is_whitespace() || "・／/、。,（）()「」【】｜|！!？?〜~".contains(c)
        })
        .map(str::trim)
        .filter(|t| t.chars().count() >= 3)
        .map(str::to_string)
        .collect()
    };
    let mut issues = Vec::new();
    let mut seen: Vec<(String, usize)> = Vec::new();
    for (index, catch) in catches.iter().enumerate() {
        let mut own: Vec<String> = Vec::new();
        for token in tokens(catch) {
            if own.contains(&token) {
                issues.push(format!(
                    "キャッチコピー案{}で「{token}」が重なっています。",
                    index + 1
                ));
                continue;
            }
            own.push(token.clone());
            if let Some((_, first)) = seen.iter().find(|(t, _)| *t == token) {
                issues.push(format!(
                    "キャッチコピー案{}と案{}で「{token}」が重なっています。案ごとに別の訴求 (給与・休日・仕事内容・働き方など) にしてください。",
                    first + 1,
                    index + 1
                ));
            } else {
                seen.push((token, index));
            }
        }
    }
    issues.sort();
    issues.dedup();
    issues
}

/// 確認役に基準で見させる依頼文。
pub fn review_prompt(posting_text: &str, terms: &[RequiredTerm]) -> String {
    let mut requirements = String::new();
    for term in terms {
        requirements.push_str(&format!(
            "- {}: {}\n",
            term.label,
            term.value
                .as_deref()
                .unwrap_or("(元の求人に記載なし。取材で確かめる項目に入っている)")
        ));
    }
    format!(
        r#"あなたは求人原稿の審査担当です。下のレビュー基準に照らして、求人票案に問題がある箇所だけを指摘してください。

# レビュー基準
{REVIEW_CRITERIA}

# 審査する求人票案
- headline は媒体の職種名の欄に入る。
- 「【取材で確認: …】」は公開前に顧客に確かめて埋める空欄。空欄があること自体は指摘しない。
- 募集要項 (給与・勤務時間・休日・雇用形態などの照合済みの事実と、下の必須記載事項) は別の欄として画面に出る。本文に無いことだけを理由に指摘しない。
- 次は指摘しない (担当者が決めた扱い): 勤務時間・勤務形態の記載が食い違っていること (元の求人の食い違いで、取材で決める)。元の求人にある制度の名前 (ブラザー制度など)。残業・休日出勤の頻度があいまいなこと (掲載前に確かめる注意を別に出している)。キャッチコピーと募集要項の欄で給与・休日が重なること。

<posting>
{posting_text}
</posting>

<required_terms>
{requirements}</required_terms>

# 出力
- 問題のある箇所だけを findings に入れる。問題が無ければ findings は空の配列。
- location: 該当箇所 (欄の名前と、問題の文を短く引用)。issue: 指摘事項 (どの基準のどの項目に当たるか)。risk: リスク。fix: 修正案 (具体的な書き換え)。
- 日本語だけで書く。"#
    )
}

pub fn review_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "findings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "location": {"type": "string"},
                        "issue": {"type": "string"},
                        "risk": {"type": "string"},
                        "fix": {"type": "string"}
                    },
                    "required": ["location", "issue", "risk", "fix"]
                }
            }
        },
        "required": ["findings"]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_terms_from_scraped_text() {
        let source = "勤務地 〒100-0001 東京都 千代田区 千代田 仕事内容\n基本給：月給 30万円 〜  固定残業代：なし  【一律手当】\n試用期間 試用期間なし 待遇\n※年間休日121日 ※長期休暇\n勤務地所在地 100-0001 東京都千代田区千代田9-9-9 勤務地備考\n・定年60歳(再雇用制度あり)";
        let terms = extract_required_terms(source);
        let get = |label: &str| {
            terms
                .iter()
                .find(|t| t.label == label)
                .and_then(|t| t.value.clone())
        };
        assert_eq!(get("固定残業代").as_deref(), Some("なし"));
        assert!(get("試用期間").unwrap().starts_with("なし"));
        assert_eq!(get("年間休日").as_deref(), Some("年間休日121日"));
        assert!(get("勤務地（住所）").unwrap().contains("100-0001"));
        assert!(get("受動喫煙の防止措置").is_none());
        assert!(get("勤務地（住所）").unwrap().contains("9-9-9"));
        assert!(!get("勤務地（住所）").unwrap().contains("備考"));
        assert!(get("応募資格").is_none());
    }

    #[test]
    fn headline_rules() {
        assert!(headline_issues("金属リサイクルプラントの機械オペレーター").is_empty());
        assert!(!headline_issues("金属加工の機械オペレーター｜月給 30万円 以上").is_empty());
        assert!(!headline_issues("横浜市の機械オペレーター").is_empty());
    }

    #[test]
    fn placeholders_move_to_interview_items() {
        let mut v = json!({
            "job_description_markdown": "資源の受入を担当します。担当する工程は、【取材で確認: 担当する工程】。\n\n日勤です。",
            "sections": [
                {"heading": "a", "body_markdown": "研修があります。"},
                {"heading": "b", "body_markdown": "【取材で確認: 資格取得の費用負担】"}
            ],
            "interview_items": ["担当する工程を教えてください"]
        });
        move_placeholders_to_interview(&mut v);
        let jd = v["job_description_markdown"].as_str().unwrap();
        assert!(!jd.contains("取材で確認"));
        assert!(jd.contains("資源の受入を担当します。"));
        assert!(jd.contains("日勤です。"));
        assert_eq!(v["sections"].as_array().unwrap().len(), 1);
        let items: Vec<&str> = v["interview_items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert!(items.contains(&"資格取得の費用負担"));
        // 同じ趣旨の項目がすでにあれば重ねて足さない
        assert_eq!(
            items.iter().filter(|i| i.contains("担当する工程")).count(),
            1
        );
    }

    #[test]
    fn cost_claim_needs_source() {
        let none: Vec<String> = Vec::new();
        let claim = "会社負担の資格取得支援があります";
        assert!(!unsupported_cost_claim_issues(claim, "資格取得支援あり", &none).is_empty());
        assert!(unsupported_cost_claim_issues(claim, "資格取得費用は会社負担", &none).is_empty());
        assert!(unsupported_cost_claim_issues(
            "【取材で確認: 会社負担か】",
            "資格取得支援あり",
            &none
        )
        .is_empty());
        // 根拠があっても、取材で費用の負担を聞いていれば食い違い
        let asked = vec!["資格取得の費用負担を教えてください".to_string()];
        assert!(!unsupported_cost_claim_issues(claim, "資格取得費用は会社負担", &asked).is_empty());
    }

    #[test]
    fn repeated_content_is_flagged() {
        let task = "受入・出荷、プラント操作、機械メンテナンス";
        let text = format!("{task}を担当。\n■{task}\n節では{task}を行います。");
        assert!(!repeated_content_issues(&text).is_empty());
        let once = format!("{task}を担当します。1日の流れは朝礼から始まります。");
        assert!(repeated_content_issues(&once).is_empty());
    }

    #[test]
    fn catch_overlap_is_flagged() {
        let dup = vec![
            "週休2日（土日休み）・年間休日121日".to_string(),
            "日勤8:00～17:00・土日休み".to_string(),
        ];
        assert!(!catch_overlap_issues(&dup).is_empty());
        let ok = vec![
            "月給30万円以上".to_string(),
            "土日休み・年間休日121日".to_string(),
            "金属資源のリサイクルを支える".to_string(),
        ];
        assert!(catch_overlap_issues(&ok).is_empty());
    }

    #[test]
    fn location_rule() {
        let addr = Some("100-0001 東京都千代田区千代田9-9-9");
        assert!(location_issues("千代田区内の事業所で働きます", addr).is_empty());
        assert!(!location_issues("横浜市内の工場もあります", addr).is_empty());
    }
}
