//! 取引の「見え方」。[`super::HubSpotClient::with_lens`] の複製だけが使い、ほかの呼び出しは何も変わらない。
//!
//! 練習の枠 (ADR-051) のため: 決まった取引だけがあるように見せ、HubSpot の値の上に枠の中の値を重ねる。
//! 周回と下書きは、HubSpot を読む所を 1 つも変えずに、練習の取引だけで動く。
//!
//! - 取引の検索は HubSpot に送らず、番号で読んだ値に重ねてから、ここで条件を見る
//!   (HubSpot の検索は枠の中のステージを知らず、反映も遅れるため)
//! - 応募の検索は、いつも 0 件 (練習の応募は、まだ周回で見ない)
//! - 番号で読んだ取引には、枠の中の値と、ステージに入った履歴を重ねる
//! - 書き込みは全部断る
//!
//! 逆に、決まった取引を無いものとして見せることもできる ([`DealLens::hiding`])。本物の「やること」から
//! 練習の取引を外すのに使う。検索は HubSpot に送り、答えと件数から、その取引の分だけを引く。
//! 一覧に無くても、名前に印のある取引は答えから除く

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::client::HubSpotClient;
use super::types::HubSpotError;

type Values = BTreeMap<String, Option<String>>;

const ENTERED: &str = "hs_v2_date_entered_";

/// 見せる取引 1 件と、HubSpot の値の上に重ねる値
#[derive(Debug, Clone, Default)]
pub struct LensDeal {
    pub id: String,
    pub over: Values,
}

pub struct DealLens {
    deals: Vec<LensDeal>,
    /// 取引名に入っていなければ、無いものとして扱う印。隠す見え方では逆に、入っていれば隠す
    mark: &'static str,
    raw: tokio::sync::Mutex<Raw>,
    /// 見せるのではなく、無いものとして扱う
    hide: bool,
    /// 最初に一緒に読んでおく項目 (前の周回が使ったもの。呼び出しを 1 回にまとめる)
    warm: BTreeSet<String>,
}

/// 番号で読んだ値 (読んだことのある項目だけ)
#[derive(Default)]
struct Raw {
    names: BTreeSet<String>,
    values: BTreeMap<String, Values>,
}

fn is_deals(object: &str) -> bool {
    matches!(object, "deals" | "0-3")
}

fn text(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), String::from)
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().map(text).collect()
}

/// 比べる数。日付だけの値は、HubSpot と同じ UTC の 0 時
fn number(v: &str) -> Option<i64> {
    if let Ok(n) = v.parse::<i64>() {
        return Some(n);
    }
    if let Ok(d) = v.parse::<chrono::NaiveDate>() {
        return Some(d.and_hms_opt(0, 0, 0)?.and_utc().timestamp_millis());
    }
    (chrono::DateTime::parse_from_rfc3339(v).ok()).map(|t| t.timestamp_millis())
}

/// 条件 1 つ。見方を知らない条件なら None
fn holds(id: &str, values: &Values, f: &Value) -> Option<bool> {
    let name = f["propertyName"].as_str()?;
    if name.starts_with("associations.") {
        return None;
    }
    let have = if name == "hs_object_id" {
        Some(id)
    } else {
        (values.get(name).and_then(|v| v.as_deref())).filter(|v| !v.is_empty())
    };
    let one = text(&f["value"]);
    let order = |x: &str| have.and_then(number).zip(number(x)).map(|(a, b)| a.cmp(&b));
    Some(match f["operator"].as_str()? {
        "HAS_PROPERTY" => have.is_some(),
        "NOT_HAS_PROPERTY" => have.is_none(),
        "EQ" => have == Some(one.as_str()),
        "NEQ" => have.is_some() && have != Some(one.as_str()),
        "IN" => have.is_some_and(|h| strings(&f["values"]).iter().any(|v| v == h)),
        "NOT_IN" => have.is_some_and(|h| !strings(&f["values"]).iter().any(|v| v == h)),
        "GTE" => order(&one).is_some_and(|o| o.is_ge()),
        "GT" => order(&one).is_some_and(|o| o.is_gt()),
        "LTE" => order(&one).is_some_and(|o| o.is_le()),
        "LT" => order(&one).is_some_and(|o| o.is_lt()),
        "BETWEEN" => {
            order(&one).is_some_and(|o| o.is_ge())
                && order(&text(&f["highValue"])).is_some_and(|o| o.is_le())
        }
        _ => return None,
    })
}

/// まとまりの中は全部、まとまりどうしはどれか。見方を知らない条件があれば None
fn matches(id: &str, values: &Values, groups: &[Vec<Value>]) -> Option<bool> {
    let mut any = groups.is_empty();
    for g in groups {
        let mut all = true;
        for f in g {
            all &= holds(id, values, f)?;
        }
        any |= all;
    }
    Some(any)
}

fn groups_of(body: &Value) -> Vec<Vec<Value>> {
    (body["filterGroups"].as_array().into_iter().flatten())
        .map(|g| g["filters"].as_array().cloned().unwrap_or_default())
        .collect()
}

/// 条件が見る項目
fn names_in(groups: &[Vec<Value>]) -> BTreeSet<String> {
    (groups.iter().flatten())
        .filter_map(|f| f["propertyName"].as_str())
        .filter(|n| !n.starts_with("associations."))
        .map(String::from)
        .collect()
}

impl DealLens {
    pub fn new(deals: Vec<LensDeal>, mark: &'static str, warm: BTreeSet<String>) -> Self {
        Self {
            deals,
            mark,
            raw: Default::default(),
            hide: false,
            warm,
        }
    }

    /// この取引と、名前に `mark` のある取引を、無いものとして見せる
    pub fn hiding(ids: &[String], mark: &'static str, warm: BTreeSet<String>) -> Self {
        let deal = |id: &String| LensDeal {
            id: id.clone(),
            over: Values::new(),
        };
        Self {
            hide: true,
            ..Self::new(ids.iter().map(deal).collect(), mark, warm)
        }
    }

    /// 無いものとして扱う取引か
    pub fn hides(&self, id: &str, name: &str) -> bool {
        self.hide && (self.has(id) || name.contains(self.mark))
    }

    /// 見てよい取引か
    pub fn sees(&self, id: &str) -> bool {
        self.hide != self.has(id)
    }

    /// ここまでに使った項目 (次の周回の `warm` にする)
    pub async fn used(&self) -> BTreeSet<String> {
        self.raw.lock().await.names.clone()
    }

    /// 一覧に挙げた取引か
    pub fn has(&self, id: &str) -> bool {
        self.deals.iter().any(|d| d.id == id)
    }

    /// 見せる取引の、枠の中の値を重ねた項目。まだ読んでいない項目だけを HubSpot から読む
    async fn rows(
        &self,
        plain: &HubSpotClient,
        names: BTreeSet<String>,
    ) -> Result<Vec<(String, Values)>, HubSpotError> {
        let mut raw = self.raw.lock().await;
        let mut want = names;
        want.insert("dealname".into());
        want.remove("hs_object_id");
        if raw.names.is_empty() {
            want.extend(self.warm.iter().cloned());
        }
        let missing: Vec<&str> = (want.iter().filter(|n| !raw.names.contains(*n)))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() && !self.deals.is_empty() {
            let ids: Vec<String> = self.deals.iter().map(|d| d.id.clone()).collect();
            for r in plain.batch_read("deals", &ids, &missing).await? {
                // まとめられた取引は別の番号で返る。消えた取引も無いものとする
                if self.has(&r.id) && !r.archived {
                    raw.values.entry(r.id).or_default().extend(r.properties);
                }
            }
        }
        raw.names.extend(want);
        let marked = |v: &Values| {
            let name = v.get("dealname").and_then(|n| n.as_deref());
            self.hide || name.is_some_and(|n| n.contains(self.mark))
        };
        Ok((self.deals.iter())
            .filter_map(|d| {
                let mut v = raw.values.get(&d.id).filter(|v| marked(v))?.clone();
                v.extend(d.over.clone());
                Some((d.id.clone(), v))
            })
            .collect())
    }

    /// 検索の答えを作る
    pub(super) async fn search(
        &self,
        plain: &HubSpotClient,
        object: &str,
        body: Value,
    ) -> Result<Value, HubSpotError> {
        if self.hide {
            return self.search_without(plain, object, body).await;
        }
        if object == "0-421" {
            return Ok(json!({ "total": 0, "results": [] }));
        }
        if !is_deals(object) {
            return plain.search(object, body).await;
        }
        let groups = groups_of(&body);
        let want = strings(&body["properties"]);
        let sort = &body["sorts"][0];
        let by = sort["propertyName"].as_str().unwrap_or("hs_object_id");
        let mut names = names_in(&groups);
        names.insert(by.into());
        names.extend(want.iter().cloned());
        let rows = self.rows(plain, names).await?;
        let known: Option<Vec<bool>> = if body.get("query").is_some() {
            None
        } else {
            rows.iter().map(|(id, v)| matches(id, v, &groups)).collect()
        };
        let Some(hits) = known else {
            // 関連・言葉での検索など、ここで見られない条件は、HubSpot の答えから見せる取引だけを残す
            let mut v = plain.search(object, body).await?;
            let shown: BTreeMap<String, Values> = rows.into_iter().collect();
            if let Some(list) = v["results"].as_array_mut() {
                list.retain(|r| r["id"].as_str().is_some_and(|id| shown.contains_key(id)));
                let n = list.len();
                for r in list {
                    self.lay(r, &want, &[]);
                }
                v["total"] = json!(n);
            }
            return Ok(v);
        };
        let mut hit: Vec<(String, Values)> = (rows.into_iter().zip(hits))
            .filter_map(|(r, ok)| ok.then_some(r))
            .collect();
        hit.sort_by_cached_key(|(id, v)| {
            let x = if by == "hs_object_id" {
                number(id)
            } else {
                v.get(by).and_then(|v| v.as_deref()).and_then(number)
            };
            (x, number(id))
        });
        if sort["direction"] == "DESCENDING" {
            hit.reverse();
        }
        let limit = body["limit"].as_u64().unwrap_or(10) as usize;
        let after: usize = text(&body["after"]).parse().unwrap_or(0);
        let results: Vec<Value> = (hit.iter().skip(after).take(limit))
            .map(|(id, v)| {
                let of = |n: &String| match n.as_str() {
                    "hs_object_id" => json!(id),
                    _ => json!(v.get(n).cloned().flatten()),
                };
                let props: serde_json::Map<String, Value> =
                    want.iter().map(|n| (n.clone(), of(n))).collect();
                json!({ "id": id, "properties": props, "archived": false })
            })
            .collect();
        let mut out = json!({ "total": hit.len(), "results": results });
        if after + limit < hit.len() {
            out["paging"] = json!({ "next": { "after": (after + limit).to_string() } });
        }
        Ok(out)
    }

    /// HubSpot の答えから、隠す取引の分を引く
    async fn search_without(
        &self,
        plain: &HubSpotClient,
        object: &str,
        mut body: Value,
    ) -> Result<Value, HubSpotError> {
        if !is_deals(object) {
            return plain.search(object, body).await;
        }
        // 1 件だけ読んで件数を見る検索は、隠す分だけ多めに読む (隠した後に 1 件も残らないことが無いように)
        let limit = body["limit"].as_u64().unwrap_or(10) as usize;
        let spare = limit <= 10 && body.get("after").is_none();
        if spare {
            body["limit"] = json!(limit + self.deals.len());
        }
        // 名前の印も見る
        if let Some(p) = body["properties"].as_array_mut() {
            if !p.iter().any(|n| n == "dealname") {
                p.push(json!("dealname"));
            }
        }
        let named = |r: &Value| {
            let name = r["properties"]["dealname"].as_str().unwrap_or("");
            !self.has(r["id"].as_str().unwrap_or("")) && name.contains(self.mark)
        };
        // 隠す取引のうち、この条件に合う数。分からなければ、答えに入っていた数だけを引く
        let groups = groups_of(&body);
        let hit = match self.rows(plain, names_in(&groups)).await {
            Ok(rows) if body.get("query").is_none() => (rows.iter())
                .filter(|(id, v)| matches(id, v, &groups) == Some(true))
                .count(),
            _ => 0,
        };
        let mut v = plain.search(object, body.clone()).await?;
        // 一覧に無い練習の取引だけが返った: もう少し多めに読み直す
        let found = v["results"].as_array().map_or(&[][..], Vec::as_slice);
        let marks = found.iter().filter(|r| named(r)).count();
        let ours = (found.iter())
            .filter(|r| self.has(r["id"].as_str().unwrap_or("")))
            .count();
        if spare && marks > 0 && found.len() - marks - ours < limit {
            body["limit"] = json!(limit + self.deals.len() + 20);
            v = plain.search(object, body).await?;
        }
        let (mut listed, mut marked) = (0, 0);
        if let Some(list) = v["results"].as_array_mut() {
            list.retain(|r| {
                if named(r) {
                    marked += 1;
                    return false;
                }
                let gone = self.has(r["id"].as_str().unwrap_or(""));
                listed += usize::from(gone);
                !gone
            });
            if spare {
                list.truncate(limit);
            }
        }
        if let Some(total) = v["total"].as_u64() {
            v["total"] = json!(total.saturating_sub((hit.max(listed) + marked) as u64));
        }
        Ok(v)
    }

    /// 番号で読んだ応答に、枠の中の値を重ねる
    pub(super) fn after(
        &self,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
        v: &mut Value,
    ) {
        let Some(rest) = path.strip_prefix("/crm/v3/objects/") else {
            return;
        };
        if !rest.split('/').next().is_some_and(is_deals) || rest.ends_with("/search") {
            return;
        }
        let asked = |name: &str| -> Vec<String> {
            let from_query = (query.iter().filter(|(k, _)| *k == name))
                .flat_map(|(_, v)| v.split(',').map(String::from).collect::<Vec<_>>());
            (from_query.chain(body.map(|b| strings(&b[name])).unwrap_or_default())).collect()
        };
        let (want, history) = (asked("properties"), asked("propertiesWithHistory"));
        match v["results"].as_array_mut() {
            Some(list) => list.iter_mut().for_each(|r| self.lay(r, &want, &history)),
            None => self.lay(v, &want, &history),
        }
    }

    fn lay(&self, record: &mut Value, want: &[String], history: &[String]) {
        let Some(d) = (record["id"].as_str()).and_then(|id| self.deals.iter().find(|d| d.id == id))
        else {
            return;
        };
        for (k, v) in d.over.iter().filter(|(k, _)| want.contains(k)) {
            record["properties"][k] = json!(v);
        }
        // ステージに入った時刻 (新しい順)
        let mut entered: Vec<(&str, &str)> = (d.over.iter())
            .filter_map(|(k, v)| Some((k.strip_prefix(ENTERED)?, v.as_deref()?)))
            .filter(|(stage, _)| *stage != "current_stage")
            .collect();
        entered.sort_by_key(|(_, at)| std::cmp::Reverse(number(at)));
        let last = entered.first().map(|(_, at)| *at);
        for name in history {
            let of = |v: &str, at: &str| json!({ "value": v, "timestamp": at });
            let mut list: Vec<Value> = match (name.as_str(), &d.over.get(name), last) {
                ("dealstage", _, _) => entered.iter().map(|(s, at)| of(s, at)).collect(),
                (_, Some(Some(v)), Some(at)) => vec![of(v, at)],
                _ => continue,
            };
            let old = record["propertiesWithHistory"][name].as_array().cloned();
            list.extend(old.unwrap_or_default());
            record["propertiesWithHistory"][name] = json!(list);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str, op: &str, value: &str) -> Value {
        json!({ "propertyName": name, "operator": op, "value": value, "highValue": "2027-01-31",
                "values": [value, "x"] })
    }

    #[test]
    fn 条件の見方は_hubspot_の検索と同じ() {
        let v: Values = BTreeMap::from([
            ("dealstage".into(), Some("10".into())),
            ("day".into(), Some("2027-01-05".into())),
            ("at".into(), Some("2027-01-05T00:00:00.000Z".into())),
            ("empty".into(), Some(String::new())),
        ]);
        let utc = "1799107200000"; // 2027-01-05T00:00:00Z
        for (filter, want) in [
            (f("dealstage", "EQ", "10"), true),
            (f("dealstage", "IN", "10"), true),
            (f("dealstage", "NOT_IN", "10"), false),
            (f("none", "NOT_IN", "10"), false),
            (f("none", "NEQ", "10"), false),
            (f("empty", "HAS_PROPERTY", ""), false),
            (f("empty", "NOT_HAS_PROPERTY", ""), true),
            (f("hs_object_id", "EQ", "7001"), true),
            (f("day", "GTE", utc), true),
            (f("day", "GT", utc), false),
            (f("at", "LTE", utc), true),
            (f("at", "LT", utc), false),
            (f("at", "BETWEEN", utc), true),
            (f("none", "GTE", utc), false),
        ] {
            assert_eq!(holds("7001", &v, &filter), Some(want), "{filter}");
        }
        // 知らない見方は、合うとも合わないとも言わない
        assert_eq!(holds("7001", &v, &f("day", "CONTAINS_TOKEN", "x")), None);
        assert_eq!(
            holds("7001", &v, &f("associations.company", "EQ", "1")),
            None
        );
    }
}
