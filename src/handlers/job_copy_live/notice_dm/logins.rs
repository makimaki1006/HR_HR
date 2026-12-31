//! 媒体にログインできなくなった会社（ブルル・AirWork）。毎朝の取得の記録を読むだけで、媒体は開かない。
//!
//! 決まり:
//! - 新しく止まった・直った・対象から外れた（アカウントがクローズ・契約が終わった・一覧から消えた）を分ける。
//! - 通信の失敗・接続を断られた（403）・見ていない会社は、直ったとも止まったともみなさず、前の状態のまま。
//! - 2 つのログイン ID を使う会社は、片方だけ取れた日に「直った」としない（前から両方を使っていれば、分からないまま）。
//! - 全社が止まった日は 1 行だけ知らせ、覚えた状態は変えない（戻った日に全社が「直った」と出ないように）。
//! - 覚えるのは会社名の要約値と日付だけ。ログイン ID・パスワードは覚えず、文面・ログにも出さない。
use super::store::Seen;
use crate::flow::detect::BusinessCalendar;
use crate::handlers::job_copy_live::{
    bruru_patrol, listing_fix_list as fix,
    listings::{company_key, tools},
    JobReadService,
};
use crate::handlers::portal_test::google::GoogleSa;
use chrono::{Duration as Span, NaiveDate};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    time::Duration,
};

/// AirWork の取得の記録（専用 PC が書く非公開のシート）の ID。
pub(super) const AIRWORK_SHEET: &str = "NOTICE_DM_AIRWORK_LOG_SHEET_ID";
const AIRWORK_TAB: &str = "実行ログ";
const AIRWORK_EVENT: &str = "aw_account_result";
/// AirWork のアカウントの一覧（顧客管理シートのタブ）。会社名とクローズの列だけを読む。
const AIRWORK_ACCOUNTS_TAB: &str = "アカウント情報";
/// AirWork の記録をさかのぼる日数。朝にそろわなかった分・送れなかった日の分も拾う。
const LOOKBACK_DAYS: i64 = 7;
/// 全社が止まったとみなす、止まった会社の数と割合（8 割。仮の値）。
const ALL_MIN: usize = 5;
/// 1 つの読み取りの上限。過ぎたら読めなかったとする。
pub(super) const LIMIT: Duration = Duration::from_secs(120);

/// 1 つの媒体の、いまの状態。
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Media {
    /// 記録（`seen`）の鍵。変えると、前に知らせたものを忘れる。
    pub(super) key: &'static str,
    pub(super) name: &'static str,
    pub(super) state: State,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) enum State {
    /// 読めなかった・古すぎる。そのまま出す 1 文。
    Unread(String),
    /// 全社が止まった。
    AllDown {
        companies: usize,
        on: NaiveDate,
    },
    Read(Companies),
}
/// 会社ごと（鍵は [`id`]）。
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Companies {
    pub(super) stopped: BTreeMap<String, Stop>,
    /// ログインできた会社の (名前, 記録の日)。
    pub(super) ok: BTreeMap<String, (String, NaiveDate)>,
    /// 記録の日に、ログインできた会社が 1 社以上ある。
    pub(super) opened: bool,
    /// アカウントがクローズになった会社の名前。
    pub(super) closed: BTreeMap<String, String>,
    /// アカウントの一覧にいまある会社。一覧を読めなければ None。
    pub(super) listed: Option<BTreeSet<String>>,
    /// 契約の一覧を読めなかった。前に知らせていない会社は、契約が終わっているかもしれない。
    pub(super) contracts_unread: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Stop {
    pub(super) name: String,
    pub(super) why: &'static str,
    /// 記録の日。
    pub(super) on: NaiveDate,
    /// 契約中なら Some(true)、終わっていれば Some(false)、会社名が合わない・一覧を読めなければ None。
    pub(super) contract: Option<bool>,
}

/// 会社を見分ける値。会社名そのものは残さない。
pub(super) fn id(company: &str) -> String {
    let hash = Sha256::digest(company_key(company).as_bytes());
    hash[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// 前と比べた差。
#[derive(Debug, Default, PartialEq)]
pub(super) struct Diff {
    pub(super) new: Vec<Stop>,
    /// (名前, 記録の日)
    pub(super) fixed: Vec<(String, NaiveDate)>,
    /// (名前, 理由)
    pub(super) left: Vec<(String, &'static str)>,
    /// 記録にもアカウントの一覧にも無くなり、名前の分からない会社の数。
    pub(super) vanished: usize,
    /// 契約の一覧を読めず、知らせてよいか決められない会社の数 (前に知らせていない分)。
    pub(super) unchecked: usize,
    /// 次に比べるための状態（鍵 → 知った日）。
    pub(super) keep: BTreeMap<String, String>,
}
pub(super) fn diff(c: &Companies, last: &BTreeMap<String, String>, day: NaiveDate) -> Diff {
    let mut d = Diff::default();
    // クローズの印を、残っている失敗の記録より先に見る。
    for (id, stop) in c
        .stopped
        .iter()
        .filter(|(id, _)| !c.closed.contains_key(*id))
    {
        match (last.get(id), stop.contract) {
            // 契約が終わった会社は知らせない。
            (None, Some(false)) => {}
            (Some(_), Some(false)) => d.left.push((stop.name.clone(), "契約が終わった")),
            (Some(at), _) => {
                d.keep.insert(id.clone(), at.clone());
            }
            (None, None) if c.contracts_unread => d.unchecked += 1,
            (None, _) => {
                d.new.push(stop.clone());
                d.keep.insert(id.clone(), day.to_string());
            }
        }
    }
    for (id, at) in last {
        if let Some(name) = c.closed.get(id) {
            d.left.push((name.clone(), "アカウントがクローズ"));
        } else if c.stopped.contains_key(id) {
            // 上で見た。
        } else if let Some(ok) = c.ok.get(id) {
            d.fixed.push(ok.clone());
        } else if c.listed.as_ref().is_some_and(|l| !l.contains(id)) {
            d.vanished += 1;
        } else {
            // 通信の失敗などで分からない。前の状態のまま。
            d.keep.insert(id.clone(), at.clone());
        }
    }
    d
}

// ───────── 読む ─────────

/// 両方の媒体を読む。後ろの値は、少し後にやり直せば読めるかもしれないか（設定が無いときは待たない）。
pub(super) async fn read(
    service: &JobReadService,
    day: NaiveDate,
    cal: &BusinessCalendar,
) -> (Vec<Media>, bool) {
    let sa = GoogleSa::from_env_var("GOOGLE_SA_KEY_B64");
    let no_key = || Err("GOOGLE_SA_KEY_B64 を読めない".to_string());
    read_with(
        async {
            tools::contracts(service)
                .await
                .map_err(|e| format!("{e:?}"))
        },
        async {
            match &sa {
                Some(sa) => read_bruru(sa, day, cal).await,
                None => no_key(),
            }
        },
        async {
            match &sa {
                Some(sa) => read_airwork(sa, day, cal).await,
                None => no_key(),
            }
        },
    )
    .await
}

/// 3 つを同時に読む。どれも [`LIMIT`] まで。1 つが遅くても、読めたものは使う。
pub(super) async fn read_with(
    contracts: impl Future<Output = Result<HashMap<String, bool>, String>>,
    bruru: impl Future<Output = Result<State, String>>,
    airwork: impl Future<Output = Result<State, String>>,
) -> (Vec<Media>, bool) {
    async fn within<T>(f: impl Future<Output = Result<T, String>>) -> Result<T, String> {
        tokio::time::timeout(LIMIT, f)
            .await
            .unwrap_or_else(|_| Err("時間内に終わらない".into()))
    }
    let (contracts, bruru, airwork) =
        tokio::join!(within(contracts), within(bruru), within(airwork));
    let contracts = contracts
        .inspect_err(|e| tracing::warn!(error = %e, "知らせの DM: 契約の一覧を読めませんでした"))
        .ok();
    let mut retry = contracts.is_none();
    let mut media = |key, name, state: Result<State, String>| {
        let mut state = state.unwrap_or_else(|e| {
            // 理由は設定の名前と応答の種類だけ (会社名・ID は入らない)。
            tracing::warn!(error = %e, media = key, "知らせの DM: ログインの記録を読めませんでした");
            let unset = e.ends_with(UNSET);
            retry |= !unset;
            State::Unread(if unset {
                format!("{name} のログインの記録は、読み先の設定が無いため見ていません。")
            } else {
                format!("{name} のログインの記録は、今日は読めませんでした。")
            })
        });
        if let State::Read(c) = &mut state {
            c.contracts_unread = contracts.is_none();
            for stop in c.stopped.values_mut() {
                stop.contract = contracts
                    .as_ref()
                    .and_then(|k| k.get(&company_key(&stop.name)).copied());
            }
        }
        Media { key, name, state }
    };
    let all = vec![
        media("login_bruru", "ブルル", bruru),
        media("login_airwork", "AirWork", airwork),
    ];
    (all, retry)
}

const UNSET: &str = "が未設定";
fn env(k: &str) -> Result<String, String> {
    std::env::var(k)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .ok_or(format!("{k} {UNSET}"))
}

async fn read_bruru(
    sa: &GoogleSa,
    day: NaiveDate,
    cal: &BusinessCalendar,
) -> Result<State, String> {
    let sheet = env("LISTING_PATROL_SHEET_ID")?;
    let rows = fix::read_range(sa, &sheet, fix::BRURU_TAB, "A2:K").await?;
    let accounts = bruru_patrol::account_names(sa)
        .await
        .inspect_err(|e| tracing::warn!(error = %e, "知らせの DM: ブルルのアカウントの一覧を読めませんでした"))
        .ok();
    Ok(bruru(&rows, accounts.as_ref(), day, cal))
}

async fn read_airwork(
    sa: &GoogleSa,
    day: NaiveDate,
    cal: &BusinessCalendar,
) -> Result<State, String> {
    let sheet = env(AIRWORK_SHEET)?;
    // 記録は 30 日分あるので、日時とイベントの列で要る範囲を決めてから、中身を読む。
    let at = fix::read_range(sa, &sheet, AIRWORK_TAB, "A1:A").await?;
    let event = fix::read_range(sa, &sheet, AIRWORK_TAB, "E1:E").await?;
    let from = day - Span::days(LOOKBACK_DAYS);
    let mut wanted = (0..event.len()).filter(|&i| {
        cell(&event[i], 0) == AIRWORK_EVENT
            && at
                .get(i)
                .and_then(|r| date(cell(r, 0)))
                .is_some_and(|d| d >= from)
    });
    let rows = match (wanted.next(), wanted.next_back()) {
        (None, _) => Vec::new(),
        (Some(a), b) => {
            let cells = format!("A{}:F{}", a + 1, b.unwrap_or(a) + 1);
            fix::read_range(sa, &sheet, AIRWORK_TAB, &cells).await?
        }
    };
    let accounts = airwork_accounts(sa)
        .await
        .inspect_err(|e| tracing::warn!(error = %e, "知らせの DM: AirWork のアカウントの一覧を読めませんでした"))
        .ok();
    Ok(airwork(&rows, accounts.as_ref(), day, cal))
}

/// アカウントの一覧。(いまある会社の名前, クローズになった会社の名前)
pub(super) type Accounts = (Vec<String>, Vec<String>);

/// 会社名の列の見出しか。見出しは空のことがあり、位置も動くので、中身で決める。
pub(super) fn is_company_heading(h: &str) -> bool {
    matches!(h.trim(), "" | "会社名" | "企業名")
}

/// ID・パスワードの列は読まない。会社名の列は見出しが空のことがあり、位置も動くので、中身で決める。
async fn airwork_accounts(sa: &GoogleSa) -> Result<Accounts, String> {
    let sheet = env("BRURU_SHEET_ID")?;
    let head = fix::read_range(sa, &sheet, AIRWORK_ACCOUNTS_TAB, "A1:AZ1").await?;
    let head = head.first().cloned().unwrap_or_default();
    let closed_at = head
        .iter()
        .position(|h| h.trim() == "クローズ")
        .ok_or("クローズの列が無い")?;
    let column = |i: usize| {
        let c = match i {
            0..=25 => char::from(b'A' + i as u8).to_string(),
            _ => format!("A{}", char::from(b'A' + (i - 26) as u8)),
        };
        format!("{c}2:{c}")
    };
    let mut names: (usize, Vec<Vec<String>>) = (0, Vec::new());
    for i in (0..head.len().min(8)).filter(|&i| is_company_heading(&head[i])) {
        let values = fix::read_range(sa, &sheet, AIRWORK_ACCOUNTS_TAB, &column(i)).await?;
        let hits = values
            .iter()
            .filter(|r| {
                ["株式会社", "有限会社", "合同会社", "協同組合"]
                    .iter()
                    .any(|w| cell(r, 0).contains(w))
            })
            .count();
        if hits > names.0 {
            names = (hits, values);
        }
    }
    if names.0 == 0 {
        return Err("会社名の列が見つからない".into());
    }
    let closed = fix::read_range(sa, &sheet, AIRWORK_ACCOUNTS_TAB, &column(closed_at)).await?;
    let mut out: Accounts = Default::default();
    for (i, r) in names
        .1
        .iter()
        .enumerate()
        .filter(|(_, r)| !cell(r, 0).is_empty())
    {
        let is_closed = closed
            .get(i)
            .is_some_and(|c| cell(c, 0).eq_ignore_ascii_case("TRUE"));
        if is_closed { &mut out.1 } else { &mut out.0 }.push(cell(r, 0).to_string());
    }
    Ok(out)
}

fn cell(r: &[String], i: usize) -> &str {
    r.get(i).map_or("", |v| v.trim())
}
fn date(s: &str) -> Option<NaiveDate> {
    s.get(..10)?.replace('/', "-").parse().ok()
}
/// 前の営業日より古い記録しか無ければ、いまの状態とは言えない。
fn too_old(
    name: &str,
    last: Option<NaiveDate>,
    day: NaiveDate,
    cal: &BusinessCalendar,
) -> Option<State> {
    let why = match last {
        Some(d) if d >= cal.sub(day, 1) => return None,
        Some(d) => format!("{} の分までしか届いていません", super::message::md(d)),
        None => "新しい分が届いていません".into(),
    };
    Some(State::Unread(format!("{name} のログインの記録は、{why}。")))
}
/// アカウントの一覧を足す。同じ会社に、いまあるアカウントが 1 つでもあればクローズとしない。
fn with_accounts(c: &mut Companies, accounts: Option<&Accounts>) {
    let Some((active, closed)) = accounts else {
        return;
    };
    let active: BTreeSet<String> = active.iter().map(|n| id(n)).collect();
    c.closed = closed
        .iter()
        .map(|n| (id(n), n.clone()))
        .filter(|(id, _)| !active.contains(id))
        .collect();
    c.listed = Some(active);
}

/// 「ブルル 取得」の行（取得日時・事業所名・求人ID・状態・…・指摘の内容）から。
pub(super) fn bruru(
    rows: &[Vec<String>],
    accounts: Option<&Accounts>,
    day: NaiveDate,
    cal: &BusinessCalendar,
) -> State {
    let last = rows.iter().filter_map(|r| date(cell(r, 0))).max();
    if let Some(old) = too_old("ブルル", last, day, cal) {
        return old;
    }
    let on = last.unwrap_or(day);
    let mut c = Companies::default();
    let mut unknown = BTreeSet::new();
    let (mut all_down, mut cut_short) = (0, false);
    for r in rows.iter().filter(|r| !cell(r, 1).is_empty()) {
        let name = cell(r, 1);
        if !cell(r, 2).is_empty() {
            c.opened = true;
            c.ok.insert(id(name), (name.into(), on));
        } else if cell(r, 3) == bruru_patrol::STOPPED {
            c.stopped.insert(
                id(name),
                Stop {
                    name: name.into(),
                    why: "ID かパスワードが違う",
                    on,
                    contract: None,
                },
            );
        } else {
            unknown.insert(id(name));
            let why = cell(r, 10);
            all_down += usize::from(why.starts_with(bruru_patrol::ALL_DOWN));
            cut_short |= why.starts_with(bruru_patrol::CUT_SHORT);
        }
    }
    if all_down > 0 {
        return State::AllDown {
            companies: all_down,
            on,
        };
    }
    // 求人が 0 件の会社は行が無い。途中で止まっていなければ、行の無い会社はログインできている。
    if let (Some((active, _)), false) = (accounts, cut_short) {
        for name in active {
            let id = id(name);
            if !unknown.contains(&id) {
                // 止まった会社も ok に入るので、ログインできたかどうかは別に見る。
                c.opened |= !c.stopped.contains_key(&id);
                c.ok.insert(id, (name.clone(), on));
            }
        }
    }
    with_accounts(&mut c, accounts);
    State::Read(c)
}

/// AirWork の 1 アカウントの結果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Outcome {
    Ok,
    Stopped(&'static str),
    /// 通信の失敗・接続を断られた・順番待ちなど。ログインできるかは分からない。
    Unknown,
}
/// 専用 PC の `alert_text.classify_aw_error` と同じ順で見る。画面の文字は分類に使わない。
pub(super) fn airwork_outcome(status: &str, error: &str) -> Outcome {
    if status == "ok" {
        return Outcome::Ok;
    }
    let e = error.split(" / 画面の文字: ").next().unwrap_or("");
    let has = |w: &str| e.contains(w);
    if status != "error" || has("403") || has("Request blocked") {
        Outcome::Unknown
    } else if has("パスワードの再設定を求める画面") {
        Outcome::Stopped("パスワードの再設定を求められている")
    } else if has("アカウントがロックされている画面") {
        Outcome::Stopped("アカウントがロックされている")
    } else if has("login_failed=true") {
        Outcome::Stopped("ID かパスワードが違う")
    } else if has("usage_re_agreement") || has("利用規約の再同意") {
        Outcome::Stopped("利用規約の再同意が要る")
    } else if has("/interaction") && has("遷移せず") {
        Outcome::Stopped("利用登録の画面で止まる")
    } else if has("遷移せず") || has("管理画面に入れません") {
        Outcome::Stopped("管理画面へ入れない")
    } else {
        Outcome::Unknown
    }
}

/// 中身の JSON の文字の項目。長い行は途中で切れているので、読めなければ項目だけを拾う。
fn field(raw: &str, key: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        return v[key].as_str().unwrap_or("").trim().to_string();
    }
    raw.split_once(&format!("\"{key}\":"))
        .and_then(|(_, rest)| {
            serde_json::Deserializer::from_str(rest)
                .into_iter::<String>()
                .next()?
                .ok()
        })
        .map_or(String::new(), |s| s.trim().to_string())
}

/// 「実行ログ」の行（日時・…・イベント（5 列目）・中身（6 列目））から。
pub(super) fn airwork(
    rows: &[Vec<String>],
    accounts: Option<&Accounts>,
    day: NaiveDate,
    cal: &BusinessCalendar,
) -> State {
    // 日 → アカウント → (会社名, 結果)。同じ日に何度もあれば最後のもの。分からない結果では上書きしない。
    let mut days: BTreeMap<NaiveDate, HashMap<String, (String, Outcome)>> = BTreeMap::new();
    // 会社 → 最後に取りに行った日と、その日のアカウント (結果が分からないものも)。
    // ログイン ID を直した会社は、古い ID がここから外れる。
    let mut current: HashMap<String, (NaiveDate, BTreeSet<String>)> = HashMap::new();
    // アカウント → (最初の記録の日, 最後の記録の日)。通信の失敗の行も数える。
    let mut span: HashMap<String, (NaiveDate, NaiveDate)> = HashMap::new();
    for r in rows.iter().filter(|r| cell(r, 4) == AIRWORK_EVENT) {
        let (Some(on), raw) = (date(cell(r, 0)), cell(r, 5)) else {
            continue;
        };
        let company = field(raw, "company");
        if company.is_empty() {
            continue;
        }
        let account = format!("{}\n{company}", field(raw, "login_id"));
        let now = current.entry(id(&company)).or_insert((on, BTreeSet::new()));
        if on > now.0 {
            *now = (on, BTreeSet::new());
        }
        if on == now.0 {
            now.1.insert(account.clone());
        }
        let seen = span.entry(account.clone()).or_insert((on, on));
        *seen = (seen.0.min(on), seen.1.max(on));
        let outcome = airwork_outcome(&field(raw, "status"), &field(raw, "error"));
        if outcome != Outcome::Unknown {
            days.entry(on)
                .or_default()
                .insert(account, (company, outcome));
        }
    }
    let last = days.keys().next_back().copied();
    if let Some(old) = too_old("AirWork", last, day, cal) {
        return old;
    }
    // 記録の日にログインできた会社 (前の日の ok は数えない)。
    let opened = last.is_some_and(|on| days[&on].values().any(|(_, o)| *o == Outcome::Ok));
    let total = days
        .values()
        .flat_map(HashMap::keys)
        .collect::<BTreeSet<_>>()
        .len();
    let mut latest: HashMap<&str, (NaiveDate, &str, Outcome)> = HashMap::new();
    for (on, accounts) in &days {
        let stopped = accounts.values().filter(|(_, o)| *o != Outcome::Ok).count();
        if stopped == accounts.len() && stopped >= ALL_MIN && stopped * 10 >= total * 8 {
            if Some(*on) == last {
                return State::AllDown {
                    companies: stopped,
                    on: *on,
                };
            }
            continue;
        }
        for (account, (company, outcome)) in accounts {
            latest.insert(account, (*on, company, *outcome));
        }
    }
    // 最後の日に出ていない止まったアカウント x と、x の最後の記録の日かそれ以前からあるアカウント y が
    // 最後の日に出ている会社 (2 つの ID を使っていて、片方だけ取れた)。どちらか分からない。
    let mut unclear: BTreeSet<String> = BTreeSet::new();
    // 最後の日のアカウントに止まったもの (あれば、今までのとおり stopped とする)。
    let mut stopped_on_last: BTreeSet<String> = BTreeSet::new();
    for (account, (_, name, outcome)) in &latest {
        if !matches!(outcome, Outcome::Stopped(_)) {
            continue;
        }
        let on_last = &current[&id(name)].1;
        if on_last.contains(*account) {
            stopped_on_last.insert(id(name));
        } else if on_last.iter().any(|y| span[y].0 <= span[*account].1) {
            unclear.insert(id(name));
        }
    }
    unclear.retain(|company| !stopped_on_last.contains(company));
    let mut c = Companies {
        opened,
        ..Default::default()
    };
    for (account, (on, name, outcome)) in latest {
        if !current[&id(name)].1.contains(account) || unclear.contains(&id(name)) {
            continue;
        }
        match outcome {
            Outcome::Stopped(why) => {
                c.stopped.insert(
                    id(name),
                    Stop {
                        name: name.into(),
                        why,
                        on,
                        contract: None,
                    },
                );
            }
            _ => {
                c.ok.insert(id(name), (name.into(), on));
            }
        }
    }
    with_accounts(&mut c, accounts);
    State::Read(c)
}

/// 覚えた状態を読む。
pub(super) fn last<'a>(seen: &'a Seen, media: &Media) -> Option<&'a BTreeMap<String, String>> {
    seen.get(media.key)
}
