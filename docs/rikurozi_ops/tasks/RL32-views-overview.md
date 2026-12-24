# RL32: 見る人ごとのフォルダに、主な数だけのまとめ（`overview.csv`）を出す

- ブランチ: `task/RL32-views-overview`（RL31 のマージのあと `origin/main` から）
- 前提: RL21・RL28・**RL31** がマージ済み（RL31 で `views_export.rs` の `Plan`・`Files`・`Content` が `pub(super)` になり、`export_views` に呼び出しの場所ができる）
- 外部サービス: **触らない**
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)
- 決定（2026-12-19 オーナー。[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 30）: 各シートの先頭の「まとめ」タブを作る（主な数だけ）。
- 設計役の案（オーナー未合意）: ファイル名 `overview.csv`、`export-views` の中で作ること、行の形、「主な数」の選び方（下の表。12 月の見本の各カードの数に合わせ、予実は見本のユニット長向けの並びと同じ 6 指標に絞った）、`label`・`note` の固定の文、`all/` の部署の集まりの決め方、メンバーのまとめに更新漏れを出さないこと。シートでは先頭のタブに貼る（[`sheet-howto.md`](../sheet-howto.md)）

## 目的

12 月の見本では、シートの先頭に主な数（今月の予実・商談の役職・リストの消化・古いリスト・架電数の照合・更新漏れ・CS）を集めて見せた。今の書き出しはファイルが分かれているので、シートを開いた人が最初に見る 1 枚が無い。オーナーの決定で、見る人ごとのフォルダに主な数だけのファイルを出し、シートの先頭のタブに貼る。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/views_overview.rs` | 新規。まとめを作る |
| `src/rikurozi_ops/views_export.rs` | `export_views` に呼び出しを 1 行と、説明に 1 行 |
| `src/rikurozi_ops/mod.rs` | `mod views_overview;`（`pub` を付けない）と `#[cfg(test)] mod tests_rl32;` の 2 行 |
| `src/rikurozi_ops/tests_rl32.rs` | 新規 |

`cli.rs` は触らない（引数も出力の形も変えない）。`views_wide.rs`（RL31）は触らない。

## やること

### 1. `views_export.rs`

- `export_views` で、RL31 の `views_wide::add_members_wide(&mut plan)?;` の **前** に 1 行足す: `views_overview::add_overview(&mut plan, &as_of)?;`（まとめは入力のファイルだけから作り、`members_wide.csv` を読まない）。
- `export_views` の説明に「どのフォルダにも `overview.csv` を置く（RL32）」を 1 行足す。

### 2. `overview.csv`（`views_overview.rs`）

`pub(super) fn add_overview(plan: &mut Plan, as_of: &str) -> Result<()>`。

- 入力に同じ名前のファイルがあればエラーで、何も書かない（「入力に overview.csv があります。export-views が作るファイルと同じ名前なので、入力から外してください」）。`plan.all` に `overview.csv` があるかで見る。
- `all/`・`units/<unit_id>/`・`members/<member_id>/` の全部のフォルダに 1 つずつ作る。中身はそのフォルダに置かれたファイルだけから作る（別のフォルダのファイルを読まない。管理向けだけのファイルはユニット・メンバーのまとめに出ない）。

見出し:

```text
section,item,label,scope_type,scope_id,value,target,note
```

「自分の範囲」（設計役の案）:

| フォルダ | `scope_type`/`scope_id` で分けるファイルの行 | `member_id` で分けるファイル・`cs.csv` |
|---|---|---|
| `all/` | `scope_type = 'department'` の行。部署の集まりと順は下の「部署の集まり」で決め、部署ごとに 1 組 | フォルダのファイルの全部の行。`scope_type` = `all`・`scope_id` = 空 |
| `units/<u>/` | `scope_type = 'unit'` かつ `scope_id = <u>` の行 | フォルダのファイルの全部の行（配下のメンバーの行）。`scope_type` = `unit`・`scope_id` = `<u>` |
| `members/<m>/` | `scope_type = 'member'` かつ `scope_id = <m>` の行 | フォルダのファイルの全部の行（本人の行）。`scope_type` = `member`・`scope_id` = `<m>` |

部署の集まり（`all/` だけ。設計役の案）:

- 集まりは、`all/` の次のファイルの `scope_type = 'department'` の行の `scope_id` を、この順に読んで、初めて出てきた順に並べたもの: `progress.csv` → `calls_source.csv` → `meetings_level.csv` → `calls_check.csv` → `stale_summary.csv`（ファイルの中は行の順）。ふつうは `progress.csv` で全部の部署が出そろい、ほかのファイルにだけある部署は後ろに足される（どのファイルの部署の行も落とさないため）。
- `scope_type`/`scope_id` で分ける節は、どれもこの集まりの部署ごとに 1 組を、集まりの順に出す（節の中で部署 1 つ目の全部の行、部署 2 つ目の全部の行、…）。その節のファイルにその部署の行が無ければ、`value`・`target` を空にした組を出す（どの節も組の数が同じになり、シートの形がそろう）。
- 集まりが空（どのファイルにも部署の行が無い）なら、`scope_type` = `department`・`scope_id` = 空の 1 組を出す。

行（この順。節の元のファイルがそのフォルダに無ければ、その節の行は出さない）:

| `section` | `item` | `label` | 元 | `value` | `target` | `note` |
|---|---|---|---|---|---|---|
| `as_of` | `as_of` | 見る日 | `--as-of` | `as_of` | | |
| `progress` | `business_day_seq` | 営業日（何日目） | `progress.csv` の自分の範囲の最初の行 | `business_day_seq` | | |
| `progress` | `business_days_in_month` | 月の営業日 | 同 | `business_days_in_month` | | |
| `progress` | `calls`・`connected_calls`・`contacts`・`appointments`・`meetings_held`・`won`（この順に 6 行） | 発信・架電・接触・アポ・商談・成約 | `progress.csv` の自分の範囲のその `metric` の行 | `actual` | `target` | |
| `progress` | `calls_from_fallback` | うち HubSpot の通話で補った発信 | `calls_source.csv` の自分の範囲の行 | `calls_from_fallback` | | Zoom のデータが無い日・人の発信を HubSpot の通話で補った分（2026-12-19 仮決定） |
| `meetings_level` | `decision_maker`・`non_decision_maker`・`unknown_level` | 商談（決裁者）・商談（決裁者以外）・商談（役職不明） | `meetings_level.csv` の自分の範囲の行 | その列 | | `unknown_level` だけ: 商談属性の入力は 2026-10 から。それより前は不明が多い |
| `batches` | `batch_count` | 配った回 | `batches.csv` | 行の数 | | list_batch.export_from（既定 2026-09-01）から見る日までに配った回のうち今月に数が動きうる回（今月配った回だけではない） |
| `batches` | `deals_total` | 配った取引 | 同 | `deals_total` の合計 | | |
| `batches` | `deals_called` | 架電した取引 | 同 | `deals_called` の合計 | | Zoom Phone の架電だけで数える（HubSpot の通話では補わない） |
| `batches` | `consumption_pct` | 消化の割合（%） | 同 | `deals_called` の合計 ÷ `deals_total` の合計 × 100 の小数 1 桁 | | |
| `batches` | `appointments` | 回のアポ | 同 | `appointments` の合計 | | 配った日から数えるので今月の予実のアポとは合わない（理由は metrics の batches.appointments） |
| `batches` | `won` | 回の成約 | 同 | `won` の合計 | | 同じ理由で今月の予実の成約とは合わない |
| `batches_old` | `batch_count` | 今月も使った古い回 | `batches_old.csv` | 行の数 | | 消化の割合には入れない |
| `batches_old` | `deals_called_in_month` | そのうち今月架電した取引 | 同 | `deals_called_in_month` の合計 | | |
| `calls_check` | `zoom_calls`・`hubspot_calls`・`hubspot_per_zoom_pct`・`member_days_flagged` | Zoom の発信・HubSpot の通話・HubSpot ÷ Zoom（%）・印の付いた人 × 日 | `calls_check.csv` の自分の範囲の行 | その列 | | |
| `stale` | `meeting_overdue`・`meeting_date_missing` | 予定日を過ぎた・予定日が無い | `stale_summary.csv` の自分の範囲の行 | その列 | | |
| `cs` | `received`・`assigned`・`avg_days_to_first_assign` | 受注・割り振り済み・割り振りまでの平均日数 | `cs.csv` の 1 行目 | その列 | | |

- `label` と `note` はどの行も上の表の固定の文（コードに定数で持つ。`,` を含めない）。元の `metric_label` は使わない。自分の範囲の行が無い・値が空の行でも、`label`・`note` は同じ文を出す（行の有る日と無い日でシートの形を変えないため。設計役の案）。`progress` の 6 指標の `label` は [RL31](RL31-unit-members-wide.md) の横長の表と同じ文。
- `as_of` の行は `scope_type`・`scope_id` を空にする。`progress` から `stale` までは上の「自分の範囲」の値を入れる。`cs` は `all`・空。
- `scope_type`/`scope_id` で分けるファイルの節（`progress`・`meetings_level`・`calls_check`・`stale`。`calls_from_fallback` は `calls_source.csv`）で、自分の範囲の行が無ければ、`value`・`target` を空にした組を出す（ユニット・メンバーでは自分の ID。`all/` は上の「部署の集まり」）。シートの形を毎日同じにするため。
- **メンバーのまとめには `stale` の節を出さない**（`members/<m>/` に `stale_summary.csv` があっても）。更新漏れの候補は元の計画（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §1.1）ではユニット長・管理向けで、メンバーのシートに出すかは見せる側が決める（[`sheet-howto.md`](../sheet-howto.md) §2）。まとめは先頭のタブに必ず貼るので、まとめに入れるとその判断が残らないため。`stale` のタブを作るかは今までどおり見せる側が決める（設計役の案）。
- 値は元の文字列のまま（`actual`・`target` が空なら空）。合計は整数として足す（空は 0。整数として読めなければエラーで、何も書かない。「<ファイル> の <列> に整数として読めない値があります」）。行が 0 の `batches.csv` は、回の数・合計が `0`、割合が空。
- 割合は `calls_check_export::hubspot_per_zoom_pct(deals_total の合計, deals_called の合計)`（0 で割るときは空）。
- 元のファイルに要る列が無ければエラー（「<ファイル> に <列> の列がありません」）。同じ範囲で同じ `metric` の行が `progress.csv` に 2 つあればエラー。`scope_type`/`scope_id` で分けるほかのファイルで、同じ範囲の行が 2 つあればエラー。
- 書き方は既存の書き出しと同じ（UTF-8・先頭に BOM・行の区切りは `\n`。値に `,`・`"` があれば引用符で囲む）。

12 月の見本で各カードに出した数との対応: 予実（見本は 9 指標。まとめはユニット長向けの並びと同じ 6 指標と補った発信）・商談の役職・リストの消化の 6 つの数・古いリストの 2 つの数・架電数の照合の 4 つの数・更新漏れの 2 つの数・CS の 3 つの数。ヨミ・失注・決定者以上との接触は `progress` のタブで見る（まとめには入れない）。

## テスト（`tests_rl32.rs`）

架空のデータだけで書く。DB は `db::open` → `db::migrate` → `db::load_sample`。`as_of` = `2027-01-14`（所属: `u-fs-1` = `m-001`・`m-002`、`u-fs-2` = `m-003`・`m-005`）。設定 `views.manage_only_files` は既定（`calls_check.csv,calls_check_days.csv`）。入力の CSV はテストの中で書く（見出しは各書き出しのまま）。

基本の入力:

- `summary/progress.csv`（`scope_type,scope_id,metric,metric_label,actual,target,pace_target,business_day_seq,business_days_in_month`）:

  ```text
  department,fs,calls,発信数,100,,,9,20
  department,fs,connected_calls,架電数,60,,,9,20
  department,fs,appointments,アポ数,4,10,5,9,20
  unit,u-fs-1,calls,発信数,70,,,9,20
  unit,u-fs-1,connected_calls,架電数,35,,,9,20
  unit,u-fs-1,appointments,アポ数,3,,,9,20
  member,m-002,calls,発信数,40,,,9,20
  member,m-002,connected_calls,架電数,25,,,9,20
  member,m-002,appointments,アポ数,2,,,9,20
  ```

- `summary/calls_source.csv`（`scope_type,scope_id,calls,calls_from_zoom,calls_from_fallback`）: `department,fs,100,90,10`・`member,m-002,40,40,0`。
- `summary/meetings_level.csv`（`scope_type,scope_id,meetings_held,decision_maker,non_decision_maker,unknown_level`）: `department,fs,5,2,1,2`・`unit,u-fs-1,3,1,1,1`。
- `summary/batches.csv`（`batch_id,distributed_on,closes_on,deals_total,deals_called,deals_contact_only,appointments,meetings_held,won,member_id,list_key`）:

  ```text
  b-1,2027-01-05,,10,6,1,2,1,0,m-002,list-a
  b-2,2026-12-01,2027-01-10,20,10,0,1,1,1,m-002,list-a
  b-3,2026-12-15,,30,3,0,0,0,0,m-005,list-b
  ```

- `summary/batches_old.csv`（`batch_id,distributed_on,closes_on,deals_total,deals_called,deals_called_in_month,member_id,list_key`）: `o-1,2026-06-01,,50,5,2,m-002,list-c`。
- `summary/cs.csv`: `3,2,0,1,2,1.5`。`summary/metrics.csv`: 見出しと 1 行。
- `calls_check/calls_check.csv`（`scope_type,scope_id,zoom_calls,hubspot_calls,matched,zoom_only,hubspot_only,hubspot_per_zoom_pct,member_days,member_days_flagged`）: `department,fs,120,100,95,25,5,83.3,40,3`・`member,m-002,50,45,44,6,1,90.0,10,1`。
- `stale/stale_summary.csv`（`scope_type,scope_id,meeting_overdue,meeting_date_missing`）: `department,fs,4,2`・`unit,u-fs-1,3,1`・`member,m-002,1,0`。

下の期待の行では、`note` の欄を次の記号で書く（テストでは上の表の文そのもので比べる）: `<補った>`（`calls_from_fallback`）・`<不明>`（`unknown_level`）・`<回>`（`batch_count`）・`<Zoom>`（`deals_called`）・`<アポ>`（`appointments`）・`<成約>`（`won`）・`<古い>`（`batches_old` の `batch_count`）。

1. `all/overview.csv` が次の行と同じ（BOM のあと。文字列で全部比べる）:

   ```text
   section,item,label,scope_type,scope_id,value,target,note
   as_of,as_of,見る日,,,2027-01-14,,
   progress,business_day_seq,営業日（何日目）,department,fs,9,,
   progress,business_days_in_month,月の営業日,department,fs,20,,
   progress,calls,発信,department,fs,100,,
   progress,connected_calls,架電,department,fs,60,,
   progress,contacts,接触,department,fs,,,
   progress,appointments,アポ,department,fs,4,10,
   progress,meetings_held,商談,department,fs,,,
   progress,won,成約,department,fs,,,
   progress,calls_from_fallback,うち HubSpot の通話で補った発信,department,fs,10,,<補った>
   meetings_level,decision_maker,商談（決裁者）,department,fs,2,,
   meetings_level,non_decision_maker,商談（決裁者以外）,department,fs,1,,
   meetings_level,unknown_level,商談（役職不明）,department,fs,2,,<不明>
   batches,batch_count,配った回,all,,3,,<回>
   batches,deals_total,配った取引,all,,60,,
   batches,deals_called,架電した取引,all,,19,,<Zoom>
   batches,consumption_pct,消化の割合（%）,all,,31.7,,
   batches,appointments,回のアポ,all,,3,,<アポ>
   batches,won,回の成約,all,,1,,<成約>
   batches_old,batch_count,今月も使った古い回,all,,1,,<古い>
   batches_old,deals_called_in_month,そのうち今月架電した取引,all,,2,,
   calls_check,zoom_calls,Zoom の発信,department,fs,120,,
   calls_check,hubspot_calls,HubSpot の通話,department,fs,100,,
   calls_check,hubspot_per_zoom_pct,HubSpot ÷ Zoom（%）,department,fs,83.3,,
   calls_check,member_days_flagged,印の付いた人 × 日,department,fs,3,,
   stale,meeting_overdue,予定日を過ぎた,department,fs,4,,
   stale,meeting_date_missing,予定日が無い,department,fs,2,,
   cs,received,受注,all,,3,,
   cs,assigned,割り振り済み,all,,2,,
   cs,avg_days_to_first_assign,割り振りまでの平均日数,all,,1.5,,
   ```

2. `units/u-fs-1/overview.csv`: `progress` が `unit`・`u-fs-1` の値（`calls` `70`・`connected_calls` `35`・`appointments` `3`）。`calls_from_fallback` の行は `progress,calls_from_fallback,うち HubSpot の通話で補った発信,unit,u-fs-1,,,<補った>`（`calls_source.csv` にユニットの行が無い）。`batches` が `unit`・`u-fs-1` で `2`・`30`・`16`・`53.3`・`3`・`1`。`stale` が `3`・`1`。`calls_check`・`cs` の節が無い（そのフォルダにファイルが無い）。
3. `units/u-fs-2/overview.csv` が次の行と同じ（自分の範囲の行が無い節も、`label`・`note` は同じ文で出る）:

   ```text
   section,item,label,scope_type,scope_id,value,target,note
   as_of,as_of,見る日,,,2027-01-14,,
   progress,business_day_seq,営業日（何日目）,unit,u-fs-2,,,
   progress,business_days_in_month,月の営業日,unit,u-fs-2,,,
   progress,calls,発信,unit,u-fs-2,,,
   progress,connected_calls,架電,unit,u-fs-2,,,
   progress,contacts,接触,unit,u-fs-2,,,
   progress,appointments,アポ,unit,u-fs-2,,,
   progress,meetings_held,商談,unit,u-fs-2,,,
   progress,won,成約,unit,u-fs-2,,,
   progress,calls_from_fallback,うち HubSpot の通話で補った発信,unit,u-fs-2,,,<補った>
   meetings_level,decision_maker,商談（決裁者）,unit,u-fs-2,,,
   meetings_level,non_decision_maker,商談（決裁者以外）,unit,u-fs-2,,,
   meetings_level,unknown_level,商談（役職不明）,unit,u-fs-2,,,<不明>
   batches,batch_count,配った回,unit,u-fs-2,1,,<回>
   batches,deals_total,配った取引,unit,u-fs-2,30,,
   batches,deals_called,架電した取引,unit,u-fs-2,3,,<Zoom>
   batches,consumption_pct,消化の割合（%）,unit,u-fs-2,10.0,,
   batches,appointments,回のアポ,unit,u-fs-2,0,,<アポ>
   batches,won,回の成約,unit,u-fs-2,0,,<成約>
   batches_old,batch_count,今月も使った古い回,unit,u-fs-2,0,,<古い>
   batches_old,deals_called_in_month,そのうち今月架電した取引,unit,u-fs-2,0,,
   stale,meeting_overdue,予定日を過ぎた,unit,u-fs-2,,,
   stale,meeting_date_missing,予定日が無い,unit,u-fs-2,,,
   ```

4. `members/m-002/overview.csv`: `progress` が `member`・`m-002` の値。`calls_from_fallback` が `0`。`batches` は 2. と同じ数で `member`・`m-002`。`batches_old` が `1`・`2`。`stale` の節が無い（`members/m-002/stale_summary.csv` には `m-002` の行があるが、メンバーのまとめには出さない）。`calls_check`・`cs` の節が無い。
5. `members/m-005/overview.csv`: `batches` が 3. と同じ数で `member`・`m-005`。`batches_old` は 0 行のファイルなので回の数 `0`。`stale` の節が無い。
6. 部署が複数: 基本の入力の `progress.csv` に `department,dept-b,calls,発信数,5,,,9,20` を足し、`calls_check.csv` に `department,dept-c,10,9,9,1,0,90.0,4,0` を足す（`meetings_level.csv` には `fs` の行しか無い）。`all/overview.csv` で:
   - 部署の集まりは `fs`・`dept-b`・`dept-c` の順。
   - `progress`・`meetings_level`・`calls_check`・`stale` のどの節も、`fs` の組・`dept-b` の組・`dept-c` の組をこの順に出す（節ごとの行の数は基本の入力のときの 3 倍。`calls_from_fallback` も部署ごとに 1 行）。
   - `meetings_level` の `dept-b`・`dept-c` の組は値が空。`calls_check` の `dept-b` の組は値が空、`dept-c` の組は `10`・`9`・`90.0`・`0`。`progress` の `dept-b` の `calls` は `5`、営業日は `9`・`20`。`dept-c` の `progress` の組は値が空。
   - `batches`・`batches_old`・`cs` は部署で分けず、`all`・空の 1 組のまま。
7. 管理向けにしたファイルはユニット・メンバーのまとめに出ない: 設定 `views.manage_only_files` を `calls_check.csv,calls_check_days.csv,batches.csv` にすると、`all/overview.csv` の `batches` の節は 1. と同じで、`units/u-fs-1/overview.csv`・`units/u-fs-2/overview.csv`・`members/m-002/overview.csv` には `batches` の節が無い（`all/` の `batches.csv` を所属で絞って数えていないことを確かめる）。
8. 入力から `batches_old.csv` を外すと、どのまとめにも `batches_old` の節が無い。
9. 入力に `summary/overview.csv` があるとエラーで、`out_dir` に何も残らない。`batches.csv` の `deals_total` に `abc` があるとエラー。
10. RL31 の `members_wide.csv` はユニットのフォルダにそのままある（まとめを足しても変わらない）。`index.csv` と `ViewsExport` の数は RL32 の前と同じ。

既存のテスト（`tests_rl21.rs`・`tests_rl28.rs`・`tests_rl31.rs` など）の期待値は変えない（どのフォルダにもファイルが 1 つ増えるだけで、今のテストはフォルダの中のファイルの数を数えていない）。通らなければ変えずに設計役に聞く。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。
- 設計役が手元の本物のデータの DB で 12 月を分け、次を確かめる（結果は報告の中だけに書く）:
  - `overview.csv` が `all/`・全部のユニット・全部のメンバーのフォルダにあり、ほかのファイルは前の通し（RL31 のあと）の分けた結果とバイト単位で同じ。
  - `all/` のまとめの予実・商談の役職・リストの消化・古いリスト・架電数の照合・更新漏れ・CS の数が、12 月の見本の管理向けのカードの数と同じ（見本は元のファイルから作ったので、同じになるはず）。
  - ユニット 1 つ・メンバー 3 人ほどのまとめの数を、そのフォルダの元のファイルから手で数えて合う。ユニット・メンバーのまとめに `calls_check`・`cs` の節が無く、メンバーのまとめに `stale` の節が無い。`all/` のまとめの部署の組が、`all/progress.csv` の部署の行と同じ並び（ほかのファイルにだけある部署があれば、その後ろ）。

## やらないこと

- まとめにグラフ・前の月との比較を入れること（1 月の範囲の外）。
- まとめに名前を入れること。
- 元のファイル（`progress.csv` など）の列・数え方を変えること。
- まとめの項目を設定で変えられるようにすること（形はモック版の振り返りで直す。§5 の項目 27）。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
