# RL30: 配った回の表に、範囲と今月の予実と合わない理由を注記する

- ブランチ: `task/RL30-batches-mismatch-note`（`origin/main` から）
- 前提: RL25・RL26・RL29 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)
- 決定（2026-12-19 オーナー。[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 29）: 配った回の表（`batches.csv`。2026-09-01 から見る日までに配った全部の回で、回のアポは今月の予実と合わない）は、この見せ方でよい。合わない理由を注記する。
- 設計役の案（オーナー未合意）: 注記の文、置き場所を `metrics.csv` の配った回の行にすること（表の横の注記はまとめのファイルの `note` に出す。[RL32](RL32-views-overview.md)）。シートの `説明` のタブの例は設計役が [`sheet-howto.md`](../sheet-howto.md) に足した

## 目的

12 月の見本で、`batches.csv` は今月配った回だけでなく 9/1 からの回が並び（[RL17](RL17-jan-run-fixes.md) の絞り方では、今月に数が動きうる回を全部出す。回の結果を見る日数が長いので、12 月は 9/1 からの全部の回になった）、「回のアポ」の合計が今月の予実のアポ（`progress.csv`）と合わなかった。数え方の誤りではない（回の結果は配った日から数え、予実は今月アポのステージに入った日で数える）。シートを見る人がそれを読めるよう、数え方の説明（`metrics.csv`）に範囲と理由を書く。数え方と `batches.csv` の行・列は変えない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/summary_export.rs` | `EXTRA_METRIC_ROWS` の 4 行の `note` の文 |
| `src/rikurozi_ops/tests_rl29.rs` | 定数 `DEALS_TOTAL_NOTE` の文だけ（下の文に合わせる） |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl30;` |
| `src/rikurozi_ops/tests_rl30.rs` | 新規 |

## やること

`EXTRA_METRIC_ROWS` の次の 4 行の `note` を下の文に置き換える（[RL25](RL25-meeting-levels-and-notes.md) の表も同じ文に直してある）。

| metric | note |
|---|---|
| `batches.deals_total` | batches.csv の行は list_batch.export_from（既定 2026-09-01）から見る日までに配った回のうち、今月に数が動きうる回（配った日が今月 1 日の list_batch.outcome_days 日前以後か、締め日が無いか今月 1 日より後の回）。締め日を過ぎた回も入る（今月配った回だけではない）。この列は回で配った時点の取引の数で、後から増えた取引は入れない。batches.csv |
| `batches.appointments` | 回の取引のうち、配った日から list_batch.outcome_days 日以内にアポのステージに入った取引の数（ステージの記録から数え、架電の記録は使わない）。同じ取引を後の回でも配ったときは、アポの日以前で最も新しい回に付く。progress.csv のアポの数（今月アポのステージに入った取引）とは合わない。理由は 3 つ: 配った日から数えるので前の月に入ったアポも入る・回で配っていない取引のアポは入らない・list_batch.export_from より前に配った回のアポは入らない。batches.csv |
| `batches.meetings_held` | 同じく商談をした取引の数（付く回の決め方も同じ）。同じ理由で progress.csv の商談の数とは合わない。batches.csv |
| `batches.won` | 同じく成約した取引の数（付く回の決め方も同じ）。同じ理由で progress.csv の成約の数とは合わない。batches.csv |

- 文に `,` を含めない（今の行と同じく `csv_field` を通す。`、` と `:` は使ってよい）。
- 文は月・設定の値によって変えない（`2026-09-01` は既定の値として書く。設定を変えた DB でも同じ文）。設定 `list_batch.export_from` が空の DB では回を外さないので、文の「list_batch.export_from（既定 2026-09-01）から」と「list_batch.export_from より前に配った回のアポは入らない」は当たらない。1 月は既定の値で使うので文を変えない（設計役の割り切り。空の DB で使うようになったら文を直す）。
- 行の数（見出し + 20）・並び・`label`・`source`・`fallback_source`・ほかの行の文は変えない。`batches.csv` の行・列・数え方も変えない。
- `summary_export.rs` の `EXTRA_METRIC_ROWS` の上の説明（`note` の文は設計役の案…）に「配った回の 4 行は RL30 で範囲と合わない理由を足した（`docs/rikurozi_ops/tasks/RL30-batches-mismatch-note.md`）」を 1 行足す。

## テスト（`tests_rl30.rs`）

架空のデータだけで書く。`tests_rl29.rs` と同じ形で DB を作り、`export-summary` を流す（月は `2027-01`）。

1. `metrics.csv` の上の 4 行の `note` が、上の表の文と同じ（文字列で全部比べる）。
2. `metrics.csv` が 21 行（見出し + 20）のままで、ほかの行の `note` は変わらない（`batches.deals_called`・`batches_old.deals_called`・`meetings_held.unknown_level` の 3 行を比べれば足りる）。
3. `batches.csv` の見出しが `batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key` のまま。
4. `metrics.csv` のどの行も、CSV として読むと 5 列（文に `,` が入っていない）。

既存のテストの期待値で変えてよいのは、`tests_rl29.rs` の `DEALS_TOTAL_NOTE` の文だけ（テストの形は変えない）。`tests_rl18.rs`・`tests_rl25.rs` は注記の文を確かめていないので変わらないはず。変わるならコードを疑い、変えずに設計役に聞く。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（期待値を変えてよいのは上の 1 か所だけ）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で 12 月を書き出し、前の通しの書き出しと比べて `metrics.csv` の上の 4 行の `note` だけが変わり、ほかのファイルはバイト単位で同じことを確かめる（結果は報告の中だけに書く）。

## やらないこと

- `batches.csv` を今月配った回だけにすること・回の結果を今月の分だけにすること（決定は「この見せ方でよい」）。
- `batches.csv` に注記の列を足すこと（列を変えると貼るシートの形が変わる）。
- `progress.csv` の数え方を変えること。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
