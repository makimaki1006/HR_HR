//! コンサル MTG の予定（取引 ID と日付）だけをファイルに書き出す（人のログインなし。1 回ずつ実行する）。
//!
//! `src/bin/mtg_upcoming_export.rs` が引数と終了コードだけを受け持ち、中身はここにある。
//! 予定の集め方は `listings::tools::mtg_reminder::run` をそのまま呼ぶ（集め方を書き足さない）。
//!
//! 書き出すのは取引 ID・日付・時刻・出どころの種類だけ。会社名・取引名・担当名・Zoom の件名・URL・
//! 議事・メール・注記の文は写さない（`unlinked_zoom` と `notes` は件数だけ）。
//! 読むだけで、HubSpot・シート・Zoom・監査 DB には書かない。
use super::listings::tools::{
    mtg_reminder::{self, ReminderAnswer, ReminderQuery, ReminderStatus, SourceKind},
    ToolError,
};
use super::*;
use std::io::Write;

/// 命令が受け付ける見る日数（1〜14、既定 14）。
pub const DAYS_MIN: u32 = 1;
pub const DAYS_MAX: u32 = 14;
pub const DAYS_DEFAULT: u32 = 14;

/// 見る設定の名前（値はどこにも出さない）。
const HUBSPOT_TOKEN_ENV: &str = "HUBSPOT_ACCESS_TOKEN";
const ZOOM_ENV: [&str; 3] = ["ZOOM_ACCOUNT_ID", "ZOOM_CLIENT_ID", "ZOOM_CLIENT_SECRET"];
const SHEET_ENV: [&str; 2] = ["GOOGLE_SA_KEY_B64", "SPREADSHEET_ID"];

/// 取引の一覧を準備している間、呼び直す間隔と全体の上限。
const PREPARE_INTERVAL: Duration = Duration::from_secs(5);
const PREPARE_LIMIT: Duration = Duration::from_secs(10 * 60);
/// 1 回の呼び出しの上限（シートや Zoom が返らないときに、命令が終わらないため）。
const CALL_LIMIT: Duration = Duration::from_secs(5 * 60);

/// 失敗の理由（1 行）。終了コードは `code` が返す。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportError {
    /// 設定が足りない・使えない（終了コード 2）。
    Config(String),
    /// 実行中に失敗した（終了コード 1）。
    Failed(String),
}

impl ExportError {
    pub fn code(&self) -> i32 {
        match self {
            Self::Config(_) => 2,
            Self::Failed(_) => 1,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Config(message) | Self::Failed(message) => message,
        }
    }
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// 書き出した結果の件数（`[result]` の 1 行用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportSummary {
    pub cards: usize,
    pub upcoming: usize,
    pub zoom: usize,
    pub minutes: usize,
    pub mail: usize,
    pub unlinked_zoom: usize,
    pub notes: usize,
}

// ───────── 書き出す形（専用の小さな構造体。答えをそのまま写さない） ─────────

#[derive(Serialize)]
struct Doc {
    status: &'static str,
    today: String,
    to: String,
    days: u32,
    exported_at: String,
    counts: Counts,
    unlinked_zoom: usize,
    notes: usize,
    cards: Vec<Card>,
}

#[derive(Serialize)]
struct Counts {
    deals: usize,
    with_meeting: usize,
    later_only: usize,
    unknown: usize,
    from_zoom: usize,
    from_minutes: usize,
    from_mail: usize,
}

#[derive(Serialize)]
struct Card {
    deal_id: String,
    upcoming: Vec<UpcomingOut>,
}

#[derive(Serialize)]
struct UpcomingOut {
    date: String,
    /// 分からないときは null。
    time: Option<String>,
    sources: Vec<SourceOut>,
}

#[derive(Serialize)]
struct SourceOut {
    kind: &'static str,
}

fn kind_name(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Zoom => "zoom",
        SourceKind::Minutes => "minutes",
        SourceKind::Mail => "mail",
    }
}

fn status_name(status: ReminderStatus) -> &'static str {
    match status {
        ReminderStatus::Ready => "ready",
        ReminderStatus::Preparing => "preparing",
        ReminderStatus::Cannot => "cannot",
    }
}

/// 答えから、書き出す形と `[result]` の件数を作る。予定が無いカードは落とす。
fn build(answer: &ReminderAnswer, exported_at: &str) -> (Doc, ExportSummary) {
    let mut cards: Vec<Card> = answer
        .cards
        .iter()
        .filter_map(|card| {
            if card.upcoming.is_empty() {
                return None;
            }
            let mut upcoming: Vec<UpcomingOut> = card
                .upcoming
                .iter()
                .map(|u| UpcomingOut {
                    date: u.date.clone(),
                    time: u.time.clone(),
                    sources: u
                        .sources
                        .iter()
                        .map(|s| SourceOut {
                            kind: kind_name(s.kind),
                        })
                        .collect(),
                })
                .collect();
            // 日 → 時刻の順（時刻が分からない予定が先）。
            upcoming.sort_by(|a, b| (&a.date, &a.time).cmp(&(&b.date, &b.time)));
            Some(Card {
                deal_id: card.deal_id.clone(),
                upcoming,
            })
        })
        .collect();
    // 最初の予定の日 → 取引 ID の順。
    cards.sort_by(|a, b| {
        let first = |c: &Card| c.upcoming.first().map(|u| u.date.clone());
        first(a)
            .cmp(&first(b))
            .then_with(|| a.deal_id.cmp(&b.deal_id))
    });
    let of_kind = |kind: &str| {
        cards
            .iter()
            .flat_map(|c| &c.upcoming)
            .filter(|u| u.sources.iter().any(|s| s.kind == kind))
            .count()
    };
    let summary = ExportSummary {
        cards: cards.len(),
        upcoming: cards.iter().map(|c| c.upcoming.len()).sum(),
        zoom: of_kind("zoom"),
        minutes: of_kind("minutes"),
        mail: of_kind("mail"),
        unlinked_zoom: answer.unlinked_zoom.len(),
        notes: answer.notes.len(),
    };
    let doc = Doc {
        status: status_name(answer.status),
        today: answer.today.clone(),
        to: answer.to.clone(),
        days: answer.days,
        exported_at: exported_at.to_string(),
        counts: Counts {
            deals: answer.counts.deals,
            with_meeting: answer.counts.with_meeting,
            later_only: answer.counts.later_only,
            unknown: answer.counts.unknown,
            from_zoom: answer.counts.from_zoom,
            from_minutes: answer.counts.from_minutes,
            from_mail: answer.counts.from_mail,
        },
        unlinked_zoom: summary.unlinked_zoom,
        notes: summary.notes,
        cards,
    };
    (doc, summary)
}

/// 答えを `out` に書き出す。ready でない答え・書けなかったときは `out` を変えない。
pub(crate) fn export_answer(
    out: &Path,
    answer: &ReminderAnswer,
    exported_at: &str,
) -> Result<ExportSummary, ExportError> {
    if answer.status != ReminderStatus::Ready {
        // 注記の文は担当名を含むことがあるので、状態と件数だけを出す。
        return Err(ExportError::Failed(format!(
            "答えが ready ではありません（status={}、注記 {} 件）",
            status_name(answer.status),
            answer.notes.len()
        )));
    }
    let (doc, summary) = build(answer, exported_at);
    let bytes = serde_json::to_vec(&doc)
        .map_err(|_| ExportError::Failed("書き出す形を作れません".to_string()))?;
    write_replacing(out, &bytes)
        .map_err(|e| ExportError::Failed(format!("{} に書けません: {e}", out.display())))?;
    Ok(summary)
}

/// 日本時間の書き出し時刻（秒まで）。
fn exported_at_now() -> String {
    let jst = chrono::FixedOffset::east_opt(9 * 3600).expect("9 時間");
    chrono::Utc::now()
        .with_timezone(&jst)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// 足りていない設定の名前（値は見ない）。
fn missing_env() -> Vec<&'static str> {
    std::iter::once(HUBSPOT_TOKEN_ENV)
        .chain(ZOOM_ENV)
        .chain(SHEET_ENV)
        .filter(|name| env_nonempty(name).is_none())
        .collect()
}

/// 1 回ぶんの結果。
enum Attempt {
    /// 書けた。
    Written(ExportSummary),
    /// 取引の一覧を準備している（少し待てば答えられる）。
    Preparing,
    /// 時間切れ・答えられない・読めなかった（終了コード 1。`out` は変えていない）。
    Failed(ExportError),
}

/// 本番の待ち: 上限どおり。
fn real_wait(limit: Duration) -> Duration {
    limit
}

/// 1 回の呼び出しを `CALL_LIMIT` までに限って集め、答えが返ったら `out` に書き出す。
/// `wait` は待ちを決める関数で、試験では差し替える（実際に 5 分待たない）。
/// 時間切れ・失敗のときは `out` を変えない。
async fn attempt<C, W>(out: &Path, call: C, wait: W) -> Attempt
where
    C: std::future::Future<Output = Result<ReminderAnswer, ToolError>>,
    W: FnOnce(Duration) -> Duration,
{
    match tokio::time::timeout(wait(CALL_LIMIT), call).await {
        Ok(Ok(answer)) => match export_answer(out, &answer, &exported_at_now()) {
            Ok(summary) => Attempt::Written(summary),
            Err(error) => Attempt::Failed(error),
        },
        Ok(Err(ToolError::Preparing)) => Attempt::Preparing,
        Ok(Err(ToolError::Cannot(reason))) => Attempt::Failed(ExportError::Failed(reason)),
        Ok(Err(ToolError::Read(error))) => Attempt::Failed(ExportError::Failed(format!(
            "HubSpot を読めません（{}）",
            error.code()
        ))),
        Err(_) => Attempt::Failed(ExportError::Failed(format!(
            "予定を集めるのに {} 分を過ぎました",
            CALL_LIMIT.as_secs() / 60
        ))),
    }
}

/// 予定を集めて `out` に書き出す。読むだけ（HubSpot・シート・Zoom）。監査 DB にはつながらない。
pub async fn run(out: &Path, days: u32) -> Result<ExportSummary, ExportError> {
    let missing = missing_env();
    if !missing.is_empty() {
        return Err(ExportError::Config(format!(
            "設定が足りません: {}",
            missing.join("・")
        )));
    }
    // シートの設定（読む前に初期化する。失敗の文には値が入ることがあるので出さない）。
    crate::handlers::call_quality::routes::init_from_env().map_err(|_| {
        ExportError::Config(format!(
            "シートの設定を使えません: {}",
            SHEET_ENV.join("・")
        ))
    })?;
    if crate::crm::talk_review::zoom::ZoomClient::from_env().is_none() {
        return Err(ExportError::Config(format!(
            "Zoom の設定を使えません: {}",
            ZOOM_ENV.join("・")
        )));
    }
    let Some(token) = env_nonempty(HUBSPOT_TOKEN_ENV) else {
        return Err(ExportError::Config(format!(
            "設定が足りません: {HUBSPOT_TOKEN_ENV}"
        )));
    };
    let service = JobReadService::new(token).map_err(|_| {
        ExportError::Config(format!(
            "HubSpot の設定を使えません: {HUBSPOT_TOKEN_ENV}・HUBSPOT_BASE_URL"
        ))
    })?;

    let query = ReminderQuery {
        owner: Some("all".to_string()),
        days: Some(days),
    };
    let started = Instant::now();
    let summary = loop {
        match attempt(out, mtg_reminder::run(&service, &query, ""), real_wait).await {
            Attempt::Written(summary) => break summary,
            Attempt::Preparing => {
                let waited = started.elapsed();
                if waited >= PREPARE_LIMIT {
                    return Err(ExportError::Failed(format!(
                        "{} 分待っても取引の一覧を準備できませんでした",
                        PREPARE_LIMIT.as_secs() / 60
                    )));
                }
                tokio::time::sleep(PREPARE_INTERVAL.min(PREPARE_LIMIT - waited)).await;
            }
            Attempt::Failed(error) => return Err(error),
        }
    };
    // 注記の文は担当名を含むことがあるので、件数だけ stderr に出す。
    eprintln!("[notes] {}", summary.notes);
    Ok(summary)
}

// ───────── 書き込み（同じフォルダの一時ファイル → 権限 600 → 置き換え） ─────────

/// 途中で失敗したら一時ファイルを消す。
struct TempFile {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// `path` を、同じフォルダの一時ファイルに書いてから置き換える。失敗しても `path` は変えない。
fn write_replacing(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "出力先の名前がありません")
    })?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(
        ".{}.{}-{nanos}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    write_replacing_as(&tmp, path, bytes)
}

/// 一時ファイル `tmp` に書いて、権限 600 にしてから `target` に置き換える。
fn write_replacing_as(tmp: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(tmp)?;
    let mut guard = TempFile {
        path: tmp.to_path_buf(),
        armed: true,
    };
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, target)?;
    guard.armed = false;
    Ok(())
}

#[cfg(test)]
#[path = "mtg_export_tests.rs"]
mod tests;
