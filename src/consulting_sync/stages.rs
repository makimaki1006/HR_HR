//! 納品管理パイプラインのステージの分類 (非公開リポジトリの `job_application_sync/deal_stages.py` の写し)。
//!
//! 日ごとの台帳 (`consulting_snapshot`、PR #688) にも同じ表がある。両方が main に入ったら、どちらか 1 つにまとめる。
//!
//! 「この取引は生きているか」をステージ ID の表で決める。ラベルの部分一致や HubSpot の `isClosed` は
//! 誤判定するため使わない (元の説明のとおり)。知らない ID は「不明」に倒す。

pub const PIPELINE_NOUHIN: &str = "21596025";

pub const STAGE_LABELS: &[(&str, &str)] = &[
    ("52016153", "運用MTG実施前"),
    ("52016154", "運用MTG実施済"),
    ("52016155", "求人出稿完了"),
    ("1281184160", "継続_定期実施前（早巻き）"),
    ("1049738304", "オプション（求人追加・一次対応）"),
    ("121846962", "基本料プラン"),
    ("52016156", "定期1"),
    ("121846961", "定期2"),
    ("164378752", "定期3"),
    ("164378755", "定期4"),
    ("164378758", "定期5"),
    ("1177549843", "定期6"),
    ("1177549844", "定期7"),
    ("1177549845", "定期8"),
    ("1177549846", "定期9"),
    ("1177549847", "定期10"),
    ("1177549848", "定期11"),
    ("164378760", "継続MTG前_壁打ち済"),
    ("52016157", "継続MTG"),
    (
        "1216616080",
        "Tヨミ：10％未満（継続に対して否定的意見、解約意向がある提案（10％未満））",
    ),
    ("1216616081", "Dヨミ：20％（継続意思不明だが提案中）"),
    ("1216616082", "Cヨミ：50％（担当者の継続意思あり）"),
    ("1216616083", "Bヨミ：80％（決裁者の継続意思あり）"),
    ("1281526627", "満了済オプション（一次対応・追加）"),
    ("1016664339", "解約済架電禁止先"),
    ("90598807", "解約済（充足）"),
    ("52016159", "解約済(成果不足)"),
    ("52016158", "解約済(会社方針・その他)"),
    ("66848546", "継続済"),
    ("1278456227", "マーケ関連"),
];

const KAIYAKU: &[&str] = &["1016664339", "90598807", "52016159", "52016158"];
const ENDED_ONLY: &[&str] = &["66848546", "1281526627"];

pub const KIND_KAIYAKU: &str = "解約済";
pub const KIND_ENDED: &str = "契約終了";
pub const KIND_WRITABLE: &str = "書込可";
pub const KIND_UNKNOWN: &str = "不明";

pub fn label(stage_id: &str) -> &'static str {
    STAGE_LABELS
        .iter()
        .find(|(id, _)| *id == stage_id)
        .map(|(_, l)| *l)
        .unwrap_or("")
}

/// ステージ ID → 4 つの分類
pub fn classify(stage_id: &str) -> &'static str {
    if KAIYAKU.contains(&stage_id) {
        KIND_KAIYAKU
    } else if ENDED_ONLY.contains(&stage_id) {
        KIND_ENDED
    } else if STAGE_LABELS.iter().any(|(id, _)| *id == stage_id) {
        KIND_WRITABLE
    } else {
        KIND_UNKNOWN
    }
}

/// HubSpot から取った {ステージ ID: ラベル} と表を突き合わせる (増えた・消えたステージの警告)
pub fn check_labels(api: &[(String, String)]) -> Vec<String> {
    let mut w = Vec::new();
    for (id, l) in api {
        if !STAGE_LABELS.iter().any(|(s, _)| s == id) {
            w.push(format!(
                "未知のステージが増えています: {id} 『{l}』 → 分類「不明」として扱います"
            ));
        }
    }
    for (id, l) in STAGE_LABELS {
        if !api.iter().any(|(s, _)| s == id) {
            w.push(format!("ステージが消えています: {id} 『{l}』"));
        }
    }
    w
}
