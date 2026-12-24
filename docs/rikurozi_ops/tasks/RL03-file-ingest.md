# RL03: ファイルからの取り込み（raw → core、異常・再送の扱い）

- ブランチ: `task/RL03-file-ingest`
- 前提: RL01 がマージ済み（RL02 とは独立。どちらが先でもよい）
- 外部サービス: **触らない**（入力は手元の JSONL ファイルだけ。HubSpot・Zoom から読む処理は後の別タスク）
- マイグレーション番号: `0003`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.2・§3.3・§3.4・§6.1

## 目的

HubSpot・Zoom Phone から取った記録を、決まった形の JSONL ファイルにして読み込み、raw（元の JSON）に残してから core（取引・役割・活動など）に反映する。
異常な行・訂正・再送・古い更新・参照先が後から来る場合を、件数と中身の両方で決まったとおりに扱う（レビュー指摘 必-3・必-4）。
後で HubSpot・Zoom から読む処理を作るときは、この形のファイル（またはこの形のレコード）を作るだけで済むようにする。その処理は Zoom・HubSpot を新しく呼ばず、HR_HR の中の共有の読み口から書き出す（設計 §6.9）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0003_ingest.sql` | 新規。表 6 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/ingest.rs` | 新規。読み込み・検査・反映・再処理 |
| `src/rikurozi_ops/fixtures/ingest/batch1.jsonl` | 新規。架空 |
| `src/rikurozi_ops/fixtures/ingest/batch2.jsonl` | 新規。架空 |
| `src/rikurozi_ops/fixtures/ingest/batch3.jsonl` | 新規。架空（参照待ちの版・マイクロ秒・訂正） |
| `src/rikurozi_ops/mod.rs` | `pub mod ingest;` と `#[cfg(test)] mod tests_rl03;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `ingest`・`reprocess` を足す |
| `src/rikurozi_ops/tests_rl03.rs` | 新規 |

## やること

### 1. 表（`0003_ingest.sql`）

- `ops_ingest_runs`: run_id INTEGER PK / file_name TEXT NOT NULL（パスでなくファイル名だけ）/ started_at TEXT NOT NULL / finished_at TEXT NULL / lines_total・applied・rejected・pending_ref・stale・errors INTEGER NOT NULL DEFAULT 0。
- `ops_ingest_errors`: run_id INTEGER NOT NULL FK / line_no INTEGER NOT NULL / error_code TEXT NOT NULL / PK (run_id, line_no)。**行の中身は書かない**（理由コードだけ）。
- `ops_raw_links`: raw_id INTEGER NOT NULL FK → ops_raw_records / core_table TEXT NOT NULL CHECK IN (`ops_companies`,`ops_deals`,`ops_deal_stage_history`,`ops_deal_roles`,`ops_deal_links`,`ops_deal_properties`,`ops_deal_property_history`,`ops_activities`) / core_key TEXT NOT NULL / PK (raw_id, core_table, core_key)。raw から core をたどる表。`core_key` は主キーの値を `|` でつないだ文字列（例 `ops_deals` なら `12`、`ops_deal_roles` なら `12|owner|2027-01-10T00:00:00Z`）。
- `ops_deal_properties`: deal_id INTEGER NOT NULL FK / name TEXT NOT NULL / value TEXT NULL / PK (deal_id, name)。取引の項目のうち許可した名前の **今の値**。
- `ops_deal_property_history`: deal_id INTEGER NOT NULL FK / name TEXT NOT NULL / value TEXT NULL / changed_at TEXT NOT NULL / PK (deal_id, name, changed_at)。許可した名前の **変更履歴**（足すだけで消さない）。
- `ops_raw_pending`: raw_id INTEGER PK FK → ops_raw_records（受理した版の行）/ payload_json TEXT NOT NULL（参照待ちの版。部分の更新を重ねたもの）/ source_updated_at TEXT NULL / error_code TEXT NOT NULL（`missing_deal` / `missing_company`）/ first_run_id INTEGER NOT NULL FK → ops_ingest_runs / fetched_at TEXT NOT NULL。受理した版がある記録に来た、参照先がまだ無い新しい版（記録ごとに 1 つ。設計 §3.2、PR #602 レビュー 必-2）。

すべて `STRICT`。

### 2. 入力の形（1 行 = 1 レコードの JSON）

```json
{"source":"hubspot","object_type":"deal","external_id":"ing-d-1","source_updated_at":"2027-01-10T00:00:00Z","data":{...}}
```

- 必須: `source`（文字列）、`object_type`（文字列）、`external_id`（空でない文字列）、`data`（オブジェクト）。`source_updated_at` は任意。
- 時刻の形: `YYYY-MM-DDTHH:MM:SSZ`、または秒の後ろに小数（1〜9 桁）が付いたもの（HubSpot はミリ秒を付ける）。それ以外は不正。この関数は `ingest.rs` の中に置く（`time.rs` は変えない）。
  - core の時刻（`occurred_at`・`created_at`・`entered_at` など）は小数を切り捨てて `YYYY-MM-DDTHH:MM:SSZ` にそろえる。
  - `source_updated_at` は小数を **6 桁（マイクロ秒）** にそろえて `YYYY-MM-DDTHH:MM:SS.ffffffZ` で持つ（足りなければ 0 を足し、7 桁目以降は切り捨て。小数が無ければ `.000000`）。新しいかどうかはこの文字列で比べる（PR #602 レビュー 必-2）。
- 受け付ける組と `data` の項目（★ = 必須。初めての取り込みで必須、2 回目以降は省略可。省略した項目は既存の値を残す）:

| source | object_type | external_id | data の項目 | 反映先 |
|---|---|---|---|---|
| hubspot | company | HubSpot の会社 ID | `name`★ | `ops_companies`（`hubspot_company_id` = external_id） |
| hubspot | deal | HubSpot の取引 ID | `name`★、`pipeline`★、`stage`★、`created_at`★（時刻）、`owner_id`（文字列 / null）、`company_id`（会社の external_id / null）、`properties`（オブジェクト） | `ops_deals`（`hubspot_deal_id` = external_id）、`ops_deal_properties` |
| hubspot | deal_history | HubSpot の取引 ID | `stages`（配列 `{pipeline, stage, entered_at}`）、`roles`（オブジェクト `{役割: [{owner_id, at}]}`）、`properties`（オブジェクト `{名前: [{value, at}]}`） | `ops_deal_stage_history`、`ops_deal_roles`、`ops_deal_property_history` |
| hubspot | deal_link | `{from}:{to}:{link_type}` | `from_deal_id`★・`to_deal_id`★（取引の external_id）、`link_type`★ | `ops_deal_links`（source `hubspot`） |
| hubspot | call | HubSpot の通話 ID | `occurred_at`★、`direction`★（`OUTBOUND`/`INBOUND`）、`owner_id`、`duration_ms`（整数）、`disposition`（ラベルの文字列）、`to_number`、`deal_ids`（通話に直接付いた取引の external_id の配列）、`contact_deal_ids`（通話のコンタクトに付いた取引の external_id の配列）、`body` | `ops_activities`（source `hubspot`、`activity_type='call'`）、`ops_activity_bodies` |
| zoom_phone | call_log | Zoom の通話ログ ID | `start_time`★、`direction`★（`outbound`/`inbound`）、`user_id`（Zoom Phone のユーザー）、`duration`（秒の整数）、`result`（文字列）、`callee_number`、`caller_number` | `ops_activities`（source `zoom_phone`） |

- 値の変換:
  - `owner_id` → `ops_member_identities`（source `hubspot_owner`）で `member_id`。無ければ NULL（**推測で人に当てない**。参照待ちにもしない）。`user_id` は source `zoom_phone_user` で同じ。
  - 取引の `properties` は許可した名前（`contract_type`・`number_of_sales`・`shoudanzokusei`・`hs_object_source`・`hs_object_source_detail_1`・`aposyutokubi`・`bpo_appo_date`・`contract_start_date`・`scheduled_business_meeting_date`（最後の 2 つは 2026-12-18 RL16 で追加））だけを `ops_deal_properties` に入れ、ほかは捨てる。`number_of_sales` は数字だけの文字列か整数（それ以外は不正）。値は文字列で持つ。
  - `deal_history.roles` のキーと `ops_deal_roles.role`: `hubspot_owner_id`→`owner`、`consultant`→`consultant`、`aposyutokusya`→`appointment_setter`、`bpo_26`→`bpo_appointment_setter`、`bpo_56`→`contact_recorder`。ほかのキーは捨てる。`owner_id` が null の要素は「空にした」変更として `member_id`・`external_owner_id` が NULL の行にする。
  - `deal_history.properties` の許可した名前は `bpo_51`・`nitteigiri`・`shoudanzokusei`・`aposyutokubi`・`bpo_appo_date`。ほかは捨てる（取得日の 2 つは RL04 のアポの持ち主を決めるのに使う。設計 §6.3）。
  - 通話の `call_result`: HubSpot の `disposition` は `接続済み`→`connected`、`応答なし`→`no_answer`、`話し中`→`busy`、`留守録`・`伝言`→`voicemail`、それ以外・無し→`other`。Zoom の `result` は `Auto Recorded`→`connected`、`No Answer`→`no_answer`、`Busy`→`busy`、`Voicemail`→`voicemail`、それ以外・無し→`other`。
  - `duration_sec`: HubSpot は `duration_ms / 1000`（切り捨て）、Zoom は `duration`。負は不正。
  - `counterpart_tail`: 外向きは相手（HubSpot `to_number`、Zoom `callee_number`）、内向きは Zoom の `caller_number`（HubSpot の内向きは NULL）の **数字だけ** を取り出した末尾 9 桁。9 桁に足りなければ NULL。
  - `occurred_date` は日本時間の業務日（`time::jst_date`）。
  - 通話の取引と `deal_via`（設計 §3.4）: `deal_ids` が 1 件ならその取引で `direct`。`deal_ids` が 0 件・無しで、`contact_deal_ids` がちょうど 1 件ならその取引で `contact`。それ以外（どちらかが 2 件以上、両方 0 件）は取引も `deal_via` も NULL（どれか 1 つに決めない）。Zoom Phone の活動は取引も `deal_via` も NULL（RL04 の照合で付く）。
  - `body` は `ops_activity_bodies` に入れる（空文字・無しなら入れない）。

### 3. 1 行の扱い（設計 §3.2 の表をそのまま実装する）

行の番号は 1 から。空行は飛ばして番号だけ進める（`lines_total` には数えない）。

| 状態 | raw | core | 数え方 | `ops_ingest_errors` |
|---|---|---|---|---|
| JSON として読めない | 入れない | 変えない | errors | `invalid_json` |
| 必須の 4 項目が無い・型が違う | 入れない | 変えない | errors | `missing_field` |
| 受け付けない (source, object_type) | 入れない | 変えない | errors | `unsupported_type` |
| ★ の項目が無い（下の「★ を確かめる版」で見る）、値が不正（時刻の形・許可されない値・負の数・null にできない項目に null） | 既存が無い・`rejected` なら `rejected` で保存（`error_code` に理由）。既存が `applied` か `pending_ref` なら **raw も core も `ops_raw_pending` も変えない**（不正な版で参照待ちの完全な版を消さない。設計 §3.2） | 変えない | rejected | 同じ理由コード（`missing_required` / `invalid_time` / `invalid_value` / `null_not_allowed`） |
| 参照先（取引・会社）が無い（`applied` の raw が無い） | `pending_ref` で保存（`error_code` = `missing_deal` / `missing_company`）。既存が `pending_ref` なら、その `payload_json` の `data` に重ねた版で保存する（重ね方は下の `ops_raw_pending` と同じ。`properties` は名前ごと） | 変えない | pending_ref | 書かない |
| 参照先が無い（`applied` の raw がある） | raw は変えず、`ops_raw_pending` に置く（既にあれば下の「重ねる」） | 変えない | pending_ref | 書かない |
| `ops_raw_pending` がある記録に、それより新しい版（参照先があってもなくても） | `ops_raw_pending` の `payload_json` の `data` に項目ごとに重ねる（新しい版にある項目で上書き、無い項目は前の値を残す）。`source_updated_at` を新しい方にする。重ねた結果の参照先がそろえばその場で反映（下の行） | そろえば反映 | そろえば applied、そろわなければ pending_ref | 書かない |
| `source_updated_at` が既存の raw（`ops_raw_pending` があればその版）より古い | 変えない | 変えない | stale | 書かない |
| 上のどれでもない | 上書きして `applied`、`error_code` は NULL。`ops_raw_pending` があれば消す | 反映 | applied | 書かない |

- 「既存より古い」は、既存の raw が `applied` か `pending_ref` で（`ops_raw_pending` があればその版と）、両方に `source_updated_at` があるときだけ比べる（`rejected` の raw とは比べない）。どちらかが無ければ新しいものとして扱う。同じ時刻（マイクロ秒まで同じ）は後に届いた方を新しいとして扱う（上書き）。
- ★ を確かめる版: `applied` の raw が無い記録では、既存の `pending_ref` の raw があればその `data` に今の行を重ねた版、無ければ今の行で ★ を確かめる（参照待ちの完全な版に部分の更新が来ても `missing_required` にしない）。`applied` の raw がある記録では ★ を求めない。
- `deal_link` の `external_id` は `data` の `{from_deal_id}:{to_deal_id}:{link_type}` と同じでなければ `rejected`（`invalid_value`）。つながりを外す（消す）入力は扱わない（下の「やらないこと」）。
- raw の `fetched_at` は、その版を取り込んだ回の `now`。参照待ちの版（`pending_ref` の raw・`ops_raw_pending`）を後の回で反映したときは、その版を最後に保存した（重ねた）回の `now` のまま（反映した回の `now` にしない）。
- 反映:
  - 入力に **無い** 任意の項目は core の既存の値を残す。**null と書かれた** 任意の項目は空（NULL）にする。`properties` の中も同じ（無い名前は残す、null は値を NULL にする）。
  - 履歴（`deal_history`）・つながり（`deal_link`）は足すだけ（`INSERT OR IGNORE`）。元が新しい順に件数を切って返すので、入力に無い古い履歴は **消さない**。
  - 反映した core の行は `ops_raw_links` に記録する。`ops_activities` はあわせて `raw_id` も書く。
  - 1 行の反映（raw の保存と core の反映）は 1 トランザクション。途中で失敗したらその行は何も残さない。
  - 訂正で活動の `occurred_at`・`counterpart_tail`・`member_id` のどれかが変わったら、同じトランザクションでその活動が入っている `ops_call_matches` の行（Zoom 側・HubSpot 側のどちらでも）を消す。照合のやり直しは RL04 の `match_calls`（設計 §3.4、PR #602 レビュー 直-2）。3 つとも同じなら消さない。
- 行を読み終えたら、`pending_ref` の raw と `ops_raw_pending` の版（今回のものに限らない）を `raw_id` の順に反映し直す。1 周で 1 件以上 `applied` になったらもう 1 周、増えなくなったら終える。`ops_raw_pending` の版は、受理した版より新しいときだけ反映して raw を置き換え、`ops_raw_pending` の行を消す（古ければ反映せずに消す）。
- `ops_ingest_runs` の件数は、その回に読んだ行の **最後の状態** で数える（例: 参照待ちになったが、最後の反映し直しで `applied` になった行は applied。参照待ちの版に重ねた行は、その版が最後に反映されたら applied）。前の回からの `pending_ref` が反映されても、この回の件数には入れない。
  - 「最後の状態」で数えるのは、版が受理した raw・参照待ちの版に入った（重ねた）行だけ。`rejected`・`stale`・`errors` の行は、その行の結果のまま数える（後の行で記録の状態が変わっても数え直さない）。
  - これで、その回の `rejected` と `errors` の合計は、その回の `ops_ingest_errors` の行数と同じになる。

### 4. 関数と CLI

- `pub fn ingest_file(conn: &mut Connection, path: &Path, now: &str) -> anyhow::Result<IngestSummary>`（`IngestSummary` は `run_id` と 6 つの件数）。ファイルが開けない・`now` の形が違うときはエラーで、`ops_ingest_runs` に何も残さない。
- `pub fn reprocess(conn: &mut Connection, now: &str) -> anyhow::Result<usize>`: `pending_ref` と `ops_raw_pending` の反映し直しだけ（上の周回と同じ）。`applied` になった件数を返す。
- CLI:
  - `ingest [--db PATH] --file PATH`: `migrate` してから `ingest_file`。`run=N lines=N applied=N rejected=N pending_ref=N stale=N errors=N` を 1 行出す。errors や rejected があっても終了コード 0（取り込み自体は終わっている）。ファイルが開けないときは 1。
  - `reprocess [--db PATH]`: `applied=N` を 1 行。
- エラーの文言・ログに、入力の中身（名前・番号・本文）を出さない。出すのは行の番号・理由コード・ID だけ。

### 5. サンプル（架空。`fixtures/ingest/`）

RL01 の `load_sample` の上に流す前提（メンバー・ID の対応表を使う）。

**`batch1.jsonl`**（12 行）

| 行 | 内容 | 期待 |
|---|---|---|
| 1 | hubspot company `ing-c-1`、name `架空商事`、updated `2027-01-10T00:00:00Z` | applied |
| 2 | hubspot call `ing-call-1`、occurred `2027-01-11T01:00:00.123Z`、OUTBOUND、owner `hs-owner-002`、duration_ms 65000、disposition `接続済み`、to_number `00-0000-0001`、deal_ids [`ing-d-1`]、body `架空の通話メモ` | いったん pending_ref（`missing_deal`）→ 最後に applied |
| 3 | hubspot deal `ing-d-1`、name `架空商事_本社`、pipeline `default`、stage `appointmentscheduled`、created `2027-01-10T00:00:00Z`、owner `hs-owner-002`、company `ing-c-1`、properties {`contract_type`: `FS-新規契約`, `number_of_sales`: `1`, `unknown_prop`: `x`}、updated `2027-01-10T00:00:00Z` | applied |
| 4 | `{not json` | errors `invalid_json` |
| 5 | zoom_phone call_log、`external_id` が無い | errors `missing_field` |
| 6 | zoom_phone call_log `zl-2`、start `2027-01-11T01:00:30Z`、outbound、user `zp-user-002`、duration 65、result `Auto Recorded`、callee `00000000001` | applied |
| 7 | zoom_phone call_log `zl-3`、start `2027/01/11 10:00`、outbound、user `zp-user-003`、result `No Answer` | rejected `invalid_time` |
| 8 | zoom_phone call_log `zl-4`、start `2027-01-11T02:00:00Z`、outbound、user `zp-user-999`、result `No Answer`、callee `0000000002` | applied（member_id NULL） |
| 9 | hubspot deal_history `ing-d-1`、stages [{`default`,`appointmentscheduled`,`2027-01-10T00:00:00Z`},{`default`,`1435377571`,`2027-01-11T01:05:00Z`}]、roles {`hubspot_owner_id`:[{`hs-owner-002`,`2027-01-10T00:00:00Z`}], `unknown_role`:[{`hs-owner-001`,`2027-01-10T00:00:00Z`}]}、properties {`bpo_51`:[{`true`,`2027-01-11T01:06:00Z`}]}、updated `2027-01-11T02:00:00Z` | applied |
| 10 | hubspot deal_link `ing-d-1:ing-d-2:accounting`、from `ing-d-1`（元の取引）、to `ing-d-2`（計上の取引）、link_type `accounting`（向きは設計 §3.3） | pending_ref（`missing_deal`、この回では解けない） |
| 11 | hubspot call `ing-call-2`、occurred `2027-01-11T03:00:00Z`、direction `SIDEWAYS` | rejected `invalid_value` |
| 12 | source `slack`、object_type `message` | errors `unsupported_type` |

**`batch2.jsonl`**（6 行。batch1 の後に流す）

| 行 | 内容 | 期待 |
|---|---|---|
| 1 | hubspot deal `ing-d-1`、stage `1435377571`、updated `2027-01-09T00:00:00Z`（既存より古い） | stale |
| 2 | hubspot deal `ing-d-1`、stage `1366400580`、owner_id **null**、updated `2027-01-12T00:00:00Z`（name・pipeline・created_at・company_id・properties は書かない） | applied |
| 3 | hubspot deal `ing-d-2`、name `架空商事_計上`、pipeline `22417753`、stage `sample-stage-acct-1`、created `2027-01-12T00:00:00Z`、updated `2027-01-12T00:00:00Z` | applied（あわせて batch1 行 10 のつながりが applied になる。この回の件数には入れない） |
| 4 | zoom_phone call_log `zl-3`（訂正）、start `2027-01-11T01:30:00Z`、outbound、user `zp-user-003`、result `No Answer`、callee `0000000003` | applied |
| 5 | zoom_phone call_log `zl-2`、start `2027-01-11T01:00:30Z`、direction `sideways` | rejected `invalid_value`（既存が applied なので raw も core も変えない） |
| 6 | hubspot deal `ing-d-1`、properties {`number_of_sales`: null}、updated `2027-01-12T00:00:00Z`（同じ時刻） | applied |

**`batch3.jsonl`**（8 行。batch2 の後に流す。参照待ちの版・マイクロ秒・訂正・コンタクト経由。PR #602 レビュー 必-2・必-4・直-2）

| 行 | 内容 | 期待 |
|---|---|---|
| 1 | hubspot deal `ing-d-1`、stage `1435377571`、company `ing-c-9`（まだ無い）、updated `2027-01-13T00:00:00.000001Z` | 受理した版があるので `ops_raw_pending` へ（`missing_company`）。core は変えない → 最後に applied |
| 2 | hubspot deal `ing-d-1`、owner_id `hs-owner-003`、updated `2027-01-13T00:00:00.000002Z`（stage・company は書かない） | 参照待ちの版に重ねる → 最後に applied |
| 3 | hubspot deal `ing-d-1`、created_at `2027/01/13`、updated `2027-01-13T00:00:00.000003Z` | rejected `invalid_time`（raw も参照待ちの版も変えない） |
| 4 | hubspot deal `ing-d-1`、stage `appointmentscheduled`、updated `2027-01-13T00:00:00.0000019Z` | stale（6 桁にそろえると `.000001Z` で、参照待ちの版 `.000002Z` より古い） |
| 5 | hubspot company `ing-c-9`、name `架空物産`、updated `2027-01-13T00:00:00Z` | applied |
| 6 | hubspot company `ing-c-9`、name `架空物産_改`、updated `2027-01-13T00:00:00.0000001Z` | applied（6 桁にそろえると行 5 と同じ時刻。後に届いた方を新しいとする） |
| 7 | zoom_phone call_log `zl-2`（訂正）、start `2027-01-11T01:00:40Z`、outbound、user `zp-user-002`、duration 65、result `Auto Recorded`、callee `00000000001` | applied（時刻が変わったので照合の行を消す） |
| 8 | hubspot call `ing-call-3`、occurred `2027-01-13T01:00:00Z`、OUTBOUND、owner `hs-owner-002`、disposition `接続済み`、to_number `00-0000-0009`、deal_ids []、contact_deal_ids [`ing-d-2`] | applied（取引 `ing-d-2`、`deal_via` `contact`） |

## テスト（`tests_rl03.rs`。一時ディレクトリの DB に `migrate` → `load_sample`。`now` は `2027-01-12T03:00:00Z` に固定）

**batch1 の後**
- 件数: `lines=12 applied=6 rejected=2 pending_ref=1 stale=0 errors=3`。
- `ops_ingest_errors`: (4, `invalid_json`)、(5, `missing_field`)、(7, `invalid_time`)、(11, `invalid_value`)、(12, `unsupported_type`) の 5 行。どの列にも入力の中身（`not json`・`SIDEWAYS` など）が無い。
- `ops_raw_records`: applied 6、rejected 2（`zl-3` は `invalid_time`、`ing-call-2` は `invalid_value`）、pending_ref 1（deal_link、`missing_deal`）。
- `ops_deals` の `ing-d-1`: name `架空商事_本社`、stage `appointmentscheduled`、owner_member_id `m-002`、company は `ing-c-1` の会社。`ops_deal_properties` は `contract_type`=`FS-新規契約`・`number_of_sales`=`1` の 2 行だけ（`unknown_prop` は無い）。
- `ops_deal_stage_history` の `ing-d-1` は 2 行、`ops_deal_roles` は 1 行（owner、m-002）、`ops_deal_property_history` は 1 行（`bpo_51`、`true`）。
- 活動: `ing-call-1` は member `m-002`・取引 `ing-d-1`（`deal_via` `direct`）・occurred_at `2027-01-11T01:00:00Z`（小数を切り捨て）・duration 65・connected・counterpart_tail `000000001`・業務日 `2027-01-11`、本文あり。`zl-2` は m-002・connected・tail `000000001`。`zl-4` は member NULL・no_answer。
- raw から core: `zl-2` の raw を起点に `ops_raw_links` → `ops_activities` で 1 行たどれ、`ops_activities.raw_id` と一致する（必-3）。`ing-d-1` の deal の raw から `ops_deals` の 1 行と `ops_deal_properties` の 2 行がたどれる。
- `ops_v_unmapped_activities` の 2027-01-11 の zoom_phone が 1 件増える（RL01 の行に加えて）。

**batch2 の後**
- 件数: `lines=6 applied=4 rejected=1 pending_ref=0 stale=1 errors=0`（行 5 は rejected で、errors には数えない）。
- `ing-d-1`: stage `1366400580`（行 1 の古い更新では変わっていない）、owner_member_id NULL（null で空にした）、name `架空商事_本社` と company はそのまま（書かなかった項目は残る）。`ops_deal_properties` の `number_of_sales` の値は NULL、`contract_type` はそのまま。
- `ops_deal_links` に (`ing-d-1` → `ing-d-2`, `accounting`) があり、その raw は applied。
- `zl-3` の raw は applied で `error_code` NULL、活動が 1 行できている（member m-003）。
- `zl-2` の raw の `payload_json` と活動は batch1 のまま（direction `outbound`）。`ops_ingest_errors` に (この回, 5, `invalid_value`)。

**batch3 の後**（流す前に、テストで `ops_call_matches` に (`zl-2` の活動, `ing-call-1` の活動, `tail9_3min:v1`, `2027-01-12T03:00:00Z`) を 1 行入れておく）
- 件数: `lines=8 applied=6 rejected=1 pending_ref=0 stale=1 errors=0`。`ops_ingest_errors` は (この回, 3, `invalid_time`) の 1 行。
- `ing-d-1`: stage `1435377571`、company は `ing-c-9` の会社、owner_member_id `m-003`（行 1 と行 2 を重ねた版が反映された）。name `架空商事_本社` と `number_of_sales` の NULL はそのまま。raw の `source_updated_at` は `2027-01-13T00:00:00.000002Z`、`payload_json` の `data` に stage・company_id・owner_id の 3 つがある。`ops_raw_pending` は 0 行。
- 行 1 を流した直後（行 5 の前で止めた状態をテストで作る。例: 行 1・2 だけのファイルを流す）は、`ing-d-1` の stage は `1366400580` のまま、`ops_raw_pending` が 1 行（`missing_company`）。その回の件数は `pending_ref=2`。
- `ing-c-9` の name は `架空物産_改`。
- `zl-2` の活動の occurred_at は `2027-01-11T01:00:40Z`、`ops_call_matches` の上の行は消えている。
- `ing-call-3` の活動は取引 `ing-d-2`、`deal_via` `contact`。

**再送・冪等**
- batch1 → batch2 の後に `ops_call_matches` に (`zl-2`, `ing-call-1`) の行を入れてから batch1 をもう一度流すと、その行は残る（`zl-2` の時刻・相手番号・メンバーが変わらないので消さない）。
- batch1 をもう一度流すと、`ops_deals`・`ops_activities`・`ops_deal_stage_history`・`ops_deal_roles`・`ops_deal_links`・`ops_deal_properties`・`ops_deal_property_history` の行数が変わらない。`ing-d-1` の stage は `1366400580` のまま（batch1 の行 3 は古いので stale）。
- 参照が後から来る別順: 空の DB（`migrate` → `load_sample`）に batch2 → batch1 の順で流しても、最後の `ops_deal_links`・`ops_activities`・`ops_deal_stage_history` の行の集合が、batch1 → batch2 の順と同じ。

**単体**
- 時刻: `2027-01-11T01:00:00.123Z` → `2027-01-11T01:00:00Z`。`2027-01-11T01:00:00.1234567890Z`（10 桁）・`2027-01-11T01:00:00+09:00`・`2027-01-11` は不正。
- 末尾 9 桁: `00-0000-0001` → `000000001`（数字は `0000000001`）、`12345678` → NULL。
- `source_updated_at`: `2027-01-13T00:00:00Z` → `2027-01-13T00:00:00.000000Z`、`2027-01-13T00:00:00.12Z` → `.120000Z`、`2027-01-13T00:00:00.0000019Z` → `.000001Z`。
- `reprocess` を参照待ちが無い状態で呼ぶと 0。
- ファイルが無いとエラーで、`ops_ingest_runs` の行数が変わらない。

**参照待ちの記録への部分の更新・つながりの ID・件数**（2026-12-18 追記。ファイルをテストの中で作る。`now` は `2027-01-14T00:00:00Z`）
- 4 行: (1) hubspot deal `pt-d-1`（name・pipeline `default`・stage `appointmentscheduled`・created・company `pt-c-1`（まだ無い）、updated `2027-01-14T00:00:00Z`）、(2) 同じ取引で owner_id `hs-owner-002` だけ（updated `2027-01-14T00:00:01Z`）、(3) 同じ取引で created_at `2027/01/14`（updated `2027-01-14T00:00:02Z`）、(4) hubspot company `pt-c-1`（name `架空商会`）。
- 件数: `lines=4 applied=3 rejected=1 pending_ref=0 stale=0 errors=0`。`ops_ingest_errors` はこの回 1 行（3, `invalid_time`）で、`rejected + errors` と同じ。
- `pt-d-1` は applied で、stage `appointmentscheduled`（行 1）と owner_member_id `m-002`（行 2）の両方がある。行 2 は `missing_required` にならない。行 3 で raw は消えていない。
- 行 2 の直後（行 3・4 の前で止めた状態）の raw は `pending_ref` で、`payload_json` の `data` に stage と owner_id の両方がある。
- `deal_link` で `external_id` が `ing-d-1:ing-d-2:accounting`、`data` が from `ing-d-2`・to `ing-d-1` の行は `rejected`（`invalid_value`）。
- 参照待ちの版を次の回で反映したとき、raw の `fetched_at` は前の回の `now`。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. 次を流して、出力が下のとおり。
   ```sh
   rm -f data/rikurozi_ops/rl03.db
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl03.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-12T03:00:00Z ingest --db data/rikurozi_ops/rl03.db --file src/rikurozi_ops/fixtures/ingest/batch1.jsonl
   cargo run -q --bin rikurozi_ops -- --now 2027-01-12T03:10:00Z ingest --db data/rikurozi_ops/rl03.db --file src/rikurozi_ops/fixtures/ingest/batch2.jsonl
   cargo run -q --bin rikurozi_ops -- --now 2027-01-13T03:00:00Z ingest --db data/rikurozi_ops/rl03.db --file src/rikurozi_ops/fixtures/ingest/batch3.jsonl
   cargo run -q --bin rikurozi_ops -- query --db data/rikurozi_ops/rl03.db "SELECT status, COUNT(*) FROM ops_raw_records GROUP BY status ORDER BY status"
   ```
   ```
   run=1 lines=12 applied=6 rejected=2 pending_ref=1 stale=0 errors=3
   run=2 lines=6 applied=4 rejected=1 pending_ref=0 stale=1 errors=0
   run=3 lines=8 applied=6 rejected=1 pending_ref=0 stale=1 errors=0
   applied|11
   rejected|1
   ```
   （1 行目・2 行目の前に `load-sample` の出力があってよい。比べるのは `run=` で始まる行と最後の 2 行）
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- HubSpot・Zoom の API を呼ぶこと（後の別タスク。本番の読む範囲はオーナーの確認が要る。設計 §9）。
- 出来事（接触・アポなど）を作ること（RL04）。CS の案件を作ること（RL05）。
- 通話が複数の取引に付く場合の割り当て（今は付けない）。
- つながり（`deal_link`）を外すこと。HubSpot で関連を外したことは、この形のファイルでは表さない。外された古いつながりは残る（本番の取り込みのタスクで、関連の一覧を丸ごと受け取る形などを決める）。
- 本文・名前を暗号化・伏せ字にする処理（本番の決まりが決まってから）。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。特に、上の表に無い状態の組み合わせが出てきたら、決めずに PR を下書きにして質問する。
