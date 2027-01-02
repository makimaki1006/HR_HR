//! 取引 1 件を、配る所から再契約の先まで 1 工程ずつ進め、前の工程の終わりで次の人の「やること」に出るかを通しで見る。
//!
//! 部品ごとの試験では、つなぎ目の間に落ちる取引が見つからない。ここでは、状態を持つ偽の HubSpot を動かしながら
//! 周回 ([`FlowState::run_cycle`]) を回し、工程ごとに**出ている行の全部**が期待と同じかを比べる
//! (出るはずの行が 1 つだけ・前の行が消えた・担当と期限が合う、を同時に見る)。行が出たら下書きも作ってみる。
//!
//! - 工程の足し方: 話 (`won` など) に `step` を 1 つ足す。期待する行は (番号, 担当, 期限)。
//!   動かし始める日より前から残っているもの (`carried`) は、番号の頭に「前:」を付ける
//! - 切れ目 (いまは行が出ない・残ってしまう所) には「切れ目 N」と書いてある。直す PR は、そこの期待を変え、
//!   [`PENDING`] からその番号を消す
//! - 新しい番号・新しい部品を足したのに、ここを通らず、理由の一覧にも無ければ落ちる。古くなった理由も落ちる
//! - 偽の HubSpot は、頼んだ項目だけを返す。[`PROPERTIES`] に無い項目での検索・読み取り、上限を超えた検索は落ちる
//! - 取引には会社が 2 社付く (主の会社と、先に返るもう 1 社)。下書きの文に、主でない会社の名前が入ったら落ちる
//! - 部品が「作っていません」の理由しか返さなければ、作れたと数えない ([`REASON_ONLY`])
//! - HubSpot への書き込みは 0 回 (書き込みの要求が来たら数えて落とす)
//!
//! 値はすべて架空。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::State;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::detect::{jst, parse_hubspot_time, FlowRecord};
use super::drafts::switch::FlowSwitchMode;
use super::drafts::{self, DraftCtx, FlowDraft};
use super::external::{self, ExternalPromise, ExternalWho, PhoneRead, PromiseRead};
use super::records::{self, Who};
use super::rules::{
    role_key, FlowConfig, PipelineDef, Pipelines, RecordSource, FIRST_CONTACT, HOLDER, UNIT_LEAD,
};
use super::tests::{at, config, pipelines};
use super::worker::{FlowState, StoredSettings};
use super::FlowTask;
use crate::audit::fake_turso::start_sqlite_audit;
use crate::audit::AuditDb;
use crate::hubspot::{ClientOptions, HubSpotClient};

// 理由の一覧

/// つなぎ目のうち、わざと行を出さない所と、その理由
const NO_ROW: &[(&str, &str)] = &[
    (
        "J02",
        "リストの取り込みが終わった知らせは、取り込む側の仕事。取り込んだ後は J03 で見る",
    ),
    (
        "J05",
        "ステージの移し忘れは取引の項目から分からない。移した後は J06・J07 で見る",
    ),
    ("J12", "申込書を送るのは J10、返事の確かめは J10c で見る"),
    (
        "J14",
        "成約の後の取引はワークフローが作る。無いときは J14b で見る",
    ),
    ("J27", "毎朝の数は朝の知らせで送る。取引のやることではない"),
];

/// これから決まりの表に入るもの: (つなぎ目・行, 表に入る番号, 中身)。表に入ったら、ここから消さないと落ちる
const PENDING: &[(&str, &str, &str)] = &[];

/// 行は出るが、下書きの部品が無い番号と、その理由。部品が入ったら、ここから消さないと落ちる
const NO_DRAFT: &[(&str, &str)] = &[
    (
        "J01c",
        "1on1 の材料 (J01b) にはほかのユニットの目標の案も入るので付けない",
    ),
    (
        "J05c",
        "行の題に人と件数が出る。中身はそれぞれの人の「やること」にある",
    ),
    ("J07d", "行を開くと商談が並ぶ。足す材料は無い"),
    ("J15e", "件数の行を開くと取引が並ぶ。足す材料は無い"),
    ("J03", "配る案の部品がまだ無い"),
    (
        "J03c",
        "件数と会社の名前の例を行に出す。一覧の部品はまだ無い",
    ),
    (
        "J04",
        "架電の並びは架電一覧で見る。やることに付ける下書きは無い",
    ),
    ("J06d", "件数の行を開くと取引が並ぶ。足す材料は無い"),
    ("J15c", "照らし合わせは 1 次チェック (J15) で済んでいる"),
    ("J07b", "日を入れるのは HubSpot。足す材料は無い"),
    ("J07c", "日を入れるのは HubSpot。足す材料は無い"),
    (
        "J11",
        "架電の並びは架電一覧で見る。やることに付ける下書きは無い",
    ),
    ("J11b", "件数の行を開くと取引が並ぶ。足す材料は無い"),
    (
        "J04c",
        "再架電日の並びは架電の画面で見る。やることに付ける下書きは無い",
    ),
    ("J04h", "件数だけを出す。止めている先を決めるのは人"),
    ("J04j", "件数だけを出す。配り直すかを決めるのは人"),
    ("J04i", "件数だけを出す。止めている先を決めるのは人"),
    ("J08f", "件数の行を開くと取引が並ぶ。足す材料は無い"),
    (
        "J04f",
        "再架電日を直すのは架電の画面。やることに付ける下書きは無い",
    ),
    (
        "J04g",
        "再架電日の並びは架電の画面で見る。やることに付ける下書きは無い",
    ),
    ("J04e", "日を入れるのは架電の画面。足す材料は無い"),
    ("J04d", "日を入れるのは架電の画面。足す材料は無い"),
    ("J04k", "日を入れるのは架電の画面。足す材料は無い"),
    (
        "J11c",
        "架電の並びは架電一覧で見る。やることに付ける下書きは無い",
    ),
    ("J24d", "件数の行を開くと取引が並ぶ。足す材料は無い"),
    ("J19f", "担当に聞く行。初回 MTG の下書きは担当の行に付く"),
    (
        "J16",
        "会計ソフトのファイルは、取引ごとでなく月の J16b で出す",
    ),
    (
        "J16f",
        "件数の行を開くと、会社・額・期日が並ぶ。足す材料は無い",
    ),
    ("J17", "担当を決めるのは人。候補を出す部品は無い"),
];

/// 案件管理・コンサルKPI の中の計算が要るので、ここでは作れない部品 (部品の名前) と、その理由。
/// ここに無い部品が作れなければ落ちる
const DRAFT_ELSEWHERE: &[(&str, &str)] = &[
    ("listing_forecast", "案件管理の求人の写しから計算する"),
    ("mtg_promise", "案件管理が読んだ議事から作る"),
    ("mtg_summary", "コンサルKPI のシートの議事から作る"),
    ("applicant_report", "案件管理の応募の集計から作る"),
    ("homework", "案件管理が読んだ議事から作る"),
];

/// 偽の HubSpot にある項目。決まりの表から作らず、ここに固定で書く (打ち間違いを見つけるため)。
/// 取引の名前は、本物の HubSpot の項目の定義で 1 つずつ確かめた。ほかは CRM・案件管理が使っている名前。
/// ステージごとの `hs_v2_date_entered_<ステージ>` は、あるステージの分だけを別に認める ([`exists`])
const PROPERTIES: &[(&str, &str)] = &[
    (
        "deals",
        "dealname pipeline dealstage createdate hs_object_id hs_lastmodifieddate hs_object_source_detail_1 \
         hs_v2_date_entered_current_stage hubspot_owner_id hubspot_owner_assigneddate bpo_13 bpo_20 bpo_26 \
         risuto_kadennbi risuto_saikadennbi notes_last_contacted notes_last_updated scheduled_business_meeting_date jikan talk_apo_rank talk_apo_rank_entered_at consultant contract_start_date \
         contract_expiration_date contract_type company_name contract_plan amount sales_amount contract_period \
         invoice_sending_method invoice_mail_address_1 postcode_invoice mailing_address kaiyaku bpo_3 bpo_4 bpo_23 \
         forbidden_destination_of_call mensetu syoudaku teian customer_sheet_url teiki_mtg_houkoku_data \
         date_of_next_action name_of_person_in_charge daihyou website_url oubo \
         recruit_media_observed_list recruit_media_observed_job_count recruit_media_last_observed_at \
         recruit_media_observation_status recruit_media_observed_job_categories recruit_media_salary_text \
         recruit_media_recruit_reason recruit_media_hiring_count recruit_media_posting_start_date_observed \
         recruit_media_posting_end_date_observed recruit_media_salary_change recruit_media_salary_changed_at \
         recruit_media_content_change_categories recruit_media_content_changed_at recruit_media_posting_extended_at \
         recruit_media_match_confidence recruit_media_observed_urls \
         billing_amount seikyuushobangou planned_deposit_date \
         nyuukin_1 nyuukin_2 nyuukin_3 nyuukin_4 nyuukin_5 nyuukin_6 \
         nyuukin_7 nyuukin_8 nyuukin_9 nyuukin_10 nyuukin_11 nyuukin_12 \
         claim_day_1 claim_day_2 claim_day_3 claim_day_4 claim_day_5 claim_day_6 \
         claim_day_7 claim_day_8 claim_day_9 claim_day_10 claim_day_11 claim_day_12",
    ),
    (
        "0-421",
        "hs_object_id hs_createdate hs_pipeline hs_pipeline_stage hs_v2_date_entered_current_stage ichijitaiounoumu \
         oubobaitaimei oubosaki_kyuujin_title yingmuri ouboshashimei denwabangou meeruadoresu seinengappi",
    ),
    (
        "0-420",
        "hs_object_id hs_name kyuujin_status hs_v2_date_entered_current_stage saishuu_csv_kenshutsu_bi url_hrhakkaa \
         url_airwork id_hrhakkaa id_airwork id_reclogi reclogi_moto_hr_kyuujin_id indeed_weekly_perf \
         airwork_weekly_perf koukai_kaishi_nichiji koukai_shuuryou_nichiji hrh_kyuujinhyou_honbun \
         aw_kyuujinhyou_honbun todoufuken jobgen_draft_facts tantou_consultant hs_createdate id_shop_hrhakkaa \
         hrh_kyuujinhyou_gazou shikuchouson kinmuchi_juusho qinwude airwork_account_login_id",
    ),
    ("companies", "hs_object_id name domain website"),
    ("contacts", "hs_object_id email firstname lastname"),
    ("notes", "hs_object_id hs_note_body hs_timestamp hs_createdate hs_lastmodifieddate"),
    (
        "calls",
        "hs_object_id hs_timestamp hs_call_duration hs_call_direction hs_call_source hs_call_body hrhr_transcript",
    ),
    ("emails", "hs_object_id hs_timestamp hs_email_direction hs_email_subject hs_email_text hs_email_html hs_email_to_email hs_email_cc_email hs_email_bcc_email"),
];

/// 必須の項目を下書きが読むステージ (ヨミ A〜D・商談実施処理・商談未実施処理)
const REQUIRED_STAGES: &[&str] = &[
    "52035891",
    "52035890",
    "52035889",
    "52035888",
    "1325086466",
    "1330563334",
];

/// 話の中で一度も中身のある下書きにならない部品 (「作っていません」の理由だけ) と、その訳。
/// 中身が出るようになったら、ここから消さないと落ちる
const REASON_ONLY: &[(&str, &str)] = &[(
    "apo_quality",
    "試しの判定は環境変数が入っているときだけ出す。中身は部品の試験で見る",
)];

/// その種類に、その項目があるか
fn exists(kind: &str, name: &str) -> bool {
    if let Some(stage) = name.strip_prefix("hs_v2_date_entered_") {
        let d = defs();
        let pipes = match kind {
            "deals" => d.deals,
            "0-421" => d.applicants,
            _ => vec![],
        };
        if pipes
            .iter()
            .any(|p| p.stages.iter().any(|(id, _)| id == stage))
        {
            return true;
        }
    }
    // ステージを移すときの必須の項目 (HubSpot の画面から写した表。商談の結果・ヨミの下書きが読む)
    if kind == "deals"
        && REQUIRED_STAGES.iter().any(|s| {
            let required = crate::crm::stage_rules::rules().required(s);
            required.iter().any(|p| p == name)
        })
    {
        return true;
    }
    PROPERTIES
        .iter()
        .any(|(k, names)| *k == kind && names.split_whitespace().any(|n| n == name))
}

// 状態を持つ偽の HubSpot

type Key = (String, String);

#[derive(Default)]
struct World {
    /// (種類, ID) → 項目
    objects: BTreeMap<Key, BTreeMap<String, String>>,
    /// (種類, ID, 項目) → 変わった値 (古い順)
    history: HashMap<(Key, String), Vec<(String, String)>>,
    links: BTreeSet<(Key, Key)>,
    /// 担当者 1 人の件数だけを聞く Search の答え (1 人で大量に持つ人)
    totals: HashMap<String, u64>,
    writes: Vec<String>,
    /// 偽物が答え方を知らない要求 (黙って空を返さない)
    unknown: Vec<String>,
    /// 読むように頼まれた、一覧に無い項目 (本物は黙って落とすので、打ち間違えても値が空になるだけ)
    unlisted: BTreeSet<String>,
    /// 退職した人の担当者 ID (無効になり、archived=true の一覧にだけ出る)
    retired: BTreeSet<String>,
    /// 債権管理の検索だけ失敗させる
    receivables_down: bool,
}

fn kind(s: &str) -> String {
    match s {
        "0-3" | "deal" => "deals",
        "0-2" | "company" => "companies",
        "0-1" | "contact" => "contacts",
        s => s,
    }
    .to_string()
}

/// 比べる数。日付だけの項目は、HubSpot と同じ UTC の 0 時
fn number(v: &str) -> Option<i64> {
    if let Ok(n) = v.parse::<i64>() {
        return Some(n);
    }
    let at = parse_hubspot_time(v)?.timestamp_millis();
    Some(if v.len() == 10 {
        at + 9 * 3_600_000
    } else {
        at
    })
}

fn names(v: &Value) -> Vec<String> {
    let list = v.as_array().into_iter().flatten();
    list.filter_map(|n| n.as_str().map(String::from)).collect()
}

/// 頼んだ項目だけを返す (値が無ければ null、HubSpot に無い項目は黙って落とす。本物と同じ)
fn asked(k: &str, id: &str, props: &BTreeMap<String, String>, want: &[String]) -> Value {
    let value = |n: &String| match n.as_str() {
        "hs_object_id" => json!(id),
        n => json!(props.get(n)),
    };
    let have = want.iter().filter(|n| exists(k, n));
    Value::Object(have.map(|n| (n.clone(), value(n))).collect())
}

/// 関連の応答 (v4)。会社には「主」の印が付く。もう 1 社には無い
fn to_v4(to: &str, id: &str) -> Value {
    let mut types = vec![json!({"category": "HUBSPOT_DEFINED", "typeId": 341, "label": null})];
    if to == "companies" && id == COMPANY {
        types.push(json!({"category": "HUBSPOT_DEFINED", "typeId": 5, "label": "Primary"}));
    }
    json!({"toObjectId": id, "associationTypes": types})
}

/// 本体と一緒に返る関連 (v3)。主の会社は 2 行になる
fn to_v3(to: &str, id: &str) -> Vec<Value> {
    if to != "companies" {
        return vec![json!({"id": id, "type": "x"})];
    }
    let mut rows = vec![json!({"id": id, "type": "deal_to_company_unlabeled"})];
    if id == COMPANY {
        rows.push(json!({"id": id, "type": "deal_to_company"}));
    }
    rows
}

impl World {
    fn set(&mut self, k: &str, id: &str, now: &str, props: &[(&str, &str)]) {
        let key = (kind(k), id.to_string());
        for (p, v) in props {
            if !exists(&key.0, p) {
                self.unknown.push(format!("{} に無い項目 {p}", key.0));
            }
            self.objects
                .entry(key.clone())
                .or_default()
                .insert(p.to_string(), v.to_string());
            self.history
                .entry((key.clone(), p.to_string()))
                .or_default()
                .push((v.to_string(), now.to_string()));
        }
    }

    /// ステージを移す (入った時刻も入る)
    fn stage(&mut self, k: &str, id: &str, now: &str, pipeline: &str, stage: &str) {
        let (p, s) = if kind(k) == "deals" {
            ("pipeline", "dealstage")
        } else {
            ("hs_pipeline", "hs_pipeline_stage")
        };
        self.set(
            k,
            id,
            now,
            &[
                (p, pipeline),
                (s, stage),
                (&format!("hs_v2_date_entered_{stage}"), now),
                ("hs_v2_date_entered_current_stage", now),
            ],
        );
        // アポを取った電話のランクは、どれも A と決まったことにする (同席の行 J07d は S・A だけに出る)
        if kind(k) == "deals" && ["52035886", "1095457875", "4766327533"].contains(&stage) {
            let rank = [("talk_apo_rank", "A"), ("talk_apo_rank_entered_at", now)];
            self.set(k, id, now, &rank);
        }
    }

    fn link(&mut self, a: (&str, &str), b: (&str, &str)) {
        let (a, b) = ((kind(a.0), a.1.to_string()), (kind(b.0), b.1.to_string()));
        self.links.insert((a.clone(), b.clone()));
        self.links.insert((b, a));
    }

    fn linked(&self, from: &Key, to: &str) -> Vec<String> {
        self.links
            .iter()
            .filter(|(a, b)| a == from && b.0 == to)
            .map(|(_, b)| b.1.clone())
            .collect()
    }

    fn holds(&mut self, id: &str, props: &BTreeMap<String, String>, f: &Value) -> bool {
        let name = f["propertyName"].as_str().unwrap_or("");
        let have = if name == "hs_object_id" {
            Some(id)
        } else {
            props
                .get(name)
                .map(String::as_str)
                .filter(|v| !v.is_empty())
        };
        let text = |v: &Value| v.as_str().map_or_else(|| v.to_string(), String::from);
        let one = text(&f["value"]);
        let values: Vec<String> = f["values"]
            .as_array()
            .into_iter()
            .flatten()
            .map(text)
            .collect();
        let order = |x: &str| have.and_then(number).zip(number(x)).map(|(a, b)| a.cmp(&b));
        match f["operator"].as_str().unwrap_or("") {
            "HAS_PROPERTY" => have.is_some(),
            "NOT_HAS_PROPERTY" => have.is_none(),
            "EQ" => have == Some(one.as_str()),
            "NEQ" => have.is_some() && have != Some(one.as_str()),
            "IN" => have.is_some_and(|h| values.iter().any(|v| v == h)),
            "NOT_IN" => have.is_some_and(|h| !values.iter().any(|v| v == h)),
            "GTE" => order(&one).is_some_and(|o| o.is_ge()),
            "GT" => order(&one).is_some_and(|o| o.is_gt()),
            "LTE" => order(&one).is_some_and(|o| o.is_le()),
            "LT" => order(&one).is_some_and(|o| o.is_lt()),
            "BETWEEN" => {
                order(&one).is_some_and(|o| o.is_ge())
                    && order(&text(&f["highValue"])).is_some_and(|o| o.is_le())
            }
            op => {
                self.unknown.push(format!("Search の演算子 {op}"));
                false
            }
        }
    }

    /// 本物が断る検索 (無い項目・上限を超えた条件) を数える
    fn check_search(&mut self, k: &str, filters: &[Vec<Value>], b: &Value) {
        let sorts = b["sorts"].as_array().into_iter().flatten();
        for f in filters.iter().flatten().chain(sorts) {
            let name = f["propertyName"].as_str().unwrap_or("");
            if !exists(k, name) {
                self.unknown
                    .push(format!("{k} に無い項目での検索・並べ替え {name}"));
            }
        }
        let all: usize = filters.iter().map(Vec::len).sum();
        if filters.len() > 5
            || filters.iter().any(|g| g.len() > 6)
            || all > 18
            || b["limit"].as_u64().unwrap_or(10) > 200
        {
            self.unknown
                .push(format!("{k} の検索の上限を超えた (条件 {all} 個)"));
        }
    }

    fn check_names(&mut self, k: &str, want: &[String]) {
        for n in want.iter().filter(|n| !exists(k, n)) {
            self.unlisted.insert(format!("{k} の {n}"));
        }
    }

    fn search(&mut self, k: &str, b: &Value) -> Value {
        self.check_names(k, &names(&b["properties"]));
        let filters: Vec<Vec<Value>> = b["filterGroups"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|g| g["filters"].as_array().cloned().unwrap_or_default())
            .collect();
        self.check_search(k, &filters, b);
        let all: Vec<(String, BTreeMap<String, String>)> = self
            .objects
            .iter()
            .filter(|((x, _), _)| x == k)
            .map(|((_, id), p)| (id.clone(), p.clone()))
            .collect();
        let mut hit: Vec<(String, BTreeMap<String, String>)> = all
            .into_iter()
            .filter(|(id, p)| {
                filters.is_empty()
                    || filters
                        .iter()
                        .any(|g| g.iter().all(|f| self.holds(id, p, f)))
            })
            .collect();
        let sort = b["sorts"][0]["propertyName"]
            .as_str()
            .unwrap_or("hs_object_id");
        let value = |(id, p): &(String, BTreeMap<String, String>)| {
            let v = if sort == "hs_object_id" {
                Some(id)
            } else {
                p.get(sort)
            };
            (v.and_then(|v| number(v)), id.parse::<i64>().ok())
        };
        hit.sort_by_key(value);
        if b["sorts"][0]["direction"] == "DESCENDING" {
            hit.reverse();
        }
        let mut total = hit.len() as u64;
        if b["limit"] == 1 && total > 0 {
            for f in filters.iter().flatten() {
                if f["propertyName"] == "hubspot_owner_id" && f["operator"] == "EQ" {
                    if let Some(n) = f["value"].as_str().and_then(|o| self.totals.get(o)) {
                        total = *n;
                    }
                }
            }
        }
        let limit = b["limit"].as_u64().unwrap_or(10) as usize;
        let after: usize = b["after"]
            .as_str()
            .and_then(|a| a.parse().ok())
            .unwrap_or(0);
        let rows: Vec<Value> = hit
            .iter()
            .skip(after)
            .take(limit)
            .map(|(id, p)| json!({"id": id, "properties": asked(k, id, p, &names(&b["properties"]))}))
            .collect();
        let mut out = json!({"total": total, "results": rows});
        if after + limit < hit.len() {
            out["paging"] = json!({"next": {"after": (after + limit).to_string()}});
        }
        out
    }

    fn record(&mut self, key: &Key, want: &[String], history: &Value) -> Option<Value> {
        self.check_names(&key.0, want);
        self.check_names(&key.0, &names(history));
        let p = self.objects.get(key)?;
        let mut r = json!({"id": key.1, "properties": asked(&key.0, &key.1, p, want)});
        for name in names(history) {
            let list: Vec<Value> = self
                .history
                .get(&(key.clone(), name.clone()))
                .into_iter()
                .flatten()
                .rev()
                .map(|(v, t)| json!({"value": v, "timestamp": t, "sourceType": "CRM_UI"}))
                .collect();
            r["propertiesWithHistory"][name] = json!(list);
        }
        Some(r)
    }

    fn answer(&mut self, method: &str, path: &str, query: &str, b: &Value) -> Option<Value> {
        let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
        let ids = || -> Vec<String> {
            b["inputs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|i| i["id"].as_str().map(String::from))
                .collect()
        };
        let arg = |name: &str| -> Vec<String> {
            let v = query.split('&').find_map(|q| q.strip_prefix(name));
            let v = v.unwrap_or("").replace("%2C", ",");
            let list = v.split(',').filter(|t| !t.is_empty());
            list.map(String::from).collect()
        };
        // まとめ読みの上限 (履歴つきは 50 件、関連は 1,000 件)
        let max = match parts.as_slice() {
            [_, "v4", ..] => 1000,
            _ if b["propertiesWithHistory"].is_array() => 50,
            _ => 100,
        };
        if ids().len() > max {
            self.unknown
                .push(format!("{path} の上限を超えた ({} 件)", ids().len()));
        }
        Some(match (method, parts.as_slice()) {
            ("GET", ["crm", "v3", "pipelines", "deals"]) => pipelines_json(&defs().deals),
            ("GET", ["crm", "v3", "pipelines", "0-421"]) => pipelines_json(&defs().applicants),
            ("GET", ["crm", "v3", "properties", k]) => {
                let (x, list) = PROPERTIES.iter().find(|(x, _)| *x == kind(k))?;
                // 使ったことのあるステージには、入った時刻の項目がある
                let d = defs();
                let pipes = match *x {
                    "deals" => d.deals,
                    _ => vec![],
                };
                let entered: Vec<String> = pipes
                    .iter()
                    .flat_map(|p| &p.stages)
                    .map(|(id, _)| format!("hs_v2_date_entered_{id}"))
                    .collect();
                let all = list
                    .split_whitespace()
                    .chain(entered.iter().map(String::as_str));
                json!({"results": all.map(|n| json!({"name": n, "label": n, "type": "string", "fieldType": "text", "options": []})).collect::<Vec<_>>()})
            }
            ("GET", ["crm", "v3", "owners"]) => {
                let archived = query.contains("archived=true");
                let rows: Vec<Value> = OWNERS
                    .iter()
                    .filter(|o| self.retired.contains(o.0) == archived)
                    .map(|o| {
                        let mut v = owner_json(o);
                        v["archived"] = json!(archived);
                        v
                    })
                    .collect();
                json!({ "results": rows })
            }
            ("GET", ["crm", "v3", "owners", id]) => owner_json(OWNERS.iter().find(|o| o.0 == *id)?),
            ("POST", ["crm", "v3", "objects", k, "search"]) => self.search(&kind(k), b),
            ("POST", ["crm", "v3", "objects", k, "batch", "read"]) => {
                let want = names(&b["properties"]);
                let rows: Vec<Value> = ids()
                    .into_iter()
                    .filter_map(|id| {
                        self.record(&(kind(k), id), &want, &b["propertiesWithHistory"])
                    })
                    .collect();
                json!({ "results": rows })
            }
            ("POST", ["crm", "v4", "associations", from, to, "batch", "read"]) => {
                let (mut results, mut none) = (Vec::new(), Vec::new());
                for id in ids() {
                    let tos = self.linked(&(kind(from), id.clone()), &kind(to));
                    if tos.is_empty() {
                        none.push(id);
                    } else {
                        let tos: Vec<Value> = tos.iter().map(|t| to_v4(&kind(to), t)).collect();
                        results.push(json!({"from": {"id": id}, "to": tos}));
                    }
                }
                let mut v = json!({ "results": results });
                if !none.is_empty() {
                    v["errors"] = json!([{
                        "subCategory": "crm.associations.NO_ASSOCIATIONS_FOUND",
                        "context": {"fromObjectId": none}
                    }]);
                }
                v
            }
            ("GET", ["crm", "v4", "objects", from, id, "associations", to]) => {
                let tos: Vec<Value> = self
                    .linked(&(kind(from), id.to_string()), &kind(to))
                    .iter()
                    .map(|t| to_v4(&kind(to), t))
                    .collect();
                json!({ "results": tos })
            }
            ("GET", ["crm", "v3", "objects", k, id]) => {
                let key = (kind(k), id.to_string());
                let mut r = self.record(&key, &arg("properties="), &Value::Null)?;
                for to in &arg("associations=") {
                    let rows: Vec<Value> = self
                        .linked(&key, &kind(to))
                        .iter()
                        .flat_map(|t| to_v3(&kind(to), t))
                        .collect();
                    if !rows.is_empty() {
                        r["associations"][to] = json!({ "results": rows });
                    }
                }
                r
            }
            _ => return None,
        })
    }
}

type Shared = Arc<Mutex<World>>;

async fn fake(State(st): State<Shared>, req: Request<Body>) -> Response {
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let body = to_bytes(req.into_body(), 1 << 20).await.unwrap();
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let mut w = st.lock().unwrap();
    if w.receivables_down && path.ends_with("/search") && body.to_string().contains("52019783") {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    if method != "GET" && !path.ends_with("/search") && !path.ends_with("/batch/read") {
        w.writes.push(format!("{method} {path}"));
        return StatusCode::FORBIDDEN.into_response();
    }
    match w.answer(&method, &path, &query, &body) {
        Some(v) => Json(v).into_response(),
        None => {
            w.unknown.push(format!("{method} {path}"));
            StatusCode::NOT_FOUND.into_response()
        }
    }
}

/// (ID, メールの頭, チーム)
const OWNERS: &[(&str, &str, &str)] = &[
    ("101", "fs1", "新規営業"),
    ("102", "fs2", "新規営業"),
    ("201", "cs1", "コンサル"),
    ("202", "cs2", "コンサル"),
    ("301", "bpo1", "BPO_リクロジ"),
    // 取り込んだリストを配る前に持つ人
    ("901", "holder", "管理"),
];

/// 預かり役に選んである人 (D287)
const HOLDS: &str = "holder@example.com";

fn owner_json(o: &(&str, &str, &str)) -> Value {
    json!({"id": o.0, "email": format!("{}@example.com", o.1), "lastName": "架空", "firstName": o.1,
           "archived": false, "teams": [{"id": "1", "name": o.2, "primary": true}]})
}

/// 見本のパイプラインに、話の途中で通るステージを足したもの
fn defs() -> Pipelines {
    let mut p = pipelines();
    for (pipeline, stage, label) in [
        (BPO, "1330563334", "商談未実施処理"),
        (SHO, "52035888", "Dヨミ：10％（担当者との価値合意）"),
    ] {
        let d = p.deals.iter_mut().find(|d| d.id == pipeline).unwrap();
        if !d.stages.iter().any(|(id, _)| id == stage) {
            d.stages.push((stage.into(), label.into()));
        }
    }
    p.deals.push(super::receivables::tests::pipeline());
    p
}

fn pipelines_json(defs: &[PipelineDef]) -> Value {
    json!({ "results": defs.iter().enumerate().map(|(i, p)| json!({
        "id": p.id, "label": p.label, "displayOrder": i,
        "stages": p.stages.iter().enumerate().map(|(j, (id, l))| json!({"id": id, "label": l, "displayOrder": j})).collect::<Vec<_>>()
    })).collect::<Vec<_>>() })
}

// 話を進める所

const BPO: &str = "753186575";
const SHO: &str = "21724969";
const KEI: &str = "22417753";
const NOU: &str = "21596025";
const SAI: &str = "21755268";
const AGENT: &str = "681393283";
const BAITO: &str = "741140824";
const APP: &str = "t_3c8f8179ebedb62c890f1cf2c73ff9c8";

/// BPO の取引・FS の取引・計上の取引・納品管理の取引・再契約の取引 (同じ会社)
const BPO_DEAL: &str = "1001";
const FS_DEAL: &str = "1002";
const KEI_DEAL: &str = "1003";
const NOU_DEAL: &str = "1004";
const NEXT_DEAL: &str = "1005";
/// 債権管理の取引 (計上の取引の、支払い 1 回分)
const PAY_DEAL: &str = "1006";
const COMPANY: &str = "700";
/// 取引に付いたもう 1 社 (主ではない)。ID が小さく先に返るので、1 件目を使う部品はこちらを拾う
const OTHER_COMPANY: &str = "600";
const OTHER_NAME: &str = "別会社工業";
const CONTACT: &str = "800";
const LISTING: &str = "3001";
const APPLICANT: &str = "5001";

/// 期待する行: (番号, 担当のメールの頭, 期限)
type Want<'a> = (&'a str, &'a str, &'a str);

struct Chain {
    name: &'static str,
    client: Arc<HubSpotClient>,
    base: String,
    world: Shared,
    flow: FlowState,
    audit: AuditDb,
    /// 暦の決まり (月初など)。取引とは別に出るので、工程の期待には入れない
    calendar: BTreeSet<String>,
    /// 暦の決まりの行も期待と比べる話か
    watch_calendar: bool,
    /// HR_HR の中の計算から受け取る記録 (計算そのものは部品の試験で見る)
    fed: HashMap<RecordSource, Vec<FlowRecord>>,
    /// CloudSign の鍵・経理の入金のシートがあるか。無ければ、本番と同じく「読めない」を渡す
    key: bool,
    seen: BTreeSet<String>,
    /// 話の中の今 (「済み」を押す時刻に使う)
    now: chrono::DateTime<chrono::FixedOffset>,
    /// 部品 → 中身のある下書きができたか (できなければ、最後に出した理由)
    made: BTreeMap<&'static str, Result<(), String>>,
    errors: Vec<String>,
}

impl Chain {
    async fn new(name: &'static str) -> Self {
        let world: Shared = Arc::default();
        let app = Router::new().fallback(fake).with_state(world.clone());
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        let client = HubSpotClient::new(
            "fake-key".into(),
            &base,
            ClientOptions {
                timeout: Duration::from_secs(20),
                max_retries: 0,
                retry_base_delay: Duration::from_millis(1),
                search_min_interval: Duration::from_millis(1),
                rate_limited_min_wait: Duration::from_millis(1),
            },
        )
        .unwrap();
        let table = serde_json::to_value(table()).unwrap();
        let rows = table["rules"].as_array().unwrap();
        Self {
            name,
            client: Arc::new(client),
            base,
            world,
            flow: FlowState::new(true),
            audit: start_sqlite_audit().await.0,
            calendar: rows
                .iter()
                .filter(|r| r["kind"] == "calendar")
                .map(|r| r["id"].as_str().unwrap().to_string())
                .collect(),
            watch_calendar: false,
            fed: HashMap::new(),
            key: false,
            seen: BTreeSet::new(),
            now: at("2026-01-05T10:00:00+09:00"),
            made: BTreeMap::new(),
            errors: vec![],
        }
    }

    fn with(&self, f: impl FnOnce(&mut World)) {
        f(&mut self.world.lock().unwrap());
    }

    fn set(&self, id: &str, now: &str, props: &[(&str, &str)]) {
        self.with(|w| w.set("deals", id, &utc(now), props));
    }

    fn stage(&self, id: &str, now: &str, pipeline: &str, stage: &str) {
        self.with(|w| w.stage("deals", id, &utc(now), pipeline, stage));
    }

    /// 取引を作る (同じ会社・同じ先方の担当者に付ける)
    fn deal(&self, id: &str, now: &str, pipeline: &str, stage: &str, props: &[(&str, &str)]) {
        self.with(|w| {
            let t = utc(now);
            w.set(
                "deals",
                id,
                &t,
                &[("createdate", t.as_str()), ("dealname", "架空商事")],
            );
            w.set("deals", id, &t, props);
            w.stage("deals", id, &t, pipeline, stage);
            w.set("companies", COMPANY, &t, &[("name", "架空商事")]);
            w.set(
                "contacts",
                CONTACT,
                &t,
                &[("email", "customer@example.com"), ("lastname", "架空")],
            );
            w.set("companies", OTHER_COMPANY, &t, &[("name", OTHER_NAME)]);
            w.link(("deals", id), ("companies", COMPANY));
            w.link(("deals", id), ("companies", OTHER_COMPANY));
            w.link(("deals", id), ("contacts", CONTACT));
        });
    }

    /// 出ている行を「済み」にする (行が無い・済みにできない決まりなら落とす)
    fn done(&mut self, junction: &str) {
        let tasks = self.flow.snapshot().tasks;
        let rows: Vec<_> = tasks.iter().filter(|t| t.junction == junction).collect();
        if rows.is_empty() || rows.iter().any(|t| !t.can_mark_done) {
            self.errors.push(format!(
                "[{}] {junction} を済みにできない ({} 行)",
                self.name,
                rows.len()
            ));
        }
        for t in rows {
            self.flow.mark_done_at(&t.key, self.now);
        }
    }

    async fn record(&self, deal: &str, kind: &str, sub: &str, value: &str) {
        let who = Who {
            email: "cs1@example.com".into(),
            account_id: "a".into(),
            session_id: "s".into(),
        };
        records::save(&self.audit, deal, kind, sub, value, None, &who)
            .await
            .unwrap_or_else(|_| panic!("{kind} を残せない"));
    }

    /// 記録を、話の中の時刻で入れる ([`records::save`] は実際の今日より先の日を断り、入れた時刻も実際の今になるため)。
    /// 空の値なら取り消し
    async fn record_at(&self, deal: &str, kind: &str, value: &str, now: &str) {
        let k = records::kind(kind).unwrap_or_else(|| panic!("{kind} という記録は無い"));
        let row: [String; 4] = [deal.into(), k.kind.into(), value.into(), utc(now)];
        crate::crm::talk_review::store::blocking(&self.audit, move |t| {
            t.execute(
                "INSERT INTO flow_records (deal_id, kind, sub_id, value, by_email, at) \
                 VALUES (?1, ?2, '', ?3, 'ops@example.com', ?4) \
                 ON CONFLICT(deal_id, kind, sub_id) DO UPDATE SET value = excluded.value, at = excluded.at",
                &[&row[0], &row[1], &row[2], &row[3]],
            )
        })
        .await
        .expect("記録を入れる");
    }

    /// 中の計算から受け取る記録を足す
    fn feed(&mut self, source: RecordSource, start: &str, mut rec: FlowRecord) {
        rec.props
            .insert(source.start_property().into(), start.into());
        self.fed.entry(source).or_default().push(rec);
    }

    /// 納品管理の取引の記録
    fn feed_cs(&mut self, source: RecordSource, start: &str, props: &[(&str, &str)]) {
        let rec = FlowRecord {
            id: NOU_DEAL.into(),
            title: "架空商事".into(),
            pipeline: NOU.into(),
            stage: "52016155".into(),
            props: ([("consultant", "201")].iter().chain(props))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Default::default()
        };
        self.feed(source, start, rec);
    }

    /// 周回を 1 回回して、出ている行の全部を期待と比べる。新しく出た番号は下書きも作る
    async fn step(&mut self, what: &str, now: &str, want: &[Want<'_>]) {
        let now = at(&format!("{now}:00+09:00"));
        self.now = now;
        // 設定を入れ直すと、間隔の長い決まりも読み直す (実時間では 60 秒しか覚えない)
        self.flow
            .set_settings(StoredSettings {
                config: Some(table()),
                confirmed_roles: Some([(role_key(HOLDER, HOLDS), HOLDS.to_string())].into()),
                // 新規営業の人は「第1」ユニット
                unit_members: (OWNERS.iter())
                    .filter(|o| o.2 == "新規営業")
                    .map(|o| super::units::Member {
                        email: format!("{}@example.com", o.1),
                        unit: "第1".into(),
                        teams: vec![o.2.into()],
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            })
            .await;
        // 担当ごとの件数 (J04) は周回のあとにまとめて数え、次の周回で出る
        for i in 0..=1 {
            for source in table().rules.iter().filter_map(|r| r.source) {
                let records = self.fed.get(&source).cloned().unwrap_or_default();
                let read = self.key || !super::hand::takes_marks(Some(source));
                let fed = if read {
                    Ok((records, vec![]))
                } else {
                    Err("鍵がありません".into())
                };
                self.flow.feed(source, fed);
            }
            let t = now + chrono::Duration::minutes(15 * i);
            self.flow
                .run_cycle(&self.client, Some(&self.audit), t, "1234")
                .await;
            self.flow.count_owners(&self.client, t).await;
        }
        let r = self.flow.response(now, |_| true);
        let place = format!("[{}] {what} ({})", self.name, now.format("%Y-%m-%d"));
        // 鍵・シートが無いことは、人の印の分だけを出していると書く
        let no_key = |p: &&String| {
            let notes = [
                "鍵がありません（人が印を入れた分だけを出しています）",
                "鍵がありません（新しく返ってきた申込書の分は、まだ出ていないことがあります）",
            ];
            !self.key && notes.iter().any(|n| p.ends_with(n))
        };
        for p in r.problems.iter().filter(|p| !no_key(p)) {
            self.errors.push(format!("{place}: 読めなかった {p}"));
        }
        if r.unread_rules > 0 {
            self.errors
                .push(format!("{place}: 読めていない決まりがある"));
        }
        let mut got = Vec::new();
        let mut keys = HashSet::new();
        for (mark, t) in
            (r.tasks.iter().map(|t| ("", t))).chain(r.carried.iter().map(|t| ("前:", t)))
        {
            let row = format!(
                "{mark}{} {} {}",
                t.junction,
                t.assignee_email
                    .as_deref()
                    .unwrap_or("なし")
                    .trim_end_matches("@example.com"),
                t.due_on
            );
            if !keys.insert(&t.key) {
                self.errors.push(format!("{place}: 同じ行が 2 つ {row}"));
            }
            if !mark.is_empty() && t.overdue_days > 0 {
                self.errors
                    .push(format!("{place}: 前からの分を期限切れに数えた {row}"));
            }
            if self.watch_calendar || !self.calendar.contains(&t.junction) {
                got.push(row);
            }
        }
        let mut wanted: Vec<String> = want
            .iter()
            .map(|(j, who, due)| format!("{j} {who} {due}"))
            .collect();
        got.sort();
        wanted.sort();
        if got != wanted {
            self.errors
                .push(format!("{place}: 出ている行 {got:?} / 期待 {wanted:?}"));
        }
        for t in r.tasks {
            // 件数だけの行 (応募の残り。D245) には、下書きを付けない
            if t.count.is_some() && !t.has_draft && drafts::has_draft(&t.junction) {
                continue;
            }
            if self.seen.insert(t.junction.clone()) {
                self.drafts(&place, &t, now).await;
            }
        }
    }

    /// 下書きが付くか。付くなら作ってみる (書く・送る所は既定で閉じている)
    async fn drafts(
        &mut self,
        place: &str,
        t: &FlowTask,
        now: chrono::DateTime<chrono::FixedOffset>,
    ) {
        let excused = NO_DRAFT.iter().any(|(j, _)| *j == t.junction);
        if t.has_draft != drafts::has_draft(&t.junction) {
            self.errors
                .push(format!("{place}: {} の下書きの印が部品と違う", t.junction));
        }
        if !t.has_draft {
            if !excused {
                self.errors.push(format!(
                    "{place}: {} に下書きが無く、理由の一覧 (NO_DRAFT) にも無い",
                    t.junction
                ));
            }
            return;
        }
        // 暦の行の下書き (経理のシート・目標の実績など) は、部品の試験で見る
        if self.calendar.contains(&t.junction) {
            return;
        }
        let mut ctx = DraftCtx::for_test(Some(self.client.clone()), Some(self.audit.clone()));
        ctx.now = now;
        if !t.object_id.is_empty() {
            ctx.records = records::of_deal(&self.audit, &t.object_id).await.unwrap();
        }
        let mut none = true;
        for d in drafts::for_junction(&t.junction) {
            match d.build(t, &ctx).await {
                Ok(list) => {
                    if let Err(e) = drafts::build::check(t, &list) {
                        self.errors.push(format!("{place}: {} の形 {e}", d.id()));
                    }
                    none &= list.is_empty();
                    let made = if list.iter().any(has_content) {
                        Ok(())
                    } else {
                        let why: Vec<String> = list
                            .iter()
                            .flat_map(|x| std::iter::once(&x.title).chain(&x.warnings))
                            .cloned()
                            .collect();
                        Err(format!("{place}: {}", why.join(" / ")))
                    };
                    let had = self.made.entry(d.id()).or_insert_with(|| made.clone());
                    if had.is_err() {
                        *had = made;
                    }
                    for x in list {
                        if uses_other_company(&x) {
                            self.errors.push(format!(
                                "{place}: {} が主でない会社の名前を使っている",
                                d.id()
                            ));
                        }
                        let acts = !x.would_write.is_empty() || !x.would_send.is_empty();
                        if acts && x.switch.map(|s| s.mode) != Some(FlowSwitchMode::Off) {
                            self.errors
                                .push(format!("{place}: {} が既定で動く", d.id()));
                        }
                    }
                }
                Err(e) => {
                    none = false;
                    if !DRAFT_ELSEWHERE.iter().any(|(id, _)| *id == d.id()) {
                        self.errors
                            .push(format!("{place}: {} が作れない {}", d.id(), e.0));
                    }
                }
            }
        }
        if none {
            self.errors
                .push(format!("{place}: {} の下書きが 1 つも無い", t.junction));
        }
    }

    /// 終わり: 書き込みは 0 回、偽物の知らない要求も 0 件
    fn end(
        self,
        seen: &mut BTreeSet<String>,
        made: &mut BTreeMap<&'static str, Result<(), String>>,
        errors: &mut Vec<String>,
    ) {
        let w = self.world.lock().unwrap();
        errors.extend(self.errors);
        for x in &w.writes {
            errors.push(format!("[{}] HubSpot への書き込み {x}", self.name));
        }
        for x in w.unknown.iter().collect::<BTreeSet<_>>() {
            errors.push(format!("[{}] 偽の HubSpot が知らない要求 {x}", self.name));
        }
        for x in &w.unlisted {
            errors.push(format!(
                "[{}] 一覧に無い項目を読んでいる: {x} (打ち間違いか、本物にあれば PROPERTIES に足す)",
                self.name
            ));
        }
        for (id, r) in self.made {
            let had = made.entry(id).or_insert_with(|| r.clone());
            if had.is_err() {
                *had = r;
            }
        }
        seen.extend(self.seen);
    }
}

/// 人が使える中身があるか。題名・理由・根拠だけのもの (「作っていません」) は数えない
fn has_content(x: &FlowDraft) -> bool {
    let not_made = ["作っていません", "作れません", "作りません", "出しません"];
    if not_made.iter().any(|w| x.title.contains(w)) {
        return false;
    }
    x.body_text.as_deref().is_some_and(|b| !b.trim().is_empty())
        || x.mail.is_some()
        || !x.files.is_empty()
        || !x.would_write.is_empty()
        || !x.would_send.is_empty()
        || x.fields
            .iter()
            .any(|f| f.current.is_some() || f.proposed.is_some())
}

/// お客様に出る文・書く値・送る中身に、主でない会社の名前が入っているか (照合の結果を見せる欄と注意は見ない)
fn uses_other_company(x: &FlowDraft) -> bool {
    let parts = json!([x.title, x.body_text, x.mail, x.would_write, x.would_send]);
    parts.to_string().contains(OTHER_NAME)
}

/// 決まりの表 (役割を入れたもの)。ユニットごとの役割は 1 つのユニットだけ
fn table() -> FlowConfig {
    let mut cfg = config();
    cfg.roles
        .insert(role_key(UNIT_LEAD, "第1"), "lead@example.com".into());
    let first = "bpo1@example.com";
    (cfg.roles).insert(role_key(FIRST_CONTACT, first), first.into());
    cfg.go_live_date = FlowConfig::default_rules().go_live_date;
    // 件数だけにしてある決まり (D203) も、始めたときに行が出るかを見る
    for r in &mut cfg.rules {
        r.count_only = false;
    }
    cfg
}

/// 日本時間の「2027-04-05T10:00」を HubSpot の時刻 (UTC) に
fn utc(now: &str) -> String {
    at(&format!("{now}:00+09:00"))
        .with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// 話

/// リストの取り込みから架電まで。`owner` は (担当者の ID, メールの頭)
async fn list_to_call(
    c: &mut Chain,
    deal: &str,
    pipeline: &str,
    stage: &str,
    owner: (&str, &str),
    call: &str,
) {
    // 取り込みの時点で、配る人が全部を持っている
    c.deal(
        deal,
        "2027-04-05T09:00",
        pipeline,
        stage,
        &[
            ("hs_object_source_detail_1", "架空リスト"),
            ("hubspot_owner_id", "901"),
            ("hubspot_owner_assigneddate", "2027-03-29T01:00:00Z"),
        ],
    );
    c.with(|w| {
        w.totals.insert("901".into(), 150);
    });
    let hand_out = [("J03", "head", "2027-04-13")];
    c.step("取り込んだ", "2027-04-05T10:00", &hand_out).await;
    let t = "2027-04-06T10:00";
    c.set(
        deal,
        t,
        &[
            ("hubspot_owner_id", owner.0),
            ("hubspot_owner_assigneddate", &utc(t)),
        ],
    );
    let both = FlowRecord {
        title: "FS と BPO の両方に配られた会社 1 社".into(),
        ..Default::default()
    };
    c.feed(RecordSource::DuplicateCompanies, "2027-04-06", both);
    c.step(
        "配ったら、同じ会社がもう一方にもあった",
        t,
        &[("J03c", "head", "2027-04-06")],
    )
    .await;
    c.fed.clear();
    c.step("片方に寄せた", "2027-04-07T10:00", &[]).await;
    c.step(
        "配って 5 営業日、架電が無い",
        "2027-04-13T10:00",
        &[("J04", owner.1, "2027-04-20")],
    )
    .await;
    c.set(deal, "2027-04-14T09:00", &[(call, "2027-04-14")]);
    c.step("架電した", "2027-04-14T10:00", &[]).await;
}

const MEETING: &[(&str, &str)] = &[
    ("scheduled_business_meeting_date", "2027-04-23"),
    ("jikan", "14:00"),
];

/// 商談の日のメモ (録画から作ったものと同じ形)
fn meeting_note(c: &Chain, deal: &str) {
    c.with(|w| {
        let t = utc("2027-04-23T15:30");
        w.set(
            "notes",
            "2001",
            &t,
            &[
                (
                    "hs_note_body",
                    "<p><b>商談日時 2027-04-23 14:00／60分／Zoom主催 架空 fs1／顧客 架空商事</b></p>\
                     <p>決裁者が明確：<b>〇</b>　社長</p><p>予算：<b>×</b>　未確認</p>\
                     <p>出所: Zoom録画 2027-04-23 14:00（uuid abcdef123456…）</p>",
                ),
                ("hs_timestamp", &t),
                ("hs_createdate", &t),
            ],
        );
        w.link(("deals", deal), ("notes", "2001"));
        // 活動が付くと HubSpot が入れる
        w.set("deals", deal, &t, &[("notes_last_updated", &t)]);
    });
}

/// 前半 (BPO): 配る → 架電 → アポ → FS に渡す → 前日 → 商談 → 実施処理 → FS の取引がヨミへ
async fn bpo_front(c: &mut Chain) {
    list_to_call(c, BPO_DEAL, BPO, "1095387442", ("301", "bpo1"), "bpo_20").await;
    let t = "2027-04-15T10:00";
    c.set(BPO_DEAL, t, &[("bpo_26", "301")]);
    c.set(BPO_DEAL, t, MEETING);
    c.stage(BPO_DEAL, t, BPO, "1095457875");
    c.step("BPO がアポを取った", t, &[("J06", "sv", "2027-04-15")])
        .await;
    let t = "2027-04-16T10:00";
    c.set(BPO_DEAL, t, &[("hubspot_owner_id", "101")]);
    c.step("FS に渡した", t, &[("J06b", "fs1", "2027-04-15")])
        .await;
    c.done("J06b");
    c.step("会議と案内を用意した", "2027-04-19T10:00", &[])
        .await;
    let attend = ("J07d", "lead", "2027-04-22");
    let before = [("J07", "fs1", "2027-04-22"), attend];
    c.step("商談の前日", "2027-04-22T10:00", &before).await;
    // 確かめた記録を入れると、当日を待たずに消える (D112)
    c.record(BPO_DEAL, "meeting_confirmed", "", "2027-04-23")
        .await;
    c.step("前日の確認をした", "2027-04-22T15:00", &[attend])
        .await;
    // ユニット長が同席するかを決めた (D223)
    c.done("J07d");
    // 確かめた記録があっても、当日は「今日は商談」に変えて残す (D242)
    c.step(
        "商談の当日",
        "2027-04-23T10:00",
        &[("J07", "fs1", "2027-04-23")],
    )
    .await;
    meeting_note(c, BPO_DEAL);
    // フォロー (J08b) は BPO のアポにも出る (D166)
    c.step(
        "商談の日、メモが付いた",
        "2027-04-23T16:00",
        &[("J08b", "fs1", "2027-04-23")],
    )
    .await;
    c.step(
        "商談の翌営業日、BPO の取引がそのまま",
        "2027-04-26T10:00",
        &[("J09", "fs1", "2027-04-26")],
    )
    .await;
    let t = "2027-04-27T10:00";
    c.stage(BPO_DEAL, t, BPO, "1325086466");
    c.deal(
        FS_DEAL,
        t,
        SHO,
        "52035888",
        &[("hubspot_owner_id", "101"), MEETING[0], MEETING[1]],
    );
    c.with(|w| w.link(("deals", FS_DEAL), ("notes", "2001")));
    c.step("商談実施処理へ移し、FS の取引が D ヨミ", t, &[])
        .await;
    // 同じ取引が動く話は one_deal。ここでは FS の取引を別に作るので、BPO の取引はターゲット外へ移して片付ける
    c.stage(BPO_DEAL, t, "62583420", "155012220");
    // 次の日付が空だと、月に 1 回の見直しの件数 (J04i) に入り続ける
    c.set(BPO_DEAL, t, &[("risuto_saikadennbi", "2030-01-07")]);
}

/// 前半 (新規営業): 配る → 架電 → アポ → 前日 → 商談 → ヨミ
async fn sales_front(c: &mut Chain) {
    list_to_call(
        c,
        FS_DEAL,
        "default",
        "appointmentscheduled",
        ("101", "fs1"),
        "risuto_kadennbi",
    )
    .await;
    let t = "2027-04-15T10:00";
    c.set(FS_DEAL, t, MEETING);
    c.stage(FS_DEAL, t, SHO, "52035886");
    c.step(
        "新規営業がアポを取った",
        t,
        &[("J06c", "fs1", "2027-04-15")],
    )
    .await;
    c.done("J06c");
    let attend = ("J07d", "lead", "2027-04-22");
    let before = [("J07", "fs1", "2027-04-22"), attend];
    c.step("商談の前日", "2027-04-22T10:00", &before).await;
    // 確かめた記録を入れなければ、商談メモが付くまで残る (D121)
    let on_day = [("J07", "fs1", "2027-04-23"), attend];
    c.step("商談の当日", "2027-04-23T10:00", &on_day).await;
    meeting_note(c, FS_DEAL);
    let t = "2027-04-23T16:00";
    c.step(
        "商談メモが付いた",
        t,
        &[("J08b", "fs1", "2027-04-23"), attend],
    )
    .await;
    c.step(
        "商談の翌営業日、結果が無い",
        "2027-04-26T10:00",
        &[("J08", "fs1", "2027-04-26")],
    )
    .await;
    let t = "2027-04-27T10:00";
    c.stage(FS_DEAL, t, SHO, "52035888");
    c.step("D ヨミにした", t, &[]).await;
}

/// 成約まで進め、ワークフローが計上・納品管理の取引を作った所 (5/7)
async fn won(c: &mut Chain) {
    let t = "2027-04-28T10:00";
    c.stage(FS_DEAL, t, SHO, "52035891");
    // 4/29・5/3〜5/5 は休み。4/30 と 5/6 で 2 営業日
    c.step("A ヨミにした", t, &[("J10", "ops", "2027-05-06")])
        .await;
    c.record(FS_DEAL, "order_sent", "", "2027-04-28").await;
    c.step("申込書を送った", "2027-04-28T15:00", &[]).await;
    c.step(
        "送って 2 日、返事が無い",
        "2027-05-06T10:00",
        &[("J10c", "ops", "2027-04-30")],
    )
    .await;
    // CloudSign の鍵は無い。返った日を人が入れると、業務管理部へ渡る (D184)
    let t = "2027-05-06T13:00";
    c.record_at(FS_DEAL, "order_returned", "2027-05-06", t)
        .await;
    let j13 = ("J13", "ops", "2027-05-07");
    c.step("申込書が返った日を入れた", t, &[j13]).await;
    c.record_at(FS_DEAL, "order_returned", "", "2027-05-06T14:00")
        .await;
    c.step(
        "間違いだったので取り消した",
        "2027-05-06T14:00",
        &[("J10c", "ops", "2027-04-30")],
    )
    .await;
    let t = "2027-05-06T15:00";
    c.record_at(FS_DEAL, "order_returned", "2027-05-06", t)
        .await;
    c.step("入れ直した", t, &[j13]).await;
    c.done("J13");
    c.step(
        "業務管理部が申込書を確かめた (D170)",
        "2027-05-06T17:00",
        &[("J13c", "fs1", "2027-05-10")],
    )
    .await;
    // 「済み」を戻せば、元の行だけに戻る
    let tasks = c.flow.snapshot().tasks;
    let row = tasks.iter().find(|t| t.junction == "J13").expect("J13");
    c.flow.unmark_done_local(&row.key);
    c.step(
        "確かめ直すために「済み」を戻した",
        "2027-05-06T17:30",
        &[j13],
    )
    .await;
    c.done("J13");
    // 成約へ移せば「成約へ移す」はすぐ消える
    let t = "2027-05-07T10:00";
    c.stage(FS_DEAL, t, SHO, "52017683");
    c.deal(
        KEI_DEAL,
        t,
        KEI,
        "53282375",
        &[
            ("hubspot_owner_id", "101"),
            ("contract_start_date", "2027-05-17"),
        ],
    );
    c.with(|w| w.link(("deals", FS_DEAL), ("deals", KEI_DEAL)));
    c.deal(
        NOU_DEAL,
        t,
        NOU,
        "52016153",
        &[
            ("hubspot_owner_id", "101"),
            ("contract_start_date", "2027-05-17"),
            ("contract_expiration_date", "2027-11-16"),
        ],
    );
    c.with(|w| w.link(("deals", NOU_DEAL), ("notes", "2001")));
    c.step(
        "成約した",
        t,
        &[
            ("J15", "ops", "2027-05-10"),
            ("J17", "manager", "2027-05-10"),
        ],
    )
    .await;
}

/// 分かれ道: CloudSign の鍵がある。読めた方を正にし、人が入れた日があっても同じ取引に 2 行出さない (D184)
async fn cloudsign_key(c: &mut Chain) {
    c.key = true;
    let t = "2027-05-06T10:00";
    let owner = ("hubspot_owner_id", "101");
    c.deal(FS_DEAL, "2027-04-28T10:00", SHO, "52035891", &[owner]);
    c.record(FS_DEAL, "order_sent", "", "2027-04-28").await;
    let wait = ("J10c", "ops", "2027-04-30");
    c.step("送って 2 日", t, &[wait]).await;
    let signed = |key_suffix: &str, props: &[(&str, &str)]| FlowRecord {
        id: FS_DEAL.into(),
        title: "架空商事".into(),
        pipeline: SHO.into(),
        stage: "52035891".into(),
        key_suffix: key_suffix.into(),
        props: ([("hubspot_owner_id", "101")].iter().chain(props))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..Default::default()
    };
    let at = "2027-05-06T11:00:00+09:00";
    let j13 = ("J13", "ops", "2027-05-07");
    let unsure = signed("", &[(crate::flow::detect::UNSURE, "yes")]);
    c.feed(RecordSource::OrderReturned, at, unsure);
    c.step(
        "同じ会社の申込書が締結されたが、この商談のものか分からない",
        "2027-05-06T13:00",
        &[wait, j13],
    )
    .await;
    // 人が「返った」と入れれば、返事を待つ行は消え、申込書の行は 1 つのまま
    let t = "2027-05-06T14:00";
    c.record_at(FS_DEAL, "order_returned", "2027-05-06", t)
        .await;
    c.step("返った日を入れた", t, &[j13]).await;
    c.fed.clear();
    // この商談の書類だと確かめられたら、返事を待つ行は消える (D127)
    c.feed(RecordSource::OrderReturned, at, signed(":doc:abc123", &[]));
    c.step("この商談の申込書だと読めた", "2027-05-06T15:00", &[j13])
        .await;
    c.done("J13");
    let next = ("J13c", "fs1", "2027-05-10");
    c.step("業務管理部が確かめた", "2027-05-06T17:00", &[next])
        .await;
    // CloudSign を見る 14 日を過ぎても、確かめ直しにならない
    c.fed.clear();
    c.step("読む範囲から外れた", "2027-05-21T10:00", &[next])
        .await;
}

/// 計上 → 引き継ぎ → 初回 MTG → 掲載前の確認 → 掲載 (6/1)
async fn to_listing(c: &mut Chain) {
    let t = "2027-05-10T10:00";
    c.stage(KEI_DEAL, t, KEI, "900001");
    c.step(
        "計上済みにした",
        t,
        &[
            ("J16", "acct", "2027-05-31"),
            ("J17", "manager", "2027-05-10"),
        ],
    )
    .await;
    let t = "2027-05-11T10:00";
    c.stage(KEI_DEAL, t, KEI, "900002");
    c.set(NOU_DEAL, t, &[("consultant", "201")]);
    c.step(
        "MF計上済みにし、CS の担当を決めた",
        t,
        &[("J18", "fs1", "2027-05-12"), ("J17b", "cs1", "2027-05-12")],
    )
    .await;
    c.done("J18");
    c.record(NOU_DEAL, "first_mtg_date", "", "2027-05-21").await;
    c.step("引き継ぎ、初回 MTG の日を決めた", "2027-05-12T10:00", &[])
        .await;
    // 初回 MTG は 5/21 と記録してあるので、契約開始日からは出ない (記録が無い・過ぎた話は late_first_mtg)
    // 予定日の 2 営業日前から準備 (D214)、契約開始の 3 営業日目を過ぎたらマネージャーにも (D215)
    c.step(
        "初回 MTG の 2 営業日前",
        "2027-05-19T10:00",
        &[("J19d", "cs1", "2027-05-20")],
    )
    .await;
    c.done("J19d");
    c.step(
        "契約開始から 3 営業日目を過ぎた",
        "2027-05-20T10:00",
        &[("J19f", "manager", "2027-05-20")],
    )
    .await;
    c.done("J19f");
    // 当日の朝: まとめの行は、初回 MTG の行に 1 行にまとめる (D215・D216)
    c.feed_cs(RecordSource::MtgDone, "2027-05-21", &[]);
    c.step(
        "初回 MTG の当日",
        "2027-05-21T10:00",
        &[("J19b", "cs1", "2027-05-21")],
    )
    .await;
    let t = "2027-05-21T15:00";
    c.stage(NOU_DEAL, t, NOU, "52016154");
    c.with(|w| {
        w.set(
            "0-420",
            LISTING,
            &utc(t),
            &[("kyuujin_status", "掲載前"), ("hs_name", "架空の求人")],
        );
        w.link(("deals", NOU_DEAL), ("0-420", LISTING));
    });
    promises(c, t, vec![promise("2027-05-25")]);
    let listing = ("J20", "cs1", "2027-06-04");
    c.step(
        "初回 MTG をした",
        t,
        &[
            listing,
            ("J20b", "cs1", "2027-05-28"),
            (external::JUNCTION, "cs1", "2027-05-25"),
            ("J20d", "cs1", "2027-05-21"),
        ],
    )
    .await;
    c.done("J20d");
    c.done(external::JUNCTION);
    c.fed.clear();
    c.feed_cs(RecordSource::CustomerHomework, "2027-05-26", &[]);
    c.step(
        "顧客の宿題の期限が過ぎた",
        "2027-05-26T10:00",
        &[
            listing,
            ("J20b", "cs1", "2027-05-28"),
            ("J20f", "cs1", "2027-05-26"),
        ],
    )
    .await;
    c.done("J20f");
    c.fed.clear();
    c.record(NOU_DEAL, "prepublish_ok", LISTING, "2027-05-27")
        .await;
    c.step("掲載前の確認をした", "2027-05-27T10:00", &[listing])
        .await;
    let t = "2027-06-01T10:00";
    c.stage(NOU_DEAL, t, NOU, "52016155");
    let live = [
        ("kyuujin_status", "公開中"),
        ("hs_v2_date_entered_current_stage", &utc(t)),
    ];
    c.with(|w| w.set("0-420", LISTING, &utc(t), &live));
    c.feed_cs(RecordSource::NewLive, "2027-06-01", &[]);
    c.step("掲載した", t, &[("J20e", "cs1", "2027-06-02")])
        .await;
    c.done("J20e");
    c.fed.clear();
    c.step("掲載を知らせた", "2027-06-02T10:00", &[]).await;
}

fn promise(due: &str) -> ExternalPromise {
    ExternalPromise {
        deal_id: NOU_DEAL.into(),
        deal_name: "架空商事".into(),
        text: "求人の写真を差し替える".into(),
        who: ExternalWho::Ours,
        due: Some(due.into()),
        said_on: "2027-05-21".into(),
        from_minutes: true,
        evidence: None,
        event: false,
        due_next_mtg: false,
        old: false,
        mark: "abc123".into(),
        quote: None,
        link: None,
        link_label: String::new(),
        stale: None,
        assignee: Some(("cs1@example.com".into(), "架空 cs1".into())),
        as_of: None,
    }
}

fn promises(c: &Chain, now: &str, list: Vec<ExternalPromise>) {
    let today = at(&format!("{now}:00+09:00"))
        .with_timezone(&jst())
        .date_naive();
    c.flow.set_promises(
        Ok(Some(PromiseRead {
            list,
            stamp: None,
            phone: PhoneRead::Read,
            has_phone: true,
            // 電話の要約は毎日増えているものとする (先の日にして、「いつの分まで」の注意を場面に混ぜない)
            days: crate::handlers::job_copy_live::SourceDays {
                summary: Some(today + chrono::Duration::days(400)),
                minutes: None,
            },
        })),
        today,
    );
}

/// 応募 → 一次対応 → 顧客への報告
async fn applicant(c: &mut Chain) {
    let t = "2027-06-10T11:00";
    c.with(|w| {
        w.set(
            "0-421",
            APPLICANT,
            &utc(t),
            &[("ichijitaiounoumu", "必要"), ("hs_createdate", &utc(t))],
        );
        w.stage("0-421", APPLICANT, &utc(t), APP, "1343099551");
        w.link(("0-421", APPLICANT), ("0-420", LISTING));
    });
    c.step(
        "応募が来た",
        t,
        &[("J21", "bpo1", "2027-06-11"), ("J21", "sv", "2027-06-11")],
    )
    .await;
    let t = "2027-06-11T10:00";
    c.with(|w| w.stage("0-421", APPLICANT, &utc(t), APP, "999"));
    c.feed_cs(RecordSource::ApplicantReports, "2027-06-10", &[]);
    c.step(
        "一次対応が済み、顧客への報告が無い",
        t,
        &[("J21b", "cs1", "2027-06-11")],
    )
    .await;
    c.fed.clear();
    c.step("顧客に報告した", "2027-06-14T10:00", &[]).await;
}

/// 計上の取引に付いた債権 (支払い 1 回分) を作る
fn receivable(c: &Chain, id: &str, booked: &str, now: &str, stage: &str, due: &str) {
    c.deal(
        id,
        now,
        SAI,
        stage,
        &[
            ("dealname", "架空商事 分割①"),
            ("company_name", "架空商事"),
            ("consultant", "201"),
            ("billing_amount", "110000"),
            ("seikyuushobangou", "A-1"),
            ("claim_day_1", "2027-05-31"),
            ("nyuukin_1", due),
        ],
    );
    c.with(|w| w.link(("deals", id), ("deals", booked)));
}

fn titles(c: &Chain, junction: &str) -> Vec<String> {
    (c.flow.snapshot().tasks.into_iter())
        .filter(|t| t.junction == junction)
        .map(|t| t.title)
        .collect()
}

/// 入金: HubSpot の債権管理を正にする (D196・D199)。
/// 着金待ちのまま期日 (6/22) を過ぎたら 3 営業日後に業務管理部へ件数で 1 行、「未入金」に入ったら業務管理部にはすぐ、
/// CS には 3 営業日後から (D206)
async fn payment(c: &mut Chain) {
    receivable(
        c,
        PAY_DEAL,
        KEI_DEAL,
        "2027-06-15T10:00",
        "52019783",
        "2027-06-22",
    );
    c.step("着金待ち (期日の 2 営業日後)", "2027-06-24T10:00", &[])
        .await;
    let ask = [("J16f", "ops", "2027-06-25")];
    c.step("着金待ちのまま 3 営業日", "2027-06-25T10:00", &ask)
        .await;
    c.stage(PAY_DEAL, "2027-06-25T11:00", SAI, "52019784");
    let rows = [("J16e", "cs1", "2027-06-30"), ("J16e", "ops", "2027-06-25")];
    c.step("未入金に入れた", "2027-06-25T12:00", &rows[1..])
        .await;
    c.step("2 営業日後", "2027-06-29T10:00", &rows[1..]).await;
    c.step("CS にも出る日", "2027-06-30T10:00", &rows).await;
    c.set(
        PAY_DEAL,
        "2027-06-30T13:00",
        &[("planned_deposit_date", "2027-07-08")],
    );
    c.record(KEI_DEAL, "payment_check", "", "paid").await;
    c.step("約束日と、食い違う印を入れた", "2027-06-30T14:00", &rows)
        .await;
    for t in titles(c, "J16e") {
        for want in [
            "架空商事（入金の期日 2027/06/22・約束日 07/08 まで待つ）",
            "HubSpot は「未入金」、経理の印は「確かめた」",
        ] {
            if !t.contains(want) {
                c.errors.push(format!("題に「{want}」が無い: {t}"));
            }
        }
        if t.contains("仮") || t.contains("110") {
            c.errors.push(format!("題に「仮」か額がある: {t}"));
        }
    }
    c.stage(PAY_DEAL, "2027-06-30T15:00", SAI, "52019785");
    c.step("着金した", "2027-06-30T16:00", &[]).await;
}

/// 定期 MTG → 90 日前 → 60 日前 → 解約 → 再契約の先
async fn renewal(c: &mut Chain) {
    c.step(
        "定期 MTG の時期",
        "2027-07-06T10:00",
        &[("J22", "cs1", "2027-07-02")],
    )
    .await;
    // 予定日が分かれば、J22 は出さず J22d だけ
    let day = [("mtg_ready_by", "2027-07-06"), ("mtg_on", "2027-07-07")];
    c.feed_cs(RecordSource::NextMtg, "2027-07-05", &day);
    c.step(
        "定期 MTG の予定日が分かった",
        "2027-07-06T15:00",
        &[("J22d", "cs1", "2027-07-06")],
    )
    .await;
    c.fed.clear();
    let t = "2027-07-07T10:00";
    c.stage(NOU_DEAL, t, NOU, "52016156");
    c.step("定期 MTG をした", t, &[]).await;
    let t = "2027-08-10T10:00";
    c.stage(NOU_DEAL, t, NOU, "121846961");
    c.step("次の定期 MTG をした", t, &[]).await;
    c.step(
        "満了の 90 日前",
        "2027-08-18T10:00",
        &[("J23", "cs1", "2027-08-18")],
    )
    .await;
    c.done("J23");
    c.step("継続の材料をそろえた", "2027-08-19T10:00", &[])
        .await;
    let t = "2027-09-13T10:00";
    c.stage(NOU_DEAL, t, NOU, "164378752");
    // 60 日前 (9/17) の 5 営業日前から出す (D233)
    c.step(
        "3 回目の定期 MTG をした",
        t,
        &[("J24", "cs1", "2027-09-17")],
    )
    .await;
    c.step(
        "満了の 60 日前",
        "2027-09-17T10:00",
        &[("J24", "cs1", "2027-09-17")],
    )
    .await;
    let t = "2027-09-21T10:00";
    c.stage(NOU_DEAL, t, NOU, "1216616082");
    c.step("継続のヨミを入れた", t, &[]).await;
    c.step("満了 11 営業日前", "2027-10-29T09:00", &[]).await;
    // D232: 満了の 10 営業日前から「続け方を決める」が出て、満了日を過ぎても出し続ける。期限は満了日 (D180)
    c.step(
        "満了 10 営業日前",
        "2027-11-01T09:00",
        &[("J24b", "cs1", "2027-11-16")],
    )
    .await;
    c.step(
        "満了の翌営業日、ヨミのまま (D111)",
        "2027-11-17T09:00",
        &[("J24b", "cs1", "2027-11-16")],
    )
    .await;
    let t = "2027-11-17T10:00";
    c.stage(NOU_DEAL, t, NOU, "52016159");
    c.step("解約になった", t, &[]).await;
    c.step(
        "解約から 90 日",
        "2028-02-15T10:00",
        &[("J25", "head", "2028-02-22")],
    )
    .await;
    let t = "2028-02-22T10:00";
    c.deal(
        NEXT_DEAL,
        t,
        "default",
        "appointmentscheduled",
        &[
            ("hubspot_owner_id", "102"),
            ("hubspot_owner_assigneddate", &utc(t)),
        ],
    );
    c.step("架電リストに戻した", t, &[]).await;
    // 2/23 は祝日
    c.step("戻して 4 営業日", "2028-02-29T10:00", &[]).await;
    c.step(
        "戻して 5 営業日、架電が無い (最初の工程に戻る)",
        "2028-03-01T10:00",
        &[("J04", "fs2", "2028-03-08")],
    )
    .await;
}

/// 分かれ道: BPO の商談が無かった
async fn not_held(c: &mut Chain) {
    c.deal(
        BPO_DEAL,
        "2027-04-15T10:00",
        BPO,
        "1095457875",
        &[
            ("hubspot_owner_id", "101"),
            ("bpo_26", "301"),
            MEETING[0],
            MEETING[1],
        ],
    );
    c.step(
        "商談の翌営業日",
        "2027-04-26T10:00",
        // 会議と案内 (J06b) は、済みを押さなくても商談の日を過ぎたら消える (D172)
        &[("J09", "fs1", "2027-04-26")],
    )
    .await;
    let t = "2027-04-27T10:00";
    c.stage(BPO_DEAL, t, BPO, "1330563334");
    c.set(BPO_DEAL, t, &[("bpo_13", "2027-04-28")]);
    c.step("商談未実施処理へ移した", t, &[]).await;
    // 4/29 は休み
    c.step(
        "次回架電日を過ぎた (D109)",
        "2027-04-30T10:00",
        &[("J09b", "fs1", "2027-05-07")],
    )
    .await;
    let t = "2027-05-06T10:00";
    c.set(BPO_DEAL, t, &[("bpo_13", "2027-05-20")]);
    c.step("次回架電日を入れ直した", t, &[]).await;
}

/// 分かれ道: 新規営業の商談が流れ、日を決め直した
async fn rescheduled(c: &mut Chain) {
    c.deal(
        FS_DEAL,
        "2027-04-15T10:00",
        SHO,
        "52035886",
        &[("hubspot_owner_id", "101"), MEETING[0], MEETING[1]],
    );
    c.step(
        "アポを取った",
        "2027-04-15T11:00",
        &[("J06c", "fs1", "2027-04-15")],
    )
    .await;
    c.done("J06c");
    let late = [("J08", "fs1", "2027-04-26")];
    c.step("商談の翌営業日", "2027-04-26T10:00", &late).await;
    c.set(
        FS_DEAL,
        "2027-04-27T09:00",
        &[("scheduled_business_meeting_date", "2027-05-06")],
    );
    // 会議と案内は、済みにした後でも新しい日の分をもう一度出す (D171)。
    // 5/3〜5/5 は休みなので、前の営業日は 4/30
    c.step(
        "商談の日を決め直した",
        "2027-04-27T10:00",
        &[("J06c", "fs1", "2027-04-30")],
    )
    .await;
    c.done("J06c");
    c.step(
        "新しい商談の前の営業日",
        "2027-04-30T10:00",
        &[("J07", "fs1", "2027-04-30"), ("J07d", "lead", "2027-04-30")],
    )
    .await;
}

/// 分かれ道: 新規営業の商談がキャンセルになり、取り直した (D168)
async fn called_off(c: &mut Chain) {
    let t = "2027-04-15T10:00";
    c.deal(
        FS_DEAL,
        t,
        SHO,
        "52035886",
        &[("hubspot_owner_id", "101"), MEETING[0], MEETING[1]],
    );
    c.step("アポを取った", t, &[("J06c", "fs1", "2027-04-15")])
        .await;
    c.done("J06c");
    let t = "2027-04-22T10:00";
    c.stage(FS_DEAL, t, SHO, "1422048803");
    c.step("先方都合でキャンセルになった", t, &[]).await;
    // 4/29 は休み
    c.step(
        "次の日が空のまま、次の月曜",
        "2027-04-26T10:00",
        &[("J08d", "fs1", "2027-04-30")],
    )
    .await;
    c.set(
        FS_DEAL,
        "2027-04-26T11:00",
        &[("date_of_next_action", "2027-05-06")],
    );
    c.step("次回アクション日を入れた", "2027-04-26T12:00", &[])
        .await;
    c.step(
        "次回アクション日を過ぎた次の月曜",
        "2027-05-10T10:00",
        &[("J08d", "fs1", "2027-05-13")],
    )
    .await;
    let t = "2027-05-10T14:00";
    c.set(
        FS_DEAL,
        t,
        &[("scheduled_business_meeting_date", "2027-05-20")],
    );
    c.stage(FS_DEAL, t, SHO, "52035886");
    c.step("アポを取り直した", t, &[("J06c", "fs1", "2027-05-10")])
        .await;
}

/// 分かれ道: リクロジエージェントの取引 (D197)。アポ確定 → 商談済｜検討中 → 開拓合意 → 契約締結 → 計上。
/// 前の商談の日が残っていても、済んでいない商談の結果は聞かない。どの工程も架電一覧の表には無いステージ
async fn agent(c: &mut Chain) {
    let t = "2027-04-15T10:00";
    let old = ("scheduled_business_meeting_date", "2027-03-10");
    let owner = ("hubspot_owner_id", "101");
    c.deal(FS_DEAL, t, AGENT, "4766327532", &[owner, old]);
    c.step("開拓ヨミになった", t, &[]).await;
    c.step(
        "開拓ヨミのまま、次の予定が空",
        "2027-05-06T10:00",
        &[("J08e", "fs1", "2027-04-21")],
    )
    .await;
    let t = "2027-05-06T14:00";
    c.stage(FS_DEAL, t, AGENT, "4766327533");
    // 前の商談の日 (3/10) の結果 (J08) は出ない
    c.step(
        "アポ確定、商談日は前のまま",
        t,
        &[("J07c", "fs1", "2027-05-07")],
    )
    .await;
    c.set(FS_DEAL, "2027-05-07T10:00", &[(old.0, "")]);
    c.step(
        "前の日を消した",
        "2027-05-07T11:00",
        &[("J07c", "fs1", "2027-05-07")],
    )
    .await;
    c.set(
        FS_DEAL,
        "2027-05-07T12:00",
        &[(old.0, "2027-05-13"), ("jikan", "14:00")],
    );
    c.step("今回の商談日を入れた", "2027-05-07T13:00", &[])
        .await;
    c.step(
        "商談の前日",
        "2027-05-12T10:00",
        &[("J07", "fs1", "2027-05-12"), ("J07d", "lead", "2027-05-12")],
    )
    .await;
    c.step(
        "商談の翌営業日、アポ確定のまま",
        "2027-05-14T10:00",
        &[("J08", "fs1", "2027-05-14")],
    )
    .await;
    let t = "2027-05-14T14:00";
    c.stage(FS_DEAL, t, AGENT, "4766373572");
    c.step("アポ再調整になった (D203)", t, &[]).await;
    c.step(
        "日を取り直していない翌営業日",
        "2027-05-17T10:00",
        &[("J09b", "fs1", "2027-05-19")],
    )
    .await;
    let t = "2027-05-17T14:00";
    c.stage(FS_DEAL, t, AGENT, "4766373573");
    c.step("商談済｜検討中へ移した", t, &[]).await;
    c.set(FS_DEAL, t, &[("risuto_saikadennbi", "2027-05-20")]);
    c.step(
        "再架電日を過ぎた",
        "2027-05-24T10:00",
        &[("J08e", "fs1", "2027-05-26")],
    )
    .await;
    let t = "2027-05-25T10:00";
    c.stage(FS_DEAL, t, AGENT, "4766327534");
    c.step("開拓合意になった", t, &[]).await;
    c.step(
        "契約書を作るまま、次の予定が空",
        "2027-06-14T10:00",
        &[("J08e", "fs1", "2027-05-31")],
    )
    .await;
    let t = "2027-06-15T10:00";
    c.stage(FS_DEAL, t, AGENT, "4766236380");
    // 成果報酬なので、契約した時点では計上の取引を求めない (J14b は出ない)
    c.step("契約締結", t, &[]).await;
    c.step("契約から 14 日を過ぎた月曜", "2027-07-05T10:00", &[])
        .await;
    // 7/19 は休み
    c.step(
        "契約の後、30 日動きが無い",
        "2027-07-20T10:00",
        &[("J14c", "fs1", "2027-07-23")],
    )
    .await;
    let t = "2027-07-20T14:00";
    c.set(FS_DEAL, t, &[("risuto_saikadennbi", "2027-08-20")]);
    c.deal(KEI_DEAL, t, BAITO, "1078254418", &[owner]);
    c.step(
        "次の予定を入れ、計上の取引ができた",
        t,
        &[("J15", "ops", "2027-07-21")],
    )
    .await;
    let t = "2027-07-21T10:00";
    c.stage(KEI_DEAL, t, BAITO, "1078254419");
    c.step("1 次チェックが済んだ", t, &[]).await;
    // 計上待ちは 24 日 (この月は土曜) から、期限は 30 日 (金曜) (D221)
    let wait = [("J15c", "acct", "2027-07-30")];
    c.step("月の 24 日を過ぎた", "2027-07-26T10:00", &wait)
        .await;
    // 差し戻されたら商談の担当が直し、業務管理部には件数で残る (D220)
    let t = "2027-07-27T10:00";
    c.stage(KEI_DEAL, t, BAITO, "1078254420");
    let back = [("J15d", "fs1", "2027-07-28"), ("J15e", "ops", "2027-07-28")];
    c.step("差し戻された", t, &back).await;
    let t = "2027-07-28T10:00";
    c.stage(KEI_DEAL, t, BAITO, "1078254418");
    c.step(
        "直して 1 次チェックへ戻した",
        t,
        &[("J15", "ops", "2027-07-29")],
    )
    .await;
}

/// 分かれ道: BPO の案件差戻は SV に件数で、計上待ちは経理に (D175)
async fn returned(c: &mut Chain) {
    let owner = ("hubspot_owner_id", "101");
    c.deal(BPO_DEAL, "2027-04-20T10:00", BPO, "1095457877", &[owner]);
    c.step("差し戻された (火曜)", "2027-04-20T10:00", &[]).await;
    c.deal("1006", "2027-04-21T10:00", BPO, "1095457877", &[owner]);
    c.step(
        "次の月曜、2 件で 1 行",
        "2027-04-26T10:00",
        &[("J06d", "sv", "2027-04-30")],
    )
    .await;
    let t = "2027-04-27T10:00";
    for id in [BPO_DEAL, "1006"] {
        c.stage(id, t, BPO, "1325086466");
    }
    c.deal(KEI_DEAL, t, KEI, "53282376", &[owner]);
    // 4/29 は休み
    c.step(
        "差戻が片付き、別の契約が計上待ちになった",
        t,
        &[("J15c", "acct", "2027-04-30")],
    )
    .await;
}

/// 分かれ道: 前に BPO がアポを取った取引を、新規営業が取り直した (アポ獲得者が残っている。D163)。
/// 商談の後は FS次回アクション日だけを入れる (D164)
async fn retaken(c: &mut Chain) {
    c.deal(
        BPO_DEAL,
        "2027-03-10T10:00",
        BPO,
        "1095457875",
        &[
            ("hubspot_owner_id", "101"),
            ("bpo_26", "301"),
            ("scheduled_business_meeting_date", "2027-03-18"),
        ],
    );
    c.stage(BPO_DEAL, "2027-03-19T10:00", BPO, "1330563334");
    let t = "2027-04-15T10:00";
    c.set(BPO_DEAL, t, &[("scheduled_business_meeting_date", "")]);
    c.stage(BPO_DEAL, t, SHO, "52035886");
    // 日が空の間は、会議と案内でなく「商談日を入れる」だけ (D175)
    c.step(
        "新規営業が取り直したが、商談の日が空",
        t,
        &[("J07b", "fs1", "2027-04-16")],
    )
    .await;
    c.set(BPO_DEAL, "2027-04-15T11:00", MEETING);
    c.step(
        "商談の日を入れた",
        "2027-04-15T11:00",
        &[("J06c", "fs1", "2027-04-15")],
    )
    .await;
    c.done("J06c");
    let t = "2027-04-27T10:00";
    c.stage(BPO_DEAL, t, SHO, "52035888");
    c.set(BPO_DEAL, t, &[("date_of_next_action", "2027-05-20")]);
    c.step(
        "D ヨミで 14 日動きが無いが、次回アクション日は先",
        "2027-05-17T10:00",
        &[],
    )
    .await;
    c.step(
        "次回アクション日を過ぎた次の月曜",
        "2027-05-24T10:00",
        &[("J08c", "fs1", "2027-05-26")],
    )
    .await;
}

/// 分かれ道: 失注 → 90 日 → 架電
async fn lost(c: &mut Chain) {
    // 同じ担当のアポ前の取引 (失注の後に作ると「あとから同じ会社の取引ができた」になるので、先に作る)
    c.deal(
        "1009",
        "2027-04-26T09:00",
        "default",
        "qualifiedtobuy",
        &[
            ("hubspot_owner_id", "101"),
            ("risuto_saikadennbi", "2030-01-07"),
        ],
    );
    c.deal(
        FS_DEAL,
        "2027-04-27T10:00",
        "62583420",
        "1422059151",
        &[("hubspot_owner_id", "101"), MEETING[0]],
    );
    c.step("失注した", "2027-04-28T10:00", &[]).await;
    c.step(
        "失注から 90 日",
        "2027-07-26T10:00",
        &[("J11", "fs1", "2027-08-02")],
    )
    .await;
    c.set(
        FS_DEAL,
        "2027-07-27T09:00",
        &[("risuto_kadennbi", "2027-07-27")],
    );
    // 次の日付が無いので、担当の「次にかける日を入れる」に出る (D265)
    c.step(
        "架電したが、次の日付が無い",
        "2027-07-27T10:00",
        &[("J04k", "fs1", "2027-07-28")],
    )
    .await;
    // 同じ担当に「次にかける日を入れる」(J04e) があれば、その行に足して 1 行にする。開くと 2 つに分かれる
    c.with(|w| {
        let key = ("deals".to_string(), "1009".to_string());
        w.objects
            .get_mut(&key)
            .unwrap()
            .remove("risuto_saikadennbi");
    });
    c.step(
        "アポ前にも、次の日付の無い取引がある",
        "2027-07-28T10:00",
        &[("J04e", "fs1", "2027-04-27")],
    )
    .await;
    let snap = c.flow.snapshot();
    let row = snap.tasks.iter().find(|t| t.junction == "J04e");
    let inside = row.and_then(|t| snap.parts.get(&t.key));
    let keys = inside.map(|p| p.iter().map(|p| (p.key.as_str(), p.count)).collect());
    let want = vec![("J04e:owner:101", 1), ("J04k:owner:101", 1)];
    if row.and_then(|t| t.count) != Some(2) || keys != Some(want) {
        c.errors.push(format!("J04e に足されていない: {row:?}"));
    }
    let t = "2027-07-28T11:00";
    c.set(FS_DEAL, t, &[("risuto_saikadennbi", "2027-09-01")]);
    c.set("1009", t, &[("risuto_saikadennbi", "2030-01-07")]);
    c.step("次の日付を入れた", "2027-07-29T10:00", &[]).await;
    // 失注に入って 90 日目以降に架電した取引は J11 で済んでいるので、181 日を過ぎても J11b に数えない。
    // 入れた次の日付が過ぎたままなので、最後の電話から 90 日で失注の一覧に戻る (D271)
    let back = ("J11c", "fs1", "2027-11-01");
    c.step(
        "次の日付が過ぎ、前の電話から 90 日",
        "2027-10-25T11:00",
        &[back],
    )
    .await;
    // 90 日目より前にしか架電していない取引は、J11 の範囲の外なので事業部長に件数で出す (D198)
    c.deal(
        "1008",
        "2027-04-27T10:00",
        "62583420",
        "1422059151",
        &[("risuto_kadennbi", "2027-05-10")],
    );
    c.step(
        "失注から 181 日、90 日目より前にしか架電していない",
        "2027-10-25T12:00",
        &[("J11b", "head", "2027-10-29"), back],
    )
    .await;
    c.set(
        FS_DEAL,
        "2027-10-26T09:00",
        &[
            ("risuto_kadennbi", "2027-10-26"),
            ("risuto_saikadennbi", "2027-12-01"),
        ],
    );
    c.set(
        "1008",
        "2027-10-26T09:00",
        &[("risuto_kadennbi", "2027-10-26")],
    );
    // 担当が空なので、担当の付け直しに入る (D265)
    c.step(
        "また架電したが、担当も次の日付も無い",
        "2027-10-26T10:00",
        &[("J04", "head", "2027-10-27")],
    )
    .await;
}

/// 分かれ道: 工程の途中で担当が退職した。代わりの人に「担当の付け直し」が出て、付け直すと新しい担当の行になる (D193)。
/// 営業 (商談の日がある行は 1 件ずつ。D257)・架電の件数の行 (1 行にまとめる。D248)・CS の 3 つ
async fn owner_left(c: &mut Chain) {
    let t = "2027-04-15T10:00";
    let fs = [("hubspot_owner_id", "101"), MEETING[0], MEETING[1]];
    c.deal(FS_DEAL, t, SHO, "52035886", &fs);
    c.deal(BPO_DEAL, t, "default", "qualifiedtobuy", &fs[..1]);
    c.deal(
        NOU_DEAL,
        t,
        NOU,
        "52016153",
        &[
            ("consultant", "201"),
            ("hubspot_owner_id", "102"),
            ("contract_start_date", "2027-04-16"),
        ],
    );
    c.step(
        "3 人がそれぞれ持っている",
        "2027-04-16T10:00",
        &[
            ("J06c", "fs1", "2027-04-15"),
            ("J04e", "fs1", "2027-04-16"),
            ("J18", "fs2", "2027-04-16"),
            ("J19e", "cs1", "2027-04-16"),
        ],
    )
    .await;
    c.done("J18");
    c.with(|w| w.retired.extend(["101".into(), "201".into()]));
    c.step(
        "営業と CS の担当が退職した",
        "2027-04-19T10:00",
        &[
            ("J06c", "head", "2027-04-15"),
            ("J04", "head", "2027-04-16"),
            ("J19e", "manager", "2027-04-16"),
        ],
    )
    .await;
    // 代わりの人は付け直すだけ。「済み」にして消せない
    for t in &c.flow.snapshot().tasks {
        if ["J06c", "J04", "J19e"].contains(&t.junction.as_str())
            && (t.can_mark_done || !t.junction_label.contains("付け直し"))
        {
            c.errors.push(format!("付け直しの行でない: {}", t.key));
        }
    }
    let t = "2027-04-19T11:00";
    c.set(FS_DEAL, t, &[("hubspot_owner_id", "102")]);
    c.set(BPO_DEAL, t, &[("hubspot_owner_id", "102")]);
    c.set(NOU_DEAL, t, &[("consultant", "202")]);
    c.step(
        "付け直した",
        "2027-04-20T10:00",
        &[
            ("J06c", "fs2", "2027-04-15"),
            ("J04e", "fs2", "2027-04-16"),
            ("J19", "cs2", "2027-04-20"),
        ],
    )
    .await;
    // 新しい担当が済みにすると消える
    c.done("J06c");
    c.step(
        "新しい担当が済みにした",
        "2027-04-20T11:00",
        &[("J04e", "fs2", "2027-04-16"), ("J19", "cs2", "2027-04-20")],
    )
    .await;
}

/// 分かれ道: 再架電日が来た (J04c。D195) と、日程確保のまま次回架電日が空 (J04d。D195・D205)
async fn recall_due(c: &mut Chain) {
    c.deal(
        FS_DEAL,
        "2027-04-05T10:00",
        "default",
        "qualifiedtobuy",
        &[
            ("hubspot_owner_id", "101"),
            ("risuto_kadennbi", "2027-04-05"),
            ("risuto_saikadennbi", "2027-04-12"),
        ],
    );
    c.step("再架電日を入れた", "2027-04-06T10:00", &[]).await;
    c.step(
        "再架電日が来た",
        "2027-04-12T10:00",
        &[("J04c", "fs1", "2027-04-12")],
    )
    .await;
    c.set(
        FS_DEAL,
        "2027-04-12T11:00",
        &[("risuto_kadennbi", "2027-04-12")],
    );
    // 担当ごとの件数は 1 日 1 回、朝 7 時を過ぎてから数え直す
    c.step(
        "電話したが、再架電日が古いまま (D247)",
        "2027-04-13T10:00",
        &[("J04f", "fs1", "2027-04-20")],
    )
    .await;
    c.set(
        FS_DEAL,
        "2027-04-13T10:30",
        &[("risuto_saikadennbi", "2027-05-10")],
    );
    c.deal(
        BPO_DEAL,
        "2027-04-13T11:00",
        BPO,
        "1319310149",
        &[("hubspot_owner_id", "301")],
    );
    c.step(
        "日程確保にした次の日、次回架電日が空",
        "2027-04-14T10:00",
        &[("J04d", "bpo1", "2027-04-14")],
    )
    .await;
    c.set(BPO_DEAL, "2027-04-14T11:00", &[("bpo_13", "2027-04-20")]);
    c.step("次回架電日を入れた次の日", "2027-04-15T10:00", &[])
        .await;
    c.step(
        "再架電日から 30 日を過ぎた",
        "2027-06-10T10:00",
        &[("J04g", "head", "2027-06-17")],
    )
    .await;
}

/// 分かれ道: J04c は架電禁止先の印の取引を数えない。担当が空の取引は、事業部長の「担当の付け直し」の 1 行に入る (D248)
/// (再架電日が空・先の日は数えない。始まりを作成日に差し替えるのは J04 だけ)
async fn recall_excluded(c: &mut Chain) {
    let t = "2027-04-05T10:00";
    let mark = ("forbidden_destination_of_call", "true");
    let came = ("risuto_saikadennbi", "2027-04-05");
    c.deal(
        FS_DEAL,
        t,
        "default",
        "qualifiedtobuy",
        &[("hubspot_owner_id", "101"), came, mark],
    );
    c.deal(BPO_DEAL, t, "default", "qualifiedtobuy", &[]);
    c.deal(
        "1006",
        t,
        "default",
        "qualifiedtobuy",
        &[("risuto_saikadennbi", "2027-05-10")],
    );
    c.step(
        "印の取引と、担当が空で再架電日が空・先の日",
        "2027-04-06T10:00",
        &[("J04", "head", "2027-04-06")],
    )
    .await;
    c.deal(
        "1007",
        "2027-04-06T11:00",
        "default",
        "qualifiedtobuy",
        &[came],
    );
    c.step(
        "担当が空で、再架電日が来た",
        "2027-04-07T10:00",
        &[("J04", "head", "2027-04-06")],
    )
    .await;
    c.set(BPO_DEAL, "2027-04-07T11:00", &[("hubspot_owner_id", "101")]);
    c.step(
        "再架電日が空の取引に、担当が付いた",
        "2027-04-08T10:00",
        &[("J04", "head", "2027-04-08"), ("J04e", "fs1", "2027-04-06")],
    )
    .await;
}

/// 分かれ道: 継続済で次の契約が無いまま 91 日 (J24d。D198)。J24c の範囲を過ぎた分は業務管理部に件数で出す
async fn old_renewal(c: &mut Chain) {
    let start = ("contract_start_date", "2027-05-17");
    c.deal(NOU_DEAL, "2027-11-16T10:00", NOU, "66848546", &[start]);
    c.step(
        "継続済から 3 営業日",
        "2027-11-19T10:00",
        &[("J24c", "ops", "2027-11-22")],
    )
    .await;
    c.step(
        "継続済から 91 日、次の契約が無い",
        "2028-02-15T11:00",
        &[("J24d", "ops", "2028-02-16")],
    )
    .await;
    let next = ("contract_start_date", "2028-03-01");
    c.deal(NEXT_DEAL, "2028-02-15T12:00", SHO, "52035888", &[next]);
    c.step("次の契約の取引ができた", "2028-02-15T13:00", &[])
        .await;
}

/// 分かれ道: 成約の後のキャンセル
async fn cancelled(c: &mut Chain) {
    c.deal(
        FS_DEAL,
        "2027-04-15T10:00",
        SHO,
        "52035888",
        &[("hubspot_owner_id", "101")],
    );
    won(c).await;
    let t = "2027-05-10T10:00";
    c.stage(KEI_DEAL, t, KEI, "53292313");
    // 納品管理の取引がそのままでも、CS の担当決めは消える (D110)
    c.step("キャンセルになった", t, &[("J15b", "acct", "2027-05-17")])
        .await;
    c.stage(NOU_DEAL, "2027-05-11T09:00", NOU, "52016158");
    c.step(
        "納品管理も解約済にした",
        "2027-05-11T10:00",
        &[("J15b", "acct", "2027-05-17")],
    )
    .await;
    // D124: 計上済へ移しても、承認の記録が無ければ残る
    let t = "2027-05-12T10:00";
    c.stage(KEI_DEAL, t, KEI, "53282380");
    c.step("キャンセルを計上した", t, &[("J15b", "acct", "2027-05-19")])
        .await;
    // 承認の日は実際の今日より先を断るので、昔の日にする
    let approval =
        r#"{"approver":"架空部長","approved_on":"2026-12-01","reason":"契約の取り消し"}"#;
    c.record(KEI_DEAL, "cancel_approval", "", approval).await;
    c.step("承認を記録した", "2027-05-13T10:00", &[]).await;
}

/// 分かれ道: お客様からキャンセルの申し出 (D286)。相談が入ると、初回の案内などの行は出ない
async fn cancel_asked(c: &mut Chain) {
    let props = [
        ("consultant", "201"),
        ("hubspot_owner_id", "101"),
        ("contract_start_date", "2027-05-17"),
        ("contract_expiration_date", "2027-11-16"),
    ];
    c.deal(NOU_DEAL, "2027-05-07T10:00", NOU, "52016153", &props);
    let ask =
        r#"{"reason":"架空の理由","refund":true,"amount":50000,"asked_on":"2027-05-07","wish":""}"#;
    c.record_at(NOU_DEAL, "cancel_request", ask, "2027-05-10T09:00")
        .await;
    let (boss, head) = (
        ("J26", "manager", "2027-05-11"),
        ("J26b", "head", "2027-05-11"),
    );
    c.step("キャンセルの相談", "2027-05-10T10:00", &[boss, head])
        .await;
    let ok =
        r#"{"decision":"approve","note":"","asked_on":"2027-05-07","refund":true,"amount":50000}"#;
    c.record_at(NOU_DEAL, "cancel_ok_manager", ok, "2027-05-11T09:00")
        .await;
    c.step("1 人だけ承認した", "2027-05-11T10:00", &[head])
        .await;
    c.record_at(NOU_DEAL, "cancel_ok_head", ok, "2027-05-12T09:00")
        .await;
    let send = ("J26c", "ops", "2027-05-14");
    c.step("2 人とも承認した", "2027-05-12T10:00", &[send])
        .await;
    let t = "2027-05-13T09:00";
    c.record_at(NOU_DEAL, "cancel_doc_sent", "2027-05-13", t)
        .await;
    c.step("合意書を送った", "2027-05-13T10:00", &[]).await;
    let ask = ("J26d", "ops", "2027-05-20");
    c.step("5 営業日たった", "2027-05-20T10:00", &[ask]).await;
    let t = "2027-05-21T09:00";
    c.record_at(NOU_DEAL, "cancel_doc_returned", "2027-05-21", t)
        .await;
    let book = ("J26e", "ops", "2027-05-24");
    c.step("合意書が返った", "2027-05-21T10:00", &[book]).await;
    let t = "2027-05-24T10:00";
    let props = [
        ("dealname", "架空商事 キャンセル計上用"),
        ("hubspot_owner_id", "101"),
        ("contract_start_date", "2027-05-17"),
    ];
    c.deal(KEI_DEAL, t, KEI, "53282375", &props);
    c.step("計上の取引を作った", t, &[("J15", "ops", "2027-05-25")])
        .await;
    let t = "2027-05-25T10:00";
    c.stage(KEI_DEAL, t, KEI, "53282380");
    // 承認は相談で入っているので、J15b では聞かない
    let rows = [
        ("J26f", "acct", "2027-06-24"),
        ("J26g", "cs1", "2027-05-26"),
    ];
    c.step("キャンセルを計上した", t, &rows).await;
    c.stage(NOU_DEAL, "2027-05-26T09:00", NOU, "52016158");
    c.step("納品管理を閉じた", "2027-05-26T10:00", &rows[..1])
        .await;
    let paid = r#"{"on":"2027-06-01","how":"refunded"}"#;
    c.record_at(NOU_DEAL, "cancel_refunded", paid, "2027-06-01T09:00")
        .await;
    c.step("返金した", "2027-06-01T10:00", &[]).await;
}

/// 分かれ道: 満了の前にキャンセルの相談が入り、見送られた。満了の続け方 (J24b) はすぐ戻る (D291)
async fn cancel_declined(c: &mut Chain) {
    let props = [
        ("consultant", "201"),
        ("hubspot_owner_id", "101"),
        ("contract_start_date", "2027-05-17"),
        ("contract_expiration_date", "2027-11-16"),
    ];
    c.deal(NOU_DEAL, "2027-05-07T10:00", NOU, "1216616082", &props);
    let decide = ("J24b", "cs1", "2027-11-16");
    c.step("満了 10 営業日前", "2027-11-01T10:00", &[decide])
        .await;
    let ask =
        r#"{"reason":"架空の理由","refund":false,"amount":null,"asked_on":"2027-11-01","wish":""}"#;
    c.record_at(NOU_DEAL, "cancel_request", ask, "2027-11-02T09:00")
        .await;
    let boss = [("J26", "manager", "2027-11-04")];
    c.step("キャンセルの相談", "2027-11-02T10:00", &boss).await;
    c.step("答えの無いまま満了を過ぎた", "2027-11-17T10:00", &boss)
        .await;
    for t in titles(c, "J26") {
        if !t.contains("契約の満了日 11/16 を過ぎています") {
            c.errors.push(format!("題に満了の日が無い: {t}"));
        }
    }
    let no =
        r#"{"decision":"decline","note":"","asked_on":"2027-11-01","refund":false,"amount":null}"#;
    c.record_at(NOU_DEAL, "cancel_ok_manager", no, "2027-11-17T11:00")
        .await;
    c.step("見送った", "2027-11-17T12:00", &[decide]).await;
}

/// 分かれ道: 初回 MTG の日が決まらず、決めた日も過ぎた
async fn late_first_mtg(c: &mut Chain) {
    c.deal(
        NOU_DEAL,
        "2027-05-07T10:00",
        NOU,
        "52016153",
        &[
            ("consultant", "201"),
            ("hubspot_owner_id", "101"),
            ("contract_start_date", "2027-05-17"),
        ],
    );
    c.step(
        "CS の担当が決まった",
        "2027-05-11T10:00",
        &[("J17b", "cs1", "2027-05-10"), ("J18", "fs1", "2027-05-10")],
    )
    .await;
    c.done("J18");
    // 日を決める行が出たら、案内の行は譲る。2 営業日後からは初回 MTG の行に移る (D215)
    c.step(
        "契約開始日",
        "2027-05-17T10:00",
        &[("J19e", "cs1", "2027-05-17")],
    )
    .await;
    c.step(
        "契約開始から 3 営業日目、日が決まらない",
        "2027-05-19T10:00",
        &[("J19", "cs1", "2027-05-19")],
    )
    .await;
    let late = ("J19f", "manager", "2027-05-20");
    c.step(
        "3 営業日目を過ぎた",
        "2027-05-20T10:00",
        &[("J19", "cs1", "2027-05-19"), late],
    )
    .await;
    c.record(NOU_DEAL, "first_mtg_date", "", "2027-05-24").await;
    c.step(
        "初回 MTG の日を決めた",
        "2027-05-21T10:00",
        &[("J19d", "cs1", "2027-05-21"), late],
    )
    .await;
    c.step(
        "決めた日を過ぎた",
        "2027-05-25T10:00",
        &[("J19b", "cs1", "2027-05-24"), late],
    )
    .await;
}

/// 分かれ道: 入金が無い。シートが無くても、経理が「まだ入っていない」と入れ、期日 (仮: 翌月末) を過ぎたら
/// 業務管理部と CS に 1 行ずつ (J16e、D185)。印の無い分は未入金と決めつけず、暦の行 (J16d) で経理が見る
async fn unpaid(c: &mut Chain) {
    c.deal(
        KEI_DEAL,
        "2027-05-10T10:00",
        KEI,
        "900002",
        &[("hubspot_owner_id", "101"), ("company_name", "架空商事")],
    );
    // CS は、同じ会社の続いている契約の担当
    c.deal(
        NOU_DEAL,
        "2027-06-25T10:00",
        NOU,
        "121846961",
        &[
            ("consultant", "201"),
            ("contract_start_date", "2027-05-17"),
            ("contract_expiration_date", "2027-11-16"),
        ],
    );
    c.step("期日を過ぎても、印が無い", "2027-07-01T10:00", &[])
        .await;
    c.record(KEI_DEAL, "payment_check", "", "not_paid").await;
    c.step("「まだ」と入れたが、期日の当日", "2027-06-30T10:00", &[])
        .await;
    let rows = [("J16e", "cs1", "2027-07-01"), ("J16e", "ops", "2027-07-01")];
    c.step("期日の翌営業日", "2027-07-01T15:00", &rows).await;
    let titles: Vec<String> = (c.flow.snapshot().tasks.into_iter())
        .filter(|t| t.junction == "J16e")
        .map(|t| t.title)
        .collect();
    if !titles.iter().all(|t| t.contains("期日は仮です")) {
        c.errors
            .push(format!("期日が仮だと書いていない {titles:?}"));
    }
    c.record(KEI_DEAL, "payment_check", "", "paid").await;
    c.step("入金を確かめた", "2027-07-02T10:00", &[]).await;
    c.record(KEI_DEAL, "payment_check", "", "not_paid").await;
    c.step("印を直した", "2027-07-02T11:00", &rows).await;
    c.record(KEI_DEAL, "payment_check", "", "").await;
    c.step("印を取り消した", "2027-07-02T12:00", &[]).await;
}

/// 入金の一覧は、休みを直した後の期日が動かし始める日 (1/4) 以降になる 11 月の計上分から並ぶ。
/// 10 月までの分は並べない (D188)
#[tokio::test]
async fn 入金の一覧は11月の計上分から並ぶ() {
    let mut c = Chain::new("入金の一覧").await;
    for (id, day) in [
        ("3001", "2026-10-31T10:00"),
        ("3002", "2026-11-01T10:00"),
        ("3003", "2026-11-30T10:00"),
        ("3004", "2026-12-25T10:00"),
    ] {
        c.deal(id, day, KEI, "900001", &[("company_name", "架空商事")]);
    }
    let mut ctx = DraftCtx::for_test(Some(c.client.clone()), Some(c.audit.clone()));
    ctx.now = at("2027-01-05T10:00:00+09:00");
    c.step("", "2027-01-05T10:00", &[]).await;
    // 下書きは行の中身を使わないので、どの行でもよい
    let task = c.flow.snapshot().tasks.remove(0);
    let d = drafts::for_junction("J16d").next().unwrap();
    let list = d
        .build(&task, &ctx)
        .await
        .unwrap_or_else(|e| panic!("{}", e.0));
    let rows = list[0].payments.as_ref().unwrap();
    let got: Vec<_> = (rows.iter())
        .map(|r| (r.deal_id.as_str(), r.overdue))
        .collect();
    // 11 月分の期日 12/31 は休みで 1/4 と数え、1/5 に期日を過ぎる
    assert_eq!(got, [("3002", true), ("3003", true), ("3004", false)]);
}

async fn draft(c: &Chain, t: &FlowTask, now: &str) -> Vec<FlowDraft> {
    let mut ctx = DraftCtx::for_test(Some(c.client.clone()), Some(c.audit.clone()));
    ctx.now = at(&format!("{now}:00+09:00"));
    if !t.object_id.is_empty() {
        ctx.records = records::of_deal(&c.audit, &t.object_id).await.unwrap();
    }
    let d = drafts::for_junction(&t.junction).next().unwrap();
    (d.build(t, &ctx).await).unwrap_or_else(|e| panic!("{}", e.0))
}

/// 印の一覧は、債権管理に無い請求と、印が債権管理と食い違う請求だけ。止まっている請求は会社と額で並べる (D196・D199)
#[tokio::test]
async fn 入金の一覧は債権管理に無い請求と食い違う請求だけ() {
    let mut c = Chain::new("債権管理と入金の一覧").await;
    for id in ["3001", "3002", "3003", "3004"] {
        c.deal(id, "2027-05-10T10:00", KEI, "900001", &[]);
    }
    let now = "2027-06-01T10:00";
    receivable(&c, "4001", "3001", now, "52019783", "2027-06-30");
    receivable(&c, "4002", "3002", now, "52019785", "2027-06-30");
    receivable(&c, "4003", "3003", now, "52019784", "2027-06-30");
    // 3004 は債権が無い。ほかに、請求の前のまま期日を過ぎたもの・期日が空のもの
    receivable(&c, "4005", "3001", now, "52019780", "2027-06-30");
    receivable(&c, "4006", "3001", now, "52019783", "");
    receivable(&c, "4007", "3001", now, "52019781", "");
    c.record("3002", "payment_check", "", "not_paid").await;
    c.record("3003", "payment_check", "", "paid").await;
    c.watch_calendar = true;
    c.step("", "2027-07-05T10:00", &[]).await;
    let of = |j: &str| {
        let all = c.flow.snapshot().tasks;
        all.into_iter().find(|t| t.junction == j).unwrap()
    };
    let list = draft(&c, &of("J16d"), "2027-07-05T10:00").await;
    let mut rows: Vec<_> = (list[0].payments.as_ref().unwrap().iter())
        .map(|r| (r.deal_id.clone(), r.conflict, r.sheet.clone()))
        .collect();
    rows.sort();
    let said = |s: &str| Some(format!("HubSpot の債権管理は「{s}」"));
    assert_eq!(
        rows,
        [
            ("3002".into(), true, said("着金済み")),
            ("3003".into(), true, said("未入金")),
            ("3004".into(), false, None),
        ]
    );
    let stuck = list
        .iter()
        .find(|d| d.id == "stuck")
        .expect("止まっている請求");
    let body = stuck.body_text.as_ref().unwrap();
    assert!(stuck.title.contains("2 件"), "{}", stuck.title);
    assert!(
        body.contains("架空商事　110,000 円　期日 2027-06-30"),
        "{body}"
    );
    assert!(body.contains("期日 （入っていません）"), "{body}");
    assert!(
        body.contains("入金日が入っていない請求が 1 件あります"),
        "{body}"
    );

    // 請求日が前の月までなのに、請求の前のままの分は、請求書の行に並ぶ
    let list = draft(&c, &of("J16c"), "2027-07-05T10:00").await;
    let send = list.iter().find(|d| d.id == "to-send").unwrap();
    assert!(send.title.contains("2 件"), "{}", send.title);

    // 未入金の下書き: 業務管理部には HubSpot の額と期日、CS には額を出さない。シートが無いので催促の案は出さない
    let rows: Vec<FlowTask> = (c.flow.snapshot().tasks.into_iter())
        .filter(|t| t.junction == "J16e")
        .collect();
    assert_eq!(rows.len(), 2);
    for t in &rows {
        let d = draft(&c, t, "2027-07-05T10:00").await;
        let text = serde_json::to_string(&d).unwrap();
        assert!(
            text.contains("「未入金」のステージ") || text.contains("は「未入金」です"),
            "{text}"
        );
        assert_eq!(
            text.contains("110,000"),
            t.key.ends_with(":to:ops"),
            "{text}"
        );
        assert!(!text.contains("期日は仮"), "{text}");
        assert!(d.iter().all(|d| !d.id.starts_with("remind")), "{text}");
    }

    // 着金待ちの件数の行を開くと、会社・額・期日が並ぶ
    let t = of("J16f");
    assert_eq!(t.count, Some(1));
    let got = super::members::read(
        &c.client,
        &table(),
        &defs(),
        &t.key,
        "1234",
        at("2027-07-05T10:00:00+09:00"),
        c.flow.rule_records("J16f"),
        &[],
    )
    .await
    .unwrap();
    assert_eq!(got.total, 1);
    assert_eq!(got.items[0].id, "4001");
    assert!(
        (got.items[0].title).contains("架空商事　110,000 円　期日 2027-06-30"),
        "{}",
        got.items[0].title
    );
}

/// 経理が「まだ入っていない」と入れた着金待ちは、1 件ずつの行 (J16e) だけに出し、件数の行 (J16f) に重ねない。
/// 回収不能などの債権しか無い請求の印は、印の一覧の先頭に食い違いとして出す
#[tokio::test]
async fn 印のある請求は二重に出さず_消えもしない() {
    let mut c = Chain::new("印と債権").await;
    for id in ["3001", "3002", "3003"] {
        c.deal(id, "2027-05-10T10:00", KEI, "900001", &[]);
        c.record(id, "payment_check", "", "not_paid").await;
    }
    let now = "2027-06-01T10:00";
    receivable(&c, "4001", "3001", now, "52019783", "2027-06-30");
    receivable(&c, "4002", "3002", now, "52035896", "2027-06-30");
    receivable(&c, "4003", "3003", now, "52019780", "2027-08-31");
    c.watch_calendar = true;
    c.step("", "2027-07-05T10:00", &[]).await;
    let all = c.flow.snapshot().tasks;
    let mine: BTreeSet<&str> = (all.iter())
        .filter(|t| t.junction == "J16e")
        .map(|t| t.object_id.as_str())
        .collect();
    assert_eq!(mine, BTreeSet::from(["4001"]));
    assert_eq!(titles(&c, "J16f"), Vec::<String>::new());
    let t = all.iter().find(|t| t.junction == "J16d").unwrap();
    let list = draft(&c, t, "2027-07-05T10:00").await;
    let mut rows: Vec<_> = (list[0].payments.as_ref().unwrap().iter())
        .map(|r| (r.deal_id.as_str(), r.conflict, r.sheet.clone().unwrap()))
        .collect();
    rows.sort();
    let said = |s: &str| format!("HubSpot の債権管理は「{s}」");
    assert_eq!(
        rows,
        [
            ("3002", true, said("回収不能")),
            ("3003", true, said("請求書日付入力"))
        ]
    );
}

/// CS の文は、経理が「まだ入っていない」と入れたときだけ言い切る。計上の取引が 2 つなら「確かめた」を先に見る (D206)
#[tokio::test]
async fn csの文は経理の印があるときだけ言い切る() {
    const UNSETTLED: &str = "まだ未入金とは決まっていません";
    let mut c = Chain::new("CS の文").await;
    for id in ["3001", "3002"] {
        c.deal(id, "2027-05-10T10:00", KEI, "900001", &[]);
    }
    let now = "2027-07-01T10:00";
    receivable(&c, "4001", "3001", now, "52019784", "2027-06-30");
    c.with(|w| w.link(("deals", "4001"), ("deals", "3002")));
    c.step("", "2027-07-06T10:00", &[]).await;
    let row = (c.flow.snapshot().tasks.into_iter())
        .find(|t| t.key.ends_with(":to:cs"))
        .unwrap();
    for (first, second, settled, clash) in [
        ("", "", false, false),
        ("not_paid", "", true, false),
        ("not_paid", "paid", false, true),
        ("paid", "not_paid", false, true),
    ] {
        c.record("3001", "payment_check", "", first).await;
        c.record("3002", "payment_check", "", second).await;
        let text = serde_json::to_string(&draft(&c, &row, "2027-07-06T10:00").await).unwrap();
        assert_eq!(
            !text.contains(UNSETTLED),
            settled,
            "{first}/{second} {text}"
        );
        assert_eq!(
            text.contains("食い違っています"),
            clash,
            "{first}/{second} {text}"
        );
    }
}

/// 読めない間は、前に読めた分を時点つきで出す。一度も読めていなければ、未入金と決めつけず何も出さない
#[tokio::test]
async fn 債権管理を読めないとき未入金と決めつけない() {
    for read_before in [true, false] {
        let mut c = Chain::new("債権管理を読めない").await;
        c.deal(KEI_DEAL, "2027-05-10T10:00", KEI, "900002", &[]);
        receivable(
            &c,
            PAY_DEAL,
            KEI_DEAL,
            "2027-06-25T10:00",
            "52019784",
            "2027-06-24",
        );
        if read_before {
            c.step("", "2027-07-01T10:00", &[]).await;
        }
        c.with(|w| w.receivables_down = true);
        c.step("", "2027-07-01T11:00", &[]).await;
        let n = titles(&c, "J16e").len();
        assert_eq!(n, if read_before { 2 } else { 0 });
        let said = c
            .flow
            .response(at("2027-07-01T11:00:00+09:00"), |_| true)
            .problems;
        let want = if read_before {
            "07/01 10:00に読めた内容で出しています"
        } else {
            "経理のシートと人の印の分だけを出しています"
        };
        assert!(said.iter().any(|p| p.contains(want)), "{said:?}");
    }
}

/// 経理のシートで未入金と分かった請求も、HubSpot が「着金待ち」なら未入金の行にせず、件数の行に添える
#[tokio::test]
async fn シートの未入金は債権管理のステージに合わせる() {
    let mut c = Chain::new("シートと債権管理").await;
    c.key = true;
    c.deal(KEI_DEAL, "2027-05-10T10:00", KEI, "900002", &[]);
    receivable(
        &c,
        PAY_DEAL,
        KEI_DEAL,
        "2027-06-01T10:00",
        "52019783",
        "2027-06-30",
    );
    receivable(
        &c,
        "1007",
        KEI_DEAL,
        "2027-06-30T09:00",
        "52019784",
        "2027-06-30",
    );
    for id in [PAY_DEAL, "1007"] {
        let rec = FlowRecord {
            id: id.into(),
            title: "架空商事".into(),
            key_suffix: ":to:ops".into(),
            ..Default::default()
        };
        c.feed(RecordSource::OverduePayments, "2027-06-30", rec);
    }
    c.step("", "2027-07-05T10:00", &[]).await;
    let mine: Vec<String> = (c.flow.snapshot().tasks.into_iter())
        .filter(|t| t.junction == "J16e")
        .map(|t| t.object_id)
        .collect();
    assert_eq!(mine, ["1007", "1007"]);
    let waiting = c.flow.rule_records("J16f").unwrap();
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0]
        .title
        .contains("経理のシートでも入金が見つからない"));
}

/// 分かれ道: 掲載したが応募が無い・掲載中の求人が 0 件になった
async fn no_applicant(c: &mut Chain) {
    c.deal(
        NOU_DEAL,
        "2027-06-01T10:00",
        NOU,
        "52016155",
        &[
            ("consultant", "201"),
            ("hubspot_owner_id", "101"),
            ("contract_start_date", "2027-05-17"),
            ("contract_expiration_date", "2027-11-16"),
        ],
    );
    c.with(|w| {
        w.set(
            "0-420",
            LISTING,
            &utc("2027-06-01T10:00"),
            &[
                ("kyuujin_status", "公開中"),
                ("hs_v2_date_entered_current_stage", &utc("2027-06-01T10:00")),
                // 媒体の一覧で見えていないと、応募が 0 件と言えず便りの文を作らない
                ("saishuu_csv_kenshutsu_bi", "2027-06-15"),
            ],
        );
        w.link(("deals", NOU_DEAL), ("0-420", LISTING));
    });
    // 6/11 は金曜
    c.feed_cs(RecordSource::QuietWeek, "2027-06-11", &[]);
    c.step(
        "掲載から 2 週間、応募が無い",
        "2027-06-15T10:00",
        &[("J22c", "cs1", "2027-06-14")],
    )
    .await;
    c.fed.clear();
    c.with(|w| {
        w.set(
            "0-420",
            LISTING,
            &utc("2027-06-16T10:00"),
            &[
                ("kyuujin_status", "公開終了"),
                ("hs_v2_date_entered_current_stage", &utc("2027-06-16T10:00")),
            ],
        );
    });
    c.feed_cs(RecordSource::ZeroLive, "2027-06-16", &[]);
    c.step(
        "掲載中の求人が 0 件",
        "2027-06-18T10:00",
        &[("J22b", "cs1", "2027-06-17")],
    )
    .await;
    c.fed.clear();
    c.step(
        "定期 MTG の時期",
        "2027-07-06T10:00",
        &[("J22", "cs1", "2027-07-02")],
    )
    .await;
}

/// 分かれ道: ヨミのまま止まった・成約や継続済の後の取引が作られない
async fn stuck(c: &mut Chain) {
    let owner = ("hubspot_owner_id", "101");
    c.deal(FS_DEAL, "2027-04-27T10:00", SHO, "52035888", &[owner]);
    c.step("D ヨミにした日", "2027-04-27T11:00", &[]).await;
    // 次の予定が空なら次の日から、先の予定を入れるまで毎日残る (D235・D237)
    let row = [("J08c", "fs1", "2027-05-07")];
    c.step("次の日、予定が空", "2027-04-28T10:00", &row).await;
    c.step("D ヨミのまま、次の月曜", "2027-05-17T10:00", &row)
        .await;
    c.stage(FS_DEAL, "2027-05-18T10:00", SHO, "52017683");
    c.step(
        "成約から 1 営業日、計上が無い",
        "2027-05-19T10:00",
        &[("J14b", "ops", "2027-05-19")],
    )
    .await;
    // 「済み」は押せない。前に付いた印があっても、計上の取引ができるまで残る (D190)。見る範囲は 90 日 (D192)
    not_markable(c, "J14b");
    let row = [("J14b", "ops", "2027-05-19")];
    c.step("前に付いた済みの印がある", "2027-05-19T12:00", &row)
        .await;
    c.step("成約から 30 日を過ぎた", "2027-08-10T10:00", &row)
        .await;
    let t = "2027-11-16T10:00";
    c.deal(
        NOU_DEAL,
        t,
        NOU,
        "66848546",
        &[
            owner,
            ("consultant", "201"),
            ("contract_start_date", "2027-05-17"),
        ],
    );
    c.step("継続済にした", "2027-11-18T10:00", &[]).await;
    c.step(
        "継続済から 3 営業日、次が無い (D114)",
        "2027-11-19T10:00",
        &[("J24c", "ops", "2027-11-22")],
    )
    .await;
    c.deal(
        NEXT_DEAL,
        "2027-11-22T09:00",
        NOU,
        "52016153",
        &[owner, ("contract_start_date", "2027-12-01")],
    );
    // 11/23 は休み。次の契約は、CS の担当決めから始まる
    c.step(
        "次の契約の取引を作った",
        "2027-11-22T10:00",
        &[("J17", "manager", "2027-11-24")],
    )
    .await;
}

/// 同じ取引が BPO → 商談 → 納品管理と動く (別の取引に作り直さない)。最初の契約なので、続きの契約の行は出ない
async fn one_deal(c: &mut Chain) {
    let id = BPO_DEAL;
    let t = "2027-04-16T10:00";
    c.deal(
        id,
        t,
        BPO,
        "1095457875",
        &[
            ("hubspot_owner_id", "101"),
            ("bpo_26", "301"),
            MEETING[0],
            MEETING[1],
        ],
    );
    c.step("FS に渡った", t, &[("J06b", "fs1", "2027-04-16")])
        .await;
    c.done("J06b");
    meeting_note(c, id);
    let t = "2027-04-23T16:00";
    c.step(
        "商談メモが付いた",
        t,
        &[
            ("J08b", "fs1", "2027-04-23"),
            ("J07d", "lead", "2027-04-22"),
        ],
    )
    .await;
    let t = "2027-04-26T10:00";
    c.stage(id, t, BPO, "1325086466");
    c.step("商談実施処理へ移した", t, &[]).await;
    c.step(
        "2 営業日、商談のパイプラインへ移し忘れた (D166)",
        "2027-04-28T10:00",
        &[("J09c", "fs1", "2027-04-28")],
    )
    .await;
    c.stage(id, "2027-04-28T11:00", SHO, "52035888");
    c.step("D ヨミへ移した", "2027-04-28T11:00", &[]).await;
    let t = "2027-05-06T10:00";
    c.stage(id, t, SHO, "52035891");
    c.step("A ヨミにした", t, &[("J10", "ops", "2027-05-10")])
        .await;
    let start = ("contract_start_date", "2027-05-17");
    let t = "2027-05-07T10:00";
    c.deal(KEI_DEAL, t, KEI, "900002", &[start]);
    c.with(|w| w.link(("deals", id), ("deals", KEI_DEAL)));
    c.set(id, t, &[start, ("contract_expiration_date", "2027-11-16")]);
    c.stage(id, t, NOU, "52016153");
    c.step("納品管理へ移った", t, &[("J17", "manager", "2027-05-10")])
        .await;
    // 担当が決まるまで 4 営業日。期限は決まった日から数える (D169)
    let t = "2027-05-13T10:00";
    c.set(id, t, &[("consultant", "201")]);
    let next = "2027-05-14";
    c.step(
        "CS の担当が決まった",
        t,
        &[("J17b", "cs1", next), ("J18", "fs1", next)],
    )
    .await;
    // 記録を入れて行を消し、解約の後に同じ取引で 2 回目の契約に進む (D171)
    c.done("J18");
    c.record(id, "order_sent", "", "2027-05-06").await;
    c.record_at(id, "order_returned", "2027-05-06", "2027-05-06T15:00")
        .await;
    c.record(id, "first_mtg_date", "", "2027-05-20").await;
    let t = "2027-05-14T10:00";
    c.step("案内を送り、初回 MTG の日を入れた", t, &[]).await;
    let t = "2027-05-20T15:00";
    c.stage(id, t, NOU, "52016155");
    c.step("運用中に入った", t, &[]).await;
    c.stage(id, "2027-06-10T10:00", NOU, "52016159");
    c.step("解約になった", "2027-06-10T10:00", &[]).await;
    let t = "2027-07-01T10:00";
    c.set(id, t, &[("consultant", "")]);
    c.stage(id, t, SHO, "52035891");
    c.step(
        "2 回目の契約で A ヨミになった。前の契約の「送った」「返った」は数えない",
        t,
        &[("J10", "ops", "2027-07-05")],
    )
    .await;
    c.record(id, "order_sent", "", "2027-07-01").await;
    c.step("2 回目の申込書を送った", "2027-07-01T15:00", &[])
        .await;
    let t = "2027-07-02T09:00";
    c.record_at(id, "order_returned", "2027-07-02", t).await;
    c.step("2 回目の申込書が返った", t, &[("J13", "ops", "2027-07-05")])
        .await;
    let t = "2027-07-02T10:00";
    let start = ("contract_start_date", "2027-07-05");
    c.set(id, t, &[start, ("contract_expiration_date", "2028-01-04")]);
    c.set(id, t, &[("consultant", "201")]);
    c.stage(id, t, NOU, "52016153");
    let next = "2027-07-05";
    c.step(
        "2 回目の契約の担当が決まった。前の契約の予定日は数えない",
        t,
        &[("J17b", "cs1", next), ("J18", "fs1", next)],
    )
    .await;
}

/// 続きの契約: CS が次の契約の取引を A ヨミに担当つきで作るところから始まる (D167)
async fn next_contract(c: &mut Chain) {
    let cs = ("consultant", "201");
    let owner = ("hubspot_owner_id", "201");
    c.deal(
        NOU_DEAL,
        "2027-11-01T10:00",
        NOU,
        "1216616083",
        &[
            owner,
            cs,
            ("contract_start_date", "2027-05-17"),
            ("contract_expiration_date", "2027-11-16"),
        ],
    );
    let t = "2027-11-08T10:00";
    c.deal(
        NEXT_DEAL,
        t,
        SHO,
        "52035891",
        &[
            owner,
            cs,
            ("contract_start_date", "2027-11-17"),
            ("contract_expiration_date", "2028-05-16"),
        ],
    );
    // 前の契約は満了の 10 営業日前を過ぎているので、継続済へ移すまで「続け方を決める」が出る (D174・D180)
    let decide = ("J24b", "cs1", "2027-11-16");
    c.step(
        "次の契約の取引を A ヨミに作った",
        t,
        &[("J10", "ops", "2027-11-10"), decide],
    )
    .await;
    c.record(NEXT_DEAL, "order_sent", "", "2027-11-08").await;
    c.step("申込書を送った", "2027-11-09T10:00", &[decide])
        .await;
    let t = "2027-11-09T15:00";
    c.record_at(NEXT_DEAL, "order_returned", "2027-11-09", t)
        .await;
    c.step("申込書が返った", t, &[decide, ("J13", "ops", "2027-11-10")])
        .await;
    c.done("J13");
    c.step(
        "申込書を確かめた",
        "2027-11-09T17:00",
        &[decide, ("J13c", "cs1", "2027-11-11")],
    )
    .await;
    let t = "2027-11-10T10:00";
    c.deal(
        KEI_DEAL,
        t,
        KEI,
        "900002",
        &[("contract_start_date", "2027-11-17")],
    );
    c.with(|w| w.link(("deals", NEXT_DEAL), ("deals", KEI_DEAL)));
    c.stage(NEXT_DEAL, t, NOU, "52016153");
    c.stage(NOU_DEAL, t, NOU, "66848546");
    let row = [("J19c", "cs1", "2027-11-15")];
    c.step("納品管理へ移り、前の契約は継続済", t, &row).await;
    // 契約開始から 3 営業日たっても、初回 MTG の行は出ない
    c.step("契約が始まった", "2027-11-22T10:00", &row).await;
    c.done("J19c");
    c.step("条件と次の MTG を確かめた", "2027-11-22T15:00", &[])
        .await;
}

/// 申込書の行の続き (D182): ヨミの行き来・遅い確かめ・締結から日がたった後・同じ取引の 2 回目の契約
async fn order_followup(c: &mut Chain) {
    c.key = true;
    let t = "2027-04-01T10:00";
    let owner = [("hubspot_owner_id", "101")];
    c.deal(FS_DEAL, t, SHO, "52035891", &owner);
    c.record(FS_DEAL, "order_sent", "", "2027-04-01").await;
    // B ヨミへ下がり、送ってから 14 日を過ぎて A ヨミに戻った。「申込書を作って送る」には戻らない
    c.stage(FS_DEAL, "2027-04-12T10:00", SHO, "52035890");
    let t = "2027-05-10T10:00";
    c.stage(FS_DEAL, t, SHO, "52035891");
    let wait = [("J10c", "ops", "2027-04-05")];
    c.step("A ヨミに戻った", t, &wait).await;
    // 「済み」は押せない。前の版で付いた印があっても、返るまで出し続ける (D189)
    let tasks = c.flow.snapshot().tasks;
    let row = tasks.iter().find(|t| t.junction == "J10c").expect("J10c");
    if row.can_mark_done {
        c.errors.push("J10c の「済み」が押せる".into());
    }
    done_at(c, "J10c", "2027-05-10T10:30");
    c.step("前に付いた済みの印がある", "2027-05-10T11:00", &wait)
        .await;
    let rec = FlowRecord {
        id: FS_DEAL.into(),
        title: "架空商事".into(),
        pipeline: SHO.into(),
        stage: "52035891".into(),
        key_suffix: ":doc:abc123".into(),
        ..Default::default()
    };
    c.feed(
        RecordSource::OrderReturned,
        "2027-05-12T11:00:00+09:00",
        rec,
    );
    let t = "2027-05-20T10:00";
    c.step("申込書が返ってきた", t, &[("J13", "ops", "2027-05-13")])
        .await;
    // 締結の 6 営業日後に済みにした。期限は済みにした日から数える
    let tasks = c.flow.snapshot().tasks;
    let row = tasks.iter().find(|t| t.junction == "J13").expect("J13");
    c.flow
        .mark_done_at(&row.key, at("2027-05-20T14:00:00+09:00"));
    let wait = [("J13c", "fs1", "2027-05-24")];
    c.step("遅れて確かめた", "2027-05-20T15:00", &wait).await;
    // 締結から 14 日を過ぎ、朝の計算から消えた
    c.fed.clear();
    c.step("計算から消えた後", "2027-05-31T10:00", &wait).await;
    // 成約になり、同じ取引で 2 回目の契約が始まった。前の「送った」と締結は使わない
    c.stage(FS_DEAL, "2027-06-01T10:00", SHO, "52017683");
    let t = "2027-07-01T10:00";
    c.stage(FS_DEAL, t, SHO, "52035891");
    // J14b は、この話で計上の取引を作っていないため
    let want = [("J10", "ops", "2027-07-05"), ("J14b", "ops", "2027-06-02")];
    c.step("2 回目の契約", t, &want).await;
}

/// 初めから公開中で登録された求人: 確かめる → 直す → OK → 転載案 → 入稿 → 公開の記録 → ステージを移す (D318)
#[tokio::test]
async fn 公開中で登録された求人も_確認から公開の記録まで次のやることに出る() {
    use crate::handlers::job_copy_live::{transfer, JobReadService};
    let mut c = Chain::new("公開中の求人の掲載前の確認").await;
    let t = "2027-05-21T15:00";
    let props = [
        ("consultant", "201"),
        ("hubspot_owner_id", "101"),
        ("contract_start_date", "2027-05-17"),
    ];
    c.deal(NOU_DEAL, t, NOU, "52016154", &props);
    let action = |c: &Chain, junction: &str| {
        let tasks = c.flow.snapshot().tasks;
        let t = tasks.into_iter().find(|t| t.junction == junction);
        t.map(|t| (t.action.clone(), t)).unwrap()
    };
    // 求人が無い: 行は消えず、理由が出る
    let check = ("J20b", "cs1", "2027-05-28");
    let rows = [("J20", "cs1", "2027-06-04"), check];
    c.step("初回 MTG をした。求人はまだ無い", t, &rows).await;
    assert!(action(&c, "J20b")
        .0
        .contains("確かめる求人がまだ登録されていません"));
    // 前の契約からの求人と、この契約で登録した求人 (初めから公開中)
    let t = "2027-05-24T10:00";
    c.with(|w| {
        for (id, created) in [(LISTING, t), ("8800002", "2026-10-01T10:00")] {
            w.set(
                "0-420",
                id,
                &utc(t),
                &[
                    ("kyuujin_status", "公開中"),
                    ("hs_name", "架空の求人"),
                    ("hs_createdate", &utc(created)),
                    ("id_hrhakkaa", "2002"),
                    ("hrh_kyuujinhyou_honbun", "案件名：仕分けスタッフ\n仕事内容：荷物を仕分けます\n雇用形態：正社員\n給与形態：月給\n基本給与 最小：250000"),
                ],
            );
            w.link(("deals", NOU_DEAL), ("0-420", id));
        }
        let old = ("hs_createdate", utc("2026-10-01T10:00"));
        w.set(
            "0-420",
            "8800003",
            &utc(t),
            &[
                ("kyuujin_status", "公開中"),
                ("hs_name", "別の名前の求人"),
                ("id_reclogi", "1"),
                ("reclogi_moto_hr_kyuujin_id", "2002"),
                (old.0, &old.1),
            ],
        );
        w.link(("deals", NOU_DEAL), ("0-420", "8800003"));
    });
    c.step("公開中の求人が登録された", t, &[check]).await;
    assert!(!action(&c, "J20b").0.contains("まだ登録されていません"));
    let t = "2027-05-25T10:00";
    c.record(NOU_DEAL, "prepublish_fix", LISTING, "2027-05-25")
        .await;
    c.step("直しが要ると入れた", t, &[check]).await;
    assert!(action(&c, "J20b").0.starts_with("今の求人を直して"));
    c.record(NOU_DEAL, "prepublish_ok", LISTING, "2027-05-26")
        .await;
    let next = ("J20", "cs1", "2027-06-04");
    c.step("直して OK にした", "2027-05-26T10:00", &[next])
        .await;
    let (text, row) = action(&c, "J20");
    assert!(text.contains("ほかの媒体に載せる"), "{text}");

    // OK の口が裏で呼ぶのと同じ処理で、4 媒体の転載案ができる
    let state = crate::handlers::admin::contract_tests::test_state(Some(c.audit.clone()));
    let service = JobReadService::for_test(c.base.clone());
    let made = transfer::prepare_all(&state, &service, LISTING, "cs1@example.com").await;
    assert_eq!(made.len(), 4);
    // リクロジにはもう同じ求人が公開中なので、案を作らない (D321)
    for (medium, r) in &made {
        let want = match *medium {
            "rikurozi" => Err("transfer_already_live"),
            _ => Ok(true),
        };
        assert_eq!(*r, want, "{medium}");
    }
    let status = |now: &'static str| draft(&c, &row, now);
    let title = |list: Vec<FlowDraft>| {
        let d = list.into_iter().find(|d| d.id == "status").unwrap();
        d.title
    };
    let t = "2027-05-26T11:00";
    let fields = status(t).await.into_iter().flat_map(|d| d.fields);
    let shown: Vec<String> = fields.filter_map(|f| f.current).collect();
    assert!(
        shown.iter().any(|x| x.starts_with("もう公開中です: ")),
        "{shown:?}"
    );
    assert!(title(status(t).await).contains("止まっている所: 確認"));
    let run = |sql: &'static str| {
        crate::crm::talk_review::store::blocking(&c.audit, move |db| db.execute(sql, &[]))
    };
    run("UPDATE job_copy_transfer_drafts SET updated_by='cs1@example.com', \
         confirmation='{\"by\":\"cs1@example.com\",\"at\":\"2027-05-26T02:00:00Z\",\"content_hash\":\"h\"}' \
         WHERE medium='airwork'")
        .await
        .unwrap();
    assert!(title(status(t).await).contains("止まっている所: 媒体に入れる"));
    run("INSERT INTO job_copy_transfer_posts VALUES ('p1',(SELECT source_listing_id FROM \
         job_copy_transfer_drafts LIMIT 1),'airwork','posted','public','','','cs1@example.com','2027-05-27T01:00:00Z')")
        .await
        .unwrap();
    let done = title(status("2027-05-27T11:00").await);
    assert!(done.contains("すべて進んでいます"), "{done}");
    let t = "2027-05-28T10:00";
    c.stage(NOU_DEAL, t, NOU, "52016155");
    c.step("求人出稿完了に移した", t, &[]).await;
    let (mut seen, mut made, mut errors) = Default::default();
    c.end(&mut seen, &mut made, &mut errors);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// A ヨミの取引で締結された申込書の記録
fn signed_order(doc: Option<&str>) -> FlowRecord {
    let unsure = (crate::flow::detect::UNSURE.to_string(), "yes".to_string());
    FlowRecord {
        id: FS_DEAL.into(),
        title: "架空商事".into(),
        pipeline: SHO.into(),
        stage: "52035891".into(),
        key_suffix: doc.map(|d| format!(":doc:{d}")).unwrap_or_default(),
        props: doc.is_none().then_some(unsure).into_iter().collect(),
        ..Default::default()
    }
}

/// 出ている行を、決めた時刻に「済み」にして、その番号を返す
fn done_at(c: &Chain, junction: &str, time: &str) -> String {
    let tasks = c.flow.snapshot().tasks;
    let row = (tasks.iter().find(|t| t.junction == junction))
        .unwrap_or_else(|| panic!("{junction} が無い ({time})"));
    c.flow
        .mark_done_at(&row.key, at(&format!("{time}:00+09:00")));
    row.key.clone()
}

/// 「済み」を押せない行に、前の版で付いた印を入れる (押せるなら誤り)
fn not_markable(c: &mut Chain, junction: &str) {
    let tasks = c.flow.snapshot().tasks;
    let row = (tasks.iter().find(|t| t.junction == junction)).expect("行がある");
    if row.can_mark_done {
        c.errors.push(format!("{junction} の「済み」が押せる"));
    }
    c.flow.mark_done_at(&row.key, c.now);
}

/// もう一度出した行の題に、前に済みにしたことが書いてある
fn says_again(c: &mut Chain, junction: &str) {
    let r = c.flow.response(c.now, |t| t.junction == junction);
    let titles: Vec<&str> = r.tasks.iter().map(|t| t.title.as_str()).collect();
    let note = super::detect::REDO_NOTE;
    if titles.is_empty() || !titles.iter().all(|t| t.contains(note)) {
        c.errors
            .push(format!("{junction} の題に出し直しの断りが無い {titles:?}"));
    }
}

/// D191: 「済み」にしても動いていない行は、5 営業日でもう一度出る。動いていれば出ない
#[tokio::test]
async fn 済みにしても動いていなければもう一度出る() {
    let (a, b, c, d) = futures::join!(
        redo_next_contract(),
        redo_renewal(),
        redo_payment(),
        redo_first_notice()
    );
    let errors: Vec<String> = [a, b, c, d].into_iter().flat_map(|c| c.errors).collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// J24c: 次の契約の取引ができるまで、済みのたびに 5 営業日で出る
async fn redo_next_contract() -> Chain {
    let mut c = Chain::new("次の契約の出し直し").await;
    let start = ("contract_start_date", "2027-05-17");
    c.deal(NOU_DEAL, "2027-11-16T10:00", NOU, "66848546", &[start]);
    let row = [("J24c", "ops", "2027-11-22")];
    c.step("継続済から 3 営業日", "2027-11-19T10:00", &row)
        .await;
    c.done("J24c");
    c.step("済みにした", "2027-11-19T11:00", &[]).await;
    // 11/23 は休み。22・24・25・26・29 で 5 営業日
    c.step("4 営業日", "2027-11-26T10:00", &[]).await;
    let row = [("J24c", "ops", "2027-11-29")];
    c.step("5 営業日、まだ無い", "2027-11-29T10:00", &row).await;
    says_again(&mut c, "J24c");
    c.done("J24c");
    // 周回を待たずに消える
    let r = c.flow.response(c.now, |t| t.junction == "J24c");
    let left = r.tasks.len();
    if left != 0 {
        c.errors.push(format!("もう一度済みにしても {left} 行残る"));
    }
    c.step("もう一度済みにした", "2027-12-03T10:00", &[]).await;
    let row = [("J24c", "ops", "2027-12-06")];
    c.step("また 5 営業日", "2027-12-06T10:00", &row).await;
    c.done("J24c");
    let next = ("contract_start_date", "2027-12-10");
    let t = "2027-12-07T10:00";
    let plan = ("date_of_next_action", "2028-01-20");
    c.deal(NEXT_DEAL, t, SHO, "52035888", &[next, plan]);
    c.step("次の契約の取引ができた", "2027-12-14T10:00", &[])
        .await;
    c
}

/// J19c: 済みから 5 営業日と、契約開始日の 3 営業日後の遅い方
async fn redo_renewal() -> Chain {
    let mut c = Chain::new("続きの契約の出し直し").await;
    let cs = ("consultant", "201");
    let t = "2027-11-01T10:00";
    let old = [
        cs,
        ("contract_start_date", "2027-05-17"),
        ("contract_expiration_date", "2027-11-16"),
    ];
    c.deal(NOU_DEAL, t, NOU, "66848546", &old);
    let new = [cs, ("contract_start_date", "2027-11-17")];
    c.deal(NEXT_DEAL, t, NOU, "52016153", &new);
    // 11/3 は休み
    c.step("続きの契約が入った", t, &[("J19c", "cs1", "2027-11-05")])
        .await;
    c.done("J19c");
    c.step(
        "済みから 5 営業日を過ぎたが、契約はまだ始まっていない",
        "2027-11-10T10:00",
        &[],
    )
    .await;
    c.step("契約開始から 2 営業日", "2027-11-19T10:00", &[])
        .await;
    let row = [("J19c", "cs1", "2027-11-22")];
    c.step("契約開始から 3 営業日", "2027-11-22T10:00", &row)
        .await;
    says_again(&mut c, "J19c");
    c.done("J19c");
    // 11/23 は休み。24・25・26・29・30 で 5 営業日
    c.step("4 営業日", "2027-11-29T10:00", &[]).await;
    let row = [("J19c", "cs1", "2027-11-30")];
    c.step("同じステージのまま", "2027-11-30T10:00", &row).await;
    let t = "2027-11-30T15:00";
    c.stage(NEXT_DEAL, t, NOU, "52016155");
    c.step("運用中へ進めた", t, &[]).await;
    c
}

/// J16e: 業務管理部の行だけ出し直す。CS の行は知らせなので出さない
async fn redo_payment() -> Chain {
    let mut c = Chain::new("入金の催促の出し直し").await;
    let company = ("company_name", "架空商事");
    c.deal(KEI_DEAL, "2027-05-10T10:00", KEI, "900002", &[company]);
    c.deal(
        NOU_DEAL,
        "2027-06-25T10:00",
        NOU,
        "121846961",
        &[
            ("consultant", "201"),
            ("contract_start_date", "2027-05-17"),
            ("contract_expiration_date", "2027-11-16"),
        ],
    );
    c.record(KEI_DEAL, "payment_check", "", "not_paid").await;
    let rows = [("J16e", "cs1", "2027-07-01"), ("J16e", "ops", "2027-07-01")];
    c.step("期日の翌営業日", "2027-07-01T10:00", &rows).await;
    c.done("J16e");
    c.step("4 営業日", "2027-07-07T10:00", &[]).await;
    let row = [("J16e", "ops", "2027-07-08")];
    c.step("5 営業日、まだ入っていない", "2027-07-08T10:00", &row)
        .await;
    says_again(&mut c, "J16e");
    c.record(KEI_DEAL, "payment_check", "", "paid").await;
    c.step("入金を確かめた", "2027-07-09T10:00", &[]).await;
    c
}

/// J17b: 初回 MTG の予定日の記録が入るまで。引き継ぎ (J18) は出し直さない
async fn redo_first_notice() -> Chain {
    let mut c = Chain::new("初回の案内の出し直し").await;
    let t = "2027-05-10T10:00";
    let props = [
        ("consultant", "201"),
        ("hubspot_owner_id", "101"),
        ("contract_start_date", "2027-06-30"),
    ];
    c.deal(NOU_DEAL, t, NOU, "52016153", &props);
    let rows = [("J17b", "cs1", "2027-05-11"), ("J18", "fs1", "2027-05-11")];
    c.step("CS の担当が決まった", t, &rows).await;
    c.done("J17b");
    c.done("J18");
    c.step("4 営業日", "2027-05-14T10:00", &[]).await;
    let row = [("J17b", "cs1", "2027-05-17")];
    c.step("5 営業日、日が決まらない", "2027-05-17T10:00", &row)
        .await;
    says_again(&mut c, "J17b");
    c.record(NOU_DEAL, "first_mtg_date", "", "2027-06-30").await;
    c.step("予定日が決まった", "2027-05-18T10:00", &[]).await;
    c
}

/// D236: 成約へ移す・キャンセルの計上は、90 日を過ぎても出し続ける。
/// D192: 続きの契約の条件は、範囲 (90 日) を過ぎて出なくなった分のうち、条件に合うものだけを数えて注意に出す
#[tokio::test]
async fn 範囲を過ぎた成約へ移す_キャンセルは残り_続きの契約は件数が出る() {
    let mut c = Chain::new("範囲の外の件数").await;
    let t = "2027-01-20T10:00";
    let cs = ("consultant", "201");
    let owner = ("hubspot_owner_id", "101");
    // A ヨミ 2 件のうち、申込書を確かめてあるのは 1 件
    c.deal(FS_DEAL, t, SHO, "52035891", &[owner]);
    c.deal("1012", t, SHO, "52035891", &[owner]);
    let signed = at("2027-01-21T10:00:00+09:00");
    let mark = format!("J13:{FS_DEAL}:{}:doc:abc123", signed.timestamp());
    c.flow.mark_done_at(&mark, signed);
    // キャンセル 2 件のうち、計上済の 1 件は承認の記録がある
    c.deal(KEI_DEAL, t, KEI, "53292313", &[owner]);
    c.deal("1018", t, KEI, "53282380", &[owner]);
    let ok = r#"{"approver":"架空部長","approved_on":"2026-12-01","reason":"契約の取り消し"}"#;
    c.record("1018", "cancel_approval", "", ok).await;
    // 運用MTG実施前 2 件のうち、続きの契約は 1 件
    let old = [
        cs,
        ("contract_start_date", "2026-08-17"),
        ("contract_expiration_date", "2027-02-16"),
    ];
    c.deal(NOU_DEAL, t, NOU, "66848546", &old);
    for (id, start) in [(NEXT_DEAL, "2027-02-17"), ("1006", "2027-03-20")] {
        let new = [cs, ("contract_start_date", start)];
        c.deal(id, t, NOU, "52016153", &new);
    }
    c.flow
        .set_settings(StoredSettings {
            config: Some(table()),
            ..Default::default()
        })
        .await;
    // 件数は 1 周に 6 つの決まりまで数える
    let now = at("2027-05-10T10:00:00+09:00");
    for i in 0..8 {
        let now = now + chrono::Duration::minutes(15 * i);
        c.flow
            .run_cycle(&c.client, Some(&c.audit), now, "1234")
            .await;
    }
    let r = c.flow.response(now, |_| true);
    for (junction, label, shown) in [
        ("J13c", "成約へ移す", true),
        ("J15b", "キャンセルの計上と承認の記録", true),
        ("J19c", "続きの契約の条件を確かめる", false),
    ] {
        let line = format!("「{label}」: 90 日より前から止まっている取引が全社で 1 件あります");
        assert_eq!(
            r.problems.iter().any(|p| p.starts_with(&line)),
            !shown,
            "{line}: {:?}",
            r.problems
        );
        let n = r.tasks.iter().filter(|t| t.junction == junction).count();
        assert_eq!(n, usize::from(shown), "{junction}");
    }
}

/// CloudSign の鍵が無く、人が「返った日」を入れて済みにした後、間違えて成約へ移して戻した。
/// 前の返った日は使わず「申込書を作って送る」から出る。その日のうちに同じ日付で入れ直しても、行が消えない (D184)
async fn wrong_close_by_hand(c: &mut Chain) {
    let owner = [("hubspot_owner_id", "101")];
    let day = "2027-05-13";
    c.deal(FS_DEAL, "2027-05-06T10:00", SHO, "52035891", &owner);
    c.record_at(FS_DEAL, "order_sent", "2027-05-06", "2027-05-06T11:00")
        .await;
    c.record_at(FS_DEAL, "order_returned", day, "2027-05-13T10:00")
        .await;
    let j13 = [("J13", "ops", "2027-05-14")];
    c.step("返った日を入れた", "2027-05-13T10:00", &j13).await;
    done_at(c, "J13", "2027-05-13T11:00");
    let j13c = [("J13c", "fs1", "2027-05-17")];
    c.step("確かめた", "2027-05-13T12:00", &j13c).await;
    // 済みにした後で返った日を取り消せば、「成約へ移す」も消える
    c.record_at(FS_DEAL, "order_returned", "", "2027-05-13T12:10")
        .await;
    let wait = [("J10c", "ops", "2027-05-10")];
    c.step("返った日を取り消した", "2027-05-13T12:10", &wait)
        .await;
    c.record_at(FS_DEAL, "order_returned", day, "2027-05-13T12:20")
        .await;
    c.step("取り消しは間違いだった", "2027-05-13T12:20", &j13c)
        .await;
    c.stage(FS_DEAL, "2027-05-13T13:00", SHO, "52017683");
    c.stage(FS_DEAL, "2027-05-13T14:00", SHO, "52035891");
    let j10 = [("J10", "ops", "2027-05-17")];
    c.step("成約から戻した", "2027-05-13T15:00", &j10).await;
    // 同じ日付で入れ直す。前に済みにした行と同じものにならない
    c.record_at(FS_DEAL, "order_returned", day, "2027-05-13T16:00")
        .await;
    c.step("返った日を入れ直した", "2027-05-13T16:00", &j13)
        .await;
    done_at(c, "J13", "2027-05-13T17:00");
    c.step("もう一度確かめた", "2027-05-13T17:30", &j13c).await;
    // 鍵が入って同じ申込書を読めるようになっても、確かめ直しにならない
    c.key = true;
    let signed = "2027-05-13T16:30:00+09:00";
    c.feed(
        RecordSource::OrderReturned,
        signed,
        signed_order(Some("abc123")),
    );
    c.step("CloudSign でも読めた", "2027-05-13T18:00", &j13c)
        .await;
    // J14b は、この話で計上の取引を作っていないため
    let rows = [("J13c", "fs1", "2027-05-17"), ("J14b", "ops", "2027-05-14")];
    c.step("14 日を過ぎても残る", "2027-05-31T10:00", &rows)
        .await;
}

/// 間違えて成約へ移し、A ヨミへ戻した (D182)。前の締結は使わず、すぐ「申込書を作って送る」から出る
async fn wrong_close(c: &mut Chain) {
    c.key = true;
    let owner = [("hubspot_owner_id", "101")];
    c.deal(FS_DEAL, "2027-05-06T10:00", SHO, "52035891", &owner);
    c.record(FS_DEAL, "order_sent", "", "2027-05-06").await;
    let signed = "2027-05-12T11:00:00+09:00";
    c.feed(
        RecordSource::OrderReturned,
        signed,
        signed_order(Some("abc123")),
    );
    let row = [("J13", "ops", "2027-05-13")];
    c.step("申込書が返ってきた", "2027-05-13T10:00", &row).await;
    done_at(c, "J13", "2027-05-13T11:00");
    let row = [("J13c", "fs1", "2027-05-17")];
    c.step("確かめた", "2027-05-13T12:00", &row).await;
    c.stage(FS_DEAL, "2027-05-13T13:00", SHO, "52017683");
    c.stage(FS_DEAL, "2027-05-13T14:00", SHO, "52035891");
    // 計算にはまだ前の締結が残っている
    let row = [("J10", "ops", "2027-05-17")];
    c.step("成約から戻した", "2027-05-13T15:00", &row).await;
    // 送った日を入れ直せば、返事を待つ行に移る。J14b は、この話で計上の取引を作っていないため
    c.record(FS_DEAL, "order_sent", "", "2027-05-14").await;
    let rows = [("J10c", "ops", "2027-05-17"), ("J14b", "ops", "2027-05-14")];
    c.step("送った日を入れ直した", "2027-05-18T10:00", &rows)
        .await;
}

/// 違う申込書で「成約へ移す」を済みにした後に、本物の申込書が返る (D182)
async fn second_order(c: &mut Chain) {
    c.key = true;
    let owner = [("hubspot_owner_id", "101")];
    c.deal(FS_DEAL, "2027-05-06T10:00", SHO, "52035891", &owner);
    c.record(FS_DEAL, "order_sent", "", "2027-05-06").await;
    let signed = "2027-05-12T11:00:00+09:00";
    c.feed(RecordSource::OrderReturned, signed, signed_order(None));
    let wait = ("J10c", "ops", "2027-05-10");
    let rows = [wait, ("J13", "ops", "2027-05-13")];
    c.step("この商談のものか分からない", "2027-05-13T10:00", &rows)
        .await;
    let wrong = done_at(c, "J13", "2027-05-13T11:00");
    let rows = [wait, ("J13c", "fs1", "2027-05-17")];
    c.step("確かめた", "2027-05-13T12:00", &rows).await;
    // 「済み」は押せない。前に付いた印があっても残る (D190)
    not_markable(c, "J13c");
    c.step("前に付いた済みの印がある", "2027-05-13T14:00", &rows)
        .await;
    // 違う契約のものだった。J13 の「済み」を戻せば消える
    c.flow.unmark_done_local(&wrong);
    let rows = [wait, ("J13", "ops", "2027-05-13")];
    c.step("違う契約のものだった", "2027-05-13T15:00", &rows)
        .await;
    // 本物が返った
    c.fed.clear();
    let signed = "2027-05-18T11:00:00+09:00";
    c.feed(
        RecordSource::OrderReturned,
        signed,
        signed_order(Some("def456")),
    );
    let row = [("J13", "ops", "2027-05-19")];
    c.step("本物が返ってきた", "2027-05-19T10:00", &row).await;
    let first = done_at(c, "J13", "2027-05-19T11:00");
    let row = [("J13c", "fs1", "2027-05-21")];
    c.step("本物を確かめた", "2027-05-19T12:00", &row).await;
    c.flow.unmark_done_local(&first);
    let row = [("J13", "ops", "2027-05-19")];
    c.step("済みを戻した", "2027-05-19T14:00", &row).await;
    done_at(c, "J13", "2027-05-19T15:00");
    let row = [("J13c", "fs1", "2027-05-21")];
    c.step("押し直した", "2027-05-19T16:00", &row).await;
}

/// 動かし始める日 (2027-01-04) をまたぐ取引。12/29〜1/3 は休み。
/// 始まりも期限も前のものだけを畳み (D108)、商談がこれからのアポは畳まない (D116)
async fn go_live(c: &mut Chain) {
    c.key = true;
    let owner = ("hubspot_owner_id", "101");
    c.deal(KEI_DEAL, "2026-12-15T10:00", KEI, "53282375", &[owner]);
    c.deal("1013", "2026-12-28T10:00", KEI, "53282375", &[owner]);
    for (id, pipeline, stage, day) in [
        (FS_DEAL, SHO, "52035886", "2027-01-04"),
        ("1012", SHO, "52035886", "2027-01-05"),
        (BPO_DEAL, BPO, "1095457875", "2027-01-06"),
    ] {
        let meeting = [
            owner,
            ("bpo_26", "301"),
            ("scheduled_business_meeting_date", day),
            MEETING[1],
        ];
        c.deal(id, "2026-12-21T10:00", pipeline, stage, &meeting);
    }
    // D120: 新規営業が自分で取ったアポは、商談がこれからでも、前に取ったものは畳む
    for (id, taken, day) in [
        ("1016", "2026-12-21T10:00", "2027-01-12"),
        ("1017", "2027-01-04T09:00", "2027-01-13"),
    ] {
        let meeting = [owner, ("scheduled_business_meeting_date", day), MEETING[1]];
        c.deal(id, taken, SHO, "52035886", &meeting);
    }
    // D124: 前に「キャンセル計上済」へ入ったものは、承認の記録が無くても出さない
    c.deal("1018", "2026-12-28T10:00", KEI, "53282380", &[owner]);
    // 同じ担当に配られた 2 件は、期限が前のものと後のもので行が分かれる
    for (id, day) in [("1014", "2026-12-01"), ("1015", "2026-12-21")] {
        let t = format!("{day}T10:00");
        let assigned = ("hubspot_owner_assigneddate", &*utc(&t));
        c.deal(
            id,
            &t,
            "default",
            "appointmentscheduled",
            &[owner, assigned],
        );
    }
    let both = [
        ("前:J15", "ops", "2026-12-16"),
        ("J15", "ops", "2027-01-04"),
        ("前:J04", "fs1", "2026-12-15"),
        ("J04", "fs1", "2027-01-08"),
        ("J06b", "fs1", "2027-01-04"),
        ("前:J06c", "fs1", "2026-12-21"),
        ("J06c", "fs1", "2027-01-04"),
    ];
    let mut want = both.to_vec();
    want.extend([("J07", "fs1", "2027-01-04"), ("J07", "fs1", "2027-01-04")]);
    // 前の BPO のアポ獲得者が残っている 2 件の会議と案内 (J06c。D163) は、同じ担当に出た J07 の行にまとまる
    // 前に期日を過ぎた入金: 業務管理部の行は畳まず、期限を動かし始める日にする。CS の行は畳む (D126)
    // 12/31 が期日の着金待ちは、休みを直した 1/4 から 3 営業日後の 1/7 に出る
    receivable(
        c,
        PAY_DEAL,
        KEI_DEAL,
        "2026-12-11T10:00",
        "52019784",
        "2026-12-10",
    );
    receivable(
        c,
        "1007",
        KEI_DEAL,
        "2026-12-11T10:00",
        "52019783",
        "2026-12-31",
    );
    want.extend([
        ("J16e", "ops", "2027-01-04"),
        ("前:J16e", "cs1", "2026-12-16"),
        ("J07d", "lead", "2027-01-04"),
    ]);
    c.step("動かし始める日", "2027-01-04T10:00", &want).await;
    // まとまった行の題は、案内を送るまで「まだです」、送ったらその日を書く
    let notes = |c: &Chain| -> Vec<String> {
        (c.flow.response(c.now, |_| true).tasks.iter())
            .filter(|t| t.junction == "J07")
            .map(|t| t.title.rsplit('（').next().unwrap_or("").to_string())
            .collect()
    };
    assert_eq!(notes(c), ["会議と案内の用意もまだです）"; 2]);
    c.with(|w| {
        let mail = [
            ("hs_timestamp", "2027-01-05T02:00:00Z"),
            ("hs_email_direction", "EMAIL"),
            ("hs_email_to_email", "customer@example.net"),
            ("hs_email_text", "https://example.zoom.us/j/1234567890"),
        ];
        w.set("emails", "9901", "2027-01-05T11:00", &mail);
        w.link(("deals", BPO_DEAL), ("emails", "9901"));
    });
    c.stage(PAY_DEAL, "2027-01-05T09:00", SAI, "52019785");
    // BPO のアポの受け取り (J06b) は、同じ担当に出た前日の確認 (J07) の行にまとまる
    let mut want = both.to_vec();
    want.retain(|w| w.0 != "J06b");
    want.extend([
        ("J07", "fs1", "2027-01-05"),
        ("J07d", "lead", "2027-01-05"),
        ("J08", "fs1", "2027-01-05"),
        ("J08", "fs1", "2027-01-06"),
    ]);
    // 1/6 は商談の当日 (D242)
    for w in want.iter_mut().filter(|w| w.0 == "J07") {
        w.2 = "2027-01-06";
    }
    c.step("2 日後", "2027-01-06T10:00", &want).await;
    assert_eq!(notes(c), ["案内らしいメールを 1/5 に送っています）"]);
    want.retain(|w| !["J07", "J07d"].contains(&w.0));
    want.push(("J07d", "lead", "2027-01-08"));
    want.extend([("J09", "fs1", "2027-01-07"), ("J16f", "ops", "2027-01-07")]);
    c.step("着金の確かめが出る日", "2027-01-07T10:00", &want)
        .await;
}

/// 暦の行。取引が無くても出る。月初の行は、済みにするまで残り、済みにすると翌月まで出ない
async fn calendar_rows(c: &mut Chain) {
    c.watch_calendar = true;
    let march = [
        ("J01b", "admin", "2027-03-31"),
        ("J16b", "acct", "2027-03-31"),
        ("J16c", "acct", "2027-04-05"),
        ("J16d", "acct", "2027-03-29"),
    ];
    let mut want = march.to_vec();
    want.extend([
        ("J01", "admin", "2027-04-01"),
        ("J01c", "lead", "2027-04-01"),
        ("J05b", "lead", "2027-03-26"),
    ]);
    c.step("月初", "2027-04-01T10:00", &want).await;
    c.done("J01");
    let mut want = march.to_vec();
    want.push(("J01c", "lead", "2027-04-01"));
    want.push(("J05b", "lead", "2027-04-02"));
    c.step("月初の翌日 (金曜)", "2027-04-02T10:00", &want).await;
    // 5/1 は土曜、3〜5 は休み
    c.step(
        "翌月の月初",
        "2027-05-06T10:00",
        &[
            ("J01", "admin", "2027-05-06"),
            ("J01b", "admin", "2027-04-30"),
            ("J01c", "lead", "2027-05-06"),
            ("J05b", "lead", "2027-04-30"),
            ("J16b", "acct", "2027-04-30"),
            ("J16c", "acct", "2027-05-10"),
            ("J16d", "acct", "2027-05-06"),
        ],
    )
    .await;
}

/// 分かれ道: 止めている先 (D237)・旧ステージ (D244)・前から残っている分 (D236)・申込書の返事の添え書き (D222)
async fn parked(c: &mut Chain) {
    let t = "2027-03-10T10:00";
    let owner = ("hubspot_owner_id", "101");
    c.deal(
        BPO_DEAL,
        t,
        BPO,
        "1095387444",
        &[("hubspot_owner_id", "301")],
    );
    c.deal(FS_DEAL, t, "default", "closedwon", &[owner]);
    // ターゲット外は、次の日付が過ぎていても見直しに入る。アポ前のブロックで過ぎたものは「再架電日が来た」(D260)
    let past = ("risuto_saikadennbi", "2027-03-15");
    c.deal("1012", t, "default", "1404735259", &[owner, past]);
    // 本社一括管理 (D262)・BPO の不通 (D261)
    c.deal("1018", t, "default", "973220404", &[owner]);
    c.deal("1007", t, BPO, "1095387443", &[("hubspot_owner_id", "301")]);
    let review = [
        ("J04h", "sv", "2027-04-08"),
        ("J04i", "head", "2027-04-08"),
        ("J04j", "sv", "2027-04-08"),
    ];
    c.step("月の第 1 営業日", "2027-04-01T10:00", &review).await;
    let rows = c.flow.snapshot().tasks;
    let n = |j: &str| rows.iter().find(|t| t.junction == j).and_then(|t| t.count);
    assert_eq!(
        (n("J04h"), n("J04i"), n("J04j")),
        (Some(1), Some(3), Some(1))
    );
    c.done("J04h");
    c.done("J04j");
    c.done("J04i");
    c.step("見直した", "2027-04-02T10:00", &[]).await;
    c.step("月末まで出ない", "2027-04-30T10:00", &[]).await;
    for id in [BPO_DEAL, "1007"] {
        c.set(id, "2027-04-30T11:00", &[("bpo_13", "2030-01-07")]);
    }
    // 5/1〜5/5 は休み。BPO は次の日付を入れたので数えない
    c.step("次の月の休みの間", "2027-05-04T10:00", &[]).await;
    c.step(
        "次の月の第 1 営業日",
        "2027-05-06T10:00",
        &[("J04i", "head", "2027-05-13")],
    )
    .await;
    c.done("J04i");
    // 旧ステージに残っている取引は、止めている先で日付が過ぎたままのものも、担当ごとに 1 行 (D244)
    let t = "2027-05-06T11:00";
    c.deal("1006", t, AGENT, "1025314206", &[owner]);
    c.deal("1020", t, AGENT, "1025346955", &[owner, past]);
    let old_stage = ("J08f", "fs1", "2027-05-13");
    c.step(
        "旧ステージのアポ確定に残っている",
        "2027-05-07T10:00",
        &[old_stage],
    )
    .await;
    let rows = c.flow.snapshot().tasks;
    let old = rows.iter().find(|t| t.junction == "J08f").unwrap();
    assert_eq!(old.count, Some(2));
    // 応募は 7 日を過ぎたら、一次対応の担当には分けず、SV に件数の 1 行で残る (期限は付かない)
    c.with(|w| {
        let t = utc("2027-05-07T11:00");
        let need = [("ichijitaiounoumu", "必要"), ("hs_createdate", t.as_str())];
        w.set("0-421", "9001", &t, &need);
        w.stage("0-421", "9001", &t, APP, "1343099551");
    });
    c.step(
        "応募が来た",
        "2027-05-10T10:00",
        &[
            old_stage,
            ("J21", "bpo1", "2027-05-10"),
            ("J21", "sv", "2027-05-10"),
        ],
    )
    .await;
    c.step(
        "応募から 7 日を過ぎた",
        "2027-05-17T10:00",
        &[old_stage, ("J21", "sv", "")],
    )
    .await;
    // 申込書の返事が無い取引を、その人の「止まっている商談」の行に件数と名前で添える
    let t = "2027-05-17T11:00";
    c.stage("1006", t, AGENT, "4766236380");
    c.stage("1020", t, AGENT, "4766236380");
    c.stage("1007", t, SHO, "52035888");
    c.set("1007", t, &[owner, ("bpo_13", "")]);
    c.stage(FS_DEAL, t, SHO, "52035891");
    c.record(FS_DEAL, "order_sent", "", "2027-05-17").await;
    c.step(
        "申込書を送って 2 日、ほかに止まっている商談がある",
        "2027-05-19T10:00",
        &[
            ("J08c", "fs1", "2027-05-21"),
            ("J10c", "ops", "2027-05-19"),
            ("J21", "sv", ""),
        ],
    )
    .await;
    let rows = c.flow.snapshot().tasks;
    let stuck = rows.iter().find(|t| t.junction == "J08c").unwrap();
    let wait = rows.iter().find(|t| t.junction == "J10c").unwrap();
    assert!(
        stuck.action.contains(&format!("「{}」", wait.title)),
        "{}",
        stuck.action
    );
}

/// 26 本の話を 1 つの枠で同時に進めるので、既定の 2MB のスタックでは足りない。広いスタックで動かす
#[test]
fn 取引1件がリストから再契約まで次の人のやることに出る() {
    let run = || {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(all_stories())
    };
    let wide = std::thread::Builder::new().stack_size(16 << 20);
    if let Err(e) = wide.spawn(run).unwrap().join() {
        std::panic::resume_unwind(e);
    }
}

async fn all_stories() {
    let mut seen = BTreeSet::new();
    let mut made = BTreeMap::new();
    let mut errors = Vec::new();

    // 話どうしは別の偽物・別の監査 DB なので、同時に進める
    let main = |bpo: bool| async move {
        let mut c = Chain::new(if bpo {
            "BPO のアポ"
        } else {
            "新規営業のアポ"
        })
        .await;
        if bpo {
            bpo_front(&mut c).await;
        } else {
            sales_front(&mut c).await;
        }
        won(&mut c).await;
        to_listing(&mut c).await;
        applicant(&mut c).await;
        payment(&mut c).await;
        renewal(&mut c).await;
        c
    };
    macro_rules! branch {
        ($name:literal, $f:ident) => {
            // 話が多いので、スタックに置かずに別に取る
            Box::pin(async {
                let mut c = Chain::new($name).await;
                $f(&mut c).await;
                c
            })
        };
    }
    let (
        a,
        b,
        c,
        d,
        e,
        f,
        g,
        h,
        i,
        j,
        k,
        l,
        m,
        n,
        o,
        p,
        q,
        r,
        s,
        t,
        u,
        v,
        w,
        x,
        y,
        z,
        aa,
        ab,
        ac,
        ad,
    ) = futures::join!(
        Box::pin(main(true)),
        Box::pin(main(false)),
        branch!("未実施", not_held),
        branch!("日を決め直す", rescheduled),
        branch!("失注", lost),
        branch!("BPO のアポを取り直す", retaken),
        branch!("商談のキャンセル", called_off),
        branch!("差戻と計上待ち", returned),
        branch!("キャンセル", cancelled),
        branch!("初回 MTG が遅れる", late_first_mtg),
        branch!("未入金", unpaid),
        branch!("応募なし・掲載 0 件", no_applicant),
        branch!("止まった取引", stuck),
        branch!("動かし始める日", go_live),
        branch!("暦", calendar_rows),
        branch!("同じ取引が動く", one_deal),
        branch!("続きの契約", next_contract),
        branch!("申込書の続き", order_followup),
        branch!("成約から戻す", wrong_close),
        branch!("申込書が 2 通", second_order),
        branch!("CloudSign の鍵がある", cloudsign_key),
        branch!("返った日を入れて成約から戻す", wrong_close_by_hand),
        branch!("リクロジエージェント", agent),
        branch!("再架電日と次回架電日", recall_due),
        branch!("古い継続済", old_renewal),
        branch!("再架電日の数えない取引", recall_excluded),
        branch!("止めている先と前からの分", parked),
        branch!("担当が退職した", owner_left),
        branch!("キャンセルの相談", cancel_asked),
        branch!("キャンセルの見送り", cancel_declined),
    );
    for c in [
        a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p, q, r, s, t, u, v, w, x, y, z, aa, ab, ac,
        ad,
    ] {
        c.end(&mut seen, &mut made, &mut errors);
    }

    // 番号の抜け: つなぎ目 J01〜J27・決まりの表・部品が出す番号の全部が、話を通ったか、理由の一覧にある
    let table: BTreeSet<String> = FlowConfig::default_rules()
        .rules
        .into_iter()
        .map(|r| r.id)
        .collect();
    let mut all: BTreeSet<String> = (1..=27).map(|n| format!("J{n:02}")).collect();
    all.extend(table.iter().cloned());
    all.extend(
        drafts::all()
            .iter()
            .filter(|d| d.id() != "sample")
            .flat_map(|d| d.junctions())
            .map(|j| j.to_string()),
    );
    all.insert(external::JUNCTION.into());
    let listed = |l: &[(&str, &str)], j: &str| l.iter().any(|(x, _)| *x == j);
    for j in &all {
        if seen.contains(j) {
            if listed(NO_ROW, j) {
                errors.push(format!("{j} は行が出たのに、行を出さない理由の一覧にある"));
            }
            continue;
        }
        if table.contains(j) {
            errors.push(format!(
                "{j} は決まりの表にあるのに、通しの話に出てこない。工程を足す"
            ));
        } else if !listed(NO_ROW, j) && !PENDING.iter().any(|(x, ..)| *x == j) {
            errors.push(format!(
                "{j} は通しの話に無く、理由の一覧 (NO_ROW・PENDING) にも無い"
            ));
        }
    }
    // 古くなった理由
    for (j, id, _) in PENDING.iter().filter(|(_, id, _)| table.contains(*id)) {
        errors.push(format!(
            "{id} が決まりの表に入った。PENDING から {j} を消す"
        ));
    }
    for (j, _) in NO_DRAFT.iter().filter(|(j, _)| drafts::has_draft(j)) {
        errors.push(format!("{j} には部品がある。NO_DRAFT から消す"));
    }
    for (id, r) in &made {
        match r {
            Err(why) if !listed(REASON_ONLY, id) => {
                errors.push(format!("{id} は中身のある下書きが一度も出ない。{why}"));
            }
            Ok(()) if listed(REASON_ONLY, id) => {
                errors.push(format!("{id} の中身が出た。REASON_ONLY から消す"));
            }
            _ => {}
        }
    }
    for (id, _) in DRAFT_ELSEWHERE {
        if !drafts::all().iter().any(|d| d.id() == *id) {
            errors.push(format!("{id} という部品は無い。DRAFT_ELSEWHERE から消す"));
        }
    }
    assert!(
        errors.is_empty(),
        "{} 件\n{}",
        errors.len(),
        errors.join("\n")
    );
}

/// ほかの行に譲って消えたとき (`yield_to`)、残る行に付けない下書きと理由 (消える行, 残る行, 部品, 理由)
const NOT_KEPT: &[(&str, &[&str], &[&str], &str)] = &[
    (
        "J06b",
        &["J07b"],
        &["apo_handover", "apo_quality"],
        "商談の日が空なので、会議も案内もまだ作れない。日を入れると元の行が出る",
    ),
    (
        "J06c",
        &["J07b"],
        &["apo_handover", "apo_quality"],
        "商談の日が空なので、会議も案内もまだ作れない。日を入れると元の行が出る",
    ),
    (
        "J07",
        &["J08b"],
        &[
            "apo_handover",
            "apo_quality",
            "premeeting",
            "meeting_prep",
            "meeting_confirm",
        ],
        "残るのは商談が済んだ後の行。商談の前の準備はもう使わない",
    ),
    (
        "J08",
        &["J07c"],
        &["meeting_followup"],
        "今回の商談の日がまだ分からないので、商談の後の文は作れない",
    ),
    (
        "J19d",
        &["J19b"],
        &["cs_assigned"],
        "残るのは初回 MTG の当日の行。候補日はもう使わない",
    ),
    (
        "J22",
        &["J24", "J24b"],
        &["regular_report"],
        "続け方を決める行には、応募・費用・前回の議事の入った継続の提案が付く",
    ),
    (
        "J22",
        &["J19e", "J19", "J19b", "J20", "J20b"],
        &["regular_report"],
        "初回 MTG か掲載の前なので、報告する成果がまだ無い",
    ),
    (
        "J22d",
        &["J19e", "J19", "J19b", "J19d"],
        &["regular_report"],
        "初回 MTG の前なので、報告する成果がまだ無い",
    ),
];

/// 譲った先の行だけを見る人にも、消えた行の下書きが残る。
/// まとめる行 (`fold_into`・`fold_carried_into`) は、開いたときに消えた行の部品も並ぶので見なくてよい
#[test]
fn 譲って消える行の下書きは_残る行にも付いている() {
    let mut lost = BTreeSet::new();
    for rule in FlowConfig::default_rules().rules {
        for to in &rule.yield_to {
            let kept: Vec<&str> = drafts::for_junction(to).map(|d| d.id()).collect();
            for d in drafts::for_junction(&rule.id).filter(|d| !kept.contains(&d.id())) {
                lost.insert((rule.id.clone(), to.clone(), d.id().to_string()));
            }
        }
    }
    let excused: BTreeSet<_> = (NOT_KEPT.iter())
        .flat_map(|(from, to, ids, _)| {
            to.iter().flat_map(move |t| {
                ids.iter()
                    .map(move |d| (from.to_string(), t.to_string(), d.to_string()))
            })
        })
        .collect();
    let missing: Vec<_> = lost.difference(&excused).collect();
    let old: Vec<_> = excused.difference(&lost).collect();
    assert!(
        missing.is_empty(),
        "残る行に下書きが付いていない {missing:?}"
    );
    assert!(old.is_empty(), "NOT_KEPT から消す {old:?}");
}

/// 初回 MTG の日を決める行・準備の行・初回 MTG の行で、候補日の文・日時の欄・会議のボタンが使える
#[test]
fn 初回mtgの日を決める行には候補日と会議の下書きが付く() {
    for junction in ["J17b", "J19e", "J19d", "J19"] {
        let has: Vec<&str> = (drafts::for_junction(junction)).map(|d| d.id()).collect();
        for id in ["cs_assigned", "first_meeting", "handover"] {
            assert!(has.contains(&id), "{junction}: {id}");
        }
    }
}
