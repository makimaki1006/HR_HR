# RL25: 商談の数を相手の役職で分けて書き出す（役職不明を別に数える）・回の列の数え方を説明に足す

- ブランチ: `task/RL25-meeting-levels-and-notes`（`origin/main` から）
- 前提: RL20 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: `0019`
- 決まり: [`README.md`](README.md)
- 決定（2026-12-19 オーナー、どれも仮。モック版の振り返りで見直す）:
  - 商談実施で相手の役職が分からないものは「役職不明」として別に数える（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 21）。
  - リストの消化と配布の回の結果は、HubSpot の通話で補わない。Zoom の無い日・人の分は省いて仮に出す（同 §5 の項目 20）。
- オーナー確認済み（2026-12-19、仮）: 「決裁者」に決定者商談と決裁者商談の両方を入れる（接触の「決定者以上」と同じ分け方）。
- 設計役の案（オーナー未合意）: 列とファイルの形。説明の文。

## 目的

1. **商談の役職の内訳が無い**: 商談の数（`meetings_held`）は、商談属性（`shoudanzokusei`）によらず 1 つの数で出している。出来事（`ops_funnel_events.decision_level`）には区分（`person`・`decider`・`approver`、分からなければ NULL）が入っているが、書き出しには出ない。役職が分からない商談の数は点検（RL13）の `meeting_held_unknown_level` に全体の 1 つの数として出るだけ。オーナーの答えに合わせ、商談の数を「決裁者・決裁者以外・役職不明」に分けて、人・ユニット・部署ごとに書き出す。
2. **回の列の数え方の説明が無い**: `metrics.csv` は 9 指標の数え方を書くが、`batches.csv` の列（架電した取引・回の結果）の数え方は書いていない。消化は Zoom の通話だけで数え（RL02・RL02a・RL19）、HubSpot の通話では補わない（発信数だけを補う RL18 とは違う）。オーナーの答えはこの作りのままで、数え方の変更は無い。シートを見る人が分かるよう、`metrics.csv` に回の列の説明の行を足す。

## 今の作りの確かめ（変えない所）

- 区分は `derive.rs` の `decision_level_of` が商談属性から決める: `担当者商談` → `person`、`決定者商談` → `decider`、`決裁者商談` → `approver`、それ以外・無し → NULL。変えない。
- 接触の「決定者以上との接触」（`decision_maker_contacts`）は `decider`・`approver` を数える（`0014` の `ops_v_member_daily_metrics`）。商談の「決裁者」もこれに揃える。
- リストの消化（`consumption.rs`）の架電は、`ops_metric_definitions` の `calls` のその月の版の `source`（今は `zoom_phone`）の通話だけ。設定 `metrics.calls_fallback_source` は読まない。回の結果（`ops_v_batch_outcomes`）はステージの記録から作った出来事で、架電の記録を使わない。どちらも変えない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0019_meeting_levels.sql` | 新規。ビュー 1 本（下の 1） |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/summary_export.rs` | `meetings_level.csv` を足す（下の 2）。`metrics.csv` に行を足す（下の 3）。`FILE_NAMES` に 1 つ足す |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl25;` |
| `src/rikurozi_ops/tests_rl25.rs` | 新規 |
| `src/rikurozi_ops/tests_rl18.rs` | 下の「直してよい既存のテスト」の 1 か所だけ |
| `docs/rikurozi_ops/tasks/RL14-summary-export.md` | §4 に足した行、§6 として `meetings_level.csv` を書き足す（「（2026-12-19 RL25 で追加）」と添える） |

`export_summary` の引数と CLI は変えない。CLI の出力の行（`progress_rows=N batches=N cs_received=N`）も変えない。

### 直してよい既存のテスト

| ファイル:行（`origin/main` 時点） | テスト | 直す所 |
|---|---|---|
| `tests_rl18.rs:1127` 付近 | `書き出しに数え方と内訳が出る` | `metrics.csv` の行の数を「見出し + 9 指標 + 下の 3 の 9 行」に。名前の並びは、先頭 9 個はそのまま、後ろに下の 3 の 9 個 |

ほかの期待値は変えない（`files_start_with_bom` など、ファイルの名前を並べたテストは今の 5 つのままでよい）。

## やること

### 1. ビュー `ops_v_member_daily_meeting_levels`（`0019`）

業務日 × メンバー。列は `day, member_id, meetings_held, decision_maker, non_decision_maker, unknown_level`。商談が 1 件以上ある (業務日, メンバー) だけ。

- 数える出来事は、`0014` の `ops_v_member_daily_metrics` の `event_counts` で `metric = 'meetings_held'` に数えるものと **同じ条件**（`member_id` が NULL でない、`event_type = 'meeting_held'`、`ops_metric_definitions` の `meetings_held` のその月の版の `source`、集計に使う版の `source_event_key`、契約種別の除外。設定の読み方とエラーの出し方も同じ）。条件の SQL を写すときは、写した元（`0014` の行）をコメントに書く。
- `decision_maker` = `decision_level` が `decider` か `approver`、`non_decision_maker` = `person`、`unknown_level` = NULL。`meetings_held` = 3 つの和。

### 2. `meetings_level.csv`（`export-summary`、BOM 付き）

見出し `scope_type,scope_id,meetings_held,decision_maker,non_decision_maker,unknown_level`。

- 行: `month` の 1 日から `as_of` までの上のビューを合計したもの。`scope_type` は `member`・`unit`・`department`。決め方・並び・所属の無い人の扱いは `calls_source.csv`（RL18）と同じ（unit はその日の所属、department は unit の `department`、所属が無ければメンバーの `department`）。
- 1 行も無ければ見出しだけ。
- 途中で失敗したら書きかけを消す（`FILE_NAMES` に足す）。

### 3. `metrics.csv` に足す行

（2026-12-19 追記: 商談の 3 行の文は [RL29](RL29-meeting-level-input-note.md) で「商談属性の入力は 2026-10 から。それより前は不明が多い。」を足した。下の表は足したあとの文。§5 の項目 24）

（2026-12-19 追記: 配った回の 4 行（`batches.deals_total`・`batches.appointments`・`batches.meetings_held`・`batches.won`）の文は [RL30](RL30-batches-mismatch-note.md) で、表の範囲と今月の予実と合わない理由を足した。下の表は足したあとの文。§5 の項目 29）

9 指標の行のあとに、次の 9 行をこの順で足す（見出しは変えない）。`label`・`note` の文はコードの定数で持つ（文は設計役の案。直すときはこの仕様書と同じ文にする）。`source` は、その行の「元の指標」の `ops_metric_definitions` の `month` に有効な版の `source`（元の指標が「なし」の行は空）。`fallback_source` はどの行も空。

| metric | label | 元の指標 | note |
|---|---|---|---|
| `meetings_held.decision_maker` | 商談（決裁者） | `meetings_held` | 商談属性が「決定者商談」か「決裁者商談」の商談。接触の「決定者以上」と同じ分け方。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv |
| `meetings_held.non_decision_maker` | 商談（決裁者以外） | `meetings_held` | 商談属性が「担当者商談」の商談。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv |
| `meetings_held.unknown_level` | 商談（役職不明） | `meetings_held` | 商談属性が空か、上の 3 つのどれでもない商談。別に数える（2026-12-19 仮決定）。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv |
| `batches.deals_total` | 配った取引 | なし（`source` は空） | batches.csv の行は list_batch.export_from（既定 2026-09-01）から見る日までに配った回のうち、今月に数が動きうる回（配った日が今月 1 日の list_batch.outcome_days 日前以後か、締め日が無いか今月 1 日より後の回）。締め日を過ぎた回も入る（今月配った回だけではない）。この列は回で配った時点の取引の数で、後から増えた取引は入れない。batches.csv |
| `batches.deals_called` | 架電した取引 | `calls` | 配った取引のうち、配った日から、締め日の前日と見る日の早い方までに Zoom Phone の外向きの架電があった取引の数。HubSpot の通話では補わない。Zoom の通話の記録が無い日・人の架電は入らない（2026-12-19 仮決定）。batches.csv |
| `batches.deals_contact_only` | うちコンタクト経由だけ | `calls` | 架電した取引のうち、コンタクトを通してだけ結び付いた取引の数。batches.csv |
| `batches.appointments` | 回のアポ | `appointments` | 回の取引のうち、配った日から list_batch.outcome_days 日以内にアポのステージに入った取引の数（ステージの記録から数え、架電の記録は使わない）。同じ取引を後の回でも配ったときは、アポの日以前で最も新しい回に付く。progress.csv のアポの数（今月アポのステージに入った取引）とは合わない。理由は 3 つ: 配った日から数えるので前の月に入ったアポも入る・回で配っていない取引のアポは入らない・list_batch.export_from より前に配った回のアポは入らない。batches.csv |
| `batches.meetings_held` | 回の商談 | `meetings_held` | 同じく商談をした取引の数（付く回の決め方も同じ）。同じ理由で progress.csv の商談の数とは合わない。batches.csv |
| `batches.won` | 回の成約 | `won` | 同じく成約した取引の数（付く回の決め方も同じ）。同じ理由で progress.csv の成約の数とは合わない。batches.csv |

- 文に `,` を含めない（含めるなら `csv_field` を通す）。今の 9 行と同じく `csv_field` を通す。
- 9 指標の行は変えない。

## テスト（`tests_rl25.rs`）

架空のデータだけで書く。DB は RL18 のテストの `engaged_db` と同じ並び（private なので写す）か、`db::load_sample` の DB に出来事をテストの中で足す。`month` = `2027-01`、`as_of` = `2027-01-14`。

1. 同じメンバー・同じ日に、区分が `decider`・`approver`・`person`・NULL の商談の出来事（集計に使う版の `source_event_key`）を 1 件ずつ足すと、ビューのその行が `meetings_held = 4`・`decision_maker = 2`・`non_decision_maker = 1`・`unknown_level = 1`。
2. ビューの `meetings_held` が、どの (業務日, メンバー) でも `ops_v_member_daily_metrics` の `meetings_held` と同じ（テストの DB の全部の行で比べる）。契約種別が `CS-` で始まる取引の商談・別の版の出来事は、どちらにも入らない。
3. `meetings_level.csv`: 見出しが上のとおり。各行で `meetings_held = decision_maker + non_decision_maker + unknown_level`。`member` の行の `meetings_held` が、`progress.csv` の同じメンバーの `metric = 'meetings_held'` の `actual` と同じ（unit・department も同じ）。値は期待値として **値で** 書く。
4. `metrics.csv` が 19 行（見出し + 18）。後ろの 9 行の `metric` の並びが上の表のとおり。`batches.deals_called` の `source` が `zoom_phone`、`fallback_source` が空。設定 `metrics.calls_fallback_source` が既定の `hubspot` のままでも、`''` にしても、`batches.deals_called` の `fallback_source` は空のまま（`calls` の行の `fallback_source` は設定の値）。
5. `meetings_level.csv` の先頭が BOM。`out_dir` にファイルがあればエラーで何も足さない（RL14 のテストと同じ確かめ方）。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（上の「直してよい既存のテスト」以外の期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で 9〜12 月を書き出し、`meetings_level.csv` の役職不明の数の合計が、同じ期間の点検（`ops-check`）の `meeting_held_unknown_level` と食い違わないか（点検は担当の分からない商談も数えるので、点検の方が多いことはある）を確かめる（結果は報告の中だけに書く）。

## やらないこと

- 商談属性から区分を決める決まり（`derive.rs`）を変えない。
- `progress.csv` に指標を足さない（月の目標は商談の数 1 つのまま。役職の内訳は別のファイル）。
- 消化・回の結果を HubSpot の通話で補わない（2026-12-19 オーナー仮決定）。
- 接触の区分（`decision_maker_contacts`）を変えない。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
