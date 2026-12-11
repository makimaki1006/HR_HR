//! 応募者に送る Google フォーム (選考フォーム) の、応募ごとの個別リンクを作る (2026-11-20 の会議で決定)。
//!
//! リンクはフォームの「受付番号」の質問に `<応募のレコードID>-<署名>` を入れた形。
//! 応募者が回答すると、フォーム側の Apps Script が受付番号から応募を特定して HubSpot の応募に書く。
//! HR_HR はリンクを作るだけで、回答も HubSpot への書き込みも扱わない。
//!
//! - `APPLICANT_FORM_URL_TEMPLATE`: フォームの事前入力リンクのひな形。受付番号の入る所が `HRHRTOKEN`
//!   (Apps Script の `showLinkSettings` がログに出す値)
//! - `APPLICANT_FORM_SIGNING_KEY`: 受付番号の署名の鍵 (Apps Script の `LINK_SIGNING_KEY` と同じ値)
//!
//! どちらかが無い・形が違うときはリンクを作らない (画面のボタンは押せず、理由を出す)。
use sha2::{Digest, Sha256};

const TEMPLATE_ENV: &str = "APPLICANT_FORM_URL_TEMPLATE";
const KEY_ENV: &str = "APPLICANT_FORM_SIGNING_KEY";
const PLACEHOLDER: &str = "HRHRTOKEN";
const FORM_PREFIX: &str = "https://docs.google.com/forms/";
/// 署名のうち受付番号に入れる長さ (16 進の文字数)。Apps Script 側と同じ
const SIGN_LEN: usize = 16;

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

/// `<id>-<署名の先頭 16 文字>`
fn token(id: &str, key: &str) -> String {
    let mac = hmac_sha256(key.as_bytes(), id.as_bytes());
    let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
    format!("{id}-{}", &hex[..SIGN_LEN])
}

fn build(id: &str, template: Option<&str>, key: Option<&str>) -> Option<String> {
    let template = template
        .map(str::trim)
        .filter(|t| t.starts_with(FORM_PREFIX) && t.matches(PLACEHOLDER).count() == 1)?;
    let key = key.map(str::trim).filter(|k| !k.is_empty())?;
    if id.is_empty() || id.len() > 20 || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(template.replace(PLACEHOLDER, &token(id, key)))
}

/// 応募 `id` の個別リンク。設定が無い・応募の ID が数字でないときは None
pub(super) fn link_for(id: &str) -> Option<String> {
    build(
        id,
        std::env::var(TEMPLATE_ENV).ok().as_deref(),
        std::env::var(KEY_ENV).ok().as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE: &str =
        "https://docs.google.com/forms/d/e/abc/viewform?usp=pp_url&entry.1=HRHRTOKEN";

    #[test]
    fn link_carries_the_same_token_as_apps_script() {
        // Apps Script (と Node の crypto) で 鍵 testkey・ID 123456789 から作った値
        assert_eq!(
            build("123456789", Some(TEMPLATE), Some("testkey")).as_deref(),
            Some("https://docs.google.com/forms/d/e/abc/viewform?usp=pp_url&entry.1=123456789-f68ca5d931c91401")
        );
    }

    #[test]
    fn no_link_without_settings_or_with_a_bad_id() {
        assert_eq!(build("123", None, Some("k")), None);
        assert_eq!(build("123", Some(TEMPLATE), None), None);
        assert_eq!(build("123", Some(TEMPLATE), Some("  ")), None);
        assert_eq!(build("12a", Some(TEMPLATE), Some("k")), None);
        assert_eq!(build("", Some(TEMPLATE), Some("k")), None);
        // フォーム以外の URL・置き場所の無いひな形は使わない
        assert_eq!(
            build("123", Some("https://example.com/?x=HRHRTOKEN"), Some("k")),
            None
        );
        assert_eq!(
            build(
                "123",
                Some("https://docs.google.com/forms/d/e/abc/viewform"),
                Some("k")
            ),
            None
        );
    }
}
