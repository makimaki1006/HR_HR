//! 架電クオリティ: 全シートの共通アクセス層
//!
//! 2026-08-14。GAS 版(`Code.gs` の `buildSheetResponse_`)が 65 シートを
//! 同じ形で読んでいるので、Rust 側も**1つの層**で受ける。
//! シートごとに handler を書くと 65 本になり、GAS の二の舞になる。
//!
//! GAS 版との違い（ここが移行する理由）:
//!   GAS  : ステートレス。CacheService(TTL 6h・90KBチャンク)が切れるたび全行再読込。
//!          集計はブラウザ側。「時間帯ヒート_クロス」は 200,679行 = 33.1MB を毎回送る。
//!   Rust : 常駐メモリに保持。TTL 内は Sheets を叩かない。
//!          絞り込み・集計をサーバ側で行い、必要分だけ返す（実測 6.7KB / 3,407分の1）。
//!
//! 実測値の根拠:
//!   docs\wbs_outputs\ダッシュボード高速化_Rust移行\PoC実測結果_2026-08-14.md

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

use crate::db::sheets_client::SheetsClient;

/// 常駐キャッシュの寿命。
/// GAS の CacheService は 6h だったが、常駐なら再読込が安いので短くして鮮度を優先する。
/// 先読みの定期更新（`cs_dashboard::prefetch`）はこれより短い間隔で回す。
pub const CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// GAS 版 `Code.gs` が読んでいる全シート（2026-08-14 時点で 65 枚）。
///
/// ここに列挙するのは「存在するシート名を型で縛る」ためではなく、
/// **どのシートが画面から参照されているかを1箇所で見えるようにする**ため。
/// GAS 側では 65 個の getter に散っていて全体像が掴めなかった。
pub const KNOWN_SHEETS: &[&str] = &[
    // --- 営業コア ---
    "月次接触規模",
    "曜日別集計",
    "曜日別 owner別",
    "時間帯ヒート",
    "時間帯ヒート_クロス",
    "時間帯ヒート_BPO",
    "N回目架電分析",
    "リサイクル間隔",
    "コンプライアンスパターン",
    "コーラー行動パターン",
    "通話時間バケット",
    "ステージ反復分析",
    "滞留日数",
    "ファネル4段",
    "コホート分析",
    "新規/既存/リサイクル",
    "セグメント_クロス",
    "Recency owner月次",
    "その場失注 owner月次",
    "商談遷移_集計",
    "商談遷移_クロス",
    "成約率_現場ベース",
    "追いかけ停止候補",
    "異常検知",
    "月末予測",
    "kpi_targets",
    // --- Deal Health / リスク ---
    "Deal Health",
    "Deal Health owner月次",
    "リスク統合ボード",
    // --- コンサル ---
    "コンサル行動量_日次",
    "コンサル行動量_月次",
    "コンサル行動量_担当日次",
    "コンサル行動量_担当月次",
    "コンサル勝ち筋分析",
    "コンサル接触率_週次",
    "コンサル接触ログ_週次",
    "コンサル接触ロールアップ",
    "コンサル接触寄与率",
    "コンサル接触寄与率_分布",
    "コンサル接触寄与率_統計",
    "コンサル別ベンチマーク",
    "コンサル別ベンチマーク_月別",
    "コンサル別ベンチマーク_統計",
    "コンサルフェーズKPI",
    "コンサルKGIマトリクス",
    "コンサルMTGタイムライン",
    "コンサルタスク漏れ",
    "コンサルリスクスコア_月次",
    "コンサル健全性_月次",
    "コンサル健全性_月次_active",
    "コンサル担当者360_KPI",
    "コンサル担当者360_Deal一覧",
    "コンサル担当者360_都道府県",
    "コンサル担当者月次推移",
    "コンサル未来アクション",
    "コンサル未来案件_月次",
    "コンサル未来案件_Deal一覧",
    "コンサル未来案件_担当者サマリ",
    // --- 解約分析 ---
    "解約_理由パターン",
    "解約_active予測",
    "解約_コンサル担当別",
    "解約_業界規模マトリクス",
    "解約_モデル指標",
    // --- BPO ---
    "BPO貢献追跡",
    "業種別アクティブ観測",
    // --- 求人・応募 ---
    "求人応募_KPI",
    "求人応募_媒体月次",
    "求人応募_Deal健全性",
    "求人応募_データ品質",
    // 2026-08-17 追加: p8 の C-1 が読む運用シート（現場が手で編集する）。
    //   どちらの一覧にも載っておらず、乖離検出テストの網からも漏れていた。
    "アラート除外リスト",
    // 2026-08-17 追加: **タブが読んでいるのに、ここに載っていなかった7枚**。
    //   ソースから `SHEET_*` を抜いて突き合わせるテストで見つかった。
    //   従来の「KNOWN と ALLOWED を比べる」テストは、**どちらにも
    //   載っていないシートを捕まえられない**という穴があった。
    "月次明細",
    "都道府県月次",
    "メンバーマスタ",
    "BPOコーラー",
    "BPOデータ品質",
    "BPOネクストアクション",
    "BPOネクストアクション明細",
    // 2026-09-05 追加: 営業KPI（`/sales-kpi`）が読む7枚。
    //   `call_quality_app/sales_kpi_sync.gs` が毎朝書く。仕分け（実施/未実施/未処理）は
    //   ここには入っておらず、判定は Rust 側（handlers::sales_kpi）で行う。
    //   現場ヒアリングで判定が変わる見込みがあり、変わるたびにシートを
    //   作り直したくないため、シートには生に近い列だけを置いている。
    "KPI営業_商談",
    "KPI営業_アポ",
    "KPI営業_Cヨミ",
    "KPI営業_架電日次",
    "KPI営業_架電リスト",
    "KPI営業_メンバー",
    "KPI営業_取得条件",
    // 2026-09-07 追加: 週に1行の記録。KPI営業_ で唯一、集計済みの値を持つ。
    //   HubSpot は今の状態しか返さないので、過去の週は材料からは作り直せない。
    //   書くのは Python 側（Hubspot リポジトリ `scripts/sales_kpi/sync_daily.py`）。
    "KPI営業_週次",
    // 2026-09-07 追加: 架電リストの内訳を担当者ごとに持つ。
    //   全社の合計しか出せなかった「架電リストの残り」を、画面のチーム／個人の
    //   絞り込みに連動させるために足した（現場要望）。
    "KPI営業_架電リスト_担当別",
    // 2026-09-11 追加: 決定者・決裁者の入力状況（日 × 担当者）。
    //   /sales-kpi の「決定者・決裁者」タブが読む。日付が違う行が積み上がるので、
    //   画面は最新日とその1つ前の日だけを切り出して使う。
    "KPI営業_決定者",
    // 2026-09-21: コンサルダッシュボード(/consulting)が読む9枚
    "CS_取引",
    "CS_顧客",
    "CS_MTG",
    "CS_月次スナップショット",
    "CS_担当履歴",
    "CS_担当交代",
    "CS_MTG実施日_メール由来",
    "CS_通話明細",
    "CS_プロパティ履歴",
    // 2026-09-22 追加: このデータをいつ作ったか。
    //   毎朝見る画面なので、古いデータを新しいものと誤認させないために出す。
    "CS_メタ",
    // 2026-09-26 追加: 電話の要約（Zoom Phone の文字起こし → MiniMax-M3）。
    //   案件の詳細（/api/consulting/deal-detail）だけが読む。本番に無くても画面は開く
    "CS_通話要約",
    "CS_メール履歴",
    "CS_MTG実施日_Zoom由来",
];

/// 1シートぶんの内容。ヘッダと行を分けて持つ。
///
/// `Vec<HashMap<String,String>>` だと 200,679行 × 8列で HashMap を20万個作ることになり
/// メモリも構築時間も無駄なので、**ヘッダは1本・行は Vec<Arc<str>>** で持つ。
#[derive(Debug, Clone)]
pub struct SheetData {
    pub header: Vec<String>,
    pub rows: Vec<Vec<Arc<str>>>,
    /// 取得した時刻（鮮度の表示に使う）
    pub fetched_at: Instant,
}

impl SheetData {
    /// 列名 → 添字。無ければ None（位置で決め打ちしない）
    pub fn col(&self, name: &str) -> Option<usize> {
        self.header
            .iter()
            .position(|h| h.trim_start_matches('\u{feff}').trim() == name)
    }

    pub fn get<'a>(&self, row: &'a [Arc<str>], name: &str) -> &'a str {
        self.col(name)
            .and_then(|i| row.get(i))
            .map(|s| s.as_ref())
            .unwrap_or("")
    }
}

#[derive(Clone, Default)]
pub struct SheetSnapshot {
    pub data: Option<Arc<SheetData>>,
    pub last_success_at: Option<chrono::DateTime<chrono::Utc>>,
    pub last_failure: Option<Instant>,
    success_started: Option<Instant>,
    failure_started: Option<Instant>,
}

impl SheetSnapshot {
    pub fn is_stale(&self) -> bool {
        self.last_failure.is_some()
            || self
                .data
                .as_ref()
                .is_some_and(|d| d.fetched_at.elapsed() >= CACHE_TTL)
    }

    fn fresh(&self) -> Option<Arc<SheetData>> {
        self.data.as_ref().filter(|_| !self.is_stale()).cloned()
    }

    fn finish(&mut self, started: Instant, result: Result<SheetData>) -> Result<Arc<SheetData>> {
        // 遅れて完了した古い要求は、後の要求が取得した値・失敗状態を上書きしない。
        if self.success_started.is_some_and(|t| t > started) {
            if let Some(data) = &self.data {
                return Ok(data.clone());
            }
        }
        let data = match result {
            Ok(data) => Arc::new(data),
            Err(err) => {
                if self.failure_started.is_none_or(|t| started >= t) {
                    self.last_failure = Some(Instant::now());
                    self.failure_started = Some(started);
                }
                return Err(err);
            }
        };
        self.data = Some(data.clone());
        self.success_started = Some(started);
        self.last_success_at = chrono::Duration::from_std(data.fetched_at.elapsed())
            .ok()
            .and_then(|age| chrono::Utc::now().checked_sub_signed(age));
        if self.failure_started.is_none_or(|t| started >= t) {
            self.last_failure = None;
            self.failure_started = None;
        }
        Ok(data)
    }

    pub fn needs_refresh(&self, force: bool, retry: Duration) -> bool {
        force
            || match self.last_failure {
                Some(miss) => miss.elapsed() >= retry,
                None => self.fresh().is_none(),
            }
    }
}

/// 全シートの常駐キャッシュ。シート単位で TTL を持つ。
pub struct SheetStore {
    inner: RwLock<HashMap<String, SheetSnapshot>>,
}

impl SheetStore {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
        }
    }

    /// キャッシュが生きていれば返す。無ければ Sheets から読んで詰める。
    ///
    /// 戻り値の bool は「キャッシュから返したか」。
    /// 画面に「いつ取得したデータか」を出すために使う
    /// （GAS 版で「読んだ時刻」を「更新時刻」と誤表示していた問題への対応）。
    pub async fn get(&self, client: &SheetsClient, sheet: &str) -> Result<(Arc<SheetData>, bool)> {
        if let Some(data) = self.fresh(sheet).await {
            return Ok((data, true));
        }
        let mut entries = self.inner.write().await;
        let entry = entries.entry(sheet.to_owned()).or_default();
        if let Some(data) = entry.fresh() {
            return Ok((data, true));
        }
        let started = Instant::now();
        entry
            .finish(started, fetch_sheet(client, sheet).await)
            .map(|data| (data, false))
            .with_context(|| format!("シート「{sheet}」の取得に失敗"))
    }

    /// キャッシュが生きていれば返す。**取りに行かない**（読み取りロックだけ）。
    ///
    /// 先読み（`SHEETS`）に入れないシートを、`get` の「書き込みロックを持ったまま取りに行く」経路に
    /// 乗せないために使う。無ければ呼ぶ側が `refresh`（取得中にロックを持たない）で取る。
    pub async fn fresh(&self, sheet: &str) -> Option<Arc<SheetData>> {
        self.inner.read().await.get(sheet)?.fresh()
    }

    /// 最後に成功した値と取得日時。失敗や TTL 切れの後も同じ値を返す。
    pub async fn snapshot(&self, sheet: &str) -> SheetSnapshot {
        self.inner
            .read()
            .await
            .get(sheet)
            .cloned()
            .unwrap_or_default()
    }

    pub async fn latest(&self, sheet: &str) -> Option<Arc<SheetData>> {
        self.snapshot(sheet).await.data
    }

    #[cfg(test)]
    pub async fn put_for_test(&self, sheet: &str, data: SheetData) {
        self.inner
            .write()
            .await
            .entry(sheet.to_owned())
            .or_default()
            .finish(Instant::now(), Ok(data))
            .unwrap();
    }

    /// 取り直して差し替える。**取得のあいだロックを持たない。**
    ///
    /// `get` は TTL が切れていると書き込みロックを持ったまま取りに行くので、
    /// そのあいだ同じストアを読む他の画面も全部待たされる。こちらは取ってから
    /// 一瞬だけロックを取って入れ替えるので、取得中も古いデータを返し続けられる。
    /// 先読みの定期更新（`cs_dashboard::prefetch`）が、TTL が切れる前に呼ぶ。
    pub async fn refresh(&self, client: &SheetsClient, sheet: &str) -> Result<Arc<SheetData>> {
        self.refresh_from(sheet, fetch_sheet(client, sheet)).await
    }

    pub(crate) async fn refresh_from(
        &self,
        sheet: &str,
        fetch: impl std::future::Future<Output = Result<SheetData>>,
    ) -> Result<Arc<SheetData>> {
        let started = Instant::now();
        let result = fetch.await;
        let mut entries = self.inner.write().await;
        let entry = entries.entry(sheet.to_owned()).or_default();
        entry
            .finish(started, result)
            .with_context(|| format!("シート「{sheet}」の取得に失敗"))
    }

    /// 明示的に破棄する（GAS の `?refresh=1` 相当）。
    pub async fn invalidate(&self, sheet: Option<&str>) {
        let mut g = self.inner.write().await;
        match sheet {
            Some(s) => {
                g.remove(s);
            }
            None => g.clear(),
        }
    }

    /// 常駐中のシートと行数（運用時の可視化用）
    pub async fn stats(&self) -> Vec<(String, usize, u64)> {
        let g = self.inner.read().await;
        let mut v: Vec<_> = g
            .iter()
            .filter_map(|(k, e)| {
                let d = e.data.as_ref()?;
                Some((k.clone(), d.rows.len(), d.fetched_at.elapsed().as_secs()))
            })
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v
    }
}

impl Default for SheetStore {
    fn default() -> Self {
        Self::new()
    }
}

async fn fetch_sheet(client: &SheetsClient, sheet: &str) -> Result<SheetData> {
    // 2026-08-17 是正: 以前は `get_sheet_as_rows`(HashMap) を使い、順序不定を
    //   避けるため `header.sort()` していた。結果、**スプレッドシートを
    //   そのまま見るための画面で列がアルファベット順**になり、原本
    //   (owner_id, year_month, pipeline, call_count …) と並びが違っていた。
    //   数値は正しい列に紐づいていたので誤りとしては現れず、見落とされていた。
    //   `get_sheet_as_table` は原本の列順をそのまま返すのでソートは不要。
    //
    // 2026-11-17: 本文から同じ値をまとめた `Arc<str>` の表へ直接読む
    //   （値の種類が少ない列＝都道府県・業種・ステージ名などを使い回す。
    //   以前はここで `Vec<Vec<String>>` から作り直していた）。
    let (header, rows) = client.get_sheet_as_shared_table(sheet).await?;
    Ok(SheetData {
        header,
        rows,
        fetched_at: Instant::now(),
    })
}

// ---------------------------------------------------------------- 汎用クエリ

/// 汎用の絞り込み・集計指定。
/// GAS 側でブラウザがやっていたことを、そのままサーバ側で受けられるようにする。
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct SheetQuery {
    /// 絞り込み。`列名=値` を複数。値が空なら絞らない。
    #[serde(default)]
    pub filter: HashMap<String, String>,
    /// 集計のキーにする列（複数可）。空なら集計せず行をそのまま返す。
    #[serde(default)]
    pub group_by: Vec<String>,
    /// 合計する列。group_by 指定時のみ有効。
    #[serde(default)]
    pub sum: Vec<String>,
    /// 返す最大行数。集計しない場合の保険（全件を送らないため）。
    pub limit: Option<usize>,
}

// 2026-08-17 注記: **この構造体には現在 HTTP ルートが無い**（`sheets::query` を
// 内部から呼ぶだけ）。そのため応答に `ignored_params` を持たせる先が無く、
// ここでは受理リストと腐り検出テストだけを置いてある。
// ルートを生やすときは、ハンドラで
// `query_audit::audit_query::<SheetQuery>("sheets", raw.as_deref())` を呼び、
// `SheetResponse` に `ignored_params` を足すこと。
//
// なお `filter` は `HashMap<String,String>`、`group_by`/`sum` は `Vec<String>` なので、
// この構造体は **URL クエリ文字列では復元できない**（p7 と同じ罠）。
// ルートを生やすなら POST + JSON にすること。
crate::accepted_params!(SheetQuery, sheet_query_accepted =>
    "filter", "group_by", "sum", "limit");

#[derive(Debug, Serialize)]
pub struct SheetResponse {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    /// 絞り込み後・集計前の行数
    pub matched_rows: usize,
    /// シート全体の行数
    pub total_rows: usize,
    pub from_cache: bool,
    pub elapsed_ms: u128,
    /// limit で切り捨てた場合に true。黙って切らないための旗。
    pub truncated: bool,
}

fn num(s: &str) -> f64 {
    s.trim().replace(',', "").parse::<f64>().unwrap_or(0.0)
}

/// 絞り込み → （指定があれば）集計 して返す。
pub fn query(data: &SheetData, q: &SheetQuery) -> SheetResponse {
    let started = Instant::now();

    // --- 絞り込み ---
    let filters: Vec<(usize, &str)> = q
        .filter
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .filter_map(|(k, v)| data.col(k).map(|i| (i, v.as_str())))
        .collect();

    let matched: Vec<&Vec<Arc<str>>> = data
        .rows
        .iter()
        .filter(|row| {
            filters
                .iter()
                .all(|(i, v)| row.get(*i).map(|c| c.as_ref()) == Some(*v))
        })
        .collect();
    let matched_rows = matched.len();

    // --- 集計しない場合 ---
    if q.group_by.is_empty() {
        let limit = q.limit.unwrap_or(usize::MAX);
        let truncated = matched_rows > limit;
        let rows = matched
            .iter()
            .take(limit)
            .map(|r| r.iter().map(|c| c.to_string()).collect())
            .collect();
        return SheetResponse {
            header: data.header.clone(),
            rows,
            matched_rows,
            total_rows: data.rows.len(),
            from_cache: true,
            elapsed_ms: started.elapsed().as_millis(),
            truncated,
        };
    }

    // --- 集計する場合 ---
    let gi: Vec<usize> = q.group_by.iter().filter_map(|c| data.col(c)).collect();
    let si: Vec<usize> = q.sum.iter().filter_map(|c| data.col(c)).collect();

    let mut acc: HashMap<Vec<Arc<str>>, Vec<f64>> = HashMap::new();
    for row in &matched {
        let key: Vec<Arc<str>> = gi
            .iter()
            .map(|i| row.get(*i).cloned().unwrap_or_else(|| Arc::from("")))
            .collect();
        let e = acc.entry(key).or_insert_with(|| vec![0.0; si.len()]);
        for (n, i) in si.iter().enumerate() {
            e[n] += num(row.get(*i).map(|s| s.as_ref()).unwrap_or(""));
        }
    }

    let mut header: Vec<String> = q.group_by.clone();
    header.extend(q.sum.clone());

    let mut rows: Vec<Vec<String>> = acc
        .into_iter()
        .map(|(k, v)| {
            let mut r: Vec<String> = k.iter().map(|s| s.to_string()).collect();
            // 整数で表せる値は小数点を出さない（画面で 12.0 と出ると読みにくい）
            r.extend(v.iter().map(|x| {
                if x.fract() == 0.0 {
                    format!("{}", *x as i64)
                } else {
                    format!("{x}")
                }
            }));
            r
        })
        .collect();
    // 順序を安定させる（HashMap のままだと毎回並びが変わる）
    rows.sort();

    SheetResponse {
        header,
        rows,
        matched_rows,
        total_rows: data.rows.len(),
        from_cache: true,
        elapsed_ms: started.elapsed().as_millis(),
        truncated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SheetData {
        let header = vec![
            "owner_id".to_string(),
            "prefecture".to_string(),
            "dial".to_string(),
            "apo".to_string(),
        ];
        let mk = |o: &str, p: &str, d: &str, a: &str| -> Vec<Arc<str>> {
            vec![Arc::from(o), Arc::from(p), Arc::from(d), Arc::from(a)]
        };
        SheetData {
            header,
            rows: vec![
                mk("1", "東京都", "100", "2"),
                mk("1", "東京都", "50", "1"),
                mk("2", "大阪府", "30", "0"),
            ],
            fetched_at: Instant::now(),
        }
    }

    #[test]
    fn 列は名前で引ける() {
        let d = sample();
        assert_eq!(d.col("prefecture"), Some(1));
        assert_eq!(
            d.col("存在しない列"),
            None,
            "無い列は None（位置で決め打ちしない）"
        );
    }

    #[test]
    fn 絞り込みができる() {
        let d = sample();
        let mut f = HashMap::new();
        f.insert("prefecture".to_string(), "東京都".to_string());
        let r = query(
            &d,
            &SheetQuery {
                filter: f,
                ..Default::default()
            },
        );
        assert_eq!(r.matched_rows, 2);
        assert_eq!(r.total_rows, 3);
    }

    #[test]
    fn 集計ができる() {
        let d = sample();
        let r = query(
            &d,
            &SheetQuery {
                group_by: vec!["owner_id".into()],
                sum: vec!["dial".into(), "apo".into()],
                ..Default::default()
            },
        );
        assert_eq!(r.rows.len(), 2, "owner ごとに畳まれる");
        let owner1 = r.rows.iter().find(|x| x[0] == "1").unwrap();
        assert_eq!(owner1[1], "150");
        assert_eq!(owner1[2], "3");
    }

    #[test]
    fn 空文字の絞り込みは無視される() {
        // 画面の「全て」に相当。空文字で0件になると使い物にならない
        let d = sample();
        let mut f = HashMap::new();
        f.insert("prefecture".to_string(), String::new());
        let r = query(
            &d,
            &SheetQuery {
                filter: f,
                ..Default::default()
            },
        );
        assert_eq!(r.matched_rows, 3);
    }

    #[test]
    fn limitで切ったらtruncatedが立つ() {
        // 黙って切り捨てない（GAS 版で「上位N件のみ」を明示せず誤読させた反省）
        let d = sample();
        let r = query(
            &d,
            &SheetQuery {
                limit: Some(2),
                ..Default::default()
            },
        );
        assert_eq!(r.rows.len(), 2);
        assert!(r.truncated);
    }

    #[test]
    fn 集計結果の並びが安定する() {
        let d = sample();
        let q = || SheetQuery {
            group_by: vec!["owner_id".into()],
            sum: vec!["dial".into()],
            ..Default::default()
        };
        let a = query(&d, &q());
        let b = query(&d, &q());
        assert_eq!(a.rows, b.rows, "同じ入力なら同じ並びで返る");
    }

    #[test]
    fn 全シートが列挙されている() {
        // GAS 側 Code.gs の buildSheetResponse_ 呼び出し数と一致すること（2026-08-14 時点 69枚）。
        //
        // 注意: 突き合わせるときの抽出は **改行を跨ぐ呼び出しも拾う** こと。
        //   buildSheetResponse_(
        //     CACHE_KEY_X,
        //     'シート名'
        //   )
        // という書き方が実在し、1行だけを見る正規表現では 65枚に見えて
        // 「コンサル勝ち筋分析 / コンサル行動量_担当日次 / コンサル行動量_担当月次」の
        // 3枚を取りこぼした（実際に一度間違えた）。
        //
        // 2026-08-17: 69 → 77。GAS の `buildSheetResponse_` を数えた 69枚に加えて、
        //   **Rust のタブが実際に読んでいるのに載っていなかった8枚**を足した
        //   （月次明細 / 都道府県月次 / メンバーマスタ / BPO系4枚 / アラート除外リスト）。
        //   GAS 側では別の経路で読んでいたため `buildSheetResponse_` の数え上げから
        //   漏れていた。**「GAS の呼び出し数」だけを正にすると取りこぼす**ことが分かった。
        //   実際に使われている名前はソースから抜いて突き合わせる別のテスト
        //   (`tabs::tests::タブが読むシートは両方の一覧に載っている`) が担保する。
        // 2026-09-05: 77 → 84。営業KPI(`/sales-kpi`)が読む7枚を足した
        //   （KPI営業_商談 / アポ / Cヨミ / 架電日次 / 架電リスト / メンバー / 取得条件）。
        //   これらは Python の日次同期が書くもので、GAS 版には存在しない。
        // 2026-09-07: 84 → 85。週次スナップショット（KPI営業_週次）を足した。
        // 2026-09-07: 85 → 86。架電リストの担当者別（KPI営業_架電リスト_担当別）を足した。
        // 2026-09-11: 86 → 87。決定者・決裁者の入力状況（KPI営業_決定者）を足した。
        // 2026-09-26: 97 → 98。電話の要約（CS_通話要約。案件の詳細が読む）を足した。
        assert_eq!(
            KNOWN_SHEETS.len(),
            100,
            "KNOWN_SHEETS の枚数が変わっている。増やしたのが意図的なら、
             タブが実際に読んでいるかを確認したうえでこの数を更新すること"
        );
    }

    #[test]
    fn シート名に重複がない() {
        let mut v: Vec<&str> = KNOWN_SHEETS.to_vec();
        v.sort();
        let n = v.len();
        v.dedup();
        assert_eq!(v.len(), n, "KNOWN_SHEETS に重複がある");
    }
}
