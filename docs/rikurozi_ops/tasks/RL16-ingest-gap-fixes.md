# RL16: 取り込みの補い（許可リスト・定義の消えたステージ・CS の流れの除外・指標の名前）

- ブランチ: `task/RL16-ingest-gap-fixes`（`origin/main` から）
- 前提: RL01・RL03・RL04 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0012`
- 決まり: [`README.md`](README.md)。決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §3.2・§4.1・§5 項目 9〜11（2026-12-18 オーナー: おすすめどおり）

## 目的

2026-12-18 のデータの質の調査で分かったことのうち、今のタスクの作りのままでは数が出ない・ずれる 4 つを補う。どれも「行・設定・ビューを足す」だけで、既存のテストの期待値は変えない。

1. **取り込みの許可リスト**: 契約開始日（RL09 の期限の起点）と商談予定日（更新漏れの候補）を取り込む。
2. **定義の消えたステージ**: 履歴に、今のパイプラインの設定に無いステージ ID が多く残っている。何の段階だったかを人から聞いたら、決まりの表（RL04 の `ops_stage_event_map`）の新しい版に行を足して数えられるようにする（足すまでは数えない。件数は RL13 が出す）。
3. **CS の流れの取引を FS の数から外す**（決定 §5 項目 11: 含めない）: 継続・CS-その他の取引はアポを通らずに商談のパイプラインで作られ、成約などが FS の人の数に入ってしまう。契約種別が `CS-` で始まる取引の出来事を、人ごとの数（`ops_v_member_daily_metrics`）から外す。出来事そのものは消さない（RL05 は成約の出来事から CS の案件を作るため）。
4. **指標の名前**: `calls` は Zoom の発信全部なので「発信数」、`connected_calls` は営業KPI の「架電数」（Zoom で録音が始まった発信）なので「架電数」にする（決定 §3.2）。

決定 §5 項目 9（アポを数える日はステージに入った日）と項目 10（「商談済リード」へ移った取引を商談実施と数える）は、RL04 の今の作りのまま（変えない）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0012_ingest_gap_fixes.sql` | 新規。設定 1 行・指標の名前・ビューの作り直し |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/ingest.rs` | `DEAL_PROPERTIES` に 2 つ足す（ほかは変えない） |
| `src/rikurozi_ops/stage_map.rs` | 新規。決まりの表の新しい版を作る |
| `src/rikurozi_ops/mod.rs` | `pub mod stage_map;` と `#[cfg(test)] mod tests_rl16;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `stage-map-version` を足す |
| `src/rikurozi_ops/fixtures/ingest/rl16.jsonl` | 新規（下の「サンプル」） |
| `src/rikurozi_ops/fixtures/rl16_stage_map.csv` | 新規（下の「サンプル」） |
| `src/rikurozi_ops/tests_rl16.rs` | 新規 |

`docs/rikurozi_ops/tasks/RL03-file-ingest.md` の許可リストの箇条（「取引の `properties` は許可した名前（…）だけ」）に 2 つの名前を足し、「（2026-12-18 RL16 で追加）」と添える。

## やること

### 1. 許可リスト（`ingest.rs`）

`DEAL_PROPERTIES` の末尾に `"contract_start_date"`・`"scheduled_business_meeting_date"` を足す（配列の長さを 9 にする）。値は文字列のまま持つ（日付の形は読む側が確かめる。RL09 は先頭 10 文字を日付として読む）。`HISTORY_PROPERTIES` は変えない。

### 2. マイグレーション（`0012_ingest_gap_fixes.sql`）

1. 設定: `INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES ('funnel.fs_exclude_contract_prefix', 'CS-', '人ごとの数から外す取引の契約種別の頭。空なら外さない（2026-12-18 決定: CS の流れの取引は FS の数に含めない）');`
2. 指標の名前: `UPDATE ops_metrics SET label = '発信数' WHERE metric = 'calls';`、`UPDATE ops_metrics SET label = '架電数' WHERE metric = 'connected_calls';`
3. ビューの作り直し: `DROP VIEW ops_v_member_daily_metrics;` のあと、`0001_init.sql` の `CREATE VIEW ops_v_member_daily_metrics` を **そのまま写し**、次の 2 か所だけ変えて作る。ほかのビュー（RL01 の `ops_v_unit_daily_metrics` など、RL02 のビュー）は名前で参照しているので作り直さない（SQLite は参照されているビューを消して同じ名前で作り直せる。設計役が手元で確かめた）。
   - `settings_guard`: 条件に「`ops_settings` に key `funnel.fs_exclude_contract_prefix` の行がある」を足す（無ければ今と同じ `ops_setting_invalid` で読んだ時点でエラー）。
   - `event_counts` の `WHERE` に次を足す（設定の値が空なら何も外さない）:
     ```sql
     AND NOT EXISTS (
       SELECT 1 FROM ops_deal_properties p
       WHERE p.deal_id = e.deal_id
         AND p.name = 'contract_type'
         AND (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix') <> ''
         AND substr(p.value, 1, length((SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')))
             = (SELECT value FROM ops_settings WHERE key = 'funnel.fs_exclude_contract_prefix')
     )
     ```
   - ファイルの先頭のコメントに「既存のマイグレーションは書き換えず、ビューだけ作り直す。今の値で外すので、契約種別が後から変わった取引は過去の日の数も変わる」と書く。

### 3. 決まりの表の新しい版（`stage_map.rs`）

`pub fn new_rule_version(conn: &mut Connection, base: i64, new: i64, csv_path: &Path, activate: bool) -> anyhow::Result<StageMapSummary>`

- 1 トランザクション。エラーなら何も変えない。
- `base` の版の行が無い・`new` の版の行が既にある・`new <= base` はエラー。
- `base` の版の行を全部、`rule_version = new` で写す（`copied`）。
- CSV（UTF-8、BOM は外す、見出しは `pipeline,stage,from_pipeline,event_type,decision_level,agreed,detail,credit_role,credit_date_property,once_per` の順でなければエラー。空の欄は NULL。`stage` が空なら NULL＝そのパイプラインのどのステージでも）の行を `rule_version = new` で足す（`added`）。値の検査は表の CHECK に任せる（エラーの文は CSV の行番号と SQLite の理由だけ）。
- 写した行と足した行で (pipeline, stage, from_pipeline, event_type) が同じもの（NULL どうしも同じとみなす）があればエラー（`duplicate_rule`、行番号付き）。
- `activate` なら `ops_settings` の `funnel.rule_version` を `new` にする。
- CLI の出力: `copied=N added=N activated=0|1`。出来事を作り直すのは別に `derive-events --rule-version N` を流す。

定義の消えたステージ ID の対応（何の段階だったか）は、HubSpot の管理者に聞いてから CSV にする（運用の直し 8。手元にだけ置いてよい。ステージ ID は秘密ではないが、対応は推測で作らない）。RL11 の変換は、定義の消えたステージのパイプラインを、そのときのパイプラインの履歴から決め、分からなければ `unknown` にする。`unknown` の行も CSV に書ける（`pipeline` に `unknown`）。

### 4. CLI

- `stage-map-version [--db PATH] --base N --new M --file CSV [--activate]`（開いたあと `migrate` を当ててから流す。エラーは終了コード 1）。`USAGE` に 1 行足す。

## サンプル

`fixtures/ingest/rl16.jsonl`（架空。RL01 の `load_sample` の上に流す。担当 `hs-owner-002` はサンプルの対応表で `m-002`）
```
{"source":"hubspot","object_type":"deal","external_id":"r16-d-1","source_updated_at":"2027-01-06T00:00:00Z","data":{"name":"サンプル取引16-1","pipeline":"default","stage":"122445644","created_at":"2027-01-04T00:00:00Z","owner_id":"hs-owner-002","company_id":null,"properties":{"contract_start_date":"2027-02-01","scheduled_business_meeting_date":"2027-01-20T05:00:00.000Z"}}}
{"source":"hubspot","object_type":"deal_history","external_id":"r16-d-1","source_updated_at":"2027-01-06T00:00:00Z","data":{"stages":[{"pipeline":"unknown","stage":"gone-stage","entered_at":"2027-01-05T00:00:00Z"},{"pipeline":"default","stage":"old-stage-1","entered_at":"2027-01-05T03:00:00Z"}],"roles":{"hubspot_owner_id":[{"owner_id":"hs-owner-002","at":"2027-01-04T00:00:00Z"}]},"properties":{}}}
```

`fixtures/rl16_stage_map.csv`
```
pipeline,stage,from_pipeline,event_type,decision_level,agreed,detail,credit_role,credit_date_property,once_per
unknown,gone-stage,,contact,person,,,owner,,deal_day
default,old-stage-1,,contact,person,,,owner,,deal_day
```

（`company_id` に null を書けるかは RL03 の決まり（null と書かれた任意の項目は空）に従う。通らなければ `company_id` のキーを外してよい。）

## テスト（`tests_rl16.rs`。一時ディレクトリの DB に `migrate` → `load_sample`。`now` は `2027-01-14T03:00:00Z`）

**指標の名前・設定**
1. `ops_metrics` の `calls` の label が `発信数`、`connected_calls` が `架電数`。`ops_settings` の `funnel.fs_exclude_contract_prefix` が `CS-`。

**CS の流れの除外**（`rl04.jsonl` → `rl05.jsonl` を `ingest_file` → `derive_funnel_events(1)`。`r5-d-1` は契約種別 `CS-継続契約` で、2027-01-13 に m-002 の商談実施と成約がある）
2. `SELECT * FROM ops_v_member_daily_metrics WHERE day = '2027-01-13' AND member_id = 'm-002'` が `2027-01-13|m-002|u-fs-1|2|0|0|0|0|0|0|0|0`（商談実施 0・成約 0。発信 2 は残る）。
3. 同じ DB で設定を `''` に UPDATE すると、同じ行が `2027-01-13|m-002|u-fs-1|2|0|0|0|0|1|0|1|0`（RL05 までと同じ）。
4. `FS-新規契約` の `r4-d-1` の成約（2027-01-12、m-005）は設定によらず `won` 1。
5. 出来事の表は設定によらず同じ: `SELECT COUNT(*) FROM ops_funnel_events WHERE event_type = 'won'` が両方で同じ（消していない）。`sync_engagements` の戻り値も両方で同じ。
6. 設定の行を消すと、`SELECT * FROM ops_v_member_daily_metrics` がエラーになる（0 行を黙って返さない）。ガードの式（`settings_guard`）が `ops_setting_invalid` を返すことを別に確かめる。（2026-12-19 直し: SQLite のエラーの文には `ops_setting_invalid` が出ないため。CLI の `query` で理由を出すのは RL17）

**許可リスト**
7. `rl16.jsonl` を `ingest_file` → applied 2。`ops_deal_properties` の `r16-d-1` に `contract_start_date` = `2027-02-01`、`scheduled_business_meeting_date` = `2027-01-20T05:00:00.000Z`。

**決まりの表の新しい版**（7 のあと）
8. `derive_funnel_events(1)` → `r16-d-1` の出来事は 0 件（決まりの表に無いステージ）。
9. `new_rule_version(1, 2, fixtures/rl16_stage_map.csv, false)` → `copied=32 added=2 activated=0`。`funnel.rule_version` は `1` のまま。
10. `derive_funnel_events(2)` → `contact=1`。`r16-d-1` の出来事は `source_event_key` = `derive:v2:contact:r16-d-1:2027-01-05`・`occurred_date` = `2027-01-05`・`member_id` = `m-002` の 1 件だけ（同じ日の 2 つのステージは `deal_day` で 1 件）。`derive:v1:` で始まる出来事の数は 9 の前と同じ。
11. エラー（どれも `ops_stage_event_map` の行数が変わらない）: もう一度 `new_rule_version(1, 2, …)`（版 2 がある）、`new_rule_version(3, 4, …)`（版 3 が無い）、CSV に `default,122445644,,contact,person,,,owner,,deal_day`（版 1 にある）を足した写し → `duplicate_rule`、CSV の `event_type` を `xyz` にした写し、見出しの `once_per` を `once` にした写し。
12. `new_rule_version(1, 3, …, true)` → `activated=1`、`funnel.rule_version` が `3`。

**CLI**: 9 を `stage-map-version --base 1 --new 2 --file …` で流すと出力 `copied=32 added=2 activated=0`・終了コード 0。11 の 1 つ目は終了コード 1。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る。**既存のテスト（RL01〜RL08）の期待値を変えずに通る**（落ちたら直さずに PR を下書きにして質問）。
3. 次を流して、最後の行が `2027-01-13|m-002|u-fs-1|2|0|0|0|0|0|0|0|0`:
   ```sh
   cargo run -q --bin rikurozi_ops -- --now 2027-01-14T03:00:00Z load-sample --db data/rikurozi_ops/rl16.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-14T03:00:00Z ingest --db data/rikurozi_ops/rl16.db --file src/rikurozi_ops/fixtures/ingest/rl04.jsonl
   cargo run -q --bin rikurozi_ops -- --now 2027-01-14T03:00:00Z ingest --db data/rikurozi_ops/rl16.db --file src/rikurozi_ops/fixtures/ingest/rl05.jsonl
   cargo run -q --bin rikurozi_ops -- --now 2027-01-14T03:00:00Z derive-events --db data/rikurozi_ops/rl16.db
   cargo run -q --bin rikurozi_ops -- query --db data/rikurozi_ops/rl16.db "SELECT * FROM ops_v_member_daily_metrics WHERE day='2027-01-13' AND member_id='m-002'"
   ```
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」と RL03 の仕様書以外が出ない。既存のマイグレーションのファイルに差分が無い。

## やらないこと

- 定義の消えたステージの対応を推測で決めること（行は人から聞いてから足す）。
- 回の結果（RL02 の `ops_v_batch_outcomes`）から CS の流れの取引を外すこと（CS の流れの取引は配布の回に入らないため。入っていたら RL13 で件数を見て別に決める）。
- アポを数える日・商談実施の決まりを変えること（決定 §5 項目 9・10 は今のまま）。

## 分からないとき

README の「分からないとき」に従う。
