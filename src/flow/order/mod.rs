//! 受注・経理 (組 4) の部品。返った申込書を読む (4-1) と、1 次チェックの照合 (4-2)。
//!
//! - [`read_form`]: 書類の文字から決まった欄だけ読む (純粋関数)。読めない欄は空
//! - [`first_check`]: 読んだ値と取引の値を項目ごとに照合する (純粋関数)
//! - [`cloudsign`]: CloudSign の口 (読むだけ)。鍵が無ければ何もしない
//!
//! 下書きの画面への登録 (Drafter) は 2-0 ができてからなので、ここでは作らない。
//! 照合の結果を `FlowDraft` の `fields` / `sources` / `warnings` / `would_write` に並べるのは、その時の仕事。

pub mod cloudsign;
pub mod first_check;
pub mod read_form;

#[cfg(test)]
mod tests;
