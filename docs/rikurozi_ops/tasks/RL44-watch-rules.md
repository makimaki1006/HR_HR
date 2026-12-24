# RL44: 業務の決まりの「見張り」19 個をモック版に入れる

- ブランチ: `makimaki1006/rl44-watch`（ワークスペースのブランチ）
- 前提: RL14・RL19・RL21・RL22・RL33・RL35・RL40・RL42（マージ済み）。RL43（毎朝の自動実行）と並べて進める
- 決定（2026-12-22 オーナー、暫定）: 業務の決まり R1〜R29 のうち見張り 19 個（R1・R2・R3・R4・R5・R6・R8・R10・R11・R12・R13・R14・R15・R16・R18・R21・R23・R24・R26）の場面・向け先・元のデータ・日数の境目（下の表の「決定」）。HubSpot に項目を作らないこと。データが無いものは「データ待ち」と書き、件数 0 にしないこと。
- 設計役の判断（オーナー未合意）: 書き出しの形（1 つの表・列・向け先ごとの行）、表の「設計役の判断」と書いた境目の既定、月末の見張りの対象の月、R4 の「両方に入った先」の数え方、R8・R24 の一部判定、R15 の割合の分母、R18 の FB の記録の列と取り込み方、受け渡しの口（`extra_deal_properties`）、CS 提案内容メモを記入の有無だけにすること、R5 の受け取りの形。
- 外部サービス: リポジトリのコードはつながない。受け渡しを作るのはリポジトリの外のスクリプト（HubSpot を読むだけ）。
- マイグレーション番号: `0034`（`0033` は RL42）
- 決まり: [`README.md`](README.md)。受け渡しの形: [`data-request.md`](../data-request.md) 3 章

## 目的

決まりを決めただけでは守られているかが分からない。毎朝（一部は毎週・月末）の書き出しに「決まりから外れた取引・人・ユニット」を 1 つの表で出し、向け先（SV・業務管理部・マネージャー・CS・事業部長・ユニット長・経理・管理・オーナー）で絞って見られるようにする。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0034_watch_rules.sql` | 新規。設定 `watch.*` の行と、FB の記録の表 `ops_unit_feedback_records` |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/watch_export.rs` | 新規。見張りの判定・書き出し・FB の記録の取り込み |
| `src/rikurozi_ops/cli.rs` | `export-watch`・`feedback-import` の 2 つのコマンド |
| `src/rikurozi_ops/hubspot_export.rs` | 取引の読む項目に `teian`（記入の有無だけにする）、manifest の任意キー `extra_deal_properties` |
| `src/rikurozi_ops/ingest.rs` | 許可リストに `teian`、`extra.<内部名>` を取り込む |
| `src/rikurozi_ops/pace_export.rs` | 予実の判定を書き出さずに返す `pace_rows`（`export-pace` と同じ設定・判定） |
| `src/rikurozi_ops/stale_export.rs` | `parse_meeting_date` を `pub(crate)` に |
| `src/rikurozi_ops/mod.rs` | `pub mod watch_export;`・`#[cfg(test)] mod tests_rl44;` |
| `src/rikurozi_ops/tests_rl44.rs` | 新規 |
| `docs/rikurozi_ops/data-request.md`・`sheet-howto.md`・`tasks/README.md` | 読む項目・タブ・毎日の流し方 |

## 1. 棚卸し（19 個の状態）

「既存」は前のタスクの数え方・判定をそのまま使うもの、「新規」はこのタスクで作った判定、「データ待ち」は元のデータが受け渡しに無いもの。

| 番号 | 見張り | 向け先 | 頻度 | 状態 | 判定（境目は設定の行） |
|---|---|---|---|---|---|
| R1 | 商談日を過ぎてもアポ日確定のままの BPO の取引 | SV | 毎朝 | 新規 | bpo_リクロジ の今アポ日確定、商談予定日（`scheduled_business_meeting_date`）が見る日より前。商談日の翌営業日から数えて `watch.r1_grace_business_days`（0）を超えたら印。印はアポ獲得者（無ければ担当）に付ける。アポ日確定の取引があるのに商談日がどれにも無いときはデータ待ち（見ていないので 0 件と書かない） |
| R2 | 1次チェック待ちが 2 営業日を超えた取引 | 業務管理部 | 毎朝 | 新規 | 計上パイプラインの今 1次チェック待ち、入った日の翌営業日から 2 営業日を超えたら印（決定） |
| R3 | 成約から 1 営業日たっても CS の担当が空 | マネージャー | 毎朝 | 新規 | CS の案件（RL33）で担当が空、受付から 1 営業日を超えたら印（決定） |
| R4 | 配った回の消化の割合・FS と BPO の両方に入った先 | 事業部長 | 毎朝 | 既存（消化は RL19）＋新規（両方に入った先） | 配ってから 5 営業日を超え、直近 30 日の回で消化の割合が 50% 未満なら印（設計役の判断）。FS（アポ前）と BPO の両方の配った回に同じ会社の取引があれば印 |
| R5 | 毎朝の数の自動実行の成否 | オーナー | 毎朝 | 口だけ（RL43 待ち） | `export-watch --run-status <CSV>` で受け取る。渡さなければデータ待ち、`status` が `ok` 以外の行に印 |
| R6 | アポ日確定なのに担当が BPO のままの取引 | SV | 毎朝 | 新規 | bpo_リクロジ のアポ日確定に入って 1 営業日を超え（設計役の判断）、今の担当がアポ獲得者と同じ人か、担当の部署が BPO |
| R8 | 契約開始日から 3 営業日目を過ぎて初回 MTG が無い | CS・マネージャー | 毎朝 | 新規（一部判定） | 契約開始日を 1 営業日目として 3 営業日目を過ぎ（決定）、MTG（RL41。初回・定期・継続のどれでも、契約開始日より前に開いたものも）が 1 件も無い。初回 MTG のステージを通らずに定期 MTG から記録する案件が多いので、種類は問わない（設計役の判断）。予定日の項目が無い間は一部判定。項目ができたら `watch.r8_schedule_property` に内部名を入れると、「MTG が無く、予定日も無いか予定日を過ぎた」取引だけに印（予定日が先なら待つ。MTG が済んだ取引は予定日が空でも出さない） |
| R10 | 掲載したのに AI の OK の日が無い求人 | CS | 毎朝 | データ待ち | 求人が受け渡しに無い |
| R11 | 応募から 1 営業日たっても一次対応の記録が無い | SV・CS | 毎朝 | データ待ち | 応募が受け渡しに無い |
| R12 | 満了 60 日前を過ぎて継続 MTG が無い | CS・マネージャー | 毎朝 | 新規（RL42 の案を実装） | 動いている CS の案件で、満了日の 60 日前から満了日までで、満了の 180 日前から見る日までに継続 MTG（RL42）が無い。満了日を過ぎた案件は出さない（「動いている」のに満了日を過ぎた案件が多く、満了日が直されていないとみられるため。設計役の判断） |
| R13 | キャンセル発生から 5 営業日たってもキャンセル計上待ちのまま | 経理 | 毎朝 | 新規 | 計上パイプラインの今キャンセル発生かキャンセル計上待ち、キャンセル発生（無ければ計上待ち）に入った日から 5 営業日を超えたら印（決定） |
| R14 | Zoom の発信数と HubSpot の通話の数の差が 20 件以上の人 | ユニット長 | 毎朝 | 既存（RL22 の数え方） | 見る日の 1 日分、発信の通話を人ごとに数え、差が 20 件以上（決定）。見る日の Zoom の通話が 1 件も無いときは、営業日ならデータ待ち（まだ取り込まれていない）、休みの日なら印なし |
| R15 | 商談の録画の結び付けで保留になった割合 | ユニット長 | 毎週 | 新規 | 直近 7 日の録画（RL40）を録画した人のユニットで集計し、保留 ÷（結び付いた＋保留）が 20% を超え（切り捨てずに比べる。`value` は小数 1 桁）、母数 5 以上なら印（設計役の判断） |
| R16 | 満了 90 日前で CS 提案内容メモが空 | CS | 毎朝 | 新規（受け渡しに項目を足す） | 満了日の 90 日前から満了日までで、CS 提案内容メモ（`teian`）が空（決定）。受け渡しに `teian` が届くまでデータ待ち |
| R18 | FB の記録が 0 件のユニット | 管理 | 月末 | 新規（記録の型と取り込み） | 対象の月に動いていたユニットで、その月の FB の記録が 0 件なら印。記録が 1 件も入っていない間はデータ待ち |
| R21 | 予実の遅れ（事業部・ユニット・個人） | ユニット長 | 毎朝 | 既存（RL35 の判定） | `export-pace` と同じ判定の「遅れ」の事業部・ユニット・個人（事業部の行は `export-views` で `all/` にだけ入る） |
| R23 | 大分 BPO のパートナーごとの数の遅れ | SV | 毎朝 | 既存（RL35 の判定を BPO で絞る） | 上の個人の「遅れ」のうち部署が BPO の人 |
| R24 | 同席推奨で同席が決まっていない商談 | ユニット長 | 毎朝 | 新規（一部判定） | アポの自動判定（`apo_ai_grade`）が同席推奨で、商談日が見る日から 7 日以内（設計役の判断）。同席の項目が無い間は全部出す。項目ができたら `watch.r24_attend_property` |
| R26 | 入金の期日を過ぎた取引 | 業務管理部・CS | 月末 | データ待ち | 会計ソフトのデータが受け渡しに無い |

- 印の「担当」: 取引の見張りは担当（対応表の人）に付ける（R1 はアポ獲得者を先に見る）。ユニットの見張りはユニットに付ける。人に付けられない見張り（R3・R4 の両方に入った先・R5）は `all/` だけに出る。
- 見張りが見る範囲: 起点の日が見る日から `watch.recent_days`（90 日）より前の取引・案件は見ない（古い取り残しで表が埋まらないように。設計役の判断）。

## 2. 書き出し（`export-watch`）

```sh
cargo run -q --release --bin rikurozi_ops -- export-watch --as-of <日> --out-dir <作業>/<日>/export/watch [--run-status <RL43 の成否の CSV>] --db <DB>
```

出力: `alerts=N rules_alert=N rules_data_pending=N feedback_rows=N`（件数だけ）。出力先は空のディレクトリ。3 つのファイルを書く（BOM 付き UTF-8）。

| ファイル | 列 | 中身 |
|---|---|---|
| `watch_alerts.csv` | `rule,rule_label,audience,status,scope_type,scope_id,hubspot_deal_id,since_date,value,threshold,days_over,unit,note` | 印 1 つにつき向け先ごとに 1 行（`status` = `alert`）。データ待ちの見張りも向け先ごとに 1 行（`status` = `data_pending`、`note` に足りないデータ）。`audience` で絞れる |
| `watch_summary.csv` | `rule,rule_label,audience,cadence,status,coverage,alerts,period,note` | 見張りごとに 1 行。`status` は `alert`（印あり）・`ok`（印なし）・`data_pending`。データ待ちの `alerts` は空（0 と書かない）。`coverage` は `full`・`partial`（一部判定） |
| `watch_feedback.csv` | `day,target_member_id,issue,next_action` | 取り込んだ FB の記録をそのまま（管理向け） |

- `since_date` は数え始めの日、`value` は測った値、`threshold` は境目、`days_over` は境目を超えた営業日数（日数の見張りでないときは空）、`unit` は `営業日`・`日`・`件`・`%`。
- `export-views` はこの 3 つを他の書き出しと同じに分ける。`watch_alerts.csv` の印は担当の人・ユニットのフォルダにも入る。見出しに `scope_*` の列が無い `watch_summary.csv`・`watch_feedback.csv` は `all/` にだけ入る。データ待ちの行は `scope` が空なので `all/` だけ。
- 営業日: 暦の表（`ops_calendar_days`）の土日・祝日を除く。暦に無い日は土日だけを休みにする。
- 月末の見張り（R18・R26）: 見る日がその月の最後の営業日以降ならその月、前なら前の月を見る。

## 3. 受け渡しの口（項目を設定で足す）

- `teian`（CS 提案内容メモ）を取引の読む項目に足した。本文は個人の情報を含みうるので、変換（`hubspot-convert`）で記入の有無だけにする（空白以外なら `"1"`、空なら null）。本文は DB に入らない。
- HubSpot に項目ができたら（R8 の初回 MTG の予定日・R24 の同席など）、受け渡しのスクリプトが `manifest.json` に任意のキー `extra_deal_properties`（内部名の配列、英小文字・数字・`_`、20 個まで）を書き、その項目を取引の `properties` に入れる。変換は `extra.<内部名>` として通し、取り込みもそのまま入れる。見張りの設定（`watch.r8_schedule_property` など）に同じ内部名を入れると、その見張りは一部判定から全部の判定になる。コードは変えない。
- R10・R11 の設定（`watch.r10_ai_ok_property`・`watch.r11_first_response_property`）は名前を入れても、求人・応募の受け渡しが届くまでデータ待ち。

## 4. FB の記録（R18）

ユニット長の声かけ・1on1・FB を 1 行 1 件で書く入力のタブ（シート）を作り、CSV にして取り込む。

```sh
cargo run -q --release --bin rikurozi_ops -- feedback-import --file <FB の記録の CSV> [--allow-empty] --db <DB>
```

- 見出しは `day,target_member_id,issue,next_action`（日・相手・課題・次の行動）。4 欄とも空にしない。`day` は `YYYY-MM-DD`、`target_member_id` は対応表の `member_id`。
- 流すたびに表を丸ごと入れ替える（シートが正）。対応表に無い人がいればエラーで何も入れない。出力は `rows=N`。
- 行が 0 件（見出しだけ）のファイルはエラーにして、既存の記録を残す（タブの取り違え・空の書き出しで記録が全部消えないように）。本当に全部消すときだけ `--allow-empty` を付ける。
- 相手がその日にどのユニットにも所属していない記録は R18 でどこにも数えられないので、出力の末尾に ` no_unit=N`（0 のときは出さない）を足す。
- 記録の中身はユニット長の評価を含むので、書き出し（`watch_feedback.csv`）は管理向けだけに置く。

## 5. R5（自動実行の成否）の受け取り

RL43 が作る毎朝の自動実行が、成否を CSV（見出し `job,status,finished_at,note`、`status` は `ok`・`failed` など）で残し、`export-watch --run-status <そのファイル>` で渡す。渡さなければ R5 はデータ待ち。RL43 を待たずに口だけ作った。

## 6. 設定（`0034`、[仮]）

`watch.recent_days`（90）・`watch.r1_grace_business_days`（0）・`watch.r2_limit_business_days`（2）・`watch.r3_limit_business_days`（1）・`watch.r4_recent_days`（30）・`watch.r4_batch_age_business_days`（5）・`watch.r4_min_consumption_pct`（50）・`watch.r6_grace_business_days`（1）・`watch.r8_limit_business_days`（3）・`watch.r8_schedule_property`（空）・`watch.r10_ai_ok_property`（空）・`watch.r11_first_response_property`（空）・`watch.r12_due_days`（60）・`watch.r12_window_days`（180）・`watch.r13_limit_business_days`（5）・`watch.r14_min_gap`（20）・`watch.r15_window_days`（7）・`watch.r15_max_pending_pct`（20）・`watch.r15_min_segments`（5）・`watch.r16_due_days`（90）・`watch.r24_upcoming_days`（7）・`watch.r24_attend_property`（空）。

行が無い・形が違うとき（日数は 0〜36500 の整数、内部名は英小文字・数字・`_`）は `export-watch` がエラーで何も書かない。RL44 より前の DB は `init-db` か `run-daily` を 1 回流すと行が入る。

## 7. テスト

`cargo test --lib rikurozi_ops::tests_rl44`。営業日と月末の数え方、見張りごとの印の有無と値（境目のちょうど・超え）、データ待ちの行（件数 0 と書かない）、FB の記録の取り込みと誤り、書き出しの列、設定の誤り、受け渡しの口（`teian` の本文が出ない・`extra.<内部名>` が入る・不正な `extra_deal_properties` で止まる）。値は架空。

## 8. オーナーに見てほしい判断

1. 「設計役の判断」と書いた境目（R4 の 30 日・5 営業日・50%、R6 の 1 営業日、R15 の 20%・母数 5、R24 の 7 日、見る範囲 90 日）。
2. R8 で初回 MTG の種類を問わないこと、R12 で満了日を過ぎた案件を出さないこと。
3. R8・R24 は項目ができるまで一部判定（R8 は予定日を見ない、R24 は同席が決まった商談も出す）。HubSpot に項目を作るかどうか。R8 の予定日は「MTG が無く、予定日も無いか過ぎた」で印にする（MTG が済んだ取引は出さない）。
4. R18 の記録の列（日・相手・課題・次の行動）と、シートを正にして丸ごと入れ替える取り込み方。
5. 取引の印を担当の人・ユニットのフォルダにも入れること（例: R2 の 1次チェック待ちは業務管理部向けだが、担当のメンバーのフォルダにも入る）。
