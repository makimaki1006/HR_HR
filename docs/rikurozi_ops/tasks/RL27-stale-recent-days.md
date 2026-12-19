# RL27: 更新漏れの候補を直近の日数に絞る

- ブランチ: `task/RL27-stale-recent-days`（`origin/main` から）
- 前提: RL23 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0021`
- 決まり: [`README.md`](README.md)
- 決定: 更新漏れの候補（`export-stale`）は、商談予定日か入った日が直近 90 日のものに絞る。90 は設定の値にして、あとで変えられるようにする（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 23。2026-12-19 オーナー、仮）。どちらの日を見るか（下の「2. 候補の決まり」）と、設定の組み合わせの検査は設計役の案（オーナー未合意）

## 目的

本物のデータで `export-stale` を流すと、候補の多くが 1 年以上前の取引だった。ユニット長が声をかける一覧としては古すぎるので、直近の取引だけに絞る。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0021_stale_recent_days.sql` | 新規。設定の行 1 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/stale_export.rs` | 設定を読み、候補の決まりに条件を 1 つ足す |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl27;` |
| `src/rikurozi_ops/tests_rl27.rs` | 新規 |

`cli.rs` は触らない（引数も出力の形も変えない）。

## やること

### 1. 設定（`0021`）

```sql
INSERT OR IGNORE INTO ops_settings (key, value, note) VALUES
  ('stale.recent_days', '90',
   '[仮] 更新漏れの候補にする取引の古さの上限（日）。商談予定日（無ければアポのステージに入った日）が as_of の何日前までの取引を候補にするか（2026-12-19 オーナー、仮）');
```

先頭のコメントは `0017` と同じ書き方（仕様書・決定の場所・`INSERT OR IGNORE` で手元の値を上書きしないこと・行が無い・形が違うときは書き出しでエラー）。

### 2. 候補の決まり

RL23 の決まりはそのままにして、最後に 1 つ足す:

- `meeting_overdue`: `as_of` − 商談予定日 の日数（今の `days_overdue`）が `stale.recent_days` **以下** のものだけ。
- `meeting_date_missing`: `as_of` − 入った日 の日数（今の `days_overdue`）が `stale.recent_days` **以下** のものだけ。

どちらも「`days_overdue` ≦ `stale.recent_days`」で同じ形になる。商談予定日がある取引は、入った日が新しくても商談予定日が古ければ外す（商談予定日で判定する。RL23 で `meeting_overdue` を商談予定日だけで決めているのと揃える）。

- 外した取引は `stale_deals.csv` に出さず、`stale_summary.csv` の数にも入れない。
- 並びの順・列・`stale_summary.csv` の作り方・CLI の出力（`deals=N`）は変えない。

### 3. 設定の読み方

- `stale.recent_days` は、ほかの 2 つ（`stale.meeting_grace_days`・`stale.no_date_days`）と同じ関数で読む（0 以上の整数。行が無い・形が違えばエラーで何も書かない）。
- `stale.recent_days` が `stale.meeting_grace_days` 以下、または `stale.no_date_days` 以下ならエラーにして何も書かない（片方の種類の候補が必ず 0 件になる組み合わせを黙って通さないため）。エラーの文は「設定 stale.recent_days は stale.meeting_grace_days と stale.no_date_days より大きくしてください」。
- エラーは終了コード 1（RL18 の決まり）。

## テスト（`tests_rl27.rs`）

架空のデータだけで書く。DB の作り方は `tests_rl23.rs` と同じ（`db::open` → `db::migrate` → 取引と記録を足す）。`as_of` = `2027-04-30`。設定は既定（`grace` 2・`no_date` 14・`recent` 90）。

| 取引 | 入った日 | 商談予定日 | 結果 |
|---|---|---|---|
| A | 2027-04-01 | 2027-04-20 | 候補（`meeting_overdue`、10 日） |
| B | 2027-01-20 | 2027-01-30 | 候補（`meeting_overdue`、90 日。ちょうど 90 は入る） |
| C | 2027-01-20 | 2027-01-29 | 候補でない（91 日） |
| D | 2027-04-20 | 2027-01-10 | 候補でない（入った日は新しいが、商談予定日が 110 日前） |
| E | 2027-01-30 | 無い | 候補（`meeting_date_missing`、90 日。ちょうど 90 は入る） |
| F | 2027-01-29 | 無い | 候補でない（91 日） |
| G | 記録なし | 2027-04-10 | 候補（`meeting_overdue`、20 日、`stage_entered_date` は空） |

1. 上の 7 件で `stale_deals.csv` が B・G・A・E の 4 行（RL23 の並び: `kind` → `days_overdue` の大きい順 → `deal_id` の順）。`stale_summary.csv` の数も 4 件分。
2. 設定 `stale.recent_days` を `365` にすると C・D・F も候補になる（7 件）。
3. 設定を `2`（`grace` と同じ）にすると書き出しはエラーで、`out_dir` に何も残らない。`14`（`no_date` と同じ）もエラー。
4. 設定の行を消すとエラー（RL23 の設定と同じ文の形）。
5. マイグレーションのあとに `stale.recent_days` の行が `90` である。

既存の `tests_rl23.rs` の期待値は変えない（どの候補も `as_of` から 90 日以内なので変わらないはず。変わるならコードを疑う）。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で書き出し、候補が直近 90 日のものだけになったこと、外れた候補の数を確かめる（結果は報告の中だけに書く）。

## やらないこと

- 外した古い候補を別のファイルに書き出すこと（要るならオーナーに聞いてから別のタスク）。
- `stale.meeting_grace_days`・`stale.no_date_days` の値を変えること。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
