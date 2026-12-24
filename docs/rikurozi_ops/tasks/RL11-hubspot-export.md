# RL11: 受け渡しの HubSpot のファイルを取り込みの形（JSONL）に変換する

- ブランチ: `task/RL11-hubspot-export`（`origin/main` から）
- 前提: RL03 がマージ済み（済み。書き出す形は RL03 の入力の形）
- 外部サービス: **触らない**（ネットワークに出ない。読むのは手元のファイルだけ）
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)。決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §2.2 項目 2〜4・§5 項目 3〜5（2026-12-18 オーナー: おすすめどおり）。2026-12-18 オーナー決定: 読む期間は 2026-09 から。読み取り専用の鍵は発行せず、HR_HR を操作している別のセッションがファイルにして出す
- 受け渡しの形: [`data-request.md`](../data-request.md)（依頼文の案と、ファイルの形の決まり）。この仕様の入力は、その 3 章の `hubspot/` のディレクトリ

## 目的

1 月のモック版に本物のデータを入れるため、別のセッションが出した HubSpot のファイル（取引・ステージと担当の履歴・許可した項目・通話・関連の ID）を、RL03 の `ingest` に渡せる JSONL にする。手元で人が流す。

- このタスクは API を呼ばない。鍵・環境変数も使わない。テストはサンプルのファイルだけで確かめる。
- 期間は受け渡しの側が決める（`manifest.json` の `since`・`until`。初回は 2026-09-01 から）。変換は期間で絞らない。
- 設計 §6.9 の「新しく読む所を作らない」は守られる（読むのは受け渡しのファイルだけ）。本番で共有の読み口ができたら、この変換は要らなくなる。

### 個人情報（決定: §5 項目 5）

- 取引名・会社名は出さない。取り込みの名前は `deal-{ID}`・`company-{ID}` にする。受け渡しのファイルに名前があっても読まない。
- 通話の相手番号は **末尾 9 桁** にして出す（受け渡しの側でもそうしてあるが、もう一度かける）。通話の本文は読まない。
- 書き出したファイルは `data/rikurozi_ops/` の下に置く（コミットしない）。エラーとログに値を出さない（ファイル名・ID・件数だけ）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/hubspot_export.rs` | 新規。変換 |
| `src/rikurozi_ops/mod.rs` | `pub mod hubspot_export;`・`#[cfg(test)] mod tests_rl11;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `hubspot-export` を足す |
| `src/rikurozi_ops/fixtures/hubspot_export/` | 新規。下の「サンプル」の 10 個のファイル |
| `src/rikurozi_ops/tests_rl11.rs` | 新規 |

依存は足さない（`serde_json` は既にある）。HR_HR の `src/hubspot/` は読まない・変えない。

## やること

### 1. 変換する（`hubspot_export.rs`、`pub fn export_dir(in_dir: &Path, out: &mut dyn Write) -> anyhow::Result<ExportSummary>`）

- 入力は受け渡しのディレクトリ（[`data-request.md`](../data-request.md) 3.2 の形）。`manifest.json` が無い・`format` が 1 でないときはエラー。各ファイルは名前の順に読む。JSON として読めないときはエラー（ファイル名だけ出す）。
- `manifest.json` の `counts.deals` が `deals-batch-*.json` の `results` の合計と、`counts.calls` が `calls-search-*.json` の `results` の合計と合わないときはエラー「manifest の件数と合いません（deals / calls）」（途中で切れた受け渡しを取り込まない）。
- 同じ取引 ID が 2 つの `deals-batch` に出たら、名前の順で後のファイルのものを使う。同じ通話 ID が 2 回出たら最初のものを使う（Search を期間で分けたときの重なり）。
- 受け渡しの側が出し忘れても取り込みに入らないよう、読む項目を決めておく: 取引の `properties` は下の「許可した項目」と `pipeline`・`dealstage`・`createdate`・`hs_lastmodifieddate`・`hubspot_owner_id` だけ、`propertiesWithHistory` は下の「履歴を読む項目」だけを読み、ほかのキー（`dealname` など）は読まない。通話の `hs_call_to_number` は `tail9` をもう一度かける（`pub fn tail9(s: &str) -> Option<String>`: 数字だけを取り出し、9 桁以上なら末尾 9 桁、足りなければ None）。
- **許可した項目**（RL03 と RL16 の許可リスト）: `contract_type`・`number_of_sales`・`shoudanzokusei`・`hs_object_source`・`hs_object_source_detail_1`・`aposyutokubi`・`bpo_appo_date`・`contract_start_date`・`scheduled_business_meeting_date`。
- **履歴を読む項目**: `dealstage`・`pipeline`・`hubspot_owner_id`・`consultant`・`aposyutokusya`・`bpo_26`・`bpo_56`・`bpo_51`・`nitteigiri`・`shoudanzokusei`・`aposyutokubi`・`bpo_appo_date`。
- 出す行の順: 会社（ID の数値の昇順）→ 取引 → 取引の履歴 → 取引のつながり → 通話（どれも ID の数値の昇順）。1 行 = RL03 の 1 レコード。キーの順は問わない（テストは JSON の値で比べる）。
- **取引**: `deals-batch-*.json` の結果のうち、`properties.pipeline` が manifest の `pipelines` にあるもの（無ければ数えて `excluded_deals`、行を出さない）。
  - `{"source":"hubspot","object_type":"deal","external_id":ID,"source_updated_at":hs_lastmodifieddate,"data":{...}}`
  - `data`: `name` = `deal-{ID}`、`pipeline`、`stage` = `dealstage`、`created_at` = `createdate`、`owner_id` = `hubspot_owner_id`（空文字か無ければ null）、`company_id`（下）、`properties`（許可した項目のうち、応答の `properties` にキーがあるものだけ。空文字は null）。
  - `company_id`: `assoc-deals-companies` の行で、`associationTypes` に `typeId` が 5 のものがあればその会社、無ければ ID の数値がいちばん小さい会社。無ければ null。
- **会社**: 出した取引の `company_id` に出てくる会社だけ。`{"source":"hubspot","object_type":"company","external_id":ID,"data":{"name":"company-{ID}"}}`（`source_updated_at` は付けない）。
- **取引の履歴**: 出した取引ごとに 1 行（履歴が空でも出す）。`source_updated_at` は取引と同じ。`data` は `stages`・`roles`・`properties` の 3 つ（空なら `[]`・`{}`）。
  - `stages`: `propertiesWithHistory.dealstage` を時刻の昇順にした各 `{pipeline, stage: value, entered_at: timestamp}`。`pipeline` は (1) そのステージ ID が `pipelines.json` のどれかのパイプラインにあればそのパイプライン、(2) 無ければ（定義の消えたステージ）`propertiesWithHistory.pipeline` のうち、時刻が「そのステージの時刻 + 5 秒」以前で最新の値、(3) それも無ければ `unknown`。
  - `roles`: 履歴のキー `hubspot_owner_id`・`consultant`・`aposyutokusya`・`bpo_26`・`bpo_56` ごとに、時刻の昇順の `[{owner_id, at}]`（値が空文字なら `owner_id` は null）。履歴が無いキーは出さない。
  - `properties`: `bpo_51`・`nitteigiri`・`shoudanzokusei`・`aposyutokubi`・`bpo_appo_date` ごとに、時刻の昇順の `[{value, at}]`（空文字は null）。履歴が無いキーは出さない。
- **取引のつながり**: `assoc-deals-deals` の組 (A, B) のうち、両方が出した取引で、B のパイプラインが `accounting_pipelines` にあり、A のパイプラインが無いもの → `{"source":"hubspot","object_type":"deal_link","external_id":"A:B:accounting","data":{"from_deal_id":"A","to_deal_id":"B","link_type":"accounting"}}`。同じ組は 1 行。ほかの組は出さない。
- **通話**: `calls-search-*.json` の結果ごと。`{"source":"hubspot","object_type":"call","external_id":ID,"source_updated_at":hs_lastmodifieddate,"data":{...}}`
  - `hs_call_direction` が `OUTBOUND` でない通話は出さない（数えて `skipped_calls`。その通話の関連は `dropped_deal_refs` に数えない）。
  - `data`: `occurred_at` = `hs_timestamp`、`direction` = `hs_call_direction`、`owner_id`（空なら null）、`duration_ms`（`hs_call_duration` を整数にしたもの。空・読めなければキーを出さない）、`to_number`（`tail9` にかけたもの。無ければ null）、`deal_ids`（`assoc-calls-deals` の取引のうち出した取引、ID の数値の昇順の文字列）、`contact_deal_ids`（`assoc-calls-contacts` のコンタクトごとの `assoc-contacts-deals` の取引の和のうち出した取引、重複なし、昇順）。
  - 出していない取引（パイプラインが対象外・読めなかった）を指す関連は捨て、その数を `dropped_deal_refs` に数える（`deal_ids` と `contact_deal_ids` の両方。同じ取引が両方に出たら 2 と数える）。
  - 本文（`body`）は出さない。
- `ExportSummary`（CLI の出力）: `companies=N deals=N deal_histories=N deal_links=N calls=N dropped_deal_refs=N excluded_deals=N skipped_calls=N`。

### 2. CLI

- `hubspot-export --in DIR --out FILE`: `FILE` が既にあればエラー（上書きしない）。出力は `ExportSummary` の 1 行。`--db` は取らない（DB を使わない）。
- 流し方（[`data-request.md`](../data-request.md) 5 章と同じ。値は例）:
  ```sh
  cargo run -q --bin rikurozi_ops -- hubspot-export --in ~/rikurozi-ops-handoff/<日>/hubspot --out data/rikurozi_ops/jsonl/<日>-hubspot.jsonl
  cargo run -q --bin rikurozi_ops -- ingest --file data/rikurozi_ops/jsonl/<日>-hubspot.jsonl
  ```
  （履歴は HubSpot が 1 件あたり新しい順に 20 件までしか返さない。受け渡しを続けて取り込めば DB に積み上がる。RL03 は履歴を足すだけで消さない）

## サンプル（`src/rikurozi_ops/fixtures/hubspot_export/`。架空の値だけ）

`manifest.json`
```json
{"format":1,"since":"2027-01-01","until":"2027-01-07","pipelines":["default","21724969","22417753"],"accounting_pipelines":["22417753"],"fetched_at":"2027-01-08T00:00:00Z","counts":{"deals":4,"calls":2}}
```

`pipelines.json`
```json
{"results":[
 {"id":"default","label":"サンプルアポ前","stages":[{"id":"122445644","label":"サンプル接触"}]},
 {"id":"21724969","label":"サンプル商談","stages":[{"id":"52035886","label":"サンプルアポ日確定"},{"id":"52017683","label":"サンプル成約"}]},
 {"id":"22417753","label":"サンプル計上","stages":[{"id":"sample-acct-1","label":"サンプル計上1"}]},
 {"id":"99999999","label":"サンプル対象外","stages":[{"id":"sample-other-1","label":"サンプル対象外1"}]}
]}
```

`deals-batch-0001.json`（`propertiesWithHistory` は HubSpot と同じく新しい順）
```json
{"status":"COMPLETE","results":[
 {"id":"101","properties":{"pipeline":"21724969","dealstage":"52035886","createdate":"2027-01-04T01:00:00.000Z","hs_lastmodifieddate":"2027-01-07T09:00:00.123Z","hubspot_owner_id":"hs-901","aposyutokubi":"2027-01-06","shoudanzokusei":""},
  "propertiesWithHistory":{
   "dealstage":[{"value":"52035886","timestamp":"2027-01-06T03:00:00.000Z"},{"value":"old-stage-1","timestamp":"2027-01-05T02:00:00.000Z"},{"value":"122445644","timestamp":"2027-01-04T01:00:00.000Z"}],
   "pipeline":[{"value":"21724969","timestamp":"2027-01-06T03:00:00.000Z"},{"value":"default","timestamp":"2027-01-04T01:00:00.000Z"}],
   "hubspot_owner_id":[{"value":"hs-901","timestamp":"2027-01-04T01:00:00.000Z"}],
   "consultant":[{"value":"","timestamp":"2027-01-07T00:00:00.000Z"},{"value":"hs-903","timestamp":"2027-01-06T05:00:00.000Z"}],
   "aposyutokusya":[{"value":"hs-902","timestamp":"2027-01-06T03:00:01.000Z"}],
   "bpo_51":[{"value":"true","timestamp":"2027-01-05T02:00:00.000Z"}],
   "aposyutokubi":[{"value":"2027-01-06","timestamp":"2027-01-06T03:00:00.000Z"}]}},
 {"id":"102","properties":{"pipeline":"22417753","dealstage":"sample-acct-1","createdate":"2027-01-07T02:00:00.000Z","hs_lastmodifieddate":"2027-01-07T02:00:00.000Z","hubspot_owner_id":"hs-901"},
  "propertiesWithHistory":{"dealstage":[{"value":"sample-acct-1","timestamp":"2027-01-07T02:00:00.000Z"}]}},
 {"id":"103","properties":{"pipeline":"99999999","dealstage":"sample-other-1","createdate":"2027-01-02T00:00:00.000Z","hs_lastmodifieddate":"2027-01-03T00:00:00.000Z","hubspot_owner_id":"hs-902"},
  "propertiesWithHistory":{}},
 {"id":"104","properties":{"pipeline":"default","dealstage":"122445644","createdate":"2027-01-05T00:00:00.000Z","hs_lastmodifieddate":"2027-01-05T06:00:00.000Z","hubspot_owner_id":"","hs_object_source":"IMPORT","hs_object_source_detail_1":"サンプルリスト (1-50)"},
  "propertiesWithHistory":{"dealstage":[{"value":"122445644","timestamp":"2027-01-05T06:00:00.000Z"},{"value":"gone-stage","timestamp":"2027-01-05T00:00:00.000Z"}]}}
]}
```

`assoc-deals-companies-0001.json`
```json
{"status":"COMPLETE","results":[
 {"from":{"id":"101"},"to":[{"toObjectId":501,"associationTypes":[{"category":"HUBSPOT_DEFINED","typeId":341,"label":null}]},{"toObjectId":502,"associationTypes":[{"category":"HUBSPOT_DEFINED","typeId":5,"label":"Primary"}]}]},
 {"from":{"id":"102"},"to":[{"toObjectId":501,"associationTypes":[{"category":"HUBSPOT_DEFINED","typeId":341,"label":null}]}]}
]}
```

`assoc-deals-deals-0001.json`
```json
{"status":"COMPLETE","results":[
 {"from":{"id":"101"},"to":[{"toObjectId":102,"associationTypes":[{"category":"HUBSPOT_DEFINED","typeId":451,"label":null}]}]},
 {"from":{"id":"102"},"to":[{"toObjectId":101,"associationTypes":[{"category":"HUBSPOT_DEFINED","typeId":451,"label":null}]}]},
 {"from":{"id":"103"},"to":[{"toObjectId":101,"associationTypes":[{"category":"HUBSPOT_DEFINED","typeId":451,"label":null}]}]}
]}
```

`calls-search-0001.json`（受け渡しの側で番号を末尾 9 桁にした後のもの）
```json
{"total":2,"results":[
 {"id":"9001","properties":{"hs_timestamp":"2027-01-06T02:59:00.000Z","hs_call_direction":"OUTBOUND","hubspot_owner_id":"hs-902","hs_call_duration":"125000","hs_call_to_number":"312345678","hs_lastmodifieddate":"2027-01-06T03:10:00.000Z"}},
 {"id":"9002","properties":{"hs_timestamp":"2027-01-07T01:00:00.000Z","hs_call_direction":"OUTBOUND","hubspot_owner_id":"","hs_call_duration":"","hs_call_to_number":null,"hs_lastmodifieddate":"2027-01-07T01:05:00.000Z"}}
]}
```

`assoc-calls-deals-0001.json`: 9001 → [101]、9002 → [103]（v4 の形。`associationTypes` は何でもよい）。
`assoc-calls-contacts-0001.json`: 9001 → [801]、9002 → [802]。
`assoc-contacts-deals-0001.json`: 801 → [101, 104]、802 → [104]。

`hubspot_owners.csv`・`hubspot_stages.csv` はこのディレクトリに置かなくてよい（変換は読まない。RL10・RL13 が受け渡しのディレクトリから直接読む）。

## テスト（`tests_rl11.rs`）

テストはネットワークに出ない。写しは一時ディレクトリに `fixtures/hubspot_export/` を写してから直す。

**変換**
1. `export_dir(fixtures/hubspot_export)` の出力が次の 11 行（順も同じ。各行を JSON として読んで値で比べる）、戻り値が `companies=2 deals=3 deal_histories=3 deal_links=1 calls=2 dropped_deal_refs=1 excluded_deals=1 skipped_calls=0`:
   ```
   {"source":"hubspot","object_type":"company","external_id":"501","data":{"name":"company-501"}}
   {"source":"hubspot","object_type":"company","external_id":"502","data":{"name":"company-502"}}
   {"source":"hubspot","object_type":"deal","external_id":"101","source_updated_at":"2027-01-07T09:00:00.123Z","data":{"name":"deal-101","pipeline":"21724969","stage":"52035886","created_at":"2027-01-04T01:00:00.000Z","owner_id":"hs-901","company_id":"502","properties":{"aposyutokubi":"2027-01-06","shoudanzokusei":null}}}
   {"source":"hubspot","object_type":"deal","external_id":"102","source_updated_at":"2027-01-07T02:00:00.000Z","data":{"name":"deal-102","pipeline":"22417753","stage":"sample-acct-1","created_at":"2027-01-07T02:00:00.000Z","owner_id":"hs-901","company_id":"501","properties":{}}}
   {"source":"hubspot","object_type":"deal","external_id":"104","source_updated_at":"2027-01-05T06:00:00.000Z","data":{"name":"deal-104","pipeline":"default","stage":"122445644","created_at":"2027-01-05T00:00:00.000Z","owner_id":null,"company_id":null,"properties":{"hs_object_source":"IMPORT","hs_object_source_detail_1":"サンプルリスト (1-50)"}}}
   {"source":"hubspot","object_type":"deal_history","external_id":"101","source_updated_at":"2027-01-07T09:00:00.123Z","data":{"stages":[{"pipeline":"default","stage":"122445644","entered_at":"2027-01-04T01:00:00.000Z"},{"pipeline":"default","stage":"old-stage-1","entered_at":"2027-01-05T02:00:00.000Z"},{"pipeline":"21724969","stage":"52035886","entered_at":"2027-01-06T03:00:00.000Z"}],"roles":{"hubspot_owner_id":[{"owner_id":"hs-901","at":"2027-01-04T01:00:00.000Z"}],"consultant":[{"owner_id":"hs-903","at":"2027-01-06T05:00:00.000Z"},{"owner_id":null,"at":"2027-01-07T00:00:00.000Z"}],"aposyutokusya":[{"owner_id":"hs-902","at":"2027-01-06T03:00:01.000Z"}]},"properties":{"bpo_51":[{"value":"true","at":"2027-01-05T02:00:00.000Z"}],"aposyutokubi":[{"value":"2027-01-06","at":"2027-01-06T03:00:00.000Z"}]}}}
   {"source":"hubspot","object_type":"deal_history","external_id":"102","source_updated_at":"2027-01-07T02:00:00.000Z","data":{"stages":[{"pipeline":"22417753","stage":"sample-acct-1","entered_at":"2027-01-07T02:00:00.000Z"}],"roles":{},"properties":{}}}
   {"source":"hubspot","object_type":"deal_history","external_id":"104","source_updated_at":"2027-01-05T06:00:00.000Z","data":{"stages":[{"pipeline":"unknown","stage":"gone-stage","entered_at":"2027-01-05T00:00:00.000Z"},{"pipeline":"default","stage":"122445644","entered_at":"2027-01-05T06:00:00.000Z"}],"roles":{},"properties":{}}}
   {"source":"hubspot","object_type":"deal_link","external_id":"101:102:accounting","data":{"from_deal_id":"101","to_deal_id":"102","link_type":"accounting"}}
   {"source":"hubspot","object_type":"call","external_id":"9001","source_updated_at":"2027-01-06T03:10:00.000Z","data":{"occurred_at":"2027-01-06T02:59:00.000Z","direction":"OUTBOUND","owner_id":"hs-902","duration_ms":125000,"to_number":"312345678","deal_ids":["101"],"contact_deal_ids":["101","104"]}}
   {"source":"hubspot","object_type":"call","external_id":"9002","source_updated_at":"2027-01-07T01:05:00.000Z","data":{"occurred_at":"2027-01-07T01:00:00.000Z","direction":"OUTBOUND","owner_id":null,"to_number":null,"deal_ids":[],"contact_deal_ids":["104"]}}
   ```
2. 1 の出力を一時ファイルに書き、`migrate` だけ当てた DB に `ingest_file` → applied 11・rejected 0・pending_ref 0・errors 0。`ops_deal_stage_history` の取引 `104` の 1 行目の `pipeline` が `unknown`。通話 `9001` の `deal_id` は `101`・`deal_via` は `direct`、`9002` は `104`・`contact`（RL03 の決まり: 直接が 0 件でコンタクトの取引が 1 件）。
3. `manifest.json` を消した写しはエラー。`format` を 2 にした写しはエラー。`deals-batch-0001.json` を壊した（`{` だけにした）写しはエラーで、文に `deals-batch-0001.json` を含む。
4. 出力のどの行にも `dealname` のキーが無い（`data` の中も）。
5. 受け渡しの出し忘れ: サンプルの写しで、取引 `101` の `properties` に `"dealname":"サンプル名"`・`"phone":"0312345678"` を、`propertiesWithHistory` に `"dealname":[{"value":"サンプル名","timestamp":"2027-01-04T01:00:00.000Z"}]` を足し、通話 `9001` の `hs_call_to_number` を `"+81-3-1234-5678"` にする → 出力は 1 と同じ 11 行（取引の名前は `deal-101`、`to_number` は `"312345678"`）。
6. 件数: 写しの `manifest.json` の `counts.calls` を 3 にするとエラー（文に `calls` を含む）。`counts.deals` を 5 にするとエラー（文に `deals` を含む）。
7. 重なり: 写しに `calls-search-0002.json`（`9001` だけ、`hs_timestamp` を `2027-01-06T04:00:00.000Z` にしたもの）を足し、`counts.calls` を 3 にする → 通話の行は 2 つで、`9001` の `occurred_at` は `2027-01-06T02:59:00.000Z`（最初のもの）。写しに `deals-batch-0002.json`（取引 `104` を `dealstage` `sample-later` にしたもの）を足し、`counts.deals` を 5 にする → 取引 `104` の行の `stage` が `sample-later`、取引の行は 3 つのまま。
8. `tail9`: `"+81-3-1234-5678"` → `Some("312345678")`、`"0312345678"` → `Some("312345678")`、`"123"` → `None`、`""` → `None`。
9. 写しで通話 `9002` の `hs_call_direction` を `INBOUND` にする → 通話の行は `9001` だけ、戻り値の `skipped_calls=1`、`dropped_deal_refs=0`（`9002` の関連は数えない）。

**CLI**: `hubspot-export --in fixtures/hubspot_export --out <一時ファイル>` の出力が `companies=2 deals=3 deal_histories=3 deal_links=1 calls=2 dropped_deal_refs=1 excluded_deals=1 skipped_calls=0`・終了コード 0。同じ `--out` でもう一度流すと終了コード 1。`--in` に `manifest.json` の無いディレクトリを渡すと終了コード 1。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。
3. `cargo run -q --bin rikurozi_ops -- hubspot-export --in src/rikurozi_ops/fixtures/hubspot_export --out data/rikurozi_ops/rl11.jsonl` の出力が `companies=2 deals=3 deal_histories=3 deal_links=1 calls=2 dropped_deal_refs=1 excluded_deals=1 skipped_calls=0`。続けて `ingest --db data/rikurozi_ops/rl11.db --file data/rikurozi_ops/rl11.jsonl` で applied 11。
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が出ない。`fixtures/` の外に `.json`・`.jsonl` を足していない。
5. **本物の受け渡しで流した結果は PR に貼らない**（件数も含め、社内の数字を公開のリポジトリに出さない）。

## やらないこと

- HubSpot の API を呼ぶこと。鍵・環境変数を読むこと。
- 取引名・会社名・通話の本文を出すこと。
- 期間で絞ること（受け渡しの側で決まっている）。
- HR_HR のアプリの HubSpot の関所（`src/hubspot/`）につなぐこと。

## 分からないとき

README の「分からないとき」に従う。受け渡しのファイルの形が [`data-request.md`](../data-request.md) と違う所に当たったら、推測で埋めずに質問として残す（サンプルの形はこの仕様書が正。形を変えるときは `data-request.md` と同じ PR で直す）。
