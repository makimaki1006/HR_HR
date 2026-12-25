//! MTG の内容の読み取り (議事) で、読めなかった録画の回数 (C6)。
//!
//! - 読めなかった録画ごとに、読めなかった夜の数・最初と最後に試した夜・理由・読み方の印を持つ。読めたら消す。
//! - 数えるのは、MiniMax の答えは返ってきたのに使えなかった夜だけ (上限で切れた・形が合わない)。
//!   MiniMax 側の都合 (401・402・429 などの HTTP の失敗・通信の失敗・枠の歯止め・回数の上限) で終わった件は数えない。
//!   どちらか分けにくい件も数えない。時間切れ・文字起こしが無い・件数の上限で読まなかった録画も数えない (試していないため)。
//!   同じ夜のやり直しでは 1 回と数える。
//! - 数えなかった件も「最後に試した夜」は進め、後ろへ回す (先頭をふさがないため)。
//! - 並べ方: その夜の新しい録画のうち試していないもの → たまった録画のうち試していないもの → 前に読めなかった録画
//!   (最後に試した夜が古い順)。読めない録画が毎晩たまった分の先頭に戻り、ほかの録画を止めないようにする。
//! - `CONSULTING_MTG_GIVE_UP_TRIES` (既定 3) 回 (それぞれ別の夜。続けてでなくてよい) 読めなかった録画は「読めない」とし、
//!   読み直さない。消さずに残し、`CS_メタ` の「読めない議事」に数と録画 UUID を出す。
//! - 回数は読み方の印 (`minutes::plan_mark`。モデル・考える量・読み直すモデルなど) が同じあいだだけ数える。
//!   設定を替えると印が変わり、読めないとした録画も 0 から数え直して、また読む。回数の設定を上げても、また読む。
//! - 置き場は `CS_日次状態` の `mtg_tries` (ファイルの決まった一覧には足さない。Python の夜の更新が知らないファイルで止まるため)。

use std::collections::{BTreeMap, HashSet};

use serde_json::{json, Map, Value};

use super::minutes::{head10, s};

/// `CS_日次状態` の中の置き場
pub const STATE_KEY: &str = "mtg_tries";
/// 何回 (別々の夜) 試して読めなかったら読めないとするかの既定
pub const GIVE_UP_DEFAULT: u64 = 3;
/// `CS_メタ` の項目
pub const META_KEY: &str = "読めない議事";
/// `CS_メタ` に並べる録画 UUID の数
const META_LIST: usize = 10;

/// 録画 → 記録
pub type Tries = BTreeMap<String, Map<String, Value>>;

/// 何回 (別々の夜) 試して読めなかったら読めないとするか (`CONSULTING_MTG_GIVE_UP_TRIES`。1 未満・読めない値は既定)
pub fn give_up_after() -> u64 {
    std::env::var("CONSULTING_MTG_GIVE_UP_TRIES")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&n| n >= 1)
        .unwrap_or(GIVE_UP_DEFAULT)
}

/// 前の夜の記録 (無い・形が違うときは空)
pub fn parse(v: Option<&Value>) -> Tries {
    v.and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_object().map(|o| (k.clone(), o.clone())))
                .collect()
        })
        .unwrap_or_default()
}

pub fn to_value(t: &Tries) -> Value {
    Value::Object(
        t.iter()
            .map(|(k, v)| (k.clone(), Value::Object(v.clone())))
            .collect(),
    )
}

fn n_tries(r: &Map<String, Value>) -> u64 {
    r.get("tries").and_then(Value::as_u64).unwrap_or(0)
}

/// 今の読み方で数えた回数 (読み方の印が違えば 0。印の無い前の形も 0)
fn tries_now(r: &Map<String, Value>, plan: &str) -> u64 {
    if r.get("plan").and_then(Value::as_str) == Some(plan) {
        n_tries(r)
    } else {
        0
    }
}

fn last_night(r: &Map<String, Value>) -> String {
    r.get("last_night")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// 読めないとした録画 (UUID の順。今の読み方で数えた回数で見る)
pub fn gave_up(t: &Tries, after: u64, plan: &str) -> Vec<String> {
    t.iter()
        .filter(|(_, r)| tries_now(r, plan) >= after)
        .map(|(k, _)| k.clone())
        .collect()
}

/// 読む順に並べ直し、読めないとした録画を外す。(読む録画, 外した数)。
/// `targets` は `select_targets` の並び (たまった分の順はそのまま使う)
pub fn order(
    targets: Vec<Value>,
    fresh: &str,
    t: &Tries,
    after: u64,
    plan: &str,
) -> (Vec<Value>, usize) {
    let mut new = Vec::new();
    let mut old = Vec::new();
    let mut failed: Vec<(String, u64, usize, Value)> = Vec::new();
    let mut skipped = 0;
    for (i, r) in targets.into_iter().enumerate() {
        match t.get(&s(&r, "uuid")) {
            Some(rec) if tries_now(rec, plan) >= after => skipped += 1,
            Some(rec) => failed.push((last_night(rec), tries_now(rec, plan), i, r)),
            None if head10(&s(&r, "start_jst")).as_str() >= fresh => new.push(r),
            None => old.push(r),
        }
    }
    // 前に読めなかった録画は、最後に試した夜が古い順・回数の少ない順 (同じなら元の並び)
    failed.sort_by(|a, b| (&a.0, a.1, a.2).cmp(&(&b.0, b.1, b.2)));
    new.extend(old);
    new.extend(failed.into_iter().map(|(_, _, _, r)| r));
    (new, skipped)
}

/// その夜の結果で記録を進める。読めた録画は消す。読めなかった録画は最後に試した夜を進め (後ろへ回す)、
/// `counted` に入っている録画 (答えは返ったのに使えなかった) だけ、その夜にまだ数えていなければ 1 回足す。
/// 読み方の印が前と違えば、回数を 0 に戻してから数える
pub fn update(
    t: &mut Tries,
    night: &str,
    plan: &str,
    ok: &HashSet<String>,
    failures: &[(String, String)],
    counted: &HashSet<String>,
) {
    for u in ok {
        t.remove(u);
    }
    for (u, why) in failures {
        if ok.contains(u) {
            continue;
        }
        let r = t.entry(u.clone()).or_insert_with(|| {
            let mut m = Map::new();
            m.insert("first_night".into(), json!(night));
            m.insert("tries".into(), json!(0));
            m
        });
        if r.get("plan").and_then(Value::as_str) != Some(plan) {
            r.insert("plan".into(), json!(plan));
            r.insert("tries".into(), json!(0));
            r.remove("counted_night");
        }
        r.insert("last_night".into(), json!(night));
        let is_counted = counted.contains(u);
        if is_counted && r.get("counted_night").and_then(Value::as_str) != Some(night) {
            let n = n_tries(r);
            r.insert("tries".into(), json!(n + 1));
            r.insert("counted_night".into(), json!(night));
        }
        // 数えた理由を残す (同じ夜に数えた後の、数えない失敗では上書きしない)
        let counted_tonight = r.get("counted_night").and_then(Value::as_str) == Some(night);
        if is_counted || !counted_tonight {
            let why: String = why.chars().take(60).collect();
            let note = if is_counted {
                why
            } else {
                format!("{why}（MiniMax 側の都合のため数えない）")
            };
            r.insert("error".into(), json!(note));
        }
    }
}

/// `CS_メタ` の「読めない議事」の文
pub fn meta_text(t: &Tries, after: u64, plan: &str) -> String {
    let g = gave_up(t, after, plan);
    if g.is_empty() {
        return format!("なし（{after}回の夜で読めなかった議事は読み直さず、ここに出します）");
    }
    let shown: Vec<&str> = g.iter().take(META_LIST).map(String::as_str).collect();
    let more = if g.len() > META_LIST {
        format!(" ほか{}件", g.len() - META_LIST)
    } else {
        String::new()
    };
    format!(
        "{}件（{after}回の夜で読めなかったため読み直していません。CS_MTG の録画UUID: {}{more}）",
        g.len(),
        shown.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(u: &str, day: &str) -> Value {
        json!({"uuid": u, "start_jst": format!("{day} 10:00")})
    }

    const P: &str = "main=m3/-/-;cut=-;strict=0";

    fn set(xs: &[&str]) -> HashSet<String> {
        xs.iter().map(|x| x.to_string()).collect()
    }

    fn fail(u: &str) -> (String, String) {
        (u.to_string(), "LLM応答なし".to_string())
    }

    #[test]
    fn 読めなかった録画は後ろへ回し_決めた回数で読めないとする() {
        let mut t = Tries::new();
        // 1 夜目: a と b は答えが使えず、c は読めた
        let fails = vec![fail("a"), (String::from("b"), String::from("x"))];
        let counted = set(&["a", "b"]);
        update(&mut t, "2027-01-01", P, &set(&["c"]), &fails, &counted);
        // 同じ夜のやり直しは 1 回と数える
        update(
            &mut t,
            "2027-01-01",
            P,
            &HashSet::new(),
            &fails[..1],
            &counted,
        );
        assert_eq!(n_tries(&t["a"]), 1);
        let targets = vec![
            row("a", "2026-10-01"),
            row("b", "2026-10-02"),
            row("d", "2026-10-03"),
            row("n", "2027-01-02"),
        ];
        let (o, skipped) = order(targets.clone(), "2027-01-02", &t, 3, P);
        let ids: Vec<String> = o.iter().map(|r| s(r, "uuid")).collect();
        assert_eq!(ids, ["n", "d", "a", "b"]);
        assert_eq!(skipped, 0);
        // 2・3 夜目も a が読めない → 読めないとして外す。b は 2 夜目に読めたので消える
        update(&mut t, "2027-01-02", P, &set(&["b"]), &fails[..1], &counted);
        update(
            &mut t,
            "2027-01-03",
            P,
            &HashSet::new(),
            &fails[..1],
            &counted,
        );
        assert!(!t.contains_key("b"));
        let (o, skipped) = order(targets.clone(), "2027-01-04", &t, 3, P);
        assert_eq!(skipped, 1);
        assert!(o.iter().all(|r| s(r, "uuid") != "a"));
        assert_eq!(gave_up(&t, 3, P), ["a"]);
        assert!(meta_text(&t, 3, P).starts_with("1件（3回の夜で"));
        assert!(meta_text(&t, 3, P).contains("a"));
        // 回数の設定を上げれば、また読む
        let (o, skipped) = order(targets, "2027-01-04", &t, 5, P);
        assert_eq!(skipped, 0);
        assert_eq!(s(o.last().unwrap(), "uuid"), "a");
        // 置き場の形は読み戻せる
        assert_eq!(parse(Some(&to_value(&t))), t);
        assert!(parse(None).is_empty());
        assert!(meta_text(&Tries::new(), 3, P).starts_with("なし"));
    }

    /// MiniMax 側の都合 (401・402・429・枠・通信の失敗など) で終わった件は数えないが、後ろへは回す
    #[test]
    fn minimax側の都合で読めなかった件は数えずに後ろへ回す() {
        let mut t = Tries::new();
        let targets = vec![row("a", "2026-10-01"), row("b", "2026-10-02")];
        for night in ["2027-01-01", "2027-01-02", "2027-01-03", "2027-01-04"] {
            update(
                &mut t,
                night,
                P,
                &HashSet::new(),
                &[fail("a")],
                &HashSet::new(),
            );
        }
        assert_eq!(n_tries(&t["a"]), 0);
        assert!(t["a"]["error"].as_str().unwrap().contains("数えない"));
        assert!(gave_up(&t, 3, P).is_empty());
        let (o, skipped) = order(targets, "2027-01-05", &t, 3, P);
        assert_eq!(skipped, 0);
        let ids: Vec<String> = o.iter().map(|r| s(r, "uuid")).collect();
        assert_eq!(
            ids,
            ["b", "a"],
            "数えなかった件も、まだ試していない件の後ろへ回す"
        );
        assert!(meta_text(&t, 3, P).starts_with("なし"));
    }

    /// 同じ夜に、数えない失敗と数える失敗が両方あれば 1 回と数え、数えた理由を残す
    #[test]
    fn 同じ夜に数える失敗が一度でもあれば1回() {
        let mut t = Tries::new();
        let n = "2027-01-01";
        update(&mut t, n, P, &HashSet::new(), &[fail("a")], &HashSet::new());
        let cut = vec![("a".to_string(), "壊れた出力が続いた(x)".to_string())];
        update(&mut t, n, P, &HashSet::new(), &cut, &set(&["a"]));
        update(&mut t, n, P, &HashSet::new(), &[fail("a")], &HashSet::new());
        assert_eq!(n_tries(&t["a"]), 1);
        assert_eq!(t["a"]["error"], "壊れた出力が続いた(x)");
    }

    /// 読み方 (モデルなど) を替えると、読めないとした件も 0 から数え直して読む
    #[test]
    fn 読み方の印が変われば数え直す() {
        let mut t = Tries::new();
        for night in ["2027-01-01", "2027-01-02", "2027-01-03"] {
            update(
                &mut t,
                night,
                P,
                &HashSet::new(),
                &[fail("a")],
                &set(&["a"]),
            );
        }
        assert_eq!(gave_up(&t, 3, P), ["a"]);
        let p2 = "main=m3/-/-;cut=m4/low/stream;strict=1";
        assert!(gave_up(&t, 3, p2).is_empty());
        assert!(meta_text(&t, 3, p2).starts_with("なし"));
        let (o, skipped) = order(vec![row("a", "2026-10-01")], "2027-01-04", &t, 3, p2);
        assert_eq!((o.len(), skipped), (1, 0));
        update(
            &mut t,
            "2027-01-04",
            p2,
            &HashSet::new(),
            &[fail("a")],
            &set(&["a"]),
        );
        assert_eq!(n_tries(&t["a"]), 1);
        assert_eq!(t["a"]["plan"], p2);
        // 印の無い前の形の記録も 0 から数える
        let mut old = Tries::new();
        let mut r = Map::new();
        r.insert("tries".into(), json!(5));
        old.insert("z".into(), r);
        assert!(gave_up(&old, 3, P).is_empty());
    }
}
