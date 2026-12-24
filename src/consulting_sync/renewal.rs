//! 継続回数・事業所名・拠点キー・契約種別 (非公開リポジトリの `consulting_renewal/renewal_no.py` の写し)。
//!
//! 継続回数の数字は「取引名の枝番」、同じ顧客かどうかは「取引先コード」で決める。
//! 系列のキーは (取引先コード, 事業所のまとまり, 契約種別の系列)。コードが無い取引は事業所キーで束ねる。
//! 取引名の接頭辞 (「サブスク継続④＿再契約＿」など) は繰り返し剥がす。
//! 正規表現・並べ方・警告の文は元と同じにする (画面と前回の値がこれで決まっているため)。

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization;

const KIND_PAT: &str =
    "サブスク継続|AirWork広告運用|エントリーフォーム|マーケ関連|請負契約|求人追加|一次対応|\
再契約|紹介料|スポット|単発|年契約|深耕|初回|紹介|マーケ|請負";
const EXTRA: &str = "サブスク新規|サブスク継続|サブスク|再契約継続|基本料プラン|基本料|\
満了済オプション|満了|オプション|追加プラン|Airワーク有料課金|\
Airワーク|AirWork|広告運用|サイト作成|まき直し|巻き直し|深耕枠|\
定期|継続|新規|追加";
const MARU: &str = "①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳";
/// 新規契約と同じ扱いの種別
const NEW_CONTRACT_KINDS: &[&str] = &["再契約", "深耕", "紹介料", "紹介", "初回"];
/// メイン契約の系譜 (1 つの系列に束ねる)
const MAIN_KINDS: &[&str] = &[
    "",
    "サブスク継続",
    "サブスク",
    "サブスク新規",
    "再契約継続",
    "継続",
    "新規",
    "基本料プラン",
    "基本料",
    "定期",
];
const VARIANT_TAILS: &[&str] = &["本社", "本店", "本部", "全社"];
pub const MAIN_SERIES: &str = "__main__";
pub const SRC_NAME: &str = "取引名";
pub const SRC_FILLED: &str = "系列順位(補完)";
pub const SRC_ROUND_START: &str = "ラウンド開始";

struct Res {
    token: Regex,
    kind_one: Regex,
    tail: Regex,
    corp: Regex,
    junk: Regex,
    maru: Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| {
        let r = |p: &str| Regex::new(p).expect("renewal regex");
        Res {
            token: r(&format!(
                r"^(?:{KIND_PAT}|{EXTRA})([{MARU}0-9]*)\s*[＿_\-–—　 ]*"
            )),
            kind_one: r(&format!(r"^(?:{KIND_PAT}|{EXTRA})")),
            tail: r(&format!(
                r"\s*[-–—]\s*(新しい取引|年契約[{MARU}0-9]*|継続[{MARU}0-9]*)\s*$"
            )),
            corp: r(r"(株式会社|有限会社|合同会社|合資会社|協同組合|一般社団法人|医療法人社団|医療法人|社会福祉法人|学校法人|\(株\)|\(有\))"),
            junk: r(r"[\s　・･_＿‐-―\-−()（）\[\]【】,、.。/／\&]"),
            maru: r(&format!("[{MARU}]")),
        }
    })
}

fn seq_of(raw: &str) -> i64 {
    let Some(first) = raw.chars().next() else {
        return 0;
    };
    if let Some(i) = MARU.chars().position(|c| c == first) {
        return i as i64 + 1;
    }
    let d: String = raw.chars().filter(|c| c.is_numeric()).collect();
    d.parse::<i64>().unwrap_or(0)
}

/// 接頭辞を繰り返し剥がす → (残り, 剥がした種別, 枝番の最大)
pub fn strip_prefixes(name: &str) -> (String, Vec<String>, i64) {
    let r = res();
    let mut s: String = name.nfkc().collect::<String>().trim().to_string();
    let mut kinds = Vec::new();
    let mut seqs = Vec::new();
    for _ in 0..6 {
        let Some(m) = r.token.captures(&s) else {
            break;
        };
        let end = m.get(0).map_or(0, |x| x.end());
        let rest = s[end..].to_string();
        if rest.is_empty() {
            break;
        }
        let kind = r
            .kind_one
            .find(&s)
            .map(|x| x.as_str().to_string())
            .unwrap_or_default();
        kinds.push(kind);
        seqs.push(seq_of(m.get(1).map_or("", |x| x.as_str())));
        s = rest;
    }
    let s = r.tail.replace_all(&s, "").to_string();
    let trimmed = s.trim_matches(|c| " 　_＿-–—".contains(c)).to_string();
    (trimmed, kinds, seqs.into_iter().max().unwrap_or(0))
}

pub fn is_round_start(name: &str) -> bool {
    let (_, kinds, _) = strip_prefixes(name);
    !kinds.is_empty()
        && kinds
            .iter()
            .all(|k| NEW_CONTRACT_KINDS.contains(&k.as_str()))
}

pub fn name_renewal_no(name: &str) -> i64 {
    strip_prefixes(name).2
}

pub fn contract_kind(name: &str) -> String {
    let (_, kinds, _) = strip_prefixes(name);
    kinds
        .into_iter()
        .find(|k| {
            !NEW_CONTRACT_KINDS.contains(&k.as_str())
                && !["継続", "新規", "サブスク新規"].contains(&k.as_str())
        })
        .unwrap_or_else(|| "(新規)".into())
}

fn series_kind(name: &str) -> String {
    let k = contract_kind(name);
    if k == "(新規)" || MAIN_KINDS.contains(&k.as_str()) {
        MAIN_SERIES.into()
    } else {
        k
    }
}

pub fn display_name(name: &str) -> String {
    let (rest, _, _) = strip_prefixes(name);
    res().maru.replace_all(&rest, "").trim().to_string()
}

pub fn kyoten_key(name: &str) -> String {
    let r = res();
    let s = r.corp.replace_all(&display_name(name), "").to_string();
    r.junk.replace_all(&s, "").to_lowercase()
}

fn is_variant(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    let (lo, hi) = if a.chars().count() <= b.chars().count() {
        (a, b)
    } else {
        (b, a)
    };
    hi.starts_with(lo) && VARIANT_TAILS.contains(&&hi[lo.len()..])
}

/// `assign` に渡す 1 件 (値は HubSpot のまま。無ければ空)
#[derive(Debug, Clone, Default)]
pub struct DealIn {
    pub id: String,
    pub dealname: String,
    pub code_of_customer: String,
    pub contract_start_date: String,
    pub createdate: String,
}

/// 取引ごとの継続回数
#[derive(Debug, Clone, Default)]
pub struct Assigned {
    pub renewal_no: i64,
    pub contract_round: i64,
    pub source: &'static str,
    pub series_source: &'static str,
    pub warnings: Vec<String>,
}

type SeriesKey = (String, String, String);

fn build_series(deals: &[DealIn]) -> HashMap<String, SeriesKey> {
    let ky_of = |d: &DealIn| {
        let k = kyoten_key(&d.dealname);
        if k.is_empty() {
            format!("__raw__{}", d.dealname)
        } else {
            k
        }
    };
    let mut by_code: BTreeMap<String, std::collections::BTreeSet<String>> = BTreeMap::new();
    for d in deals {
        if d.code_of_customer.is_empty() {
            continue;
        }
        by_code
            .entry(d.code_of_customer.clone())
            .or_default()
            .insert(ky_of(d));
    }
    let mut cluster: HashMap<(String, String), String> = HashMap::new();
    for (code, kys) in &by_code {
        let mut sorted: Vec<&String> = kys.iter().collect();
        sorted.sort_by(|a, b| (a.chars().count(), *a).cmp(&(b.chars().count(), *b)));
        let mut reps: Vec<String> = Vec::new();
        for ky in sorted {
            if let Some(r) = reps.iter().find(|r| is_variant(r, ky)) {
                cluster.insert((code.clone(), ky.clone()), r.clone());
            } else {
                reps.push(ky.clone());
                cluster.insert((code.clone(), ky.clone()), ky.clone());
            }
        }
    }
    deals
        .iter()
        .map(|d| {
            let ky = ky_of(d);
            let key = if d.code_of_customer.is_empty() {
                ("__nocode__".to_string(), ky, series_kind(&d.dealname))
            } else {
                let c = cluster
                    .get(&(d.code_of_customer.clone(), ky.clone()))
                    .cloned()
                    .unwrap_or(ky);
                (d.code_of_customer.clone(), c, series_kind(&d.dealname))
            };
            (d.id.clone(), key)
        })
        .collect()
}

/// 取引ごとに継続回数を決める (Python `assign(fill_missing=True)`)
pub fn assign(deals: &[DealIn]) -> HashMap<String, Assigned> {
    let keys = build_series(deals);
    // 系列ごとの取引 (系列の順は結果に影響しない)
    let mut groups: HashMap<&SeriesKey, Vec<&DealIn>> = HashMap::new();
    for d in deals {
        if let Some(k) = keys.get(&d.id) {
            groups.entry(k).or_default().push(d);
        }
    }
    let mut res = HashMap::new();
    for (key, mut rs) in groups {
        let sort_key = |d: &DealIn| {
            let csd: String = d.contract_start_date.chars().take(10).collect();
            (
                if csd.is_empty() {
                    "9999-99-99".to_string()
                } else {
                    csd
                },
                d.createdate.clone(),
                d.id.clone(),
            )
        };
        rs.sort_by_key(|d| sort_key(d));
        let mut rnd = 1i64;
        let mut round_pos = 0i64;
        let mut prev_no: Option<i64> = None;
        for (i, d) in rs.iter().enumerate() {
            let seq = name_renewal_no(&d.dealname);
            let starts = is_round_start(&d.dealname);
            let mut warn = Vec::new();
            let (no, src);
            if starts && seq == 0 {
                if i > 0 {
                    rnd += 1;
                }
                round_pos = 0;
                no = 0;
                src = if i > 0 { SRC_ROUND_START } else { SRC_NAME };
            } else if starts && seq > 0 {
                if i > 0 && prev_no.is_some_and(|p| seq <= p) {
                    rnd += 1;
                    round_pos = 0;
                }
                no = seq;
                src = SRC_NAME;
                warn.push("新規扱いの種別に枝番が付いている(ラウンド起点が不明)".to_string());
            } else if seq > 0 {
                if let Some(p) = prev_no.filter(|p| seq < *p) {
                    warn.push(format!("枝番が逆転している(前={p} → 今={seq})"));
                }
                no = seq;
                src = SRC_NAME;
                round_pos += 1;
            } else if i == 0 {
                no = 0;
                src = SRC_NAME;
            } else {
                round_pos += 1;
                no = round_pos;
                src = SRC_FILLED;
                warn.push("取引名に枝番が書かれていないため系列順位で補完した".to_string());
            }
            if src == SRC_NAME && seq > 0 {
                round_pos = round_pos.max(seq);
            }
            res.insert(
                d.id.clone(),
                Assigned {
                    renewal_no: no,
                    contract_round: rnd,
                    source: src,
                    series_source: if key.0 != "__nocode__" {
                        "取引先コード"
                    } else {
                        "事業所名"
                    },
                    warnings: warn,
                },
            );
            prev_no = Some(no);
        }
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 接頭辞は繰り返し剥がし_枝番は最大を採る() {
        let (rest, kinds, seq) = strip_prefixes("サブスク継続④＿再契約＿サンプル木材株式会社");
        assert_eq!(seq, 4);
        assert_eq!(kinds, ["サブスク継続", "再契約"]);
        assert_eq!(rest, "サンプル木材株式会社");
        assert!(!is_round_start(
            "サブスク継続④＿再契約＿サンプル木工株式会社"
        ));
        assert!(is_round_start("再契約＿株式会社サンプル"));
        assert_eq!(name_renewal_no("求人追加＿サンプル"), 0);
        assert_eq!(contract_kind("求人追加＿サンプル"), "求人追加");
        assert_eq!(contract_kind("サブスク継続②＿サンプル"), "サブスク継続");
        assert_eq!(contract_kind("サンプル"), "(新規)");
    }

    #[test]
    fn 拠点キーは法人格と記号を落とし_前方一致では束ねない() {
        assert_eq!(
            kyoten_key("サンプル工業株式会社"),
            kyoten_key("サンプル工業")
        );
        assert_ne!(
            kyoten_key("株式会社サンプル商事"),
            kyoten_key("株式会社サンプル商事北支店")
        );
        assert_eq!(
            display_name("サブスク継続③＿サンプル物流 - 新しい取引"),
            "サンプル物流"
        );
    }

    fn d(id: &str, name: &str, code: &str, start: &str) -> DealIn {
        DealIn {
            id: id.into(),
            dealname: name.into(),
            code_of_customer: code.into(),
            contract_start_date: start.into(),
            createdate: String::new(),
        }
    }

    #[test]
    fn 枝番が欠けても数字は取引名から_書かれていなければ系列順位で補う() {
        let deals = [
            d("1", "サンプル運輸", "C1", "2025-01-01"),
            d("2", "サブスク継続④＿サンプル運輸", "C1", "2025-04-01"),
            d("3", "サンプル運輸", "C1", "2025-07-01"),
            d("4", "再契約＿サンプル運輸", "C1", "2025-10-01"),
        ];
        let a = assign(&deals);
        assert_eq!(a["1"].renewal_no, 0);
        assert_eq!(a["2"].renewal_no, 4);
        assert_eq!(a["3"].renewal_no, 5);
        assert_eq!(a["3"].source, SRC_FILLED);
        assert_eq!(a["4"].renewal_no, 0);
        assert_eq!(a["4"].contract_round, 2);
        assert_eq!(a["4"].source, SRC_ROUND_START);
        assert_eq!(a["1"].series_source, "取引先コード");
    }
}
