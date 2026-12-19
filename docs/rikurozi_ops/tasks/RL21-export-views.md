# RL21: 書き出しを人・ユニットごとに分ける（見せ分け）

- ブランチ: `task/RL21-export-views`（`origin/main` から）
- 前提: RL20 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)
- 決定: 見せる範囲は §5 の項目 6（2026-12-18 オーナー: メンバーは自分、ユニット長は配下、管理は全体。案 C ではシートを見る人ごとに分ける）。分け方（下の決まり）は設計役の案（オーナー未合意）
- 2026-12-19 追記（§5 の項目 25・26）: 行の無いメンバーのフォルダは作らない。架電数の照合の 2 ファイル（`calls_check.csv`・`calls_check_days.csv`）は `all/` にだけ置く。どちらも [RL28](RL28-views-members-with-rows.md) で直す（下の §3 の「メンバー」の決まりと表は RL28 が置き換える）

## 目的

1 月のモック版は、集計の CSV を人がシートに貼って見せる（案 C、§5 の項目 1）。今の書き出し（`export-summary` など）は全員の行が 1 つのファイルに入っているので、メンバーやユニット長に配るシートを作るには、人が行を選び分けることになる。書き出した CSV を、見る人ごとのディレクトリに分けるサブコマンドを足す。

- 組織の対応表は、モック版の形が固まるまで仮の 1 チーム（RL18 の `org-provisional`）のまま（§5 の項目 16）。分け方は DB の所属（`ops_unit_memberships`）から決めるので、対応表を差し替えれば、コードを変えずに本当のユニットで分かれる。
- RL22・RL23 の書き出しも同じ決まりで分けられるよう、ファイル名ではなく **列** で分け方を決める。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/views_export.rs` | 新規。分ける処理 |
| `src/rikurozi_ops/mod.rs` | `pub mod views_export;` と `#[cfg(test)] mod tests_rl21;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `export-views`。`USAGE` に 1 行 |
| `src/rikurozi_ops/tests_rl21.rs` | 新規 |

## やること

### 1. 関数

`pub fn export_views(conn: &Connection, in_dir: &Path, as_of: &str, out_dir: &Path) -> anyhow::Result<ViewsExport>`

- `as_of` は `YYYY-MM-DD`（形が違えばエラー）。DB には書かない（読み取り専用で開いた接続で動くこと）。
- `out_dir` は無いか空のディレクトリ（ファイルがあればエラーで、何も書かない）。`out_dir` が `in_dir` の中にあるときもエラー。
- 途中でエラーになったら、書きかけのファイルを消す（`export-summary` と同じ）。
- `ViewsExport` は `members`（作ったメンバーのディレクトリの数）・`units`（ユニットの数）・`files`（読んだ CSV の数）。

### 2. 読む CSV

- `in_dir` の **直下のサブディレクトリ** にある `*.csv` を全部読む（`in_dir` 直下のファイルと、2 段より深いものは読まない）。サブディレクトリの名前の順、同じ中はファイル名の順。
- 同じファイル名が 2 つのサブディレクトリにあればエラー（「同じ名前のファイルが 2 つあります（{名前}）」）。
- 先頭の BOM は外して読み、書くときは付ける。1 行目は見出し。CSV の読み方は既存の依存の `csv` クレート（引用符の中のカンマを 1 列として読む）。
- 見出しと列の数が違う行があればエラーで止める（`csv` クレートの既定。列を緩めて読むと、`member_id` の位置がずれた行を別の人に振り分けるおそれがあるため）。
- CSV が 1 つも無ければエラー。

### 3. 分け方（列で決める）

見る人の集まり:

- **メンバー**: `as_of` に有効な所属（`valid_from <= as_of` かつ `valid_to` が NULL か `as_of < valid_to`）があるメンバーと、読んだ CSV の行に出てくるメンバー（下の列の値）の和。`member_id` の順。
- **ユニット**: `as_of` に有効な（`active_from <= as_of` かつ `active_to` が NULL か `as_of < active_to`）`ops_units`。`unit_id` の順。ユニットに属するメンバーは、`as_of` に有効な所属で決める（`progress.csv` の unit の行は月の途中の異動も含めて日ごとに数えているが、見せ分けは `as_of` の時点の所属で決める）。

ファイルごとに、見出しの列で次のどれかに当てはめる（上から順に最初に当たるもの）:

| 見出しの列 | `members/<member_id>/` | `units/<unit_id>/` | `all/` |
|---|---|---|---|
| `scope_type` と `scope_id` がある | `scope_type = 'member'` かつ `scope_id` = そのメンバーの行 | `scope_type = 'unit'` かつ `scope_id` = そのユニットの行と、`scope_type = 'member'` かつ `scope_id` がそのユニットのメンバーの行 | 全部の行 |
| `member_id` がある | `member_id` = そのメンバーの行 | `member_id` がそのユニットのメンバーの行 | 全部の行 |
| ファイル名が `metrics.csv` | 全部の行（数え方の説明で、人の数を含まない） | 全部の行 | 全部の行 |
| どれでもない（例: `cs.csv`） | 置かない | 置かない | 全部の行 |

- `department` の行・`member_id` が空の行は `all/` にだけ入る。
- 当てはまる行が 0 でも、置く決まりのファイルは見出しだけで書く（シートに貼る形を毎回同じにするため）。
- 行は元の順のまま。各行は元の CSV の 1 行の文字列をそのまま書く（読み直して書き直さない。引用符・小数の書き方を変えない）。
- ファイル名は元のまま（`members/m-002/progress.csv` など）。
- ディレクトリ名にできない ID（空・`.`・`..`・`/`・`\`）と、大文字と小文字だけ違う ID（`M-001` と `m-001`。macOS・Windows では同じディレクトリに重なる）はエラーで止める（エラーの文に ID は出さない）。

### 4. 一覧のファイル

`out_dir/index.csv`（BOM 付き）。見出し `view_type,view_id,display_name,unit_id,role`。

- `all` の行を 1 行（`view_id`・`display_name`・`unit_id`・`role` は空）、続けてユニット（`display_name` = `ops_units.name`、`unit_id` = 自分、`role` は空）、メンバー（`display_name`・`role` = `ops_members` の値、`unit_id` = `as_of` の所属。無ければ空）。
- `ops_members` に無いメンバー（CSV にだけ出てくる ID）は `display_name`・`role` を空にする。

この一覧には人の名前が入る。書き出しは手元だけに置き、リポジトリ・PR に貼らない（README の「置き場所」）。

### 5. CLI

`export-views [--db PATH] --in-dir DIR --as-of YYYY-MM-DD --out-dir DIR`。出力は `files=N members=N units=N`。DB は読み取り専用で開く。引数を読む段階で止まるもの（不足・知らない引数）は終了コード 2、読んだあとの値の誤りとデータの誤りは 1（RL18 の決まり）。

## テスト（`tests_rl21.rs`）

架空のデータだけで書く。DB は `db::open` → `db::migrate` → `db::load_sample`（ユニット `u-fs-1`・`u-fs-2`・`u-bpo-1`・`u-cs-1`、メンバー `m-001`〜`m-007`、`m-003` は 2027-01-07 に `u-fs-1` から `u-fs-2` へ異動）。入力の CSV はテストの中で書く（`export-summary` を流さない）。`as_of` = `2027-01-14`。

1. `in_dir/summary/progress.csv` に、`member,m-002,…`・`member,m-003,…`・`unit,u-fs-1,…`・`unit,u-fs-2,…`・`department,fs,…` の 5 行を置く。
   - `members/m-002/progress.csv` は `m-002` の 1 行だけ。
   - `units/u-fs-1/progress.csv` は `u-fs-1` と `m-002` の 2 行（`m-003` は `as_of` に `u-fs-2` なので入らない）。
   - `units/u-fs-2/progress.csv` は `u-fs-2` と `m-003` の 2 行。
   - `all/progress.csv` は 5 行とも。
   - `members/m-006/progress.csv` は見出しだけ。
2. `in_dir/stale/stale.csv`（見出しに `member_id`）に `m-001`・`m-004`・空 の 3 行を置く。`members/m-004/` に `m-004` の行、`units/u-fs-1/` に `m-001` の行、`units/u-bpo-1/` に `m-004` の行、`all/` に 3 行。空の行は `all/` だけ。
3. `metrics.csv` はどのディレクトリにも同じ中身で置かれる。`cs.csv`（見出しに `scope_type` も `member_id` も無い）は `all/` だけ。
4. 行の文字列が元のまま: `list_key` に `"サンプル,リスト"`（引用符でカンマを囲んだ値）を持つ行が、分けた先でも同じ文字列。どのファイルも先頭が BOM。
5. `index.csv` が `all`・ユニット 4 行・メンバー 7 行の順で、`m-003` の `unit_id` は `u-fs-2`。CSV にだけ出てくる `m-999` があれば、その行が足され、`display_name` は空。
6. 2 つのサブディレクトリに同じ名前の CSV があればエラーで、`out_dir` に何も残らない。`out_dir` にファイルがあればエラー。`out_dir` が `in_dir` の中ならエラー。
7. CLI: 引数が足りなければ終了コード 2、`--as-of 2027/01/14` は 1。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で、`export-summary` の出力を分け、`all/` が元の書き出しと同じ中身になることを確かめる（結果は報告の中だけに書く）。

## やらないこと

- シートへの自動の書き込み（案 C は人が貼る。§5 の項目 1）。
- 見る人ごとのアクセスの管理（シートの共有の設定で決める。手順は [`../sheet-howto.md`](../sheet-howto.md)）。
- ユニット長が「配下」として見るユニットを、所属以外の表（例: 兼務）で決めること。今は `as_of` の所属だけで決める。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
