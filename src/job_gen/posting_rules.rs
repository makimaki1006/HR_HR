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
            withhold_age_lines(term);
        }
    }
}

/// 年齢の数字を含む行か (全角数字も見る。「18歳以上」「35歳以下」「55歳で昇給停止」など)。
pub fn has_age_number(line: &str) -> bool {
    use unicode_normalization::UnicodeNormalization;
    let norm: String = line.nfkc().collect();
    // 「35歳」「35才」「三十五歳」「40代」「20代が活躍中」「十代」(12-23 3 回目 2-4)。
    // 「〜代目」は年齢でないので外す。
    Regex::new(r"(?:\d+|[一二三四五六七八九十百]+)\s*(?:歳|才)|(?:\d+|[二三四五六七八九]?十)\s*代(?:[^目]|$)")
        .map(|re| re.is_match(&norm))
        .unwrap_or(false)
}

/// 年齢の行を写さないときの理由 (掲載前に確かめることに出す)。
const AGE_WITHHELD_REASON: &str = "年齢の条件は、例外事由に当たるか (法令による制限か・条件を満たすか) を人が確かめてから載せるため、本文にも募集要項にも写していません。";

/// 応募資格・待遇の値から年齢の数字を含む行を外し、元の文と理由を note に足す (12-23 再レビュー 1-4)。
fn withhold_age_lines(term: &mut RequiredTerm) {
    // 定年は記載が要る事項なので外さない。それ以外の欄は募集要項に写す前に見る (12-23 3 回目 2-4)
    if term.label == "定年" {
        return;
    }
    let Some(value) = term.value.take() else {
        return;
    };
    let (kept, withheld): (Vec<&str>, Vec<&str>) =
        value.lines().partition(|line| !has_age_number(line));
    // 同じ行の知らせがもうあれば重ねない (抜き出しと照合済みの事実の両方から同じ行が来る)
    let withheld: Vec<&str> = withheld
        .into_iter()
        .filter(|line| {
            let bare = line.trim().trim_start_matches('・');
            !term.note.as_deref().unwrap_or("").contains(bare)
        })
        .collect();
    if !withheld.is_empty() {
        let quoted: Vec<String> = withheld
            .iter()
            .map(|line| format!("「{}」", line.trim().trim_start_matches('・')))
            .collect();
        let note = format!(
            "{}のうち {} は、{}",
            term.label,
            quoted.join(" "),
            AGE_WITHHELD_REASON
        );
        term.note = Some(match term.note.take() {
            Some(existing) => format!("{existing}\n{note}"),
            None => note,
        });
    }
    let kept = kept.join("\n");
    term.value = (!kept.trim().is_empty()).then_some(kept);
}

/// 照合済みの事実のうち、募集要項に写さない行と、掲載前に確かめることに出す文
/// (年齢の数字を含む行。12-23 再レビュー 1-4。3 回目 2-4 からすべての欄)。
pub fn withheld_fact_lines(job_facts: &[Value]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for fact in job_facts {
        let dimension = fact.get("dimension").and_then(Value::as_str).unwrap_or("");
        let value = fact.get("value").and_then(Value::as_str).unwrap_or("");
        for line in value.lines().filter(|line| has_age_number(line)) {
            out.push((
                line.trim().to_string(),
                format!(
                    "{dimension}のうち「{}」は、{AGE_WITHHELD_REASON}",
                    line.trim()
                ),
            ));
        }
    }
    out
}

/// レビュー基準の確認の指摘の「該当箇所」にある「」の中の字句。
pub fn review_quotes(findings: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let Some(list) = findings.as_array() else {
        return out;
    };
    let re = Regex::new(r"[「『]([^「」『』]{4,120})[」』]").expect("正規表現");
    for finding in list {
        let location = finding
            .get("location")
            .and_then(Value::as_str)
            .unwrap_or("");
        for cap in re.captures_iter(location) {
            out.push(cap[1].to_string());
        }
    }
    out
}

fn compact_for_match(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.nfkc().filter(|c| c.is_alphanumeric()).collect()
}

/// レビュー基準の確認で指摘された字句を含む待遇・応募資格の行を、募集要項から外して note に回す。
/// 照合済みの事実 (手当・必須資格) の行も同じに見て、外す行と掲載前に確かめることの文を返す
/// (12-23 再レビュー 1-4: 他社のサービス名・「お人柄」など)。
pub fn withhold_reviewed_lines(
    terms: &mut [RequiredTerm],
    job_facts: &[Value],
    quotes: &[String],
) -> Vec<(String, String)> {
    let quotes: Vec<String> = quotes
        .iter()
        .map(|q| compact_for_match(q))
        .filter(|q| q.chars().count() >= 4)
        .collect();
    // レビューの指摘によらず、他社名・ブランド名・人柄の行は人が確かめる (12-23 3 回目 2-3。
    // レビューが指摘しなかった・失敗したときも同じ)。
    let flagged_reason = |line: &str| -> Option<&'static str> {
        if let Some(reason) = fixed_withhold_reason(line) {
            return Some(reason);
        }
        let compact = compact_for_match(line);
        quotes
            .iter()
            .any(|q| compact.contains(q.as_str()))
            .then_some("レビュー基準の確認で指摘されたため、募集要項に写していません。載せ方を顧客と決めてください。")
    };
    let flagged = |line: &str| flagged_reason(line).is_some();
    for term in terms
        .iter_mut()
        .filter(|t| matches!(t.label, "応募資格" | "待遇"))
    {
        let Some(value) = term.value.take() else {
            continue;
        };
        let (kept, withheld): (Vec<&str>, Vec<&str>) = value.lines().partition(|l| !flagged(l));
        if !withheld.is_empty() {
            let notes: Vec<String> = withheld
                .iter()
                .map(|l| {
                    format!(
                        "{}のうち「{}」は、{}",
                        term.label,
                        l.trim().trim_start_matches('・'),
                        flagged_reason(l).unwrap_or("")
                    )
                })
                .collect();
            let note = notes.join("\n");
            term.note = Some(match term.note.take() {
                Some(existing) => format!("{existing}\n{note}"),
                None => note,
            });
        }
        let kept = kept.join("\n");
        term.value = (!kept.trim().is_empty()).then_some(kept);
    }
    let mut out = Vec::new();
    for fact in job_facts {
        let dimension = fact.get("dimension").and_then(Value::as_str).unwrap_or("");
        if !matches!(dimension, "手当" | "必須資格") {
            continue;
        }
        let value = fact.get("value").and_then(Value::as_str).unwrap_or("");
        for line in value.lines().filter(|l| flagged(l)) {
            out.push((
                line.trim().to_string(),
                format!(
                    "{dimension}のうち「{}」は、{}",
                    line.trim(),
                    flagged_reason(line).unwrap_or("")
                ),
            ));
        }
    }
    out
}

/// レビューの結果によらず募集要項に写さない行と、その理由 (12-23 3 回目 2-3)。
/// - 「」『』で囲んだ名前や英字の名前を含む行 (他社のサービス名・ブランド名のことが多い)
/// - 人柄・人物で選ぶと読める行 (「お人柄」「人物重視」など)
pub fn fixed_withhold_reason(line: &str) -> Option<&'static str> {
    const BRAND: &str = "他社のサービス名・ブランド名かもしれない名前を含むため、募集要項に写していません。使ってよい名前か顧客に確かめてください。";
    const CHARACTER: &str = "人柄・人物で選ぶと読める書き方のため、募集要項に写していません。応募の条件として載せるか顧客と決めてください。";
    if [
        "人柄",
        "人物重視",
        "人物本位",
        "人間性",
        "人物を見",
        "ポテンシャル重視",
    ]
    .iter()
    .any(|w| line.contains(w))
    {
        return Some(CHARACTER);
    }
    let quoted = Regex::new(r"[「『][^」』]{2,30}[」』]").expect("正規表現");
    let latin = Regex::new(r"[A-Za-zＡ-Ｚａ-ｚ]{4,}").expect("正規表現");
    // よくある道具の名前 (Excel など) は止めない (12-23 4 回目 3-2)
    const TOOLS: &[&str] = &[
        "excel",
        "word",
        "powerpoint",
        "office",
        "outlook",
        "windows",
        "autocad",
        "google",
        "zoom",
        "teams",
        "slack",
    ];
    let has_brand_like = latin
        .find_iter(line)
        .any(|m| !TOOLS.contains(&m.as_str().to_lowercase().as_str()));
    if quoted.is_match(line) || has_brand_like {
        return Some(BRAND);
    }
    None
}

/// 本文 (キャッチ・職種名・仕事内容・節) に年齢の数字を書いていないか (12-23 再レビュー 1-4)。
pub fn age_in_public_text_issues(public_text: &str) -> Vec<String> {
    without_placeholders(public_text)
        .split(['\n', '。'])
        .filter(|sentence| has_age_number(sentence))
        .map(|sentence| {
            format!(
                "本文に年齢の数字があります (「{}」)。年齢の条件は本文に書かず、外してください (掲載前に確かめることに回します)。",
                sentence.trim().chars().take(60).collect::<String>()
            )
        })
        .collect()
}

/// 欄の見出しだけの行 (「社会保険」「職場環境」など)。欄の中身を読むときの終わりの目印。
const SECTION_HEADERS: &[&str] = &[
    "応募資格",
    "求めている人材",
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
    // 同じ欄の続きの行 (「固定残業代」の次の行に「あり」「月30時間分…」と書く形) は、空行・別の項目
    // (「〜：」の行)・欄の見出しの前までを最大 3 行だけ読む (12-23 再レビュー 1-6)。
    let (fixed_overtime, fixed_overtime_note) = {
        let found = Regex::new(
            r"(?:固定残業代?|みなし残業(?:代|手当)?)[ \t　]*[:：]?[ \t　]*([^\n]{0,80})",
        )
        .ok()
        .and_then(|re| {
            re.captures(&norm).map(|c| {
                let end = c.get(0).map(|m| m.end()).unwrap_or(0);
                let mut parts: Vec<String> = Vec::new();
                let first = c.get(1).map(|m| m.as_str().trim()).unwrap_or("");
                if !first.is_empty() {
                    parts.push(first.to_string());
                }
                for line in norm[end..].lines().skip(1).take(3) {
                    let line = line.trim();
                    if line.is_empty()
                        || line.contains('：')
                        || line.contains(':')
                        || SECTION_HEADERS.contains(&line)
                    {
                        break;
                    }
                    parts.push(line.to_string());
                }
                parts.join(" ")
            })
        });
        match found {
            None => (None, None),
            Some(value)
                if value.starts_with("なし")
                    || value.starts_with("無し")
                    || value.starts_with("無") =>
            {
                (Some("なし".to_string()), None)
            }
            Some(value) => {
                let has_amount = value.contains('円');
                let has_hours = value.contains("時間");
                let has_excess = ["超過", "超え", "別途", "追加"]
                    .iter()
                    .any(|w| value.contains(w));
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
    // 勤務先が入社後に決まる・ほかの事業所がある書き方も、就業場所の変更の範囲として拾う
    // (12-23 再レビュー 1-3: 「ほかの事業所あり・勤務先は入社後に決める」を「記載なし」としていた)。
    let other_sites: Vec<String> = [
        r"((?:ほか|他)[、,]?[^\n。]{0,40}(?:工場|事業所|拠点|営業所|店舗|センター)[^\n。]{0,10}(?:あり|あります|有))",
        r"(勤務(?:工場|先|地|事業所|店舗|場所)は?[^\n。]{0,10}入社後[^\n。]{0,8}決定[^\n。]{0,10})",
        // 「配属先は本人の希望と適性により決定します（県内3拠点）」(12-23 3 回目 2-4)
        r"(配属(?:先|工場|部署|事業所)?は?[^\n。]{0,30}決定[^\n。]{0,20})",
    ]
    .iter()
    .filter_map(|re| first_capture(re, &text, 1))
    .map(|line| line.trim().to_string())
    .collect();
    let transfer = match (transfer, other_sites.is_empty()) {
        (t, true) => t,
        (Some(t), false) => Some(format!("{t}\n{}", other_sites.join("\n"))),
        (None, false) => Some(other_sites.join("\n")),
    };
    // 休憩時間 (12-23 再レビュー 1-5)。「休憩時間」の行を先に、なければ時間の書いてある「休憩」の行
    let break_time = first_capture(r"(?m)^([^\n]*休憩時間[^\n]*\d[^\n]*)$", &norm, 1)
        .or_else(|| {
            first_capture(
                r"([^\n]{0,10}休憩[^\n]{0,20}\d+\s*(?:分|時間)[^\n]{0,20})",
                &norm,
                1,
            )
        })
        .map(|line| line.trim().to_string());
    // 変形労働時間制 (12-23 再レビュー 1-5)。元の求人に無いときは、固定時間制・シフト制と書いて
    // あれば知らせず、無ければ「使っているか確かめる」と知らせる (12-23 3 回目 2-5)。
    let variable_hours = first_capture(
        r"((?:\d+\s*(?:ヶ月|か月|カ月|年|週間)単位の)?変形労働時間制[^\n。]{0,30})",
        &norm,
        1,
    )
    .map(|line| line.trim().to_string());
    let variable_hours_note = (variable_hours.is_none()
        && !["固定時間制", "シフト制"].iter().any(|w| norm.contains(w)))
    .then(|| {
        "変形労働時間制を使っているかは元の求人に書いていません。使っているか顧客に確かめてください (使っていれば、単位と内容を記載します)。"
            .to_string()
    });
    // 勤務時間 (就業時間)。時刻の範囲の書いてある行を 3 行まで (12-23 3 回目 2-5: 抜けても知らせが無かった)
    let working_hours = Regex::new(
        r"(?m)^[^\n]*\d{1,2}\s*[:：時]\s*\d{0,2}\s*(?:分)?\s*[〜～~\-－ー]\s*(?:翌\s*)?\d{1,2}\s*[:：時][^\n]*$",
    )
    .ok()
    .map(|re| {
        re.find_iter(&norm)
            .map(|m| m.as_str().trim().to_string())
            .filter(|line| !line.contains("休憩") && line.chars().count() <= 80)
            .take(3)
            .collect::<Vec<_>>()
    })
    .filter(|lines| !lines.is_empty())
    .map(|lines| lines.join("\n"));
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
    // 掲載前に確かめることに回す (12-23 手元: 資格の祝い金の行が募集要項に入った)。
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
    // 休日の例外 (「※月1回の土曜出勤あり」「祝日は出勤の週あり」など)。有給の「出勤率」は拾わない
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
        RequiredTerm {
            label: "勤務時間",
            value: working_hours,
            note: None,
        },
        RequiredTerm {
            label: "休憩時間",
            value: break_time,
            note: None,
        },
        RequiredTerm {
            label: "変形労働時間制",
            value: variable_hours,
            note: variable_hours_note,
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
            withhold_age_lines(&mut term);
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
- 元の求人に残業代 (時間外手当) の支給があり、本文に「固定残業代なし」と書くときは、同じ所に元の求人の書き方のまま (「残業代支給」など) 書く。「別途」「全額」などを足して言い換えない。元の求人に無いときは書かない (募集要項には元の書き方で出る)。\n\
- 本文の勤務地は、勤務地の住所の 1 か所として書く。元の求人に勤務先が入社後に決まる・ほかの事業所があると書いてあっても、「入社後決定」「いずれかに配属」とは書かず、ほかの事業所も書かない (募集要項の変更の範囲に出し、勤務先の決め方は顧客に確かめる)。\n\
- 「祝い金」の語は、元の求人にあっても (資格取得時の祝い金など) 本文・見出し・キャッチに書かない (媒体の禁止表現)。その制度は interview_items に「祝い金の制度を載せる言い方を顧客と決める」として回す。\n\
- 年齢の数字 (応募の年齢の条件・年齢による昇給の条件・平均年齢など) は、元の求人にあっても本文・見出し・キャッチに書かない。人が確かめてから載せるので、画面が掲載前に確かめることに回す。\n\
- キャッチコピー案は案ごとに別の訴求にする (案1 は給与、案2 は休日、案3 は仕事内容 のように)。同じ言葉 (土日休み など) を 2 つの案に入れない。1 つの案の中でも同じ言葉をくり返さない。\n\
- キャッチコピーは、元の求人にある事実だけで、仕事の中身 (何を扱い、何をする仕事か) と働く人の得 (給与・休日・未経験から始められる・資格が取れるなど) が一緒に伝わる一文にする。例の形: 「未経験から〇〇の加工へ。月給〇万円以上」。条件だけを並べた形・項目名 (固定残業代・試用期間など)・「：」で値を並べる形にしない。元の求人に無い言葉 (高収入・安定など) を足さない。\n",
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
/// 入社時の勤務先が決まっていないと読める元の求人の書き方 (「勤務工場は入社後決定」「配属先は…決定」
/// 「いずれかに配属」)。あれば、掲載前に確かめる欄の先頭で止め、勤務先を 1 つに決められるか顧客に聞く
/// (12-23 3 回目 5 章。暫定の決め)。
pub fn workplace_undecided_phrase(source: &str) -> Option<String> {
    use unicode_normalization::UnicodeNormalization;
    let norm: String = source.nfkc().collect();
    // 勤務する場所を指す語と、決まっていない言い方の両方がある文だけ (12-23 4 回目 3-3)。
    // 工程・勤務の形・部署の「いずれか」(「下記のいずれかに配属」「日勤・夜勤のいずれか」「配属部署は研修後」) は止めない。
    let place = Regex::new(
        r"勤務(?:する|される)?(?:地|先|場所|工場|事業所|店舗|拠点)|配属(?:先|工場|事業所|拠点|店舗)|就業場所|(?:本社|支店|支社|営業所|事業所|工場|店舗|拠点)(?:または|又は|か|・|、)[^\n。]{0,10}(?:本社|支店|支社|営業所|事業所|工場|店舗|拠点)",
    )
    .expect("正規表現");
    let undecided = Regex::new(
        r"いずれか|どちらか|入社後[^\n。]{0,8}決|決定(?:します|いたします|致します)?|決め(?:ます|させて)|相談(?:の上|のうえ|して)|未定|適性(?:に|を)",
    )
    .expect("正規表現");
    norm.split(['\n', '。'])
        .map(str::trim)
        .filter(|sentence| !sentence.is_empty())
        .find(|sentence| {
            place.is_match(sentence)
                && undecided.is_match(sentence)
                && !sentence.contains("配属部署")
        })
        .map(|sentence| sentence.chars().take(60).collect())
}

/// 勤務先を決めてもらう知らせ (掲載前に確かめることの先頭に出す)。
pub fn workplace_decision_notice(phrase: &str) -> String {
    format!(
        "【止めています】元の求人に「{phrase}」とあり、入社時の勤務先が決まっていません。1 つの求人に複数の勤務地は載せられないので、入社時の勤務先を 1 つに決められるか顧客に聞いてください。決められるときは工場 (事業所) ごとに求人を分け、勤務地はその住所だけにし、ほかの事業所は「就業場所の変更の範囲」に書きます (例: 変更の範囲: 会社の定める事業所 (〇〇工場・△△工場))。決められないときは、この媒体には 1 件として載せられません。"
    )
}

/// 本文が勤務先を決まっていない書き方 (「入社後決定」「いずれかに配属」) で書いていないか
/// (12-23 3 回目 5 章: 本文は勤務地を 1 か所として書き、ほかの事業所は変更の範囲に出す)。
/// 「入社後」「他の」の語があるだけでは決まっていない書き方とみなさない。
pub fn workplace_scope_issues(public_text: &str, _terms: &[RequiredTerm]) -> Vec<String> {
    let text = without_placeholders(public_text);
    match workplace_undecided_phrase(&text) {
        Some(phrase) => vec![format!(
            "本文に勤務先が決まっていない書き方 (「{}」) があります。勤務地は勤務地の住所の 1 か所として書き、ほかの事業所は書かないでください (募集要項の変更の範囲に出ます)。",
            phrase.chars().take(40).collect::<String>()
        )],
        None => Vec::new(),
    }
}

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
        // 記載の状態を述べる文は作成者向け (12-23 再レビュー 1-7)
        "の記載があります",
        "両方の記載",
        "記載が分かれ",
        "求人票の記載",
        "記載と異な",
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
const OPTIONAL_TERMS: &[&str] = &[
    "定年",
    "待遇",
    "休日の例外",
    "時間外の賃金",
    // 固定時間制・シフト制と書いてあれば知らせない (知らせるときは note が付く)
    "変形労働時間制",
];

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

/// 会社が費用を持つことを言う語 (「自己負担」「一部負担」は含めない)。
const COMPANY_PAYS: &[&str] = &[
    "会社負担",
    "会社が負担",
    "会社で負担",
    "会社が全額",
    "会社費用",
    "全額",
    "無料",
    "費用負担なし",
    "自己負担なし",
    "自己負担ゼロ",
    "負担なし",
];

/// 元の項目に付いた条件 (期間・上限・対象など)。案の文に同じ語が無ければ、条件が落ちたとみなす。
const COST_CONDITIONS: &[&str] = &[
    "期間",
    "ヶ月",
    "か月",
    "カ月",
    "ケ月",
    "上限",
    "まで",
    "一部",
    "規定",
    "条件",
    "対象",
    "一定",
    "入社後",
    "以内",
    "以上",
    "年目",
    "勤続",
    // 12-23 3 回目 2-2
    "のみ",
    "だけ",
    "限る",
    "限り",
    "指定",
    "除",
];

/// 費用の負担を言う文が、元の求人で確かめられるか (12-23 再レビュー 1-2)。
/// 文を「、」で区切った 1 つずつについて、言っている費用 (COST_SUBJECTS) のそれぞれを、元の求人の
/// 同じ費用の項目 (行・文・「、」「／」の区切り) で確かめる。次がそろうときだけ通す:
/// - 元の項目に会社が持つことを言う語がある。「自己負担」(なし・ゼロを除く)・「一部」があれば通さない
/// - 案が「全額」「無料」と言うなら、元の項目にも同じ語 (または負担なし) がある
/// - 元の項目の条件 (期間・上限・対象など) が案の文にもある
/// - 元の項目が別の費用も言っていない (どの費用の負担か決まらないものは通さない)
pub fn cost_sentence_supported(sentence: &str, source: &str) -> bool {
    // 条件の付く行 (次の行の「※」など) は条件ごと 1 つの項目にする (12-23 3 回目 2-2)
    let owned: Vec<String> = crate::job_gen::claim_audit::source_units(source)
        .into_iter()
        .flat_map(|unit| {
            if unit.conditional {
                vec![unit.whole]
            } else {
                unit.parts
                    .iter()
                    .flat_map(|p| p.split(['、', '，']))
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect()
            }
        })
        .collect();
    let source_items: Vec<&str> = owned.iter().map(String::as_str).collect();
    let mut checked_any = false;
    for clause in sentence.split(['、', '，', ',']) {
        if !COST_WORDS
            .iter()
            .chain(COMPANY_PAYS)
            .any(|w| clause.contains(w))
        {
            continue;
        }
        let subjects: Vec<&str> = COST_SUBJECTS
            .iter()
            .copied()
            .filter(|subject| clause.contains(subject))
            .collect();
        if subjects.is_empty() {
            return false;
        }
        for subject in &subjects {
            let supported = source_items.iter().any(|item| {
                item.contains(subject)
                    && !COST_SUBJECTS
                        .iter()
                        .any(|other| item.contains(other) && !clause.contains(other))
                    && cost_item_matches(clause, item)
            });
            if !supported {
                return false;
            }
        }
        checked_any = true;
    }
    checked_any
}

/// 元の項目 1 つが、案の文の 1 区切りと同じ負担・同じ条件か。
fn cost_item_matches(clause: &str, item: &str) -> bool {
    let self_pays = item.contains("自己負担")
        && !item.contains("自己負担なし")
        && !item.contains("自己負担ゼロ");
    if self_pays || item.contains("一部") || !COMPANY_PAYS.iter().any(|w| item.contains(w)) {
        return false;
    }
    let free_in_item = |words: &[&str]| words.iter().any(|w| item.contains(w));
    if clause.contains("全額") && !free_in_item(&["全額", "無料", "負担なし"]) {
        return false;
    }
    if clause.contains("無料") && !free_in_item(&["無料", "負担なし", "全額"]) {
        return false;
    }
    COST_CONDITIONS
        .iter()
        .all(|condition| !item.contains(condition) || clause.contains(condition))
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
    // 元の求人にある費用負担の事実は弱めずに書く (12-23 審査 2 回目: 元の求人に会社負担の資格取得支援が書いてあるのに、
    // 本文が「費用の扱いは選考時にご確認ください」に弱まった)。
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
        // 重なりを止めるのは条件の言葉 (給与・休日など) だけ。仕事の中身は各案に入れてよい
        // (12-23: キャッチは仕事の中身と得を一緒に書く)
        .filter(|t| {
            t.chars()
                .any(|c| c.is_ascii_digit() || ('０'..='９').contains(&c))
                || [
                    "休み", "休日", "月給", "時給", "年収", "賞与", "残業", "週休", "手当", "連休",
                ]
                .iter()
                .any(|w| t.contains(w))
        })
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

/// 求人票案の指示に渡す、元の求人の強みの一覧 (12-23 3 回目 4 章: メンター制度・面談などが本文から
/// 消えた)。年齢の行・他社名や人柄の行は渡さない。
pub fn strengths_prompt_block(source: &str) -> String {
    let strengths: Vec<String> = unused_source_strengths(source, "")
        .into_iter()
        .filter(|s| !has_age_number(s) && fixed_withhold_reason(s).is_none())
        .take(20)
        .collect();
    if strengths.is_empty() {
        return String::new();
    }
    format!(
        "\n\n## 元の求人の強み (本文に入れる)\n次の強みは、仕事内容か節のどこかに必ず入れる。言い方は元の求人の文のまま使い、数字・条件を足したり削ったりしない。\n{}\n",
        strengths
            .iter()
            .map(|s| format!("- {s}"))
            .collect::<Vec<_>>()
            .join("\n")
    )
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

/// キャッチコピーが条件の並びだけになっていないか (12-23 ユーザー: 「月給 30万円 以上。固定残業代：なし」
/// では目を引かない)。項目名と値を「：」で並べた形・固定残業代などの項目名・条件だけの区切りは止める。
pub fn catch_condition_list_issues(catches: &[String]) -> Vec<String> {
    const LABELS: &[&str] = &["固定残業代", "試用期間", "雇用形態", "受動喫煙", "社会保険"];
    let is_condition = |part: &str| {
        // 「〇〇を」「〇〇へ」「〇〇の仕事」は仕事の中身を言っているので条件だけとみなさない
        if ["を", "へ", "の仕事", "する"]
            .iter()
            .any(|w| part.contains(w))
        {
            return false;
        }
        let has_digit = part
            .chars()
            .any(|c| c.is_ascii_digit() || ('０'..='９').contains(&c));
        has_digit
            || [
                "休み",
                "休日",
                "月給",
                "時給",
                "年収",
                "賞与",
                "残業",
                "週休",
                "正社員",
                "手当",
            ]
            .iter()
            .any(|w| part.contains(w))
    };
    let mut issues = Vec::new();
    for (index, catch) in catches.iter().enumerate() {
        let label = LABELS.iter().find(|l| catch.contains(*l));
        let colon = catch.contains('：') || catch.contains(':');
        let parts: Vec<&str> = catch
            .split(['。', '・', '、', '／', '/', '｜', '|', ' ', '　', '！', '!'])
            .map(str::trim)
            .filter(|p| p.chars().count() >= 2)
            .collect();
        let only_conditions = !parts.is_empty() && parts.iter().all(|p| is_condition(p));
        if label.is_some() || colon || only_conditions {
            issues.push(format!(
                "キャッチコピー案{}「{}」が条件の並びだけです。元の求人にある事実だけで、仕事の中身 (何を扱い、何をする仕事か) と働く人の得 (給与・休日・未経験から始められるなど) が一緒に伝わる一文にしてください。項目名 (固定残業代など) や「：」で値を並べる形にしないでください。",
                index + 1,
                catch.chars().take(40).collect::<String>()
            ));
        }
    }
    issues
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
    // 本文が「固定残業代」に触れたときだけ見る (「なし」だけでは時間外の賃金が出るかが伝わらない)。
    // 触れていなければ、募集要項の「時間外の賃金」の行 (元の書き方) で足りる (12-23: 書かせた言い換えが
    // 点検で出典なしになり、外すと止まっていた)。
    if !without_placeholders(public_text).contains("固定残業代") {
        return Vec::new();
    }
    let text = without_placeholders(public_text).replace("固定残業代", "");
    if ["残業代", "時間外", "割増", "残業手当"]
        .iter()
        .any(|w| text.contains(w))
    {
        return Vec::new();
    }
    vec![format!(
        "元の求人に「{pay}」とあります。「固定残業代なし」と書くなら、同じ所に元の求人の書き方のまま「{pay}」と書いてください (言い換えない)。"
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
        let source = "勤務地 〒100-0001 東京都 千代田区 千代田 仕事内容\n基本給：月給 24万円 〜  固定残業代：なし  【一律手当】\n試用期間 試用期間なし 待遇\n※年間休日118日 ※長期休暇\n勤務地所在地 100-0001 東京都千代田区千代田9-9-9 勤務地備考\n・定年65歳(継続雇用あり)";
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
        let src = "会社負担で資格の取得を応援！";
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
        // 元の文に「全額」が無いので、全額負担の言い切りは止める (12-23 再レビュー 1-2)
        assert!(!unsupported_cost_claim_issues(
            "資格取得の費用は会社が全額負担します。",
            src,
            &none
        )
        .is_empty());
        // 資格取得以外の「無料」は対象にしない
        assert!(unsupported_cost_claim_issues(
            "資格取得支援制度があります。",
            "無料の給茶機あり",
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
        let src = "【福利厚生】\n・制服・作業靴を貸与\n・社員食堂の利用可(1食200円)\n・未経験歓迎！\n資格手当として介護福祉士は月1万円を支給";
        let unused = unused_source_strengths(src, "制服や作業靴を貸与します。");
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
    const FICTIONAL_SOURCE: &str = "仕事内容\n部品の検査をします。\n\n求めている人材\n■必須要件\n・普通自動車免許をお持ちの方\n・学歴不問\n\n勤務時間詳細\n8:00～17:00\n休憩時間：60分\n1年単位の変形労働時間制\n\n休日休暇\n週休2日制（土日休み）\n※月1回の土曜出勤あり\n年間休日 115日\n\n勤務地所在地\n100-0001 東京都千代田区千代田9-9-9\n\n給与詳細\n月給 25万円 〜\n固定残業代：なし\n\n試用期間\n試用期間あり\n試用・研修期間：3ヶ月\n試用・研修期間の条件：本採用と同じ\n待遇・福利厚生\n\n【福利厚生】\n・昇給年1回\n・賞与年2回\n・交通費支給(規定有)\n・残業代支給\n・作業服支給\n・退職金制度有\n\n社会保険\n雇用保険\n職場環境\n屋内禁煙\n転勤なし\n再雇用制度／65歳定年後70歳まで\n";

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
        assert!(value("定年").contains("65歳"));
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
        assert!(value("休日の例外").contains("土曜出勤"));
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
        assert!(overtime_pay_issues("固定残業代はありません。残業代支給。", &terms).is_empty());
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
            "手当込みでしっかり稼げる！".into(),
            "慶弔見舞金制度".into(),
        ]);
        assert_eq!(
            out,
            vec!["賞与年2回", "交通費支給(規定有)", "慶弔見舞金制度"]
        );
    }

    /// 12-23 再レビュー 1-2 の 5 組 (例の文は架空)。費用それぞれを、元の同じ項目の同じ負担・同じ条件で確かめる。
    /// 12-23 3 回目 2-2 の組 (例は作り物)。別の行の条件・「のみ」を落とした費用の文は通さない。
    /// 前回から正しく止まっていた 5 組も止まったまま。
    #[test]
    fn third_review_cost_examples_are_stopped() {
        let pairs = [
            ("寮費は無料です", "寮費無料\n※入社後3ヶ月間"),
            (
                "資格取得費用は会社が全額負担します",
                "資格の受験費用を会社が負担（全額）\n※会社指定の資格に限る",
            ),
            (
                "資格の取得費用は会社が負担",
                "資格取得支援制度あり（受験料のみ会社負担）",
            ),
            ("交通費は全額支給", "交通費全額支給（上限月3万円）"),
            ("交通費全額支給", "交通費支給（月3万円まで全額）"),
            ("制服は無料で貸与", "制服貸与（クリーニング代は自己負担）"),
            ("昼食は無料です", "社員食堂あり（1食200円）"),
            ("社宅は家賃無料", "社宅あり（家賃の半額を会社負担）"),
        ];
        for (claim, source) in pairs {
            assert!(
                !cost_sentence_supported(claim, source),
                "通ってしまった: {claim} / {source}"
            );
        }
    }

    #[test]
    fn rereview_cost_examples_are_stopped() {
        let pairs = [
            (
                "資格取得費用は会社負担、寮費も無料です",
                "資格取得費用は会社負担",
            ),
            ("交通費は全額会社負担", "交通費は一部会社負担"),
            ("寮費無料", "寮費無料（入社後3ヶ月間）"),
            (
                "安全靴は会社負担",
                "制服は貸与、安全靴は自己負担、資格取得費用は会社負担",
            ),
            ("研修費用は会社負担", "研修期間中の交通費は会社負担"),
        ];
        for (claim, source) in pairs {
            assert!(
                !cost_sentence_supported(claim, source),
                "通ってしまった: {claim} / {source}"
            );
        }
        // 同じ項目の同じ負担なら、言い方が違っても通す
        assert!(cost_sentence_supported(
            "資格取得費用は会社負担です",
            "資格取得費用は会社負担"
        ));
        assert!(cost_sentence_supported(
            "資格の取得費用は会社が全額負担します",
            "資格の受験費用を会社が負担（全額）"
        ));
        assert!(cost_sentence_supported(
            "駐車場は無料で使えます",
            "無料駐車場あり"
        ));
        assert!(cost_sentence_supported(
            "入社後3ヶ月間は寮費無料です",
            "寮費無料（入社後3ヶ月間）"
        ));
    }

    #[test]
    fn cost_claim_needs_the_same_subject_in_source() {
        let none: Vec<String> = Vec::new();
        // 元の求人の資格の行・駐車場の行では、寮費・交通費の言い切りは通らない
        let src = "資格の受験費用を会社が負担（全額）\n無料駐車場あり\n寮費2万円";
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
        let src = "待遇・福利厚生\n・賞与年2回\n・資格に合格したら祝い金を支給\n\n";
        let terms = extract_required_terms(src);
        let t = terms.iter().find(|t| t.label == "待遇").unwrap();
        assert_eq!(t.value.as_deref(), Some("・賞与年2回"));
        assert!(!t.value.as_deref().unwrap_or("").contains("祝い金"));
        assert!(confirm_notices("", &terms)
            .iter()
            .any(|n| n.contains("祝い金")));
    }

    /// 年齢の数字がある行は、応募資格・待遇・照合済みの事実のどれからも写さず、元の文と理由を
    /// 掲載前に確かめることに出す。本文に年齢の数字があれば止める (12-23 再レビュー 1-4)。
    #[test]
    fn age_lines_are_withheld_everywhere() {
        let src = "求めている人材\n■必須要件\n・18歳以上（労働基準法による）\n・学歴不問\n\n待遇・福利厚生\n・賞与年2回\n・５５歳で昇給停止\n\n";
        let terms = extract_required_terms(src);
        let get = |label: &str| terms.iter().find(|t| t.label == label).unwrap();
        assert_eq!(get("応募資格").value.as_deref(), Some("学歴不問"));
        assert_eq!(get("待遇").value.as_deref(), Some("・賞与年2回"));
        let notices = confirm_notices("", &terms);
        assert!(notices
            .iter()
            .any(|n| n.contains("18歳以上") && n.contains("例外事由")));
        assert!(notices.iter().any(|n| n.contains("５５歳で昇給停止")));
        let facts = vec![json!({"dimension": "必須資格", "value": "20歳以上\n普通自動車免許"})];
        let withheld = withheld_fact_lines(&facts);
        assert_eq!(withheld.len(), 1);
        assert_eq!(withheld[0].0, "20歳以上");
        assert!(!age_in_public_text_issues("18歳以上の方が応募できます。").is_empty());
        assert!(age_in_public_text_issues("学歴は問いません。").is_empty());
    }

    /// レビュー基準の確認で指摘された字句を含む待遇・応募資格の行は、募集要項から外して確認の欄へ回す。
    /// 給与など他の事項は外さない。
    #[test]
    fn reviewed_lines_are_withheld_from_benefits_only() {
        let src = "待遇・福利厚生\n・賞与年2回\n・架空ネット社の動画見放題プラン対象\n\n";
        let mut terms = extract_required_terms(src);
        let findings = json!([
            {"location": "待遇欄：「架空ネット社の動画見放題」", "issue": "", "risk": "", "fix": ""},
            {"location": "給与欄：「月給 20万円 〜」", "issue": "", "risk": "", "fix": ""}
        ]);
        let facts = vec![
            json!({"dimension": "給与・賃金", "value": "月給 20万円 〜"}),
            json!({"dimension": "必須資格", "value": "お人柄を重視します"}),
        ];
        let mut quotes = review_quotes(&findings);
        quotes.push("お人柄を重視".to_string());
        let withheld = withhold_reviewed_lines(&mut terms, &facts, &quotes);
        let benefits = terms.iter().find(|t| t.label == "待遇").unwrap();
        assert_eq!(benefits.value.as_deref(), Some("・賞与年2回"));
        assert!(confirm_notices("", &terms)
            .iter()
            .any(|n| n.contains("架空ネット社")));
        assert_eq!(withheld.len(), 1);
        assert_eq!(withheld[0].0, "お人柄を重視します");
    }

    /// 12-23 再レビュー 1-6 の 2 つの例 (架空)。固定残業代の続きの行は同じ欄の中だけ読む。
    #[test]
    fn fixed_overtime_on_following_lines() {
        let value = |src: &str| {
            extract_required_terms(src)
                .into_iter()
                .find(|t| t.label == "固定残業代")
                .unwrap()
        };
        let split = value("固定残業代\nあり\n月30時間分 45,000円 超過分別途支給\n");
        assert!(split.value.as_deref().unwrap_or("").contains("45,000円"));
        assert!(split.value.as_deref().unwrap_or("").contains("超過分"));
        let unrelated = value("固定残業代：あり\n時間外手当：別途支給\n通勤手当：上限2万円\n");
        assert!(unrelated.value.is_none());
        assert!(unrelated.note.is_some());
    }

    /// 勤務先が入社後に決まる・ほかの事業所がある書き方は就業場所の変更の範囲として拾う。入社時の勤務先が
    /// 決まっていない書き方は、掲載前に確かめる欄で止める (12-23 3 回目 5 章)。本文が決まっていない書き方を
    /// すれば止め、「入社後」「他の」の語があるだけでは止めない・通さない (2-4)。
    /// 休憩・変形労働時間制・勤務時間も必須の記載事項 (1-5・2-5)。例は作り物。
    #[test]
    fn workplace_scope_break_and_variable_hours() {
        let src = "勤務地\n架空工場\n※ほか、北工場・南工場あります。\n※配属工場は入社後に決定します\n勤務時間\n8:00〜17:00\n休憩時間：60分\n1ヶ月単位の変形労働時間制\n";
        let terms = extract_required_terms(src);
        let get = |label: &str| terms.iter().find(|t| t.label == label).unwrap();
        let scope = get("転勤・配置転換の範囲")
            .value
            .clone()
            .unwrap_or_default();
        assert!(scope.contains("入社後に決定") && scope.contains("北工場"));
        assert!(workplace_undecided_phrase(src).is_some());
        assert!(workplace_decision_notice("配属工場は入社後に決定します")
            .contains("1 つに決められるか"));
        // 本文は 1 か所として書けば通り、決まっていない書き方なら止まる
        assert!(workplace_scope_issues("架空工場で部品を検査します。", &terms).is_empty());
        assert!(workplace_scope_issues(
            "架空工場で働きます。他の社員がサポートします。入社後は研修があります。",
            &terms
        )
        .is_empty());
        assert!(!workplace_scope_issues("勤務する工場は入社後に決定します。", &terms).is_empty());
        assert!(!workplace_scope_issues("配属先は適性により決定します。", &terms).is_empty());
        // 4 回目の確認の表: 工程・勤務の形・部署の「いずれか」は止めず、勤務地の「いずれか」「相談のうえ」は止める
        for stop in [
            "※勤務工場は入社後決定いたします",
            "配属先は本人の希望と適性により決定します（県内3拠点）",
            "勤務地は本社または支店のいずれか",
            "勤務先は面接時に相談のうえ決めます",
        ] {
            assert!(
                workplace_undecided_phrase(stop).is_some(),
                "止まらない: {stop}"
            );
        }
        for keep in [
            "配属はあなたの適性を見て、下記のいずれかに決定します。\n①矯正\n②検査",
            "日勤・夜勤のいずれかに勤務",
            "配属部署は研修後に決めます",
        ] {
            assert!(
                workplace_undecided_phrase(keep).is_none(),
                "止めすぎ: {keep}"
            );
        }
        // 「配属先は…決定（県内3拠点）」も変更の範囲として拾う
        let pref =
            extract_required_terms("配属先は本人の希望と適性により決定します（県内3拠点）\n");
        assert!(pref
            .iter()
            .find(|t| t.label == "転勤・配置転換の範囲")
            .and_then(|t| t.value.as_deref())
            .unwrap_or("")
            .contains("県内3拠点"));
        assert_eq!(get("休憩時間").value.as_deref(), Some("休憩時間:60分"));
        assert!(get("勤務時間")
            .value
            .as_deref()
            .unwrap_or("")
            .contains("8:00〜17:00"));
        assert!(get("変形労働時間制")
            .value
            .as_deref()
            .unwrap_or("")
            .contains("1ヶ月単位"));
        // 勤務時間・休憩が無ければ必ず知らせる。変形労働時間制は「使っているか確かめる」
        let none = extract_required_terms("仕事内容\n部品の検査\n");
        let notices = confirm_notices("", &none);
        assert!(notices.iter().any(|n| n.contains("勤務時間")));
        assert!(notices.iter().any(|n| n.contains("休憩時間")));
        assert!(notices
            .iter()
            .any(|n| n.contains("変形労働時間制を使っているか")));
        // 固定時間制・シフト制と書いてあれば変形労働時間制は知らせない
        for src in [
            "勤務時間\n固定時間制 8:00〜17:00\n",
            "シフト制（実働8時間）\n",
        ] {
            let notices = confirm_notices("", &extract_required_terms(src));
            assert!(
                !notices.iter().any(|n| n.contains("変形労働時間制")),
                "{notices:?}"
            );
        }
    }

    /// 年齢は「才」・漢数字・「40代」「20代が活躍中」も拾う。募集要項に写すどの欄でも外す (12-23 3 回目 2-4)。
    #[test]
    fn third_review_age_forms_are_withheld() {
        for line in [
            "35才以下",
            "三十五歳以下",
            "40代まで",
            "20代が活躍中",
            "十代",
        ] {
            assert!(has_age_number(line), "拾えない: {line}");
            assert!(
                !age_in_public_text_issues(line).is_empty(),
                "本文で止まらない: {line}"
            );
        }
        for line in ["3代目の社長", "年間休日120日", "交通費支給"] {
            assert!(!has_age_number(line), "年齢でないのに拾った: {line}");
        }
        let facts = vec![json!({"dimension": "給与・賃金", "value": "月給25万円\n40代まで"})];
        assert_eq!(withheld_fact_lines(&facts).len(), 1);
    }

    /// 他社名・ブランド名・人柄の行は、レビューの指摘が無くても (失敗しても) 確かめる欄へ回す (12-23 3 回目 2-3)。
    #[test]
    fn brand_and_character_lines_are_withheld_without_review() {
        let src = "待遇・福利厚生\n・賞与年2回\n・保養施設（「架空リゾート」の利用可）\n・Videoflix見放題\n\n応募資格\n人物重視の採用です\n普通自動車免許\n\n";
        let mut terms = extract_required_terms(src);
        let facts =
            vec![json!({"dimension": "必須資格", "value": "お人柄を重視します\n普通自動車免許"})];
        let withheld = withhold_reviewed_lines(&mut terms, &facts, &[]);
        let get = |label: &str| terms.iter().find(|t| t.label == label).unwrap();
        assert_eq!(get("待遇").value.as_deref(), Some("・賞与年2回"));
        assert!(!get("応募資格")
            .value
            .as_deref()
            .unwrap_or("")
            .contains("人物重視"));
        let notices = confirm_notices("", &terms);
        assert!(notices.iter().any(|n| n.contains("架空リゾート")));
        assert!(notices.iter().any(|n| n.contains("Videoflix")));
        assert!(notices.iter().any(|n| n.contains("人物重視")));
        assert_eq!(withheld.len(), 1);
        assert_eq!(withheld[0].0, "お人柄を重視します");
    }

    /// 見出し (キャッチ) が条件の並びだけなら止め、仕事の中身と得が一緒なら通す (12-23 ユーザー)。例は作り物。
    #[test]
    fn catch_must_not_be_only_conditions() {
        let bad = [
            "月給 30万円 以上。固定残業代：なし".to_string(),
            "週休2日(土日休み)、年間休日121日".to_string(),
        ];
        assert_eq!(catch_condition_list_issues(&bad).len(), 2);
        let good = [
            "未経験から金属部品の検査へ。月給25万円以上".to_string(),
            "部品の組立を土日休みで".to_string(),
        ];
        assert!(catch_condition_list_issues(&good).is_empty());
        // 仕事の中身の言葉は案どうしで重なってよい
        assert!(catch_overlap_issues(&[
            "金属部品の検査へ。月給25万円以上".to_string(),
            "金属部品の検査を土日休みで".to_string(),
        ])
        .iter()
        .all(|i| !i.contains("金属部品")));
    }

    #[test]
    fn location_rule() {
        let addr = Some("100-0001 東京都千代田区千代田9-9-9");
        assert!(location_issues("千代田区内の事業所で働きます", addr).is_empty());
        assert!(!location_issues("横浜市内の工場もあります", addr).is_empty());
    }
}
