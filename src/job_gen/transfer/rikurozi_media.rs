//! リクロジメディアの 54 列の CSV と、HRハッカーの店舗一覧の読み方。
//! PR #509（「リクロジ向けの案」の出力の変更、未マージ）から、写し方と書き出しだけを取り出したもの。
//! #509 が入ったら、`job_gen::rikurozi` のものに一本化する。
use super::Row;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// リクロジメディアの求人一括登録 CSV の列（2026-11-24 の書き出しと同じ順）。
pub const MEDIA_COLUMNS: [&str; 54] = [
    "求人ID",
    "投稿日時",
    "投稿者",
    "公開",
    "応募タイプ",
    "求人情報タイトル",
    "アイキャッチ画像",
    "ピックアップ",
    "急募",
    "掲載開始日",
    "掲載終了日",
    "応募開始日",
    "応募終了日",
    "特集",
    "こだわり",
    "必要資格",
    "必要資格について",
    "職種",
    "雇用形態",
    "募集背景",
    "職務内容",
    "募集予定人数",
    "雇用期間",
    "試用期間",
    "勤務時間",
    "面接時に持参するもの",
    "採用担当者より",
    "休日・休暇",
    "福利厚生",
    "加入保険",
    "受動喫煙防止措置事項",
    "給与体系",
    "給与下限",
    "給与上限",
    "給与備考",
    "時間外労働",
    "勤務先名",
    "人材紹介会社名",
    "郵便番号",
    "地域",
    "都道府県",
    "市区町村",
    "町域",
    "番地・建物",
    "勤務地詳細",
    "最寄駅",
    "最寄駅からのアクセス",
    "他交通手段でのアクセス",
    "求職者へのメッセージ",
    "掲載申請",
    "掲載判定",
    "掲載判定理由",
    "掲載日時",
    "URL",
];
/// 職務内容の最後に必ず入れる2行（2026-11-26 ユーザー決定）。
pub const DUTIES_FIXED_LINES: &str =
    "従事すべき業務の変更の範囲：会社の定める業務\n就業場所の変更の範囲：会社の定める就業場所";
/// HRハッカーの店舗一覧（店舗管理の書き出し）の1行。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Store {
    pub name: String,
    pub zip: String,
    pub prefecture: String,
    pub city: String,
    pub town: String,
    pub banchi: String,
    pub building: String,
    pub station: String,
    pub access: String,
}
/// 店舗一覧の CSV（HRハッカーの店舗管理の「ファイル出力」。Shift_JIS、BOM 付き UTF-8 も読む）から店舗を探す。
pub fn find_store(bytes: &[u8], shop_id: &str) -> anyhow::Result<Option<Store>> {
    let text = match bytes.strip_prefix(b"\xef\xbb\xbf") {
        Some(utf8) => std::borrow::Cow::Owned(String::from_utf8(utf8.to_vec())?),
        None => match std::str::from_utf8(bytes) {
            Ok(utf8) => std::borrow::Cow::Borrowed(utf8),
            Err(_) => encoding_rs::SHIFT_JIS.decode(bytes).0,
        },
    };
    let mut reader = csv::Reader::from_reader(text.as_bytes());
    let headers = reader.headers()?.clone();
    let index = |name: &str| headers.iter().position(|h| h.trim() == name);
    let id = index("店舗id").ok_or_else(|| anyhow::anyhow!("店舗一覧に店舗idの列がありません"))?;
    for record in reader.records() {
        let record = record?;
        if record.get(id).map(str::trim) != Some(shop_id.trim()) {
            continue;
        }
        let get = |name: &str| {
            index(name)
                .and_then(|i| record.get(i))
                .unwrap_or("")
                .to_owned()
        };
        return Ok(Some(Store {
            name: get("店舗名"),
            zip: get("郵便番号"),
            prefecture: get("都道府県"),
            city: get("市区町村"),
            town: get("町名"),
            banchi: get("番地"),
            building: get("建物名"),
            station: get("最寄り駅"),
            access: get("アクセス方法"),
        }));
    }
    Ok(None)
}
/// 写した値の破損（文字化けの「?」・日付に化けた番地・勤務時間に入った金額）の理由。無ければ None。
pub fn damaged_reason(
    label: &str,
    value: Option<&str>,
    store: Option<&Store>,
) -> Option<&'static str> {
    let v = value.unwrap_or("");
    if ["勤務地", "最寄駅", "最寄駅からのアクセス", "勤務時間"].contains(&label) && v.contains('?')
    {
        return Some("書き出しで読めなくなった字（?）が入っています。確認してください。");
    }
    if label == "勤務地" && store.is_some_and(|st| date_like(&st.banchi)) {
        return Some("店舗一覧の番地が日付の形（2001-8-3 など）に化けています。正しい番地を確認してください。");
    }
    if label == "勤務時間" && v.contains('円') {
        return Some("勤務時間に金額が入っています（元の求人の列のずれ）。確認してください。");
    }
    None
}
/// 値の頭に重なった見出し（「勤務時間：」など）を除く（点検の指摘 4-5）。
pub fn strip_label(value: &str, labels: &[&str]) -> String {
    let v = value.trim();
    for label in labels {
        for sep in ['：', ':'] {
            if let Some(rest) = v.strip_prefix(&format!("{label}{sep}")) {
                return rest.trim_start().to_owned();
            }
        }
    }
    v.to_owned()
}
/// 番地が表計算ソフトで日付に化けた形（「2001-8-3」）か。元の番地は分からないので要確認にする（点検の指摘 4-2）。
fn date_like(value: &str) -> bool {
    regex::Regex::new(r"^\d{4}[-/]\d{1,2}[-/]\d{1,2}(?:[ T].*)?$")
        .expect("regex")
        .is_match(value.trim())
}
/// HRハッカーの「職業紹介（正社員）」をメディアの「正社員」にする。それ以外はそのまま。
pub fn employment(value: &str) -> String {
    let v = value.trim();
    v.strip_prefix("職業紹介（")
        .and_then(|rest| rest.strip_suffix('）'))
        .unwrap_or(v)
        .to_owned()
}
/// 店舗名から社内用の「_番号」「_メモ」を除く。書き出しで読めなくなった字（?）が残る名前は使わない。
pub fn workplace_name(name: &str) -> Option<String> {
    let mut out = String::new();
    let mut skipping = false;
    for c in name.chars() {
        if c == '_' || c == '＿' {
            skipping = true;
            continue;
        }
        if skipping && c.is_whitespace() {
            skipping = false;
        }
        if !skipping {
            out.push(c);
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // 末尾の2桁以上の管理番号（「多摩営業所827」）も社内用なので除く（点検の指摘 4-4）。
    let digits = out
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || ('０'..='９').contains(c))
        .count();
    let out = if digits >= 2 && digits < out.chars().count() {
        out.chars()
            .take(out.chars().count() - digits)
            .collect::<String>()
            .trim_end()
            .to_owned()
    } else {
        out
    };
    (!out.is_empty() && !out.contains('?')).then_some(out)
}
/// 郵便番号はメディアの書き方（123-4567）にそろえる。7桁でなければそのまま。
/// 店舗一覧の書き出しは郵便番号の頭の0が落ちる（003-0029 → 30029）ので、7桁に戻してからつなぐ。
pub fn zip(value: &str) -> String {
    let mut digits: String = value.nfkc().filter(char::is_ascii_digit).collect();
    if (5..7).contains(&digits.len()) {
        digits = format!("{digits:0>7}");
    }
    if digits.len() == 7 {
        format!("{}-{}", &digits[..3], &digits[3..])
    } else {
        value.trim().to_owned()
    }
}
fn csv_newlines(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}
pub fn csv(row: &Row) -> anyhow::Result<String> {
    let mut writer = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    writer.write_record(MEDIA_COLUMNS)?;
    writer.write_record(
        MEDIA_COLUMNS
            .iter()
            .map(|c| csv_newlines(row.get(*c).map(String::as_str).unwrap_or_default())),
    )?;
    Ok(format!(
        "\u{feff}{}",
        String::from_utf8(writer.into_inner()?)?
    ))
}
