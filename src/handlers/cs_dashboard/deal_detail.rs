//! ①案件 →「案件の詳細」
//!
//! 2026-09-24 ユーザーの要望:「個別の案件のページに、どのような MTG をして、どのような接触をしたのかを
//! まとめたい。電話の内容の解説（MiniMax M3 の要約）も出したい。時系列で並んで管理できるとなおよい」。
//!
//! 取引1件について、MTG（録画）・MTG（メール由来の推定）・電話（と要約）・担当の交代を、
//! **新しい順に1本の時系列**で返す。画面から Zoom・MiniMax は叩かない
//! （要約は日次更新が `CS_通話要約` に書いたものを読むだけ）。
//!
//! ------------------------------------------------------------------
//! 決めたこと（画面にも同じことを書いている）
//! ------------------------------------------------------------------
//! - 🔴 **事実と推定を分ける。** 録画（`CS_MTG`）と通話記録（`CS_通話明細`）は事実、
//!   メール由来の MTG 実施日（`CS_MTG実施日_メール由来`）は推定（±1日で83.3%）。
//!   行ごとに `fact` と `source_label` を付け、同じ顔で並べない。
//!   メール由来は `kind` が「実施」の行だけ出す（予定・候補・取り下げは実施ではない。件数は `counts` で返す）。
//! - 🔴 **接触の付け直し**（`contact_trend::AttachIndex`、「担当者ごとの接触」と同じ決まり）。
//!   通話は、その日に動いていた契約ではなく**あとから作られた継続先の取引**に付いていることが多い。
//!   そこで、同じ拠点の別の取引（継続先・前の契約・オプション契約）に付いた電話・録画 MTG・メール由来の MTG のうち、付け直すとこの取引に来るもの
//!   （その日にこの取引の契約期間の中で、同じ拠点に動いている本体案件がこの取引だけ）も並べ、
//!   `attach.moved_from` に元の取引を書く。
//!   逆に、この取引に付いているが契約期間の外のものも**消さずに**並べ、付け直し先（`attach.moved_to`）か、
//!   決められない（`attach.state`）ことを書く。
//!   決まりは接触（60秒超の通話と MTG）を数えるためのものだが、ここでは 60秒以下の通話にも同じ決まりで印を付ける
//!   （どの契約の期間の出来事かを示すだけで、数え方は変えていない）。
//!   `attach.moved_from.relation` は元の取引との関係（`later` 継続先 / `earlier` 前の契約 /
//!   `option` オプション契約 / `unknown`）。元は継続先とは限らないので、画面の文はこれで選ぶ。
//! - メール由来の MTG も同じ決まりで付け直す（2026-09-26 検証の指摘。付け直さないと前の契約の MTG が
//!   この契約の出来事に見え、前の契約の詳細には出なかった）。同じ日の行は1回だけ出す。
//! - 録画 MTG の `確度`（取引への結び付けの確かさ）を `link_certainty` で返す。録画は事実だが、
//!   この取引の録画だという点は推定なので、「高」以外は画面で印を付ける。
//! - 1つの通話が複数の取引に付いているとき（`CS_通話明細` は多対多）は `call_id` で1回だけ出す。
//!   この取引に直接付いている行を優先し、次に本体契約の行（オプション契約の行より先）。
//! - 電話の要約は `call_id` で結ぶ。同じ通話に取引ごとの行があるときは、元の取引の行を優先する
//!   （中身は通話ごとなので、どの行でも同じはず）。要約の行が無い通話は `summary: null`（画面は「要約なし」）。
//!   シートが読めないときは `meta.summary_sheet = "missing"`（画面は「電話の要約はまだありません」）。
//! - MTG の抽出項目（やること・顧客の懸念・前向きシグナル・リスク判定）が空なのは「まだ抽出していない」。
//!   記録が無いのとは違う（`extracted: false`、画面は「未抽出」）。
//! - 担当の交代（`CS_担当交代`）は、この取引に付いた行だけ（付け直さない）。
//! - 名札は「案件そのもの」と同じもの（`deal_rows`）。稼働中の取引にしか付けていないので、
//!   稼働中でなければ `flags: null`。
//! - 取引の指定が無いときは、案件名・拠点名の部分一致で探す（本体案件だけ・最大 `SEARCH_LIMIT` 件）。
//! - オプション契約は画面の母集団の外なので、詳細は出さない（`meta.reason`）。
//! - 母集団（`population`）と鮮度は `freshen()` が載せる。

use std::collections::{HashMap, HashSet};

use chrono::NaiveDate;
use serde_json::{json, Value};

use super::contact_trend::{main_spans, AttachIndex, Target};
use super::{
    call_date_jst, consultant_of, customers_of, date10, deals_all_of, deals_of, flag_true, opt_num,
    Deal, Sheets, CONTACT_SEC,
};
use crate::handlers::call_quality::sheets::{Cols, SheetData};

/// 探す欄で返す件数の上限。
pub const SEARCH_LIMIT: usize = 50;

/// 並べる順の中で、同じ日時のときの種類の順。
fn kind_rank(k: &str) -> u8 {
    match k {
        "handover" => 0,
        "mtg" => 1,
        "mail_mtg" => 2,
        _ => 3,
    }
}

/// 通話の `ts`（UTC）を日本時間の `HH:MM` にする。タイムゾーンが無ければ `None`（推測で時差を足さない）。
fn call_time_jst(ts: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(ts.trim())
        .ok()
        .map(|t| {
            t.with_timezone(&chrono::FixedOffset::east_opt(9 * 3600).expect("JST"))
                .format("%H:%M")
                .to_string()
        })
}

/// `yyyy-MM-dd HH:MM…` の時刻の部分。読めなければ `None`。
fn hhmm(s: &str) -> Option<String> {
    let t = s.trim().get(11..16)?;
    chrono::NaiveTime::parse_from_str(t, "%H:%M")
        .ok()
        .map(|_| t.to_string())
}

/// 空文字は null にする（0 や空と「値が無い」を混ぜない）。
fn text(s: &str) -> Value {
    let t = s.trim();
    if t.is_empty() {
        Value::Null
    } else {
        Value::String(t.to_string())
    }
}

/// 付け直して来た元の取引が、見ている取引から見て何か。
/// `option`（同じ拠点のオプション契約。詳細の画面は無い）/ `later`（あとに始まった本体契約。継続先）/
/// `earlier`（前に始まった本体契約）/ `unknown`（開始日が読めない）。
fn relation(all: &HashMap<&str, &Deal>, from: &str, me: &str) -> &'static str {
    let (Some(f), Some(m)) = (all.get(from), all.get(me)) else {
        return "unknown";
    };
    if f.is_option() {
        return "option";
    }
    match (
        date10(&f.contract_start_date),
        date10(&m.contract_start_date),
    ) {
        (Some(a), Some(b)) if a > b => "later",
        (Some(a), Some(b)) if a < b => "earlier",
        _ => "unknown",
    }
}

/// 付け先の説明。`id` はこの行が付いている取引、`me` は詳細を見ている取引。
fn attach_json(
    ix: &AttachIndex,
    by_id: &HashMap<&str, &Deal>,
    id: &str,
    me: &str,
    d: NaiveDate,
) -> Value {
    let name = |x: &str| by_id.get(x).map(|x| x.name.as_str()).unwrap_or("");
    if id != me {
        // 別の取引から付け直して来たもの（呼ぶ側が Moved(me) を確かめてある）。
        // 🔴 元は継続先とは限らない（同じ拠点のオプション契約から来るものも多い）。関係を返し、文は画面が選ぶ
        return json!({
            "state": "moved_in",
            "in_span": true,
            "moved_from": {"deal_id": id, "name": name(id), "relation": relation(by_id, id, me)},
            "moved_to": null,
        });
    }
    match ix.target(id, d) {
        Target::Own => {
            json!({"state": "own", "in_span": true, "moved_from": null, "moved_to": null})
        }
        Target::Moved(to) => json!({
            "state": "moved_out", "in_span": false, "moved_from": null,
            "moved_to": {"deal_id": to, "name": name(to)},
        }),
        Target::Ambiguous => json!({
            "state": "ambiguous", "in_span": false, "moved_from": null, "moved_to": null,
        }),
        Target::Dropped => json!({
            "state": "outside", "in_span": false, "moved_from": null, "moved_to": null,
        }),
    }
}

/// 要約の索引。`call_id` → `(取引ID, 行)` の並び（シートの順）。
fn summary_index<'a>(sh: &'a Cols<'a>) -> HashMap<&'a str, Vec<(&'a str, usize)>> {
    let mut out: HashMap<&str, Vec<(&str, usize)>> = HashMap::new();
    for (i, r) in sh.rows.iter().enumerate() {
        let cid = sh.get(r, "call_id").trim();
        if cid.is_empty() {
            continue;
        }
        out.entry(cid)
            .or_default()
            .push((sh.get(r, "deal_id").trim(), i));
    }
    out
}

fn summary_json(sh: &Cols, row: usize) -> Value {
    let r = &sh.rows[row];
    let g = |c: &str| sh.get(r, c);
    json!({
        "summary": text(g("summary")),
        "next_action": text(g("next_action")),
        "concern": text(g("concern")),
        "n_utterances": opt_num(g("n_utterances")).map(|v| v as i64),
        "model": text(g("model")),
        "generated_at": text(g("generated_at")),
        // 要約を作れなかった通話だけ、文字起こし全文が入る（画面は折りたたんで出す）。
        // 古いシートには列が無いので、読めなければ null（`get` は列が無ければ空を返す）。
        // 顧客の話そのものなので、電話番号・住所・メール・名前などは応募の自由記述と同じ決まりで伏せる。
        // 返す前に、見ている人が担当か管理者でなければ [`gate_transcripts`] で外す。
        "transcript": text(&super::transcript_mask::mask_transcript(g("transcript"))),
    })
}

/// 議事の「次回までの約束」（`抽出.yakusoku`）。やること・だれ（原文）・期限（原文）。読めなければ空。
fn promises_of(raw: &str) -> Value {
    let v: Value = serde_json::from_str(raw.trim()).unwrap_or(Value::Null);
    let s = |x: &Value, k: &str| {
        x.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    Value::Array(
        v.get("yakusoku")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|x| !s(x, "task").is_empty())
            .map(|x| json!({"task": s(x, "task"), "owner": s(x, "owner"), "due": s(x, "due")}))
            .collect(),
    )
}

/// 議事の「今回決めた打ち手」（`抽出.shisaku`）。要約・原文の引用・話した側。引用の番号が有効なものだけ。
fn decided_of(raw: &str) -> Value {
    let v: Value = serde_json::from_str(raw.trim()).unwrap_or(Value::Null);
    let s = |x: &Value, k: &str| {
        x.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    Value::Array(
        v.get("shisaku")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|x| !s(x, "point").is_empty() && s(x, "番号") == "有効")
            .map(|x| json!({"point": s(x, "point"), "quote": s(x, "quote"), "side": s(x, "話者の側")}))
            .collect(),
    )
}

/// 付け先の数え上げ。`moved_in` と、この取引に付いているが契約期間の外（`moved_out`・`ambiguous`・`outside`）。
fn count_attach(a: &Value, moved_in: &mut usize, outside: &mut usize) {
    match a["state"].as_str() {
        Some("moved_in") => *moved_in += 1,
        Some("own") | None => {}
        Some(_) => *outside += 1,
    }
}

/// 電話の「話した人」（Zoom の表示名）を画面用にそろえる。
/// - 社名・部署の接頭辞（`リクロジ＿氏名`・`リクロジ_氏名`）は `＿`/`_` より後ろだけ残す。
///   `リクロジ事業部　氏名` は「事業部」までを取る
/// - 空白（半角・全角）は取る（`担当 29` と `担当34` の書き方をそろえる）
///
/// 姓と名の順が逆の表示名（名が先）は直せない（どちらが姓か決められない。推測で並べ替えない）。
pub fn handler_label(raw: &str) -> String {
    let t = raw.trim();
    let t = t
        .rsplit(['＿', '_'])
        .next()
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .unwrap_or(t);
    // 部署名の接頭辞（`リクロジ事業部　氏名`）。空白の前が「事業部」で終わるときだけ取る
    let t = match t.split_once(char::is_whitespace) {
        Some((head, rest)) if head.ends_with("事業部") && !rest.trim().is_empty() => rest,
        _ => t,
    };
    t.chars().filter(|c| !c.is_whitespace()).collect()
}

/// 取引の指定が無いときの「探す」。本体案件だけ。案件名・拠点名の部分一致（大文字小文字を問わない）。
fn search(deals: &[Deal], who: &HashMap<String, (String, bool)>, q: &str) -> Value {
    // 画面に返すのは打った言葉のまま。比べるときだけ小文字にそろえる
    let shown = q.trim();
    let q = shown.to_lowercase();
    if q.is_empty() {
        return json!({"q": "", "n_match": 0, "limit": SEARCH_LIMIT, "rows": []});
    }
    let mut hit: Vec<&Deal> = deals
        .iter()
        .filter(|d| d.name.to_lowercase().contains(&q) || d.kyoten_name.to_lowercase().contains(&q))
        .collect();
    // 稼働中を先に、同じなら開始日の新しい順（同じなら ID）
    hit.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| b.contract_start_date.cmp(&a.contract_start_date))
            .then_with(|| a.id.cmp(&b.id))
    });
    let n = hit.len();
    let rows: Vec<Value> = hit
        .iter()
        .take(SEARCH_LIMIT)
        .map(|d| {
            json!({
                "deal_id": d.id, "name": d.name, "site": d.site_name(),
                "stage": d.stage_label, "start": d.contract_start_date,
                "expiration": d.contract_expiration_date, "is_active": d.is_active,
                "renewal_no": d.renewal_no,
                "consultant": who.get(&d.id).map(|x| x.0.clone()),
            })
        })
        .collect();
    json!({"q": shown, "n_match": n, "limit": SEARCH_LIMIT, "rows": rows})
}

/// 案件の詳細。`summary` は `CS_通話要約`（読めなければ `None`）。
pub fn build_deal_detail(
    sheets: &Sheets,
    summary: Option<&SheetData>,
    deal_id: Option<&str>,
    q: Option<&str>,
    today: NaiveDate,
) -> Value {
    let all = deals_all_of(&sheets.deal);
    let deals = deals_of(&sheets.deal);
    let who = consultant_of(&sheets.owner_hist);
    let summary_state = match summary {
        None => "missing",
        Some(s) if s.col("call_id").is_none() || s.rows.is_empty() => "empty",
        Some(_) => "ok",
    };
    let mut meta = json!({
        "today": today.to_string(),
        "all_cached": sheets.all_cached,
        "found": false,
        "deal_id": deal_id,
        "reason": null,
        // ok / empty（シートはあるが行が無い）/ missing（シートが読めない）
        "summary_sheet": summary_state,
        "summary_rows": summary.map(|s| s.rows.len()).unwrap_or(0),
        "contact_sec": CONTACT_SEC,
    });

    let Some(id) = deal_id.map(str::trim).filter(|x| !x.is_empty()) else {
        return json!({"meta": meta, "search": search(&deals, &who, q.unwrap_or(""))});
    };
    let Some(d) = all.iter().find(|x| x.id == id) else {
        meta["reason"] = json!("この取引は見つかりません（取引が消えたか、IDが違います）");
        return json!({"meta": meta});
    };
    if d.is_referral() && !d.is_option() {
        meta["reason"] = json!(
            "紹介料の取引はコンサルの契約ではないため、この画面の母集団の外です。詳細を出していません"
        );
        return json!({"meta": meta});
    }
    if d.is_option() {
        meta["reason"] = json!(
            "オプション契約（求人追加・AirWork広告運用・一次対応・エントリーフォーム・追加）は、\
この画面の母集団の外なので詳細を出していません。本体の契約から開いてください"
        );
        return json!({"meta": meta});
    }
    meta["found"] = json!(true);

    let by_id: HashMap<&str, &Deal> = all.iter().map(|x| (x.id.as_str(), x)).collect();
    let (spans, _) = main_spans(&deals);
    let ix = AttachIndex::new(&all, &spans);
    let my_site = ix.site_of(id);
    // 同じ拠点の取引（オプションも含む。付け直して来る元になりうる）
    let same_site: HashSet<&str> = match my_site {
        Some(k) => all
            .iter()
            .filter(|x| x.id != id && x.kyoten_key.trim() == k)
            .map(|x| x.id.as_str())
            .collect(),
        None => HashSet::new(),
    };
    let is_opt = |x: &str| by_id.get(x).is_some_and(|d| d.is_option());
    // この行を並べるか。並べるなら付け先の説明を返す
    let pick = |row_deal: &str, day: NaiveDate| -> Option<Value> {
        if row_deal == id {
            return Some(attach_json(&ix, &by_id, row_deal, id, day));
        }
        if same_site.contains(row_deal) && ix.target(row_deal, day) == Target::Moved(id) {
            return Some(attach_json(&ix, &by_id, row_deal, id, day));
        }
        None
    };

    let mut events: Vec<(NaiveDate, String, u8, String, Value)> = Vec::new();

    // ---- MTG（録画・事実）----
    let mtg = sheets.mtg.cols();
    let mut n_mtg = 0usize;
    let mut n_mtg_extracted = 0usize;
    let (mut n_mtg_moved_in, mut n_mtg_outside, mut n_mtg_link_not_high) = (0usize, 0usize, 0usize);
    let mut rec_days: HashSet<NaiveDate> = HashSet::new();
    for (i, r) in mtg.rows.iter().enumerate() {
        let g = |c: &str| mtg.get(r, c);
        let Some(day) = date10(g("開催日")) else {
            continue;
        };
        let Some(attach) = pick(g("deal_id").trim(), day) else {
            continue;
        };
        // 🔴 抽出前は空。「記録が無い」ではない
        let extracted = !g("抽出").trim().is_empty()
            || ["やること", "顧客の懸念", "前向きシグナル", "リスク判定"]
                .iter()
                .any(|c| !g(c).trim().is_empty());
        n_mtg += 1;
        if extracted {
            n_mtg_extracted += 1;
        }
        count_attach(&attach, &mut n_mtg_moved_in, &mut n_mtg_outside);
        // 🔴 録画があったことは事実だが、どの取引の録画かは推定（CS_MTG の「確度」高・中）。
        //    確度が「高」以外は数えて、画面で印を付ける
        let link_certainty = g("確度").trim();
        if link_certainty != "高" {
            n_mtg_link_not_high += 1;
        }
        rec_days.insert(day);
        let time = hhmm(g("開催日時(JST)"));
        events.push((
            day,
            time.clone().unwrap_or_default(),
            kind_rank("mtg"),
            format!("m{i:06}"),
            json!({
                "kind": "mtg", "date": day.to_string(), "time": time,
                "fact": true, "source_label": "Zoom 録画（事実）",
                // 案件管理の「過去の連絡」の行と結ぶ番号
                "recording_id": text(g("録画UUID")),
                "subject": text(g("件名")), "host": text(g("ホスト氏名")),
                "minutes": opt_num(g("所要分")),
                "mtg_type": text(g("MTG種別")),
                "extracted": extracted,
                "todo": text(g("やること")), "concern": text(g("顧客の懸念")),
                "positive": text(g("前向きシグナル")), "risk": text(g("リスク判定")),
                "risk_reason": text(g("リスク理由")), "next": text(g("次回予定")),
                // 取引への結び付けの確かさ（録画そのものではなく、この取引の録画だという点）
                "link_certainty": text(link_certainty), "link_reason": text(g("紐づけの理由")),
                "attach": attach,
                // 録画の番号（元の記録へのリンク用）と、議事の「次回までの約束」「決めた打ち手」の中身。
                // MTG の前の知らせ（`job_copy_live::listings::tools::mtg_reminder`）が使う
                "uuid": text(g("録画UUID")),
                "promises": promises_of(g("抽出")),
                "decided": decided_of(g("抽出")),
            }),
        ));
    }

    // ---- Zoomの開催記録。録画がある日は録画を優先する ----
    let zoom = sheets.zoom_mtg.cols();
    let zoom_has_period = zoom.header.iter().any(|h| h == "period");
    let mut zoom_days = HashSet::new();
    let mut n_zoom = 0usize;
    let (mut n_zoom_moved_in, mut n_zoom_outside) = (0usize, 0usize);
    // この取引と同じ拠点の取引の行だけを並べる (ほかの行は `pick` が必ず外すので、先に外しても結果は同じ)
    let mut zoom_order: Vec<usize> = (0..zoom.rows.len())
        .filter(|&i| {
            let did = zoom.get(&zoom.rows[i], "deal_id").trim();
            did == id || same_site.contains(did)
        })
        .collect();
    zoom_order.sort_by_key(|&i| {
        let did = zoom.get(&zoom.rows[i], "deal_id").trim();
        (did != id, is_opt(did), i)
    });
    for i in zoom_order {
        let r = &zoom.rows[i];
        if zoom.get(r, "kind").trim() != "実施" {
            continue;
        }
        let Some(day) = date10(zoom.get(r, "date")) else {
            continue;
        };
        // `zoom_in_contract` と同じ決まり (見出しの有無は行ごとに探さない)
        let in_contract = !zoom_has_period || zoom.get(r, "period").trim() == "契約期間内";
        let attach = if in_contract {
            let Some(attach) = pick(zoom.get(r, "deal_id").trim(), day) else {
                continue;
            };
            attach
        } else {
            // 期間外はシートが選んだ最寄りの契約に残し、別契約へ付け直さない。
            if zoom.get(r, "deal_id").trim() != id {
                continue;
            }
            json!({"state": "outside", "in_span": false, "moved_from": null, "moved_to": null})
        };
        if in_contract && (!zoom_days.insert(day) || rec_days.contains(&day)) {
            continue;
        }
        n_zoom += 1;
        count_attach(&attach, &mut n_zoom_moved_in, &mut n_zoom_outside);
        let time = hhmm(zoom.get(r, "start_jst"));
        events.push((day, time.clone().unwrap_or_default(), kind_rank("mtg"), format!("z{i:06}"), json!({
            "kind": "zoom_mtg", "date": day.to_string(), "time": time,
            "end_time": hhmm(zoom.get(r, "end_jst")), "end_date": date10(zoom.get(r, "end_jst")).map(|d| d.to_string()),
            "fact": true, "source_label": "Zoom の開催記録・事実", "attach": attach,
            "period": if in_contract { Value::Null } else { text(zoom.get(r, "period")) },
        })));
    }

    // ---- メール履歴。件名と送受信の記録だけ。接触には数えない ----
    let history = sheets.mail_history.cols();
    let mut n_email = 0usize;
    let mut email_kinds: std::collections::BTreeMap<&str, usize> =
        std::collections::BTreeMap::new();
    let (mut n_email_moved_in, mut n_email_outside) = (0usize, 0usize);
    // 直接付いた行、本体契約、オプション契約の順で採用する。
    // この取引と同じ拠点の取引の行だけを並べる (ほかの行は `pick` が必ず外すので、先に外しても結果は同じ)
    let mut email_order: Vec<usize> = (0..history.rows.len())
        .filter(|&i| {
            let did = history.get(&history.rows[i], "deal_id").trim();
            did == id || same_site.contains(did)
        })
        .collect();
    email_order.sort_by_key(|&i| {
        let did = history.get(&history.rows[i], "deal_id").trim();
        (did != id, is_opt(did), i)
    });
    let mut seen_email = HashSet::new();
    for i in email_order {
        let r = &history.rows[i];
        let g = |c| history.get(r, c);
        let Some(day) = date10(g("送信日時（JST）")) else {
            continue;
        };
        let Some(attach) = pick(g("deal_id").trim(), day) else {
            continue;
        };
        let mail_id = g("mail_id").trim();
        let key = if mail_id.is_empty() {
            (
                "legacy",
                g("送信日時（JST）").trim(),
                g("向き").trim(),
                g("件名").trim(),
            )
        } else {
            ("id", mail_id, "", "")
        };
        if !seen_email.insert(key) {
            continue;
        }
        n_email += 1;
        *email_kinds.entry(g("種類").trim()).or_default() += 1;
        count_attach(&attach, &mut n_email_moved_in, &mut n_email_outside);
        let time = hhmm(g("送信日時（JST）"));
        events.push((day, g("送信日時（JST）").get(11..).unwrap_or_default().to_string(), kind_rank("email"), format!("a{i:06}"), json!({
            "kind": "email", "date": day.to_string(), "time": time, "fact": true,
            "source_label": "メール", "direction": text(g("向き")), "mail_type": text(g("種類")),
            "subject": text(g("件名")), "mail_id": text(mail_id),
            "zoom_held_time": if g("zoom_meeting_id").trim().is_empty() { None } else { hhmm(g("zoom_held")) },
            "attach": attach,
        })));
    }

    // ---- MTG（メール由来・推定）----
    // 🔴 電話・録画と同じ決まりで付け直す（2026-09-26 検証の指摘: 付け直さずに並べると、
    //    前の契約の MTG がこの契約の出来事に見え、前の契約の詳細には出なかった）。
    //    同じ拠点の別の取引に付いた行も、この契約の期間の日なら並べる。
    //    同じ日の行が複数の取引に付いているときは1回だけ（この取引の行を優先、次に本体契約）。
    let mail = sheets.mail_mtg.cols();
    let (mut n_mail, mut n_mail_moved_in, mut n_mail_outside) = (0usize, 0usize, 0usize);
    let mut mail_other: HashMap<String, usize> = HashMap::new();
    let mut mail_order: Vec<usize> = Vec::new();
    let mut mail_later: Vec<(bool, usize)> = Vec::new();
    for (i, r) in mail.rows.iter().enumerate() {
        let did = mail.get(r, "deal_id").trim();
        if did == id {
            let kind = mail.get(r, "kind").trim();
            if kind != "実施" {
                // 実施ではないもの（予定・候補・取り下げ）は並べず、この取引の分だけ数を返す
                *mail_other.entry(kind.to_string()).or_insert(0) += 1;
                continue;
            }
            mail_order.push(i);
        } else if same_site.contains(did) && mail.get(r, "kind").trim() == "実施" {
            mail_later.push((is_opt(did), i));
        }
    }
    mail_later.sort(); // 本体契約（false）を先に。同じなら行の順
    mail_order.extend(mail_later.into_iter().map(|(_, i)| i));
    let mut mail_days: HashSet<NaiveDate> = HashSet::new();
    for i in mail_order {
        let r = &mail.rows[i];
        let Some(day) = date10(mail.get(r, "date")) else {
            continue;
        };
        let Some(attach) = pick(mail.get(r, "deal_id").trim(), day) else {
            continue;
        };
        if zoom_days.contains(&day) {
            continue;
        }
        if !mail_days.insert(day) {
            continue; // 同じ日のメール由来の MTG を2回出さない
        }
        n_mail += 1;
        count_attach(&attach, &mut n_mail_moved_in, &mut n_mail_outside);
        let cert = mail.get(r, "certainty").trim();
        events.push((
            day,
            String::new(),
            kind_rank("mail_mtg"),
            format!("e{i:06}"),
            json!({
                "kind": "mail_mtg", "date": day.to_string(), "time": null,
                "fact": false,
                "source_label": "メール由来（推定）",
                "certainty": if cert.is_empty() { "推定".to_string() } else { cert.to_string() },
                // 同じ日に録画もある（同じ MTG を2回数えている見込みが高い）
                "same_day_recording": rec_days.contains(&day),
                "attach": attach,
            }),
        ));
    }

    // ---- 電話（事実）と要約 ----
    let call = sheets.call.cols();
    let summary_cols = summary.map(SheetData::cols);
    let sidx = summary_cols.as_ref().map(summary_index).unwrap_or_default();
    // 🔴 この取引に直接付いた行を先に見る（同じ通話が付け直しでも来るときは直接の行を採る）
    let mut order: Vec<usize> = Vec::new();
    let mut later: Vec<(bool, usize)> = Vec::new();
    for (i, r) in call.rows.iter().enumerate() {
        let did = call.get(r, "deal_id").trim();
        if did == id {
            order.push(i);
        } else if same_site.contains(did) {
            later.push((is_opt(did), i));
        }
    }
    // 🔴 同じ通話が本体契約とオプション契約の両方に付いているときは、本体契約の行を元にする
    //    （シートの行の順で元が変わらないように。オプション契約には詳細の画面が無い）
    later.sort();
    order.extend(later.into_iter().map(|(_, i)| i));
    let mut seen: HashSet<&str> = HashSet::new();
    let (mut n_call, mut n_contact, mut n_sum, mut n_tr, mut n_moved_in, mut n_outside) =
        (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for i in order {
        let r = &call.rows[i];
        let g = |c: &str| call.get(r, c);
        let did = g("deal_id").trim();
        let ts = g("ts");
        let Some(day) = call_date_jst(ts) else {
            continue;
        };
        let Some(attach) = pick(did, day) else {
            continue;
        };
        let cid = g("call_id").trim();
        if !cid.is_empty() && !seen.insert(cid) {
            continue; // 同じ通話を2回出さない
        }
        let secs = opt_num(g("duration_sec"));
        let contact = secs.is_some_and(|s| s > CONTACT_SEC);
        let transcript = flag_true(g("has_transcript"));
        let sm = sidx.get(cid).and_then(|v| {
            v.iter()
                .find(|(sd, _)| *sd == did)
                .or_else(|| v.first())
                .map(|&(_, row)| row)
        });
        let sj = match (&summary_cols, sm) {
            (Some(sh), Some(row)) => summary_json(sh, row),
            _ => Value::Null,
        };
        n_call += 1;
        if contact {
            n_contact += 1;
        }
        if transcript {
            n_tr += 1;
        }
        // 要約を作れなかった通話（文字起こしだけの行）は「要約できた」に数えない
        if sj["summary"].as_str().is_some() {
            n_sum += 1;
        }
        count_attach(&attach, &mut n_moved_in, &mut n_outside);
        let time = call_time_jst(ts);
        events.push((
            day,
            time.clone().unwrap_or_default(),
            kind_rank("call"),
            format!("c{i:06}"),
            json!({
                "kind": "call", "date": day.to_string(), "time": time,
                "fact": true, "source_label": "通話記録（事実）",
                "call_id": cid, "duration_sec": secs, "contact": contact,
                "direction": text(g("direction")),
                // 話した人（Zoom）。無ければ HubSpot の担当
                // 🔴 Zoom の表示名は書き方がそろっていない（社名の接頭辞・空白の有無）。
                //    画面に出す名前は `handler_label` でそろえ、元の値は `handler` に残す
                "handler": text(g("handler")), "handler_label": text(&handler_label(g("handler"))),
                "owner": text(g("owner")),
                "has_transcript": transcript,
                "summary": sj,
                "attach": attach,
            }),
        ));
    }

    // ---- 担当の交代。この取引の行だけ ----
    let hv = sheets.handover.cols();
    let mut n_ho = 0usize;
    for (i, r) in hv.rows.iter().enumerate() {
        if hv.get(r, "deal_id").trim() != id {
            continue;
        }
        let Some(day) = date10(hv.get(r, "date")) else {
            continue;
        };
        n_ho += 1;
        events.push((
            day,
            String::new(),
            kind_rank("handover"),
            format!("h{i:06}"),
            json!({
                "kind": "handover", "date": day.to_string(), "time": null,
                "fact": true, "source_label": "担当の交代（MTG のホストが替わった日）",
                "from": text(hv.get(r, "from")), "to": text(hv.get(r, "to")),
                "to_retired": flag_true(hv.get(r, "to_retired")),
                "reflected": text(hv.get(r, "reflected")),
                "record_gap_days": opt_num(hv.get(r, "record_gap_days")).map(|v| v as i64),
            }),
        ));
    }

    // 🔴 新しい順。同じ日は時刻の新しい順（時刻の無いものはその日の後ろ）、同じなら種類・行の順で決める
    events.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
    });

    // ---- 契約の連なり（同じ拠点の本体契約）----
    let mut chain: Vec<&Deal> = match my_site {
        Some(k) => deals.iter().filter(|x| x.kyoten_key.trim() == k).collect(),
        None => deals.iter().filter(|x| x.id == id).collect(),
    };
    chain.sort_by(|a, b| {
        a.contract_start_date
            .cmp(&b.contract_start_date)
            .then_with(|| a.id.cmp(&b.id))
    });
    let pos = chain.iter().position(|x| x.id == id);

    // ---- 名札（案件そのものと同じ。稼働中だけ）----
    let (flags, mtg_unlinked) = if d.is_active {
        let (rows, _) = super::routes::deal_rows(sheets, today);
        rows.into_iter()
            .find(|r| r["deal_id"] == id)
            .map(|r| (r["flags"].clone(), r["mtg_unlinked"] == true))
            .unzip()
    } else {
        (None, None)
    };

    // ---- パンくず（法人 ＞ 拠点 ＞ この案件）の行き先。画面の「顧客」を法人・拠点の鍵で開くため ----
    // 🔴 法人名は CS_顧客 にある法人だけ返す。無い法人番号で「顧客」を開くと「見つかりません」になるので、
    //    名前が引けないときは null（画面はリンクにしない）。法人番号・拠点の鍵は URL にだけ使い、画面の文字には出さない
    let houjin_name = customers_of(&sheets.customer)
        .into_iter()
        .find(|c| !d.houjin_resolved.is_empty() && c.houjin == d.houjin_resolved)
        .map(|c| c.name)
        .filter(|n| !n.trim().is_empty());
    let nonempty = |s: &str| (!s.trim().is_empty()).then(|| s.to_string());

    let (owner, retired) = who.get(id).cloned().unwrap_or_default();
    let mut mail_other: Vec<(String, usize)> = mail_other.into_iter().collect();
    mail_other.sort();

    json!({
        "meta": meta,
        "deal": {
            "deal_id": d.id, "name": d.name, "site": d.site_name(),
            "stage": d.stage_label, "kind": d.contract_kind,
            "start": d.contract_start_date, "expiration": d.contract_expiration_date,
            "period": d.contract_period,
            "consultant": if owner.is_empty() { None } else { Some(owner) },
            "consultant_retired": retired,
            "amount": d.amount, "renewal_no": d.renewal_no,
            "is_active": d.is_active, "right_censored": d.right_censored,
            "flags": flags,
            "mtg_unlinked": mtg_unlinked,
            // 顧客の画面（#deal/customer?houjin=&site=）の鍵。site_key は顧客の応答の deals[].site と同じ値（kyoten_key）
            "houjin": nonempty(&d.houjin_resolved),
            "houjin_name": houjin_name,
            "site_key": nonempty(&d.kyoten_key),
        },
        "chain": {
            "has_site": my_site.is_some(),
            "position": pos,
            "prev": pos.and_then(|p| p.checked_sub(1)).map(|p| chain[p].id.clone()),
            "next": pos.and_then(|p| chain.get(p + 1)).map(|x| x.id.clone()),
            "rows": chain.iter().map(|x| json!({
                "deal_id": x.id, "name": x.name, "stage": x.stage_label,
                "start": x.contract_start_date, "expiration": x.contract_expiration_date,
                "renewal_no": x.renewal_no, "amount": x.amount, "is_active": x.is_active,
                "current": x.id == id,
            })).collect::<Vec<_>>(),
        },
        "counts": {
            "mtg": n_mtg, "mtg_extracted": n_mtg_extracted,
            // 取引への結び付けの確度が「高」ではない録画 MTG
            "mtg_link_not_high": n_mtg_link_not_high,
            "mtg_moved_in": n_mtg_moved_in, "mtg_outside": n_mtg_outside,
            "zoom_mtg": sheets.contact_count(n_zoom), "zoom_moved_in": n_zoom_moved_in, "zoom_outside": n_zoom_outside,
            "email": n_email, "email_kinds": email_kinds.iter().map(|(k,n)| json!({"kind": k, "n": n})).collect::<Vec<_>>(),
            "email_moved_in": n_email_moved_in, "email_outside": n_email_outside,
            "mail_mtg": n_mail,
            "mail_moved_in": n_mail_moved_in, "mail_outside": n_mail_outside,
            // メール由来のうち、実施ではないので並べていないもの（予定・候補・取り下げ）
            "mail_not_held": mail_other.iter().map(|(k, n)| json!({"kind": k, "n": n})).collect::<Vec<_>>(),
            "call": n_call, "call_contact": n_contact, "call_transcript": n_tr,
            "call_summarized": n_sum,
            "handover": n_ho,
            // 別の取引から付け直して並べた電話 / この取引に付いているが契約期間の外の電話
            "call_moved_in": n_moved_in, "call_outside": n_outside,
        },
        "events": events.into_iter().map(|e| e.4).collect::<Vec<_>>(),
    })
}

/// 全文を読めない人に返すときの、全文の代わりの一言。
pub const TRANSCRIPT_LIMITED_NOTE: &str =
    "文字起こしの全文は、この案件の担当と管理者だけが読めます。";

/// 電話の文字起こしの全文を、読める人（その案件の担当と管理者）のときだけ残す。
/// ほかの人には全文を null にし、全文があったことと [`TRANSCRIPT_LIMITED_NOTE`] だけを返す。
pub(crate) fn gate_transcripts(
    v: &mut Value,
    access: crate::handlers::job_copy_live::deal_access::DealAccess,
) {
    let full = access.is_full();
    v["meta"]["transcript_access"] = json!(if full { "full" } else { "limited" });
    if full {
        return;
    }
    let Some(events) = v["events"].as_array_mut() else {
        return;
    };
    for event in events {
        let summary = &mut event["summary"];
        if summary.get("transcript").is_some_and(|t| !t.is_null()) {
            summary["transcript"] = Value::Null;
            summary["transcript_note"] = json!(TRANSCRIPT_LIMITED_NOTE);
        }
    }
}

/// 議事の約束の文・発言の引用・電話の要約（「次にやること」を含む）を、その案件の担当（コンサル担当・取引の担当者）と
/// 管理者のときだけ残す（D275。「今日の MTG」の D146 と同じ相手）。ほかの人には件数（`hidden_promises`）だけを返す。
/// MTG は議事から書いた文（約束・懸念・前向きな点・リスクの理由・次回予定）を全部外し、リスクの区分だけを残す
/// （案件管理の「過去の連絡」の議事の本文と同じ範囲）。電話は要約・次にやること・懸念を外す。
pub(crate) fn gate_promises(v: &mut Value, allowed: bool) {
    v["meta"]["promise_access"] = json!(if allowed { "full" } else { "limited" });
    if allowed {
        return;
    }
    let mut total = 0usize;
    for event in v["events"].as_array_mut().into_iter().flatten() {
        let n = match event["kind"].as_str() {
            Some("mtg") => hide_minutes(event),
            Some("call") => hide_call_summary(event),
            _ => continue,
        };
        total += n;
    }
    v["meta"]["hidden_promises"] = json!(total);
}

/// 議事の文を外し、約束の件数を返す。約束の件数は「次回までの約束」の数（無ければ「やること」を読点で分けた数）。
pub(crate) fn hide_minutes(event: &mut Value) -> usize {
    let promises = event["promises"].as_array().map_or(0, Vec::len);
    let n = if promises > 0 {
        promises
    } else {
        todo_parts(event["todo"].as_str().unwrap_or(""))
    };
    let had = ["todo", "concern", "positive", "risk_reason", "next"]
        .iter()
        .any(|k| event[*k].as_str().is_some_and(|t| !t.trim().is_empty()))
        || promises > 0
        || event["decided"].as_array().is_some_and(|d| !d.is_empty());
    for k in ["todo", "concern", "positive", "risk_reason", "next"] {
        if event.get(k).is_some() {
            event[k] = Value::Null;
        }
    }
    for k in ["promises", "decided"] {
        if event.get(k).is_some() {
            event[k] = json!([]);
        }
    }
    if had {
        event["text_hidden"] = json!(true);
        event["hidden_promises"] = json!(n);
    }
    n
}

/// 議事 1 件の約束の件数。「次回までの約束」の数、無ければ「やること」を読点で分けた数。
pub(crate) fn promise_count(extracted: &str, todo: &str) -> usize {
    match promises_of(extracted).as_array().map_or(0, Vec::len) {
        0 => todo_parts(todo),
        n => n,
    }
}

/// 「やること」の列は約束を読点でつないだもの（`consulting_sync::mtg::sheet`）。
pub(crate) fn todo_parts(todo: &str) -> usize {
    todo.split('、').filter(|x| !x.trim().is_empty()).count()
}

fn hide_call_summary(event: &mut Value) -> usize {
    let summary = &mut event["summary"];
    if !summary.is_object() {
        return 0;
    }
    let n = crate::handlers::job_copy_live::call_next_sentences(
        summary["next_action"].as_str().unwrap_or(""),
    )
    .count();
    let had = ["summary", "next_action", "concern"]
        .iter()
        .any(|k| summary[*k].as_str().is_some_and(|t| !t.trim().is_empty()));
    for k in ["summary", "next_action", "concern"] {
        summary[k] = Value::Null;
    }
    if had {
        summary["text_hidden"] = json!(true);
        summary["hidden_promises"] = json!(n);
    }
    n
}

/// メールの件名を、その案件の担当と管理者のときだけ残す（応募者の名前が入ることがあるため）。
/// 応募者あてのメールの印はシートに無く、件名だけでは見分けきれないので、メールは全部外す
/// （案件管理の「過去の連絡」と同じ。`contact_links::SUBJECT_RULE`）。
/// ほかの人には件名を null にし、外したことだけを `subject_hidden` で返す（件名があったかは伝えない）。
pub(crate) fn gate_subjects(
    v: &mut Value,
    access: crate::handlers::job_copy_live::deal_access::DealAccess,
) {
    if access.is_full() {
        return;
    }
    for event in v["events"].as_array_mut().into_iter().flatten() {
        if event["kind"] == "email" {
            event["subject"] = Value::Null;
            event["subject_hidden"] = json!(true);
        }
    }
}
