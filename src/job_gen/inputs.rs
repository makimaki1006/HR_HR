//! 入力5形式(自由テキスト/URL/CSV/Excel/PDF/保存HTML)の正規化。
//!
//! 求人票生成パイプラインの最上流。多様な入力を「1求人=1[`NormalizedJob`]」に
//! そろえ、後段([`super::fact_extract`] 以降)が `source_text` だけを見れば
//! 済むようにする。CSV/Excel は複数行→複数求人になりうる。
//!
//! 設計方針(既存モジュールと同じ):
//! - HTML→テキスト化は自前実装([`html_to_text`])。新依存を増やさない・純粋関数。
//! - パース系(CSV/Excel の行→求人、セル→文字列)は非async の純粋関数に分離し
//!   ユニットテスト可能にする。ライブ HTTP(URL 取得)だけが async。

use crate::job_gen::inputs::calamine_shim::Data;
// 媒体(Indeed/求人ボックス等)CSVは機械名ヘッダ(css-*)やタグ列が先行するため、
// 汎用パーサでは求人名・本文が壊れる。媒体形式の判定と解釈は本番の媒体分析パーサに委譲する。
use crate::handlers::survey::upload as survey_upload;
use anyhow::{anyhow, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use ts_rs::TS;

/// 一般的なブラウザを騙る User-Agent(素の reqwest だと 403 を返すサイトがある)。
const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// タイトル推定・自由テキスト先頭行の最大文字数。
const HINT_MAX_CHARS: usize = 30;

// ── リソース枯渇対策の上限(すべて名前付き定数) ──────────────────────
/// URL取得の応答上限。求人票1件の原文は数十KB程度で足りるため、HTML込みでも
/// 2MBあれば十分。これを超える応答は途中で打ち切る(メモリ枯渇・遅延攻撃対策)。
const MAX_FETCH_BYTES: usize = 2 * 1024 * 1024;
/// アップロード(base64デコード後)の上限。xlsx/PDFの実務サイズは数MB以内で、
/// 15MBあれば通常の求人票資料を賄える。復号後にこれを超えれば拒否。
const MAX_UPLOAD_BYTES: usize = 15 * 1024 * 1024;
/// base64文字列長の上限。デコード後は約3/4になるため、20MB相当(=約27MB文字)を
/// 上限とし、巨大文字列の確保・復号自体を未然に防ぐ。
const MAX_B64_CHARS: usize = 27 * 1024 * 1024;
/// テキスト系入力(自由テキスト/CSV/HTML)の上限。求人原文としては過大な5MBを
/// 超える入力は拒否する。
const MAX_TEXT_BYTES: usize = 5 * 1024 * 1024;

/// 入力の種別。HTTP 層(`/api/jobgen/normalize` の `kind`)と同じ綴りで受けられるよう
/// snake_case の別名を付ける(free_text/url/csv/excel/pdf/html)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    FreeText,
    Url,
    Csv,
    Excel,
    Pdf,
    Html,
}

/// 正規化後の1求人。後段はこの `source_text` のみを事実抽出の原文として扱う。
///
/// `TS` は React 画面 (`/app/jobgen`) 向けの型出力用 (`src/job_gen/contract.rs`)。
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq, TS)]
pub struct NormalizedJob {
    /// 職種名の当たり(知識ルックアップ・進捗表示用)。確定値ではない。
    pub title_hint: String,
    /// 抽出対象の原文(プレーンテキスト)。
    pub source_text: String,
}

/// 入力を正規化して求人のリストにする。
///
/// - `FreeText`/`Html`: `text` を使う。`Html` はタグ除去してテキスト化。
/// - `Url`: `url` を GET(ブラウザ UA・20秒)→ HTML をテキスト化。
/// - `Csv`: `text`(CSV 本文)を行ごとに求人化。
/// - `Excel`: `data_base64`(xlsx バイナリ)→ 先頭シートを CSV 同様に処理。
/// - `Pdf`: `data_base64`(PDF バイナリ)→ テキスト抽出(ビルド制約で未対応の場合あり)。
pub async fn normalize(
    kind: InputKind,
    text: Option<String>,
    url: Option<String>,
    data_base64: Option<String>,
) -> Result<Vec<NormalizedJob>> {
    match kind {
        InputKind::FreeText => {
            let t = text.ok_or_else(|| anyhow!("free_text: text が必要です"))?;
            ensure_text_size(&t, "自由テキスト")?;
            Ok(vec![NormalizedJob {
                title_hint: first_line_hint(&t),
                source_text: t,
            }])
        }
        InputKind::Html => {
            let t = text.ok_or_else(|| anyhow!("html: text(HTML文字列)が必要です"))?;
            ensure_text_size(&t, "HTML")?;
            let txt = html_to_text(&t);
            Ok(vec![NormalizedJob {
                title_hint: first_line_hint(&txt),
                source_text: txt,
            }])
        }
        InputKind::Url => {
            let u = url.ok_or_else(|| anyhow!("url: url が必要です"))?;
            let html = fetch_url(&u).await?;
            let txt = html_to_text(&html);
            Ok(vec![NormalizedJob {
                title_hint: first_line_hint(&txt),
                source_text: txt,
            }])
        }
        InputKind::Csv => {
            let t = text.ok_or_else(|| anyhow!("csv: text(CSV本文)が必要です"))?;
            ensure_text_size(&t, "CSV")?;
            let rows = parse_csv(&t)?;
            // 媒体(Indeed等)形式は専用パーサに委譲。汎用パーサだと機械名ヘッダ(css-*)や
            // タグ列を求人名・本文に取り込むため、ヘッダで判別して経路を分ける。
            if rows.first().map(|h| is_media_csv(h)).unwrap_or(false) {
                return media_bytes_to_jobs(t.as_bytes());
            }
            Ok(rows_to_jobs(rows))
        }
        InputKind::Excel => {
            let b64 = data_base64.ok_or_else(|| anyhow!("excel: data_base64 が必要です"))?;
            let bytes = decode_b64(&b64)?;
            drop(b64);
            let rows = parse_xlsx(&bytes)?;
            // Excel も CSV と同じ判定に揃える。媒体形式なら CSV に直して同じ専用パーサへ通す。
            if rows.first().map(|h| is_media_csv(h)).unwrap_or(false) {
                let csv_bytes = rows_to_csv_bytes(&rows)?;
                return media_bytes_to_jobs(&csv_bytes);
            }
            Ok(rows_to_jobs(rows))
        }
        InputKind::Pdf => {
            let b64 = data_base64.ok_or_else(|| anyhow!("pdf: data_base64 が必要です"))?;
            let bytes = decode_b64(&b64)?;
            drop(b64);
            let text = extract_pdf_text(&bytes)?;
            Ok(vec![NormalizedJob {
                title_hint: first_line_hint(&text),
                source_text: text,
            }])
        }
    }
}

/// URL を GET して本文(HTML想定)を返す。ブラウザ UA・20秒タイムアウト。
///
/// SSRF 対策:
/// - スキームは http/https のみ許可。ホスト名 "localhost" は拒否。
/// - ホストを DNS 解決し、いずれかの IP が内部宛([`is_forbidden_ip`])なら拒否。
/// - 解決した(検査済みの)IP に接続を固定(`resolve_to_addrs`)し、reqwest 側の
///   再解決による DNS リバインディングを封じる。
/// - リダイレクトは追わない。3xx は「リダイレクト先を直接指定」の明確なエラーに。
///
/// リソース枯渇対策: Content-Length と実受信バイト数の両方を [`MAX_FETCH_BYTES`] で打ち切る。
async fn fetch_url(url: &str) -> Result<String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| anyhow!("URL が不正です: {e}"))?;

    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err(anyhow!("http/https のスキームのみ対応です(指定: {scheme})"));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("URL にホストがありません"))?;
    if host.eq_ignore_ascii_case("localhost") {
        return Err(anyhow!("localhost へのアクセスは禁止です"));
    }
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if scheme == "https" { 443 } else { 80 });

    // ホスト名を解決し、全解決 IP を検査(1つでも内部宛なら拒否)。
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|e| anyhow!("ホスト名を解決できません: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(anyhow!("ホスト名を解決できませんでした"));
    }
    for a in &addrs {
        if is_forbidden_ip(a.ip()) {
            return Err(anyhow!("内部ネットワーク宛のURLは取得できません"));
        }
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        // 検査済み IP に接続を固定(reqwest の再解決を封じる)。
        .resolve_to_addrs(host, &addrs)
        .build()?;

    let resp = client
        .get(url)
        .header(reqwest::header::USER_AGENT, BROWSER_UA)
        .send()
        .await?;

    let status = resp.status();
    if status.is_redirection() {
        return Err(anyhow!(
            "リダイレクト応答({})です。リダイレクト先URLを直接指定してください",
            status.as_u16()
        ));
    }
    let mut resp = resp.error_for_status()?;

    // Content-Length があれば受信前に上限超過を弾く。
    if let Some(len) = resp.content_length() {
        if len > MAX_FETCH_BYTES as u64 {
            return Err(anyhow!(
                "応答が大きすぎます({len}バイト > 上限{MAX_FETCH_BYTES}バイト)"
            ));
        }
    }

    // Content-Length を偽る/持たない応答に備え、実受信量でも打ち切る。
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len() + chunk.len() > MAX_FETCH_BYTES {
            return Err(anyhow!(
                "応答が上限{MAX_FETCH_BYTES}バイトを超えたため取得を打ち切りました"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    crate::mem_watch::received(crate::mem_watch::Peer::Other, buf.len());
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// 取得先 IP が内部ネットワーク宛(取得を禁止すべき)かを判定する純粋関数。
///
/// 禁止対象: loopback / private(10/8,172.16/12,192.168/16) / link-local(169.254/16,fe80::/10)
/// / CGNAT(100.64/10) / unspecified、および ULA(fc00::/7)。IPv4射影IPv6(::ffff:x)は
/// V4 として判定する。
pub fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_forbidden_v4(v4),
            None => is_forbidden_v6(v6),
        },
    }
}

fn is_forbidden_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_loopback()        // 127.0.0.0/8
        || ip.is_private()  // 10/8, 172.16/12, 192.168/16
        || ip.is_link_local() // 169.254.0.0/16
        || ip.is_unspecified() // 0.0.0.0
        || (o[0] == 100 && (o[1] & 0xC0) == 0x40) // CGNAT 100.64.0.0/10
}

fn is_forbidden_v6(ip: Ipv6Addr) -> bool {
    let seg0 = ip.segments()[0];
    ip.is_loopback()            // ::1
        || ip.is_unspecified()  // ::
        || (seg0 & 0xffc0) == 0xfe80 // link-local fe80::/10
        || (seg0 & 0xfe00) == 0xfc00 // unique local fc00::/7(内部宛)
}

/// テキスト系入力のサイズ上限([`MAX_TEXT_BYTES`])を検査する。
fn ensure_text_size(t: &str, label: &str) -> Result<()> {
    if t.len() > MAX_TEXT_BYTES {
        return Err(anyhow!(
            "{label}の入力が大きすぎます({}バイト > 上限{MAX_TEXT_BYTES}バイト)",
            t.len()
        ));
    }
    Ok(())
}

// ───────────────────────── base64 ─────────────────────────

/// 標準 base64 をデコード。不正入力・過大サイズは明確なエラーにする。
fn decode_b64(s: &str) -> Result<Vec<u8>> {
    // 復号前に文字列長で弾く(巨大文字列の走査・確保自体を防ぐ)。
    if s.len() > MAX_B64_CHARS {
        return Err(anyhow!(
            "アップロードが大きすぎます(base64長 {} > 上限 {MAX_B64_CHARS})",
            s.len()
        ));
    }
    // 改行・空白混入(メール添付やコピペ由来)は許容してから復号する。
    let cleaned = if s.chars().any(char::is_whitespace) {
        std::borrow::Cow::Owned(s.chars().filter(|c| !c.is_whitespace()).collect::<String>())
    } else {
        std::borrow::Cow::Borrowed(s)
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned.as_bytes())
        .map_err(|e| anyhow!("base64 デコードに失敗しました: {e}"))?;
    if bytes.len() > MAX_UPLOAD_BYTES {
        return Err(anyhow!(
            "アップロードが大きすぎます({}バイト > 上限{MAX_UPLOAD_BYTES}バイト)",
            bytes.len()
        ));
    }
    Ok(bytes)
}

// ───────────────────────── HTML → テキスト ─────────────────────────

/// HTML をプレーンテキストにする(純粋関数)。
///
/// 手順: script/style/noscript を中身ごと除去 → コメント除去 → ブロック境界を改行化
/// → タグ除去 → 主要エンティティ復元 → 連続空白圧縮・空行除去。
///
/// タグ区切り `<` `>` は ASCII のため、UTF-8 の本文(日本語)を壊さずにバイト走査できる。
pub fn html_to_text(html: &str) -> String {
    let b = html.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    let mut text_start = 0usize;

    while i < n {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        // '<' に到達。直前までの本文を確定。
        out.push_str(&html[text_start..i]);

        // コメント <!-- ... -->
        if html[i..].starts_with("<!--") {
            match html[i + 4..].find("-->") {
                Some(rel) => {
                    i = i + 4 + rel + 3;
                }
                None => {
                    i = n;
                }
            }
            text_start = i;
            continue;
        }

        // タグ名を読む(先頭の '/' は閉じタグ)。
        let mut j = i + 1;
        let closing = j < n && b[j] == b'/';
        if closing {
            j += 1;
        }
        let name_start = j;
        while j < n && b[j].is_ascii_alphanumeric() {
            j += 1;
        }
        let tag_name = html[name_start..j].to_ascii_lowercase();

        // タグ終端 '>' を探す。
        let after = match html[i..].find('>') {
            Some(rel) => i + rel + 1,
            None => n,
        };

        // ブロック要素・改行系は境界を改行にする(圧縮段で重複は畳まれる)。
        if is_line_breaking_tag(&tag_name) {
            out.push('\n');
        }

        // script/style/noscript は中身を丸ごと捨てる。
        if !closing && matches!(tag_name.as_str(), "script" | "style" | "noscript") {
            let close_pat = format!("</{tag_name}");
            let lowered = html[after..].to_ascii_lowercase();
            match lowered.find(&close_pat) {
                Some(rel) => {
                    let close_start = after + rel;
                    i = match html[close_start..].find('>') {
                        Some(r) => close_start + r + 1,
                        None => n,
                    };
                }
                None => {
                    i = n;
                }
            }
            text_start = i;
            continue;
        }

        i = after;
        text_start = i;
    }
    if text_start < n {
        out.push_str(&html[text_start..]);
    }

    let decoded = decode_entities(&out);
    normalize_ws(&decoded)
}

/// 改行を挿入すべきブロック/改行系タグか。
fn is_line_breaking_tag(name: &str) -> bool {
    matches!(
        name,
        "br" | "p"
            | "div"
            | "li"
            | "ul"
            | "ol"
            | "tr"
            | "td"
            | "th"
            | "table"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "dt"
            | "dd"
            | "dl"
            | "blockquote"
            | "hr"
            | "pre"
    )
}

/// 主要 HTML エンティティを復元する。名前付き5種+`&nbsp;`+`&apos;`と、数値参照(10進/16進)。
fn decode_entities(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        result.push_str(&rest[..pos]);
        let tail = &rest[pos..];

        let named: Option<(&str, usize)> = if tail.starts_with("&amp;") {
            Some(("&", 5))
        } else if tail.starts_with("&lt;") {
            Some(("<", 4))
        } else if tail.starts_with("&gt;") {
            Some((">", 4))
        } else if tail.starts_with("&quot;") {
            Some(("\"", 6))
        } else if tail.starts_with("&#39;") {
            Some(("'", 5))
        } else if tail.starts_with("&apos;") {
            Some(("'", 6))
        } else if tail.starts_with("&nbsp;") {
            Some((" ", 6))
        } else {
            None
        };

        if let Some((rep, len)) = named {
            result.push_str(rep);
            rest = &tail[len..];
        } else if tail.starts_with("&#") {
            match tail.find(';') {
                Some(semi) => {
                    let body = &tail[2..semi];
                    let cp = if body.starts_with('x') || body.starts_with('X') {
                        u32::from_str_radix(&body[1..], 16).ok()
                    } else {
                        body.parse::<u32>().ok()
                    };
                    match cp.and_then(char::from_u32) {
                        Some(c) => {
                            result.push(c);
                            rest = &tail[semi + 1..];
                        }
                        None => {
                            result.push('&');
                            rest = &tail[1..];
                        }
                    }
                }
                None => {
                    result.push('&');
                    rest = &tail[1..];
                }
            }
        } else {
            // 実体参照でない裸の '&'。そのまま残す。
            result.push('&');
            rest = &tail[1..];
        }
    }
    result.push_str(rest);
    result
}

/// 連続空白を1つに畳み、空行を落として行整形する。`&nbsp;`(U+00A0)も空白扱い。
fn normalize_ws(s: &str) -> String {
    let s = s.replace('\r', "\n").replace('\u{00a0}', " ");
    let mut lines: Vec<String> = Vec::new();
    for line in s.split('\n') {
        let mut collapsed = String::with_capacity(line.len());
        let mut prev_space = false;
        for ch in line.chars() {
            if ch.is_whitespace() {
                if !prev_space {
                    collapsed.push(' ');
                    prev_space = true;
                }
            } else {
                collapsed.push(ch);
                prev_space = false;
            }
        }
        let trimmed = collapsed.trim();
        if !trimmed.is_empty() {
            lines.push(trimmed.to_string());
        }
    }
    lines.join("\n")
}

// ───────────────────────── CSV / Excel 共通 ─────────────────────────

/// CSV 本文を行列にパースする(1行目=ヘッダも含む)。クォート内カンマ対応。
fn parse_csv(text: &str) -> Result<Vec<Vec<String>>> {
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(false)
        .from_reader(text.as_bytes());
    let mut rows = Vec::new();
    for rec in rdr.records() {
        let rec = rec.map_err(|e| {
            let line = e.position().map(|p| format!("{}行目", p.line())).unwrap_or_else(|| "該当行".to_string());
            anyhow!("CSVの{line}を読み取れません。見出しと各行の項目数、引用符の囲み方を確認してください。")
        })?;
        rows.push(rec.iter().map(|s| s.to_string()).collect());
    }
    Ok(rows)
}

/// xlsx バイナリの先頭シートを行列にする。
fn parse_xlsx(bytes: &[u8]) -> Result<Vec<Vec<String>>> {
    use calamine::{open_workbook_from_rs, Reader, Xlsx};
    let cursor = std::io::Cursor::new(bytes);
    let mut wb: Xlsx<_> =
        open_workbook_from_rs(cursor).map_err(|e| anyhow!("xlsx を開けませんでした: {e}"))?;
    let range = wb
        .worksheet_range_at(0)
        .ok_or_else(|| anyhow!("xlsx にシートがありません"))?
        .map_err(|e| anyhow!("xlsx シート読み取りに失敗しました: {e}"))?;
    let mut rows = Vec::new();
    for row in range.rows() {
        rows.push(row.iter().map(cell_to_string).collect());
    }
    Ok(rows)
}

/// calamine のセル値を文字列にする。数値は整数値なら小数点を付けない。
fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.clone(),
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        Data::Float(f) => {
            if f.fract() == 0.0 && f.abs() < 1e15 {
                format!("{}", *f as i64)
            } else {
                f.to_string()
            }
        }
        // DateTime/Error/その他バージョン差のある型は Display 任せ。
        other => other.to_string(),
    }
}

/// 行列(1行目ヘッダ)を求人リストにする。CSV/Excel 共通。
fn rows_to_jobs(rows: Vec<Vec<String>>) -> Vec<NormalizedJob> {
    if rows.is_empty() {
        return Vec::new();
    }
    let header = &rows[0];
    let title_idx = find_title_col(header);

    let mut jobs = Vec::new();
    for row in &rows[1..] {
        if row.iter().all(|c| c.trim().is_empty()) {
            continue; // まっさらな行はスキップ
        }
        let source_text = header
            .iter()
            .enumerate()
            .map(|(i, h)| {
                let val = row.get(i).map(|s| s.as_str()).unwrap_or("");
                format!("{}: {}", h.trim(), val.trim())
            })
            .collect::<Vec<_>>()
            .join("\n");

        let title_hint = match title_idx {
            Some(idx) => row
                .get(idx)
                .map(|s| truncate_chars(s.trim(), HINT_MAX_CHARS))
                .unwrap_or_default(),
            None => row
                .iter()
                .find(|c| !c.trim().is_empty())
                .map(|s| truncate_chars(s.trim(), HINT_MAX_CHARS))
                .unwrap_or_default(),
        };

        jobs.push(NormalizedJob {
            title_hint,
            source_text,
        });
    }
    jobs
}

// ─────────────────── 媒体(Indeed/求人ボックス等)CSV の委譲 ───────────────────

/// ヘッダが媒体(Indeed/求人ボックス等)形式かを判定する。
///
/// 「勤務地」「会社名」など一般的な見出しだけでは媒体を特定できない。
/// 顧客一覧の勤務時間・休日などを専用パーサが捨てないよう、機械名の固有見出しを
/// 持つ形式だけを媒体分析パーサに委譲する。読める見出しは全列を原文に残す。
fn is_media_csv(header: &[String]) -> bool {
    let machine_headers = header.iter().any(|h| {
        let h = h.trim().to_ascii_lowercase();
        ["css-", "jcs-", "jobsearch-", "p-result", "c-icon"]
            .iter()
            .any(|prefix| h.starts_with(prefix))
    });
    machine_headers
        && !matches!(
            survey_upload::detect_csv_source(header),
            survey_upload::CsvSource::Unknown
        )
}

/// 媒体CSVのバイト列を専用パーサ([`survey_upload::parse_csv_bytes`])で解釈し、
/// 各 `SurveyRecord` を求人原文([`NormalizedJob`])に整形する。
///
/// エンコーディング検出・列マッピング・雇用形態正規化・行重複排除は専用パーサ側で
/// 済むため、ここでは組み立てのみ行う。`context_pref` は求人票生成では文脈都道府県を
/// 持たないため `None`(勤務地の県補完は不要)。
fn media_bytes_to_jobs(csv_bytes: &[u8]) -> Result<Vec<NormalizedJob>> {
    let records = survey_upload::parse_csv_bytes(csv_bytes, None)
        .map_err(|e| anyhow!("媒体CSVの解析に失敗しました: {e}"))?;
    Ok(records.iter().map(survey_record_to_job).collect())
}

/// `SurveyRecord` 1件を求人原文に整形する。
///
/// - `title_hint`: 求人名(空なら会社名)。機械名ヘッダやタグは使わない。
/// - `source_text`: 実データのある項目だけを「ラベル: 値」で連ねる。列名(css-*)・URL・
///   空欄は含めない(後段の事実抽出はこの原文しか見ないため、ノイズを持ち込まない)。
fn survey_record_to_job(rec: &survey_upload::SurveyRecord) -> NormalizedJob {
    let title_src = if rec.job_title.trim().is_empty() {
        rec.company_name.trim()
    } else {
        rec.job_title.trim()
    };
    let title_hint = truncate_chars(title_src, HINT_MAX_CHARS);

    // 求人票として自然な順(職種→会社→勤務地→給与→雇用形態→仕事内容→訴求)。
    let fields: [(&str, &str); 7] = [
        ("職種", rec.job_title.trim()),
        ("会社名", rec.company_name.trim()),
        ("勤務地", rec.location_raw.trim()),
        ("給与", rec.salary_raw.trim()),
        ("雇用形態", rec.employment_type.trim()),
        ("仕事内容", rec.description.trim()),
        ("訴求ポイント", rec.snippet.trim()),
    ];
    let source_text = fields
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(label, v)| format!("{label}: {v}"))
        .collect::<Vec<_>>()
        .join("\n");

    NormalizedJob {
        title_hint,
        source_text,
    }
}

/// 行列を CSV バイト列へ直す(Excel を媒体パーサへ委譲する際の橋渡し)。
/// クォート処理は `csv` クレートに任せ、媒体パーサへ渡す入力を汎用CSVと同形にする。
fn rows_to_csv_bytes(rows: &[Vec<String>]) -> Result<Vec<u8>> {
    let mut wtr = csv::WriterBuilder::new().from_writer(Vec::new());
    for row in rows {
        wtr.write_record(row)
            .map_err(|e| anyhow!("Excel を CSV に変換できませんでした: {e}"))?;
    }
    wtr.into_inner()
        .map_err(|e| anyhow!("Excel を CSV に変換できませんでした: {e}"))
}

/// 「職種」「案件名」等それらしいヘッダ列の位置を返す。
fn find_title_col(header: &[String]) -> Option<usize> {
    const JP_KEYS: [&str; 6] = ["職種", "案件名", "求人名", "募集職種", "タイトル", "職種名"];
    const EN_KEYS: [&str; 4] = ["title", "job", "position", "role"];
    // 管理番号は職種名にしない。明示的な名称の見出しを部分一致より優先する。
    let is_identifier = |h: &str| {
        let lower = h.to_ascii_lowercase();
        lower.ends_with("id") || h.contains("コード") || h.contains("番号")
    };
    for (i, h) in header.iter().enumerate() {
        let h = h.trim();
        let hl = h.to_ascii_lowercase();
        if JP_KEYS.contains(&h) || EN_KEYS.contains(&hl.as_str()) || hl == "job_title" {
            return Some(i);
        }
    }
    for (i, h) in header.iter().enumerate() {
        let h = h.trim();
        let hl = h.to_ascii_lowercase();
        if !is_identifier(h)
            && (JP_KEYS.iter().any(|k| h.contains(k)) || EN_KEYS.iter().any(|k| hl.contains(k)))
        {
            return Some(i);
        }
    }
    None
}

// ───────────────────────── PDF ─────────────────────────

/// PDF バイナリからテキストを抽出する。
#[cfg(feature = "pdf")]
fn extract_pdf_text(bytes: &[u8]) -> Result<String> {
    let text = pdf_extract::extract_text_from_mem(bytes)
        .map_err(|_| anyhow!("PDFを読み取れません。ファイルが開けることを確認し、文字の入ったPDFを選ぶか、本文を貼り付けてください。"))?;
    let cleaned = undouble_pdf_runs(&normalize_ws(&text));
    if cleaned.trim().is_empty() {
        return Err(anyhow!(
            "PDFから文字を読み取れませんでした。画像だけのPDFには対応していません。文字の入ったPDFを選ぶか、本文を自由文章の欄に貼り付けてください。"
        ));
    }
    Ok(cleaned)
}

/// PDF 対応がビルドされていない場合の明示エラー(動かないものを動くように見せない)。
#[cfg(not(feature = "pdf"))]
fn extract_pdf_text(_bytes: &[u8]) -> Result<String> {
    Err(anyhow!("PDF入力は未対応(ビルド制約)"))
}

/// ハローワークの PDF などで、太字の部分が二重に読まれる (「月月額額」「229900,,000000円円」)。
/// 同じ字が 2 つずつ並ぶ箇所が 3 組以上続き、その中に数字以外の組があるときだけ 1 つに戻す
/// (「110000」のような数字だけの並びは本物の数字の恐れがあるので触らない)。
fn undouble_pdf_runs(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < c.len() {
        let mut j = i;
        while j + 1 < c.len() && c[j] == c[j + 1] && !c[j].is_whitespace() {
            j += 2;
        }
        let pairs = (j - i) / 2;
        if pairs >= 3 && c[i..j].iter().step_by(2).any(|ch| !ch.is_ascii_digit()) {
            out.extend(c[i..j].iter().step_by(2));
            i = j;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    out
}

// ───────────────────────── 小物 ─────────────────────────

/// 先頭の非空行を最大 [`HINT_MAX_CHARS`] 文字で切ってタイトル当たりにする。
fn first_line_hint(s: &str) -> String {
    let line = s
        .lines()
        .map(|l| l.trim())
        .find(|l| !l.is_empty())
        .unwrap_or("");
    truncate_chars(line, HINT_MAX_CHARS)
}

/// 文字(コードポイント)単位で先頭 n 文字に切り詰める。
fn truncate_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

// ───────────────────────── calamine 型の別名 ─────────────────────────
// バージョン差(DataType→Data)を1箇所に閉じ込める。
mod calamine_shim {
    pub use calamine::Data;
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_previous_whitespace_and_error_behavior() {
        for input in [
            "aGVsbG8=",
            "aGVs\nbG8=",
            " \t\raGVs\u{00a0}bG8=\u{3000}",
            "",
            " \n\u{2003}",
            "aGVsbG8",
            "!!!!",
            "aGVs\u{200b}bG8=",
            "é",
        ] {
            let cleaned: String = input.chars().filter(|c| !c.is_whitespace()).collect();
            let previous = base64::engine::general_purpose::STANDARD
                .decode(cleaned.as_bytes())
                .map_err(|e| format!("base64 デコードに失敗しました: {e}"));
            assert_eq!(
                decode_b64(input).map_err(|e| e.to_string()),
                previous,
                "{input:?}"
            );
        }
        let too_long = " ".repeat(MAX_B64_CHARS + 1);
        assert_eq!(
            decode_b64(&too_long).unwrap_err().to_string(),
            format!(
                "アップロードが大きすぎます(base64長 {} > 上限 {MAX_B64_CHARS})",
                too_long.len()
            )
        );
        let too_big =
            base64::engine::general_purpose::STANDARD.encode(vec![0; MAX_UPLOAD_BYTES + 1]);
        assert_eq!(
            decode_b64(&too_big).unwrap_err().to_string(),
            format!(
                "アップロードが大きすぎます({}バイト > 上限{MAX_UPLOAD_BYTES}バイト)",
                MAX_UPLOAD_BYTES + 1
            )
        );
    }

    #[tokio::test]
    async fn invalid_excel_keeps_owned_reader_error_message() {
        use calamine::{open_workbook_from_rs, Xlsx};
        let bytes = b"not an xlsx";
        let previous: Result<Xlsx<_>, _> =
            open_workbook_from_rs(std::io::Cursor::new(bytes.to_vec()));
        let message = format!("xlsx を開けませんでした: {}", previous.err().unwrap());
        let actual = normalize(
            InputKind::Excel,
            None,
            None,
            Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
        )
        .await
        .unwrap_err();
        assert_eq!(actual.to_string(), message);
    }

    #[tokio::test]
    async fn excel_and_pdf_normalize_equally_with_unicode_whitespace() {
        let mut fixtures = vec![(
            InputKind::Excel,
            include_bytes!("../../tests/fixtures/jobgen/customer.xlsx").to_vec(),
        )];
        #[cfg(feature = "pdf")]
        fixtures.push((InputKind::Pdf, build_min_pdf("Hello PDF")));
        for (kind, bytes) in fixtures {
            let plain = base64::engine::general_purpose::STANDARD.encode(bytes);
            let spaced = plain.chars().flat_map(|c| [c, '\u{3000}', '\n']).collect();
            let expected = normalize(kind, None, None, Some(plain)).await.unwrap();
            let actual = normalize(kind, None, None, Some(spaced)).await.unwrap();
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                serde_json::to_value(expected).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn normalize_handler_preserves_input_and_error_contract() {
        use crate::job_gen::handlers::jobgen_normalize;
        use axum::Json;
        use serde_json::{json, Value};
        for body in [Value::Null, json!([]), json!({}), json!({"kind": 123})] {
            assert_eq!(
                jobgen_normalize(Json(body)).await.0,
                json!({"status":"error", "message":"不明なkind: "})
            );
        }
        for (kind, field, message) in [
            ("free_text", "text", "free_text: text が必要です"),
            ("html", "text", "html: text(HTML文字列)が必要です"),
            ("url", "url", "url: url が必要です"),
            ("csv", "text", "csv: text(CSV本文)が必要です"),
            ("excel", "data_base64", "excel: data_base64 が必要です"),
            ("pdf", "data_base64", "pdf: data_base64 が必要です"),
        ] {
            for value in [Value::Null, json!(123), json!([]), json!({})] {
                let mut body = json!({"kind":kind});
                body[field] = value;
                assert_eq!(
                    jobgen_normalize(Json(body)).await.0,
                    json!({"status":"error", "message":message})
                );
            }
        }
        assert_eq!(
            jobgen_normalize(Json(
                json!({"kind":"free_text", "text":"介護職\n月給25万円", "unused":"discarded"})
            ))
            .await
            .0,
            json!({"status":"ok", "jobs":[{"title_hint":"介護職", "source_text":"介護職\n月給25万円"}]})
        );
        let bytes = include_bytes!("../../tests/fixtures/jobgen/customer.xlsx");
        let expected = normalize(
            InputKind::Excel,
            None,
            None,
            Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
        )
        .await
        .unwrap();
        assert_eq!(jobgen_normalize(Json(json!({"kind":"excel", "data_base64":base64::engine::general_purpose::STANDARD.encode(bytes)}))).await.0,
            crate::job_gen::handlers::normalize_ok_response(&expected));
        for kind in ["excel", "pdf"] {
            assert_eq!(
                jobgen_normalize(Json(json!({"kind":kind, "data_base64":"!"})))
                    .await
                    .0,
                json!({"status":"error", "message":decode_b64("!").unwrap_err().to_string()})
            );
        }
    }

    #[test]
    fn csv_項目数不一致を値の欠落なしで拒否() {
        let err = parse_csv("職種,給与\n倉庫,250000,消してはいけない値\n").unwrap_err();
        assert!(err.to_string().contains("2行目"));
        assert!(err.to_string().contains("項目数"));
    }

    #[tokio::test]
    async fn excel_求人一覧の職種名と金額と改行を保つ() {
        let bytes = include_bytes!("../../tests/fixtures/jobgen/customer.xlsx");
        let jobs = normalize(
            InputKind::Excel,
            None,
            None,
            Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
        )
        .await
        .unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[1].title_hint, "配送スタッフ");
        assert!(jobs[1].source_text.contains("月給300,000円"));
        assert!(jobs[0].source_text.contains("梱包\n商品に「傷」"));
        assert!(jobs[0].source_text.contains("勤務時間: 9:00〜18:00"));
        assert!(jobs[0].source_text.contains("休日: 土日休み"));
    }

    #[tokio::test]
    async fn csv_顧客一覧は勤務地という見出しで媒体扱いせず全項目を保持() {
        let text = include_str!("../../tests/fixtures/jobgen/customer-utf8.csv");
        let jobs = normalize(InputKind::Csv, Some(text.to_string()), None, None)
            .await
            .unwrap();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[1].title_hint, "配送スタッフ");
        assert!(jobs[0].source_text.contains("勤務時間: 9:00〜18:00"));
        assert!(jobs[0].source_text.contains("休日: 土日休み"));
        assert!(jobs[1].source_text.contains("勤務時間: 8:00〜17:00"));
        assert!(jobs[1].source_text.contains("休日: 水日休み"));
    }

    #[tokio::test]
    async fn 顧客資料から抽出と84列の組立まで_llm生応答のみモック() {
        use crate::job_gen::{handlers, hrhacker, types};
        let ng = crate::job_gen::ng_words::NgRules::load_from_str(include_str!(
            "../../assets/ng_words.json"
        ))
        .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD
            .encode(include_bytes!("../../tests/fixtures/jobgen/customer.xlsx"));
        for (kind, text, data) in [
            (
                InputKind::Csv,
                Some(include_str!("../../tests/fixtures/jobgen/customer-utf8.csv").to_string()),
                None,
            ),
            (InputKind::Excel, None, Some(b64)),
            (
                InputKind::FreeText,
                Some(include_str!("../../tests/fixtures/jobgen/customer.txt").to_string()),
                None,
            ),
        ] {
            let jobs = normalize(kind, text, None, data).await.unwrap();
            let source = &jobs[0].source_text;
            // 生成サービスからの生応答だけを架空の値に置換。照合・転記は実装を通す。
            let raw = serde_json::json!({
                "salary": {"value":"月給250,000円", "evidence_quote":"月給250,000円"},
                "working_hours": {"value":"9:00〜18:00", "evidence_quote":"9:00〜18:00"},
                "holidays": {"value":"土日休み", "evidence_quote":"土日休み"}
            });
            let extracted = handlers::extract_ok_response(source, &raw);
            assert_eq!(
                extracted["facts"]["working_hours"]["status"], "verified",
                "{kind:?}"
            );
            assert_eq!(extracted["facts"]["salary"]["value"], "月給250,000円");
            assert_eq!(
                extracted["facts"]["required_qualifications"]["status"],
                "missing"
            );
            let facts: types::ExtractedFacts =
                serde_json::from_value(extracted["facts"].clone()).unwrap();
            let generated = hrhacker::validate_generated(
                source,
                &serde_json::json!({"job_title":"倉庫スタッフ", "job_description":"商品の検品と梱包"}),
                &ng,
            );
            let output = handlers::hrhacker_ok_response(source, &facts, &generated, 1);
            assert_eq!(output["row"].as_object().unwrap().len(), 84);
            assert_eq!(output["row"]["給与補足"], "月給250,000円");
            assert_eq!(output["row"]["勤務時間"], "9:00〜18:00");
            assert_eq!(output["row"]["自由項目1の内容"], "土日休み");
            assert_eq!(output["row"]["案件名"], "倉庫スタッフ");
            assert_eq!(output["row"]["応募資格"], "");
        }
    }

    #[cfg(feature = "pdf")]
    #[tokio::test]
    async fn pdf_画像のみは別の入力方法を案内() {
        let bytes = include_bytes!("../../tests/fixtures/jobgen/customer-image.pdf");
        let err = normalize(
            InputKind::Pdf,
            None,
            None,
            Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("文字の入ったPDF"));
        assert!(err.to_string().contains("貼り付け"));
    }
    use super::*;

    #[test]
    fn html_to_text_scriptとstyleを中身ごと除去() {
        let html = "<html><head><style>.a{color:red}</style>\
            <script>var x = 1 < 2;</script></head>\
            <body><p>本文テキスト</p></body></html>";
        let text = html_to_text(html);
        assert!(text.contains("本文テキスト"), "本文が残る: {text:?}");
        assert!(!text.contains("color"), "styleが消える: {text:?}");
        assert!(!text.contains("var x"), "scriptが消える: {text:?}");
    }

    #[test]
    fn html_to_text_タグ除去とエンティティ復元() {
        let html =
            "<div>給与 &amp; 手当 &lt;重要&gt; &quot;固定&quot; &#39;円&#39; &nbsp; 末尾</div>";
        let text = html_to_text(html);
        assert_eq!(text, "給与 & 手当 <重要> \"固定\" '円' 末尾");
    }

    #[test]
    fn html_to_text_数値実体参照を復元() {
        // &#26085; = 日, &#x672c; = 本
        let text = html_to_text("<span>&#26085;&#x672c;</span>");
        assert_eq!(text, "日本");
    }

    #[test]
    fn html_to_text_ブロック要素で改行される() {
        let text = html_to_text("<p>一行目</p><p>二行目</p><br>三行目");
        assert_eq!(text, "一行目\n二行目\n三行目");
    }

    #[tokio::test]
    async fn free_text_はそのまま1件title_hintは先頭行30字() {
        let long = "とても長い職種名がここに続いていて三十文字を確実に超えるようにする余分な文字列";
        let body = format!("{long}\n給与: 25万円\n勤務地: 東京");
        let jobs = normalize(InputKind::FreeText, Some(body.clone()), None, None)
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].source_text, body);
        assert_eq!(jobs[0].title_hint.chars().count(), 30);
        assert!(long.starts_with(&jobs[0].title_hint));
    }

    #[test]
    fn csv_職種idより職種名を選び原文のidは保持する() {
        for csv in [
            "職種ID,職種名\n42,配送スタッフ\n",
            "job_id,job_title\n42,配送スタッフ\n",
        ] {
            let jobs = rows_to_jobs(parse_csv(csv).unwrap());
            assert_eq!(jobs[0].title_hint, "配送スタッフ");
            assert!(jobs[0].source_text.contains("42"));
        }
    }

    #[test]
    fn csv_複数行が複数求人になる() {
        let csv = "職種,給与,勤務地\n介護スタッフ,25万円,東京\nドライバー,30万円,大阪\n";
        let rows = parse_csv(csv).unwrap();
        let jobs = rows_to_jobs(rows);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].title_hint, "介護スタッフ");
        assert_eq!(jobs[1].title_hint, "ドライバー");
        assert!(jobs[0].source_text.contains("職種: 介護スタッフ"));
        assert!(jobs[0].source_text.contains("給与: 25万円"));
        assert!(jobs[0].source_text.contains("勤務地: 東京"));
    }

    #[tokio::test]
    async fn csv_indeed_sp形式は媒体パーサに委譲されタグでなく求人名になる() {
        // Indeed SP スクレイピングCSVの最小再現: 機械名ヘッダ(css-*)+タグ列が先行し、
        // 求人名(css-bxyec3)は3列目。汎用パーサだと先頭値やタグを求人名に拾うが、
        // 媒体パーサ委譲で求人名を正しく取り、本文に css-* が混入しないことを検証する。
        let header = "css-1hwmqh1,css-bxyec3 href,css-bxyec3,css-lx9x6g,css-14qk2ra,\
            css-18rxko3,css-18rxko3 (2),jobsearch-JobCard-tag,css-1vlebyu,css-u74ql7";
        let row1 = "正社員,https://jp.indeed.com/rc/1,介護スタッフ,月収35万円以上も可能,\
            株式会社ケア,東京都新宿区,月給25万円,交通費支給,訪問介護のお仕事です,人気";
        let row2 = "正社員,https://jp.indeed.com/rc/2,看護師,賞与年2回,\
            株式会社ヘルス,大阪府大阪市,月給30万円,夜勤あり,病棟での看護業務,超人気";
        let csv = format!("{header}\n{row1}\n{row2}\n");

        let rows = parse_csv(&csv).unwrap();
        assert!(is_media_csv(&rows[0]), "Indeed SP と判定される");

        let jobs = media_bytes_to_jobs(csv.as_bytes()).unwrap();
        assert_eq!(jobs.len(), 2, "データ2行が2求人になる");

        // 求人名はタグ(交通費支給)でも機械名でもなく css-bxyec3 の値。
        assert_eq!(jobs[0].title_hint, "介護スタッフ");
        assert_ne!(jobs[0].title_hint, "交通費支給");
        assert_eq!(jobs[1].title_hint, "看護師");

        // 原文に機械名ヘッダ・URL断片が入らない。
        assert!(
            !jobs[0].source_text.contains("css-"),
            "css-* が混入しない: {:?}",
            jobs[0].source_text
        );
        assert!(
            !jobs[0].source_text.contains("http"),
            "URL断片が混入しない: {:?}",
            jobs[0].source_text
        );
        // ラベル付きで主要項目が入る。
        assert!(jobs[0].source_text.contains("職種: 介護スタッフ"));
        assert!(jobs[0].source_text.contains("会社名: 株式会社ケア"));
        assert!(jobs[0].source_text.contains("給与: 月給25万円"));
        // JSONからの所有権移動、Excelから媒体CSVへの変換も同じ結果にする。
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let sheet = workbook.add_worksheet();
        for (r, row) in rows.iter().enumerate() {
            for (c, value) in row.iter().enumerate() {
                sheet.write_string(r as u32, c as u16, value).unwrap();
            }
        }
        let xlsx = workbook.save_to_buffer().unwrap();
        let expected = crate::job_gen::handlers::normalize_ok_response(&jobs);
        for body in [
            serde_json::json!({"kind":"csv", "text":csv}),
            serde_json::json!({"kind":"excel", "data_base64":base64::engine::general_purpose::STANDARD.encode(xlsx)}),
        ] {
            assert_eq!(
                crate::job_gen::handlers::jobgen_normalize(axum::Json(body))
                    .await
                    .0,
                expected
            );
        }
    }

    #[test]
    fn csv_汎用形式は従来の行パーサを使う() {
        // css-* もソース固有ヘッダも無い汎用CSVは Unknown 判定で従来経路のまま。
        let header = vec!["col1".to_string(), "col2".to_string()];
        assert!(!is_media_csv(&header));
    }

    #[test]
    fn csv_クォート内カンマを1フィールドとして扱う() {
        let csv = "職種,給与\n\"営業, 法人\",\"300,000円\"\n";
        let rows = parse_csv(csv).unwrap();
        assert_eq!(
            rows[1],
            vec!["営業, 法人".to_string(), "300,000円".to_string()]
        );
        let jobs = rows_to_jobs(rows);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].title_hint, "営業, 法人");
        assert!(jobs[0].source_text.contains("給与: 300,000円"));
    }

    #[test]
    fn csv_title列がなければ先頭の非空値を使う() {
        let csv = "col1,col2\n,値B\n";
        let rows = parse_csv(csv).unwrap();
        assert!(find_title_col(&rows[0]).is_none());
        let jobs = rows_to_jobs(rows);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].title_hint, "値B");
    }

    #[test]
    fn rows_to_jobs_空行をスキップ() {
        let rows = vec![
            vec!["職種".to_string(), "給与".to_string()],
            vec!["".to_string(), "".to_string()],
            vec!["調理".to_string(), "22万".to_string()],
        ];
        let jobs = rows_to_jobs(rows);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].title_hint, "調理");
    }

    #[test]
    fn cell_to_string_数値は整数表記() {
        assert_eq!(cell_to_string(&Data::Float(250000.0)), "250000");
        assert_eq!(cell_to_string(&Data::Float(1.5)), "1.5");
        assert_eq!(cell_to_string(&Data::Int(42)), "42");
        assert_eq!(cell_to_string(&Data::String("東京".into())), "東京");
        assert_eq!(cell_to_string(&Data::Empty), "");
    }

    #[test]
    fn base64_不正入力はエラー() {
        // '!' は base64 アルファベット外。
        let err = decode_b64("not_valid_base64!!!");
        assert!(err.is_err());
        // 正常系(空白混入も許容)。
        let ok = decode_b64("aGVsbG8=").unwrap();
        assert_eq!(ok, b"hello");
        let ok2 = decode_b64("aGVs\nbG8=").unwrap();
        assert_eq!(ok2, b"hello");
    }

    #[tokio::test]
    async fn html種別はテキスト化して1件() {
        let jobs = normalize(
            InputKind::Html,
            Some("<h1>介護職</h1><p>月給25万円</p>".to_string()),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].title_hint, "介護職");
        assert!(jobs[0].source_text.contains("月給25万円"));
    }

    #[tokio::test]
    async fn pdf_data_base64が無ければ引数エラー() {
        let e = normalize(InputKind::Pdf, None, None, None).await;
        assert!(e.is_err());
    }

    #[tokio::test]
    async fn pdf_壊れたバイナリは明確なエラー() {
        // 有効な base64 だが PDF ではないバイト列。
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"not a pdf at all");
        let e = normalize(InputKind::Pdf, None, None, Some(b64)).await;
        assert!(e.is_err(), "PDFでないバイナリは抽出エラーになる");
    }

    /// バイトオフセット付き xref を持つ最小の有効PDFを組み立てる(テスト用)。
    #[cfg(feature = "pdf")]
    fn build_min_pdf(text: &str) -> Vec<u8> {
        let content = format!("BT /F1 24 Tf 72 700 Td ({text}) Tj ET");
        let objs: Vec<String> = vec![
            "<</Type/Catalog/Pages 2 0 R>>".into(),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]/Resources<</Font<</F1 4 0 R>>>>/Contents 5 0 R>>".into(),
            "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".into(),
            format!("<</Length {}>>stream\n{}\nendstream", content.len(), content),
        ];
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, body) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, body).as_bytes());
        }
        let xref_pos = pdf.len();
        let size = objs.len() + 1;
        pdf.extend_from_slice(format!("xref\n0 {size}\n").as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n"); // 各エントリ20バイト固定
        for off in &offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer<</Size {size}/Root 1 0 R>>\nstartxref\n{xref_pos}\n%%EOF").as_bytes(),
        );
        pdf
    }

    // pdf feature 有効時に、合成PDFから実際にテキストを抽出できることを確認する。
    #[cfg(feature = "pdf")]
    #[tokio::test]
    async fn pdf_合成pdfからテキスト抽出() {
        let pdf = build_min_pdf("Hello PDF");
        let b64 = base64::engine::general_purpose::STANDARD.encode(&pdf);
        let jobs = normalize(InputKind::Pdf, None, None, Some(b64))
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1);
        assert!(
            jobs[0].source_text.contains("Hello"),
            "抽出テキスト: {:?}",
            jobs[0].source_text
        );
    }

    // ── SSRF: is_forbidden_ip の境界値 ──────────────────────
    fn v4(s: &str) -> IpAddr {
        IpAddr::V4(s.parse::<Ipv4Addr>().unwrap())
    }
    fn v6(s: &str) -> IpAddr {
        IpAddr::V6(s.parse::<Ipv6Addr>().unwrap())
    }

    #[test]
    fn is_forbidden_ip_private_loopback_linklocal_unspecifiedを拒否() {
        // private の3レンジ + 境界
        assert!(is_forbidden_ip(v4("10.0.0.1")));
        assert!(is_forbidden_ip(v4("172.16.0.1")));
        assert!(is_forbidden_ip(v4("172.31.255.255")));
        assert!(is_forbidden_ip(v4("192.168.1.1")));
        // loopback / link-local / unspecified
        assert!(is_forbidden_ip(v4("127.0.0.1")));
        assert!(is_forbidden_ip(v4("169.254.0.1")));
        assert!(is_forbidden_ip(v4("0.0.0.0")));
        // IPv6
        assert!(is_forbidden_ip(v6("::1")));
        assert!(is_forbidden_ip(v6("::")));
        assert!(is_forbidden_ip(v6("fe80::1")));
        assert!(is_forbidden_ip(v6("fc00::1"))); // ULA
    }

    #[test]
    fn is_forbidden_ip_cgnatの境界() {
        // 100.64.0.0/10 = 100.64.0.0 〜 100.127.255.255
        assert!(is_forbidden_ip(v4("100.64.0.0")));
        assert!(is_forbidden_ip(v4("100.127.255.255")));
        // 直下・直上は公開扱い(許可)
        assert!(!is_forbidden_ip(v4("100.63.255.255")));
        assert!(!is_forbidden_ip(v4("100.128.0.0")));
    }

    #[test]
    fn is_forbidden_ip_公開ipは許可() {
        assert!(!is_forbidden_ip(v4("8.8.8.8")));
        assert!(!is_forbidden_ip(v4("1.1.1.1")));
        // private 隣接の公開帯
        assert!(!is_forbidden_ip(v4("172.15.255.255")));
        assert!(!is_forbidden_ip(v4("172.32.0.0")));
        assert!(!is_forbidden_ip(v4("11.0.0.1")));
        // 公開 IPv6
        assert!(!is_forbidden_ip(v6("2606:4700:4700::1111")));
    }

    #[test]
    fn is_forbidden_ip_ipv4射影ipv6はv4として判定() {
        assert!(is_forbidden_ip(v6("::ffff:127.0.0.1"))); // loopback
        assert!(is_forbidden_ip(v6("::ffff:10.0.0.1"))); // private
        assert!(!is_forbidden_ip(v6("::ffff:8.8.8.8"))); // 公開
    }

    // ── リソース枯渇: サイズ上限 ──────────────────────
    #[test]
    fn base64_文字列長の上限で拒否() {
        let big = "A".repeat(MAX_B64_CHARS + 1);
        let e = decode_b64(&big);
        assert!(e.is_err(), "上限超過の base64 は拒否される");
        // 上限内の正常な base64 は通る。
        assert_eq!(decode_b64("aGVsbG8=").unwrap(), b"hello");
    }

    #[test]
    fn text_入力の上限で拒否() {
        let big = "あ".repeat(MAX_TEXT_BYTES); // 1文字3バイト → 上限を確実に超える
        assert!(big.len() > MAX_TEXT_BYTES);
        assert!(ensure_text_size(&big, "自由テキスト").is_err());
        // 上限内は通る。
        assert!(ensure_text_size("短いテキスト", "自由テキスト").is_ok());
    }

    #[tokio::test]
    async fn free_text_上限超過はnormalizeでエラー() {
        let big = "a".repeat(MAX_TEXT_BYTES + 1);
        let e = normalize(InputKind::FreeText, Some(big), None, None).await;
        assert!(e.is_err());
    }

    #[tokio::test]
    async fn url_httpスキーム以外は拒否() {
        // ネットワークに出る前にスキーム検査で弾かれる(ライブ通信なし)。
        let e = normalize(
            InputKind::Url,
            None,
            Some("file:///etc/passwd".to_string()),
            None,
        )
        .await;
        assert!(e.is_err());
        let e2 = normalize(InputKind::Url, None, Some("ftp://x/y".to_string()), None).await;
        assert!(e2.is_err());
    }

    #[tokio::test]
    async fn url_localhostは拒否() {
        // "localhost" はDNS解決前にホスト名で弾く(ライブ通信なし)。
        let e = normalize(
            InputKind::Url,
            None,
            Some("http://localhost:8080/admin".to_string()),
            None,
        )
        .await;
        assert!(e.is_err());
    }
}
