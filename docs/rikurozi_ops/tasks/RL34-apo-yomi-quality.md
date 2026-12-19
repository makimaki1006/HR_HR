# RL34: アポとヨミの質の内訳を書き出す

- ブランチ: `task/RL34-impl`（`origin/main` から）
- 前提: RL25 がマージ済み（済み。人・ユニット・部署の決め方を写す）
- 外部サービス: **触らない**
- マイグレーション番号: `0023`
- 決まり: [`README.md`](README.md)
- 依頼（2026-12-19 オーナーの方針）: 手書きメモの「アポは取れるけど質は？ ヨミはあるけど質は？」「ヨミの中身」「決裁者以上か・合意しているか」を、荒くてよいのでシートに出す。データの抜けがあっても流れを最後まで通すのが先で、数の精度は後で詰める。
- 設計役の案（オーナー未合意）: ファイルと列の形、不明の数え方、注記の文、取引の項目の **今の値** で数えること、別のサブコマンドにすること、ヨミを **その月にヨミのステージに入った数**（月末に残っている数ではない）で出すこと（オーナーのメモの「ヨミの中身」がどちらの意味かは未確認）。

## 目的

1. **ヨミの中身が無い**: ヨミの数（`yomi`）は 1 つの数で出している。出来事（`ops_funnel_events`）には決まりの表（`ops_stage_event_map`、版 1）の区分（`detail` = A・B・C・D、`decision_level`）が入っているが、書き出しには出ない。区分ごとに分けて、人・ユニット・部署ごとに書き出す。
2. **アポの質が無い**: HubSpot の取引には「アポのランク」（`talk_apo_rank`、HR_HR のトークの振り返りが書く。`headless-crm-design.md` §22）と「アポ判定 区分」（`apo_ai_grade`、アポの自動判定が書く。同 §23）がある。どちらも取り込みの許可リストに無く、DB に入らない。許可リストに足し、人ごとにランク別・区分別のアポの数を書き出す。
3. **受け渡しに項目が無いとき**: 受け渡しの側（HubSpot をファイルにする別のセッション）がこの 2 つの項目を出すまでは、DB に値が無い。そのときも行を落とさず、全部を「不明」で数え、注記で分かるようにする。

## 今の作りの確かめ（変えない所）

- ヨミの区分は決まりの表の版 1（`0004`）: 商談パイプライン `21724969` のステージ `52035888` → D（`person`）、`52035889` → C（`decider`）、`52035890` → B（`approver`）、`52035891` → A（`approver`）。どれも `agreed = 1`、`once_per = 'deal_detail'`（同じ取引が D → C と進むと両方 1 件ずつ）。変えない。
- アポは決まりの表の版 1 のアポのステージに入った日ごとに 1 件（§5 の項目 9）。変えない。
- 予実のヨミ・アポの数（`0014` の `ops_v_member_daily_metrics`）の数え方は変えない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0023_quality_breakdown.sql` | 新規。ビュー 2 本（下の 1・2） |
| `src/rikurozi_ops/quality_export.rs` | 新規。`export_quality`（下の 3） |
| `src/rikurozi_ops/cli.rs` | サブコマンド `export-quality` の分岐・関数・`USAGE` の 1 行を足す |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/mod.rs` | `pub mod quality_export;` と `#[cfg(test)] mod tests_rl34;` |
| `src/rikurozi_ops/hubspot_export.rs` | `DEAL_OUT_PROPERTIES` に 2 つ足す（下の 4） |
| `src/rikurozi_ops/ingest.rs` | `DEAL_PROPERTIES` に 2 つ足す（下の 4） |
| `src/rikurozi_ops/tests_rl34.rs` | 新規 |
| `docs/rikurozi_ops/data-request.md` | 3.1 の「取引で読む項目」に 2 つ足す |

`summary_export.rs`・`views_export.rs` は触らない（並行の RL30〜RL32 と衝突させないため）。新しいファイルは列 `scope_type`/`scope_id` を持つので、`export-views`（RL21）がそのまま見る人ごとに分ける。

## やること

### 1. ビュー `ops_v_member_daily_yomi_levels`（`0023`）

業務日 × メンバー。列は `day, member_id, yomi, yomi_a, yomi_b, yomi_c, yomi_d, yomi_unknown, decision_maker`。ヨミが 1 件以上ある (業務日, メンバー) だけ。

- 数える出来事は、`0014` の `event_counts` で `metric = 'yomi'` に数えるものと **同じ条件**（RL25 の `0019` と同じ写し方。設定の検査 `settings_guard` も同じ）。
- `yomi_a`〜`yomi_d` は `detail` が A〜D、`yomi_unknown` はそれ以外・空。`decision_maker` は `decision_level` が `decider` か `approver`（決定者以上。商談・接触と同じ分け方）。
- `yomi` = `yomi_a + yomi_b + yomi_c + yomi_d + yomi_unknown`。

### 2. ビュー `ops_v_member_daily_appointment_quality`（`0023`）

業務日 × メンバー。列は `day, member_id, appointments, rank_s, rank_a, rank_b, rank_c, rank_no_call, rank_unavailable, rank_unknown, ai_attend, ai_normal, ai_warning, ai_no_transcript, ai_judge_failed, ai_unknown`。アポが 1 件以上ある (業務日, メンバー) だけ。

- 数える出来事は、`0014` の `event_counts` で `metric = 'appointments'` に数えるものと同じ条件。
- `rank_*` は取引の項目 `talk_apo_rank` の **今の値**（`ops_deal_properties`）。値は HubSpot の選択肢の内部の値（`S`・`A`・`B`・`C`・`no_call` = 電話なし・`unavailable` = 取れない。`scripts/ensure_talk_review_properties.py`）。項目の行が無い・空・ほかの値は `rank_unknown`。
- `ai_*` は取引の項目 `apo_ai_grade` の今の値（`attend` = 同席推奨・`normal` = 通常・`warning` = 警告・`no_transcript` = 文字起こしなし・`judge_failed` = 判定失敗。`scripts/ensure_apo_ai_properties.py`）。行が無い・空・ほかの値は `ai_unknown`。
- `appointments` = `rank_*` の和 = `ai_*` の和。
- 今の値で数える理由（設計役の案）: ランクは HubSpot が取引ごとに最新のアポの分だけ持つ（`headless-crm-design.md` §22）。同じ取引に 2 回目のアポがあると、前のアポにも今のランクが付く。荒い数として受け入れ、注記に書く。正しく分けるには `talk_apo_rank_entered_at` を足してアポの日と比べる（やらないこと）。

### 3. `export-quality`（`quality_export.rs`、BOM 付き）

```sh
cargo run -q --release --bin rikurozi_ops -- export-quality --month <YYYY-MM> --as-of <日> --out-dir <作業>/<日>/export/quality --db <DB>
```

- 引数と検査は `export-calls-check` と同じ形（`month` の中に `as_of`、出力先は無いか空、DB は読み取り専用）。終了コードは README の決まり（引数の段階は 2、ほかは 1）。
- 出力は `yomi_rows=N appointment_rows=N rank_column=yes|no ai_column=yes|no`（`*_column` は DB に項目の行が 1 つでもあるか = 受け渡しに項目があったか）。
- `yomi_level.csv`: 見出し `scope_type,scope_id,yomi,yomi_a,yomi_b,yomi_c,yomi_d,yomi_unknown,decision_maker,note`。
- `appointments_quality.csv`: 見出し `scope_type,scope_id,appointments,rank_s,rank_a,rank_b,rank_c,rank_no_call,rank_unavailable,rank_unknown,ai_attend,ai_normal,ai_warning,ai_no_transcript,ai_judge_failed,ai_unknown,note`。
- 行: `month` の 1 日から `as_of` までのビューの合計。`scope_type` は `member`・`unit`・`department`。決め方・並び・所属の無い人の扱いは `meetings_level.csv`（RL25）と同じ。1 行も無ければ見出しだけ。
- `note`（どの行も同じ文。メンバーのフォルダにも説明が届くよう、各行に入れる）:
  - ヨミ: 「その月にヨミのステージに入った数（今ヨミにいる数ではない）。同じ取引が D から C へ進むと両方に数える。区分は決まりの表の版 1: A と B は決裁者・C は決定者・D は担当者との合意。decision_maker は決定者以上（A・B・C）」
  - アポ: ランクと自動判定のそれぞれについて、項目があれば「…は取引の今の値…。空の取引と、まだ受け渡しで項目を読んでいない取引は rank_unknown（ai_unknown）」（受け渡しは差分で出すので、項目を足してしばらくは、項目の行が無い古い取引が残る）、無ければ「アポのランク（talk_apo_rank）が受け渡しに無いため全部 rank_unknown」「アポの自動判定の区分（apo_ai_grade）が受け渡しに無いため全部 ai_unknown」。2 つを「。」でつなぐ。
- 途中で失敗したら書きかけのファイルを消す。

毎日の流し方（README）では、`export-calls-check` のあとに上の 1 行を足す（`export/` の直下の別の空のディレクトリ）。`export-views` はそのまま新しい 2 つを人・ユニット・管理のフォルダに分ける。シートのタブは `yomi_level`・`appointments_quality`（README・`sheet-howto.md` への追記は設計役が行う）。

### 4. 取り込みの許可リスト

`hubspot_export.rs` の `DEAL_OUT_PROPERTIES` と `ingest.rs` の `DEAL_PROPERTIES` の末尾に `"talk_apo_rank"`・`"apo_ai_grade"` を足す（配列の長さを 11 にする）。値は文字列のまま持つ。履歴（`propertiesWithHistory`）は読まない。

**受け渡しの側に足してもらう項目**（HubSpot の取引の内部名。`data-request.md` 3.1 の「取引で読む項目」）: `talk_apo_rank`・`apo_ai_grade`。

## テスト（`tests_rl34.rs`）

架空のデータだけ。DB は RL25 のテストの `engaged_db` と同じ並び。書き出しは `month` = `2027-02`、`as_of` = `2027-02-10`（`engaged_db` の 2 月の出来事は、取引 `r4-d-3` がアポへ入り直した 1 件だけ。`m-003`・`u-fs-2`、項目なし）。

1. `m-001`・2027-02-03 に区分 A・B・C・D・空のヨミを 1 件ずつ足すと、ビューの行が `(5, 1, 1, 1, 1, 1, 3)`。
2. どの (業務日, メンバー) でも、ビューの `yomi`・`appointments` が `ops_v_member_daily_metrics` と同じ。契約種別が `CS-` の取引・別の版（`derive:v2:`）の出来事はどちらにも入らない。
3. `m-002`・2027-02-04 に取引 1〜5 のアポ（ランク S・C・no_call・空・行なし、区分 attend・warning・候補に無い値・行なし・行なし）→ `appointments 5`、`rank_s 1・rank_c 1・rank_no_call 1・rank_unknown 2`、`ai_attend 1・ai_warning 1・ai_unknown 3`。
4. 書き出しの 2 ファイルの中身を値で比べる（人・ユニット・部署。期間の外 2027-01-31・2027-02-11 の出来事は入らない）。
5. 項目が DB に 1 つも無いとき: CLI の出力が `rank_column=no ai_column=no`、アポは全部 `rank_unknown`・`ai_unknown`、注記が「受け渡しに無い」の文。ヨミの無い月は見出しだけ。
6. 先頭が BOM。出力先が空でなければエラーで何も足さない。`as_of` が月の外ならエラー。引数が足りない CLI は 2。
7. 受け渡しの取引に 2 つの項目があれば、`hubspot-export` → `ingest` を通って `ops_deal_properties` に入る（空文字は NULL）。
8. 注記の文に `,` が入っていない。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない。
- 本物のデータの DB の写し（リポジトリの外）に `init-db` を当て、12 月を `export-quality` で書き出して 2 つのファイルが出ること、`export-views` で人・ユニット・管理のフォルダに分かれることを確かめる（結果は報告の中だけに、形だけ書く）。

## やらないこと

- `talk_apo_rank_entered_at` を読んで、ランクをアポの日に合わせること（同じ取引の 2 回目のアポで前のアポのランクが変わる問題）。
- 「今ヨミにいる取引の数」（月末の在庫）を出すこと。今は月の中でヨミに入った数だけ。
- ヨミ・アポの取引の一覧を出すこと（取引名を出さない決まり。§5 の項目 5）。
- `progress.csv`・`metrics.csv`・`views_export.rs` を変えること。
- HubSpot・Zoom を読むこと（受け渡しの側に項目を足してもらう）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
