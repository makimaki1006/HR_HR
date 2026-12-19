# RL31: ユニットのフォルダに、配下のメンバーを列に並べた横長の表を出す

- ブランチ: `task/RL31-unit-members-wide`（`origin/main` から）
- 前提: RL21・RL28 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)
- 決定（2026-12-19 オーナー。[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 28）: ユニット長が配下を横に並べて見る表は、書き出しで横長の表も出す（シートの数式では作らない）。
- 設計役の案（オーナー未合意）: ファイル名 `members_wide.csv`、`export-views` の中で作ること、行（指標）と列（メンバー）の決め方、並び（架電の多い順）、割合の行。行の指標は 12 月の見本のユニット長向けの「配下のメンバーの並び」（発信・架電・接触・アポ・商談・成約・アポ ÷ 架電）に合わせた

## 目的

12 月の見本のユニット長向けのシートでは、配下のメンバーの数を 1 つの表に並べた。今の書き出しは `progress.csv` が縦長（1 行 = 範囲 × 指標）なので、シートで並べるには数式が要る。オーナーの決定で、書き出しの側で横長の表を作る。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/views_wide.rs` | 新規。横長の表を作る |
| `src/rikurozi_ops/views_export.rs` | 下の「`views_export.rs` の直し」の 3 か所だけ |
| `src/rikurozi_ops/mod.rs` | `mod views_wide;`（`pub` を付けない）と `#[cfg(test)] mod tests_rl31;` の 2 行 |
| `src/rikurozi_ops/tests_rl31.rs` | 新規 |

`cli.rs` は触らない（引数も出力の形 `files=N members=N units=N` も変えない）。

## やること

### 1. `views_export.rs` の直し

1. 構造体 `Content`・`Plan` と型 `Files` を `pub(super)` にし、`Content` の `header`・`rows` と `Plan` の `all`・`units`・`members` も `pub(super)` にする（`views_wide.rs` から使うため。中身と意味は変えない）。
2. `export_views` で、`build_plan` のあと `index_content` の前に 1 行足す: `views_wide::add_members_wide(&mut plan)?;`（`plan` は `let mut` にする）。ここでエラーになっても、まだ何も書いていない。
3. `export_views` の説明（`/// - 出力は all/・units/<unit_id>/・…`）に「ユニットのフォルダには `members_wide.csv` も置く（RL31）」を 1 行足す。

ほかの関数・分け方の決まり・`index.csv`・`ViewsExport` は変えない。

### 2. `members_wide.csv`（`views_wide.rs`）

`pub(super) fn add_members_wide(plan: &mut Plan) -> Result<()>`。

- 入力に同じ名前のファイルがあればエラーで、何も書かない（「入力に members_wide.csv があります。export-views が作るファイルと同じ名前なので、入力から外してください」）。入力のファイルは全部 `all/` に置かれるので、`plan.all` に `members_wide.csv` があるかで見る。
- 作るのは `units/<unit_id>/` だけ（`all/`・`members/` には置かない）。そのユニットのフォルダに `progress.csv` があるときだけ作る（`progress.csv` が入力に無い・設定 `views.manage_only_files` で管理向けだけになっているときは作らない）。
- 元は、そのユニットのフォルダの `progress.csv` の行（RL21 の決まりで入った、`as_of` の所属で配下のメンバーの行と、そのユニットの行）。見出しの列の名前で読む（`scope_type`・`scope_id`・`metric`・`actual`）。どれかの列が無ければエラー（「progress.csv に <列> の列がありません」）。
- 同じ範囲（`scope_type`・`scope_id`）で同じ `metric` の行が 2 つあればエラー（「progress.csv に同じ範囲と指標の行が 2 つあります」）。

見出し:

```text
metric,label,unit_total,<member_id>,<member_id>,...
```

- `unit_total` は、そのユニットの行（`scope_type = 'unit'`・`scope_id` = そのユニット）の値。
- メンバーの列は、そのフォルダの `progress.csv` に `scope_type = 'member'` の行が 1 行以上あるメンバー。並びは `connected_calls`（架電）の `actual` の多い順、同じなら `member_id` の順。`connected_calls` の行が無い・空・整数として読めないメンバーは 0 として並べる（値の欄は元のまま）。
- 列の見出しは `member_id` だけ（名前は出さない。名前は `index.csv` にあり、`index.csv` は共有しない決まり）。

行（この順で 7 行。元に行が無くても、行は必ず出す）:

| `metric` | `label` | 値 |
|---|---|---|
| `calls` | `発信` | 各範囲の `calls` の `actual`（元の文字列のまま） |
| `connected_calls` | `架電` | 同 |
| `contacts` | `接触` | 同 |
| `appointments` | `アポ` | 同 |
| `meetings_held` | `商談` | 同 |
| `won` | `成約` | 同 |
| `appointments_per_connected_calls_pct` | `アポ ÷ 架電（%）` | `appointments` ÷ `connected_calls` × 100 を小数 1 桁 |

- `label` は上の表の固定の文（コードに定数で持つ。12 月の見本のユニット長向けの並びの見出しと同じ）。元の `metric_label` は使わない（行の有る日と無い日で形を変えないため。[RL32](RL32-views-overview.md) のまとめと同じ決め方。設計役の案）。
- 値は、その範囲にその `metric` の行が無ければ空。
- 割合の行は `calls_check_export::hubspot_per_zoom_pct(connected_calls, appointments)` を使う（`appointments ÷ connected_calls × 100` の小数 1 桁。0 で割るときは空）。どちらかの行が無い・空・整数として読めなければ空。
- 書き方は既存の書き出しと同じ（UTF-8・先頭に BOM・行の区切りは `\n`。値に `,`・`"` があれば引用符で囲む）。`Content` の `header`・`rows` に 1 行ずつの文字列で入れ、書くのは今の `write_all` に任せる。

`unit_total` はユニットの行の数で、RL14 の数え方では日ごとの所属で数える。メンバーの列は `as_of` の所属で選ぶので、月の途中でユニットを移ったメンバーがいると、メンバーの列の合計と `unit_total` は合わない（そのまま出す。シートの `説明` のタブに書く）。

## テスト（`tests_rl31.rs`）

架空のデータだけで書く。DB は `db::open` → `db::migrate` → `db::load_sample`（RL21 と同じ）。`as_of` = `2027-01-14`（所属: `u-fs-1` = `m-001`・`m-002`、`u-fs-2` = `m-003`・`m-005`、`u-bpo-1` = `m-004`、`u-cs-1` = `m-006`・`m-007`）。入力の CSV はテストの中で書く。

`summary/progress.csv`（見出しは RL14 のまま `scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month`）の行:

```text
member,m-001,calls,発信数,30,,,9,20
member,m-001,connected_calls,架電数,10,,,9,20
member,m-001,appointments,アポ数,1,,,9,20
member,m-002,calls,発信数,40,,,9,20
member,m-002,connected_calls,架電数,25,,,9,20
member,m-002,appointments,アポ数,2,,,9,20
member,m-003,connected_calls,架電数,7,,,9,20
unit,u-fs-1,calls,発信数,70,,,9,20
unit,u-fs-1,connected_calls,架電数,35,,,9,20
unit,u-fs-1,appointments,アポ数,3,,,9,20
department,fs,connected_calls,架電数,42,,,9,20
```

1. `units/u-fs-1/members_wide.csv` が次の 8 行と同じ（BOM のあと）:

   ```text
   metric,label,unit_total,m-002,m-001
   calls,発信,70,40,30
   connected_calls,架電,35,25,10
   contacts,接触,,,
   appointments,アポ,3,2,1
   meetings_held,商談,,,
   won,成約,,,
   appointments_per_connected_calls_pct,アポ ÷ 架電（%）,8.6,8.0,10.0
   ```

2. `units/u-fs-2/members_wide.csv` の見出しが `metric,label,unit_total,m-003`（`m-005` は行が無いので列も無い）。`connected_calls` の行が `connected_calls,架電,,7`、割合の行が `appointments_per_connected_calls_pct,アポ ÷ 架電（%）,,`。
3. `units/u-bpo-1/members_wide.csv`・`units/u-cs-1/members_wide.csv` は見出しが `metric,label,unit_total` で 7 行（`label` は 1. と同じ。値は空）。
4. 同じ架電の数のときは `member_id` の順: `m-001` の `connected_calls` を `25` にすると、`u-fs-1` の見出しが `metric,label,unit_total,m-001,m-002`。
5. `all/`・`members/` の下に `members_wide.csv` が無い。`index.csv` と `ViewsExport` の数（`files`・`members`・`units`）は、RL31 の前と同じ値（このテストの入力で `files=1 members=3 units=4`）。
6. 設定 `views.manage_only_files` に `progress.csv` を足すと、どのフォルダにも `members_wide.csv` が無い。入力に `progress.csv` が無いときも無い。
7. 入力に `summary/members_wide.csv` があるとエラーで、`out_dir` に何も残らない。`progress.csv` から `actual` の列を除くとエラー。同じ `member,m-001,calls` の行を 2 つにするとエラー。

既存のテスト（`tests_rl21.rs`・`tests_rl28.rs` など）の期待値は変えない（ユニットのフォルダにファイルが 1 つ増えるだけで、今のテストはフォルダの中のファイルの数を数えていない）。通らなければ変えずに設計役に聞く。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で 12 月を分け、次を確かめる（結果は報告の中だけに書く）:
  - `members_wide.csv` がユニットのフォルダにだけあり、ほかのファイルは前の通しの分けた結果とバイト単位で同じ。
  - メンバーの列が、そのユニットのフォルダの `progress.csv` に行のあるメンバーと同じ集まりで、架電の多い順。
  - 各メンバーの列の値が `members/<member_id>/progress.csv` のそのメンバーの `actual` と同じ。`unit_total` がそのユニットの行と同じ。
  - 割合の行を何人か手で計算して合う。

## やらないこと

- 名前の列・ユニット長の行を足すこと（名前は出さない）。
- `all/` に、全部のメンバーを並べた横長の表を出すこと（決定はユニット長向け）。
- 目標（`target`）・ペース目標を横長の表に入れること（1 月は目標が空。入れるかはモック版の振り返りで決める）。
- `progress.csv` の行を並べ替える・数え方を変えること。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
