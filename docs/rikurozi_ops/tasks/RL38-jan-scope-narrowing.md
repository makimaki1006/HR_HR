# RL38: 業務フローのレビューで決まった 1 月の絞り込み（貼る範囲・比べる値・CS の期限・アポの数え方）

- ブランチ: `makimaki1006/rl38-impl`（`origin/main` から）
- 前提: RL21・RL28・RL31〜RL37 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0027`（RL07 は予約済みの `0007` を使う。重なったら後にマージされる方が番号をずらす）
- 決まり: [`README.md`](README.md)
- 決定: 2026-12-21 に業務フロー（5 部署の人ごとのカード）と実装を突き合わせたレビュー（レポートはリポジトリの外）の §5 の判断を、オーナーが「全部おすすめどおり」と決めた（2026-12-21 オーナー決定）。計画書 [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 36〜42。
  - 1 月は管理用と（対応表が来たら）ユニット長用だけをシートに貼る。メンバー用のフォルダは作らない。
  - 部署分け（管理が作る FS・BPO・CS の 3 区分の表）が入るまで、メンバーに見せる比べる値を止める。表が入ったら部署ごとに出す。現場には何も頼まない。
  - CS の段の期限・期限切れの印は 1 月の書き出しに出さない。CS は割り振り・初回 MTG の有無・MTG の数だけ出す。
  - BPO から FS へ渡ったアポは、今のまま入った回ごとに数え、説明に書く（コードは変えない）。
- 下の細部（設定の名前と値・表の名前と列・CSV の形・CLI の名前と出力・CS の書き出しで残す列・まとめの扱い）はすべて **設計役の案（オーナー未合意）**。

## 目的

1. 1 月に毎日貼る手作業を、管理用とユニット長用の数枚に収める（メンバー用の数百のフォルダを作らない）。
2. 仮の 1 チーム（全員が部署 `fs`）のまま、BPO・CS の人を比べる相手に混ぜた「比べる値」を出さない。
3. 済みを付ける人がいない 1 月に、CS の期限切れの山を書き出さない。
4. アポの数え方（BPO と FS の両方に 1 件ずつ出ることがある）を `metrics.csv` に書く。

どれも設定の行で切り替え、仕組みは消さない（行を変えれば今までの作りに戻る）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0027_jan_scope_narrowing.sql` | 新規。設定の行 4 つ（1 つは既定を変える）・表 1 つ・アポの説明の書き足し |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/benchmark_departments.rs` | 新規。部署分けの表の取り込み |
| `src/rikurozi_ops/pace_export.rs` | 比べる値の部署を、設定に従って表か組織から決める |
| `src/rikurozi_ops/views_export.rs` | 設定でメンバーのフォルダを作らない |
| `src/rikurozi_ops/cs_export.rs` | 設定で段の期限・準備・議事・宿題の列と `cs_steps.csv` を出さない |
| `src/rikurozi_ops/views_overview.rs` | `cs_engagements.csv` に `steps_overdue` の列が無ければ、期限切れの行を出さない |
| `src/rikurozi_ops/cli.rs` | `benchmark-departments` の分岐 1 行・`USAGE` 1 行・関数 1 つ |
| `src/rikurozi_ops/mod.rs` | `pub mod benchmark_departments;` と `#[cfg(test)] mod tests_rl38;` |
| `src/rikurozi_ops/tests_rl38.rs` | 新規 |
| `src/rikurozi_ops/tests_rl21.rs`・`tests_rl28.rs`・`tests_rl31.rs`・`tests_rl32.rs`・`tests_rl33.rs`・`tests_rl35.rs`・`tests_rl37.rs` | DB を作る所で、今までの作りの設定（メンバーのフォルダを作る・比べる値を組織の部署で出す・CS の期限を出す）に戻す 1〜3 行。期待値は変えない（`tests_rl35` のマイグレーションのテストも、準備で `benchmark.enabled` を `1` に戻すので期待値は `1` のまま。マイグレーションの既定 `0` は `tests_rl38` で確かめる） |
| `docs/rikurozi_ops/sheet-howto.md` | 貼るのは管理用とユニット長用だけ・取り込み操作の回数の目安・比べる値・CS・アポの説明 |
| `docs/rikurozi_ops/tasks/README.md` | タスクの表に RL38、RL07 の状態、毎日の流し方の注意 |
| `docs/architecture/rikurozi-ops-jan-mock-plan.md` | §5 に項目 36〜42 |

## やること

### 1. 設定と表（`0027`）

| キー | 既定 | 意味 |
|---|---|---|
| `views.member_folders` | `0` | `1` で `export-views` がメンバーのフォルダ（`members/<member_id>/`）を作る。`0` で作らない（`index.csv` にもメンバーの行を出さない） |
| `benchmark.enabled` | `0` | 既定を `1` から `0` に変える。`0025` の既定（`1`）のままの DB だけ `0` にする（`UPDATE … WHERE value = '1'`。手で `0` にした行はそのまま） |
| `benchmark.department_source` | `table` | 比べる値の部署をどこから取るか。`table` は部署分けの表（下）、`org` は今までの所属のユニットの部署（RL35） |
| `cs_export.step_deadlines` | `0` | `1` で `export-cs` が段の期限・期限切れ・準備・議事・宿題の列と `cs_steps.csv` を出す（RL33 のまま）。`0` で出さない |

- 値の形が違う（`0`/`1` でない・`table`/`org` でない）・行が無いときは、書き出しの時点でエラーにして何も書かない（`init-db` を流すと行が入る）。
- 部署分けの表 `ops_benchmark_departments`（`member_id` 主キー・`ops_members` を参照、`department` は `fs`/`bpo`/`cs`、`imported_at`）。比べる値の部署にだけ使い、予実のビュー・ユニットの部署は変えない。
- アポの説明（`ops_metric_definitions` の `appointments` の今の版の `note`）に、`0014` の文のあとへ 1 文足す: 「入った回ごとに数える。BPO のアポのステージと FS のアポのステージに別の日に入った取引は、BPO と FS の両方に 1 件ずつ出ることがある（2026-12-21 オーナー決定。同じ日なら 1 件）」。

### 2. 部署分けの表の取り込み（`benchmark-departments`）

```
benchmark-departments [--db PATH] --file CSV
```

- CSV は UTF-8（先頭の BOM はあってよい）・見出し `source,external_id,department`。
  - `source`: `member`（`external_id` は `member_id`）・`hubspot_owner`・`zoom_phone_user`（`ops_member_identities` で人に結ぶ）。
  - `department`: `fs`・`bpo`・`cs`。
- 表を **丸ごと入れ替える**（1 トランザクション。どこかでエラーなら何も変えない）。
- 人に結べない行（対応表に無い ID・`ops_members` に無い `member_id`）は飛ばして数える（エラーにしない。退職者などが表に残っていても止めない）。
- 同じ人に違う部署が 2 回出たらエラー（同じ部署なら 1 回に数える）。見出しが違う・`source`/`department` が知らない値・欄が空はエラー（ファイル名・行番号・理由だけを出し、値は出さない）。
- 出力: `rows=N members=N unresolved=N fs=N bpo=N cs=N`。
- 引数の不足・知らない引数は 2、データの誤りは 1。
- RL38b（PR #658 のレビューの指摘）: 表は取り込んだ時点の `member_id` で持つので、組織の対応表を入れ直して `member_id` が変わると、新しい ID の人は黙って「表に無い」になる。`export-pace` は、比べる値を出し部署を表から取るときだけ、出力の末尾に ` not_in_table=N table_stale=N` を足す（`not_in_table` はこの月のメンバーの行がある人のうち表に無い人の数、`table_stale` は表の人のうち `ops_member_identities` に 1 行も無い人の数。件数だけで ID・名前は出さない）。対応表を入れ直したら部署分けの表も流し直す（sheet-howto に書く）。
- `0027_jan_scope_narrowing.sql` の先頭コメントの「§5 の項目 36〜41」は「36〜42」の誤り。マージ済みのマイグレーションは書き換えないので、ここに書いておく。

### 3. 比べる値（`export-pace` の `benchmarks.csv`）

- `benchmark.enabled = 0` なら見出しだけ（RL35 のまま）。
- `benchmark.department_source = table` のとき、メンバーの部署は部署分けの表の値。表に無い人は、`department` を空・`peer_count` を 0・値を空にし、`note` に `部署分けの表に無いので出さない`。比べる相手にも入れない。
- `org` のときは RL35 のまま（所属のユニットの部署）。
- 行（progress に行のあるメンバー × 指標）・列・計算は RL35 のまま。

### 4. メンバーのフォルダ（`export-views`）

- `views.member_folders = 0` のとき、`members/` を作らず、`index.csv` にメンバーの行を出さない。`all/` とユニットのフォルダは今までどおり（ユニットのフォルダの中身・`members_wide.csv`・`overview.csv` は変わらない）。出力の `members=` は 0。
- `1` のときは RL28 のまま。

### 5. CS の書き出し（`export-cs`）

`cs_export.step_deadlines = 0` のとき:

- `cs_engagements.csv` の見出しは `engagement_id,hubspot_deal_id,received_date,contract_start_date,contract_type,contract_round,support_pattern,member_id,assignment_state,first_assigned_date,days_to_first_assign,kickoff_held_date,meetings_held`（今の段階・次の段階・段の数と期限切れ・準備・議事・宿題の列を出さない）。行と並び・残す列の値は RL33 のまま。初回 MTG の有無は `kickoff_held_date` が空かどうか。
- `cs_steps.csv` は書かない。出力の `open_steps=` は `-`（数えていないので 0 と見せない。RL38b で 0 から変えた）。
- `1` のときは RL33 のまま。

### 6. まとめ（`overview.csv`）

- `cs_engagements.csv` に `steps_overdue` の列が無いとき、CS の案件の節の「期限切れの段がある案件」の行を出さない（0 と見せない）。`cs_steps.csv` が無いフォルダは、今までどおり段の節を出さない。

### 7. docs

- `sheet-howto.md`: 1 月に貼るのは管理用（`all/`）と、対応表が来たらユニット長用（`units/<id>/`）だけ。メンバー用は作らない。1 日の取り込み操作の目安は「（管理用のタブの数）＋（ユニットの数 ×ユニットのタブの数）」回（形だけ。実数は書かない）。仮の 1 チームの間は、ユニット長用も貼らない（ユニットが 1 つで全員が入るため）。比べる値・CS・アポの説明を直す。
- `tasks/README.md`: タスクの表に RL38。RL07 は「前提（#577）はマージ済み。1 月に入れる（2026-12-21 オーナー決定）」。毎日の流し方に、部署分けの表の入れ方と、メンバーのフォルダ・CS の期限を戻す設定。
- 計画書 §5: 項目 36〜42（毎日データを渡す人・流して貼る人はまだ決まっていない、を含む）。

## テスト（`tests_rl38.rs`）

架空のデータだけ。DB は RL35 と同じ（`load_sample` → rl04・rl05 → `derive` → `cs::sync`、`as_of` = `2027-01-14`）。

1. マイグレーション: 4 つの設定の既定（`0`・`0`・`table`・`0`）と表がある。`0025` の既定（`1`）のまま `0027` を当てると `0` になり、`0027` の前に手で `0` にした値はそのまま（`1` に戻らない）。アポの説明に `0014` の文と新しい文の両方が入り、`export-summary` の `metrics.csv` に出る。
2. 比べる値:
   - 既定では見出しだけ。
   - `enabled = 1`・`table` で表が空なら、全部の行の値が空で `note` が `部署分けの表に無いので出さない`。
   - fs に架空のメンバーを 4 人足し、表に 5 人（`fs`）と 1 人（`bpo`）を入れると、`fs` の 5 人は値が出て `peer_count` が 5、`bpo` の人は相手が少ないので空、表に無い人は空と注記。組織では `fs` のユニットにいる人を表で `bpo` にすると、`fs` の比べる相手から外れる（組織の部署でなく表の部署で分かれる）。
   - `org` に戻すと RL35 と同じ中身。
   - 設定の値の形が違う・行が無いとエラーで何も残らない。
3. 部署分けの表の取り込み: `member`・`hubspot_owner`・`zoom_phone_user` で結べる。結べない行は `unresolved`。2 回流すと丸ごと入れ替わる。同じ人に違う部署・見出しの誤り・知らない値・空の欄はエラーで表は前のまま。CLI の出力と終了コード（成功 0・引数の不足 2・データの誤り 1）。
4. 見せ分け: 既定では `members/` が無く、`index.csv` にメンバーの行が無く、`all/`・`units/` は `views.member_folders = 1` のときとバイト一致（`index.csv` はメンバーの行を除いて一致）。値の形が違えばエラー。
5. CS: 既定では `cs_engagements.csv` の見出しが上の 13 列、残す列の値が `step_deadlines = 1` のときの同じ列と一致し、`cs_steps.csv` が無い。`export-views` の `overview.csv` に「期限切れの段がある案件」の行が無く、ほかの CS の行はある。値の形が違えばエラー。

既存のテスト（RL21〜RL37）は、DB を作る所で今までの作りの設定に戻して、期待値を変えずに通す。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない。
- 実装担当が手元の本物のデータの DB の写しで 12 月を書き出し、メンバーのフォルダが出ないこと・比べる値が出ないこと・CS の期限の印が出ないことを確かめる（結果は形だけを報告に書く。件数・名前は PR に書かない）。

## やらないこと

- 部署分けの表を作ること（管理が作る。現場には頼まない）。本物の表・ID をリポジトリに入れること。
- 比べる値の計算・人数の下限・名前を出さない決まりを変えること（RL35 のまま）。
- CS の段の仕組み（RL09）・済みを付ける口・期限の計算を変えること。
- アポの数え方を変えること（入った回ごとのまま）。
- シートへの自動の書き込み・画面（案 A）。毎日データを渡す人・流して貼る人を決めること（オーナーの宿題）。
- 配布の回の確かめ（計画書 §5 の項目 40。リストを配る人を決めるときの運用の宿題）。
