//! 練習の枠。【練習】の取引 1 件で、送信・会議の発行・担当替えなどの自動の実行を見せるための囲い。
//!
//! 外へ何かをする処理は、必ず [`gate::Gate::run`] を通る。次の 6 つが全部そろったときだけ通し、
//! 1 つでも空・不正・読めないなら何もしない。
//!
//! 1. 全体のスイッチ `FLOW_PRACTICE=1`
//! 2. 止めるボタンが押されていない
//! 3. 取引の番号が練習の一覧にあり、**今 HubSpot から読んだ取引名に【練習】が入っている**
//! 4. 送り先 (宛先・CC・カレンダーのゲストの全部) が `FLOW_PRACTICE_ADDRESSES`、会議の持ち主と送り主が
//!    `FLOW_PRACTICE_HOSTS` と 1 文字も違わない
//! 5. 替える先の担当が `FLOW_PRACTICE_OWNERS` の人
//! 6. 動作の文に、借りた録画の元の顧客の言葉が 1 つも無く、元の取引でもない
//!
//! - [`config`]: 環境変数。既定は全部切
//! - [`store`]: 練習の一覧・止めるボタン・実行の記録 (監査 Turso)
//! - [`gate`]: 門と、通った印 [`gate::Pass`] (門だけが作れる)
//! - [`create`]: 納品管理・計上・次の契約の取引を新しく作る前の用意 (読むだけ)
//! - [`exclude`]: 練習の取引を、アポ数・成績・KPI・朝の知らせの数から外す
//! - [`crm`]: CRM の画面・下書きの書き込みを、HubSpot へ送らず枠の記録に回す所
//! - [`handover`]: アポの引き渡し (担当替え → Zoom の会議 → FS のカレンダー → 案内のメール) を続けて動かす所
//! - [`first_mtg`]: 初回 MTG の後半 (枠の中の担当 → Zoom の会議 → CS のカレンダー → 案内のメール) を続けて動かす所
//! - [`steps`]: 上の 2 つが使う、段の共通の仕組み
//! - [`calendar`]: FS 本人のカレンダーの許可
//! - [`cycle`]: 枠の中のステージと値から作る、練習の取引だけの「やること」(読むだけ)
//! - [`hrhacker`]: HRハッカーの練習の店舗に入れる CSV (1 行・非公開)。原稿に OK が出たら作る
//! - [`out`]: 外へ出す所。`Pass` が無いと呼べない。**外へ出す処理はこのファイルにだけ足す** (試験で見張る)
//! - [`mail`]: 決まった文をメールで 1 通だけ送る口 (用件ごとに 1 通)
//! - [`letters`]: 自動で送る 5 本の文
//! - [`auto`]: 決まった時が来た文を送る周回 (`FLOW_PRACTICE_MAIL=auto`)
//! - [`recording`]: 過去の録画を借りる (置き換え・人の OK・外へ出す直前の止め) と、商談メモ・議事の作成
//! - [`words`]: 元の顧客の言葉を見つけて置き換える
//! - [`routes`]・[`recording_routes`]: オーナーだけの画面の API
//!
//! HubSpot のワークフローは動かさない。知らせの出るステージへは HubSpot では移さず、枠の中だけで「移した」とみなす。
//!
//! 二重に動かさない仕組みは [`super::actions`] を使う。「分からない」は自動でやり直さず、管理者が結果を入れる。

pub mod auto;
pub mod calendar;
pub mod config;
pub mod create;
pub mod crm;
pub mod cycle;
pub mod exclude;
pub mod first_mtg;
pub mod gate;
pub mod handover;
pub mod hrhacker;
pub mod letters;
pub mod mail;
mod out;
pub mod recording;
pub mod recording_routes;
pub mod routes;
mod steps;
pub mod store;
pub mod words;

#[cfg(test)]
mod auto_tests;
#[cfg(test)]
mod first_mtg_tests;
#[cfg(test)]
mod handover_tests;
#[cfg(test)]
mod recording_tests;
#[cfg(test)]
mod tests;

use crate::audit::AuditDb;
use config::PracticeEnv;

/// 取引名に入っていなければならない印
pub const MARK: &str = "【練習】";

/// この中に練習の取引があるか。スイッチが切なら、何も読まずに `false` (今までの動きのまま)
pub async fn any_listed(
    env: &PracticeEnv,
    audit: &AuditDb,
    deal_ids: &[&str],
) -> Result<bool, String> {
    if !env.on {
        return Ok(false);
    }
    let s = store::load(audit).await?;
    Ok(s.deals.iter().any(|d| deal_ids.contains(&d.id.as_str())))
}

/// 練習の取引の会議・投稿は、練習の門のほかから出さない。「やること」のボタンが送る前に呼ぶ
pub async fn refuse_other_ways(
    env: &PracticeEnv,
    audit: &AuditDb,
    deal_ids: &[&str],
) -> Result<(), &'static str> {
    match any_listed(env, audit, deal_ids).await {
        Ok(false) => Ok(()),
        Ok(true) => Err("練習の取引なので、ここからは動かせません。何も変わっていません"),
        Err(_) => Err("練習の一覧を読めないため、止めました。何も変わっていません"),
    }
}
