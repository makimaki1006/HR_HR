# RL12: 受け渡しの Zoom Phone の通話ログを取り込みの形（JSONL）に変換する

- ブランチ: `task/RL12-zoom-phone-export`（`origin/main` から）
- 前提: RL03 がマージ済み（済み。書き出す形は RL03 の入力の形）
- 外部サービス: **触らない**（ネットワークに出ない。読むのは手元のファイルだけ）
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)。決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §2.2 項目 2〜4・§5 項目 3〜5（2026-12-18 オーナー: おすすめどおり）。2026-12-18 オーナー決定: 読む期間は 2026-09 から。読み取り専用の鍵は発行せず、HR_HR を操作している別のセッションがファイルにして出す
- 受け渡しの形: [`data-request.md`](../data-request.md)。この仕様の入力は、その 4 章の `zoom/` のディレクトリ

## 目的

人ごとの「発信数」「架電数」（営業KPI と同じ `Auto Recorded` の数）を Zoom Phone から数えるため、別のセッションが出した通話ログのファイルを、RL03 の `ingest` に渡せる JSONL にする。手元で人が流す。

- このタスクは API を呼ばない。鍵・環境変数も使わない。テストはサンプルのファイルだけで確かめる。
- 他部署の Zoom ユーザーの発信は、受け渡しの側で除く（全発信の約 3 分の 1 が他部署。2026-12-18 のデータの質の調査）。部署の名前の一覧は公開のリポジトリに置かない。除き漏れたユーザーは RL10 の除外の表で外し、RL13 の点検で件数が出る。
- 外向き（`outbound`）だけを出す（1 月の数は外向きだけ。決定: §5 項目 3）。受け渡しに内向きが混ざっていても捨てる。

### 個人情報

- 相手番号は **末尾 9 桁** にして出す（受け渡しの側でもそうしてあるが、もう一度かける）。自分側の番号と名前の欄は読まない。
- ファイルは `data/rikurozi_ops/` の下に書く（コミットしない）。エラー・ログに値を出さない（ファイル名・ID・件数だけ）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/zoom_export.rs` | 新規。変換 |
| `src/rikurozi_ops/mod.rs` | `pub mod zoom_export;`・`#[cfg(test)] mod tests_rl12;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `zoom-export` を足す |
| `src/rikurozi_ops/fixtures/zoom_export/` | 新規。下の「サンプル」の 4 個のファイル |
| `src/rikurozi_ops/tests_rl12.rs` | 新規 |

RL11 と並べて実装するので、RL11 のモジュールは使わない（`tail9` も このタスクの中に置く。あとで 1 つにまとめるのは別のタスク）。HR_HR の `src/crm/talk_review/zoom.rs` は使わない・変えない。

## やること

### 1. 変換する（`zoom_export.rs`、`pub fn export_dir(in_dir: &Path, out: &mut dyn Write) -> anyhow::Result<ZoomExportSummary>`）

- 入力は受け渡しのディレクトリ（[`data-request.md`](../data-request.md) 4.2 の形）。`manifest.json` が無い・`format` が 1 でないときはエラー。`call-logs-*.json` を名前の順に読む。読めないファイルはエラー（ファイル名だけ出す）。
- `manifest.json` の `counts.calls` が `call-logs-*.json` の `call_logs` の合計（重なりを含む）と合わないときはエラー「manifest の件数と合いません（calls）」。
- 受け渡しの側が出し忘れても取り込みに入らないよう、各行は `id`・`user_id`・`direction`・`start_time`・`duration`・`result`・`callee_number` だけを読む（`caller_number`・名前の欄などは読まない）。`callee_number` は `tail9` をもう一度かける（`pub fn tail9(s: &str) -> Option<String>`: 数字だけを取り出し、9 桁以上なら末尾 9 桁、足りなければ None）。
- `direction` が `outbound` でない行は出さない（数えて `skipped_calls`。重なりの判定より前に捨てる）。
- 同じ `id` が 2 回以上出たら最初のものだけを使い、残りを `duplicates` に数える（Zoom はページの境目で同じ行を返すことがある）。
- 1 件 = 1 行: `{"source":"zoom_phone","object_type":"call_log","external_id":id,"data":{"start_time","direction","user_id","duration","result","callee_number"}}`。`source_updated_at` は付けない（通話ログは後から変わらない）。`duration` が無ければキーを出さない。`user_id`・`result`・`callee_number` が無ければ null。
- 並び: `start_time` の昇順、同じなら `id` の文字列の昇順。
- `ZoomExportSummary`（CLI の出力）: `calls=N duplicates=N skipped_calls=N`。

### 2. CLI

- `zoom-export --in DIR --out FILE`: `FILE` が既にあればエラー（上書きしない）。出力は `ZoomExportSummary` の 1 行。`--db` は取らない。
- 流し方（値は例）。初回（2026-09-01 から）は月ごとのディレクトリで受け取ることがあるので、ディレクトリごとに流す（同じ通話が別のディレクトリにあっても、RL03 の取り込みが同じ ID を 1 件にする）:
  ```sh
  cargo run -q --bin rikurozi_ops -- zoom-export --in ~/rikurozi-ops-handoff/<日>/zoom --out data/rikurozi_ops/jsonl/<日>-zoom.jsonl
  cargo run -q --bin rikurozi_ops -- ingest --file data/rikurozi_ops/jsonl/<日>-zoom.jsonl
  ```

## サンプル（`src/rikurozi_ops/fixtures/zoom_export/`。架空の値だけ）

`manifest.json`
```json
{"format":1,"since":"2027-01-05","until":"2027-01-06","fetched_at":"2027-01-07T00:00:00Z","departments_filtered":true,"counts":{"days":2,"calls":5}}
```

`call-logs-2027-01-05-0001.json`
```json
{"call_logs":[
 {"id":"zl-1","user_id":"zu-901","direction":"outbound","start_time":"2027-01-05T00:30:00Z","duration":65,"result":"Auto Recorded","callee_number":"312345678"},
 {"id":"zl-2","user_id":"zu-901","direction":"outbound","start_time":"2027-01-05T01:00:00Z","duration":0,"result":"Call Cancel","callee_number":"312345679"}
]}
```

`call-logs-2027-01-05-0002.json`（`zl-2` が重なっている）
```json
{"call_logs":[
 {"id":"zl-2","user_id":"zu-901","direction":"outbound","start_time":"2027-01-05T01:00:00Z","duration":0,"result":"Call Cancel","callee_number":"312345679"},
 {"id":"zl-3","user_id":"zu-903","direction":"outbound","start_time":"2027-01-05T02:00:00Z","result":"No Answer","callee_number":null}
]}
```

`call-logs-2027-01-06-0001.json`（日本時間 01-06 の 1 時の発信）
```json
{"call_logs":[
 {"id":"zl-4","user_id":"zu-903","direction":"outbound","start_time":"2027-01-05T16:00:00Z","duration":30,"result":"Call connected","callee_number":"498765432"}
]}
```

## テスト（`tests_rl12.rs`）

テストはネットワークに出ない。写しは一時ディレクトリに `fixtures/zoom_export/` を写してから直す。

**変換**
1. `export_dir(fixtures/zoom_export)` の出力が次の 4 行（順も同じ。JSON の値で比べる）、戻り値が `calls=4 duplicates=1 skipped_calls=0`:
   ```
   {"source":"zoom_phone","object_type":"call_log","external_id":"zl-1","data":{"start_time":"2027-01-05T00:30:00Z","direction":"outbound","user_id":"zu-901","duration":65,"result":"Auto Recorded","callee_number":"312345678"}}
   {"source":"zoom_phone","object_type":"call_log","external_id":"zl-2","data":{"start_time":"2027-01-05T01:00:00Z","direction":"outbound","user_id":"zu-901","duration":0,"result":"Call Cancel","callee_number":"312345679"}}
   {"source":"zoom_phone","object_type":"call_log","external_id":"zl-3","data":{"start_time":"2027-01-05T02:00:00Z","direction":"outbound","user_id":"zu-903","result":"No Answer","callee_number":null}}
   {"source":"zoom_phone","object_type":"call_log","external_id":"zl-4","data":{"start_time":"2027-01-05T16:00:00Z","direction":"outbound","user_id":"zu-903","duration":30,"result":"Call connected","callee_number":"498765432"}}
   ```
2. 1 の出力を `migrate` だけ当てた DB に `ingest_file` → applied 4。`ops_activities` の `call_result` は zl-1 `connected`・zl-2 `other`・zl-3 `no_answer`・zl-4 `other`（RL03 の決まり。`Auto Recorded` だけが `connected`）。zl-4 の `occurred_date` は `2027-01-06`。`member_id` はどれも NULL（対応表が空なので）。
3. `manifest.json` を消した写しはエラー。`format` を 2 にした写しはエラー。`call-logs-2027-01-06-0001.json` を `{` だけにした写しはエラーで、文にそのファイル名を含む。
4. 件数: 写しの `counts.calls` を 4 にするとエラー（文に `calls` を含む）。
5. 受け渡しの出し忘れ: 写しで zl-1 に `"caller_number":"+81 3-0000-0000"`・`"caller_name":"サンプルK"` を足し、`callee_number` を `"+81 3-1234-5678"` にする → 出力は 1 と同じ 4 行（`caller_` のキーが無く、`callee_number` は `"312345678"`）。
6. 内向き: 写しの `call-logs-2027-01-06-0001.json` に `{"id":"zl-5","user_id":"zu-903","direction":"inbound","start_time":"2027-01-05T17:00:00Z","duration":10,"result":"Call connected","callee_number":"312345670"}` を足し、`counts.calls` を 6 にする → 出力は 1 と同じ 4 行、戻り値 `calls=4 duplicates=1 skipped_calls=1`。
7. `tail9`: `"+81 3-1234-5678"` → `Some("312345678")`、`"12345"` → `None`、`""` → `None`。

**CLI**: `zoom-export --in fixtures/zoom_export --out <一時ファイル>` の出力 `calls=4 duplicates=1 skipped_calls=0`・終了コード 0。もう一度同じ `--out` は 1。`manifest.json` の無いディレクトリは 1。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。
3. `cargo run -q --bin rikurozi_ops -- zoom-export --in src/rikurozi_ops/fixtures/zoom_export --out data/rikurozi_ops/rl12.jsonl` の出力が `calls=4 duplicates=1 skipped_calls=0`。続けて `ingest --db data/rikurozi_ops/rl12.db --file data/rikurozi_ops/rl12.jsonl` で applied 4。
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が出ない。
5. 本物の受け渡しで流した結果は PR に貼らない（件数も含め）。

## やらないこと

- Zoom の API を呼ぶこと。鍵・環境変数を読むこと。
- 内向きの通話を出すこと。
- 部署の名前をリポジトリに書くこと。部署で絞ること（受け渡しの側で絞ってある。漏れは RL10 の除外の表で扱う）。
- HR_HR のアプリの Zoom の鍵・クライアント（`src/crm/talk_review/zoom.rs`）を使うこと。

## 分からないとき

README の「分からないとき」に従う。受け渡しのファイルの形が [`data-request.md`](../data-request.md) と違う所に当たったら、推測で埋めずに質問として残す（形を変えるときは `data-request.md` と同じ PR で直す）。
