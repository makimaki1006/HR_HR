# RL07: Zoom の録画と取引の結び付け

- ブランチ: `task/RL07-recording-linking`（2026-12-21 の実装はワークスペースのブランチ `makimaki1006/rl07-impl` で行った）
- 前提: RL06 がマージ済み、**HR_HR PR #577（商談メモの結び付けの作り直し）がマージ済み**（2026-12-18 にマージ済み）
- 着手条件（#577 のマージ後に確かめる）: `src/deal_note/link.rs` に `pub struct Cand`・`pub struct LinkInput`・`pub struct LinkResult`・`pub fn link_one`・`pub fn resolve_same_day` があり、`LinkResult.zoom_id_check` の文言が下の「読み替えの表」の 14 個と同じ。違っていたら実装せず、PR を下書きにして違いを書いて質問する（2026-12-21 に確かめた: 5 つとも有り、文言も 14 個とも同じ）
- 決定: 2026-12-21 オーナー「RL07 を 1 月に入れる」（業務フローと実装の突き合わせレビュー §5 の 5、おすすめどおり）。結び付けの結果は管理用のフォルダにだけ書き出す（メンバー用は作らない。RL38 と同じ決定）
- 外部サービス: **触らない**（録画・案内は架空のサンプル SQL から入れる）
- マイグレーション番号: `0028`（予約していた `0007` は使わない。RL07 は RL38 の `0027` のあとに入るので、次の空き番号にした。`0007` にすると新しい DB では `0008`〜`0027` より先に当たる。2026-12-21 に RL38 が先にマージされて `0027` を使ったので、`0027` から `0028` にずらした）
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.6・§5

## 目的

営業・CS は個人の Zoom の部屋を同じミーティング ID のまま何社にも案内する。だから「ミーティング ID → 顧客」が決まらない。
録画を取引に結び付ける段を、決めきれないときは **保留** にする形で作る。保留には理由と候補の取引を付け、人が選べるようにする。人が決めた結び付けは自動で上書きしない。

商談の件数は HubSpot の出来事で数える（RL04）。録画の結び付けが保留でも件数は変わらない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0028_recordings.sql` | 新規。表 7 つ・ビュー 2 本 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/link.rs` | 新規。結び付け |
| `src/rikurozi_ops/fixtures/sample_rl07.sql` | 新規。架空 |
| `src/rikurozi_ops/link_export.rs` | 新規。結び付けの結果の書き出し（下の 5、2026-12-21 に足した） |
| `src/rikurozi_ops/mod.rs` | `pub mod link;`・`pub mod link_export;` と `#[cfg(test)] mod tests_rl07;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `load-sample-rl07`・`link-recordings`・`link-set`・`export-links` を足す |
| `src/rikurozi_ops/tests_rl07.rs` | 新規 |
| `docs/rikurozi_ops/tasks/RL07-recording-deal-linking.md`・`README.md` | この仕様書の直しと、README の RL07 の状態の 1 行 |

`src/deal_note/` は **変えない**。判定は `crate::deal_note::link::{link_one, resolve_same_day}` を **そのまま呼ぶ**（設計 §5。社名の比べ方・予定の 30 分・宛名の決まりを `link.rs` に書き写さない。PR #602 レビュー 必-7）。この基盤の `link.rs` に書くのは、表から入力を作ること、結果を読み替えること、この基盤が足す 3 つの決まりだけ。

## やること

### 1. 表（`0028_recordings.sql`、すべて `STRICT`）

| 表 | 列 |
|---|---|
| `ops_meeting_recordings` | recording_id INTEGER PK / zoom_meeting_uuid TEXT NOT NULL UNIQUE（回ごとに違う。キー）/ zoom_meeting_id TEXT NOT NULL（部屋の番号。キーにしない）/ host_member_id TEXT NULL FK / topic TEXT NULL 🔒 / start_at TEXT NOT NULL / start_date TEXT NOT NULL / duration_sec INTEGER NULL CHECK (>= 0) / participants_status TEXT NOT NULL CHECK IN (`fetched`,`not_fetched`) / raw_id INTEGER NULL FK |
| `ops_meeting_participants` | recording_id FK / seq INTEGER / display_name TEXT NULL 🔒 / is_internal INTEGER NOT NULL CHECK IN (0,1) / PK (recording_id, seq) |
| `ops_meeting_segments` | segment_id INTEGER PK / recording_id FK / seq INTEGER NOT NULL / start_offset_sec INTEGER NOT NULL DEFAULT 0 / end_offset_sec INTEGER NULL / UNIQUE (recording_id, seq) |
| `ops_meeting_invitations` | invitation_id INTEGER PK / deal_id FK NOT NULL / zoom_meeting_id TEXT NOT NULL / occurrence_key TEXT NOT NULL（会議の **回** のキー。HubSpot の会議の ID。再送・日程変更は同じ回）/ scheduled_at TEXT NOT NULL / scheduled_date TEXT NOT NULL / recipient_names TEXT NULL 🔒（案内の宛名。`、` 区切り）/ sent_at TEXT NULL / source_updated_at TEXT NULL / source TEXT NOT NULL / source_key TEXT NOT NULL / UNIQUE (source, source_key) |
| `ops_segment_links` | segment_id PK FK / deal_id NULL FK / status TEXT NOT NULL CHECK IN (`linked`,`pending`,`internal_only`) / reason_code TEXT NOT NULL / method TEXT NOT NULL CHECK IN (`auto`,`manual`) / rule TEXT NOT NULL / decided_by TEXT NOT NULL / decided_at TEXT NOT NULL / CHECK ((status = 'linked') = (deal_id IS NOT NULL)) |
| `ops_segment_link_candidates` | segment_id FK / deal_id FK / PK (segment_id, deal_id) |
| `ops_cs_meeting_segments` | segment_id PK FK（1 つの区切りは 1 つの MTG にだけ）/ cs_meeting_id FK NOT NULL |

ビュー:
- `ops_v_segment_link_queue(segment_id, recording_id, start_at, reason_code, candidate_deal_ids)`: `status='pending'` の区切り。`candidate_deal_ids` は候補の deal_id を小さい順に `,` でつないだ文字列（候補が無ければ NULL）。
- `ops_v_recording_link_rate(day, host_member_id, segments, linked, pending, internal_only)`: 録画の `start_date` × 主催者。

モック版は 1 本の録画に区切り 1 つ（seq 1、offset 0、end NULL）。サンプルで入れる。

### 2. 結び付け（`link.rs`、版 `link:v1`）

`pub fn link_segments(conn: &mut Connection, now: &str) -> anyhow::Result<LinkSummary>`（件数: linked・pending・internal_only・cs_meeting_ambiguous。linked・pending・internal_only は流したあとの `ops_segment_links` の全部の数で、人が決めた行も入る）

- **1 トランザクションで、`method='auto'` の結び付けとその候補を全部消してから作り直す**。`method='manual'` の区切りには触らない（候補も消さない）。
- 手順（区切りごと）:
  1. **社内だけ**（この基盤の決まり。`link_one` より先）: `participants_status='fetched'` で、参加者が 1 人以上いて全員 `is_internal=1` なら internal_only（`internal_only`）。`link_one` は呼ばない。
  2. **回を選ぶ**（設計 §3.6、PR #602 レビュー 必-8）: 同じ `zoom_meeting_id` の案内を (取引, `occurrence_key`) ごとにまとめ、各回は案内のうち **最新の 1 通**（`source_updated_at`、無ければ `sent_at`、無ければ `invitation_id` が最大）を使う。比べ方は「`source_updated_at`（無ければ `sent_at`）の新しい方、同じ・両方無いなら `invitation_id` の大きい方。値の無い案内は値のある案内より古いとみなす」（設計役の案、オーナー未合意）。取引ごとに、その録画に当てる回を 1 つ選ぶ: 録画と同じ業務日の回があれば、そのうち予定の時刻が録画の開始にいちばん近い回（同じなら `occurrence_key` の順。時刻が分からない回 `scheduled_time_known = 0` は時刻が分かる回より後。RL40c）。無ければ予定がいちばん新しい回。別の回（翌週の定例など）の案内が来ても、前の回は残る。
  3. **`link_one` の入力を作る**:
     - `Cand`: `deal_id` ＝ この基盤の deal_id を 10 進の文字列、`dealname` ＝ `ops_deals.name`、`meeting_date` ＝ 選んだ回の `scheduled_date`、`jikan` ＝ 選んだ回の `scheduled_at` の日本時間の `HH:MM`（時刻が分からない回は空。#577 と同じく予定の手がかりにしない。RL40c）、`mail_persons` ＝ 選んだ回の `recipient_names`（無ければ空）、`pipeline`・`dealstage` ＝ `ops_deals` の今の値、`owner_id` ＝ 空文字。`zmap` は `zoom_meeting_id` → その部屋の取引の `Cand`（deal_id の順）。
     - `LinkInput`: `meeting_id` ＝ `zoom_meeting_id`、`start_jst` ＝ 録画の `start_at` の日本時間の `YYYY-MM-DDTHH:MM`、`topic` ＝ `topic`（NULL は空文字）、`guest_names` ＝ `is_internal=0` の参加者の `display_name`（`not_fetched` は空）。
  4. `link_one` を呼ぶ。
  5. **社名だけで同じ日の案内が無い**（この基盤の決まり。必-7）: 結果が `社名で特定` で、その取引の選んだ回の `scheduled_date` が録画の `start_date` と違えば、pending（`company_without_same_day_invitation`）、候補はその取引 1 つ。件名を使い回した部屋で、昔の案内の取引に付けないため。
  6. **参加者を取れていない**（この基盤の決まり。必-7）: `participants_status='not_fetched'` で、ここまでの結果が保留なら、reason_code を `participants_not_fetched` にする（候補は `link_one` の候補のまま。5 で保留にしたときは 5 の候補）。結び付いていれば変えない。案内の無い部屋（`no_invitation`）も、参加者を取れていなければ `participants_not_fetched`（候補なし）にする（設計 §5 の 4 のとおり。参加者を取れば「社内だけ」になる場合があり、人が次にやることは参加者を取りに行くことなので。2026-12-21 PR #659 のレビューで、設計と食い違っていた案を直した）。
  - 5・6 で保留にした区切りは `resolve_same_day` に渡さない（`resolve_same_day` は結び付いた結果しか見ないので、渡しても同じ）。
- 同じ日の重複: 全部の区切りの結果（社内だけを除く）を `resolve_same_day` にまとめて渡す（日付は録画の `start_date`）。`existing` には、手で決めた linked の (deal_id, `start_date`) を入れる（手で決めた結び付けは常に残し、同じ日・同じ取引の弱い自動の結び付けを保留にする。#577 の「前の周回」と同じ扱い）。
- 読み替えの表（`zoom_id_check` → この基盤の値。表に無い文言が来たらエラーで何も書かない。#577 の文言が変わったことに気づくため）:

| `zoom_id_check` | status | reason_code |
|---|---|---|
| 社名で特定 | linked | `company` |
| 社名と予定で特定 | linked | `company_schedule` |
| 予定と宛名で特定 | linked | `schedule_recipient` |
| 予定で特定 | linked | `schedule` |
| 同日と宛名で特定 | linked | `same_day_recipient` |
| 会議IDが表に無い | pending | `no_invitation` |
| 社名と予定が別の取引 | pending | `company_schedule_conflict` |
| 社名が複数 | pending | `company_multiple` |
| 同じ社名の取引が複数 | pending | `same_company_multiple` |
| 社名が候補に無い | pending | `company_not_in_candidates` |
| 予定と宛名が別の取引 | pending | `schedule_recipient_conflict` |
| 同じ時刻の候補が複数 | pending | `schedule_multiple` |
| 決め手が無い | pending | `no_decisive_clue` |
| 同じ取引に別の録画 | pending | `same_day_duplicate` |

- linked かどうかは `LinkResult::linked()`（`confidence` が `高`）で決め、上の表の status と食い違えばエラー。linked の取引は `LinkResult.deal_id` を数に戻したもの。
- 保留の候補（必-6）: `LinkResult.candidates`（`"id:取引名 / id:取引名"`、#577 の決まりで 5 件まで）を、その部屋の候補（`link_one` に渡した `Cand`）から #577 の `short_list` と同じ `id:取引名の先頭 20 文字` を作って先頭から順に当てて読む（取引名に ` / ` や `:` が入っていても読み違えない。` / ` で区切ると、取引名に ` / ` がある 1 件のせいで結び付けの全体が失敗するため）。当てはまる候補が無ければエラー。上の 5 で付けた候補はその取引だけ。社内だけ・`no_invitation` は候補なし。
- 書く値: `method='auto'`、`rule='link:v1'`、`decided_by='auto:link:v1'`、`decided_at=now`。

`pub fn set_link_manual(conn, segment_id, deal_id: Option<i64>, member_id, now) -> anyhow::Result<()>`
- `deal_id` があれば linked（`reason_code='manual'`）、無ければ internal_only（`reason_code='manual_internal'`）。`method='manual'`、`decided_by=member_id`。候補は消す。知らない区切り・取引・メンバーはエラー。

### 3. CS の MTG と区切りの対応

`link_segments` の最後に、`ops_cs_meeting_segments` を作り直す（全部消してから作る。設計 §3.6）: linked の区切り（auto・manual とも）の取引に CS の案件があれば、その案件の MTG のうち `held_date` が録画の `start_date` と同じで、`held_at` と録画の `start_at` の差が **2 時間以内**（ちょうど 2 時間は入る）のもののうち、いちばん近いもの。同じ近さの MTG が 2 つ以上なら付けず、`cs_meeting_ambiguous` に数える。

### 4. CLI

- `load-sample-rl07 [--db PATH]`: `migrate` してから `fixtures/sample_rl07.sql` を当てる。`ops_members` が空ならエラー（先に `load-sample`）。既に録画があればエラー。
- `link-recordings [--db PATH]`: `linked=N pending=N internal_only=N`（`cs_meeting_ambiguous` は 0 のとき出さない。1 以上なら同じ行の末尾に ` cs_meeting_ambiguous=N`）。
- `link-set [--db PATH] --segment N (--deal N | --internal) --member M`: 手で決める。出力は `segment_id=N status=linked|internal_only`。
- `export-links [--db PATH] --month YYYY-MM --out-dir DIR`: 下の 5。出力は `segments=N deals=N`。DB は読み取り専用で開く。
- 終了コードは RL18 の決まり（引数の不足・知らない引数・整数として読めない値・`--deal` と `--internal` の両方か、どちらも無い は 2、データの誤りは 1）。

### 5. 結び付けの結果の書き出し（2026-12-21 に足した。管理用だけ）

決定（2026-12-21 オーナー）: 結び付けの結果を、管理用のフォルダにだけ出す。メンバー用は作らない（RL38 と同じ決定）。録画の文字起こし・参加者名・本文は出さない。
以下のファイルの形・列・理由の言い方は設計役の案（オーナー未合意）。

`pub fn export_links(conn: &Connection, month: &str, out_dir: &Path) -> anyhow::Result<LinkExport>`（`link_export.rs`。DB には書かない）

- 月は録画の開始の業務日（`start_date`）で決める。`out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。UTF-8・BOM 付き・見出しあり。
- `recording_links.csv`（列 `deal_id,hubspot_deal_id,segments_linked,segments_manual,days,first_date,last_date`）: 録画が結び付いた取引ごとの区切りの数（人が決めた数・録画のあった日数・最初と最後の日）。区切りの多い順、同じなら deal_id の順。
- `recording_link_reasons.csv`（列 `status,reason_code,segments,segments_shared_room,label`）: 状態と理由ごとの区切りの数。理由は固定の 20 行（読み替えの表の 14 個と、この基盤の `company_without_same_day_invitation`・`participants_not_fetched`・`internal_only`・`manual`・`manual_internal`、まだ結び付けを流していない `not_run`）を 0 件も含めて出す。`segments_shared_room` は、録画の部屋の番号に 2 つ以上の取引の案内がある区切りの数（同じミーティング ID を何社にも案内している部屋）。`label` は日本語の短い説明。
- 取引名・会社名・件名・参加者名・宛名は出さない（ID と数だけ。jan-mock-plan §5 の項目 5）。
- どちらのファイルも `member_id`・`scope_type` の列を持たないので、`export-views`（RL21）は `all/`（管理）にだけ置く。`views.manage_only_files` は変えない。
- 書き出しの束（`<作業>/<日>/export/links`）に置いて `export-views` に渡す。`run-daily` には入れない（録画と案内の取り込みがまだ無いため）。

## サンプル `fixtures/sample_rl07.sql`（架空。RL01 の `load_sample` の上）

RL01 の取引名と、`link_one` の社名の部分（`company_key`）: 取引 1 `株式会社サンプル物流_本社` → `サンプル物流`、取引 2 `サンプル運輸株式会社` → `サンプル運輸`、取引 3 `有限会社サンプル倉庫` → `サンプル倉庫`。

部屋の番号はすべて `sample-room-1`、主催者はすべて m-002。録画ごとに区切り 1 つ（segment_id は録画と同じ番号）。時刻は UTC で書く（日本時間は +9 時間。どれも同じ業務日に収まる）。

**案内**（source `hubspot`、source_key は `sample-inv-{invitation_id}`。sent_at・recipient_names は NULL）

| invitation_id | 取引 | occurrence_key | scheduled_at | source_updated_at | 扱い |
|---|---|---|---|---|---|
| 1 | 1 | `sample-occ-1a` | 2027-01-08T01:10:00Z | 2027-01-05T00:00:00Z | 取引 1 の前の回。01-12 の案内が来ても残る |
| 2 | 2 | `sample-occ-2a` | 2027-01-08T05:20:00Z | 2027-01-05T00:00:00Z | 取引 2 の前の回 |
| 3 | 3 | `sample-occ-3` | 2027-01-09T01:00:00Z | 2027-01-02T00:00:00Z | 使わない（同じ回の日程を変える前の案内） |
| 4 | 3 | `sample-occ-3` | 2027-01-15T01:00:00Z | 2027-01-07T00:00:00Z | 取引 3 の回（日程を変えたあと） |
| 5 | 1 | `sample-occ-1b` | 2027-01-12T01:05:00Z | 2027-01-10T00:00:00Z | 取引 1 の次の回 |
| 6 | 2 | `sample-occ-2b` | 2027-01-13T01:15:00Z | 2027-01-11T00:00:00Z | 取引 2 の次の回 |

**録画**

| recording | topic | start_at | participants_status | 参加者 |
|---|---|---|---|---|
| 1 | `サンプル物流様 打ち合わせ` | 2027-01-12T01:00:00Z | fetched | 社内 1・社外 1 |
| 2 | `定例` | 2027-01-13T01:00:00Z | fetched | 社内 1・社外 1 |
| 3 | `サンプル倉庫様` | 2027-01-09T01:00:00Z | fetched | 社内 1・社外 1 |
| 4 | `打ち合わせ` | 2027-01-11T02:00:00Z | not_fetched | なし |
| 5 | `社内MTG` | 2027-01-11T05:00:00Z | fetched | 社内 2 |
| 6 | `サンプル運輸様` | 2027-01-12T01:20:00Z | fetched | 社内 1・社外 1 |
| 7 | `定例` | 2027-01-12T01:25:00Z | fetched | 社内 1・社外 1 |
| 8 | `ご相談` | 2027-01-14T01:00:00Z | fetched | 社内 1・社外 1 |
| 9 | `定例` | 2027-01-08T01:05:00Z | fetched | 社内 1・社外 1 |

社外の参加者の `display_name` は `ゲスト`（社名・人名に当たらない）。

**CS**: 取引 3 の案件（received 2027-01-08T00:00:00Z）と、その kickoff の MTG（held 2027-01-09T01:00:00Z、source `manual`、source_key `sample:kickoff-3`）。

## テスト（`tests_rl07.rs`。`migrate` → `load_sample` → `sample_rl07.sql` → `link_segments`、`now = 2027-01-16T00:00:00Z`）

**判定**（`(区切り, status, deal_id, reason_code, 候補)`。期待値は #577 の `link_one` の決まりで計算した）

| 区切り | status | deal | reason_code | 候補 | 確かめていること |
|---|---|---|---|---|---|
| 1 | linked | 1 | company | | 社名で 1 取引（予定も同じ取引で差 5 分） |
| 2 | linked | 2 | schedule | | 社名なし・予定が 1 つ（取引 2 の次の回、差 15 分） |
| 3 | pending | | company_without_same_day_invitation | 3 | 社名は取引 3 だが、取引 3 の回の最新の案内は 01-15。同じ回の古い 01-09 の案内では付けない（必-6・必-7） |
| 4 | pending | | participants_not_fetched | 1,2,3 | 参加者を取れていない録画を「社内だけ」にしない。候補は `link_one` の候補（同じ日の回が無いので部屋の全部） |
| 5 | internal_only | | internal_only | | `link_one` を呼ばない |
| 6 | pending | | company_schedule_conflict | 1,2 | 社名は取引 2、予定（差 15 分）は取引 1 |
| 7 | pending | | same_day_duplicate | 1 | 予定で取引 1（差 20 分）だが、同じ日に区切り 1 が社名（より強い）で取引 1 に付いている（`resolve_same_day`） |
| 8 | pending | | no_decisive_clue | 1,2,3 | 社名なし・その日の回なし |
| 9 | linked | 1 | schedule | | 取引 1 の前の回（01-08、差 5 分）。次の回の案内が来ても前の回で付けられる（必-8） |

- `link_segments` の戻り値: linked 3・pending 5・internal_only 1・cs_meeting_ambiguous 0。
- `ops_v_segment_link_queue` の区切り 4 の `candidate_deal_ids` が `1,2,3`。
- `ops_v_recording_link_rate` の (2027-01-12, m-002): segments 3、linked 1、pending 2、internal_only 0。
- 読み替えの表の単体: 14 個の文言がそれぞれ決まった値になる。表に無い文言（例 `新しい理由`）はエラー。
- `link_one` の入力の単体: 区切り 1 の `LinkInput` が (`sample-room-1`, `2027-01-12T10:00`, `サンプル物流様 打ち合わせ`, [`ゲスト`])。取引 1 の `Cand` は `meeting_date` `2027-01-12`・`jikan` `10:05`、録画 9 に対しては `2027-01-08`・`10:10`。

**手で決める**
- `set_link_manual(3, Some(3), "m-006", ...)` のあと `link_segments` をもう一度流すと、区切り 3 は linked・deal 3・`manual` のまま。区切り 3 の候補は無い。
- このとき `ops_cs_meeting_segments` に (区切り 3, 取引 3 の kickoff) が 1 行（MTG の held_at と録画の start_at が同じ 2027-01-09T01:00:00Z）。
- `set_link_manual(7, Some(1), "m-002", ...)` のあと流し直すと、区切り 7 は manual のまま linked、区切り 1（auto、社名）も linked のまま（社名で決めた結び付けは `existing` があっても残る）。
- `set_link_manual(2, Some(2), "m-002", ...)` のあと流し直しても区切り 2 は manual のまま。
- 知らない区切り・取引・メンバーはエラー。

**CS の MTG の対応**（上の手で決めたあと）
- 取引 3 の案件に MTG を 2 つ足す（held 2027-01-09T00:30:00Z と 2027-01-09T01:30:00Z、source `manual`）。元の kickoff（01:00）があるので区切り 3 は kickoff に付く。元の kickoff の held_at を NULL にして流し直すと、30 分前と 30 分後の 2 つが同じ近さなので付けず、`cs_meeting_ambiguous` が 1。
- 差がちょうど 2 時間の MTG だけなら付き、2 時間 1 秒なら付かない。

**同じミーティング ID の別の形**（サンプルの外に、テストの中で足す。2026-12-21 に足した）
- 同じ部屋で同じ日に 2 つの取引の予定があり、どちらも予定の時刻と 30 分以内 → pending（`schedule_multiple`）、候補は 2 つの取引。
- 案内の無い部屋 → pending（`no_invitation`、候補なし）。参加者を取れていなければ `participants_not_fetched`（候補なし）。
- 取引名に ` / ` が入っていても、結び付けの全体が止まらず、保留の候補を正しく読む。
- 値の無い案内は値のある案内より古いとみなす（番号が大きくても、並びが逆でも）。
- 人が別の録画をある取引に結び付けた日・取引と同じ日に、予定だけで付いた自動の区切り → pending（`same_day_duplicate`）。
- 同じ回の案内の最新の選び方: `source_updated_at` → `sent_at` → `invitation_id`。

**書き出し**（区切り 7 を人が取引 1 に決めて流し直したあと、`export_links(.., "2027-01", ..)`）
- `segments=9 deals=2`。`recording_links.csv` は `1,sample-d-1,3,1,2,2027-01-08,2027-01-12` と `2,sample-d-2,1,0,1,2027-01-13,2027-01-13`。
- `recording_link_reasons.csv` は 20 行（0 件も）で合計 9。`company` 1・`manual` 1・`schedule` 2・`no_decisive_clue` 1・`internal_only` 1 で、どれも `segments_shared_room` は同じ数（サンプルの部屋は 3 つの取引に案内している）。
- 件名・参加者名・取引名（`サンプル物流`・`ゲスト`・`定例`・`サンプルB`）がどちらのファイルにも無い。
- 結び付けを流す前は `not_run` が 9。別の月は 0 件。空でない出力先・形の違う月はエラー。

**冪等**
- `link_segments` を同じ `now` で 2 回流しても、`ops_segment_links`・候補・`ops_cs_meeting_segments` の中身が同じ。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. 次を流して、最後の出力が `linked=3 pending=5 internal_only=1`。続けて `export-links --month 2027-01 --out-dir <空のディレクトリ> --db data/rikurozi_ops/rl07.db` が `segments=9 deals=2` を出す。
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
- 録画・参加者・案内の取り込み（`ingest`・`run-daily`・受け渡しの形）。2026-12-21 時点の本物のデータ（受け渡しの HubSpot・Zoom Phone）には録画も会議の案内も無いので、本物のデータでは `link-recordings` は 0 件のまま。取り込みは別のタスク（受け渡しの形 `data-request.md` を足すところから）。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。
