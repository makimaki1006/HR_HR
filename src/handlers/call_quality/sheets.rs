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
use std::sync::atomic::{AtomicU64, Ordering};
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

    /// 列の位置を 1 回だけ求めた表。`get` を行ごとに呼ぶ所で使う (`get` は呼ぶたびに見出しを前から探す)。
    /// 見出しは作った時のものなので、1 回の処理の中で作って使い、見出しを書き換えたら作り直す
    pub fn cols(&self) -> Cols<'_> {
        let mut ix = HashMap::with_capacity(self.header.len());
        for (i, h) in self.header.iter().enumerate() {
            // 同じ名前の列が 2 つあれば前の方 (`col` と同じ)
            ix.entry(h.trim_start_matches('\u{feff}').trim())
                .or_insert(i);
        }
        Cols { sheet: self, ix }
    }
}

/// [`SheetData::cols`] で作る、列の位置を覚えた表。`get` / `col` は [`SheetData`] と同じ結果を返す。
/// ほかの欄・関数は元の表のもの (`Deref`)
pub struct Cols<'a> {
    sheet: &'a SheetData,
    ix: HashMap<&'a str, usize>,
}

impl Cols<'_> {
    /// 列名 → 添字。無ければ None
    pub fn col(&self, name: &str) -> Option<usize> {
        self.ix.get(name).copied()
    }

    pub fn get<'r>(&self, row: &'r [Arc<str>], name: &str) -> &'r str {
        self.col(name)
            .and_then(|i| row.get(i))
            .map(|s| s.as_ref())
            .unwrap_or("")
    }
}

impl std::ops::Deref for Cols<'_> {
    type Target = SheetData;
    fn deref(&self) -> &SheetData {
        self.sheet
    }
}

/// 全シートの常駐キャッシュ。シート単位で TTL を持つ。
pub struct SheetStore {
    /// 値と、その値を取りに行き始めた順番
    inner: RwLock<HashMap<String, (u64, Arc<SheetData>)>>,
    /// 取りに行き始めた順番。先に始めて後から終わった取得が、新しい値を上書きしないために使う
    started: AtomicU64,
    /// `invalidate` のたびに増やす。取得の途中で捨てられたら、取った値を入れない
    /// (書き込みの途中に読んだ値を、書き込みが済んだあとに覚えないため)
    dropped: AtomicU64,
}

impl SheetStore {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(HashMap::new()),
            started: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    /// キャッシュが生きていれば返す。無ければ Sheets から読んで詰める。
    ///
    /// 戻り値の bool は「キャッシュから返したか」。
    /// 画面に「いつ取得したデータか」を出すために使う
    /// （GAS 版で「読んだ時刻」を「更新時刻」と誤表示していた問題への対応）。
    pub async fn get(&self, client: &SheetsClient, sheet: &str) -> Result<(Arc<SheetData>, bool)> {
        {
            let g = self.inner.read().await;
            if let Some((_, d)) = g.get(sheet) {
                if d.fetched_at.elapsed() < CACHE_TTL {
                    return Ok((Arc::clone(d), true));
                }
            }
        }
        // 書き込みロックを取り直して再確認（同時リクエストで二重fetchしない）
        let mut g = self.inner.write().await;
        if let Some((_, d)) = g.get(sheet) {
            if d.fetched_at.elapsed() < CACHE_TTL {
                return Ok((Arc::clone(d), true));
            }
        }
        let order = self.start();
        let data = fetch_sheet(client, sheet)
            .await
            .with_context(|| format!("シート「{sheet}」の取得に失敗"))?;
        let arc = Arc::new(data);
        g.insert(sheet.to_string(), (order, Arc::clone(&arc)));
        Ok((arc, false))
    }

    /// キャッシュが生きていれば返す。**取りに行かない**（読み取りロックだけ）。
    ///
    /// 先読み（`SHEETS`）に入れないシートを、`get` の「書き込みロックを持ったまま取りに行く」経路に
    /// 乗せないために使う。無ければ呼ぶ側が `refresh`（取得中にロックを持たない）で取る。
    pub async fn fresh(&self, sheet: &str) -> Option<Arc<SheetData>> {
        let g = self.inner.read().await;
        g.get(sheet)
            .map(|(_, d)| d)
            .filter(|d| d.fetched_at.elapsed() < CACHE_TTL)
            .map(Arc::clone)
    }

    /// 手元にある最後の値を返す。**期限 (TTL) を過ぎていても返し、取りに行かない。**
    ///
    /// 期限を過ぎた枚もメモリから消していない (取り直しの `refresh`・`get` で差し替えるか、
    /// `invalidate` で消すまで残る) ので、これで返しても持つ量は増えない。
    /// 案件管理の画面は読み込みを待たない作りなので、夜のあいだ取り直さず期限が切れていても
    /// 前回の値で答える (2026-11-16。取り直しは `cs_dashboard::note_view` が裏で始める)。
    pub async fn latest(&self, sheet: &str) -> Option<Arc<SheetData>> {
        self.inner
            .read()
            .await
            .get(sheet)
            .map(|(_, d)| Arc::clone(d))
    }

    /// テスト用: 取得したことにして入れる
    #[cfg(test)]
    pub async fn put_for_test(&self, sheet: &str, data: SheetData) {
        let order = self.start();
        self.inner
            .write()
            .await
            .insert(sheet.to_string(), (order, Arc::new(data)));
    }

    /// 取り直して差し替える。**取得のあいだロックを持たない。**
    ///
    /// `get` は TTL が切れていると書き込みロックを持ったまま取りに行くので、
    /// そのあいだ同じストアを読む他の画面も全部待たされる。こちらは取ってから
    /// 一瞬だけロックを取って入れ替えるので、取得中も古いデータを返し続けられる。
    /// 先読みの定期更新（`cs_dashboard::prefetch`）が、TTL が切れる前に呼ぶ。
    ///
    /// 取得のあいだに `invalidate` が呼ばれたら、取った値は返すが覚えない (次に読む人が取り直す)。
    pub async fn refresh(&self, client: &SheetsClient, sheet: &str) -> Result<Arc<SheetData>> {
        self.refresh_with(sheet, fetch_sheet(client, sheet)).await
    }

    /// `refresh` の本体。先に始めた取得が後から終わったときは入れずに、入っている新しい値を返す。
    async fn refresh_with(
        &self,
        sheet: &str,
        fetch: impl std::future::Future<Output = Result<SheetData>>,
    ) -> Result<Arc<SheetData>> {
        let before = self.dropped.load(Ordering::SeqCst);
        let order = self.start();
        let data = fetch
            .await
            .with_context(|| format!("シート「{sheet}」の取得に失敗"))?;
        let arc = Arc::new(data);
        let mut g = self.inner.write().await;
        if let Some((held, newer)) = g.get(sheet) {
            if *held > order {
                return Ok(Arc::clone(newer));
            }
        }
        if self.dropped.load(Ordering::SeqCst) == before {
            g.insert(sheet.to_string(), (order, Arc::clone(&arc)));
        }
        Ok(arc)
    }

    fn start(&self) -> u64 {
        self.started.fetch_add(1, Ordering::SeqCst)
    }

    /// 明示的に破棄する（GAS の `?refresh=1` 相当）。
    ///
    /// `get` は取得のあいだ書き込みのロックを持つので、取得の途中の値はこの後で消える。
    /// `refresh` は取得のあいだロックを持たないので、数を増やして、途中で取った値を入れさせない。
    pub async fn invalidate(&self, sheet: Option<&str>) {
        let mut g = self.inner.write().await;
        self.dropped.fetch_add(1, Ordering::SeqCst);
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
            .map(|(k, (_, d))| (k.clone(), d.rows.len(), d.fetched_at.elapsed().as_secs()))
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

    /// 「読み直す」のあとに、先に始まっていた定期の取り直しが終わっても、古い値で上書きしない。
    #[tokio::test]
    async fn 先に始めた取り直しが後から終わっても新しい値を残す() {
        let store = SheetStore::new();
        let named = |name: &str| SheetData {
            header: vec![name.into()],
            rows: vec![],
            fetched_at: Instant::now(),
        };
        let (finish, wait) = tokio::sync::oneshot::channel::<()>();
        let old = store.refresh_with("CS_取引", async {
            wait.await.unwrap();
            Ok(named("古い"))
        });
        let new = async {
            let data = store
                .refresh_with("CS_取引", async { Ok(named("新しい")) })
                .await
                .unwrap();
            finish.send(()).unwrap();
            data
        };
        let (old, new) = tokio::join!(old, new);
        assert_eq!(new.header[0], "新しい");
        assert_eq!(old.unwrap().header[0], "新しい");
        assert_eq!(store.latest("CS_取引").await.unwrap().header[0], "新しい");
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
