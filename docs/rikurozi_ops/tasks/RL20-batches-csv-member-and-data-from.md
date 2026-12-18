# RL20: 配布の回の書き出しに、配った相手とリストを足し、データの無い時期の回を外せるようにする

- ブランチ: `task/RL20-batches-csv-member-and-data-from`（`origin/main` から）
- 前提: RL19 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)
- 決定: なし。このタスクの中身はすべて設計役の案（オーナー未合意）。1 月のモック版で `batches.csv` をシートに貼れる形にするための直し

## 目的

2026-12-19 に、受け渡しの HubSpot と Zoom のファイル（期間 2026-09-01〜）を 1 つの DB に通し、RL19 のあとの `export-summary` で 9〜12 月の `batches.csv` を最後まで書き出せた。中身を見て、シートに貼る前に直したい所が 2 つあった。

1. **配った相手とリストが無い**: `batches.csv` の列は `batch_id,distributed_on,closes_on,…` だけで、誰に配った回か、どのリストの回かが分からない。設計 §1.1（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md)）の「メンバー: 配られたリストの回ごとの消化」「ユニット長: 回ごとの消化と、その後のアポ・商談の数」を出すには、人とリストの列が要る。`batch_id` は DB の中の番号なので、シートの側では引き直せない。
2. **データの無い時期の回が「架電 0」に見える**: 配布の回は取引担当の付け替えの履歴から作るので、受け渡しの期間より前（2023 年から）の回もできる。一方、架電（Zoom・HubSpot の通話）は受け渡しの期間の分しか無い。そのため、期間より前に配った回は、配ってから期間の始まりまでの架電が数えられず、`deals_called` が実際より少なく（多くは 0 に）なる。RL08 は最後の回の `closes_on` を NULL にするので、何年も前に配った回が毎月の書き出しに残り続け、`deals_total` の合計の大半を占める。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/summary_export.rs` | `batches.csv` に 2 列足す（下の 1）。引数 `data_from` で回を絞る（下の 2） |
| `src/rikurozi_ops/cli.rs` | `export-summary` に任意の引数 `--data-from YYYY-MM-DD`。`USAGE` の 1 行を直す |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl20;` |
| `src/rikurozi_ops/tests_rl20.rs` | 新規 |
| `src/rikurozi_ops/tests_rl14.rs`・`tests_rl17.rs` | `batches.csv` の見出しの期待値だけ（2 列足した形に） |
| `docs/rikurozi_ops/tasks/RL14-summary-export.md` | §2 の見出しと列の説明、CLI の行を書き足す（「（2026-12-19 RL20 で追加）」と添える） |
| `docs/rikurozi_ops/tasks/README.md` | 「1 月の流し方」の `export-summary` の行に `--data-from 2026-09-01` を足す |

## やること

### 1. 配った相手とリストの列

見出しを次にする（今の 9 列の後ろに 2 列）:

`batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key`

- `member_id`: その回の `ops_list_batch_deals.member_id` のうち NULL でない値が 1 種類だけならその値。0 種類・2 種類以上なら空（RL08 の自動の回は 1 人に配るので 1 種類になる。手で入れた回は空になりうる）。
- `list_key`: `ops_lists.list_key`（RL08 の回が付くリスト）。
- ほかの 9 列の値と、行の並び（`batch_id` の順）は変えない。

### 2. データの無い時期の回を外す（`--data-from`）

`export_summary(conn, month, as_of, out_dir, data_from: Option<&str>)` にする。

- `data_from` が `Some(D)` なら、`batches.csv` の行の決まり（RL14 §2・RL17）に加えて `distributed_on >= D` の回だけを書く。`None` なら今と同じ（外さない）。
- `D` は `YYYY-MM-DD` の形でなければエラー（終了コード 1）。`as_of` より後でもエラーにしない（行が 0 になるだけ）。
- `progress.csv`・`cs.csv`・`metrics.csv`・`calls_source.csv` には効かない。
- CLI: `export-summary [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR [--data-from YYYY-MM-DD]`。出力の `batches=N` は外したあとの行の数。
- 値は受け渡しの期間の始まり（`manifest.json` の `since`）を人が渡す。DB から自動で決めない（架空のサンプルは日付がばらばらで、自動で決めると既存のテストの回が外れる）。

外した回は消さない（DB は変えない）。点検（RL13）にも足さない。

## テスト（`tests_rl20.rs`）

架空のデータだけで書く（`株式会社サンプル物流` など）。DB は RL14 のテスト A と同じ並びで作る（`tests_rl14.rs` の組み立ての関数は private なので、並びを写す）。

1. `batches.csv` の見出しが上の 11 列。RL14 のテスト B の `batch_id` = 3 の行は、先頭の 9 列が今と同じで、`member_id`・`list_key` が `ops_list_batches`・`ops_list_batch_deals`・`ops_lists` から SQL で引いた値と同じ。
2. 取引の `member_id` が 2 人に分かれた回を `ops_list_batch_deals` に直接入れると、その行の `member_id` は空。`member_id` がすべて NULL の回も空。
3. `data_from` を `None` にすると、行が RL14 のテスト B と同じ（先頭の 9 列で比べる）。
4. `data_from` をサンプルの回の `distributed_on` のうち 2 番目に早い日にすると、それより前に配った回の行だけが無くなり、残りの行は 3 と同じ値。`progress.csv`・`cs.csv`・`metrics.csv`・`calls_source.csv` は 3 と同じ中身。
5. CLI で `--data-from 2027/01/01` を渡すと終了コード 1 で、何も書かない。`--data-from` を省くと 3 と同じ。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（`batches.csv` の見出しの期待値を 11 列に直す以外、既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で、`--data-from 2026-09-01` を付けて 9〜12 月を書き出し、外れる回の数と所要時間を確かめる（結果は報告の中だけに書く）。

## やらないこと

- 回の作り方（RL08）・締め日・消化と結果の数え方を変えない。
- 何年も前に配って締め日の無い回を、配った日ではなく「期間の始まりから数える」形に直すことはしない（`deals_total` が配った時点の取引のままなので、数え直すと意味が変わる。要るならオーナーに聞いてから別のタスクにする）。
- `list_key` に入る取り込みの名前を伏せることはしない（書き出しは手元にだけ置き、シートには数だけを貼る。設計 §5 の項目 5）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
