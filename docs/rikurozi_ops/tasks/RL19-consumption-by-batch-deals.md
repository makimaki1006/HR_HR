# RL19: リストの消化を、回の取引から架電を辿って読む（Zoom を入れると書き出しが終わらない所の直し）

- ブランチ: `task/RL19-consumption-by-batch-deals`（`origin/main` から）
- 前提: RL17・RL18 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: なし（今ある索引だけで足りる）
- 決まり: [`README.md`](README.md)

## 目的

2026-12-19 に、受け渡しの HubSpot と Zoom のファイルを README の「1 月の流し方」で 1 つの DB に通した。RL17 で直した `detect-batches` と `ops_v_batch_outcomes` は通ったが、`export-summary` の `batches.csv` がまた終わらなかった。数え方は変えずに、読み方だけを直す。

原因は `consumption::list_consumption`（RL02・RL02a）の `call_links`:

- 回ごとに、回の取引で絞らずに外向きの架電を読み、`ops_metric_definitions`・`ops_call_matches`・照合先の HubSpot の通話と結び付けてから、Rust の `build_rows` で回の取引に当たるものだけを残している。
- 今の SQL の計画（`EXPLAIN QUERY PLAN`。統計の無い DB）は、`ops_metric_definitions` の `source` の値で `ops_activities` を `source` の索引（`sqlite_autoindex_ops_activities_1`）で引き、**DB にある Zoom の通話を全部** 読んでから日付で絞る。日付の索引（`ops_activities_date_member`）は使われない。そのため 1 回あたりの時間は、回の期間ではなく **DB の中の Zoom の通話の数** に比例する（回の期間の外の通話が増えても遅くなる）。
- 発信数（`calls`）の元は Zoom（`ops_metric_definitions`）なので、Zoom の分が無かった前回は読む行が 0 で軽く、Zoom を入れたら 1 回あたり 1 秒前後になった。`batches.csv` に出す回は RL17 の絞り込みのあとも多く、1 か月分が数時間かかる見込みになった。
- `export-summary` 以外にも、`consumption` サブコマンドの 1 回ずつの読みが同じだけ重い。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/consumption.rs` | `call_links` を、回の取引から辿る読み方に替える（下の 1）。その SQL を `pub(crate) const CALL_LINKS_SQL` に出す。`deal_targets` を `pub(crate)` にする（中身は変えない） |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl19;` |
| `src/rikurozi_ops/tests_rl19.rs` | 新規 |

`build_rows` と `deal_targets` の中身、`summary_export.rs`・ビュー・マイグレーションは触らない（`deal_targets` は見え方だけ `pub(crate)` にする。テスト 1 で使う）。

## やること

### 1. 回の取引から架電を辿る

`call_links(conn, from, to)` を `call_links(conn, batch_id, from, to)` にし、次の 2 つの道で見つかる架電（`ops_activities.activity_id`）だけを候補にする（重なりは 1 本にする）。

1. 架電そのものの取引が回の取引: `a.deal_id IN (SELECT deal_id FROM ops_list_batch_deals WHERE batch_id = ?)`（索引 `ops_activities_deal`）。
2. 照合した HubSpot の通話の取引が回の取引: 回の取引に付いた HubSpot の通話 `h`（`h.deal_id IN (...)`、索引 `ops_activities_deal`）から `ops_call_matches.hubspot_activity_id`（一意の索引）で Zoom の通話 `m.zoom_activity_id` を引く。

候補の 1 本ずつに、今と **同じ** 条件と式を当てる:

- `a.activity_type = 'call'`・`a.direction = 'outbound'`・`a.occurred_date >= from`・`a.occurred_date < to`（期間は Zoom の通話 `a` の日で決める。`h` の日は見ない。今と同じ）。
- `ops_metric_definitions` の `metric = 'calls'`・`source = a.source`・有効な月の条件。
- `ops_call_matches` → `h` の LEFT JOIN と、`direct_deal_id`・`contact_deal_id` の `CASE`（`direct` を先に、`a` を `h` より先に見る）。候補に入った理由（1 か 2）によらず、この `CASE` で付け先を決める。

`build_rows` は今と同じ（回の取引に当たらない付け先は捨てる）。候補を回の取引に当たる架電に絞っても、`build_rows` が使う架電は変わらないので、結果は今と同じになる。

SQLite の計画が回の取引から始まるように書く。何もしないと、計画が `ops_activities` を `source` の索引で全部読んでから候補と結ぶ形になり、速くならない（設計役が本物のデータの DB で確かめた）。統計（`sqlite_stat1`）がある DB でも同じ計画になるように、結ぶ順を `CROSS JOIN` で決める（SQLite は `CROSS JOIN` の左右を入れ替えない）:

- 候補の CTE を先に置き、`ops_activities a`・`ops_metric_definitions` は `CROSS JOIN` で後ろに付ける。
- 道 2 は `ops_activities h`（`h.deal_id IN (...)`）を左、`ops_call_matches m` を `CROSS JOIN` で右に置き、`m.hubspot_activity_id = h.activity_id` で引く。統計があると、ふつうの `JOIN` では `ops_call_matches` を全部読む計画（`SCAN m`）から始まることがある（レビューで確かめた）。
- SQL は `pub(crate) const CALL_LINKS_SQL: &str` に置き、`call_links` はそれを `prepare` する（テスト 3 が同じ文に `EXPLAIN QUERY PLAN` をかけるため）。

### 2. 呼び出し元

`list_consumption` の中で `call_links` に `batch_id` を渡すだけ。`list_consumption` の引数・返り値・エラーの文は変えない。

## テスト（`tests_rl19.rs`）

架空のデータだけで書く（`株式会社サンプル物流` など）。

1. **前後の比べ方**: テストの中に、今の `call_links` の SQL（`a.occurred_date` の期間だけで絞り、回の取引で絞らないもの）を写して置き、同じ DB・同じ回・同じ見る日で、次の 2 つが同じであることを確かめる（回ごと・見る日ごと。`ConsumptionRow` を並びごと比べる）。
   - 前: `consumption::deal_targets(conn, batch_id)`（`pub(crate)` にしたもの）と、写した SQL の結果を `consumption::build_rows` に通した行。期間は `list_consumption` と同じ決まりでテストの中に写す: 始まり = `distributed_on`、終わり（含まない）= `closes_on`（NULL なら無し）と「見る日の翌日」の早い方。終わりが始まり以下なら架電は空。
   - 後: `consumption::list_consumption(conn, batch_id, as_of)` の行。
   - 見る日は、少なくとも回の配った日の前日・回の期間の中・`closes_on` の当日・期間のあとの 4 つ。

   DB は RL17 のテスト 5 の `outcomes_db` と同じ並びで作る（`tests_rl17.rs` の組み立ての関数は private なので、並びをテストに写す）: `db::open` → `db::migrate` → `db::load_sample` → `cli::load_sample_rl02` → `ingest::ingest_file(rl08.jsonl)` → `batches::detect_batches` → RL17 の `add_outcome_cases` と同じ行。そのうえで次をそれぞれ 1 つ以上足す（`ops_activities`・`ops_call_matches` に直接入れてよい）。
   - 回の取引に付く直接の架電と、コンタクト経由の架電（`deal_via` = `contact`）。
   - Zoom の通話が照合で HubSpot の通話の取引に付く場合。
   - Zoom の通話そのものが `contact` で回の取引に付き、照合した HubSpot の通話は `direct` で **回の外** の取引に付く場合（`CASE` で `direct` が先なので、回の取引には付かない。今と同じ）。
   - 回の外の取引にだけ付く架電（期間の中・外の両方）。
   - `closes_on` の前日の架電（数える）と当日の架電（数えない）。
   - `ops_metric_definitions` の有効な月の外の架電。
2. 回の取引に関係の無い外向きの Zoom の架電を、回の期間の中に 5,000 本、期間の外に 5,000 本足しても、1 と同じ行になる（今の読み方は期間の外の通話も読むので、両方に足す）。
3. `CALL_LINKS_SQL` に `EXPLAIN QUERY PLAN` をかけ、`ops_activities` と `ops_call_matches` を全部読む行が無いことを確かめる（`detail` に `SCAN` を含み、表の別名 `a`・`h`・`m` か表の名前 `ops_activities`・`ops_call_matches` を含む行が無い）。2 の DB で、`ANALYZE` の前と後の両方で確かめる（統計があると計画が変わるため）。
4. RL02・RL02a・RL14・RL17 の既存のテストの期待値がすべて今と同じ。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 実装役は架空のデータで、回 3,000・回に入る取引 30,000・回の期間の中の外向きの通話 300,000（うち照合あり 9 割・コンタクト経由 1 割）の DB を作り、直す前後で `list_consumption` 1 回の時間（10 回の中央値）と `export-summary` 1 か月分の時間を測って PR に書く。直した後で、1 回 0.05 秒以下・`export-summary` 10 分以内を目安にする。
- 設計役が手元の本物のデータの DB で同じ 2 つを測って確かめる（結果は報告の中だけに書く）。
- PR の説明に、手元で本物のデータを流したときの所要時間の前後を書くなら **件数・時間だけ**（社名・人名・取引名は書かない）。

## やらないこと

- 数え方（消化・コンタクト経由・回の結果）を変えない。HubSpot の通話で消化を補うかはオーナーの答え待ち（RL18 の発信数の補いとは別）なので、このタスクでは触らない。
- `ops_v_batch_outcomes` と `summary_export.rs` の回の絞り込みには触らない（RL17 で直した）。
- 索引を足さない（今ある `ops_activities_deal`・`ops_call_matches` の一意の索引・`ops_list_batch_deals` の主キーで足りる）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
