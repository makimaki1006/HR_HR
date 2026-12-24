//! 求人票生成パイプラインのハンドラ群 (2026-07-24 HR_HR 統合)。
//!
//! 移植元 `job_media_engine_rs/src/main.rs` 末尾の「求人票生成パイプライン」
//! セクションから抽出 (引き継ぎ資料 `求人票生成部_引き継ぎ_2026-07-24.md` §1.3)。
//! 正本設計: `docs/job_creation_media_engine_generation_pipeline_v1_2026-07-24.md`。
//! 検証はすべてコード (引用実在 / 数値照合[E] / NGワード / 文字数)。不合格は空欄+レビュー行き。
//!
//! HR_HR 統合での変更点:
//! - Gemini はプロセス共通レートリミッタ (12回/分) を共有 ([`crate::media_engine::gemini`])
//! - 認証は「APIトークン一致 → 通す / それ以外 → HR_HR セッション認証」の二段
//!   ([`jobgen_auth_middleware`]。ユーザー決定 2026-07-24: 生成系もトークン併用)
//! - NGワードルール・職種知識はバイナリ埋め込み (env `KNOWLEDGE_DIR` で差し替え可)

use axum::extract::{Query, State};
use axum::response::Response;
use axum::Json;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::Mutex as AsyncMutex;

use crate::job_gen::{
    check_list, coverage_gate, fact_extract, hrhacker, inputs, journey, knowledge, ng_words,
    posting_rules, strategy, types as job_types,
};
use crate::media_engine::config::{gemini_api_key, gemini_model};
use crate::media_engine::gemini;
use crate::AppState;

/// 求人票生成 UI ページ (自己完結 HTML、CDN 依存なし)。
pub async fn ui_jobgen() -> axum::response::Html<&'static str> {
    axum::response::Html(include_str!("../../static/jobgen.html"))
}

/// 競合求人との比較から採用ポジションを設計するベータ UI。
/// 既存の求人票生成パイプラインとは画面・状態・APIを共有しない。
pub async fn ui_jobgen_competitive_beta() -> axum::response::Html<&'static str> {
    axum::response::Html(include_str!("../../static/jobgen_competitive_beta.html"))
}

/// 顧客求人・競合求人CSV・口コミCSVから応募者ジャーニーを診断するベータ UI。
/// 既存の求人票生成・競合比較求人作成とは画面とブラウザ状態を共有しない。
pub async fn ui_jobgen_applicant_journey_beta() -> axum::response::Html<&'static str> {
    axum::response::Html(include_str!(
        "../../static/jobgen_applicant_journey_beta.html"
    ))
}

/// ダッシュボードのタブ「求人票作成」断片 (2026-08-04)。
///
/// それまで求人票生成・競合比較・ジャーニー診断は別ブラウザタブへ飛ばしていたが、
/// アプリ内で完結するよう同一オリジン iframe で切り替え表示する。
/// 各ツールの画面・API・認証は一切変更しない (iframe はセッション Cookie を共有)。
/// 全画面で使いたい場合のために「別ウィンドウで開く」も残す。
pub async fn tab_jobgen_tools() -> axum::response::Html<&'static str> {
    // iframe は4枚を hidden で切り替える (2026-08-04 レビュー指摘の修正。12-15 に自動作成を足した)。
    // 単一 iframe の src 差し替えだと、切り替えのたびにページが再ロードされ
    // 入力途中の求人票や診断結果が消える (旧・別ブラウザタブ時代からの機能後退)。
    // src は初回表示時にだけ data-src から設定する遅延ロード。
    axum::response::Html(
        r#"<div class="space-y-4">
  <!-- 2026-08-12: 「別ウィンドウで開く」をサブタブ列の右端から見出しのすぐ右へ移動。
       jobtoolsSwitch() は nav 内の button と #jobtools-open の id しか見ていないので、
       この <a> を nav の外に出しても切替動作には影響しない。 -->
  <div class="flex flex-wrap items-center gap-2">
    <h2 class="text-lg font-bold text-slate-100">求人票作成</h2>
    <a id="jobtools-open" href="/jobgen" target="_blank" rel="noopener" class="text-[11px] text-slate-400 underline">別ウィンドウで開く ↗</a>
  </div>
  <div class="flex flex-wrap items-center gap-2" id="jobtools-nav" role="tablist" aria-label="求人票作成ツール">
    <button type="button" class="tab-btn active" role="tab" aria-selected="true" data-frame="jt-frame-0" data-src="/jobgen" onclick="jobtoolsSwitch(this)">求人票生成</button>
    <button type="button" class="tab-btn" role="tab" aria-selected="false" data-frame="jt-frame-1" data-src="/jobgen/competitive-beta" onclick="jobtoolsSwitch(this)">競合比較から求人作成</button>
    <button type="button" class="tab-btn" role="tab" aria-selected="false" data-frame="jt-frame-2" data-src="/jobgen/applicant-journey-beta" onclick="jobtoolsSwitch(this)">応募者ジャーニー診断</button>
    <button type="button" class="tab-btn" role="tab" aria-selected="false" data-frame="jt-frame-3" data-src="/app/jobgen" onclick="jobtoolsSwitch(this)">自動作成（MiniMax）</button>
  </div>
  <div id="jobtools-frames">
    <iframe id="jt-frame-0" src="/jobgen" title="求人票生成"
            onload="jobtoolsFit(this)" style="width:100%;height:560px;min-height:560px;border:0;border-radius:12px;background:#fff"></iframe>
    <iframe id="jt-frame-1" data-src="/jobgen/competitive-beta" title="競合比較から求人作成" hidden
            onload="jobtoolsFit(this)" style="width:100%;height:560px;min-height:560px;border:0;border-radius:12px;background:#fff"></iframe>
    <iframe id="jt-frame-2" data-src="/jobgen/applicant-journey-beta" title="応募者ジャーニー診断" hidden
            onload="jobtoolsFit(this)" style="width:100%;height:560px;min-height:560px;border:0;border-radius:12px;background:#fff"></iframe>
    <!-- 2026-12-15 ADR-040: 求人の自動作成 (React の /app/jobgen の上の「裏で作る」)。今の 3 つのタブは変えない。 -->
    <iframe id="jt-frame-3" data-src="/app/jobgen" title="自動作成（MiniMax）" hidden
            onload="jobtoolsFit(this)" style="width:100%;height:560px;min-height:560px;border:0;border-radius:12px;background:#fff"></iframe>
  </div>
  <script>
    function jobtoolsFit(frame){
      if(frame._jobtoolsObserver){frame._jobtoolsObserver.disconnect();}
      var doc=frame.contentDocument;
      if(!doc||!doc.body){return;}
      function fit(){
        if(!frame.isConnected||frame.hidden){return;}
        var height=Math.ceil(doc.body.getBoundingClientRect().height);
        frame.style.height=Math.max(560,height)+"px";
      }
      frame._jobtoolsObserver=new ResizeObserver(fit);
      frame._jobtoolsObserver.observe(doc.body);
      fit();
    }
    function jobtoolsSwitch(btn){
      var nav=document.getElementById("jobtools-nav");
      nav.querySelectorAll("button").forEach(function(b){b.classList.remove("active");b.setAttribute("aria-selected","false");});
      btn.classList.add("active");btn.setAttribute("aria-selected","true");
      var frames=document.getElementById("jobtools-frames");
      frames.querySelectorAll("iframe").forEach(function(f){f.hidden=true;});
      var frame=document.getElementById(btn.getAttribute("data-frame"));
      if(frame){
        // 初回だけロード。以降は hidden 切替のみで状態を保つ。
        if(!frame.getAttribute("src")&&frame.getAttribute("data-src")){frame.src=frame.getAttribute("data-src");}
        frame.hidden=false;
        if(frame.contentDocument&&frame.contentDocument.readyState==="complete"){jobtoolsFit(frame);}
      }
      document.getElementById("jobtools-open").href=btn.getAttribute("data-src");
    }
  </script>
</div>"#,
    )
}

/// 埋め込みNGワードルール (コンパイル時同梱。正本= Sheets「求人系」NGワードタブ)。
const EMBEDDED_NG_WORDS_JSON: &str = include_str!("../../assets/ng_words.json");

/// 埋め込み表現レビュー辞書 (警告レベル。法令NGとは別系統。severity=warning)。
const EMBEDDED_EXPRESSION_RULES_JSON: &str =
    include_str!("../../assets/expression_review_rules.json");

/// 診断の結果を後の工程のために持つ時間。MiniMax で作るようにしてから1回の流れが1時間を超えるので
/// (12-18 手元: 診断〜note で約70分)、30分から3時間に延ばした。
const JOURNEY_CASE_TTL: Duration = Duration::from_secs(3 * 60 * 60);
const JOURNEY_GOOGLE_ADS_WINDOW: Duration = Duration::from_secs(60);
const JOURNEY_GOOGLE_ADS_REQUEST_LIMIT: usize = 15;
// 地域解決1回 + 履歴指標1回 + 429時の最大3再試行を保守的に予約する。
const JOURNEY_GOOGLE_ADS_RESERVED_REQUESTS: usize = 5;

#[derive(Clone)]
struct PostingReview {
    created_at: Instant,
    case_id: String,
    result: Value,
    facts: Value,
    terms: Value,
    withheld_lines: Vec<String>,
    items: Vec<check_list::CheckItem>,
}

/// 求人票案ごとの「確かめる一覧」(review_id → 一覧と、文を組み立てる材料)。判断がそろうまで
/// 求人に載せる文を返さないために持つ (12-23 4 回目)。ケースと同じ期限で消す。
fn posting_review_store() -> &'static AsyncMutex<HashMap<String, PostingReview>> {
    static STORE: OnceLock<AsyncMutex<HashMap<String, PostingReview>>> = OnceLock::new();
    STORE.get_or_init(|| AsyncMutex::new(HashMap::new()))
}

/// 作成した求人票案から確かめる一覧を作り、元に手がかりの無い文を本文から外して、一覧を保存する。
/// 戻り値は (外した後の結果, review_id, 一覧)。
#[allow(clippy::too_many_arguments)]
async fn register_posting_review(
    case_id: &str,
    result: Value,
    facts: &Value,
    terms_json: &Value,
    benefits_value: Option<&str>,
    withheld_lines: &[String],
    source: &str,
    workplace_phrase: Option<&str>,
) -> (Value, String, check_list::CheckList) {
    let checks = check_list::build(
        &result,
        facts,
        benefits_value,
        withheld_lines,
        source,
        workplace_phrase,
    );
    // 元に手がかりの無い文は本文から外した後の結果を使う (一覧の文の位置はこの結果での位置)
    let mut result = checks.result.clone();
    check_list::move_removed_to_interview(&mut result, &checks.removed);
    let review_id = uuid::Uuid::new_v4().to_string();
    tracing::info!(
        target: "jobgen_journey",
        check_items = checks.items.len(),
        removed = checks.removed.len(),
        "posting check list built"
    );
    let mut store = posting_review_store().lock().await;
    store.retain(|_, r| r.created_at.elapsed() < JOURNEY_CASE_TTL);
    store.insert(
        review_id.clone(),
        PostingReview {
            created_at: Instant::now(),
            case_id: case_id.to_string(),
            result: result.clone(),
            facts: facts.clone(),
            terms: terms_json.clone(),
            withheld_lines: withheld_lines.to_vec(),
            items: checks.items.clone(),
        },
    );
    (result, review_id, checks)
}

#[derive(Clone)]
struct PreparedJourneyCase {
    created_at: Instant,
    case_profile: Value,
    job_facts: Vec<Value>,
    customer_statements: Vec<Value>,
    competitor: journey::CompetitorSummary,
    reviews: journey::ReviewSummary,
    /// 人気求人オプションのP番号根拠 (未入力なら空)。詳細プロンプトにも渡す。
    popular_jobs: Vec<Value>,
    /// 担当者が貼った競合求人の本文のK番号根拠 (任意、未入力なら空)。
    competitor_texts: Vec<Value>,
    /// 元求人の内部矛盾 (引用ペア実在照合済み)。生成物での断定禁止とBlocker表示に使う。
    fact_conflicts: Vec<Value>,
    /// 給与の相対位置 (実測)。「高月給」等の比較主張の出典としてClaim監査に渡す。
    client_salary_position: Value,
    /// 顧客求人の元本文 (正規化済み)。求人票案の「仕事内容」が元求人の記載に
    /// 接地するために持つ (2026-08-07: 照合済み8項目だけでは仕事内容が書けない)。
    client_job_source: String,
    /// 給与の内訳分解 (機械判定)。求人票のMaterial Fact Coverage Gateに使う。
    salary_breakdown: Value,
    /// Canonical Fact Ledger (2026-08-08): 全工程が参照する唯一の事実台帳と照合用テキスト。
    fact_ledger: Value,
    ledger_text: String,
    /// 顧客提示用レポート (A7) の材料。facts=照合済み事実マップ、cohort=比較母集団。
    facts_value: Value,
    cohort_value: Value,
    /// 品質ゲート通過済みの下書き (生成順)。顧客レポートは先頭を抜粋表示する。
    note_drafts: Vec<Value>,
    posting_drafts: Vec<Value>,
    /// 確かめる一覧の判断がまだの求人票案がある (顧客向けレポートでは「確認が済むと表示されます」)。
    posting_pending: bool,
    /// 照合済み事実の値 (休日・必須資格等)。Coverage Gateに使う。
    verified_holidays: String,
    verified_required_qualifications: String,
    public_stats: Value,
    prepare_result: Value,
    /// ゲート通過済みの8段階診断結果 (persona_id → result)。note記事案の生成が
    /// クライアント送信値でなくサーバー保存値に接地するために持つ (2026-08-07)。
    persona_details: HashMap<String, Value>,
    allowed_evidence_refs: HashSet<String>,
    keyword_metrics_by_persona: HashMap<String, Value>,
    keyword_metrics_by_query: HashMap<String, Value>,
    keyword_completed_personas: HashSet<String>,
    keyword_measurement_status: Option<String>,
    /// UI が読む形 (`{keyword, avg_monthly}`) の関連語候補。ケース単位で1回だけ取得する。
    keyword_suggestions: Vec<Value>,
    /// 関連語候補の取得を試行済みか。資格情報未設定のときは false のままにして、
    /// 設定後の再実行で取得できるようにする。
    keyword_suggestions_fetched: bool,
}

fn journey_case_store() -> &'static AsyncMutex<HashMap<String, PreparedJourneyCase>> {
    static STORE: OnceLock<AsyncMutex<HashMap<String, PreparedJourneyCase>>> = OnceLock::new();
    STORE.get_or_init(|| AsyncMutex::new(HashMap::new()))
}

fn journey_keyword_fetch_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

fn journey_google_ads_budget() -> &'static AsyncMutex<VecDeque<Instant>> {
    static BUDGET: OnceLock<AsyncMutex<VecDeque<Instant>>> = OnceLock::new();
    BUDGET.get_or_init(|| AsyncMutex::new(VecDeque::new()))
}

pub(crate) fn reserve_journey_google_ads_budget(
    requests: &mut VecDeque<Instant>,
    now: Instant,
    cost: usize,
) -> Option<Duration> {
    while requests
        .front()
        .is_some_and(|started| now.duration_since(*started) >= JOURNEY_GOOGLE_ADS_WINDOW)
    {
        requests.pop_front();
    }
    if requests.len() + cost <= JOURNEY_GOOGLE_ADS_REQUEST_LIMIT {
        requests.extend((0..cost).map(|_| now));
        return None;
    }
    requests.front().map(|started| {
        JOURNEY_GOOGLE_ADS_WINDOW
            .saturating_sub(now.duration_since(*started))
            .saturating_add(Duration::from_millis(25))
    })
}

pub(crate) fn refresh_latest_journey_google_ads_reservation(
    requests: &mut VecDeque<Instant>,
    completed_at: Instant,
    cost: usize,
) {
    let reservation_start = requests.len().saturating_sub(cost);
    for request in requests.iter_mut().skip(reservation_start) {
        *request = completed_at;
    }
}

async fn acquire_journey_google_ads_budget() {
    loop {
        let wait = {
            let mut requests = journey_google_ads_budget().lock().await;
            reserve_journey_google_ads_budget(
                &mut requests,
                Instant::now(),
                JOURNEY_GOOGLE_ADS_RESERVED_REQUESTS,
            )
        };
        match wait {
            Some(duration) => tokio::time::sleep(duration).await,
            None => return,
        }
    }
}

async fn finish_journey_google_ads_budget() {
    let mut requests = journey_google_ads_budget().lock().await;
    refresh_latest_journey_google_ads_reservation(
        &mut requests,
        Instant::now(),
        JOURNEY_GOOGLE_ADS_RESERVED_REQUESTS,
    );
}

/// NGワードルールを読み込む。
///
/// env `KNOWLEDGE_DIR` (ng_words.json を含む階層) があればファイル、なければ埋め込み。
/// 公開デプロイ (Render) ではファイル配置に依存せず埋め込みで動く。
pub(crate) fn load_ng_rules() -> anyhow::Result<ng_words::NgRules> {
    if let Ok(dir) = std::env::var("KNOWLEDGE_DIR") {
        if !dir.trim().is_empty() {
            let path = std::path::PathBuf::from(dir).join("ng_words.json");
            let text = std::fs::read_to_string(&path)?;
            return ng_words::NgRules::load_from_str(&text);
        }
    }
    ng_words::NgRules::load_from_str(EMBEDDED_NG_WORDS_JSON)
}

/// 表現レビュー辞書 (警告レベル) を読み込む。
///
/// env `KNOWLEDGE_DIR` に expression_review_rules.json があればファイル、無ければ埋め込みへ
/// フォールバックする (新アセットなので KNOWLEDGE_DIR に無い運用があり得るため、
/// load_ng_rules と違いファイル欠落でも埋め込みで動かす)。
fn load_expression_rules() -> anyhow::Result<ng_words::NgRules> {
    if let Ok(dir) = std::env::var("KNOWLEDGE_DIR") {
        if !dir.trim().is_empty() {
            let path = std::path::PathBuf::from(dir).join("expression_review_rules.json");
            if path.exists() {
                let text = std::fs::read_to_string(&path)?;
                return ng_words::NgRules::load_from_str(&text);
            }
        }
    }
    ng_words::NgRules::load_from_str(EMBEDDED_EXPRESSION_RULES_JSON)
}

/// 数値照合ゲート: `source_text` に照らして生成テキスト群の「原文にない数値」を集約する。
///
/// 戻り値 `(number_violations, number_check, review)`:
/// - `source_text` 空 → `([], "skipped(source_text未提供)", false)` (照合しない)
/// - それ以外 → 違反テキストを `{"text":..., "numbers":[...]}` で列挙、`number_check="checked"`
fn number_gate(source_text: &str, texts: &[String]) -> (Vec<Value>, String, bool) {
    if source_text.trim().is_empty() {
        return (Vec::new(), "skipped(source_text未提供)".to_string(), false);
    }
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let viols = crate::job_gen::validate::collect_number_violations(source_text, &refs);
    let out: Vec<Value> = viols
        .into_iter()
        .map(|(text, numbers)| json!({"text": text, "numbers": numbers}))
        .collect();
    let review = !out.is_empty();
    (out, "checked".to_string(), review)
}

/// 表現ゲート: 生成テキスト群に法令NG(ng_violations)と表現レビュー辞書(expression_warnings)を
/// 別リストで適用する。戻り値 `(ng_violations, expression_warnings, review)`。
/// 法令NGと警告は別フィールドに分けるが、どちらか非空なら review を立てる。
fn ng_and_expression_gate(texts: &[String]) -> (Vec<Value>, Vec<Value>, bool) {
    let mut ng_out: Vec<Value> = Vec::new();
    let mut ex_out: Vec<Value> = Vec::new();
    if let Ok(ng) = load_ng_rules() {
        for t in texts {
            for v in ng.detect(t) {
                ng_out.push(serde_json::to_value(&v).unwrap_or(Value::Null));
            }
        }
    }
    if let Ok(ex) = load_expression_rules() {
        for t in texts {
            for v in ex.detect(t) {
                ex_out.push(serde_json::to_value(&v).unwrap_or(Value::Null));
            }
        }
    }
    let review = !ng_out.is_empty() || !ex_out.is_empty();
    (ng_out, ex_out, review)
}

fn body_str(body: &Value, key: &str) -> String {
    body.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Gemini を1回呼ぶ共通ヘルパ (キー未設定はエラー)。
/// media_engine::gemini 経由なのでプロセス共通の 12回/分予算を消費する。
/// スキーマの `required` に挙げたキーのうち、返りに無いものを並べる。
///
/// # なぜ要るか
/// MiniMax-M3 は `response_format` に `strict: true` で json_schema を渡しても、
/// **キー名をサーバ側で強制しない**。実測でこう化けた（2026-09-24）:
///
/// ```text
/// bottlenecks → bottenecks / botttlenecks / botllenecks / botlenecks
/// indeed_job_title → in
/// ```
///
/// 1 文字欠落・重複・置換が毎回違う形で混ざるので、**既知の誤綴りリストでは追いつかない**。
///
/// 化ける率は**プロンプトの長さと一緒に上がる**（同一スキーマ・同一設定での実測）:
///
/// ```text
/// プロンプト実寸   パース数   化け   率
///    489字          66       0     0%
///    745字           3       0     0%
///  1,265字          17       1    5.9%
/// 19,587字          11       4    36%
/// ```
///
/// 工程②（`jobgen_analyze`）は `knowledge::bundle_to_text` の職種知識束
/// 18,802 字を**全職種で必ず注入する**ので、常に長い側にいる。
/// そして化けるキー `bottlenecks` は工程③以降へ流れる値。
///
/// `get` でキーを引く作りだと、化けたキーは**無言で欠落**する。
/// ここで気づかないと、原稿が 1 項目足りないまま最後まで進む。
///
/// # Gemini では起きていない
/// この化けは M3 での実測。現行の既定は Gemini なので、いまの本番で
/// 起きているとは限らない。ただし**検査しても害が無く、起きたら黙って壊れる**
/// 種類の欠陥なので、モデルに関係なく掛けておく。
fn missing_required_keys(schema: &Value, got: &Value) -> Vec<String> {
    let Some(req) = schema.get("required").and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(obj) = got.as_object() else {
        // オブジェクトですらない。required 全部が無い扱いにする
        return req
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
    };
    req.iter()
        .filter_map(Value::as_str)
        .filter(|k| !obj.contains_key(*k))
        .map(str::to_string)
        .collect()
}

/// 応募者ジャーニー診断の答えを小さく分けて作るための1区切り (2026-12-18 ユーザー決定:
/// 「答えを小さく分けて作り直す」)。MiniMax は長い答え (診断 約3.3万字・詳細 約1.5万字) の途中で
/// 引用符や言葉が崩れたため、1回に書かせる量を小さくする。
struct Piece {
    /// この回に返させる上位の項目
    keys: Vec<&'static str>,
    /// 配列の一部だけを作らせるとき: (項目, 何件目から (1始まり), 何件目まで)
    slice: Option<(&'static str, usize, usize)>,
    /// この回の範囲の説明
    note: String,
}

/// 全体の答えの形から、この区切りで返させる項目だけの形を作る。
fn piece_schema(schema: &Value, piece: &Piece) -> Value {
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut properties = serde_json::Map::new();
    let mut piece_required = Vec::new();
    for key in &piece.keys {
        if let Some(sub) = schema.pointer(&format!("/properties/{key}")) {
            properties.insert((*key).to_string(), sub.clone());
            if required.contains(key) || piece.slice.is_some_and(|(k, _, _)| k == *key) {
                piece_required.push(Value::String((*key).to_string()));
            }
        }
    }
    json!({"type":"object","properties":properties,"required":piece_required})
}

/// 前回の答えから、この区切りの分だけを取り出す。
fn piece_part_of(value: &Value, piece: &Piece) -> Value {
    let mut part = serde_json::Map::new();
    for key in &piece.keys {
        let Some(item) = value.get(*key) else {
            continue;
        };
        let item = match piece.slice {
            Some((slice_key, from, to)) if slice_key == *key => Value::Array(
                item.as_array()
                    .map(|a| {
                        a.iter()
                            .skip(from - 1)
                            .take(to + 1 - from)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
            _ => item.clone(),
        };
        part.insert((*key).to_string(), item);
    }
    Value::Object(part)
}

/// 区切りの答えを全体に足す。配列の一部は、決めた件数までを後ろに足す。
fn merge_piece(merged: &mut Value, part: &Value, piece: &Piece) {
    if !merged.is_object() {
        *merged = json!({});
    }
    for key in &piece.keys {
        let Some(item) = part.get(*key) else { continue };
        match piece.slice {
            Some((slice_key, from, to)) if slice_key == *key => {
                let items: Vec<Value> = item
                    .as_array()
                    .map(|a| a.iter().take(to + 1 - from).cloned().collect())
                    .unwrap_or_default();
                if !merged[*key].is_array() {
                    merged[*key] = json!([]);
                }
                if let Some(list) = merged[*key].as_array_mut() {
                    list.extend(items);
                }
            }
            _ => merged[*key] = item.clone(),
        }
    }
}

/// 区切りを順に作ってつなぐ。`steps` の中の区切りは並べて (同時に最大4本) 作り、次の段には
/// それまでに作った答えを渡す。`previous` があるときは、`targets` の区切りだけを指摘つきで
/// 作り直し、ほかは前回の答えのまま使う。
async fn journey_pieces_llm(
    prompt: &str,
    schema: &Value,
    temperature: f64,
    steps: &[Vec<Piece>],
    previous: Option<&Value>,
    targets: &HashMap<usize, Vec<String>>,
) -> anyhow::Result<Value> {
    use futures::StreamExt;
    let mut merged = json!({});
    let mut index = 0usize;
    for step in steps {
        let context = if merged.as_object().is_some_and(|m| !m.is_empty()) {
            format!(
                "\n<already_written>\n{}\n</already_written>\n上はこの答えのうち、すでに作った部分です。これと食い違わないように書いてください。",
                serde_json::to_string(&merged).unwrap_or_default()
            )
        } else {
            String::new()
        };
        let jobs: Vec<_> = step
            .iter()
            .enumerate()
            .map(|(offset, piece)| {
                let global = index + offset;
                let context = context.clone();
                async move {
                    let redo = previous.is_none() || targets.contains_key(&global);
                    if !redo {
                        return Ok(piece_part_of(previous.unwrap_or(&Value::Null), piece));
                    }
                    let repair = match (previous, targets.get(&global)) {
                        (Some(prev), Some(part_issues)) => format!(
                            "\n\n# この範囲の前回の出力の問題\n次の問題を直した、この範囲の完全なJSONを返してください。\n<quality_issues>{}</quality_issues>\n<previous_part>{}</previous_part>",
                            serde_json::to_string(part_issues).unwrap_or_default(),
                            serde_json::to_string(&piece_part_of(prev, piece)).unwrap_or_default()
                        ),
                        _ => String::new(),
                    };
                    let part_prompt = format!(
                        "{prompt}\n\n# この回に返す範囲\nこの回は答えの一部だけを作ります。{}{context}{repair}",
                        piece.note
                    );
                    journey_llm(&part_prompt, &piece_schema(schema, piece), temperature).await
                }
            })
            .collect();
        let results: Vec<anyhow::Result<Value>> =
            futures::stream::iter(jobs).buffered(4).collect().await;
        for (piece, result) in step.iter().zip(results) {
            merge_piece(&mut merged, &result?, piece);
        }
        index += step.len();
    }
    Ok(merged)
}

/// 指摘を区切りに振り分ける。どこにも当たらない指摘は、作り直す区切りすべてに添える。
/// どれにも当たらなければ全部の区切りを作り直す。
fn route_issues(
    issues: &[String],
    piece_count: usize,
    route: impl Fn(&str) -> Vec<usize>,
) -> HashMap<usize, Vec<String>> {
    let mut targets: HashMap<usize, Vec<String>> = HashMap::new();
    let mut unrouted = Vec::new();
    for issue in issues {
        let hit = route(issue);
        if hit.is_empty() {
            unrouted.push(issue.clone());
        }
        for index in hit {
            targets.entry(index).or_default().push(issue.clone());
        }
    }
    if targets.is_empty() {
        for index in 0..piece_count {
            targets.insert(index, unrouted.clone());
        }
    } else {
        for list in targets.values_mut() {
            list.extend(unrouted.iter().cloned());
        }
    }
    targets
}

/// 検査の指摘の「ペルソナ2の〜」「persona_5」から何人目かを読む。
fn persona_number_in_issue(issue: &str) -> Option<usize> {
    for marker in ["ペルソナ", "persona_"] {
        if let Some(pos) = issue.find(marker) {
            let digits: String = issue[pos + marker.len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(n) = digits.parse::<usize>() {
                if (1..=6).contains(&n) {
                    return Some(n);
                }
            }
        }
    }
    None
}

/// 指摘の「N番目の段階」から何番目かを読む。
fn stage_number_in_issue(issue: &str) -> Option<usize> {
    let pos = issue.find("番目の段階")?;
    let digits: String = issue[..pos]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

/// 直しの回: 1 回目は MiniMax が指摘のあった区切りだけを作り直し、2 回目は Gemini が全体を直す。
const JOURNEY_GEMINI_REPAIR_ROUND: usize = 1;

/// 診断 (ペルソナ6人と検索仮説) を作る。まず6人の骨組み (番号・名前・行動・分け方) だけを
/// 短く決め、その骨組みに沿って1人ずつ書かせる。ペルソナ以外は2回に分ける。
/// 下書きの送り先が無い (JOURNEY_PROVIDER 未設定で MiniMax の鍵も無い) ときは従来どおり Gemini で1回に作る。
async fn journey_prepare_llm(
    prompt: &str,
    schema: &Value,
    temperature: f64,
    previous: Option<&Value>,
    issues: &[String],
    round: usize,
) -> anyhow::Result<Value> {
    let repair_whole = || match previous {
        Some(prev) => journey::build_prepare_repair_prompt(prompt, prev, issues),
        None => prompt.to_string(),
    };
    // 送り先は下書きと同じ判定で決める (12-23 レビュー指摘 9: MiniMax の鍵の有無で決めると、
    // luna の設定でも MiniMax の鍵が無いだけで Gemini に回っていた)。
    if journey_drafter().map_err(|e| anyhow::anyhow!(e))?.is_none() {
        return jobgen_llm(&repair_whole(), schema, temperature).await;
    }
    if previous.is_some() && round >= JOURNEY_GEMINI_REPAIR_ROUND {
        match journey_review_llm(&repair_whole(), schema).await {
            Ok(value) => return Ok(value),
            Err(error) => tracing::warn!(
                target: "jobgen_journey",
                error_kind = ai_error_kind(&error.to_string()),
                "Gemini で診断を直せなかったので MiniMax に分けて直させる"
            ),
        }
    }
    // 骨組み: 前回があればそれを使い、無ければ短い1回で決める。
    let outline: Vec<Value> = match previous {
        Some(prev) => prev
            .get("personas")
            .and_then(Value::as_array)
            .map(|list| list.iter().map(persona_outline_of).collect())
            .unwrap_or_default(),
        None => journey_persona_outline(prompt, schema, temperature).await?,
    };
    let outline_text = serde_json::to_string(&outline).unwrap_or_default();
    let mut steps = vec![vec![
        Piece {
            keys: vec!["case_profile", "analysis_summary", "condition_findings"],
            slice: None,
            note: "case_profile・analysis_summary・condition_findings だけを返す (ペルソナなどほかの項目は別の回で作る)。".to_string(),
        },
        Piece {
            keys: vec!["review_findings", "popular_analysis", "client_questions", "limitations"],
            slice: None,
            note: "review_findings・popular_analysis・client_questions・limitations だけを返す (ペルソナなどほかの項目は別の回で作る)。".to_string(),
        },
    ]];
    let persona_pieces: Vec<Piece> = outline
        .iter()
        .enumerate()
        .map(|(i, item)| Piece {
            keys: vec!["personas"],
            slice: Some(("personas", i + 1, i + 1)),
            note: format!(
                "personas には次の1人だけを入れる (全体で6人を作るうちの{n}人目。ほかの人は別の回で作る)。id・label・likely_behavior・eligibility は次の骨組みのとおりにし、骨組みの market_basis の分け方で書く。ほかの5人と切り口・対象の人・転職の理由を重ねない。\n<this_persona>{this}</this_persona>\n<all_personas_outline>{outline_text}</all_personas_outline>",
                n = i + 1,
                this = serde_json::to_string(item).unwrap_or_default(),
            ),
        })
        .collect();
    steps[0].extend(persona_pieces);
    let piece_count = steps[0].len();
    let targets = if previous.is_some() {
        route_issues(issues, piece_count, |issue| {
            if let Some(n) = persona_number_in_issue(issue) {
                return vec![1 + n];
            }
            if issue.contains("ペルソナ") || issue.contains("行動類型") {
                return (2..piece_count).collect();
            }
            if issue.contains("条件比較") || issue.contains("分析") {
                return vec![0];
            }
            if issue.contains("口コミ") || issue.contains("人気求人") || issue.contains("質問")
            {
                return vec![1];
            }
            Vec::new()
        })
    } else {
        HashMap::new()
    };
    let mut merged =
        journey_pieces_llm(prompt, schema, temperature, &steps, previous, &targets).await?;
    // 番号・名前・行動・資格は骨組みのとおりにそろえる (1人ずつ書かせると揺れるため)。
    if let Some(list) = merged.get_mut("personas").and_then(Value::as_array_mut) {
        for (persona, item) in list.iter_mut().zip(&outline) {
            for key in ["id", "label", "likely_behavior", "eligibility"] {
                if let Some(value) = item.get(key) {
                    persona[key] = value.clone();
                }
            }
        }
    }
    Ok(merged)
}

fn persona_outline_of(persona: &Value) -> Value {
    let mut outline = serde_json::Map::new();
    for key in [
        "id",
        "label",
        "likely_behavior",
        "eligibility",
        "market_basis",
    ] {
        if let Some(value) = persona.get(key) {
            outline.insert(key.to_string(), value.clone());
        }
    }
    Value::Object(outline)
}

/// 6人の骨組みだけを決める短い1回。番号は persona_1〜6 に、行動の3類型 (応募へ進む・
/// 検索・比較する・求人閲覧段階で離脱する) が必ずそろうように頼み、番号はコードで振り直す。
async fn journey_persona_outline(
    prompt: &str,
    schema: &Value,
    temperature: f64,
) -> anyhow::Result<Vec<Value>> {
    let item = schema
        .pointer("/properties/personas/items/properties")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut props = serde_json::Map::new();
    for key in [
        "id",
        "label",
        "likely_behavior",
        "eligibility",
        "market_basis",
    ] {
        if let Some(sub) = item.get(key) {
            props.insert(key.to_string(), sub.clone());
        }
    }
    let outline_schema = json!({
        "type":"object",
        "properties":{"personas":{"type":"array","items":{
            "type":"object","properties":props,
            "required":["id","label","likely_behavior","eligibility","market_basis"]
        }}},
        "required":["personas"]
    });
    let part_prompt = format!(
        "{prompt}\n\n# この回に返す範囲\nこの回はペルソナ6人の骨組みだけを返す (各人の中身は別の回で書く)。personas に6人を入れ、id は persona_1〜persona_6、label は短い呼び名、market_basis はどの観測からこの層に分けたかを1〜2文で書く。likely_behavior は「応募へ進む」「検索・比較する」「求人閲覧段階で離脱する」の3つがどれも1人以上になるようにする。"
    );
    let mut last = Vec::new();
    for _ in 0..2 {
        let value = journey_llm(&part_prompt, &outline_schema, temperature).await?;
        let mut list: Vec<Value> = value
            .get("personas")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        list.truncate(6);
        for (i, persona) in list.iter_mut().enumerate() {
            persona["id"] = json!(format!("persona_{}", i + 1));
        }
        let behaviors: HashSet<&str> = list
            .iter()
            .filter_map(|p| p.get("likely_behavior").and_then(Value::as_str))
            .collect();
        let complete = list.len() == 6
            && ["応募へ進む", "検索・比較する", "求人閲覧段階で離脱する"]
                .iter()
                .all(|b| behaviors.contains(b));
        last = list;
        if complete {
            break;
        }
        tracing::warn!(target: "jobgen_journey", "ペルソナの骨組みが6人・3類型にそろわないので作り直す");
    }
    Ok(last)
}

/// 8段階のジャーニー (ペルソナの詳細) を作る。検索の評価などの項目・前半4段階・後半4段階を
/// 並べて作り、そのあとで8段階をもとに優先対策を作る。
async fn journey_detail_llm(
    prompt: &str,
    schema: &Value,
    temperature: f64,
    previous: Option<&Value>,
    issues: &[String],
    round: usize,
) -> anyhow::Result<Value> {
    let repair_whole = || match previous {
        Some(prev) => journey::build_detail_repair_prompt(prompt, prev, issues),
        None => prompt.to_string(),
    };
    // 送り先は下書きと同じ判定で決める (12-23 レビュー指摘 9: MiniMax の鍵の有無で決めると、
    // luna の設定でも MiniMax の鍵が無いだけで Gemini に回っていた)。
    if journey_drafter().map_err(|e| anyhow::anyhow!(e))?.is_none() {
        return jobgen_llm(&repair_whole(), schema, temperature).await;
    }
    if previous.is_some() && round >= JOURNEY_GEMINI_REPAIR_ROUND {
        match journey_review_llm(&repair_whole(), schema).await {
            Ok(value) => return Ok(value),
            Err(error) => tracing::warn!(
                target: "jobgen_journey",
                error_kind = ai_error_kind(&error.to_string()),
                "Gemini で詳細を直せなかったので MiniMax に分けて直させる"
            ),
        }
    }
    let stages = journey::REQUIRED_JOURNEY_STAGES;
    let stage_list = |from: usize, to: usize| {
        stages[from - 1..to]
            .iter()
            .map(|s| format!("「{s}」"))
            .collect::<Vec<_>>()
            .join("")
    };
    let steps = vec![
        vec![
            Piece {
                keys: vec![
                    "persona_id",
                    "search_assessment",
                    "if_employer_wants_actions",
                    "if_not_target_action",
                    "client_questions",
                    "limitations",
                ],
                slice: None,
                note: "persona_id・search_assessment・if_employer_wants_actions・if_not_target_action・client_questions・limitations だけを返す (8段階と対策は別の回で作る)。".to_string(),
            },
            Piece {
                keys: vec!["journey"],
                slice: Some(("journey", 1, 4)),
                note: format!(
                    "journey には8段階のうち前半の4段階 {} だけを、この順に入れる (後半は別の回で作る)。",
                    stage_list(1, 4)
                ),
            },
            Piece {
                keys: vec!["journey"],
                slice: Some(("journey", 5, 8)),
                note: format!(
                    "journey には8段階のうち後半の4段階 {} だけを、この順に入れる (前半は別の回で作る)。",
                    stage_list(5, 8)
                ),
            },
        ],
        vec![Piece {
            keys: vec!["priority_actions", "post_application_actions"],
            slice: None,
            note: "priority_actions・post_application_actions だけを返す。すでに作った8段階をもとに、優先して打つ対策を選ぶ。".to_string(),
        }],
    ];
    let targets = if previous.is_some() {
        route_issues(issues, 4, |issue| {
            if let Some(n) = stage_number_in_issue(issue) {
                return vec![if n <= 4 { 1 } else { 2 }];
            }
            if issue.contains("優先対策") {
                return vec![3];
            }
            if issue.contains("他求人比較") {
                return vec![1];
            }
            if issue.contains("検索") {
                return vec![0];
            }
            Vec::new()
        })
    } else {
        HashMap::new()
    };
    journey_pieces_llm(prompt, schema, temperature, &steps, previous, &targets).await
}

/// 応募者ジャーニー診断の呼び出し (2026-12-17 ユーザー決定: MiniMax が作り、Gemini が確認する)。
/// MiniMax の下書きが読めて日本語として問題なければそのまま使い、Gemini は呼ばない。
/// 下書きが崩れた (JSON が読めない・日本語以外や意味の無い文字が混じる) ときだけ、元の依頼と
/// 下書きを Gemini に渡して直させる。MiniMax の鍵が無ければ従来どおり Gemini だけで作る。
async fn journey_llm(prompt: &str, schema: &Value, temperature: f64) -> anyhow::Result<Value> {
    let Some(mm) = journey_drafter().map_err(|e| anyhow::anyhow!(e))? else {
        return jobgen_llm(prompt, schema, temperature).await;
    };
    // 検査の指摘を直す依頼は Gemini が直す (12-17 手元: MiniMax に直させると同じ指摘が残り続けた)。
    // Gemini が使えないときだけ MiniMax に直させる。
    if prompt.contains(QUALITY_REPAIR_MARK) {
        match journey_review_llm(prompt, schema).await {
            Ok(value) => return Ok(value),
            Err(error) => tracing::warn!(
                target: "jobgen_journey",
                error_kind = ai_error_kind(&error.to_string()),
                "Gemini で直せなかったので MiniMax に直させる"
            ),
        }
    }
    let full = format!("{prompt}{JOURNEY_MINIMAX_RULES}");
    // 崩れた下書きは、まず MiniMax にもう一度だけ書かせる (小さく分けた答えなら書き直しが軽い)。
    // それでも崩れたら Gemini に直させる。
    let mut attempt = 0;
    let (parsed, draft, problem) = loop {
        attempt += 1;
        let (parsed, draft) = match super::auto::minimax_draft(&mm, &full, schema).await {
            Ok(result) => result,
            Err(minimax_error) => {
                if matches!(journey_luna_only(), Ok(Some(_))) {
                    return Err(anyhow::anyhow!("luna が答えませんでした: {minimax_error}"));
                }
                tracing::warn!(target: "jobgen_journey", error_kind = ai_error_kind(&minimax_error.to_string()), "MiniMax が答えなかったので Gemini で作る");
                return jobgen_llm(prompt, schema, temperature)
                    .await
                    .map_err(|e| anyhow::anyhow!("MiniMax: {minimax_error} / Gemini: {e}"));
            }
        };
        let problem = match &parsed {
            None => Some("JSON として読めない".to_string()),
            // 項目名 (headline・sections など) を説明に使うのは崩れではない (12-21 手元: luna が「headline に…」と書いて書き直しになった)。
            Some(value) => broken_prose(value, &format!("{full}{schema}")),
        };
        match problem {
            None => return Ok(parsed.unwrap_or(Value::Null)),
            Some(problem) if attempt >= 2 => break (parsed, draft, problem),
            Some(problem) => {
                tracing::warn!(target: "jobgen_journey", problem_chars = problem.chars().count(), "下書きが崩れたので書き直させる");
            }
        }
    };
    tracing::warn!(target: "jobgen_journey", problem_chars = problem.chars().count(), "下書きを Gemini に直させる");
    let review = format!(
        "{prompt}\n\n# 下書きの確認\n上の依頼に沿って別の担当が書いた下書きが次にあります。次の点だけを直し、指定の形の完全なJSONで返してください。\n- JSON の崩れ (引用符・括弧)\n- 日本語以外 (中国語・韓国語・英語) の混じり、意味の無い文字列\n- 上の資料と食い違う所\n判断の中身・根拠の番号・項目の数は、問題が無いかぎり下書きのままにする。\n見つかった問題: {problem}\n<draft>\n{draft}\n</draft>"
    );
    match journey_review_llm(&review, schema).await {
        Ok(value) => Ok(value),
        // Gemini が使えなくても、読めた下書きがあれば返す (後の検査が止める)。
        Err(gemini_error) => match parsed {
            Some(value) => {
                tracing::warn!(target: "jobgen_journey", error_kind = ai_error_kind(&gemini_error.to_string()), "Gemini が使えないので MiniMax の下書きのまま返す");
                Ok(value)
            }
            None => Err(anyhow::anyhow!(
                "MiniMax の下書きが崩れていて、Gemini でも直せませんでした: {gemini_error}"
            )),
        },
    }
}

/// Gemini に下書きを直させる。Gemini は混雑 (503)・上限 (429) で答えないことがあり、
/// 本番のジャーニーもそれで止まった (12-17 までに確認)。そのときは 20 秒・60 秒・120 秒待って
/// やり直す (`jobgen_llm` の中のやり直しは合わせて約12秒しか待たない)。混雑のときは
/// 2 回目と 4 回目を `JOURNEY_GEMINI_ALT_MODEL` (既定 gemini-3.5-flash) に切り替える
/// (12-17 手元: 4 万字ほどの依頼で flash-lite だけ 503 が続いた)。
async fn journey_review_llm(prompt: &str, schema: &Value) -> anyhow::Result<Value> {
    // luna で作るときは、確認・直しも luna が行う (Gemini を使わない)。
    let luna = journey_luna_only().map_err(|e| anyhow::anyhow!(e))?;
    if let Some(luna) = luna {
        // 確認・直しは考える量を上げる (12-21 手元: medium だと求人にある言葉を出典なしとすることが多かった)。
        let luna = luna.with_effort("high");
        let full = format!("{prompt}{JOURNEY_MINIMAX_RULES}");
        for _ in 0..2 {
            if let Ok((Some(value), _)) = super::auto::minimax_draft(&luna, &full, schema).await {
                return Ok(value);
            }
        }
        return Err(anyhow::anyhow!("luna の確認が答えを返さなかった"));
    }
    let main_model = gemini_model();
    let alt_model = std::env::var("JOURNEY_GEMINI_ALT_MODEL")
        .ok()
        .filter(|m| !m.trim().is_empty())
        .unwrap_or_else(|| "gemini-3.5-flash".to_string());
    let mut last = None;
    for (attempt, wait_secs) in [0u64, 20, 60, 120].into_iter().enumerate() {
        if wait_secs > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
        }
        let model = if attempt % 2 == 1 {
            &alt_model
        } else {
            &main_model
        };
        match jobgen_llm_with_model(prompt, schema, 0.0, model).await {
            Ok(value) => return Ok(value),
            Err(error) => {
                let text = error.to_string();
                let busy = [
                    "503",
                    "429",
                    "UNAVAILABLE",
                    "RESOURCE_EXHAUSTED",
                    "overloaded",
                ]
                .iter()
                .any(|mark| text.contains(mark))
                // 402 (前払いの残高切れ) は待っても戻らない。
                && !text.contains("402");
                tracing::warn!(target: "jobgen_journey", %text, busy, "Gemini の確認が失敗した");
                last = Some(error);
                if !busy {
                    break;
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("Gemini の確認が失敗した")))
}

/// JSON の中の文章に、日本語以外や意味の無い文字列が混じっていればその一部を返す。
/// 依頼文にある英字 (persona_1・項目名など) は許す。
fn broken_prose(value: &Value, prompt: &str) -> Option<String> {
    match value {
        Value::String(text) => {
            if text.contains("???") || text.contains('\u{FFFD}') {
                return Some(text.chars().take(40).collect());
            }
            crate::crm::talk_review::lang::find_foreign(text, prompt)
        }
        Value::Array(items) => items.iter().find_map(|item| broken_prose(item, prompt)),
        Value::Object(map) => map.values().find_map(|item| broken_prose(item, prompt)),
        _ => None,
    }
}

/// ジャーニー診断の下書きの送り先 (12-23 レビュー指摘 9: 説明どおりに動かす)。
/// - `JOURNEY_PROVIDER=openai` / `claude`: その鍵 (`OPENAI_API_KEY` / `ANTHROPIC_API_KEY`) で作る。
///   鍵が無ければ失敗を返す (MiniMax・Gemini に黙って切り替えない)。
/// - 未設定: `MINIMAX_API_KEY` があれば MiniMax、無ければ `Ok(None)` (従来どおり Gemini だけで作る)。
/// - それ以外の値: 失敗を返す。
///
/// ジャーニー診断の中だけで使い、競合比較の求人作成などほかの導線は切り替えない。
fn journey_drafter() -> Result<Option<super::auto::MiniMax>, String> {
    let provider = std::env::var("JOURNEY_PROVIDER").unwrap_or_default();
    let drafter = match provider.trim() {
        "openai" => Some(
            super::auto::MiniMax::openai_from_env()
                .ok_or("JOURNEY_PROVIDER=openai ですが OPENAI_API_KEY がありません")?,
        ),
        "claude" => Some(
            super::auto::MiniMax::anthropic_from_env()
                .ok_or("JOURNEY_PROVIDER=claude ですが ANTHROPIC_API_KEY がありません")?,
        ),
        "" => super::finish::minimax().map(|mm| mm.with_model(&journey_minimax_model())),
        other => {
            return Err(format!(
                "JOURNEY_PROVIDER の値「{other}」は使えません (openai / claude / 未設定)"
            ))
        }
    };
    Ok(drafter.map(|mm| mm.with_max_tokens(super::auto::JOURNEY_MAX_TOKENS)))
}

/// luna (OpenAI のモデル) で作るときは、ジャーニー診断で Gemini を一切使わない (12-21 ユーザー決定)。
/// `JOURNEY_PROVIDER=openai` で鍵が無いときは `Err` (Gemini に切り替えない)。
fn journey_luna_only() -> Result<Option<super::auto::MiniMax>, String> {
    if std::env::var("JOURNEY_PROVIDER").as_deref() == Ok("openai") {
        journey_drafter()
    } else {
        Ok(None)
    }
}

/// AI の呼び出しの失敗の種類。ログには本文・応答の文を出さず、種類だけを出す (12-23 再レビュー 1-8)。
fn ai_error_kind(error: &str) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|w| error.contains(w));
    if has(&["429", "RESOURCE_EXHAUSTED", "rate"]) {
        "rate_limited"
    } else if has(&["503", "UNAVAILABLE", "overloaded", "529"]) {
        "busy"
    } else if has(&["timeout", "タイムアウト", "timed out"]) {
        "timeout"
    } else if has(&["通信", "connect"]) {
        "network"
    } else if has(&["上限"]) {
        "budget"
    } else if has(&["JSON", "json", "読めない"]) {
        "bad_answer"
    } else if has(&["鍵", "KEY", "key"]) {
        "not_configured"
    } else {
        "other"
    }
}

/// ジャーニー診断の求人票案の仕上げの送り先 (下書きと同じ。未設定なら MiniMax)。
fn journey_finish_minimax() -> Option<super::auto::MiniMax> {
    journey_drafter().ok().flatten()
}

/// 応募者ジャーニー診断で使う MiniMax のモデル (`JOURNEY_MODEL`、既定 MiniMax-M4)。
fn journey_minimax_model() -> String {
    std::env::var("JOURNEY_MODEL")
        .ok()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "MiniMax-M4".to_string())
}

/// ジャーニー診断の 1 つの要求で AI を呼べる回数と時間 (12-23 レビュー指摘 8)。
/// 求人票案の最も多い流れ (下書き 1・直し 2・点検 2・点検の直し 2・仕上げ・レビュー基準の確認と、
/// それぞれの書き直し・混雑のやり直し) が収まる大きさにしている。
const JOURNEY_MAX_CALLS: usize = 40;
const JOURNEY_MAX_TIME: std::time::Duration = std::time::Duration::from_secs(20 * 60);

async fn with_journey_budget(
    label: &'static str,
    inner: impl std::future::Future<Output = Json<Value>>,
) -> Json<Value> {
    let budget = Arc::new(super::auto::CallBudget::new(
        JOURNEY_MAX_CALLS,
        JOURNEY_MAX_TIME,
    ));
    let Json(mut out) = super::auto::CALL_BUDGET.scope(budget.clone(), inner).await;
    let used = budget.used();
    tracing::info!(target: "jobgen_journey", handler = label, ai_calls = used, "journey request finished");
    if let Some(obj) = out.as_object_mut() {
        obj.insert("ai_calls_used".into(), json!(used));
        obj.insert("ai_calls_limit".into(), json!(JOURNEY_MAX_CALLS));
    }
    Json(out)
}

/// 検査の指摘を直す依頼の見出し (`journey::build_*_repair_prompt` が付ける)。
const QUALITY_REPAIR_MARK: &str = "# 前回出力の品質ゲート不合格";

/// MiniMax が混ぜやすいもの (12-17 手元の試しで検査に止められた注記・中国語の語) を先に断る。
const JOURNEY_MINIMAX_RULES: &str = "\n\n# 書き方の決まり\n\
- 日本語だけで書く。中国語・英語の語を混ぜない (例: 「本次」「承担」は使わない)。\n\
- 根拠の番号 (J1・C3・K1 など) は evidence_refs などの根拠の欄にだけ入れる。文章の中に「（J1で確認）」「顧客求人で確認」のような注記を書かない。\n\
- 顧客の求人の条件を書くときは、顧客の求人に書かれた言葉をそのまま使う。\n\
- 段階ごとの evidence_refs は、その段階で離れる理由の根拠。対策が一般的な採用施策でも空にしない。";

/// 戦略工程の LLM 呼び出し。**キーが欠けていたら 1 回だけやり直す。**
///
/// # なぜやり直すのか
/// [`missing_required_keys`] の実測のとおり、長いプロンプトでは
/// スキーマに挙げたキーが化けて返ることがある（工程②の寸法で 36%）。
/// 検証して弾くだけだと、その工程がまるごと失敗して先に進めない。
///
/// やり直しは **1 回だけ**。工程⑦の再生成（`handlers.rs` の
/// `jobgen_hrhacker`）と同じ回数に揃える。2 回目も駄目なら、
/// **欠けたキーの名前を添えて失敗を返す**。
/// 「それっぽい値で埋めない」のはこのリポジトリ共通の方針。
///
/// 2 回目のプロンプトには、化けたキーを名指しで直す指示を足す。
/// 同じプロンプトをそのまま投げ直すより当たる見込みがある
/// （工程⑦の再生成も前回の問題点を足す作りになっている）。
pub(crate) async fn jobgen_llm(
    prompt: &str,
    schema: &Value,
    temperature: f64,
) -> anyhow::Result<Value> {
    jobgen_llm_with_model(prompt, schema, temperature, &gemini_model()).await
}

/// `jobgen_llm` のモデルを指定できる版 (ジャーニーの確認で、混雑のとき別のモデルに切り替える)。
async fn jobgen_llm_with_model(
    prompt: &str,
    schema: &Value,
    temperature: f64,
    model: &str,
) -> anyhow::Result<Value> {
    super::auto::take_call_budget().map_err(|e| anyhow::anyhow!(e))?;
    let key = gemini_api_key();
    anyhow::ensure!(!key.is_empty(), "GEMINI_API_KEY が未設定です");
    let model = model.to_string();

    let first = gemini::generate_json(prompt, Some(schema), &key, &model, temperature).await?;
    let missing = missing_required_keys(schema, &first);
    if missing.is_empty() {
        return Ok(first);
    }
    tracing::warn!(
        "jobgen: 返りに必要なキーが無い（{}）。1 回だけやり直す",
        missing.join(", ")
    );

    let retry_prompt = format!(
        "{prompt}\n\n         # 前回の出力の問題点（必ず直すこと）\n         次のキーが返りに含まれていませんでした: {keys}\n         キー名は 1 文字も変えずに、上の指定どおりに出力してください。",
        keys = missing.join(" / ")
    );
    let second = gemini::generate_json(&retry_prompt, Some(schema), &key, &model, temperature)
        .await
        .unwrap_or(Value::Null);
    let missing2 = missing_required_keys(schema, &second);
    if missing2.is_empty() {
        tracing::info!("jobgen: やり直しで揃った");
        return Ok(second);
    }

    // 欠けが少ないほうを見るが、どちらも欠けているなら失敗として返す。
    // 中途半端な形を先の工程へ流すと、そこで無言に欠落する。
    let worse = if missing2.len() < missing.len() {
        &missing2
    } else {
        &missing
    };
    anyhow::bail!(
        "LLM の返りに必要なキーがありません（2 回試行）: {}。\
         キー名が化けている可能性があります",
        worse.join(", ")
    )
}

/// jobgen 用認証: APIトークン一致なら通し、なければ HR_HR セッション認証へ委ねる。
///
/// - env `API_AUTH_TOKEN` 設定時、`X-Api-Token` または `Authorization: Bearer` の一致で通す
///   (掲載点検スクリプト等の自動化クライアント向け。ユーザー決定: 生成系もトークン併用)
/// - トークン不一致・未提示はセッション認証 (CSRF 検査込み) にフォールバック。
///   ブラウザ利用者はログイン済みセッションでそのまま使える
/// - `API_AUTH_TOKEN` 未設定ならトークン経路は存在しない (セッション認証のみ)
pub async fn jobgen_auth_middleware(
    session: tower_sessions::Session,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let expected = std::env::var("API_AUTH_TOKEN").unwrap_or_default();
    if !expected.is_empty() {
        let headers = request.headers();
        let provided = headers
            .get("x-api-token")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .or_else(|| {
                headers
                    .get(axum::http::header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.strip_prefix("Bearer "))
                    .map(str::to_string)
            });
        if provided.as_deref() == Some(expected.as_str()) {
            return next.run(request).await;
        }
    }
    if let Err(msg) = crate::check_csrf(&request) {
        return (
            axum::http::StatusCode::FORBIDDEN,
            format!("Forbidden: {}", msg),
        )
            .into_response();
    }
    crate::auth::require_auth(session, request, next).await
}

use axum::response::IntoResponse;

/// `POST /api/jobgen/competitive-analyze` — 戦略選択前の競合比較。
pub async fn jobgen_competitive_analyze(Json(body): Json<Value>) -> Json<Value> {
    let client = body_str(&body, "client_job");
    if client.trim().chars().count() < 20 {
        return Json(json!({"status":"error","message":"顧客求人を20文字以上入力してください。"}));
    }
    let competitors: Vec<String> = body
        .get("competitors")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(10)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if competitors.is_empty() {
        return Json(json!({"status":"error","message":"競合求人を1件以上入力してください。"}));
    }
    let excerpt = |text: &str, limit: usize| text.chars().take(limit).collect::<String>();
    let competitor_text = competitors
        .iter()
        .enumerate()
        .map(|(i, text)| format!("## 競合求人{}\n{}", i + 1, excerpt(text, 2500)))
        .collect::<Vec<_>>()
        .join("\n\n");
    let prompt = format!(
        r#"あなたは採用コンサルタントです。採用戦略を選ぶ前に、顧客求人と登録された競合求人を比較してください。

# ルール
- 書かれている事実だけを使い、推測で条件を補わない。
- 各競合求人を個別に比較し、参照先を必ず「競合求人1」のように明示する。
- 「有利・不利」は比較できる事実がある場合だけ記載し、それ以外は「確認できない」とする。
- 給与、休日・時間、応募条件、仕事内容、勤務地・通勤、教育、福利厚生、訴求表現を確認する。
- 年齢・性別・MBTIタイプで人物を決めつけない。
- この段階では求人を書き直さず、戦略候補を考える材料だけを返す。

# 顧客求人
{client}

# 競合求人
{competitors}"#,
        client = excerpt(&client, 7000),
        competitors = competitor_text
    );
    let schema = json!({
        "type":"object","properties":{
            "competitor_rows":{"type":"array","items":{"type":"object","properties":{
                "competitor":{"type":"string"},"dimension":{"type":"string"},
                "client_value":{"type":"string"},"competitor_value":{"type":"string"},
                "assessment":{"type":"string"},"source_note":{"type":"string"}
            },"required":["competitor","dimension","client_value","competitor_value","assessment","source_note"]}},
            "common_patterns":{"type":"array","items":{"type":"string"}},
            "client_strengths":{"type":"array","items":{"type":"string"}},
            "client_gaps":{"type":"array","items":{"type":"string"}},
            "strategy_questions":{"type":"array","items":{"type":"string"}}
        },
        "required":["competitor_rows","common_patterns","client_strengths","client_gaps","strategy_questions"]
    });
    match jobgen_llm(&prompt, &schema, 0.2).await {
        Ok(result) => Json(json!({"status":"ok","result":result})),
        Err(error) => Json(json!({"status":"error","message":error.to_string()})),
    }
}

/// `POST /api/jobgen/competitive-generate` — 競合比較ベータ専用の差別化求人生成。
///
/// 競合求人は比較材料としてのみ使用し、生成文の事実根拠は顧客求人に限定する。
pub async fn jobgen_competitive_generate(Json(body): Json<Value>) -> Json<Value> {
    let client = body_str(&body, "client_job");
    if client.trim().chars().count() < 20 {
        return Json(json!({"status":"error","message":"顧客求人を20文字以上入力してください。"}));
    }
    let competitors: Vec<String> = body
        .get("competitors")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(10)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if competitors.is_empty() {
        return Json(json!({"status":"error","message":"競合求人を1件以上入力してください。"}));
    }
    let strategy = body.get("strategy").cloned().unwrap_or(Value::Null);
    let movable = body.get("movable").cloned().unwrap_or_else(|| json!([]));
    let notes = body_str(&body, "notes");
    let excerpt = |text: &str, limit: usize| text.chars().take(limit).collect::<String>();
    let competitor_text = competitors
        .iter()
        .enumerate()
        .map(|(i, text)| format!("## 競合求人{}\n{}", i + 1, excerpt(text, 2500)))
        .collect::<Vec<_>>()
        .join("\n\n");
    let prompt = format!(
        r#"あなたは採用コンサルタントです。選択済みの採用戦略に沿って、顧客求人を差別化して書き直してください。

# 最重要ルール
- 労働条件・数値・制度・仕事内容の事実根拠は「顧客求人」だけに限定する。
- 競合求人は比較と重複回避にだけ使い、競合固有の条件・表現・制度を顧客求人へ移さない。
- 原文で確認できない内容は生成せず、client_questions に確認事項として出す。
- 給与や休日で負けている場合も隠したり誇張したりしない。
- 年齢・性別・MBTIタイプを応募条件や人物評価に使わない。
- 「必ず」「業界最高」など根拠のない断定をしない。
- 競合求人ごとの差を確認し、複数社に共通する傾向と一社だけの特徴を混同しない。
- 条件そのものを変えた箇所と、同じ事実の伝え方だけを変えた箇所を明確に区別する。
- どの設計判断も、顧客求人にある根拠と結びつける。判断できない場合は「確認できない」とする。

# 選択戦略
{strategy}

# 変更を検討できる条件
{movable}

# その他の制約・補足
{notes}

# 顧客求人（生成事実の唯一の根拠）
{client}

# 競合求人（比較専用）
{competitors}

# 出力
求人タイトル、冒頭文、求人本文を作る。求人本文は「この仕事について」「具体的な仕事内容」「この求人が合う可能性のある人」「条件・働き方」の順で、原文に根拠がない節は無理に埋めない。
comparison_rows には、比較軸ごとに顧客求人の元の状態、競合求人の傾向、今回の設計判断、その判断に使った顧客求人の根拠を返す。competitor_pattern では「競合求人1・2」のように参照先を明示し、確認できない傾向を作らない。
before_after には、元求人から実際に変えた箇所だけを、変更前・変更後・理由・変更種別（「条件変更」または「表現変更」）に分けて返す。
avoided_overlap には、競合と重なるため主軸にしなかった訴求と参照した競合求人番号を返す。
差別化ポイント、顧客への確認事項、注意事項も分けて返す。"#,
        strategy = strategy,
        movable = movable,
        notes = excerpt(&notes, 1500),
        client = excerpt(&client, 7000),
        competitors = competitor_text,
    );
    let schema = json!({
        "type":"object",
        "properties":{
            "strategy_summary":{"type":"string"},
            "persona":{"type":"string"},
            "title":{"type":"string"},
            "lead":{"type":"string"},
            "job_body":{"type":"string"},
            "comparison_rows":{"type":"array","items":{"type":"object","properties":{
                "dimension":{"type":"string"},"client_original":{"type":"string"},
                "competitor_pattern":{"type":"string"},"design_decision":{"type":"string"},
                "client_evidence":{"type":"string"}
            },"required":["dimension","client_original","competitor_pattern","design_decision","client_evidence"]}},
            "before_after":{"type":"array","items":{"type":"object","properties":{
                "aspect":{"type":"string"},"before":{"type":"string"},"after":{"type":"string"},
                "reason":{"type":"string"},"change_type":{"type":"string"}
            },"required":["aspect","before","after","reason","change_type"]}},
            "avoided_overlap":{"type":"array","items":{"type":"string"}},
            "differentiation_points":{"type":"array","items":{"type":"string"}},
            "client_questions":{"type":"array","items":{"type":"string"}},
            "caveats":{"type":"array","items":{"type":"string"}}
        },
        "required":["strategy_summary","persona","title","lead","job_body","comparison_rows","before_after","avoided_overlap","differentiation_points","client_questions","caveats"]
    });
    match jobgen_llm(&prompt, &schema, 0.6).await {
        Ok(mut result) => {
            // 仕上げの一連 (12-17: 自動作成と同じ)。選んだ戦略とペルソナに向けて書き直す。
            let mut finish_info = Value::Null;
            if let (Some(mm), Ok(ng)) = (crate::job_gen::finish::minimax(), load_ng_rules()) {
                let given = format!(
                    "選んだ戦略: {}\n打ち出しの要約: {}\n主な対象: {}",
                    strategy,
                    result
                        .get("strategy_summary")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    result.get("persona").and_then(Value::as_str).unwrap_or("")
                );
                let (brief, _) =
                    crate::job_gen::finish::brief_for(&mm, &client, "", &given, true).await;
                let fields = vec![
                    (
                        "/title".to_string(),
                        "求人タイトル".to_string(),
                        Some(60),
                        true,
                    ),
                    ("/lead".to_string(), "冒頭文".to_string(), None, true),
                    (
                        "/job_body".to_string(),
                        "求人本文 (条件の節を含む)".to_string(),
                        None,
                        true,
                    ),
                ];
                let no_extra = crate::job_gen::finish::no_extra();
                finish_info = crate::job_gen::finish::finish_json(
                    &mm,
                    &client,
                    &brief,
                    &mut result,
                    &fields,
                    &ng,
                    &no_extra,
                )
                .await;
            }
            let texts = ["title", "lead", "job_body"]
                .iter()
                .filter_map(|key| result.get(*key).and_then(Value::as_str).map(str::to_string))
                .collect::<Vec<_>>();
            let (ng, expression, ng_review) = ng_and_expression_gate(&texts);
            let (numbers, number_check, number_review) = number_gate(&client, &texts);
            Json(json!({
                "status":"ok", "result":result,
                "ng_violations":ng, "expression_warnings":expression,
                "number_violations":numbers, "number_check":number_check,
                "review_required":ng_review || number_review,
                "finish":finish_info
            }))
        }
        Err(error) => Json(json!({"status":"error","message":error.to_string()})),
    }
}

/// `POST /api/jobgen/journey-diagnose` — 3入力からペルソナ別採用ジャーニーを診断。
///
/// 入力:
/// - 顧客求人 (HTML またはテキスト)
/// - 競合求人 CSV (base64)
/// - Google ビジネスプロフィール等の口コミ CSV (base64、星評価不要)
///
/// 求人の不変条件、CSV件数、給与分布、人気タグ、口コミ本文の有無はコードで確定する。
/// LLM は事実抽出後のペルソナ・検索行動・離脱仮説・対策生成にだけ使用する。
#[allow(dead_code)]
async fn jobgen_journey_diagnose_legacy(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let raw_client = body_str(&body, "client_job");
    if raw_client.len() > 5 * 1024 * 1024 {
        return Json(json!({
            "status":"error",
            "message":"顧客求人は5MB以内のHTMLまたはテキストを指定してください。"
        }));
    }
    if raw_client.trim().chars().count() < 20 {
        return Json(json!({
            "status":"error",
            "message":"顧客求人を20文字以上入力するか、求人HTMLを選択してください。"
        }));
    }
    let client_kind = body_str(&body, "client_kind");
    let input_kind = if client_kind == "html" {
        inputs::InputKind::Html
    } else {
        inputs::InputKind::FreeText
    };
    let normalized = match inputs::normalize(input_kind, Some(raw_client), None, None).await {
        Ok(mut jobs) if !jobs.is_empty() => jobs.remove(0),
        Ok(_) => {
            return Json(json!({
                "status":"error",
                "message":"顧客求人から本文を取得できませんでした。"
            }))
        }
        Err(error) => {
            return Json(json!({"status":"error","message":error.to_string()}));
        }
    };
    if normalized.source_text.trim().chars().count() < 20 {
        return Json(json!({
            "status":"error",
            "message":"顧客求人から分析可能な本文を取得できませんでした。"
        }));
    }

    let competitor_bytes =
        match journey::decode_csv_base64(&body_str(&body, "competitor_csv_base64"), "競合求人CSV")
        {
            Ok(bytes) => bytes,
            Err(message) => return Json(json!({"status":"error","message":message})),
        };
    let review_bytes =
        match journey::decode_csv_base64(&body_str(&body, "review_csv_base64"), "口コミCSV") {
            Ok(bytes) => bytes,
            Err(message) => return Json(json!({"status":"error","message":message})),
        };

    let competitor_filename = body_str(&body, "competitor_filename");
    let review_filename = body_str(&body, "review_filename");
    let competitor_captured_at = optional_body_str(&body, "competitor_captured_at");
    let review_captured_at = optional_body_str(&body, "review_captured_at");
    let employer_note = body_str(&body, "employer_note");

    let competitor = match journey::summarize_competitor_csv(
        &competitor_bytes,
        if competitor_filename.is_empty() {
            "競合求人.csv"
        } else {
            &competitor_filename
        },
        competitor_captured_at,
    ) {
        Ok(summary) => summary,
        Err(message) => {
            return Json(json!({
                "status":"error",
                "message":format!("競合求人CSVを解析できません: {message}")
            }))
        }
    };
    let reviews = match journey::summarize_review_csv(
        &review_bytes,
        if review_filename.is_empty() {
            "口コミ.csv"
        } else {
            &review_filename
        },
        review_captured_at,
    ) {
        Ok(summary) => summary,
        Err(message) => {
            return Json(json!({
                "status":"error",
                "message":format!("口コミCSVを解析できません: {message}")
            }))
        }
    };

    // 顧客求人の条件は既存の引用照合ゲートを必ず通す。
    let fact_prompt = fact_extract::build_extract_prompt(&normalized.source_text);
    let fact_raw = match jobgen_llm(&fact_prompt, &fact_extract::response_schema(), 0.0).await {
        Ok(value) => value,
        Err(error) => {
            return Json(json!({
                "status":"error",
                "message":format!("顧客求人の事実抽出に失敗しました: {error}")
            }))
        }
    };
    let facts = fact_extract::verify(&normalized.source_text, &fact_raw);
    let facts_value = serde_json::to_value(&facts).unwrap_or_else(|_| json!({}));

    let salary_text = verified_fact_value(&facts, "salary");
    let employment_type = verified_fact_value(&facts, "employment_type");
    let client_salary =
        journey::client_salary_position(&salary_text, &employment_type, &competitor);
    let work_location = verified_fact_value(&facts, "work_location");
    let public_stats = fetch_journey_public_stats(&state, &work_location).await;

    let prompt = journey::build_diagnosis_prompt(
        &normalized.source_text,
        &facts_value,
        &competitor,
        &reviews,
        client_salary.as_ref(),
        &public_stats,
        &employer_note,
    );
    let result = match jobgen_llm(&prompt, &journey::diagnosis_schema(), 0.4).await {
        Ok(value) => value,
        Err(error) => {
            return Json(json!({
                "status":"error",
                "message":format!("ペルソナ・採用ジャーニー診断に失敗しました: {error}")
            }))
        }
    };
    let persona_count = result
        .get("personas")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);

    Json(json!({
        "status":"ok",
        "generated_at":chrono::Utc::now().to_rfc3339(),
        "facts":facts,
        "competitor_summary":competitor,
        "review_summary":reviews,
        "client_salary_position":client_salary,
        "public_stats":public_stats,
        "result":result,
        "review_required":persona_count < 3,
        "notes":{
            "truth_scope":"顧客企業について確定事実として扱うのは、顧客求人から引用照合できた項目だけです。",
            "review_scope":"口コミは求職者が触れ得る外部観測であり、会社の労働実態を断定する根拠にはしません。",
            "persona_scope":"ペルソナと離脱地点は、競合求人・公的統計・職種一般論を組み合わせた検討仮説です。"
        }
    }))
}

/// 貼られた競合求人の本文を素の文章にする。HTML らしければ本文だけを取り出し、
/// 取り出せなければ貼られたままを使う (止めずに続ける)。
async fn competitor_text_plain(raw: &str) -> String {
    let trimmed = raw.trim();
    if !(trimmed.contains("</") || trimmed.to_ascii_lowercase().contains("<html")) {
        return trimmed.to_string();
    }
    match inputs::normalize(
        inputs::InputKind::Html,
        Some(truncate_text(trimmed, 2 * 1024 * 1024)),
        None,
        None,
    )
    .await
    {
        Ok(jobs) if !jobs.is_empty() => jobs
            .iter()
            .map(|job| job.source_text.trim().to_string())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => trimmed.to_string(),
    }
}

/// 画面に出す K 番号の一覧 (本文の全文は返さず、先頭だけ)。
fn competitor_text_overview(items: &[Value]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|item| {
                let content = item.get("content").and_then(Value::as_str).unwrap_or("");
                json!({
                    "source_ref":item.get("source_ref").cloned().unwrap_or(Value::Null),
                    "chars":item.get("chars").cloned().unwrap_or(Value::Null),
                    "csv_ref":item.get("csv_ref").cloned().unwrap_or(Value::Null),
                    "head":content.chars().take(80).collect::<String>()
                })
            })
            .collect(),
    )
}

/// `POST /api/jobgen/journey-diagnose` — 品質優先モードの準備工程。
///
/// 引用照合済みの求人事実、比較可能な競合母集団、口コミ原文を確定してから、
/// 6ペルソナと検索仮説を作る。品質基準を満たすまで後工程用の case_id は発行しない。
/// 1 回の作成で AI を呼べる回数と時間に上限を置き、使った回数を応答とログに残す (12-23 レビュー指摘 8)。
pub async fn jobgen_journey_diagnose(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    with_journey_budget(
        "jobgen_journey_diagnose",
        jobgen_journey_diagnose_inner(State(state), Json(body)),
    )
    .await
}

async fn jobgen_journey_diagnose_inner(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Json<Value> {
    // 顧客求人はテキスト/HTML 貼り付けのほか PDF 添付でも受ける (2026-08-05)。
    // PDF が付いていれば client_kind (html/text) は無視し、PDF のテキスト抽出結果を
    // そのまま既存フロー (事実抽出 → 引用照合) に流す。
    let client_pdf_base64 = body_str(&body, "client_pdf_base64");
    let has_client_pdf = !client_pdf_base64.trim().is_empty();
    let raw_client = body_str(&body, "client_job");
    if !has_client_pdf {
        if raw_client.len() > 5 * 1024 * 1024 {
            return Json(json!({
                "status":"error",
                "message":"顧客求人は5MB以内のHTMLまたはテキストを指定してください。"
            }));
        }
        if raw_client.trim().chars().count() < 20 {
            return Json(json!({
                "status":"error",
                "message":"顧客求人を20文字以上入力するか、求人HTMLを選択してください。"
            }));
        }
    }
    let normalized = if has_client_pdf {
        // base64 長・復号後サイズ・PDF テキスト抽出の失敗はいずれも inputs 側が
        // 具体的な理由付きのエラーにするため、そのまま文面に載せる。
        match inputs::normalize(inputs::InputKind::Pdf, None, None, Some(client_pdf_base64)).await {
            Ok(mut jobs) if !jobs.is_empty() => jobs.remove(0),
            Ok(_) => {
                return Json(json!({
                    "status":"error",
                    "message":"顧客求人PDFを読み取れません: テキストを1件も抽出できませんでした。"
                }))
            }
            Err(error) => {
                return Json(json!({
                    "status":"error",
                    "message":format!("顧客求人PDFを読み取れません: {error}")
                }))
            }
        }
    } else {
        let input_kind = if body_str(&body, "client_kind") == "html" {
            inputs::InputKind::Html
        } else {
            inputs::InputKind::FreeText
        };
        match inputs::normalize(input_kind, Some(raw_client), None, None).await {
            Ok(mut jobs) if !jobs.is_empty() => jobs.remove(0),
            Ok(_) => {
                return Json(json!({
                    "status":"error",
                    "message":"顧客求人から本文を取得できませんでした。"
                }))
            }
            Err(error) => return Json(json!({"status":"error","message":error.to_string()})),
        }
    };
    if normalized.source_text.trim().chars().count() < 20 {
        // 画像スキャンPDFはテキスト層を持たず、抽出結果がほぼ空になる。
        // 貼り付け入力と原因が違うので、PDF のときは対処が分かる文面にする。
        let message = if has_client_pdf {
            "顧客求人PDFを読み取れません: 抽出できた本文が20文字未満です(文字情報を持たない画像PDFの可能性があります。テキスト貼り付けをお試しください)。"
        } else {
            "顧客求人から分析可能な本文を取得できませんでした。"
        };
        return Json(json!({"status":"error","message":message}));
    }

    let competitor_bytes =
        match journey::decode_csv_base64(&body_str(&body, "competitor_csv_base64"), "競合求人CSV")
        {
            Ok(bytes) => bytes,
            Err(message) => return Json(json!({"status":"error","message":message})),
        };
    // 口コミCSVは任意 (2026-08-04)。顧客が Google ビジネスプロフィール等を
    // 持っていないことは普通にあるため、未提供なら空サマリで診断を続行する
    // (R番号・口コミ件数集計が許可根拠から自動的に消える設計に乗る)。
    let review_base64 = body_str(&body, "review_csv_base64");
    let review_bytes = if review_base64.trim().is_empty() {
        None
    } else {
        match journey::decode_csv_base64(&review_base64, "口コミCSV") {
            Ok(bytes) => Some(bytes),
            Err(message) => return Json(json!({"status":"error","message":message})),
        }
    };
    let competitor_filename = body_str(&body, "competitor_filename");
    let review_filename = body_str(&body, "review_filename");
    let competitor_label = if competitor_filename.is_empty() {
        "競合求人.csv"
    } else {
        &competitor_filename
    };
    let review_label = if review_filename.is_empty() {
        "口コミ.csv"
    } else {
        &review_filename
    };
    let competitor_captured_at = optional_body_str(&body, "competitor_captured_at");
    let review_captured_at = optional_body_str(&body, "review_captured_at");
    let employer_note = truncate_text(&body_str(&body, "employer_note"), 2_000);
    let statement_speaker = optional_body_str(&body, "customer_statement_speaker")
        .unwrap_or_else(|| "顧客担当者".to_string());
    let customer_statements = build_customer_statement_evidence(
        &body_str(&body, "customer_statements"),
        optional_body_str(&body, "customer_statement_date").as_deref(),
        &statement_speaker,
    );
    // 人気求人の逆算オプション (2026-08-06)。P番号根拠の組み立ては比較母集団の
    // 確定後に行う (手貼り全文とCSVの人気タグ行を社名照合するため)。
    let popular_raw = body
        .get("popular_jobs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    // 競合求人の本文 (任意、2026-12-17)。HTML は本文だけにしてから K 番号にする。
    let mut competitor_text_inputs = Vec::new();
    for raw in body
        .get("competitor_texts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter_map(Value::as_str)
        .take(journey::COMPETITOR_TEXT_ITEMS_LIMIT * 2)
    {
        competitor_text_inputs.push(competitor_text_plain(raw).await);
    }
    let (mut competitor_texts, competitor_texts_warnings) =
        journey::build_competitor_text_evidence(&competitor_text_inputs);

    let competitor_source_summary = match journey::summarize_competitor_csv(
        &competitor_bytes,
        competitor_label,
        competitor_captured_at.clone(),
    ) {
        Ok(summary) => summary,
        Err(message) => {
            return Json(json!({
                "status":"error",
                "message":format!("競合求人CSVを解析できません: {message}")
            }))
        }
    };
    // 2026-08-04: 口コミCSVは任意入力なので、解析できなくても診断全体は止めない。
    // 添付されたのに使えなかった場合は、その理由を warning として明示したうえで
    // 「未提供」と同じ縮退 (R番号・口コミ件数集計が許可されない) で続行する。
    // 黙って無視はしない — 画面の口コミ欄は「未提供」表示になり、理由が警告に出る。
    let (reviews, review_csv_warning) = match &review_bytes {
        None => (journey::ReviewSummary::not_provided(), None),
        Some(bytes) => {
            match journey::summarize_review_csv(bytes, review_label, review_captured_at) {
                Ok(summary) => (summary, None),
                Err(message) => (
                    journey::ReviewSummary::not_provided(),
                    Some(format!(
                        "口コミCSV「{review_label}」は使用しませんでした。{message}"
                    )),
                ),
            }
        }
    };

    // 1回目: 顧客求人の8項目を抽出し、コードで引用の実在を照合する。
    let fact_prompt = fact_extract::build_extract_prompt(&normalized.source_text);
    let fact_raw = match journey_llm(&fact_prompt, &fact_extract::response_schema(), 0.0).await {
        Ok(value) => value,
        Err(error) => {
            return Json(json!({
                "status":"error",
                "message":format!("顧客求人の事実抽出に失敗しました: {error}")
            }))
        }
    };
    let facts = fact_extract::verify(&normalized.source_text, &fact_raw);
    let facts_value = serde_json::to_value(&facts).unwrap_or_else(|_| json!({}));
    let job_facts = journey::build_job_fact_evidence(&facts_value);

    // P0-3 (2026-08-07): 元求人の内部矛盾を引用ペア付きで検出する。
    // 実例: 正社員表記と1年契約社員スタートの併記、賞与3回実績と2回+決算の食い違い。
    // 検出失敗 (LLMエラー) でも診断は止めない (矛盾ゼロ扱いにはせず notes で明示)。
    let (fact_conflicts, conflict_check_failed) = match journey_llm(
        &fact_extract::build_conflict_prompt(&normalized.source_text),
        &fact_extract::conflict_schema(),
        0.0,
    )
    .await
    {
        Ok(raw) => (
            fact_extract::verify_conflicts(&normalized.source_text, &raw),
            false,
        ),
        Err(error) => {
            tracing::warn!(target: "jobgen_journey", error_kind = ai_error_kind(&error.to_string()), "conflict check failed");
            (Vec::new(), true)
        }
    };
    // 2回目: 比較母集団を選ぶための職種・地域プロフィールだけを抽出する。
    let profile_prompt = journey::build_case_profile_prompt(&normalized.source_text, &facts_value);
    let mut case_profile =
        match journey_llm(&profile_prompt, &journey::case_profile_schema(), 0.0).await {
            Ok(value) => value,
            Err(error) => {
                return Json(json!({
                    "status":"error",
                    "message":format!("比較条件の抽出に失敗しました: {error}")
                }))
            }
        };
    let employment_type = verified_fact_value(&facts, "employment_type");
    let work_location = verified_fact_value(&facts, "work_location");
    let salary_text = verified_fact_value(&facts, "salary");
    apply_verified_profile_fields(&mut case_profile, &employment_type, &work_location);

    let occupation_keywords = case_profile
        .get("occupation_keywords")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let (cohort, competitor) = match journey::build_comparison_cohort(
        &competitor_bytes,
        competitor_label,
        competitor_captured_at,
        &value_text(&case_profile, "job_title"),
        &value_text(&case_profile, "occupation"),
        &occupation_keywords,
        &value_text(&case_profile, "prefecture"),
        &value_text(&case_profile, "municipality"),
        &employment_type,
        &salary_text,
    ) {
        Ok(result) => result,
        Err(message) => {
            return Json(json!({
                "status":"error",
                "message":format!("比較母集団を作成できません: {message}")
            }))
        }
    };

    // 2026-08-04: 比較母集団が成立しない場合でも診断を停止しない。
    // 以前は blocked で全体を止めていたが、「競合CSVが別地域・別職種だった」は
    // 実運用で普通に起きる (実例: 沖縄の消防設備点検 × 川崎のドライバーCSV)。
    // 無関係な求人と給与比較しない原則は、競合由来の根拠 (C番号・競合集計・給与比較)
    // を許可リストから外すことで守り、その事実を警告として明示して続行する。
    let mut cohort = cohort;
    let competitor = if cohort.status == "blocked" {
        cohort.warning = format!(
            "{} 競合比較の根拠なしで診断を続行します（ペルソナ・対策は顧客求人の事実と職種一般仮説に基づきます）。",
            cohort.warning
        )
        .trim()
        .to_string();
        journey::CompetitorSummary::not_comparable(&competitor_source_summary)
    } else {
        match competitor {
            Some(summary) => summary,
            None => {
                return Json(json!({
                    "status":"error",
                    "message":"比較対象求人を集計できませんでした。"
                }))
            }
        }
    };
    // 手貼り全文をCSVの人気タグ行と社名照合し、残り枠を自動候補で埋める
    // (比較不能CSVは候補が空。根拠なし・照合不能の手貼りは警告して除外)。
    let (popular_jobs, popular_warnings) =
        journey::build_popular_job_evidence(&popular_raw, &competitor);
    // 競合CSVに本文の列があれば、比べる範囲の求人の本文で K 番号の残りの枠を埋める。
    let competitor_text_source_note =
        journey::append_csv_competitor_texts(&mut competitor_texts, &competitor_bytes, &competitor);

    let client_salary =
        journey::client_salary_position(&salary_text, &employment_type, &competitor);
    // P1-1 (2026-08-08): 給与の内訳分解 (基本給/固定残業/表示給与)。Apple-to-Apple比較の
    // 前提を明示し、内訳未分解や残業込み表示は比較の注意としてUIに出す。
    let salary_breakdown =
        crate::job_gen::salary_breakdown::analyze(&salary_text, &normalized.source_text);
    let salary_breakdown_value =
        serde_json::to_value(&salary_breakdown).unwrap_or_else(|_| json!({}));
    // Canonical Fact Ledger: 以降の全ゲート (ペルソナ照合・断定・Claim・Coverage) は
    // 原文の独自解釈ではなくこの台帳に対して照合する。
    let (fact_ledger, ledger_text) = journey::build_fact_ledger(
        &normalized.source_text,
        &facts_value,
        &salary_breakdown_value,
    );
    let public_stats = fetch_journey_public_stats(&state, &work_location).await;
    let mut allowed_evidence_refs = journey::allowed_evidence_refs(
        &job_facts,
        &customer_statements,
        &competitor,
        &reviews,
        &popular_jobs,
    );
    allowed_evidence_refs.extend(
        competitor_texts
            .iter()
            .filter_map(|item| item.get("source_ref").and_then(Value::as_str))
            .map(str::to_string),
    );
    if client_salary.is_some() {
        allowed_evidence_refs.insert("給与比較".to_string());
    }
    if public_stats
        .get("available")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        allowed_evidence_refs.insert("公的統計".to_string());
    }

    // 3回目以降: 6ペルソナと検索仮説。構造不備は最大2回まで自動補修する。
    let prepare_prompt = journey::build_prepare_prompt(
        &case_profile,
        &job_facts,
        &customer_statements,
        &competitor,
        &cohort,
        &reviews,
        client_salary.as_ref(),
        &public_stats,
        &employer_note,
        &popular_jobs,
        &allowed_evidence_refs,
    ) + &journey::competitor_text_prompt_block(&competitor_texts);
    let prepare_schema = journey::prepare_schema_with_evidence_refs(&allowed_evidence_refs);
    let mut llm_calls = 3;
    let mut result =
        match journey_prepare_llm(&prepare_prompt, &prepare_schema, 0.25, None, &[], 0).await {
            Ok(value) => value,
            Err(error) => {
                return Json(json!({
                    "status":"error",
                    "message":format!("ペルソナと検索仮説の生成に失敗しました: {error}")
                }))
            }
        };
    journey::normalize_evidence_aliases(&mut result);
    set_case_profile(&mut result, &case_profile);
    let mut quality_issues =
        journey::validate_prepare_result(&result, &allowed_evidence_refs, &ledger_text);
    if !quality_issues.is_empty() {
        tracing::warn!(
            target: "jobgen_journey",
            attempt = 0,
            issues = quality_issues.len(),
            "prepare quality gate requested repair"
        );
    }
    for round in 0..2 {
        if quality_issues.is_empty() {
            break;
        }
        result = match journey_prepare_llm(
            &prepare_prompt,
            &prepare_schema,
            0.1,
            Some(&result),
            &quality_issues,
            round,
        )
        .await
        {
            Ok(value) => value,
            Err(error) => {
                quality_issues.push(format!("自動補修APIに失敗しました: {error}"));
                break;
            }
        };
        llm_calls += 1;
        journey::normalize_evidence_aliases(&mut result);
        set_case_profile(&mut result, &case_profile);
        quality_issues =
            journey::validate_prepare_result(&result, &allowed_evidence_refs, &ledger_text);
        if !quality_issues.is_empty() {
            tracing::warn!(
                target: "jobgen_journey",
                issues = quality_issues.len(),
                "prepare quality gate still failing after repair"
            );
        }
    }

    if !quality_issues.is_empty() {
        return Json(json!({
            "status":"ok",
            "phase":"quality_blocked",
            "generated_at":chrono::Utc::now().to_rfc3339(),
            "facts":facts,
            "job_fact_evidence":job_facts,
            "customer_statement_evidence":customer_statements,
            "case_profile":case_profile,
            "competitor_source_summary":competitor_source_summary,
            "competitor_summary":competitor,
            "comparison_cohort":cohort,
            "review_summary":reviews,
            "review_csv_warning":review_csv_warning,
            "fact_conflicts":fact_conflicts,
            "conflict_check_failed":conflict_check_failed,
            "popular_job_evidence":popular_jobs,
            "popular_jobs_warnings":popular_warnings,
            "competitor_text_evidence":competitor_text_overview(&competitor_texts),
            "competitor_texts_warnings":competitor_texts_warnings,
            "competitor_text_source_note":competitor_text_source_note,
            "client_salary_position":client_salary,
            "salary_breakdown":salary_breakdown_value,
            "fact_ledger":fact_ledger.clone(),
            "public_stats":public_stats,
            "result":result,
            "quality_gate":{"passed":false,"issues":quality_issues},
            "review_required":true,
            "llm_calls":llm_calls
        }));
    }

    let case_id = uuid::Uuid::new_v4().to_string();
    {
        let mut store = journey_case_store().lock().await;
        store.retain(|_, value| value.created_at.elapsed() < JOURNEY_CASE_TTL);
        store.insert(
            case_id.clone(),
            PreparedJourneyCase {
                created_at: Instant::now(),
                case_profile: case_profile.clone(),
                job_facts: job_facts.clone(),
                customer_statements: customer_statements.clone(),
                competitor: competitor.clone(),
                reviews: reviews.clone(),
                popular_jobs: popular_jobs.clone(),
                competitor_texts: competitor_texts.clone(),
                fact_conflicts: fact_conflicts.clone(),
                client_salary_position: serde_json::to_value(&client_salary).unwrap_or(Value::Null),
                client_job_source: truncate_text(&normalized.source_text, 8_000),
                salary_breakdown: salary_breakdown_value.clone(),
                fact_ledger: fact_ledger.clone(),
                ledger_text: ledger_text.clone(),
                facts_value: facts_value.clone(),
                cohort_value: serde_json::to_value(&cohort).unwrap_or(Value::Null),
                note_drafts: Vec::new(),
                posting_drafts: Vec::new(),
                posting_pending: false,
                verified_holidays: verified_fact_value(&facts, "holidays"),
                verified_required_qualifications: verified_fact_value(
                    &facts,
                    "required_qualifications",
                ),
                public_stats: public_stats.clone(),
                prepare_result: result.clone(),
                persona_details: HashMap::new(),
                allowed_evidence_refs,
                keyword_metrics_by_persona: HashMap::new(),
                keyword_metrics_by_query: HashMap::new(),
                keyword_completed_personas: HashSet::new(),
                keyword_measurement_status: None,
                keyword_suggestions: Vec::new(),
                keyword_suggestions_fetched: false,
            },
        );
    }

    // ready 以外 (limited=小標本 / blocked=縮退続行)・口コミCSVや人気求人の入力が
    // 使えなかった場合はコンサル確認を促す
    let review_required = cohort.status != "ready"
        || review_csv_warning.is_some()
        || !popular_warnings.is_empty()
        || !competitor_texts_warnings.is_empty();
    Json(json!({
        "status":"ok",
        "phase":"prepared",
        "case_id":case_id,
        "case_expires_in_minutes":30,
        "generated_at":chrono::Utc::now().to_rfc3339(),
        "facts":facts,
        "job_fact_evidence":job_facts,
        "customer_statement_evidence":customer_statements,
        "case_profile":case_profile,
        "competitor_source_summary":competitor_source_summary,
        "competitor_summary":competitor,
        "comparison_cohort":cohort,
        "review_summary":reviews,
        "review_csv_warning":review_csv_warning,
        "fact_conflicts":fact_conflicts,
        "conflict_check_failed":conflict_check_failed,
        "popular_job_evidence":popular_jobs,
        "popular_jobs_warnings":popular_warnings,
        "competitor_text_evidence":competitor_text_overview(&competitor_texts),
        "competitor_texts_warnings":competitor_texts_warnings,
            "competitor_text_source_note":competitor_text_source_note,
        "client_salary_position":client_salary,
        "salary_breakdown":salary_breakdown_value,
        "fact_ledger":fact_ledger,
        "public_stats":public_stats,
        "result":result,
        "quality_gate":{"passed":true,"issues":[]},
        "review_required":review_required,
        "llm_calls":llm_calls,
        "notes":{
            "truth_scope":"顧客企業について確定事実として扱うのは、顧客求人から引用照合できた項目と顧客発言だけです。",
            "review_scope":"口コミは求職者が触れ得る外部観測であり、会社の労働実態を断定する根拠にはしません。",
            "persona_scope":"ペルソナと離脱地点は、比較母集団・公的統計・職種一般論を組み合わせた検討仮説です。"
        }
    }))
}

/// 関連語候補の種にする代表検索語の上限。Google広告への問い合わせを1回に抑えるため少数に絞る。
const JOURNEY_SUGGESTION_SEED_LIMIT: usize = 3;
/// 画面に出す関連語候補の上限。
const JOURNEY_SUGGESTION_LIMIT: usize = 12;

/// 関連語候補の種になる代表検索語を選ぶ。
///
/// 準備結果の先頭にある（＝最重要の）ペルソナから importance 高→中→低 の順に数語だけ取り、
/// 全検索語を種にしないことで Google広告への問い合わせを1リクエストに保つ。
pub(crate) fn journey_suggestion_seeds(personas: &[Value], limit: usize) -> Vec<String> {
    fn importance_rank(query: &Value) -> u8 {
        match query
            .get("importance")
            .and_then(Value::as_str)
            .map(str::trim)
        {
            Some("高") => 0,
            Some("中") => 1,
            _ => 2,
        }
    }
    for persona in personas {
        let mut queries = persona
            .get("search_queries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // sort_by_key は安定ソートなので、同じ重要度の中では元の並び順が保たれる。
        queries.sort_by_key(importance_rank);
        let mut seeds: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        for query in &queries {
            let Some(text) = query.get("query").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if text.is_empty() || !seen.insert(text.to_string()) {
                continue;
            }
            seeds.push(text.to_string());
            if seeds.len() >= limit {
                break;
            }
        }
        if !seeds.is_empty() {
            return seeds;
        }
    }
    Vec::new()
}

/// suggest 応答から画面が読む `{keyword, avg_monthly}` だけを取り出す。
///
/// 既に検索需要表へ出している語は候補から除く。status が ok 以外なら空配列。
pub(crate) fn journey_suggestions_from_response(
    response: &Value,
    exclude: &HashSet<String>,
    limit: usize,
) -> Vec<Value> {
    if response.get("status").and_then(Value::as_str) != Some("ok") {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    response
        .get("suggestions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let keyword = item.get("keyword").and_then(Value::as_str).map(str::trim)?;
            if keyword.is_empty() || exclude.contains(keyword) || !seen.insert(keyword.to_string())
            {
                return None;
            }
            Some(json!({
                "keyword":keyword,
                "avg_monthly":item.get("avg_monthly").cloned().unwrap_or(Value::Null),
            }))
        })
        .take(limit)
        .collect()
}

/// 関連語候補を Google広告から取得する。
///
/// 戻り値 `None` は「取得を試していない」（種なし・入力組み立て失敗・資格情報未設定）。
/// 取得に失敗した場合は `Some(空配列)` を返し、診断本体は止めない。
async fn fetch_journey_suggestions(
    seeds: &[String],
    region: &str,
    exclude: &HashSet<String>,
) -> Option<Vec<Value>> {
    if seeds.is_empty() {
        return None;
    }
    let query = serde_json::from_value::<crate::media_engine::handlers::SuggestQuery>(json!({
        "seed":seeds.join("\n"),
        "region":region,
        "limit":JOURNEY_SUGGESTION_LIMIT,
        "noise_floor":0,
        "exclude_brand":false
    }))
    .ok()?;
    // 地域解決1 + キーワードアイデア1 + 再試行分を、検索需要取得と同じ枠で予約する。
    acquire_journey_google_ads_budget().await;
    let Json(response) = crate::media_engine::handlers::suggest_endpoint(Query(query)).await;
    finish_journey_google_ads_budget().await;
    if response.get("status").and_then(Value::as_str) == Some("missing_credentials") {
        return None;
    }
    Some(journey_suggestions_from_response(
        &response,
        exclude,
        JOURNEY_SUGGESTION_LIMIT,
    ))
}

/// `POST /api/jobgen/journey-keywords` — 準備済みペルソナの検索需要をサーバー側で取得する。
///
/// ブラウザから検索量を受け取らず、既存の Google Ads API ハンドラをサーバー内で呼び、
/// case store に保存した値だけを後続の詳細生成へ渡す。
pub async fn jobgen_journey_keywords(Json(body): Json<Value>) -> Json<Value> {
    let case_id = body_str(&body, "case_id");
    let requested_persona_ids = body
        .get("persona_ids")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if case_id.is_empty() || requested_persona_ids.is_empty() {
        return Json(json!({
            "status":"error",
            "message":"準備済みケースと検索需要を確認するペルソナを指定してください。"
        }));
    }
    let requested_persona_ids = requested_persona_ids.into_iter().collect::<HashSet<_>>();
    if requested_persona_ids.len() > journey::REQUIRED_PERSONA_COUNT {
        return Json(json!({
            "status":"error",
            "message":"指定できるペルソナ数を超えています。"
        }));
    }

    // 二重クリックや同時セッションを直列化する。待機後にstoreを読み直すため、
    // 同一case・personaの先行取得結果は外部APIを再実行せず再利用できる。
    let _fetch_guard = journey_keyword_fetch_lock().lock().await;
    let prepared = {
        let mut store = journey_case_store().lock().await;
        store.retain(|_, value| value.created_at.elapsed() < JOURNEY_CASE_TTL);
        store.get(&case_id).cloned()
    };
    let Some(prepared) = prepared else {
        return Json(json!({
            "status":"error",
            "message":"準備データの有効期限が切れました。最初の分析からやり直してください。"
        }));
    };
    let all_personas = prepared
        .prepare_result
        .get("personas")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let personas = all_personas
        .into_iter()
        .filter(|persona| {
            persona
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| requested_persona_ids.contains(id))
        })
        .collect::<Vec<_>>();
    if personas.len() != requested_persona_ids.len() {
        return Json(json!({
            "status":"error",
            "message":"準備結果に存在しないペルソナが含まれています。"
        }));
    }

    let mut query_order = Vec::new();
    let mut seen_queries = HashSet::new();
    for persona in &personas {
        for query in persona
            .get("search_queries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(query) = query.get("query").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if !query.is_empty() && seen_queries.insert(query.to_string()) {
                query_order.push(query.to_string());
            }
        }
    }
    // 上限はペルソナ数×検索語最大数に連動させる (2026-08-06: 32固定のままだと
    // 6ペルソナ×最大8語=48語の全選択で工程4が止まる回帰があった)
    let query_limit = journey::REQUIRED_PERSONA_COUNT * journey::REQUIRED_SEARCH_QUERY_MAX;
    if query_order.is_empty() || query_order.len() > query_limit {
        return Json(json!({
            "status":"error",
            "message":format!("検索需要の確認対象が1〜{query_limit}件になるよう、ペルソナを作り直してください。")
        }));
    }
    if requested_persona_ids
        .iter()
        .all(|persona_id| prepared.keyword_completed_personas.contains(persona_id))
    {
        let measured_query_count = query_order
            .iter()
            .filter(|query| prepared.keyword_metrics_by_query.contains_key(*query))
            .count();
        return Json(json!({
            "status":"ok",
            "measurement_status":prepared
                .keyword_measurement_status
                .as_deref()
                .unwrap_or("measured"),
            "keywords":query_order
                .iter()
                .filter_map(|query| prepared.keyword_metrics_by_query.get(query).cloned())
                .collect::<Vec<_>>(),
            "requested_query_count":query_order.len(),
            "measured_query_count":measured_query_count,
            "suggestions":prepared.keyword_suggestions.clone(),
            "source":"Google広告 Keyword Planner API（サーバー取得）",
            "cache":"case"
        }));
    }
    let personas_to_fetch = personas
        .iter()
        .filter(|persona| {
            persona
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| !prepared.keyword_completed_personas.contains(id))
        })
        .collect::<Vec<_>>();
    let mut queries_to_fetch = Vec::new();
    let mut seen_to_fetch = HashSet::new();
    for persona in &personas_to_fetch {
        for query in persona
            .get("search_queries")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(query) = query.get("query").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if !query.is_empty() && seen_to_fetch.insert(query.to_string()) {
                queries_to_fetch.push(query.to_string());
            }
        }
    }
    if queries_to_fetch.is_empty() {
        return Json(json!({
            "status":"error",
            "message":"未取得ペルソナの検索語を確認できませんでした。"
        }));
    }

    let region = [
        prepared
            .case_profile
            .get("prefecture")
            .and_then(Value::as_str)
            .unwrap_or(""),
        prepared
            .case_profile
            .get("municipality")
            .and_then(Value::as_str)
            .unwrap_or(""),
    ]
    .into_iter()
    .filter(|value| !value.trim().is_empty())
    .collect::<Vec<_>>()
    .join(" ");
    let mut fetched_by_query = prepared.keyword_metrics_by_query.clone();
    let mut measurement_status = "measured";
    let query = serde_json::from_value::<crate::media_engine::handlers::KeywordsQuery>(json!({
        "kw":queries_to_fetch.join("\n"),
        "region":region,
        "noise_floor":0,
        "months":12
    }));
    let query = match query {
        Ok(value) => value,
        Err(_) => {
            return Json(json!({
                "status":"error",
                "message":"検索需要APIの入力を組み立てられませんでした。"
            }))
        }
    };
    // 1回の検索需要取得を、地域解決1 + 履歴指標1 + 最大3再試行の5要求として予約する。
    acquire_journey_google_ads_budget().await;
    let Json(response) = crate::media_engine::handlers::keywords_endpoint(Query(query)).await;
    // 予約枠をAPI完了時刻へ更新し、429再試行が長引いても完了後60秒は枠を保持する。
    finish_journey_google_ads_budget().await;
    match response.get("status").and_then(Value::as_str) {
        Some("ok") => {
            for metric in response
                .get("keywords")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(keyword) = metric
                    .get("keyword")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|keyword| seen_queries.contains(*keyword))
                {
                    fetched_by_query.insert(keyword.to_string(), metric.clone());
                }
            }
        }
        Some("missing_credentials") => {
            measurement_status = "missing_credentials";
        }
        other => {
            // 2026-08-07: ここでエラー返却すると工程5へ一切進めなくなる実害が出た
            // (実運用報告「検索ボリュームの取得から動かず先に進まない」)。
            // 検索量は診断の補助情報なので、理由を明示して未取得のまま縮退続行する。
            // keyword_completed_personas は立てないので、再実行すれば取得を再試行できる。
            let reason = response
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("原因不明のエラー");
            tracing::warn!(
                target: "jobgen_journey",
                status = ?other,
                reason = %reason,
                "keyword fetch failed; continuing without measurements"
            );
            measurement_status = "fetch_failed";
        }
    }

    // 関連語候補はケース単位で1回だけ取得し、再取得時はキャッシュを返す。
    let mut suggestions = prepared.keyword_suggestions.clone();
    let mut suggestions_fetched = prepared.keyword_suggestions_fetched;
    if !suggestions_fetched && measurement_status == "measured" {
        let seeds = journey_suggestion_seeds(&personas, JOURNEY_SUGGESTION_SEED_LIMIT);
        if let Some(fetched) = fetch_journey_suggestions(&seeds, &region, &seen_queries).await {
            suggestions = fetched;
            suggestions_fetched = true;
        }
    }

    let mut metrics_by_persona = HashMap::new();
    for persona in &personas {
        let Some(persona_id) = persona.get("id").and_then(Value::as_str) else {
            continue;
        };
        metrics_by_persona.insert(
            persona_id.to_string(),
            journey::build_trusted_keyword_metrics(persona, &fetched_by_query),
        );
    }
    {
        let mut store = journey_case_store().lock().await;
        let Some(stored) = store.get_mut(&case_id) else {
            return Json(json!({
                "status":"error",
                "message":"検索需要の取得中に準備データの有効期限が切れました。"
            }));
        };
        stored.keyword_metrics_by_query = fetched_by_query.clone();
        stored.keyword_metrics_by_persona.extend(metrics_by_persona);
        // fetch_failed のときは完了扱いにしない: 8段階診断へは進めるが、
        // 工程4を再実行すれば検索量の取得をやり直せる
        if measurement_status != "fetch_failed" {
            stored.keyword_completed_personas.extend(
                personas_to_fetch
                    .iter()
                    .filter_map(|persona| persona.get("id").and_then(Value::as_str))
                    .map(str::to_string),
            );
        }
        stored.keyword_measurement_status = Some(measurement_status.to_string());
        stored.keyword_suggestions = suggestions.clone();
        stored.keyword_suggestions_fetched = suggestions_fetched;
    }

    let measured_query_count = query_order
        .iter()
        .filter(|query| fetched_by_query.contains_key(*query))
        .count();
    Json(json!({
        "status":"ok",
        "measurement_status":measurement_status,
        "keywords":query_order
            .iter()
            .filter_map(|query| fetched_by_query.get(query).cloned())
            .collect::<Vec<_>>(),
        "requested_query_count":query_order.len(),
        "measured_query_count":measured_query_count,
        "suggestions":suggestions,
        "source":"Google広告 Keyword Planner API（サーバー取得）",
        "cache":"fresh"
    }))
}

/// `POST /api/jobgen/journey-persona-detail` — 検索実測値を反映して1ペルソナを診断。
/// 1 回の作成で AI を呼べる回数と時間に上限を置き、使った回数を応答とログに残す (12-23 レビュー指摘 8)。
pub async fn jobgen_journey_persona_detail(Json(body): Json<Value>) -> Json<Value> {
    with_journey_budget(
        "jobgen_journey_persona_detail",
        jobgen_journey_persona_detail_inner(Json(body)),
    )
    .await
}

async fn jobgen_journey_persona_detail_inner(Json(body): Json<Value>) -> Json<Value> {
    let case_id = body_str(&body, "case_id");
    let persona_id = body_str(&body, "persona_id");
    if case_id.is_empty() || persona_id.is_empty() {
        return Json(json!({
            "status":"error",
            "message":"準備済みケースとペルソナを指定してください。"
        }));
    }
    let prepared = {
        let mut store = journey_case_store().lock().await;
        store.retain(|_, value| value.created_at.elapsed() < JOURNEY_CASE_TTL);
        store.get(&case_id).cloned()
    };
    let prepared = match prepared {
        Some(value) => value,
        None => {
            return Json(json!({
                "status":"error",
                "message":"準備データの有効期限が切れました。最初の分析からやり直してください。"
            }))
        }
    };
    let persona = prepared
        .prepare_result
        .get("personas")
        .and_then(Value::as_array)
        .and_then(|values| {
            values
                .iter()
                .find(|value| value.get("id").and_then(Value::as_str) == Some(persona_id.as_str()))
        })
        .cloned();
    let persona = match persona {
        Some(value) => value,
        None => {
            return Json(json!({
                "status":"error",
                "message":"準備結果に存在しないペルソナです。"
            }))
        }
    };
    let keyword_metrics = match prepared.keyword_metrics_by_persona.get(&persona_id) {
        Some(value) => value.clone(),
        None => {
            return Json(json!({
                "status":"error",
                "message":"先に選択ペルソナの検索需要を確認してください。"
            }))
        }
    };

    let popular_analysis = prepared
        .prepare_result
        .get("popular_analysis")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let base_prompt = journey::build_persona_detail_prompt(
        &prepared.case_profile,
        &persona,
        &prepared.job_facts,
        &prepared.customer_statements,
        &prepared.competitor,
        &prepared.reviews,
        &prepared.public_stats,
        &keyword_metrics,
        &prepared.popular_jobs,
        &popular_analysis,
        &prepared.allowed_evidence_refs,
    ) + &journey::competitor_text_prompt_block(&prepared.competitor_texts);
    let detail_schema =
        journey::persona_detail_schema_with_evidence_refs(&prepared.allowed_evidence_refs);
    let mut llm_calls = 1;
    let mut result =
        match journey_detail_llm(&base_prompt, &detail_schema, 0.25, None, &[], 0).await {
            Ok(value) => value,
            Err(error) => {
                return Json(json!({
                    "status":"error",
                    "message":format!("8段階ジャーニーの生成に失敗しました: {error}")
                }))
            }
        };
    journey::normalize_evidence_aliases(&mut result);
    journey::clear_general_action_refs(&mut result);
    let mut quality_issues = journey::validate_persona_detail(
        &result,
        &persona,
        &prepared.allowed_evidence_refs,
        &prepared.ledger_text,
    );
    if !quality_issues.is_empty() {
        tracing::warn!(
            target: "jobgen_journey",
            persona_id = %persona_id,
            issues = quality_issues.len(),
            "persona detail quality gate requested repair"
        );
    }
    for round in 0..2 {
        if quality_issues.is_empty() {
            break;
        }
        result = match journey_detail_llm(
            &base_prompt,
            &detail_schema,
            0.1,
            Some(&result),
            &quality_issues,
            round,
        )
        .await
        {
            Ok(value) => value,
            Err(error) => {
                quality_issues.push(format!("自動補修APIに失敗しました: {error}"));
                break;
            }
        };
        llm_calls += 1;
        journey::normalize_evidence_aliases(&mut result);
        journey::clear_general_action_refs(&mut result);
        quality_issues = journey::validate_persona_detail(
            &result,
            &persona,
            &prepared.allowed_evidence_refs,
            &prepared.ledger_text,
        );
        if !quality_issues.is_empty() {
            tracing::warn!(
                target: "jobgen_journey",
                persona_id = %persona_id,
                issues = quality_issues.len(),
                "persona detail quality gate still failing after repair"
            );
        }
    }

    if !quality_issues.is_empty() {
        return Json(json!({
            "status":"ok",
            "phase":"quality_blocked",
            "quality_gate":{"passed":false,"issues":quality_issues},
            "result":result,
            "review_required":true,
            "llm_calls":llm_calls
        }));
    }
    // note記事案などの後工程がサーバー保存値に接地できるよう、ゲート通過済みの
    // 診断結果をケースに保存する (TTL内の再診断は上書き)。
    {
        let mut store = journey_case_store().lock().await;
        if let Some(case) = store.get_mut(&case_id) {
            case.persona_details
                .insert(persona_id.clone(), result.clone());
        }
    }
    Json(json!({
        "status":"ok",
        "phase":"complete",
        "quality_gate":{"passed":true,"issues":[]},
        "result":result,
        "review_required":false,
        "llm_calls":llm_calls
    }))
}

/// `POST /api/jobgen/journey-note-draft` — ペルソナの離脱要因に応えるnote記事案を作る。
/// 8段階診断 (persona-detail) 完了後のみ。外部公開素材のため、本文の数値は確認済み
/// ソースとの機械照合ゲートを通す。
/// 1 回の作成で AI を呼べる回数と時間に上限を置き、使った回数を応答とログに残す (12-23 レビュー指摘 8)。
pub async fn jobgen_journey_note_draft(Json(body): Json<Value>) -> Json<Value> {
    with_journey_budget(
        "jobgen_journey_note_draft",
        jobgen_journey_note_draft_inner(Json(body)),
    )
    .await
}

async fn jobgen_journey_note_draft_inner(Json(body): Json<Value>) -> Json<Value> {
    let case_id = body_str(&body, "case_id");
    // P1-5 (2026-08-08): 記事の単位はペルソナでなく「論点」。topic + persona_ids を受ける。
    // 旧形式 persona_id 単独も後方互換で受ける (topicなし=先頭候補の論点)。
    let topic = body_str(&body, "topic");
    let mut requested_ids: Vec<String> = body
        .get("persona_ids")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let legacy_persona = body_str(&body, "persona_id");
    if requested_ids.is_empty() && !legacy_persona.is_empty() {
        requested_ids.push(legacy_persona);
    }
    if case_id.is_empty() || requested_ids.is_empty() {
        return Json(json!({
            "status":"error",
            "message":"準備済みケースと対象ペルソナを指定してください。"
        }));
    }
    if requested_ids.len() > journey::REQUIRED_PERSONA_COUNT {
        return Json(json!({
            "status":"error",
            "message":"対象ペルソナ数が上限を超えています。"
        }));
    }
    let prepared = {
        let mut store = journey_case_store().lock().await;
        store.retain(|_, value| value.created_at.elapsed() < JOURNEY_CASE_TTL);
        store.get(&case_id).cloned()
    };
    let prepared = match prepared {
        Some(value) => value,
        None => {
            return Json(json!({
                "status":"error",
                "message":"準備データの有効期限が切れました。最初の分析からやり直してください。"
            }))
        }
    };
    let missing: Vec<&String> = requested_ids
        .iter()
        .filter(|id| !prepared.persona_details.contains_key(*id))
        .collect();
    if !missing.is_empty() {
        return Json(json!({
            "status":"error",
            "message":format!(
                "このペルソナの8段階診断がまだ完了していません: {}。工程5の診断を先に実行してください。",
                missing.iter().map(|id| id.as_str()).collect::<Vec<_>>().join("、")
            )
        }));
    }
    let all_personas = prepared
        .prepare_result
        .get("personas")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut personas_with_details = Vec::new();
    let mut persona_queries_all: Vec<String> = Vec::new();
    for id in &requested_ids {
        let Some(persona) = all_personas
            .iter()
            .find(|value| value.get("id").and_then(Value::as_str) == Some(id.as_str()))
        else {
            return Json(json!({
                "status":"error",
                "message":format!("ペルソナ{id}が見つかりません。")
            }));
        };
        for query in persona
            .get("search_queries")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            if let Some(text) = query.get("query").and_then(Value::as_str) {
                let text = text.trim().to_string();
                if !text.is_empty() && !persona_queries_all.contains(&text) {
                    persona_queries_all.push(text);
                }
            }
        }
        personas_with_details.push(json!({
            "persona":persona,
            "journey_detail":prepared.persona_details.get(id)
        }));
    }
    // 論点はサーバー導出の候補 (診断済みリスク) との一致を要求する (捏造防止)
    let detail_refs: Vec<&Value> = requested_ids
        .iter()
        .filter_map(|id| prepared.persona_details.get(id))
        .collect();
    let topic_candidates = journey::note_topic_candidates(&detail_refs);
    let topic = if topic.trim().is_empty() {
        match topic_candidates.first() {
            Some(first) => first.clone(),
            None => {
                return Json(json!({
                    "status":"error",
                    "message":"論点候補がありません。8段階診断を先に完了してください。"
                }))
            }
        }
    } else if topic_candidates
        .iter()
        .any(|candidate| candidate == topic.trim())
    {
        topic.trim().to_string()
    } else {
        return Json(json!({
            "status":"error",
            "message":format!(
                "論点「{}」は診断結果の候補にありません。候補: {}",
                topic.trim(),
                topic_candidates.join(" / ")
            )
        }));
    };
    let popular_analysis = prepared
        .prepare_result
        .get("popular_analysis")
        .cloned()
        .unwrap_or_else(|| json!([]));
    // SEO材料: このペルソナの検索クエリ (実測対象) と検索量、Google広告の関連語候補。
    // primary_keyword とtarget_query はこのクエリ一覧の enum に拘束され、
    // 実在しないキーワードでのSEO設計を機械的に封じる。
    let persona_queries: Vec<String> = persona_queries_all;
    let suggestion_keywords: Vec<String> = prepared
        .keyword_suggestions
        .iter()
        .filter_map(|item| item.get("keyword").and_then(Value::as_str))
        .map(str::to_string)
        .collect();
    let keyword_metrics = Value::Array(
        requested_ids
            .iter()
            .filter_map(|id| prepared.keyword_metrics_by_persona.get(id).cloned())
            .collect(),
    );
    let base_prompt = journey::build_note_draft_prompt(
        &prepared.case_profile,
        &Value::Array(personas_with_details),
        &topic,
        &prepared.fact_conflicts,
        &prepared.job_facts,
        &prepared.customer_statements,
        &prepared.popular_jobs,
        &popular_analysis,
        &keyword_metrics,
        &prepared.keyword_suggestions,
        &prepared.allowed_evidence_refs,
    );
    let schema = journey::note_draft_schema_with_evidence_refs(
        &prepared.allowed_evidence_refs,
        &persona_queries,
    );
    let mut verified_source = journey::note_verified_source_text(
        &prepared.job_facts,
        &prepared.customer_statements,
        &prepared.popular_jobs,
    );
    // 実測の比較データも出典として許可する (相対的な給与主張の根拠)
    verified_source.push_str(&prepared.ledger_text);
    verified_source.push_str(&prepared.client_salary_position.to_string());
    verified_source.push_str(
        &serde_json::to_value(&prepared.competitor.salary_distributions)
            .unwrap_or(Value::Null)
            .to_string(),
    );
    let verified_source = verified_source;
    let mut llm_calls = 1;
    let mut result = match journey_llm(&base_prompt, &schema, 0.3).await {
        Ok(value) => value,
        Err(error) => {
            return Json(json!({
                "status":"error",
                "message":format!("note記事案の生成に失敗しました: {error}")
            }))
        }
    };
    journey::normalize_evidence_aliases(&mut result);
    let conflict_texts = journey::conflict_unconfirmed_texts(&prepared.fact_conflicts);
    // P0-2: ペルソナの希望条件のうち顧客求人から照合できないもの (例: 転勤なし) を
    // soft項目としてゲートに渡し、顧客企業の事実としての断定を防ぐ。
    let unconfirmed_persona_texts =
        journey::unconfirmed_persona_condition_texts(&all_personas, &prepared.ledger_text);
    // P0-2 社名隣接ゲート: 未確認条件語×顧客社名の同一文結合を検査する
    let company_terms =
        journey::company_name_terms(&value_text(&prepared.case_profile, "company_name"));
    let validate_note_full = |value: &Value| -> Vec<String> {
        let mut issues = journey::validate_note_draft(
            value,
            &prepared.allowed_evidence_refs,
            &verified_source,
            &persona_queries,
            &suggestion_keywords,
            &conflict_texts,
            &unconfirmed_persona_texts,
        );
        issues.extend(journey::unconfirmed_company_adjacency_issues(
            &unconfirmed_persona_texts,
            &company_terms,
            &note_draft_audit_text(value),
        ));
        issues
    };
    let mut quality_issues = validate_note_full(&result);
    for _ in 0..2 {
        if quality_issues.is_empty() {
            break;
        }
        tracing::warn!(
            target: "jobgen_journey",
            topic_chars = topic.chars().count(),
            issues = quality_issues.len(),
            "note draft quality gate requested repair"
        );
        let repair_prompt =
            journey::build_detail_repair_prompt(&base_prompt, &result, &quality_issues);
        result = match journey_llm(&repair_prompt, &schema, 0.1).await {
            Ok(value) => value,
            Err(error) => {
                quality_issues.push(format!("自動補修APIに失敗しました: {error}"));
                break;
            }
        };
        llm_calls += 1;
        journey::normalize_evidence_aliases(&mut result);
        quality_issues = validate_note_full(&result);
    }
    if !quality_issues.is_empty() {
        return Json(json!({
            "status":"ok",
            "phase":"quality_blocked",
            "quality_gate":{"passed":false,"issues":quality_issues},
            "result":result,
            "review_required":true,
            "llm_calls":llm_calls
        }));
    }
    // P0-2 LLM層: Claim監査 (出典なし主張の検出と1回補修)
    let mut llm_calls_i64 = llm_calls as i64;
    let (claim_issues, audit_skipped) = run_claim_audit_and_repair(
        "note記事案",
        &base_prompt,
        &schema,
        &mut result,
        &mut llm_calls_i64,
        &verified_source,
        note_draft_audit_text,
        |value| validate_note_full(value),
    )
    .await;
    let llm_calls = llm_calls_i64;
    if !claim_issues.is_empty() {
        return Json(json!({
            "status":"ok",
            "phase":"quality_blocked",
            "quality_gate":{"passed":false,"issues":claim_issues},
            "result":result,
            "review_required":true,
            "llm_calls":llm_calls
        }));
    }
    // A7: 顧客提示用レポートの材料としてゲート通過済みドラフトをケースに保存する
    {
        let mut store = journey_case_store().lock().await;
        if let Some(case) = store.get_mut(&case_id) {
            case.note_drafts.push(result.clone());
        }
    }
    Json(json!({
        "status":"ok",
        "phase":"complete",
        "quality_gate":{"passed":true,"issues":[]},
        "claim_audit_skipped":audit_skipped,
        "topic":topic,
        "topic_candidates":topic_candidates,
        "target_persona_ids":requested_ids,
        "result":result,
        "review_required":false,
        "llm_calls":llm_calls
    }))
}

/// `POST /api/jobgen/journey-posting-draft` — 診断済みペルソナ群の離脱対策を反映した
/// 求人票の訴求原稿を作る (ジャーニー内で一貫完結、2026-08-07)。8段階診断が完了した
/// ペルソナのみ対象。募集要項の事実は画面側が照合済みfactsを直接表示する。
/// A7 (2026-08-10): 顧客提示用レポート。診断済みケースから顧客向けHTMLを決定論生成する。
/// LLMは呼ばない。生成済みドラフトが無いセクションは省略される。
pub async fn jobgen_journey_customer_report(Json(body): Json<Value>) -> Json<Value> {
    let case_id = body_str(&body, "case_id");
    if case_id.is_empty() {
        return Json(json!({"status":"error","message":"case_idが必要です。"}));
    }
    let prepared = {
        let mut store = journey_case_store().lock().await;
        store.retain(|_, value| value.created_at.elapsed() < JOURNEY_CASE_TTL);
        store.get(&case_id).cloned()
    };
    let Some(prepared) = prepared else {
        return Json(json!({
            "status":"error",
            "message":"準備データの有効期限が切れました。最初の分析からやり直してください。"
        }));
    };
    let input = crate::job_gen::customer_report::CustomerReportInput {
        case_profile: &prepared.case_profile,
        facts: &prepared.facts_value,
        fact_ledger: &prepared.fact_ledger,
        salary_breakdown: &prepared.salary_breakdown,
        client_salary_position: &prepared.client_salary_position,
        comparison_cohort: &prepared.cohort_value,
        prepare_result: &prepared.prepare_result,
        fact_conflicts: &prepared.fact_conflicts,
        persona_details: &prepared.persona_details,
        note_drafts: &prepared.note_drafts,
        posting_drafts: &prepared.posting_drafts,
        posting_pending: prepared.posting_pending && prepared.posting_drafts.is_empty(),
    };
    let html = crate::job_gen::customer_report::render_customer_report(&input);
    Json(json!({
        "status":"ok",
        "html":html,
        "note_draft_count":prepared.note_drafts.len(),
        "posting_draft_count":prepared.posting_drafts.len()
    }))
}

/// 1 回の作成で AI を呼べる回数と時間に上限を置き、使った回数を応答とログに残す (12-23 レビュー指摘 8)。
pub async fn jobgen_journey_posting_draft(Json(body): Json<Value>) -> Json<Value> {
    with_journey_budget(
        "jobgen_journey_posting_draft",
        jobgen_journey_posting_draft_inner(Json(body)),
    )
    .await
}

async fn jobgen_journey_posting_draft_inner(Json(body): Json<Value>) -> Json<Value> {
    let case_id = body_str(&body, "case_id");
    let requested_ids: Vec<String> = body
        .get("persona_ids")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if case_id.is_empty() || requested_ids.is_empty() {
        return Json(json!({
            "status":"error",
            "message":"準備済みケースと対象ペルソナを指定してください。"
        }));
    }
    if requested_ids.len() > journey::REQUIRED_PERSONA_COUNT {
        return Json(json!({
            "status":"error",
            "message":"対象ペルソナ数が上限を超えています。"
        }));
    }
    let prepared = {
        let mut store = journey_case_store().lock().await;
        store.retain(|_, value| value.created_at.elapsed() < JOURNEY_CASE_TTL);
        store.get(&case_id).cloned()
    };
    let Some(prepared) = prepared else {
        return Json(json!({
            "status":"error",
            "message":"準備データの有効期限が切れました。最初の分析からやり直してください。"
        }));
    };
    let missing: Vec<&String> = requested_ids
        .iter()
        .filter(|id| !prepared.persona_details.contains_key(*id))
        .collect();
    if !missing.is_empty() {
        return Json(json!({
            "status":"error",
            "message":format!(
                "8段階診断が未完了のペルソナがあります: {}。工程5の診断を先に実行してください。",
                missing.iter().map(|id| id.as_str()).collect::<Vec<_>>().join("、")
            )
        }));
    }
    let personas = prepared
        .prepare_result
        .get("personas")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut personas_with_details = Vec::new();
    let mut persona_queries: Vec<String> = Vec::new();
    for id in &requested_ids {
        let Some(persona) = personas
            .iter()
            .find(|value| value.get("id").and_then(Value::as_str) == Some(id.as_str()))
        else {
            return Json(json!({
                "status":"error",
                "message":format!("ペルソナ{id}が見つかりません。")
            }));
        };
        for query in persona
            .get("search_queries")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            if let Some(text) = query.get("query").and_then(Value::as_str) {
                let text = text.trim().to_string();
                if !text.is_empty() && !persona_queries.contains(&text) {
                    persona_queries.push(text);
                }
            }
        }
        personas_with_details.push(json!({
            "persona":persona,
            "journey_detail":prepared.persona_details.get(id)
        }));
    }
    let popular_analysis = prepared
        .prepare_result
        .get("popular_analysis")
        .cloned()
        .unwrap_or_else(|| json!([]));
    // スプレッドシート由来の求人ナレッジ (職種別+汎用の書き方ノウハウ) を注入する。
    // 職種の当て方は /jobgen 工程②と同じ最長マッチ。
    let knowledge_title = [
        value_text(&prepared.case_profile, "job_title"),
        value_text(&prepared.case_profile, "occupation"),
    ]
    .into_iter()
    .find(|value| !value.trim().is_empty())
    .unwrap_or_default();
    let knowledge_text = knowledge::lookup_default(&knowledge_title)
        .ok()
        .filter(|bundle| !bundle.sections.is_empty())
        .map(|bundle| knowledge::bundle_to_text(&bundle))
        .unwrap_or_default();
    // レビュー基準 (12-22) の必須記載事項: 元の求人から決まった形で抜き出す (変えられない条件を LLM に作らせない)
    let mut required_terms = posting_rules::extract_required_terms(&prepared.client_job_source);
    posting_rules::fill_terms_from_facts(
        &mut required_terms,
        &[(
            "required_qualifications",
            prepared.verified_required_qualifications.as_str(),
        )],
    );
    let work_address = required_terms
        .iter()
        .find(|t| t.label == "勤務地（住所）")
        .and_then(|t| t.value.clone());
    let base_prompt = journey::build_posting_draft_prompt(
        &prepared.case_profile,
        &Value::Array(personas_with_details),
        &prepared.client_job_source,
        &knowledge_text,
        &prepared.fact_conflicts,
        &prepared.job_facts,
        &prepared.customer_statements,
        &prepared.popular_jobs,
        &popular_analysis,
        &prepared.keyword_suggestions,
        &prepared.allowed_evidence_refs,
    ) + &journey::competitor_text_prompt_block(&prepared.competitor_texts)
        + &posting_rules::required_terms_prompt_block(&required_terms)
        + &posting_rules::strengths_prompt_block(&prepared.client_job_source);
    let schema = journey::posting_draft_schema_with_evidence_refs(
        &prepared.allowed_evidence_refs,
        &requested_ids,
        &persona_queries,
    );
    // 仕事内容は元求人の本文に接地するため、数値照合ソースにも元本文を含める
    let mut verified_source = journey::note_verified_source_text(
        &prepared.job_facts,
        &prepared.customer_statements,
        &prepared.popular_jobs,
    );
    // 実測の比較データも出典として許可する (「高月給」「中央値241,000円」等の比較主張の根拠)
    verified_source.push_str(&prepared.ledger_text);
    verified_source.push_str(&prepared.client_salary_position.to_string());
    verified_source.push_str(
        &serde_json::to_value(&prepared.competitor.salary_distributions)
            .unwrap_or(Value::Null)
            .to_string(),
    );
    let mut llm_calls = 1;
    let mut result = match journey_llm(&base_prompt, &schema, 0.3).await {
        Ok(value) => value,
        Err(error) => {
            return Json(json!({
                "status":"error",
                "message":format!("求人票案の生成に失敗しました: {error}")
            }))
        }
    };
    journey::normalize_evidence_aliases(&mut result);
    journey::ensure_interview_placeholder(&mut result);
    let conflict_texts = journey::conflict_unconfirmed_texts(&prepared.fact_conflicts);
    // P0-2: ペルソナ希望条件のうち顧客求人から照合できないものをsoft項目として渡す
    let unconfirmed_persona_texts =
        journey::unconfirmed_persona_condition_texts(&personas, &prepared.ledger_text);
    // P0-4: Material Fact Coverage Gate。応募判断に重大な条件の網羅を決定論的に検査する。
    let material_facts = build_material_facts(&prepared);
    let company_terms =
        journey::company_name_terms(&value_text(&prepared.case_profile, "company_name"));
    // 使ってはいけない文言 (社内の NG ワード表。性別・年齢・居住地・心身など法令に関わるもの) を
    // 求人票案の検査に入れる (12-22)。読めなければ検査を止めずに警告だけ出す。
    let ng_rules = match load_ng_rules() {
        Ok(rules) => Some(rules),
        Err(error) => {
            tracing::warn!(target: "jobgen_journey", %error, "NG word rules unavailable");
            None
        }
    };
    let validate_with_coverage = |value: &Value| -> Vec<String> {
        let mut issues = journey::validate_posting_draft(
            value,
            &prepared.allowed_evidence_refs,
            &verified_source,
            &requested_ids,
            &conflict_texts,
            &unconfirmed_persona_texts,
        );
        issues.extend(coverage_gate::material_fact_coverage_issues(
            &material_facts,
            &posting_full_text(value),
        ));
        issues.extend(journey::unconfirmed_company_adjacency_issues(
            &unconfirmed_persona_texts,
            &company_terms,
            &posting_full_text(value),
        ));
        let full_text = posting_full_text(value);
        issues.extend(posting_rules::headline_issues(
            value.get("headline").and_then(Value::as_str).unwrap_or(""),
        ));
        issues.extend(posting_rules::banned_expression_issues(&full_text));
        issues.extend(posting_rules::writer_note_issues(&full_text));
        // 12-23 審査の 4 点のうち、費用負担の言い切り・同じ説明の繰り返し・キャッチの重なり
        let interview_items: Vec<String> = value
            .get("interview_items")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        issues.extend(posting_rules::unsupported_cost_claim_issues(
            &full_text,
            &prepared.client_job_source,
            &interview_items,
        ));
        let mut body_text = value
            .get("job_description_markdown")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        for section in value
            .get("sections")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            body_text.push('\n');
            body_text.push_str(
                section
                    .get("body_markdown")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
        }
        issues.extend(posting_rules::repeated_content_issues(&body_text));
        issues.extend(posting_rules::delegation_issues(&full_text));
        let headings: Vec<String> = value
            .get("sections")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|s| s.get("heading").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        issues.extend(posting_rules::empty_heading_issues(&headings));
        issues.extend(posting_rules::overtime_pay_issues(
            &full_text,
            &required_terms,
        ));
        let job_description = value
            .get("job_description_markdown")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let section_bodies: Vec<String> = value
            .get("sections")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|s| s.get("body_markdown").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        issues.extend(posting_rules::duplicated_detail_issues(
            job_description,
            &section_bodies,
        ));
        let catches: Vec<String> = value
            .get("catch_copy_options")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|c| c.get("text").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        issues.extend(posting_rules::catch_overlap_issues(&catches));
        issues.extend(posting_rules::catch_condition_list_issues(&catches));
        issues.extend(posting_rules::catch_salary_issues(
            &catches,
            &prepared.client_job_source,
        ));
        issues.extend(posting_rules::location_issues(
            &full_text,
            work_address.as_deref(),
        ));
        // 年齢の数字は本文に書かない (12-23 再レビュー 1-4。人が確かめてから載せる)
        issues.extend(posting_rules::age_in_public_text_issues(&full_text));
        issues.extend(posting_rules::workplace_scope_issues(
            &full_text,
            &required_terms,
        ));
        if let Some(rules) = &ng_rules {
            let text = posting_full_text(value);
            for v in rules.detect(&text) {
                issues.push(format!(
                    "求人票に使ってはいけない文言「{}」（{}）があります。言い換えるか削除してください。",
                    v.matched, v.reason
                ));
            }
        }
        issues
    };
    posting_rules::tidy_headline(&mut result);
    let mut quality_issues = validate_with_coverage(&result);
    for _ in 0..2 {
        if quality_issues.is_empty() {
            break;
        }
        tracing::warn!(
            target: "jobgen_journey",
            issues = quality_issues.len(),
            "posting draft quality gate requested repair"
        );
        let repair_prompt =
            journey::build_detail_repair_prompt(&base_prompt, &result, &quality_issues);
        let mut repaired = match journey_llm(&repair_prompt, &schema, 0.1).await {
            Ok(value) => value,
            Err(error) => {
                quality_issues.push(format!("自動補修APIに失敗しました: {error}"));
                break;
            }
        };
        llm_calls += 1;
        journey::normalize_evidence_aliases(&mut repaired);
        journey::ensure_interview_placeholder(&mut repaired);
        posting_rules::tidy_headline(&mut repaired);
        let repaired_issues = validate_with_coverage(&repaired);
        // 直した結果が元より悪ければ (指摘が増えた)、直す前の案を残す (12-22)。
        if repaired_issues.len() <= quality_issues.len() {
            result = repaired;
            quality_issues = repaired_issues;
        } else {
            tracing::warn!(target: "jobgen_journey", before = quality_issues.len(), after = repaired_issues.len(), "repair made posting worse; kept previous draft");
        }
    }
    // 書き直しても残った指摘のうち、文が特定できるもの (「該当の文」・作成者向けの言葉) は、その文を
    // 本文から外して取材で確認することへ回し、検査し直して通れば続ける (12-23 再レビュー: 止めた文は確認の欄へ)。
    if !quality_issues.is_empty() {
        let sentences = gate_flagged_sentences(&result, &quality_issues);
        let mut trimmed = result.clone();
        if !sentences.is_empty()
            && crate::job_gen::claim_audit::remove_flagged_sentences(&mut trimmed, &sentences)
            && validate_with_coverage(&trimmed).is_empty()
        {
            if let Some(obj) = trimmed.as_object_mut() {
                let removed = obj.entry("removed_claims").or_insert_with(|| json!([]));
                if let Some(list) = removed.as_array_mut() {
                    list.extend(sentences.iter().map(|t| Value::String(t.clone())));
                }
                let items = obj.entry("interview_items").or_insert_with(|| json!([]));
                if let Some(list) = items.as_array_mut() {
                    for text in &sentences {
                        list.push(Value::String(format!(
                            "検査で止めたため本文から外した文: 「{text}」。載せるなら言い方を直し、顧客に確かめてください。"
                        )));
                    }
                }
            }
            tracing::warn!(target: "jobgen_journey", removed = sentences.len(), "posting gate: 直せなかった文を本文から外し、取材で確認することに回した");
            result = trimmed;
            quality_issues.clear();
        }
    }
    if !quality_issues.is_empty() {
        return Json(json!({
            "status":"ok",
            "phase":"quality_blocked",
            "quality_gate":{"passed":false,"issues":quality_issues},
            "result":result,
            "review_required":true,
            "llm_calls":llm_calls
        }));
    }
    // 仕上げの一連 (12-17: 自動作成と同じ。検査→再レビューと直し→Gemini の仕上げ)。
    // 主張の点検より前に行う (12-23 レビュー指摘 4: 点検の後に本文を書き換えると、書き換えた文が点検されない)。
    // この案はすでにペルソナごとの対策で書かれているので、ペルソナ向けの書き直しはしない。
    // 仕上げた結果が品質の関門を通らなければ、仕上げる前の案に戻す。
    let mut finish_info = Value::Null;
    if let (Some(mm), Ok(ng)) = (journey_finish_minimax(), load_ng_rules()) {
        let mut fields = vec![
            ("/headline".to_string(), "見出し".to_string(), None, false),
            (
                "/job_description_markdown".to_string(),
                "仕事内容".to_string(),
                None,
                false,
            ),
        ];
        let n_catch = result
            .get("catch_copy_options")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        for i in 0..n_catch {
            fields.push((
                format!("/catch_copy_options/{i}/text"),
                format!("キャッチコピー案{}", i + 1),
                None,
                false,
            ));
        }
        let n_sec = result
            .get("sections")
            .and_then(Value::as_array)
            .map(Vec::len)
            .unwrap_or(0);
        for i in 0..n_sec {
            fields.push((
                format!("/sections/{i}/body_markdown"),
                format!("節{}の本文", i + 1),
                None,
                false,
            ));
        }
        let before = result.clone();
        let no_extra = crate::job_gen::finish::no_extra();
        finish_info = crate::job_gen::finish::finish_json(
            &mm,
            &verified_source,
            "",
            &mut result,
            &fields,
            &ng,
            &no_extra,
        )
        .await;
        if !validate_with_coverage(&result).is_empty() {
            result = before;
            finish_info["reverted"] = json!(true);
        }
    }
    // P0-2 LLM層: Claim監査 (出典なし主張の検出と1回補修)
    let mut llm_calls_i64 = llm_calls as i64;
    let (claim_issues, audit_skipped) = run_claim_audit_and_repair(
        "求人票案",
        &base_prompt,
        &schema,
        &mut result,
        &mut llm_calls_i64,
        &verified_source,
        posting_draft_audit_text,
        |value| validate_with_coverage(value),
    )
    .await;
    let mut llm_calls = llm_calls_i64;
    if !claim_issues.is_empty() {
        return Json(json!({
            "status":"ok",
            "phase":"quality_blocked",
            "quality_gate":{"passed":false,"issues":claim_issues},
            "result":result,
            "review_required":true,
            "llm_calls":llm_calls
        }));
    }
    // 元の求人に記載の無い必須事項は取材で確かめる項目へ (12-22)
    // 本文に残った【取材で確認: …】は取材で確認すること (interview_items) に移す (12-23 審査)
    posting_rules::move_placeholders_to_interview(&mut result);
    posting_rules::add_missing_terms_to_interview(&mut result, &required_terms);
    // 元の求人の強みで、本文にも募集要項にも出ていないものを作成者向けのメモに出す (12-23 審査 2 回目)
    {
        let mut shown = posting_full_text(&result);
        for fact in &prepared.job_facts {
            shown.push_str(&fact.to_string());
        }
        for term in &required_terms {
            shown.push_str(term.value.as_deref().unwrap_or(""));
        }
        // 年齢の行は掲載前に確かめることに回しているので、強みとしては勧めない (12-23 再レビュー 1-4)
        let unused: Vec<_> =
            posting_rules::unused_source_strengths(&prepared.client_job_source, &shown)
                .into_iter()
                .filter(|s| !posting_rules::has_age_number(s))
                .collect();
        if !unused.is_empty() {
            if let Some(list) = result
                .as_object_mut()
                .map(|o| o.entry("limitations").or_insert_with(|| json!([])))
                .and_then(Value::as_array_mut)
            {
                list.push(Value::String(format!(
                    "元の求人の強みで、本文にも募集要項にも出ていないもの: {}",
                    unused.join(" ／ ")
                )));
            }
        }
    }
    posting_rules::tidy_catch_copies(&mut result);
    // 検査の後に本文を変えたので、検査し直す (12-23 レビュー指摘 4)。
    let after_edit = validate_with_coverage(&result);
    if !after_edit.is_empty() {
        return Json(json!({
            "status":"ok",
            "phase":"quality_blocked",
            "quality_gate":{"passed":false,"issues":after_edit},
            "result":result,
            "review_required":true,
            "llm_calls":llm_calls
        }));
    }
    // レビュー基準での確認 (12-22)。合否はユーザーが決めるので、指摘を並べるだけ。
    let criteria_review = {
        let mut text = format!(
            "職種名 (headline): {}\n",
            result.get("headline").and_then(Value::as_str).unwrap_or("")
        );
        text.push_str(&posting_full_text(&result));
        llm_calls += 1;
        match journey_review_llm(
            &posting_rules::review_prompt(&text, &required_terms),
            &posting_rules::review_schema(),
        )
        .await
        {
            Ok(value) => {
                json!({"status":"ok","findings":value.get("findings").cloned().unwrap_or(json!([]))})
            }
            Err(error) => {
                tracing::warn!(target: "jobgen_journey", error_kind = ai_error_kind(&error.to_string()), "criteria review failed");
                json!({"status":"error","findings":[]})
            }
        }
    };
    // 年齢の行 (照合済みの事実) と、レビュー基準の確認で指摘された待遇・応募資格の行は、募集要項に
    // 写さず掲載前に確かめることに回す (12-23 再レビュー 1-4)。
    let mut withheld = posting_rules::withheld_fact_lines(&prepared.job_facts);
    let quotes =
        posting_rules::review_quotes(criteria_review.get("findings").unwrap_or(&Value::Null));
    withheld.extend(posting_rules::withhold_reviewed_lines(
        &mut required_terms,
        &prepared.job_facts,
        &quotes,
    ));
    let mut confirm_notices =
        posting_rules::confirm_notices(&posting_full_text(&result), &required_terms);
    // 入社時の勤務先が決まっていない求人は、顧客に決めてもらうまで止める (12-23 3 回目 5 章、暫定の決め)
    let workplace_undecided =
        posting_rules::workplace_undecided_phrase(&prepared.client_job_source);
    if let Some(phrase) = &workplace_undecided {
        confirm_notices.insert(0, posting_rules::workplace_decision_notice(phrase));
    }
    let mut withheld_lines: Vec<String> = Vec::new();
    for (line, notice) in withheld {
        if withheld_lines.contains(&line) {
            continue;
        }
        // 応募資格・待遇の欄の知らせに同じ行が出ていれば、知らせは重ねない (行は募集要項から外す)
        let bare = line.trim().trim_start_matches('・').to_string();
        if !confirm_notices.iter().any(|n| n.contains(&bare)) {
            confirm_notices.push(notice);
        }
        withheld_lines.push(line);
    }
    // 確かめる一覧 (12-23 4 回目): 元と一字一句同じでない事実の文を、元の求人の該当箇所と並べる。
    // 元に手がかりが 1 つも無い事実の文は本文から外して取材へ。判断がそろうまでコピーの文は返さない。
    let terms_json = posting_rules::required_terms_json(&required_terms);
    let benefits_value = required_terms
        .iter()
        .find(|t| t.label == "待遇")
        .and_then(|t| t.value.clone());
    let (result, review_id, checks) = register_posting_review(
        &case_id,
        result,
        &prepared.facts_value,
        &terms_json,
        benefits_value.as_deref(),
        &withheld_lines,
        &prepared.client_job_source,
        workplace_undecided.as_deref(),
    )
    .await;
    // A7: 顧客提示用レポートには、確かめる一覧の判断を当てた文だけを出す (12-23 6 回目)。
    // ここでは「確認前の案がある」ことだけを残し、文はコピーの API で判断がそろったときに保存する。
    {
        let mut store = journey_case_store().lock().await;
        if let Some(case) = store.get_mut(&case_id) {
            case.posting_pending = true;
        }
    }
    Json(json!({
        "status":"ok",
        "phase":"complete",
        "quality_gate":{"passed":true,"issues":[]},
        "claim_audit_skipped":audit_skipped,
        "result":result,
        "review_required":true,
        "approval":"pending",
        "required_terms":terms_json,
        "review_id":review_id,
        "check_items":checks.items_json(),
        "criteria_review":criteria_review,
        "confirm_notices":confirm_notices,
        "withheld_lines":withheld_lines,
        "workplace_decision_required":workplace_undecided,
        "llm_calls":llm_calls,
        "finish":finish_info
    }))
}

/// 求人に載せる文を返す (12-23 4 回目)。確かめる一覧の判断 (元と合っている／外す／直す、他社名の確認、
/// 入社時の勤務先) がすべてそろったときだけ、判断を当てた文を返す。そろっていなければ文を返さない。
pub async fn jobgen_journey_posting_copy(Json(body): Json<Value>) -> Json<Value> {
    let case_id = body_str(&body, "case_id");
    let review_id = body_str(&body, "review_id");
    let review = {
        let mut store = posting_review_store().lock().await;
        store.retain(|_, r| r.created_at.elapsed() < JOURNEY_CASE_TTL);
        store
            .get(&review_id)
            .filter(|r| r.case_id == case_id)
            .cloned()
    };
    let Some(review) = review else {
        return Json(json!({
            "status":"error",
            "message":"この求人票案の確認の記録が見つかりません (有効期限が切れた可能性があります)。求人票案を作り直してください。"
        }));
    };
    let decisions = check_list::parse_decisions(body.get("decisions").unwrap_or(&Value::Null));
    match check_list::build_copy_text(
        &review.result,
        &review.facts,
        &review.terms,
        &review.withheld_lines,
        &review.items,
        &decisions,
    ) {
        Ok(out) => {
            // 判断を当てた結果だけを、顧客向けレポートの材料にする (同じ案は置き換える)
            let mut store = journey_case_store().lock().await;
            if let Some(case) = store.get_mut(&case_id) {
                let mut confirmed = out.result.clone();
                if let Some(obj) = confirmed.as_object_mut() {
                    obj.insert("_review_id".into(), Value::String(review_id.clone()));
                }
                case.posting_drafts.retain(|d| {
                    d.get("_review_id").and_then(Value::as_str) != Some(review_id.as_str())
                });
                case.posting_drafts.insert(0, confirmed);
            }
            Json(json!({"status":"ok","text":out.text,"result":out.result}))
        }
        Err(missing) => Json(json!({
            "status":"error",
            "message":format!(
                "確かめる一覧のうち {} 件の判断がまだです。すべて確かめるまで、求人に載せる文は出せません。",
                missing.len()
            ),
            "missing":missing
        })),
    }
}

/// 画面テスト用 (debug ビルドで `JOBGEN_E2E_FIXTURE=1` のときだけ動く。本番の release ビルドでは常に断る)。
/// AI が作る求人票案の代わりに、決まった応答 (body の `result`) から確かめる一覧を作って保存し、
/// `/api/jobgen/journey-posting-draft` と同じ形で返す。コピーの API は本物を通す。
pub async fn jobgen_journey_posting_e2e_fixture(Json(body): Json<Value>) -> Json<Value> {
    if !cfg!(debug_assertions) || std::env::var("JOBGEN_E2E_FIXTURE").as_deref() != Ok("1") {
        return Json(json!({"status":"error","message":"使えません"}));
    }
    let case_id = body_str(&body, "case_id");
    let source = body_str(&body, "source");
    let terms = body.get("required_terms").cloned().unwrap_or(json!([]));
    let benefits = terms
        .as_array()
        .into_iter()
        .flatten()
        .find(|t| t.get("label").and_then(Value::as_str) == Some("待遇"))
        .and_then(|t| t.get("value").and_then(Value::as_str))
        .map(str::to_string);
    let withheld: Vec<String> = body
        .get("withheld_lines")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let workplace = posting_rules::workplace_undecided_phrase(&source);
    let (result, review_id, checks) = register_posting_review(
        &case_id,
        body.get("result").cloned().unwrap_or(Value::Null),
        body.get("facts").unwrap_or(&Value::Null),
        &terms,
        benefits.as_deref(),
        &withheld,
        &source,
        workplace.as_deref(),
    )
    .await;
    Json(json!({
        "status":"ok",
        "phase":"complete",
        "quality_gate":{"passed":true,"issues":[]},
        "claim_audit_skipped":false,
        "result":result,
        "review_required":true,
        "approval":"pending",
        "required_terms":terms,
        "review_id":review_id,
        "check_items":checks.items_json(),
        "criteria_review":{"status":"ok","findings":[]},
        "confirm_notices":[],
        "withheld_lines":withheld,
        "workplace_decision_required":workplace,
    }))
}

/// P0-4 (2026-08-08 レビュー): 準備済みケースからMaterial Facts (応募判断に重大な条件) を組む。
/// 入力に存在した条件だけを要求対象にする (存在しない条件は要求しない)。
fn build_material_facts(prepared: &PreparedJourneyCase) -> coverage_gate::MaterialFacts {
    let breakdown = &prepared.salary_breakdown;
    let get_i64 = |key: &str| breakdown.get(key).and_then(Value::as_i64);
    let overtime_hours_range = breakdown
        .get("overtime_hours_range")
        .and_then(Value::as_array)
        .and_then(|pair| {
            let low = pair.first().and_then(Value::as_u64)? as u32;
            let high = pair.get(1).and_then(Value::as_u64)? as u32;
            Some((low, high))
        });
    let nonempty = |text: &str| {
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    };
    coverage_gate::MaterialFacts {
        first_year_employment: coverage_gate::detect_first_year_employment(&prepared.ledger_text),
        salary_min_yen: get_i64("display_monthly_min_yen"),
        base_monthly_yen: get_i64("base_monthly_yen"),
        overtime_pay_included: breakdown
            .get("overtime_pay_included_in_display")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        overtime_hours_range,
        holidays: nonempty(&prepared.verified_holidays),
        required_qualifications: nonempty(&prepared.verified_required_qualifications),
    }
}

/// 求人票案の全訴求テキストを連結する (Coverage Gate の検査対象)。
fn posting_full_text(result: &Value) -> String {
    let mut out = String::new();
    if let Some(catches) = result.get("catch_copy_options").and_then(Value::as_array) {
        for catch in catches {
            if let Some(text) = catch.get("text").and_then(Value::as_str) {
                out.push_str(text);
                out.push('\n');
            }
        }
    }
    for key in ["headline", "job_description_markdown"] {
        if let Some(text) = result.get(key).and_then(Value::as_str) {
            out.push_str(text);
            out.push('\n');
        }
    }
    if let Some(sections) = result.get("sections").and_then(Value::as_array) {
        for section in sections {
            for key in ["heading", "body_markdown"] {
                if let Some(text) = section.get(key).and_then(Value::as_str) {
                    out.push_str(text);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// P0-2 LLM層 (2026-08-08): 生成物のClaim監査。構造ゲート通過後に主張単位の出典を検査し、
/// 出典なし主張があれば1回だけ自動補修する。監査自体の失敗は生成を止めない (audit_skippedで明示)。
#[allow(clippy::too_many_arguments)]
/// 出典の無い主張を含む文を本文から外し、取材で確認することに回す。外した後の案が構造の検査を
/// 通ったときだけ `result` を置き換えて true を返す。
/// 検査の指摘から、外せる文を取り出す。「該当の文:「…」」の文と、作成者向けの言葉
/// (「作成者向けの説明「…」」) を含む本文の文。どちらも本文に字句どおりある文だけ。
fn gate_flagged_sentences(result: &Value, issues: &[String]) -> Vec<String> {
    let full = posting_full_text(result);
    let mut out: Vec<String> = Vec::new();
    let quoted = regex::Regex::new(r"該当の文:「([^」]{2,300})」").expect("正規表現");
    let writer = regex::Regex::new(r"作成者向けの説明「([^」]{2,40})」").expect("正規表現");
    for issue in issues {
        for cap in quoted.captures_iter(issue) {
            let text = cap[1].trim().to_string();
            if full.contains(text.trim_end_matches(['。', '！', '？'])) && !out.contains(&text) {
                out.push(text);
            }
        }
        for cap in writer.captures_iter(issue) {
            let word = cap[1].to_string();
            for sentence in full.split(['。', '\n']) {
                let sentence = sentence.trim();
                if sentence.contains(&word)
                    && !sentence.contains('【')
                    && !out
                        .iter()
                        .any(|o| o.contains(sentence) || sentence.contains(o.as_str()))
                {
                    out.push(sentence.to_string());
                }
            }
        }
    }
    out
}

fn move_flagged_to_interview(
    result: &mut Value,
    audit: &Value,
    revalidate: &impl Fn(&Value) -> Vec<String>,
) -> bool {
    use crate::job_gen::claim_audit;
    let flagged = claim_audit::flagged_claim_texts(audit);
    let mut trimmed = result.clone();
    if flagged.is_empty() || !claim_audit::remove_flagged_sentences(&mut trimmed, &flagged) {
        return false;
    }
    // 見出し (職種名) は消さずに残し、顧客に確かめる項目にする (12-23 手元: 見出しごと消えて止まった)。
    let original_headline = result.get("headline").and_then(Value::as_str).unwrap_or("");
    let emptied = trimmed
        .get("headline")
        .and_then(Value::as_str)
        .map(|h| h.trim().is_empty())
        .unwrap_or(true);
    if emptied && !original_headline.trim().is_empty() {
        let headline = original_headline.to_string();
        if let Some(obj) = trimmed.as_object_mut() {
            obj.insert("headline".into(), Value::String(headline.clone()));
            if let Some(list) = obj
                .entry("interview_items")
                .or_insert_with(|| json!([]))
                .as_array_mut()
            {
                list.push(Value::String(format!(
                    "見出しの職種名「{headline}」は元の求人の言い方と違います。この職種名で載せてよいか顧客に確かめてください。"
                )));
            }
        }
    }
    if !revalidate(&trimmed).is_empty() {
        return false;
    }
    // ログには本文を出さず件数だけ (12-23 レビュー指摘 11)。
    tracing::warn!(target: "jobgen_journey", removed = flagged.len(), "claim audit: 出典の無い主張を含む文を本文から外し、取材で確認することに回した");
    let kept_headline = trimmed
        .get("headline")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let removed: Vec<String> = flagged
        .into_iter()
        .filter(|text| text.trim() != kept_headline.trim())
        .collect();
    claim_audit::record_removed_claims(&mut trimmed, &removed);
    *result = trimmed;
    true
}

#[allow(clippy::too_many_arguments)]
async fn run_claim_audit_and_repair(
    draft_label: &str,
    base_prompt: &str,
    schema: &Value,
    result: &mut Value,
    llm_calls: &mut i64,
    verified_source: &str,
    collect_text: impl Fn(&Value) -> String,
    revalidate: impl Fn(&Value) -> Vec<String>,
) -> (Vec<String>, bool) {
    use crate::job_gen::claim_audit;
    let mut audit_skipped = false;
    for attempt in 0..2 {
        let draft_text = collect_text(result);
        // 主張の点検は確認の役なので Gemini が行う (12-19 手元: MiniMax に点検させると、求人票に
        // ある「週休2日(土日休み)」を出典なしとした)。混雑のときは待ってやり直す。
        let mut audit = match journey_review_llm(
            &claim_audit::build_claim_audit_prompt(draft_label, &draft_text, verified_source),
            &claim_audit::claim_audit_schema(),
        )
        .await
        {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(target: "jobgen_journey", error_kind = ai_error_kind(&error.to_string()), "claim audit skipped");
                audit_skipped = true;
                return (Vec::new(), audit_skipped);
            }
        };
        *llm_calls += 1;
        let accepted = claim_audit::accept_claims_found_in_source(&mut audit, verified_source);
        if accepted > 0 {
            tracing::info!(target: "jobgen_journey", accepted, "claim audit: 資料に字句どおりある主張を出典ありに直した");
        }
        // 数字も条件の語も含まない文 (研修・制度の説明など) は、止めても消さず「確かめて残す」に出す
        // (12-23 3 回目 4 章)。比べる主張は除く。
        let kept = claim_audit::keep_soft_claims(&mut audit);
        if !kept.is_empty() {
            tracing::info!(target: "jobgen_journey", kept = kept.len(), "claim audit: 数字・条件の無い文は消さず確かめる欄に回した");
            claim_audit::record_kept_claims(result, &kept);
        }
        let claim_issues = claim_audit::unsupported_claim_issues(&audit, draft_label);
        if claim_issues.is_empty() {
            return (Vec::new(), audit_skipped);
        }
        if attempt == 1 {
            // 直しても出典の無い主張が残った。最後の手段として、その主張を含む文を本文から外し、
            // 取材で確認することに回す (12-22。止めずに作り切るため)。
            if move_flagged_to_interview(result, &audit, &revalidate) {
                return (Vec::new(), audit_skipped);
            }
            return (claim_issues, audit_skipped);
        }
        tracing::warn!(
            target: "jobgen_journey",
            issues = claim_issues.len(),
            "claim audit requested repair"
        );
        let repair_prompt = journey::build_detail_repair_prompt(base_prompt, result, &claim_issues);
        match journey_llm(&repair_prompt, schema, 0.1).await {
            Ok(mut value) => {
                journey::normalize_evidence_aliases(&mut value);
                journey::ensure_interview_placeholder(&mut value);
                *llm_calls += 1;
                let mut structural = revalidate(&value);
                if !structural.is_empty() {
                    // 主張の直しで構造が崩れた (節が減ったなど)。直す前の案に、主張の指摘と
                    // 崩れた点を合わせてもう一度だけ直させる (12-22)。
                    let mut combined = claim_issues.clone();
                    combined.extend(structural.iter().cloned());
                    let retry_prompt =
                        journey::build_detail_repair_prompt(base_prompt, result, &combined);
                    if let Ok(mut retried) = journey_llm(&retry_prompt, schema, 0.1).await {
                        journey::normalize_evidence_aliases(&mut retried);
                        journey::ensure_interview_placeholder(&mut retried);
                        *llm_calls += 1;
                        structural = revalidate(&retried);
                        if structural.is_empty() {
                            value = retried;
                        }
                    }
                }
                if structural.is_empty() {
                    *result = value;
                } else {
                    // 直しても構造が戻らなければ、直す前の案から該当の文を外して確認の欄へ回す (12-23)。
                    // それでも構造の検査を通らなければ、主張の指摘を返す。
                    tracing::warn!(target: "jobgen_journey", issues = structural.len(), "claim repair broke structure; kept previous draft");
                    if move_flagged_to_interview(result, &audit, &revalidate) {
                        return (Vec::new(), audit_skipped);
                    }
                    return (claim_issues, audit_skipped);
                }
            }
            Err(error) => {
                return (
                    vec![format!("Claim監査の自動補修APIに失敗しました: {error}")],
                    audit_skipped,
                );
            }
        }
    }
    (Vec::new(), audit_skipped)
}

fn note_draft_audit_text(result: &Value) -> String {
    let mut out = String::new();
    if let Some(titles) = result.get("title_options").and_then(Value::as_array) {
        for title in titles.iter().filter_map(Value::as_str) {
            out.push_str(title);
            out.push('\n');
        }
    }
    for key in ["lead", "cta_text"] {
        if let Some(text) = result.get(key).and_then(Value::as_str) {
            out.push_str(text);
            out.push('\n');
        }
    }
    for section in result
        .get("sections")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        // 見出し (heading) は構造ラベルなのでClaim監査の対象外
        // (見出し内の断定・数値は自己矛盾/数値/断定語ゲートが別途検査する)
        if let Some(text) = section.get("body_markdown").and_then(Value::as_str) {
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}

fn posting_draft_audit_text(result: &Value) -> String {
    let mut out = String::new();
    for catch in result
        .get("catch_copy_options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        if let Some(text) = catch.get("text").and_then(Value::as_str) {
            out.push_str(text);
            out.push('\n');
        }
    }
    for key in ["headline", "job_description_markdown"] {
        if let Some(text) = result.get(key).and_then(Value::as_str) {
            out.push_str(text);
            out.push('\n');
        }
    }
    for section in result
        .get("sections")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
    {
        // 見出し (heading) は構造ラベルなのでClaim監査の対象外
        // (見出し内の断定・数値は自己矛盾/数値/断定語ゲートが別途検査する)
        if let Some(text) = section.get("body_markdown").and_then(Value::as_str) {
            out.push_str(text);
            out.push('\n');
        }
    }
    out
}

fn build_customer_statement_evidence(
    raw: &str,
    stated_at: Option<&str>,
    speaker: &str,
) -> Vec<Value> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(20)
        .enumerate()
        .map(|(index, statement)| {
            json!({
                "source_ref":format!("U{}", index + 1),
                "speaker":truncate_text(speaker, 120),
                "stated_at":stated_at.unwrap_or("日付未入力"),
                "statement":truncate_text(statement, 500)
            })
        })
        .collect()
}

fn apply_verified_profile_fields(profile: &mut Value, employment_type: &str, work_location: &str) {
    let Some(object) = profile.as_object_mut() else {
        return;
    };
    if !employment_type.trim().is_empty() {
        object.insert(
            "employment_type".to_string(),
            Value::String(employment_type.trim().to_string()),
        );
    }
    if work_location.trim().is_empty() {
        return;
    }
    let location = crate::handlers::survey::location_parser::parse_location(work_location, None);
    if let Some(prefecture) = location.prefecture {
        object.insert("prefecture".to_string(), Value::String(prefecture));
    }
    if let Some(municipality) = location.municipality {
        object.insert("municipality".to_string(), Value::String(municipality));
    }
}

fn value_text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn set_case_profile(result: &mut Value, case_profile: &Value) {
    if let Some(object) = result.as_object_mut() {
        object.insert("case_profile".to_string(), case_profile.clone());
    }
}

fn truncate_text(value: &str, limit: usize) -> String {
    let mut output = value.chars().take(limit).collect::<String>();
    if value.chars().count() > limit {
        output.push('…');
    }
    output
}

fn optional_body_str(body: &Value, key: &str) -> Option<String> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn verified_fact_value(facts: &crate::job_gen::types::ExtractedFacts, key: &str) -> String {
    facts
        .get(key)
        .filter(|field| field.status == "verified")
        .map(|field| field.value.clone())
        .unwrap_or_default()
}

/// 求人の検証済み勤務地から、既存の公的統計を読み取り専用で取得する。
///
/// 地域の母集団・通勤・住居費をペルソナ仮説の補助にするが、
/// 個人の応募意向や採用可能人数には変換しない。
async fn fetch_journey_public_stats(state: &Arc<AppState>, location_text: &str) -> Value {
    use crate::handlers::survey::location_parser::parse_location;

    if location_text.trim().is_empty() {
        return json!({
            "available":false,
            "reason":"顧客求人から勤務地を引用確認できなかったため、公的統計は未取得です。"
        });
    }
    let location = parse_location(location_text, None);
    let prefecture = match location.prefecture.clone() {
        Some(value) => value,
        None => {
            return json!({
                "available":false,
                "reason":"勤務地から都道府県を特定できなかったため、公的統計は未取得です。",
                "location_observation":location_text
            })
        }
    };
    let municipality = location.municipality.clone().unwrap_or_default();
    let db = match state.hw_db.clone() {
        Some(db) => db,
        None => {
            let rate = crate::minimum_wage::resolve(&prefecture, None);
            return json!({
                "available":rate.is_some(),
                "reason":"統計参照用データベースに接続できないため、人口・労働統計は未取得です。最低賃金は公式CSVの施行済み金額を参照します。",
                "caveat":"人口・労働統計はデータベース未接続のため未取得です。最低賃金は都道府県単位の施行済み公表値です。",
                "prefecture":prefecture,
                "municipality":municipality,
                "area":{"prefecture":prefecture,"municipality":municipality},
                "source_details":rate.as_ref().map(|r| vec![json!({
                    "label":"最低賃金",
                    "source":"厚生労働省 地域別最低賃金",
                    "effective_date":r.effective_date.to_string(),
                    "fiscal_year":r.fiscal_year,
                    "source_url":r.source_url,
                    "data_source":r.source,
                    "scope":prefecture
                })]).unwrap_or_default(),
                "sources":["厚生労働省 地域別最低賃金"],
                "minimum_wage":rate.map(|r| json!({
                    "hourly_yen":r.hourly_min_wage,
                    "effective_date":r.effective_date.to_string(),
                    "fiscal_year":r.fiscal_year,
                    "source_url":r.source_url,
                    "source":r.source,
                    "as_of":crate::minimum_wage::japan_today().to_string()
                }))
            });
        }
    };
    let turso = state.turso_db.clone();
    let pref_for_query = prefecture.clone();
    let muni_for_query = municipality.clone();

    tokio::task::spawn_blocking(move || {
        use crate::handlers::analysis::fetch as analysis_fetch;
        use crate::handlers::helpers::{get_f64_opt, get_i64_opt, get_str};

        let labor = analysis_fetch::fetch_labor_force(
            &db,
            turso.as_ref(),
            &pref_for_query,
            &muni_for_query,
        );
        let daytime = analysis_fetch::fetch_daytime_population(
            &db,
            turso.as_ref(),
            &pref_for_query,
            &muni_for_query,
        );
        let rental = analysis_fetch::fetch_rental_housing(
            &db,
            turso.as_ref(),
            &pref_for_query,
            &muni_for_query,
        );
        let minimum_wage = analysis_fetch::fetch_minimum_wage(&db, &pref_for_query);
        let inflow = analysis_fetch::fetch_commute_inflow(
            &db,
            turso.as_ref(),
            &pref_for_query,
            &muni_for_query,
        );

        let labor_row = labor.first();
        let daytime_row = daytime.first();
        let minimum_wage_row = minimum_wage.first();
        let local_rent = rental
            .iter()
            .find(|row| {
                get_str(row, "prefecture") == pref_for_query
                    && matches!(get_str(row, "structure").as_str(), "" | "総数")
                    && matches!(get_str(row, "area_class").as_str(), "" | "総数")
            })
            .or_else(|| {
                rental
                    .iter()
                    .find(|row| get_str(row, "prefecture") == pref_for_query)
            });
        let area_scope = if muni_for_query.is_empty() {
            pref_for_query.clone()
        } else {
            format!("{pref_for_query} {muni_for_query}")
        };
        let labor_reference_date = labor_row
            .map(|row| get_str(row, "reference_date"))
            .unwrap_or_default();
        let daytime_reference_year =
            daytime_row.and_then(|row| get_i64_opt(row, "reference_year"));
        let housing_reference_date = local_rent
            .map(|row| get_str(row, "as_of"))
            .unwrap_or_default();
        let minimum_wage_effective_date = minimum_wage_row
            .map(|row| get_str(row, "effective_date"))
            .unwrap_or_default();
        let minimum_wage_fiscal_year =
            minimum_wage_row.and_then(|row| get_i64_opt(row, "fiscal_year"));
        let commute_reference_year = inflow
            .iter()
            .map(|row| row.reference_year)
            .filter(|year| *year > 0)
            .max();

        let commute_origins = inflow
            .iter()
            .take(5)
            .map(|row| {
                json!({
                    "prefecture":row.partner_pref,
                    "municipality":row.partner_muni,
                    "commuters":row.total_commuters,
                    "reference_year":row.reference_year
                })
            })
            .collect::<Vec<_>>();

        let available = labor_row.is_some()
            || daytime_row.is_some()
            || local_rent.is_some()
            || minimum_wage_row.is_some()
            || !inflow.is_empty();
        let mut source_details = Vec::new();
        if labor_row.is_some() {
            source_details.push(json!({
                "label":"労働力人口",
                "source":"国勢調査・SSDSE 労働力統計",
                "reference_date":labor_reference_date,
                "scope":area_scope
            }));
        }
        if daytime_row.is_some() {
            source_details.push(json!({
                "label":"昼夜間人口",
                "source":"国勢調査 従業地・通学地集計",
                "reference_year":daytime_reference_year,
                "scope":area_scope
            }));
        }
        if !inflow.is_empty() {
            source_details.push(json!({
                "label":"通勤流入",
                "source":"国勢調査 通勤OD",
                "reference_year":commute_reference_year,
                "scope":area_scope
            }));
        }
        if local_rent.is_some() {
            source_details.push(json!({
                "label":"住宅・家賃",
                "source":"住宅・土地統計調査",
                "reference_date":housing_reference_date,
                "scope":area_scope
            }));
        }
        if minimum_wage_row.is_some() {
            source_details.push(json!({
                "label":"最低賃金",
                "source":"厚生労働省 地域別最低賃金",
                "effective_date":minimum_wage_effective_date,
                "fiscal_year":minimum_wage_fiscal_year,
                "source_url":minimum_wage_row.map(|row| get_str(row, "source_url")),
                "data_source":minimum_wage_row.map(|row| get_str(row, "source")),
                "scope":pref_for_query
            }));
        }
        json!({
            "available":available,
            "area":{
                "prefecture":pref_for_query,
                "municipality":muni_for_query
            },
            "labor_force":{
                "employed":labor_row.and_then(|row| get_i64_opt(row, "employed")),
                "unemployed":labor_row.and_then(|row| get_i64_opt(row, "unemployed")),
                "not_in_labor_force":labor_row.and_then(|row| get_i64_opt(row, "not_in_labor_force")),
                "unemployment_rate_percent":labor_row.and_then(|row| get_f64_opt(row, "unemployment_rate")),
                "labor_force_participation_rate_percent":labor_row.and_then(|row| get_f64_opt(row, "labor_force_participation_rate")),
                "reference_date":labor_reference_date
            },
            "daytime_population":{
                "nighttime_population":daytime_row.and_then(|row| get_i64_opt(row, "nighttime_pop")),
                "daytime_population":daytime_row.and_then(|row| get_i64_opt(row, "daytime_pop")),
                "day_night_ratio_percent":daytime_row.and_then(|row| get_f64_opt(row, "day_night_ratio")),
                "inflow_population":daytime_row.and_then(|row| get_i64_opt(row, "inflow_pop")),
                "outflow_population":daytime_row.and_then(|row| get_i64_opt(row, "outflow_pop")),
                "reference_year":daytime_reference_year
            },
            "commute_origins":commute_origins,
            "commute_reference_year":commute_reference_year,
            "housing":{
                "rent_per_tatami_yen":local_rent.and_then(|row| get_i64_opt(row, "median_rent_jpy")),
                "reference_date":housing_reference_date,
                "unit_note":"住宅・土地統計の1畳当たり家賃。月額家賃ではありません。"
            },
            "minimum_wage":{
                "hourly_yen":minimum_wage_row.and_then(|row| get_i64_opt(row, "hourly_min_wage")),
                "effective_date":minimum_wage_effective_date,
                "fiscal_year":minimum_wage_fiscal_year,
                "source_url":minimum_wage_row.map(|row| get_str(row, "source_url")),
                "source":minimum_wage_row.map(|row| get_str(row, "source")),
                "as_of":minimum_wage_row.map(|row| get_str(row, "as_of")),
                "area_note":"最低賃金は都道府県単位。顧客求人の適法性判定には算入賃金と所定労働時間の確認が必要。"
            },
            "source_details":source_details,
            "sources":[
                "国勢調査・SSDSE 労働力統計",
                "国勢調査 従業地・通学地集計",
                "国勢調査 通勤OD",
                "住宅・土地統計調査",
                "厚生労働省 地域別最低賃金"
            ],
            "caveat":"地域集計は人材母集団を考える補助情報で、個人の応募意向や採用可能人数を示しません。"
        })
    })
    .await
    .unwrap_or_else(|_| {
        json!({
            "available":false,
            "reason":"公的統計の取得処理が完了しませんでした。",
            "prefecture":prefecture,
            "municipality":municipality
        })
    })
}

/// `POST /api/jobgen/normalize` — 入力6形式を求人原文テキストに正規化。
pub async fn jobgen_normalize(Json(mut body): Json<Value>) -> Json<Value> {
    let kind = match body.get("kind").and_then(Value::as_str).unwrap_or("") {
        "free_text" => inputs::InputKind::FreeText,
        "url" => inputs::InputKind::Url,
        "csv" => inputs::InputKind::Csv,
        "excel" => inputs::InputKind::Excel,
        "pdf" => inputs::InputKind::Pdf,
        "html" => inputs::InputKind::Html,
        other => return Json(json!({"status":"error","message":format!("不明なkind: {other}")})),
    };
    let take_string = |body: &mut Value, key: &str| match body.get_mut(key).map(Value::take) {
        Some(Value::String(s)) => Some(s),
        _ => None,
    };
    let text = take_string(&mut body, "text");
    let url = take_string(&mut body, "url");
    let b64 = take_string(&mut body, "data_base64");
    drop(body);
    match inputs::normalize(kind, text, url, b64).await {
        Ok(jobs) => Json(normalize_ok_response(&jobs)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// `/api/jobgen/normalize` の成功応答 (純粋)。形は [`crate::job_gen::contract::NormalizeResponse`]。
pub(crate) fn normalize_ok_response(jobs: &[inputs::NormalizedJob]) -> Value {
    json!({
        "status": "ok",
        "jobs": jobs
            .iter()
            .map(|j| json!({"title_hint": j.title_hint, "source_text": j.source_text}))
            .collect::<Vec<_>>(),
    })
}

/// `POST /api/jobgen/mtg_digest` — 初回MTGの記録から求人に関わる発言を原文のまま抜き出す。
/// 短い記録 (メモ) はそのまま返す。長い記録は LLM で抜き出し、記録にある引用だけを残す。
pub async fn jobgen_mtg_digest(Json(body): Json<Value>) -> Json<Value> {
    let mtg = body_str(&body, "mtg_text");
    if mtg.trim().is_empty() {
        return Json(json!({"status":"error","message":"mtg_text が必要です"}));
    }
    if mtg.trim().chars().count() <= super::mtg_digest::SHORT_LIMIT_CHARS {
        return Json(mtg_digest_ok_response(&super::mtg_digest::as_is(&mtg)));
    }
    let prompt = super::mtg_digest::build_prompt(&mtg);
    match jobgen_llm(&prompt, &super::mtg_digest::response_schema(), 0.0).await {
        Ok(raw) => {
            let digest = super::mtg_digest::verify(&mtg, &raw);
            if digest.quoted == 0 {
                return Json(
                    json!({"status":"error","message":"初回MTGの記録から、求人に使える発言を抜き出せませんでした。要点をメモにして貼り直してください。"}),
                );
            }
            Json(mtg_digest_ok_response(&digest))
        }
        Err(e) => Json(
            json!({"status":"error","message": format!("初回MTGの記録を読めませんでした: {e}")}),
        ),
    }
}

pub(crate) fn mtg_digest_ok_response(d: &super::mtg_digest::Digest) -> Value {
    json!({"status":"ok","digest_text": d.text, "quoted": d.quoted, "dropped": d.dropped, "shortened": d.shortened})
}

/// `POST /api/jobgen/extract` — 工程①: 事実抽出+引用実在チェック (コード照合)。
pub async fn jobgen_extract(Json(body): Json<Value>) -> Json<Value> {
    let source = body_str(&body, "source_text");
    if source.trim().is_empty() {
        return Json(json!({"status":"error","message":"source_text が必要です"}));
    }
    let prompt = fact_extract::build_extract_prompt(&source);
    let schema = fact_extract::response_schema();
    match jobgen_llm(&prompt, &schema, 0.0).await {
        Ok(raw) => Json(extract_ok_response(&source, &raw)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// 工程①の成功応答 (純粋)。LLM の生出力 `raw` を原文と照合してから組む。
/// 形は [`crate::job_gen::contract::ExtractResponse`]。
pub(crate) fn extract_ok_response(source: &str, raw: &Value) -> Value {
    let facts = fact_extract::verify(source, raw);
    let facts_text = job_types::facts_to_text(&facts);
    json!({"status":"ok","facts": facts, "facts_text": facts_text})
}

/// `POST /api/jobgen/analyze` — 工程②: 市場分析 (該当職種の知識のみ注入)。
pub async fn jobgen_analyze(Json(body): Json<Value>) -> Json<Value> {
    let source = body_str(&body, "source_text");
    let job_title = body_str(&body, "job_title");
    // 既定=埋め込みバンドル、env KNOWLEDGE_DIR 設定時のみファイルシステム (knowledge.rs 参照)。
    let bundle = knowledge::lookup_default(&job_title).unwrap_or(knowledge::KnowledgeBundle {
        category: "その他".into(),
        sections: Vec::new(),
    });
    // 注入知識の有無は sections で判定 (bundle_to_text は空でも見出しを出すため)。
    let knowledge_used = !bundle.sections.is_empty();
    let knowledge_text = if knowledge_used {
        knowledge::bundle_to_text(&bundle)
    } else {
        String::new()
    };
    let prompt = strategy::build_analyze_prompt(&source, &knowledge_text);
    let schema = strategy::analyze_schema();
    match jobgen_llm(&prompt, &schema, 0.4).await {
        Ok(v) => Json(analyze_ok_response(&bundle.category, knowledge_used, v)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// 工程②の成功応答 (純粋)。`analysis` は LLM 出力をそのまま通す。
/// 形は [`crate::job_gen::contract::AnalyzeResponse`]。
pub(crate) fn analyze_ok_response(category: &str, knowledge_used: bool, analysis: Value) -> Value {
    json!({
        "status":"ok",
        "category": category,
        "knowledge_used": knowledge_used,
        "analysis": analysis,
    })
}

/// `POST /api/jobgen/personas` — 工程③: ペルソナ設計 (3〜5案)。
pub async fn jobgen_personas(Json(body): Json<Value>) -> Json<Value> {
    let source = body_str(&body, "source_text");
    let analysis = body.get("analysis").cloned().unwrap_or(Value::Null);
    let count = body
        .get("count")
        .and_then(Value::as_u64)
        .unwrap_or(5)
        .clamp(3, 5) as usize;
    let prompt = strategy::build_personas_prompt(&source, &analysis, count);
    let schema = strategy::personas_schema();
    match jobgen_llm(&prompt, &schema, 0.7).await {
        Ok(v) => Json(personas_ok_response(&v)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// 工程③の成功応答 (純粋)。形は [`crate::job_gen::contract::PersonasResponse`]。
pub(crate) fn personas_ok_response(v: &Value) -> Value {
    json!({"status":"ok","personas": v.get("personas").cloned().unwrap_or(Value::Null)})
}

/// `POST /api/jobgen/copy` — 工程④: キャッチコピー (1ペルソナ分)。
///
/// 検証: 法令NG(ng_violations) + 表現レビュー(expression_warnings) + 数値照合(number_violations)。
/// `source_text` (任意) を渡すと数値照合が有効化され、プロンプトにも原文制約が注入される。
pub async fn jobgen_copy(Json(body): Json<Value>) -> Json<Value> {
    let persona = body.get("persona").cloned().unwrap_or(Value::Null);
    let analysis = body.get("analysis").cloned().unwrap_or(Value::Null);
    let source = body_str(&body, "source_text");
    let prompt = strategy::build_copy_prompt(&persona, &analysis, &source);
    let schema = strategy::copy_schema();
    match jobgen_llm(&prompt, &schema, 0.9).await {
        Ok(v) => Json(copy_ok_response(&source, &v)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// 工程④の成功応答 (純粋)。法令NG・表現レビュー・数値照合の各ゲートを掛ける。
/// 形は [`crate::job_gen::contract::CopyResponse`]。
pub(crate) fn copy_ok_response(source: &str, v: &Value) -> Value {
    let copies = v.get("copies").cloned().unwrap_or(Value::Null);
    let texts = strings_at(&copies, "text");
    let (ng, expr, r1) = ng_and_expression_gate(&texts);
    let (num, num_check, r2) = number_gate(source, &texts);
    json!({
        "status": "ok",
        "copies": copies,
        "ng_violations": ng,
        "expression_warnings": expr,
        "number_violations": num,
        "number_check": num_check,
        "review_required": r1 || r2,
    })
}

/// `POST /api/jobgen/images` — 工程⑤: 画像ディレクション。
///
/// `source_text` (任意) を渡すと direction 文へ数値照合が有効化され、プロンプトにも
/// 原文制約 (身だしなみ規定・勤務条件) が注入される。
pub async fn jobgen_images(Json(body): Json<Value>) -> Json<Value> {
    let personas = body.get("personas").cloned().unwrap_or(Value::Null);
    let source = body_str(&body, "source_text");
    let prompt = strategy::build_images_prompt(&personas, &source);
    let schema = strategy::images_schema();
    match jobgen_llm(&prompt, &schema, 0.7).await {
        Ok(v) => Json(images_ok_response(&source, &v)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// 工程⑤の成功応答 (純粋)。形は [`crate::job_gen::contract::ImagesResponse`]。
pub(crate) fn images_ok_response(source: &str, v: &Value) -> Value {
    let directions = v.get("directions").cloned().unwrap_or(Value::Null);
    let texts = strings_at(&directions, "direction");
    let (num, num_check, review) = number_gate(source, &texts);
    json!({
        "status": "ok",
        "directions": directions,
        "number_violations": num,
        "number_check": num_check,
        "review_required": review,
    })
}

/// `POST /api/jobgen/image_prompts` — 工程⑤b: ディレクション文を画像生成AI用の
/// 日本語プロンプト (丸投げ可能な完成文+ネガティブ+アスペクト比) に変換。
///
/// 2026-07-24 追加 (ユーザー要望: 画像生成の文言をプロンプトライクに)。全ペルソナ分を
/// 1コールでまとめて変換するため、1求人あたりの Gemini 消費は +1 回。
/// 2026-07-25 強化: personas も受け取り訴求の核をペインに接地。全要素固定の指示書構造。
/// temperature は 0.4 (指示遵守を優先。演出の発散は工程⑤側で済んでいる)。
pub async fn jobgen_image_prompts(Json(body): Json<Value>) -> Json<Value> {
    let directions = body.get("directions").cloned().unwrap_or(Value::Null);
    let personas = body.get("personas").cloned().unwrap_or(Value::Null);
    if directions
        .get("directions")
        .and_then(Value::as_array)
        .or_else(|| directions.as_array())
        .map(|a| a.is_empty())
        .unwrap_or(true)
    {
        return Json(json!({"status":"error","message":"directions(工程⑤の出力)が必要です"}));
    }
    let source = body_str(&body, "source_text");
    let prompt = strategy::build_image_prompts_prompt(&directions, &personas, &source);
    let schema = strategy::image_prompts_schema();
    match jobgen_llm(&prompt, &schema, 0.4).await {
        Ok(v) => Json(image_prompts_ok_response(&source, &v)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// 工程⑤b の成功応答 (純粋)。形は [`crate::job_gen::contract::ImagePromptsResponse`]。
pub(crate) fn image_prompts_ok_response(source: &str, v: &Value) -> Value {
    let prompts = v.get("prompts").cloned().unwrap_or(Value::Null);
    let texts = strings_at(&prompts, "prompt");
    let (num, num_check, review) = number_gate(source, &texts);
    json!({
        "status": "ok",
        "prompts": prompts,
        "number_violations": num,
        "number_check": num_check,
        "review_required": review,
    })
}

/// `POST /api/jobgen/mobile` — 工程⑥: スマホ原稿 (1ペルソナ分)。
///
/// 検証: 法令NG(ng_violations) + 表現レビュー(expression_warnings) + 数値照合(number_violations)。
/// `source_text` (任意) を渡すと結合本文へ数値照合が有効化される (facts_text とは別枠)。
pub async fn jobgen_mobile(Json(body): Json<Value>) -> Json<Value> {
    let persona = body.get("persona").cloned().unwrap_or(Value::Null);
    let facts_text = body_str(&body, "facts_text");
    let source = body_str(&body, "source_text");
    let prompt = strategy::build_mobile_prompt(&persona, &facts_text);
    let schema = strategy::mobile_schema();
    match jobgen_llm(&prompt, &schema, 0.8).await {
        Ok(v) => Json(mobile_ok_response(&source, &v)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// 工程⑥の成功応答 (純粋)。`lines` を結合した本文にゲートを掛ける。
/// 形は [`crate::job_gen::contract::MobileResponse`]。
pub(crate) fn mobile_ok_response(source: &str, v: &Value) -> Value {
    let lines: Vec<String> = v
        .get("lines")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    let joined = lines.join("\n");
    let texts = vec![joined];
    let (ng, expr, r1) = ng_and_expression_gate(&texts);
    let (num, num_check, r2) = number_gate(source, &texts);
    json!({
        "status": "ok",
        "lines": lines,
        "ng_violations": ng,
        "expression_warnings": expr,
        "number_violations": num,
        "number_check": num_check,
        "review_required": r1 || r2,
    })
}

/// `POST /api/jobgen/hrhacker` — 工程⑦: 84列原稿+数値照合[E]+文字数+NGワード。
///
/// Python `generate_with_revalidation` 相当: 検証不合格があれば issues をフィードバック
/// して1回だけ再生成し、不合格項目が少ない方を採用する (工程別の再実行はUI側にもある)。
pub async fn jobgen_hrhacker(Json(body): Json<Value>) -> Json<Value> {
    let source = body_str(&body, "source_text");
    let strategy_hint = body_str(&body, "strategy_hint");
    let facts: job_types::ExtractedFacts = match body.get("facts").cloned() {
        Some(v) => match serde_json::from_value(v) {
            Ok(f) => f,
            Err(e) => {
                return Json(json!({"status":"error","message":format!("facts の形式が不正: {e}")}))
            }
        },
        None => return Json(json!({"status":"error","message":"facts が必要です"})),
    };
    let ng = match load_ng_rules() {
        Ok(n) => n,
        Err(e) => {
            return Json(json!({"status":"error","message":format!("NGワードルール読込失敗: {e}")}))
        }
    };
    let facts_text = job_types::facts_to_text(&facts);
    let schema = hrhacker::response_schema();
    let mut best: Option<std::collections::BTreeMap<String, hrhacker::GeneratedField>> = None;
    let mut best_raw = json!({});
    let mut attempts = 0usize;
    for attempt in 0..2 {
        let hint = if attempt == 0 {
            strategy_hint.clone()
        } else {
            let issues: Vec<String> = best
                .as_ref()
                .map(|g| g.values().flat_map(|f| f.issues.iter().cloned()).collect())
                .unwrap_or_default();
            format!(
                "{strategy_hint}\n# 前回生成の問題点(必ず回避すること)\n{}",
                issues.join("\n")
            )
        };
        let prompt = hrhacker::build_generation_prompt(&facts_text, &hint);
        let raw = match jobgen_llm(&prompt, &schema, 0.4).await {
            Ok(v) => v,
            Err(e) => return Json(json!({"status":"error","message": e.to_string()})),
        };
        let generated = hrhacker::validate_generated(&source, &raw, &ng);
        attempts = attempt + 1;
        let review_count = generated
            .values()
            .filter(|g| g.status == "review_required")
            .count();
        let best_review = best
            .as_ref()
            .map(|g| g.values().filter(|f| f.status == "review_required").count())
            .unwrap_or(usize::MAX);
        if review_count < best_review {
            best = Some(generated);
            best_raw = raw.clone();
        }
        if best
            .as_ref()
            .map(|g| g.values().all(|f| f.status != "review_required"))
            .unwrap_or(false)
        {
            break;
        }
    }
    let mut generated = best.unwrap_or_default();
    // 仕上げの一連 (12-17: 自動作成と同じ。検査→再レビューと直し→ペルソナ向けの書き直し→Gemini の仕上げ)。
    // 画面で選んだ戦略・ペルソナ (strategy_hint) に向けて書き直す。MiniMax が使えなければ従来どおり。
    let mut finish_info = Value::Null;
    if let Some(mm) = crate::job_gen::finish::minimax() {
        let (brief, _) = crate::job_gen::finish::brief_for(
            &mm,
            &source,
            &body_str(&body, "job_title"),
            &strategy_hint,
            false,
        )
        .await;
        let mut slots = crate::job_gen::finish::hrhacker_slots(&best_raw);
        let no_extra = crate::job_gen::finish::no_extra();
        finish_info =
            crate::job_gen::finish::finish(&mm, &source, &brief, &mut slots, &ng, &no_extra).await;
        let finished = crate::job_gen::finish::hrhacker_raw(&slots);
        generated = hrhacker::validate_generated(&source, &finished, &ng);
        for s in &slots {
            if let Some(g) = generated.get_mut(&s.key) {
                if !s.issues.is_empty() && g.status == "generated_verified" {
                    g.status = "review_required".into();
                    g.issues.extend(s.issues.clone());
                    g.value.clear();
                }
            }
        }
    }
    let mut resp = hrhacker_ok_response(&source, &facts, &generated, attempts);
    if let Some(o) = resp.as_object_mut() {
        o.insert("finish".into(), finish_info);
    }
    Json(resp)
}

/// 工程⑦の成功応答 (純粋)。検証済み `generated` と事実から 84 列を組み立てる。
/// 形は [`crate::job_gen::contract::HrhackerResponse`]。
pub(crate) fn hrhacker_ok_response(
    source: &str,
    facts: &job_types::ExtractedFacts,
    generated: &std::collections::BTreeMap<String, hrhacker::GeneratedField>,
    attempts: usize,
) -> Value {
    let row = hrhacker::assemble_row(facts, generated);
    // 列順の正本は HRHACKER_COLUMNS (serde_json preserve_order で挿入順のままUIへ届く)。
    let mut ordered = serde_json::Map::new();
    for col in hrhacker::HRHACKER_COLUMNS {
        ordered.insert(
            col.to_string(),
            Value::String(row.get(col).cloned().unwrap_or_default()),
        );
    }
    let review: Vec<&String> = generated
        .iter()
        .filter(|(_, g)| g.status == "review_required")
        .map(|(k, _)| k)
        .collect();
    let unsupported: Vec<String> = generated
        .values()
        .flat_map(|g| g.issues.iter().cloned())
        .collect();
    // 転記充足率と未割当ヒント (レビュー指摘[B5]: 生成列の検証と転記の充足を分けて示す)。
    let fill_stats = hrhacker::fill_stats(&row);
    let unassigned_hints = hrhacker::detect_unassigned_hints(source, &row);
    json!({
        "status":"ok",
        "attempts": attempts,
        "row": Value::Object(ordered),
        "generated_fields": generated,
        "review_required_fields": review,
        "unsupported_numbers": unsupported,
        "fill_stats": fill_stats,
        "unassigned_hints": unassigned_hints,
    })
}

/// `POST /api/jobgen/ab` — 工程⑧: A/Bテスト助言。
///
/// 検証: 法令NG(ng_violations) + 表現レビュー(expression_warnings) + 数値照合(number_violations)。
/// レビュー指摘: 工程⑧が前工程でNG判定された語(例「主婦」)を再使用しないよう、ここにも
/// NGゲートを掛ける。`source_text` (任意) を渡すと数値照合と原文制約が有効化される。
pub async fn jobgen_ab(Json(body): Json<Value>) -> Json<Value> {
    let summary = body_str(&body, "summary");
    let source = body_str(&body, "source_text");
    let prompt = strategy::build_ab_prompt(&summary, &source);
    let schema = strategy::ab_schema();
    match jobgen_llm(&prompt, &schema, 0.4).await {
        Ok(v) => Json(ab_ok_response(&source, &v)),
        Err(e) => Json(json!({"status":"error","message": e.to_string()})),
    }
}

/// 工程⑧の成功応答 (純粋)。形は [`crate::job_gen::contract::AbResponse`]。
pub(crate) fn ab_ok_response(source: &str, v: &Value) -> Value {
    let steps = v.get("steps").cloned().unwrap_or(Value::Null);
    // metric と action を結合した文を検証対象にする。
    let texts: Vec<String> = steps
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| {
                    let m = s.get("metric").and_then(Value::as_str).unwrap_or("");
                    let ac = s.get("action").and_then(Value::as_str).unwrap_or("");
                    format!("{m} {ac}")
                })
                .collect()
        })
        .unwrap_or_default();
    let (ng, expr, r1) = ng_and_expression_gate(&texts);
    let (num, num_check, r2) = number_gate(source, &texts);
    json!({
        "status": "ok",
        "steps": steps,
        "ng_violations": ng,
        "expression_warnings": expr,
        "number_violations": num,
        "number_check": num_check,
        "review_required": r1 || r2,
    })
}

/// `POST /api/jobgen/ng_check` — NGワード一括チェック (掲載中求人の点検用バッチ入口)。
///
/// LLMを使わない決定論検査のみ。Python点検層 (hr_listing_audit) から委譲される。
/// req: {"items":[{"key":"<求人id|列名>","text":"..."}]} / res: 違反のあった item のみ返す。
pub async fn jobgen_ng_check(Json(body): Json<Value>) -> Json<Value> {
    let ng = match load_ng_rules() {
        Ok(n) => n,
        Err(e) => {
            return Json(json!({"status":"error","message":format!("NGワードルール読込失敗: {e}")}))
        }
    };
    let items = match body.get("items").and_then(Value::as_array) {
        Some(a) => a,
        None => return Json(json!({"status":"error","message":"items(配列)が必要です"})),
    };
    const MAX_ITEMS: usize = 50_000; // 公開求人×十数列を1リクエストで賄える上限。
    if items.len() > MAX_ITEMS {
        return Json(
            json!({"status":"error","message":format!("items が多すぎます(最大{MAX_ITEMS})")}),
        );
    }
    let mut results: Vec<Value> = Vec::new();
    let mut checked = 0usize;
    for item in items {
        let key = item.get("key").and_then(Value::as_str).unwrap_or("");
        let text = item.get("text").and_then(Value::as_str).unwrap_or("");
        if text.trim().is_empty() {
            continue;
        }
        checked += 1;
        let violations = ng.detect(text);
        if !violations.is_empty() {
            results.push(json!({
                "key": key,
                "violations": violations,
            }));
        }
    }
    Json(json!({"status":"ok","checked": checked, "flagged": results.len(), "results": results}))
}

/// JSON 配列 (オブジェクト要素) の各要素から `key` の文字列値を集める。
/// `arr` が配列でない、または要素に `key` が無ければその要素は飛ばす。
fn strings_at(arr: &Value, key: &str) -> Vec<String> {
    arr.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|item| item.get(key).and_then(Value::as_str).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod key_guard_tests {
    use super::*;

    #[test]
    fn 化けたキーを欠落として見つける() {
        // 実測で出た化け方（2026-09-24、MiniMax-M3）。
        // 1 文字欠落・重複・置換が毎回違う形で混ざるので、
        // 誤綴りリストではなく「required に挙げた名前があるか」で見る。
        let schema = crate::job_gen::strategy::analyze_schema();
        for bad in ["bottenecks", "botttlenecks", "botllenecks", "botlenecks"] {
            let got = json!({
                "surface_strengths": [],
                "hidden_strengths": [],
                bad: [],
            });
            let m = missing_required_keys(&schema, &got);
            assert_eq!(
                m,
                vec!["bottlenecks".to_string()],
                "化け「{bad}」を拾えていない"
            );
        }
    }

    #[test]
    fn 揃っていれば何も返さない() {
        let schema = crate::job_gen::strategy::analyze_schema();
        let got = json!({
            "surface_strengths": ["a"],
            "hidden_strengths": ["b"],
            "bottlenecks": ["c"],
        });
        assert!(missing_required_keys(&schema, &got).is_empty());
    }

    #[test]
    fn 余分なキーがあっても欠落とは言わない() {
        // 化けたキーは余分なキーとしても残る。
        // 欠落だけを報せる（余分は先の工程が読まないので害が無い）。
        let schema = crate::job_gen::strategy::analyze_schema();
        let got = json!({
            "surface_strengths": [],
            "hidden_strengths": [],
            "bottlenecks": [],
            "bottenecks": [],
        });
        assert!(missing_required_keys(&schema, &got).is_empty());
    }

    #[test]
    fn オブジェクトでなければ全部欠落にする() {
        let schema = crate::job_gen::strategy::analyze_schema();
        for got in [json!(null), json!([1, 2]), json!("文字列")] {
            let m = missing_required_keys(&schema, &got);
            assert_eq!(m.len(), 3, "{got:?} のとき required 3 件すべてを欠落にする");
        }
    }

    #[test]
    fn requiredが無いスキーマは検査しない() {
        // required を持たないスキーマもある。そこで全部落とすと、
        // 検査のつもりが壊す側に回る。
        let schema = json!({"type": "object", "properties": {"a": {"type": "string"}}});
        assert!(missing_required_keys(&schema, &json!({})).is_empty());
    }

    #[test]
    fn 工程七の五列も同じ検査に掛かる() {
        // 実測で indeed_job_title が "in" に化けた。
        // 工程⑦は別経路（validate_generated）だが、スキーマを持つ工程は
        // すべて同じ関数で見る形にしてある。
        let schema = json!({
            "type": "object",
            "required": ["project_name", "job_description", "catch_copy", "merit", "indeed_job_title"]
        });
        let got = json!({
            "project_name": "a", "job_description": "b",
            "catch_copy": "c", "merit": "d", "in": "e",
        });
        assert_eq!(
            missing_required_keys(&schema, &got),
            vec!["indeed_job_title".to_string()]
        );
    }
}
