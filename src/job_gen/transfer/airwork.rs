//! AirWork の求人一括作成。項目・コードは公式の一覧（2026-12-22 確認）による。
//! https://faq.rct.airwork.net/hc/ja/articles/26576853914521 と 27509965095321。
//! 各欄の文字数の上限は公開されていない。求人番号は必ず空（新しい求人）で出す。
use super::candidate::Basis;
use super::{
    airwork_guess::{self, gender_line},
    join, limited, number, plain, xlsx, Field, File,
    Kind::*,
    Made, Medium, Must, Need, Row, Source, Where, CELL_MAX, NO_LOT,
};
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

/// 公式の一覧の 270 項目「日本語名(英名)」。この順で書き出す。
const COLUMNS: &str = include_str!("airwork_columns.txt");
/// 職種の一覧「ID<TAB>大区分＞中区分＞小区分」。
const OCCUPATIONS: &str = include_str!("airwork_occupations.tsv");

pub(super) static MEDIUM: Medium = Medium {
    id: "airwork",
    name: "AirWork",
    notes: &[
        "AirWork の「求人一括作成」に入れるファイルです。取り込んだ求人は公開前の状態で入り、公開は AirWork の画面で人が押します。",
        "ファイルは、確認済みにしてから出せます。",
        "会社名は AirWork のアカウントに登録された名前で出ます。",
        "取り込み用のファイルは、表計算ソフトで開いて保存し直さないでください（頭の 0 が落ちることがあります）。",
        "画像はまとめて登録できません。取り込んだあとに AirWork の画面で付けてください。",
        "応募受付と職業紹介の案内の行は写していません。文の途中に残った言葉は「直す」に出します。",
        "各欄の文字数の上限は公開されていないため、確かめていません。",
    ],
    fields,
    rules,
    cross,
    writes,
    guess: airwork_guess::guess,
    same: airwork_guess::same,
    follow: airwork_guess::follow,
    // お客様のアカウントに、お客様の直接の募集として載せる（2026-12-24 オーナー決定）。
    placement: None,
    covers: &[
        "雇用形態", "案件名", "仕事内容", "キャッチコピー", "最寄り駅", "通勤経路", "受動喫煙対策",
        "受動喫煙についての補足情報", "応募資格", "採用予定人数", "勤務時間", "平均稼働時間", "平均稼働日数",
        "試用・研修の有無", "応募方法", "応募後のプロセス", "連絡先メールアドレス", "問い合わせ電話番号", "メリット",
    ],
    other_items: 8,
    account: true,
    files: &[("xlsx", "Excelを出す"), ("txt", "テキスト（タブ区切り）を出す")],
    export,
};

const PAY_FORMS: &[(&str, &str)] = &[
    ("01", "時給"),
    ("02", "日給"),
    ("03", "週給"),
    ("04", "月給"),
    ("05", "年俸"),
    ("06", "業務単位"),
];
const YES_NO: &[(&str, &str)] = &[("0", "なし"), ("1", "あり")];
const RANGE: &[(&str, &str)] = &[
    ("01", "範囲を指定する"),
    ("02", "下限を指定する"),
    ("03", "固定指定する"),
];
const FIXED: &[(&str, &str)] = &[("01", "範囲を指定する"), ("02", "固定指定する")];
const PAID: &[(&str, &str)] = &[
    ("01", "なし"),
    ("02", "あり（給与形態と同じ単位で支給）"),
    ("03", "あり（その他）"),
];
const PREFECTURES: [&str; 47] = [
    "北海道",
    "青森県",
    "岩手県",
    "宮城県",
    "秋田県",
    "山形県",
    "福島県",
    "茨城県",
    "栃木県",
    "群馬県",
    "埼玉県",
    "千葉県",
    "東京都",
    "神奈川県",
    "新潟県",
    "富山県",
    "石川県",
    "福井県",
    "山梨県",
    "長野県",
    "岐阜県",
    "静岡県",
    "愛知県",
    "三重県",
    "滋賀県",
    "京都府",
    "大阪府",
    "兵庫県",
    "奈良県",
    "和歌山県",
    "鳥取県",
    "島根県",
    "岡山県",
    "広島県",
    "山口県",
    "徳島県",
    "香川県",
    "愛媛県",
    "高知県",
    "福岡県",
    "佐賀県",
    "長崎県",
    "熊本県",
    "大分県",
    "宮崎県",
    "鹿児島県",
    "沖縄県",
];
const NOT_IN_SOURCE: &str = "元の求人に項目がありません。選んでください。";
/// 顧客ごとに一度決めれば済むことが多い項目。条件がそろう次の案では、前の案の値が候補に入る。
const ONCE: &str =
    "元の求人に書かれていません。選んで確認した値は、同じアカウントの次の案で候補に入ることがあります。";
const BASIC: &str = "職種と仕事";
const PLACE: &str = "勤務地";
const PEOPLE: &str = "求める人";
const PAY: &str = "給与";
const TIME: &str = "勤務時間と休日";
const CARE: &str = "保険と待遇";
const TRIAL: &str = "試用・研修";
const APPLY: &str = "選考と応募";

fn copy(column: &'static str) -> impl Fn(&Source) -> Made {
    move |s| Made::or_blank(s.get(column), "元の求人に書かれていません。")
}
/// 職種名に使えない記号。
const TITLE_SYMBOLS: &str = "「」＜＞【】『』［］＊*／！＃￥☆★♪●◎□■◇◆○";
/// 職種名。使えない記号は、言葉を変えずに「・」か空白へ置き換えて、元の名前を見せる。
fn title(s: &Source) -> Made {
    let name = s.get("案件名");
    if s.hints.is_none() || !name.contains(|c| TITLE_SYMBOLS.contains(c)) {
        return copy("案件名")(s);
    }
    let text: String = name
        .chars()
        .map(|c| match c {
            '／' | '＊' | '*' => '・',
            c if TITLE_SYMBOLS.contains(c) => ' ',
            c => c,
        })
        .collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return copy("案件名")(s);
    }
    Made::candidate(
        text,
        Basis {
            origin: "元の求人の案件名".into(),
            text: name.into(),
            weak: false,
            ask: "職種名に使えない記号を置き換えています。".into(),
        },
    )
}
fn ask(_: &Source) -> Made {
    Made::blank(ONCE)
}
/// 喫煙所のコード。決まった短い文と全体が一致したときだけ。少しでも違えば空欄にする。
fn smoking(text: &str) -> &'static str {
    match plain(text).as_str() {
        "敷地内禁煙"
        | "敷地内全面禁煙"
        | "敷地内は全面禁煙"
        | "敷地内完全禁煙"
        | "敷地内すべて禁煙"
        | "敷地内全て禁煙"
        | "敷地内禁煙(喫煙所なし)"
        | "敷地内全面禁煙(喫煙所なし)" => "01",
        "屋外に喫煙所あり"
        | "屋外喫煙所あり"
        | "喫煙所あり(屋外)"
        | "屋内禁煙(屋外に喫煙所あり)"
        | "屋内禁煙(屋外喫煙所あり)"
        | "屋内禁煙(喫煙所あり:屋外)"
        | "屋内全面禁煙(屋外に喫煙所あり)"
        | "敷地内禁煙(屋外に喫煙所あり)" => "02",
        "屋内に喫煙所あり"
        | "屋内喫煙所あり"
        | "喫煙所あり(屋内)"
        | "屋内に喫煙室あり"
        | "屋内に喫煙専用室あり"
        | "屋内禁煙(喫煙専用室あり)"
        | "屋内禁煙(喫煙室あり)"
        | "屋内原則禁煙(喫煙専用室あり)" => "03",
        _ => "",
    }
}
/// 喫煙所のある場所だけが書いてある補足（「屋外に喫煙場所あり」など）。全体が一致したときだけ。
fn smoking_place(text: &str) -> &'static str {
    static PLACE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(?:受動喫煙対策:?(?:あり)?[:(]?)?(?:屋内(?:全面|原則)?禁煙|敷地内(?:全面)?禁煙)?\(?",
            r"(屋外|屋内)(?:に|の)?(?:指定)?(?:喫煙(?:専用|指定|可能)?な?(?:所|場所|スペース|室|エリア))",
            r"(?:あり|有り|有|を?設置|完備)\)?\)?$"
        ))
        .expect("regex")
    });
    let text = plain(text);
    match PLACE.captures(&text).map(|c| c[1].to_owned()).as_deref() {
        // 「屋内禁煙（屋内に喫煙室あり）」は 03、「敷地内禁煙」と屋内の喫煙所は食い違うので決めない。
        Some("屋内") if text.contains("敷地内") => "",
        Some("屋内") => "03",
        Some("屋外") => "02",
        _ => "",
    }
}
/// 「対策あり」だけで、どんな対策かが書かれていない補足。
fn smoking_vague(text: &str) -> bool {
    [
        "受動喫煙対策あり",
        "受動喫煙対策:あり",
        "受動喫煙対策:有",
        "受動喫煙対策有",
    ]
    .contains(&plain(text).as_str())
}
/// 喫煙所。2 つの列とほかの項目を合わせて、1 つに決まるときだけ入れる。
/// 「屋内禁煙」だけを、見出しをつけたり繰り返したりして書いてあるか。
fn indoor_only(text: &str) -> bool {
    let mut left = plain(text);
    let had = left.contains("屋内禁煙");
    for w in [
        "屋内禁煙",
        "受動喫煙防止措置",
        "受動喫煙対策",
        "あり",
        "/",
        ":",
        "・",
        "、",
        ",",
    ] {
        left = left.replace(w, "");
    }
    had && left.trim().is_empty()
}
fn smoking_made(s: &Source) -> Made {
    let (measure, note) = (s.get("受動喫煙対策"), s.get("受動喫煙についての補足情報"));
    let elsewhere: Vec<String> = mentions(
        s,
        &["喫煙", "禁煙"],
        &["受動喫煙対策", "受動喫煙についての補足情報"],
    )
    .into_iter()
    .filter_map(|text| {
        // メリットの「禁煙・分煙」は、どちらかを示さない印。
        let lines: Vec<&str> = text
            .split(['\n', ','])
            .filter(|l| ["喫煙", "禁煙"].iter().any(|w| l.contains(w)))
            .filter(|l| plain(l) != "禁煙分煙")
            .collect();
        (!lines.is_empty()).then(|| lines.join("／"))
    })
    .collect();
    let one = |text: &str| match smoking(text) {
        "" => smoking_place(text),
        code => code,
    };
    let note_code = if smoking_vague(note) { "" } else { one(note) };
    let indoor = ["屋内禁煙", "屋内原則禁煙"].contains(&plain(measure).as_str());
    let code = match (one(measure), note_code) {
        (code, "") if note.is_empty() || smoking_vague(note) => code,
        (a, b) if a == b => a,
        // 「屋内禁煙」だけでは喫煙所が分からない。補足に場所があれば、それで決まる。
        ("", "02") if indoor || measure.is_empty() => "02",
        ("", "03") if plain(measure) == "屋内原則禁煙" || measure.is_empty() => "03",
        _ => "",
    };
    let text = join(&[s.smoking_text(), elsewhere.join("／")], "／");
    let agrees = |line: &str| {
        let line = plain(line);
        one(line.rsplit(':').next().unwrap_or(&line)) == code || one(&line) == code
    };
    if !code.is_empty() && elsewhere.iter().flat_map(|e| e.split('／')).all(agrees) {
        Made::new(code)
    } else if text.is_empty() {
        Made::blank(ONCE)
    } else if indoor_only(&text) {
        Made::blank("元の求人は「屋内禁煙」だけで、屋外の喫煙所の有無が書かれていません。敷地のどこでも吸えなければ「なし」、外に喫煙所があれば「屋外」を選んでください。選んで確認した値は、同じアカウント・同じ勤務地の次の案で候補に入ることがあります。")
    } else {
        Made::blank(format!(
            "元の求人は「{text}」です。合うものを選んでください。"
        ))
    }
}
/// 保険や固定残業代と同じ項目に書いてあっても、その条件ではないと言い切れる行か。
/// 別の待遇の名前がある行は、限る言葉もその待遇のもの（「退職金制度（勤続3年以上）」）。
/// 名前が無い行は、条件・例外・人の判断を示す言葉が無いときだけ。それ以外は人に聞く。
fn harmless(line: &str) -> bool {
    const PERSON: &[&str] = &["確認", "判断", "ごと", "対応", "扶養", "国保", "国民"];
    let line = line.nfkc().collect::<String>();
    if named_benefit(&line) {
        // 「※手当と各種制度は…」のように、ほかの待遇もまとめて限る行は人に聞く。
        !(marked(&line)
            && ["上記", "各種", "全て", "すべて", "以上の制度"]
                .iter()
                .any(|w| line.contains(w)))
            || line.contains("上記金額は")
    } else {
        !marked(&line) && !limited(&line) && !PERSON.iter().any(|w| line.contains(w))
    }
}
/// 前の行への注記か。
fn marked(line: &str) -> bool {
    line.trim_start().starts_with(['※', '＊', '*', '(', '（'])
        || ["ただし", "但し", "対象"].iter().any(|w| line.contains(w))
}
/// 保険・固定残業代とは別の待遇や給与の説明の名前があるか。
fn named_benefit(line: &str) -> bool {
    const BENEFITS: &[&str] = &[
        "手当",
        "交通費",
        "賞与",
        "昇給",
        "昇格",
        "年収",
        "月収",
        "給与例",
        "貸与",
        "支給",
        "制服",
        "作業着",
        "駐車場",
        "駐輪場",
        "通勤",
        "寮",
        "社宅",
        "食堂",
        "食事",
        "まかない",
        "弁当",
        "退職金",
        "割引",
        "社割",
        "補助",
        "健康診断",
        "人間ドック",
        "検診",
        "予防接種",
        "ワクチン",
        "資格取得",
        "資格支援",
        "免許",
        "休暇",
        "有給",
        "有休",
        "休業",
        "休日",
        "産休",
        "育休",
        "産前",
        "育児",
        "介護",
        "休憩室",
        "ロッカー",
        "登用",
        "再雇用",
        "定年",
        "研修制度",
        "教育制度",
        "表彰",
        "祝金",
        "祝い金",
        "見舞金",
        "慶弔",
        "年金制度",
        "企業年金",
        "確定拠出",
        "確定給付",
        "財形",
        "持株",
        "福利厚生サービス",
        "社員旅行",
        "懇親会",
        "紹介制度",
        "前払",
        "日払",
        "週払",
        "社内割引",
        "互助会",
        "共済",
        "労働組合",
        "時短勤務",
        "リフレッシュ",
        "ドリンク",
        "ウォーターサーバー",
        "熱中症",
        "駅チカ",
        "服装",
        "髪",
        "上記金額は",
        "経験・能力",
        "経験、能力",
        "前職給与",
        "前職の給与",
        "締め",
        "締日",
        "支払",
        "ベネフィット",
        "保養所",
        "保養施設",
        "リゾート",
        "クラブ活動",
        "イベント",
        "優待",
        "時間休",
        "お祝い",
        "モデル年収",
        "モデル月収",
        "想定年収",
        "給与モデル",
        "インセンティブ",
        "報奨金",
        "表彰",
        "健康経営",
        "メンター",
        "OJT",
        "駐車",
        "転勤",
        "分煙",
        "禁煙",
        "喫煙",
    ];
    let line = line.nfkc().collect::<String>();
    BENEFITS.iter().any(|w| line.contains(w))
}
/// `words` のどれかが出てくる項目の文。`skip` の列は除く。
fn mentions(s: &Source, words: &[&str], skip: &[&str]) -> Vec<String> {
    s.units()
        .into_iter()
        .filter(|(column, text)| !skip.contains(column) && words.iter().any(|w| text.contains(w)))
        .map(|(_, text)| text)
        .collect()
}
/// 条件かもしれず、人に聞く行。「【年収例】」のように別の待遇の見出しの下にある行は、その待遇の説明とみなす。
/// `known` は、別に読み終えている行。
fn unsettled<'a>(
    lines: impl Iterator<Item = &'a str>,
    known: impl Fn(&str) -> bool,
) -> Vec<&'a str> {
    let mut benefit = false;
    let mut out = Vec::new();
    for line in lines.map(str::trim).filter(|l| !plain(l).is_empty()) {
        if titled(line) {
            benefit = harmless(line) && named_benefit(line);
        } else if !(known(line) || heading(line) || harmless(line) || benefit && !marked(line)) {
            out.push(line);
        }
    }
    out
}
/// かっこで囲んだ見出しの行か（中身は問わない）。
fn titled(line: &str) -> bool {
    line.starts_with(['【', '〈', '<', '＜', '《', '［', '[', '≪'])
        && line.ends_with(['】', '〉', '>', '＞', '》', '］', ']', '≫'])
}
/// 加入の話ではなく、仕事や会社の事業として保険に触れている行か（「社会保険の手続き」「損害保険代理業」）。
fn insurance_work(line: &str) -> bool {
    // 「国民健康保険組合」「建設国保」は、会社の健康保険とは別のものに入る話。
    if ["国民健康保険", "国保"].iter().any(|w| line.contains(w)) {
        return false;
    }
    [
        "事務",
        "手続",
        "代理",
        "営業",
        "販売",
        "提案",
        "業務",
        "作成",
        "申請",
        "労務",
        "保険会社",
        "保険商品",
        "組合",
        "保険手当",
        "保険請求",
        "保険調剤",
        "保険診療",
        "自動車保険",
        "損害保険",
        "生命保険",
        "傷害保険",
        "団体保険",
    ]
    .iter()
    .any(|w| line.contains(w))
}
/// 保険の行が言い切っている内容。`Some(0b1111)` は 4 つともある。読み切れない行は None。
fn insurance_line(line: &str) -> Option<u8> {
    let line: String = line.nfkc().filter(|c| !c.is_whitespace()).collect();
    let mut rest = line.trim_end_matches('。');
    // 「社会保険：」「加入保険：」などの見出しと、印の字は中身ではない。
    rest = rest.trim_start_matches(|c: char| (!c.is_alphanumeric() || c == '〇') && c != '(');
    for head in ["加入保険:", "社会保険:", "各種社会保険:", "保険:"] {
        rest = rest.strip_prefix(head).unwrap_or(rest);
    }
    let mut all = false;
    for word in [
        "各種社会保険制度完備",
        "各種社会保険完備",
        "社会保険制度完備",
        "社会保険完備",
        "社保完備",
        "社会保険あり",
        "各種社会保険",
        "社会保険",
    ] {
        if let Some(after) = rest.strip_prefix(word) {
            // 「あり」だけでは 4 つともかは分からない。続くかっこの名前で決める。
            all = word.ends_with("完備");
            rest = after;
            if !all && after.is_empty() {
                return None;
            }
            break;
        }
    }
    if rest.is_empty() {
        return all.then_some(0b1111);
    }
    let named = rest.starts_with('(') && rest.ends_with(')');
    if all && !named {
        return None;
    }
    let mut found = 0;
    for name in rest
        .trim_start_matches('(')
        .trim_end_matches(')')
        .split(['、', '・', ',', '/', ' '])
    {
        let name = ["あり", "完備", "加入", "有"]
            .iter()
            .fold(name, |n, w| n.strip_suffix(w).unwrap_or(n));
        found |= match name {
            "健康保険" => 0b0001,
            "厚生年金" | "厚生年金保険" => 0b0010,
            "雇用保険" => 0b0100,
            "労災" | "労災保険" => 0b1000,
            // 短い名前は「社会保険完備（雇用・労災・健康・厚生年金）」のかっこの中だけ。
            "健康" if named => 0b0001,
            "厚生" if named => 0b0010,
            "雇用" if named => 0b0100,
            _ => return None,
        };
    }
    // 「完備」と書きながら名前が足りないときは、書き落としか対象外か分からない。
    (!all || found == 0b1111).then_some(found)
}
/// 保険に触れていない行が、保険の条件かもしれないか。注記は、すぐ前の行か、段落の全体に付く。
/// 「（技能検定 2級）」のように別の待遇の行に続く注記と、注記でない別の待遇の行は、保険の条件ではない。
fn limits_insurance(before: &str, line: &str, after_insurance: bool) -> bool {
    let text: String = line.nfkc().collect();
    let shared = [
        "上記",
        "各種制度",
        "各制度",
        "諸制度",
        "福利厚生",
        "待遇",
        "全て",
        "すべて",
        "加入",
        "適用",
        "一部",
        "正社員",
        "契約",
        "パート",
        "アルバイト",
        "フルタイム",
        "常勤",
        "試用",
        "勤務時間",
        "労働時間",
        "勤務日数",
        "週",
        "入社",
        "扶養",
        "国保",
        "国民",
        "以下",
        "未満",
        "の方",
        "ごと",
        "確認",
        "判断",
        "対応",
        "規定",
        "規程",
        "条件",
        "法定",
        "法令",
    ];
    // 行頭の印が無い行は、上の行の続きかもしれない。
    let goes_on = !line.starts_with(|c: char| !c.is_alphanumeric()) && limited(line);
    after_insurance && goes_on
        || (after_insurance || before.is_empty()) && marked(line)
        || shared.iter().any(|w| text.contains(w))
}
// 国保・国民年金は会社の社会保険とは別のもの。書いてあれば、加入しない人がいるので聞く。
const INSURANCE_WORDS: &[&str] = &[
    "保険",
    "社保",
    "労災",
    "厚生年金",
    "雇保",
    "健保",
    "加入条件",
    "加入要件",
    "加入対象",
    "未加入",
    "国保",
    "国民年金",
];
/// 保険について書いてあること。
struct InsuranceSaid {
    /// メリットの印で言っている保険と、文で書いている保険。
    tagged: u8,
    stated: u8,
    /// 条件・例外かもしれず、決められない行。
    unclear: Vec<String>,
    /// 言い切っている行。
    said: Vec<String>,
    /// 保険に触れている項目の文。
    units: Vec<(String, String)>,
}
fn insurance_bit(name: &str) -> u8 {
    match name {
        "健康保険" => 0b0001u8,
        "厚生年金" => 0b0010,
        "雇用保険" => 0b0100,
        _ => 0b1000,
    }
}
fn insurance_read(s: &Source) -> InsuranceSaid {
    const WORDS: &[&str] = INSURANCE_WORDS;
    // 仕事や会社の紹介の文。言い切りとしては数えず、限る書き方があるかだけを見る。
    const PROSE: &[&str] = &["案件名", "仕事内容", "キャッチコピー", "応募資格"];
    let units: Vec<(&str, String)> = s
        .units()
        .into_iter()
        .filter(|(_, text)| WORDS.iter().any(|w| text.contains(w)))
        .collect();
    // メリットの印で言っている保険と、文で書いている保険。
    let (mut tagged, mut stated) = (0, 0);
    let mut unclear: Vec<String> = Vec::new();
    let mut said: Vec<String> = Vec::new();
    for (column, text) in &units {
        let prose = PROSE.contains(column);
        // メリットは「社会保険完備,制服貸与」のように、印を並べたもの。
        let lines: Vec<&str> = if *column == "メリット" {
            text.split([',', '\n']).collect()
        } else {
            text.lines().collect()
        };
        let mention = |l: &str| WORDS.iter().any(|w| l.contains(w));
        let mut here = false;
        for line in lines.iter().map(|l| l.trim()).filter(|l| mention(l)) {
            match insurance_line(line) {
                Some(bits) if !prose => {
                    if *column == "メリット" {
                        tagged |= bits;
                    } else {
                        stated |= bits;
                    }
                    here = true;
                    said.push(line.to_owned());
                }
                Some(_) => {}
                None if insurance_work(line) || heading(line) => {}
                None if prose && !limited(line) => {}
                None => unclear.push(line.to_owned()),
            }
        }
        // かっこだけの行（「（雇用・労災・健康・厚生年金）」）は、保険の行の続き。
        if here && *column != "メリット" {
            let known = |l: &str| mention(l) || insurance_line(l).is_some();
            let open = unsettled(lines.iter().copied(), known);
            let mut before = "";
            for line in lines.iter().map(|l| l.trim()) {
                if open.contains(&line) && limits_insurance(before, line, mention(before)) {
                    unclear.push(line.to_owned());
                }
                // 注記が続く間は、もとの行への注記とみなす。
                if line.is_empty() || !marked(line) {
                    before = line;
                }
            }
        }
    }
    InsuranceSaid {
        tagged,
        stated,
        unclear,
        said,
        units: units.into_iter().map(|(c, t)| (c.to_owned(), t)).collect(),
    }
}
/// 保険が「ある」と読める文（候補の根拠）。(決められない注記があるか, 文)。
/// 国保・未加入・対象外など、入らない人がいると読める言葉があれば None。
pub(super) fn insurance_said(s: &Source, name: &str) -> Option<(bool, String)> {
    let read = insurance_read(s);
    let denied = read.unclear.iter().any(|l| {
        [
            "国保",
            "国民",
            "未加入",
            "対象外",
            "なし",
            "無し",
            "ない",
            "ません",
        ]
        .iter()
        .any(|w| l.contains(w))
    });
    if denied || (read.tagged | read.stated) & insurance_bit(name) == 0 {
        return None;
    }
    let mut lines = read.said;
    lines.extend(read.unclear.iter().cloned());
    lines.dedup();
    Some((!read.unclear.is_empty(), lines.join("／")))
}
/// 社会保険 1 つ。「社会保険完備」か保険の名前だけを書いた行があり、保険に触れるほかの行にも、
/// 同じ項目のほかの行にも、条件・例外・対象を限る書き方が無いときだけ「あり」。
/// 1 つでもあれば、どれも決めずに元の文を添えて聞く。
fn insurance(name: &'static str) -> impl Fn(&Source) -> Made {
    const WORDS: &[&str] = INSURANCE_WORDS;
    let bit = insurance_bit(name);
    move |s| {
        let InsuranceSaid {
            tagged,
            stated,
            unclear,
            said,
            units,
        } = insurance_read(s);
        let own = if !unclear.is_empty() {
            // 保険に触れていない行は、理由として挙げない。保険にも掛かる注記かは、説明の全体を見せて決めてもらう。
            const ABOUT: &[&str] = &["加入", "適用", "国保", "国民"];
            let about = unclear
                .iter()
                .all(|l| WORDS.iter().chain(ABOUT).any(|w| l.contains(w)));
            if !about {
                let whole: Vec<&str> = units
                    .iter()
                    .filter(|(c, text)| {
                        *c != "メリット"
                            && text.lines().any(|l| unclear.iter().any(|u| u == l.trim()))
                    })
                    .flat_map(|(_, text)| text.lines().map(str::trim).filter(|l| !l.is_empty()))
                    .collect();
                format!(
                    "同じ項目に、保険にも掛かるか分からない注記があります。説明の全体を読んで決めてください：「{}」。",
                    whole.join("／")
                )
            } else {
                format!("「{}」とあるため決めていません。", unclear.join("／"))
            }
        } else if stated != 0 && tagged & !stated != 0 {
            "メリットの印と、保険の説明で、書いてある保険が違います。".into()
        } else if stated == 0 && tagged != 0 && s.employment() != "正社員" {
            // 働く時間で入る保険が変わる。印だけでは、全員が入るか分からない。
            format!(
                "雇用形態が「{}」で、保険はメリットの印だけに書いてあります。",
                s.get("雇用形態")
            )
        } else if (tagged | stated) & bit != 0 {
            return Made::new("1");
        } else {
            String::new()
        };
        Made::blank(if said.is_empty() && own.is_empty() {
            "元の求人に書かれていません。あり・なしを選んでください。".into()
        } else {
            let said = if said.is_empty() {
                String::new()
            } else {
                format!("元の求人は「{}」です。", said.join("／"))
            };
            format!("{said}{own}あり・なしを選んでください。")
        })
    }
}
/// 「【社会保険】」「〈保険〉」のような見出しだけの行か。
fn heading(line: &str) -> bool {
    let line = line.trim();
    let bracketed = line.starts_with(['【', '〈', '<', '＜', '《', '［', '[', '≪'])
        && line.ends_with(['】', '〉', '>', '＞', '》', '］', ']', '≫']);
    let word = plain(line);
    (bracketed
        || word.ends_with([':', '：'])
        || ["社会保険", "保険", "福利厚生", "待遇"].contains(&word.as_str()))
        && !limited(&word)
        && word.chars().count() <= 20
}
/// 固定残業代。「なし」とだけ書いてあり（超えた分や残業代を払う説明は付いていてよい）、
/// 同じ項目にもほかの項目にも条件が無いときだけ「なし」。
fn fixed_overtime(s: &Source) -> Made {
    static NONE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(?:固定残業(?:代|手当)?(?:は|:)?)?(?:なし|無し|ありません)",
            // 「、超過分は別途全額支給いたします」「、時間外手当(残業代)は超過分を別途全額支給いたします」
            r"(?:、(?:(?:時間外手当|残業代|残業手当)(?:\((?:残業代|時間外手当)\))?は)?(?:超過分(?:\((?:残業代|残業手当|時間外手当)\))?[はをも]?)?(?:1分単位で)?",
            r"(?:別途|全額|すべて|全て)*支給(?:いたします|致します|します|する)?)?$"
        ))
        .expect("regex")
    });
    static PAID_APART: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            concat!(
                r"^(?:時間外|残業|時間外労働|深夜|休日出勤|休日)(?:勤務)?(?:手当|代)(?:、各種手当)?(?:あり|:|は)?(?:\(?(?:発生時に|法定通り|1分単位で|別途|全額|100%|実費|/)*(?:支給)?(?:します|いたします)?\)?)$",
                r"|^(?:(?:時間外|休日|深夜)(?:労働)?(?:\([\d:~]+\))?[、・と]*)+の割増賃金は、?実際の時間に応じて全額を?(?:別途)?支給(?:します|いたします)$",
            ),
        )
        .expect("regex")
    });
    const WORDS: &[&str] = &["固定残業", "みなし残業", "定額残業", "みなし労働"];
    let (pay, hours) = (s.get("固定残業代"), s.get("想定残業時間"));
    let bare = |v: &str| {
        plain(v)
            .trim_start_matches(|c: char| !c.is_alphanumeric())
            .to_owned()
    };
    let none = |v: &str| NONE.is_match(&bare(v));
    let paid = !pay.is_empty() && number(pay) != Some(0) && !none(pay);
    if paid || !hours.is_empty() && number(hours) != Some(0) {
        return Made::blank(format!(
            "元の求人は「{}」です。給与と同じ単位の額かを確かめて選んでください。",
            s.overtime_text("")
        ));
    }
    // 給与に残業の分を含めている書き方（「残業10時間分を含む」）。
    let overtime = |l: &str| l.contains("残業") || l.contains("時間外");
    let mut units = mentions(s, WORDS, &["給与補足"]);
    let written = none(pay) || !units.is_empty() || {
        let note = s.get("給与補足");
        WORDS.iter().any(|w| note.contains(w))
    };
    if !written {
        let lines: Vec<&str> = s
            .get("給与補足")
            .lines()
            .map(str::trim)
            .filter(|l| {
                (overtime(l) || l.contains('含') || l.contains("込み"))
                    && !PAID_APART.is_match(&bare(l))
            })
            .collect();
        return Made::blank(if lines.is_empty() {
            "元の求人に固定残業代の有無が書かれていません。選んでください。".into()
        } else {
            format!(
                "元の求人に固定残業代の有無が書かれていません。給与補足に「{}」とあります。読んで選んでください。",
                lines.join("／")
            )
        });
    }
    // 給与補足は、固定残業代に触れていなくても給与の条件なので必ず見る。
    units.push(s.get("給与補足").to_owned());
    units.push(s.overtime_text("試用・研修期の"));
    // 「固定残業代はありません。割増賃金は、…全額を別途支給します。」のように、文が続く行は 1 文ずつ見る。
    let known = |l: &str| {
        let mut parts = l.split('。').filter(|p| !plain(p).is_empty()).peekable();
        parts.peek().is_some() && parts.all(|p| none(p) || PAID_APART.is_match(&bare(p)))
    };
    // 「飛び込みなし」「見込み」は、給与に含む話ではない。
    let included = |l: &str| {
        let l = ["飛び込", "飛込", "見込", "申し込", "申込", "込め", "込んで"]
            .iter()
            .fold(l.to_owned(), |l, w| l.replace(w, ""));
        l.contains('含') || l.contains('込')
    };
    let mixed = |l: &str| WORDS.iter().any(|w| l.contains(w)) || overtime(l) && included(l);
    // 手当の名目で時間外の分を払う書き方（「営業手当（30時間分の時間外手当として）」）。
    let disguised = |l: &str| {
        static HOURS: LazyLock<regex::Regex> =
            LazyLock::new(|| regex::Regex::new(r"\d+\s*時間(?:分|相当)").expect("regex"));
        let l: String = l.nfkc().collect();
        // 「残業した分は時間外手当として別途全額支給」は、働いた分を払う説明。
        l.contains("手当")
            && !["別途", "全額", "した分"].iter().any(|w| l.contains(w))
            && (HOURS.is_match(&l)
                || overtime(&l) && ["として", "相当"].iter().any(|w| l.contains(w)))
    };
    let mut unclear: Vec<&str> = Vec::new();
    // 固定残業代の言葉が無いほかの項目にも、給与が残業代を含むと読める文があれば聞く。
    let others = s.units();
    for (_, text) in others.iter().filter(|(c, text)| {
        *c != "給与補足" && !c.starts_with("試用・研修") && !WORDS.iter().any(|w| text.contains(w))
    }) {
        unclear.extend(text.lines().map(str::trim).filter(|l| {
            !known(l)
                && (mixed(l) && ["給", "収", "手当", "残業代"].iter().any(|w| l.contains(w))
                    || disguised(l))
        }));
    }
    for unit in &units {
        let lines = || unit.lines().map(str::trim);
        let mut example = false;
        for l in lines() {
            if titled(l) {
                example = ["例", "モデル"].iter().any(|w| l.contains(w));
            }
            // 「【月収例】」の下の「残業 35 時間込み」は、例の計算の説明。
            let sample = example && !WORDS.iter().any(|w| l.contains(w));
            if (mixed(l) || disguised(l)) && !sample && !known(l) && !heading(l) {
                unclear.push(l);
            }
        }
        unclear.extend(unsettled(lines(), |l| known(l) || mixed(l)));
    }
    if unclear.is_empty() {
        Made::new("01")
    } else {
        let said = units
            .iter()
            .flat_map(|u| u.lines())
            .map(str::trim)
            .find(|l| WORDS.iter().any(|w| l.contains(w)))
            .filter(|l| !unclear.contains(l));
        Made::blank(format!(
            "元の求人は「{}」です。読んで選んでください。",
            said.into_iter()
                .chain(unclear)
                .collect::<Vec<_>>()
                .join("／")
        ))
    }
}
/// 勤務の形の言葉。
const STYLES: &[&str] = &[
    "シフト",
    "変形",
    "固定時間",
    "フレックス",
    "裁量",
    "みなし労働",
    "交替",
    "交代",
];
/// 勤務形態。勤務時間の「シフト制」だけの行か、メリットの印（「固定時間制」など）から決める。
/// 2 つ以上の形・限る書き方・ほかの項目の別の形があれば、人に聞く。
fn working_style(s: &Source) -> Made {
    static TIMES: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"\d{1,2}:\d{2}\s*[~\-ー―]\s*(?:翌)?\d{1,2}:\d{2}|\(?(?:休憩|実働)(?:時間)?:?\s*\d+(?:\.\d+)?\s*(?:分|時間)(?:\d+分)?\)?|[(),、・/|+]|または|勤務時間:?|(?:時間外(?:労働)?|残業)(?:時間)?:?(?:ほぼ|基本|原則)?(?:なし|あり)?(?:\(?(?:月)?(?:平均)?(?:時間外|残業)?(?:時間)?[約:]?\d+(?:~\d+)?時間(?:以内|程度|以下)?\)?)?[!。]?",
        )
        .expect("regex")
    });
    static UNIT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^(?:1(?:か月|ヶ月|カ月|ヵ月|箇月|年)単位の)?変形労働時間制(?:\((?:週平均40時間以内|1(?:か月|ヶ月|カ月|ヵ月|年)単位)\))?$",
        )
        .expect("regex")
    });
    // 労働時間・残業・休憩の長さを書いただけの行。
    let plain_hours = |line: &str| {
        ["所定労働時間", "残業", "時間外", "休憩", "実働"]
            .iter()
            .any(|w| line.contains(w))
            && ![
                "変",
                "異な",
                "相談",
                "応じ",
                "よる",
                "より",
                "よって",
                "場合",
                "ただし",
                "希望",
                "のみ",
                "以外",
            ]
            .iter()
            .any(|w| line.contains(w))
    };
    let code = |word: &str| match word {
        "固定時間制" | "固定時間勤務" => "01",
        "シフト制" | "シフト勤務" => "02",
        "変形労働時間制"
        | "1か月単位の変形労働時間制"
        | "1ヶ月単位の変形労働時間制"
        | "1カ月単位の変形労働時間制"
        | "1年単位の変形労働時間制" => "03",
        w if UNIT.is_match(w) => "03",
        w if STYLES.iter().any(|s| w.contains(s)) => "?",
        _ => "",
    };
    let mut codes = std::collections::BTreeSet::new();
    let mut unread = false;
    for line in s.get("勤務時間").lines().filter(|l| !plain(l).is_empty()) {
        let word = plain(line);
        match code(&word) {
            "" => {
                let line: String = word.replace(['〜', '～'], "~");
                // 時刻・休憩・実働・残業のほかに、限る言葉が残れば決めない。
                let rest = TIMES.replace_all(&line, "");
                unread |= !plain_hours(&line) && !harmless(&rest) && !rest.trim().is_empty();
            }
            code => {
                codes.insert(code);
            }
        }
    }
    codes.extend(
        s.get("メリット")
            .split([',', '\n'])
            .map(|t| code(&plain(t)))
            .filter(|c| !c.is_empty()),
    );
    for text in mentions(s, STYLES, &["勤務時間", "メリット"]) {
        for line in text
            .lines()
            .filter(|l| STYLES.iter().any(|w| l.contains(w)))
        {
            // 休日の「週休2日制（シフト制）」は、同じ形なら食い違わない。
            let same = codes.len() == 1
                && codes.contains("02")
                && !["ない", "ません", "なし", "以外"]
                    .iter()
                    .any(|w| line.contains(w))
                && !STYLES[1..].iter().any(|w| line.contains(w));
            if !same {
                codes.insert("?");
            }
        }
    }
    let one = codes.iter().next().copied().unwrap_or("");
    if codes.len() == 1 && one != "?" && !unread {
        return Made::new(one);
    }
    if codes.is_empty() {
        return Made::blank(
            "元の求人に、固定時間制・シフト制・変形労働時間制のどれかが書かれていません。確かめて選んでください。",
        );
    }
    let said: Vec<String> = mentions(s, STYLES, &[])
        .iter()
        .flat_map(|t| t.split(['\n', ',']))
        .map(str::trim)
        .filter(|l| STYLES.iter().any(|w| l.contains(w)))
        .map(|l| l.chars().take(40).collect())
        .collect();
    Made::blank(format!(
        "元の求人に「{}」とあり、1 つに決められません。勤務時間を読んで選んでください。",
        said.join("／")
    ))
}
/// 1 日の実働（時間, 分）。勤務時間に 1 通りだけ書いてあるとき。
fn daily_hours(s: &Source) -> Option<(i64, i64)> {
    static WORK: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?:実働|実動|所定労働時間)(?:時間)?[:は]?約?(\d{1,2})(?:\.(\d+))?時間(?:(\d{1,2})分|(半))?")
            .expect("regex")
    });
    static SPAN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"\d+(?:\.\d+)?~\d+(?:\.\d+)?時間|\d時間(?:から|~|以上|以内|未満|OK)")
            .expect("regex")
    });
    // 残業の時間（「月平均20~25時間」）は実働ではない。
    let text = s
        .get("勤務時間")
        .lines()
        .map(|l| plain(l).replace(['〜', '～'], "~"))
        .filter(|l| l.contains("実働") || !(l.contains("残業") || l.contains("時間外")))
        .collect::<Vec<_>>()
        .join("\n");
    let mut found = std::collections::BTreeSet::new();
    for c in WORK.captures_iter(&text) {
        let hour: i64 = c[1].parse().ok()?;
        let minute = match (c.get(2), c.get(3), c.get(4)) {
            (Some(part), None, None) => {
                let part: f64 = format!("0.{}", part.as_str()).parse().ok()?;
                let minute = part * 60.0;
                // 「7.33時間」のように分に直せない数は決めない。
                if (minute - minute.round()).abs() > 1e-6 {
                    return None;
                }
                minute.round() as i64
            }
            (None, Some(m), None) => m.as_str().parse().ok()?,
            (None, None, Some(_)) => 30,
            (None, None, None) => 0,
            _ => return None,
        };
        found.insert((hour, minute));
    }
    let days = ["週", "日から"].iter().any(|w| {
        text.contains(&format!("{w}1日"))
            || text.contains(&format!("{w}2"))
            || text.contains(&format!("{w}3"))
    });
    match found.into_iter().collect::<Vec<_>>().as_slice() {
        [one] if !SPAN.is_match(&text) && !days && (1..=12).contains(&one.0) => Some(*one),
        _ => None,
    }
}
/// 試用・研修の説明。列に無ければ、ほかの項目の「試用期間：…」。
pub(super) fn trial_note(s: &Source) -> String {
    match s.trial_text() {
        text if text.is_empty() => s.trial_elsewhere(),
        text => text,
    }
}
/// 試用・研修の期間。1 つの長さだけが、変わる条件なしに書いてあるとき。書いてあるとおりの字で返す。
fn trial_period(s: &Source) -> Option<String> {
    static SPAN: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?:約|最[大長短])?\s*[0-9０-９一二三四五六七八九十]+\s*(?:(?:か|ヶ|カ|ヵ|ケ|箇|ｹ|ヵ)月|日|週)(?:間)?|半年|1年|１年",
        )
        .expect("regex")
    });
    let detail = match s.get("試用・研修の詳細情報") {
        "" => s.trial_elsewhere(),
        text => text.to_owned(),
    };
    let spans: Vec<&str> = SPAN.find_iter(&detail).map(|m| m.as_str().trim()).collect();
    let text: String = detail.nfkc().collect();
    let unsure = [
        "~",
        "〜",
        "-",
        "延長",
        "短縮",
        "場合",
        "程度",
        "約",
        "最大",
        "最長",
        "最短",
        "異なり",
        "相談",
        "以内",
        "なし",
        "ありません",
        "経験者",
        "除く",
        "により",
        "による",
        "更新",
    ];
    // 契約の期間の行と「条件の変更はありません」は、試用の長さの話ではないので先に除く。
    let text: String = text
        .lines()
        .filter(|l| !l.contains("契約期間") && !l.contains("雇用期間"))
        .collect::<Vec<_>>()
        .join("\n");
    let rest = same_terms().replace_all(&text, "").into_owned();
    match spans.as_slice() {
        [one] if !unsure.iter().any(|w| rest.contains(w)) => Some((*one).to_owned()),
        _ => None,
    }
}
/// 長さは決められなくても、全員に試用・研修があると読める書き方か（「試用期間：約3か月」「1~3ヶ月」）。
fn trial_exists(s: &Source) -> bool {
    static STATED: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^\W*(?:(?:試用|研修)(?:期間)?\W*(?:あり)?\W*)?(?:入社後)?(?:約|最[大長])?\s*\d+\s*(?:(?:か|ヶ|カ|ヵ)月(?:間)?|週間|日間)?\s*(?:[~\-]\s*\d+\s*)?(?:(?:か|ヶ|カ|ヵ)月|週間|日間)",
        )
        .expect("regex")
    });
    let text: String = trial_note(s).nfkc().collect::<String>().replace('〜', "~");
    // 「入社後6か月は契約社員」は、試用とは書いていない。
    let hired = text.contains("契約社員") && !["試用", "研修"].iter().any(|w| text.contains(w));
    STATED.is_match(&text)
        && !hired
        && ![
            "経験者",
            "免除",
            "場合があ",
            "場合もあ",
            "人によ",
            "除く",
            "ことがあ",
        ]
        .iter()
        .any(|w| text.contains(w))
}
/// 試用中も本採用と同じ条件だと言い切っている文。
fn same_terms() -> &'static regex::Regex {
    static SAME: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"本採用(?:時|後)?と?[^。\n円]{0,12}(?:変更|変わり|違い|差|変動)(?:は|も)?(?:なし|ありません|ございません)",
            r"|(?:条件|待遇|給与)[^。\n円]{0,8}(?:変更|変わり|違い|変動)(?:は|も)?(?:なし|ありません|ございません)",
            r"|(?:本採|条件|待遇|給与|正社員|通常)[^。\n円]{0,12}(?:同じ|同一|同様)",
            r"|同条件|同待遇"
        ))
        .expect("regex")
    });
    &SAME
}
/// 試用中の条件に、本採用と違う所・人によって変わる所があると読める書き方か。
/// 「住宅手当の対象外、その他は本採用と同じ」のように、「同じ」とあっても例外が付いていることがある。
fn trial_exception(note: &str) -> bool {
    // 文のどこにあっても、「同じ」を限る言葉。
    const LIMITS: &[&str] = &[
        "その他",
        "そのほか",
        "その外",
        "以外",
        "ほかは",
        "他は",
        "他の",
        "対象外",
        "適用",
        "除",
        "のみ",
        "だけ",
        "一部",
        "ほぼ",
        "基本的",
        "原則",
        "異な",
        "円",
        "ただし",
        "但し",
        "場合",
        "変更あり",
        "変更があ",
        "変更する",
        "変わる",
        "欠勤",
        "日割",
    ];
    // 「同じ」の文を除いた残りにあれば、違う条件の話とみなす言葉。
    const DIFFERENT: &[&str] = &[
        "なし",
        "無し",
        "ない",
        "ません",
        "手当",
        "賞与",
        "昇給",
        "基本給",
        "時給",
        "日給",
        "月給",
        "年俸",
        "減",
        "増",
        "支給",
        "日勤",
        "夜勤",
        "休み",
        "契約社員",
        "有期",
        "アルバイト",
        "パート",
        "変動",
    ];
    let text: String = note.nfkc().collect();
    let text = text
        .lines()
        // 契約の期間の行は、試用中の条件ではない。
        .filter(|l| {
            !["契約期間", "雇用期間", "期間の定めなし"]
                .iter()
                .any(|w| l.contains(w))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let rest = same_terms().replace_all(&text, "").replace("変更なし", "");
    LIMITS.iter().any(|w| text.contains(w)) || DIFFERENT.iter().any(|w| rest.contains(w))
}
/// 「はじめの1か月間は日勤で研修」のように、研修の間だけ勤務の時間帯が違う行か。
fn training_shift(line: &str) -> bool {
    let has = |words: &[&str]| words.iter().any(|w| line.contains(w));
    line.contains("研修")
        && has(&["日勤", "夜勤"])
        && has(&["期間", "まで", "入社後", "最初", "はじめ", "初め", "間は"])
}
/// 試用の列のほかの項目（給与補足・福利厚生など）で、試用・研修中の条件に触れている行。
/// 「試用期間終了後に支給」も、試用中は付かないということなので含める。
fn trial_elsewhere_terms(s: &Source) -> Vec<String> {
    const TRIAL: &[&str] = &["試用", "研修期間", "研修中"];
    const TERMS: &[&str] = &[
        "円",
        "給",
        "手当",
        "賞与",
        "対象",
        "支給",
        "夜勤",
        "日勤",
        "条件",
        "待遇",
        "異な",
        "契約社員",
    ];
    s.units()
        .into_iter()
        .filter(|(c, _)| !c.starts_with("試用・研修"))
        .flat_map(|(_, text)| {
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            lines
                .iter()
                .enumerate()
                .map(
                    |(i, l)| match lines[i + 1..].iter().find(|n| !n.is_empty()) {
                        // 「【試用期間中の待遇】」のような見出しだけの行は、下の 1 行と合わせて見せる。
                        Some(next) if l.ends_with(['】', '＞', '》', '：', ':']) => {
                            format!("{l}{next}")
                        }
                        _ => (*l).to_owned(),
                    },
                )
                .collect::<Vec<_>>()
        })
        .filter(|l| {
            (TRIAL.iter().any(|w| l.contains(w)) || training_shift(l))
                && TERMS.iter().any(|w| l.contains(w))
                && !l.contains("有給休暇")
                && (!same_terms().is_match(&l.nfkc().collect::<String>()) || trial_exception(l))
        })
        .collect()
}
/// 試用中の給与 (形態, 下限, 上限)。
fn trial_pay(s: &Source) -> (&str, Option<i64>, Option<i64>) {
    let kind = s.get("試用・研修期の給与のタイプ");
    (
        if number(kind).is_some() {
            s.trial_pay_kind()
        } else {
            kind
        },
        number(s.get("試用・研修期の基本給与 最小")),
        number(s.get("試用・研修期の基本給与 最大")),
    )
}
/// 試用中の給与の条件。文に「同じ」とあるか、本採用と違う額が書いてあるときに決める。
fn trial_salary(s: &Source) -> Made {
    let note = trial_note(s);
    if note.is_empty() {
        return Made::default();
    }
    let text: String = note.nfkc().collect();
    let (kind, lo, hi) = trial_pay(s);
    let base = (
        s.get("給与形態"),
        number(s.get("基本給与 最小")),
        number(s.get("基本給与 最大")),
    );
    let code = number(s.get("試用・研修時の雇用条件"));
    let elsewhere = trial_elsewhere_terms(s);
    let same = same_terms().is_match(&text);
    if lo.is_some() && !kind.is_empty() && (kind, lo, hi) != base && !same_terms().is_match(&text) {
        return Made::new("02");
    }
    // 例外・別の条件が 1 つでも書いてあれば、「同じ」とは決めない。
    if lo.is_none() && elsewhere.is_empty() && !trial_exception(&note) {
        if same && code != Some(2) {
            return Made::new("01");
        }
        if code == Some(1) {
            return Made::check(
                "01",
                "元の求人の「試用・研修時の雇用条件」の番号は 1 で、本採用と同じ条件の求人に付いている番号です。同じか確かめてください。",
            );
        }
    }
    let elsewhere = if elsewhere.is_empty() {
        String::new()
    } else {
        format!("ほかの項目に「{}」とあります。", elsewhere.join("／"))
    };
    Made::blank(format!(
        "元の求人は「{note}」です。{elsewhere}本採用のときと同じかを確かめて選んでください。"
    ))
}
fn overtime_number(column: &'static str) -> impl Fn(&Source) -> Made {
    move |s| {
        let has = number(s.get("固定残業代")).is_some_and(|n| n > 0);
        match number(s.get(column)) {
            Some(n) if has && n > 0 => Made::new(n.to_string()),
            _ => Made::default(),
        }
    }
}
fn salary(column: &'static str) -> impl Fn(&Source) -> Made {
    move |s| match number(s.get(column)) {
        Some(n) => Made::new(n.to_string()),
        None if s.get(column).is_empty() && column.ends_with("最大") => Made::default(),
        None => Made::blank(format!(
            "元の求人の「{}」から金額を読めません。",
            s.get(column)
        )),
    }
}
/// 住所から都道府県・市区町村を除いた残り。
fn building(s: &Source) -> Made {
    let rest = s
        .address
        .strip_prefix(&s.prefecture)
        .unwrap_or(&s.address)
        .trim();
    let rest = rest.strip_prefix(s.city.as_str()).unwrap_or(rest).trim();
    if s.has_lot() {
        Made::new(rest)
    } else if rest.is_empty() {
        Made::blank(NO_LOT)
    } else {
        Made::check(rest, NO_LOT)
    }
}

fn fields() -> Vec<Field> {
    use Need::{No, Yes};
    let occupations: Vec<(&'static str, &'static str)> = OCCUPATIONS
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .collect();
    let mut occupation = Field::new(
        BASIC,
        "occupation_id_1",
        "職種",
        Choice,
        "案件名",
        |s| {
            Made::blank(format!(
                "AirWork の職種の一覧から選んでください。元の求人は「{}」です。",
                s.get("案件名")
            ))
        },
    )
    .need(Yes);
    occupation.options = occupations;
    let mut out = vec![
        Field::new(BASIC, "job_type", "雇用形態", Fact, "雇用形態", |s| {
            s.employment_made(
                |kind| match kind {
                    "正社員" => Some("4"),
                    "契約社員" => Some("5"),
                    "派遣社員" => Some("6"),
                    "業務委託" => Some("8"),
                    "アルバイト" | "パート" | "アルバイト・パート" | "パート・アルバイト" => Some("3"),
                    _ => None,
                },
                "合うものを選んでください。",
            )
        })
        .need(Yes)
        .options(&[
            ("4", "正社員"),
            ("5", "契約社員"),
            ("3", "アルバイト・パート"),
            ("6", "派遣社員"),
            ("8", "業務委託"),
        ]),
        Field::new(BASIC, "title", "職種名", Text, "案件名", title).need(Yes),
        occupation,
        Field::new(BASIC, "description", "仕事内容", Fact, "仕事内容・補足・メリット", |s| {
            // 補足には契約の期間などの条件も入るので、AI には渡さない。
            Made::or_blank(s.work_with_items(), "元の求人に書かれていません。")
        })
        .need(Yes),
        Field::new(BASIC, "subtitle", "求人キャッチコピー", Text, "キャッチコピー", |s| {
            Made::new(s.get("キャッチコピー"))
        })
        .need(No),
        Field::new(PLACE, "remote_flg", "勤務地の指定", Fact, "求人票の勤務地", |s| {
            let remote = ["リモート", "在宅", "テレワーク"].iter().any(|w| s.body().contains(w));
            if s.place().is_empty() {
                Made::blank(NOT_IN_SOURCE)
            } else if remote {
                Made::blank("元の求人に在宅・リモートの記載があります。読んで選んでください。")
            } else {
                Made::new("0")
            }
        })
        .need(Yes)
        .options(&[("0", "勤務地の指定をする"), ("1", "フルリモート（勤務地の指定をしない）")]),
        Field::new(PLACE, "working_location_id_jp", "勤務地名", Choice, "", |s| {
            Made::blank(match s.company() {
                Some(name) => format!("元の求人に事業所の名前がありません。会社名は「{}」です。確かめて入れてください。", name.value),
                None => "元の求人に事業所の名前がありません。確かめて入れてください。".into(),
            })
        }),
        Field::new(PLACE, "working_location_postcode", "郵便番号", Choice, "", |_| {
            Made::blank("元の求人に郵便番号がありません。確かめて入れてください。")
        }),
        Field::new(PLACE, "working_location_prefecture_jis_cd", "都道府県の番号", Fact, "求人票の都道府県", |s| {
            match PREFECTURES.iter().position(|p| *p == s.prefecture) {
                Some(i) => Made::new(format!("{:02}", i + 1)),
                None => Made::blank("元の求人に都道府県がありません。"),
            }
        })
        .need(Yes),
        Field::new(PLACE, "working_location_prefecture", "都道府県", Fact, "求人票の都道府県", |s| {
            Made::or_blank(s.prefecture.as_str(), "元の求人に都道府県がありません。")
        })
        .need(Yes),
        Field::new(PLACE, "working_location_city_area", "市区町村", Fact, "求人票の市区町村", |s| {
            Made::or_blank(s.city.as_str(), "元の求人に市区町村がありません。")
        })
        .need(Yes),
        Field::new(PLACE, "working_location_building_name", "丁目・番地・ビル名", Fact, "求人票の勤務地の住所", building),
        Field::new(PLACE, "working_location_access", "アクセス", Fact, "最寄り駅・通勤経路", |s| Made::new(s.access()))
            .need(No),
        Field::new(PLACE, "smoking_section_type", "喫煙所", Fact, "受動喫煙対策", smoking_made)
        .need(Yes)
        .options(&[
            ("01", "なし（敷地内すべて禁煙）"),
            ("02", "喫煙所あり（屋外）"),
            ("03", "喫煙所あり（屋内）"),
        ]),
        Field::new(PLACE, "smoking_section_supplement", "喫煙に関する補足説明", Fact, "受動喫煙対策・補足情報", |s| {
            Made::new(s.smoking_text())
        })
        .need(No),
        Field::new(PLACE, "job_assignment_system", "出向", Choice, "", ask)
            .need(Yes)
            .options(&[("01", "出向なし"), ("02", "出向あり")]),
        Field::new(PEOPLE, "personal", "求める人材", Fact, "応募資格", copy("応募資格")).need(Yes),
        Field::new(PEOPLE, "age_limit", "年齢の制限", Choice, "応募資格", |s| {
            let lines = airwork_guess::age_lines(s);
            Made::blank(if lines.is_empty() {
                NOT_IN_SOURCE.to_owned()
            } else {
                format!("元の求人に「{}」とあります。定年や深夜の仕事などの理由があれば「あり」を選んで理由を書き、無ければ「なし」を選んでその文を直してください。", lines.join("／"))
            })
        })
            .need(Yes)
            .options(&[("01", "なし"), ("02", "あり")]),
        Field::new(PEOPLE, "gender_restrictions", "性別の制限", Choice, "", |s| {
            Made::blank(match gender_line(s) {
                Some(line) => format!("元の求人に「{line}」とあります。性別で絞れるのは法令の例外に当たるときだけです。例外でなければ「なし」を選び、その文を性別に触れない書き方に直してください。"),
                None => NOT_IN_SOURCE.to_owned(),
            })
        })
            .need(Yes)
            .options(&[("01", "なし"), ("02", "男性限定"), ("03", "女性限定"), ("04", "女性歓迎")]),
        Field::new(PEOPLE, "hires_number", "採用予定人数", Fact, "採用予定人数", |s| {
            match (s.get("採用予定人数"), number(s.get("採用予定人数"))) {
                (_, Some(n)) => Made::new(n.to_string()),
                ("", None) => Made::default(),
                (text, None) => Made::blank(format!("元の求人は「{text}」です。人数を数字で入れるか、空のままにしてください。")),
            }
        })
        .need(No),
        Field::new(PAY, "salary_form", "給与形態", Fact, "給与形態", |s| match s.get("給与形態") {
            "時給" => Made::new("01"),
            "日給" => Made::new("02"),
            "週給" => Made::new("03"),
            "月給" => Made::new("04"),
            "年俸" => Made::new("05"),
            other => Made::blank(format!("元の求人は「{other}」です。合うものを選んでください。")),
        })
        .need(Yes)
        .options(PAY_FORMS),
        Field::new(PAY, "salary_display_method", "給与額の書き方", Fact, "基本給与 最小／最大", |s| {
            match (number(s.get("基本給与 最小")), number(s.get("基本給与 最大"))) {
                (Some(lo), Some(hi)) if lo == hi => Made::new("03"),
                (Some(lo), Some(hi)) if lo < hi => Made::new("01"),
                (Some(_), None) if s.get("基本給与 最大").is_empty() => Made::new("02"),
                _ => Made::blank("元の求人の下限と上限を読めません。"),
            }
        })
        .need(Yes)
        .options(RANGE),
        Field::new(PAY, "minimum_salary", "給与額の下限", Fact, "基本給与 最小", salary("基本給与 最小")).need(Yes),
        Field::new(PAY, "maximum_salary", "給与額の上限", Fact, "基本給与 最大", |s| {
            let made = salary("基本給与 最大")(s);
            // 下限と同じ額は「固定指定」で書くので、上限は空にする。
            if number(s.get("基本給与 最小")) == number(s.get("基本給与 最大")) {
                Made::default()
            } else {
                made
            }
        })
        .need(No),
        Field::new(PAY, "fixed_overtime_type", "固定残業代", Choice, "固定残業代・給与補足", fixed_overtime)
            .need(Yes)
            .options(PAID),
        Field::new(PAY, "fixed_overtime_hours_display_method", "固定残業時間の書き方", Fact, "想定残業時間", |s| {
            Made::new(if overtime_number("想定残業時間")(s).value.is_empty() { "" } else { "02" })
        })
        .need(No)
        .options(FIXED),
        Field::new(PAY, "minimum_fixed_overtime_hour", "固定残業時間（時間）", Fact, "想定残業時間", overtime_number("想定残業時間"))
            .need(No),
        Field::new(PAY, "fixed_overtime_display_method", "固定残業代の書き方", Fact, "固定残業代", |s| {
            Made::new(if overtime_number("固定残業代")(s).value.is_empty() { "" } else { "03" })
        })
        .need(No)
        .options(RANGE),
        Field::new(PAY, "minimum_fixed_overtime_pay", "固定残業代（円）", Fact, "固定残業代", overtime_number("固定残業代"))
            .need(No),
        Field::new(PAY, "is_pay_overtime", "固定残業時間を超えた分の支給", Choice, "", |s| {
            if overtime_number("固定残業代")(s).value.is_empty() {
                Made::default()
            } else {
                Made::blank(NOT_IN_SOURCE)
            }
        })
        .options(&[("0", "追加で支給しない"), ("1", "追加で支給する")]),
        Field::new(PAY, "commuting_allowance_type", "一律の通勤・皆勤・家族手当", Choice, "", ask)
            .need(Yes)
            .options(PAID),
        Field::new(PAY, "others_allowance_type", "一律のその他の手当", Choice, "", ask)
            .need(Yes)
            .options(PAID),
        Field::new(PAY, "salary_supplement", "給与の補足説明", Fact, "給与補足・条件付き給与", |s| {
            Made::new(s.salary_text())
        })
        .need(No),
        Field::new(TIME, "working_style", "勤務形態", Fact, "勤務時間", working_style)
        .need(Yes)
        .options(&[
            ("01", "固定時間制"),
            ("02", "シフト制"),
            ("03", "変形時間労働制"),
            ("04", "その他"),
        ]),
        Field::new(TIME, "working_hours_display_method", "勤務時間の書き方", Choice, "勤務時間の実働", |s| {
            if daily_hours(s).is_some() {
                return Made::new("02");
            }
            let ask = if s.get("勤務時間").is_empty() {
                "総労働時間か実働時間のどちらで書くかを選び、下の時間を入れてください。"
            } else {
                "元の求人の勤務時間から、1 日の実働を 1 つに決められません。どちらで書くかを選び、下の時間を入れてください。"
            };
            // 「1」は、時間・日数を書かなかった求人に付いている数字なので見せない。
            let average: String = ["平均稼働時間", "平均稼働日数"]
                .iter()
                .map(|c| (c, s.get(c)))
                .filter(|(_, v)| !v.is_empty() && number(v) != Some(1))
                .map(|(c, v)| format!("元の求人の「{c}」は「{v}」です。"))
                .collect();
            Made::blank(format!("{ask}{average}"))
        })
        .need(Yes)
        .options(&[("01", "総労働時間で記載"), ("02", "実働・みなし労働時間で記載")]),
    ];
    for (key, label) in [
        ("total_working_hours_time", "総労働時間の単位の数（例：1）"),
        ("total_working_hours_hour", "総労働時間（時間）"),
        ("total_working_hours_minute", "総労働時間（分）"),
        ("lowest_working_days", "平均勤務日数"),
    ] {
        out.push(Field::new(TIME, key, label, Choice, "", |_| {
            Made::default()
        }));
    }
    out.extend([
        Field::new(
            TIME,
            "working_hours_hour",
            "実働・みなし労働時間（時間）",
            Fact,
            "勤務時間の実働",
            |s| Made::new(daily_hours(s).map_or(String::new(), |(h, _)| h.to_string())),
        ),
        Field::new(
            TIME,
            "working_hours_minute",
            "実働・みなし労働時間（分）",
            Fact,
            "勤務時間の実働",
            |s| {
                Made::new(match daily_hours(s) {
                    Some((_, m)) if m > 0 => m.to_string(),
                    _ => String::new(),
                })
            },
        ),
        Field::new(
            TIME,
            "working_hours_input_type",
            "時間の入れ方",
            Fact,
            "勤務時間の実働",
            |s| Made::new(if daily_hours(s).is_some() { "02" } else { "" }),
        )
        .options(FIXED),
        Field::new(
            TIME,
            "total_working_hours_unit",
            "総労働時間の単位",
            Choice,
            "",
            |_| Made::default(),
        )
        .options(&[("01", "週"), ("02", "ヶ月"), ("03", "年")]),
        Field::new(
            TIME,
            "average_working_days_display_method",
            "平均勤務日数の書き方",
            Choice,
            "",
            |_| Made::default(),
        )
        .options(FIXED),
        Field::new(
            TIME,
            "working_time_supplement",
            "勤務時間の補足説明",
            Fact,
            "勤務時間",
            copy("勤務時間"),
        )
        .need(Yes),
        Field::new(
            TIME,
            "holiday",
            "休日・休暇の補足説明",
            Fact,
            "見出しが休日・休暇の補足",
            |s| {
                Made::or_blank(
                    s.holidays(),
                    "元の求人に、休日の見出しの付いた項目がありません。",
                )
            },
        )
        .need(Yes),
        Field::new(
            CARE,
            "social_insurance_health",
            "健康保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("健康保険"),
        )
        .need(Yes)
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_wp",
            "厚生年金保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("厚生年金"),
        )
        .need(Yes)
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_ei",
            "雇用保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("雇用保険"),
        )
        .need(Yes)
        .options(YES_NO),
        Field::new(
            CARE,
            "social_insurance_wc",
            "労災保険",
            Fact,
            "福利厚生の補足・給与補足・メリット",
            insurance("労災"),
        )
        .need(Yes)
        .options(YES_NO),
        Field::new(
            CARE,
            "welfare",
            "福利厚生の補足説明",
            Fact,
            "見出しが福利厚生・待遇の補足",
            |s| {
                Made::or_blank(
                    s.welfare(),
                    "元の求人に、福利厚生・待遇の見出しの付いた項目がありません。",
                )
            },
        ),
        Field::new(
            CARE,
            "contract_renewal_period",
            "契約更新期間",
            Fact,
            "「契約期間：」と書いてある所",
            |s| {
                let regular = s.employment() == "正社員";
                if let Some(made) = s.contract() {
                    let text = plain(&made.value);
                    // 正社員で定めが無ければ、書く欄ではない。仕事内容に続けた補足に「期間の定めなし」が残る。
                    if regular && made.reason.is_none() && ["期間の定めなし", "期間の定め無し", "無期"]
                            .iter()
                            .any(|w| text.starts_with(w)) {
                        Made::default()
                    } else {
                        made
                    }
                } else if regular {
                    Made::blank("契約の期間に定めが無いことを確かめてください。定めがあれば、期間と更新を入れてください。")
                } else {
                    Made::blank("契約の期間と更新を確かめて入れてください。")
                }
            },
        ),
        Field::new(
            TRIAL,
            "is_probationary_period",
            "試用・研修の有無",
            Fact,
            "試用・研修の有無",
            |s| match s.get("試用・研修の有無") {
                _ if s.trial_none(true) => Made::new("01"),
                // 番号は詳しい説明と合わない求人が多いので、説明の文だけで決める。
                flag if (flag.is_empty() || number(flag).is_some()) && trial_period(s).is_some() => {
                    Made::new("02")
                }
                flag if (flag.is_empty() || number(flag).is_some()) && trial_exists(s) => Made::new("02"),
                "なし" | "無" | "無し" => {
                    let mut noted = vec![s.trial_text()];
                    noted.extend(mentions(s, &["試用", "研修"], &["試用・研修の有無", "試用・研修の詳細情報"]));
                    let noted = join(&noted, "／");
                    Made::blank(format!("元の求人の有無は「なし」ですが、「{noted}」とあります。読んで選んでください。"))
                }
                "あり" | "有" | "有り" => Made::new("02"),
                "" => Made::blank(NOT_IN_SOURCE),
                other if number(other).is_some() => Made::blank(match trial_note(s) {
                    note if note.is_empty() => {
                        "元の求人に試用・研修の説明がありません。あるかを確かめて選んでください。".to_owned()
                    }
                    note => format!("元の求人は「{note}」です。読んで選んでください。"),
                }),
                other => Made::blank(format!(
                    "元の求人の値は「{other}」で、意味を確かめられません。詳しい説明を読んで選んでください。"
                )),
            },
        )
        .need(Yes)
        .options(&[("01", "なし"), ("02", "あり")]),
        Field::new(
            TRIAL,
            "probationary_time",
            "試用・研修の期間",
            Choice,
            "試用・研修の詳細情報",
            |s| match (trial_period(s), trial_note(s)) {
                (Some(period), _) => Made::new(period),
                (None, note) if note.is_empty() => Made::default(),
                (None, note) => {
                    Made::blank(format!("元の求人は「{note}」です。読んで、期間を入れてください。"))
                }
            },
        ),
        Field::new(
            TRIAL,
            "probationary_salary",
            "試用・研修中の給与の条件",
            Choice,
            "試用・研修時の雇用条件",
            trial_salary,
        )
        .options(&[("01", "本採用時と同じ"), ("02", "本採用時と異なる")]),
        Field::new(
            TRIAL,
            "probationary_period_supplement",
            "試用・研修の補足説明",
            Fact,
            "試用・研修の詳細情報・試用中の給与など",
            |s| Made::new(trial_note(s)),
        )
        .need(No),
        Field::new(
            APPLY,
            "selection_flow",
            "選考についての補足説明",
            Fact,
            "応募方法・応募後のプロセス",
            |s| {
                Made::new(join(
                    &[
                        s.own("応募方法"),
                        s.own("応募後のプロセス"),
                    ],
                    "\n",
                ))
            },
        )
        .need(No),
        Field::new(
            APPLY,
            "contact_email",
            "問い合わせメールアドレス",
            Fact,
            "連絡先メールアドレス",
            |s| match s.get("連絡先メールアドレス") {
                "" => Made::blank(
                    "元の求人にありません。応募の知らせを受けるアドレスを入れてください。入れて確認した値は、同じアカウントの次の案で候補に入ることがあります。",
                ),
                v => Made::check(
                    v,
                    "AirWork の応募の知らせを受けてよいアドレスか確かめてください。",
                ),
            },
        )
        .need(Yes),
        Field::new(
            APPLY,
            "contact_phone",
            "問い合わせ電話番号",
            Fact,
            "問い合わせ電話番号",
            |s| Made::new(s.get("問い合わせ電話番号").replace('-', "")),
        )
        .need(No),
        Field::new(
            APPLY,
            "entry_form_type",
            "応募のときに入れてもらう情報",
            Choice,
            "",
            ask,
        )
        .need(Yes)
        .options(&[
            ("01", "氏名、生年月日、連絡先"),
            ("02", "氏名、生年月日、連絡先、学歴、資格、経歴"),
        ]),
    ]);
    out.push(
        Field::new(
            TRIAL,
            "probationary_salary_form",
            "試用・研修中の給与形態",
            Fact,
            "試用・研修期の給与のタイプ",
            |s| {
                if trial_salary(s).value != "02" {
                    return Made::default();
                }
                Made::new(match trial_pay(s).0 {
                    "時給" => "01",
                    "日給" => "02",
                    "月給" => "04",
                    _ => "",
                })
            },
        )
        .need(No)
        .options(PAY_FORMS),
    );
    out.push(
        Field::new(
            TRIAL,
            "probationary_salary_display_method",
            "試用・研修中の給与額の書き方",
            Fact,
            "試用・研修期の基本給与 最小／最大",
            |s| {
                if trial_salary(s).value != "02" {
                    return Made::default();
                }
                Made::new(match trial_pay(s) {
                    (_, Some(lo), Some(hi)) if lo == hi => "03",
                    (_, Some(lo), Some(hi)) if lo < hi => "01",
                    (_, Some(_), None) => "02",
                    _ => "",
                })
            },
        )
        .need(No)
        .options(RANGE),
    );
    // 選んだ内容によって要る項目。元の求人に無いので人が入れる。
    let more: [(&'static str, &'static str, &[(&'static str, &'static str)]); 14] = [
        ("seconded_company", "出向先の企業名", &[]),
        ("reason_for_secondment", "出向の理由", &[]),
        ("age_limit_reason", "年齢の制限の理由", &[]),
        (
            "reason_of_gender_restrictions",
            "性別の制限の理由（AirWork の番号）",
            &[],
        ),
        ("units_per_job", "業務単位の名前", &[]),
        ("working_hours_per_job", "業務単位あたりの時間（分）", &[]),
        (
            "overtime_no_payment_reason",
            "超えた分を支給しない理由（AirWork の番号）",
            &[],
        ),
        (
            "commuting_allowance_display_method",
            "通勤・皆勤・家族手当の書き方",
            RANGE,
        ),
        (
            "lowest_commuting_allowance",
            "通勤・皆勤・家族手当の下限（円）",
            &[],
        ),
        (
            "limit_commuting_allowance",
            "通勤・皆勤・家族手当の上限（円）",
            &[],
        ),
        (
            "others_allowance_display_method",
            "その他の手当の書き方",
            RANGE,
        ),
        ("lowest_others_allowance", "その他の手当の下限（円）", &[]),
        ("limit_others_allowance", "その他の手当の上限（円）", &[]),
        (
            "working_style_others",
            "勤務形態の種類（AirWork の番号）",
            &[],
        ),
    ];
    for (key, label, options) in more {
        out.push(
            Field::new(
                "選んだ内容によって要る項目",
                key,
                label,
                Choice,
                "",
                |_| Made::default(),
            )
            .need(No)
            .options(options),
        );
    }
    out
}
/// 選んだ値によって要る項目 (項目, 値, 要る項目)。公式の「求人を新規作成する方法」とコード一覧による。
/// 転載作業の部品（recruit-media-pipeline の scripts/tensai_post/check.py）の表と、要る項目をそろえる。
pub(super) const WHEN: &[(&str, &[&str], &[&str])] = &[
    (
        "job_type",
        &["3", "5", "6", "7", "8"],
        &["contract_renewal_period"],
    ),
    ("fixed_overtime_type", &["03"], &["salary_supplement"]),
    ("commuting_allowance_type", &["03"], &["salary_supplement"]),
    ("others_allowance_type", &["03"], &["salary_supplement"]),
    (
        "job_assignment_system",
        &["02"],
        &["seconded_company", "reason_for_secondment"],
    ),
    ("age_limit", &["02"], &["age_limit_reason"]),
    (
        "gender_restrictions",
        &["02", "03", "04"],
        &["reason_of_gender_restrictions"],
    ),
    (
        "salary_form",
        &["06"],
        &["units_per_job", "working_hours_per_job"],
    ),
    ("salary_display_method", &["01"], &["maximum_salary"]),
    (
        "fixed_overtime_type",
        &["02"],
        &[
            "fixed_overtime_hours_display_method",
            "minimum_fixed_overtime_hour",
            "fixed_overtime_display_method",
            "minimum_fixed_overtime_pay",
            "is_pay_overtime",
        ],
    ),
    ("is_pay_overtime", &["0"], &["overtime_no_payment_reason"]),
    (
        "commuting_allowance_type",
        &["02"],
        &[
            "commuting_allowance_display_method",
            "lowest_commuting_allowance",
        ],
    ),
    (
        "others_allowance_type",
        &["02"],
        &["others_allowance_display_method", "lowest_others_allowance"],
    ),
    ("working_style", &["04"], &["working_style_others"]),
    (
        "is_probationary_period",
        &["02"],
        &["probationary_time", "probationary_salary"],
    ),
    (
        "probationary_salary",
        &["02"],
        &[
            "probationary_salary_form",
            "probationary_salary_display_method",
        ],
    ),
    (
        "remote_flg",
        &["0"],
        &[
            "working_location_id_jp",
            "working_location_postcode",
            "working_location_building_name",
        ],
    ),
];
fn writes(must: Must) -> Where {
    const TEXTS: &[&str] = &[
        "working_time_supplement",
        "salary_supplement",
        "description",
        "welfare",
        "holiday",
    ];
    match must {
        Must::Work => Where::Fields(&["description"]),
        Must::Scope => Where::Text(&["description"]),
        Must::Employment => Where::Fields(&["job_type"]),
        Must::Contract => Where::Elsewhere("雇用形態と合わせて cross で見る"),
        Must::Trial => Where::Fields(&["is_probationary_period"]),
        Must::Place => Where::Fields(&["remote_flg"]),
        Must::Hours => Where::Fields(&["working_time_supplement"]),
        Must::Break | Must::Overtime => Where::Text(TEXTS),
        Must::Holiday => Where::Fields(&["holiday"]),
        Must::Pay => Where::Fields(&["salary_form", "minimum_salary"]),
        Must::Insurance => Where::Fields(&[
            "social_insurance_health",
            "social_insurance_wp",
            "social_insurance_ei",
            "social_insurance_wc",
        ]),
        Must::Smoking => Where::Fields(&["smoking_section_type"]),
        Must::Company => Where::Elsewhere("アカウントに登録された会社名で出る"),
    }
}
fn cross(values: &Row) -> Vec<(&'static str, String)> {
    let get = |k: &str| values.get(k).map(|v| v.trim()).unwrap_or("");
    let mut out = Vec::new();
    for (key, codes, more) in WHEN {
        if codes.contains(&get(key)) {
            for k in *more {
                if get(k).is_empty() {
                    out.push((*k, "選んだ内容により、この項目が要ります。".to_owned()));
                }
            }
        }
    }
    if get("total_working_hours_hour").is_empty() && get("working_hours_hour").is_empty() {
        // どちらで書くかが決まっていなければ、そちらで止まっている。
        if !get("working_hours_display_method").is_empty() {
            out.push((
                "working_hours_hour",
                "総労働時間か実働時間のどちらかを入れてください。".into(),
            ));
        }
    }
    for (lo, hi) in [
        ("minimum_salary", "maximum_salary"),
        ("lowest_commuting_allowance", "limit_commuting_allowance"),
        ("lowest_others_allowance", "limit_others_allowance"),
    ] {
        if let (Some(a), Some(b)) = (number(get(lo)), number(get(hi))) {
            if a >= b {
                out.push((hi, "下限より大きい額にしてください。".into()));
            }
        }
    }
    if ["02", "03"].contains(&get("salary_display_method")) && !get("maximum_salary").is_empty() {
        out.push((
            "maximum_salary",
            "「範囲を指定する」のとき以外は空にしてください。".into(),
        ));
    }
    if get("fixed_overtime_type") == "01"
        && [
            "fixed_overtime_hours_display_method",
            "minimum_fixed_overtime_hour",
            "fixed_overtime_display_method",
            "minimum_fixed_overtime_pay",
        ]
        .iter()
        .any(|k| !get(k).is_empty())
    {
        out.push((
            "fixed_overtime_type",
            "「なし」なのに固定残業代の額か時間が入っています。".into(),
        ));
    }
    // 試用中の給与の額は、AirWork に入れる欄が無い（読むだけの項目）ので補足に書く。
    if get("probationary_salary") == "02" && !get("probationary_period_supplement").contains('円')
    {
        out.push((
            "probationary_period_supplement",
            "試用・研修中の給与が本採用と異なるときは、その額をここに書いてください。".into(),
        ));
    }
    // 額・時間・超えた分の支給の 3 つは、項目で書かないなら文で書く。
    let supplement = get("salary_supplement");
    if get("fixed_overtime_type") == "03"
        && !supplement.is_empty()
        && !(supplement.contains("固定残業")
            && supplement.contains('円')
            && supplement.contains("時間")
            && supplement.contains('超'))
    {
        out.push((
            "salary_supplement",
            "固定残業代の額・時間と、時間を超えた分を別に支給することを書いてください。".into(),
        ));
    }
    if PREFECTURES
        .iter()
        .position(|p| *p == get("working_location_prefecture"))
        .map(|i| format!("{:02}", i + 1))
        .is_none_or(|code| code != get("working_location_prefecture_jis_cd"))
        && !get("working_location_prefecture").is_empty()
    {
        out.push((
            "working_location_prefecture_jis_cd",
            "都道府県の番号と名前が合っていません。".into(),
        ));
    }
    let pay = number(get("minimum_salary"));
    let band = match get("salary_form") {
        "01" => Some(800..=5_000),
        "02" => Some(3_000..=50_000),
        "04" => Some(100_000..=1_500_000),
        "05" => Some(1_500_000..=20_000_000),
        _ => None,
    };
    if let (Some(pay), Some(band)) = (pay, band) {
        if !band.contains(&pay) {
            out.push((
                "minimum_salary",
                "給与形態に対して額の桁が合いません。".into(),
            ));
        }
    }
    if get("salary_form") == "01" {
        let wage = crate::listing_salary_check::min_wage(get("working_location_prefecture"));
        if let (Some(pay), Some(wage)) = (pay, wage) {
            if pay < wage {
                out.push((
                    "minimum_salary",
                    format!("最低賃金の {wage}円を下回っています。"),
                ));
            }
        }
    }
    // 番号で入れる項目。公式のコード一覧にある番号だけ。
    let codes: [(&'static str, &[&str]); 3] = [
        (
            "reason_of_gender_restrictions",
            match get("gender_restrictions") {
                "02" => &[
                    "01", "02", "03", "04", "05", "06", "07", "08", "51", "52", "53", "54", "55",
                    "56", "57", "58", "71",
                ],
                "03" => &["51", "52", "53", "54", "55", "56", "57", "58"],
                "04" => &["71"],
                _ => &[],
            },
        ),
        (
            "working_style_others",
            if get("job_type") == "3" {
                &["01", "02", "03"]
            } else {
                &["01", "02", "03", "04", "05", "06"]
            },
        ),
        (
            "overtime_no_payment_reason",
            &["01", "02", "03", "04", "05", "06"],
        ),
    ];
    for (key, allowed) in codes {
        if !get(key).is_empty() && !allowed.contains(&get(key)) {
            out.push((key, "AirWork の番号の一覧にない値です。".into()));
        }
    }
    out
}
fn rules(f: &Field, value: &str, _: &Source) -> Vec<String> {
    let mut out = Vec::new();
    if f.key == "title" {
        let bad: String = value
            .chars()
            .filter(|c| TITLE_SYMBOLS.contains(*c))
            .collect();
        if !bad.is_empty() {
            out.push(format!("職種名に使えない記号：{bad}"));
        }
    }
    if value.encode_utf16().count() > CELL_MAX {
        out.push("Excel の 1 つの欄に入る 32,767 字を超えています。".into());
    }
    let unfinished: Vec<&str> = [
        "確認中",
        "要確認",
        "TBD",
        "TODO",
        "ダミー",
        "（仮）",
        "(仮)",
    ]
    .into_iter()
    .filter(|w| f.options.is_empty() && value.contains(w))
    .collect();
    if !unfinished.is_empty() {
        out.push(format!(
            "書きかけの語が残っています：{}",
            unfinished.join("、")
        ));
    }
    if f.key == "working_location_postcode" && value.len() != 7 {
        out.push("郵便番号は 7 桁の数字で入れてください。".into());
    }
    static MAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^[^@\s]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$").expect("regex")
    });
    if f.key == "contact_email" && !MAIL.is_match(value) {
        out.push("メールアドレスの形ではありません。".into());
    }
    let digits = [
        "minimum_salary",
        "maximum_salary",
        "hires_number",
        "minimum_fixed_overtime_hour",
        "minimum_fixed_overtime_pay",
        "total_working_hours_time",
        "total_working_hours_hour",
        "total_working_hours_minute",
        "working_hours_hour",
        "working_hours_minute",
        "lowest_working_days",
        "working_location_postcode",
        "lowest_commuting_allowance",
        "limit_commuting_allowance",
        "lowest_others_allowance",
        "limit_others_allowance",
        "working_hours_per_job",
        "contact_phone",
    ];
    if digits.contains(&f.key) && !value.bytes().all(|b| b.is_ascii_digit()) {
        out.push("半角の数字だけで入れてください。".into());
    }
    out
}
/// 書き出す列の (見出し, 英名)。
pub(super) fn columns() -> Vec<(&'static str, &'static str)> {
    COLUMNS
        .lines()
        .filter_map(|l| {
            let key = l.rsplit_once('(')?.1.strip_suffix(')')?;
            Some((l, key))
        })
        .collect()
}
fn export(format: &str, values: &Row) -> anyhow::Result<File> {
    let get = |key: &str| values.get(key).map(String::as_str).unwrap_or("");
    let columns = columns();
    if format == "txt" {
        let mut w = csv::WriterBuilder::new()
            .delimiter(b'\t')
            .terminator(csv::Terminator::CRLF)
            .from_writer(Vec::new());
        w.write_record(columns.iter().map(|(label, _)| *label))?;
        w.write_record(columns.iter().map(|(_, key)| get(key)))?;
        return Ok(File {
            name: "airwork.txt".into(),
            mime: "text/plain; charset=utf-8",
            bytes: w.into_inner()?,
        });
    }
    let rows = [
        columns.iter().map(|(label, _)| *label).collect(),
        columns.iter().map(|(_, key)| get(key)).collect(),
    ];
    Ok(File {
        name: "airwork.xlsx".into(),
        mime: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        bytes: xlsx(&rows)?,
    })
}
