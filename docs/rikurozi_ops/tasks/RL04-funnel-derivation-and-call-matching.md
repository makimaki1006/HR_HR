# RL04: ステージの記録から出来事を作る・Zoom Phone と HubSpot の通話の照合

- ブランチ: `task/RL04-funnel-derivation`
- 前提: RL03 がマージ済み
- 外部サービス: **触らない**
- マイグレーション番号: `0004`
- 決まり: [`README.md`](README.md)。設計: [`rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md) §3.4・§6.1〜§6.6

## 目的

商談・MTG の事実は HubSpot の取引のステージの記録だけにある（設計 §3.4 の前提。HubSpot の会議はごく一部しか記録されないので使わない）。取り込んだ取引のステージの記録・役割の履歴・項目の履歴から、接触・アポ・商談・ヨミ・成約・失注の出来事（`ops_funnel_events`）を、設計 §6 の決まりで作る。成果は **その時点の** 担当者に付ける。
あわせて、Zoom Phone の架電と HubSpot の通話を照合し、Zoom Phone の架電にも取引をつなげる（リストの消化に入れるため。レビュー指摘 必-2）。照合できない架電の数も出す。

決まり（どのステージを何にするか）はコードに書かず、表 `ops_stage_event_map` の行で持つ。オーナーとの確認で変わったら、表の行を変えた新しい版を足す。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0004_funnel_rules.sql` | 新規。表 1 つと初期の行、ビュー 1 本 |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/derive.rs` | 新規。出来事を作る |
| `src/rikurozi_ops/call_match.rs` | 新規。通話の照合 |
| `src/rikurozi_ops/fixtures/ingest/rl04.jsonl` | 新規。架空 |
| `src/rikurozi_ops/mod.rs` | `pub mod derive; pub mod call_match;` と `#[cfg(test)] mod tests_rl04;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `derive-events`・`match-calls` を足す |
| `src/rikurozi_ops/tests_rl04.rs` | 新規 |

## やること

### 1. 決まりの表（`0004_funnel_rules.sql`）

`ops_stage_event_map`（`STRICT`）:

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| rule_version | INTEGER | NOT NULL, CHECK (>= 1) | |
| pipeline | TEXT | NOT NULL | 入った先のパイプライン |
| stage | TEXT | NULL | 入った先のステージ。NULL＝そのパイプラインのどのステージでも |
| from_pipeline | TEXT | NULL | 直前の記録のパイプラインがこれのときだけ。NULL＝問わない |
| event_type | TEXT | NOT NULL, CHECK IN (`contact`,`appointment`,`appointment_cancelled`,`meeting_held`,`yomi`,`won`,`lost`) | |
| decision_level | TEXT | NULL, CHECK IN (`person`,`decider`,`approver`,`from_property`) | `from_property` は下の「区分の決め方」 |
| agreed | INTEGER | NULL, CHECK IN (0,1) | |
| detail | TEXT | NULL | |
| credit_role | TEXT | NOT NULL, CHECK IN (`owner`,`appointment_setter`,`bpo_appointment_setter`,`contact_recorder`) | 成果を持つ人の役割（空なら `owner`） |
| credit_date_property | TEXT | NULL | 入っていれば、この項目（取得日）の月が出来事の月と同じときだけ `credit_role` の人に付ける（下の「成果を持つ人」。設計 §6.3） |
| once_per | TEXT | NOT NULL, CHECK IN (`deal_day`,`deal`,`deal_detail`) | 同じ取引で何回数えるか |

UNIQUE (rule_version, pipeline, stage, from_pipeline, event_type)（NULL を含むので、重複は `INSERT` の前に自分で避ける。テストで行数を確かめる）。

初期の行（`rule_version = 1`）。ID は設計 §6 と同じ。`appointment_cancelled` は取得日を見ない（`credit_date_property` が空）:

| pipeline | stage | from_pipeline | event_type | decision_level | agreed | detail | credit_role | credit_date_property | once_per |
|---|---|---|---|---|---|---|---|---|---|
| default | closedwon | | contact | person | | | owner | | deal_day |
| default | 122445644 | | contact | person | | | owner | | deal_day |
| default | 122445645 | | contact | person | | | owner | | deal_day |
| default | 1435377571 | | contact | decider | | | owner | | deal_day |
| default | 1435377572 | | contact | decider | | | owner | | deal_day |
| default | 1435440973 | | contact | approver | | | owner | | deal_day |
| default | 1435376679 | | contact | approver | | | owner | | deal_day |
| default | 1332175104 | | contact | from_property | | | owner | | deal_day |
| default | 1366400580 | | contact | from_property | | | owner | | deal_day |
| default | 51997752 | | contact | from_property | | | owner | | deal_day |
| 21724969 | 52035886 | | appointment | | | | appointment_setter | aposyutokubi | deal_day |
| 753186575 | 1095457875 | | appointment | | | | bpo_appointment_setter | bpo_appo_date | deal_day |
| 21724969 | 1422048803 | | appointment_cancelled | | | | appointment_setter | | deal_day |
| 21724969 | 1422048804 | | appointment_cancelled | | | | appointment_setter | | deal_day |
| 21724969 | 52035887〜52035891 の 5 行、52017683 | | meeting_held | from_property | | | owner | | deal |
| 62583420 | NULL | | meeting_held | from_property | | | owner | | deal |
| 22417753 | NULL | | meeting_held | from_property | | | owner | | deal |
| 21596025 | NULL | | meeting_held | from_property | | | owner | | deal |
| 913508269 | NULL | | meeting_held | from_property | | | owner | | deal |
| 753186575 | 1325086466 | | meeting_held | from_property | | | owner | | deal |
| 21724969 | 52035888 | | yomi | person | 1 | D | owner | | deal_detail |
| 21724969 | 52035889 | | yomi | decider | 1 | C | owner | | deal_detail |
| 21724969 | 52035890 | | yomi | approver | 1 | B | owner | | deal_detail |
| 21724969 | 52035891 | | yomi | approver | 1 | A | owner | | deal_detail |
| 21724969 | 52017683 | | won | | | | owner | | deal |
| 62583420 | NULL | 21724969 | lost | | | | owner | | deal |
| 913508269 | NULL | 21724969 | lost | | | | owner | | deal |

（`52035887〜52035891 の 5 行` は stage ごとに 1 行ずつ、計 6 行の meeting_held を入れる。合計 32 行）

ビュー `ops_v_call_reconciliation(day, member_id, zoom_calls, hubspot_calls, matched, zoom_only, hubspot_only)`:
- 外向きの `call` だけ。業務日 × メンバー（`member_id` が NULL の架電は NULL の行にまとめる）。何か 1 件ある日だけ。
- `matched` は `ops_call_matches` で対応した Zoom Phone 側の件数。`zoom_only = zoom_calls - matched`、`hubspot_only = hubspot_calls - (その日・その人の HubSpot 側で対応したもの)`。対応した 2 本の日や人が食い違う場合は、それぞれの側の日・人で数える。

### 2. 出来事を作る（`derive.rs`）

`pub fn derive_funnel_events(conn: &mut Connection, rule_version: i64) -> anyhow::Result<DeriveSummary>`（件数: 作った出来事の数、event_type ごとの数）

- `ops_stage_event_map` にその版の行が 1 つも無ければエラー（`決まりの表に版 {N} の行がありません`）で、何も消さない。
- 別の版の出来事（`derive:v{別の版}:`）には触らない。集計にどの版を使うかは `ops_settings` の `funnel.rule_version`（RL01 のビューが見る。設計 §6.4）。

- 作る出来事の `source` は `hubspot`、`source_event_key` は `derive:v{rule_version}:{event_type}:{取引の hubspot_deal_id}:{区切り}`。区切りは `once_per` が `deal_day` なら業務日、`deal` なら `-`、`deal_detail` なら detail。
- **1 トランザクションで、同じ版の `derive:v{rule_version}:` で始まる出来事を全部消してから作り直す**。ほかのキーの出来事（手で入れたもの、RL01 のサンプル）には触らない。何度流しても同じ結果になる。
- 取引ごとに `ops_deal_stage_history` を `entered_at` の順に見る（同じ時刻はステージ ID の文字列順）。各記録について、`pipeline` と `stage` が当たる行を探す（stage が NULL の行は pipeline だけで当たる）。`from_pipeline` がある行は、その取引の **直前の記録** のパイプラインが一致するときだけ当たる。1 つの記録に複数の行が当たったら、行ごとに出来事を作る（成約は meeting_held と won の両方）。
- 同じ取引で数える回数（`once_per`）:
  - `deal_day`: 同じ event_type・同じ業務日には 1 件。いちばん早い記録の時刻を `occurred_at` にする。アポは 2 つのステージをまたいで 1 日 1 件（設計 §6.3）。
  - `deal`: 取引で 1 件（いちばん早いもの）。
  - `deal_detail`: 同じ detail で 1 件（いちばん早いもの）。
- 「接触」はステージのほかに、項目の履歴 `bpo_51` が `true` になった記録からも作る（設計 §6.2）: `ops_deal_property_history` の `name='bpo_51'` で値が `true` の行ごとに、その業務日の接触を 1 件（ステージからの接触と同じ取引・同じ日なら作らない。ステージからのものを残す）。区分は NULL、成果は `contact_recorder`（空なら owner）。`false` の行は何も作らない。
- 成果を持つ人: `credit_role` の役割の、出来事の時刻 **以前で最新の** `ops_deal_roles` の行の `member_id`。行が無い、または最新の行が空（`member_id` と `external_owner_id` が NULL）なら、同じ決め方で `owner` を使う。`owner` も無ければ NULL。`member_id` が NULL で `external_owner_id` だけある（対応表に無い人）は NULL のまま（推測しない）。
- 取得日の月（`credit_date_property` がある行。トークの振り返りのアポ数 `src/crm/talk_review/counts.rs` と同じ。設計 §6.3、PR #602 レビュー 必-5）: その項目の、出来事の時刻 **以前で最新の** `ops_deal_property_history` の値（無ければ `ops_deal_properties` の今の値）を日本時間の日付にする（`YYYY-MM-DD` ならそのまま、時刻つきなら `time::jst_date`）。その月が出来事の `occurred_date` の月と同じときだけ `credit_role` の人に付け、違う・空・読めないときは `owner` に付ける。取得者が残ったまま、月をまたいでもう一度アポ日確定に入った取引で、前の月の取得者に付けないため。
- 計上の取引からは作らない（設計 §6.4、PR #602 レビュー 必-3）: `ops_deal_links` の `link_type='accounting'` の `to_deal_id` になっている取引は、出来事を 1 件も作らない（元の取引の出来事で数える）。
- 区分（`from_property`）: `shoudanzokusei` の、出来事の時刻以前で最新の `ops_deal_property_history` の値。無ければ `ops_deal_properties` の今の値。`担当者商談`→`person`、`決定者商談`→`decider`、`決裁者商談`→`approver`、それ以外・無し→NULL。
- `occurred_date` は `time::jst_date(occurred_at)`。

### 3. 通話の照合（`call_match.rs`）

`pub fn match_calls(conn: &mut Connection, now: &str) -> anyhow::Result<MatchSummary>`（`matched`: 新しく対応させた数、`ambiguous`: 決めきれずに付けなかった Zoom 側の数）

- 対象: 外向きの `call` のうち、`member_id` と `counterpart_tail` があり、まだ `ops_call_matches` に無いもの。Zoom Phone 側（source `zoom_phone`）と HubSpot 側（source `hubspot`）。
- 候補の組: 同じ `member_id`・同じ `counterpart_tail`・`occurred_at` の差が **180 秒以内**（ちょうど 180 秒は入る）。
- 決め方: 候補の組を (差の秒数, Zoom 側の activity_id, HubSpot 側の activity_id) の小さい順に並べ、両方ともまだ使っていなければ対応させる。1 本は 1 本にだけ。
- 決めきれない組は付けない（設計 §3.4、PR #602 レビュー 直-2）: 対応させようとした Zoom 側の架電に、同じ差の秒数で、まだ使っていない別の HubSpot 側の候補があり、その `deal_id` が違う（片方だけ NULL も「違う」とする）なら、その Zoom 側の架電はどれにも付けず、この回では使ったものとして飛ばす（HubSpot 側の候補はほかの架電に使える）。件数は `ambiguous` に数える。`deal_id` が同じなら上の順で決める。
- 記録: `method='tail9_3min:v1'`、`matched_at=now`。既にある対応は消さない・変えない（訂正で時刻・番号・人が変わった活動の対応は RL03 の取り込みが消しているので、次の `match_calls` で付け直される）。
- 対応した Zoom Phone の架電に `deal_id` が無く、HubSpot 側にあれば、**架電の `deal_id` は書き換えない**（取引は照合の表からたどる。RL02 の消化もそうしている）。

### 4. CLI

- `derive-events [--db PATH] [--rule-version N]`（既定は `ops_settings` の `funnel.rule_version`）: `event_type=件数` を event_type の名前の順に 1 行ずつ。
- `match-calls [--db PATH]`: `matched=N ambiguous=N`。

## サンプル `fixtures/ingest/rl04.jsonl`（架空。RL03 の形）

RL01 の `load_sample` の上に、RL03 の `ingest_file` で流す前提。取引 4 件・履歴 4 件・つながり 1 件・通話 9 件。

**取引**（hubspot deal。updated はすべて `2027-01-13T00:00:00Z`、created は `2027-01-04T00:00:00Z`）

| external_id | name | 今の pipeline / stage | owner_id |
|---|---|---|---|
| r4-d-1 | 架空取引1 | 21596025 / 52016153 | hs-owner-005 |
| r4-d-2 | 架空取引2 | 753186575 / 1325086466 | hs-owner-002 |
| r4-d-3 | 架空取引3 | 21724969 / 52035886 | hs-owner-003 |
| r4-d-4 | 架空取引4_計上 | 22417753 / sample-stage-acct-1 | hs-owner-005 |

**つながり**（hubspot deal_link）: `r4-d-1:r4-d-4:accounting`（from `r4-d-1`、to `r4-d-4`）。

**履歴**（hubspot deal_history。時刻はすべて UTC）

r4-d-1:
- stages: (default, appointmentscheduled, 2027-01-04T00:00:00Z)、(default, 1435377571, 2027-01-05T01:00:00Z)、(default, 1435377572, 2027-01-05T02:00:00Z)、(default, 51997752, 2027-01-05T03:00:00Z)、(21724969, 52035886, 2027-01-05T03:00:05Z)、(21724969, 1422048803, 2027-01-06T01:00:00Z)、(21724969, 52035886, 2027-01-07T01:00:00Z)、(21724969, 52035887, 2027-01-08T01:00:00Z)、(21724969, 52035889, 2027-01-09T01:00:00Z)、(21724969, 52017683, 2027-01-12T01:00:00Z)、(21596025, 52016153, 2027-01-12T01:00:05Z)
- roles: `hubspot_owner_id` [(hs-owner-002, 2027-01-04T00:00:00Z), (hs-owner-005, 2027-01-10T00:00:00Z)]、`aposyutokusya` [(hs-owner-001, 2027-01-05T03:00:00Z)]
- properties: `shoudanzokusei` [(`決裁者商談`, 2027-01-07T02:00:00Z)]、`aposyutokubi` [(`2027-01-05`, 2027-01-05T03:00:00Z)]

r4-d-2:
- stages: (753186575, 1095457875, 2027-01-06T05:00:00Z)、(753186575, 1325086466, 2027-01-08T05:00:00Z)
- roles: `hubspot_owner_id` [(hs-owner-002, 2027-01-04T00:00:00Z)]、`bpo_26` [(hs-owner-004, 2027-01-06T04:30:00Z)]、`bpo_56` [(hs-owner-004, 2027-01-06T04:00:00Z)]
- properties: `bpo_51` [(`true`, 2027-01-06T04:00:00Z), (`false`, 2027-01-06T10:00:00Z)]、`bpo_appo_date` [(`2027-01-06`, 2027-01-06T04:30:00Z)]

r4-d-3:
- stages: (21724969, 52035886, 2027-01-05T05:00:00Z)、(21724969, 52035887, 2027-01-06T01:00:00Z)、(62583420, sample-stage-lead-1, 2027-01-09T01:00:00Z)、(21724969, 52035886, 2027-02-02T01:00:00Z)
- roles: `hubspot_owner_id` [(hs-owner-003, 2027-01-04T00:00:00Z)]、`aposyutokusya` [(hs-owner-001, 2027-01-05T04:00:00Z)]
- properties: `aposyutokubi` [(`2027-01-05`, 2027-01-05T04:00:00Z)]（2 月の入り直しでは書き換わらない）

r4-d-4（計上の取引。出来事を作らない）:
- stages: (22417753, sample-stage-acct-1, 2027-01-12T02:00:00Z)
- roles: `hubspot_owner_id` [(hs-owner-005, 2027-01-12T02:00:00Z)]

**通話**（外向き。HubSpot は `to_number`、Zoom は `callee_number`）

| source / external_id | 人 | 時刻 | 番号 |
|---|---|---|---|
| hubspot `r4-hc-1` | hs-owner-003 | 2027-01-13T01:00:00Z | 0000112222 |
| hubspot `r4-hc-2` | hs-owner-003 | 2027-01-13T02:00:00Z | 0000113333 |
| hubspot `r4-hc-3`（deal_ids [`r4-d-1`]） | hs-owner-002 | 2027-01-13T03:00:00Z | 0000114444 |
| hubspot `r4-hc-4`（deal_ids [`r4-d-2`]） | hs-owner-002 | 2027-01-13T03:02:00Z | 0000114444 |
| zoom_phone `r4-zc-1` | zp-user-003 | 2027-01-13T01:02:00Z | 0000112222 |
| zoom_phone `r4-zc-2` | zp-user-003 | 2027-01-13T01:02:30Z | 0000112222 |
| zoom_phone `r4-zc-3` | zp-user-003 | 2027-01-13T02:03:01Z | 0000113333 |
| zoom_phone `r4-zc-4` | zp-user-002 | 2027-01-13T01:00:00Z | 0000112222 |
| zoom_phone `r4-zc-5` | zp-user-002 | 2027-01-13T03:01:00Z | 0000114444 |

## テスト（`tests_rl04.rs`。一時ディレクトリの DB に `migrate` → `load_sample` → `ingest_file(rl04.jsonl)` → `derive_funnel_events(1)` → `match_calls`）

**決まりの表**: `ops_stage_event_map` の `rule_version=1` が 32 行（contact 10・appointment 2・appointment_cancelled 2・meeting_held 11・yomi 4・won 1・lost 2）。`credit_date_property` が入っているのは appointment の 2 行だけ（`aposyutokubi`・`bpo_appo_date`）。

**作った出来事**（`derive:v1:` で始まるもの。`(取引, event_type, 業務日, member_id, decision_level, agreed, detail)`）。ちょうど次の 14 件:

| 取引 | event_type | 業務日 | member | decision_level | agreed | detail |
|---|---|---|---|---|---|---|
| r4-d-1 | contact | 2027-01-05 | m-002 | decider | | |
| r4-d-1 | appointment | 2027-01-05 | m-001 | | | |
| r4-d-1 | appointment_cancelled | 2027-01-06 | m-001 | | | |
| r4-d-1 | appointment | 2027-01-07 | m-001 | | | |
| r4-d-1 | meeting_held | 2027-01-08 | m-002 | approver | | |
| r4-d-1 | yomi | 2027-01-09 | m-002 | decider | 1 | C |
| r4-d-1 | won | 2027-01-12 | m-005 | | | |
| r4-d-2 | contact | 2027-01-06 | m-004 | | | |
| r4-d-2 | appointment | 2027-01-06 | m-004 | | | |
| r4-d-2 | meeting_held | 2027-01-08 | m-002 | | | |
| r4-d-3 | appointment | 2027-01-05 | m-001 | | | |
| r4-d-3 | meeting_held | 2027-01-06 | m-003 | | | |
| r4-d-3 | lost | 2027-01-09 | m-003 | | | |
| r4-d-3 | appointment | 2027-02-02 | m-003 | | | |

確かめていること:
- r4-d-1 の 01-05 は接触のステージが 3 つあっても接触 1 件、区分はいちばん早いもの（決定者）。
- 別の日のアポは別に数える（2 件）。キャンセルはアポを減らさない。
- 成約は、その時点の担当（01-10 に替わった m-005）に付く。商談はその前なので m-002。
- 納品管理に移っても商談は 2 回目を作らない。商談済リードに移ると失注（直前が商談パイプラインのとき）。
- `bpo_51` は `true` の記録からだけ接触を作る。
- r4-d-3 の 01-05 のアポは取得日が同じ月なので取得者（m-001）、02-02 の入り直しは取得日（01-05）が前の月なので取引担当（m-003）。
- r4-d-4（計上の取引）は、計上パイプラインに入っても商談を作らない（r4-d-4 の出来事は 0 件）。
- RL01 のサンプルの出来事（`derive:` で始まらないもの）は数も中身も変わらない。

**作り直し**
- `derive_funnel_events(1)` をもう一度呼んでも、`derive:v1:` の出来事は同じ 14 件。
- r4-d-3 に `ops_deal_roles` (owner, m-001, `2027-01-08T00:00:00Z`) を足して作り直すと、r4-d-3 の lost と 02-02 のアポが m-001 になる。01-05 のアポ（取得者の m-001）と meeting_held（m-003）は変わらない。
- `ops_v_member_daily_metrics`（RL01）: 2027-01-05 の m-001 の appointments が 2、2027-01-12 の m-005 の won が 1。

**版**（設計 §6.4、PR #602 レビュー 必-3）
- `derive_funnel_events(3)`（版 3 の行が無い）はエラーで、`derive:v1:` の出来事は 14 件のまま。
- テストで版 1 の行を版 2 として写し、`derive_funnel_events(2)` を呼ぶと、`derive:v1:` の 14 件は残り、`derive:v2:` が 14 件できる。`funnel.rule_version` が `1` のあいだ、`ops_v_member_daily_metrics` の 2027-01-05 の m-001 の appointments は 2 のまま（2 重に数えない）。`2` に変えても 2。
- CLI の `derive-events` を `--rule-version` なしで呼ぶと、`funnel.rule_version` の版で作る。

**照合**
- `match_calls` の戻り値が matched 1・ambiguous 1。`ops_call_matches` に (`r4-zc-1`, `r4-hc-1`) だけ増える（`r4-zc-2` は差 150 秒だが、より近い `r4-zc-1` が先に取る。`r4-zc-3` は 181 秒で入らない。`r4-zc-4` は人が違う。`r4-zc-5` は `r4-hc-3`・`r4-hc-4` とどちらも差 60 秒で、取引が違うので付けない）。
- もう一度呼ぶと matched 0（`r4-zc-5` は毎回 ambiguous 1）。
- `ops_v_call_reconciliation` の 2027-01-13: (m-003, zoom 3, hubspot 2, matched 1, zoom_only 2, hubspot_only 1)、(m-002, zoom 2, hubspot 2, matched 0, zoom_only 2, hubspot_only 2)。
- 照合の単体: 差がちょうど 180 秒の組は対応する。差が同じで取引も同じ 2 組は activity_id の小さい方が先。差が同じで取引が違う（片方 NULL を含む）2 組はどちらも付けない。
- 訂正のあと: `r4-zc-1` と `r4-hc-1` の対応を消して（RL03 の取り込みが消すのと同じ状態）`match_calls` を呼ぶと、同じ組がまた付く。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。`cargo test --lib` で落ちるのは既知の 2 本だけ。
3. 次を流して、最後の 2 つの出力が下のとおり。
   ```sh
   rm -f data/rikurozi_ops/rl04.db
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl04.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-13T03:00:00Z ingest --db data/rikurozi_ops/rl04.db --file src/rikurozi_ops/fixtures/ingest/rl04.jsonl
   cargo run -q --bin rikurozi_ops -- derive-events --db data/rikurozi_ops/rl04.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-13T03:00:00Z match-calls --db data/rikurozi_ops/rl04.db
   ```
   ```
   appointment=5
   appointment_cancelled=1
   contact=2
   lost=1
   meeting_held=3
   won=1
   yomi=1
   matched=1 ambiguous=1
   ```
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。
5. CI が緑（既知の 2 本を除く）。

## やらないこと

- 決まりの表の中身を変えること（変えるときはオーナーの確認のあと、新しい版を足す別のタスク）。
- トークの振り返りの接触の判定（監査 Turso）との突き合わせ（本番の接続のあと）。
- 照合で架電の `deal_id` を書き換えること。
- 継続・オプションの取引のつながり（`renewal`・`option`）を作ること。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。期待値が上の決まりと食い違うように見えたら、決まりも期待値も変えずに PR を下書きにして質問する。
