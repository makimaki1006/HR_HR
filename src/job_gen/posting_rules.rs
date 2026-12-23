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
    /// 値を出さない理由 (記載はあるが欠けている、など)。あれば「記載がありません」の代わりにこれを出す。
    pub note: Option<String>,
}

fn first_capture(re: &str, text: &str, group: usize) -> Option<String> {
    let re = Regex::new(re).ok()?;
    let caps = re.captures(text)?;
    let value = caps.get(group)?.as_str().trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// 照合済みの事実にある値で、抜き出せなかった必須記載事項を埋める (12-23 審査 3 回目: 募集要項の
/// 「必須資格」に内容があるのに「応募資格は元の求人に記載がありません」と出ていた)。
pub fn fill_terms_from_facts(terms: &mut [RequiredTerm], facts: &[(&str, &str)]) {
    for term in terms.iter_mut().filter(|t| t.value.is_none()) {
        let fact_key = match term.label {
            "応募資格" => "required_qualifications",
            "勤務地（住所）" => "work_location",
            _ => continue,
        };
        if let Some((_, value)) = facts
            .iter()
            .find(|(k, v)| *k == fact_key && !v.trim().is_empty())
        {
            term.value = Some(value.trim().to_string());
        }
    }
}

/// 欄の見出しだけの行 (「社会保険」「職場環境」など)。欄の中身を読むときの終わりの目印。
const SECTION_HEADERS: &[&str] = &[
    "社会保険",
    "職場環境",
    "選考プロセス",
    "勤務地所在地",
    "勤務地備考",
    "交通・アクセス",
    "給与詳細",
    "給与例",
    "休日休暇",
    "試用期間",
    "待遇・福利厚生",
    "仕事内容",
    "求めている人材",
    "応募方法",
    "勤務時間詳細",
    "勤務時間",
    "雇用形態",
    "アピールポイント:",
];

/// 行の頭の記号 (・✅■など) と前後の空白を落とす。
fn bare_line(line: &str) -> &str {
    line.trim()
        .trim_start_matches(['・', '✅', '■', '◼', '︎', '●', '＊', '*', '-', ' ', '　'])
        .trim()
}

/// 見出しだけの行 (`header` に合う行) の次から、次の欄の見出し・区切り線の前までの行。
/// `stop_at_blank` なら空行でも終える。【…】だけの小見出しは落とす。
fn section_lines(text: &str, header: &Regex, stop_at_blank: bool) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let Some(start) = lines.iter().position(|l| header.is_match(l.trim())) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in &lines[start + 1..] {
        let t = line.trim();
        if t.is_empty() {
            if stop_at_blank && !out.is_empty() {
                break;
            }
            continue;
        }
        if SECTION_HEADERS.contains(&t)
            || t.starts_with('≋')
            || t.starts_with('━')
            || t.starts_with('―')
        {
            break;
        }
        if t.starts_with('【') && t.ends_with('】') {
            continue;
        }
        let bare = bare_line(t);
        if !bare.is_empty() {
            out.push(bare.to_string());
        }
    }
    out
}

/// 元の求人の本文から必須記載事項を抜き出す。表記は元の求人のまま (言い換えない)。
pub fn extract_required_terms(source: &str) -> Vec<RequiredTerm> {
    let text = source.replace('\r', "");
    // 数字の読み取りは全角を半角にそろえた文で行う (12-23 レビュー指摘 7: 全角数字が「記載なし」になった)
    let norm: String = {
        use unicode_normalization::UnicodeNormalization;
        text.nfkc().collect()
    };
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
    // 住所: 郵便番号が無い書き方でも、「勤務地所在地」の欄の 1 行目を使う (12-23 レビュー指摘 7)
    let address = address.or_else(|| {
        Regex::new(r"^勤務地所在地$")
            .ok()
            .map(|re| section_lines(&text, &re, true))
            .and_then(|lines| lines.into_iter().next())
            .filter(|line| {
                ["都", "道", "府", "県", "市", "区", "町", "村"]
                    .iter()
                    .any(|w| line.contains(w))
            })
    });
    // 固定残業代 (みなし残業): 「なし」はそのまま。「あり」は金額・時間・超えた分の支給がそろうときだけ値にする
    // (12-23 レビュー指摘 7: 「あり」だけが「元の求人から」として募集要項に出ていた)。
    let (fixed_overtime, fixed_overtime_note) = {
        let found = Regex::new(r"(?:固定残業代?|みなし残業(?:代|手当)?)\s*[:：]?\s*([^\n]{0,80})")
            .ok()
            .and_then(|re| {
                re.captures(&norm).map(|c| {
                    // 同じ欄の続きの 2 行 (金額・時間が次の行に書かれる形) も見る
                    let end = c.get(0).map(|m| m.end()).unwrap_or(0);
                    let next: String = norm[end..]
                        .lines()
                        .skip(1)
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" ");
                    (
                        c.get(1)
                            .map(|m| m.as_str().trim().to_string())
                            .unwrap_or_default(),
                        next,
                    )
                })
            });
        match found {
            None => (None, None),
            Some((value, _))
                if value.starts_with("なし")
                    || value.starts_with("無し")
                    || value.starts_with("無") =>
            {
                (Some("なし".to_string()), None)
            }
            Some((value, next)) => {
                let all = format!("{value} {next}");
                let has_amount = all.contains('円');
                let has_hours = all.contains("時間");
                let has_excess = ["超過", "超え", "別途", "追加"]
                    .iter()
                    .any(|w| all.contains(w));
                if has_amount && has_hours && has_excess {
                    (Some(value), None)
                } else {
                    (
                        None,
                        Some(format!(
                            "固定残業代は元の求人に「{}」とありますが、金額・時間・超えた分を別に払うことの記載がそろっていません。顧客に確かめて、掲載前に記載してください。",
                            value.chars().take(40).collect::<String>()
                        )),
                    )
                }
            }
        }
    };
    let probation = first_capture(
        r"試用期間\s*[:：]?\s*(?:試用期間)?\s*((?:なし|無し|あり|有り|有)[^\n]{0,40}|\d+\s*[ヶかカケ]?月[^\n]{0,40})",
        &text,
        1,
    );
    let probation = probation.map(|value| {
        let mut details: Vec<&str> = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.starts_with("試用・研修期間") && !details.contains(&line) {
                details.push(line);
            }
        }
        if details.is_empty() {
            value
        } else {
            format!("{value}（{}）", details.join("、"))
        }
    });
    let annual_holidays =
        Regex::new(r"年間休日(?:数)?\s*[:：]?\s*(?:\(目安\))?\s*(\d{2,3})\s*日\s*(以上)?")
            .ok()
            .and_then(|re| re.captures(&norm))
            .map(|c| {
                format!(
                    "年間休日{}日{}",
                    &c[1],
                    c.get(2).map(|m| m.as_str()).unwrap_or("")
                )
            });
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
    // 「■必須要件」「【 必須条件 】」のように見出しだけの行があれば、その下の行を読む (12-23 審査 3 回目)
    let qualifications =
        Regex::new(r"^[【■◼︎\s]*(?:応募資格|必須(?:条件|要件|資格|スキル))[\s】]*$")
            .ok()
            .map(|re| section_lines(&text, &re, true))
            .filter(|lines| !lines.is_empty())
            .map(|lines| lines.join("\n"))
            .or_else(|| {
                first_capture(
                    r"(?:応募資格|必須(?:条件|資格|スキル))\s*[:：]?\s*([^\n]{2,80})",
                    &text,
                    1,
                )
            });
    // 待遇は「待遇・福利厚生」の欄を書いてあるとおりに全部出す (AI に選ばせない。12-23 審査 3 回目)
    // 昇給・賞与・手当は「給与詳細」の欄に書かれていることもあるので、そこからも拾う
    const PAY_BENEFITS: &[&str] = &[
        "昇給",
        "賞与",
        "各種手当",
        "通勤手当",
        "交通費",
        "扶養手当",
        "家族手当",
        "住宅手当",
        "退職金",
    ];
    let benefits = Regex::new(r"^待遇・福利厚生$")
        .ok()
        .map(|re| {
            let mut lines: Vec<String> = Regex::new(r"^給与詳細$")
                .ok()
                .map(|pay| section_lines(&text, &pay, false))
                .unwrap_or_default()
                .into_iter()
                .filter(|l| PAY_BENEFITS.iter().any(|w| l.starts_with(w)))
                .collect();
            for line in section_lines(&text, &re, false) {
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
            lines
        })
        .unwrap_or_default();
    // 媒体の禁止表現 (祝い金など) を含む行は、写すと募集要項がそのまま規約違反になるので写さず、
    // 掲載前に確かめることに回す (12-23 手元: 「合格時に取得祝い金も支給」が募集要項に入った)。
    let (benefit_lines, banned_benefits): (Vec<String>, Vec<String>) = benefits
        .into_iter()
        .partition(|line| banned_word_issues(line).is_empty());
    let benefits_note = (!banned_benefits.is_empty()).then(|| {
        format!(
            "待遇のうち次の行は、媒体で使えない表現を含むので募集要項に写していません。載せ方を顧客と決めてください: {}",
            banned_benefits.join(" ／ ")
        )
    });
    let benefits = (!benefit_lines.is_empty()).then(|| {
        benefit_lines
            .iter()
            .map(|l| format!("・{l}"))
            .collect::<Vec<_>>()
            .join("\n")
    });
    // 休日の例外 (「※年7日間の土曜半日出勤あり」「祝日は一部出勤日」など)。有給の「出勤率」は拾わない
    let holiday_work =
        Regex::new(r"(?:土曜|日曜|祝日|祝祭日|休日)[^\n]{0,12}(?:出勤|稼働)|出勤日").ok();
    let holiday_exceptions = Regex::new(r"^休日休暇$")
        .ok()
        .map(|re| section_lines(&text, &re, false))
        .map(|lines| {
            lines
                .into_iter()
                .filter(|l| holiday_work.as_ref().is_some_and(|re| re.is_match(l)))
                .collect::<Vec<_>>()
        })
        .filter(|lines| !lines.is_empty())
        .map(|lines| lines.join("\n"));
    // 時間外の賃金 (固定残業代とは別に払う残業代)
    let overtime_pay = first_capture(
        r"(残業代[^\n。]{0,10}支給|時間外手当[^\n。]{0,30}|残業手当[^\n。]{0,30}|時間外労働[^\n。]{0,10}(?:支給|支払))",
        &text,
        1,
    );
    let retirement = first_capture(r"(定年\s*\d+\s*歳[^\n、。]{0,20})", &text, 1)
        .or_else(|| first_capture(r"(\d+\s*歳\s*定年[^\n、。]{0,20})", &text, 1));
    let terms = vec![
        RequiredTerm {
            label: "勤務地（住所）",
            value: address,
            note: None,
        },
        RequiredTerm {
            label: "固定残業代",
            value: fixed_overtime,
            note: fixed_overtime_note,
        },
        RequiredTerm {
            label: "試用期間",
            value: probation,
            note: None,
        },
        RequiredTerm {
            label: "年間休日",
            value: annual_holidays,
            note: None,
        },
        RequiredTerm {
            label: "受動喫煙の防止措置",
            value: smoking,
            note: None,
        },
        RequiredTerm {
            label: "転勤・配置転換の範囲",
            value: transfer,
            note: None,
        },
        RequiredTerm {
            label: "応募資格",
            value: qualifications,
            note: None,
        },
        RequiredTerm {
            label: "定年",
            value: retirement,
            note: None,
        },
        RequiredTerm {
            label: "待遇",
            value: benefits,
            note: benefits_note,
        },
        RequiredTerm {
            label: "休日の例外",
            value: holiday_exceptions,
            note: None,
        },
        RequiredTerm {
            label: "時間外の賃金",
            value: overtime_pay,
            note: None,
        },
    ];
    // 写した値から環境依存文字 (※・★ など) を取り除く (募集要項にそのまま出るため。12-23 手元)
    terms
        .into_iter()
        .map(|mut term| {
            term.value = term
                .value
                .map(|v| strip_env_chars(&v))
                .filter(|v| !v.trim().is_empty());
            term
        })
        .collect()
}

/// キャッチコピーは 1 行にする (改行が入ると媒体に貼ったとき崩れる)。
/// 職種名 (headline) の中黒「・」を取り除く (12-23: 職種名の「・」が 2 回の直しでも外れず止まった)。
/// HRハッカーの職種名には記号を入れない決まり。「・」でつないだ語はそのままつなげても読める。
pub fn tidy_headline(result: &mut Value) {
    if let Some(Value::String(headline)) = result.get_mut("headline") {
        if headline.contains('・') {
            *headline = headline.replace('・', "");
        }
    }
}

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
    for term in terms.iter().filter(|t| {
        t.value.is_none()
            && (!OPTIONAL_TERMS.contains(&t.label) || t.label == "時間外の賃金" || t.note.is_some())
    }) {
        let line = match &term.note {
            Some(note) => format!("【必須記載】{note}"),
            None => format!(
                "【必須記載】{}を確認してください (元の求人に記載がありません)。",
                term.label
            ),
        };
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
- headline は職種名だけを書く。38 字以内の一般的な職種名 (例: 「介護施設の生活支援スタッフ」「物流倉庫の仕分けスタッフ」)。\n\
- 給与・休日・勤務地・勤務時間・シフト・雇用形態・応募要件 (未経験歓迎など)・「急募」などの誘いの言葉・記号 (｜・【】！？★ など)・句読点を入れない。\n\
- 給与と休日はキャッチコピー (catch_copy_options) で伝える。\n\
- 仕事内容は元の求人の業務に合う職種名にする (元の求人が倉庫の仕分けなら「製造」と書かない)。\n\
- 本文 (仕事内容と各節の合計) は 1,000 字以上を目安に、1 日の流れ・業務量・勤務時間・休日を具体的に書く。\n\
\n# 本文に書かないこと・置き場所 (12-22 ユーザー決定)\n\
- 本文・キャッチ・節は求職者がそのまま読む文だけ。「元の求人には」「求人情報に記載がありません」「確認できません」など、作成者に向けた説明は limitations にだけ書く (本文はそのまま媒体へ貼り付けられる)。\n\
- 残業・休日出勤は元の求人の記載どおりに書く (取材項目に回さない)。画面で「掲載前に実態を確かめる」注意を別に出す。\n\
- 給与・休日の訴求はキャッチコピー (原稿の先頭) にまとめ、本文・節の見出しや書き出しで同じ訴求を繰り返さない (募集要項の欄にも出る)。キャッチの案1 は給与 (月給の下限など) にする。給与・休日を節の見出しにしない。休日・残業の説明は本文で 1 回だけ書く。\n\
\n# 審査で直すよう言われたこと (12-23)\n\
- 本文・節・キャッチに「【取材で確認: 】」を書かない (そのままコピーすると求人に載る)。上の指示で【取材で確認】に置くとあるもの・確認が要ることは、本文では触れず interview_items にだけ書く。\n\
- 元の求人に無い費用の負担 (会社負担・全額負担・無料・自己負担なし など) を言い切らない。分からないことは interview_items へ。\n\
- 担当業務の一覧 (例: 入荷検品・ピッキング・梱包) は仕事内容で 1 回だけ書く。節では同じ一覧をくり返さず、1日の流れ・身につくこと・職場の様子など別の内容を書く。\n\
- 応募者に確認を任せる文 (「選考時にご確認ください」「面接でお尋ねください」など) を書かない。分からないことは本文で触れず interview_items にだけ書く。応募の手続き (メールの連絡・履歴書の持参など) の案内は書いてよい。\n\
- 元の求人に書いてある事実・強み (会社負担の資格取得支援、食事の補助、資格手当など) は弱めずに書く。取材で聞くのは、元の求人に無い細かい条件 (対象の資格・上限など) だけ。\n\
- 節の見出しはその段落の事実を言う (例:「会社負担で介護福祉士の資格を取れる」)。「〜を確認しながら検討できます」「〜について」のような中身の無い見出しを作らない。\n\
- 文字数を増やすための言い換え・くり返しをしない。勤務時間・休日・研修などのサポートの詳しい説明は、仕事内容か節のどちらか 1 か所だけに書く。\n\
- 元の求人に残業代 (時間外手当) の支給があるときは、「固定残業代なし」と並べて時間外労働の賃金を別に支給すると書く。元の求人に無いときは書かない。\n\
- 「祝い金」の語は、元の求人にあっても (資格取得時の祝い金など) 本文・見出し・キャッチに書かない (媒体の禁止表現)。その制度は interview_items に「祝い金の制度を載せる言い方を顧客と決める」として回す。\n\
- 年齢の条件 (18歳以上・35歳以下など) は、元の求人にある理由 (労働基準法・例外事由3号のイ・定年など) を同じ文に書く。理由の無い年齢の条件は書かない。年齢を節の見出しにしない。\n\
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
    let mut issues = banned_word_issues(text);
    issues.extend(env_char_issues(text));
    issues
}

/// 禁止の語 (最上級表現・他社の商標・お祝い金・クリック誘発) だけの検査。環境依存文字は見ない。
fn banned_word_issues(text: &str) -> Vec<String> {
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
    issues
}

fn is_env_char(c: char) -> bool {
    ('①'..='⑳').contains(&c)
        || c == '㈱'
        || "★☆♪♡♥※".contains(c)
        || ('\u{1F300}'..='\u{1FAFF}').contains(&c)
        || ('\u{2600}'..='\u{27BF}').contains(&c)
}

fn strip_env_chars(text: &str) -> String {
    text.chars().filter(|c| !is_env_char(*c)).collect()
}

/// 環境依存文字の検査。
fn env_char_issues(text: &str) -> Vec<String> {
    let mut issues = Vec::new();
    let env_chars: String = text.chars().filter(|c| is_env_char(*c)).collect();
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
/// 元の求人に無くても掲載前の確認に出さない項目 (無いのが普通のもの。時間外の賃金は下で別の文にする)。
const OPTIONAL_TERMS: &[&str] = &["定年", "待遇", "休日の例外", "時間外の賃金"];

pub fn confirm_notices(text: &str, terms: &[RequiredTerm]) -> Vec<String> {
    let mut out = Vec::new();
    // 元の求人に記載の無い必須記載事項は、募集要項 (コピーされる範囲) に出さずここに出す (12-23 審査 2 回目)
    for term in terms
        .iter()
        .filter(|t| t.value.is_none() && (!OPTIONAL_TERMS.contains(&t.label) || t.note.is_some()))
    {
        out.push(term.note.clone().unwrap_or_else(|| {
            format!(
                "{}は元の求人に記載がありません。顧客に確かめて、掲載前に記載してください。",
                term.label
            )
        }));
    }
    // 値はあるが一部を写さなかった事項 (待遇の禁止表現の行など)
    for term in terms.iter().filter(|t| t.value.is_some()) {
        if let Some(note) = &term.note {
            out.push(note.clone());
        }
    }
    if let Some(p) = terms
        .iter()
        .find(|t| t.label == "試用期間")
        .and_then(|t| t.value.as_deref())
    {
        let has_length = p
            .chars()
            .any(|c| c.is_ascii_digit() || ('０'..='９').contains(&c));
        if (p.starts_with("あり") || p.starts_with("有")) && !has_length {
            out.push("試用期間は「あり」とだけ書かれています。期間の長さと期間中の条件を顧客に確かめてください。".to_string());
        }
    }
    if terms
        .iter()
        .any(|t| t.label == "時間外の賃金" && t.value.is_none())
    {
        out.push("時間外労働の賃金 (残業代) の扱いは元の求人に記載がありません。顧客に確かめて、掲載前に記載してください。".to_string());
    }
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
/// 費用の負担を言うときの「何の費用か」。本文の文と元の求人の行で同じものを指すかを見る。
const COST_SUBJECTS: &[&str] = &[
    "資格",
    "免許",
    "講習",
    "寮",
    "社宅",
    "家賃",
    "住宅",
    "交通費",
    "通勤",
    "駐車場",
    "ガソリン",
    "制服",
    "作業服",
    "安全靴",
    "食事",
    "昼食",
    "弁当",
    "ドリンク",
    "飲み物",
    "健康診断",
    "予防接種",
    "研修",
    "引越",
    "赴任",
    "保養",
    "託児",
    "保育",
];

/// 費用の負担を言う語 (言い切り・言い換えの両方)。
const COST_WORDS: &[&str] = &[
    "会社負担",
    "全額負担",
    "全額支給",
    "全額補助",
    "費用負担なし",
    "自己負担なし",
    "自己負担ゼロ",
    "負担なし",
    "無料",
    "会社が負担",
    "会社が全額",
    "会社が費用",
    "会社で負担",
    "会社費用",
    "費用負担",
];

/// 費用の負担を言う文が、元の求人の同じ事柄の行 (費用負担の記載あり) で確かめられるか。
/// 何の費用かは COST_SUBJECTS で見る (資格の費用の行で寮費の無料は通さない)。
pub fn cost_sentence_supported(sentence: &str, source: &str) -> bool {
    let subjects: Vec<&str> = COST_SUBJECTS
        .iter()
        .copied()
        .filter(|subject| sentence.contains(subject))
        .collect();
    !subjects.is_empty()
        && source.split(['\n', '。']).any(|line| {
            COST_WORDS.iter().any(|w| line.contains(w))
                && subjects.iter().any(|subject| line.contains(subject))
        })
}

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
    const ACCEPT: &[&str] = &[
        "会社が負担",
        "会社が全額",
        "会社が費用",
        "会社で負担",
        "会社費用",
    ];
    let text = without_placeholders(public_text);
    // 費用の言い切りは、文ごとに「何の費用か」を見て、元の求人の同じ事柄の行に費用負担の記載があるときだけ通す
    // (12-23 レビュー指摘 3: 元の求人の資格の行・「駐車場無料」で、「寮費は無料」「交通費全額支給」が通っていた)。
    let mut issues: Vec<String> = Vec::new();
    for sentence in text.split(['\n', '。', '！', '？']) {
        let Some(word) = COST_WORDS.iter().find(|w| sentence.contains(*w)) else {
            continue;
        };
        if !cost_sentence_supported(sentence, source) {
            issues.push(format!(
                "「{}」の「{word}」は、元の求人の同じ事柄の記載で確かめられません。費用の負担は言い切らず、本文から外して取材で確認する項目にしてください。",
                sentence.trim()
            ));
        }
    }
    let source_fact = source
        .split(['\n', '。'])
        .find(|line| line.contains("資格") && WORDS.iter().any(|w| line.contains(w)));
    // 元の求人にある費用負担の事実は弱めずに書く (12-23 審査 2 回目: 元の求人に「会社負担で資格取得も支援」と
    // あるのに、本文が「費用の扱いは選考時にご確認ください」に弱まった)。
    // 言い方 (「会社が全額負担」など) は問わず、資格取得の費用を会社が持つことが本文にあればよい。
    // 資格取得以外の「無料」(ドリンク・駐車場など) は対象にしない。
    let _ = interview_items;
    let written = WORDS.iter().chain(ACCEPT).any(|w| text.contains(*w));
    if let (Some(line), false) = (source_fact, written) {
        issues.push(format!(
            "元の求人に「{}」と書かれています。本文でも弱めずに、資格取得の費用は会社が負担すると書いてください。取材で聞くのは、対象の資格や上限などの細かい条件だけにしてください。",
            line.trim()
        ));
    }
    issues
}

/// 同じ説明の繰り返し (12-23 審査: 担当業務の同じ一覧が本文で 5 回)。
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

/// 応募者に確認を任せる文 (12-23 審査 2 回目)。分からないことは本文に書かず、取材で確認することにだけ出す。
/// 応募の手続きの案内 (メールの確認・履歴書の持参など) は残してよい。
pub fn delegation_issues(public_text: &str) -> Vec<String> {
    const PHRASES: &[&str] = &[
        "選考時に",
        "選考の際に",
        "面接でお尋ね",
        "面接時にお尋ね",
        "面接でご確認",
        "面接時にご確認",
        "面接で確認",
        "ご質問ください",
        "お尋ねください",
        "お尋ねいただけ",
        "お問い合わせください",
        "ご確認いただけ",
        "ご確認ください",
        "ご相談ください",
    ];
    const PROCEDURE: &[&str] = &[
        "メール",
        "迷惑",
        "履歴書",
        "持参",
        "書類",
        "応募フォーム",
        "応募ボタン",
    ];
    let text = without_placeholders(public_text);
    let mut issues = Vec::new();
    for sentence in text.split(['。', '\n', '！', '？']) {
        let s = sentence.trim();
        if s.is_empty() {
            continue;
        }
        let Some(hit) = PHRASES.iter().find(|p| s.contains(*p)) else {
            continue;
        };
        if PROCEDURE.iter().any(|w| s.contains(w)) {
            continue;
        }
        issues.push(format!(
            "応募者に確認を任せる文があります (「{hit}」):「{s}」。分からないことは本文に書かず、取材で確認する項目 (interview_items) にだけ入れてください。"
        ));
    }
    issues
}

/// 応募者の得になる中身の無い見出し (12-23 審査 2 回目:「月給の条件を確認しながら検討できます」)。
/// 見出しはその段落の事実を言う。
pub fn empty_heading_issues(headings: &[String]) -> Vec<String> {
    const EMPTY: &[&str] = &[
        "確認しながら",
        "確認できます",
        "ご確認",
        "検討できます",
        "ご検討",
        "ご質問",
        "について",
        "気になる",
        "ご案内",
    ];
    headings
        .iter()
        .filter_map(|h| {
            EMPTY.iter().find(|w| h.contains(*w)).map(|w| {
                format!(
                    "見出し「{h}」に中身がありません (「{w}」)。見出しはその段落の事実 (例:「会社負担で介護福祉士の資格を取れる」) を言ってください。"
                )
            })
        })
        .collect()
}

/// 元の求人の強み (待遇・福利厚生などの箇条) のうち、求人票案のどこにも出てこないもの (12-23 審査 2 回目:
/// 前の案にあったポイント交換の制度が消えた)。作成者向けのメモに出す。
pub fn unused_source_strengths(source: &str, posting_all_text: &str) -> Vec<String> {
    const SKIP: &[&str] = &[
        "歓迎",
        "OK",
        "ＯＫ",
        "活躍",
        "定年",
        "募集",
        "求めて",
        "の方",
        "大歓迎",
        "社会保険",
        "雇用保険",
        "労災保険",
        "健康保険",
        "厚生年金",
    ];
    const STRENGTH: &[&str] = &[
        "制度",
        "支給",
        "手当",
        "完備",
        "補助",
        "利用",
        "交換",
        "賞与",
        "昇給",
        "退職金",
        "見舞",
        "施設",
        "負担",
        "支援",
        "休暇",
        "寮",
        "社宅",
    ];
    const GENERIC: &[&str] = &[
        "制度",
        "支給",
        "有り",
        "あり",
        "有",
        "等",
        "完備",
        "利用可",
        "の",
    ];
    let compact = |t: &str| -> String { t.chars().filter(|c| c.is_alphanumeric()).collect() };
    let posting = compact(posting_all_text);
    let mut out: Vec<String> = Vec::new();
    // 行の途中で切れた文 (「〜という制度は」「〜など」で終わる行) は次の行とつなぐ
    let mut lines: Vec<String> = Vec::new();
    let mut carry = String::new();
    for raw in source.split(['\n', '。']) {
        let t = raw.trim();
        carry.push_str(t);
        if t.ends_with(['は', '、', 'や', 'で', 'の']) || t.ends_with("など") {
            continue;
        }
        lines.push(std::mem::take(&mut carry));
    }
    if !carry.is_empty() {
        lines.push(carry);
    }
    for raw in &lines {
        let line = raw
            .trim()
            .trim_start_matches(['・', '＊', '*', '■', '●', '-', 'A', '.', ' ', '　'])
            .trim();
        // 欄の見出し (【…】) と「…なし」の行は強みではない
        if line.contains('【')
            || line.contains('】')
            || line.ends_with("なし")
            || line.ends_with("無し")
        {
            continue;
        }
        let len = line.chars().count();
        if !(4..=80).contains(&len) {
            continue;
        }
        if SKIP.iter().any(|w| line.contains(w)) || !STRENGTH.iter().any(|w| line.contains(w)) {
            continue;
        }
        let mut core = compact(line);
        for g in GENERIC {
            core = core.replace(g, "");
        }
        let chars: Vec<char> = core.chars().collect();
        if chars.len() < 2 {
            continue;
        }
        // 短い項目 (「夏季休暇」など) は 2 字、長い項目は 3 字の並びで本文と照らす
        let span = if chars.len() <= 4 { 2 } else { 3 };
        let used = (0..=chars.len() - span).any(|i| {
            let w: String = chars[i..i + span].iter().collect();
            posting.contains(&w)
        });
        if !used && !out.iter().any(|o| o == line) {
            out.push(line.to_string());
        }
    }
    dedupe_strengths(out)
}

/// 強みの一覧をまとめる: 売り文句 (！や「安定」「高収入」など) を落とし、同じ事柄 (「賞与あり」と「賞与年2回」、
/// 「交通費支給」と「交通費支給(規定有)」) は詳しい方だけ残す (12-23 審査 3 回目)。
fn dedupe_strengths(lines: Vec<String>) -> Vec<String> {
    const SLOGAN: &[&str] = &[
        "！",
        "!",
        "安定",
        "高収入",
        "魅力",
        "嬉しい",
        "充実",
        "大好評",
        "可能",
    ];
    const NOISE: &[&str] = &["あり", "有り", "制度", "支給", "有", "等", "完備", "の"];
    let core = |l: &str| -> String {
        let mut t: String = l.chars().filter(|c| c.is_alphanumeric()).collect();
        if let Some(i) = l.find(['(', '（']) {
            t = l[..i].chars().filter(|c| c.is_alphanumeric()).collect();
        }
        for n in NOISE {
            t = t.replace(n, "");
        }
        t
    };
    let kept: Vec<String> = lines
        .into_iter()
        .filter(|l| !SLOGAN.iter().any(|w| l.contains(w)))
        .collect();
    let mut out: Vec<String> = Vec::new();
    for line in &kept {
        let c = core(line);
        let covered = kept.iter().any(|other| {
            other != line && {
                let oc = core(other);
                (oc.contains(&c) && oc != c)
                    || (oc == c && other.chars().count() > line.chars().count())
            }
        });
        if !covered && !c.is_empty() && !out.iter().any(|o| core(o) == c) {
            out.push(line.clone());
        }
    }
    out.truncate(8);
    out
}

/// 年齢の条件を書いた文のどれかに、載せてよい理由 (法令による制限・例外事由・定年) が書かれているか
/// (同じ条件を見出しでくり返した場合も、本文で理由を書いていれば通す)。
/// 審査基準の「年齢」の行: 例外事由に当たる場合のみ理由を明記して記載可。
pub fn age_reason_stated(text: &str, matched: &str) -> bool {
    const REASONS: &[&str] = &[
        "例外事由",
        "労働基準法",
        "法令",
        "定年",
        "長期勤続",
        "深夜業",
        "年少者",
    ];
    text.split(['。', '\n'])
        .filter(|s| s.contains(matched))
        .any(|s| REASONS.iter().any(|r| s.contains(r)))
}

/// キャッチ案 1 に給与の金額があるか (12-22 ユーザー決定: 給与と休日はキャッチコピーで伝える。
/// 12-23 の作り直しで、案 1〜3 のどれにも給与が入らなかった)。元の求人に金額が無いときは問わない。
pub fn catch_salary_issues(catches: &[String], source: &str) -> Vec<String> {
    let has_amount =
        |t: &str| t.contains("万円") || (t.contains('円') && t.chars().any(|c| c.is_ascii_digit()));
    match catches.first() {
        Some(first) if has_amount(source) && !has_amount(first) => vec![format!(
            "キャッチコピー案 1 に給与の金額がありません (「{first}」)。案 1 は月給の下限などの給与にしてください。"
        )],
        _ => Vec::new(),
    }
}

/// 元の求人に残業代の支給があるのに、本文が時間外の賃金を書いていない (12-23 審査 3 回目)。
/// 「固定残業代なし」だけでは、時間外の賃金が出るかが伝わらない。
pub fn overtime_pay_issues(public_text: &str, terms: &[RequiredTerm]) -> Vec<String> {
    let Some(pay) = terms
        .iter()
        .find(|t| t.label == "時間外の賃金")
        .and_then(|t| t.value.as_deref())
    else {
        return Vec::new();
    };
    let text = without_placeholders(public_text).replace("固定残業代", "");
    if ["残業代", "時間外", "割増", "残業手当"]
        .iter()
        .any(|w| text.contains(w))
    {
        return Vec::new();
    }
    vec![format!(
        "元の求人に「{pay}」とあります。「固定残業代なし」と並べて、時間外労働の賃金を別に支給することを本文に書いてください。"
    )]
}

/// 勤務時間・休日の詳しい説明を、仕事内容と節の両方に書いている (12-23 審査 3 回目)。詳しい説明は 1 か所にする。
pub fn duplicated_detail_issues(job_description: &str, section_bodies: &[String]) -> Vec<String> {
    let time = Regex::new(r"\d{1,2}[:：]\d{2}").ok();
    let has_time = |t: &str| time.as_ref().is_some_and(|re| re.is_match(t));
    let has_holiday = |t: &str| t.contains("年間休日");
    let mut issues = Vec::new();
    for (name, check) in [
        ("勤務時間", &has_time as &dyn Fn(&str) -> bool),
        ("休日", &has_holiday),
    ] {
        if check(job_description) && section_bodies.iter().any(|b| check(b)) {
            issues.push(format!(
                "{name}の詳しい説明が、仕事内容と節の両方にあります。詳しい説明は 1 か所にしてください (募集要項の欄にも出ます)。"
            ));
        }
    }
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
- 次は指摘しない (担当者が決めた扱い): 勤務時間・勤務形態の記載が食い違っていること (元の求人の食い違いで、取材で決める)。元の求人にある社内の制度の呼び名 (メンター制度など)。残業・休日出勤の頻度があいまいなこと (掲載前に確かめる注意を別に出している)。キャッチコピーと募集要項の欄で給与・休日が重なること。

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
        let source = "勤務地 〒100-0001 東京都 千代田区 千代田 仕事内容\n基本給：月給 24万円 〜  固定残業代：なし  【一律手当】\n試用期間 試用期間なし 待遇\n※年間休日118日 ※長期休暇\n勤務地所在地 100-0001 東京都千代田区千代田9-9-9 勤務地備考\n・定年60歳(再雇用制度あり)";
        let terms = extract_required_terms(source);
        let get = |label: &str| {
            terms
                .iter()
                .find(|t| t.label == label)
                .and_then(|t| t.value.clone())
        };
        assert_eq!(get("固定残業代").as_deref(), Some("なし"));
        assert!(get("試用期間").unwrap().starts_with("なし"));
        assert_eq!(get("年間休日").as_deref(), Some("年間休日118日"));
        assert!(get("勤務地（住所）").unwrap().contains("100-0001"));
        assert!(get("受動喫煙の防止措置").is_none());
        assert!(get("勤務地（住所）").unwrap().contains("9-9-9"));
        assert!(!get("勤務地（住所）").unwrap().contains("備考"));
        assert!(get("応募資格").is_none());
    }

    #[test]
    fn headline_rules() {
        assert!(headline_issues("介護施設の生活支援スタッフ").is_empty());
        assert!(!headline_issues("介護スタッフ｜月給 24万円 以上").is_empty());
        assert!(!headline_issues("横浜市の機械オペレーター").is_empty());
    }

    #[test]
    fn placeholders_move_to_interview_items() {
        let mut v = json!({
            "job_description_markdown": "入荷した商品の検品を担当します。担当する工程は、【取材で確認: 担当する工程】。\n\n日勤です。",
            "sections": [
                {"heading": "a", "body_markdown": "研修があります。"},
                {"heading": "b", "body_markdown": "【取材で確認: 資格取得の費用負担】"}
            ],
            "interview_items": ["担当する工程を教えてください"]
        });
        move_placeholders_to_interview(&mut v);
        let jd = v["job_description_markdown"].as_str().unwrap();
        assert!(!jd.contains("取材で確認"));
        assert!(jd.contains("入荷した商品の検品を担当します。"));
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
    }

    #[test]
    fn repeated_content_is_flagged() {
        let task = "調理補助、配膳、洗い場、仕込み";
        let text = format!("{task}を担当。\n■{task}\n節では{task}を行います。");
        assert!(!repeated_content_issues(&text).is_empty());
        let once = format!("{task}を担当します。1日の流れは朝礼から始まります。");
        assert!(repeated_content_issues(&once).is_empty());
    }

    #[test]
    fn catch_overlap_is_flagged() {
        let dup = vec![
            "週休2日（土日休み）・年間休日118日".to_string(),
            "日勤8:00～17:00・土日休み".to_string(),
        ];
        assert!(!catch_overlap_issues(&dup).is_empty());
        let ok = vec![
            "月給24万円以上".to_string(),
            "土日休み・年間休日118日".to_string(),
            "地域の食卓を支える調理の仕事".to_string(),
        ];
        assert!(catch_overlap_issues(&ok).is_empty());
    }

    #[test]
    fn delegation_is_flagged_but_procedure_is_kept() {
        assert!(!delegation_issues("費用の扱いは選考時にご確認ください。").is_empty());
        assert!(!delegation_issues("気になる点は面接でお尋ねいただけます。").is_empty());
        assert!(delegation_issues(
            "迷惑メールフォルダもご確認ください。面接時には履歴書をご持参ください。"
        )
        .is_empty());
        assert!(delegation_issues("資格取得の費用は会社負担です。").is_empty());
    }

    #[test]
    fn weakened_source_fact_is_flagged() {
        let none: Vec<String> = Vec::new();
        let src = "会社負担で資格取得も支援！";
        assert!(!unsupported_cost_claim_issues(
            "資格取得支援制度があります。費用の扱いは未定です。",
            src,
            &none
        )
        .is_empty());
        assert!(
            unsupported_cost_claim_issues("資格取得は会社負担で支援します。", src, &none)
                .is_empty()
        );
        assert!(unsupported_cost_claim_issues(
            "資格取得の費用は会社が全額負担します。",
            src,
            &none
        )
        .is_empty());
        // 資格取得以外の「無料」は対象にしない
        assert!(unsupported_cost_claim_issues(
            "資格取得支援制度があります。",
            "無料ドリンク自販機あり",
            &none
        )
        .is_empty());
    }

    #[test]
    fn empty_heading_is_flagged() {
        assert!(
            !empty_heading_issues(&["月給の条件を確認しながら検討できます".to_string()]).is_empty()
        );
        assert!(
            empty_heading_issues(&["会社負担で介護福祉士の資格を取れる".to_string()]).is_empty()
        );
    }

    #[test]
    fn unused_strengths_are_listed() {
        let src = "【福利厚生】\n・作業服、安全靴等支給\n・社員食堂の利用可(1食200円)\n・未経験歓迎！\n資格手当として介護福祉士は月1万円を支給";
        let unused = unused_source_strengths(src, "作業服や安全靴を支給します。");
        assert!(unused.iter().any(|u| u.contains("社員食堂")));
        assert!(unused.iter().any(|u| u.contains("資格手当")));
        assert!(!unused.iter().any(|u| u.contains("作業服")));
        assert!(!unused.iter().any(|u| u.contains("未経験")));
    }

    #[test]
    fn missing_terms_go_to_confirm_notices() {
        let terms = vec![
            RequiredTerm {
                label: "試用期間",
                value: Some("なし".into()),
                note: None,
            },
            RequiredTerm {
                label: "受動喫煙の防止措置",
                value: None,
                note: None,
            },
        ];
        let notes = confirm_notices("", &terms);
        assert!(notes.iter().any(|n| n.contains("受動喫煙")));
        assert!(!notes.iter().any(|n| n.contains("試用期間")));
    }

    #[test]
    fn age_needs_reason_in_same_sentence() {
        assert!(age_reason_stated(
            "応募条件は18歳以上（労働基準法による）です。",
            "18歳以上"
        ));
        assert!(!age_reason_stated("応募条件は18歳以上。", "18歳以上"));
        assert!(age_reason_stated(
            "18歳以上が対象\n応募条件は18歳以上です（労働基準法）。",
            "18歳以上"
        ));
        assert!(age_reason_stated(
            "35歳以下の方（長期勤続によるキャリア形成のため／例外事由3号のイ）",
            "35歳以下"
        ));
    }

    #[test]
    fn headline_middle_dot_is_removed() {
        let mut v = json!({"headline": "倉庫の入荷・検品スタッフ"});
        tidy_headline(&mut v);
        assert_eq!(v["headline"], "倉庫の入荷検品スタッフ");
        assert!(headline_issues("倉庫の入荷検品スタッフ").is_empty());
    }

    #[test]
    fn catch_one_needs_salary() {
        let src = "月給 24万円 以上";
        assert!(!catch_salary_issues(&["地域の食卓を支える仕事".into()], src).is_empty());
        assert!(catch_salary_issues(&["月給24万円以上・残業代支給".into()], src).is_empty());
        assert!(catch_salary_issues(&["地域の食卓を支える仕事".into()], "給与は面談で").is_empty());
    }

    /// 架空の求人 (HRハッカーの欄の並び)。実在の会社・住所ではない。
    const FICTIONAL_SOURCE: &str = "仕事内容\n部品の検査をします。\n\n求めている人材\n■必須要件\n・普通自動車免許をお持ちの方\n・学歴不問\n\n勤務時間詳細\n8:00～17:00\n\n休日休暇\n週休2日制（土日休み）\n※年7日間の土曜半日出勤あり\n年間休日 115日\n\n勤務地所在地\n100-0001 東京都千代田区千代田9-9-9\n\n給与詳細\n月給 25万円 〜\n固定残業代：なし\n\n試用期間\n試用期間あり\n試用・研修期間：3ヶ月\n試用・研修期間の条件：本採用と同じ\n待遇・福利厚生\n\n【福利厚生】\n・昇給年1回\n・賞与年2回\n・交通費支給(規定有)\n・残業代支給\n・作業服支給\n・退職金制度有\n\n社会保険\n雇用保険\n職場環境\n屋内禁煙\n転勤なし\n再雇用制度／60歳定年後65歳まで\n";

    #[test]
    fn every_required_term_is_extracted_from_the_hrh_layout() {
        let terms = extract_required_terms(FICTIONAL_SOURCE);
        let value = |label: &str| {
            terms
                .iter()
                .find(|t| t.label == label)
                .and_then(|t| t.value.clone())
                .unwrap_or_else(|| panic!("{label} が抜き出せない"))
        };
        assert!(value("勤務地（住所）").contains("千代田9-9-9"));
        assert_eq!(value("固定残業代"), "なし");
        assert!(value("試用期間").contains("3ヶ月") && value("試用期間").contains("本採用と同じ"));
        assert_eq!(value("年間休日"), "年間休日115日");
        assert!(value("受動喫煙の防止措置").contains("屋内禁煙"));
        assert!(value("転勤・配置転換の範囲").contains("転勤なし"));
        assert!(
            value("応募資格").contains("普通自動車免許") && value("応募資格").contains("学歴不問")
        );
        assert!(value("定年").contains("60歳"));
        let benefits = value("待遇");
        for b in [
            "昇給年1回",
            "賞与年2回",
            "交通費支給(規定有)",
            "残業代支給",
            "作業服支給",
            "退職金制度有",
        ] {
            assert!(benefits.contains(b), "待遇に {b} が無い: {benefits}");
        }
        assert!(
            !benefits.contains("雇用保険"),
            "社会保険の欄まで読んでいる: {benefits}"
        );
        assert!(value("休日の例外").contains("土曜半日出勤"));
        assert!(value("時間外の賃金").contains("残業代支給"));
        // 全項目に値があるので、「記載がありません」はどの欄にも出ない
        let notes = confirm_notices("", &terms);
        assert!(
            !notes.iter().any(|n| n.contains("記載がありません")),
            "{notes:?}"
        );
        let mut v = json!({"interview_items": []});
        add_missing_terms_to_interview(&mut v, &terms);
        assert_eq!(v["interview_items"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn qualifications_are_filled_from_verified_facts() {
        let mut terms = extract_required_terms("仕事内容\n検査\n");
        assert!(terms
            .iter()
            .any(|t| t.label == "応募資格" && t.value.is_none()));
        fill_terms_from_facts(
            &mut terms,
            &[("required_qualifications", "溶接の経験がある方")],
        );
        let notes = confirm_notices("", &terms);
        assert!(
            !notes.iter().any(|n| n.starts_with("応募資格")),
            "{notes:?}"
        );
        let mut v = json!({"interview_items": []});
        add_missing_terms_to_interview(&mut v, &terms);
        assert!(!v["interview_items"].to_string().contains("応募資格"));
    }

    #[test]
    fn missing_overtime_pay_and_vague_probation_go_to_confirm() {
        let terms = extract_required_terms("試用期間\n試用期間あり\n固定残業代：なし\n");
        let notes = confirm_notices("", &terms);
        assert!(notes.iter().any(|n| n.contains("期間の長さ")), "{notes:?}");
        assert!(
            notes.iter().any(|n| n.contains("時間外労働の賃金")),
            "{notes:?}"
        );
    }

    #[test]
    fn overtime_pay_must_be_written_when_source_has_it() {
        let terms = extract_required_terms(FICTIONAL_SOURCE);
        assert!(!overtime_pay_issues("固定残業代はありません。", &terms).is_empty());
        assert!(
            overtime_pay_issues("固定残業代はありません。残業代は別途支給します。", &terms)
                .is_empty()
        );
        let none = extract_required_terms("固定残業代：なし\n");
        assert!(overtime_pay_issues("固定残業代はありません。", &none).is_empty());
    }

    #[test]
    fn detail_written_twice_is_flagged() {
        assert!(
            !duplicated_detail_issues("勤務は8:00～17:00です。", &["始業は8:00です。".into()])
                .is_empty()
        );
        assert!(
            duplicated_detail_issues("勤務は8:00～17:00です。", &["研修があります。".into()])
                .is_empty()
        );
        assert!(
            !duplicated_detail_issues("年間休日115日", &["年間休日115日です".into()]).is_empty()
        );
    }

    #[test]
    fn strengths_are_deduped_and_slogans_dropped() {
        let out = dedupe_strengths(vec![
            "賞与あり".into(),
            "賞与年2回".into(),
            "交通費支給".into(),
            "交通費支給(規定有)".into(),
            "基本給＋各種手当で安定高収入！".into(),
            "慶弔見舞金制度".into(),
        ]);
        assert_eq!(
            out,
            vec!["賞与年2回", "交通費支給(規定有)", "慶弔見舞金制度"]
        );
    }

    #[test]
    fn cost_claim_needs_the_same_subject_in_source() {
        let none: Vec<String> = Vec::new();
        // 元の求人の資格の行・駐車場の行では、寮費・交通費の言い切りは通らない
        let src = "資格取得支援制度（費用全額会社負担）\n無料駐車場あり\n寮費2万円";
        assert!(!unsupported_cost_claim_issues("寮費は無料です。", src, &none).is_empty());
        assert!(!unsupported_cost_claim_issues("交通費は全額支給します。", src, &none).is_empty());
        // 同じ事柄なら言い方は問わない
        assert!(unsupported_cost_claim_issues(
            "資格の取得費用は会社が全額負担します。",
            src,
            &none
        )
        .is_empty());
        assert!(unsupported_cost_claim_issues("駐車場は無料で使えます。", src, &none).is_empty());
    }

    /// 12-23 レビュー指摘 7: 欠けた固定残業代を「元の求人から」と出さない。年間休日の「以上」・全角数字・
    /// 郵便番号の無い住所・みなし残業の書き方。
    #[test]
    fn fixed_overtime_and_number_formats() {
        let value = |src: &str, label: &str| {
            extract_required_terms(src)
                .into_iter()
                .find(|t| t.label == label)
                .unwrap()
        };
        let partial = value("固定残業代 あり\n", "固定残業代");
        assert!(partial.value.is_none() && partial.note.as_deref().unwrap_or("").contains("金額"));
        assert!(confirm_notices("", &[partial])
            .iter()
            .any(|n| n.contains("金額・時間")));
        let full = value(
            "固定残業代：あり（月20時間分 3万円、超過分は別途支給）\n",
            "固定残業代",
        );
        assert!(full.value.as_deref().unwrap_or("").contains("3万円"));
        let minashi = value("みなし残業代：あり\n", "固定残業代");
        assert!(minashi.value.is_none() && minashi.note.is_some());
        assert_eq!(
            value("固定残業代：なし\n", "固定残業代").value.as_deref(),
            Some("なし")
        );
        assert_eq!(
            value("年間休日 120日以上\n", "年間休日").value.as_deref(),
            Some("年間休日120日以上")
        );
        assert_eq!(
            value("年間休日１２０日\n", "年間休日").value.as_deref(),
            Some("年間休日120日")
        );
        let address = value(
            "勤務地所在地\n大阪府架空市本町1-2-3\n交通・アクセス\n",
            "勤務地（住所）",
        );
        assert_eq!(address.value.as_deref(), Some("大阪府架空市本町1-2-3"));
    }

    #[test]
    fn banned_benefit_lines_are_not_copied() {
        let src = "待遇・福利厚生\n・賞与年2回\n・合格時に取得祝い金も支給\n\n";
        let terms = extract_required_terms(src);
        let t = terms.iter().find(|t| t.label == "待遇").unwrap();
        assert_eq!(t.value.as_deref(), Some("・賞与年2回"));
        assert!(!t.value.as_deref().unwrap_or("").contains("祝い金"));
        assert!(confirm_notices("", &terms)
            .iter()
            .any(|n| n.contains("祝い金")));
    }

    #[test]
    fn location_rule() {
        let addr = Some("100-0001 東京都千代田区千代田9-9-9");
        assert!(location_issues("千代田区内の事業所で働きます", addr).is_empty());
        assert!(!location_issues("横浜市内の工場もあります", addr).is_empty());
    }
}
