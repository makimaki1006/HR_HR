//! 送ったメールが、この商談の案内かの見分け。題 (周回)・下書き・会社のメールの 3 か所で同じものを使う

use std::sync::LazyLock;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate};
use regex::Regex;
use unicode_normalization::UnicodeNormalization;

/// 案内を送ってからステージを移すことが多いので、アポ日確定に入る少し前から見る
const JUST_BEFORE_HOURS: i64 = 3;
/// いまの商談の日が書いてあれば、ここまで前の案内も数える
const BEFORE_DAYS: i64 = 7;

/// 件名にあれば案内らしいとみなす言葉
const INVITE_WORDS: [&str; 9] = [
    "案内",
    "打ち合わせ",
    "打合せ",
    "打合わせ",
    "商談",
    "面談",
    "日程",
    "日時",
    "ミーティング",
];

/// 見分けた結果
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InviteKind {
    /// この商談の案内
    Sent,
    /// 案内らしいが、言い切れない (URL が無い・前のメールでいまの商談の日が無い)
    Unsure,
    /// 案内でない・前の日時の案内
    No,
}

/// 見始める時刻 (これより前のメールは読まない)
pub(super) fn window_start(entered: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
    entered - Duration::days(BEFORE_DAYS)
}

/// `body` はタグを除いた本文、`meeting` はいまの商談の日 (読めなければ None)
pub(super) fn invite_kind(
    subject: &str,
    body: &str,
    has_url: bool,
    at: DateTime<FixedOffset>,
    entered: DateTime<FixedOffset>,
    meeting: Option<NaiveDate>,
) -> InviteKind {
    let sent_on = at.date_naive();
    let days = days_in(&format!("{subject}\n{body}"), sent_on);
    let this_day = |timed: bool| (days.iter()).any(|d| Some(d.0) == meeting && (d.1 || !timed));
    // 送った日までの日付は、引用の見出しなどなので数えない。時刻の無い日付 (休みのお知らせなど) も数えない
    let other_day = (days.iter()).any(|(d, timed)| *timed && *d > sent_on);
    if meeting.is_some() && other_day && !this_day(false) {
        return InviteKind::No;
    }
    let just_before = at >= entered - Duration::hours(JUST_BEFORE_HOURS);
    if has_url && (just_before || this_day(false)) {
        return InviteKind::Sent;
    }
    let subject: String = subject.nfkc().collect();
    if has_url || this_day(true) || INVITE_WORDS.iter().any(|w| subject.contains(w)) {
        return InviteKind::Unsure;
    }
    InviteKind::No
}

/// 文にある日付と、すぐ後ろに時刻があるか。年が無ければ `near` に近い年とみなす
fn days_in(text: &str, near: NaiveDate) -> Vec<(NaiveDate, bool)> {
    static URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"https?://[!-~]+").expect("regex"));
    static DAY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:(\d{4})\s*[年/.-]\s*)?(\d{1,2})\s*([月/.-])\s*(\d{1,2})(?:\s*日)?")
            .expect("regex")
    });
    static TIME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\D{0,12}(?:\d{1,2}\s*[:時]|午[前後])").expect("regex"));
    let text: String = text.nfkc().collect();
    let text = URL.replace_all(&text, " ");
    let num = |m: Option<regex::Match>| m.and_then(|m| m.as_str().parse::<u32>().ok());
    DAY.captures_iter(&text)
        .filter_map(|c| {
            let all = c.get(0)?;
            let (before, after) = (&text[..all.start()], &text[all.end()..]);
            let year = num(c.get(1));
            // 電話番号・時刻・小数の一部は日付でない
            let joined = before.trim_end_matches(['/', '-', '.', ':']);
            if joined.ends_with(|c: char| c.is_ascii_digit())
                || after.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '/' | ':'))
                || (year.is_none() && !matches!(&c[3], "月" | "/"))
            {
                return None;
            }
            let (month, day) = (num(c.get(2))?, num(c.get(4))?);
            let on = |y: i32| NaiveDate::from_ymd_opt(y, month, day);
            let date = match year {
                Some(y) => on(y as i32)?,
                None => (-1..=1)
                    .filter_map(|n| on(near.year() + n))
                    .min_by_key(|d| (*d - near).num_days().abs())?,
            };
            Some((date, TIME.is_match(after)))
        })
        .collect()
}

/// メールの本文 (文字の本文が無ければ html からタグを除く)
pub(super) fn plain_body(html: &str, text: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?is)<style.*?</style>|<script.*?</script>|<[^>]*>|&nbsp;").expect("regex")
    });
    if text.trim().is_empty() {
        TAG.replace_all(html, " ").into_owned()
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(s: &str) -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339(&format!("{s}:00+09:00")).unwrap()
    }

    #[test]
    fn 案内を送ったかを時刻と書いてある日で見分ける() {
        use InviteKind::*;
        let kind = |at: &str, subject: &str, body: &str, url: bool| {
            let meeting = NaiveDate::from_ymd_opt(2027, 1, 8);
            let entered = time("2026-12-28T15:00");
            invite_kind(subject, body, url, time(at), entered, meeting)
        };
        const SUBJECT: &str = "お打ち合わせのご案内";
        for (at, subject, body, url, want) in [
            // ステージを移す直前・移した後に送った案内
            ("2026-12-28T14:55", SUBJECT, "", true, Sent),
            ("2026-12-28T12:00", "架空の件", "", true, Sent),
            (
                "2026-12-29T10:00",
                SUBJECT,
                "日時：１月８日（金）１４：００",
                true,
                Sent,
            ),
            // もっと前でも、いまの商談の日があれば数える (件名だけでもよい)
            ("2026-12-28T11:59", SUBJECT, "2027/01/08 14:00", true, Sent),
            ("2026-12-22T10:00", "1/8 のご案内", "", true, Sent),
            ("2026-12-26T10:00", SUBJECT, "", true, Unsure),
            // 前の日時の案内。移した後に送っていても外す
            (
                "2026-12-26T10:00",
                SUBJECT,
                "日時：1月6日（水）14:00〜",
                true,
                No,
            ),
            ("2026-12-28T14:55", SUBJECT, "2027-01-06 午後2時", true, No),
            ("2026-12-29T10:00", SUBJECT, "1/6 14:00", false, No),
            // 日時を変えた知らせ
            (
                "2026-12-29T10:00",
                SUBJECT,
                "1/6 14:00 を 1/8 15:00 に変更",
                true,
                Sent,
            ),
            (
                "2026-12-29T10:00",
                SUBJECT,
                "10:10/11:30 か 000-1/6-7",
                true,
                Sent,
            ),
            // 引用の見出し・休みのお知らせ・電話番号は、別の日時とみなさない
            (
                "2026-12-29T10:00",
                SUBJECT,
                "2026年12月25日(金) 10:00 架空 太郎:",
                true,
                Sent,
            ),
            (
                "2026-12-29T10:00",
                SUBJECT,
                "年末年始の休み 12/30〜1/5",
                true,
                Sent,
            ),
            (
                "2026-12-29T10:00",
                SUBJECT,
                "電話 000-1-7 10:00-18:00",
                true,
                Sent,
            ),
            // URL が無い: 言い切れない
            (
                "2026-12-28T14:55",
                SUBJECT,
                "お電話で伺います",
                false,
                Unsure,
            ),
            (
                "2026-12-28T14:55",
                "架空の件",
                "1/8 14時にお電話します",
                false,
                Unsure,
            ),
            (
                "2026-12-28T14:55",
                "お礼",
                "ありがとうございました",
                false,
                No,
            ),
        ] {
            assert_eq!(kind(at, subject, body, url), want, "{at} {subject} {body}");
        }
    }

    #[test]
    fn 商談の日が読めなければ別の日時とは言わない() {
        let at = time("2026-12-28T15:00");
        let got = invite_kind("ご案内", "1/6 14:00", true, at, at, None);
        assert_eq!(got, InviteKind::Sent);
    }

    #[test]
    fn 文字の本文が無ければhtmlのタグを除いて読む() {
        let got = plain_body(
            "<style>p{margin:1/2}</style><p>12月<b>22</b>日&nbsp;14:00</p>",
            " ",
        );
        let near = NaiveDate::from_ymd_opt(2026, 12, 20).unwrap();
        let want = NaiveDate::from_ymd_opt(2026, 12, 22).unwrap();
        assert_eq!(days_in(&got, near), [(want, true)]);
    }
}
