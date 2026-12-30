# RL10: 組織の対応表・月の目標・暦を表（CSV）から取り込む

- ブランチ: `task/RL10-org-import`（`origin/main` から）
- 前提: RL01・RL03 がマージ済み（済み）
- 外部サービス: **触らない**（読むのは手元の CSV だけ）
- マイグレーション番号: `0011`
- 決まり: [`README.md`](README.md)。決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §2.2 項目 5・§5 項目 8（2026-12-18 オーナー: おすすめどおり）

## 目的

人ごと・ユニットごとに数えるには、社員（メンバー）・ユニット・所属の期間と、HubSpot の担当者・Zoom Phone のユーザーとの対応表、月の目標、暦（営業日）が要る。これは HubSpot・Zoom から作れないので、オーナーか管理の人が決まった形の CSV で渡し、CLI で取り込む。

- 担当者・ユーザーとの対応は、**メールで自動で結ぶ**（受け渡しのファイルにある担当者・ユーザーの一覧（[`data-request.md`](../data-request.md)）と、メンバーのメールを突き合わせる）。メールの違う人は手で結ぶ行を書ける。
- リストの置き場として使っている担当・他部署の Zoom ユーザーは、「対応表に入れない」と明示する行（除外）を書ける。除外した担当への付け替えは配布の回にならない（RL08 は対応表に無い担当を数えない）。
- 対応表を直したら、取り込み済みのデータの人を付け直す（`resolve-members`）。DB を作り直さなくてよい。
- CSV と DB は手元（`data/rikurozi_ops/`）にだけ置く。メールは対応を作るのに使うだけで、DB に保存しない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0011_org_exclusions.sql` | 新規。表 1 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/org.rs` | 新規。取り込み・付け直し・暦 |
| `src/rikurozi_ops/mod.rs` | `pub mod org;` と `#[cfg(test)] mod tests_rl10;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `org-import`・`resolve-members`・`calendar-fill` を足す |
| `src/rikurozi_ops/fixtures/org/` | 新規。架空の CSV 10 個と `rl10.jsonl`（下の「サンプル」） |
| `src/rikurozi_ops/tests_rl10.rs` | 新規 |

CSV は `csv` クレート（`Cargo.toml` に既にある）で読む。

## やること

### 1. 表（`0011_org_exclusions.sql`、`STRICT`）

`ops_identity_exclusions`（対応表に入れないと明示した担当・ユーザー）:

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| source | TEXT | NOT NULL, CHECK IN (`hubspot_owner`,`zoom_phone_user`) | |
| external_id | TEXT | NOT NULL | |
| reason | TEXT | NOT NULL, CHECK IN (`pool`,`other_department`,`shared`,`other`) | `pool`＝リストの置き場、`other_department`＝他部署、`shared`＝共用のアカウント |
| | | PK (source, external_id) | |

### 2. 入力（1 つのディレクトリの CSV）

- 文字コードは UTF-8。先頭の BOM（`\u{FEFF}`）は外して読む。1 行目は見出しで、**列名と順は下のとおりでなければエラー**。空の欄は NULL。前後の空白は外す。
- 必須: `units.csv`・`members.csv`・`memberships.csv`。任意（無ければその部分を飛ばす）: `identities.csv`・`exclusions.csv`・`targets.csv`・`hubspot_owners.csv`・`zoom_phone_users.csv`。

| ファイル | 列 | 値の決まり |
|---|---|---|
| `units.csv` | `unit_id,name,department,active_from,active_to` | department は `fs`/`bpo`/`cs`。日付は `YYYY-MM-DD`（`active_to` は空でよい） |
| `members.csv` | `member_id,display_name,email,role,department,cohort,joined_on,left_on` | role は `player`/`unit_lead`/`manager`。email は空でよい（空なら自動で結ばない）。email は大文字小文字を区別せず、ファイルの中で重複したらエラー |
| `memberships.csv` | `member_id,unit_id,valid_from,valid_to` | member・unit はこの取り込みのファイルか DB にあること。期間の重なりは DB のトリガーがエラーにする |
| `identities.csv` | `source,external_id,member_id` | 手で結ぶ行。source は `hubspot_owner`/`zoom_phone_user`/`zoom_user`/`google`。member は members.csv か DB にあること |
| `exclusions.csv` | `source,external_id,reason` | 上の表の値 |
| `targets.csv` | `month,scope_type,scope_id,metric,target_value` | month は `YYYY-MM`、scope_type は `member`/`unit`/`department`、scope_id は member・unit が実在すること（department は `fs`/`bpo`/`cs`）、metric は `ops_metrics` にあること、target_value は 0 以上の整数。**架電の目標は「架電数」（`connected_calls`、営業KPI と同じ）か「発信数」（`calls`）かを metric で明示する** |
| `hubspot_owners.csv` | `owner_id,email,archived` | 受け渡しの `hubspot/` にあるもの（[`data-request.md`](../data-request.md) 3.2）。archived は `true`/`false` |
| `zoom_phone_users.csv` | `user_id,email,department` | 受け渡しの `zoom/` にあるもの（同 4.2） |

### 3. `pub fn import_org(conn: &mut Connection, dir: &Path) -> anyhow::Result<OrgImportSummary>`

全部を **1 トランザクション** で行う。どこかでエラーになったら何も変えない。エラーの文はファイル名・行番号（見出しを 1 行目とする）・理由のコードだけを出し、セルの値（名前・メール）を出さない。例: `members.csv 4 行目: duplicate_email`。

理由のコード: `missing_file`・`bad_header`・`bad_value`・`duplicate_email`・`unknown_member`・`unknown_unit`・`unknown_metric`・`identity_conflict`・`excluded_identity`・`overlap`（所属の期間の重なり）。

順:
1. `units.csv`: `unit_id` で UPSERT（あれば name・department・active_from・active_to を上書き）。
2. `members.csv`: `member_id` で UPSERT（display_name・role・department・cohort・joined_on・left_on を上書き。email は DB に入れない）。ファイルに無い既存のメンバーは消さない（取引・活動が参照しているため）。その数を `members_not_in_file` に数える。
3. `memberships.csv`: `ops_unit_memberships` を **全部消してから** 入れ直す。
4. 対応表を組み立てる（メモリで）:
   - メールで結ぶ: `members.csv` の email（前後の空白を外し、ASCII を小文字にしたもの）と、`hubspot_owners.csv` の email（同じ正規化）が一致したら (`hubspot_owner`, owner_id) → member。archived が `true` の担当も結ぶ（過去の取引の担当に出てくるため）。`zoom_phone_users.csv` も同じく (`zoom_phone_user`, user_id) → member。
   - 手で結ぶ: `identities.csv` の行。
   - 同じ (source, external_id) が 2 つの違う member に結ばれたら `identity_conflict`（メールと手の両方で同じ member なら 1 行にまとめる）。
   - `exclusions.csv` にある (source, external_id) が対応表にあれば `excluded_identity`。
5. `ops_member_identities` を **全部消してから** 4 の対応表を入れる。`ops_identity_exclusions` も全部消してから入れ直す。
6. `targets.csv`: ファイルに出てくる月と部門の `ops_monthly_targets` を消してから入れる（ほかの月と、ファイルに無い部門の目標は残す。人の部門は、その月の初日のユニットの部門、無ければその人の部門）。

`OrgImportSummary`（CLI は次の順に `key=value` を空白区切りで 1 行に出す）:

| key | 中身 |
|---|---|
| `units` | units.csv の行数 |
| `members` | members.csv の行数 |
| `memberships` | memberships.csv の行数 |
| `identities_email` | メールで結んだ行の数（手と重なったものはここに数えない） |
| `identities_manual` | identities.csv の行の数 |
| `exclusions` | exclusions.csv の行数 |
| `targets` | targets.csv の行数 |
| `members_not_in_file` | 上の 2 |
| `members_without_hubspot` | members.csv のうち `hubspot_owner` の対応が 1 つも無い人の数 |
| `members_without_zoom` | 同じく `zoom_phone_user` |
| `owners_unmapped` | hubspot_owners.csv のうち archived が `false` で、対応表にも除外にも無い担当の数 |
| `zoom_users_unmapped` | zoom_phone_users.csv のうち、対応表にも除外にも無いユーザーの数 |

### 4. `pub fn resolve_members(conn: &mut Connection) -> anyhow::Result<ResolveSummary>`

RL03 は取り込むときに担当者・ユーザーを対応表で人に当てる（無ければ NULL）。対応表を後から直したときに、取り込み済みのデータの人を付け直す。1 トランザクション。

1. `ops_deal_roles`: `external_owner_id` がある行の `member_id` を、(`hubspot_owner`, external_owner_id) の対応（無ければ NULL）にする。変わった行を `roles` に数える。
2. `ops_deals.owner_member_id`: その取引の raw（`ops_raw_records` の source `hubspot`・object_type `deal`・external_id = `hubspot_deal_id`・status `applied`）の `payload_json` に `$.data.owner_id` の **キーがあれば**、その値（文字列なら対応、null なら NULL）にする。キーが無ければ変えない。変わった取引を `deals` に数える。
3. `ops_activities.member_id`: `raw_id` がある行。source が `hubspot` なら raw の `$.data.owner_id`（対応表の source `hubspot_owner`）、`zoom_phone` なら `$.data.user_id`（`zoom_phone_user`）。キーがあるときだけ付け直す。変わった行を `activities` に数え、**その活動が入っている `ops_call_matches` の行を消す**（Zoom 側・HubSpot 側のどちらでも。消した数を `matches_removed`）。RL03 の取り込みで人が変わったときと同じ扱い。
4. 出来事（`ops_funnel_events`）・配布の回は直さない。付け直したあとに `derive-events`・`match-calls`・`detect-batches` を流し直す（CLI の出力の 2 行目にその案内を出す）。

`ResolveSummary` の CLI の出力: 1 行目 `roles=N deals=N activities=N matches_removed=N`、2 行目 `次に derive-events・match-calls・detect-batches を流してください`。

### 5. `pub fn fill_calendar(conn: &mut Connection, from_month: &str, to_month: &str, holidays: Option<&Path>) -> anyhow::Result<CalendarSummary>`

- 月は `YYYY-MM`。`from_month <= to_month`、24 か月まで。違えばエラー。
- その範囲の各日を `ops_calendar_days` に UPSERT する: `month` は `YYYY-MM`、土日は `is_business_day=0`、`holidays` の CSV（列 `day,note`）にある日は 0 で `note` にその値、それ以外は 1 で `note` は NULL。
- 範囲の外の休日の行は数えるだけ（`holidays_outside`）。
- 出力: `days=N business_days=N holidays_outside=N`。

### 6. CLI

どれも開いたあと `migrate` を当ててから流す。エラーは理由を 1 行出して終了コード 1。

- `org-import [--db PATH] --dir DIR`
- `resolve-members [--db PATH]`
- `calendar-fill [--db PATH] --from YYYY-MM --to YYYY-MM [--holidays FILE]`

`USAGE` に 3 行足す。

## サンプル（`src/rikurozi_ops/fixtures/org/`。架空の値だけ。メールは `example.invalid`）

`units.csv`
```
unit_id,name,department,active_from,active_to
u-fs-9,サンプルFS第9ユニット,fs,2026-04-01,
u-bpo-9,サンプルBPO第9ユニット,bpo,2026-04-01,
```

`members.csv`
```
member_id,display_name,email,role,department,cohort,joined_on,left_on
m-901,サンプルK,sample-k@example.invalid,player,fs,2026,2026-04-01,
m-902,サンプルL,sample-l@example.invalid,unit_lead,fs,,2025-04-01,
m-903,サンプルM,sample-m@example.invalid,player,bpo,,2026-06-01,
m-904,サンプルN,,player,bpo,,2026-06-01,
```

`memberships.csv`
```
member_id,unit_id,valid_from,valid_to
m-901,u-fs-9,2026-04-01,
m-902,u-fs-9,2026-04-01,
m-903,u-bpo-9,2026-06-01,
m-904,u-bpo-9,2026-06-01,
```

`identities.csv`
```
source,external_id,member_id
hubspot_owner,hs-904,m-904
zoom_phone_user,zu-904-old,m-904
```

`exclusions.csv`
```
source,external_id,reason
hubspot_owner,hs-pool-1,pool
zoom_phone_user,zu-other-1,other_department
```

`targets.csv`
```
month,scope_type,scope_id,metric,target_value
2027-01,member,m-901,connected_calls,300
2027-01,member,m-901,appointments,8
2027-01,unit,u-fs-9,appointments,20
```

`hubspot_owners.csv`
```
owner_id,email,archived
hs-901,Sample-K@example.invalid,false
hs-901-old,sample-k@example.invalid,true
hs-902,sample-l@example.invalid,false
hs-903,sample-m@example.invalid,false
hs-pool-1,pool@example.invalid,false
```

`zoom_phone_users.csv`
```
user_id,email,department
zu-901,sample-k@example.invalid,サンプル部署
zu-903,SAMPLE-M@example.invalid,サンプル部署
zu-other-1,other@example.invalid,ほかの部署
```

`holidays.csv`
```
day,note
2027-01-01,元日
2027-01-11,成人の日
2027-02-11,建国記念の日
```

`rl10.jsonl`（RL03 の形。担当 `hs-905` とユーザー `zu-905` は、はじめは対応表に無い）
```
{"source":"hubspot","object_type":"company","external_id":"r10-c-1","data":{"name":"株式会社サンプル物流"}}
{"source":"hubspot","object_type":"deal","external_id":"r10-d-1","source_updated_at":"2027-01-05T00:00:00Z","data":{"name":"サンプル取引10-1","pipeline":"default","stage":"122445644","created_at":"2027-01-04T00:00:00Z","owner_id":"hs-905","company_id":"r10-c-1","properties":{}}}
{"source":"hubspot","object_type":"deal_history","external_id":"r10-d-1","source_updated_at":"2027-01-05T00:00:00Z","data":{"stages":[{"pipeline":"default","stage":"122445644","entered_at":"2027-01-05T02:00:00Z"}],"roles":{"hubspot_owner_id":[{"owner_id":"hs-905","at":"2027-01-04T00:00:00Z"}]},"properties":{}}}
{"source":"hubspot","object_type":"call","external_id":"r10-hs-1","source_updated_at":"2027-01-05T03:00:00Z","data":{"occurred_at":"2027-01-05T02:00:00Z","direction":"OUTBOUND","owner_id":"hs-905","duration_ms":65000,"to_number":"0312345678","deal_ids":["r10-d-1"],"contact_deal_ids":[]}}
{"source":"zoom_phone","object_type":"call_log","external_id":"r10-zp-1","source_updated_at":"2027-01-05T03:00:00Z","data":{"start_time":"2027-01-05T02:00:30Z","direction":"outbound","user_id":"zu-905","duration":65,"result":"Auto Recorded","callee_number":"+81312345678"}}
```

## テスト（`tests_rl10.rs`。一時ディレクトリの DB に `migrate` だけ当てる（`load_sample` は使わない）。`now` は `2027-01-12T03:00:00Z`）

**取り込み**
1. `import_org(fixtures/org)` の CLI の出力が `units=2 members=4 memberships=4 identities_email=6 identities_manual=2 exclusions=2 targets=3 members_not_in_file=0 members_without_hubspot=0 members_without_zoom=1 owners_unmapped=0 zoom_users_unmapped=0`。
   - `SELECT source, external_id, member_id FROM ops_member_identities ORDER BY source, external_id` が次の 8 行: (`hubspot_owner`,`hs-901`,`m-901`)、(`hubspot_owner`,`hs-901-old`,`m-901`)、(`hubspot_owner`,`hs-902`,`m-902`)、(`hubspot_owner`,`hs-903`,`m-903`)、(`hubspot_owner`,`hs-904`,`m-904`)、(`zoom_phone_user`,`zu-901`,`m-901`)、(`zoom_phone_user`,`zu-903`,`m-903`)、(`zoom_phone_user`,`zu-904-old`,`m-904`)。
   - `ops_identity_exclusions` が 2 行。`ops_monthly_targets` が 3 行。`ops_members` に `email` の列は無い（スキーマは変えない）。
2. もう一度同じ取り込み → 出力も表の中身も同じ。
3. 一時ディレクトリにサンプルを写して `targets.csv` を `2027-01,member,m-901,connected_calls,320` の 1 行だけにする → `targets=1`、2027-01 の目標は 1 行だけ。
4. 一時ディレクトリにサンプルを写して `members.csv` から `m-904` の行を消し、`identities.csv`・`memberships.csv` からも `m-904` の行を消す → `members_not_in_file=1`、`ops_members` は 4 行のまま。

**エラー**（どれも一時ディレクトリにサンプルを写して 1 か所だけ変える。新しい DB で流し、エラーのあと `ops_members` が 0 行・`ops_member_identities` が 0 行のまま）
5. `members.csv` の m-902 のメールを `SAMPLE-K@example.invalid` → `members.csv 3 行目: duplicate_email`。
6. `exclusions.csv` に `hubspot_owner,hs-902,pool` を足す → `excluded_identity`。
7. `identities.csv` に `hubspot_owner,hs-901,m-902` を足す → `identity_conflict`。
8. `units.csv` の見出しを `unit_id,name,dept,active_from,active_to` → `units.csv 1 行目: bad_header`。
9. `targets.csv` の metric を `xyz` → `unknown_metric`。
10. `memberships.csv` に `m-901,u-bpo-9,2026-10-01,` を足す → `overlap`。
11. `memberships.csv` を消す → `missing_file`。
12. エラーの文に `sample-` も `サンプル` も含まれない（値を出さない）。

**付け直し**
13. `import_org(fixtures/org)` → `ingest_file(rl10.jsonl)`（applied 5）→ 取引 `r10-d-1` の `owner_member_id`・`ops_deal_roles` の owner の `member_id`・2 つの活動の `member_id` がすべて NULL。`match_calls` → matched 0。
14. 続けて、一時ディレクトリにサンプルを写して `identities.csv` に `hubspot_owner,hs-905,m-904` と `zoom_phone_user,zu-905,m-904` を足して取り込み → `resolve_members` の出力 1 行目が `roles=1 deals=1 activities=2 matches_removed=0`。4 か所がすべて `m-904`。`match_calls` → matched 1。
15. 続けて、`hs-905` を `m-903` に結び直して取り込み → `resolve_members` が `roles=1 deals=1 activities=1 matches_removed=1`。HubSpot の通話は `m-903`、Zoom の架電は `m-904` のまま、`ops_call_matches` は 0 行。`match_calls` → matched 0（人が違うので付かない）。
16. もう一度 `resolve_members` → `roles=0 deals=0 activities=0 matches_removed=0`。

**暦**
17. `calendar-fill --from 2027-01 --to 2027-02 --holidays fixtures/org/holidays.csv` → `days=59 business_days=38 holidays_outside=0`。2027-01-11 は `is_business_day=0`・note `成人の日`、2027-01-12 は 1・note NULL、2027-02-11 は 0。2027-01 の営業日は 19。
18. `--from 2027-03 --to 2027-01` はエラー。`--from 2027-01 --to 2029-01`（25 か月）はエラー。同じ範囲をもう一度流すと同じ結果（行数 59）。

**CLI**: 上の 1・14・17 を `cli::run` でも流し、出力が同じ（終了コード 0）。5 は終了コード 1。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし）。
3. 次を流して、出力がテスト 1・17 と同じ:
   ```sh
   cargo run -q --bin rikurozi_ops -- org-import --db data/rikurozi_ops/rl10.db --dir src/rikurozi_ops/fixtures/org
   cargo run -q --bin rikurozi_ops -- calendar-fill --db data/rikurozi_ops/rl10.db --from 2027-01 --to 2027-02 --holidays src/rikurozi_ops/fixtures/org/holidays.csv
   ```
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が出ない。

## やらないこと

- 本物の対応表・目標を作ること・コミットすること（本物の CSV は `data/rikurozi_ops/` にだけ置く）。
- メールを DB に保存すること。
- メンバーを消すこと（退職は `left_on` で表す）。
- HubSpot のチームから自動でユニットを作ること（決定は「表で渡す」）。
- 出来事・配布の回を付け直すこと（付け直しのあと、既存のサブコマンドを流す）。

## 分からないとき

README の「分からないとき」に従う。
