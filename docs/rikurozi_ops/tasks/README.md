# リクロジ FS・CS データ基盤: 実装タスクの決まり

実装エージェント（MiniMax M4 ほか）に渡すタスク仕様書の置き場所と、実装の決まり。
1 本 ＝ 1 ワークスペース ＝ 1 PR。設計の正は [`docs/architecture/rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md)、技術の決まりは ADR-041（[`architecture-decisions.md`](../../architecture/architecture-decisions.md)）。

## タスクの一覧

| ID | タイトル | 前提 | 外部サービス | マイグレーション |
|---|---|---|---|---|
| [RL01](RL01-db-skeleton.md) | DB の骨組み（スキーマ・マイグレーション・CLI・読み取り専用の query・サンプル） | なし | 触らない | `0001` |
| [RL02](RL02-fs-progress-and-list-consumption.md) | FS の予実・営業日進捗・リストの消化・report | RL01 | 触らない | `0002` |
| [RL03](RL03-file-ingest.md) | ファイルからの取り込み（raw → core、異常・再送の扱い） | RL01 | 触らない | `0003` |
| [RL04](RL04-funnel-derivation-and-call-matching.md) | ステージの記録から出来事を作る・通話の照合 | RL03 | 触らない | `0004` |
| [RL05](RL05-cs-engagement-classification-assignment.md) | CS の案件・案件分類・割り振り | RL04（成約の出来事を使う） | 触らない | `0005` |
| [RL06](RL06-cs-meeting-minutes-followups.md) | CS の MTG・準備・議事データ・宿題タスク | RL05 | 触らない | `0006` |
| [RL07](RL07-recording-deal-linking.md) | 録画と取引の結び付け | RL06、HR_HR PR #577 のマージ（マージ済み。1 月に入れる、2026-12-21 オーナー決定） | 触らない | `0028` |
| [RL08](RL08-list-batches-from-owner-history.md) | 配布の回を取引担当の付け替えの履歴から作る | RL03 | 触らない | `0008` |
| [RL09](RL09-cs-workflow-steps.md) | CS の業務の段階（チェック表と期限） | RL06 | 触らない | `0009` |
| [RL02a](RL02a-consumption-contact-calls.md) | リストの消化にコンタクト経由の架電を数える（RL02 の直し） | PR #606 のブランチに足す | 触らない | なし（`0002` を直す） |
| [RL06a](RL06a-meeting-held-mark.md) | 人が MTG を「実施した」と付ける（RL06 の直し） | RL06 | 触らない | `0010` |
| [RL10](RL10-org-import.md) | 組織の対応表・月の目標・暦を CSV から取り込む | RL01・RL03 | 触らない | `0011` |
| [RL11](RL11-hubspot-export.md) | 受け渡しの HubSpot のファイルを取り込みの形に変換する | RL03 | 触らない | なし |
| [RL12](RL12-zoom-phone-export.md) | 受け渡しの Zoom Phone の通話ログを取り込みの形に変換する | RL03 | 触らない | なし |
| [RL13](RL13-data-check.md) | 取り込んだ本物のデータを点検する（欠け・食い違いの件数と一覧） | RL10 | 触らない | なし |
| [RL14](RL14-summary-export.md) | 月の予実・配布の回・CS の割り振りを CSV に書き出す | RL02＋RL02a・RL16 | 触らない | なし |
| [RL16](RL16-ingest-gap-fixes.md) | 取り込みの補い（許可リスト・定義の消えたステージ・CS の流れの除外・指標の名前） | RL03・RL04 | 触らない | `0012` |
| [RL17](RL17-jan-run-fixes.md) | 本物のデータで通したときに止まった所の直し（NULL の項目・配布の回の書き出しの重さ・設定の確認） | RL14・RL16 | 触らない | `0013` |
| [RL18](RL18-provisional-decisions.md) | 2026-12-19 の仮決定（発信数の補い・一斉の接触と付け替え・仮のチーム・書き出しの説明・終了コード） | RL17 | 触らない | `0014` |
| [RL19](RL19-consumption-by-batch-deals.md) | リストの消化を回の取引から架電を辿って読む（Zoom を入れると書き出しが終わらない所の直し） | RL18 | 触らない | なし |
| [RL20](RL20-batches-csv-member-and-data-from.md) | 配布の回の書き出しに配った相手とリストを足し、データの無い時期の回を外せるようにする | RL19 | 触らない | `0015` |
| [RL21](RL21-export-views.md) | 書き出した CSV を見る人（メンバー・ユニット・全体）ごとに分ける（見せ分け） | RL20 | 触らない | なし |
| [RL22](RL22-export-calls-check.md) | 架電数の照合（Zoom と HubSpot の差）を人・ユニット・部署ごとに書き出す | RL20 | 触らない | `0016` |
| [RL23](RL23-export-stale-deals.md) | ステータスの更新漏れの候補（アポのあと商談の結果が無い取引）を書き出す | RL20 | 触らない | `0017` |
| [RL24](RL24-run-daily.md) | 毎日の受け渡しを決まった順に取り込み、取り込んだ期間を台帳に残して抜けを止める | RL20 | 触らない | `0018` |
| [RL25](RL25-meeting-levels-and-notes.md) | 商談の数を決裁者・決裁者以外・役職不明に分けて書き出す。回の列の数え方を `metrics.csv` に足す | RL20 | 触らない | `0019` |
| [RL26](RL26-old-batches-breakdown.md) | 古いリストの回を消化の主の表から外し、その月に使った回を内訳として書き出す | RL25 | 触らない | `0020` |
| [RL27](RL27-stale-recent-days.md) | 更新漏れの候補を直近の日数（既定 90 日）に絞る | RL23 | 触らない | `0021` |
| [RL28](RL28-views-members-with-rows.md) | 見せ分けを行のある人だけにし、架電数の照合を管理向けだけにする | RL21・RL22 | 触らない | `0022` |
| [RL29](RL29-meeting-level-input-note.md) | 商談の役職の内訳に、商談属性の入力が始まった月を注記する | RL25・RL26 | 触らない | なし |
| [RL30](RL30-batches-mismatch-note.md) | 配った回の表に、範囲と今月の予実と合わない理由を注記する | RL25・RL26・RL29 | 触らない | なし |
| [RL31](RL31-unit-members-wide.md) | ユニットのフォルダに、配下のメンバーを列に並べた横長の表を出す | RL21・RL28 | 触らない | なし |
| [RL32](RL32-views-overview.md) | 見る人ごとのフォルダに、主な数だけのまとめを出す | RL31 | 触らない | なし |
| [RL33](RL33-cs-flow-export.md) | CS の流れをシートまで通す（案件の一覧・段階の進み・期限切れ・議事と宿題の状態） | RL05・RL06・RL06a・RL09・RL21・RL28 | 触らない | `0024` |
| [RL34](RL34-apo-yomi-quality.md) | アポとヨミの質の内訳（アポのランク・アポの自動判定の区分・ヨミの区分）を書き出す | RL25 | 触らない | `0023` |
| [RL35](RL35-pace-alerts-and-benchmarks.md) | 予実の遅れの印と、メンバーが自分の数と比べる値（部署の中央・上位 4 分の 1）を書き出す | RL14・RL21・RL28 | 触らない | `0025` |
| [RL36](RL36-run-daily-cs.md) | 毎日の取り込み（`run-daily`）に CS の分類と MTG の取り込みを入れる | RL05・RL06・RL24 | 触らない | なし |
| [RL38](RL38-jan-scope-narrowing.md) | 業務フローのレビューで決まった 1 月の絞り込み（貼る範囲・比べる値・CS の期限・アポの数え方） | RL21・RL28・RL33・RL35・RL37 | 触らない | `0027` |
| [RL39](RL39-meeting-won-counting.md) | 商談・成約の数え方を営業KPI にそろえる（再商談・直接作った取引・継続と再契約） | RL04・RL16・RL25・RL38 | 触らない | `0029`・`0032`（RL39b） |
| [RL40](RL40-meeting-handoff-import.md) | 録画と会議の案内の受け渡しを取り込む（RL07 の結び付けを本物のデータで流す） | RL07 | 触らない（受け渡しのファイルを読むだけ） | `0030`・`0036`（RL40c） |
| [RL41](RL41-cs-results-and-regular-meetings.md) | CS の応募〜採用の数を取引の項目から取り込み、定期 MTG を定期1〜11 まとめて数える | RL06・RL11・RL33・RL38 | 触らない（受け渡しのファイルを読むだけ） | `0031` |
| [RL42](RL42-renewal-meetings-and-expiration.md) | 継続 MTG をヨミ 4 段に初めて入った時点で数え（契約の回ごとに 1 件）、契約満了日を取り込む | RL06・RL11・RL33・RL38・RL41 | 触らない（受け渡しのファイルを読むだけ） | `0033` |
| [RL44](RL44-watch-rules.md) | 業務の決まりの見張り 19 個を 1 つの表（向け先で絞れる）に書き出し、FB の記録を取り込む | RL14・RL19・RL21・RL22・RL33・RL35・RL40・RL42 | 触らない（受け渡しのファイルを読むだけ） | `0034` |
| [RL45](RL45-renewal-carry-over.md) | 満了のあとに別の取引として作った継続を、元の契約の継続として数える | RL42・RL44 | 触らない | `0035` |

- RL02 と RL03 は RL01 のマージ後に並べて進められる。RL04 からは RL04 → RL05 → RL06 → RL07 の順（前のタスクのサンプルと出来事を使う）。RL07 の前提の HR_HR PR #577 はマージ済みで、1 月に入れる（2026-12-21 オーナー決定）。RL08 は RL03 のあと、RL04〜RL07 と並べて進められる。RL09 は RL06 のあと、RL07 と並べて進められる。
- [仮] と書いた値（進め方の型・割り振りの重み・配布の件数・回の結果を見る日数など）は、`ops_settings` などの表の行で持ち、コードに書かない。オーナーの業務に合わせて後で行を変えて直す前提。

### モック版の完了条件（PR #602 レビュー 直-1）

RL01〜RL09 がすべてマージされたら、**1 つの DB で** 次を通して流し、各段の出力が各仕様書の受け入れ条件と同じになることを確かめる（設計役が流し、結果を設計 §10 に書く）:
`load-sample` → `ingest`（RL03 の batch1〜3、RL04〜RL06・RL08 の jsonl）→ `derive-events` → `match-calls` → `detect-batches` → `report`（RL02）→ `cs-sync` → `cs-classify` → `cs-status` → `cs-suggest` → `cs-meetings-sync` → `cs-meeting-add`〜`cs-followup-set` → `cs-steps` → `load-sample-rl07` → `link-recordings`。
これはモック版（架空のデータ）の完了条件。本番のデータでの照合（既存の画面の数字と合うか。設計 §1.1）は、§9 の承認のあとの別のタスク。
- 本物のデータ（2026-12-18 オーナー決定）: 読み取り専用の鍵は発行しない。HubSpot・Zoom のデータは HR_HR を操作している別のセッションがファイルにして出し、rikurozi_ops はそのファイルを変換して取り込む（RL11・RL12）。rikurozi_ops のどのタスクも HubSpot・Zoom の API を呼ばない。受け渡しの形と依頼文の案は [`../data-request.md`](../data-request.md)。読む期間は 2026-09-01 から（受け渡しの側が `manifest.json` に書く）。
- どのデータを入れるか・後にするか・持たないかは設計 §6.0・§6.10。応募・面接・内定・採用の数は HubSpot の取引の項目（`oubo`・`mensetu`・`naite`・`syoudaku`）が元で、受け渡しから今の値と変更履歴を取り込む（RL41）。別の Turso（`consulting_snapshot`）はその日々の控えで、読まない。

## 1 月の進め方（2026-12-18 決定の道筋）

決定は [`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5。画面（RL15）は 2 月以降で、仕様書はまだ無い。

### 依存と並べて進められる組

| 波 | タスク（どれも並べて進められる） | 待つもの |
|---|---|---|
| 第 1 波 | RL02a（PR #606 のブランチに足す）・RL06a・RL09・RL10・RL11・RL12・RL16 | なし（RL01・RL03〜RL06・RL08 はマージ済み） |
| 第 2 波 | RL13（RL10 のあと）・RL14（RL02＋RL02a と RL16 のあと） | 第 1 波のうち括弧の中のもの |
| 第 3 波 | RL17（2026-12-19 の本物のデータの通しで見つかった直し） | なし（第 2 波はマージ済み） |
| 第 4 波 | RL18（2026-12-19 の仮決定） | RL17 |
| 第 5 波 | RL21・RL22・RL23・RL24（1 月のモック版の書き出しと毎日の流し方） | なし（RL20 はマージ済み） |
| 第 6 波 | RL25（第 5 波と並べて進められる）→ RL26（RL25 のあと） | 2026-12-19 のオーナーの答え（jan-mock-plan §5 の項目 19〜22） |
| 第 7 波 | RL27・RL28・RL29（3 本とも並べて進められる） | なし（第 6 波はマージ済み。2026-12-19 のオーナーの答え、jan-mock-plan §5 の項目 23〜26） |
| 第 8 波 | RL30・RL31（並べて進められる）→ RL32（RL31 のあと） | なし（第 7 波はマージ済み。2026-12-19 のオーナーの答え、jan-mock-plan §5 の項目 27〜30） |
| 流れを通す追加 | RL33・RL34・RL35（3 本とも並べて進められる） | なし（2026-12-19 のオーナーの方針「抜け漏れがあっても流れを最後まで通す」） |
| 毎日の流れへ | RL36 | なし（2026-12-20 のオーナー決定「CS の分類と MTG の取り込みを run-daily に入れる」） |
| 1 月の絞り込み | RL38・RL07（実装中 → PR #659）（並べて進められる。共通ファイルは 1 行ずつ） | なし（2026-12-21 オーナー決定。RL07 の前提の PR #577 はマージ済み、1 月に入れる） |
| 数え方の突き合わせ | RL39（RL40 と並べて進められる。共通ファイルは 1 行ずつ） | なし（2026-12-21 オーナー決定。11 月の突き合わせのあとの 3 つ） |
| 後 | RL15（2 月以降） | |

- 第 1 波のマイグレーション番号は重ならない（RL06a `0010`・RL10 `0011`・RL16 `0012`。RL09 は予約済みの `0009`）。番号の小さいものが後からマージされても、`migrate` は当たっていない番号を名前の順に当てる。
- 第 1 波で同じファイルを触るのは共通ファイル（`mod.rs`・`db.rs` の `MIGRATIONS`・`cli.rs`）だけ。決まりどおり 1 行ずつ足し、衝突したら rebase して足し直す。
- RL16 は `ops_v_member_daily_metrics` を作り直す（`0012`）。RL14 の期待値は RL16 のあとの数（契約種別 `CS-` の取引を外した数）。
- RL09 は RL06a・RL16 が無くても動く（あれば実施と契約開始日が入る）。
- 第 5 波の 4 本は互いを待たない。マイグレーション番号は RL22 `0016`・RL23 `0017`・RL24 `0018`（RL21 は無し）。同じファイルを触るのは共通ファイルだけで、4 本とも `mod.rs`（`pub mod` と `#[cfg(test)] mod tests_rlNN;` の 2 行）と `cli.rs`（分岐と `USAGE` の 1 行）、RL22〜RL24 は `db.rs` の `MIGRATIONS` に 1 行。RL22 は `check.rs` の `flag_of` を `pub(crate)` にする 1 か所も触る（ほかのタスクは `check.rs` を触らない）。RL24 は `cli.rs` の定数 `DEFAULT_MIN_CALLS`・`DEFAULT_PROVISIONAL_FROM` を `pub(crate)` にする（値は変えない。ほかのタスクはこの 2 行を触らない）。README はどのタスクも触らない（毎日の流し方の節は設計役が書いた）。
- RL21 は列（`scope_type`/`scope_id`・`member_id`）で分けるので、RL22・RL23 の書き出しも、どちらが先にマージされてもコードを変えずに分けられる。RL24 は書き出しを流さないので、RL21〜RL23 と独立。
- 第 6 波: RL25 と RL26 は `summary_export.rs`（`FILE_NAMES`・`metrics.csv` の行）と `tests_rl18.rs` の同じテストを触るので、RL26 は RL25 のマージのあとに始める。第 5 波（RL21〜RL24）とは `summary_export.rs` を共有しない（RL21〜RL24 はこのファイルを触らない）ので、RL25 は第 5 波と並べて進められる。共通ファイルは決まりどおり 1 行ずつ（RL25 `0019`・RL26 `0020`）。RL25・RL26 の新しいファイル（`meetings_level.csv` は `scope_type`/`scope_id`、`batches_old.csv` は `member_id`）は、RL21 の列の決まりでそのまま人・ユニットごとに分かれる。
- 第 7 波の 3 本は互いを待たない。触るコードのファイルが重ならない（RL27 は `stale_export.rs`、RL28 は `views_export.rs` と `tests_rl21.rs`、RL29 は `summary_export.rs`）。共通ファイルは決まりどおり 1 行ずつ: 3 本とも `mod.rs`（`#[cfg(test)] mod tests_rlNN;` の 1 行）、RL27・RL28 は `db.rs` の `MIGRATIONS` に 1 行（RL27 `0021`・RL28 `0022`）。`cli.rs` はどれも触らない。
- 第 8 波: RL30 と RL31 は触るコードのファイルが重ならない（RL30 は `summary_export.rs` と `tests_rl29.rs` の定数 1 つ、RL31 は `views_export.rs` と新しい `views_wide.rs`）。RL32 は RL31 が `pub(super)` にした `views_export.rs` の型と、RL31 が足した呼び出しの場所を使うので、RL31 のマージのあとに始める。RL32 と RL30 は重ならない。共通ファイルは `mod.rs` だけ（RL30 は `#[cfg(test)] mod tests_rl30;` の 1 行、RL31・RL32 は `mod views_wide;`・`mod views_overview;`（`pub` を付けない）とテストの 2 行）。マイグレーション・`cli.rs`・`db.rs` はどれも触らない。RL31・RL32 の新しいファイル（`members_wide.csv`・`overview.csv`）は `export-views` が書く出力で、`export-views` の入力の列の決まり（RL21）は変えない。
- マイグレーション `0026` は、決定 11 の比べ方の直し（契約種別の半角の空白を無視する。タスクの番号なし、2026-12-20）が使った。`0027` は RL38 が使った。RL07 は `0028`（予約していた `0007` は使わない）。`0029` は RL39 が使った。`0030` は RL40 が使った。`0031` は RL41 が使った。`0032` は RL39b（RL39 の細部のオーナー決定）が使った。 `0036` は RL40c（時刻が分からない案内の回の印）が使った。次のタスクは `0033` から。
- マイグレーション `0033` は RL42 が使った。`0034` は RL44 が使った。`0035` は RL45 が使った。次のタスクは `0036` から。
- 組織の対応表と月の目標は、モック版の形が固まるまで仮の 1 チーム（RL18）。第 5 波はどれも DB の所属（`ops_unit_memberships`）から人・ユニットを決めるので、対応表を `org-import` で入れ替えればコードを変えずに本当のユニットで分かれる。

### 1 月の流し方（本物のデータ。手元で人が流す）

```sh
# 1. 受け渡しのファイルを変換して取り込む（data-request.md 5 章）
cargo run -q --bin rikurozi_ops -- hubspot-export --in <受け渡し>/hubspot --out data/rikurozi_ops/jsonl/<日>-hubspot.jsonl
cargo run -q --bin rikurozi_ops -- zoom-export --in <受け渡し>/zoom --out data/rikurozi_ops/jsonl/<日>-zoom.jsonl
cargo run -q --bin rikurozi_ops -- ingest --file data/rikurozi_ops/jsonl/<日>-hubspot.jsonl
cargo run -q --bin rikurozi_ops -- ingest --file data/rikurozi_ops/jsonl/<日>-zoom.jsonl
# 2. 対応表・目標・暦（RL10。対応表の CSV は手元にだけ置く）
#    対応表がまだ無い間（2026-12-19 仮決定）は、担当者の一覧から仮の 1 チームの CSV を作って渡す（RL18）
# cargo run -q --bin rikurozi_ops -- org-provisional --owners <受け渡し>/hubspot/hubspot_owners.csv --zoom-users <受け渡し>/zoom/zoom_phone_users.csv --out-dir <対応表のディレクトリ>
cargo run -q --bin rikurozi_ops -- org-import --dir <対応表のディレクトリ>
cargo run -q --bin rikurozi_ops -- resolve-members
cargo run -q --bin rikurozi_ops -- calendar-fill --from 2026-09 --to 2027-01 --holidays <祝日の CSV>
# 3. 出来事・照合・配布の回・CS
cargo run -q --bin rikurozi_ops -- derive-events
cargo run -q --bin rikurozi_ops -- match-calls
cargo run -q --bin rikurozi_ops -- detect-batches
cargo run -q --bin rikurozi_ops -- cs-sync
# 3b. 録画と取引の結び付け（RL40・RL07。受け渡しは data-request.md 7 章）
cargo run -q --bin rikurozi_ops -- meetings-import --recordings <受け渡し>/zoom_meetings --invitations <受け渡し>/hubspot_invitations
cargo run -q --bin rikurozi_ops -- link-recordings
# 4. 点検（RL13）→ 人が見て対応表・決まりの表を直す → 3 からやり直す
cargo run -q --bin rikurozi_ops -- ops-check --from 2026-09-01 --to <日> --out-dir data/rikurozi_ops/check-<日> --stages <受け渡し>/hubspot/hubspot_stages.csv
# 5. 集計の書き出し（RL14）→ シートに貼る
#    RL20 より前に作った DB は、先に init-db を 1 回流して設定の行を入れる
# cargo run -q --bin rikurozi_ops -- init-db
cargo run -q --bin rikurozi_ops -- export-summary --month <YYYY-MM> --as-of <日> --out-dir data/rikurozi_ops/summary-<日>
```

`--db` を省くと既定の `data/rikurozi_ops/` の DB を使う（RL01）。本物のデータから作ったファイル・数は、PR・Issue・コミットに貼らない。

2026-12-19 に本物のデータ（HubSpot の分だけ）で通したときの注意:

- `cargo run` に `--release` を付ける（変換・取り込み・出来事の作成はデバッグビルドだと何倍も遅く、メモリも多く使う）。本物のデータから作る DB・JSONL・CSV は、`data/rikurozi_ops/` かリポジトリの外に置く（下の「置き場所」の表。外に置くときは `--db`・`--out`・`--out-dir` に外の場所を渡す）。
- `--db` はサブコマンドの **後** に書く（`rikurozi_ops derive-events --db <DB>`）。`--now` はどこに書いても取り除かれるが、サブコマンドの前に書くと分かりやすい。
- Zoom の分が無いと、発信数・架電数（`calls`・`connected_calls`）とリストの消化の「架電した取引」は 0 になる（どちらも Zoom の通話だけを数える。RL02・RL02a・RL16）。`match-calls` も 0 件。RL18 のあとは、発信数だけ HubSpot の外向きの通話で補う（どちらから出したかは書き出しの `calls_source.csv`）。
- 組織の対応表が無いときは、HubSpot の担当者 1 人を 1 メンバー・全員を 1 つの仮のユニットにした CSV で `org-import` すれば先へ進める。メンバー・ユニットの数はその仮の形の数になる（RL18 の `org-provisional` で作れる。対応表と目標はモック版の形が固まるまで現場に頼まない、2026-12-19 仮決定）。仮のチームは HubSpot の担当者を全員メンバーに入れるので、取引のコンサル担当がいれば CS の割り振り（RL05）は「割り振り済み」に数え、成約の時点でコンサル担当が入っていた案件は割り振りまで 0 日になる（2026-12-19 の 4 回目の通しで確かめた。担当が CS の人かは区別しない）。仮のチームでは全員が `department = fs` なので、割り振りの候補（`cs-suggest`）は 1 人も出ない。CS の割り振りの数は、対応表で CS の人を分けるまで意味を持たない。
- `detect-batches` は取引の項目に NULL の値があると止まり、`export-summary` は配布の回が多いと終わらない（直しは [RL17](RL17-jan-run-fixes.md)）。RL17 が入るまでは、`detect-batches` の前に `ops_deal_properties` の `hs_object_source`・`hs_object_source_detail_1` の NULL の行を消し、集計は `query` でビュー（`ops_v_member_daily_metrics` など）と `cs-status` を読む。
- Zoom の分も入れると `export-summary` の `batches.csv`（リストの消化）が終わらなかったが、[RL19](RL19-consumption-by-batch-deals.md) で直った（手元の本物のデータで 1 か月 40 秒前後）。
- `batches.csv` には、受け渡しの期間より前に配った回も出る（配布の回は数年前からの付け替えの履歴で作るが、架電は期間の分しか無い）。その行の `deals_called` は実際より少なく出る。2026-12-19 のオーナーの答え（仮）は「主の表からは外し、使ったことは内訳で残す」（jan-mock-plan §5 の項目 22）。[RL26](RL26-old-batches-breakdown.md) で設定の既定が `2026-09-01` になり、外した回のうちその月に架電した回が `batches_old.csv` に出る。RL26 が入る前に外すなら、DB の設定 `list_batch.export_from` を期間の始まりにする（`sqlite3 <DB> "UPDATE ops_settings SET value = '<期間の始まり>' WHERE key = 'list_batch.export_from'"`。RL26 の前の既定は空で外さない。RL26 のあとは、`init-db` で既定が空の DB も `2026-09-01` になる。`rikurozi_ops query` は読み取り専用で変えられない）。RL20 より前に作った DB は、外すかどうかによらず、書き出しの前に `init-db` を 1 回流す（`export-summary` は読み取り専用で開き、マイグレーションを当てない。設定の行が無いと、設定が空のままでも「設定 list_batch.export_from が無い」で止まる。上の `UPDATE` も行が無いと 0 行で黙って終わる）。RL20 で `batches.csv` の後ろに、配った相手（`member_id`）とリスト（`list_key`）の列が付いた。

### 毎日の流し方（RL21〜RL24 のあと。案）

毎日の受け渡し（[`../data-request.md`](../data-request.md) 6 章）が届いたら、同じ DB に足していく。1〜4 は `run-daily`（RL24）が 1 回で流す。RL36 のあとは、CS の案件（`cs-sync`）に続けて、CS の分類（`cs-classify` と同じ）と MTG の取り込み（`cs-meetings-sync` と同じ）も流す。シートの作り方と貼り方は [`../sheet-howto.md`](../sheet-howto.md)。

```sh
# 1〜4 を 1 回で（<日> は受け渡しの until。抜けがあれば止まる）
cargo run -q --release --bin rikurozi_ops -- run-daily --hubspot <受け渡し>/hubspot --zoom <受け渡し>/zoom --work-dir <作業>/<日> --org-provisional --holidays <祝日の CSV> --stages <受け渡し>/hubspot/hubspot_stages.csv --db <DB>
# 点検の結果（<作業>/<日>/check-<日>/summary.csv）を見て、欠けが大きければ貼る前に直す
# 5. 書き出し（同じ親の下の別々の空のディレクトリへ）
cargo run -q --release --bin rikurozi_ops -- export-summary --month <YYYY-MM> --as-of <日> --out-dir <作業>/<日>/export/summary --db <DB>
cargo run -q --release --bin rikurozi_ops -- export-calls-check --month <YYYY-MM> --as-of <日> --out-dir <作業>/<日>/export/calls_check --db <DB>
cargo run -q --release --bin rikurozi_ops -- export-stale --as-of <日> --out-dir <作業>/<日>/export/stale --db <DB>
# CS の流れ（RL33）。分類と MTG は run-daily が流す（RL36 のあと。前は cs-classify・cs-meetings-sync を手で流していた）
cargo run -q --release --bin rikurozi_ops -- export-cs --as-of <日> --out-dir <作業>/<日>/export/cs --db <DB>
# アポとヨミの質（RL34）・予実の遅れの印と比べる値（RL35）
cargo run -q --release --bin rikurozi_ops -- export-quality --month <YYYY-MM> --as-of <日> --out-dir <作業>/<日>/export/quality --db <DB>
cargo run -q --release --bin rikurozi_ops -- export-pace --month <YYYY-MM> --as-of <日> --out-dir <作業>/<日>/export/pace --db <DB>
# 業務の決まりの見張り（RL44）。RL43 の成否の CSV があれば --run-status で渡す（無ければ R5 はデータ待ち）
cargo run -q --release --bin rikurozi_ops -- export-watch --as-of <日> --out-dir <作業>/<日>/export/watch --db <DB>
# 6. 見る人ごとに分けて、views/ の下だけをシートに貼る
cargo run -q --release --bin rikurozi_ops -- export-views --in-dir <作業>/<日>/export --as-of <日> --out-dir <作業>/<日>/views --db <DB>
```

- 対応表が届いたら `--org-provisional` を `--org-dir <対応表のディレクトリ>` に替える（RL10）。
- 商談・成約の数え方（RL39、2026-12-21 オーナー決定）: 商談は段の外から入った記録だけを数え、同じ取引の同じ月は 1 件（再商談を数える）。商談済リード・新 商談実施済リードからアポを通らずに商談パイプラインへ戻った記録も、段の外から入ったとみなす。作成時の記録（作成時刻から 60 秒以内の最初の記録。60 秒は決まった値）は数えない（ヨミ・受注の段で直接作った取引は商談にもヨミにも、受注の段で作った取引は成約にも数えない）。継続契約・再契約（頭に「FS - 」の付いた再契約を含む）の成約は `won` から外して `won_renewal.csv` に出す。細部も 2026-12-21 オーナー決定（RL39b）。設定は `funnel.meeting_held_count`（`entry_month`／今までの作りは `rule`）・`funnel.skip_created_stage`（`meeting_held,yomi,won`／空で外さない）・`funnel.fs_renewal_contract_types`（`継続契約,再契約,FS - 再契約`／空で外さない）。RL39 より前に作った DB は、`init-db`（か `run-daily`）のあと `derive-events` を流し直すまで、出来事は前の数え方のまま（成約から継続・再契約を外すのはビューなので、すぐ効く）。
- 1 月の絞り込み（RL38、2026-12-21 オーナー決定）: `export-views` は既定でメンバーのフォルダを作らない（`views.member_folders` = `0`）。比べる値（`benchmarks.csv`）は既定で見出しだけ（`benchmark.enabled` = `0`）で、部署は部署分けの表から取る（`benchmark.department_source` = `table`）。`export-cs` は既定で段の期限・期限切れ・準備・議事・宿題の列と `cs_steps.csv` を出さない（`cs_export.step_deadlines` = `0`）。どれも `ops_settings` の行を `1`（部署は `org`）にすれば前の作りに戻る。RL38 より前に作った DB は、`run-daily` か `init-db` を 1 回流すと行が入る（`benchmark.enabled` は `0025` の既定 `1` のままの DB だけ `0` になる）。
- 部署分けの表（管理が作る FS・BPO・CS の 3 区分。現場には頼まない）が届いたら、次で入れてから `benchmark.enabled` を `1` にする。表は手元にだけ置く（コミットしない）。CSV は見出し `source,external_id,department`（`source` は `member`・`hubspot_owner`・`zoom_phone_user`、`department` は `fs`・`bpo`・`cs`）。流すたびに表が丸ごと入れ替わる。対応表に無い ID の行は飛ばし、`unresolved=` に数える。表は取り込んだ時点の `member_id` で持つので、**組織の対応表を入れ直したら（`org-import`）、部署分けの表も流し直す**。`export-pace` は比べる値を出し部署を表から取るとき、出力の末尾に `not_in_table=N table_stale=N`（この月の人のうち表に無い人の数・表の人のうち今の対応表にいない人の数。件数だけ、RL38b）を足す。`table_stale` が 0 でなければ流し直す。対応表に HubSpot・Zoom のどちらの ID も無い人を `member,<member_id>,…` で表に入れると、流し直しても `table_stale` に数えられ続ける（`org-import` は ID の無い人も受け付けるため）。その人の分は流し直しの目安から外して読む。`export-cs` は段の期限を出さないとき `open_steps=-` と出す（数えていないので 0 と見せない）。

```sh
cargo run -q --release --bin rikurozi_ops -- benchmark-departments --file <部署分けの表の CSV> --db <DB>
sqlite3 <DB> "UPDATE ops_settings SET value = '1' WHERE key = 'benchmark.enabled'"
```
- `<作業>` はリポジトリの外か `data/rikurozi_ops/`。`views/index.csv` と `export/` は共有しない（全員の行や名前が入る）。
- 抜けの確かめは、`run-daily` が書く台帳（RL24 の `ops_handoff_imports`）にある期間とだけ比べる。台帳の無い DB（「1 月の流し方」で作った DB）で最初に流す `run-daily` は、前回が分からないので抜けを確かめない。最初の回の `since` が、前に手で取り込んだ期間の終わりの翌日以前になっているかを人が見る。
- 仮のチーム（`--org-provisional`）の所属は、`org-provisional` の既定と同じ `2020-01-01` から始まる。「1 月の流し方」で作った DB に流しても所属は変わらない。
- `run-daily` は DB を書き込みで開いてマイグレーションを当てる。`run-daily` を通さずに書き出すときは、RL22・RL23・RL27・RL28・RL33・RL35 の設定の行を入れるため、先に `init-db` を 1 回流す（RL27・RL28 のあとは、`stale.recent_days`・`views.manage_only_files` の行が無いと `export-stale`・`export-views` が止まる。RL33 のあとは `cs_export.recent_days` の行が無いと `export-cs` が止まる）。
- 架電数の照合の境目（`calls_check.min_calls`）・更新漏れの日数（`stale.meeting_grace_days`・`stale.no_date_days`、RL27 のあとは `stale.recent_days`）・管理向けだけに置くファイル（RL28 のあとは `views.manage_only_files`）は [仮] の設定。変えるときは `list_batch.export_from` と同じく `sqlite3` で `ops_settings` を直す。

---

## 実装エージェントの決まり

返答・コミットメッセージ・PR・コードのコメントは日本語（識別子・コマンドは英語のまま）。

### 最初に読むもの（この順）

1. 渡されたタスク仕様書 `docs/rikurozi_ops/tasks/RLxx-*.md`
2. 設計 `docs/architecture/rikurozi-ops-data-foundation.md`（スキーマの正）
3. ADR-041（`docs/architecture/architecture-decisions.md` の末尾）
4. リポジトリ直下の `AGENTS.md`（HR_HR 全体の決まり）

HR_HR は大きい。**タスクの「触るファイル」以外は読まなくてよい**（仕様書が名指しした既存のファイルは読むだけ読む）。

### 絶対にしないこと

1. **外部サービスに書き込まない・読まない**: HubSpot・Zoom・Google Workspace・Slack・MiniMax・Gemini など。ネットワークに出るコードを書かない（仕様書に書かれていれば別）。
2. **秘密情報をコミットしない**: API キー・トークン・パスワード・`.env`。
3. **実在のデータを書かない**: HR_HR は GitHub で **公開** されている。サンプル・テストは架空の値だけ（社名は `株式会社サンプル物流`、人名は `サンプルA` のように）。実在の人名・社名・電話番号・メールアドレス・社内の数字を書かない。
4. **仕様にないことを決めない**: 仕様書・設計に無いこと、食い違うことに当たったら、もっともらしい答えで埋めずに質問として残す（下の「分からないとき」）。
5. **「触るファイル」以外を変えない**。直した方がよい所を見つけたら PR の「気づいたこと」に書くだけにする。既存の HR_HR のコード（`src/crm`、`src/handlers` など）は変えない。
6. **アプリにつながない**: `src/main.rs`・`build_app`・ルーター・起動処理・`Dockerfile`・CI のワークフローを変えない。
7. **自分でマージしない**。`main` に直接 push しない。force push しない。
8. **依存（crate）を足さない**。使ってよいのは `Cargo.toml` に既にあるもの（`rusqlite`・`serde`・`serde_json`・`chrono`・`anyhow`・`tempfile`・`unicode-normalization` など）。足したいときは PR で理由を書いて質問する。

### 道具とコマンド

- 書式: `cargo fmt -- --check`（CI と同じ。通ること）
- テスト: `cargo test --lib rikurozi_ops`（自分のタスクの分）、最後に `cargo test --lib` を 1 回（全体）
  - 既存の main に、日付によって落ちるテストが 2 本ある（このタスクと無関係。落ちたテストの名前を PR に書く）。それ以外が落ちたら直す。
- Clippy: `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない
- CLI: `cargo run --bin rikurozi_ops -- <サブコマンド> ...`
- CLI の終了コード: 成功は 0。引数を読む段階で止まるもの（引数の不足・知らない引数・整数として読めない値）は 2。読んだあとの値の検査（日付の形・選択肢）とデータの誤り（DB・ファイル・中身）は 1（RL01・RL05・RL06 の決まり。2026-12-19 RL18 で全部のサブコマンドをこれに揃える。設計役の案）
- DB は `rusqlite`（同期）。ORM は使わない。

### 置き場所

| もの | 場所 |
|---|---|
| ライブラリ | `src/rikurozi_ops/`（`mod.rs` に `pub mod xxx;` を足す） |
| マイグレーション | `src/rikurozi_ops/migrations/NNNN_名前.sql`（番号は仕様書が決める）。`src/rikurozi_ops/db.rs` の `MIGRATIONS` に 1 行足して `include_str!` で埋め込む |
| サンプル | `src/rikurozi_ops/fixtures/`（架空の値だけ。追跡する） |
| テスト | 各ファイルの `#[cfg(test)] mod tests`、またはタスクごとの `src/rikurozi_ops/tests_rlxx.rs`（仕様書が決める） |
| CLI | 中身は `src/rikurozi_ops/cli.rs`（`cli::run`。サブコマンドを 1 つずつ足す。既存のサブコマンドは変えない）。`src/bin/rikurozi_ops.rs` は `--now` を決めて `cli::run` を呼ぶだけで、変えない |
| 手元の DB・取り込みのファイル | `data/rikurozi_ops/`（コミットしない。`.gitignore` 済み）またはリポジトリの外。本物のデータから作った JSONL・DB・CSV は、リポジトリの中のほかの場所に置かない |

### コードの決まり

- 時刻 `*_at` は UTC の `YYYY-MM-DDTHH:MM:SSZ`、業務日 `*_date` は日本時間の `YYYY-MM-DD`。
- **現在時刻をライブラリで取らない**。`chrono::Utc::now()` を呼んでよいのは `src/bin/rikurozi_ops.rs` の入口だけ（`--now` が渡されなかったとき）。ライブラリの関数は時刻を `&str` で受け取り、`time::parse_utc` で形を検査する（形が違えばエラー）。
- 接続したら必ず `PRAGMA foreign_keys = ON`。
- 外に出る処理（DB への読み書き）と、純粋な計算（判定・変換）は分ける。純粋な計算は DB を使わない単体テストで確かめる。
- 既存のマイグレーションファイルは書き換えない（マージ前の自分のタスクのファイルは除く）。
- エラー・ログに入力の本文や個人情報を出さない（理由コードと ID だけ）。

### 共通ファイル（複数のタスクが触る）の扱い

次の 3 か所は、各タスクが **自分の分を 1 か所ずつ足すだけ** にする。並べ替え・書き直しはしない。

- `src/rikurozi_ops/mod.rs`: `pub mod xxx;` を 1 行
- `src/rikurozi_ops/db.rs` の `MIGRATIONS`: `("000N_name", include_str!("migrations/000N_name.sql"))` を 1 行（番号の順に並べる）
- `src/rikurozi_ops/cli.rs`: サブコマンドの分岐を足す（既存の分岐は変えない）

ほかのタスクが先にマージされて衝突したら、`origin/main` に rebase して自分の 1 行を足し直す。

### ブランチ・コミット・PR

- ブランチ: `task/RLxx-短い英語`（例 `task/RL01-db-skeleton`）。`origin/main` から切る。
- コミット: 小さく分ける。1 行目は `種類(rikurozi_ops): 何をしたか`（種類は `feat` / `fix` / `test` / `docs` / `chore`）。
- PR は 1 タスク 1 本。タイトルは `RLxx: 仕様書のタイトル`。本文:
  1. 何をしたか
  2. 受け入れ条件ごとの確かめ方と結果（実際に流したコマンドと出力の要点）
  3. やらなかったこと
  4. 質問（分からなかったこと）
  5. 気づいたこと
- 「触るファイル」以外を変えていないことは `git diff --stat $(git merge-base origin/main HEAD)` で確かめる（`main` との単純な diff だと、分岐後に入った他のタスクの変更を拾うため）。
- コミットの前に `git status --porcelain` を見て、`src/rikurozi_ops/fixtures/` の外に `.db`・`.sqlite`・`.jsonl` があれば止める（手元の DB・本物のデータを公開のリポジトリに入れないため。PR #602 レビュー 直-4）。`git add -A`・`git add .` は使わず、ファイル名を指定する。
- PR を出す前に受け入れ条件のコマンドを **全部** 自分で流す。

### 受け入れ条件と CI

- 受け入れ条件のテストに `#[ignore]` を付けない。`#[ignore]` で CI を緑にしても受け入れにはならない。
- 仕様の食い違いで受け入れ条件を満たせないときは、PR を **下書き（draft）** で出し、本文の先頭に「受け入れ保留: 理由」と書く。
- CI（GitHub Actions の `CI`）が緑になるまで直す（日付で落ちる既知の 2 本は除く。名前を PR に書く）。
  - 通す必要があるジョブ: `rust-test`・`frontend`・`lint-*`・`docker-context-check`・`e2e-pr`・`offline-images`。
  - `security-audit`（依存の監査）は main でも失敗している既知のもので、`continue-on-error` になっている。このジョブだけが赤でも、このタスクでは直さない（PR に「既知」と書く）。

### 分からないとき

- 仕様書と設計が食い違う、仕様書に無い判断が要る、受け入れ条件が満たせない — どれも **推測で進めない**。
- 止めずに済む場合: いちばん保守的な形（何も足さない・決めない）で進め、PR の「質問」に「何が分からないか・考えた選択肢・どれを仮に選んだか」を書く。コードにも `// 質問: ...` を残す。
- 止めないと進めない場合: そこで止めて、PR を下書きで出し、「質問」に書く。

### レビュー

- レビューは実装と別のモデルが行う。指摘には、直したコミットか、直さない理由を返す。
- 同じタスクで 2 回差し戻されたら、PM が担当を替えることがある。

---

## 仕様書の書き方（設計役向け）

各仕様書に必ず書く: 目的 / 前提 / 触るファイル / やること / 受け入れ条件（コマンドで確かめられる形）/ やらないこと / 分からないときの扱い。
期待値は架空のサンプルに対する具体的な値で書く（「要素がある」ではなく値）。
