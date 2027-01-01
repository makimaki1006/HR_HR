//! 朝の知らせの「止まっているもの」の欄 (2-14)。オーナーにだけ出す。
//!
//! 中身は [`crate::flow::watch`] が作る。ここでは知らせの 1 欄の形にするだけ。
//! - 止まっている・最後の実行が失敗 → 項目
//! - 無料の枠が切れて動いていない・その月の Actions の実行時間が線を超えた・本番の版が古い
//!   → 始まった日と、そのあとは週 1 回だけ
//! - 見られなかった → 「…は読めませんでした」の行
//! - 設定が無くて見張れていないもの → 何かを知らせる日だけ 1 行添える (毎日それだけで知らせない)
//! - 止めてあると分かっているもの・動いているもの → 出さない
use super::Read;
use crate::flow::watch::{WatchResponse, WatchState};
use crate::flow::watch_deploy;
use chrono::{DateTime, FixedOffset};
use std::collections::BTreeMap;

/// 知らせの欄の画面 (管理者の表)
pub(super) const PATH: &str = "/app/flow#watch";

/// Slack の書式・リンクを崩す字を、見た目の近い全角の字に置き換える (処理の名前に `_` などが入るため)
fn esc(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '*' => '＊',
            '_' => '＿',
            '~' => '～',
            '`' => '｀',
            '<' => '＜',
            '>' => '＞',
            '&' => '＆',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

fn when(s: &Option<String>) -> String {
    s.as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|t: DateTime<FixedOffset>| t.format("%m/%d %H:%M").to_string())
        .unwrap_or_else(|| "記録なし".into())
}

/// 見張りの結果を知らせの 1 欄にする
pub(super) fn read(w: &WatchResponse) -> Read {
    let mut items = Vec::new();
    let mut weekly = BTreeMap::new();
    let mut gaps = Vec::new();
    let mut not_configured = Vec::new();
    // 知らせが届かなかった宛先は、別の欄 (`Kind::Undelivered`) に書く。
    let rows = w.rows.iter();
    for r in rows.filter(|r| r.name != crate::flow::watch::NOTICE_RECIPIENTS) {
        let name = esc(&format!("{}「{}」", r.source, r.name));
        match r.state {
            WatchState::Stopped if r.source == watch_deploy::SOURCE => {
                weekly.insert(
                    format!("deploy:{}", r.name),
                    format!("• {name}: {}", esc(&r.note)),
                );
            }
            WatchState::Stopped => items.push(format!(
                "• {name}: 止まっています。最後に動いたのは {}（{} 日前）。{}",
                when(&r.last_at),
                r.stopped_days.unwrap_or(0),
                esc(&r.note)
            )),
            // 何が起きたかを説明に全部書いてある (届いたか分からない日もあるので「失敗しました」と言わない)
            WatchState::Failed if r.name == crate::flow::watch::MAEKAKU_MORNING => {
                items.push(format!("• {name}: {}", esc(&r.note)))
            }
            WatchState::Failed => items.push(format!(
                "• {name}: 最後の実行（{}）が失敗しました。{}",
                when(&r.last_at),
                esc(&r.note)
            )),
            WatchState::QuotaOut => {
                weekly.insert(
                    format!("quota:{}", r.name),
                    match r.stopped_days {
                        Some(d) => format!(
                            "• {name}: 無料の枠が切れて動いていません。最後に動いたのは {}（{d} 日前）",
                            when(&r.last_at)
                        ),
                        None => format!("• {name}: 無料の枠が切れて動いていません"),
                    },
                );
            }
            WatchState::Unseen => gaps.push(format!("{name}（{}）", esc(&r.note))),
            WatchState::NotConfigured => not_configured.push(name),
            WatchState::Ok | WatchState::ExpectedOff => {}
        }
    }
    if let Some(m) = &w.actions_minutes {
        if m.minutes > m.alert_at {
            // 枠が切れる月は必ず超えるので、毎日は並べない。鍵に月を入れ、次の月に超えたら初めてとする
            weekly.insert(
                format!("minutes:{}", m.month),
                format!(
                    "• GitHub Actions の {} の実行時間が {} 分{}で、{} 分を超えました",
                    m.month,
                    m.minutes,
                    if m.partial {
                        "以上（途中まで）"
                    } else {
                        ""
                    },
                    m.alert_at
                ),
            );
        } else if m.partial {
            gaps.push(format!(
                "GitHub Actions の {} の実行時間（途中まで数えて {} 分）",
                m.month, m.minutes
            ));
        }
    }
    let mut rest = Vec::new();
    if !gaps.is_empty() {
        // 見られなかったものだけの日も欄を出す (止まっていないとは言い切れない)
        rest.push("見られなかったものは、止まっていないとは言い切れません。".into());
    }
    if (!items.is_empty() || !gaps.is_empty()) && !not_configured.is_empty() {
        rest.push(format!(
            "設定が無くて見張れていないもの: {}",
            not_configured.join("、")
        ));
    }
    Read::Daily {
        about: format!("{} 時点", when(&Some(w.checked_at.clone()))),
        items,
        gaps,
        notes: Vec::new(),
        rest,
        uncertain: false,
        path: PATH.into(),
        weekly,
    }
}

#[cfg(test)]
mod tests {
    use super::esc;

    #[test]
    fn slack_の書式を崩す字を置き換える() {
        assert_eq!(esc("talk_review.known_ids"), "talk＿review.known＿ids");
        assert_eq!(esc("<a|b>*x*`y`&"), "＜a|b＞＊x＊｀y｀＆");
    }
}
