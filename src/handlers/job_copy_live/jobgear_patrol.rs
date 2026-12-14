//! アイデム（jobギア求人管理）の求人を毎朝アプリの中で取り、巡回のシートのタブ「アイデム 取得」に書いて、「修正箇所 一覧・集計」を作り直す（2026-12-14）。
//!
//! recruit-media-pipeline の `jobgear_fetch.py`・`jobgear_parse.py`・`check.py`（a01、専用PC で Playwright）を移したもの。
//! ブルルと同じく、GitHub Actions・専用PC・手元では回さない（2026-12-08 ユーザー）。
//! 流れ: ログイン（共通の認証画面）→ トップ → 求人情報一覧 → 媒体別求人CSVダウンロード（条件の画面）→ CSVダウンロード → ログアウトはしない（画面に無い）。
//!
//! 🔴 押す（送る）のはこの 3 つだけ: ログイン / 媒体別求人CSVダウンロード / CSVダウンロード。
//!    一覧には「確定」「非公開」「削除」「CSVアップロード」が並ぶので、送る先は名前・id で 1 つに決め、決められなければ止める。
//! 🔴 ID・パスワードは環境変数 `JOBGEAR_LOGIN_ID`・`JOBGEAR_PASSWORD`。書き出さない・ログに出さない。
//! 🔴 403・429 で弾かれたら止める（回避しない）。
//! 媒体の URL は環境変数 `JOBGEAR_BASE_URL`（このリポジトリは公開のため、ホストをコードに書かない）。
use super::listing_fix_list::{self as fix, JOBGEAR_TAB};
use crate::handlers::portal_test::google::GoogleSa;
use crate::listing_jobgear::{self as parse, Listing};
use chrono::{DateTime, FixedOffset, Timelike, Utc};
use serde_json::{json, Value};
use std::time::Duration;

pub(super) use crate::listing_jobgear::LIVE;

const ENV_SHEET: &str = "LISTING_PATROL_SHEET_ID";
const ENV_KEY: &str = "GOOGLE_SA_KEY_B64";
const ENV_ID: &str = "JOBGEAR_LOGIN_ID";
const ENV_PASSWORD: &str = "JOBGEAR_PASSWORD";
const ENV_BASE: &str = "JOBGEAR_BASE_URL";
/// 毎朝この時刻（日本時間）を過ぎたら、その日の分を取る（ブルルの 7:30 のあと）。
const RUN_HOUR: u32 = 8;
const RUN_MINUTE: u32 = 0;
const POLL: Duration = Duration::from_secs(30 * 60);
const FIRST_WAIT: Duration = Duration::from_secs(14 * 60);
const TIMEOUT: Duration = Duration::from_secs(90);
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
const LOGIN_STOP: &str = "ログインで止まっている";
const HEADER: [&str; 10] = [
    "取得日時",
    "掲載社名",
    "仕事ID",
    "状態",
    "キャッチコピー",
    "掲載開始",
    "掲載終了",
    "担当",
    "指摘の区分",
    "指摘の内容",
];

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("日本時間")
}

fn jst_text(t: DateTime<Utc>) -> String {
    t.with_timezone(&jst()).format("%Y-%m-%d %H:%M").to_string()
}

#[derive(Clone)]
struct Config {
    sheet: String,
    login_id: String,
    password: String,
    base: String,
}

impl Config {
    fn from_env() -> Result<Config, String> {
        let get = |k: &str| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or(format!("{k} が未設定"))
        };
        Ok(Config {
            sheet: get(ENV_SHEET)?,
            login_id: get(ENV_ID)?,
            password: get(ENV_PASSWORD)?,
            base: get(ENV_BASE)?.trim_end_matches('/').to_string(),
        })
    }
    fn login_url(&self) -> String {
        format!("{}/jobgear/jsp/input/login.jsp", self.base)
    }
}

/// 起動時に呼ぶ。設定がそろっていなければ何もしない。
pub(super) fn start_worker() {
    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            tracing::info!("アイデムの毎朝の取得: {e}のため動かしません");
            return;
        }
    };
    let Some(sa) = GoogleSa::from_env_var(ENV_KEY) else {
        tracing::warn!("アイデムの毎朝の取得: {ENV_KEY} を読めないため動かしません");
        return;
    };
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_WAIT).await;
        loop {
            let now = Utc::now().with_timezone(&jst());
            let due = (now.hour(), now.minute()) >= (RUN_HOUR, RUN_MINUTE);
            let today = now.format("%Y-%m-%d").to_string();
            if due {
                match done_on(&sa, &cfg.sheet).await {
                    Ok(Some(d)) if d == today => {}
                    Ok(_) => match run(&sa, &cfg).await {
                        Ok(summary) => tracing::info!("アイデムの毎朝の取得: {summary}"),
                        Err(e) => tracing::warn!(
                            "アイデムの毎朝の取得: できなかった（{e}）。30 分後にやり直す"
                        ),
                    },
                    Err(e) => {
                        tracing::warn!("アイデムの毎朝の取得: 巡回のシートを読めなかった（{e}）")
                    }
                }
            }
            tokio::time::sleep(POLL).await;
        }
    });
}

/// 手で 1 回回す（`src/bin/jobgear_patrol_once.rs`）。
pub async fn run_once_from_env() -> Result<String, String> {
    let cfg = Config::from_env()?;
    let sa = GoogleSa::from_env_var(ENV_KEY).ok_or(format!("{ENV_KEY} を読めない"))?;
    run(&sa, &cfg).await
}

/// 「アイデム 取得」の最後の取得日（2 行目の取得日時の日付）。
async fn done_on(sa: &GoogleSa, sheet: &str) -> Result<Option<String>, String> {
    let metas = fix::sheets_meta(sa, sheet).await?;
    if !metas
        .iter()
        .any(|m| m["properties"]["title"].as_str() == Some(JOBGEAR_TAB))
    {
        return Ok(None);
    }
    let v = fix::read_values(sa, sheet, JOBGEAR_TAB).await?;
    Ok(v.get(1)
        .and_then(|r| r.first())
        .and_then(|c| c.get(..10))
        .map(str::to_string))
}

// ---- 取得 ----

enum FetchError {
    /// シートに出す文（ID・パスワードは含めない）。
    Login(String),
    Blocked(u16),
    Other(String),
}

impl FetchError {
    fn text(&self) -> String {
        match self {
            FetchError::Login(s) | FetchError::Other(s) => s.clone(),
            FetchError::Blocked(c) => format!("媒体に弾かれた（応答 {c}）。ここで取得を止めた"),
        }
    }
}

fn check_code(code: u16) -> Result<(), FetchError> {
    match code {
        200 => Ok(()),
        403 | 429 => Err(FetchError::Blocked(code)),
        c => Err(FetchError::Other(format!("応答 {c}"))),
    }
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// `<form ...>` の action（最初のもの）。
fn form_action(html: &str) -> Option<String> {
    let re = regex::Regex::new(r#"(?is)<form[^>]*\baction\s*=\s*["']([^"']+)["']"#).expect("form");
    re.captures(html).map(|c| decode_entities(&c[1]))
}

/// `<input ... name="name" ... value="...">` の値（属性の順は問わない）。
fn input_value(html: &str, name: &str) -> Option<String> {
    let tag = regex::Regex::new(r#"(?is)<input\b[^>]*>"#).expect("input");
    let attr = |t: &str, a: &str| {
        regex::Regex::new(&format!(r#"(?is)\b{a}\s*=\s*["']([^"']*)["']"#))
            .expect("attr")
            .captures(t)
            .map(|c| decode_entities(&c[1]))
    };
    let found = tag
        .find_iter(html)
        .map(|m| m.as_str())
        .find(|t| attr(t, "name").as_deref() == Some(name))
        .map(|t| attr(t, "value").unwrap_or_default());
    found
}

/// `<select name="name">` の、値が空でない選択肢の値。
fn select_values(html: &str, name: &str) -> Vec<String> {
    let sel = regex::Regex::new(&format!(
        r#"(?is)<select\b[^>]*\bname\s*=\s*["']{name}["'][^>]*>(.*?)</select>"#
    ))
    .expect("select");
    let opt =
        regex::Regex::new(r#"(?is)<option\b[^>]*\bvalue\s*=\s*["']([^"']*)["']"#).expect("option");
    sel.captures(html)
        .map(|c| {
            opt.captures_iter(&c[1])
                .map(|o| decode_entities(&o[1]))
                .filter(|v| !v.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// 共通の認証画面でログインし、トップ画面まで進む。トップ画面の (URL, HTML) を返す。
async fn login(
    client: &reqwest::Client,
    cfg: &Config,
) -> Result<(reqwest::Url, String), FetchError> {
    let r = client
        .get(cfg.login_url())
        .send()
        .await
        .map_err(|_| FetchError::Other("ログイン画面を開けない（通信に失敗）".into()))?;
    check_code(r.status().as_u16())?;
    let auth_page = r.url().clone();
    let html = r.text().await.unwrap_or_default();
    let action = form_action(&html).ok_or_else(|| {
        FetchError::Other("ログイン画面にフォームが無い（画面が変わった見込み）".into())
    })?;
    let action = auth_page
        .join(&action)
        .map_err(|_| FetchError::Other("ログインの送り先が読めない".into()))?;
    let r = client
        .post(action)
        .form(&[
            ("username", cfg.login_id.as_str()),
            ("password", cfg.password.as_str()),
            ("credentialId", ""),
        ])
        .send()
        .await
        .map_err(|_| FetchError::Other("ログインの通信に失敗".into()))?;
    let code = r.status().as_u16();
    let top = r.url().clone();
    let path = top.path().to_string();
    let body = r.text().await.unwrap_or_default();
    check_code(code).map_err(|e| match e {
        FetchError::Other(_) => FetchError::Other(format!("ログインの応答 {code}")),
        e => e,
    })?;
    if !path.contains("/jsp/input/top.jsp") {
        let msg = regex::Regex::new(r#"(?is)id\s*=\s*["']input-error[^>]*>(.*?)<"#)
            .expect("error")
            .captures(&body)
            .map(|c| c[1].trim().to_string())
            .filter(|s| !s.is_empty() && !s.contains('@'));
        return Err(FetchError::Login(match msg {
            Some(m) => {
                format!("ログインできない（画面の表示: {m}）。ID かパスワードが変わった見込み")
            }
            None => {
                "ログインできない（トップ画面に移らない）。ID かパスワードが変わった見込み".into()
            }
        }));
    }
    Ok((top, body))
}

async fn fetch_csv(cfg: &Config) -> Result<Vec<u8>, FetchError> {
    let client = reqwest::Client::builder()
        .cookie_store(true)
        .user_agent(UA)
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| FetchError::Other("HTTP の準備に失敗".into()))?;
    let (top, html) = login(&client, cfg).await?;
    download_csv(&client, &top, &html).await
}

async fn get_page(
    client: &reqwest::Client,
    url: reqwest::Url,
) -> Result<(reqwest::Url, String), FetchError> {
    let r = client
        .get(url)
        .send()
        .await
        .map_err(|_| FetchError::Other("画面を開けない（通信に失敗）".into()))?;
    check_code(r.status().as_u16())?;
    let url = r.url().clone();
    Ok((url, r.text().await.unwrap_or_default()))
}

/// トップ → 求人情報一覧 → 媒体別求人CSVダウンロード（条件の画面）→ CSVダウンロード。
/// 画面のボタンと同じ動き（2026-12-14 にブラウザで確かめた）:
/// - 「媒体別求人CSVダウンロード」は `21mediumJobListCsv.jsp?a_agency_id=…&a_joblist_page=<一覧の URL>` を開くだけ
/// - 「CSVダウンロード」は条件の画面の form1 を `a_cmd=download` にして POST する（掲載期間・状態は空 = 全件）
async fn download_csv(
    client: &reqwest::Client,
    top: &reqwest::Url,
    top_html: &str,
) -> Result<Vec<u8>, FetchError> {
    let changed = |what: &str| FetchError::Other(format!("{what}（画面が変わった見込み）"));
    let href = regex::Regex::new(r#"(?is)href\s*=\s*["']([^"']*10jobList\.jsp[^"']*)["']"#)
        .expect("href")
        .captures(top_html)
        .map(|c| decode_entities(&c[1]))
        .ok_or_else(|| changed("トップ画面に求人情報一覧へのリンクが無い"))?;
    let list = top
        .join(&href)
        .map_err(|_| changed("求人情報一覧の URL が読めない"))?;
    let agency = list
        .query_pairs()
        .find(|(k, _)| k == "a960ClientId")
        .map(|(_, v)| v.into_owned())
        .ok_or_else(|| changed("求人情報一覧の URL に会社の番号が無い"))?;
    let page = format!("10jobList.jsp?{}", list.query().unwrap_or_default());
    let (list, _) = get_page(client, list).await?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut cond = list
        .join("21mediumJobListCsv.jsp")
        .map_err(|_| changed("条件の画面の URL が作れない"))?;
    cond.query_pairs_mut()
        .append_pair("a_agency_id", &agency)
        .append_pair("a_joblist_page", &page);
    let (cond, html) = get_page(client, cond).await?;
    let a_page = input_value(&html, "a_joblist_page")
        .ok_or_else(|| changed("条件の画面に一覧の戻り先が無い"))?;
    let a_agency =
        input_value(&html, "a_agency_id").ok_or_else(|| changed("条件の画面に会社の番号が無い"))?;
    let media = select_values(&html, "medium_select");
    let [medium] = media.as_slice() else {
        return Err(changed(&format!(
            "契約媒体を 1 つに決められない（{} 件）",
            media.len()
        )));
    };
    tokio::time::sleep(Duration::from_secs(2)).await;
    let r = client
        .post(
            cond.join("21mediumJobListCsv.jsp")
                .map_err(|_| changed("CSV の送り先が作れない"))?,
        )
        .form(&[
            ("a_cmd", "download"),
            ("a_joblist_page", a_page.as_str()),
            ("a_agency_id", a_agency.as_str()),
            ("medium_select", medium.as_str()),
            ("start_date", ""),
            ("end_date", ""),
        ])
        .send()
        .await
        .map_err(|_| FetchError::Other("CSV の通信に失敗".into()))?;
    check_code(r.status().as_u16())?;
    let raw = r
        .bytes()
        .await
        .map_err(|_| FetchError::Other("CSV を読み切れない（通信に失敗）".into()))?
        .to_vec();
    if raw.is_empty() {
        return Err(FetchError::Other("CSV が空".into()));
    }
    Ok(raw)
}

// ---- 「アイデム 取得」の行 ----

fn build_rows(listings: &[Listing], observed_at: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for l in listings {
        let base = vec![
            observed_at.to_string(),
            l.company.clone(),
            l.job_id.clone(),
            l.state.clone(),
            l.title.clone(),
            l.period_start.clone(),
            l.period_end.clone(),
            l.owner.clone(),
        ];
        let found = parse::check(l);
        if found.is_empty() {
            let mut r = base.clone();
            r.extend([String::new(), String::new()]);
            rows.push(r);
        }
        for f in found {
            let mut r = base.clone();
            r.extend([f.category.label().to_string(), f.detail]);
            rows.push(r);
        }
    }
    // 見る順: 指摘のある掲載中 → 掲載中 → それ以外（担当・会社名の順）
    let rank = |r: &Vec<String>| match (r[3].as_str(), r[8].is_empty()) {
        (LIVE, false) => 0,
        (LIVE, true) => 1,
        _ => 2,
    };
    rows.sort_by(|a, b| (rank(a), &a[7], &a[1], &a[2]).cmp(&(rank(b), &b[7], &b[1], &b[2])));
    rows
}

fn stop_row(observed_at: &str, state: &str, why: &str) -> Vec<String> {
    let mut r = vec![
        observed_at.to_string(),
        String::new(),
        String::new(),
        state.to_string(),
    ];
    r.extend(vec![String::new(); 4]);
    r.push(if state == LOGIN_STOP {
        "エスカレーション（ログイン情報）".into()
    } else {
        "取得できない".into()
    });
    r.push(why.to_string());
    r
}

async fn run(sa: &GoogleSa, cfg: &Config) -> Result<String, String> {
    let observed_at = jst_text(Utc::now());
    let (rows, summary) = match fetch_csv(cfg).await {
        Ok(raw) => {
            let listings = parse::parse_csv(&raw)?;
            let codes: std::collections::BTreeSet<&str> =
                listings.iter().map(|l| l.media_code.as_str()).collect();
            if codes.len() > 1 {
                tracing::warn!(
                    "アイデムの毎朝の取得: CSV に契約媒体が {} つ入っている",
                    codes.len()
                );
            }
            let live = listings.iter().filter(|l| l.state == LIVE).count();
            let with = listings
                .iter()
                .filter(|l| !parse::check(l).is_empty())
                .count();
            let rows = build_rows(&listings, &observed_at);
            let s = format!(
                "求人 {} 件（掲載中 {live}・指摘のある求人 {with}）、CSV {} バイト",
                listings.len(),
                raw.len()
            );
            (rows, s)
        }
        // ログインできない・弾かれたときは、その日はやり直さない（シートに 1 行で出す）。
        // それ以外（通信・画面の一時的な失敗）はシートを書き換えず、30 分後にやり直す（前の日の結果を残す）。
        Err(e @ (FetchError::Login(_) | FetchError::Blocked(_))) => {
            let state = if matches!(e, FetchError::Login(_)) {
                LOGIN_STOP
            } else {
                "取得できない"
            };
            let t = e.text();
            (
                vec![stop_row(&observed_at, state, &t)],
                format!("取得できない（{t}）"),
            )
        }
        Err(e) => return Err(e.text()),
    };
    let mut values: Vec<Vec<Value>> = vec![HEADER.iter().map(|h| json!(h)).collect()];
    values.extend(rows.iter().map(|r| r.iter().map(|c| json!(c)).collect()));
    let metas = fix::sheets_meta(sa, &cfg.sheet).await?;
    fix::rewrite_tab(
        sa,
        &cfg.sheet,
        &metas,
        JOBGEAR_TAB,
        None,
        rows.len() + 10,
        HEADER.len(),
        values,
    )
    .await?;
    let fixed = fix::rebuild(sa, &cfg.sheet).await?;
    Ok(format!(
        "{summary}。「{JOBGEAR_TAB}」に {} 行を書いた。{fixed}",
        rows.len()
    ))
}
