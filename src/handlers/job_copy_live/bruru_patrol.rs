//! ブルルの求人を毎朝アプリの中で取り、巡回のシートのタブ「ブルル 取得」に書いて、「修正箇所 一覧・集計」を作り直す（2026-12-08）。
//!
//! recruit-media-pipeline の `bruru_fetch.py`・`to_sheet.py`・`run.py`（a02）を移したもの。GitHub Actions・専用PC・手元では回さない（2026-12-08 ユーザー）。
//! 1 社でやること: ログイン → 企業マイページを 1 回読む → 公開中の求人だけ公開ページ（ログイン不要）を読む → ログアウト。
//!
//! 🔴 開くのはログイン・マイページ・ログアウト・公開ページの 4 種類だけ。マイページのリンク（受付中止・再掲載）は開かない。
//! 🔴 ログインの ID（メールアドレス）は実行のたびに顧客管理シートの決めたタブ（`BRURU_SHEET_GID`）から読む。ほかのタブは読まない。
//!    パスワードは全社共通で環境変数 `BRURU_PASSWORD`。どちらも書き出さない・ログに出さない。
//!    ログに出すのは、何社目か・件数・失敗の種類と、ログインできなかったときの手がかり（転送の番号とパス、Cookie が替わったか、
//!    ログイン画面に出た文）。会社名・Cookie の値は出さない。画面の文は、送信の後のパスが login.html のときだけ出す。
//! 🔴 403・429 で弾かれたら残りの会社は回さずに止める（回避しない）。
//! 媒体の URL は環境変数 `BRURU_BASE_URL`（このリポジトリは公開のため、ホストをコードに書かない）。
use super::listing_fix_list::{self as fix, BRURU_TAB};
use crate::handlers::portal_test::google::GoogleSa;
use crate::listing_bruru::{self as parse, Record, PUBLISHED};
use chrono::{DateTime, FixedOffset, Timelike, Utc};
use reqwest::cookie::CookieStore;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ENV_SHEET: &str = "LISTING_PATROL_SHEET_ID";
const ENV_KEY: &str = "GOOGLE_SA_KEY_B64";
const ENV_ACCOUNTS: &str = "BRURU_SHEET_ID";
const ENV_ACCOUNTS_GID: &str = "BRURU_SHEET_GID";
const ENV_PASSWORD: &str = "BRURU_PASSWORD";
const ENV_BASE: &str = "BRURU_BASE_URL";
/// 毎朝この時刻（日本時間）を過ぎたら、その日の分を取る（月曜 7:00 の週の巡回のあと）。
const RUN_HOUR: u32 = 7;
const RUN_MINUTE: u32 = 30;
const POLL: Duration = Duration::from_secs(30 * 60);
const FIRST_WAIT: Duration = Duration::from_secs(12 * 60);
const INTERVAL: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(30);
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";
/// 「ブルル 取得」の状態: その会社だけログインできない。
pub(super) const STOPPED: &str = "ログインで止まっている";
/// 「指摘の内容」の頭: 全社でログインできない。
pub(super) const ALL_DOWN: &str = "全社でログインできない";
/// 「指摘の内容」の頭: ここで取得を止めた（残りの会社は見ていない）。
pub(super) const CUT_SHORT: &str = "媒体に弾かれた";
const LOGIN_FAILED: &str = "ログインできなかった";
const HEADER: [&str; 12] = [
    "取得日時",
    "事業所名",
    "求人ID",
    "状態",
    "題名",
    "掲載開始",
    "掲載終了",
    "応募数",
    "公開ページ",
    "指摘の区分",
    "指摘の内容",
    "URL",
];
const ESCALATE: &str = "エスカレーション（シートのログイン情報）";

fn jst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("日本時間")
}

fn jst_text(t: DateTime<Utc>) -> String {
    t.with_timezone(&jst()).format("%Y-%m-%d %H:%M").to_string()
}

#[derive(Clone)]
struct Config {
    sheet: String,
    accounts_sheet: String,
    accounts_gid: i64,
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
            accounts_sheet: get(ENV_ACCOUNTS)?,
            accounts_gid: get(ENV_ACCOUNTS_GID)?
                .parse()
                .map_err(|_| format!("{ENV_ACCOUNTS_GID} が数字でない"))?,
            password: get(ENV_PASSWORD)?,
            base: get(ENV_BASE)?.trim_end_matches('/').to_string(),
        })
    }
    fn login_url(&self) -> String {
        format!("{}/mycom/login.html", self.base)
    }
    fn mypage_url(&self) -> String {
        format!("{}/mycom/", self.base)
    }
    fn logout_url(&self) -> String {
        format!("{}/mycom/logout.html", self.base)
    }
    pub(super) fn detail_url(&self, id: &str) -> String {
        format!("{}/detail/{id}", self.base)
    }
}

/// 起動時に呼ぶ。設定がそろっていなければ何もしない。
pub(super) fn start_worker() {
    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            tracing::info!("ブルルの毎朝の取得: {e}のため動かしません");
            return;
        }
    };
    let Some(sa) = GoogleSa::from_env_var(ENV_KEY) else {
        tracing::warn!("ブルルの毎朝の取得: {ENV_KEY} を読めないため動かしません");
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
                        Ok(summary) => tracing::info!("ブルルの毎朝の取得: {summary}"),
                        Err(e) => tracing::warn!("ブルルの毎朝の取得: できなかった（{e}）。30 分後にやり直す"),
                    },
                    Err(e) => tracing::warn!(
                        "ブルルの毎朝の取得: 巡回のシートを読めなかった（{e}）。シートに {} を編集者として追加しているか確かめる",
                        sa.client_email()
                    ),
                }
            }
            tokio::time::sleep(POLL).await;
        }
    });
}

/// 手で 1 回回す（`src/bin/bruru_patrol_once.rs`）。
pub async fn run_once_from_env() -> Result<String, String> {
    let cfg = Config::from_env()?;
    let sa = GoogleSa::from_env_var(ENV_KEY).ok_or(format!("{ENV_KEY} を読めない"))?;
    run(&sa, &cfg).await
}

/// 「ブルル 取得」の最後の取得日（2 行目の取得日時の日付）。
async fn done_on(sa: &GoogleSa, sheet: &str) -> Result<Option<String>, String> {
    let metas = fix::sheets_meta(sa, sheet).await?;
    if !metas
        .iter()
        .any(|m| m["properties"]["title"].as_str() == Some(BRURU_TAB))
    {
        return Ok(None);
    }
    let v = fix::read_values(sa, sheet, BRURU_TAB).await?;
    Ok(v.get(1)
        .and_then(|r| r.first())
        .and_then(|c| c.get(..10))
        .map(str::to_string))
}

// ---- アカウント（顧客管理シートの決めたタブ） ----

struct Account {
    company: String,
    email: String,
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn is_mail(s: &str) -> bool {
    let s = s.trim();
    match s.split_once('@') {
        Some((a, b)) => {
            !a.is_empty() && b.contains('.') && !b.contains('@') && !s.contains(char::is_whitespace)
        }
        None => false,
    }
}

/// 見出しの行（先頭 5 行のうち ID らしい言葉を含む行）と、ID・会社名・クローズの列を決めて、アカウントの一覧を作る。
/// ブルルのタブは見出しが空のことがあるので、そのときは中身がメールアドレスの形の値が最も多い列を ID にする（bruru_fetch.py と同じ）。
fn load_accounts(values: &[Vec<String>]) -> Result<(Vec<Account>, usize), String> {
    if values.is_empty() {
        return Err("アカウントのタブが空".into());
    }
    let head_words = ["メール", "mail", "ログインid", "id"];
    let head_at = values
        .iter()
        .take(5)
        .position(|r| {
            r.iter().any(|c| {
                head_words
                    .iter()
                    .any(|w| norm(c).to_lowercase().contains(w))
            })
        })
        .unwrap_or(0);
    let mut values: Vec<Vec<String>> = values[head_at..].to_vec();
    let mut header: Vec<String> = values[0].iter().map(|h| norm(h)).collect();
    let guess = |header: &[String], words: &[&str]| -> Result<Option<usize>, String> {
        for w in words {
            let hits: Vec<usize> = (0..header.len())
                .filter(|i| header[*i].to_lowercase().contains(&w.to_lowercase()))
                .collect();
            match hits.len() {
                0 => continue,
                1 => return Ok(Some(hits[0])),
                n => return Err(format!("「{w}」を含む見出しが {n} 列")),
            }
        }
        Ok(None)
    };
    let company_by_value = |header: &[String], rows: &[Vec<String>]| -> Option<usize> {
        let pat = [
            "株式会社",
            "有限会社",
            "合同会社",
            "医療法人",
            "社会福祉法人",
            "一般社団法人",
            "(株)",
            "（株）",
        ];
        let width = rows
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .max(header.len());
        (0..width)
            .filter(|i| header.get(*i).is_none_or(|h| h.is_empty()))
            .map(|i| {
                let n = rows
                    .iter()
                    .filter(|r| r.get(i).is_some_and(|v| pat.iter().any(|p| v.contains(p))))
                    .count();
                (n, i)
            })
            .filter(|(n, _)| *n > 0)
            .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
            .map(|(_, i)| i)
    };
    let mut company_col = None;
    let email_col = match guess(
        &header,
        &["メール", "mail", "ログインid", "ログインｉｄ", "id", "ｉｄ"],
    ) {
        Ok(Some(i)) => i,
        _ => {
            let width = values.iter().map(Vec::len).max().unwrap_or(0);
            let counts: Vec<usize> = (0..width)
                .map(|i| {
                    values
                        .iter()
                        .filter(|r| r.get(i).is_some_and(|v| is_mail(v)))
                        .count()
                })
                .collect();
            let best = counts.iter().copied().max().unwrap_or(0);
            if best == 0 {
                return Err("ログイン ID（メールアドレス）の列が見つからない".into());
            }
            let i = counts.iter().position(|c| *c == best).expect("最大");
            // 1 行目もアカウントとして読むよう、空の見出しを足す
            values.insert(0, vec![String::new(); width]);
            header = vec![String::new(); width];
            company_col = company_by_value(&header, &values[1..]);
            i
        }
    };
    if company_col.is_none() {
        company_col = guess(&header, &["企業名", "会社名", "社名", "法人名"])
            .ok()
            .flatten()
            .or_else(|| company_by_value(&header, &values[1..]));
    }
    let closed_col = header.iter().position(|h| h == "クローズ");
    let mut seen: Vec<Account> = Vec::new();
    let mut not_mail = 0;
    for row in &values[1..] {
        let cell = |i: Option<usize>| i.and_then(|i| row.get(i)).map_or("", |v| v.trim());
        let email = cell(Some(email_col));
        if email.is_empty() {
            continue;
        }
        if !email.contains('@') {
            not_mail += 1; // 見出し・メモの行（「店舗名」など）はアカウントにしない
            continue;
        }
        if cell(closed_col).eq_ignore_ascii_case("TRUE") {
            continue;
        }
        if seen.iter().any(|a| a.email.eq_ignore_ascii_case(email)) {
            continue; // 同じ会社が職種ごとに複数行ある
        }
        seen.push(Account {
            company: cell(company_col).to_string(),
            email: email.to_string(),
        });
    }
    if seen.is_empty() {
        return Err("メールアドレスの入った行が無い".into());
    }
    Ok((seen, not_mail))
}

async fn read_accounts(sa: &GoogleSa, cfg: &Config) -> Result<(Vec<Account>, usize), String> {
    load_accounts(&account_values(sa, &cfg.accounts_sheet, cfg.accounts_gid).await?)
}

/// アカウントの一覧の会社名だけ。(いまある会社, クローズになった会社)
pub(super) async fn account_names(sa: &GoogleSa) -> Result<(Vec<String>, Vec<String>), String> {
    let get = |k: &str| std::env::var(k).map_err(|_| format!("{k} が未設定"));
    let gid = get(ENV_ACCOUNTS_GID)?
        .trim()
        .parse()
        .map_err(|_| format!("{ENV_ACCOUNTS_GID} が数字でない"))?;
    names_of(account_values(sa, get(ENV_ACCOUNTS)?.trim(), gid).await?)
}
fn names_of(mut values: Vec<Vec<String>>) -> Result<(Vec<String>, Vec<String>), String> {
    let names = |v: &[Vec<String>]| -> Result<Vec<String>, String> {
        Ok(load_accounts(v)?
            .0
            .into_iter()
            .map(|a| a.company)
            .filter(|c| !c.is_empty())
            .collect())
    };
    let active = names(&values)?;
    // クローズの印を外して読み直した残りが、クローズになった会社。
    for c in values.iter_mut().skip(1).flatten() {
        if c.trim().eq_ignore_ascii_case("TRUE") {
            c.clear();
        }
    }
    let closed = names(&values)?
        .into_iter()
        .filter(|c| !active.contains(c))
        .collect();
    Ok((active, closed))
}

async fn account_values(sa: &GoogleSa, sheet: &str, gid: i64) -> Result<Vec<Vec<String>>, String> {
    let metas = fix::sheets_meta(sa, sheet).await?;
    // タブ名は社数で変わりうるので、決めたタブを gid で開く（ほかのタブは読まない）
    let title = metas
        .iter()
        .find(|m| m["properties"]["sheetId"].as_i64() == Some(gid))
        .and_then(|m| m["properties"]["title"].as_str())
        .ok_or(format!("顧客管理シートに gid {gid} のタブが無い"))?
        .to_string();
    fix::read_values(sa, sheet, &title).await
}

// ---- 1 社の取得 ----

enum FetchError {
    /// (ログ用の文, シートに書く画面の文言)
    Login(String, String),
    Blocked(u16),
    Other(String),
}

#[derive(Default)]
struct Stats {
    rows: usize,
    fetched: usize,
    ended: usize,
    failed: usize,
}

async fn get_text(
    client: &reqwest::Client,
    url: &str,
) -> Result<(u16, String, String), FetchError> {
    let r = client
        .get(url)
        .send()
        .await
        .map_err(|_| FetchError::Other("通信に失敗".into()))?;
    let code = r.status().as_u16();
    let final_url = r.url().path().to_string();
    let body = r.text().await.unwrap_or_default();
    Ok((code, final_url, body))
}

fn check_code(code: u16) -> Result<(), FetchError> {
    match code {
        200 => Ok(()),
        403 | 429 => Err(FetchError::Blocked(code)),
        c => Err(FetchError::Other(format!("応答 {c}"))),
    }
}

/// ログインに失敗したときの手がかり。画面の文言だけ（メールアドレス・パスワード・会社名は出さない）。
/// 返すのは (ログ用の文, シートに書く画面の文言)。
fn login_hint(path: &str, body: &str, mypage: &str) -> (String, String) {
    let form = |h: &str| h.contains("name=\"passwd\"") || h.contains("name='passwd'");
    let words = [
        "正しく",
        "誤",
        "違",
        "エラー",
        "できません",
        "無効",
        "停止",
        "ロック",
    ];
    let mut msgs: Vec<String> = Vec::new();
    let text = regex::Regex::new(r"(?s)<[^>]*>")
        .expect("タグ")
        .replace_all(body, "\n")
        .into_owned();
    for line in text.lines().map(str::trim) {
        if !line.is_empty() && !line.contains('@') && words.iter().any(|w| line.contains(w)) {
            let l: String = line.chars().take(60).collect();
            if !msgs.contains(&l) && msgs.len() < 3 {
                msgs.push(l);
            }
        }
    }
    let after = path.split("/mycom/").nth(1).unwrap_or("(別の場所)");
    let screen = msgs.join(" / ");
    if !on_login_page(path) {
        msgs.clear(); // シートには書くが、ログには出さない
    }
    let log = format!(
        "ログインの後の画面={after} ログイン欄が{} マイページを開くと{} 文言={msgs:?}",
        if form(body) { "残る" } else { "無い" },
        if form(mypage) {
            "ログイン画面"
        } else {
            "ほかの画面"
        }
    );
    (log, screen)
}

/// 画面の文を 1 行ずつ（スクリプト・コメント・タグは除く）。
fn screen_lines(html: &str) -> Vec<String> {
    let body = regex::Regex::new(
        r"(?is)<!--.*?-->|<script\b.*?</script>|<style\b.*?</style>|<title\b.*?</title>|<[^>]*>",
    )
    .expect("タグ")
    .replace_all(html, "\n")
    .into_owned();
    body.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect()
}

/// 送信の後もログイン画面のままか。ほかの画面（パスワード欄のある変更の画面など）には会社名・担当者名が出うるので、
/// 画面の文をログに出すのはこのときだけにする。
fn on_login_page(path: &str) -> bool {
    path.ends_with("/login.html")
}

/// ログインを送った後に初めて出た文（ログ用）。言葉を決めずに拾うので、出すのはログイン画面のままのときだけにし、
/// メールアドレス・パスワード・会社名を含む行は除く。
fn new_screen_text(
    path: &str,
    before: &str,
    after: &str,
    account: &Account,
    password: &str,
) -> String {
    if !on_login_page(path)
        || !after.contains("name=\"passwd\"") && !after.contains("name='passwd'")
    {
        return "(ログイン画面ではないので出さない)".into();
    }
    let old = screen_lines(before);
    let company = norm(&account.company);
    let mut out: Vec<String> = Vec::new();
    for l in screen_lines(after) {
        let secret = l.contains('@')
            || l.contains(password)
            || (!company.is_empty() && norm(&l).contains(&company));
        let l: String = l.chars().take(60).collect();
        if !secret && !old.iter().any(|o| o.starts_with(&l)) && !out.contains(&l) && out.len() < 5 {
            out.push(l);
        }
    }
    format!("{out:?}")
}

async fn fetch_account(
    cfg: &Config,
    account: &Account,
    public: &reqwest::Client,
) -> Result<(Vec<Record>, Stats), FetchError> {
    // 転送の応答とパスだけを控える（転送の扱いは標準のまま。クエリと Cookie の値は控えない）
    let hops: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = hops.clone();
    let jar = Arc::new(reqwest::cookie::Jar::default());
    let client = reqwest::Client::builder()
        .cookie_provider(jar.clone())
        .redirect(reqwest::redirect::Policy::custom(move |a| {
            let same = a.previous().last().and_then(|u| u.host_str()) == a.url().host_str();
            let to = if same {
                a.url().path()
            } else {
                "(別のホスト)"
            };
            if let Ok(mut h) = seen.lock() {
                h.push(format!("{}→{to}", a.status().as_u16()));
            }
            reqwest::redirect::Policy::default().redirect(a)
        }))
        .user_agent(UA)
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| FetchError::Other("HTTP の準備に失敗".into()))?;
    let result = async {
        let (code, _, before) = get_text(&client, &cfg.login_url()).await?;
        check_code(code)?;
        let take_hops = || {
            hops.lock()
                .map(|mut h| std::mem::take(&mut *h))
                .unwrap_or_default()
        };
        let cookies = || {
            cfg.mypage_url()
                .parse()
                .ok()
                .and_then(|u| jar.cookies(&u))
        };
        let (_, cookie_before) = (take_hops(), cookies());
        // ブラウザはフォームを送るときに Origin・Referer を必ず付ける。付けない送信は、2026-12-11 の朝から
        // ID・パスワードの照合の前に受け付けられなくなった見込み（エラーの文言が無いまま、空のログイン画面が返る）
        let r = client
            .post(cfg.login_url())
            .header(reqwest::header::ORIGIN, cfg.base.as_str())
            .header(reqwest::header::REFERER, cfg.login_url())
            .form(&[
                ("mode", "form"),
                ("email", account.email.as_str()),
                ("passwd", cfg.password.as_str()),
            ])
            .send()
            .await
            .map_err(|_| FetchError::Other("ログインの通信に失敗".into()))?;
        let code = r.status().as_u16();
        let path = r.url().path().to_string();
        let posted = r.text().await.unwrap_or_default();
        let (login_hops, cookie_after) = (take_hops(), cookies());
        check_code(code).map_err(|e| match e {
            FetchError::Other(_) => FetchError::Other(format!("ログインの応答 {code}")),
            e => e,
        })?;
        tokio::time::sleep(INTERVAL).await;
        let (code, _, html) = get_text(&client, &cfg.mypage_url()).await?;
        check_code(code)?;
        if !parse::is_mypage(&html) {
            let (log, screen) = login_hint(&path, &posted, &html);
            let cookie = match (&cookie_before, &cookie_after) {
                (_, None) => "無い",
                (b, a) if b == a => "送信の前と同じ",
                _ => "送信で替わった",
            };
            return Err(FetchError::Login(
                format!(
                    "{LOGIN_FAILED} (マイページが出ない): {log} 送信の後の転送={login_hops:?} マイページの転送={:?} Cookie={cookie} 送信の後に出た文={}",
                    take_hops(),
                    new_screen_text(&path, &before, &posted, account, &cfg.password)
                ),
                screen,
            ));
        }
        let (rows, _skipped) = parse::parse_mypage(&html).map_err(FetchError::Other)?;
        let mut stats = Stats {
            rows: rows.len(),
            ..Stats::default()
        };
        let mut records = Vec::new();
        for row in rows {
            let mut status = "skipped".to_string();
            let mut detail = None;
            if row.tab == PUBLISHED {
                tokio::time::sleep(INTERVAL).await;
                // 公開ページはログイン不要。マイページのセッションを使わずに読む
                match get_text(public, &cfg.detail_url(&row.id)).await {
                    Ok((200, _, page)) => {
                        detail = parse::parse_detail(&page);
                        status = if detail.is_some() { "fetched" } else { "ended" }.into();
                    }
                    Ok((code @ (403 | 429), _, _)) => return Err(FetchError::Blocked(code)),
                    Ok((code, _, _)) => status = format!("failed_{code}"),
                    Err(_) => status = "failed_network".into(),
                }
                match status.as_str() {
                    "fetched" => stats.fetched += 1,
                    "ended" => stats.ended += 1,
                    _ => stats.failed += 1,
                }
            }
            records.push(parse::to_record(
                row,
                detail.as_ref(),
                &status,
                &account.company,
            ));
        }
        Ok((records, stats))
    }
    .await;
    let _ = client.get(cfg.logout_url()).send().await;
    result
}

// ---- 「ブルル 取得」の行 ----

fn detail_label(status: &str) -> &str {
    match status {
        "fetched" => "読めた",
        "ended" => "中身が無い",
        "skipped" => "見ていない (公開中でない)",
        other => other,
    }
}

fn build_rows(
    cfg: &Config,
    records: &[Record],
    failed: &[(String, Result<String, String>)],
    observed_at: &str,
) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let blank = |n: usize| vec![String::new(); n];
    for (company, why) in failed {
        let mut r = vec![observed_at.to_string(), company.clone(), String::new()];
        match why {
            Ok(screen) => {
                // シート側（顧客管理シートのブルルの ID か、共通パスワード）の問題。担当へエスカレーションする
                r.push(STOPPED.into());
                r.extend(blank(5));
                r.push(ESCALATE.into());
                let mut text = "ログインできない。顧客管理シートのブルルの ID (メールアドレス) か、パスワードが違う".to_string();
                if !screen.is_empty() {
                    text.push_str(&format!("（ブルルの画面の表示: {screen}）"));
                }
                r.push(text);
            }
            Err(e) => {
                r.push("取得できない".into());
                r.extend(blank(5));
                r.push("取得できない".into());
                r.push(e.clone());
            }
        }
        r.push(String::new());
        rows.push(r);
    }
    for rec in records {
        let url = if rec.row.tab == PUBLISHED {
            cfg.detail_url(&rec.row.id)
        } else {
            String::new()
        };
        let base = vec![
            observed_at.to_string(),
            rec.company.clone(),
            rec.row.id.clone(),
            rec.row.tab.clone(),
            rec.row.title.clone().unwrap_or_default(),
            rec.row.period_start.clone().unwrap_or_default(),
            rec.row.period_end.clone().unwrap_or_default(),
            rec.row
                .applications
                .map(|n| n.to_string())
                .unwrap_or_default(),
            detail_label(&rec.detail_status).to_string(),
        ];
        let found = parse::check(rec);
        if found.is_empty() {
            let mut r = base.clone();
            r.extend([String::new(), String::new(), url.clone()]);
            rows.push(r);
        }
        for f in found {
            let mut r = base.clone();
            r.extend([f.category.label().to_string(), f.detail, url.clone()]);
            rows.push(r);
        }
    }
    // 見る順: ログインで止まっている → 指摘のある公開中 → 公開中 → それ以外（会社名の順）
    let rank = |r: &Vec<String>| match (r[3].as_str(), r[9].is_empty()) {
        (STOPPED, _) => 0,
        ("公開中", false) => 1,
        ("公開中", true) => 2,
        _ => 3,
    };
    rows.sort_by(|a, b| (rank(a), &a[1], &a[2]).cmp(&(rank(b), &b[1], &b[2])));
    rows
}

/// ログイン画面が別のホストへ転送される（例: `www.` の有無）ときは、転送先を基準にする。
/// ログインの送信（POST）が転送されると中身が落ちて、全社でログインできなくなるため（2026-12-14 に全 93 社で起きた）。
async fn resolve_base(cfg: &Config, public: &reqwest::Client) -> Config {
    let mut cfg = cfg.clone();
    if let Ok(r) = public.get(cfg.login_url()).send().await {
        let u = r.url();
        let origin = format!("{}://{}", u.scheme(), u.host_str().unwrap_or_default());
        let origin = match u.port() {
            Some(p) => format!("{origin}:{p}"),
            None => origin,
        };
        if u.path().ends_with("/mycom/login.html") && origin != cfg.base {
            tracing::info!(
                "ブルルの毎朝の取得: ログイン画面が別のホストへ転送されるため、転送先を使う"
            );
            cfg.base = origin;
        }
    }
    cfg
}

async fn run(sa: &GoogleSa, cfg: &Config) -> Result<String, String> {
    let observed_at = jst_text(Utc::now());
    let (accounts, not_mail) = read_accounts(sa, cfg).await?;
    if not_mail > 0 {
        tracing::info!("ブルルの毎朝の取得: ID の欄がメールアドレスでない行を {not_mail} 行飛ばした（見出しなど）");
    }
    let public = reqwest::Client::builder()
        .user_agent(UA)
        .timeout(TIMEOUT)
        .build()
        .map_err(|_| "HTTP の準備に失敗".to_string())?;
    let cfg = &resolve_base(cfg, &public).await;
    let mut records: Vec<Record> = Vec::new();
    let mut failed: Vec<(String, Result<String, String>)> = Vec::new();
    let (mut ok, mut login_failed, mut other_failed, mut detail_failed) = (0, 0, 0, 0);
    let mut blocked = false;
    let total = accounts.len();
    for (i, acc) in accounts.iter().enumerate() {
        match fetch_account(cfg, acc, &public).await {
            Ok((recs, st)) => {
                ok += 1;
                detail_failed += st.failed;
                tracing::info!(
                    "ブルルの毎朝の取得: {}/{total} 社目 求人 {} 件 / 公開ページ {} 件（中身なし {}・読めない {}）",
                    i + 1,
                    st.rows,
                    st.fetched,
                    st.ended,
                    st.failed
                );
                records.extend(recs);
            }
            Err(FetchError::Login(hint, screen)) => {
                login_failed += 1;
                tracing::info!(
                    "ブルルの毎朝の取得: {}/{total} 社目 ログインできない（{hint}）",
                    i + 1
                );
                failed.push((acc.company.clone(), Ok(screen)));
            }
            Err(FetchError::Blocked(code)) => {
                tracing::warn!("ブルルの毎朝の取得: {}/{total} 社目で応答 {code}（弾かれた）。残りの会社は回さずに止める", i + 1);
                failed.push((
                    acc.company.clone(),
                    Err(format!("{CUT_SHORT}（応答 {code}）。ここで取得を止めた")),
                ));
                other_failed += 1;
                blocked = true;
                break;
            }
            Err(FetchError::Other(e)) => {
                other_failed += 1;
                tracing::warn!("ブルルの毎朝の取得: {}/{total} 社目 失敗（{e}）", i + 1);
                failed.push((acc.company.clone(), Err(e)));
            }
        }
        tokio::time::sleep(INTERVAL).await;
    }
    // 全社でログインできないのは、各社の ID（シート側）ではなく共通の原因（共通パスワード・媒体の変更）。
    // 担当ごとのエスカレーションにせず、1 つの原因として出す。
    if ok == 0 && total >= 5 && login_failed == total {
        tracing::warn!("ブルルの毎朝の取得: 全 {total} 社でログインできない。共通の原因の見込み");
        for (_, why) in failed.iter_mut() {
            if let Ok(screen) = why {
                // 文言が無いときは原因を言い切れない（手がかりの言葉に当たらない文が出ていることもある）。ログの「送信の後に出た文」を見る
                *why = Err(if screen.is_empty() {
                    format!("{ALL_DOWN}（原因は未確定）。ブルルの画面に、読み取れる入力エラーが出ていない。ログインの送信が受け付けられていないか、ログインの仕組みが変わった見込み")
                } else {
                    format!("{ALL_DOWN}。各社の ID ではなく、共通のパスワードかブルルのログインの仕組みが変わった見込み（ブルルの画面の表示: {screen}）")
                });
            }
        }
    }

    let rows = build_rows(cfg, &records, &failed, &observed_at);
    let mut values: Vec<Vec<Value>> = vec![HEADER.iter().map(|h| json!(h)).collect()];
    values.extend(rows.iter().map(|r| r.iter().map(|c| json!(c)).collect()));
    let metas = fix::sheets_meta(sa, &cfg.sheet).await?;
    fix::rewrite_tab(
        sa,
        &cfg.sheet,
        &metas,
        BRURU_TAB,
        None,
        rows.len() + 10,
        HEADER.len(),
        values,
    )
    .await?;
    let fixed = fix::rebuild(sa, &cfg.sheet).await?;

    let live = records.iter().filter(|r| r.row.tab == PUBLISHED).count();
    let with = records
        .iter()
        .filter(|r| !parse::check(r).is_empty())
        .count();
    Ok(format!(
        "{ok}/{total} 社で取得（ログインできない {login_failed}・失敗 {other_failed}{}）、求人 {} 件（公開中 {live}・指摘のある求人 {with}）、公開ページを読めない {detail_failed} 件。「{BRURU_TAB}」に {} 行を書いた。{fixed}",
        if blocked { "・弾かれて途中で止めた" } else { "" },
        records.len(),
        rows.len()
    ))
}

/// 週の巡回のあとに一覧・集計を作り直す（巡回のシートが設定されていれば）。
pub(super) async fn rebuild_lists_from_env() -> Result<String, String> {
    let sheet = std::env::var(ENV_SHEET).map_err(|_| format!("{ENV_SHEET} が未設定"))?;
    let sa = GoogleSa::from_env_var(ENV_KEY).ok_or(format!("{ENV_KEY} を読めない"))?;
    fix::rebuild(&sa, sheet.trim()).await
}

/// 一覧・集計が取得より古ければ作り直す（古くなければ None）。
pub(super) async fn rebuild_lists_if_behind() -> Result<Option<String>, String> {
    let sheet = std::env::var(ENV_SHEET).map_err(|_| format!("{ENV_SHEET} が未設定"))?;
    let sa = GoogleSa::from_env_var(ENV_KEY).ok_or(format!("{ENV_KEY} を読めない"))?;
    if !fix::behind(&sa, sheet.trim()).await? {
        return Ok(None);
    }
    fix::rebuild(&sa, sheet.trim()).await.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ログインの後にパスワード欄のある別の画面が挟まっても、その画面の文（担当者名など）をログに出さない。
    #[test]
    fn screen_text_is_logged_only_on_the_login_page() {
        let account = Account {
            company: "見本運輸株式会社".into(),
            email: "sample@example.com".into(),
        };
        let before = "<p>ログイン</p><input name=\"passwd\">";
        let after = "<p>ログイン</p><p>担当 見本太郎 様</p>\
                     <p>見本太郎 様のパスワードは無効です</p><input name=\"passwd\">";
        let logged = |path: &str| {
            let (log, _) = login_hint(path, after, "");
            log + &new_screen_text(path, before, after, &account, "pw-sample")
        };
        // 同じ中身でも、ログイン画面なら出す（出ないのが中身のせいでないことの確かめ）
        assert!(logged("/mycom/login.html").contains("担当 見本太郎 様"));
        for path in ["/mycom/password_change.html", "/mycom/"] {
            assert!(!logged(path).contains("見本太郎"), "{path}");
        }
    }
}
