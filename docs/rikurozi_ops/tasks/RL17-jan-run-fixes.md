# RL17: 本物のデータで通したときに止まった所の直し

- ブランチ: `task/RL17-jan-run-fixes`（`origin/main` から）
- 前提: RL01〜RL06・RL06a・RL08〜RL14・RL16 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0013`
- 決まり: [`README.md`](README.md)

## 目的

2026-12-19 に、受け渡しの HubSpot のファイル（期間 2026-09-01〜）を README の「1 月の流し方」で 1 つの DB に通した。架空のサンプルでは出なかった止まり方が 3 つあった。どれも数え方は変えずに直す。

1. **`detect-batches` が止まる**: 取引の項目の値が NULL の行（受け渡しのファイルで項目が `null` のもの。取り込みはそのまま行にする）があると、`batches.rs` の `property()` が `Invalid column type Null` で失敗し、配布の回が 1 つも作られない。
2. **`export-summary` が終わらない**: `batches.csv` は `distributed_on <= as_of` の回を **全部**（月で絞らない。RL14 の決まり）書き、回ごとに `ops_v_batch_outcomes` を `WHERE batch_id = ?` で読む。このビューは全部の通話・出来事を回に結び付けてから絞るので、1 回あたりの読みが重い（`EXPLAIN QUERY PLAN` で見ると、CTE `first_calls` が `batch_id` の条件を受けずに全部の回 × 全部の通話で先に作られる）。本物のデータでは回の数が多く（取引担当の付け替えの履歴は 2023 年からある）、1 か月分の書き出しが数時間かかる見込みになった。
3. **`query` のエラーの文が分かりにくい**: RL16 で `ops_v_member_daily_metrics` が設定 `funnel.fs_exclude_contract_prefix` を読むようになったが、`readonly::check_settings` は `funnel.rule_version` しか確かめない。その行が無い DB で `query` すると、理由ではなく SQL の誤りのような文が出る（PR #613 のレビュー）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0013_batch_outcomes_view.sql` | 新規。`ops_v_batch_outcomes` を同じ結果で作り直す |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/batches.rs` | `property()` が NULL を「値が無い」として読む |
| `src/rikurozi_ops/summary_export.rs` | `read_batches` の絞り込みと、結果の数の読み方 |
| `src/rikurozi_ops/readonly.rs` | `check_settings` に設定を 1 つ足す |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl17;` |
| `src/rikurozi_ops/tests_rl17.rs` | 新規 |
| `docs/rikurozi_ops/tasks/RL14-summary-export.md` | `batches.csv` の行の決まりを下の 2 のとおりに直す |

## やること

### 1. `batches.rs` の `property()`

`row.get::<_, Option<String>>(0)` で読み、`.optional()` の結果を平らにする（行が無い・値が NULL のどちらも `None`）。空文字は今までどおり値として返す（呼ぶ側の判定は変えない）。ほかの `query_row(...).optional()` で、NULL になりうる列を `String` で読んでいる所があれば同じに直す（`grep -n "optional()" src/rikurozi_ops/batches.rs` で見る）。

### 2. `summary_export.rs` の `batches.csv`

- 行: `ops_list_batches` のうち `distributed_on <= as_of` **かつ** `distributed_on >= （month の 1 日） − list_batch.outcome_days 日` の回。`list_batch.outcome_days` は RL02 の設定（回の結果を見る日数。今の値は [仮]）をそのまま読む。これより前に配った回は、結果を見る期間が月の前に終わっていて、その月の書き出しでは数が変わらないため。設定の行が無い・形が違うときは、RL02 のビューと同じくエラーで何も書かない。新しい設定・マイグレーションは足さない。
- 結果の数（`appointments`・`meetings_held`・`won`）: 読み方は今のまま（回ごとに `WHERE batch_id = ?`）でよいが、下の 2b でビューを速くする。
- `deals_*`（`consumption::list_consumption`）は今のまま回ごとに読む（1 回あたり軽い）。
- `RL14-summary-export.md` の 2 の「行」の箇条を上のとおりに直し、「（2026-12-19 RL17 で絞った。本物のデータで回が多く書き出しが終わらなかったため）」と添える。

### 2b. `ops_v_batch_outcomes` の作り直し（`0013`）

`DROP VIEW ops_v_batch_outcomes;` のあと、`0002_fs_progress.sql` の定義を写し、**結果（列・行・値）を変えずに** `WHERE batch_id = ?` が回の中だけを読むように作り直す。方法は実装役に任せる。例: `first_calls` を CTE で全部の回に先に作らず、最後の `SELECT` の中の相関サブクエリ（その回・その取引の `MIN(day)`）にする。`attributed` も同じ。必要なら索引を足す（例: `ops_list_batch_deals (deal_id, batch_id)`。設計役が手元で足しただけでは速くならなかったので、索引だけで済ませない）。`settings_guard` は今と同じに残す。ファイルの先頭のコメントに「既存のマイグレーションは書き換えず、ビューだけ作り直す」と書く。

### 3. `readonly::check_settings`

`funnel.rule_version` に加えて、key `funnel.fs_exclude_contract_prefix` の行があることを確かめる（値は空でもよい。空なら外さない、が RL16 の決まり）。無ければ「設定 funnel.fs_exclude_contract_prefix がありません（migrate をしてください）」で止める。

## テスト（`tests_rl17.rs`）

架空のデータだけで書く（`株式会社サンプル物流` など）。

1. `ops_deal_properties` に `hs_object_source` = NULL・`hs_object_source_detail_1` = NULL の取引がある DB で `detect_batches` が成功し、その取引は出どころ無しとして扱われる（RL08 の「出どころが無い」と同じ回になる）。
2. 1 と同じ DB で、NULL を消した DB と `detect_batches` の結果（回の数と中身）が同じ。
3. `list_batch.outcome_days` = `120`、`month` = `2027-02` のとき、`distributed_on` = `2026-10-03`（2027-02-01 の 121 日前）の回は `batches.csv` に出ず、`2026-10-04`（120 日前）の回は出る。
4. `list_batch.outcome_days` を `30` にすると `2027-01-01` の回は出ず、`2027-01-02` の回は出る。行を消すとエラーで何も書かない。
5. RL02・RL02a・RL08・RL14 の既存のテストの、`ops_v_batch_outcomes` を読む期待値がすべて今と同じ（ビューを作り直す前後で、サンプルの DB の `SELECT * FROM ops_v_batch_outcomes ORDER BY batch_id, deal_id` が一致することも足す）。
6. RL14 のテスト B の期待値（`batch_id` = 3 の行など）が、今の書き出しと同じ値のまま。
7. `funnel.fs_exclude_contract_prefix` の行を消した DB で `cli query` が「設定 funnel.fs_exclude_contract_prefix がありません」を含む文で失敗する。行がある（値が空）ときは通る。

## 受け入れ条件

- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --lib` に新しい警告が無い。
- 手元で本物のデータの DB を持つ人（設計役）が、`ops_v_batch_outcomes` を `WHERE batch_id = ?` で読んだとき 1 回 1 秒以下、`export-summary` 1 か月分が 10 分以内になることを確かめる（実装役は架空のデータで、回を数千作った DB で同じ形の時間を測って PR に書く）。
- PR の説明に、手元で本物のデータを流したときの所要時間の前後を書くなら **件数・時間だけ**（社名・人名・取引名は書かない）。

## やらないこと

- 数え方（アポ・商談・成約・消化）を変えない。
- `ops_v_batch_outcomes` の数え方を変えない（作り直すのは読み方だけ）。
- 取り込み（`ingest`）の速さには触らない（本物のデータで時間はかかったが、止まってはいない）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
