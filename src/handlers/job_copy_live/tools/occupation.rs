//! 「同じ職種」の決まり（仮）。直すときはこのファイルだけを直す。
//!
//! 新しい区分は作らず、HR_HR にある 2 つを順に使う。
//! 1. `listing_moves::job_kind`: 言葉の終わりに近いものを見る 16 の区分（運転・倉庫・製造・事務など）
//! 2. `apply_reasons::classify`（`occupation_groups.json`）: 10 の大まかな区分。1 で決まらないときだけ
//!
//! 見る文字は、Indeed に出している職種名（AirWork は「職種」）→ 求人票の「職種」→ 求人名の順。
use super::*;

/// 表に出す区分の名前。2 で決めたものは大まかだと分かるようにする。
pub(super) fn of_text(text: &str) -> Option<String> {
    super::moves::job_kind(text)
        .map(str::to_owned)
        .or_else(|| crate::handlers::job_copy_live::apply_reasons::classify(text).map(coarse))
}
fn coarse(group: &str) -> String {
    format!("{group}（大まかな区分）")
}
pub(super) fn of(row: &Listing) -> Option<String> {
    [&row.summary.occupation, &row.summary.job_kind, &row.title]
        .into_iter()
        .flatten()
        .find_map(|text| of_text(text))
}
/// 画面に出す職種の文字（区分ではなく、求人に書いてあるもの）。
pub(super) fn label(row: &Listing) -> Option<&str> {
    [&row.summary.occupation, &row.summary.job_kind, &row.title]
        .into_iter()
        .find_map(|v| v.as_deref().map(str::trim).filter(|v| !v.is_empty()))
}
/// 質問の言葉との一致: 職種・求人名にその言葉があるか、言葉が区分の名前そのもの。
pub(super) fn matches(row: &Listing, word: &str) -> bool {
    let needle = normalize(word);
    if needle.is_empty() {
        return true;
    }
    [&row.summary.occupation, &row.summary.job_kind, &row.title]
        .into_iter()
        .flatten()
        .any(|text| normalize(text).contains(&needle))
        || of(row).is_some_and(|kind| {
            normalize(&kind) == needle || normalize(&kind) == normalize(&coarse(word.trim()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kinds_come_from_the_existing_tables() {
        for (text, kind) in [
            ("ルート配送ドライバー", Some("運転")),
            ("工場の一般事務", Some("事務")),
            ("化学製造オペレーター", Some("製造")),
            ("学童保育スタッフ", Some("介護（大まかな区分）")),
            ("書き写し", None),
        ] {
            assert_eq!(of_text(text).as_deref(), kind, "{text}");
        }
    }
}
