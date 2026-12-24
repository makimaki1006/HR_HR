# RL09: CS の業務の段階（チェック表と期限）

- ブランチ: `task/RL09-cs-steps`
- 前提: RL06 がマージ済み（MTG・準備・議事・宿題を使う）。RL06a（人が「実施した」を付ける）は無くても動く（`ops_cs_meetings.held_date` を読むだけなので、RL06a の後はステージの記録と人の記録の両方から実施が入る）
- 直し（2026-12-18、1 月の道筋の決定。[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §4.1）: 初回 MTG の実施が無い案件で起点を代える設定 `cs_step.kickoff_fallback` を足した（既定は代えない）。契約開始日は RL16 で取り込みの許可リストに入る
- 外部サービス: **触らない**
- マイグレーション番号: `0009`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.5「CS の業務の段階」・§6.8

## 目的

CS の案件 1 件ごとに、受注から運用までの **業務の段階**（引き継ぎ・契約開始の連絡・MTG の準備・MTG の後・求人の掲載・週ごとの整理）を並べ、どれが済んだか・期限を過ぎたものはどれかを、見る日の時点で出す。マネジメントする人が「漏れ」を見られるようにし、メンバーには業務の手順書（マニュアル）の骨組みになる。

- 段階の定義（何を・誰が・いつまでに）は **表の行** で持つ。コードに書かない。
- 既にある事実（割り振り・MTG の実施・準備・議事・宿題）から分かる段階は **自動で済み** にする。それ以外は人が「済み」「対象外」を付ける。同じ事実を 2 か所に持たない。
- 付けた記録は履歴で持ち、最新の行が今の状態。

> **[仮] オーナーの業務に合わせて後で改修する前提。**
> 段階の一覧は、オーナーの手書きのメモ（2026-12-18 受領。CS の案件管理の流れ）を一般的な形にしたもの。読みに自信のない所はオーナーに確認中で、次は決めつけずに仮にしている。
> - 「LD」: 誰かは確認中。段階の担い手 `actor` の値 `lead`（CS の上位の担当。リーダー・上長・制作の担当などのどれか）として置く。
> - 「（外部の拠点に）一次対応を依頼」: 依頼先と何の一次対応かは確認中。段階 `first_response_request`（外部の担当への一次対応の依頼）として置き、担い手 `external` は使わない（依頼するのは CS）。
> - 「gate?」: 掲載前の確認（顧客・社内のどちらか）として段階 `job_approve` を置く。
> - 期限の日数・段階の並び・担い手は一般的な値。**行を変える・足す・`active=0` にするだけで直せる**（テストでも、行を変えると結果が変わることを確かめる）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0009_cs_steps.sql` | 新規。表 2 つ・初期の行 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/cs_steps.rs` | 新規 |
| `src/rikurozi_ops/mod.rs` | `pub mod cs_steps;` と `#[cfg(test)] mod tests_rl09;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `cs-steps`・`cs-step-set` を足す |
| `src/rikurozi_ops/tests_rl09.rs` | 新規 |

サンプルの jsonl は足さない（RL06 までのサンプルの上で、テストが行を直接入れる）。

## やること

### 1. 表（`0009_cs_steps.sql`、すべて `STRICT`）

`ops_cs_step_defs`（段階の定義）:

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| step_key | TEXT | PK | |
| seq | INTEGER | NOT NULL UNIQUE | 並び |
| phase | TEXT | NOT NULL, CHECK IN (`handoff`,`contract_start`,`meeting_prep`,`meeting`,`after_meeting`,`job_posting`,`operation`) | まとまり |
| label | TEXT | NOT NULL | |
| scope | TEXT | NOT NULL, CHECK IN (`engagement`,`meeting`,`week`) | 案件に 1 つ / MTG ごと / 週ごと |
| meeting_kind | TEXT | NULL, CHECK (`meeting_kind` IS NULL OR `scope`='meeting') | `ops_cs_meetings.kind` の値。NULL はすべての種類 |
| actor | TEXT | NOT NULL, CHECK IN (`fs`,`cs`,`lead`,`external`) | 担い手 [仮] |
| anchor | TEXT | NOT NULL, CHECK IN (`received`,`contract_start`,`kickoff_held`,`meeting`,`meeting_held`,`week`) | 期限の起点（下の 3） |
| offset_days | INTEGER | NULL | 起点からの暦の日数（負なら前）。NULL は期限なし |
| auto | TEXT | NOT NULL, CHECK IN (`none`,`assigned`,`prep_ready`,`meeting_held`,`minutes_confirmed`,`followup_issued`) | 自動で済みにする事実（下の 4） |
| auto_arg | TEXT | NULL, CHECK ((`auto`='prep_ready') = (`auto_arg` IS NOT NULL)) | `prep_ready` の準備の種類（`ops_cs_prep_kinds.kind`、FK） |
| active | INTEGER | NOT NULL DEFAULT 1, CHECK IN (0, 1) | 0 なら一覧に出さない |

- `scope='engagement'` の行の `anchor` は `received`・`contract_start`・`kickoff_held` だけ、`scope='meeting'` は `meeting`・`meeting_held` だけ、`scope='week'` は `week` だけ（CHECK で）。
- `auto` が `assigned` の行は `scope='engagement'`、`meeting_held`・`minutes_confirmed`・`followup_issued` の行は `scope='meeting'`（CHECK で）。

`ops_cs_step_marks`（人が付けた記録。履歴）:

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| engagement_id | INTEGER | NOT NULL, FK → ops_cs_engagements | |
| step_key | TEXT | NOT NULL, FK → ops_cs_step_defs | |
| scope_ref | TEXT | NOT NULL | `engagement` は空文字、`meeting` は `cs_meeting_id` の文字列、`week` はその週の月曜の業務日 |
| state | TEXT | NOT NULL, CHECK IN (`done`,`skipped`,`todo`) | `todo` は付けた記録を戻すとき |
| decided_by | TEXT | NOT NULL, FK → ops_members | |
| decided_at | TEXT | NOT NULL | |
| evidence_kind | TEXT | NOT NULL, CHECK IN (`none`,`url`,`hubspot_id`) | 済んだ証拠の種類 |
| evidence_ref | TEXT | NULL, CHECK ((`evidence_kind`='none') = (`evidence_ref` IS NULL)) | URL か HubSpot のオブジェクト ID。本文は持たない |
| | | PK (engagement_id, step_key, scope_ref, decided_at) | |

初期の行（`INSERT OR IGNORE`、すべて [仮]）:

| seq | step_key | phase | label | scope | meeting_kind | actor | anchor | offset_days | auto | auto_arg |
|---|---|---|---|---|---|---|---|---|---|---|
| 10 | `assigned` | handoff | 担当を決める | engagement | | lead | received | 2 | assigned | |
| 20 | `handoff_job` | handoff | 引き継ぎの材料: 求人 | engagement | | fs | received | 3 | none | |
| 30 | `handoff_plan` | handoff | 引き継ぎの材料: プラン | engagement | | fs | received | 3 | prep_ready | `plan` |
| 40 | `handoff_sheet` | handoff | 引き継ぎの材料: 初回シート | engagement | | fs | received | 3 | prep_ready | `handoff_sheet` |
| 50 | `handoff_fs_cs` | handoff | FS から CS への引き継ぎ | engagement | | fs | received | 3 | none | |
| 60 | `start_call` | contract_start | 契約開始日の電話 | engagement | | cs | contract_start | 0 | none | |
| 70 | `start_mail` | contract_start | 契約開始日のメール | engagement | | cs | contract_start | 0 | none | |
| 80 | `prep_deck` | meeting_prep | MTG の資料 | meeting | | cs | meeting | -1 | prep_ready | `mtg_deck` |
| 90 | `prep_job_draft` | meeting_prep | 求人の初稿 | meeting | kickoff | cs | meeting | -1 | prep_ready | `job_draft` |
| 100 | `prep_lead_review` | meeting_prep | LD との壁打ち | meeting | kickoff | lead | meeting | -1 | none | |
| 110 | `prep_roleplay` | meeting_prep | ロープレ | meeting | kickoff | cs | meeting | -1 | none | |
| 120 | `prep_checklist` | meeting_prep | ヒアリング項目・確認項目の用意 | meeting | kickoff | cs | meeting | -1 | none | |
| 130 | `handoff_cs_lead` | meeting_prep | CS から LD への引き継ぎ | meeting | kickoff | cs | meeting | -1 | none | |
| 140 | `meeting_held` | meeting | MTG の実施 | meeting | | cs | meeting | 0 | meeting_held | |
| 150 | `minutes` | after_meeting | 議事の記録（社内） | meeting | | cs | meeting_held | 1 | minutes_confirmed | |
| 160 | `report_lead` | after_meeting | 上の担当への報告 | meeting | | cs | meeting_held | 1 | none | |
| 170 | `followups` | after_meeting | 宿題の発行 | meeting | | cs | meeting_held | 1 | followup_issued | |
| 180 | `mail_after` | after_meeting | 顧客へのメール（まとめ） | meeting | | cs | meeting_held | 1 | none | |
| 190 | `hubspot_note` | after_meeting | HubSpot へのメモ・項目の入力 | meeting | | cs | meeting_held | 1 | none | |
| 200 | `job_advice` | job_posting | 初稿へのアドバイス | engagement | | cs | kickoff_held | 3 | none | |
| 210 | `job_revise` | job_posting | 求人の修正 | engagement | | cs | kickoff_held | 3 | none | |
| 220 | `job_proofread` | job_posting | 校正 | engagement | | lead | kickoff_held | 4 | none | |
| 230 | `job_approve` | job_posting | 掲載前の確認 | engagement | | lead | kickoff_held | 5 | none | |
| 240 | `job_publish` | job_posting | 掲載 | engagement | | cs | kickoff_held | 7 | none | |
| 250 | `job_publish_notice` | job_posting | 掲載の通知（顧客へ） | engagement | | cs | kickoff_held | 7 | none | |
| 260 | `first_response_request` | job_posting | 一次対応の依頼 | engagement | | cs | kickoff_held | 7 | none | |
| 270 | `weekly_review` | operation | 週 1 の案件整理 | week | | cs | week | 4 | none | |
| 280 | `application_follow` | operation | 応募のフォロー（週ごとの確認） | week | | cs | week | 4 | none | |

- `prep_deck` は種類を問わない（初回・定期・更新の MTG の資料。「定期 MTG の準備」もこれ）。
- `job_advice` と `first_response_request` は分岐の段階で、要らない案件は人が「対象外」（`skipped`）にする。
- 週の段階（`scope = 'week'`）に `auto = 'prep_ready'` を入れる・書き換えるのは拒否する（2026-12-19 RL18 で追加。トリガーで `ops_cs_step_week_prep_ready`）。週の段階は人が付けて済みにする。準備（`ops_cs_prep_items`）は案件か MTG に付くもので、週に結び付ける列が無いため。

設定（`ops_settings`）:

| key | value | note |
|---|---|---|
| `cs_step.contract_start_property` | `contract_start_date` | 契約開始日を読む取引の項目の名前 |
| `cs_step.kickoff_fallback` | `none` | [仮] 初回 MTG の実施が無い案件で、`kickoff_held` の起点と週の行の始まりを何で代えるか。`none`（代えない）か `contract_start`（契約開始日。下の 3 の `contract_start` と同じ読み方）。2026-12-18 時点で未決なので既定は代えない |

### 2. どの行を出すか（`pub fn step_board(conn: &Connection, as_of: &str, engagement_id: Option<i64>) -> anyhow::Result<Vec<StepRow>>`）

- 「`as_of` の終わり」は RL05 と同じ（日本時間の翌日 0 時。UTC では `as_of` の 15:00）。
- 案件: `status='active'` で `received_date <= as_of`（`engagement_id` を渡したらその案件だけ）。
- 段階: `active=1` の定義。案件 × 定義で次の行を出す。
  - `scope='engagement'`: 1 行。`scope_ref` は空文字。
  - `scope='meeting'`: その案件の `ops_cs_meetings` のうち、`held_date <= as_of` か `scheduled_at` がある MTG ごとに 1 行（`meeting_kind` があればその種類だけ）。`scope_ref` は `cs_meeting_id`。
  - `scope='week'`: 案件の初回 MTG の実施日（下の `kickoff_held` の起点。代わりの起点を含む）を含む週の月曜から、`as_of` を含む週の月曜まで、週ごとに 1 行。`scope_ref` はその月曜。起点が無ければ出さない。起点が `as_of` より後なら出さない。
- 並び: engagement_id、定義の seq、MTG の段階は cs_meeting_id の順、週は古い順。

### 3. 期限（`due_date`）

起点の日付に `offset_days` を足した業務日。起点が分からない・`offset_days` が NULL なら NULL。

| anchor | 起点 |
|---|---|
| `received` | 案件の `received_date` |
| `contract_start` | 取引の `ops_deal_properties` のうち、名前が `cs_step.contract_start_property` の値の先頭 10 文字（`YYYY-MM-DD` の日付として正しいときだけ。違えば起点なし） |
| `kickoff_held` | その案件の `kind='kickoff'` の MTG のうち `held_date <= as_of` でいちばん早い `held_date`。無ければ `cs_step.kickoff_fallback` が `contract_start` のときだけ、上の `contract_start` の起点（`as_of` より後なら起点なし） |
| `meeting` | その MTG の `scheduled_at` の業務日。無ければ `held_date` |
| `meeting_held` | その MTG の `held_date`（`as_of` より後なら起点なし） |
| `week` | その週の月曜 |

- `cs_step.contract_start_property` の行が無いときはエラー（黙って既定に戻さない）。`cs_step.kickoff_fallback` の行が無い・値が `none`・`contract_start` のどちらでもないときもエラー。
- 契約開始日の項目 `contract_start_date` は RL16 で取り込み（RL03）の許可リストに足す。RL16 より前の DB では起点なしになる（テストは `ops_deal_properties` に行を直接入れて確かめる）。

### 4. 状態（`state`）と出どころ（`source`）

- `auto='none'` の段階: その (案件, 段階, scope_ref) の `ops_cs_step_marks` のうち `decided_at` が「`as_of` の終わり」より前で最新の行の `state`（`source='manual'`）。行が無ければ `todo`（`source='none'`）。
- 自動の段階: まず事実を見る。事実があれば `done`（`source='auto'`）。無ければ、上と同じく人の記録の最新の行（`skipped` か `todo` だけが付けられる）、それも無ければ `todo`。
  - `assigned`: RL05 の `assignment_status(as_of)` でその案件が `assigned` か `unmapped`。
  - `prep_ready`（`auto_arg` の種類）: `scope='engagement'` は、その案件のその種類の準備のどれかが `ready` か `used`。`scope='meeting'` は、その MTG に付いた準備か、MTG に付いていない（`cs_meeting_id` が NULL の）準備が `ready` か `used`。**準備は履歴を持たないので、今の状態で見る**（`as_of` を過去にしても後の更新が入る。限界として PR に書く）。
  - `meeting_held`: その MTG の `held_date <= as_of`。
  - `minutes_confirmed`: その MTG の議事の `confirmed_at` が「`as_of` の終わり」より前。
  - `followup_issued`: その MTG の宿題のどれかの `issued_at` が「`as_of` の終わり」より前。
- `overdue`: `state='todo'` で `due_date < as_of`（当日は期限切れでない）。
- `StepRow`: engagement_id / step_key / scope_ref / phase / actor / state / source / due_date / overdue。

### 5. 人が付ける（`pub fn set_step(conn: &mut Connection, engagement_id: i64, step_key: &str, scope_ref: &str, state: &str, member_id: &str, evidence_kind: &str, evidence_ref: Option<&str>, now: &str) -> anyhow::Result<()>`）

1 行足すだけ（書き換えない）。次はどれもエラーで何も書かない:
- 知らない案件・段階・メンバー。`active=0` の段階。
- `scope_ref` の形が違う: `engagement` で空文字でない。`meeting` でその案件の MTG の id でない、または `meeting_kind` と種類が違う。`week` で月曜の業務日でない。
- 自動の段階に `done` を付ける（自動の段階に付けられるのは `skipped` と `todo` だけ）。
- `evidence_kind` が `url` で `https://` で始まらない。`hubspot_id` で数字だけでない。`none` で `evidence_ref` がある。
- 同じ (案件, 段階, scope_ref, `now`) の行がある。

### 6. CLI

引数の不足・知らない引数・整数として読めない値は終了コード 2、日付の形・選択肢の誤りとデータの誤りは終了コード 1（2026-12-19 RL18 で揃えた）。

- `cs-steps [--db PATH] --as-of D [--engagement N] [--open]`: `engagement_id|step_key|scope_ref|state|due_date|overdue` を並びの順に 1 行ずつ（`due_date` が NULL なら空、`overdue` は 0/1）。`--open` は `state='todo'` の行だけ。
- `cs-step-set [--db PATH] --engagement N --step K [--scope-ref R] --to done|skipped|todo --member M [--evidence-kind K] [--evidence-ref R]`: `state=...`。`--scope-ref` の既定は空文字、`--evidence-kind` の既定は `none`。

## テスト（`tests_rl09.rs`。RL06 のテストと同じ準備 → `rl06.jsonl` を `ingest_file` → `sync_meetings`）

対象は `r5-d-1` の案件（受注 2027-01-13、01-13 に m-007 が担当。初回 MTG は 2027-01-20 実施、定期 1 回目は 2027-02-17 実施）。以下、`E` はその engagement_id、`K` は初回 MTG の cs_meeting_id、`R` は定期 1 回目の cs_meeting_id。

**準備する事実**（時刻の順に）
- `ops_deal_properties` に (`r5-d-1` の取引, `contract_start_date`, `2027-01-18`) を直接入れる。
- `set_step(E, handoff_job, "", done, m-007, none, None, 2027-01-14T00:00:00Z)`。
- `upsert_prep(E, None, handoff_sheet, ready, none, None, m-007, 2027-01-15T00:00:00Z)`。
- `upsert_prep(E, None, job_draft, drafting, none, None, m-007, 2027-01-15T00:00:00Z)`。
- `set_step(E, start_call, "", done, m-006, url, Some("https://example.invalid/call"), 2027-01-18T01:00:00Z)`。
- `upsert_prep(E, Some(K), mtg_deck, ready, url, Some("https://example.invalid/deck"), m-006, 2027-01-19T00:00:00Z)`。
- `set_step(E, prep_roleplay, K, skipped, m-006, none, None, 2027-01-19T01:00:00Z)`。
- `save_minutes_draft(K, …, auto:v1, 2027-01-20T07:00:00Z)`（確定しない）。
- 宿題を 1 件作り、`issue_followup(…, 2027-01-20T08:00:00Z)`。

**`step_board("2027-01-21", Some(E))`**
- 28 行（案件の段階 14・初回 MTG の段階 12・週 2）。定期 1 回目（02-17 実施、予定なし）の行は出ない。週は `2027-01-18` だけ。
- 次の行がこのとおり（`state`・`source`・`due_date`・`overdue`）:

| step_key | scope_ref | state | source | due_date | overdue |
|---|---|---|---|---|---|
| `assigned` | | done | auto | 2027-01-15 | false |
| `handoff_job` | | done | manual | 2027-01-16 | false |
| `handoff_plan` | | todo | none | 2027-01-16 | true |
| `handoff_sheet` | | done | auto | 2027-01-16 | false |
| `start_call` | | done | manual | 2027-01-18 | false |
| `start_mail` | | todo | none | 2027-01-18 | true |
| `prep_deck` | K | done | auto | 2027-01-19 | false |
| `prep_job_draft` | K | todo | none | 2027-01-19 | true |
| `prep_roleplay` | K | skipped | manual | 2027-01-19 | false |
| `meeting_held` | K | done | auto | 2027-01-20 | false |
| `minutes` | K | todo | none | 2027-01-21 | false |
| `followups` | K | done | auto | 2027-01-21 | false |
| `job_publish` | | todo | none | 2027-01-27 | false |
| `weekly_review` | 2027-01-18 | todo | none | 2027-01-22 | false |

**時点をそろえる**
- `step_board("2027-01-17", Some(E))`: 14 行（案件の段階だけ。初回 MTG は 01-20 実施で予定なし、週も無い）。`start_call` は `todo`（01-18 に付けた記録を見ない）、`due_date` 2027-01-18、overdue false。`job_publish` の `due_date` は NULL（初回 MTG がまだ）。
- `step_board("2027-02-17", Some(E))`: 43 行（案件 14・初回 12・定期 1 回目 7・週 5 × 2）。定期 1 回目の `prep_deck` は `todo`、`due_date` 2027-02-16、overdue true（初回 MTG に付けた資料は定期には数えない）。週は `2027-01-18`〜`2027-02-15` の 5 つ。
- 同じ DB で `as_of` を 01-21 → 02-17 → 01-21 と変えても、01-21 の結果は最初と同じ。

**人が付ける**（別のテスト。同じ準備のあと、`now` は 2027-01-21T01:00:00Z から 1 分ずつ進め、`step_board("2027-01-21", Some(E))` で見る）
- `set_step(E, minutes, K, done, …)` はエラー（自動の段階）。`skipped` は付けられ、`minutes` は `skipped`・`manual` になる。そのあと `todo` を付けると `todo`・`manual`（最新の記録が `todo`）。宿題を発行済みの `followups` に `skipped` を付けても、事実があるので `done`・`auto` のまま。
- 次はどれもエラーで、`ops_cs_step_marks` の行数が変わらない: `scope_ref` `2027-01-19`（月曜でない）で `weekly_review`、`r4-d-1` の初回 MTG の id で `prep_roleplay`、R で `prep_roleplay`（`kickoff` だけの段階）、`engagement` の段階に `scope_ref` `x`、知らない段階 `nope`、`url` に `http://example.invalid/`、`hubspot_id` に `12a`、同じ `now` で同じ段階をもう一度。

**表の行で直せる**（コードに埋め込んでいない確かめ）
- `start_mail` の `offset_days` を `3` に UPDATE すると、01-21 の `start_mail` は `due_date` 2027-01-21、overdue false。
- `application_follow` の `active` を 0 にすると、01-21 の行が 27 行になり、`set_step(E, application_follow, …)` はエラー。
- `cs_step.contract_start_property` を `no_such_prop` に変えると、`start_call` の `due_date` が NULL。行を消すと `step_board` がエラー。
- `ops_deal_properties` の `contract_start_date` を `2027/01/18` に変えると、`start_call` の `due_date` が NULL（エラーにしない）。

**初回 MTG が無い案件の起点**（別のテスト。同じ準備。`r5-d-1` の初回 MTG は 01-20 実施なので、01-19 の時点では無い）
- 既定（`none`）で `step_board("2027-01-19", Some(E))`: 14 行（案件の段階だけ。週の行は無い）。`job_publish` の `due_date` は NULL。
- `cs_step.kickoff_fallback` を `contract_start` に UPDATE して `step_board("2027-01-19", Some(E))`: 16 行（案件 14・週 2: `weekly_review` と `application_follow` の `2027-01-18`）。`job_publish` の `due_date` は `2027-01-25`（契約開始日 01-18 + 7）、`job_advice` は `2027-01-21`。
- 同じ設定で `step_board("2027-01-21", Some(E))` は、上の **`step_board("2027-01-21", Some(E))`** の表と同じ（初回 MTG があるので代わりの起点は使わない。`job_publish` は `2027-01-27`）。
- `cs_step.kickoff_fallback` を `xyz` にすると `step_board` がエラー。行を消してもエラー。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. RL06 の受け入れ条件 3 のコマンドに続けて、次を流して、1 つ目が 70 行、2 つ目が 67 行。
   ```sh
   cargo run -q --bin rikurozi_ops -- cs-steps --db data/rikurozi_ops/rl05.db --as-of 2027-01-17
   cargo run -q --bin rikurozi_ops -- cs-steps --db data/rikurozi_ops/rl05.db --as-of 2027-01-17 --open
   ```
   （01-17 までに受注した案件は 5 件 × 案件の段階 14。MTG・週の行はまだ無い。自動で済みは `r5-d-1`・`r5-d-3`（`assigned`）と `r5-d-4`（`unmapped`）の `assigned` の 3 行）
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- 段階の値・期限・担い手を業務に合わせて決め直すこと（[仮]。オーナーと後で改修する）。「LD」「一次対応」が誰・何かを決めること。
- 契約開始日を取り込みの許可リストに足すこと（RL16 で足す）。
- `cs_step.kickoff_fallback` の既定を決めること（オーナーの判断待ち。既定は `none`）。
- 電話・メールの記録（`ops_activities`）から契約開始の連絡を自動で済みにすること（メールはまだ取り込まない。設計 §6.10）。
- 求人 1 件ごと（求人票 0-420）・応募 1 件ごとの段階（求人・応募のデータはこの基盤に持たない。設計 §6.10）。
- 週 1 の案件整理の中身（接触の仕方・数字の欄）の形を決めること。今は「済んだか」と証拠の URL・ID だけ。
- HubSpot へのメモ・タスクの書き込み、画面。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。
