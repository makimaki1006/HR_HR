# RL07: Zoom の録画と取引の結び付け

- ブランチ: `task/RL07-recording-linking`
- 前提: RL06 がマージ済み、**HR_HR PR #577（商談メモの結び付けの作り直し）がマージ済み**。マージ前に着手しない
- 外部サービス: **触らない**（録画・案内は架空のサンプル SQL から入れる）
- マイグレーション番号: `0007`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.6・§5

## 目的

営業・CS は個人の Zoom の部屋を同じミーティング ID のまま何社にも案内する。だから「ミーティング ID → 顧客」が決まらない。
録画を取引に結び付ける段を、決めきれないときは **保留** にする形で作る。保留には理由と候補の取引を付け、人が選べるようにする。人が決めた結び付けは自動で上書きしない。

商談の件数は HubSpot の出来事で数える（RL04）。録画の結び付けが保留でも件数は変わらない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0007_recordings.sql` | 新規。表 7 つ・ビュー 2 本 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/link.rs` | 新規。結び付け |
| `src/rikurozi_ops/fixtures/sample_rl07.sql` | 新規。架空 |
| `src/rikurozi_ops/mod.rs` | `pub mod link;` と `#[cfg(test)] mod tests_rl07;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `load-sample-rl07`・`link-recordings`・`link-set` を足す |
| `src/rikurozi_ops/tests_rl07.rs` | 新規 |

`src/deal_note/` は **変えない**。社名の正規化など使い回せる関数があれば `pub` のものだけを呼ぶ。`pub` でなければ同じ決まりを `link.rs` に書き、PR の本文に「どの関数と同じ決まりか」を書く。

## やること

### 1. 表（`0007_recordings.sql`、すべて `STRICT`）

| 表 | 列 |
|---|---|
| `ops_meeting_recordings` | recording_id INTEGER PK / zoom_meeting_uuid TEXT NOT NULL UNIQUE（回ごとに違う。キー）/ zoom_meeting_id TEXT NOT NULL（部屋の番号。キーにしない）/ host_member_id TEXT NULL FK / topic TEXT NULL 🔒 / start_at TEXT NOT NULL / start_date TEXT NOT NULL / duration_sec INTEGER NULL CHECK (>= 0) / participants_status TEXT NOT NULL CHECK IN (`fetched`,`not_fetched`) / raw_id INTEGER NULL FK |
| `ops_meeting_participants` | recording_id FK / seq INTEGER / display_name TEXT NULL 🔒 / is_internal INTEGER NOT NULL CHECK IN (0,1) / PK (recording_id, seq) |
| `ops_meeting_segments` | segment_id INTEGER PK / recording_id FK / seq INTEGER NOT NULL / start_offset_sec INTEGER NOT NULL DEFAULT 0 / end_offset_sec INTEGER NULL / UNIQUE (recording_id, seq) |
| `ops_meeting_invitations` | invitation_id INTEGER PK / deal_id FK NOT NULL / zoom_meeting_id TEXT NOT NULL / scheduled_at TEXT NOT NULL / scheduled_date TEXT NOT NULL / sent_at TEXT NULL / source_updated_at TEXT NULL / source TEXT NOT NULL / source_key TEXT NOT NULL / UNIQUE (source, source_key) |
| `ops_segment_links` | segment_id PK FK / deal_id NULL FK / status TEXT NOT NULL CHECK IN (`linked`,`pending`,`internal_only`) / reason_code TEXT NOT NULL / method TEXT NOT NULL CHECK IN (`auto`,`manual`) / rule TEXT NOT NULL / decided_by TEXT NOT NULL / decided_at TEXT NOT NULL / CHECK ((status = 'linked') = (deal_id IS NOT NULL)) |
| `ops_segment_link_candidates` | segment_id FK / deal_id FK / PK (segment_id, deal_id) |
| `ops_cs_meeting_segments` | cs_meeting_id FK / segment_id FK / PK (cs_meeting_id, segment_id) |

ビュー:
- `ops_v_segment_link_queue(segment_id, recording_id, start_at, reason_code, candidate_deal_ids)`: `status='pending'` の区切り。`candidate_deal_ids` は候補の deal_id を小さい順に `,` でつないだ文字列（候補が無ければ NULL）。
- `ops_v_recording_link_rate(day, host_member_id, segments, linked, pending, internal_only)`: 録画の `start_date` × 主催者。

モック版は 1 本の録画に区切り 1 つ（seq 1、offset 0、end NULL）。サンプルで入れる。

### 2. 結び付けの決まり（`link.rs`、版 `link:v1`）

`pub fn link_segments(conn: &mut Connection, now: &str) -> anyhow::Result<LinkSummary>`（件数: linked・pending・internal_only）

- **1 トランザクションで、`method='auto'` の結び付けとその候補を全部消してから作り直す**。`method='manual'` の区切りには触らない（候補も消さない）。
- 案内は、同じ (取引, zoom_meeting_id) のうち **最新の 1 通** だけを使う（`source_updated_at`、無ければ `sent_at`、無ければ `invitation_id` が最大のもの。レビュー指摘 必-6）。以下「案内」はこの最新のものだけ。
- 区切りごとに、その録画について次の集合を作る:
  - **社名** C: `ops_companies.name` を正規化（NFKC、空白を除く、`株式会社`・`有限会社`・`合同会社` を除く）して 2 文字以上のもののうち、正規化した `topic` に含まれる会社。その会社の取引のうち、同じ `zoom_meeting_id` の案内がある取引。会社に案内のある取引が 1 つも無ければ、その会社の取引全部。
  - **予定** S: 同じ `zoom_meeting_id` の案内で、`scheduled_date` が録画の `start_date` と同じで、`scheduled_at` と `start_at` の差が 30 分以内（ちょうど 30 分は入る）の取引。
  - **同じ日** D: 同じ `zoom_meeting_id` の案内で、`scheduled_date` が録画の `start_date` と同じ取引。
  - **同じ部屋** M: 同じ `zoom_meeting_id` の案内がある取引全部。
- 判定（上から順に、最初に当たったもの）:

| # | 条件 | 結果 | reason_code | 候補 |
|---|---|---|---|---|
| 1 | `participants_status='fetched'` で、参加者が 1 人以上いて全員 `is_internal=1` | internal_only | `internal_only` | なし |
| 2 | \|C\| = 1、その取引が S にある | linked | `company_schedule` | |
| 3 | \|C\| = 1、S が空でない（C の取引は S に無い） | pending | `company_schedule_conflict` | C ∪ S |
| 4 | \|C\| = 1、その取引が D にある | linked | `company_same_day` | |
| 5 | \|C\| = 1 | pending | `company_without_same_day_invitation`（必-7） | C |
| 6 | \|C\| ≥ 2、C ∩ S がちょうど 1 | linked | `company_schedule` | |
| 7 | \|C\| ≥ 2 | pending | `company_multiple` | C |
| 8 | \|S\| = 1 | linked | `schedule` | |
| 9 | \|S\| ≥ 2 | pending | `schedule_multiple` | S |
| 10 | `participants_status='not_fetched'` | pending | `participants_not_fetched`（必-7。「社内だけ」にしない） | D、空なら M |
| 11 | D か M が空でない | pending | `no_schedule` | D、空なら M |
| 12 | どれでもない | pending | `no_candidate` | なし（サンプルには無い。単体テストで 1 件確かめる） |

- 同じ日の重複: 上の判定のあと、auto の linked のうち同じ取引・同じ `start_date` のものが 2 つ以上あれば、強さ（`company_schedule` 3、`company_same_day` 2、`schedule` 1）がいちばん強いものだけを残す。ほかは pending・`same_day_duplicate`・候補はその取引。いちばん強いものが 2 つ以上なら全部 pending（`same_day_duplicate`）。**手で決めた linked は比べ合いに入れず、常に残す**。
- 書く値: `method='auto'`、`rule='link:v1'`、`decided_by='auto:link:v1'`、`decided_at=now`。

`pub fn set_link_manual(conn, segment_id, deal_id: Option<i64>, member_id, now) -> anyhow::Result<()>`
- `deal_id` があれば linked（`reason_code='manual'`）、無ければ internal_only（`reason_code='manual_internal'`）。`method='manual'`、`decided_by=member_id`。候補は消す。知らない区切り・取引・メンバーはエラー。

### 3. CS の MTG と区切りの対応

`link_segments` の最後に、`ops_cs_meeting_segments` を作り直す（全部消してから作る）: linked の区切り（auto・manual とも）の取引に CS の案件があり、その案件の MTG で `held_date` が録画の `start_date` と同じものがあれば対応させる。

### 4. CLI

- `load-sample-rl07 [--db PATH]`: `migrate` してから `fixtures/sample_rl07.sql` を当てる。`ops_members` が空ならエラー（先に `load-sample`）。既に録画があればエラー。
- `link-recordings [--db PATH]`: `linked=N pending=N internal_only=N`。
- `link-set [--db PATH] --segment N (--deal N | --internal) --member M`: 手で決める。

## サンプル `fixtures/sample_rl07.sql`（架空。RL01 の `load_sample` の上）

RL01 の会社: 1 `株式会社サンプル物流`（取引 1）、2 `サンプル運輸株式会社`（取引 2）、3 `有限会社サンプル倉庫`（取引 3 と 6）。正規化すると `サンプル物流`・`サンプル運輸`・`サンプル倉庫`。

部屋の番号はすべて `90000000001`、主催者はすべて m-002。録画ごとに区切り 1 つ（segment_id は録画と同じ番号）。

**案内**（source `hubspot`、source_key は `sample-inv-{invitation_id}`。sent_at は NULL）

| invitation_id | 取引 | scheduled_at | source_updated_at | 使われるか |
|---|---|---|---|---|
| 1 | 1 | 2027-01-08T01:10:00Z | 2027-01-05T00:00:00Z | 使わない（取引 1 の古い案内） |
| 2 | 2 | 2027-01-08T05:20:00Z | 2027-01-05T00:00:00Z | 使わない（取引 2 の古い案内） |
| 3 | 3 | 2027-01-09T01:00:00Z | 2027-01-02T00:00:00Z | 使わない（日程を変える前の案内） |
| 4 | 3 | 2027-01-15T01:00:00Z | 2027-01-07T00:00:00Z | 使う |
| 5 | 1 | 2027-01-12T01:05:00Z | 2027-01-10T00:00:00Z | 使う |
| 6 | 2 | 2027-01-13T01:15:00Z | 2027-01-11T00:00:00Z | 使う |

**録画**

| recording | topic | start_at | participants_status | 参加者 |
|---|---|---|---|---|
| 1 | `サンプル物流様 打ち合わせ` | 2027-01-12T01:00:00Z | fetched | 社内 1・社外 1 |
| 2 | `定例` | 2027-01-13T01:00:00Z | fetched | 社内 1・社外 1 |
| 3 | `サンプル倉庫様` | 2027-01-09T01:00:00Z | fetched | 社内 1・社外 1 |
| 4 | `打ち合わせ` | 2027-01-11T02:00:00Z | not_fetched | なし |
| 5 | `社内MTG` | 2027-01-11T05:00:00Z | fetched | 社内 2 |
| 6 | `サンプル運輸様` | 2027-01-12T01:20:00Z | fetched | 社内 1・社外 1 |
| 7 | `サンプル物流様 追加` | 2027-01-12T06:00:00Z | fetched | 社内 1・社外 1 |
| 8 | `ご相談` | 2027-01-14T01:00:00Z | fetched | 社内 1・社外 1 |

**CS**: 取引 3 の案件（received 2027-01-08T00:00:00Z）と、その kickoff の MTG（held 2027-01-09T01:00:00Z、source `manual`、source_key `sample:kickoff-3`）。

## テスト（`tests_rl07.rs`。`migrate` → `load_sample` → `sample_rl07.sql` → `link_segments`、`now = 2027-01-16T00:00:00Z`）

**判定**（`(区切り, status, deal_id, reason_code, 候補)`）

| 区切り | status | deal | reason_code | 候補 | 確かめていること |
|---|---|---|---|---|---|
| 1 | linked | 1 | company_schedule | | 社名と予定（差 5 分）が同じ取引 |
| 2 | linked | 2 | schedule | | 社名なし・予定が 1 つ（差 15 分） |
| 3 | pending | | company_without_same_day_invitation | 3 | 社名は取引 3 に当たるが、取引 3 の最新の案内は 01-15。古い 01-09 の案内では付けない（必-6・必-7） |
| 4 | pending | | participants_not_fetched | 1,2,3 | 参加者を取れていない録画を「社内だけ」にしない。同じ日の案内が無いので同じ部屋の全部 |
| 5 | internal_only | | internal_only | | |
| 6 | pending | | company_schedule_conflict | 1,2 | 社名は取引 2、予定（差 15 分）は取引 1 |
| 7 | pending | | same_day_duplicate | 1 | 社名で取引 1 の同じ日（company_same_day）だが、同じ日に区切り 1（company_schedule）が取引 1 に付いている |
| 8 | pending | | no_schedule | 1,2,3 | 社名なし・その日の案内なし・参加者は取れている。同じ部屋の案内はあるので候補はその全部 |

- `link_segments` の戻り値: linked 2・pending 5・internal_only 1。
- `ops_v_segment_link_queue` の区切り 4 の `candidate_deal_ids` が `1,2,3`。
- `ops_v_recording_link_rate` の (2027-01-12, m-002): segments 3、linked 1、pending 2、internal_only 0。

**手で決める**
- `set_link_manual(3, Some(3), "m-006", ...)` のあと `link_segments` をもう一度流すと、区切り 3 は linked・deal 3・`manual` のまま。区切り 3 の候補は無い。
- このとき `ops_cs_meeting_segments` に (取引 3 の kickoff, 区切り 3) が 1 行（MTG の held_date と録画の start_date が同じ 2027-01-09）。
- `set_link_manual(7, Some(1), "m-002", ...)` のあと流し直すと、区切り 7 は manual のまま linked、区切り 1（auto、同じ取引・同じ日）も linked のまま（比べ合いは auto どうしだけ）。
- 知らない区切り・取引・メンバーはエラー。

**冪等**
- `link_segments` を同じ `now` で 2 回流しても、`ops_segment_links`・候補・`ops_cs_meeting_segments` の中身が同じ。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. 次を流して、最後の出力が `linked=2 pending=5 internal_only=1`。
   ```sh
   rm -f data/rikurozi_ops/rl07.db
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl07.db
   cargo run -q --bin rikurozi_ops -- load-sample-rl07 --db data/rikurozi_ops/rl07.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-16T00:00:00Z link-recordings --db data/rikurozi_ops/rl07.db
   ```
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。`src/deal_note/` に差分が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- Zoom・HubSpot から録画・参加者・案内を読むこと（後の取り込みのタスク）。
- 文字起こしを使った判定、1 本の録画を複数の区切りに分けること（第 2 段階）。
- `src/deal_note/` を変えること、商談メモの処理とこの結び付けを一本にすること（別に決める）。
- 画面（保留の一覧から人が選ぶ画面は後のタスク）。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。
