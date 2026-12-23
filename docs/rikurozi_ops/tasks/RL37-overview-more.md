# RL37: まとめ（`overview.csv`）に遅れの印・質・CS の数を足す

- ブランチ: `task/RL37-impl`（`origin/main` から。RL32〜35 がマージ済み）
- 前提: RL32（`views_overview.rs`）・RL33（`cs_engagements.csv`・`cs_steps.csv`）・RL34（`yomi_level.csv`・`appointments_quality.csv`）・RL35（`pace_alerts.csv`・`benchmarks.csv`）
- 外部サービス: **触らない**
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)
- 決定（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5）: 項目 30（各シートの先頭の「まとめ」タブ。主な数だけ）・項目 32（12 月分も仮の目標を入れて遅れの印を確かめる）・項目 34（メンバーに部署の中央の値・上位 4 分の 1 を見せる）・項目 35（アポの質はランクで見る。自動判定の区分は外す）。
- 設計役の案（オーナー未合意）: 足す数の選び方（下の表）、`label`・`note` の文、節の並び（RL32 の節の後ろ）、比べる値をメンバーのまとめにだけ出すこと、割り振り待ちの案件を管理のまとめにだけ出すこと、`not_checked` と自動判定の区分（`ai_*`）を出さないこと。

## 目的

RL32 のまとめは RL32 の時点の書き出し（`progress.csv` など）だけを読む。RL33〜35 で増えた 6 つのファイルを読まないので、仮の目標を入れても遅れの印の数がまとめに出ず、ヨミ・アポのランク・CS の流れの数もシートを開いて最初に見る 1 枚に無い。まとめに、そのフォルダにあるこれらのファイルから主な数だけを足す。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/views_overview.rs` | 節を 6 つ足す（読むファイル・定数・関数）。RL32 の節の作り方は変えない |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl37;` の 2 行 |
| `src/rikurozi_ops/tests_rl37.rs` | 新規 |
| `docs/rikurozi_ops/sheet-howto.md` | §2 の `overview` の説明に足した数を 1 文足す |

`views_export.rs`・`cli.rs`・各書き出し（`pace_export.rs` など）は触らない。

## RL32 の決まり（そのまま守る）

- そのフォルダに置かれたファイルだけから作る（別のフォルダのファイルを読まない）。管理向けだけにしたファイル（設定 `views.manage_only_files`）はユニット・メンバーのフォルダに無いので、その節はユニット・メンバーのまとめに出ない。
- 節の元のファイルがそのフォルダに無ければ、その節の行は出さない。
- `label`・`note` は固定の文（コードの定数。`,` を含めない）。自分の範囲の行が無い・値が空でも、同じ `label`・`note` の行を `value` を空にして出す。
- `scope_type`/`scope_id` で分けるファイルは、`all/` では部署の集まりごとに 1 組、ユニット・メンバーでは自分の ID の 1 組。`member_id` で分けるファイルはフォルダの全部の行を数え、範囲は `all`・空 / `unit`・`<u>` / `member`・`<m>`。
- 名前は出さない。

## やること

### 1. 部署の集まり（`all/`）

RL32 の読む順（`progress.csv` → `calls_source.csv` → `meetings_level.csv` → `calls_check.csv` → `stale_summary.csv`）の **後ろ** に `pace_alerts.csv` → `yomi_level.csv` → `appointments_quality.csv` を足す。RL32 の部署の順は変わらず、新しいファイルにだけある部署は後ろに足される（RL32 の節にもその部署の組が空で出る）。

### 2. 足す行（RL32 の `cs` の節の後ろに、この順）

RL32 の節の行の位置を変えないため、足す節はすべて後ろに置く（設計役の案）。

| `section` | `item` | `label` | 元 | `value` | `note` |
|---|---|---|---|---|---|
| `pace` | `behind` | 遅れている指標 | `pace_alerts.csv` の自分の範囲の行 | `status = behind` の行の数 | 営業日の進みに対して実績が pace_target を下回った指標の数（判定するのは設定 pace.alert_metrics の指標） |
| `pace` | `on_pace` | 進みどおりの指標 | 同 | `status = on_pace` の行の数 | |
| `pace` | `no_target` | 目標が無く判定しない指標 | 同 | `status = no_target` の行の数 | 月の目標が空の指標の数（目標が入れば判定する） |
| `benchmarks` | `<metric>_peer_median`（予実の 6 指標） | `<発信など>（部署の中央の値）` | `benchmarks.csv` の本人のその `metric` の行（**メンバーのまとめだけ**） | `peer_median` | 同じ部署の人の中央の値（名前なし）。比べる相手が少ないときと設定 benchmark.enabled が 0 のときは空 |
| `benchmarks` | `<metric>_peer_top_quartile` | `<発信など>（部署の上位 4 分の 1）` | 同 | `peer_top_quartile` | 同じ部署の人の上位 4 分の 1 の値（名前なし） |
| `yomi_level` | `yomi`・`yomi_a`・`yomi_b`・`yomi_c`・`yomi_d`・`yomi_unknown` | ヨミ（合計）・ヨミ A・ヨミ B・ヨミ C・ヨミ D・ヨミ（区分不明） | `yomi_level.csv` の自分の範囲の行 | その列 | `yomi` だけ: その月にヨミのステージに入った数（今ヨミにいる数ではない） |
| `appointments_quality` | `appointments`・`rank_s`・`rank_a`・`rank_b`・`rank_c`・`rank_no_call`・`rank_unavailable`・`rank_unknown` | アポ（ランクの内訳の合計）・ランク S・ランク A・ランク B・ランク C・ランク 電話なし・ランク 取れない・ランク 不明 | `appointments_quality.csv` の自分の範囲の行 | その列 | `appointments`: ランクは取引の今の値（同じ取引の前のアポにも今のランクが付く）。`rank_unknown`: ランクが空の取引・まだ受け渡しで項目を読んでいない取引（受け渡しに項目が無いときは全部） |
| `cs_engagements` | `engagements` | CS の案件 | `cs_engagements.csv`（フォルダの全部の行） | 行の数 | 受注日が直近の案件（設定 cs_export.recent_days。既定 180 日） |
| `cs_engagements` | `unassigned` | 割り振り待ちの案件 | 同（**`all/` のまとめだけ**） | `assignment_state` が `unassigned` の行の数（RL37b） | 担当のいない案件（unassigned。cs-suggest が割り振りの候補を出す対象と同じ）。HubSpot に担当はいるが対応表に無い案件（unmapped）は入れない。管理のまとめにだけ出す |
| `cs_engagements` | `with_overdue_steps` | 期限切れの段がある案件 | 同 | `steps_overdue` が 1 以上の行の数 | |
| `cs_steps` | `open_steps` | まだ済んでいない段 | `cs_steps.csv`（フォルダの全部の行） | 行の数 | |
| `cs_steps` | `overdue_steps` | 期限切れの段 | 同 | `overdue` の合計 | 1 月は段の済みを付けないので期限の来た段は全部期限切れに数える（§5 の項目 31） |

- `pace`: 自分の範囲の行が無ければ 3 行とも空。行があれば数える（0 も出す）。`not_checked`（判定しない指標）は出さない（3 つの数の和が指標の数より少ないことがある）。`status` が上の 4 つ以外ならエラー（「pace_alerts.csv の status に知らない値があります」）。同じ範囲と指標の行が 2 つあればエラー（RL32 の `progress.csv` と同じ）。
- `benchmarks`: メンバーのまとめにだけ出す。`benchmarks.csv` は人ごとの比べる値で、ユニットの行・部署の行を持たない（RL35）。ユニット・管理のまとめに配下の人の値を並べると人ごとの表になり「主な数だけ」から外れるため（設計役の案）。指標は予実の 6 指標（RL32 の `progress` と同じ並び・同じ文）。本人の行が無い・値が空（比べる相手が少ない・`benchmark.enabled = 0` で見出しだけ）なら `value` は空で、12 行は必ず出す。
- `yomi_level`・`appointments_quality`: RL32 の `meetings_level` と同じ作り（自分の範囲の 1 行。同じ範囲の行が 2 つあればエラー）。`decision_maker`（決定者以上のヨミ）と自動判定の区分（`ai_*`）は出さない（前者はヨミ A〜C の和、後者は §5 の項目 35 でこの計画から外したため。`appointments_quality` のタブには残る）。
- CS の 2 節を出すフォルダ（RL37b。設計役の案、オーナー未合意）: `all/` はファイルがあればいつも出す。ユニット・メンバーは、そのフォルダの `cs_engagements.csv` か `cs_steps.csv` に行が 1 つ以上あるとき（CS の案件を担当している人・その人のユニット）だけ 2 節とも出す。`export-views` は行の無い人・ユニットのフォルダにも見出しだけのファイルを置くので、RL37 のままでは FS の人・ユニットのまとめに CS の 0 の行が必ず並んだ。行が 1 つも無いフォルダのファイルは「CS の案件を担当していない」とみなし、RL32 の「元のファイルがそのフォルダに無ければ、その節の行は出さない」と同じ扱いにする。案件があって段が無い CS の人には段の節を 0 で出す（担当がある間は日によって形を変えない）。担当の案件が受注日の範囲（設定 `cs_export.recent_days`）から全部外れると、その人のまとめから CS の節が消える。CS の人のまとめに FS の節（`progress` など）が空で並ぶのは RL32 のまま（この直しの外）。
- 割り振り待ち（RL37b で直した）: `cs-suggest`（RL05）が割り振りの候補を出すのは `unassigned` の案件だけで、`unmapped`（HubSpot に担当はいるが組織の対応表に無い）は担当がいるので候補を出さない。`cs-status` も 2 つを分けて出し、`cs_steps`（RL09）も `unmapped` を担当が決まっている案件として扱う。まとめもこれに合わせ、`unassigned` だけを数える（RL37 では `unmapped` も数えていた）。`unmapped` の数は `cs` のタブ（`cs.csv` の `unmapped`）で見る。
- `cs_engagements`: 割り振り待ちの案件は担当がいないので `all/` にだけ置かれる（RL33）。ユニット・メンバーのまとめではいつも 0 になり見る人に意味が無いので、行を出さない。`assignment_state` が `assigned`・`unmapped`・`unassigned` 以外ならエラー。`steps_overdue` は空を 0 とし、整数として読めなければエラー（RL32 の合計と同じ文）。
- `cs_steps`: `overdue` は 0/1。空を 0 とし、整数として読めなければエラー。
- 列が足りなければエラー（「<ファイル> に <列> の列がありません」）。どのエラーでも何も書かない（RL32 と同じ）。
- CS の人のフォルダは、FS の書き出しの行が無くても CS の行でできる（RL33）。そのまとめの `progress` などは空の組になる（RL32 のまま）。

## テスト（`tests_rl37.rs`）

架空のデータだけで書く。DB は `db::open` → `db::migrate` → `db::load_sample`、`as_of` = `2027-01-14`（所属: `u-fs-1` = `m-001`・`m-002`、`u-fs-2` = `m-003`・`m-005`、`u-cs-1` = `m-006`・`m-007`）。入力の CSV はテストの中で書く（見出しは各書き出しのまま）。

基本の入力:

- `summary/progress.csv`: `department,fs,calls,…,100,300,135,9,20`・`unit,u-fs-1,calls,…,70,,,9,20`・`member,m-002,calls,…,40,,,9,20`。
- `pace/pace_alerts.csv`: 部署 `fs` に `behind`・`on_pace`・`no_target`・`not_checked` を 1 行ずつ、`u-fs-1` に `behind` 2 行、`m-002` に `on_pace`・`no_target` を 1 行ずつ。
- `pace/benchmarks.csv`: `m-001` の `calls`（比べる相手が少なく値が空）、`m-002` の `calls`（`20.0`・`35.5`）と `appointments`（`1.5`・`2.0`）。
- `quality/yomi_level.csv`: `fs` = `7,2,1,3,1,0`、`u-fs-1` = `4,1,1,1,1,0`、`m-002` = `2,1,0,1,0,0`（合計・A〜D・不明）。
- `quality/appointments_quality.csv`: `fs` = `4,1,1,0,0,0,0,2`、`m-002` = `2,1,0,0,0,0,0,1`（合計・ランク 7 つ）。
- `cs/cs_engagements.csv`: `e-1`（`m-006`・`assigned`・期限切れ 2）・`e-2`（`m-006`・`assigned`・0）・`e-3`（担当なし・`unassigned`・1）・`e-4`（担当なし・`unmapped`・空）。
- `cs/cs_steps.csv`: `e-1` の 3 行（期限切れ 1・1・0）と `e-3` の 1 行（1）。

1. `all/overview.csv` が全部の行で期待どおり: RL32 の `progress` の組のあとに、`pace` が `1`・`1`・`1`（`not_checked` は数えない）、`yomi_level`・`appointments_quality` が部署 `fs` の値、`cs_engagements` が `4`・`1`・`2`（割り振り待ちは `unassigned` の `e-3` だけ。RL37b）、`cs_steps` が `4`・`3`（範囲 `all`・空）。`benchmarks` の節が無い。
2. `units/u-fs-1/`: `pace` が `2`・`0`・`0`、ヨミが `u-fs-1` の値、アポのランクは行が無いので 8 行とも空。`benchmarks` が無い。CS の節が無い（RL37b）。`units/u-fs-2/`（行が 1 つも無い）も同じ `label` の行が空で出る。`units/u-cs-1/` は担当の案件だけ（`2`・`1`、段 `3`・`2`）。
3. `members/m-002/`: `pace` が `0`・`1`・`1`、`benchmarks` が 12 行（`calls` と `appointments` だけ値がある）、ヨミ・アポのランクが本人の値。`members/m-001/` は `benchmarks` の 12 行が全部空、`pace` は空。`members/m-006/` は CS が自分の案件だけ（`2`・`1`）。**全部の** メンバーのフォルダで、まとめに本人以外のメンバーの ID とユニットの ID が出ない。
4. `benchmarks.csv` が見出しだけ（`benchmark.enabled = 0`）でも、メンバーのまとめに 12 行が空で出る。
5. `yomi_level.csv` にだけ部署 `dept-b` があると、`all/` のどの節も `fs`・`dept-b` の順の組になる（`progress` も `dept-b` の組が空で出る）。
6. （RL37b）FS の人・ユニット（`u-fs-1`・`u-fs-2`・`m-001`・`m-002`）のまとめには CS の 2 節が無い（フォルダには見出しだけの `cs_engagements.csv` がある）。案件があって段の無い `m-007` は段の節が `0`・`0` で出る。`u-cs-1` の案件は配下 2 人の分。
7. （RL37b）`unmapped` の案件だけなら、`all/` の割り振り待ちは `0`。段が無くても `all/` の `cs_steps` は `0`・`0` で出る。担当の付いた案件が無ければ、どのユニット・メンバーにも CS の節が無い。
8. 設定 `views.manage_only_files` に `pace_alerts.csv,cs_steps.csv` を足すと、`all/` の `pace`・`cs_steps` は 1. と同じで、ユニット・メンバーのまとめにはその 2 節が無い（ほかの節は出る。`cs_engagements` は CS の案件を担当しているフォルダだけ）。
9. RL33〜35 のファイルが無い入力では、6 つの節がどのまとめにも無い。
10. エラーで出力先が作られない: `status` が知らない値・同じ範囲と指標の行が 2 つ・`yomi_level.csv` に `yomi_d` の列が無い・`assignment_state` が知らない値・`cs_steps.csv` の `overdue` が整数でない。

既存のテスト（`tests_rl32.rs` など）の期待値は変えない（入力に RL33〜35 のファイルが無いので、足した節は出ない）。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない。
- 実装担当が手元の本物のデータの DB の写し（仮の目標入り）で 12 月を分け、次を確かめる（結果は報告の中だけに書く。件数・名前は PR に書かない）:
  - `overview.csv` 以外のファイルは、前の通しの分けた結果とバイト単位で同じ。`overview.csv` は前の通しのものが先頭にそのまま残り、後ろに節が足されただけ。
  - 全部のフォルダで、足した数がそのフォルダの元のファイルから数え直した値と同じ。`benchmarks` はメンバーのまとめだけ、割り振り待ちは `all/` のまとめだけ。メンバーのまとめに本人以外の範囲が出ない。
  - 仮の目標で、遅れの印の `behind` が 0 でない数としてまとめに出る。

## やらないこと

- 遅れている指標の名前をまとめに並べること（`pace_alerts` のタブで見る）。
- ユニット・管理のまとめに、配下の人の比べる値を並べること。
- 自動判定の区分（`ai_*`）・準備・議事・宿題の数をまとめに入れること（§5 の項目 31・35）。
- まとめの項目を設定で変えられるようにすること（§5 の項目 27 の振り返りで直す）。
- 元のファイルの列・数え方を変えること。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
