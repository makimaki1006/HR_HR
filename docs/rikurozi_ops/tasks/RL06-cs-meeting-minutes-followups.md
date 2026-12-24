# RL06: CS の MTG・準備・議事データ・宿題タスク（下書き）

- ブランチ: `task/RL06-cs-meetings`
- 前提: RL05 がマージ済み
- 外部サービス: **触らない**（議事・宿題を HubSpot のメモ・タスクにする処理は作らない）
- マイグレーション番号: `0006`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.5・§6.8

## 目的

CS の流れのうち「案件進行方法出し（MTG 資料・初稿）→ MTG 実施」と、その後の「議事データ（社内向け）」「宿題（修正）タスク（対顧客）」の記録の置き場所と状態の決まりを作る。

- MTG の実施は、納品管理のステージの記録から作る。人が先に予定を足していれば、その行に実施の時刻を入れる（予定に付けた準備が実施の MTG に残る。PR #602 レビュー 必-7）。
- 準備（MTG 資料・初稿、引き継ぎの材料のプラン・初回シート）は中身を持たず、既存の成果物（求人の自動作成の実行・報告書のスライド・URL）を参照する。準備の種類は表の行で持つ（後で足せる）。
- 議事と宿題はモック版では下書きとしてこの DB に持つ。本番の置き場所は HubSpot のメモ・タスクを第一候補にする（設計 §3.5）。
- 状態は決まった順にしか進まない。確定・発行したものは書き換えない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0006_cs_meetings.sql` | 新規。表 6 つ・初期の行・ビュー 1 本 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/cs_meetings.rs` | 新規 |
| `src/rikurozi_ops/fixtures/ingest/rl06.jsonl` | 新規。架空 |
| `src/rikurozi_ops/mod.rs` | `pub mod cs_meetings;` と `#[cfg(test)] mod tests_rl06;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `cs-meetings-sync`・`cs-meeting-add`・`cs-prep`・`cs-minutes-save`・`cs-minutes-confirm`・`cs-followup-add`・`cs-followup-set`・`cs-followups` を足す |
| `src/rikurozi_ops/tests_rl06.rs` | 新規 |

## やること

### 1. 表（`0006_cs_meetings.sql`、すべて `STRICT`）

設計 §3.5 の `ops_cs_meetings`・`ops_cs_prep_items`・`ops_cs_minutes`・`ops_cs_followup_tasks` を、列・制約どおりに作る。特に:

- `ops_cs_meetings` に `held_source_key TEXT NULL UNIQUE`（人が入れた予定の行に実施の記録を入れたとき、その記録のキー。同じ記録を 2 度使わないため）。
- `ops_cs_prep_items` の 1 行の決まりは、`CREATE UNIQUE INDEX ... ON ops_cs_prep_items(engagement_id, COALESCE(cs_meeting_id, 0), kind)`（`cs_meeting_id` が NULL でも 1 行。普通の UNIQUE は NULL どうしを別とみなすので使わない）。
- `ops_cs_minutes` に `confirmed_by TEXT NULL`・`confirmed_at TEXT NULL`（確定した人と時刻。`produced_by` は作った人のまま）。

加えて:

- `ops_cs_prep_kinds`: kind TEXT PK / label TEXT NOT NULL。`ops_cs_prep_items.kind` はこの表への FK にする（設計 §3.5。CHECK にしない。種類を足すときは行を足すだけ）。初期の行（`INSERT OR IGNORE`）:

| kind | label |
|---|---|
| `mtg_deck` | MTG の資料 |
| `job_draft` | 求人の初稿 |
| `handoff_sheet` | 初回シート（引き継ぎの材料）[仮] |
| `plan` | プラン（契約の内容の整理。引き継ぎの材料）[仮] |

  （`handoff_sheet`・`plan` は 2026-12-18 のオーナーのメモ「引き継ぎ準備（求人、プラン、初回シート）」から。RL09 の段階が使う）

- `ops_cs_meeting_stage_map`: stage TEXT PK / kind TEXT NOT NULL（`ops_cs_meetings.kind` と同じ値）/ seq INTEGER NULL。初期の行 [案、設計 §6.8]:

| stage | kind | seq |
|---|---|---|
| 52016154 | kickoff | |
| 52016156 | regular | 1 |
| 121846961 | regular | 2 |
| 52016157 | renewal | |

  （定期 3 回目以降のステージ ID は確かめていない。オーナーとの確認のあと別のタスクで足す）

- ビュー `ops_v_cs_open_followups(task_id, engagement_id, cs_meeting_id, party, title, due_date, status, issued_at)`: `status` が `draft` か `issued` の宿題。期限切れかどうかは見る日が要るので Rust で決める（下の 5）。

### 2. MTG を作る

`pub fn sync_meetings(conn: &mut Connection) -> anyhow::Result<SyncMeetingsSummary>`
- CS の案件がある取引の `ops_deal_stage_history` のうち、`ops_cs_meeting_stage_map` にあるステージに入った記録ごとに 1 件。記録のキーは `stage:{hubspot_deal_id}:{stage}:{entered_at}`。
- そのキーが既に使われている（`source='hubspot'` の `source_key`、または `held_source_key`）なら何もしない。
- 使われていなければ、同じ案件・同じ `kind`・同じ `seq`（NULL どうしも同じとみなす）で `source='manual'`・`held_at` が NULL の予定の行を探す。あれば `scheduled_at` がいちばん早い行（同じなら cs_meeting_id の小さい行）に `held_at`（入った時刻）・`held_date`（業務日）・`held_source_key`（記録のキー）を入れる（filled）。
- 無ければ新しく作る（created）: `kind`・`seq` は表から、`held_at`・`held_date` は上と同じ、`scheduled_at` は NULL、`source='hubspot'`、`source_key` は記録のキー。
- 戻り値は `SyncMeetingsSummary { created, filled }`。既にある MTG のほかの列は変えない。何度流しても同じ。

`pub fn add_meeting(conn, engagement_id, kind, seq: Option<i64>, scheduled_at: &str, source_key: &str) -> anyhow::Result<i64>`
- 人が予定を足す。`source='manual'`、`held_at` は NULL。同じ `source_key` は エラー。

### 3. 準備（案件進行方法出し）

`pub fn upsert_prep(conn, engagement_id, cs_meeting_id: Option<i64>, kind, status, external_kind, external_ref: Option<&str>, member_id, now) -> anyhow::Result<i64>`
- (engagement_id, `COALESCE(cs_meeting_id, 0)`, kind) で 1 行。無ければ作り、あれば更新する。
- 状態の順は `not_started` → `drafting` → `ready` → `used`。**先へ進む（飛ばしてもよい）か同じ状態だけ**。戻すとエラーで何も変えない。
- `external_kind` と `external_ref`: `none` なら `external_ref` は NULL。`url` なら `https://` で始まる文字列だけ。`jobgen_auto_run`・`report_slides` なら空でない文字列。それ以外はエラー。
- `cs_meeting_id` を渡すときは、同じ案件の MTG でなければエラー。
- `kind` が `ops_cs_prep_kinds` に無ければエラー。

### 4. 議事データ（社内向け）

`pub fn save_minutes_draft(conn, cs_meeting_id, summary, decisions, risks, produced_by, now) -> anyhow::Result<()>`
- 無ければ `draft` で作り、`draft` なら書き換える。`confirmed` ならエラーで変えない。
- `produced_by` は member_id か `auto:v{数字}` の形だけ（それ以外はエラー）。

`pub fn confirm_minutes(conn, cs_meeting_id, member_id, now) -> anyhow::Result<()>`
- `draft` → `confirmed`。`confirmed_by` に `member_id`、`confirmed_at` に `now` を入れる。`produced_by` は書き換えない（作った人を残す）。`updated_at` は `now`。無い・既に確定はエラー。知らないメンバーもエラー。

### 5. 宿題（修正）タスク（対顧客）

`pub fn create_followup(conn, cs_meeting_id, party, title, detail, due_date: Option<&str>, source_key, now) -> anyhow::Result<i64>`
- `engagement_id` は MTG から決める。`status='draft'`。同じ `source_key` はエラー。`due_date` は業務日の形だけ。

状態を変える関数（どれも 1 トランザクション。許されない変更はエラーで何も変えない）:

| 関数 | 前の状態 | 後の状態 | 時刻 |
|---|---|---|---|
| `issue_followup(task_id, now)` | draft | issued | `issued_at = now` |
| `complete_followup(task_id, now)` | issued | done | `closed_at = now` |
| `cancel_followup(task_id, now)` | draft・issued | cancelled | `closed_at = now` |

- `edit_followup(task_id, title, detail, due_date)` は `draft` のときだけ。
- `pub fn open_followups(conn, as_of: &str) -> anyhow::Result<Vec<OpenFollowup>>`: ビューの行に `overdue`（`due_date` があって `due_date < as_of` なら true。当日は期限切れでない）を付けて、`due_date` の早い順（NULL は最後）、同じなら task_id の順。

### 6. CLI

どれもエラーは終了コード 1 で、文言に議事・宿題の中身（summary・title など）を出さない。中身を表示するサブコマンドは作らない（`query` で見る）。

- `cs-meetings-sync [--db PATH]`: `created=N filled=N`。
- `cs-meeting-add [--db PATH] --engagement N --kind K [--seq N] --scheduled-at T --key K`: `cs_meeting_id=N`。
- `cs-prep [--db PATH] --engagement N [--meeting N] --kind K --status S --external-kind K [--external-ref R] --member M`: `prep_id=N`。
- `cs-minutes-save [--db PATH] --meeting N --summary S --decisions D --risks R --by B`: `status=draft`。
- `cs-minutes-confirm [--db PATH] --meeting N --member M`: `status=confirmed`。
- `cs-followup-add [--db PATH] --meeting N --party P --title T [--detail D] [--due D] --key K`: `task_id=N`。
- `cs-followup-set [--db PATH] --task N --to issued|done|cancelled`: `status=...`（上の表の関数を呼ぶ）。
- `cs-followups [--db PATH] --as-of D`: `task_id|party|status|due_date|overdue` を 1 行ずつ（`due_date` が NULL なら空、`overdue` は 0/1）。

## サンプル `fixtures/ingest/rl06.jsonl`（架空。RL03 の形）

RL05 のテストと同じ準備（`load_sample` → `rl04.jsonl` → `rl05.jsonl` → `derive_funnel_events(1)` → `sync_engagements`）の上に流す。hubspot deal_history を 2 行（updated `2027-02-18T00:00:00Z`）:

- `r4-d-1`: stages に (21596025, 52016154, 2027-01-19T01:00:00Z) を足す（前の記録も一緒に書いてよい。足すだけなので消えない）。
- `r5-d-1`: stages に (21596025, 52016153, 2027-01-13T01:00:05Z)、(21596025, 52016154, 2027-01-20T05:00:00Z)、(21596025, 52016156, 2027-02-17T05:00:00Z) を足す。

## テスト（`tests_rl06.rs`。上の準備 → `rl06.jsonl` を `ingest_file` → `sync_meetings`）

**MTG**
- `sync_meetings` の戻り値が created 3・filled 0: `r4-d-1` の kickoff（held_date 2027-01-19）、`r5-d-1` の kickoff（2027-01-20）と regular seq 1（2027-02-17）。52016153（実施前）からは作らない。もう一度呼ぶと 0・0。
- 予定のあとに実施（別のテスト。同じ準備で、`sync_meetings` の前に）: `add_meeting(r4-d-1 の案件, kickoff, None, "2027-01-18T00:00:00Z", "manual:r4-1:kickoff")` に `upsert_prep(…, Some(その MTG), mtg_deck, ready, url, https://example.invalid/r4, m-006, …)` を付けてから `sync_meetings` → created 2・filled 1。`r4-d-1` の kickoff は 1 行だけで、その行は `source='manual'`、`held_date` `2027-01-19`、`held_source_key` が記録のキー。準備はその行に付いたまま。もう一度呼ぶと 0・0。
- `add_meeting(r5-d-1 の案件, regular, Some(2), "2027-03-17T05:00:00Z", "manual:r5-1:regular-2")` で 1 件増え、`held_at` は NULL。同じ `source_key` でもう一度呼ぶとエラー。

**準備**
- `r5-d-1` の kickoff に `mtg_deck`・`not_started`・`none` を作り、`ready`・`url`・`https://example.invalid/deck` に更新できる。そのあと `drafting` に戻すとエラーで、状態は `ready` のまま。
- `url` に `http://example.invalid/` はエラー。`none` に external_ref を渡すとエラー。
- `r4-d-1` の MTG の id を `r5-d-1` の案件の準備に渡すとエラー。
- MTG なし（`cs_meeting_id` が None）で `job_draft` を 2 回 `upsert_prep` すると、行は 1 つ（2 回目は更新）。
- MTG なしで `handoff_sheet`・`plan` を作れる（`not_started`・`none`）。`kind` に `xyz` はエラーで行が増えない。`ops_cs_prep_kinds` に (`xyz`, 試し) を足すと作れる（種類を表で足せる確かめ）。

**議事**
- `r5-d-1` の kickoff に `save_minutes_draft`（produced_by `auto:v1`）→ 同じ MTG にもう一度（`m-007`）で書き換わる → `confirm_minutes(m-006, 2027-01-21T00:00:00Z)` → status `confirmed`、produced_by は `m-007` のまま、confirmed_by `m-006`、confirmed_at `2027-01-21T00:00:00Z`。
- 確定のあとに `save_minutes_draft` はエラーで、summary は変わらない。`produced_by` に `bot` はエラー。

**宿題**（`r5-d-1` の kickoff の MTG）
- 作る: A（party `customer`、due `2027-01-27`、key `t-a`）、B（party `us`、due `2027-01-22`、key `t-b`）、C（party `us`、due NULL、key `t-c`）。
- `issue_followup(A, 2027-01-21T00:00:00Z)`、`issue_followup(B, 同)`、`complete_followup(B, 2027-01-23T00:00:00Z)`。
- `open_followups("2027-01-27")` → [A（issued、overdue false）、C（draft、overdue false）]。`open_followups("2027-01-28")` → A の overdue が true。
- 許されない変更（どれもエラーで変わらない）: `complete_followup(C)`（draft から done）、`cancel_followup(B)`（done から）、`edit_followup(A)`（issued）、`issue_followup(A)` をもう一度。
- `cancel_followup(C)` で C は `cancelled`、`closed_at` が入り、一覧から消える。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. RL05 の受け入れ条件 3 のコマンド（`cs-suggest` まで）に続けて、次を流して出力が `created=3 filled=0`。
   ```sh
   cargo run -q --bin rikurozi_ops -- --now 2027-02-18T01:00:00Z ingest --db data/rikurozi_ops/rl05.db --file src/rikurozi_ops/fixtures/ingest/rl06.jsonl
   cargo run -q --bin rikurozi_ops -- cs-meetings-sync --db data/rikurozi_ops/rl05.db
   ```
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- 議事・宿題の下書きを文字起こしから作ること（MiniMax などを使う。別のタスク）。
- 議事・宿題を HubSpot のメモ・タスクに書くこと（書き込みの承認と、ADR-018 の書き込み経路が要る）。
- 求人の自動作成・報告書のスライドの中身をこの DB に写すこと（参照だけ）。
- 定期 3 回目以降のステージ ID を推測で足すこと。
- HubSpot の会議（会議のオブジェクト）から MTG を作ること（ごく一部しか記録されない。設計 §3.4 の前提）。コンサルの夜間バッチのシート（`CS_MTG` で始まるタブ）を読むこと（どちらの結び付けに寄せるかはオーナーが決める。設計 §9）。
- 画面。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。
