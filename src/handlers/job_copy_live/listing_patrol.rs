//! 求人修正巡回（週 1 回、2026-12-05）。
//!
//! 求人チェック (`salary_check`) と同じ読み取り・同じ判定で、HRハッカーと AirWork に掲載中の求人の指摘を出し直し、
//! 前の週の結果（同じスプレッドシートの前のタブ）と比べて、残っている・直った・新しく出た・掲載が終わったを付ける。
//! 本文が書き換わったか、どの欄が何から何に変わったかは、HubSpot の本文の変更履歴から読む。
//! 結果は `LISTING_PATROL_SHEET_ID` のスプレッドシートに「巡回 YYYY-MM-DD」のタブを足して書く（前のタブは残す）。
//! 状態は持たない。前の週のタブが前回の結果で、人が書いた「チェック」「メモ」も次の週へ引き継ぐ。
//! HubSpot には書かない。求人票も直さない。
use super::salary_check::{self, Listing, Media, SalaryCheckFinding};
use super::*;
use crate::portal::sheets::{a1, GoogleSheetsApi, SheetsApi};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, Timelike, Utc, Weekday};

/// 結果を書くスプレッドシート。未設定なら巡回は動かない。
const ENV_SHEET: &str = "LISTING_PATROL_SHEET_ID";
/// シートを読み書きするサービスアカウントの鍵（既存。シートにこのアカウントを編集者として追加する）。
const ENV_KEY: &str = "GOOGLE_SA_KEY_B64";
const TAB_PREFIX: &str = "巡回 ";
/// 毎週この曜日・時刻（日本時間）を過ぎたら、その週のタブを作る。
const RUN_WEEKDAY: Weekday = Weekday::Mon;
const RUN_HOUR: u32 = 7;
/// その週のタブができているかを確かめる間隔（シートのタブ一覧を読むだけ）。
const POLL: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// 起動直後は他の読み込み（索引など）を先に通す。
const FIRST_WAIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

const HRH_BODY: &str = "hrh_kyuujinhyou_honbun";
const AW_BODY: &str = "aw_kyuujinhyou_honbun";
/// 専用PC が AirWork の取得で止まった求人票に書く（2026-12-05 依頼。まだ無い間は 0 件として扱う）。
const STOP_REASON: &str = "aw_shutoku_teishi_riyuu";
const STOP_SINCE: &str = "aw_shutoku_teishi_bi";
const LAST_CSV: &str = "saishuu_csv_kenshutsu_bi";

const FIRST: &str = "初回の一覧";
const NEW: &str = "新しく出た指摘";
const REMAINS: &str = "未修正";
const CHANGED_REMAINS: &str = "中身が変わったが指摘は残る";
const LOGIN_STOP: &str = "ログインで止まっている";
const FIXED: &str = "直った";
const ENDED: &str = "掲載終了";
const GONE_SAME: &str = "中身は同じで指摘が消えた";
/// 次の週も追いかける状態。ほかの状態（直った・掲載終了など）はその週だけ出して、次の週は載せない。
const OPEN: [&str; 5] = [FIRST, NEW, REMAINS, CHANGED_REMAINS, LOGIN_STOP];
const ORDER: [&str; 8] = [
    NEW,
    FIRST,
    REMAINS,
    CHANGED_REMAINS,
    LOGIN_STOP,
    FIXED,
    ENDED,
    GONE_SAME,
];

const HEADER: [&str; 20] = [
    "状態",
    "状態の理由",
    "媒体",
    "求人ID",
    "案件名",
    "会社名",
    "担当",
    "区分",
    "強さ",
    "内容",
    "初めて出た日",
    "本文が変わった日時",
    "変わった欄",
    "変わった中身（前 → 後）",
    "チェック",
    "メモ",
    "求人ページ",
    "HubSpot",
    "HubSpot の求人票ID",
    "巡回の時刻",
];

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("日本時間")
}

/// その時点で最新の巡回の回（直近の月曜 7:00 を過ぎた週の月曜）。
fn slot(now: DateTime<Utc>) -> NaiveDate {
    let t = now.with_timezone(&jst());
    let back = (t.weekday().num_days_from_monday() + 7 - RUN_WEEKDAY.num_days_from_monday()) % 7;
    let mut day = t.date_naive() - chrono::Duration::days(back as i64);
    if back == 0 && t.hour() < RUN_HOUR {
        day -= chrono::Duration::days(7);
    }
    day
}

fn tab_title(day: NaiveDate) -> String {
    format!("{TAB_PREFIX}{}", day.format("%Y-%m-%d"))
}

fn jst_text(t: DateTime<Utc>) -> String {
    t.with_timezone(&jst()).format("%Y-%m-%d %H:%M").to_string()
}

fn media_of(label: &str) -> Option<Media> {
    [Media::HrHacker, Media::AirWork]
        .into_iter()
        .find(|m| m.label() == label)
}

fn severity_label(key: &str) -> &'static str {
    match key {
        "strong" => "強い",
        "medium" => "中くらい",
        "weak" => "弱い",
        "text" => "記載の誤り",
        _ => "判断できない",
    }
}

type Key = (String, String, String); // (媒体の名前, HubSpot の求人票 ID, 区分の名前)

#[derive(Default, Clone)]
struct Row {
    status: String,
    why: String,
    media: String,
    media_id: String,
    name: String,
    company: String,
    owner: String,
    category: String,
    severity: String,
    detail: String,
    first_seen: String,
    changed_at: String,
    changed_fields: String,
    change_text: String,
    check: String,
    memo: String,
    page: String,
    hubspot: String,
    listing_id: String,
    run_at: String,
}

impl Row {
    fn cells(&self) -> Vec<String> {
        [
            &self.status,
            &self.why,
            &self.media,
            &self.media_id,
            &self.name,
            &self.company,
            &self.owner,
            &self.category,
            &self.severity,
            &self.detail,
            &self.first_seen,
            &self.changed_at,
            &self.changed_fields,
            &self.change_text,
            &self.check,
            &self.memo,
            &self.page,
            &self.hubspot,
            &self.listing_id,
            &self.run_at,
        ]
        .into_iter()
        .cloned()
        .collect()
    }

    /// 前の週のタブの 1 行（見出しの名前で読むので、人が列を足しても読める）。
    fn from_cells(header: &[String], cells: &[String]) -> Row {
        let get = |name: &str| {
            header
                .iter()
                .position(|h| h == name)
                .and_then(|i| cells.get(i))
                .cloned()
                .unwrap_or_default()
        };
        Row {
            status: get(HEADER[0]),
            why: get(HEADER[1]),
            media: get(HEADER[2]),
            media_id: get(HEADER[3]),
            name: get(HEADER[4]),
            company: get(HEADER[5]),
            owner: get(HEADER[6]),
            category: get(HEADER[7]),
            severity: get(HEADER[8]),
            detail: get(HEADER[9]),
            first_seen: get(HEADER[10]),
            changed_at: get(HEADER[11]),
            changed_fields: get(HEADER[12]),
            change_text: get(HEADER[13]),
            check: get(HEADER[14]),
            memo: get(HEADER[15]),
            page: get(HEADER[16]),
            hubspot: get(HEADER[17]),
            listing_id: get(HEADER[18]),
            run_at: get(HEADER[19]),
        }
    }

    fn key(&self) -> Key {
        (
            self.media.clone(),
            self.listing_id.clone(),
            self.category.clone(),
        )
    }
}

fn sheet_err(e: crate::handlers::portal_test::google::GoogleError) -> String {
    format!("Google シートの呼び出しに失敗 ({e:?})")
}

fn read_err(e: ReadError) -> String {
    format!("HubSpot の読み取りに失敗 ({})", e.1)
}

/// 起動時に呼ぶ。シートが設定されていなければ何もしない。
pub(super) fn start_worker(service: &Arc<JobReadService>) {
    let sheet = match std::env::var(ENV_SHEET) {
        Ok(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => {
            tracing::info!("求人修正巡回: {ENV_SHEET} が未設定のため動かしません");
            return;
        }
    };
    let Some(api) = GoogleSheetsApi::from_env_var(ENV_KEY) else {
        tracing::warn!("求人修正巡回: {ENV_KEY} を読めないため動かしません");
        return;
    };
    let service = service.clone();
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_WAIT).await;
        loop {
            let title = tab_title(slot(Utc::now()));
            match done(api.as_ref(), &sheet, &title).await {
                // 取得は書けたのに一覧の作り直しだけ失敗していたら、ここでやり直す
                Ok(true) => match super::bruru_patrol::rebuild_lists_if_behind().await {
                    Ok(None) => {}
                    Ok(Some(s)) => tracing::info!("求人修正巡回: 修正箇所の一覧を作り直した（{s}）"),
                    Err(e) => tracing::error!(
                        "求人修正巡回: 修正箇所の一覧を作り直せなかった（{e}）。30 分後にやり直す"
                    ),
                },
                Ok(false) => match run(&service, api.as_ref(), &sheet, &title).await {
                    Ok(summary) => {
                        tracing::info!("求人修正巡回: 「{title}」を書いた（{summary}）");
                        // 新しい週の分で「修正箇所 一覧・集計」を作り直す（ブルルの毎朝の分と合わせる）
                        match super::bruru_patrol::rebuild_lists_from_env().await {
                            Ok(s) => tracing::info!("求人修正巡回: 修正箇所の一覧を作り直した（{s}）"),
                            Err(e) => tracing::error!("求人修正巡回: 修正箇所の一覧を作り直せなかった（{e}）"),
                        }
                    }
                    Err(e) => tracing::warn!("求人修正巡回: 「{title}」を作れなかった（{e}）。30 分後にやり直す"),
                },
                Err(e) => tracing::warn!(
                    "求人修正巡回: シートを読めなかった（{e}）。シートに {} を編集者として追加しているか確かめる",
                    api.client_email()
                ),
            }
            tokio::time::sleep(POLL).await;
        }
    });
}

/// 手で 1 回回す（`src/bin/listing_patrol_once.rs`）。タブの名前を指定でき、同じ名前のタブがあれば作らない。
pub async fn run_once_from_env(title: Option<String>) -> Result<String, String> {
    let token = std::env::var("HUBSPOT_ACCESS_TOKEN")
        .map_err(|_| "HUBSPOT_ACCESS_TOKEN が未設定".to_string())?;
    let sheet = std::env::var(ENV_SHEET).map_err(|_| format!("{ENV_SHEET} が未設定"))?;
    let api = GoogleSheetsApi::from_env_var(ENV_KEY).ok_or(format!("{ENV_KEY} を読めない"))?;
    let service = JobReadService::new(token).map_err(read_err)?;
    let title = title.unwrap_or_else(|| tab_title(slot(Utc::now())));
    if api
        .tabs(&sheet)
        .await
        .map_err(sheet_err)?
        .iter()
        .any(|t| t.title == title)
    {
        return Err(format!("「{title}」のタブがもうある"));
    }
    run(&service, api.as_ref(), &sheet, &title).await
}

/// その週のタブが書き終わっているか（見出しの行があるか）。
async fn done(api: &dyn SheetsApi, sheet: &str, title: &str) -> Result<bool, String> {
    let tabs = api.tabs(sheet).await.map_err(sheet_err)?;
    if !tabs.iter().any(|t| t.title == title) {
        return Ok(false);
    }
    let got = api
        .batch_get(sheet, &[a1(title, "A1:A1")])
        .await
        .map_err(sheet_err)?;
    Ok(got
        .first()
        .and_then(|g| g.first())
        .and_then(|r| r.first())
        .is_some_and(|c| c == HEADER[0]))
}

struct Prev {
    rows: Vec<Row>,
    run_at: Option<DateTime<Utc>>,
}

/// 今回より前で、書き終わっている一番新しいタブ。
async fn previous(api: &dyn SheetsApi, sheet: &str, title: &str) -> Result<Option<Prev>, String> {
    let mut titles: Vec<String> = api
        .tabs(sheet)
        .await
        .map_err(sheet_err)?
        .into_iter()
        .map(|t| t.title)
        .filter(|t| t.starts_with(TAB_PREFIX) && t.as_str() < title)
        .collect();
    titles.sort();
    for t in titles.into_iter().rev() {
        let got = api
            .batch_get(sheet, &[a1(&t, "A1:Z")])
            .await
            .map_err(sheet_err)?;
        let Some(grid) = got.into_iter().next() else {
            continue;
        };
        let Some((header, body)) = grid.split_first() else {
            continue;
        };
        if header.first().map(String::as_str) != Some(HEADER[0]) {
            continue;
        }
        let rows: Vec<Row> = body
            .iter()
            .map(|cells| Row::from_cells(header, cells))
            .filter(|r| !r.listing_id.is_empty())
            .collect();
        let run_at = rows
            .iter()
            .find_map(|r| DateTime::parse_from_rfc3339(&r.run_at).ok())
            .map(|t| t.with_timezone(&Utc));
        return Ok(Some(Prev { rows, run_at }));
    }
    Ok(None)
}

/// AirWork の取得がログインで止まっている求人票（HubSpot の ID → 画面に出す文）。
async fn login_stops(service: &JobReadService) -> Result<BTreeMap<String, String>, String> {
    let hs = service.hs.background();
    let path = format!("/crm/v3/properties/0-420/{STOP_REASON}");
    match hs.read_raw(false, &path, &[], None).await {
        Ok(reply) if reply.status == 404 => return Ok(BTreeMap::new()),
        Ok(reply) if (200..300).contains(&reply.status) => {}
        Ok(reply) => return Err(format!("HubSpot の項目の確認が {} で失敗", reply.status)),
        Err(e) => return Err(format!("HubSpot の項目の確認に失敗 ({e})")),
    }
    let rows = salary_check::load(
        service,
        Media::AirWork,
        json!([
            {"propertyName": "id_airwork", "operator": "HAS_PROPERTY"},
            {"propertyName": "kyuujin_status", "operator": "EQ", "value": "公開中"},
            {"propertyName": STOP_REASON, "operator": "HAS_PROPERTY"}
        ]),
        &[STOP_REASON, STOP_SINCE, LAST_CSV],
    )
    .await
    .map_err(read_err)?;
    Ok(rows
        .into_iter()
        .map(|l| {
            let p = |k: &str| {
                l.properties
                    .get(k)
                    .and_then(|v| v.clone())
                    .filter(|v| !v.trim().is_empty())
            };
            let text = format!(
                "{}（{} から。HubSpot の本文は最後に取れた {} のまま）",
                p(STOP_REASON).unwrap_or_default(),
                p(STOP_SINCE).unwrap_or_else(|| "日付なし".into()),
                p(LAST_CSV).unwrap_or_else(|| "日付なし".into()),
            );
            (l.id, text)
        })
        .collect())
}

/// 本文を欄ごとに分ける（求人チェックと同じ分け方）。
fn fields(media: Media, body: &str) -> Vec<(&'static str, String)> {
    match media {
        Media::HrHacker => {
            let map = crate::listing_salary_check::parse_body(body);
            let mut seen = BTreeSet::new();
            crate::job_gen::hrhacker::HRHACKER_COLUMNS
                .iter()
                .filter(|c| seen.insert(**c))
                .map(|c| (*c, map.get(c).cloned().unwrap_or_default()))
                .collect()
        }
        Media::AirWork => crate::listing_airwork_check::parse_body(body),
    }
}

/// 違うところの前後だけを短く出す（同じ頭と尻尾を落とし、前に少しだけ文脈を残す）。
fn diff_pair(old: &str, new: &str) -> (String, String) {
    // 短い欄（給与形態など）は、切らずにそのまま出す。
    let flat = |v: &str| v.trim().replace('\n', " ");
    if old.chars().count() <= 40 && new.chars().count() <= 40 {
        let show = |v: String| {
            if v.is_empty() {
                "（空）".to_string()
            } else {
                v
            }
        };
        return (show(flat(old)), show(flat(new)));
    }
    let o: Vec<char> = old.chars().collect();
    let n: Vec<char> = new.chars().collect();
    let mut head = 0;
    while head < o.len() && head < n.len() && o[head] == n[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < o.len() - head
        && tail < n.len() - head
        && o[o.len() - 1 - tail] == n[n.len() - 1 - tail]
    {
        tail += 1;
    }
    let from = head.saturating_sub(10);
    let clip = |v: &[char], end: usize| -> String {
        let part: String = v[from..end].iter().collect();
        let part = part.replace('\n', " ");
        let short: String = part.chars().take(60).collect();
        let mut s = String::new();
        if from > 0 {
            s.push('…');
        }
        s.push_str(&short);
        if part.chars().count() > 60 || end < v.len() {
            s.push('…');
        }
        if s.is_empty() {
            "（空）".into()
        } else {
            s
        }
    };
    (clip(&o, o.len() - tail), clip(&n, n.len() - tail))
}

struct Change {
    at: DateTime<Utc>,
    fields: Vec<&'static str>,
    text: String,
}

/// 前の巡回の後に本文が書き換わっていれば、その日時と変わった欄。履歴は新しい順。
fn change_since(
    media: Media,
    history: &[(DateTime<Utc>, String)],
    since: DateTime<Utc>,
) -> Option<Change> {
    let (newest_at, now) = history.first()?;
    if *newest_at <= since {
        return None;
    }
    let before = history
        .iter()
        .find(|(t, _)| *t <= since)
        .map(|(_, v)| v.as_str());
    if before == Some(now.as_str()) {
        return None;
    }
    let Some(before) = before else {
        return Some(Change {
            at: *newest_at,
            fields: Vec::new(),
            text: "前の巡回の時点の本文が HubSpot に無いため、比べられない".into(),
        });
    };
    let old = fields(media, before);
    let new = fields(media, now);
    let changed: Vec<(&'static str, String, String)> = new
        .iter()
        .filter_map(|(col, v)| {
            let was = old
                .iter()
                .find(|(c, _)| c == col)
                .map(|(_, w)| w.as_str())
                .unwrap_or("");
            (was.trim() != v.trim()).then(|| (*col, was.to_string(), v.clone()))
        })
        .collect();
    let mut lines: Vec<String> = changed
        .iter()
        .take(3)
        .map(|(col, was, v)| {
            let (a, b) = diff_pair(was, v);
            format!("{col}：{a} → {b}")
        })
        .collect();
    if changed.len() > 3 {
        lines.push(format!("ほか {} 欄", changed.len() - 3));
    }
    Some(Change {
        at: *newest_at,
        fields: changed.iter().map(|(c, _, _)| *c).collect(),
        text: lines.join("\n"),
    })
}

/// 本文の変更履歴（媒体と求人票の ID → 新しい順の (日時, 本文)）。
async fn histories(
    service: &JobReadService,
    targets: &BTreeSet<(Media, String)>,
) -> Result<BTreeMap<(String, String), Vec<(DateTime<Utc>, String)>>, String> {
    let hs = service.hs.background();
    let mut out = BTreeMap::new();
    for (media, prop) in [(Media::HrHacker, HRH_BODY), (Media::AirWork, AW_BODY)] {
        let ids: Vec<String> = targets
            .iter()
            .filter(|(m, _)| *m == media)
            .map(|(_, id)| id.clone())
            .collect();
        if ids.is_empty() {
            continue;
        }
        let rows = hs
            .batch_read_with_history("0-420", &ids, &["hs_name"], &[prop])
            .await
            .map_err(|e| format!("HubSpot の変更履歴の読み取りに失敗 ({e})"))?;
        for r in rows {
            let Some(id) = r["id"].as_str() else { continue };
            let mut h: Vec<(DateTime<Utc>, String)> = r["propertiesWithHistory"][prop]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| {
                            let at = DateTime::parse_from_rfc3339(v["timestamp"].as_str()?).ok()?;
                            Some((
                                at.with_timezone(&Utc),
                                v["value"].as_str().unwrap_or("").to_string(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            h.sort_by_key(|x| std::cmp::Reverse(x.0));
            out.insert((media.label().to_string(), id.to_string()), h);
        }
    }
    Ok(out)
}

/// 求人票の会社名と担当（11-24 の指摘一覧と同じ付け方: 会社 = 求人票の関連会社、無ければ取引の関連会社。担当 = 関連の取引の consultant）。
async fn company_and_owner(
    service: &JobReadService,
    ids: &[String],
) -> Result<BTreeMap<String, (String, String)>, String> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let hs = service.hs.background();
    let e = |e: crate::hubspot::HubSpotError| format!("HubSpot の関連の読み取りに失敗 ({e})");
    let ids_of =
        |v: &[crate::hubspot::AssociationRef]| v.iter().map(|a| a.id.clone()).collect::<Vec<_>>();
    let l2c = hs
        .batch_associations("0-420", "companies", ids)
        .await
        .map_err(e)?;
    let l2d = hs
        .batch_associations("0-420", "deals", ids)
        .await
        .map_err(e)?;
    let deals: Vec<String> = l2d
        .values()
        .flat_map(|v| ids_of(v))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let d2c = if deals.is_empty() {
        BTreeMap::new()
    } else {
        hs.batch_associations("deals", "companies", &deals)
            .await
            .map_err(e)?
    };
    let consultant: BTreeMap<String, String> = if deals.is_empty() {
        BTreeMap::new()
    } else {
        hs.batch_read("deals", &deals, &["consultant"])
            .await
            .map_err(e)?
            .into_iter()
            .filter_map(|r| Some((r.id, r.properties.get("consultant")?.clone()?)))
            .collect()
    };
    let companies: Vec<String> = l2c
        .values()
        .chain(d2c.values())
        .flat_map(|v| ids_of(v))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let names: BTreeMap<String, String> = if companies.is_empty() {
        BTreeMap::new()
    } else {
        hs.batch_read("companies", &companies, &["name"])
            .await
            .map_err(e)?
            .into_iter()
            .filter_map(|r| Some((r.id, r.properties.get("name")?.clone()?)))
            .collect()
    };
    let owners: BTreeMap<String, String> = super::owner_todo::owners(service)
        .await
        .map_err(read_err)?
        .into_iter()
        .map(|o| (o.id, o.name))
        .collect();
    let join = |items: Vec<String>| {
        let mut seen = BTreeSet::new();
        items
            .into_iter()
            .filter(|x| !x.is_empty() && seen.insert(x.clone()))
            .collect::<Vec<_>>()
            .join("／")
    };
    Ok(ids
        .iter()
        .map(|id| {
            let my_deals = l2d.get(id).map(|v| ids_of(v)).unwrap_or_default();
            let mut comps = l2c.get(id).map(|v| ids_of(v)).unwrap_or_default();
            if comps.is_empty() {
                comps = my_deals
                    .iter()
                    .flat_map(|d| d2c.get(d).map(|v| ids_of(v)).unwrap_or_default())
                    .collect();
            }
            let company = join(comps.iter().filter_map(|c| names.get(c).cloned()).collect());
            let owner = join(
                my_deals
                    .iter()
                    .filter_map(|d| owners.get(consultant.get(d)?).cloned())
                    .collect(),
            );
            (id.clone(), (company, owner))
        })
        .collect())
}

/// 1 週分を作ってシートに書く。戻り値は状態ごとの件数（ログ用。会社名・求人の中身は入れない）。
async fn run(
    service: &JobReadService,
    api: &dyn SheetsApi,
    sheet: &str,
    title: &str,
) -> Result<String, String> {
    let now = Utc::now();
    let run_at = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let today = now.with_timezone(&jst()).format("%Y-%m-%d").to_string();
    let prev = previous(api, sheet, title).await?;

    // 今回の判定（求人チェックと同じ読み取り・同じ判定）
    let mut listings: Vec<Listing> = salary_check::load_hrhacker(service)
        .await
        .map_err(read_err)?;
    listings.extend(
        salary_check::load_airwork(service)
            .await
            .map_err(read_err)?,
    );
    let portal = crate::hubspot::deep_link::hubspot_portal_id();
    let mut data = salary_check::build(&listings, &portal, run_at.clone());
    let ended_pages = salary_check::keep_live_only(&mut data).await;
    let live: BTreeSet<(String, String)> = listings
        .iter()
        .filter(|l| !(l.media == Media::HrHacker && ended_pages.contains(&l.id)))
        .map(|l| (l.media.label().to_string(), l.id.clone()))
        .collect();
    let stops = login_stops(service).await?;
    let mut current: BTreeMap<Key, Vec<&SalaryCheckFinding>> = BTreeMap::new();
    for f in &data.findings {
        current
            .entry((
                f.media_label.clone(),
                f.listing_id.clone(),
                f.category_label.clone(),
            ))
            .or_default()
            .push(f);
    }
    let detail_of = |fs: &[&SalaryCheckFinding]| {
        let mut seen = BTreeSet::new();
        fs.iter()
            .map(|f| f.detail.clone())
            .filter(|d| seen.insert(d.clone()))
            .collect::<Vec<_>>()
            .join("／")
    };
    let stopped = |media: &str, id: &str| -> Option<&String> {
        (media == Media::AirWork.label())
            .then(|| stops.get(id))
            .flatten()
    };

    // 前の週から追いかけている指摘
    let prev_open: Vec<Row> = prev
        .as_ref()
        .map(|p| {
            p.rows
                .iter()
                .filter(|r| OPEN.contains(&r.status.as_str()))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let prev_keys: BTreeSet<Key> = prev_open.iter().map(Row::key).collect();

    // 本文の変更履歴（前の巡回の時刻があるときだけ。掲載中で、取得が止まっていない求人）
    let since = prev.as_ref().and_then(|p| p.run_at);
    let mut targets: BTreeSet<(Media, String)> = BTreeSet::new();
    if since.is_some() {
        for r in &prev_open {
            if let Some(m) = media_of(&r.media) {
                if live.contains(&(r.media.clone(), r.listing_id.clone()))
                    && stopped(&r.media, &r.listing_id).is_none()
                {
                    targets.insert((m, r.listing_id.clone()));
                }
            }
        }
        for (media, id, _) in current.keys() {
            if let Some(m) = media_of(media) {
                if stopped(media, id).is_none() {
                    targets.insert((m, id.clone()));
                }
            }
        }
    }
    let hist = histories(service, &targets).await?;
    let change_of = |media: &str, id: &str| -> Option<Change> {
        let since = since?;
        change_since(
            media_of(media)?,
            hist.get(&(media.to_string(), id.to_string()))?,
            since,
        )
    };
    let with_change = |row: &mut Row, change: &Option<Change>| {
        if let Some(c) = change {
            row.changed_at = jst_text(c.at);
            row.changed_fields = c.fields.join("・");
            row.change_text = c.text.clone();
        }
    };

    let mut rows: Vec<Row> = Vec::new();
    for p in &prev_open {
        let mut row = Row {
            changed_at: String::new(),
            changed_fields: String::new(),
            change_text: String::new(),
            run_at: run_at.clone(),
            ..p.clone()
        };
        let key = p.key();
        let change = change_of(&p.media, &p.listing_id);
        if let Some(text) = stopped(&p.media, &p.listing_id) {
            row.status = LOGIN_STOP.into();
            row.why = text.clone();
        } else if !live.contains(&(p.media.clone(), p.listing_id.clone())) {
            row.status = ENDED.into();
            row.why = if ended_pages.contains(&p.listing_id) && p.media == Media::HrHacker.label() {
                "求人ページが無い（掲載が終わっている）".into()
            } else {
                "HubSpot で掲載中でなくなった".into()
            };
        } else if let Some(fs) = current.get(&key) {
            // 求人ID・求人ページ・題名は今週の読み取りで上書きする（前の週に空だった欄を空のまま引き継がない）
            let f = fs[0];
            if !f.media_id.is_empty() {
                row.media_id = f.media_id.clone();
            }
            if let Some(url) = &f.media_url {
                row.page = url.clone();
            }
            if !f.name.is_empty() {
                row.name = f.name.clone();
            }
            row.detail = detail_of(fs);
            row.severity = severity_label(&fs[0].severity).into();
            if change.is_some() {
                row.status = CHANGED_REMAINS.into();
                row.why = "本文は書き換わったが、同じ区分の指摘がまだ出る".into();
            } else {
                row.status = REMAINS.into();
                row.why = "本文も指摘も前の週と同じ".into();
            }
        } else if change.is_some() {
            row.status = FIXED.into();
            row.why = "本文が書き換わり、同じ区分の指摘が出なくなった".into();
        } else {
            row.status = GONE_SAME.into();
            row.why = "本文は前の週と同じなのに指摘が出ない（判定の決まりの変更を疑う）".into();
        }
        with_change(&mut row, &change);
        rows.push(row);
    }
    for (key, fs) in &current {
        if prev_keys.contains(key) {
            continue;
        }
        let f = fs[0];
        let mut row = Row {
            media: f.media_label.clone(),
            media_id: f.media_id.clone(),
            name: f.name.clone(),
            category: f.category_label.clone(),
            severity: severity_label(&f.severity).into(),
            detail: detail_of(fs),
            first_seen: today.clone(),
            page: f.media_url.clone().unwrap_or_default(),
            hubspot: f.hubspot_url.clone(),
            listing_id: f.listing_id.clone(),
            run_at: run_at.clone(),
            ..Row::default()
        };
        if let Some(text) = stopped(&f.media_label, &f.listing_id) {
            row.status = LOGIN_STOP.into();
            row.why = text.clone();
        } else if prev.is_none() {
            row.status = FIRST.into();
            row.why = "前の週の一覧が無い（最初の巡回）".into();
        } else {
            row.status = NEW.into();
            row.why = "前の週には無かった指摘".into();
            with_change(&mut row, &change_of(&f.media_label, &f.listing_id));
        }
        rows.push(row);
    }

    // 会社名・担当（今の関連で付け直す。読めなかった求人は前の週の値のまま）
    let ids: Vec<String> = rows
        .iter()
        .map(|r| r.listing_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let who = company_and_owner(service, &ids).await?;
    for r in &mut rows {
        if let Some((company, owner)) = who.get(&r.listing_id) {
            if !company.is_empty() {
                r.company = company.clone();
            }
            if !owner.is_empty() {
                r.owner = owner.clone();
            }
        }
    }

    let rank = |s: &str| ORDER.iter().position(|o| *o == s).unwrap_or(ORDER.len());
    rows.sort_by(|a, b| {
        (
            rank(&a.status),
            &a.owner,
            &a.media,
            &a.company,
            &a.media_id,
            &a.category,
        )
            .cmp(&(
                rank(&b.status),
                &b.owner,
                &b.media,
                &b.company,
                &b.media_id,
                &b.category,
            ))
    });

    let mut grid: Vec<Vec<String>> = vec![HEADER.iter().map(|h| h.to_string()).collect()];
    grid.extend(rows.iter().map(Row::cells));
    api.add_tabs(sheet, &[title.to_string()])
        .await
        .map_err(sheet_err)?;
    api.batch_update(sheet, &[(a1(title, "A1"), grid)])
        .await
        .map_err(sheet_err)?;

    let mut counts: BTreeMap<usize, (&str, usize)> = BTreeMap::new();
    for r in &rows {
        let k = rank(&r.status);
        counts
            .entry(k)
            .or_insert((ORDER.get(k).copied().unwrap_or("その他"), 0))
            .1 += 1;
    }
    let summary = counts
        .values()
        .map(|(s, n)| format!("{s} {n}"))
        .collect::<Vec<_>>()
        .join("・");
    Ok(format!(
        "対象 {} 件の求人、{}{}",
        data.total_listings,
        if summary.is_empty() {
            "指摘なし".into()
        } else {
            summary
        },
        if prev.is_none() {
            "。前の週のタブなし"
        } else {
            ""
        }
    ))
}
