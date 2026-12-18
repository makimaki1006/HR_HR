# RL08: 配布の回を取引担当の付け替えの履歴から作る

- ブランチ: `task/RL08-list-batches`
- 前提: RL03 がマージ済み（取引の項目 `hs_object_source`・`hs_object_source_detail_1` と担当の履歴を取り込める）。RL04〜RL07 とは独立
- 外部サービス: **触らない**
- マイグレーション番号: `0008`（RL04〜RL07 より先にマージしてもこの番号のまま。RL01 の `migrate` は未適用の小さい番号も後から当てる）
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.3・§6.7

## 目的

HubSpot に「リストを配った」記録は無い。2026-12-17 のオーナー決定（設計 §6.7 の案 1）により、取引担当 `hubspot_owner_id` を **同じ業務日に同じ人へまとめて付け替えた取引の集まりを 1 回の配布** とみなし、`ops_list_batches` と `ops_list_batch_deals` を作る。
RL02 のリストの消化・回の結果は、この回を使って数える。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0008_list_batch_detection.sql` | 新規。`ops_settings` の初期の行だけ（表は増やさない） |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/batches.rs` | 新規。回を作る |
| `src/rikurozi_ops/fixtures/ingest/rl08.jsonl` | 新規。架空 |
| `src/rikurozi_ops/mod.rs` | `pub mod batches;` と `#[cfg(test)] mod tests_rl08;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `detect-batches` を足す |
| `src/rikurozi_ops/tests_rl08.rs` | 新規 |

## やること

### 1. 設定（`0008_list_batch_detection.sql`、`INSERT OR IGNORE`）

| key | value | note |
|---|---|---|
| `list_batch.min_deals` | `10` | [仮] 同じ日・同じ人・同じリストの付け替えがこの件数以上なら配布の回とみなす。実データを見て決め直す |
| `list_batch.pipelines` | `default,753186575` | [仮] 配布の対象にするパイプライン（`,` 区切り）。需要待ちのパイプラインの ID は本番の設定で足す（公開のリポジトリに書かない） |

### 2. 回を作る（`batches.rs`）

`pub fn detect_batches(conn: &mut Connection) -> anyhow::Result<DetectSummary>`（`created`: 新しく作った回の数、`skipped_groups`: 件数が足りずに回にしなかったまとまりの数）

1. **付け替えを拾う**: 取引ごとに `ops_deal_roles`（role `owner`）を `valid_from_at` の順に見る。業務日（`time::jst_date(valid_from_at)`）ごとに **その日の最後の行** を取り、次をすべて満たすものを「その日の付け替え」とする。
   - その行の `member_id` がある（対応表に無い人・空にした行は数えない）。
   - その日より前の最後の行が無い、または前の行と `member_id`・`external_owner_id` の組が違う。
2. **リストを決める**（付け替えの時刻の時点で）:
   - パイプライン: その時刻以前で最新の `ops_deal_stage_history` の `pipeline`。無ければ `ops_deals.pipeline`。`list_batch.pipelines` に無ければ、この付け替えは回に入れない。
   - 取り込み名: `ops_deal_properties` の `hs_object_source` が `IMPORT` で `hs_object_source_detail_1` に値があれば、末尾の分割の印（`(数字-数字)` と、その前の空白の並び。空白は 0 個でも 2 個以上でもよい）を外したもの。リストの出どころは (`hubspot_import`, 取り込み名)。
   - 取り込み名が無ければ (`hubspot_pipeline`, パイプライン)。
   - リストは次の順で決める。(a) その出どころが `ops_list_sources` にあれば、その行の `list_id`。(b) 無ければ、`list_key` が `{source}:{key}` のリストが `ops_lists` にあればその `list_id`。(c) どちらも無ければ「まだ無いリスト `{source}:{key}`」。
   - (b)・(c) のリストに回を作るときだけ、出どころの行を作る（(c) はリストの行も。`list_key` は `{source}:{key}`、`name` は key、`segment` は NULL）。件数が足りないまとまりのためには作らない。
3. **まとめる**: (業務日, member_id, **リスト**) でまとめ、取引の数が `list_batch.min_deals` 以上なら 1 回にする。リストは 2 で決めたもの（(a)・(b) は `list_id`、(c) は `{source}:{key}`）。出どころではまとめない。1 つのリストに出どころが 2 つ以上あっても（取り込みを分けた名前を 1 つのリストにまとめる運用など）、同じ日・同じ人へ付け替えた取引は 1 つのまとまりになる（設計 §6.7「業務日 × 人 × リスト」）。
   - `batch_key` は `owner:{業務日}:{member_id}`、`distributed_on` は業務日、`closes_on` は下の 4。
   - `ops_list_batch_deals` に取引を入れる（`member_id` は付け替えた先の人）。
   - 同じ (list_id, batch_key) が既にあれば、その回も中身も変えない（何度流しても同じ）。
   - 足りないまとまりは回にせず、`skipped_groups` に数える（数えるのはリスト単位のまとまり）。
4. **締め日**: 自動で作った回（`batch_key` が `owner:` で始まる）を、リスト × 人ごとに `distributed_on` の順に並べ、次の回の `distributed_on` を前の回の `closes_on` にする（最後の回は NULL）。毎回計算し直し、値が変わる行だけ書く。手で入れた回（`owner:` で始まらない）は変えない。
- 全部を 1 トランザクションで行う。`list_batch.min_deals` が 1 以上の整数でない・`list_batch.pipelines` が無い・空（空白とカンマだけを含む）ときはエラーで何も変えない。

### 3. CLI

- `detect-batches [--db PATH]`: ほかの書き込むサブコマンドと同じく、開いたあと `migrate` を当ててから流す。出力は `created=N skipped_groups=N`。

## サンプル `fixtures/ingest/rl08.jsonl`（架空。RL03 の形）

RL01 の `load_sample` の上に、RL03 の `ingest_file` で流す前提。取引 22 件（`r8-d-01`〜`r8-d-22`）と、それぞれの deal_history。updated はすべて `2027-03-20T00:00:00Z`、created は `2027-01-25T00:00:00Z`。

| 取引 | 今の pipeline / stage | properties | stages | `hubspot_owner_id` の履歴 |
|---|---|---|---|---|
| `r8-d-01`〜`10` | default / appointmentscheduled | `hs_object_source` `IMPORT`、`hs_object_source_detail_1` `架空取り込み_2027-02 (1-10)` | (default, appointmentscheduled, 2027-01-25T00:00:00Z) | (hs-owner-003, 2027-02-01T01:00:00Z)、(hs-owner-002, 2027-03-01T01:00:00Z)、(hs-owner-003, 2027-03-15T01:00:00Z) |
| `r8-d-11`・`12` | default / appointmentscheduled | `hs_object_source` `IMPORT`、`hs_object_source_detail_1` `架空取り込み_2027-02 (11-20)` | 同じ | (hs-owner-001, 2027-02-01T01:00:00Z) |
| `r8-d-13`〜`22` | 753186575 / sample-stage-bpo-1 | `hs_object_source` `CRM_UI` | (753186575, sample-stage-bpo-1, 2027-01-25T00:00:00Z) | (hs-owner-004, 2027-02-02T02:00:00Z) |

## テスト（`tests_rl08.rs`。一時ディレクトリの DB に `migrate` → `load_sample` → `ingest_file(rl08.jsonl)` → `detect_batches`）

**回**（RL01 のサンプルの回 2 つに加えて）
- 戻り値: created 4・skipped_groups 2。足りないまとまりは (1) `r8-d-11`・`12` の m-001（2027-02-01、取り込みのリスト、2 件）と、(2) RL01 のサンプルの取引 4・5（ステージの履歴が無いので `ops_deals.pipeline` の `default`。最初の担当 m-003 が 2027-01-04 に入った行。2027-01-04、`hubspot_pipeline:default`、2 件）。最初の担当も付け替えに数える（設計 §6.7。担当を入れたままインポートするのも配布なので、作成と同時の行も数える）。RL01 の取引 1・2（`21724969`）・3（`21596025`）は `list_batch.pipelines` に無いので数えない。
- 新しいリスト 1 つ: `list_key` `hubspot_import:架空取り込み_2027-02`（分割の印を外したので `(1-10)` と `(11-20)` は同じリスト）。出どころ (`hubspot_import`, `架空取り込み_2027-02`)。
- 回（`(リスト, batch_key, distributed_on, closes_on, 取引の数)`）:
  - (取り込みのリスト, `owner:2027-02-01:m-003`, `2027-02-01`, `2027-03-15`, 10)
  - (取り込みのリスト, `owner:2027-03-01:m-002`, `2027-03-01`, NULL, 10)
  - (取り込みのリスト, `owner:2027-03-15:m-003`, `2027-03-15`, NULL, 10)
  - (RL01 のリスト 2（`hubspot_pipeline:753186575`）, `owner:2027-02-02:m-004`, `2027-02-02`, NULL, 10)
- 1 つ目の回の `ops_list_batch_deals` は `r8-d-01`〜`10`、`member_id` はすべて m-003。
- RL01 の回 2 つ（`2027-01`）は変わらない。

**冪等・設定**
- もう一度呼ぶと created 0・skipped_groups 2。回・回の取引の行数が変わらない。
- `list_batch.min_deals` を `2` にして呼ぶと created 2・skipped_groups 0: (取り込みのリスト, `owner:2027-02-01:m-001`, 2 件) と、新しく作るリスト `hubspot_pipeline:default`（出どころ (`hubspot_pipeline`, `default`)）の (`owner:2027-01-04:m-003`, `2027-01-04`, closes_on NULL, 取引 4・5)。RL01 の手で入れた回（リスト 1、`2027-01`）は変わらない。
- `list_batch.pipelines` を `default` だけにした新しい DB では created 3・skipped_groups 2（`753186575` の回を作らない。足りないまとまりは上の 2 つ）。
- `list_batch.min_deals` を `0`・`abc` にするとエラーで、回が増えない。

**付け替えの拾い方**（単体。必要な行をテストで直接入れる）
- 同じ日に m-003 → m-002 と替わった取引は、その日 m-002 への付け替えとして 1 回だけ数える。
- 前の日と同じ人への行（担当が変わらない）は数えない。
- 対応表に無い人（`member_id` NULL、`external_owner_id` だけ）への付け替えは数えない。
- 分割の印の外し方: `架空 (1-10)` → `架空`、`架空(1-10)` → `架空`、`架空  (1-10)`（空白 2 つ）→ `架空`、`架空 (a-b)` → そのまま、`架空 (10)` → そのまま。
- 出どころが 2 つあるリスト: リスト `L-two` に出どころ (`hubspot_import`, `架空_A`) と (`hubspot_import`, `架空_B`) を付け、同じ業務日に m-003 へ付け替えた取引 10 件（取り込み名 `架空_A (1-5)` が 5 件、`架空_B (1-5)` が 5 件、パイプライン `default`）を入れて、`list_batch.min_deals` 10 で流すと created 1・skipped_groups 0。`L-two` の回 `owner:{その日}:m-003` に 10 件。新しいリストは作らない。
- 出どころが無く `list_key` が同じリストがあるとき: リスト `hubspot_pipeline:default` を出どころ無しで入れておくと、そのリストに回を作り、出どころ (`hubspot_pipeline`, `default`) の行を足す（新しいリストは作らない）。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. 次を流して、最後の 2 つの出力が `created=4 skipped_groups=2` と `created=0 skipped_groups=2`。
   ```sh
   rm -f data/rikurozi_ops/rl08.db
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl08.db
   cargo run -q --bin rikurozi_ops -- --now 2027-03-20T03:00:00Z ingest --db data/rikurozi_ops/rl08.db --file src/rikurozi_ops/fixtures/ingest/rl08.jsonl
   cargo run -q --bin rikurozi_ops -- detect-batches --db data/rikurozi_ops/rl08.db
   cargo run -q --bin rikurozi_ops -- detect-batches --db data/rikurozi_ops/rl08.db
   ```
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- `list_batch.min_deals`・`list_batch.pipelines` の値を業務に合わせて決め直すこと（[仮]。実データを見てオーナーと決める）。
- 配った人（付け替えた操作者）を記録すること（HubSpot の変更履歴の「誰が変えたか」は取り込んでいない）。
- 担当を空にする付け替え（BPO の再配布で取引をいったん「担当なし」に戻す動き）を回にすること。空にした行は数えない。BPO の配布がこの決め方で表せるかは、本番のデータで確かめる [未確認]。
- 手で入れた回の締め日を変えること。
- HubSpot から読むこと。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。
