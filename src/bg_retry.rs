//! 裏の処理 (worker) が動き始める前の読み取りを、一時的な失敗で諦めずにやり直す。
//!
//! 以前は起動直後に Turso などとの通信が 1 回失敗しただけで worker が終わり、次の再起動まで
//! 動かなかった (2026-12-23 のトークの振り返り)。ここでは失敗するたびに間を延ばしてやり直す
//! (30 秒 → 1 分 → 2 分 → … 最長 10 分)。回数の上限は置かず、直るまで 10 分おきに試し続ける。
//! 5 回続けて失敗したら error のログで「止まっている」ことを出す (設定の誤りなどで直らないとき)。
//!
//! やり直しは呼び出し元の同じタスクの中で待つだけなので、worker が二重に動き出すことはない。

use std::fmt::Display;
use std::future::Future;
use std::time::Duration;

/// 最初の待ち
const FIRST: Duration = Duration::from_secs(30);
/// 待ちの上限
const MAX: Duration = Duration::from_secs(600);
/// この回数続けて失敗したら error で知らせる (30 秒 + 1 + 2 + 4 + 8 分 ≒ 15 分)
const ALERT_AFTER: u32 = 5;

/// `n` 回目 (1 から) の失敗のあとに待つ時間
fn wait_after(n: u32) -> Duration {
    let shift = n.saturating_sub(1).min(16);
    FIRST.saturating_mul(1u32 << shift).min(MAX)
}

/// `f` が成功するまでやり直して、その値を返す。`name` はログに出す処理の名前 (固定の文字列)
pub async fn until_ok<T, E, F, Fut>(name: &'static str, mut f: F) -> T
where
    E: Display,
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let mut failures: u32 = 0;
    loop {
        match f().await {
            Ok(v) => {
                if failures > 0 {
                    tracing::info!(
                        task = name,
                        failures,
                        "起動時の読み取りができたので動き始めます"
                    );
                }
                return v;
            }
            Err(e) => {
                failures += 1;
                let wait = wait_after(failures);
                if failures >= ALERT_AFTER {
                    tracing::error!(
                        task = name,
                        failures,
                        wait_secs = wait.as_secs(),
                        error = %e,
                        "起動時の読み取りが続けて失敗し、動いていません (やり直し続けます。設定・接続を確かめてください)"
                    );
                } else {
                    tracing::warn!(
                        task = name,
                        failures,
                        wait_secs = wait.as_secs(),
                        error = %e,
                        "起動時の読み取りに失敗。間を空けてやり直します"
                    );
                }
                tokio::time::sleep(wait).await;
            }
        }
    }
}
