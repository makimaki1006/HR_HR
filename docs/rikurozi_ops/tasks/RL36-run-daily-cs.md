# RL36: 毎日の取り込み（`run-daily`）に CS の分類と MTG の取り込みを入れる

- ブランチ: `task/RL36-impl`（`origin/main` から）
- 前提: RL05・RL06・RL24 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: なし（表・設定は足さない）
- 決まり: [`README.md`](README.md)
- 決定（2026-12-20 オーナー。[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 33）: CS の分類（`cs-classify`）と MTG の取り込み（`cs-meetings-sync`）を、毎日の取り込み（`run-daily`）に入れる。
- 設計役の案（オーナー未合意）: 入れる順・片方が失敗したときに全体を止めること・台帳に何も足さないこと。どれも下に書いた。

## 目的

RL24 の `run-daily` は CS の案件を作る（`cs-sync` と同じ）ところまでしか流さず、CS の分類と MTG は人が `cs-classify` と `cs-meetings-sync` を手で流していた（RL33 の質問 1、6 回目の通しでも手で流した）。流し忘れると、`export-cs` の分類と MTG の列が空のまま、気づかずにシートに貼られる。毎日の取り込みで必ず流れるようにする。

- 新しい決まりは作らない。分類は RL05 の `cs::classify_auto`、MTG は RL06 の `cs_meetings::sync_meetings` を、CLI の `cs-classify`・`cs-meetings-sync` と同じ形で呼ぶだけ。
- 手で流すコマンド（`cs-classify`・`cs-meetings-sync`）はそのまま残す（人が分類を直すとき・`run-daily` を通さない DB で使う）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/daily.rs` | 段を 2 つ足す（`cs_classify`・`cs_meetings`）。`DailySummary` に 2 つの欄を足す |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl36;` |
| `src/rikurozi_ops/tests_rl36.rs` | 新規 |
| `docs/rikurozi_ops/tasks/README.md` | タスクの表に 1 行、毎日の流し方の説明を直す |
| `docs/rikurozi_ops/sheet-howto.md` | 説明タブの CS の節と、書き出しの手順の CS の文を直す |

`cli.rs` は触らない（`run-daily` の引数・出力の形は同じ。ログの行が 2 つ増えるだけ）。

## やること

### 1. 順（設計役の案）

```
… → 配布の回（batches）→ CS の案件（cs）→ CS の分類（cs_classify）→ CS の MTG（cs_meetings）→ 点検（check）→ 台帳に書く（record）
```

- CS の案件（`cs`）のあと: 分類も MTG も CS の案件の行を前提にする（案件の無い取引には付けない）。今日新しくできた案件にも、その日のうちに分類と MTG が付く。
- 取り込み（`ingest`）のあと: 分類は取引のプロパティ（`contract_type`・`number_of_sales`）、MTG は取引のステージの記録（`ops_deal_stage_history`）を読む。その日の受け渡しの分まで入った状態で流す。
- 分類 → MTG の順: 2 つは互いの結果を読まない。分類を先にしたのは、CLI と README の今までの手順（`cs-classify` → `cs-meetings-sync`）と同じにするため。
- 点検（`check`）の前: 点検は CS の表を見ないので、どちらでもよい。台帳に書く（`record`）より前に置くことが大事で、点検の前に置いて「台帳は最後の段でだけ書く」を保つ。
- 書き出し（`export-cs` など）は `run-daily` の外のまま（RL24 と同じ。`run-daily` のあとに人が流す）。

### 2. 失敗したとき（設計役の案: 全体を止める）

- どちらかが失敗したら、ほかの段と同じく `step=cs_classify failed: <理由>` / `step=cs_meetings failed: <理由>` を返して止める（終了コード 1）。そのあとの段（MTG・点検・台帳）は流さない。
- 台帳には書かないので、同じコマンドを流し直すと変換からやり直す。どの段も冪等（下の 3）なので、流し直しても行が重ならない。
- 止める理由: 続けると台帳にその日の受け渡しが「取り込み済み」と残り、次に同じ受け渡しを流しても全部飛ばすので、分類と MTG が次の受け渡しまで入らない（気づかれにくい）。止めれば、点検より前に失敗が見える。
- 止めることの欠点: CS の設定（`cs_pattern.rule_version` など）が壊れていると、FS の取り込みの台帳も書かれない。そのときは設定を直して流し直す（取り込みと出来事は冪等なので害は無い）。
- 分類と MTG はそれぞれ 1 つのトランザクション（RL05・RL06 のまま）。分類が失敗したら分類は 1 行も残らない。MTG が失敗したら MTG は残らず、その前に書いた分類は残る（流し直すと、同じ値は書かないので重ならない）。
- エラーに入力の中身（名前・番号・本文）は出さない（RL05・RL06 のエラーのまま）。

### 3. 重ねて流したとき（冪等）

- 分類: その案件・軸の今の分類と同じ値なら書かない。人の分類（`manual`）は上書きしない（RL05）。2 回目に書くのは、取引のプロパティが変わって値が変わった軸だけ。
- MTG: 記録のキー（`stage:{取引}:{ステージ}:{入った時刻}`）が使われていれば何もしない（RL06）。2 回目に作るのは、新しく入ったステージの記録の分だけ。
- 同じ受け渡しを 2 回流すと、2 回目は台帳で全部飛ばし、分類と MTG も流さない（RL24 のまま）。同じ期間を出し直した受け渡し（`fetched_at` が違う）なら取り込みから流れるが、中身が同じなら分類も MTG も 0 件。
- 分類の時刻（`decided_at`）は `run-daily` の `now`。同じ案件・軸・時刻の行が既にあると RL05 の決まりで止まるが、`now` は流すたびに変わるので、`run-daily` の中で起きることは無い。

### 4. 台帳への記録（設計役の案: 何も足さない）

- 台帳（`ops_handoff_imports`）は受け渡しの期間を残す表で、段の結果は持たない（RL24）。分類と MTG の件数も足さない（マイグレーションなし）。
- 件数は `run-daily` のログ（標準出力）に 1 行ずつ出す: `step=cs_classify written=<書いた行の数>`、`step=cs_meetings created=<作った数> filled=<入れた数>`（CLI の `cs-classify`・`cs-meetings-sync` の出力と同じ数）。
- `DailySummary` に `classified`（`Option<usize>`）と `meetings`（`Option<SyncMeetingsSummary>`）を足す。全部飛ばした回は `None`。

## テスト（`tests_rl36.rs`）

架空のデータだけ。DB は RL09 のテストと同じ準備（`load_sample` → `rl04`・`rl05` → `derive_funnel_events(1)` → `sync_engagements` → `rl06`）で、分類と MTG がまだ無い状態にする。受け渡しは RL24 のテストと同じ写し（`fixtures/hubspot_export/`・`fixtures/zoom_export/`）。

1. `run-daily` で分類と MTG が入り、同じ準備の DB で `classify_auto` と `sync_meetings` を手で流した結果と同じ（分類は取引・軸・値・方法・決めた人、MTG は取引・種類・回・実施の時刻と日・出どころ・記録のキー）。分類の時刻は `now`。ログの行の順は `cs` → `cs_classify` → `cs_meetings` → `check` → `record`。
2. 同じ期間を出し直した受け渡し（`fetched_at` だけ違う）で 2 回目を流すと、`written=0`・`created=0 filled=0`、分類と MTG の行は全部の列で変わらない。台帳は 4 行。
3. 同じ受け渡しをもう一度流すと全部飛ばし、分類と MTG の段も流さない（`None`、ログの行も無い）。
4. 人が直した分類は、2 回目の `run-daily` で上書きされない（今の分類が人の値のまま）。
5. 分類の設定が壊れていると `step=cs_classify failed` で止まり、台帳・分類・MTG に 1 行も書かない。設定を直して流し直すと最後まで流れる。
6. MTG を足せない（DB のトリガーで止める）と `step=cs_meetings failed` で止まり、台帳と MTG に 1 行も書かない。分類は残る。直して流し直すと、分類は重ならず（`written=0`）、MTG が入る。
7. CLI の `run-daily` の出力に `step=cs_classify written=` と `step=cs_meetings created=` の行があり、`done` で終わる。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が全部通る（RL24 のテストも変えずに通る）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` に警告が無い。
- 本物のデータの DB の写しで `run-daily` を 2 回流し、1 回目に分類と MTG が入り（手で流したときと同じ数）、2 回目は分類と MTG の数が変わらないこと。足した 2 段の時間が全体のどのくらいかを見る（件数・時間は報告の中だけに書く）。

## 本物のデータで見たこと（形だけ。2026-12-20、6 回目の通しの DB の写し）

- 6 回目の通しの DB の写しを、手で `cs-classify`・`cs-meetings-sync` を流す前の状態（分類と MTG を消し、台帳も消した）に戻し、同じ受け渡しで `run-daily` を 2 回流した（2 回目の前にも台帳だけ消し、取り込みから流れるようにした）。
- 1 回目: 両方の段が流れ、分類と MTG の数は、6 回目の通しで手で流したときと同じになった。分類の時刻はすべて `run-daily` の `now`。
- 2 回目: `step=cs_classify written=0`・`step=cs_meetings created=0 filled=0`。分類と MTG の数は 1 回目と同じ。
- 時間: 足した 2 段は、どちらも全体のごく一部（ログの時刻の刻みでほとんど差が出ない程度）。全体の時間は、ほぼ全部が取り込み（`ingest`）。
- 契約種別（`contract_type`）は今までどおり付かない（RL33 の質問 2。分類の決まりは変えていない）。

## やらないこと

- 書き出し（`export-cs` など）を `run-daily` に入れること。
- 分類の決まり・MTG の決まり・契約種別の表記の違い（RL33 の質問 2）を直すこと。
- 台帳の表に列を足すこと。
- 割り振りの候補（`cs-suggest`）を毎日流すこと（人が見て決めるもので、今回の決定に入っていない）。
