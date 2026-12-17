# RL03: ファイルからの取り込み（raw → core、異常・再送の扱い）

- ブランチ: `task/RL03-file-ingest`
- 前提: RL01 がマージ済み（RL02 とは独立。どちらが先でもよい）
- 外部サービス: **触らない**（入力は手元の JSONL ファイルだけ。HubSpot・Zoom から読む処理は後の別タスク）
- マイグレーション番号: `0003`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.2・§3.3・§3.4・§6.1

## 目的

HubSpot・Zoom Phone から取った記録を、決まった形の JSONL ファイルにして読み込み、raw（元の JSON）に残してから core（取引・役割・活動など）に反映する。
異常な行・訂正・再送・古い更新・参照先が後から来る場合を、件数と中身の両方で決まったとおりに扱う（レビュー指摘 必-3・必-4）。
後で HubSpot・Zoom から読む処理を作るときは、この形のファイル（またはこの形のレコード）を作るだけで済むようにする。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0003_ingest.sql` | 新規。表 4 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/ingest.rs` | 新規。読み込み・検査・反映・再処理 |
| `src/rikurozi_ops/fixtures/ingest/batch1.jsonl` | 新規。架空 |
| `src/rikurozi_ops/fixtures/ingest/batch2.jsonl` | 新規。架空 |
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

すべて `STRICT`。

### 2. 入力の形（1 行 = 1 レコードの JSON）

```json
{"source":"hubspot","object_type":"deal","external_id":"ing-d-1","source_updated_at":"2027-01-10T00:00:00Z","data":{...}}
```

- 必須: `source`（文字列）、`object_type`（文字列）、`external_id`（空でない文字列）、`data`（オブジェクト）。`source_updated_at` は任意。
- 時刻の形: `YYYY-MM-DDTHH:MM:SSZ`、または秒の後ろに小数（1〜9 桁）が付いたもの（HubSpot はミリ秒を付ける）。小数は切り捨てて `YYYY-MM-DDTHH:MM:SSZ` にそろえる。それ以外は不正。この関数は `ingest.rs` の中に置く（`time.rs` は変えない）。
- 受け付ける組と `data` の項目（★ = 必須。初めての取り込みで必須、2 回目以降は省略可。省略した項目は既存の値を残す）:

| source | object_type | external_id | data の項目 | 反映先 |
|---|---|---|---|---|
| hubspot | company | HubSpot の会社 ID | `name`★ | `ops_companies`（`hubspot_company_id` = external_id） |
| hubspot | deal | HubSpot の取引 ID | `name`★、`pipeline`★、`stage`★、`created_at`★（時刻）、`owner_id`（文字列 / null）、`company_id`（会社の external_id / null）、`properties`（オブジェクト） | `ops_deals`（`hubspot_deal_id` = external_id）、`ops_deal_properties` |
| hubspot | deal_history | HubSpot の取引 ID | `stages`（配列 `{pipeline, stage, entered_at}`）、`roles`（オブジェクト `{役割: [{owner_id, at}]}`）、`properties`（オブジェクト `{名前: [{value, at}]}`） | `ops_deal_stage_history`、`ops_deal_roles`、`ops_deal_property_history` |
| hubspot | deal_link | `{from}:{to}:{link_type}` | `from_deal_id`★・`to_deal_id`★（取引の external_id）、`link_type`★ | `ops_deal_links`（source `hubspot`） |
| hubspot | call | HubSpot の通話 ID | `occurred_at`★、`direction`★（`OUTBOUND`/`INBOUND`）、`owner_id`、`duration_ms`（整数）、`disposition`（ラベルの文字列）、`to_number`、`deal_ids`（取引の external_id の配列）、`body` | `ops_activities`（source `hubspot`、`activity_type='call'`）、`ops_activity_bodies` |
| zoom_phone | call_log | Zoom の通話ログ ID | `start_time`★、`direction`★（`outbound`/`inbound`）、`user_id`（Zoom Phone のユーザー）、`duration`（秒の整数）、`result`（文字列）、`callee_number`、`caller_number` | `ops_activities`（source `zoom_phone`） |

- 値の変換:
  - `owner_id` → `ops_member_identities`（source `hubspot_owner`）で `member_id`。無ければ NULL（**推測で人に当てない**。参照待ちにもしない）。`user_id` は source `zoom_phone_user` で同じ。
  - 取引の `properties` は許可した名前（`contract_type`・`number_of_sales`・`shoudanzokusei`）だけを `ops_deal_properties` に入れ、ほかは捨てる。`number_of_sales` は数字だけの文字列か整数（それ以外は不正）。値は文字列で持つ。
  - `deal_history.roles` のキーと `ops_deal_roles.role`: `hubspot_owner_id`→`owner`、`consultant`→`consultant`、`aposyutokusya`→`appointment_setter`、`bpo_26`→`bpo_appointment_setter`、`bpo_56`→`contact_recorder`。ほかのキーは捨てる。`owner_id` が null の要素は「空にした」変更として `member_id`・`external_owner_id` が NULL の行にする。
  - `deal_history.properties` の許可した名前は `bpo_51`・`nitteigiri`・`shoudanzokusei`。ほかは捨てる。
  - 通話の `call_result`: HubSpot の `disposition` は `接続済み`→`connected`、`応答なし`→`no_answer`、`話し中`→`busy`、`留守録`・`伝言`→`voicemail`、それ以外・無し→`other`。Zoom の `result` は `Auto Recorded`→`connected`、`No Answer`→`no_answer`、`Busy`→`busy`、`Voicemail`→`voicemail`、それ以外・無し→`other`。
  - `duration_sec`: HubSpot は `duration_ms / 1000`（切り捨て）、Zoom は `duration`。負は不正。
  - `counterpart_tail`: 外向きは相手（HubSpot `to_number`、Zoom `callee_number`）、内向きは Zoom の `caller_number`（HubSpot の内向きは NULL）の **数字だけ** を取り出した末尾 9 桁。9 桁に足りなければ NULL。
  - `occurred_date` は日本時間の業務日（`time::jst_date`）。
  - 通話の `deal_ids` が 1 件ならその取引、0 件・無しなら NULL、**2 件以上なら NULL**（どれか 1 つに決めない）。
  - `body` は `ops_activity_bodies` に入れる（空文字・無しなら入れない）。

### 3. 1 行の扱い（設計 §3.2 の表をそのまま実装する）

行の番号は 1 から。空行は飛ばして番号だけ進める（`lines_total` には数えない）。

| 状態 | raw | core | 数え方 | `ops_ingest_errors` |
|---|---|---|---|---|
| JSON として読めない | 入れない | 変えない | errors | `invalid_json` |
| 必須の 4 項目が無い・型が違う | 入れない | 変えない | errors | `missing_field` |
| 受け付けない (source, object_type) | 入れない | 変えない | errors | `unsupported_type` |
| ★ の項目が無い（初めての取り込み）、値が不正（時刻の形・許可されない値・負の数・null にできない項目に null） | 既存が無い・`applied` でなければ `rejected` で保存（`error_code` に理由）。既存が `applied` なら **raw も core も変えない** | 変えない | rejected | 同じ理由コード（`missing_required` / `invalid_time` / `invalid_value` / `null_not_allowed`） |
| 参照先（取引・会社）が無い | `pending_ref` で保存（`error_code` = `missing_deal` / `missing_company`） | 変えない | pending_ref | 書かない |
| `source_updated_at` が既存の raw より古い | 変えない | 変えない | stale | 書かない |
| 上のどれでもない | 上書きして `applied`、`error_code` は NULL | 反映 | applied | 書かない |

- 「既存より古い」は、既存の raw が `applied` か `pending_ref` で、両方に `source_updated_at` があるときだけ比べる（`rejected` の raw とは比べない）。どちらかが無ければ新しいものとして扱う。同じ時刻は新しいものとして扱う（上書き）。
- raw の `fetched_at` は取り込みの `now`。
- 反映:
  - 入力に **無い** 任意の項目は core の既存の値を残す。**null と書かれた** 任意の項目は空（NULL）にする。`properties` の中も同じ（無い名前は残す、null は値を NULL にする）。
  - 履歴（`deal_history`）・つながり（`deal_link`）は足すだけ（`INSERT OR IGNORE`）。元が新しい順に件数を切って返すので、入力に無い古い履歴は **消さない**。
  - 反映した core の行は `ops_raw_links` に記録する。`ops_activities` はあわせて `raw_id` も書く。
  - 1 行の反映（raw の保存と core の反映）は 1 トランザクション。途中で失敗したらその行は何も残さない。
- 行を読み終えたら、`pending_ref` の raw（今回のものに限らない）を `raw_id` の順に反映し直す。1 周で 1 件以上 `applied` になったらもう 1 周、増えなくなったら終える。
- `ops_ingest_runs` の件数は、その回に読んだ行の **最後の状態** で数える（例: 参照待ちになったが、最後の反映し直しで `applied` になった行は applied）。前の回からの `pending_ref` が反映されても、この回の件数には入れない。

### 4. 関数と CLI

- `pub fn ingest_file(conn: &mut Connection, path: &Path, now: &str) -> anyhow::Result<IngestSummary>`（`IngestSummary` は `run_id` と 6 つの件数）。ファイルが開けない・`now` の形が違うときはエラーで、`ops_ingest_runs` に何も残さない。
- `pub fn reprocess(conn: &mut Connection, now: &str) -> anyhow::Result<usize>`: `pending_ref` の反映し直しだけ（上の周回と同じ）。`applied` になった件数を返す。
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
| 2 | hubspot call `ing-call-1`、occurred `2027-01-11T01:00:00.123Z`、OUTBOUND、owner `hs-owner-002`、duration_ms 65000、disposition `接続済み`、to_number `+81 90-0000-0001`、deal_ids [`ing-d-1`]、body `架空の通話メモ` | いったん pending_ref（`missing_deal`）→ 最後に applied |
| 3 | hubspot deal `ing-d-1`、name `架空商事_本社`、pipeline `default`、stage `appointmentscheduled`、created `2027-01-10T00:00:00Z`、owner `hs-owner-002`、company `ing-c-1`、properties {`contract_type`: `FS-新規契約`, `number_of_sales`: `1`, `unknown_prop`: `x`}、updated `2027-01-10T00:00:00Z` | applied |
| 4 | `{not json` | errors `invalid_json` |
| 5 | zoom_phone call_log、`external_id` が無い | errors `missing_field` |
| 6 | zoom_phone call_log `zl-2`、start `2027-01-11T01:00:30Z`、outbound、user `zp-user-002`、duration 65、result `Auto Recorded`、callee `09000000001` | applied |
| 7 | zoom_phone call_log `zl-3`、start `2027/01/11 10:00`、outbound、user `zp-user-003`、result `No Answer` | rejected `invalid_time` |
| 8 | zoom_phone call_log `zl-4`、start `2027-01-11T02:00:00Z`、outbound、user `zp-user-999`、result `No Answer`、callee `0300000002` | applied（member_id NULL） |
| 9 | hubspot deal_history `ing-d-1`、stages [{`default`,`appointmentscheduled`,`2027-01-10T00:00:00Z`},{`default`,`1435377571`,`2027-01-11T01:05:00Z`}]、roles {`hubspot_owner_id`:[{`hs-owner-002`,`2027-01-10T00:00:00Z`}], `unknown_role`:[{`hs-owner-001`,`2027-01-10T00:00:00Z`}]}、properties {`bpo_51`:[{`true`,`2027-01-11T01:06:00Z`}]}、updated `2027-01-11T02:00:00Z` | applied |
| 10 | hubspot deal_link `ing-d-2:ing-d-1:accounting`、from `ing-d-2`、to `ing-d-1`、link_type `accounting` | pending_ref（`missing_deal`、この回では解けない） |
| 11 | hubspot call `ing-call-2`、occurred `2027-01-11T03:00:00Z`、direction `SIDEWAYS` | rejected `invalid_value` |
| 12 | source `slack`、object_type `message` | errors `unsupported_type` |

**`batch2.jsonl`**（6 行。batch1 の後に流す）

| 行 | 内容 | 期待 |
|---|---|---|
| 1 | hubspot deal `ing-d-1`、stage `1435377571`、updated `2027-01-09T00:00:00Z`（既存より古い） | stale |
| 2 | hubspot deal `ing-d-1`、stage `1366400580`、owner_id **null**、updated `2027-01-12T00:00:00Z`（name・pipeline・created_at・company_id・properties は書かない） | applied |
| 3 | hubspot deal `ing-d-2`、name `架空商事_計上`、pipeline `22417753`、stage `53282375`、created `2027-01-12T00:00:00Z`、updated `2027-01-12T00:00:00Z` | applied（あわせて batch1 行 10 のつながりが applied になる。この回の件数には入れない） |
| 4 | zoom_phone call_log `zl-3`（訂正）、start `2027-01-11T01:30:00Z`、outbound、user `zp-user-003`、result `No Answer`、callee `0450000003` | applied |
| 5 | zoom_phone call_log `zl-2`、start `2027-01-11T01:00:30Z`、direction `sideways` | rejected `invalid_value`（既存が applied なので raw も core も変えない） |
| 6 | hubspot deal `ing-d-1`、properties {`number_of_sales`: null}、updated `2027-01-12T00:00:00Z`（同じ時刻） | applied |

## テスト（`tests_rl03.rs`。一時ディレクトリの DB に `migrate` → `load_sample`。`now` は `2027-01-12T03:00:00Z` に固定）

**batch1 の後**
- 件数: `lines=12 applied=6 rejected=2 pending_ref=1 stale=0 errors=3`。
- `ops_ingest_errors`: (4, `invalid_json`)、(5, `missing_field`)、(7, `invalid_time`)、(11, `invalid_value`)、(12, `unsupported_type`) の 5 行。どの列にも入力の中身（`not json`・`SIDEWAYS` など）が無い。
- `ops_raw_records`: applied 6、rejected 2（`zl-3` は `invalid_time`、`ing-call-2` は `invalid_value`）、pending_ref 1（deal_link、`missing_deal`）。
- `ops_deals` の `ing-d-1`: name `架空商事_本社`、stage `appointmentscheduled`、owner_member_id `m-002`、company は `ing-c-1` の会社。`ops_deal_properties` は `contract_type`=`FS-新規契約`・`number_of_sales`=`1` の 2 行だけ（`unknown_prop` は無い）。
- `ops_deal_stage_history` の `ing-d-1` は 2 行、`ops_deal_roles` は 1 行（owner、m-002）、`ops_deal_property_history` は 1 行（`bpo_51`、`true`）。
- 活動: `ing-call-1` は member `m-002`・取引 `ing-d-1`・occurred_at `2027-01-11T01:00:00Z`（小数を切り捨て）・duration 65・connected・counterpart_tail `000000001`・業務日 `2027-01-11`、本文あり。`zl-2` は m-002・connected・tail `000000001`。`zl-4` は member NULL・no_answer。
- raw から core: `zl-2` の raw を起点に `ops_raw_links` → `ops_activities` で 1 行たどれ、`ops_activities.raw_id` と一致する（必-3）。`ing-d-1` の deal の raw から `ops_deals` の 1 行と `ops_deal_properties` の 2 行がたどれる。
- `ops_v_unmapped_activities` の 2027-01-11 の zoom_phone が 1 件増える（RL01 の行に加えて）。

**batch2 の後**
- 件数: `lines=6 applied=4 rejected=1 pending_ref=0 stale=1 errors=0`（行 5 は rejected で、errors には数えない）。
- `ing-d-1`: stage `1366400580`（行 1 の古い更新では変わっていない）、owner_member_id NULL（null で空にした）、name `架空商事_本社` と company はそのまま（書かなかった項目は残る）。`ops_deal_properties` の `number_of_sales` の値は NULL、`contract_type` はそのまま。
- `ops_deal_links` に (`ing-d-2` → `ing-d-1`, `accounting`) があり、その raw は applied。
- `zl-3` の raw は applied で `error_code` NULL、活動が 1 行できている（member m-003）。
- `zl-2` の raw の `payload_json` と活動は batch1 のまま（direction `outbound`）。`ops_ingest_errors` に (この回, 5, `invalid_value`)。

**再送・冪等**
- batch1 をもう一度流すと、`ops_deals`・`ops_activities`・`ops_deal_stage_history`・`ops_deal_roles`・`ops_deal_links`・`ops_deal_properties`・`ops_deal_property_history` の行数が変わらない。`ing-d-1` の stage は `1366400580` のまま（batch1 の行 3 は古いので stale）。
- 参照が後から来る別順: 空の DB（`migrate` → `load_sample`）に batch2 → batch1 の順で流しても、最後の `ops_deal_links`・`ops_activities`・`ops_deal_stage_history` の行の集合が、batch1 → batch2 の順と同じ。

**単体**
- 時刻: `2027-01-11T01:00:00.123Z` → `2027-01-11T01:00:00Z`。`2027-01-11T01:00:00.1234567890Z`（10 桁）・`2027-01-11T01:00:00+09:00`・`2027-01-11` は不正。
- 末尾 9 桁: `+81 90-0000-0001` → `000000001`（数字は `819000000001`）、`12345678` → NULL。
- `reprocess` を参照待ちが無い状態で呼ぶと 0。
- ファイルが無いとエラーで、`ops_ingest_runs` の行数が変わらない。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. 次を流して、出力が下のとおり。
   ```sh
   rm -f data/rikurozi_ops/rl03.db
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl03.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-12T03:00:00Z ingest --db data/rikurozi_ops/rl03.db --file src/rikurozi_ops/fixtures/ingest/batch1.jsonl
   cargo run -q --bin rikurozi_ops -- --now 2027-01-12T03:10:00Z ingest --db data/rikurozi_ops/rl03.db --file src/rikurozi_ops/fixtures/ingest/batch2.jsonl
   cargo run -q --bin rikurozi_ops -- query --db data/rikurozi_ops/rl03.db "SELECT status, COUNT(*) FROM ops_raw_records GROUP BY status ORDER BY status"
   ```
   ```
   run=1 lines=12 applied=6 rejected=2 pending_ref=1 stale=0 errors=3
   run=2 lines=6 applied=4 rejected=1 pending_ref=0 stale=1 errors=0
   applied|9
   rejected|1
   ```
   （1 行目・2 行目の前に `load-sample` の出力があってよい。比べるのは `run=` で始まる行と最後の 2 行）
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- HubSpot・Zoom の API を呼ぶこと（後の別タスク。本番の読む範囲はオーナーの確認が要る。設計 §9）。
- 出来事（接触・アポなど）を作ること（RL04）。CS の案件を作ること（RL05）。
- 通話が複数の取引に付く場合の割り当て（今は付けない）。
- 本文・名前を暗号化・伏せ字にする処理（本番の決まりが決まってから）。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。特に、上の表に無い状態の組み合わせが出てきたら、決めずに PR を下書きにして質問する。
