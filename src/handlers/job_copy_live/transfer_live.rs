//! 転載先の媒体に、もう公開中の求人があるか (D321)。二重に載せないために、案を作る前と画面に出すときに見る。**読むだけ**。
//!
//! - 見るのは、元の求人が付いた取引の求人のうち、HubSpot で「公開中」の AirWork とリクロジの求人
//! - アイデム・ジモティーの求人は HubSpot に載らないので、ここでは分からない
//! - 媒体ごとに言い方を変えて載せることが多く、求人名が違うだけでは別の求人と言えない。
//!   両方合うときだけ「同じ」とし、ほかは人に確かめてもらう
use std::collections::{BTreeSet, HashMap};

use serde::Serialize;
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

use crate::hubspot::{HubSpotClient, HubSpotRecord};

const LISTING: &str = "0-420";
const PROPERTIES: [&str; 11] = [
    "hs_name",
    "kyuujin_status",
    "id_hrhakkaa",
    "id_airwork",
    "id_reclogi",
    MOTO,
    "kinmuchi_juusho",
    "qinwude",
    "todoufuken",
    "shikuchouson",
    "url_airwork",
];
/// リクロジの求人の、元の HRハッカーの求人番号
const MOTO: &str = "reclogi_moto_hr_kyuujin_id";
/// 1 回に読む求人の上限。超えたら読めなかったことにする (一部だけ見て「無い」と言わない)
const MAX: usize = 2000;

/// HubSpot で公開中の求人を見られる媒体
pub(crate) const SEEN_MEDIA: [&str; 2] = ["airwork", "rikurozi"];

/// 公開中の求人 1 件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct TransferLiveJob {
    pub listing_id: String,
    pub title: String,
    pub place: String,
}

/// 元の求人から見た、1 つの媒体の公開中の求人。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct TransferLive {
    pub medium: String,
    /// 同じ求人がもう公開中（案を作らない）。false なら、同じ求人か決めきれない。
    pub same: bool,
    pub jobs: Vec<TransferLiveJob>,
}

fn text<'a>(r: &'a HubSpotRecord, key: &str) -> &'a str {
    (r.properties.get(key).and_then(Option::as_deref))
        .unwrap_or("")
        .trim()
}

/// 勤務地: 番地までの住所、無ければ勤務地、無ければ都道府県と市区町村（転載案の元の求人と同じ順）
fn place(r: &HubSpotRecord) -> String {
    for key in ["kinmuchi_juusho", "qinwude"] {
        if !text(r, key).is_empty() {
            return text(r, key).into();
        }
    }
    format!("{}{}", text(r, "todoufuken"), text(r, "shikuchouson"))
}

/// 求人名を比べる形: 全角半角をそろえ、空白と記号を除く
fn title_key(s: &str) -> String {
    let s = s.nfkc().flat_map(char::to_lowercase);
    s.filter(|c| c.is_alphanumeric()).collect()
}

/// 住所を比べる形: さらに「大字」「字」を除き、「3丁目1番地2号」と「3-1-2」を同じにする。
/// 数字の区切りは残す（「33-1」と「3-31」を同じにしない）
fn place_key(s: &str) -> String {
    let mut s: String = s.nfkc().filter(|c| !c.is_whitespace()).collect();
    for unit in ["丁目", "番地の", "番地", "番", "号"] {
        s = s.replace(unit, "-");
    }
    let s = s.replace("大字", "").replace('字', "");
    let mut out = String::new();
    for c in s.chars() {
        let dash = "-‐‑‒–—―−ー".contains(c) && out.ends_with(|p: char| p.is_ascii_digit());
        if dash {
            out.push('-');
        } else if c.is_alphanumeric() && c != 'ー' {
            out.push(c);
        }
    }
    out.trim_end_matches('-').to_string()
}

/// どの媒体の求人か。2 つの媒体の番号を持つ求人票もある
fn is_on(r: &HubSpotRecord, medium: &str) -> bool {
    let id = match medium {
        "airwork" => "id_airwork",
        "rikurozi" => "id_reclogi",
        _ => return false,
    };
    !text(r, id).is_empty() && text(r, "kyuujin_status") == "公開中"
}

fn is_same(source: &HubSpotRecord, other: &HubSpotRecord) -> bool {
    if source.id == other.id {
        return true;
    }
    let hrh = text(source, "id_hrhakkaa");
    if !hrh.is_empty() && text(other, MOTO) == hrh {
        return true;
    }
    let same = |a: String, b: String| !a.is_empty() && a == b;
    same(
        title_key(text(source, "hs_name")),
        title_key(text(other, "hs_name")),
    ) && same(place_key(&place(source)), place_key(&place(other)))
}

/// 1 件の元の求人を、同じ取引の求人 (自分を含む) と比べる
fn compare(source: &HubSpotRecord, mates: &[&HubSpotRecord]) -> Vec<TransferLive> {
    let of = |medium: &str| {
        let on: Vec<_> = mates.iter().filter(|r| is_on(r, medium)).collect();
        let same: Vec<_> = (on.iter().filter(|r| is_same(source, r)).copied()).collect();
        let (is_same, list) = if same.is_empty() {
            (false, on)
        } else {
            (true, same)
        };
        (!list.is_empty()).then(|| TransferLive {
            medium: medium.into(),
            same: is_same,
            jobs: (list.iter())
                .map(|r| TransferLiveJob {
                    listing_id: r.id.clone(),
                    title: text(r, "hs_name").into(),
                    place: place(r),
                })
                .collect(),
        })
    };
    SEEN_MEDIA.into_iter().filter_map(of).collect()
}

/// 元の求人ごとの、媒体の公開中の求人 (無い媒体は入れない)。一部でも読めなければ Err (「無い」と取り違えない)。
pub(crate) async fn of(
    hs: &HubSpotClient,
    ids: &[String],
) -> Result<HashMap<String, Vec<TransferLive>>, ()> {
    let failed = |e: crate::hubspot::HubSpotError| {
        tracing::warn!(
            error_kind = e.error_kind(),
            "転載案: 媒体の公開中の求人を読めませんでした"
        );
    };
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let unique = |v: &HashMap<String, Vec<String>>| -> BTreeSet<String> {
        v.values().flatten().cloned().collect()
    };
    let deals_of = (hs
        .batch_association_ids_complete(LISTING, "deals", ids)
        .await)
        .map_err(failed)?;
    let deals: Vec<String> = unique(&deals_of).into_iter().collect();
    let listings_of = if deals.is_empty() {
        HashMap::new()
    } else {
        (hs.batch_association_ids_complete("deals", LISTING, &deals)
            .await)
            .map_err(failed)?
    };
    let mut all = unique(&listings_of);
    all.extend(ids.iter().cloned());
    if all.len() > MAX {
        tracing::warn!("転載案: 取引に付いた求人が多すぎて、媒体の公開中の求人を見られません");
        return Err(());
    }
    let all: Vec<String> = all.into_iter().collect();
    let rows = (hs.batch_read(LISTING, &all, &PROPERTIES).await).map_err(failed)?;
    let rows: HashMap<&str, &HubSpotRecord> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    if all.iter().any(|id| !rows.contains_key(id.as_str())) {
        tracing::warn!("転載案: 返らなかった求人があり、媒体の公開中の求人を見きれません");
        return Err(());
    }
    Ok((ids.iter())
        .map(|id| {
            let deals = deals_of.get(id).into_iter().flatten();
            let mut mates: BTreeSet<&str> = (deals.filter_map(|d| listings_of.get(d)))
                .flatten()
                .map(String::as_str)
                .collect();
            mates.insert(id);
            let mates: Vec<&HubSpotRecord> = mates.iter().map(|m| rows[m]).collect();
            (id.clone(), compare(rows[id.as_str()], &mates))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, props: &[(&str, &str)]) -> HubSpotRecord {
        HubSpotRecord {
            id: id.into(),
            properties: (props.iter())
                .map(|(k, v)| (k.to_string(), Some(v.to_string())))
                .collect(),
            created_at: None,
            updated_at: None,
            archived: false,
        }
    }

    #[test]
    fn 住所は書き方をそろえて比べ_番地の区切りは残す() {
        for (a, b) in [
            (
                "見本県見本市中区倉田３３１番地３",
                "見本県見本市中区倉田331-3",
            ),
            ("見本市大字浮谷７０５番地１", "見本市 浮谷705－1"),
            ("見本市常葉町字樋ノ口35", "見本市常葉町樋ノ口35番地"),
            ("見本市丸山1丁目1214", "見本市丸山1-1214"),
        ] {
            assert_eq!(place_key(a), place_key(b));
        }
        assert_ne!(place_key("見本市倉田33-1"), place_key("見本市倉田3-31"));
        assert_ne!(place_key("見本市"), place_key("見本市倉田33-1"));
        assert_eq!(
            title_key("【急募】４ｔ ドライバー"),
            title_key("急募・4Tドライバー")
        );
    }

    #[test]
    fn 求人名と勤務地が両方合うときだけ同じとし_ほかは決めきれないとする() {
        let live = ("kyuujin_status", "公開中");
        let here = ("kinmuchi_juusho", "見本市倉田331-3");
        let source = row(
            "1",
            &[
                ("hs_name", "4tドライバー"),
                ("id_hrhakkaa", "77"),
                live,
                here,
            ],
        );
        let job = |id: &str, name: &str, medium: &str, at: &str| {
            row(
                id,
                &[("hs_name", name), (medium, "9"), live, ("qinwude", at)],
            )
        };
        let air = |name: &str, at: &str| job("2", name, "id_airwork", at);
        let result = |others: &[HubSpotRecord]| {
            let mut mates = vec![&source];
            mates.extend(others);
            let found = compare(&source, &mates);
            found
                .into_iter()
                .map(|m| (m.medium, m.same, m.jobs.len()))
                .collect::<Vec<_>>()
        };
        let a = |same: bool, n: usize| vec![("airwork".to_string(), same, n)];
        assert!(result(&[]).is_empty());
        assert_eq!(
            result(&[air("４ｔ ドライバー", "見本市倉田331番地3")]),
            a(true, 1)
        );
        // 勤務地だけ・求人名だけ・勤務地が空は、決めきれない
        assert_eq!(
            result(&[air("4t運搬ドライバー", "見本市倉田331-3")]),
            a(false, 1)
        );
        assert_eq!(result(&[air("4tドライバー", "見本市")]), a(false, 1));
        assert_eq!(result(&[air("4tドライバー", "")]), a(false, 1));
        // 同じ求人があれば、その求人だけを出す
        let both = [
            air("4tドライバー", "見本市倉田331-3"),
            job("3", "事務", "id_airwork", "見本市"),
        ];
        assert_eq!(result(&both), a(true, 1));
        // リクロジは、元の求人番号が同じなら名前が違っても同じ求人
        let mut moto = job("4", "配送スタッフ", "id_reclogi", "見本市");
        moto.properties.insert(MOTO.into(), Some("77".into()));
        assert_eq!(
            result(&[moto.clone()]),
            vec![("rikurozi".to_string(), true, 1)]
        );
        // 終わった求人は見ない
        moto.properties
            .insert("kyuujin_status".into(), Some("公開終了".into()));
        assert!(result(&[moto]).is_empty());
        // 元の求人票そのものが AirWork にも出ている
        let mut two = source.clone();
        two.properties.insert("id_airwork".into(), Some("9".into()));
        assert!(compare(&two, &[&two])[0].same);
    }
}
