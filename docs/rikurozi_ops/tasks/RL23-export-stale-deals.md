# RL23: ステータスの更新漏れの候補を書き出す

- ブランチ: `task/RL23-export-stale-deals`（`origin/main` から）
- 前提: RL20 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0017`
- 決まり: [`README.md`](README.md)
- 決定: ユニット長・MGR に「ステータスの更新の漏れの候補（例: アポの日を過ぎても商談の結果が無い取引の数）」を見せることは設計 §1.1（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md)）の中身。候補の決まり・日数は設計役の案（オーナー未合意）
- 2026-12-19 追記（§5 の項目 23）: 候補は商談予定日（無ければ入った日）が直近 90 日のものに絞る。90 は設定 `stale.recent_days`。直しは [RL27](RL27-stale-recent-days.md)

## 目的

アポのステージに入ったまま、商談予定日を過ぎても商談実施・失注などへ動いていない取引は、HubSpot のステージの更新漏れの候補になる。更新が漏れると、商談・成約の数が少なく出る。担当者（取引の担当）ごとに候補の取引を書き出し、ユニット長が声をかけられるようにする。

- 取引名・会社名は出さない（ID と数だけ。§5 の項目 5）。HubSpot の取引 ID で、人が HubSpot で開ける。
- 日数の境目は [仮] の設定の値で持つ。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0017_stale_deals_export.sql` | 新規。設定 2 行 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/stale_export.rs` | 新規 |
| `src/rikurozi_ops/mod.rs` | `pub mod stale_export;` と `#[cfg(test)] mod tests_rl23;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `export-stale`。`USAGE` に 1 行 |
| `src/rikurozi_ops/tests_rl23.rs` | 新規 |

## やること

### 1. 設定（`0017`、`INSERT OR IGNORE`）

| key | value | note |
|---|---|---|
| `stale.meeting_grace_days` | `2` | [仮] 商談予定日の何日後までに商談の結果が付かなければ候補にするか（2026-12-19 設計役の案） |
| `stale.no_date_days` | `14` | [仮] 商談予定日の無いアポを、アポのステージに入って何日たったら候補にするか（2026-12-19 設計役の案） |

どちらも 0 以上の整数。行が無い・形が違えば「設定 {key} が無い、または形が違います（0 以上の整数で指定してください）」で止め、何も書かない。どちらの設定も `readonly::check_settings` には足さない（`readonly.rs` は触らない。RL20 の `list_batch.export_from` と同じ扱い）。

### 2. 候補の決まり

対象の取引（全部に当てはまるもの）:

- 今のステージ（`ops_deals.pipeline`・`ops_deals.stage`）が、有効な決まりの表の版（設定 `funnel.rule_version`）の `ops_stage_event_map` で `event_type = 'appointment'`・`from_pipeline IS NULL` の行に当たる（= 今もアポのステージにいる）。
- 契約種別（`ops_deal_properties` の `contract_type`）が、設定 `funnel.fs_exclude_contract_prefix` の値で始まらない（RL16 と同じ。値が空なら外さない）。
- 今のステージに入った時刻 = `ops_deal_stage_history` のその取引・今のステージの行の `entered_at` の最大。業務日 `stage_entered_date` はその日本時間の日付。`as_of` より後に入った取引は対象にしない。
- `ops_deal_stage_history` に今のステージの行が無い取引（入った時刻が分からない）は、`stage_entered_date` を空にして対象に残す。`meeting_overdue` は商談予定日だけで決まるので同じ決まりで見る。`meeting_date_missing` は入った日から数えられないので候補にしない（入った時刻が分からないアポは点検で見る。ここでは数えない）。

候補の種類（`kind`）:

| kind | 決まり | `days_overdue` |
|---|---|---|
| `meeting_overdue` | 商談予定日がある、かつ 商談予定日 + `stale.meeting_grace_days` 日 < `as_of` | `as_of` − 商談予定日（日数） |
| `meeting_date_missing` | 商談予定日が無い、かつ `stage_entered_date` + `stale.no_date_days` 日 < `as_of` | `as_of` − `stage_entered_date`（日数） |

- 商談予定日 = `ops_deal_properties` の `scheduled_business_meeting_date`（RL16 で取り込む）。値が `YYYY-MM-DD` ならその日、ISO 8601 の日時（`Z` か時差付き）なら日本時間の日付。空・NULL・どちらの形でもない値は「無い」とする。
- 商談予定日が `stage_entered_date` より前（前の商談の日が残っている）でも、決まりどおりに扱う（取り除かない。人が見て判断する）。

### 3. 関数

`pub fn export_stale(conn: &Connection, as_of: &str, out_dir: &Path) -> anyhow::Result<StaleExport>`

- `as_of` は `YYYY-MM-DD`（形が違えばエラー）。`out_dir` の決まり（無いか空。途中で失敗したら書きかけを消す）は RL14 と同じ。DB には書かない。
- `StaleExport` は `deals`（`stale_deals.csv` の行の数）。

### 4. `stale_deals.csv`（BOM 付き）

見出し `kind,deal_id,hubspot_deal_id,pipeline,stage,stage_entered_date,meeting_date,days_overdue,member_id,appointment_member_id`。

- `member_id`: その取引の担当（`ops_deal_roles` の `role = 'owner'` の行のうち、`valid_from_at` が `as_of` の終わり（翌日の日本時間 0 時）より前で最新の行の `member_id`）。無い・NULL なら空。
- `appointment_member_id`: その取引の `appointment` の出来事（`ops_funnel_events`）のうち `occurred_at` が最新のものの `member_id`。無ければ空。
- `meeting_date`: 上の商談予定日（`YYYY-MM-DD`）。無ければ空。
- `hubspot_deal_id`: `ops_deals.hubspot_deal_id`。
- 並び: `kind`（`meeting_overdue`・`meeting_date_missing` の順）→ `days_overdue` の大きい順 → `deal_id`。

### 5. `stale_summary.csv`（BOM 付き）

見出し `scope_type,scope_id,meeting_overdue,meeting_date_missing`。

- `member`: `stale_deals.csv` の `member_id` ごとの数（`member_id` が空の候補は member の行に入れない）。
- `unit`: `member_id` の `as_of` の所属（RL21 と同じ決め方）ごと。
- `department`: unit の `department`、所属が無ければメンバーの `department`。`member_id` が空の候補は `department` の行に `scope_id` 空で入れる（全体の合計が候補の数と合うように）。
- 並び: `scope_type`（`member`・`unit`・`department`）→ `scope_id`。

### 6. CLI

`export-stale [--db PATH] --as-of YYYY-MM-DD --out-dir DIR`。出力は `deals=N`。DB は読み取り専用で開く。終了コードは RL18 の決まり。

## テスト（`tests_rl23.rs`）

架空のデータだけで書く（`株式会社サンプル物流` など）。DB は `db::open` → `db::migrate` → `db::load_sample`。取引・ステージの記録・項目・担当・出来事はテストの中で直接入れる。アポのステージは、決まりの表の版 1 の `event_type = 'appointment'` の行（パイプライン `21724969`・ステージ `52035886`）を使う。`as_of` = `2027-01-31`、設定は既定（2・14）。

| 取引 | 今のステージ | 入った日 | 商談予定日 | 担当 | 期待 |
|---|---|---|---|---|---|
| A | アポ | 2027-01-10 | `2027-01-20` | m-002 | `meeting_overdue`、11 日 |
| B | アポ | 2027-01-10 | `2027-01-29T01:00:00Z`（日本時間 01-29） | m-002 | 候補でない（01-29 + 2 = 01-31 は `as_of` より前ではない） |
| C | アポ | 2027-01-10 | `2027-01-28T16:00:00Z`（日本時間 01-29 の 1 時） | m-003 | 候補でない（日本時間の日付で比べる） |
| D | アポ | 2027-01-10 | 無い | m-005 | `meeting_date_missing`、21 日 |
| E | アポ | 2027-01-20 | 無い | m-005 | 候補でない（11 日） |
| F | `52035887`（決まりの表で `appointment` でないステージ） | 2027-01-10 | `2027-01-12` | m-002 | 候補でない（アポのステージにいない） |
| G | アポ | 2027-01-10 | `2027-01-12` | m-002 | 候補でない（契約種別 `CS-継続`） |
| H | アポ | 2027-01-10 | `不明` | 担当なし | `meeting_date_missing`、21 日。`member_id` 空 |
| I | アポ | 記録なし（`ops_deal_stage_history` に今のステージの行を入れない） | `2027-01-20` | m-002 | `meeting_overdue`、11 日。`stage_entered_date` 空 |
| J | アポ | 記録なし | 無い | m-002 | 候補でない（入った日が分からないので `meeting_date_missing` にしない） |

1. `stale_deals.csv` が A・I・D・H の 4 行で、並びは A → I → D → H（`meeting_overdue` が先、同じ種類は日数の大きい順 → `deal_id`。テストの `deal_id` は A〜J の順に振る）。各列の値。I の `stage_entered_date` は空。
2. `stale_summary.csv`: `member,m-002,2,0`・`member,m-005,0,1`・`unit,u-fs-1,2,0`・`unit,u-fs-2,0,1`・`department,,0,1`・`department,fs,2,1`（並びの決まりどおり）。
3. `stale.meeting_grace_days` を `0` にすると、B と C も `meeting_overdue`（どちらも日本時間 01-29 なので 2 日）になり、`stale_deals.csv` は 6 行。`stale.no_date_days` を消すとエラーで何も書かない。
4. A の担当を 2027-02-05 に m-003 へ付け替える行を足しても、`as_of` = `2027-01-31` の `member_id` は m-002 のまま。
5. CLI: 引数が足りなければ終了コード 2、`--as-of 2027/01/31` は 1。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で書き出し、候補の数と、HubSpot で数件を開いてステージと商談予定日が書き出しのとおりかを確かめる（結果は報告の中だけに書く）。

## やらないこと

- アポ以外のステージ（ヨミ・商談実施のあとの追いかけなど）の漏れの候補。要るならオーナーに聞いてから別のタスクにする。
- HubSpot のステージを直すこと（書き込みはしない）。
- 取引名・会社名を書き出すこと。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
