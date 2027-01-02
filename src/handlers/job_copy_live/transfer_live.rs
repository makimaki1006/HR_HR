//! 転載先の媒体に、もう公開中の求人があるか (D321)。二重に載せないために、案を作る前と画面に出すときに見る。**読むだけ**。
//!
//! - 見るのは、元の求人が付いた取引と、同じ会社のほかの取引の求人のうち、HubSpot で「公開中」の AirWork とリクロジの求人
//! - ほかの取引の求人は、前の契約や別の拠点のこともあるので、両方合っても止めず、確かめてもらう
//! - アイデム・ジモティーの求人は HubSpot に載らないので、ここでは分からない
//! - 媒体ごとに言い方を変えて載せることが多く、求人名が違うだけでは別の求人と言えない。
//!   両方合うときだけ「同じ」とし、ほかは人に確かめてもらう
use std::collections::{BTreeSet, HashMap, HashSet};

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
    /// 同じ会社の、別の取引に付いた求人。
    pub other_deal: bool,
    /// 求人名と勤務地が両方合う。
    pub matched: bool,
}

/// 元の求人から見た、1 つの媒体の公開中の求人。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
pub struct TransferLive {
    pub medium: String,
    /// 同じ求人がもう公開中（案を作らない）。false なら、同じ求人か決めきれない。
    pub same: bool,
    /// 両方合うもの、同じ取引のものから先に、[`JOBS_MAX`] 件まで。
    pub jobs: Vec<TransferLiveJob>,
    /// 並べきれなかった数。
    pub more: usize,
}

/// 1 つの媒体で並べる求人の数
const JOBS_MAX: usize = 10;

/// 元の求人ごとに見つかったもの。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// 無い媒体は入れない
    pub media: HashMap<String, Vec<TransferLive>>,
    /// 同じ会社のほかの取引を見られなかった元の求人 (会社が無い・読めない)
    pub company_unread: HashSet<String>,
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

/// 1 件の元の求人を、同じ取引の求人 (自分を含む) と、同じ会社のほかの取引の求人と比べる
fn compare(
    source: &HubSpotRecord,
    mates: &[&HubSpotRecord],
    others: &[&HubSpotRecord],
) -> Vec<TransferLive> {
    let of = |medium: &str| {
        let job = |r: &HubSpotRecord, other_deal: bool| TransferLiveJob {
            listing_id: r.id.clone(),
            title: text(r, "hs_name").into(),
            place: place(r),
            other_deal,
            matched: is_same(source, r),
        };
        let on = |list: &[&HubSpotRecord], other: bool| -> Vec<TransferLiveJob> {
            let live = list.iter().filter(|r| is_on(r, medium));
            live.map(|r| job(r, other)).collect()
        };
        let mut jobs = on(mates, false);
        let same = jobs.iter().any(|j| j.matched);
        if same {
            jobs.retain(|j| j.matched);
        } else {
            jobs.extend(on(others, true));
            jobs.sort_by_key(|j| !j.matched);
        }
        let more = jobs.len().saturating_sub(JOBS_MAX);
        jobs.truncate(JOBS_MAX);
        (!jobs.is_empty()).then(|| TransferLive {
            medium: medium.into(),
            same,
            jobs,
            more,
        })
    };
    SEEN_MEDIA.into_iter().filter_map(of).collect()
}

fn failed(e: crate::hubspot::HubSpotError) {
    tracing::warn!(
        error_kind = e.error_kind(),
        "転載案: 媒体の公開中の求人を読めませんでした"
    );
}

type Links = HashMap<String, Vec<String>>;

fn unique(v: &Links) -> Vec<String> {
    let all: BTreeSet<&String> = v.values().flatten().collect();
    all.into_iter().cloned().collect()
}

/// 関連をまとめて読む。一部でも読めなければ Err
async fn links(hs: &HubSpotClient, from: &str, to: &str, ids: &[String]) -> Result<Links, ()> {
    if ids.is_empty() {
        return Ok(Links::new());
    }
    (hs.batch_association_ids_complete(from, to, ids).await).map_err(failed)
}

/// 求人をまとめて読む。多すぎる・返らない求人があれば Err
async fn listings(
    hs: &HubSpotClient,
    ids: &[String],
) -> Result<HashMap<String, HubSpotRecord>, ()> {
    if ids.len() > MAX {
        tracing::warn!("転載案: 求人が多すぎて、媒体の公開中の求人を見られません");
        return Err(());
    }
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = (hs.batch_read(LISTING, ids, &PROPERTIES).await).map_err(failed)?;
    let rows: HashMap<String, HubSpotRecord> =
        rows.into_iter().map(|r| (r.id.clone(), r)).collect();
    if ids.iter().any(|id| !rows.contains_key(id)) {
        tracing::warn!("転載案: 返らなかった求人があり、媒体の公開中の求人を見きれません");
        return Err(());
    }
    Ok(rows)
}

/// 同じ会社のほかの取引の求人。
struct Company {
    /// 取引 → 会社
    of_deal: Links,
    /// 会社 → 取引
    deals: Links,
    /// 取引 → 求人
    listings: Links,
    rows: HashMap<String, HubSpotRecord>,
}

async fn company(
    hs: &HubSpotClient,
    deals: &[String],
    known: &HashMap<String, HubSpotRecord>,
) -> Result<Company, ()> {
    let of_deal = links(hs, "deals", "companies", deals).await?;
    let all = links(hs, "companies", "deals", &unique(&of_deal)).await?;
    let others: Vec<String> = (unique(&all).into_iter())
        .filter(|d| !deals.contains(d))
        .collect();
    let of_others = links(hs, "deals", LISTING, &others).await?;
    let new: Vec<String> = (unique(&of_others).into_iter())
        .filter(|l| !known.contains_key(l))
        .collect();
    Ok(Company {
        of_deal,
        deals: all,
        listings: of_others,
        rows: listings(hs, &new).await?,
    })
}

/// 元の求人ごとの、媒体の公開中の求人。
/// 元の求人が付いた取引の分は、一部でも読めなければ Err (「無い」と取り違えない)。
/// 同じ会社のほかの取引の分は、読めなければ [`Found::company_unread`] に入れて、案は止めない
pub(crate) async fn of(hs: &HubSpotClient, ids: &[String]) -> Result<Found, ()> {
    let deals_of = links(hs, LISTING, "deals", ids).await?;
    let deals = unique(&deals_of);
    let listings_of = links(hs, "deals", LISTING, &deals).await?;
    let mut all: BTreeSet<String> = unique(&listings_of).into_iter().collect();
    all.extend(ids.iter().cloned());
    let all: Vec<String> = all.into_iter().collect();
    let rows = listings(hs, &all).await?;
    let company = company(hs, &deals, &rows).await.ok();

    let mut found = Found::default();
    for id in ids {
        let mine: Vec<&String> = deals_of.get(id).into_iter().flatten().collect();
        let mut mates: BTreeSet<&String> = (mine.iter().filter_map(|d| listings_of.get(*d)))
            .flatten()
            .collect();
        mates.insert(id);
        let companies: Option<BTreeSet<&String>> = company.as_ref().and_then(|c| {
            // 会社の付いていない取引があれば、見きれていない
            let each = mine
                .iter()
                .map(|d| c.of_deal.get(*d).filter(|v| !v.is_empty()));
            let all: Option<Vec<_>> = each.collect();
            all.filter(|v| !v.is_empty())
                .map(|v| v.into_iter().flatten().collect())
        });
        let mut others: BTreeSet<&String> = BTreeSet::new();
        match (&company, companies) {
            (Some(c), Some(companies)) => {
                let deals = (companies.iter().filter_map(|x| c.deals.get(*x))).flatten();
                for d in deals.filter(|d| !mine.contains(d)) {
                    let here = listings_of.get(d).or_else(|| c.listings.get(d));
                    others.extend(here.into_iter().flatten().filter(|l| !mates.contains(l)));
                }
            }
            _ => {
                found.company_unread.insert(id.clone());
            }
        }
        let row = |l: &&String| {
            rows.get(*l)
                .or_else(|| company.as_ref().and_then(|c| c.rows.get(*l)))
        };
        let mates: Vec<&HubSpotRecord> = mates.iter().filter_map(row).collect();
        let others: Vec<&HubSpotRecord> = others.iter().filter_map(row).collect();
        (found.media).insert(id.clone(), compare(&rows[id], &mates, &others));
    }
    Ok(found)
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
            let found = compare(&source, &mates, &[]);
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
        assert!(compare(&two, &[&two], &[])[0].same);
    }
    /// 同じ会社の別の取引の求人は、両方合っても止めず、合うものから先に並べる
    #[test]
    fn 別の取引の求人は_合っても止めずに並べる() {
        let job = |id: &str, name: &str| {
            row(
                id,
                &[
                    ("hs_name", name),
                    ("id_airwork", "9"),
                    ("kyuujin_status", "公開中"),
                    ("qinwude", "見本市1-2"),
                ],
            )
        };
        let source = row(
            "1",
            &[("hs_name", "4tドライバー"), ("qinwude", "見本市1-2")],
        );
        let (near, far) = (job("2", "事務"), job("3", "4tドライバー"));
        let m = &compare(&source, &[&source, &near], &[&far])[0];
        assert!(!m.same);
        let shown: Vec<_> = (m.jobs.iter())
            .map(|j| (j.listing_id.as_str(), j.other_deal, j.matched))
            .collect();
        assert_eq!(shown, [("3", true, true), ("2", false, false)]);
        // 同じ取引に同じ求人があれば、それだけを出して止める
        let m = &compare(&source, &[&source, &far], &[&near])[0];
        assert!(m.same && m.jobs.len() == 1);
        // 多ければ数だけを添える
        let many: Vec<_> = (0..13).map(|n| job(&format!("9{n}"), "事務")).collect();
        let m = &compare(&source, &[&source], &many.iter().collect::<Vec<_>>())[0];
        assert_eq!((m.jobs.len(), m.more), (JOBS_MAX, 3));
    }

    /// 取引 → 会社 → ほかの取引 → 求人とたどる。会社が無い・読めないときも、この取引の分は返す
    #[tokio::test]
    async fn 同じ会社の別の取引までたどり_見られなければ印を付ける() {
        use crate::hubspot::ClientOptions;
        use axum::{http::StatusCode, response::IntoResponse, Json, Router};
        use serde_json::json;
        async fn find(company_ok: bool) -> Found {
            let app = Router::new().fallback(move |uri: axum::http::Uri| async move {
                let link = |from: &str, to: &[i64]| {
                    let to: Vec<_> = to.iter().map(|t| json!({ "toObjectId": t })).collect();
                    json!({"from": {"id": from}, "to": to})
                };
                let job = |id: &str, airwork: &str| {
                    json!({"id": id, "properties": {
                        "hs_name": "見本の求人", "qinwude": "見本市1-2",
                        "id_airwork": airwork, "kyuujin_status": "公開中",
                    }})
                };
                let results = match uri.path() {
                    "/crm/v4/associations/0-420/deals/batch/read" => {
                        json!([link("1", &[70]), link("2", &[80])])
                    }
                    // 80 には会社が付いていない
                    "/crm/v4/associations/deals/companies/batch/read" => {
                        if !company_ok {
                            return StatusCode::BAD_REQUEST.into_response();
                        }
                        return Json(json!({"results": [link("70", &[50])], "errors": [{
                            "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                            "context": {"fromObjectId": ["80"]},
                        }]}))
                        .into_response();
                    }
                    "/crm/v4/associations/companies/deals/batch/read" => {
                        json!([link("50", &[70, 71])])
                    }
                    "/crm/v4/associations/deals/0-420/batch/read" => {
                        json!([link("70", &[1]), link("80", &[2]), link("71", &[9])])
                    }
                    "/crm/v3/objects/0-420/batch/read" => {
                        json!([job("1", ""), job("2", ""), job("9", "77")])
                    }
                    p => panic!("想定外: {p}"),
                };
                Json(json!({ "results": results })).into_response()
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let hs = HubSpotClient::new("fake".into(), &base, ClientOptions::default()).unwrap();
            of(&hs, &["1".into(), "2".into()]).await.unwrap()
        }
        let found = find(true).await;
        let m = &found.media["1"][0];
        assert!(!m.same && m.jobs[0].other_deal && m.jobs[0].matched);
        assert_eq!(m.jobs[0].listing_id, "9");
        assert!(found.media["2"].is_empty());
        assert_eq!(found.company_unread, HashSet::from(["2".to_string()]));
        let found = find(false).await;
        assert!(found.media["1"].is_empty());
        assert_eq!(found.company_unread.len(), 2);
    }
}
