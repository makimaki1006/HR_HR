# RL33: CS の流れをシートまで通す（案件の一覧・段階の進み・期限切れ・議事と宿題の状態）

- ブランチ: `task/RL33-impl`（`origin/main` から）
- 前提: RL05・RL06・RL06a・RL09・RL21・RL28 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0024`
- 決まり: [`README.md`](README.md)
- 決定（2026-12-19 オーナー）:「データが正しいかはもちろんやってほしいが、まずはこの流れが成立するのか、データの抜け漏れなどの問題はあっても、フローを完成できるかが大事」。CS の流れ（受注 → 案件分類 → CS 割り振り → 進め方 → 準備 → MTG 実施 → 議事データ → 宿題タスク）を、荒くてよいのでシートまで通す。
- 設計役の案（オーナー未合意）: 書き出しのファイルと列・今いる段階と次の段階の決め方・対象にする案件の古さ（設定 `cs_export.recent_days` = `180`）・見せ分けの置き場所（担当の CS 本人・そのユニット・全体）・分類を見る日で絞らないこと。どれも下に書いた。

## 目的

CS の流れは DB の表と CLI（`cs-status`・`cs-classify`・`cs-suggest`・`cs-steps`・`cs-prep`・`cs-meeting-held`・`cs-minutes-*`・`cs-followup-*`。RL05・RL06・RL06a・RL09）があるのに、シートに貼る書き出しには `export-summary` の `cs.csv`（その月の受注と割り振りの数の 1 行）しか出ていない。案件ごとに、今どこにいて、何が期限を過ぎているかを、管理者・CS の人がシートで追えるようにする。

- 新しい数え方は作らない。割り振りは RL05 の `assignment_status`、段階の済み・期限・期限切れは RL09 の `step_board`、宿題は RL06 の `open_followups` のまま使う。
- データが無い所は空欄か 0 で出す（数の精度は後で詰める）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0024_cs_export.sql` | 新規。設定の行 1 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/cs_export.rs` | 新規。書き出し |
| `src/rikurozi_ops/cs_steps.rs` | `pub(crate) fn contract_start_date` を 1 つ足す（段階の起点と同じ読み方の契約開始日。既存の関数は変えない） |
| `src/rikurozi_ops/mod.rs` | `pub mod cs_export;` と `#[cfg(test)] mod tests_rl33;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `export-cs`。`USAGE` に 1 行 |
| `src/rikurozi_ops/tests_rl33.rs` | 新規 |
| `docs/rikurozi_ops/tasks/README.md` | タスクの一覧に 1 行、毎日の流し方に `export-cs` |
| `docs/rikurozi_ops/sheet-howto.md` | CS のタブの貼り方 |

## やること

### 1. 設定（`0024`）

```sql
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('cs_export.recent_days', '180', '[仮] export-cs に出す CS の案件の古さの上限（日）…');
```

CS の案件は終わりの決め方が未決で（RL05）、古い受注も `active` のまま残る。そのため受注日が `as_of` の 180 日前以降の案件だけを出す（契約の期間を半年ほどと見た案）。行が無い・0 以上の整数でないときは、書き出しでエラーにして何も書かない。

### 2. 関数

`pub fn export_cs(conn: &Connection, as_of: &str, out_dir: &Path) -> anyhow::Result<CsExport>`

- `as_of` は `YYYY-MM-DD`（形が違えばエラー）。DB には書かない（読み取り専用の接続で動く）。
- 対象: `assignment_status(as_of)` の案件（`active` で受注日が `as_of` 以前）のうち、受注日 ≥ `as_of` − `cs_export.recent_days` 日。並びは受注日 → `engagement_id`。
- `out_dir` は無いか空のディレクトリ（何かあればエラーで、何も書かない）。途中でエラーになったら書きかけのファイルを消す。
- `CsExport` は `engagements`（`cs_engagements.csv` の行の数）・`open_steps`（`cs_steps.csv` の行の数）。
- 2 つのファイルは UTF-8・BOM・見出しあり・カンマ区切り（ほかの書き出しと同じ）。
- 取引名・会社名は出さない（ID と数だけ。jan-mock-plan §5 の項目 5）。

### 3. `cs_engagements.csv`（案件 1 件 1 行）

| 列 | 中身 |
|---|---|
| `engagement_id` | CS の案件 |
| `hubspot_deal_id` | 取引の HubSpot の ID（無ければ空） |
| `received_date` | 受注日（RL05） |
| `contract_start_date` | 契約開始日（設定 `cs_step.contract_start_property` の項目の先頭 10 文字。RL09 の起点と同じ読み方。無い・日付でなければ空） |
| `contract_type`・`contract_round`・`support_pattern` | 今の分類の値（RL05 の `ops_v_cs_current_classification`。無ければ空） |
| `member_id` | 今の CS の担当。割り振りの状態が `assigned` のときだけ。`unmapped`・`unassigned` は空 |
| `assignment_state` | `assigned` / `unmapped` / `unassigned`（RL05） |
| `first_assigned_date`・`days_to_first_assign` | 初めて割り振った日と、受注日からの日数（RL05。無ければ空） |
| `current_phase` | 今いる段階: 週ごとの段階（`scope = 'week'`）でない、まだ済んでいない段階のうち、RL09 の並びの最初の行の `phase`。そういう行が無ければ `operation`（行が 1 つも無ければ空） |
| `next_step`・`next_due_date` | 上の行の段階の名前（`ops_cs_step_defs.label`）と期限（無ければ空） |
| `steps_total`・`steps_done`・`steps_todo`・`steps_overdue` | RL09 の行の数。`done` は `done` と `skipped`（対象外）、`todo` はそれ以外、`overdue` は RL09 の印 |
| `prep_ready`・`prep_total` | 準備（`ops_cs_prep_items`）のうち `ready`・`used` の数と全部の数。準備は履歴が無いので今の状態 |
| `kickoff_held_date` | 初回 MTG の実施日（`as_of` 以前でいちばん早い日。無ければ空） |
| `meetings_held` | `as_of` 以前に実施した MTG の数 |
| `minutes_confirmed`・`minutes_unconfirmed` | 議事のうち `as_of` の終わりより前に確定したものと、それ以外 |
| `followups_open`・`followups_overdue` | 未完了の宿題（`draft`・`issued`）と、うち期限切れ（RL06 の `open_followups`。今の状態） |

- 分類は見る日で絞らない（今の値）。自動の分類（`cs-classify`）は流した時刻で記録されるので、受け渡しの最後の日を `as_of` にした書き出しで見る日の終わりより前に絞ると、自動の分類が 1 件も出ない（2026-12-19 の本物のデータで確かめた）。

### 4. `cs_steps.csv`（まだ済んでいない段階。`cs-steps --open` 相当）

見出し `engagement_id,hubspot_deal_id,member_id,step_key,step_label,phase,actor,scope_ref,due_date,overdue,days_overdue,source`。

- 対象の案件の RL09 の行のうち `state = 'todo'` の行だけ。並びは案件（上の一覧と同じ順）→ RL09 の並び。
- `member_id` は案件の今の CS の担当（一覧と同じ。段階の担い手 `actor` が FS・LD でも、担当の CS の行として出す。設計役の案、オーナー未合意）。
- `overdue` は 0/1、`days_overdue` は期限切れのとき `as_of` − 期限の日数（そうでなければ空）。`source` は RL09 のまま（`none` か、人が `todo` に戻した `manual`）。
- 済みは人が付ける段階が多い（RL09）。付け始めるまでは、引き継ぎ・契約開始・求人の掲載の段階に「未済」が並び、期限切れも多く出る（下の「本物のデータで見たこと」）。

### 5. 見せ分け（`export-views`）の置き場所

どちらのファイルも `member_id` の列を持つので、RL21・RL28 の決まりのまま、担当の CS 本人のフォルダ（`members/<member_id>/`）・その人のユニット（`units/<unit_id>/`）・全体（`all/`）に分かれる。担当のいない案件（`unmapped`・`unassigned`）は `all/` にだけ入る（割り振り待ちは管理の人が見る）。`views.manage_only_files` には足さない。

- 仮の 1 チーム（RL18）の間は、HubSpot のコンサル担当がメンバーなので、コンサル担当ごとのフォルダができる（FS の行が無い人でも CS の行があればフォルダができる）。ユニットは 1 つで全部の行が入る。

### 6. CLI

`export-cs [--db PATH] --as-of YYYY-MM-DD --out-dir DIR`。出力は `engagements=N open_steps=N`（RL38b のあとは、段の期限を出さないとき `open_steps=-`）。DB は読み取り専用で開く。引数を読む段階で止まるもの（不足・知らない引数・位置引数）は終了コード 2、読んだあとの値の誤りとデータの誤りは 1（RL18 の決まり）。

## テスト（`tests_rl33.rs`）

架空のデータだけ。準備は RL09 のテストと同じ（`load_sample` → `rl04`・`rl05` → `derive_funnel_events(1)` → `sync_engagements` → `rl06` → `sync_meetings`）に、`classify_auto` と、`r5-d-1` の事実（契約開始日 `2027-01-18`・`handoff_job` に人の済み・準備 2 件のうち 1 件だけ `ready`・初回 MTG の議事の下書き・期限 `2027-01-19` の宿題を発行）を足す。`as_of` = `2027-01-20`。

1. 一覧は 6 行で、受注日 → `engagement_id` の順（`r4-d-1`・`r5-d-1`・`r5-d-2`・`r5-d-4`・`r5-d-3`・`sample-d-3`）。`r5-d-1` の行が `3,r5-d-1,2027-01-13,2027-01-18,CS-継続契約,repeat,,m-006,assigned,2027-01-13,0,handoff,引き継ぎの材料: プラン,2027-01-16,28,5,23,10,1,2,2027-01-20,1,0,1,1,1`。`r4-d-1`（担当なし）と `r5-d-4`（`unmapped`）の `member_id` は空。
2. 分類は見る日の後に付けたものも出し、同じ軸は最新の値。
3. 段階の一覧は `todo` の行だけで、行の数が一覧の `steps_todo` の合計と同じ。`r5-d-1` は 23 行で、済んだ段階（担当・求人の材料・初回シート・MTG の実施・宿題の発行）が出ない。契約開始日の電話は期限 `2027-01-18`・`overdue` 1・`days_overdue` 2。
4. 今いる段階: 週ごとの段階だけが残れば `operation`、対象外は済みに数える、行が無ければ空（DB を使わない単体テスト）。
5. `cs_export.recent_days` の既定は `180`。`5` なら受注日 `2027-01-15` 以降の 2 件（段階の一覧も 2 件の行だけ）、`4` でも 2 件（境目の日は入る）、`0` なら見る日の 1 件。
6. 設定が無い・`-1`・`1.5`・空はエラーで、出力先を作らない。出力先が空でなければエラー。`as_of` の形が違えばエラー。
7. CLI: 引数が足りない・位置引数は 2、`--as-of 2027/01/20` は 1（出力先を作らない）、成功は `engagements=6 open_steps=<段階の行の数>`。
8. `export-views` に通すと、メンバーのフォルダは `m-006` だけ（`r5-d-1`・`r5-d-3`・`sample-d-3` の 3 行）、`units/u-cs-1/` も同じ 3 行、`all/` は元とバイト単位で同じ、`units/u-fs-1/` は見出しだけ。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない。
- 本物のデータの DB の写しで `export-cs` を流し、2 つのファイルが出て、`export-views` で分かれ、`all/` が元とバイト単位で同じになることを確かめる（件数は報告の中だけに書く）。

## 本物のデータで見たこと（形だけ。2026-12-19、DB の写し）

- 書き出しは数秒で終わる。2 つのファイルとも行が出る。
- 毎日の流れ（RL24 の `run-daily`）は `cs-sync` だけを流し、`cs-classify`・`cs-meetings-sync` を流さない。そのままだと分類と MTG が空になる。写しで 2 つを流すと、`contract_round` と初回 MTG の実施日・MTG の数が入った。
- `contract_type` は流しても空のまま: 本物のデータの契約種別の表記が、RL05 の候補（`FS-新規契約` の形）と違う。
- 人の済みがまだ付いていないので、今いる段階は「引き継ぎ」に偏り、期限切れが多く出る。
- 仮の 1 チームでは、コンサル担当が FS の行の無い人でもフォルダができる。

## やらないこと

- `run-daily` に `cs-classify`・`cs-meetings-sync` を足すこと（質問にする。README の毎日の流し方に手で流す行を書いた）。
- 契約種別の表記の違いを直すこと（分類の候補表か取り込みの直し。質問にする）。
- 宿題・議事の一覧のファイル（案件の行の数で足りるか、シートを使ってから決める）。
- 段階の定義・期限の日数・済みの決まりを変えること（RL09 のまま）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
