# RL24: 毎日の受け渡しを足していく（`run-daily` と受け渡しの台帳）

- ブランチ: `task/RL24-run-daily`（`origin/main` から）
- 前提: RL20 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0018`
- 決まり: [`README.md`](README.md)
- 決定: 1 月以後は受け渡しのファイルを足して履歴を積む（設計 §4.3「受け渡しのたびに足す」）。毎日の頻度・重ねる日数・下の手順は設計役の案（オーナー未合意。受け渡しの側にも頼む）

## 目的

今は受け渡しのファイルを 1 回だけ取り込み、README の「1 月の流し方」を人が 1 つずつ流している。毎日の受け渡し（前の日の分。数日重ねて出す）を同じ DB に足していくと、次の 2 つが起きやすい。

1. **抜け**: ある日の受け渡しを取り込み忘れると、その日の架電と取引の動きが DB に無いまま、気づかずに集計される。
2. **手順の取り違え**: 変換・取り込み・人の付け直し・出来事・照合・配布の回・CS の案件の順番を間違える、途中の失敗に気づかずに書き出す。

取り込んだ受け渡しの期間を DB に記録し（台帳）、前回との間に抜けがあれば止める。1 日分の受け渡しを、決まった順に最後まで流すサブコマンドを足す。どの段も何度流しても同じ結果になる作りなので（RL03・RL04・RL05・RL08・RL10）、途中で止まったら同じコマンドを流し直せばよい。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0018_handoff_imports.sql` | 新規。表 1 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/daily.rs` | 新規 |
| `src/rikurozi_ops/mod.rs` | `pub mod daily;` と `#[cfg(test)] mod tests_rl24;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `run-daily`。`USAGE` に 1 行。`DEFAULT_MIN_CALLS` と `DEFAULT_PROVISIONAL_FROM` を `pub(crate)` にする（値は変えない。`daily.rs` から使う） |
| `src/rikurozi_ops/tests_rl24.rs` | 新規 |

README は触らない（毎日の流し方の節は設計役が先に書いた。下の 5）。

## やること

### 1. 台帳の表（`0018`）

```sql
CREATE TABLE ops_handoff_imports (
  source TEXT NOT NULL CHECK (source IN ('hubspot', 'zoom_phone')),
  since TEXT NOT NULL,          -- manifest.json の since（YYYY-MM-DD）
  until TEXT NOT NULL,          -- manifest.json の until（YYYY-MM-DD）
  fetched_at TEXT NOT NULL,     -- manifest.json の fetched_at
  manifest_sha256 TEXT NOT NULL,
  imported_at TEXT NOT NULL,    -- 取り込みを終えた時刻（UTC の ISO 8601）
  PRIMARY KEY (source, since, until, fetched_at),
  CHECK (since <= until)
) STRICT;
```

### 2. 関数

`pub fn run_daily(conn: &mut Connection, opts: &DailyOptions, now: &str, log: &mut dyn Write) -> anyhow::Result<DailySummary>`

`DailyOptions`: `hubspot_dir`・`zoom_dir`（受け渡しのディレクトリ。どちらか片方だけでもよいが、両方無いのはエラー）、`work_dir`（変換した JSONL と点検の出力を置く。無ければ作る）、`org`（`None` / `Dir(PathBuf)` / `Provisional`）、`holidays`（祝日の CSV。任意）、`stages`（`ops-check` に渡すステージの一覧。任意）、`allow_gap`（bool）。

次の順に流す。どこかで失敗したらそこで止め、エラーを返す（台帳には書かない。台帳は最後の 13 で書くので、点検で止まっても台帳は残らず、流し直すと 3 からやり直す。どの段も冪等なので害は無い）。各段の終わりに `log` へ 1 行（`step=<名前> <その段の件数の要約>`）を書く。

1. **manifest を読む**: 渡されたディレクトリごとに `manifest.json` の `since`・`until`・`fetched_at` を読み、ファイルの SHA-256 を取る。形が違えばエラー。
2. **台帳を確かめる**:
   - 同じ (`source`, `since`, `until`, `fetched_at`) の行がもうあり、`manifest_sha256` も同じなら、その source は「取り込み済み」として 3・4 を飛ばす（`log` に `step=skip source=<source>`）。両方とも取り込み済みなら、5 以降も流さずに終わる（点検も前の回の結果がある）。
   - 同じ (`source`, `since`, `until`, `fetched_at`) の行があって `manifest_sha256` が違えば、エラー「同じ受け渡し（{source}: {since}〜{until}、{fetched_at}）の中身が前に取り込んだものと違います」で止める（直して出し直したのに `fetched_at` が同じ、という取り違えに気づくため。出し直すときは `fetched_at` を変えてもらう）。
   - その source の台帳の `until` の最大を `prev` とする。`prev` があり、今回の `since` が `prev` の翌日より後（= 間に取り込んでいない日がある）なら、`allow_gap` が無い限りエラー「受け渡しの期間に抜けがあります（{source}: 前回の終わり {prev}、今回の始まり {since}）」。重なり（`since <= prev`）はよい。
3. **変換**: HubSpot は `hubspot_export::export_dir`、Zoom は `zoom_export::export_dir` で `work_dir/<until>-<source>.jsonl` に書く（既にあれば上書き）。
4. **取り込み**: `ingest::ingest_file` で 3 のファイルを HubSpot → Zoom の順に。
5. **組織**（`org` が `None` でなければ）: `Dir(d)` なら `org::import_org(d)`。`Provisional` なら、HubSpot の受け渡しの `hubspot_owners.csv` と Zoom の `zoom_phone_users.csv`（あれば）から `org::provisional_org` で `work_dir/org-<until>/` に作り（`provisional_org` は空のディレクトリを求めるので、既にあれば 12 と同じく `-2` のように番号を足す）、それを `import_org` する。`<until>` は今回の受け渡しの `until` の大きい方（3・12 も同じ）。仮のチームの `from` は `org-provisional` の既定と同じ `cli.rs` の `DEFAULT_PROVISIONAL_FROM`（`2020-01-01`。過去の取引の担当も所属に入るように）を使い、値を書き直さない。毎日同じ `from` なので、`import_org` が所属を消して入れ直しても、所属の行は毎日同じになる。README の「1 月の流し方」（`org-provisional` を `--from` なしで流す）で作った DB の所属とも同じで、`valid_from` は動かない。
6. **人の付け直し**: `org::resolve_members`。
7. **暦**（`holidays` があれば）: `org::fill_calendar` で、今回の `since` の月から `until` の翌月まで。
8. **出来事**: `derive::derive_funnel_events`（版は設定 `funnel.rule_version`）。
9. **照合**: `call_match::match_calls`。
10. **配布の回**: `batches::detect_batches_at(conn, now)`（CLI の `detect-batches` と同じ。`detect_batches` は検出の時刻が空になる）。
11. **CS の案件**: `cs::sync_engagements`。
12. **点検**: `check::run_check` を、今回の `since` の小さい方から `until` の大きい方まで、`work_dir/check-<until>/` に（既にあれば `check-<until>-2` のように番号を足す）。`stages` があれば渡す。`min_calls` は `cli.rs` の `DEFAULT_MIN_CALLS`（`ops-check` の既定。値を書き直さない）。
13. **台帳に書く**: 3・4 を流した source ごとに 1 行（`imported_at` = `now`）。1 つのトランザクションで書く。

`DailySummary` は各段の件数（取り込みの `applied`・`rejected`・`pending_ref`、出来事・照合・回・案件の数、点検の `member_days_flagged` など）と、飛ばした source。

### 3. CLI

`run-daily [--db PATH] [--hubspot DIR] [--zoom DIR] --work-dir DIR [--org-dir DIR | --org-provisional] [--holidays FILE] [--stages FILE] [--allow-gap]`

- `--org-dir` と `--org-provisional` を両方渡したら終了コード 2。`--hubspot` も `--zoom` も無ければ 2。
- `--org-provisional` のときは `--hubspot` と `--zoom` の両方が要る。片方なら 2（片方だけの日に組織の段を流すと、Zoom との対応と Zoom だけの人の所属が落ちるため。PR #637 のレビューで決定）。
- 出力は `log` の行をそのまま標準出力へ、最後に `done` の 1 行。失敗は終了コード 1 で、どの段で止まったか（`step=<名前> failed: <理由>`）を標準エラーへ。取り込んだファイルの中身・メール・名前はエラー文に出さない（既存の各段と同じ）。
- DB は書き込みで開く（`init-db` と同じく、マイグレーションを当ててから流す）。

### 4. 既存の段は変えない

`run-daily` は既存の関数を順に呼ぶだけ。各段の決まり・出力・エラーは変えない。

### 5. README の毎日の流し方

README の「毎日の流し方（RL21〜RL24 のあと。案）」の節は設計役が先に書いた。README は直さず、節のコマンド（`run-daily` の引数）と注意書きが実装と合っているかを確かめ、食い違えば PR の説明に書いて報告する。

## テスト（`tests_rl24.rs`）

架空のデータだけで書く。受け渡しは RL11・RL12 のテストと同じく `fixtures/hubspot_export/`・`fixtures/zoom_export/` を一時ディレクトリに写して使う（`manifest.json` の期間は HubSpot が `2027-01-01`〜`2027-01-07`、Zoom が `2027-01-05`〜`2027-01-06`）。`--org-provisional` のテストでは、`fixtures/org/hubspot_owners.csv` を HubSpot の写しへ、`fixtures/org/zoom_phone_users.csv` を Zoom の写しへ足す。期間を変えるテストは `manifest.json` の `since`・`until`・`fetched_at` をテストの中で書き換える。

1. 空の DB（`migrate` のあと）に両方の写しを `--org-provisional` で流すと、台帳に 2 行（値は manifest と同じ）。`ops_raw_records`・`ops_funnel_events`・`ops_call_matches`・`ops_list_batches`・`ops_unit_memberships` の行の数が、同じ写しを README の「1 月の流し方」の手順で 1 つずつ流した別の DB と同じ（同じテストの中で比べる）。
2. 1 のあと、同じ写しをもう一度流すと、両方「取り込み済み」で飛ばし（`DailySummary` の飛ばした source が 2 つ）、1 で数えた表の行の数が変わらない。
3. 1 のあと、HubSpot の `since` = `2027-01-09`・`until` = `2027-01-10`（8 日が抜けている）はエラーで、台帳と 1 で数えた表の行の数が変わらない。`--allow-gap` を付けると流れる。`since` = `2027-01-06`（重なり）・`until` = `2027-01-08` は `--allow-gap` なしで流れる。
4. 変換の段で失敗する受け渡し（`manifest.json` の `counts` を中身と合わない値にする。RL11 のテストで失敗になる形）は、`step=` の失敗で止まり、台帳に書かない。`counts` を直して流し直すと最後まで流れる。
5. `--org-provisional` の所属は `DEFAULT_PROVISIONAL_FROM` から: 1 のあとの `ops_unit_memberships` の `valid_from` が全部 `2020-01-01`。3 の重なりを流したあとも同じ。
6. 所属のある DB に流しても所属が動かない: README の「1 月の流し方」の手順（`org-provisional` を `--from` なしで流して `org-import`）で所属を入れた DB に、同じ受け渡しを `run-daily --org-provisional` で流すと、`ops_unit_memberships` の行（`member_id`・`unit_id`・`valid_from`・`valid_to`）が流す前と同じ。
7. 点検で止まったとき: `--stages` に無いファイルを渡すと点検の段で止まり、台帳に行が無い。`--stages` を直して流し直すと、3 からやり直して最後まで流れ、台帳に 2 行。`ops_raw_records`・`ops_funnel_events`・`ops_call_matches`・`ops_list_batches` の行の数は 1 と同じ。
8. 同じ受け渡しで中身が違う: 1 のあと、HubSpot の `manifest.json` の `since`・`until`・`fetched_at` を変えずに別の項目（例: `pipelines` の並び）を変えると、エラーで止まり、台帳と 1 で数えた表の行の数が変わらない。
9. 配布の回の検出の時刻: 設定 `list_batch.max_deals` を小さく（例: `1`。RL18 のテスト 11 と同じやり方）してから流し、`ops_list_batch_skips` に行ができる受け渡しで、その行の `detected_at` が `now` と同じ（空文字でない）。行ができなければ、テストの中で 1 つのまとまりに 2 件以上の付け替えがある取引を足す。
10. CLI: `--org-dir` と `--org-provisional` の両方で終了コード 2、`--hubspot` も `--zoom` も無ければ 2。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元で、本物のデータの受け渡し（期間の全部）を `run-daily` で空の DB に流し、README の手順で流した DB と出来事・照合・回の数が同じことを確かめる（結果は報告の中だけに書く）。

## やらないこと

- 受け渡しのファイルを取りに行くこと（HubSpot・Zoom の API は呼ばない。ファイルは受け渡しの側が置く）。
- 書き出し（`export-summary` など）を `run-daily` の中で流すこと（月・見る日は人が決める）。
- 定期実行の仕組み（cron など）。手で 1 日 1 回流す前提。
- 取り込んだ受け渡しのファイルを消す・動かすこと。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
