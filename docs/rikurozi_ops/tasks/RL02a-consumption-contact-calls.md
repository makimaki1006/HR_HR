# RL02a: リストの消化にコンタクト経由の架電を数える（RL02 の直し）

- ブランチ: **PR #606 のブランチ `task/RL02-fs-progress` に足す**（新しいブランチ・新しい PR は作らない。PR #606 はまだマージされていない）
- 前提: PR #606 が `origin/main` に rebase 済み（2026-12-18 時点で済み）
- 外部サービス: **触らない**
- マイグレーション番号: なし（PR #606 の `0002_fs_progress.sql` は未マージなので、そのファイルを直す。README の「マージ前の自分のタスクのファイルは除く」に当たる）
- 決まり: [`README.md`](README.md)。決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §4.1・§5

## 目的

本物のデータでは、HubSpot の通話のうち取引に直接付くものは 3 割ほどで、BPO の通話はほとんどがコンタクトにだけ付いている（2026-12-18 のデータの質の調査）。今の RL02 は「コンタクト経由だけで付く取引」を消化に入れないので、BPO の配布の回の消化がほぼ 0 になる。

コンタクト経由の取引も **消化に数える**。RL03 はコンタクトの取引がちょうど 1 件のときだけ `deal_via = 'contact'` で付けている（2 件以上なら付けない）ので、取り違えは少ない。トークの振り返りの「リストの架電状況」もコンタクト経由を数えるので、数がそろう。

`deals_contact_only` は残し、意味を **消化のうち、コンタクト経由の架電だけがある取引**（内訳）に変える。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0002_fs_progress.sql` | `ops_v_batch_outcomes` の `call_deals` とコメントを直す |
| `src/rikurozi_ops/consumption.rs` | `call_links`・`build_rows`・`row` とドキュメントコメントを直す |
| `src/rikurozi_ops/tests_rl02.rs` | 期待値を直す・テストを 2 本足す |
| `src/rikurozi_ops/fixtures/sample_rl02.sql` | コメントだけ直す（行は変えない） |
| `docs/rikurozi_ops/tasks/RL02-fs-progress-and-list-consumption.md` | 「架電と取引」と期待値を直す（下の「仕様書の直し」） |

ほかのファイル（`cli.rs` の出力の列名・`report.rs` など）は変えない。CLI の `consumption` の出力の列は今のまま（`scope|scope_id|deals_total|deals_called|deals_contact_only`）。

## やること

### 1. 架電と取引の決め方（ビューと Rust で共通）

架電 1 本の取引と経路を、次の **順** で最初に当たったもので決める:

1. 架電そのものの `deal_id`（`deal_via = 'direct'`）→ 経路 `direct`
2. `ops_call_matches` で対応した HubSpot の通話の `deal_id`（その通話の `deal_via = 'direct'`）→ 経路 `direct`
3. 架電そのものの `deal_id`（`deal_via = 'contact'`）→ 経路 `contact`
4. 対応した HubSpot の通話の `deal_id`（その通話の `deal_via = 'contact'`）→ 経路 `contact`
5. どれも無ければ取引なし

（今は 1・2 だけを使い、3・4 は「コンタクト経由」として別に持っている。架電 1 本は取引 1 つにだけ付く。）

### 2. `ops_v_batch_outcomes`（`0002_fs_progress.sql`）

- `call_deals` の `CASE` を上の 1〜4 の順にする（`own_deal_via = 'contact'`、`matched_deal_via = 'contact'` の 2 行を足す）。
- `first_call_date` はコンタクト経由の架電も入る。
- ビューの上のコメント「コンタクト経由だけで付く取引（deal_via = 'contact'）は消化と最初の架電に入れない。」を「コンタクト経由（deal_via = 'contact'）の取引も消化と最初の架電に入れる（2026-12-18 の決定。RL02a）。」に直す。
- ほかの列・ほかのビューは変えない。

### 3. `consumption.rs`

- `CallLink` は今の 2 つの欄（`direct_deal_id`・`contact_deal_id`）のまま。`call_links` の SQL は、1〜2 で決まれば `direct_deal_id`、1〜2 で決まらず 3〜4 で決まれば `contact_deal_id` に入れる（同じ架電で両方に値が入らないようにする。今の SQL は 1 と 3 が別の欄なので、`contact_deal_id` の `CASE` の先頭に「1・2 のどちらかに当たるなら NULL」を足す）。
- `build_rows` の「架電があった取引」（`called_any`・`called_by_member`）に、`direct_deal_id` と `contact_deal_id` の **両方** を入れる。
- `contact_any`・`contact_by_member` は今のまま（`contact_deal_id` の取引）。
- `row` の `deals_contact_only` は「`called` に入り、`contact` に入り、`direct` の集合に入らない取引の数」にする。そのため `row` に `direct` の集合も渡す（引数を 1 つ足す。`direct_any`・`direct_by_member` を `build_rows` で作る）。
  - member の行: その人の架電で判定（今と同じ）。unit・total: 誰の架電でも（今と同じ）。
  - 例: 取引 X に、m-002 がコンタクト経由で、m-001 が直接かけた → total では X は「直接」があるので `deals_contact_only` に入らない。m-002 の member の行では X は m-002 の架電がコンタクト経由だけなので入る。
- `ConsumptionRow` のコメント: `deals_called` は「期間内に架電があった取引の数（直接・コンタクト経由の両方）」、`deals_contact_only` は「`deals_called` のうち、コンタクト経由の架電だけがある取引の数（内訳）」。
- 先頭のモジュールのコメント（9〜11 行目）も上の決め方に直す。

### 4. サンプル

`fixtures/sample_rl02.sql` の行は変えない。コメント「rl02-zp-3 / rl02-hs-3: 照合した HubSpot の通話がコンタクト経由だけ（消化に入らない）」を「（消化に入り、内訳のコンタクト経由にも数える）」に直す。

## テスト（`tests_rl02.rs`）

**直す期待値**（ほかの期待値は変えない）:

- `consumption_batch3_counts_contact_only_separately`（名前を `consumption_batch3_counts_contact_calls` に変える）: 回 3、`2027-02-28` → `[(member,m-002,2,2,1), (unit,u-fs-1,2,2,1), (total,total,2,2,1)]`。コメントは「取引 4 は、照合した HubSpot の通話がコンタクト経由なので消化に入り、内訳のコンタクト経由にも入る」。
- `build_rows_counts_deals_not_calls`: 期待値を `[(member,m-002,2,2,1), (unit,u-fs-1,2,2,1), (total,total,3,3,1)]` にする（取引 2 はコンタクト経由だけ）。
- `batch_outcomes_through_redistribution_role_change_and_accounting` の回 3・取引 4: `strs(&["2027-02-02", "", "", ""])`。コメントは「コンタクト経由の架電も最初の架電に入る」。

**足すテスト**:

1. `build_rows_direct_wins_over_contact`（DB を使わない）: 対象は取引 1（m-002、u-fs-1）だけ。架電は (m-002, direct なし, contact 1) と (m-001, direct 1, contact なし)。
   - 期待値: `[(member,m-002,1,1,1), (unit,u-fs-1,1,1,0), (total,total,1,1,0)]`。
2. `call_links_prefers_direct_match_over_own_contact`（DB を使う）: `with_sample()` のあと、Zoom の架電 1 本（`source_activity_id='rl02a-zp-1'`、m-002、`occurred_at` `2027-02-03T02:00:00Z`・業務日 `2027-02-03`、outbound、`no_answer`、`deal_id=1`・`deal_via='contact'`）と HubSpot の通話 1 本（`rl02a-hs-1`、m-002、同じ時刻、outbound、`no_answer`、`deal_id=4`・`deal_via='direct'`）を入れ、`ops_call_matches` で対応させる（activity_id は既存の最大 + 1・+ 2、`method='tail9_3min:v1'`、`matched_at='2027-02-04T00:00:00Z'`）。
   - `consumption_rows(&conn, 3, "2027-02-28")` → `[(member,m-002,2,2,0), (unit,u-fs-1,2,2,0), (total,total,2,2,0)]`（足した架電は、対応した通話の直接の取引 4 に付く。取引 4 に直接の架電ができたので、内訳のコンタクト経由は 0。架電そのもののコンタクト経由の取引 1 を先に使うと、取引 4 はコンタクト経由だけのままで 1 になり、テストが落ちる）。
   - `ops_v_batch_outcomes` の回 3・取引 4 の `first_call_date` は `2027-02-02` のまま（rl02-hs-3 の方が早い）。

## 仕様書の直し（`RL02-fs-progress-and-list-consumption.md`）

- 「架電と取引」の 2 つの箇条（53・54 行目あたり）を、上の「やること 1」の 5 段の順と「コンタクト経由も消化に数える。`deals_contact_only` は消化のうちコンタクト経由だけの取引（内訳）」に置き換える。
- 期待値の「回 3、`2027-02-28`」と「回 3・取引 4」の行を上の値に直す。直した所に「（2026-12-18 RL02a で変更）」と添える。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が通る（上の直した期待値と足した 2 本を含む）。
3. `cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl02a.db && cargo run -q --bin rikurozi_ops -- load-sample-rl02 --db data/rikurozi_ops/rl02a.db && cargo run -q --bin rikurozi_ops -- consumption --db data/rikurozi_ops/rl02a.db --batch 3 --as-of 2027-02-28` の出力が次の 3 行:
   ```
   member|m-002|2|2|1
   unit|u-fs-1|2|2|1
   total|total|2|2|1
   ```
4. `git diff --stat origin/task/RL02-fs-progress` に、上の「触るファイル」の 5 つ以外が出ない。

## やらないこと

- 列名・CLI の出力の列を変えること（`deals_contact_only` の名前は残す）。
- コンタクトに取引が 2 件以上ある通話の扱いを変えること（RL03 の決まりのまま。付けない）。
- 設定でコンタクト経由を入れる・入れないを切り替えること（決定は「数える」だけ）。

## 分からないとき

README の「分からないとき」に従う。PR #606 の本文の末尾に「RL02a の直し」の節を足し、上の受け入れ条件の結果を書く。
