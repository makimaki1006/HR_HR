# RL18: 2026-12-19 の仮決定を入れる（発信数の補い・一斉の接触と付け替え・仮のチーム・書き出しの説明）

- ブランチ: `task/RL18-provisional-decisions`（`origin/main` から。RL17 のあと）
- 前提: RL17 がマージ済み（`export-summary`・`check_settings` を同じ所で触るため）
- 外部サービス: **触らない**
- マイグレーション番号: `0014`
- 決まり: [`README.md`](README.md)
- 決定: [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 項目 12〜16 の方針（2026-12-19 オーナー:「いったんおすすめで。あとで振り返る」。仮決定）
- 案: 項目 14・15 のしきい値（100 件・2,000 件）と項目 17・18（設計役の案。オーナー未合意。あとで振り返る）

## 目的

2026-12-19 に本物のデータを 1 つの DB に通した結果を見て、オーナーが **仮に** 決めたことを入れる。どれも「あとで振り返る」前提なので、値は `ops_settings` の行で持ち、行を変えれば戻せる形にする（コードに値を書かない）。

### オーナーの仮決定（§5 項目 12〜16）

1. **発信数を HubSpot の通話で補う**（項目 13）: Zoom のデータが無い日・Zoom の対応が無い人は、発信数（`calls`）を HubSpot の外向きの通話の数で出す。どちらから出した数かを、ビューと書き出しで分かるようにする。
2. **一斉に付いた「接触あり」を数えない**（項目 14）: 接触の項目（`bpo_51`）が、同じ 1 分の間に大量の取引で `true` になった記録からは、接触の出来事を作らない。外す条件（1 分・100 件）は設計役の案。
3. **担当の一斉付け替えを配布の回にしない**（項目 15）: 1 回の付け替えの件数が上限を超えるまとまりは回にせず、点検で見えるように別の表に残す。上限（2,000 件）と残し方は設計役の案。
4. **仮の 1 チーム**（項目 16）: 組織の対応表と月の目標は、モック版の形が固まるまで現場に頼まない（§5 項目 8 を仮に置き換える）。それまで、受け渡しの担当者の一覧から仮の 1 チームの対応表を作る CLI を足す。

Zoom の部署（項目 12）は書き出し役が絞るので、このタスクでは触らない（部署の名前はこのリポジトリに書かない）。

### 設計役の案（§5 項目 17・18。オーナー未合意）

5. **書き出しで数え方を説明する**（項目 17）: 指標ごとの数え方（アポの数え方、発信数の補い）と、発信数の元の内訳を CSV に書き出す。
6. **CLI の終了コードの決まりを揃える**（項目 18、#615 のレビュー）: 引数を読む段階で止まるもの（引数の不足・知らない引数・整数として読めない値）は 2、読んだあとの値の検査（日付の形・選択肢）とデータの誤りは 1。
7. **週ごとの段階に `prep_ready` を付けられないようにする**（項目 18、#615 のレビュー）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0014_provisional_decisions.sql` | 新規。設定 3 行・表 1 つ・ビュー 1 つの追加と 1 つの作り直し・指標の説明・トリガー 2 つ |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行足す |
| `src/rikurozi_ops/derive.rs` | 一斉に付いた接触の記録を飛ばす |
| `src/rikurozi_ops/batches.rs` | 件数の上限・外したまとまりを表に残す |
| `src/rikurozi_ops/org.rs` | 仮の 1 チームの CSV を作る関数 |
| `src/rikurozi_ops/check.rs` | 点検に 2 項目・2 ファイルを足す |
| `src/rikurozi_ops/summary_export.rs` | `metrics.csv`・`calls_source.csv` を足す |
| `src/rikurozi_ops/readonly.rs` | `check_settings` に設定 3 つを足す |
| `src/rikurozi_ops/cli.rs` | サブコマンド `org-provisional`。引数を読む段階の終了コードを 2 に（下の 7） |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl18;` |
| `src/rikurozi_ops/tests_rl18.rs` | 新規 |
| `src/rikurozi_ops/tests_rl09.rs`・`tests_rl13.rs`・`tests_rl14.rs` | 下の受け入れ条件に挙げた所だけ（終了コード・点検と書き出しに足した行とファイル） |
| `docs/rikurozi_ops/tasks/RL09-cs-workflow-steps.md`・`RL13-data-check.md`・`RL14-summary-export.md` | 終了コードの記述と、足した項目・ファイルを書き足す（「（2026-12-19 RL18 で追加）」と添える） |

## やること

### 1. 発信数の補い（`0014`）

設定（`INSERT OR IGNORE`）:

| key | value | note |
|---|---|---|
| `metrics.calls_fallback_source` | `hubspot` | [仮] Zoom のデータが無い日・人の発信数を、この元（`ops_activities.source`）の外向きの通話で補う。空なら補わない（2026-12-19 仮決定） |

ビュー `ops_v_member_daily_calls_source` を新しく作る。列は `day, member_id, calls_zoom, calls_fallback, calls_source, calls`。

- 行: 担当の分かる（`member_id` が NULL でない）外向きの通話（`activity_type = 'call'`・`direction = 'outbound'`）が 1 本以上ある (業務日, メンバー)。
- `calls_zoom`: その日・その人の外向きの通話のうち、`source` が `ops_metric_definitions` の `calls` のその月の版の `source`（今は `zoom_phone`）のものの数。
- `calls_fallback`: 同じく、`source` が設定 `metrics.calls_fallback_source` の値のものの数（設定が空なら 0）。
- `calls_source`: 次のどちらかなら `'fallback'`、それ以外は `'zoom'`。
  - 設定が空でなく、その日に **だれの** `calls_zoom` の元の外向きの通話も 1 本も無い（Zoom のデータが無い日）。「だれの」には担当の分からない（`member_id` が NULL の）通話も含める（Zoom のデータがある日かどうかを見るため）。
  - 設定が空でなく、その人に `ops_member_identities` の `source = 'zoom_phone_user'` の行が 1 つも無い（Zoom の対応が無い人）。
- `calls`: `calls_source = 'zoom'` なら `calls_zoom`、`'fallback'` なら `calls_fallback`。
- 設定の行が無いときは、ほかのビューと同じく `settings_guard`（`json()` に壊れた値）で読んだ時点でエラーにする。

`ops_v_member_daily_metrics` を作り直す（`DROP VIEW` のあと、`0012_ingest_gap_fixes.sql` の定義を写し、次の 1 か所だけ変える）: `activity_counts` の `calls` の数を、`ops_v_member_daily_calls_source.calls` から取る（`connected_calls` は今のまま Zoom だけ。HubSpot の通話には録音が始まったかの値が無いので補わない）。列・並びは変えない。`settings_guard` に `metrics.calls_fallback_source` の行があることを足す。

- Zoom の対応はあるのに、Zoom のデータがある日に Zoom の発信が 0 の人（Zoom の取り込み漏れの疑い）は補わない（0 のまま。RL13 の点検の `zoom_missing` の印で見つける）。
- リストの消化（RL02・RL02a）と配布の回の結果（`ops_v_batch_outcomes`）は、このタスクでは補わない（Zoom の通話だけのまま）。

### 2. 一斉に付いた接触（`derive.rs`）

設定（`INSERT OR IGNORE`）:

| key | value | note |
|---|---|---|
| `funnel.bulk_contact_min_per_minute` | `100` | [仮] 接触の項目（`bpo_51`）が `true` になった記録が、同じ 1 分（UTC の `YYYY-MM-DDTHH:MM`）に、この件数以上あれば一斉の更新とみなし、その 1 分の記録からは接触を作らない。`0` なら外さない（2026-12-19 仮決定） |

- `collect_candidates` の前に、`ops_deal_property_history` の `name = 'bpo_51' AND value = 'true'` を `substr(changed_at, 1, 16)` でまとめ、件数が設定の値以上の 1 分の集まりを読む（1 回の SQL）。`load_contact_marks` の記録の `changed_at` の先頭 16 文字がその集まりにあれば、候補を作らない。
- ステージから作る接触（`ops_stage_event_map`）は外さない。
- 設定の行が無い・0 以上の整数でないときは、`derive-events` をエラーにして何も変えない（今の `funnel.rule_version` と同じ扱い）。
- `DeriveSummary` と CLI の出力は変えない（外した件数は点検で見る。下の 4）。
- 一斉かどうかを 1 分の件数で見るのは、ふだんの操作は 1 分にせいぜい数件で、一斉の更新は 1 分に桁違いの件数が付くため（設計役が手元の本物のデータで確かめた。件数はここに書かない）。

### 3. 担当の一斉付け替え（`batches.rs`・`0014`）

設定（`INSERT OR IGNORE`）:

| key | value | note |
|---|---|---|
| `list_batch.max_deals` | `2000` | [仮] 1 回の付け替え（業務日 × 人 × リスト）の取引がこの件数より多ければ、配布の回にしない（一斉の付け替えとみなす）。`0` なら上限なし（2026-12-19 仮決定。値は設計役の案） |

限り: 一斉の付け替えを数人に分けて、1 人あたりが上限以下になった場合は外れない（業務日 × 人 × リストのまとまりで見るため）。

表 `ops_list_batch_skips` を作る:

| 列 | 型 | 制約 | 内容 |
|---|---|---|---|
| day | TEXT | NOT NULL | 付け替えた業務日 |
| member_id | TEXT | NOT NULL, FK `ops_members` | 付け替えた先の人 |
| list_key | TEXT | NOT NULL | 既にあるリストは `ops_lists.list_key`、まだ無いリストは `{source}:{key}`（RL08 の `ListRef::New` と同じ形） |
| deals | INTEGER | NOT NULL, CHECK (deals >= 1) | まとまりの取引の数 |
| reason | TEXT | NOT NULL, CHECK IN (`too_many`) | 外した理由 |
| detected_at | TEXT | NOT NULL | 検出した時刻（`now`） |
| | | PRIMARY KEY (day, member_id, list_key) | |

`detect_batches` を次のとおりにする（全部を今と同じ 1 トランザクションで）:

- まとまりを作ったあと、取引の数が `list_batch.max_deals`（0 なら上限なし）より多いまとまりは回にせず、リストも作らない。
- `ops_list_batch_skips` の行を **全部消してから**、今回外したまとまりを入れ直す（何度流しても同じ結果）。
- すでにある自動の回（`batch_key` が `owner:` で始まる）のうち、取引の数が上限より多いものは、その回の `ops_list_batch_deals` と回を消し、`ops_list_batch_skips` に入れる（RL18 より前に作った回を外すため）。そのあと `recompute_closes_on` で `closes_on` を作り直す。
- 同じ (業務日, 人, リスト) が、今回外したまとまりと、消したすでにある回の両方から出たときは 1 行にする。`deals` は今回のまとまりの数を使う（今の履歴から数えた数のため）。先に今回のまとまりを入れ、すでにある回の分は `INSERT OR IGNORE` で入れる。
- `DetectSummary` と CLI の出力は変えない（外した数は点検で見る）。
- 設定の行が無い・0 以上の整数でないときはエラーで何も変えない（`list_batch.min_deals` と同じ扱い）。

### 4. 点検（`check.rs`）

- `summary.csv` に 2 行足す（今の行の後ろに、この順）: `bulk_contact_marks`（期間の中の業務日（日本時間）に当たる、2 の設定で外れる `bpo_51` の記録の数）、`list_batch_skips`（`ops_list_batch_skips` の行のうち `day` が期間の中のものの数）。
- ファイルを 2 つ足す:
  - `bulk_contact_minutes.csv`: 見出し `minute_utc,marks`。2 の設定で外れる 1 分ごとの記録の数（期間の中のもの。`minute_utc` の順）。
  - `skipped_batches.csv`: 見出し `day,member_id,list_key,deals,reason`。期間の中の `ops_list_batch_skips` の行（`day`・`member_id`・`list_key` の順）。
- RL13 の仕様書の `summary.csv` の項目の表と出力ファイルの表にも足す。

### 5. 仮の 1 チーム（`org.rs`・`cli.rs`）

`pub fn provisional_org(owners_csv: &Path, zoom_users_csv: Option<&Path>, from: &str, out_dir: &Path) -> anyhow::Result<ProvisionalSummary>`、CLI `org-provisional --owners <hubspot_owners.csv> [--zoom-users <zoom_phone_users.csv>] [--from YYYY-MM-DD] --out-dir <DIR>`。DB は開かない。RL10 の `org-import` にそのまま渡せる 4 つの CSV を書く。

- 読むもの: 受け渡しの `hubspot_owners.csv`（見出し `owner_id,email,archived`）と、あれば `zoom_phone_users.csv`（見出し `user_id,email,department`）。見出しの形は RL10 と同じ決まり（BOM を外す・列名と順が違えばエラー）。
- `--from` の既定は `2020-01-01`（過去の取引の担当も入るように）。`out_dir` は無いか空のディレクトリ（RL14 と同じ）。
- 書くもの（見出しは RL10 の表のとおり）:
  - `units.csv`: 1 行。`u-provisional,仮のチーム,fs,<from>,`。
  - `members.csv`: HubSpot の担当者 1 人につき 1 行。`member_id` = `hs-<owner_id>`、`display_name` = `担当 <owner_id>`、`email` は **空**（メールはファイルに書かない）、`role` = `player`、`department` = `fs`、`cohort` は空、`joined_on` = `<from>`、`left_on` は空。archived の担当も入れる。Zoom のユーザーのうち、どの担当者ともメールが一致しない人は `member_id` = `zp-<user_id>`、`display_name` = `Zoom <user_id>` で 1 行足す。
  - `memberships.csv`: 全員を `u-provisional` に `<from>` から（`valid_to` は空）。
  - `identities.csv`: `hubspot_owner,<owner_id>,hs-<owner_id>` を全員。Zoom のユーザーは、メール（前後の空白を外し ASCII を小文字にしたもの）が担当者と一致すれば `zoom_phone_user,<user_id>,hs-<owner_id>`、しなければ `zoom_phone_user,<user_id>,zp-<user_id>`。メールが空のユーザーは一致させない。
- 同じメールの担当者が 2 人以上いるときは、archived が `false` の人、それでも複数なら `owner_id` の小さい人に結ぶ。
- 出力: `members=<行数> zoom_matched=<担当者に結んだ Zoom のユーザー数> zoom_only=<zp- の数>`。
- 目標（`targets.csv`）は作らない（目標は空のまま。書き出しの `target`・`pace_target` は空）。
- エラーの文に、メール・名前を出さない（ファイル名・行番号・理由だけ）。
- 仮のチームでは全員が `department = fs`・`role = player` なので、CS の割り振りの候補（RL05: `department = 'cs'` かつ `role = 'player'`）が 1 人もいない。RL05 の割り振りの候補（`cs-suggest`）は出ない（不具合ではない。CS の人を分けるのは、モック版の形が固まって対応表を受け取ってから）。（2026-12-19 直し: 前は「`cs.csv` の `assigned` はすべて未割り振りになる」と書いていたが誤り。`assigned` は取引のコンサル担当が対応表のメンバーに結び付くかで数えるので、仮のチーム（担当者の全員がメンバー）では、コンサル担当のいる案件は割り振り済みに数え、成約の時点で入っていれば 0 日になる。4 回目の通しで確かめた）

### 6. 書き出し（`summary_export.rs`・`0014`）

`0014` で、`ops_metric_definitions` の今の版（`valid_to_month IS NULL`）の `note` を次にする（`note` は書き換えてよい列。版の作り直しはしない）。

| metric | note |
|---|---|
| `calls` | Zoom Phone の外向きの発信の数。Zoom のデータが無い日と、Zoom の対応が無い人は、HubSpot の外向きの通話の数で補う（2026-12-19 仮決定）。どちらから出したかは calls_source.csv |
| `connected_calls` | Zoom Phone で録音が始まった発信の数（営業KPI の架電数と同じ）。HubSpot の通話では補わない |
| `contacts` | 担当者と話せた取引の数（ステージと接触の項目から）。接触の項目が 1 分に設定の件数以上まとめて付いた分は数えない（2026-12-19 仮決定） |
| `appointments` | 取引がアポのステージに入った日ごとに 1 件（同じ日に何度入っても 1 件。再アポ・再商談も入る）。トークの振り返りのアポ数と同じ数え方。HubSpot の取引の「ステージに入った日」は最後に入った日だけなので、HubSpot の一覧やレポートで数えた数より多くなることがある |

`export_summary` が書くファイルに 2 つ足す（`FILE_NAMES` に足し、途中で失敗したら消す対象にも入れる）:

- `metrics.csv`: 見出し `metric,label,source,fallback_source,note`。9 指標を `report.rs` の `METRICS` の順に 1 行ずつ。`source` と `note` は `month` に有効な版の値（`note` が NULL なら空）。`fallback_source` は `calls` の行だけ設定 `metrics.calls_fallback_source` の値、ほかは空。
- `calls_source.csv`: 見出し `scope_type,scope_id,calls,calls_from_zoom,calls_from_fallback`。`month` の 1 日から `as_of` までの `ops_v_member_daily_calls_source` を合計する。`calls_from_zoom` = `calls_source = 'zoom'` の行の `calls`、`calls_from_fallback` = `'fallback'` の行の `calls`、`calls` = その和。`scope_type` は `member`・`unit`・`department`。unit はその日の所属（`ops_v_member_daily_metrics` の `unit_id` と同じ決め方）、department は RL02 の `ops_v_department_monthly_progress` と同じ決め方（unit の `department`、所属が無ければメンバーの `department`）。所属の無い人は member と department の行だけに入る。並びは `progress.csv` と同じ（`scope_type` → `scope_id`）。
- `SummaryExport` と CLI の出力は変えない。`progress.csv`・`batches.csv`・`cs.csv` は変えない。

画面（RL15、2 月以降）では、指標の名前の横に `note` を出し、発信数には補った分の割合を添える（`ops_v_member_daily_calls_source` を読む）。RL15 の仕様書を書くときにこの行を写す。

### 7. 終了コード（`cli.rs`、設計役の案）

決まり: **引数を読む段階で止まるもの（引数の不足・知らない引数・整数として読めない値）は 2**、**読んだあとの値の検査で止まるもの（日付の形・選択肢）とデータの誤り（DB・ファイル・中身）は 1**。今の RL01・RL05・RL06 の決まりと、`usage()` が 2 を返す今のコードの大半はこの形なので、それに揃える（`src/bin/rikurozi_ops.rs` の `--now` の値の不足も 2 のまま）。値の形の誤りで 1 を確かめている既存のテスト（`tests_rl05.rs`・`tests_rl06.rs`・`tests_rl09.rs` の「形が違うときは 1」）は変えない。

直す所（引数を読む段階で 1 を返しているもの）:

| 所 | 今 | 直したあと |
|---|---|---|
| `cli.rs` の `usage_error`（`cs-steps`・`cs-step-set`・`ops-check` が呼ぶ） | 1 | `usage()` を呼んで 2（`usage_error` は消す） |
| `export_summary_command` の、`parse_named_args` が失敗・位置引数がある・`--month`/`--as-of`/`--out-dir` が無いときの `return 1`（3 か所） | 1 | 2 |
| `cs-followup-set`・`cs-step-set` の `--to` の値が選択肢に無いときの `return 1` | 1 | 1 のまま（値の形の誤り） |
| `ops-check` の `--min-calls`・`cs-step-set` の `--engagement` が整数として読めない（`optional_int`・`int` が `None`） | 1 | 2（引数を読む段階で止まるため。`usage_error` を `usage()` に替えると 2 になる） |

期待値が変わる既存のテスト（これだけを直す）:

- `tests_rl09.rs` の `cli_cs_stepsとcs_step_set`: 「必須の項目が足りない・知らないオプションがあるときは終了コード 1」の 3 か所（`cs-steps` の `--as-of` 無し・`--xyz`、`cs-step-set` の `--to` などが無いもの）を 2 に。コメントも直す。`--to` が違う・見る日の形が違う・月曜でない `--scope-ref` は 1 のまま。
- `tests_rl13.rs` の `cli_ops_check`: `--from` が無いときの 1 を 2 に。
- `tests_rl14.rs` の `cli_export_summary_prints_counts`: `--month` が無いときの 1 を 2 に。`--month` の形が違う（`2027-1`）ときの 1 はそのまま。

仕様書の記述も直す: RL09 §6・RL13・RL14 の「引数の誤り（使い方の誤り）も終了コード 1」を「引数の不足・知らない引数・整数として読めない値は 2、日付の形・選択肢の誤りは 1」に直し、「（2026-12-19 RL18 で揃えた）」と添える。README の「CLI の終了コード」の決まりも同じ文にする。

### 8. 週ごとの段階の `prep_ready`（`0014`）

`ops_cs_step_defs` に、`scope = 'week'` で `auto = 'prep_ready'` の行を入れる・書き換えるのを拒否するトリガーを 2 つ（INSERT・UPDATE）作る（`RAISE(ABORT, 'ops_cs_step_week_prep_ready')`）。週の段階（`weekly_review`・`application_follow`）は人が付けて済みにする。準備（`ops_cs_prep_items`）は案件か MTG に付くもので、週に結び付ける列が無いため。RL09 の仕様書の段階の表の下に 1 行足す。

### 9. `readonly::check_settings`

`metrics.calls_fallback_source`（行がある。値は空でもよい）・`funnel.bulk_contact_min_per_minute`・`list_batch.max_deals`（どちらも 0 以上の整数）を確かめる。文は RL17 と同じ形（「設定 <key> が無い、または形が違います（…）」）。

## テスト（`tests_rl18.rs`）

架空のデータだけで書く（`株式会社サンプル物流` など）。日付は 2027 年。

**発信数の補い**（RL01 のサンプルに、テストの中で行を INSERT して足す。日はサンプルに活動の無い日を使う。下の日に活動があれば別の日にしてよい）
1. Zoom の対応がある `m-002` が `2027-01-12` に Zoom 3 本・HubSpot 5 本 → `ops_v_member_daily_calls_source` の行が `calls_zoom` 3・`calls_fallback` 5・`calls_source` `zoom`・`calls` 3。
2. Zoom の対応が無いメンバー（テストで足す `m-090`）が `2027-01-12` に HubSpot 4 本 → `fallback`・`calls` 4。`ops_v_member_daily_metrics` の `m-090` の `calls` も 4、`connected_calls` は 0。
3. だれの Zoom の発信も無い日 `2027-01-16` に `m-002` が HubSpot 6 本 → `fallback`・`calls` 6。
4. Zoom の対応がある（テストで `zoom_phone_user` の行を足す）`m-091` が `2027-01-12` に Zoom 0 本・HubSpot 2 本 → `zoom`・`calls` 0（補わない）。`ops_v_member_daily_metrics` には `m-091` の `2027-01-12` の行が無い。
5. 設定を `''` にすると、2・3 の `calls` は 0、`calls_source` は `zoom`。
6. 設定の行を消すと `SELECT * FROM ops_v_member_daily_metrics` がエラー。
7. RL01・RL02・RL04・RL14・RL16 の既存のテストの期待値が変わらない（サンプル（`sample.sql`・`sample_rl02.sql`）と `fixtures/ingest/*.jsonl` の HubSpot の通話は、Zoom の対応がある人の Zoom の発信がある日のものだけのため。ただし `batch1〜3.jsonl` には Zoom の無い日の HubSpot の通話が 1 本あるので、それを取り込んで日ごとの指標を読むテストがあれば変わる）。変わるものがあれば、その行が 2・3 の条件に当たることを確かめてから直し、PR に一覧を書く。

**一斉の接触**
8. 取引 120 件の `bpo_51` を同じ `2027-01-08T00:30:xxZ`（同じ 1 分）に `true` にし、別の取引 3 件を同じ日の別の分に `true` にする → `derive-events` で、120 件からは接触ができず、3 件からはできる。
9. 設定を `121` にすると 120 件からも接触ができる。`0` でも同じ。行を消すと `derive-events` がエラーで出来事の数が変わらない。
10. 8 の 120 件の取引に、ステージからの接触がある取引が 1 件あれば、その接触は残る。

**一斉の付け替え**
11. RL08 のサンプルに、同じ日・同じ人・同じリストへ 6 件の付け替えを足し、`list_batch.max_deals` を `5` にする → 回にならず、`ops_list_batch_skips` に `deals` = 6・`reason` = `too_many` の 1 行。5 件なら回になる。
12. 先に上限 `0` で回を作ってから上限 `5` で流し直すと、6 件の回と `ops_list_batch_deals` が消えて `ops_list_batch_skips` に移り、同じ人・同じリストのほかの回の `closes_on` が作り直される。もう一度流しても同じ。
13. 既定（`2000`）では RL08 の既存のテストの期待値が変わらない。

**点検**
14. 8 と 11 を入れた DB で `ops-check` → `summary.csv` の `bulk_contact_marks` = 120・`list_batch_skips` = 1、`bulk_contact_minutes.csv` が `2027-01-08T00:30,120` の 1 行、`skipped_batches.csv` が 1 行。

**仮のチーム**
15. 担当者 `o-1`（メール `a@example.invalid`、archived `false`）・`o-2`（同じメール、`true`）・`o-3`（`b@example.invalid`、`true`）と、Zoom のユーザー `z-1`（`A@example.invalid `）・`z-2`（`c@example.invalid`）・`z-3`（メールが空）の CSV で `org-provisional --from 2026-01-01` → `members.csv` は `hs-o-1`・`hs-o-2`・`hs-o-3`・`zp-z-2`・`zp-z-3` の 5 行でメールの列はすべて空、`identities.csv` に `zoom_phone_user,z-1,hs-o-1`（archived でない人に結ぶ）。出力 `members=5 zoom_matched=1 zoom_only=2`。
16. 15 のファイルで `org-import` が通り、`resolve-members` で担当者・Zoom のユーザーの活動に `member_id` が付く。
17. `out_dir` が空でなければエラーで何も書かない。見出しが違えばエラーで、文にメールが出ない。

**書き出し**
18. RL14 のテスト A の DB で `export-summary` → `metrics.csv` が 9 行で、`calls` の行の `fallback_source` = `hubspot`、`appointments` の `note` が上の表の文。`calls_source.csv` の各行で `calls = calls_from_zoom + calls_from_fallback`。
19. RL14 の既存のテストの期待値は、ファイルの一覧（3 → 5）の所だけ直す。

**終了コード・週の prep_ready**
20. 終了コード: `ops-check` に `--from` が無い → 2。`export-summary` に `--month` が無い → 2、`--month` が `2027-1` → 1。`cs-steps` に知らないオプション → 2、`--as-of` の形が違う → 1。`cs-step-set` に月曜でない `--scope-ref`・選択肢に無い `--to` → 1。
21. `ops_cs_step_defs` に `scope = 'week'`・`auto = 'prep_ready'` の行を INSERT するとエラー（`ops_cs_step_week_prep_ready`）。既存の週の行を `auto = 'prep_ready'` に UPDATE してもエラー。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る。期待値を直してよい既存のテストは次だけ（PR に直した所の一覧を書く）:
  - 発信数の補いで変わるもの（上の 7。2・3 の条件に当たることを確かめたもの）
  - 点検に足した 2 行・2 ファイルで変わる `tests_rl13.rs` の `summary_csv_は仕様どおり`（`EXPECTED_SUMMARY` とファイルの一覧）・`stages_file_が無ければ定義の消えたステージは調べない`（ファイルの一覧）・`cli_ops_check`（出力の行数と `EXPECTED_SUMMARY`）
  - 書き出しに足した 2 ファイルで変わる `tests_rl14.rs` の、ファイルの一覧や名前を並べて見るもの（`errors_write_nothing`・`files_start_with_bom` など）
  - 終了コードで変わる 3 つ（上の 7 の「期待値が変わる既存のテスト」）
  - RL08 の既存のテストは変えない（上の 13）
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない。
- 設計役が手元の本物のデータの DB で流し、一斉の接触が外れること、上限を超えた回が `skipped_batches.csv` に出ること、Zoom の無い期間の発信数が HubSpot の通話の数と合うことを確かめる（結果は報告の中だけに書く）。

## やらないこと

- Zoom の部署で絞ること（書き出し役が絞る）。部署の名前をリポジトリに書くこと。
- リストの消化・配布の回の結果を HubSpot の通話で補うこと。
- 架電数（`connected_calls`）を HubSpot の通話で補うこと。
- ステージから作る接触を外すこと。
- 月の目標を作ること。

## 分からないとき

`orca orchestration ask` で設計役に聞く。値（100・2000 など）は [仮] なので、迷ったら書いてある値のまま進めてよい。
