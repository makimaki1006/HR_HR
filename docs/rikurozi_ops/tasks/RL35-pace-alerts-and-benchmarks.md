# RL35: 予実の遅れの印と、メンバーが自分の数と比べる値を出す

- ブランチ: `task/RL35-impl`（`origin/main` から）
- 前提: RL14（`progress.csv` と `pace_target`）・RL21（列で分ける見せ分け）・RL28 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0025`
- 決まり: [`README.md`](README.md)
- 位置づけ（2026-12-19 オーナー）: 「まずはこの流れが成立するのか、データの抜け漏れなどの問題はあっても、フローを完成できるかが大事」。オーナーのメモのうち「予実 → アラート」「メンバーの比べる値」の段を、荒くてよいので書き出しまで通す。数の精度は後で詰める。
- 決定と案:
  - 予実の遅れに印を付けること・メンバーのフォルダに部署の中央の値と上位 4 分の 1 の値を名前なしで添えることは、タスクの依頼（設計役）。
  - **メンバーの比べる値は、決定 6（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 6「メンバーは自分」）を広げる。設計役の案（オーナー未合意、名前は出さない）**。設定 `benchmark.enabled` を `0` にすれば止まる（見出しだけのファイルになる）。
  - 下の細部（判定の決まり・状態の名前・比べる相手の決め方・分位の計算・人数の下限・設定の既定）はすべて設計役の案（オーナー未合意）。

## 目的

1. 営業日の進みに対して、実績がその日までに届いていたい数（`pace_target`、RL14）を下回る人・ユニット・部署に印を付けて書き出す。今は月の目標が空（§5 の項目 16）なので印は出ない。目標が入れば、コードを変えずに印が出る。その間は「目標が無いので判定しない」と行ごとに注記する。
2. メンバーが、自分の数と部署の中央の値・上位 4 分の 1 の値の差をその場で見られるようにする（オーナーのメモの「アポ上位者との差分」「商談の差分」）。名前は出さない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0025_pace_alerts_benchmarks.sql` | 新規。設定の行 4 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/pace_export.rs` | 新規。読む処理と純粋な計算 |
| `src/rikurozi_ops/cli.rs` | `export-pace` の分岐 1 行・`USAGE` 1 行・関数 1 つ |
| `src/rikurozi_ops/mod.rs` | `pub mod pace_export;` と `#[cfg(test)] mod tests_rl35;` |
| `src/rikurozi_ops/tests_rl35.rs` | 新規 |
| `docs/rikurozi_ops/sheet-howto.md` | タブの表に 2 行、`説明` の例に 2 行 |

`views_export.rs`・`summary_export.rs` は変えない（RL30〜RL32 が同時に触るため）。`summary_export.rs` の `pub(crate)` の関数（`pace_target`・`csv_line`・`parse_month`・`METRIC_ORDER`）を使うだけ。

## やること

### 1. 設定（`0025`）

```sql
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('pace.alert_metrics', 'calls,connected_calls,contacts,decision_maker_contacts,appointments,meetings_held,yomi,won', '[仮] ...'),
  ('benchmark.enabled', '1', '[仮] ...'),
  ('benchmark.metrics', 'calls,connected_calls,contacts,decision_maker_contacts,appointments,meetings_held,yomi,won', '[仮] ...'),
  ('benchmark.min_peers', '5', '[仮] ...');
```

- `pace.alert_metrics`: 遅れを判定する指標（カンマ区切り）。失注（`lost`）は多いほど悪いので入れない。
- `benchmark.enabled`: `1` で比べる値を出す、`0` で出さない（見出しだけ）。
- `benchmark.metrics`: 比べる値を出す指標（カンマ区切り）。
- `benchmark.min_peers`: 比べる相手がこの人数より少なければ値を出さない。**5 以上の整数**。5 より小さい値は書き出しでエラーにする（設計役の案、オーナー未合意。PR #648 のレビュー）。理由: 2 人の部署では中央の値（2 人の平均）から自分の数を引くと相手の数が分かる。3 人の部署では中央の値が 2 番目の人の数そのもので、上位 4 分の 1 の値（2 番目と 3 番目の平均。小数 1 桁でも失われない）からほかの人の数が分かる。4 人でも 2 つの値と自分の数から残りの人の数を絞り込める。設定を下げただけで漏れないよう、下限そのものをコード（`MIN_PEERS_FLOOR` = 5）で決める。上げるのは自由。
  - 注意（オーナーに聞く）: 5 人でも、中央の値は 3 番目の人の数そのもの、上位 4 分の 1 の値は 4 番目の人の数そのものになる（4k+1 人のときも同じ）。名前は出ないが、順位をお互いに知っている部署なら「2 番手の人の数」と読める。
- 指標のリストは、前後の空白を除き、空の要素は無視する。`ops_metrics` に無い指標があればエラー。空のリストはよい（判定しない・出さない）。
- 行が無ければエラー（「設定 … がありません。init-db を流してください」）。値の形が違えばエラー。

### 2. CLI（`export-pace`）

```
export-pace [--db PATH] --month YYYY-MM --as-of YYYY-MM-DD --out-dir DIR
```

- `export-summary` と同じく、`as_of` が `month` の中にない・暦に無い・形が違えばエラー（終了コード 1）。引数の不足・知らない引数は 2。
- DB は読み取り専用で開く。`out_dir` は無いか空のディレクトリ。途中で失敗したら書きかけを消す。
- 出力は `rows=N behind=N no_target=N benchmarks=N`（RL38b のあとは、比べる値を出し部署を部署分けの表から取るとき、末尾に ` not_in_table=N table_stale=N` が付く）。
- ファイルは UTF-8・先頭に BOM・見出しあり。書き出し先は `export/pace` のように、ほかの書き出しと同じ親の直下に置く。`export-views` は列（`scope_type`/`scope_id`）で人・ユニットに分けるので、`views_export.rs` を変えずに分かれる。

### 3. `pace_alerts.csv`（予実の遅れの印）

見出し: `scope_type,scope_id,metric,metric_label,actual,target,pace_target,shortfall,status,business_day_seq,business_days_in_month,note`

- 行は `progress.csv`（RL14）と同じ行・同じ並び（3 つの月次進捗のビューの `day = as_of` の行。`member` → `unit` → `department`、`scope_id`、`METRIC_ORDER` の順）。`pace_target` の計算も RL14 の `pace_target` をそのまま使う。
- `status`（上から順に最初に当たるもの）:

| 当たるもの | `status` | `shortfall` | `note` |
|---|---|---|---|
| 指標が `pace.alert_metrics` に無い | `not_checked` | 空 | `判定しない指標（設定 pace.alert_metrics）` |
| `target` か `pace_target` が空（月の目標が無い・その月の営業日が 0） | `no_target` | 空 | `月の目標が無いので判定しない（目標が入れば判定する）` |
| `actual < pace_target` | `behind` | `pace_target - actual` | 空 |
| それ以外 | `on_pace` | 空 | 空 |

- `pace_target` が空になるのは `target` が空のときか、その月の営業日が 0 のとき。どちらも判定できないので `no_target` にする。

### 4. `benchmarks.csv`（メンバーの比べる値、名前なし）

見出し: `scope_type,scope_id,metric,metric_label,actual,department,peer_count,peer_median,peer_top_quartile,gap_to_median,gap_to_top_quartile,note`

- `benchmark.enabled = 0` なら見出しだけ。
- 行: `ops_v_member_monthly_progress` の `day = as_of` に行のあるメンバー（`member_id` が空でない人）× `benchmark.metrics` の指標。`scope_type` は `member`、`scope_id` はその人。並びは `scope_id`、`METRIC_ORDER` の順。
  - `export-views` は `scope_type = member` の行をその人のフォルダと、`as_of` の所属のユニットのフォルダと `all/` に置く。ほかの人の行はメンバーのフォルダに入らないので、名前も ID も出ない。行があるのは progress の行がある人だけなので、RL28 のメンバーのフォルダの数は変わらない。
- `actual`: その人のその指標の `as_of` の累積（行が無ければ 0）。
- `department`: その人の `as_of` の所属のユニットの `department`。所属が無ければ `ops_members.department`（`ops_v_department_monthly_progress` と同じ決め方）。
- 比べる相手: 同じ `department` の人のうち、`as_of` の行のどれかの指標で `actual >= 1` の人（その月にまだ何も数えられていない人は入れない。入れると中央の値が 0 に寄るため）。本人も条件に合えば入る。`peer_count` はその人数。
- `peer_median`・`peer_top_quartile`: 比べる相手のその指標の `actual`（行が無ければ 0）を小さい順に並べ、分位 0.5・0.75 を線形補間で求める（表計算の `QUARTILE.INC` と同じ。位置 = p × (人数 − 1)）。小数 1 桁に四捨五入（`12.0` のように必ず 1 桁）。
- `gap_to_median` = `actual − peer_median`、`gap_to_top_quartile` = `actual − peer_top_quartile`（四捨五入の前の値で引いてから小数 1 桁）。
- `peer_count < benchmark.min_peers` なら、`peer_median`・`peer_top_quartile`・2 つの差を空にし、`note` に `比べる相手が N 人より少ないので出さない`（N は設定の値）。それ以外の `note` は空。

### 5. `sheet-howto.md`

- タブの表に `pace_alerts`（○ ○ ○）と `benchmarks`（○ ○ ○。「設計役の案、オーナー未合意。止めるときは `benchmark.enabled = 0`」）を足す。
- `説明` の例に 2 行: 目標が空の間は `pace_alerts` の印が出ない（`no_target`）こと、`benchmarks` は部署の中央の値と上位 4 分の 1 の値で名前は入らないこと。

## テスト（`tests_rl35.rs`）

架空のデータだけ。

1. 純粋な計算:
   - 状態の判定: `actual 13・target 400・pace 168` → `behind`・`shortfall 155`。`actual 168・pace 168` → `on_pace`（同じ値は遅れでない）。`target` 空 → `no_target`。設定に無い指標 → `not_checked`（`target` があっても）。営業日 0 → `no_target`。
   - 分位: `[1,2,3,4]` → 中央 2.5・上位 4 分の 1 3.25（表示 `3.3`）。`[5]` → 5.0・5.0。`[0,0,10,20,30]` → 10.0・20.0。並んでいない入力でも同じ。
   - 小数 1 桁の書き方: `-0.04` は `0.0`（`-0.0` を出さない）、`2.25` の差など。
2. DB（RL14 の A の DB: `load_sample` → rl04・rl05 の取り込み → `derive` → `cs::sync`、`as_of` = `2027-01-14`）:
   - `pace_alerts.csv` に次の行がある: `member,m-002,calls,発信数,13,400,168,155,behind,8,19,`・`member,m-002,appointments,アポ数,1,10,4,3,behind,8,19,`・`member,m-002,meetings_held,商談数,5,,,,no_target,8,19,…`・`unit,u-fs-1,calls,発信数,18,1200,505,487,behind,8,19,`・`department,fs,appointments,アポ数,4,60,25,21,behind,8,19,`。`lost` の行は `not_checked`。
   - 行の数と並びが `export-summary` の `progress.csv` と同じ（`scope_type`〜`metric` の 4 列が一致）。
   - 目標をすべて消すと `behind` が 0 で、全部の行が `no_target` か `not_checked`。
   - `benchmarks.csv`: fs に架空のメンバーを 4 人足して（`m-101`〜`m-104`、アポ 1〜4 件）動いている人を 5 人以上にし、既定の下限のまま、行が「progress に行のあるメンバー × 8 指標」で、`actual` が progress の値（無ければ 0）。`peer_count` が同じ部署の動いている人数。5 人以上の部署は中央の値・上位 4 分の 1 の値・差が DB から計算した値と一致し、5 人より少ない部署は空と注記。同じ部署の人の `peer_median` が同じ。
   - 下限を 100 に上げると全部空で、注記の人数が 100 になる。
   - 既定（`min_peers = 5`）では、サンプルの部署は人数が少ないので値が空で `note` が入る。
   - `benchmark.enabled = 0` で見出しだけ。
   - 設定の行を消すとエラーで `out_dir` に何も残らない。`benchmark.metrics` に知らない指標・`min_peers` が 0〜4 もエラー。
3. 見せ分け: fs に 4 人足して `export-views` に `pace` のディレクトリを渡すと、`members/` の下の **全部の** フォルダで `benchmarks.csv`・`pace_alerts.csv` の行が本人の行だけ（ほかの人の ID がファイルのどこにも出ない）。progress に行のある全員のフォルダに本人の 8 行がある。ユニットのフォルダには `as_of` にそのユニットに所属する人の行だけ。`all/benchmarks.csv` は元とバイト一致。
4. CLI: 成功で 0 と出力の形、引数の不足で 2、`as_of` が月の外で 1。
5. マイグレーションのあとに 4 つの設定の行がある。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない。
- 実装担当が手元の本物のデータの DB の写しで 12 月を書き出し、2 つのファイルができること・`export-views` で分かれることを確かめる（結果は報告の中だけに書く。件数・名前は PR に書かない）。

## やらないこと

- 予測（月末の着地の見込み）。
- 目標を入れること（§5 の項目 16。目標は後で入る）。
- 名前・ID を出す順位（「上位者」の名前）。比べる値は分位の数だけ。
- `views_export.rs`・`summary_export.rs`・既存の書き出しの形を変えること。
- README のタスクの表に行を足すこと（同時に進む RL30〜RL34 とぶつかるため。設計役が足す）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
