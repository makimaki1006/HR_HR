# RL06a: 人が MTG を「実施した」と付ける（RL06 の直し）

- ブランチ: `task/RL06a-meeting-held-mark`（`origin/main` から。RL06 は PR #612 でマージ済み）
- 前提: RL06 がマージ済み
- 外部サービス: **触らない**
- マイグレーション番号: `0010`
- 決まり: [`README.md`](README.md)。決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §4.1

## 目的

RL06 は、納品管理のステージ（「運用MTG実施済」など）に入った記録からだけ MTG の実施を作る。本物のデータでは、受注のうちこのステージを通るのは 2 割に満たない（2026-12-18 のデータの質の調査）。ステージだけでは初回 MTG の大半が「実施」にならず、RL09 の期限（初回 MTG を起点にする段階）が出ない。

人が「この MTG を実施した」と付けられるようにする。後からステージの記録が来たら、人が付けた行に結び付けて、同じ MTG を 2 行にしない。将来は RL07（録画と取引の結び付け）から実施を取る。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0010_cs_meeting_held_marks.sql` | 新規。表 1 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/cs_meetings.rs` | `mark_meeting_held` を足す。`sync_meetings` に 1 段足す |
| `src/rikurozi_ops/cli.rs` | サブコマンド `cs-meeting-held` を足す |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl06a;` |
| `src/rikurozi_ops/tests_rl06a.rs` | 新規 |

`tests_rl06.rs` は変えない（今のテストがそのまま通ること）。

## やること

### 1. 表（`0010_cs_meeting_held_marks.sql`、`STRICT`）

`ops_cs_meeting_held_marks`（人が「実施した」と付けた記録）:

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| cs_meeting_id | INTEGER | PK, FK → ops_cs_meetings | 1 つの MTG に 1 行 |
| member_id | TEXT | NOT NULL, FK → ops_members | 付けた人 |
| held_at | TEXT | NOT NULL | 人が入れた実施の時刻（UTC） |
| marked_at | TEXT | NOT NULL | 付けた時刻（`now`） |

### 2. `pub fn mark_meeting_held(conn: &mut Connection, cs_meeting_id: i64, held_at: &str, member_id: &str, now: &str) -> anyhow::Result<String>`

- `held_at`・`now` は `time::parse_utc` で検査する。`held_at > now` はエラー（「実施の時刻が今より後です」）。
- 1 トランザクションで:
  - MTG が無ければエラー（「知らない MTG です（cs_meeting_id N）」）。
  - その MTG の `held_at` が既に入っていればエラー（「既に実施の記録があります」）。上書きしない。
  - `member_id` が `ops_members` に無ければエラー（「知らないメンバーです」）。
  - `ops_cs_meetings` の `held_at = held_at`、`held_date = time::jst_date(held_at)` に更新する。`held_source_key` は NULL のまま。`source`・`scheduled_at` は変えない。
  - `ops_cs_meeting_held_marks` に 1 行入れる。
- 戻り値は `held_date`。エラーのときは何も変えない。

人が予定なしで実施だけ付けたいときは、`add_meeting`（`scheduled_at` に実施の時刻を入れる）のあとに `mark_meeting_held` を呼ぶ。予定なしで直接作る関数は足さない。

### 3. `sync_meetings` に足す段

今の決まり（記録のキーが使われていれば何もしない → 同じ案件・種類・seq の「予定の行で `held_at` が NULL」を探す → 無ければ新しく作る）の **前** に、次の段を足す:

- 同じ案件・同じ `kind`・同じ `seq`（NULL どうしも同じ）で、`held_at` が入っていて、`held_source_key` が NULL で、`ops_cs_meeting_held_marks` に行がある MTG を探す。あれば `held_at` のいちばん早い行（同じなら `cs_meeting_id` の小さい行）の `held_source_key` に記録のキーを入れる。**`held_at`・`held_date` は人が入れた値のまま変えない**（ステージは後でまとめて移すことが多いので、人の時刻を正とする）。
- 数え方: この段で結び付けたものも `filled` に数える（`SyncMeetingsSummary` の形は変えない）。
- 段の順: (1) キーが使われていれば何もしない、(2) 人が実施を付けた行に結び付ける（この段）、(3) 予定の行（`held_at` が NULL）に入れる、(4) 新しく作る。
- ドキュメントコメントも直す。

### 4. CLI

- `cs-meeting-held [--db PATH] --meeting N --held-at T --member M`: 開いたあと `migrate` を当ててから流す。成功は `cs_meeting_id=N held_date=YYYY-MM-DD` を 1 行出して 0。エラーは理由を 1 行出して 1。
- `USAGE` に 1 行足す: `  cs-meeting-held [--db PATH] --meeting N --held-at T --member M  人が MTG を実施したと付ける`

## テスト（`tests_rl06a.rs`）

RL06 のテストと同じ準備を使う（`tests_rl06.rs` の `ingested_db` と同じ手順: `load_sample` → `rl04.jsonl` → `rl05.jsonl` → `derive_funnel_events(1)` → `sync_engagements` → `rl06.jsonl` を `ingest_file`。`sync_meetings` はまだ呼ばない。ヘルパーは `tests_rl06a.rs` に写してよい）。`now` は `2027-02-18T01:00:00Z`。

1. **付けたあとの同期は同じ行を使う**: `add_meeting(r4-d-1 の案件, "kickoff", None, "2027-01-18T00:00:00Z", "manual:r4-1:kickoff")` → `mark_meeting_held(その MTG, "2027-01-18T05:00:00Z", "m-006", now)` が `2027-01-18` を返す。
   - その行: `held_at` `2027-01-18T05:00:00Z`、`held_date` `2027-01-18`、`held_source_key` NULL、`source` `manual`。`ops_cs_meeting_held_marks` に (その MTG, `m-006`, `2027-01-18T05:00:00Z`, now) の 1 行。
   - `sync_meetings` → created 2・filled 1。`r4-d-1` の kickoff は 1 行だけで、`held_at` は `2027-01-18T05:00:00Z` のまま、`held_date` `2027-01-18`、`held_source_key` が `stage:r4-d-1:52016154:2027-01-19T01:00:00Z`。
   - もう一度 `sync_meetings` → created 0・filled 0。
2. **人が付けた行を予定の行より先に使う**: `r4-d-1` の案件に kickoff の予定を 2 つ足す（A: `2027-01-10T00:00:00Z`・`manual:a`、B: `2027-01-15T00:00:00Z`・`manual:b`）。B だけ `mark_meeting_held(B, "2027-01-15T03:00:00Z", "m-006", now)`。
   - `sync_meetings` → created 2・filled 1。B の `held_source_key` が上の記録のキー、`held_at` は `2027-01-15T03:00:00Z` のまま。A の `held_at` は NULL のまま。
3. **エラーは何も変えない**（どれも `ops_cs_meeting_held_marks` の行数 0 のまま、MTG の行も変わらない）:
   - 知らない MTG（`9999`）。
   - `member_id` が `m-999`。
   - `held_at` が `2027/01/18 05:00`。
   - `held_at` が `2027-02-18T01:00:01Z`（now より後）。
   - `sync_meetings` のあとの `r5-d-1` の kickoff（`held_at` が入っている）に付ける →「既に実施の記録があります」。
4. **予定に後から実施を付ける（seq あり）**: `add_meeting(r5-d-1 の案件, "regular", Some(2), "2027-03-17T05:00:00Z", "manual:r5-1:regular-2")` → `mark_meeting_held(その MTG, "2027-03-17T06:00:00Z", "m-007", "2027-03-18T00:00:00Z")` が `2027-03-17` を返す。
5. **CLI**: 一時ファイルの DB に上の準備をして、`cs-meeting-held --db P --meeting <1 の MTG> --held-at 2027-01-18T05:00:00Z --member m-006`（`--now 2027-02-18T01:00:00Z` 相当で `cli::run` を呼ぶ）の出力が `cs_meeting_id=<N> held_date=2027-01-18`・終了コード 0。もう一度同じものを流すと終了コード 1。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`tests_rl06.rs` を含め、今のテストは変えずに通る）。
3. `git diff --stat $(git merge-base origin/main HEAD)` に、上の「触るファイル」以外が出ない。

## やらないこと

- 実施の記録の取り消し・書き換え（要るときは別のタスク）。
- Zoom の会議・録画から実施を取ること（RL07）。
- RL09（段階）の変更（RL09 は `ops_cs_meetings.held_date` を読むだけなので、この直しでそのまま使える）。

## 分からないとき

README の「分からないとき」に従う。
