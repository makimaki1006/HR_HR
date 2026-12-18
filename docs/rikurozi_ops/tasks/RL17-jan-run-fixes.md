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
| `src/rikurozi_ops/migrations/0013_batch_outcomes_view.sql` | 新規。`ops_v_batch_outcomes` を同じ結果で作り直す・`ops_list_batch_deals (deal_id, batch_id)` の索引 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/batches.rs` | `property()` が NULL を「値が無い」として読む |
| `src/rikurozi_ops/summary_export.rs` | `read_batches` の絞り込みと、結果の数の読み方 |
| `src/rikurozi_ops/readonly.rs` | `check_settings` に設定を 2 つ足す |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl17;` |
| `src/rikurozi_ops/tests_rl17.rs` | 新規 |
| `docs/rikurozi_ops/tasks/RL14-summary-export.md` | `batches.csv` の行の決まりを下の 2 のとおりに直す |

## やること

### 1. `batches.rs` の `property()`

`row.get::<_, Option<String>>(0)` で読み、`.optional()` の結果を平らにする（行が無い・値が NULL のどちらも `None`）。空文字は今までどおり値として返す（呼ぶ側の判定は変えない）。ほかの `query_row(...).optional()` で、NULL になりうる列を `String` で読んでいる所があれば同じに直す（`grep -n "optional()" src/rikurozi_ops/batches.rs` で見る）。

### 2. `summary_export.rs` の `batches.csv`

- 行: `ops_list_batches` のうち、`distributed_on <= as_of` で、次のどれかに当たる回（M = `month` の 1 日）。
  - `distributed_on >= M − list_batch.outcome_days 日`（結果を見る期間が月に重なる。`appointments`・`meetings_held`・`won` が月の中で増えうる）
  - `closes_on IS NULL` または `closes_on > M`（架電を数える期間が月に重なる。`deals_called`・`deals_contact_only` が月の中で増えうる。`consumption::list_consumption` は架電を `distributed_on` から「`closes_on` と `as_of` の翌日の早い方」より前まで数え、`outcome_days` を見ない。RL08 はリスト × 人ごとの最後の回の `closes_on` を NULL にするので、半年前に配った回でも次の回が無ければここに入る）
  - どれにも当たらない回は、その月の書き出しでは 9 列とも数が変わらないので外す。
  - `list_batch.outcome_days` は RL02 の設定（今の値は [仮]）をそのまま読む。行が無い・形が違うときは、RL02 のビューと同じくエラーで何も書かない。新しい設定は足さない。
- 結果の数（`appointments`・`meetings_held`・`won`）: 読み方は今のまま（回ごとに `WHERE batch_id = ?`）でよいが、下の 2b でビューを速くする。
- `deals_*`（`consumption::list_consumption`）は今のまま回ごとに読む（1 回あたり軽い）。
- `RL14-summary-export.md` の 2 の「行」の箇条を上のとおりに直し、「（2026-12-19 RL17 で絞った。本物のデータで回が多く書き出しが終わらなかったため。数が月の中で変わりうる回は残す）」と添える。

### 2b. `ops_v_batch_outcomes` の作り直し（`0013`）

`DROP VIEW ops_v_batch_outcomes;` のあと、`0002_fs_progress.sql` の定義を写し、**結果（列・行・値）を変えずに** `WHERE batch_id = ?` が回の中だけを読むように作り直す。方法は実装役に任せるが、次の 3 か所に注意する。`settings_guard` は今と同じに残す。ファイルの先頭のコメントに「既存のマイグレーションは書き換えず、ビューだけ作り直す」と書く。

- **`first_calls`（通話の側）**: CTE で全部の回の分を先に作らず、その回・その取引の `MIN(day)` を引く形にする。ただし `call_deals.deal_id` は `CASE` で作った値なので、`cd.deal_id = bd.deal_id` で絞っても `ops_activities_deal` の索引は使えず、（回の取引の数）×（外向きの通話の全部）を読むことになる。候補の通話は `a.deal_id = bd.deal_id`（`ops_activities_deal`）と、`ops_call_matches` → `h.deal_id = bd.deal_id` から引き、そのうえで今の `CASE` の優先順（`direct` → `contact`、それぞれ自分の取引 → 照合した HubSpot の通話の取引）で決まる取引が `bd.deal_id` のものだけを数える（候補に当たっただけで数えない。1 本の通話を 2 つの取引に数えない）。HubSpot の通話から Zoom の通話へ戻るには `ops_call_matches (hubspot_activity_id)` を使う（`UNIQUE` の索引がある）。
- **`attributed` の中の相関サブクエリ（`bd2`）**: `ops_list_batch_deals` に `deal_id` で引く索引が無く、出来事 1 件ごとに表を全部読んでいる（`EXPLAIN QUERY PLAN` で `SCAN bd2`）。ここには索引 `ops_list_batch_deals (deal_id, batch_id)` を足す（`0013` で `CREATE INDEX`）。索引だけでは `first_calls` の重さは残る（設計役が手元で索引だけ足して確かめた）ので、上の書き直しと両方行う。`attributed` 自体も、全部の回の分を先に作らず、その回の分だけ作る形にする。
- 書き直したら、`EXPLAIN QUERY PLAN SELECT * FROM ops_v_batch_outcomes WHERE batch_id = 1` に `MATERIALIZE first_calls`・`MATERIALIZE attributed` と、`ops_list_batch_deals`・`ops_activities` の `SCAN` が出ないことを確かめ、PR に貼る（架空のデータの DB で）。

### 3. `readonly::check_settings`

`funnel.rule_version` に加えて、次を確かめる。

- key `funnel.fs_exclude_contract_prefix` の行がある（値は空でもよい。空なら外さない、が RL16 の決まり）。無ければ「設定 funnel.fs_exclude_contract_prefix がありません（migrate をしてください）」で止める。
- key `list_batch.outcome_days` の行があり、0 以上の整数（`ops_v_batch_outcomes` の `settings_guard` と同じ形）。違えば「設定 list_batch.outcome_days が無い、または形が違います（0 以上の整数で指定してください）」で止める。

## テスト（`tests_rl17.rs`）

架空のデータだけで書く（`株式会社サンプル物流` など）。

1. `ops_deal_properties` に `hs_object_source` = NULL・`hs_object_source_detail_1` = NULL の取引がある DB で `detect_batches` が成功し、その取引は出どころ無しとして扱われる（RL08 の「出どころが無い」と同じ回になる）。
2. 1 と同じ DB で、NULL を消した DB と `detect_batches` の結果（回の数と中身）が同じ。
3. **行の絞り込み**（`month` = `2027-02`、`as_of` = `2027-02-28`、`list_batch.outcome_days` = `120`。回は `ops_list_batches` に直接入れ、`closes_on` も直接決める）:
   - `distributed_on` = `2026-10-03`（2027-02-01 の 121 日前）・`closes_on` = `2026-11-01` の回は出ない。
   - `distributed_on` = `2026-10-04`（120 日前）・`closes_on` = `2026-11-01` の回は出る。
   - `distributed_on` = `2026-06-01`・`closes_on` = NULL の回は出る。その回の取引に 2027-02-10 の架電があれば、`deals_called` に数えられている。
   - `distributed_on` = `2026-06-01`・`closes_on` = `2027-02-01`（月初と同じ日）の回は出ない。`closes_on` = `2027-02-02` の回は出る。
4. `month` = `2027-02`・`as_of` = `2027-02-28` のまま `list_batch.outcome_days` を `30` にすると、`distributed_on` = `2027-01-01`・`closes_on` = `2027-01-20` の回は出ず、`2027-01-02`・`closes_on` = `2027-01-20` の回は出る。`list_batch.outcome_days` の行を消すとエラーで何も書かない。
5. **ビューの前後の比べ方**: テストの中で、`0002_fs_progress.sql` の `CREATE VIEW ops_v_batch_outcomes AS` から始まる定義を `include_str!` で読み、名前を `tmp_old_batch_outcomes` に替えて同じ DB に作る。`SELECT * FROM ops_v_batch_outcomes EXCEPT SELECT * FROM tmp_old_batch_outcomes` と、その逆の両方が 0 行であることを確かめる。比べる DB には、RL02・RL02a・RL08 のサンプルに加えて、次をそれぞれ 1 つ以上含む架空のデータを足す。
   - 配り直し（同じ取引が 2 つの回に入り、出来事が後の回に付く）
   - コンタクト経由の架電（`deal_via` = `contact`）と、Zoom の通話が照合で HubSpot の通話の取引に付く場合（`direct` と `contact` が両方ある通話は `direct` の取引だけに付く）
   - 結果を見る期間（`distributed_on` + `outcome_days` 日）の外の出来事
   - `closes_on` の境目（`closes_on` の前日の架電は数え、当日の架電は数えない）
6. RL02・RL02a・RL08・RL14 の既存のテストの期待値がすべて今と同じ。RL14 のテスト B の `batch_id` = 3 の行なども同じ。
7. `funnel.fs_exclude_contract_prefix` の行を消した DB で、`cli query` に `SELECT * FROM ops_v_member_daily_metrics` を渡すと、「設定 funnel.fs_exclude_contract_prefix がありません」を含む文で失敗する（`run_query` は SQL が失敗したときだけ `check_settings` を呼ぶので、ビューを読む SQL を使う）。行がある（値が空）ときは通る。`list_batch.outcome_days` の行を消して `SELECT * FROM ops_v_batch_outcomes` を渡したときも、その設定の名前を含む文で失敗する。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 実装役は架空のデータで、回 3,000・回に入る取引 30,000・外向きの通話 50,000（うちコンタクト経由と照合ありをそれぞれ 1 割）・出来事 20,000 の DB を作り、作り直す前後で `ops_v_batch_outcomes` を `WHERE batch_id = ?` で読む時間（10 回の中央値）と、`export-summary` 1 か月分の時間を測って PR に書く。作り直した後で、1 回 1 秒以下・`export-summary` 10 分以内を目安にする。
- 設計役が手元の本物のデータの DB で同じ 2 つを測って確かめる（結果は報告の中だけに書く）。
- PR の説明に、手元で本物のデータを流したときの所要時間の前後を書くなら **件数・時間だけ**（社名・人名・取引名は書かない）。

## やらないこと

- 数え方（アポ・商談・成約・消化）を変えない。
- `ops_v_batch_outcomes` の数え方を変えない（作り直すのは読み方だけ）。
- 取り込み（`ingest`）の速さには触らない（本物のデータで時間はかかったが、止まってはいない）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
