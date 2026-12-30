//! 電話 1 本を、決まった順番の段で判定する (試作 graph_judge.py v12 の移植。headless-crm-design §22)。
//!
//! 段: N1 接続 → N2 打診 → N3 入り → N4 返事 → N5 何の件。
//! MiniMax には各段で「事実の抜き出し」だけをさせ (発言番号・原文の一部・決まった選択肢)、
//! 項目の「できた / できていない / 該当なし」はコードが事実から決める。
//! 各段の答えはコードで検査し、決まりに合わなければ違反を添えて最大 2 回やり直させる。
//! 同じ違反が 2 回続いた段、やり直しても合わなかった段は「判定できない」で、その段に依る項目も「判定できない」。
//! 通信の失敗・1 回 180 秒の超過が続いたときは、判定全体を失敗にする (行ごと後で再試行)。
//!
//! プロンプトの文面・検査・コードの決め (正規表現・日付の計算・項目の導出) は試作と同じにしてある。
//! 直すときは試作と両方を直し、手元の照合 (正解との一致) を取り直す。

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::{Datelike, NaiveDate};
use fancy_regex::Regex;
use serde_json::{json, Map, Value};

use super::judge::extract_json;
use super::types::TalkTurn;

// ---------------------------------------------------------------------------
// 定数 (試作と同じ)
// ---------------------------------------------------------------------------

const WD: [&str; 7] = ["月", "火", "水", "木", "金", "土", "日"];
const MAX_TRIES: u32 = 3; // 最初 + やり直し 2 回
const N1_VOTES: usize = 3;
const N1_MAX_CALLS: usize = 4;
const TRANSPORT_TRIES: usize = 3;
const TRANSPORT_WAIT: [u64; 3] = [20, 60, 120];
/// 1 回の呼び出しの上限秒。超えたら 1 回だけ送り直す
pub const CALL_TIMEOUT_SECS: u64 = 180;
const RATE_WAIT_SECS: u64 = 60;

const ASK_KIND: [&str; 3] = ["用件の確認", "中身・相手・料金", "当てはまらない"];
const ANS: [&str; 2] = ["会社と目的まで答えた", "それ以外"];
const DEN: [&str; 2] = ["何度も聞き直した", "それ以外"];
const NEAR: [&str; 4] = ["今日", "明日", "明後日", "3〜7日後"];
const REPLY_TYPES: [&str; 9] = [
    "乗った",
    "具体的な断り",
    "漠然とした断り",
    "不在・休み・出張",
    "何の件",
    "不要・募集していない",
    "他社で足りている",
    "その他",
    "返事なし",
];
const ACTIONS: [&str; 8] = [
    "次の打診をした",
    "先方に選ばせた",
    "ぼかした時期を言った",
    "引いた・終えた",
    "説明を続けた",
    "次の時期・担当を聞いて終えた",
    "日程が決まった",
    "その他",
];
const PERSON_KINDS: [&str; 3] = ["取り次がれて出た", "最初から本人", "出ていない"];
const DEMAND_KINDS: [&str; 2] = [
    "募集・採用があるかを聞いた",
    "募集の中身（人数・職種・時期など）を聞いた",
];
const AIZUCHI_MAX: usize = 10;

/// 判定の値 (試作と同じ日本語)
pub const NG: &str = "判定できない";
pub const DONE: &str = "できた";
pub const NOT: &str = "できていない";
pub const NA: &str = "該当なし";
/// 判定する 10 項目 (checks.json の順)
pub const ITEMS: [&str; 10] = [
    "intro_prev_and_purpose",
    "intro_no_job_type",
    "first_offer_near",
    "first_offer_time",
    "no_demand_question",
    "specific_no_reoffer",
    "vague_busy_reoffer",
    "nanno_return",
    "nanno_content",
    "demand_denied_short",
];

fn re(p: &str) -> Regex {
    Regex::new(p).expect("talk review graph regex")
}

macro_rules! regex {
    ($name:ident, $p:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re($p));
    };
}

const ABSENT_WORD_SRC: &str = r"出社|営業所|別の(事務所|拠点|店)|席を?外|外し|会議|外出|出て(おり|い|る)|休み|不在|いません|いない|おりません|おらない|戻り|出張|手が離せ|対応中|電話中|接客|打ち合わせ|現場";
const NUM: &str = r"(\d{1,2}|[０-９]{1,2}|[一二三四五六七八九十]{1,3})";
const NUM_IN: &str = r"\d{1,2}|[０-９]{1,2}|[一二三四五六七八九十]{1,3}";

regex!(
    HANDOFF_WORD,
    r"待ち|待って|待たせ|確認い|代わ|変わ|かわ|替わ|つな|繋|確認し|呼んで|お呼び|回し|転送"
);
regex!(
    TIME_WORD,
    r"[ヶかカヵケ]月|前に|ほど前|くらい前|ぐらい前|以前|[0-9０-９一二三四五六七八九十]+\s*月|先日|先週|先月|今週|今月|昨日|おととい|この前|この間|前回の[0-9０-９]|夏|春|秋|冬|年末|年明け|去年|昨年|頃"
);
regex!(
    DEMAND_WORD,
    r"募集|採用|充足|人手|足りて|予定|求人(を|は|って)?(出|掲載)"
);
regex!(
    ASK_FORM,
    r"か[。、ねな]?\s*$|か[？?]|[？?]|ですかね|ますかね|でしょうか"
);
regex!(PURPOSE_WORD, r"採用|求人|募集|人材|人手|件");
regex!(
    OFFER_WORD,
    r"[0-9０-９一二三四五六七八九十]|週|今日|明日|明後日|あさって|来月|次月|今月|月内|年末|年明け|月曜|火曜|水曜|木曜|金曜|土曜|日曜|月火|火水|水木|木金|曜|午前|午後|朝|夕方|ご都合|いつ|何日|何時|お時間|日程|日にち|時期|タイミング|スケジュール|カレンダー|空いて|どちら|どれ"
);
regex!(
    CALLBACK_WORD,
    r"(かけ|お電話|ご連絡|折り?返|掛け)(たら|れば|し|直|ます)"
);
regex!(
    TIME_RE,
    r"(\d{1,2}|[一二三四五六七八九十]{1,3})\s*時(?!間|期|点|代|々)|\d{1,2}[:：]\d{2}|午[前後]\s*[0-9一二三四五六七八九十]"
);
regex!(ASCII_RUN, r"[A-Za-z]+");
regex!(NORM_DROP, r"[\s、。，．,.!?！？「」『』（）()・…ー〜~\-]");
static DAY_RE: LazyLock<Regex> =
    LazyLock::new(|| re(&format!(r"{NUM}\s*日(?!曜|間|程|中|後|前|々|頃に?お電話)")));
regex!(
    NEG_AFTER,
    r"^.{0,10}(難し|無理|以外|除|ダメ|だめ|埋ま|厳し)"
);
regex!(
    WD_RE,
    r"([月火水木金土日])曜|(?:再来週|来週|今週)の?([月火水木金土日])(?=[月火水木金土日]|か|と|、|・|あたり|ぐらい|くらい|辺)"
);
regex!(
    ACCEPT,
    r"大丈夫|お願い|いいですよ|いいよ|空いて|なら|わかりました|OK|オッケー|構いません"
);
regex!(REFUSE, r"難し|無理|ちょっと|忙し|厳し|ダメ|だめ");
regex!(WEEK_MONTH, r"週|月");
regex!(WIDE_PERIOD, r"週|月内|年末|年明け|月頭|月末|上旬|中旬|下旬");
regex!(
    CHANGED_STRONG,
    r"(お?電話|でんわ)\s*(代|変|替|か)?[わかあ]りました|(^|[。、\s]|はい|では|それでは|もしもし)、?\s*(代|変|替)わりました"
);
regex!(RETURN_WORD, r"待たせ");
regex!(HOLD, r"シンギング|ボウル");
static ABSENT_FIX: LazyLock<Regex> =
    LazyLock::new(|| re(&ABSENT_WORD_SRC.replace("|いません|", "|(?<![すさ])いません|")));
regex!(HOLD_HELLO, r"もしもし|です|と申します");
// 受付の止め (2026-12-16 ユーザー決定: 受付が名乗らず・取り次がずに会社として答えた電話は「担当者と話せていない」)
// 言葉は 2026-12-17 に本番の 12/16 の 1,039 本で読み合わせて足した (`reception_gate`)
regex!(
    REQ_PERSON,
    r"いらっしゃ|おられ|お手すき|手すき|お手数き|お手つき|ご在席|在席|おつなぎ|お繋ぎ|戻り(ありました|ですか|でしょうか|あります)|お戻り|戻られ|(さん|様|さま|方|社長|部長|課長|所長|専務|常務)[はって]?[^。？?]{0,6}(いますか|おりますか|お見えですか)|(様|さま|さん|社長|部長|課長|所長|専務|常務|代表|担当[^。？?]{0,6})[をに、\s]?お願い(でき|いたし|します|致し)|宛て(に|で)"
);
// 名乗り (最初の返事以外)
regex!(
    SELF_ID,
    r"(私|わたし|わたくし|僕|自分)(?!ども|では|の方|から|が(お伝え|伝え|確認|代わり|お預か|預か))|本人です"
);
// 名乗り (最初の返事。「ですけれども、どういったご用件でしょうか」も本人)
regex!(
    SELF_ID_FIRST,
    r"(私|わたし|わたくし|僕|自分)(?!ども|では|の方|から|が(お伝え|伝え|確認|代わり|お預か|預か))|本人です|^(はい[、。]?\s*)?(です|でございます)(けれども|けれど|けど|が)"
);
regex!(
    ASK_YOUKEN,
    r"用件|どういう件|どういった件|どのような件|どういったこと|何の件|何のですか|何の(お電話|ご用)|どちら様|どういうご用|どういった内容|どのような内容|ご相談|ご提案|(営業|セールス)の?お電話|お電話でしょうか|件(とか)?でしょうか|ご伝言|どういう(お話|こと)|どういった(お話|こと)|どのような(お話|こと)|どういった(ご意見|ご用)|(ご用件|内容|件)を.{0,8}(お伺い|お聞き|伺)"
);
// 受付が伝える不在 (「申し訳ございません」は不在にしない)
regex!(
    GATE_ABSENT,
    r"出社|営業所|別の(事務所|拠点|店)|席を?外|外し|会議|外出|出て(おり|い|る)|休み|不在|(?<![すさざ])いません|いない|おりません|おらない|戻り|戻って(い|な|お)|戻らな|出張|手が離せ|対応中|電話中|接客|打ち合わせ|現場|育休|産休|在宅|休暇|休職|葬儀|帰宅|退社|退職|異動|移動に|辞め|来客|講習|研修|面接中|商談中|出ない|出られ(ない|ません)|つながらない|繋がらない|つながりません"
);
// 名前・社名の聞き直し (最初の返事なら次の返事を見る)
regex!(
    NAME_Q,
    r"もう一度|お名前|御社名|社名|会社名|どちら(さん|様|さま)"
);
// 営業が「お声で気づかず」= 出た人が本人だった
regex!(RECOG, r"お声(で|に)?(気づ|気付|きづ|聞か|聞き)|お声だけで");
// 取り次ぎ (受付の止めで使う。過去の「確認しましたところ」は入れない)
regex!(
    GATE_HANDOFF,
    r"待ち|待って|待たせ|確認(いた)?しま(す|すね|すので)|確認して(き|まい|参)|代わ|変わ|かわり|替わ|つな|繋|呼んで|お呼び|回し|転送"
);
// 取り次ぎの後に飛ばす発言 (句読点を除いて見る)
regex!(
    GATE_SKIP,
    r"よろしい(です|でしょう)か|お待ち|少々|(様|さん|さま)ですね|でお間違い|失礼(します|いたします)|よろし(く)?(お願い)?いたします|シンギング|ボウ"
);
// 「いるタイミングでおつなぎできる」のような、これからの取り次ぎ (今の取り次ぎではない)
regex!(
    GATE_HYPO,
    r"(つな|繋|回|お呼び|代わ)[^。]{0,6}(でき|られ)|タイミング"
);
// 1 つの発言の中で「お待ちください。もしもし」と本人が続いた
regex!(
    HOLD_THEN_HELLO,
    r"(待って|待ち|お待ち)[^。？?]*[。？?、]\s*(あ、?\s*)?もしもし"
);
// 取り次ぎの後に受付が戻って会社として断った (2026-12-17 の 7 版目)
regex!(GATE_REFUSE, r"お断り(する|して|させ)");
// 取り次ぎの後に出た人の名乗り
regex!(
    GATE_HELLO,
    r"もしもし|[^様]です[。、！!]?$|と申します|でございます[。、]?$"
);
regex!(JA, r"[぀-ヿ一-鿿]");
regex!(
    EMPLOY_ONLY,
    r"^(?:[、。\s]|正社員|社員|パート|アルバイト|バイト|派遣|契約社員|従業員|スタッフ|人材|中途|新卒|さん|様|の|方|たち|職員)+$"
);
regex!(
    PERSON_Q,
    r"担当|窓口|どなた|責任者|いらっしゃいます|おられます|お手すき|ご判断"
);
regex!(DQ_KEEP, r"募集(され|して|は)|予定(は|って)|充足");
regex!(RECENT, r"先週|今週|昨日|おととい|一昨日|今朝|先ほど|さっき");
regex!(
    LONG_AGO,
    r"[ヶかカヵケ]月|夏|春|秋|冬|去年|昨年|年明け|以前|だいぶ|半年"
);
regex!(VAGUE_PREV, r"先日|この前|この間|前回");
regex!(LONG_HINT, r"久しぶり|ご無沙汰|だいぶ前|かなり前|しばらく");
static MONTH_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"(?<![ヶかカヵケ0-9０-９一二三四五六七八九十])({NUM_IN})\s*月(?:の?\s*({NUM_IN})\s*日)?"
    ))
});
regex!(
    NO_DEMAND,
    r"(募集|募所|採用|求人)(は|を|も|って)?(特に)?(して|しており|しとら|やって|出して|かけて)?(い)?(ない|ません|おりません|おらん|ないです)|充足|足りて(る|い|ます)|(採用|募集).{0,4}予定(は|も)?(ない|無い|ありません|ございません)"
);
// 合意の発言に入っていたら断りとみなす言葉 (N6)
regex!(
    N6_REFUSE,
    r"間に合って|いらな|いりません|要らな|不要|お断り|難しい|無理|ので結構|から結構|けど結構"
);
// N6: 合意とした発言の直後の営業の発言が電話を終えるだけなら、了承ではなく断り (2026-12-30 の抜き打ち検査)
regex!(
    N6_CLOSE,
    r"失礼(します|いたします|致します|しま)|改めて?(ご連絡|お電話|させて|ます)|タイミング(を)?改め|また(ご連絡|お電話|改め|機会)|機会(が|ございましたら|ありましたら)|ご対応いただき"
);
// N6: 合意の後の確認 (日時の復唱・Zoom・メール・当日など)
regex!(
    N6_CONFIRM,
    r"ズーム|[zZＺ][oOｏ][oOｏ][mMｍ]|URL|ＵＲＬ|url|リンク|メール|アドレス|招待|お送り|送らせ|当日|その日|オンライン|ご訪問|伺い|お打ち合わせ|お待ちして"
);
// N6: 担当者の在席を聞いただけの言い方 (商談の日時ではない)
regex!(
    N6_PRESENCE,
    r"いらっしゃ|おられ|ご在席|在席|お戻り|戻られ|お見え|戻って(き|こ|い)"
);
regex!(
    DAY_NAMED,
    r"今日|本日|明日|明後日|あさって|[月火水木金土日]曜|月火|火水|水木|木金|午前|午後|その日|その時間"
);

fn hit(r: &Regex, s: &str) -> bool {
    r.is_match(s).unwrap_or(false)
}

const COMMON: &str = "決まり:
- あなたの仕事は、下の文字起こしから「事実」を抜き出すことだけ。良い悪いの評価はしない。
- 発言番号は、渡した範囲の中の番号だけを使う。範囲の外の番号・存在しない番号は書かない。
- quote には、その発言番号の発言の文字をそのまま（一字も変えずに）一部分だけ写す。言い換え・要約・補いはしない。
- 選択肢がある項目は、必ず選択肢の中の文字列をそのまま 1 つ選ぶ。
- 決めた JSON の形以外のキーは書かない。説明やコードブロックは付けず、JSON だけを返す。";

const BOUNDARY: &str = "- 返事の種類の境目（迷ったらこれで決める）:
  ・具体的な断り = 打診された日・曜日・時間帯（今日・明日・〇曜・午前・午後・その日・その時間）を名指しして断った、またはその日時に予定（会議・打ち合わせ・来客・接客・面接・外出・出張）が入っていると言った。理由が出張・外出でも、打診された日を名指しして断ったならこちら（「月火はちょっと、福岡で」「本日立て込んでおりまして」「予定が入ってる」）。
  ・打診された日・時間への返事として「難しい」「時間がない」「ちょっと忙しい」とだけ言い、その日より広い期間（今週・今月・しばらく・年末まで など）に触れていないなら、具体的な断り（その日を断った）。
  ・漠然とした断り = 日時の予定を言わずに「忙しい」「時間がない」「タイミングがつかめない」、または週・月・年末など日より大きいくくりで断った（「今週は」「今月はバタバタ」「年末は厳しい」「年明けも 1 月は無理」）。
  ・不在・休み・出張 = 打診された日に限らず、担当者が今いない・しばらく休み・出張続きで話せないと言った。
  ・不要・募集していない = 「募集していない」「充足している」「採用の予定は無い」「（前回から）変わっていない」のように、日程ではなく需要を否定した。「ちょっと」が付いていても需要の否定ならこちら。
  ・他社で足りている = 他の媒体・会社・一般募集で今募集している・間に合っていると言った。
  ・乗った = その日時で良い、または断らずに先方から別の日を挙げて応じた（「やったらもう七日やね」「十日なら」）。断りと別の日の提案が同じ返事にあるとき（「今日は無理やね。来週。」）は具体的な断り。
  ・先方の返事が複数の発言に分かれているときは、全部をつなげて 1 つの返事として読む。";

// ---------------------------------------------------------------------------
// 小さな道具 (試作の関数と同じ動き)
// ---------------------------------------------------------------------------

/// Python の repr に近い形 (違反の文に使う)
fn py_str_list<S: AsRef<str>>(xs: &[S]) -> String {
    let v: Vec<String> = xs.iter().map(|s| format!("'{}'", s.as_ref())).collect();
    format!("[{}]", v.join(", "))
}

fn py_repr(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.into(),
        Some(Value::String(s)) => format!("'{s}'"),
        Some(x) => x.to_string(),
    }
}

fn head(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn tail_chars(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    c[c.len().saturating_sub(n)..].iter().collect()
}

pub fn has_time(s: &str) -> bool {
    hit(&TIME_RE, s)
}

fn kanji_d(c: &str) -> Option<i64> {
    Some(match c {
        "一" => 1,
        "二" => 2,
        "三" => 3,
        "四" => 4,
        "五" => 5,
        "六" => 6,
        "七" => 7,
        "八" => 8,
        "九" => 9,
        _ => return None,
    })
}

/// 一〜三十一 の漢数字を数にする
fn kanji_num(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    if let Some((a, b)) = s.split_once('十') {
        let t = if a.is_empty() { Some(1) } else { kanji_d(a) };
        let u = if b.is_empty() { Some(0) } else { kanji_d(b) };
        return Some(t? * 10 + u?);
    }
    if s.chars().count() == 1 {
        kanji_d(s)
    } else {
        None
    }
}

fn zen_to_han(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap_or(c),
            _ => c,
        })
        .collect()
}

fn to_int(s: &str) -> Option<i64> {
    let z = zen_to_han(s);
    if !z.is_empty() && z.chars().all(|c| c.is_ascii_digit()) {
        z.parse().ok()
    } else {
        kanji_num(&z)
    }
}

/// quote の中に、日付 d が数字か漢数字で書いてあるか
fn day_in(d: i64, q: &str) -> bool {
    static DIG: LazyLock<Regex> = LazyLock::new(|| re(r"\d{1,2}"));
    static KAN: LazyLock<Regex> = LazyLock::new(|| re(r"[一二三四五六七八九十]{1,3}"));
    let z = zen_to_han(q);
    if DIG
        .find_iter(&z)
        .flatten()
        .any(|m| to_int(m.as_str()) == Some(d))
    {
        return true;
    }
    KAN.find_iter(&z)
        .flatten()
        .any(|m| kanji_num(m.as_str()) == Some(d))
}

/// 句読点・記号・空白を除き、全角半角をそろえる
fn norm_text(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    let z: String = s.nfkc().collect();
    NORM_DROP.replace_all(&z, "").into_owned()
}

fn strip_ascii(s: &str) -> String {
    ASCII_RUN.replace_all(s, "").replace(' ', "")
}

fn aizuchi(t: &GTurn) -> bool {
    norm_text(&t.text).chars().count() <= AIZUCHI_MAX
        && !t.text.contains('?')
        && !t.text.contains('？')
}

pub fn ja_ratio(turns: &[TalkTurn]) -> f64 {
    let s: String = turns.iter().map(|t| t.text.as_str()).collect();
    let n = JA.find_iter(&s).flatten().count();
    n as f64 / (s.chars().count().max(1)) as f64
}

// ---- difflib.SequenceMatcher(None, a, b).ratio() の移植 ----

fn longest_match(
    a: &[char],
    b2j: &HashMap<char, Vec<usize>>,
    b: &[char],
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
    let mut j2len: HashMap<usize, usize> = HashMap::new();
    for (i, ai) in a.iter().enumerate().take(ahi).skip(alo) {
        let mut new: HashMap<usize, usize> = HashMap::new();
        if let Some(js) = b2j.get(ai) {
            for &j in js {
                if j < blo {
                    continue;
                }
                if j >= bhi {
                    break;
                }
                let k = j
                    .checked_sub(1)
                    .and_then(|p| j2len.get(&p))
                    .copied()
                    .unwrap_or(0)
                    + 1;
                new.insert(j, k);
                if k > bestsize {
                    besti = i + 1 - k;
                    bestj = j + 1 - k;
                    bestsize = k;
                }
            }
        }
        j2len = new;
    }
    while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
        besti -= 1;
        bestj -= 1;
        bestsize += 1;
    }
    while besti + bestsize < ahi
        && bestj + bestsize < bhi
        && a[besti + bestsize] == b[bestj + bestsize]
    {
        bestsize += 1;
    }
    (besti, bestj, bestsize)
}

fn seq_ratio(a: &[char], b: &[char]) -> f64 {
    let n = b.len();
    let mut b2j: HashMap<char, Vec<usize>> = HashMap::new();
    for (i, c) in b.iter().enumerate() {
        b2j.entry(*c).or_default().push(i);
    }
    if n >= 200 {
        let ntest = n / 100 + 1;
        b2j.retain(|_, v| v.len() <= ntest);
    }
    let mut queue = vec![(0, a.len(), 0, n)];
    let mut m = 0usize;
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest_match(a, &b2j, b, alo, ahi, blo, bhi);
        if k > 0 {
            m += k;
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    let t = a.len() + n;
    if t == 0 {
        1.0
    } else {
        2.0 * m as f64 / t as f64
    }
}

/// t の中で q に最も近い部分との一致の度合い (0〜1)
fn near_in(q: &str, t: &str) -> f64 {
    let q: Vec<char> = q.chars().collect();
    let t: Vec<char> = t.chars().collect();
    let l = q.len() as i64;
    let mut best = 0.0f64;
    for w in [l - 2, l - 1, l, l + 1, l + 2] {
        if w <= 0 {
            continue;
        }
        let w = w as usize;
        let end = (t.len() as i64 - w as i64 + 1).max(1) as usize;
        for i in 0..end {
            let lo = i.min(t.len());
            let hi = (i + w).min(t.len());
            let r = seq_ratio(&q, &t[lo..hi]);
            if r > best {
                best = r;
            }
        }
    }
    best
}

// ---- 日付 ----

fn add_month(y: i32, m: u32) -> (i32, u32) {
    if m == 12 {
        (y + 1, 1)
    } else {
        (y, m + 1)
    }
}

fn when_of(today: NaiveDate, target: NaiveDate) -> &'static str {
    let n = (target - today).num_days();
    match n {
        0 => "今日",
        1 => "明日",
        2 => "明後日",
        3..=7 => "3〜7日後",
        n if n >= 8 => "8日以上後",
        _ => "特定できない",
    }
}

/// quote から日・曜日・相対の言葉を読む。否定された日 (「二日の午後は難しい」) は使わない
fn parse_parts(q: &str) -> (Option<i64>, Option<String>, Option<&'static str>) {
    let mut day = None;
    for m in DAY_RE.captures_iter(q).flatten() {
        let all = m.get(0).unwrap();
        let d = to_int(m.get(1).map_or("", |x| x.as_str()));
        let prev = q[..all.start()].chars().last();
        let Some(d) = d else { continue };
        if !(1..=31).contains(&d) || prev == Some('何') {
            continue;
        }
        let after = &q[all.end()..];
        if hit(&NEG_AFTER, after) || after.chars().take(2).collect::<String>() == "の週" {
            continue;
        }
        day = Some(d);
        break;
    }
    let wd = WD_RE.captures(q).ok().flatten().and_then(|c| {
        c.get(1)
            .or_else(|| c.get(2))
            .map(|x| x.as_str().to_string())
    });
    const REL_MAP: [(&str, &str); 10] = [
        ("再来週", "再来週"),
        ("来週", "来週"),
        ("今週", "今週"),
        ("来月", "来月"),
        ("今月", "今月"),
        ("明後日", "明後日"),
        ("あさって", "明後日"),
        ("明日", "明日"),
        ("本日", "今日"),
        ("今日", "今日"),
    ];
    let rel = REL_MAP.iter().find(|(k, _)| q.contains(k)).map(|(_, v)| *v);
    (day, wd, rel)
}

/// 打診の形・何日後か・その日。日付は相対の言葉より優先、当日の曜日は来週、時刻だけの打診は直前の打診の日を継ぐ
fn form_when(
    today: NaiveDate,
    day: Option<i64>,
    weekday: Option<&str>,
    rel: Option<&str>,
    text: &str,
    prev_target: Option<NaiveDate>,
) -> (&'static str, &'static str, Option<NaiveDate>) {
    let mut target = None;
    if let Some(day) = day {
        let (mut y, mut m) = (today.year(), today.month());
        if day < today.day() as i64 {
            (y, m) = add_month(y, m);
        }
        if rel == Some("来月") {
            (y, m) = add_month(y, m);
        }
        target = NaiveDate::from_ymd_opt(y, m, day as u32);
    } else if let Some(r @ ("今日" | "明日" | "明後日")) = rel {
        let d = match r {
            "今日" => 0,
            "明日" => 1,
            _ => 2,
        };
        target = Some(today + chrono::Duration::days(d));
    } else if let Some(w) = weekday {
        let wi = WD.iter().position(|x| *x == w).unwrap_or(0) as i64;
        let tw = today.weekday().num_days_from_monday() as i64;
        let monday = today - chrono::Duration::days(tw);
        target = Some(match rel {
            Some("来週") => monday + chrono::Duration::days(7 + wi),
            Some("再来週") => monday + chrono::Duration::days(14 + wi),
            _ => {
                let mut delta = (wi - tw).rem_euclid(7);
                if delta == 0 {
                    delta = 7;
                }
                today + chrono::Duration::days(delta)
            }
        });
    } else if has_time(text) && prev_target.is_some() && !hit(&WEEK_MONTH, text) {
        target = prev_target;
    }
    if let Some(t) = target {
        let form = if has_time(text) {
            "日と時刻"
        } else {
            "日だけ"
        };
        return (form, when_of(today, t), Some(t));
    }
    if matches!(rel, Some("今週" | "来週" | "再来週" | "今月" | "来月")) || hit(&WIDE_PERIOD, text)
    {
        return ("週・月だけ", "特定できない", None);
    }
    ("先方に選ばせる", "特定できない", None)
}

/// 前回の時期を、電話の日から数えて決める
fn decide_ago(q: &str, intro: &str, today: NaiveDate) -> &'static str {
    if hit(&RECENT, q) {
        return "今週・先週";
    }
    let m = MONTH_RE.captures(q).ok().flatten();
    if q.contains("先月") || m.is_some() {
        let (mo, d) = match &m {
            Some(c) => (
                to_int(c.get(1).map_or("", |x| x.as_str())),
                c.get(2).and_then(|x| to_int(x.as_str())),
            ),
            None => {
                let p = today.month() as i64 - 1;
                (Some(if p == 0 { 12 } else { p }), None)
            }
        };
        let Some(mo) = mo.filter(|m| (1..=12).contains(m)) else {
            return "分からない";
        };
        let y = if mo <= today.month() as i64 {
            today.year()
        } else {
            today.year() - 1
        };
        if let Some(d) = d.filter(|d| *d != 0) {
            return match u32::try_from(d)
                .ok()
                .and_then(|d| NaiveDate::from_ymd_opt(y, mo as u32, d))
            {
                Some(dd) => {
                    if (today - dd).num_days() <= 14 {
                        "今週・先週"
                    } else {
                        "それより前"
                    }
                }
                None => "分からない",
            };
        }
        if mo == today.month() as i64 {
            return "分からない";
        }
        let last = if mo != 12 {
            NaiveDate::from_ymd_opt(y, mo as u32 % 12 + 1, 1).unwrap() - chrono::Duration::days(1)
        } else {
            NaiveDate::from_ymd_opt(y, 12, 31).unwrap()
        };
        return if (today - last).num_days() <= 14 {
            "分からない"
        } else {
            "それより前"
        };
    }
    if hit(&LONG_AGO, q) {
        return "それより前";
    }
    if hit(&VAGUE_PREV, q) {
        return if hit(&LONG_HINT, intro) {
            "それより前"
        } else {
            "分からない"
        };
    }
    "分からない"
}

// ---------------------------------------------------------------------------
// 呼び出し
// ---------------------------------------------------------------------------

/// 1 回の呼び出しの失敗
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatError {
    /// 1 回の上限 (180 秒) を超えた
    Timeout,
    /// 429 (利用上限)。全体で待つ
    Rate,
    /// そのほかの通信・HTTP の失敗 (短い記号だけ。本文・鍵は含まない)
    Transport(String),
}

/// メッセージの並び (role, content) を送り、応答の本文を返すもの。中で送り直さない
pub trait Chat: Send + Sync {
    fn chat(
        &self,
        messages: &[(String, String)],
        max_tokens: u32,
    ) -> impl std::future::Future<Output = Result<String, ChatError>> + Send;
}

/// 判定全体を止める失敗 (通信が続けて失敗した・上限を 2 回超えた)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Abort(pub String);

/// 429 のあと、全部の呼び出しがこの時刻まで待つ
static RATE_UNTIL: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));

fn rate_wait_left() -> Option<Duration> {
    let g = RATE_UNTIL.lock().unwrap();
    g.and_then(|u| u.checked_duration_since(Instant::now()))
}

fn rate_hit() {
    let mut g = RATE_UNTIL.lock().unwrap();
    let u = Instant::now() + Duration::from_secs(RATE_WAIT_SECS);
    *g = Some(g.map_or(u, |x| x.max(u)));
}

// ---------------------------------------------------------------------------
// 1 本の判定
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct GTurn {
    n: i64,
    sp: &'static str,
    text: String,
}

/// 段ごとの記録 (呼び出し回数・違反・直したこと)
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct NodeLog {
    pub node: String,
    pub calls: u32,
    pub violations: Vec<Value>,
    pub repairs: Vec<String>,
    pub status: String,
    pub sec: f64,
}

/// 判定の結果。items は ITEMS の id → 判定の値 (日本語)
#[derive(Debug, Clone)]
pub struct GraphResult {
    pub items: Vec<(String, String)>,
    pub why: HashMap<String, String>,
    pub facts: Value,
    pub log: Vec<NodeLog>,
}

type Check<'a> =
    dyn FnMut(&Ctx, &mut Value, &mut Vec<String>) -> Result<Value, Vec<String>> + Send + 'a;

struct Ctx {
    turns: Vec<GTurn>,
    by_n: HashMap<i64, usize>,
    last: i64,
    date: NaiveDate,
}

impl Ctx {
    fn t(&self, n: i64) -> Option<&GTurn> {
        self.by_n.get(&n).map(|i| &self.turns[*i])
    }
    fn text(&self, n: i64) -> &str {
        self.t(n).map_or("", |t| t.text.as_str())
    }

    fn block(&self, a: i64, b: i64) -> String {
        let rows: Vec<String> = self
            .turns
            .iter()
            .filter(|t| a <= t.n && t.n <= b)
            .map(|t| format!("{}. {}: {}", t.n, t.sp, t.text))
            .collect();
        format!(
            "<文字起こし 発言{a}〜{b}>\n{}\n</文字起こし>",
            rows.join("\n")
        )
    }

    fn keys(&self, obj: &Value, want: &[&str], wh: &str) -> Vec<String> {
        let Some(o) = obj.as_object() else {
            return vec![format!("{wh} は JSON のオブジェクトにする")];
        };
        let mut errs = vec![];
        let mut extra: Vec<&String> = o.keys().filter(|k| !want.contains(&k.as_str())).collect();
        extra.sort();
        if !extra.is_empty() {
            errs.push(format!(
                "{wh} に決めていないキー {} がある。キーは {} だけ",
                py_str_list(&extra),
                py_str_list(want)
            ));
        }
        let mut miss: Vec<&str> = want
            .iter()
            .copied()
            .filter(|k| !o.contains_key(*k))
            .collect();
        miss.sort();
        if !miss.is_empty() {
            errs.push(format!(
                "{wh} に {} が無い。無いときも null で書く",
                py_str_list(&miss)
            ));
        }
        errs
    }

    fn turn_ref(&self, n: Option<&Value>, lo: i64, hi: i64, sp: &str, wh: &str) -> Vec<String> {
        let Some(n) = n.and_then(as_int) else {
            return vec![format!(
                "{wh} の発言番号は整数にする（今は {}）",
                py_repr(n)
            )];
        };
        if !(lo <= n && n <= hi) {
            return vec![format!("{wh} の発言番号 {n} は範囲 {lo}〜{hi} の外")];
        }
        let Some(t) = self.t(n) else {
            return vec![format!("{wh} の発言番号 {n} は存在しない")];
        };
        if !sp.is_empty() && t.sp != sp {
            return vec![format!(
                "{wh} の発言 {n} は「{}」の発言。「{sp}」の発言の番号にする",
                t.sp
            )];
        }
        vec![]
    }

    fn quote_ok(
        &self,
        n: Option<&Value>,
        q: Option<&Value>,
        wh: &str,
        rep: &mut Vec<String>,
    ) -> Vec<String> {
        let Some(q) = q.and_then(Value::as_str).filter(|q| !q.trim().is_empty()) else {
            return vec![format!("{wh} の quote が空")];
        };
        let Some(t) = n.and_then(as_int).and_then(|n| self.t(n)) else {
            return vec![];
        };
        let t = &t.text;
        if t.contains(q.trim()) {
            return vec![];
        }
        let sa = strip_ascii(q);
        if !hit(&ASCII_RUN, t) && !sa.is_empty() && t.replace(' ', "").contains(&sa) {
            rep.push(format!("{wh}: quote の英字を除いて照合"));
            return vec![];
        }
        let (nq, nt) = (norm_text(q), norm_text(t));
        if !nq.is_empty() && nt.contains(&nq) {
            rep.push(format!("{wh}: quote を句読点・記号を除いて照合"));
            return vec![];
        }
        if nq.chars().count() >= 8 && near_in(&nq, &nt) >= 0.92 {
            rep.push(format!("{wh}: quote を 1〜2 字の違いまで許して照合"));
            return vec![];
        }
        let n = n.and_then(as_int).unwrap_or(0);
        vec![format!(
            "{wh} の quote「{}」が発言 {n} の文字の中にそのまま無い。発言 {n} の文字を一字も変えずに写す",
            head(q, 40)
        )]
    }
}

fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn enum_err(v: Option<&Value>, options: &[&str], wh: &str) -> Vec<String> {
    if v.and_then(Value::as_str)
        .is_some_and(|s| options.contains(&s))
    {
        vec![]
    } else {
        vec![format!(
            "{wh} は {} のどれか（今は {}）",
            py_str_list(options),
            py_repr(v)
        )]
    }
}

/// 選択肢の崩れを直す: 英字を除いて一致、または先頭が一致する選択肢がちょうど 1 つなら、それにする
fn fix_enum(x: &mut Value, key: &str, options: &[&str], wh: &str, rep: &mut Vec<String>) {
    let Some(o) = x.as_object_mut() else { return };
    let Some(v) = o.get(key).and_then(Value::as_str).map(str::to_string) else {
        return;
    };
    if options.contains(&v.as_str()) {
        return;
    }
    let c = strip_ascii(&v).replace('和', "と");
    let mut hits: Vec<&str> = options.iter().copied().filter(|o| *o == c).collect();
    if hits.is_empty() {
        hits = options
            .iter()
            .copied()
            .filter(|o| !c.is_empty() && o.starts_with(&c))
            .collect();
    }
    if hits.len() == 1 {
        rep.push(format!("{wh}: '{v}' を '{}' に直した", hits[0]));
        o.insert(key.into(), json!(hits[0]));
    }
}

fn get<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.get(k).filter(|x| !x.is_null())
}

fn turn_of(v: Option<&Value>) -> Option<i64> {
    v.and_then(|x| x.get("turn")).and_then(as_int)
}

fn s_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

pub struct Harness<'c, C: Chat> {
    chat: &'c C,
    ctx: Ctx,
    log: Vec<NodeLog>,
}

impl<'c, C: Chat> Harness<'c, C> {
    fn new(chat: &'c C, turns: &[TalkTurn], date: NaiveDate) -> Self {
        let turns: Vec<GTurn> = turns
            .iter()
            .map(|t| GTurn {
                n: t.n as i64,
                sp: if t.speaker == "rep" { "営" } else { "先" },
                text: t.text.clone(),
            })
            .collect();
        let by_n = turns.iter().enumerate().map(|(i, t)| (t.n, i)).collect();
        let last = turns.last().map_or(0, |t| t.n);
        Self {
            chat,
            ctx: Ctx {
                turns,
                by_n,
                last,
                date,
            },
            log: vec![],
        }
    }

    fn skip(&mut self, name: &str) {
        self.log.push(NodeLog {
            node: name.into(),
            status: "ok".into(),
            ..Default::default()
        });
    }

    /// 1 段の呼び出しとやり直し。決まりに合わなければ Ok(None) (その段は判定できない)
    async fn ask(
        &mut self,
        name: &str,
        prompt: &str,
        max_tokens: u32,
        check: &mut Check<'_>,
    ) -> Result<Option<Value>, Abort> {
        let mut rec = NodeLog {
            node: name.into(),
            status: "ok".into(),
            ..Default::default()
        };
        let mut msgs: Vec<(String, String)> = vec![("user".into(), prompt.to_string())];
        let mut prev: Option<Vec<String>> = None;
        let t0 = Instant::now();
        let (mut timeouts, mut transport) = (0u32, 0usize);
        let mut i = 0u32;
        let mut result = None;
        while i < MAX_TRIES {
            i += 1;
            rec.calls += 1;
            if let Some(w) = rate_wait_left() {
                tokio::time::sleep(w).await;
            }
            let text = match self.chat.chat(&msgs, max_tokens).await {
                Ok(t) => t,
                Err(ChatError::Timeout) => {
                    timeouts += 1;
                    if timeouts > 1 {
                        self.log.push(rec);
                        return Err(Abort("timeout".into()));
                    }
                    rec.calls -= 1;
                    i -= 1;
                    continue;
                }
                Err(ChatError::Rate) => {
                    rate_hit();
                    if let Some(w) = rate_wait_left() {
                        tokio::time::sleep(w).await;
                    }
                    rec.calls -= 1;
                    i -= 1;
                    continue;
                }
                Err(ChatError::Transport(e)) => {
                    transport += 1;
                    if transport > TRANSPORT_TRIES {
                        self.log.push(rec);
                        return Err(Abort(e));
                    }
                    let w = TRANSPORT_WAIT[transport.min(TRANSPORT_WAIT.len()) - 1];
                    tokio::time::sleep(Duration::from_secs(w)).await;
                    rec.calls -= 1;
                    i -= 1;
                    continue;
                }
            };
            let errs = match extract_json(&text) {
                None => vec!["JSON として読めない".to_string()],
                Some(mut obj) => {
                    let mut rep = vec![];
                    let r = check(&self.ctx, &mut obj, &mut rep);
                    rec.repairs = rep;
                    match r {
                        Ok(v) => {
                            result = Some(v);
                            break;
                        }
                        Err(e) => e,
                    }
                }
            };
            rec.violations.push(json!(errs));
            let mut sorted = errs.clone();
            sorted.sort();
            if prev.as_ref().is_some_and(|p| *p == sorted) {
                rec.status = "failed".into();
                break;
            }
            prev = Some(sorted);
            if i < MAX_TRIES {
                let fix: Vec<String> = errs.iter().map(|e| format!("- {e}")).collect();
                msgs.push(("assistant".into(), tail_chars(&text, 6000)));
                msgs.push((
                    "user".into(),
                    format!(
                        "前の答えは次の点で決まりに合いません（試行 {i}/{MAX_TRIES}）。\n{}\n決まりと JSON の形を守って、全体をもう一度答えてください。JSON だけを返してください。",
                        fix.join("\n")
                    ),
                ));
            } else {
                rec.status = "failed".into();
            }
        }
        rec.sec = (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        self.log.push(rec);
        Ok(result)
    }

    // ---- N1 接続 ----
    async fn n1(&mut self) -> Result<Option<Value>, Abort> {
        let hi = self.ctx.last.min(40);
        let sen: Vec<i64> = self
            .ctx
            .turns
            .iter()
            .filter(|t| t.n <= hi && t.sp == "先")
            .map(|t| t.n)
            .collect();
        if sen.is_empty() {
            self.skip("N1 接続");
            return Ok(Some(
                json!({"reached": false, "reached_turn": null, "person": PERSON_KINDS[2],
                "reception": false, "handoff": null, "absent": null}),
            ));
        }
        let prompt = n1_prompt(&self.ctx, hi);
        let mut votes: Vec<Value> = vec![];
        let key = |x: &Value| {
            (
                s_of(x, "person").to_string(),
                x.get("reached_turn").and_then(as_int),
            )
        };
        for k in 0..N1_MAX_CALLS {
            if votes.len() >= N1_VOTES {
                break;
            }
            let name = if k == 0 {
                "N1 接続".to_string()
            } else {
                format!("N1 接続（{} 回目）", k + 1)
            };
            let sen2 = sen.clone();
            let mut check =
                move |c: &Ctx, o: &mut Value, rep: &mut Vec<String>| n1_check(c, o, rep, hi, &sen2);
            if let Some(r) = self.ask(&name, &prompt, 24000, &mut check).await? {
                votes.push(r);
            }
            let ks: Vec<Value> = votes.iter().map(|w| json!([key(w).0, key(w).1])).collect();
            for v in &votes {
                if votes.iter().filter(|w| key(w) == key(v)).count() >= 2 {
                    let mut out = v.clone();
                    out["votes"] = json!(ks);
                    return Ok(Some(out));
                }
            }
            if votes.len() == 2
                && votes[0]["reached"] == votes[1]["reached"]
                && votes[0]["reached"] != json!(true)
            {
                let mut out = votes[0].clone();
                out["votes"] = json!(ks);
                return Ok(Some(out));
            }
        }
        if !votes.is_empty() {
            let ks: Vec<Value> = votes.iter().map(|w| json!([key(w).0, key(w).1])).collect();
            let yes: Vec<&Value> = votes
                .iter()
                .filter(|v| v["reached"] == json!(true))
                .collect();
            if yes.len() * 2 > votes.len() {
                let mut best = yes[0];
                for v in &yes {
                    if v.get("reached_turn").and_then(as_int)
                        < best.get("reached_turn").and_then(as_int)
                    {
                        best = v;
                    }
                }
                let mut out = best.clone();
                out["votes"] = json!(ks);
                out["split"] = json!(true);
                return Ok(Some(out));
            }
            if yes.len() * 2 < votes.len() {
                let mut out = votes
                    .iter()
                    .find(|v| v["reached"] != json!(true))
                    .unwrap()
                    .clone();
                out["votes"] = json!(ks);
                out["split"] = json!(true);
                return Ok(Some(out));
            }
        }
        if let Some(l) = self.log.last_mut() {
            l.status = "failed".into();
        }
        Ok(None)
    }

    // ---- N2 打診 ----
    async fn n2(&mut self, start: i64) -> Result<Option<Value>, Abort> {
        let prompt = n2_prompt(&self.ctx, start);
        let mut check =
            move |c: &Ctx, o: &mut Value, rep: &mut Vec<String>| n2_check(c, o, rep, start);
        self.ask("N2 打診", &prompt, 24000, &mut check).await
    }

    // ---- N3 入り ----
    async fn n3(&mut self, start: i64, end: i64) -> Result<Option<Value>, Abort> {
        let prompt = n3_prompt(&self.ctx, start, end);
        let mut check =
            move |c: &Ctx, o: &mut Value, rep: &mut Vec<String>| n3_check(c, o, rep, start, end);
        self.ask("N3 入り", &prompt, 24000, &mut check).await
    }

    // ---- N4 返事 ----
    async fn n4(&mut self, offers: &[Value]) -> Result<Option<Value>, Abort> {
        let segs = n4_segments(&self.ctx, offers);
        let out = n4_base(&segs);
        let asked: Vec<&Seg> = segs.iter().filter(|s| !s.reply.is_empty()).collect();
        if asked.is_empty() {
            self.skip("N4 返事");
            return Ok(Some(Value::Array(out)));
        }
        let ids: Vec<i64> = offers
            .iter()
            .filter_map(|x| x.get("turn").and_then(as_int))
            .collect();
        let keys: Vec<String> = asked.iter().map(|s| s.offer.to_string()).collect();
        let rtext: HashMap<String, String> = asked
            .iter()
            .map(|s| {
                let t: Vec<&str> = s.reply.iter().map(|n| self.ctx.text(*n)).collect();
                (s.offer.to_string(), t.join(" "))
            })
            .collect();
        let prompt = n4_prompt(&self.ctx, &asked, &keys);
        let mut check = move |_c: &Ctx, o: &mut Value, rep: &mut Vec<String>| {
            n4_check(o, rep, &keys, &rtext, &ids, &out)
        };
        self.ask("N4 返事", &prompt, 16000, &mut check).await
    }

    // ---- N5 何の件 ----
    async fn n5(&mut self, start: i64) -> Result<Option<Value>, Abort> {
        let prompt = n5_prompt(&self.ctx, start);
        let mut check =
            move |c: &Ctx, o: &mut Value, rep: &mut Vec<String>| n5_check(c, o, rep, start);
        self.ask("N5 何の件", &prompt, 24000, &mut check).await
    }

    // ---- N6 結果 ----
    async fn n6(&mut self, start: i64) -> Result<Option<Value>, Abort> {
        let prompt = n6_prompt(&self.ctx, start);
        let mut check =
            move |c: &Ctx, o: &mut Value, rep: &mut Vec<String>| n6_check(c, o, rep, start);
        self.ask("N6 結果", &prompt, 16000, &mut check).await
    }
}

// ---- N1 ----

fn n1_prompt(c: &Ctx, hi: i64) -> String {
    format!(
        r#"あなたは営業電話の文字起こしを読む係です。営=営業、先=先方。電話の冒頭（発言 1〜{hi}）から、次の出来事を抜き出してください。
- handoff: 先方（先）が電話を取り次いだ発言。「少々お待ちください」「代わります」「おつなぎします」「確認します」など。無ければ null。複数あれば最後のもの。
- absent: 先方（先）が、営業が話したい相手は電話に出られないと言った発言。「席を外しています」「会議中です」「外出しています」「休みです」「今いません」など。無ければ null。
- answer: 先方（先）が、営業の用件や日程に自分のこととして答えた最初の発言（日程に応じた・断った日を自分の予定で言った・自社の募集や採用の状況を話した）。「いりません」「結構です」と断っただけの発言は入れない。受付や取り次いだ人が、担当者の戻りの時刻・空いている時間を伝えた発言や、担当者・上の人からの伝言（「〜と言われています」「〜ということなので」）を伝えた発言も入れない。無ければ null。
- person: 採用の担当者、または社長・所長・部長・次長など採用を決める立場の人が、電話に出て話したか。
  - "取り次がれて出た": handoff の後に、担当者が電話に出た（「お電話代わりました」と名乗る、営業の用件に答える）。
  - "最初から本人": 取り次ぎ無しで、最初に電話に出た人が担当者だった。
  - "出ていない": 担当者と話していない（不在・取り次ぎを断られた・取り次ぐ前に終わった、など）。
  - 「お待たせしました」と戻った人が、相手は会議中・不在と伝えて終わったなら、その人は受付なので「出ていない」。
  - 取り次いだ人が、担当者の戻りの時刻や、担当者・上の人からの断りの伝言を伝えただけなら、担当者は「出ていない」。
  - 話した人が「担当は別にいる」と言っても、その人が日程に応じた・自社の募集の状況を話したなら、その人と話したとみなす。
{COMMON}

{block}

次の形の JSON だけを返す:
{{"handoff": {{"turn": 先方の発言番号, "quote": "原文"}} または null, "absent": {{"turn": 先方の発言番号, "quote": "原文"}} または null, "answer": {{"turn": 先方の発言番号, "quote": "原文"}} または null, "person": "{persons} のどれか"}}"#,
        block = c.block(1, hi),
        persons = PERSON_KINDS.join("/"),
    )
}

fn reached_after(c: &Ctx, start: i64, hi: i64, sen: &[i64]) -> Option<i64> {
    let cand: Vec<i64> = sen
        .iter()
        .copied()
        .filter(|n| start <= *n && *n <= hi)
        .collect();
    let mut found = cand.iter().copied().find(|n| {
        let t = c.text(*n);
        hit(&CHANGED_STRONG, t)
            || hit(&RETURN_WORD, t)
            || (hit(&HOLD, t) && hit(&HOLD_HELLO, &HOLD.replace_all(t, "")))
    });
    if found.is_none() {
        found = cand.iter().copied().find(|n| {
            let t = c.text(*n);
            *n > start && !(hit(&HOLD, t) && HOLD.replace_all(t, "").chars().count() < 8)
        });
    }
    let h = found?;
    if !hit(&CHANGED_STRONG, c.text(h)) {
        let nxt = sen.iter().copied().find(|n| *n > h);
        for n in [Some(h), nxt].into_iter().flatten() {
            if n <= hi && hit(&ABSENT_FIX, c.text(n)) {
                return None;
            }
        }
    }
    Some(h)
}

fn n1_check(
    c: &Ctx,
    o: &mut Value,
    rep: &mut Vec<String>,
    hi: i64,
    sen: &[i64],
) -> Result<Value, Vec<String>> {
    let mut e = c.keys(o, &["handoff", "absent", "answer", "person"], "答え");
    if !e.is_empty() {
        return Err(e);
    }
    fix_enum(o, "person", &PERSON_KINDS, "person", rep);
    e.extend(enum_err(o.get("person"), &PERSON_KINDS, "person"));
    for (k, word) in [
        ("handoff", Some(&*HANDOFF_WORD)),
        ("absent", Some(&*ABSENT_FIX)),
        ("answer", None),
    ] {
        let x = &o[k];
        if x.is_null() {
            continue;
        }
        let mut e2 = c.keys(x, &["turn", "quote"], k);
        if e2.is_empty() {
            e2 = c.turn_ref(x.get("turn"), 1, hi, "先", k);
            e2.extend(c.quote_ok(x.get("turn"), x.get("quote"), k, rep));
        }
        if e2.is_empty() {
            if let Some(w) = word {
                let q = s_of(x, "quote");
                if !hit(w, q) {
                    e2.push(format!(
                        "{k} の quote「{}」に決まりの言葉が無い。その言葉を含む部分を写すか、無ければ null",
                        head(q, 30)
                    ));
                }
            }
        }
        e.extend(e2);
    }
    if !e.is_empty() {
        return Err(e);
    }
    let (ho, ab, an) = (get(o, "handoff"), get(o, "absent"), get(o, "answer"));
    let mark = turn_of(ho).or_else(|| {
        sen.iter()
            .copied()
            .find(|n| hit(&HOLD, c.text(*n)) || hit(&CHANGED_STRONG, c.text(*n)))
    });
    let raw = s_of(o, "person").to_string();
    let mut person = raw.as_str();
    let mut turn = None;
    if person == PERSON_KINDS[1] && mark.is_some_and(|m| m > sen.first().copied().unwrap_or(0)) {
        person = PERSON_KINDS[0];
    }
    if person == PERSON_KINDS[2] {
        if let Some(at) = turn_of(an) {
            if turn_of(ab).is_none_or(|b| b < at) {
                person = if mark.is_some_and(|m| m <= at) {
                    PERSON_KINDS[0]
                } else {
                    PERSON_KINDS[1]
                };
            }
        }
    }
    if person == PERSON_KINDS[0] {
        turn = mark.and_then(|m| reached_after(c, m, hi, sen));
        if turn.is_none() {
            person = PERSON_KINDS[2];
        }
    } else if person == PERSON_KINDS[1] {
        turn = sen.first().copied();
    }
    if person != raw {
        rep.push(format!(
            "person を {raw} から {person} に（コードの決まり）"
        ));
    }
    Ok(
        json!({"reached": turn.is_some(), "reached_turn": turn, "person": person, "person_raw": raw,
        "reception": ho.is_some() || ab.is_some(), "handoff": ho.cloned(), "absent": ab.cloned(), "answer": an.cloned()}),
    )
}

/// 受付の止めの結果
#[derive(Debug, Clone, PartialEq)]
enum Gate {
    /// 取り次がれず、受付で止まった
    Reception,
    /// 受付のあと、この発言で担当者が出た (名乗った・取り次がれた)
    PersonAt(i64),
}

/// 営業が冒頭で人を呼んだ (「○○さん／担当の方いらっしゃいますか」) のに、直後の先方の返事が
/// 用件の聞き返しか不在で、名乗りも無い電話を受付とみなす。その後に名乗り・取り次ぎがあればそこから担当者。
/// どちらも無ければ受付で止まった。MiniMax の答えによらずコードで決める。人を呼んでいない電話は None (N1 のまま)。
fn reception_gate(c: &Ctx, hi: i64) -> Option<Gate> {
    let ei: Vec<&GTurn> = c
        .turns
        .iter()
        .filter(|t| t.sp == "営" && t.n <= hi)
        .collect();
    // 出だしが聞き取れず発言が増えることがあるので、営業の最初の 4 発言まで見る
    let req = ei.iter().take(4).find(|t| hit(&REQ_PERSON, &t.text))?;
    if hit(&RECOG, &req.text) {
        return None;
    }
    let req = req.n;
    let sen: Vec<&GTurn> = c
        .turns
        .iter()
        .filter(|t| t.sp == "先" && t.n > req && t.n <= hi)
        .collect();
    // 営業がこの発言の直後に「お声で気づかず」と言った
    let recog_after = |n: i64| {
        ei.iter()
            .find(|u| u.n > n)
            .is_some_and(|u| hit(&RECOG, &u.text))
    };
    let mut gi = 0;
    if let Some(f) = sen.first() {
        if hit(&NAME_Q, &f.text) && !hit(&ASK_YOUKEN, &f.text) && !hit(&GATE_ABSENT, &f.text) {
            gi = 1;
        }
    }
    let g = sen.get(gi)?;
    if hit(&SELF_ID_FIRST, &g.text)
        || recog_after(g.n)
        || !(hit(&ASK_YOUKEN, &g.text) || hit(&GATE_ABSENT, &g.text))
    {
        return None;
    }
    // 最初の返事の中で「お待ちください…お電話代わりました」と本人に代わった
    if hit(&CHANGED_STRONG, &g.text) {
        return Some(Gate::PersonAt(g.n));
    }
    let absent_next = |j: usize| {
        sen.iter()
            .skip(j + 1)
            .take(2)
            .any(|u| hit(&GATE_ABSENT, &u.text))
    };
    for (i, t) in sen.iter().enumerate().skip(gi + 1) {
        if hit(&SELF_ID, &t.text) || hit(&CHANGED_STRONG, &t.text) || recog_after(t.n) {
            return Some(Gate::PersonAt(t.n));
        }
        if !hit(&GATE_HANDOFF, &t.text) || hit(&GATE_HYPO, &t.text) {
            continue;
        }
        if hit(&HOLD_THEN_HELLO, &t.text) {
            return Some(Gate::PersonAt(t.n));
        }
        // 取り次ぎの後: 不在なら受付、名乗り・代わりましたなら担当者、名前の確かめ・保留・相づちは飛ばす
        for (j, u) in sen.iter().enumerate().skip(i + 1) {
            let n: String = u
                .text
                .chars()
                .filter(|ch| !matches!(ch, '、' | '。' | ' ' | '　'))
                .collect();
            if hit(&GATE_ABSENT, &u.text) {
                return Some(Gate::Reception);
            }
            if hit(&SELF_ID, &u.text) || hit(&CHANGED_STRONG, &u.text) || recog_after(u.n) {
                return Some(Gate::PersonAt(u.n));
            }
            if hit(&GATE_SKIP, &n) {
                continue;
            }
            let hello = hit(&GATE_HELLO, &u.text);
            if !hello
                && (hit(&GATE_HANDOFF, &u.text) || hit(&NAME_Q, &u.text) || n.chars().count() < 6)
            {
                continue;
            }
            // 取り次ぎの後に名乗らず「お断りしております」と会社として断った = 受付が戻ってきた
            if !hello && hit(&GATE_REFUSE, &u.text) {
                return Some(Gate::Reception);
            }
            return Some(if absent_next(j) {
                Gate::Reception
            } else {
                Gate::PersonAt(u.n)
            });
        }
        return Some(Gate::Reception);
    }
    Some(Gate::Reception)
}

/// N1 の答えに受付の止めを当てる
fn apply_gate(c: &Ctx, mut n1: Value) -> Value {
    let hi = c.last.min(40);
    match reception_gate(c, hi) {
        None => {}
        Some(Gate::Reception) => {
            n1["gate"] = json!("受付で止まった");
            n1["reached"] = json!(false);
            n1["reached_turn"] = Value::Null;
            n1["person"] = json!(PERSON_KINDS[2]);
            n1["reception"] = json!(true);
        }
        Some(Gate::PersonAt(t)) => {
            n1["gate"] = json!(format!("受付のあと {t} で担当者"));
            n1["reached"] = json!(true);
            n1["reached_turn"] = json!(t);
            n1["person"] = json!(PERSON_KINDS[0]);
            n1["reception"] = json!(true);
        }
    }
    n1
}

// ---- N2 ----

fn n2_prompt(c: &Ctx, start: i64) -> String {
    format!(
        r#"あなたは営業電話の文字起こしを読む係です。営=営業、先=先方。営業（営）が商談の日程を打診した発言を、すべて順番に抜き出してください。
打診とは、営業が会う日や時間を相手に尋ねる・示して、相手の答えを求める発言です。例:「明日の15時か16時はいかがですか」「来週あたりお時間ありますか」「ご都合のいい日はありますか」「二日の午後は難しいんですが、来週ならそれ以外で」。
次は打診ではないので入れない:
- 先方が先に言った日・時刻を、営業が繰り返す・確かめる・受けて決める発言（「七日ですね」「二日お願いします」「二日って何時でしたっけ」「二日ですと少々お待ちください」）。
- 先方が日に了承した後に、営業がその日の時刻を決める・絞る発言と、決まった日時の復唱・メールアドレスの確認。
- 電話をかけた理由や用件の説明（「年末に向けてお話できればと」「今日の午前じゃないと空かないと伺ったので」）、日を言わずに会いたいとだけ言う発言（「ぜひお時間いただきたい」）。
- 電話をかけ直す時間を聞く発言（「何時ごろお電話すれば」）。
- 文字起こしの切れ端で、日程を尋ねているか読み取れない発言（「週にお伺える」「月十」「三時半。」のように前後とつながらない短い断片）。
{COMMON}

{block}

次の形の JSON だけを返す:
{{"offers": [{{"turn": 発言番号, "quote": "打診している文の原文（文の始めから問いかけ・提案の終わりまで）"}}]}}
- 1 つの発言に打診が 2 つ以上あっても、その発言は 1 件にする。
- 打診が 1 つも無ければ "offers": []。最大 10 件。"#,
        block = c.block(start, c.last),
    )
}

fn n2_check(
    c: &Ctx,
    o: &mut Value,
    rep: &mut Vec<String>,
    start: i64,
) -> Result<Value, Vec<String>> {
    let mut e = c.keys(o, &["offers"], "答え");
    if e.is_empty() && !o["offers"].is_array() {
        e.push("offers は配列".into());
    }
    if !e.is_empty() {
        return Err(e);
    }
    let mut cands: Vec<&Value> = o["offers"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x.is_object() && x.get("turn").and_then(as_int).is_some())
        .collect();
    cands.sort_by_key(|x| x["turn"].as_i64().unwrap());
    let mut seen = HashSet::new();
    let keep: Vec<&Value> = cands
        .into_iter()
        .filter(|x| seen.insert(x["turn"].as_i64().unwrap()))
        .collect();
    let mut raw: Vec<(i64, String)> = vec![];
    for (i, x) in keep.iter().take(10).enumerate() {
        let w = format!("offers[{i}]");
        let e2 = c.keys(x, &["turn", "quote"], &w);
        if !e2.is_empty() {
            e.extend(e2);
            continue;
        }
        let mut e2 = c.turn_ref(x.get("turn"), start, c.last, "営", &w);
        e2.extend(c.quote_ok(x.get("turn"), x.get("quote"), &w, rep));
        let q = x["quote"].as_str().unwrap_or("");
        if e2.is_empty() && hit(&CALLBACK_WORD, q) {
            e2.push(format!(
                "{w} の quote「{}」は電話をかけ直す時間の話で、会う日程の打診ではない。打診でなければ外す",
                head(q, 30)
            ));
        }
        if e2.is_empty() && !hit(&OFFER_WORD, q) {
            e2.push(format!(
                "{w} の quote「{}」に日程の言葉が無い。日程を言っている部分を写すか、打診でなければ外す",
                head(q, 30)
            ));
        }
        let ok = e2.is_empty();
        e.extend(e2);
        if ok {
            raw.push((x["turn"].as_i64().unwrap(), q.to_string()));
        }
    }
    if !e.is_empty() {
        return Err(e);
    }
    Ok(Value::Array(n2_decide(c, &raw, start, rep)))
}

fn first_said_by(c: &Ctx, d: i64, upto: i64, start: i64) -> &'static str {
    for u in &c.turns {
        if start <= u.n
            && u.n < upto
            && day_in(d, &u.text)
            && hit(&DAY_RE, &u.text)
            && DAY_RE
                .captures_iter(&u.text)
                .flatten()
                .any(|m| to_int(m.get(1).map_or("", |x| x.as_str())) == Some(d))
        {
            return u.sp;
        }
    }
    "営"
}

fn n2_decide(c: &Ctx, raw: &[(i64, String)], start: i64, rep: &mut Vec<String>) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    let mut prev_target: Option<NaiveDate> = None;
    let mut dropped: Vec<String> = vec![];
    for (t, q) in raw {
        let text = c.text(*t);
        let (day, wd, rel) = parse_parts(q);
        if let Some(d) = day {
            if first_said_by(c, d, *t, start) == "先" {
                dropped.push(format!("({t}, '{d}日は先方が先に言った')"));
                continue;
            }
        }
        if let Some(last) = out.last() {
            if prev_target.is_some()
                && day.is_none()
                && wd.is_none()
                && rel.is_none()
                && has_time(q)
                && !hit(&WEEK_MONTH, q)
            {
                let lt = last["turn"].as_i64().unwrap();
                let sen: Vec<&str> = c
                    .turns
                    .iter()
                    .filter(|u| lt < u.n && u.n < *t && u.sp == "先")
                    .map(|u| u.text.as_str())
                    .collect();
                let j = sen.join(" ");
                if !sen.is_empty() && hit(&ACCEPT, &j) && !hit(&REFUSE, &j) {
                    dropped.push(format!("({t}, '先方の了承の後に決める発言')"));
                    continue;
                }
            }
        }
        let (form, when, target) = form_when(c.date, day, wd.as_deref(), rel, text, prev_target);
        if target.is_some() {
            prev_target = target;
        }
        out.push(json!({"turn": t, "quote": q, "day": day, "weekday": wd, "rel": rel, "form": form, "when": when}));
    }
    if !dropped.is_empty() {
        rep.push(format!("コードで外した: [{}]", dropped.join(", ")));
    }
    out
}

// ---- N3 ----

const N3_KEYS: [&str; 5] = [
    "prev_time",
    "prev_purpose",
    "job_type",
    "posting_seen",
    "demand_question",
];

fn n3_prompt(c: &Ctx, start: i64, end: i64) -> String {
    let until = if end < c.last {
        "営業が最初に日程を打診するまで"
    } else {
        "電話の最後まで（日程の打診は無かった）"
    };
    format!(
        r#"あなたは営業電話の文字起こしを読む係です。営=営業、先=先方。担当者が出てから、{until}の部分です。営業（営）の発言から、次の事実があれば抜き出してください。
{COMMON}

{block}

次の形の JSON だけを返す（無いものは null）:
{{"prev_time": {{"turn": 番号, "quote": "原文"}} または null,
 "prev_purpose": {{"turn": 番号, "quote": "原文"}} または null,
 "job_type": {{"turn": 番号, "quote": "原文"}} または null,
 "posting_seen": {{"turn": 番号, "quote": "原文"}} または null,
 "demand_question": {{"turn": 番号, "quote": "原文", "kind": "{kinds} のどれか"}} または null}}
- prev_time: 営業が言った前回の接点の時期（「9月に」「夏頃に」「先日」「先週」など、時期を表す言葉を含む部分）。「前回」「以前」だけで時期の言葉が無ければ null。
- prev_purpose: 前回の用件（「採用の件で」「中途採用の件で」「求人の件で」など、何の用件かを表す言葉を含む部分）。「お電話でのご対応」「お話しさせていただいた」だけで用件の言葉が無ければ null。
- job_type: 営業が言った職種の名前（「ドライバーさんの」「製造スタッフの」「施工管理の」など、仕事の中身が分かる名前）。「配送ドライバーの件で」「事務職の採用の件で」のように、用件や前回の話の中で言った職種も入れる。雇用形態（正社員・パート・アルバイト・派遣・契約社員）や「従業員」「スタッフ」「人材」だけは職種ではないので null。
- posting_seen: 営業が、先方が今出している募集・求人を見たと言った（「募集を出されているのを拝見して」など）。
- demand_question: 営業が先方に、募集・採用について尋ねた最初の質問（問いかけの発言だけ）。用件の説明（「採用の件でお話しできれば」）や、過去の媒体の利用を尋ねた発言は入れない。採用の担当者・窓口が誰か・いるかを尋ねた発言（「採用のご担当者様はいらっしゃいますか」「採用をご担当されているのは社長様ですか」）は需要の質問ではないので入れない。kind: 募集・採用があるかを聞いた=「今は募集されていますか」「採用のご予定は」「充足していますか」のように有無を聞いた。「もう募集はされていないですかね」「その後、求人の状況は変わりましたか」のように、遠回しに有無を尋ねたものも含む。募集の中身を聞いた=有無ではなく人数・職種・時期・拠点などを聞いた。"#,
        block = c.block(start, end),
        kinds = DEMAND_KINDS.join("/"),
    )
}

fn n3_check(
    c: &Ctx,
    o: &mut Value,
    rep: &mut Vec<String>,
    start: i64,
    end: i64,
) -> Result<Value, Vec<String>> {
    let mut e = c.keys(o, &N3_KEYS, "答え");
    if e.is_empty() {
        for k in N3_KEYS {
            if o[k].is_null() {
                continue;
            }
            if k == "prev_time" {
                if let Some(m) = o[k].as_object_mut() {
                    m.remove("ago");
                }
            }
            let sub: &[&str] = if k == "demand_question" {
                &["turn", "quote", "kind"]
            } else {
                &["turn", "quote"]
            };
            let ke = c.keys(&o[k], sub, k);
            if !ke.is_empty() {
                e.extend(ke);
                continue;
            }
            if k == "demand_question" {
                fix_enum(
                    &mut o[k],
                    "kind",
                    &DEMAND_KINDS,
                    "demand_question.kind",
                    rep,
                );
                e.extend(enum_err(
                    o[k].get("kind"),
                    &DEMAND_KINDS,
                    "demand_question.kind",
                ));
            }
            let x = &o[k];
            let mut te = c.turn_ref(x.get("turn"), start, end, "営", k);
            if te.is_empty() {
                te = c.quote_ok(x.get("turn"), x.get("quote"), k, rep);
            }
            let ok = te.is_empty();
            e.extend(te);
            let q = s_of(x, "quote");
            if ok && k == "prev_time" && !hit(&TIME_WORD, q) {
                e.push(format!(
                    "prev_time の quote「{}」に時期の言葉が無い。時期の言葉を含む部分を写すか、無ければ null",
                    head(q, 30)
                ));
            }
            if ok && k == "prev_purpose" && !hit(&PURPOSE_WORD, q) {
                e.push(format!(
                    "prev_purpose の quote「{}」に用件の言葉が無い。用件の言葉を含む部分を写すか、無ければ null",
                    head(q, 30)
                ));
            }
            if ok
                && k == "demand_question"
                && s_of(x, "kind") == DEMAND_KINDS[0]
                && !(hit(&DEMAND_WORD, q) && hit(&ASK_FORM, q))
            {
                e.push(format!(
                    "demand_question の quote「{}」は、募集・採用の有無を尋ねる問いかけになっていない。無ければ null",
                    head(q, 30)
                ));
            }
        }
    }
    if !e.is_empty() {
        return Err(e);
    }
    let intro: Vec<&str> = c
        .turns
        .iter()
        .filter(|t| start <= t.n && t.n <= end && t.sp == "営")
        .map(|t| t.text.as_str())
        .collect();
    n3_finish(c, o, rep, &intro.join(" "));
    Ok(o.clone())
}

/// N3 のコードの決め (時期・雇用形態だけの職種・担当者を尋ねた発言)
fn n3_finish(c: &Ctx, o: &mut Value, rep: &mut Vec<String>, intro: &str) {
    if !o["prev_time"].is_null() {
        let ago = decide_ago(s_of(&o["prev_time"], "quote"), intro, c.date);
        o["prev_time"]["ago"] = json!(ago);
    }
    if !o["job_type"].is_null() {
        let q = s_of(&o["job_type"], "quote").trim().to_string();
        if hit(&EMPLOY_ONLY, &q) {
            rep.push(format!(
                "job_type「{}」は雇用形態・総称だけなので null にした",
                s_of(&o["job_type"], "quote")
            ));
            o["job_type"] = Value::Null;
        }
    }
    if !o["demand_question"].is_null() {
        let dq = &o["demand_question"];
        let t = dq.get("turn").and_then(as_int).unwrap_or(0);
        let q = s_of(dq, "quote");
        if hit(&PERSON_Q, c.text(t)) && !hit(&DQ_KEEP, q) {
            rep.push(format!(
                "demand_question「{}」は担当者を尋ねた発言なので null にした",
                head(q, 30)
            ));
            o["demand_question"] = Value::Null;
        }
    }
}

// ---- N4 ----

struct Seg {
    offer: i64,
    reply: Vec<i64>,
    act: Option<i64>,
}

fn n4_segments(c: &Ctx, offers: &[Value]) -> Vec<Seg> {
    let ids: Vec<i64> = offers
        .iter()
        .filter_map(|x| x.get("turn").and_then(as_int))
        .collect();
    let mut segs = vec![];
    for (i, x) in offers.iter().enumerate() {
        let xt = x["turn"].as_i64().unwrap_or(0);
        let nxt = offers
            .get(i + 1)
            .and_then(|y| y.get("turn").and_then(as_int))
            .unwrap_or(c.last + 1);
        let after: Vec<&GTurn> = c
            .turns
            .iter()
            .filter(|t| xt < t.n && t.n < nxt + 1)
            .collect();
        let mut reply: Vec<&GTurn> = vec![];
        for (j, t) in after.iter().enumerate() {
            if t.n >= nxt {
                break;
            }
            if t.sp == "先" {
                if reply.len() < 3 {
                    reply.push(t);
                } else {
                    break;
                }
            } else if reply.is_empty() {
                if t.text.chars().count() > 15 {
                    break;
                }
            } else if aizuchi(t)
                && j + 1 < after.len()
                && after[j + 1].sp == "先"
                && after[j + 1].n < nxt
            {
                continue;
            } else {
                break;
            }
        }
        let mut act = None;
        if let Some(last) = reply.last() {
            let cand: Vec<&&GTurn> = after
                .iter()
                .filter(|t| t.sp == "営" && t.n > last.n)
                .collect();
            act = cand
                .iter()
                .find(|t| !aizuchi(t) || ids.contains(&t.n))
                .or(cand.first())
                .map(|t| t.n);
        }
        segs.push(Seg {
            offer: xt,
            reply: reply.iter().map(|t| t.n).collect(),
            act,
        });
    }
    segs
}

fn n4_base(segs: &[Seg]) -> Vec<Value> {
    segs.iter()
        .map(|s| {
            let has = !s.reply.is_empty();
            json!({"offer_turn": s.offer, "reply_turn": s.reply.first(), "reply_turns": s.reply,
                "reply_type": if has { Value::Null } else { json!("返事なし") }, "action_turn": s.act,
                "action": if has { Value::Null } else { json!("その他") }})
        })
        .collect()
}

fn n4_prompt(c: &Ctx, asked: &[&Seg], keys: &[String]) -> String {
    let show = |n: i64| {
        let t = c.t(n).unwrap();
        format!("{}. {}: {}", t.n, t.sp, t.text)
    };
    let body: Vec<String> = asked
        .iter()
        .map(|s| {
            let r: Vec<String> = s.reply.iter().map(|n| show(*n)).collect();
            format!(
                "■ 打診 {}\n{}\n先方の返事:\n{}\n営業の次の発言:\n{}",
                s.offer,
                show(s.offer),
                r.join("\n"),
                s.act.map(show).unwrap_or_else(|| "（無し）".into())
            )
        })
        .collect();
    format!(
        r#"あなたは営業電話の文字起こしを読む係です。営=営業、先=先方。営業が日程を打診したあとの、先方の返事の種類と、営業の次の発言の種類を選んでください。下に打診ごとに、打診・先方の返事・営業の次の発言を切り出してあります。それだけを見て選びます。
{COMMON}

{body}

次の形の JSON だけを返す。キーは打診の発言番号 {keys} のすべて:
{{"replies": {{"打診の発言番号": {{"reply_type": "選択肢", "action": "選択肢"}}, ...}}}}
- reply_type: {rt} のどれか。乗った=その日時で良い・前向きに応じた。具体的な断り=その日・その時間だけ無理（「その日は会議」「午前は無理」）。漠然とした断り=日を言わない「忙しい」「立て込んでて」。何の件=用件・中身・相手・料金を聞き返した。不要・募集していない=会う必要がない・今は募集していない。他社で足りている=他の会社・媒体で間に合っている。
{BOUNDARY}
- action: {ac} のどれか。次の打診をした=別の日や時間を示した。先方に選ばせた=「いつ頃なら」と尋ねた。ぼかした時期を言った=「また来週あたり」「落ち着いた頃に」。日程が決まった=その打診で日程が決まった。営業の次の発言が（無し）なら「その他」。"#,
        body = body.join("\n\n"),
        keys = py_str_list(keys),
        rt = py_str_list(&REPLY_TYPES),
        ac = py_str_list(&ACTIONS),
    )
}

fn n4_check(
    o: &mut Value,
    rep: &mut Vec<String>,
    keys: &[String],
    rtext: &HashMap<String, String>,
    ids: &[i64],
    out: &[Value],
) -> Result<Value, Vec<String>> {
    let empty = HashMap::new();
    let mut e = keys_static(o, &["replies"], "答え", &empty);
    if e.is_empty() && !o["replies"].is_object() {
        e.push("replies は 打診の発言番号 → {reply_type, action} のオブジェクト".into());
    }
    if !e.is_empty() {
        return Err(e);
    }
    let mut r: Map<String, Value> = Map::new();
    for (k, v) in o["replies"].as_object().unwrap() {
        r.insert(k.trim().to_string(), v.clone());
    }
    let miss: Vec<&String> = keys
        .iter()
        .filter(|k| !r.contains_key(k.as_str()))
        .collect();
    if !miss.is_empty() {
        e.push(format!(
            "replies に打診 {} が無い。キーは {} のすべて",
            py_str_list(&miss),
            py_str_list(keys)
        ));
    }
    let ok_types: Vec<&str> = REPLY_TYPES
        .iter()
        .copied()
        .filter(|t| *t != "返事なし")
        .collect();
    for k in keys {
        let Some(x) = r.get_mut(k.as_str()).filter(|x| !x.is_null()) else {
            continue;
        };
        let w = format!("replies[{k}]");
        let kk = keys_static(x, &["reply_type", "action"], &w, &empty);
        if !kk.is_empty() {
            e.extend(kk);
            continue;
        }
        fix_enum(
            x,
            "reply_type",
            &REPLY_TYPES,
            &format!("{w}.reply_type"),
            rep,
        );
        fix_enum(x, "action", &ACTIONS, &format!("{w}.action"), rep);
        e.extend(enum_err(
            x.get("reply_type"),
            &ok_types,
            &format!("{w}.reply_type"),
        ));
        e.extend(enum_err(x.get("action"), &ACTIONS, &format!("{w}.action")));
        let rt = rtext.get(k).map_or("", String::as_str);
        if e.is_empty()
            && s_of(x, "reply_type") == "漠然とした断り"
            && hit(&DAY_NAMED, rt)
            && !hit(&NO_DEMAND, rt)
        {
            e.push(format!(
                "{w}: 返事「{}」は打診された日・時間帯を名指ししている。日・時間帯を名指しした断りは「具体的な断り」、断っていなければ「乗った」など。境目の決まりで選び直す",
                head(rt, 40)
            ));
        }
    }
    if !e.is_empty() {
        return Err(e);
    }
    let mut res: Vec<Value> = out.to_vec();
    for y in res.iter_mut() {
        let k = y["offer_turn"].to_string();
        let Some(x) = r.get(&k).filter(|x| x.is_object()) else {
            continue;
        };
        let Some(rt) = rtext.get(&k) else { continue };
        y["reply_type"] = x["reply_type"].clone();
        y["action"] = x["action"].clone();
        let t = s_of(y, "reply_type").to_string();
        if hit(&NO_DEMAND, rt)
            && !["不要・募集していない", "他社で足りている", "何の件"].contains(&t.as_str())
        {
            rep.push(format!(
                "打診 {k}: 返事が需要の否定なので reply_type を「不要・募集していない」にした（{t}）"
            ));
            y["reply_type"] = json!("不要・募集していない");
        }
        let at = y["action_turn"].as_i64();
        if at.is_some_and(|a| ids.contains(&a) && Some(a) != y["offer_turn"].as_i64()) {
            y["action"] = json!("次の打診をした");
        } else if s_of(y, "action") == "次の打診をした" {
            rep.push(format!(
                "打診 {k}: 次の発言は打診として抜き出されていないので action を「その他」にした"
            ));
            y["action"] = json!("その他");
        }
    }
    Ok(Value::Array(res))
}

/// Ctx を使わない keys (N4 の検査用)
fn keys_static(obj: &Value, want: &[&str], wh: &str, _e: &HashMap<i64, usize>) -> Vec<String> {
    let c = Ctx {
        turns: vec![],
        by_n: HashMap::new(),
        last: 0,
        date: NaiveDate::from_ymd_opt(2000, 1, 1).unwrap(),
    };
    c.keys(obj, want, wh)
}

// ---- N5 ----

fn n5_prompt(c: &Ctx, start: i64) -> String {
    let asks = r#"- asks: 先方（先）が営業の用件・中身・相手・料金を尋ねた発言（「何の件ですか」「ご用件は」「どういったサービス」「どちら様」「広告屋さん?」「成功報酬?」など）。最大 3 件、順番に。
  - kind: 「何の件」「ご用件は」「何のお電話」のように用件そのものを尋ねたら "用件の確認"。サービスの中身・営業の会社や名前・料金を尋ねたら "中身・相手・料金"。「中途ですかね」のような確かめ・相づち、日程や担当者についての質問、営業の言葉の聞き返しは "当てはまらない"。
  - answer_turn: そのすぐ後の営業の答えの発言番号。答えが無ければ null。
  - answer: 営業が、何の会社か（採用支援など）と、何をしてほしいか（話を聞いてほしい等）の両方を言ったら "会社と目的まで答えた"、それ以外は "それ以外"。"#;
    let den = r#"- demand_denied: 先方が、人の募集・採用の必要が無いと言った（「今は募集していない」「充足している」「人は間に合っている」「採用は考えていない」「今は採用活動をしていない」「採用の予定は無い」）最初の発言。サービス・提案・打ち合わせを断っただけの発言（「いらない」「ハローワーク一本で行く」「サービスを受ける予定は無い」「お断りするよう言われている」）は入れない。無ければ null。
  - action: その後に営業が募集の有無を何度も聞き直したら "何度も聞き直した"、それ以外は "それ以外"。"#;
    let shape = r#"{"asks": [{"turn": n, "kind": "…", "answer_turn": n または null, "answer": "…"}], "demand_denied": {"turn": n, "action": "…"} または null}"#;
    format!(
        r#"あなたは営業電話の文字起こしを読む係です。営=営業、先=先方。次を抜き出してください。
{asks}
{den}
決まり:
- 事実を抜き出すだけ。良い悪いの評価はしない。発言番号は渡した範囲の中の番号だけを使う。
- 全部の発言を 1 つずつ並べて検討しない。当てはまりそうな発言だけを見て、迷うものは言葉どおりに読んで決める。
- 当てはまるものが無ければ空（[] / null）。選択肢は書いた文字列をそのまま使う。JSON だけを返す（説明・コードブロック無し）。

{block}

次の形の JSON だけを返す:
{shape}"#,
        block = c.block(start, c.last),
    )
}

fn n5_check(
    c: &Ctx,
    o: &mut Value,
    rep: &mut Vec<String>,
    start: i64,
) -> Result<Value, Vec<String>> {
    let mut e = c.keys(o, &["asks", "demand_denied"], "答え");
    if e.is_empty() {
        // asks
        if !o["asks"].is_array() {
            return Err(vec!["asks は配列".into()]);
        }
        let mut prev = 0i64;
        let n = o["asks"].as_array().unwrap().len().min(3);
        for i in 0..n {
            let w = format!("asks[{i}]");
            let x = &mut o["asks"][i];
            let k = c.keys(x, &["turn", "kind", "answer_turn", "answer"], &w);
            if !k.is_empty() {
                e.extend(k);
                continue;
            }
            fix_enum(x, "kind", &ASK_KIND, &format!("{w}.kind"), rep);
            fix_enum(x, "answer", &ANS, &format!("{w}.answer"), rep);
            let x = &o["asks"][i];
            e.extend(c.turn_ref(x.get("turn"), start, c.last, "先", &w));
            e.extend(enum_err(x.get("kind"), &ASK_KIND, &format!("{w}.kind")));
            e.extend(enum_err(x.get("answer"), &ANS, &format!("{w}.answer")));
            if x["answer_turn"].is_null() {
                if x.get("answer").and_then(Value::as_str) != Some("それ以外") {
                    e.push(format!(
                        "{w}: answer_turn が null なら answer は「それ以外」"
                    ));
                }
            } else {
                e.extend(c.turn_ref(
                    x.get("answer_turn"),
                    start,
                    c.last,
                    "営",
                    &format!("{w}.answer_turn"),
                ));
                if let (Some(t), Some(a)) = (as_int(&x["turn"]), as_int(&x["answer_turn"])) {
                    if a <= t {
                        e.push(format!("{w}: answer_turn は turn より後"));
                    }
                }
            }
            if let Some(t) = as_int(&x["turn"]) {
                if t <= prev {
                    e.push(format!("{w}: 発言番号は昇順で重複なし"));
                }
                prev = t;
            }
        }
        // demand_denied
        if !o["demand_denied"].is_null() {
            fix_enum(
                &mut o["demand_denied"],
                "action",
                &DEN,
                "demand_denied.action",
                rep,
            );
            let d = &o["demand_denied"];
            let k = c.keys(d, &["turn", "action"], "demand_denied");
            if !k.is_empty() {
                e.extend(k);
            } else {
                e.extend(c.turn_ref(d.get("turn"), start, c.last, "先", "demand_denied"));
                e.extend(enum_err(d.get("action"), &DEN, "demand_denied.action"));
            }
        }
    }
    if !e.is_empty() {
        return Err(e);
    }
    let asks: Vec<Value> = o["asks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| s_of(x, "kind") != "当てはまらない")
        .take(3)
        .map(|x| {
            let k = s_of(x, "kind");
            json!({"turn": x.get("turn").cloned().unwrap_or(Value::Null),
                "type": if k == "用件の確認" || k == "中身・相手・料金" { k } else { "その他" },
                "answer_turn": x.get("answer_turn").cloned().unwrap_or(Value::Null),
                "answer": if s_of(x, "answer") == "会社と目的まで答えた" { "会社と目的まで答えた" } else { "その他" }})
        })
        .collect();
    let d = &o["demand_denied"];
    let den = if d.is_null() {
        Value::Null
    } else {
        json!({"turn": d.get("turn").cloned().unwrap_or(Value::Null),
            "action": if s_of(d, "action") == "何度も聞き直した" { "何度も聞き直した" } else { "その他" }})
    };
    Ok(json!({"asks": asks, "demand_denied": den}))
}

// ---- N6 ----

const RESULTS: [&str; 2] = [SCHEDULED, "決まらなかった"];

fn n6_prompt(c: &Ctx, start: i64) -> String {
    let shape = r#"{"result": "…", "agree_turn": n または null, "agree_quote": "…" または null, "when": "…" または null}"#;
    format!(
        r#"あなたは営業電話の文字起こしを読む係です。営=営業、先=先方。この電話で、商談（打ち合わせ）の日時が決まったかを答えてください。
- result: 次のどちらか。
  - "日程が決まった": この電話で、営業と先方が商談の日時に合意した。日時は営業が出しても先方が出してもよい。合意が何回かのやり取りに分かれていてもよい（例: 先「木曜なら空いてます」→ 営「では木曜の14時でいかがですか」→ 先「大丈夫です」）。決まっていた商談を別の日に決め直した電話、流れた商談を新しい日時で取り直した電話も入れる。
  - "決まらなかった": 日時に合意しなかった。断られた、「検討します」「また連絡します」「こちらから電話します」で終わった、日時を出したが返事が無いまま終わった電話。次に電話する時期を決めただけ（「また14日あたりに」「来週またお電話ください」）も商談の日時ではないのでこちら。すでに決まっていた日程を確認するだけ、同じ日のまま時刻だけを変えるだけ、お礼を言うだけの電話もこちら。
- 次は "決まらなかった": 日時を打診された先方が「大丈夫です」「結構です」とだけ答え、営業がそのまま「失礼します」と電話を終えた（断りの「大丈夫です」）。打診の直後に「忙しい」「時間がない」「募集していない」と断られた。営業が「○時ごろいらっしゃいますか」と担当者の在席を聞いただけ。
- agree_turn: "日程が決まった" のとき、日時に合意した発言の番号（「大丈夫です」「それでお願いします」「その日で」など）。「結構です」「大丈夫です」は了承にも断りにも使う。「間に合ってるので結構です」「今は大丈夫です」のように断っているなら合意ではない。日時の後に復唱・Zoom・メールアドレスの確認が続くことが多いので、その確認より前の合意の発言にする。"決まらなかった" なら null。
- agree_quote: agree_turn の発言の文字を一字も変えずに写した短い一部。"決まらなかった" なら null。
- when: "日程が決まった" のとき、決まった日時を文字起こしの言葉のまま短く（例「来週月曜の14時」）。"決まらなかった" なら null。
決まり:
- 事実を抜き出すだけ。良い悪いの評価はしない。発言番号は渡した範囲の中の番号だけを使う。
- 選択肢は書いた文字列をそのまま使う。JSON だけを返す（説明・コードブロック無し）。

{block}

次の形の JSON だけを返す:
{shape}"#,
        block = c.block(start, c.last),
    )
}

fn n6_check(
    c: &Ctx,
    o: &mut Value,
    rep: &mut Vec<String>,
    start: i64,
) -> Result<Value, Vec<String>> {
    let mut e = c.keys(o, &["result", "agree_turn", "agree_quote", "when"], "答え");
    if !e.is_empty() {
        return Err(e);
    }
    fix_enum(o, "result", &RESULTS, "result", rep);
    e.extend(enum_err(o.get("result"), &RESULTS, "result"));
    if !e.is_empty() {
        return Err(e);
    }
    if s_of(o, "result") == SCHEDULED {
        e.extend(c.turn_ref(o.get("agree_turn"), start, c.last, "", "agree_turn"));
        if e.is_empty() {
            e.extend(c.quote_ok(o.get("agree_turn"), o.get("agree_quote"), "agree_turn", rep));
            let n = o.get("agree_turn").and_then(as_int).unwrap_or(0);
            let t = c.text(n);
            if hit(&N6_REFUSE, t) || hit(&NO_DEMAND, t) {
                e.push(format!(
                    "agree_turn の発言 {n} は断りの言葉を含む。先方が日時を了承した発言を選ぶ。了承した発言が無ければ result は「決まらなかった」"
                ));
            }
        }
        if o.get("when")
            .and_then(Value::as_str)
            .is_none_or(|w| w.trim().is_empty())
        {
            e.push("result が「日程が決まった」なら when に決まった日時を書く".into());
        }
        if !e.is_empty() {
            return Err(e);
        }
        let n = o.get("agree_turn").and_then(as_int).unwrap_or(0);
        if let Some(why) = n6_not_agreed(c, start, n) {
            rep.push(format!("発言 {n} は合意とみなさない: {why}"));
            return Ok(
                json!({"result": "決まらなかった", "agree_turn": null, "quote": null, "when": null}),
            );
        }
        return Ok(
            json!({"result": SCHEDULED, "agree_turn": o["agree_turn"].clone(),
            "quote": o["agree_quote"].clone(), "when": o["when"].clone()}),
        );
    }
    if !o["agree_turn"].is_null() || !o["when"].is_null() {
        rep.push("決まらなかったので agree_turn・when を外した".into());
    }
    Ok(json!({"result": "決まらなかった", "agree_turn": null, "quote": null, "when": null}))
}

/// 日時にも確認にも触れているか (日時の復唱・Zoom・メールなど)
fn n6_confirms(t: &str) -> bool {
    has_time(t) || hit(&DAY_RE, t) || hit(&WD_RE, t) || hit(&DAY_NAMED, t) || hit(&N6_CONFIRM, t)
}

/// MiniMax が「日程が決まった」とした合意の発言 n を、コードで確かめる。合意とみなせないときは理由を返す。
/// 2026-12-30 の抜き打ち検査で見つかった取り違え (「大丈夫です」の断り・在席の確認・日時を出していない) を止める
fn n6_not_agreed(c: &Ctx, start: i64, n: i64) -> Option<&'static str> {
    // 合意の後、営業が日時を復唱する・Zoom やメールを確かめるなどの確認をしている (営業の 3 発言以内)。
    // 合意の発言が営業自身なら、その発言で確かめていればよい
    let after: Vec<&GTurn> = c
        .turns
        .iter()
        .filter(|t| t.n > n && t.sp == "営")
        .take(3)
        .collect();
    let own = c.t(n).is_some_and(|t| t.sp == "営" && n6_confirms(&t.text));
    if !own && !after.iter().any(|t| n6_confirms(&t.text)) {
        return Some(match after.first() {
            None => "合意の後に営業の発言が無いまま電話が終わっている",
            Some(r) if hit(&N6_CLOSE, &r.text) => {
                "合意の直後に営業が日時を確かめずに電話を終えている（断りの「大丈夫です」「結構です」）"
            }
            Some(_) => "合意の後に営業が日時を確かめていない（復唱・Zoom・メールの確認が無い）",
        });
    }
    // 合意の前の営業の問いかけが、担当者の在席の確認だった
    if let Some(q) = c.turns.iter().rev().find(|t| t.n < n && t.sp == "営") {
        if hit(&N6_PRESENCE, &q.text)
            && !hit(&N6_CONFIRM, &q.text)
            && !q.text.contains("お時間")
            && !q.text.contains("ご都合")
        {
            return Some("営業が聞いたのは担当者の在席で、商談の日時ではない");
        }
    }
    // 合意までに日時が一度も出ていない
    let upto = (n + 3).min(c.last);
    if !c.turns.iter().any(|t| {
        start <= t.n
            && t.n <= upto
            && (has_time(&t.text)
                || hit(&DAY_RE, &t.text)
                || hit(&WD_RE, &t.text)
                || hit(&DAY_NAMED, &t.text))
    }) {
        return Some("合意までに日時が出ていない");
    }
    None
}

/// 営業が冒頭で人を呼び、受付が取り次がずに止めた電話か (接触の判定で MiniMax を呼ぶ前に使う)
pub fn reception_stopped(turns: &[TalkTurn]) -> bool {
    struct NoChat;
    impl Chat for NoChat {
        async fn chat(&self, _: &[(String, String)], _: u32) -> Result<String, ChatError> {
            Err(ChatError::Transport("none".into()))
        }
    }
    let h = Harness::new(&NoChat, turns, NaiveDate::from_ymd_opt(2000, 1, 1).unwrap());
    let hi = h.ctx.last.min(40);
    matches!(reception_gate(&h.ctx, hi), Some(Gate::Reception))
}

// ---------------------------------------------------------------------------
// 全体
// ---------------------------------------------------------------------------

/// 電話の時刻 (エポックミリ秒) の JST の日
pub fn jst_day(call_ms: i64) -> NaiveDate {
    let jst = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
    chrono::DateTime::from_timestamp_millis(call_ms)
        .map(|t| t.with_timezone(&jst).date_naive())
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2000, 1, 1).unwrap())
}

fn all(v: &str) -> Vec<(String, String)> {
    ITEMS
        .iter()
        .map(|k| (k.to_string(), v.to_string()))
        .collect()
}

fn why_all(w: &str) -> HashMap<String, String> {
    ITEMS
        .iter()
        .map(|k| (k.to_string(), w.to_string()))
        .collect()
}

/// 段を決まった順に進め、事実からコードで判定する
pub async fn run<C: Chat>(
    chat: &C,
    turns: &[TalkTurn],
    call_ms: i64,
) -> Result<GraphResult, Abort> {
    if ja_ratio(turns) < 0.5 {
        return Ok(GraphResult {
            items: all(NG),
            why: why_all("文字起こしが日本語になっていない"),
            facts: json!({}),
            log: vec![],
        });
    }
    let mut h = Harness::new(chat, turns, jst_day(call_ms));
    let mut facts = Map::new();
    let n1 = h.n1().await?.map(|v| apply_gate(&h.ctx, v));
    facts.insert("N1".into(), n1.clone().unwrap_or(Value::Null));
    let Some(n1) = n1 else {
        return Ok(GraphResult {
            items: all(NG),
            why: why_all("N1 接続を判定できない"),
            facts: Value::Object(facts),
            log: h.log,
        });
    };
    if n1["reached"] != json!(true) {
        return Ok(GraphResult {
            items: all(NA),
            why: why_all("担当者と話せていない"),
            facts: Value::Object(facts),
            log: h.log,
        });
    }
    let start = n1["reached_turn"].as_i64().unwrap_or(1);
    let offers = h.n2(start).await?;
    facts.insert("N2".into(), offers.clone().unwrap_or(Value::Null));
    let first = offers
        .as_ref()
        .and_then(|o| o.as_array())
        .and_then(|a| a.first())
        .and_then(|x| x["turn"].as_i64());
    let intro_end = first.unwrap_or(h.ctx.last);
    let n3 = h.n3(start, intro_end).await?;
    facts.insert("N3".into(), n3.clone().unwrap_or(Value::Null));
    let replies = match offers.as_ref().and_then(|o| o.as_array()) {
        None => None,
        Some(a) if a.is_empty() => Some(json!([])),
        Some(a) => h.n4(a).await?,
    };
    facts.insert("N4".into(), replies.clone().unwrap_or(Value::Null));
    let n5 = h.n5(start).await?;
    facts.insert("N5".into(), n5.unwrap_or(Value::Null));
    let n6 = h.n6(start).await?;
    facts.insert("N6".into(), n6.unwrap_or(Value::Null));
    let facts = Value::Object(facts);
    let (items, why) = derive(&facts, &h.ctx);
    Ok(GraphResult {
        items,
        why,
        facts,
        log: h.log,
    })
}

/// 事実から 10 項目を決める (試作の run の後半)。facts は N1〜N5 (失敗した段は null)
fn derive(facts: &Value, c: &Ctx) -> (Vec<(String, String)>, HashMap<String, String>) {
    let mut st: HashMap<&str, &str> = ITEMS.iter().map(|k| (*k, NG)).collect();
    let mut why: HashMap<String, String> = HashMap::new();
    let n3 = get(facts, "N3");
    let offers = get(facts, "N2").and_then(Value::as_array);
    let replies = get(facts, "N4").and_then(Value::as_array);
    let n5 = get(facts, "N5");
    let off_by: HashMap<i64, &Value> = offers
        .map(|a| {
            a.iter()
                .filter_map(|o| o["turn"].as_i64().map(|t| (t, o)))
                .collect()
        })
        .unwrap_or_default();
    let near = |o: &Value| NEAR.contains(&s_of(o, "when"));
    // 入り
    match n3 {
        None => {
            for k in [
                "intro_prev_and_purpose",
                "intro_no_job_type",
                "no_demand_question",
            ] {
                why.insert(k.into(), "N3 入りを判定できない".into());
            }
        }
        Some(n3) => {
            let pt = get(n3, "prev_time");
            st.insert(
                "intro_prev_and_purpose",
                if pt.is_some() && get(n3, "prev_purpose").is_some() {
                    DONE
                } else {
                    NOT
                },
            );
            let recent = pt.is_some_and(|p| s_of(p, "ago") == "今週・先週")
                || get(n3, "posting_seen").is_some();
            st.insert(
                "intro_no_job_type",
                if get(n3, "job_type").is_some() && !recent {
                    NOT
                } else {
                    DONE
                },
            );
            let dq = get(n3, "demand_question");
            st.insert(
                "no_demand_question",
                if dq.is_some_and(|d| s_of(d, "kind") == DEMAND_KINDS[0]) {
                    NOT
                } else {
                    DONE
                },
            );
        }
    }
    // 最初の打診
    match offers {
        None => {
            for k in [
                "first_offer_near",
                "first_offer_time",
                "specific_no_reoffer",
                "vague_busy_reoffer",
                "nanno_return",
            ] {
                why.insert(k.into(), "N2 打診を判定できない".into());
            }
        }
        Some(offers) => {
            let f = offers.first();
            let is_near =
                f.is_some_and(|f| ["日と時刻", "日だけ"].contains(&s_of(f, "form")) && near(f));
            st.insert("first_offer_near", if is_near { DONE } else { NOT });
            if is_near {
                let t = f.unwrap()["turn"].as_i64().unwrap_or(0);
                st.insert(
                    "first_offer_time",
                    if has_time(c.text(t)) { DONE } else { NOT },
                );
            } else {
                st.insert("first_offer_time", NA);
                why.insert(
                    "first_offer_time".into(),
                    "最初の打診が近々の具体的な日ではない".into(),
                );
            }
            match replies {
                None => {
                    for k in ["specific_no_reoffer", "vague_busy_reoffer"] {
                        why.insert(k.into(), "N4 返事を判定できない".into());
                    }
                }
                Some(replies) => {
                    let next_offer = |r: &Value| {
                        if s_of(r, "action") == "次の打診をした" {
                            r["action_turn"]
                                .as_i64()
                                .and_then(|a| off_by.get(&a).copied())
                        } else {
                            None
                        }
                    };
                    match replies
                        .iter()
                        .find(|r| s_of(r, "reply_type") == "具体的な断り")
                    {
                        None => {
                            st.insert("specific_no_reoffer", NA);
                        }
                        Some(sp) => {
                            let ok = next_offer(sp).is_some_and(near);
                            st.insert("specific_no_reoffer", if ok { DONE } else { NOT });
                        }
                    }
                    match replies
                        .iter()
                        .find(|r| s_of(r, "reply_type") == "漠然とした断り")
                    {
                        None => {
                            st.insert("vague_busy_reoffer", NA);
                        }
                        Some(vg) => {
                            let vt = vg["offer_turn"].as_i64().unwrap_or(0);
                            let prior = offers
                                .iter()
                                .filter(|o| o["turn"].as_i64().unwrap_or(0) <= vt)
                                .count();
                            let mut ok = next_offer(vg).is_some_and(|n| {
                                near(n) && has_time(c.text(n["turn"].as_i64().unwrap_or(0)))
                            });
                            ok = ok || (s_of(vg, "action") == "先方に選ばせた" && prior >= 2);
                            st.insert("vague_busy_reoffer", if ok { DONE } else { NOT });
                        }
                    }
                }
            }
        }
    }
    // 何の件・需要の否定
    match n5 {
        None => {
            for k in ["nanno_return", "nanno_content", "demand_denied_short"] {
                why.insert(k.into(), "N5 何の件を判定できない".into());
                st.insert(k, NG);
            }
        }
        Some(n5) => {
            let asks: Vec<&Value> = n5["asks"]
                .as_array()
                .map(|a| a.iter().collect())
                .unwrap_or_default();
            if asks.is_empty() {
                st.insert("nanno_return", NA);
                st.insert("nanno_content", NA);
            } else {
                if let Some(offers) = offers {
                    let a = asks[0];
                    let base = a["answer_turn"]
                        .as_i64()
                        .filter(|x| *x != 0)
                        .or(a["turn"].as_i64())
                        .unwrap_or(0);
                    let back = offers.iter().any(|o| {
                        o["turn"].as_i64().unwrap_or(0) > base
                            && ["日と時刻", "日だけ"].contains(&s_of(o, "form"))
                    });
                    st.insert("nanno_return", if back { DONE } else { NOT });
                }
                let ys = asks.iter().find(|a| s_of(a, "type") == "用件の確認");
                st.insert(
                    "nanno_content",
                    match ys {
                        None => NA,
                        Some(y) if s_of(y, "answer") == "会社と目的まで答えた" => DONE,
                        Some(_) => NOT,
                    },
                );
            }
            st.insert(
                "demand_denied_short",
                match get(n5, "demand_denied") {
                    None => NA,
                    Some(d) if s_of(d, "action") == "何度も聞き直した" => NOT,
                    Some(_) => DONE,
                },
            );
        }
    }
    (
        ITEMS
            .iter()
            .map(|k| (k.to_string(), st[k].to_string()))
            .collect(),
        why,
    )
}

// ---------------------------------------------------------------------------
// 本番の形へ (judge::JudgeOutput)
// ---------------------------------------------------------------------------

/// 「判定できない」の項目に残すメモの頭 (status は na。集計の分母に入れない)
pub const NG_NOTE: &str = "判定できない";
/// 日程が決まった (judge::SCHEDULED と同じ)
const SCHEDULED: &str = "日程が決まった";

fn ev(v: Option<&Value>) -> Vec<u32> {
    turn_of(v).map(|t| vec![t as u32]).unwrap_or_default()
}

fn reply_ev(r: &Value) -> Vec<u32> {
    let mut e: Vec<u32> = r["offer_turn"]
        .as_i64()
        .map(|t| t as u32)
        .into_iter()
        .collect();
    if let Some(a) = r["reply_turns"].as_array() {
        e.extend(a.iter().filter_map(as_int).map(|t| t as u32));
    }
    if let Some(a) = r["action_turn"].as_i64() {
        e.push(a as u32);
    }
    e
}

/// 項目ごとの根拠の発言番号 (事実から)
fn evidence(facts: &Value, id: &str) -> Vec<u32> {
    let n3 = get(facts, "N3");
    let offers = get(facts, "N2").and_then(Value::as_array);
    let replies = get(facts, "N4").and_then(Value::as_array);
    let n5 = get(facts, "N5");
    let find_reply = |t: &str| {
        replies
            .and_then(|a| a.iter().find(|r| s_of(r, "reply_type") == t))
            .map(reply_ev)
            .unwrap_or_default()
    };
    let asks: Vec<&Value> = n5
        .and_then(|n| n["asks"].as_array())
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let ask_ev = |a: &Value| {
        let mut e = ev(Some(a));
        if let Some(x) = a["answer_turn"].as_i64() {
            e.push(x as u32);
        }
        e
    };
    match id {
        "intro_prev_and_purpose" => {
            let mut e = ev(n3.and_then(|n| get(n, "prev_time")));
            e.extend(ev(n3.and_then(|n| get(n, "prev_purpose"))));
            e
        }
        "intro_no_job_type" => {
            let mut e = ev(n3.and_then(|n| get(n, "job_type")));
            e.extend(ev(n3.and_then(|n| get(n, "posting_seen"))));
            e
        }
        "first_offer_near" | "first_offer_time" => ev(offers.and_then(|a| a.first())),
        "no_demand_question" => ev(n3.and_then(|n| get(n, "demand_question"))),
        "specific_no_reoffer" => find_reply("具体的な断り"),
        "vague_busy_reoffer" => find_reply("漠然とした断り"),
        "nanno_return" => asks.first().map(|a| ask_ev(a)).unwrap_or_default(),
        "nanno_content" => asks
            .iter()
            .find(|a| s_of(a, "type") == "用件の確認")
            .map(|a| ask_ev(a))
            .unwrap_or_default(),
        "demand_denied_short" => ev(n5.and_then(|n| get(n, "demand_denied"))),
        _ => vec![],
    }
}

/// 判定の結果 → 表に残す形。checks の順。ヒアリングの項目は該当なし (後で `apo_link` が付ける)。
/// - reached_person / reception: N1。outcome: 担当者に届かなければ「担当者不在」、届いたら N6 結果の答え。\n///   N6 を判定できなかったときだけ、N4 で日程が決まった打診があれば「日程が決まった」、無ければ「決まらなかった」(N1・N4 も判定できなければ None)
/// - first_date_turn: 日まで出した最初の打診
pub fn to_output(
    g: &GraphResult,
    checks: &super::checks::Checks,
    turns: &[TalkTurn],
) -> super::judge::JudgeOutput {
    use super::judge::{
        advice_for, is_hearing, na_item, quote_from, status_from_ja, summary_of, StoredItem,
    };
    let by: HashMap<&str, &str> = g
        .items
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let items: Vec<StoredItem> = checks
        .checks
        .iter()
        .map(|c| {
            if is_hearing(c) {
                return na_item(c, None);
            }
            let v = by.get(c.id.as_str()).copied().unwrap_or(NG);
            if v == NG {
                let w = g
                    .why
                    .get(&c.id)
                    .map_or(String::new(), |w| format!("（{w}）"));
                return na_item(c, Some(&format!("{NG_NOTE}{w}")));
            }
            let status = status_from_ja(v);
            let evidence = evidence(&g.facts, &c.id);
            StoredItem {
                id: c.id.clone(),
                status: status.to_string(),
                quote: quote_from(turns, &evidence),
                evidence,
                advice: advice_for(c, status),
                note: g.why.get(&c.id).cloned(),
                answer: None,
                asked: None,
                answered: None,
                counted_from: None,
            }
        })
        .collect();
    let n1 = get(&g.facts, "N1");
    let reached = n1.map(|n| n["reached"] == json!(true));
    let replies = get(&g.facts, "N4").and_then(Value::as_array);
    let n6 = get(&g.facts, "N6").filter(|v| !v.is_null());
    let outcome = match (reached, replies) {
        (Some(false), _) => Some("担当者不在".to_string()),
        (Some(true), _) if n6.is_some() => n6.map(|n| s_of(n, "result").to_string()),
        (Some(true), Some(r)) => Some(
            if r.iter().any(|x| s_of(x, "action") == SCHEDULED) {
                SCHEDULED
            } else {
                "決まらなかった"
            }
            .to_string(),
        ),
        (Some(true), None)
            if get(&g.facts, "N2")
                .and_then(Value::as_array)
                .is_some_and(|a| a.is_empty()) =>
        {
            Some("決まらなかった".to_string())
        }
        _ => None,
    };
    let first_date_turn = get(&g.facts, "N2")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .find(|o| ["日と時刻", "日だけ"].contains(&s_of(o, "form")))
        })
        .and_then(|o| o["turn"].as_i64())
        .map(|t| t as u32);
    let summary = summary_of(&items);
    super::judge::JudgeOutput {
        reached_person: reached,
        reception: n1.and_then(|n| n["reception"].as_bool()),
        first_date_turn,
        outcome,
        items,
        summary,
    }
}

// ---------------------------------------------------------------------------
// 手元の照合用 (MiniMax を呼ばない)
// ---------------------------------------------------------------------------

/// 照合用: 試作が残した事実から項目を決め直す
pub fn derive_from_facts(facts: &Value, turns: &[TalkTurn], call_ms: i64) -> Vec<(String, String)> {
    struct NoChat;
    impl Chat for NoChat {
        async fn chat(&self, _: &[(String, String)], _: u32) -> Result<String, ChatError> {
            Err(ChatError::Transport("none".into()))
        }
    }
    let h = Harness::new(&NoChat, turns, jst_day(call_ms));
    match get(facts, "N1") {
        None => all(NG),
        Some(n1) if n1["reached"] != json!(true) => all(NA),
        Some(_) => derive(facts, &h.ctx).0,
    }
}

/// 照合用: 試作が残した事実のうち、コードが決める部分を決め直して食い違いを返す
/// (N1 の担当者が出た発言、N2 の打診の形と何日後か、N3 の前回の時期、N4 の返事の範囲)
pub fn recheck_code_parts(facts: &Value, turns: &[TalkTurn], call_ms: i64) -> Vec<String> {
    struct NoChat;
    impl Chat for NoChat {
        async fn chat(&self, _: &[(String, String)], _: u32) -> Result<String, ChatError> {
            Err(ChatError::Transport("none".into()))
        }
    }
    let h = Harness::new(&NoChat, turns, jst_day(call_ms));
    let c = &h.ctx;
    let mut diffs = vec![];
    // N1
    if let Some(n1) = get(facts, "N1").filter(|n| n.get("person_raw").is_some()) {
        let hi = c.last.min(40);
        let sen: Vec<i64> = c
            .turns
            .iter()
            .filter(|t| t.n <= hi && t.sp == "先")
            .map(|t| t.n)
            .collect();
        let mut o = json!({"handoff": n1["handoff"], "absent": n1["absent"], "answer": n1["answer"], "person": n1["person_raw"]});
        let mut rep = vec![];
        match n1_check(c, &mut o, &mut rep, hi, &sen) {
            Ok(r) => {
                if r["reached_turn"] != n1["reached_turn"] || r["person"] != n1["person"] {
                    diffs.push(format!(
                        "N1: py ({}, {}) rs ({}, {})",
                        n1["person"], n1["reached_turn"], r["person"], r["reached_turn"]
                    ));
                }
            }
            Err(e) => diffs.push(format!("N1 検査: {e:?}")),
        }
    }
    // N2: 残った打診だけで決め直す (外した打診は記録に無いので比べない)
    if let Some(offers) = get(facts, "N2").and_then(Value::as_array) {
        let start = get(facts, "N1")
            .and_then(|n| n["reached_turn"].as_i64())
            .unwrap_or(1);
        let raw: Vec<(i64, String)> = offers
            .iter()
            .map(|o| {
                (
                    o["turn"].as_i64().unwrap_or(0),
                    s_of(o, "quote").to_string(),
                )
            })
            .collect();
        let mut rep = vec![];
        let mine = n2_decide(c, &raw, start, &mut rep);
        if mine.len() != offers.len() {
            diffs.push(format!("N2: 件数 py {} rs {}", offers.len(), mine.len()));
        } else {
            for (p, r) in offers.iter().zip(&mine) {
                for k in ["day", "weekday", "rel", "form", "when"] {
                    if p[k] != r[k] {
                        diffs.push(format!(
                            "N2 打診 {} {k}: py {} rs {}",
                            p["turn"], p[k], r[k]
                        ));
                    }
                }
            }
        }
        // N4 の返事の範囲
        if let Some(replies) = get(facts, "N4").and_then(Value::as_array) {
            let segs = n4_segments(c, offers);
            for (p, s) in replies.iter().zip(&segs) {
                let rt: Vec<i64> = p["reply_turns"]
                    .as_array()
                    .map(|a| a.iter().filter_map(as_int).collect())
                    .unwrap_or_default();
                if rt != s.reply || p["action_turn"].as_i64() != s.act {
                    diffs.push(format!(
                        "N4 打診 {}: py {:?}/{} rs {:?}/{:?}",
                        p["offer_turn"], rt, p["action_turn"], s.reply, s.act
                    ));
                }
            }
        }
    }
    // N3 の前回の時期
    if let (Some(n3), Some(start)) = (
        get(facts, "N3"),
        get(facts, "N1").and_then(|n| n["reached_turn"].as_i64()),
    ) {
        if let Some(pt) = get(n3, "prev_time") {
            let end = get(facts, "N2")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(|x| x["turn"].as_i64())
                .unwrap_or(c.last);
            let intro: Vec<&str> = c
                .turns
                .iter()
                .filter(|t| start <= t.n && t.n <= end && t.sp == "営")
                .map(|t| t.text.as_str())
                .collect();
            let ago = decide_ago(s_of(pt, "quote"), &intro.join(" "), c.date);
            if s_of(pt, "ago") != ago {
                diffs.push(format!("N3 ago: py {} rs {ago}", pt["ago"]));
            }
        }
    }
    diffs
}

/// 照合用: N6 結果だけを回す (担当者が出た発言 start から)。
pub async fn outcome_only<C: Chat>(
    chat: &C,
    turns: &[TalkTurn],
    call_ms: i64,
    start: i64,
) -> Result<(Option<Value>, Vec<NodeLog>), Abort> {
    let mut h = Harness::new(chat, turns, jst_day(call_ms));
    let r = h.n6(start).await?;
    Ok((r, h.log))
}

/// 照合用: 各段のプロンプト (N1・N2・N3・N4・N5)。N4 は渡した打診 (試作の事実の N2) で作る
pub fn prompts_for_check(
    turns: &[TalkTurn],
    call_ms: i64,
    start: i64,
    end: i64,
    offers: &[Value],
) -> Vec<String> {
    struct NoChat;
    impl Chat for NoChat {
        async fn chat(&self, _: &[(String, String)], _: u32) -> Result<String, ChatError> {
            Err(ChatError::Transport("none".into()))
        }
    }
    let h = Harness::new(&NoChat, turns, jst_day(call_ms));
    let c = &h.ctx;
    let mut out = vec![
        n1_prompt(c, c.last.min(40)),
        n2_prompt(c, start),
        n3_prompt(c, start, end),
    ];
    let segs = n4_segments(c, offers);
    let asked: Vec<&Seg> = segs.iter().filter(|s| !s.reply.is_empty()).collect();
    let keys: Vec<String> = asked.iter().map(|s| s.offer.to_string()).collect();
    out.push(if asked.is_empty() {
        String::new()
    } else {
        n4_prompt(c, &asked, &keys)
    });
    out.push(n5_prompt(c, start));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regexes_compile() {
        for r in [
            &*TIME_RE,
            &*DAY_RE,
            &*WD_RE,
            &*ABSENT_FIX,
            &*MONTH_RE,
            &*NO_DEMAND,
            &*N6_REFUSE,
            &*CHANGED_STRONG,
        ] {
            let _ = r.is_match("テスト");
        }
        assert!(has_time("15時か16時"));
        assert!(!has_time("時間がない"));
        assert!(hit(&ABSENT_FIX, "今いません"));
        assert!(!hit(&ABSENT_FIX, "すいません"));
    }

    #[test]
    fn seq_ratio_matches_difflib() {
        // difflib.SequenceMatcher(None, 'abcd', 'bcde').ratio() == 0.75
        let a: Vec<char> = "abcd".chars().collect();
        let b: Vec<char> = "bcde".chars().collect();
        assert!((seq_ratio(&a, &b) - 0.75).abs() < 1e-9);
    }
}
