# RL40: 録画と会議の案内を受け渡しに足して取り込む

- ブランチ: `makimaki1006/rl40-impl`（ワークスペースのブランチ）
- 前提: RL07（PR #659）がマージ済み（`0028` の表と `link-recordings`・`export-links`）
- 決定:
  - 2026-12-21 オーナー: 録画・参加者と HubSpot の会議（案内）を取り込むタスクを足す（RL07 の結果を本物のデータで出すため。おすすめどおり）。
  - 2026-12-21 オーナー: 取引名は受け渡しにそのまま入れてよい（案 C）。手元の DB にだけ置き、結び付けの判定にだけ使う。書き出し・シート・ログ・エラーの文・PR・テストには出さない（テストは架空の名前だけ）。RL07 の `link.rs` が取引名を使えるように直す（社名の切り出しは #577 と同じ `company_key`）。
- 外部サービス: **リポジトリのコードは触らない**（受け渡しのディレクトリを読むだけ）。受け渡しのファイルを作るのはリポジトリの外のスクリプト（読むだけ）。
- マイグレーション番号: `0030`（`0029` は RL39）
- 決まり: [`README.md`](README.md)。受け渡しの形: [`data-request.md`](../data-request.md) 7 章

## 目的

RL07 の結び付けは表（`ops_meeting_recordings`・`ops_meeting_participants`・`ops_meeting_segments`・`ops_meeting_invitations`）を読むが、2026-12-21 時点の受け渡しには録画も案内も無く、本物のデータでは 0 件だった。
受け渡しの形を足し、取り込みのコマンド `meetings-import` で RL07 の表に入れる。結び付け（`link-recordings`）と書き出し（`export-links`）は RL07 のまま。

## 調べて分かったこと（2026-12-21、本物のデータ。件数はここに書かない）

- HubSpot の会議（会議のオブジェクト）は、9/1 以降のほとんどが Zoom 連携が会議の **あと** に作る記録で、取引に付いているものはごく一部だった。案内の元にはならない。
- #577（`src/deal_note/worker.rs` の `deal_meeting_ids`）は、取引に付いたメールの本文から Zoom の会議 ID と宛名を取り、取引の項目 `scheduled_business_meeting_date`（商談日）と `jikan`（時刻）を予定にしている。この基盤も同じ作り方にする（設計役の案、2026-12-21 コーディネーター了承）。HubSpot の会議のうち Zoom の会議 ID があって取引に付いているものは、別の source として足す。
- 受け渡しの取引名は `deal-<ID>` に置き換わっている（data-request.md 2 章）。そのままでは `link_one` のいちばん強い手がかり（社名）が使えず、件名に「株式会社〇〇」とある録画はすべて `company_not_in_candidates` になる。→ 上の決定（案 C）。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/migrations/0030_meeting_handoff.sql` | 新規。台帳 `ops_meeting_handoff_imports` と取引名 `ops_meeting_deal_names` |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/meeting_import.rs` | 新規。受け渡しの読み取り・検査・書き込み |
| `src/rikurozi_ops/link.rs` | `read_deals` の SQL 1 か所（`ops_meeting_deal_names` があればその取引名を使う） |
| `src/rikurozi_ops/fixtures/rl40/` | 新規。架空の受け渡し（`zoom_meetings/`・`hubspot_invitations/`） |
| `src/rikurozi_ops/mod.rs` | `pub mod meeting_import;` と `#[cfg(test)] mod tests_rl40;` |
| `src/rikurozi_ops/cli.rs` | サブコマンド `meetings-import` |
| `src/rikurozi_ops/tests_rl40.rs` | 新規 |
| `docs/rikurozi_ops/data-request.md` | 「出さないもの」の例外と 7 章（受け渡しの形） |
| `docs/rikurozi_ops/tasks/README.md` | 一覧の 1 行・マイグレーションの番号・流し方の 1 行 |

## やること

### 1. 受け渡しの形（data-request.md 7 章）

ディレクトリは 2 つ。どちらも `manifest.json` を最後に書く。`format` は 1、`kind` でディレクトリの取り違えを止める。

**`zoom_meetings/`**（Zoom の録画）

- `recordings-NNNN.json`: `{"recordings":[{"uuid","meeting_id","host_id","host_hubspot_owner_id","topic","start_time","duration","participants_status","participants":[{"name","internal"}]}]}`
  - `uuid`: 会議の回の UUID（キー）。`meeting_id`: 部屋の番号（数字 9〜12 桁）。`start_time`: RFC 3339（取り込みで UTC の秒にそろえる）。`duration`: 分（取り込みで秒にする）。
  - `host_hubspot_owner_id`: 主催者のメールに当たる HubSpot の担当者 ID（書き出す側がメールで引く。メールは書かない）。
  - `participants_status`: `fetched`（参加者を取れた）/ `not_fetched`（取れなかった）。`not_fetched` なら `participants` は空。
  - `participants[].internal`: 参加者のメールが社内のドメインなら true（#577 の `is_internal` と同じ見分け方。メールは書かない）。`name` は表示名（🔒）。
- `manifest.json`: `{"format":1,"kind":"zoom_meetings","since","until","fetched_at","counts":{"recordings":<行の数>,"participants":<参加者の数>}}`

**`hubspot_invitations/`**（会議の案内）

- `invitations-NNNN.json`: `{"deals":[{"deal_id","deal_name","rooms":[{"meeting_id","last_email_at"}],"recipients":[…],"schedule":[{"value","at"}],"jikan":[{"value","at"}]}]}`
  - `rooms`: その取引に付いたメールの本文・件名にあった Zoom の会議 ID と、それを含む最後のメールの時刻（#577 と同じ正規表現）。
  - `recipients`: 会議 ID が見つかった後の外向きメールの冒頭の宛名（#577 の `ATENA_RE` と同じ。🔒）。
  - `schedule`: 商談日 `scheduled_business_meeting_date` の変更履歴（値は `YYYY-MM-DD` か空、`at` は変わった時刻）。`jikan`: 時刻 `jikan` の変更履歴（自由な文字）。HubSpot は 1 項目 20 件まで。
  - `deal_name`: 取引名（🔒、2026-12-21 オーナー決定）。
- `meetings-NNNN.json`: `{"meetings":[{"id","meeting_id","start_time","updated_at","deal_ids":[…]}]}`（HubSpot の会議のうち Zoom の会議 ID があり取引に付いているもの）
- `manifest.json`: `{"format":1,"kind":"hubspot_invitations","since","until","fetched_at","counts":{"deals":<行の数>,"meetings":<行の数>}}`

`counts` は重なり（ページの境目で同じ行が 2 回）も含めた行の数。取り込みは同じ `uuid`・`deal_id`・`id` を後のファイルのもので 1 つにする。
メール本文・録画のファイル・URL・文字起こし・メールアドレスは書かない。

### 2. 取り込み（`meeting_import.rs`）

`pub fn import_meetings(conn, recordings_dir: Option<&Path>, invitations_dir: Option<&Path>, now) -> Result<ImportSummary>`

- **全部読んで検査してから 1 トランザクションで書く**。1 行でも形が違えば何も書かない。エラーにはファイル名・何件目・理由だけを出す（件名・名前・番号を出さない）。
- **台帳** `ops_meeting_handoff_imports`（RL24 の `ops_handoff_imports` と同じ形。source は `zoom_meeting`・`hubspot_invitation`）: 同じ (source, since, until, fetched_at) と同じ `manifest.json` の SHA-256 なら飛ばす（`skipped`）。SHA-256 だけ違えばエラー。期間の抜けの検査はしない（録画・案内は同じキーで入れ直すだけなので、抜けても重なっても数が狂わない。設計役の案）。
- **録画**（`zoom_meeting_uuid` で同じ録画を探す）:
  - 無ければ入れる。あれば値を入れ直す（`recording_id` は変えない）。
  - 主催者のメンバー: HubSpot の担当者（`hubspot_owner`）→ Zoom のユーザー（`zoom_user`）→ Zoom Phone のユーザー（`zoom_phone_user`）の順に `ops_member_identities` で探す。無ければ NULL（`hosts_unmapped` に数える）。
  - 参加者: 今回 `fetched` なら入れ直す。今回 `not_fetched` で前に `fetched` なら前のまま（取れた参加者を消さない）。
  - 区切り: 録画ごとに 1 つ（seq 1、offset 0、end NULL）。前からあれば作り直さない（人が決めた結び付けを残す）。
- **案内**（`(source, source_key)` で入れ直す。取引は `ops_deals.hubspot_deal_id` で引き、無ければ入れずに `invitations_missing_deal` に数える）:
  - メールから作るもの（`source = hubspot_email`）: 会議 ID × 回 で 1 行。
    - 回 ＝ 商談日の履歴の値（空でないもの）ごと。同じ日付が何度も出たら後の記録。`occurrence_key` = `hubspot_email:<取引>:<日付>`、`source_key` = `<取引>:<会議 ID>:<日付>`。
    - 回の時刻 ＝ その日付が有効だった間の最後の `jikan`（次の日付に変わった時点より **前** に入ったいちばん新しい記録。今の日付ならいちばん新しい記録）。`#577` の `parse_jikan` で読む。読めなければ日本時間の 0 時にする（`occurrences_without_time` に数える）。0 時は仮の値で、行に `scheduled_time_known = 0` を付ける（RL40c、マイグレーション `0036`）。
    - `scheduled_date` = 日付、`scheduled_at` = 日付と時刻（日本時間）の UTC、`recipient_names` = 宛名を `、` でつないだもの（無ければ NULL）、`sent_at` = 会議 ID を含む最後のメールの時刻、`source_updated_at` = その日付が入った時刻。
    - `occurrences_without_time` は、案内の行を入れた取引の回だけ数える（DB に無い取引・会議 ID の無い取引の回は数えない。RL40b、PR #664 のレビュー）。
    - 履歴の時刻（`at`）が同じ記録どうしは、値の順（文字列の順。意味の上での新しさではない）に並べてから決める（受け渡しのファイルの順で結果が変わらないように。RL40b）。
    - 限界: 担当者が時刻を先に、日付を後に、別々の保存で変えると、新しい時刻が前の回の時刻として使われる（日付が変わった時点より前に入った時刻を、前の回のものとみなすため）。同じ保存で両方を変えたときは正しく分かれる。
    - 履歴から回を作る理由: #577 は毎日流すので今の値だけで足りるが、この基盤は 9/1 からまとめて取り込む。今の値だけだと、日程を変える前の回の録画に付けられない。
  - HubSpot の会議（`source = hubspot_meeting`）: 取引ごとに 1 行（`scheduled_time_known = 1`）。`occurrence_key` = `hubspot_meeting:<会議の ID>`、`scheduled_at` = 会議の開始、`source_updated_at` = 会議の最終更新。
  - 前の受け渡しにあって今回無い案内は消さない（足していくだけ）。
- **取引名**: `deal_name` があれば `ops_meeting_deal_names` に入れる（取引が DB に無いものは入れない）。`ops_deals.name` は書き換えない（HubSpot の取り込みが取引の版ごとに `deal-<ID>` を入れ直すため）。

### 3. 結び付けの取引名（`link.rs`）

`read_deals` の取引名を `COALESCE(ops_meeting_deal_names.name, ops_deals.name)` にする。`link_one` には今までどおり `Cand.dealname` として渡し、社名の切り出しは #577 の `company_key` のまま。ほかは変えない。`ops_meeting_deal_names` が空なら RL07 と同じ動き（RL07 のテストはそのまま通る）。

### 3b. 時刻が分からない回（RL40c、PR #664 のレビューの好み 2）

#577 は時刻（`jikan`）が読めない取引を予定の手がかりに使わない（`time_diff_min` が `None`）。RL40 では仮の 0 時が予定として渡り、日本時間 0:00〜0:30 に始まった同じ部屋の録画が「予定で特定」になりえた。そろえるため:

- `ops_meeting_invitations.scheduled_time_known`（マイグレーション `0036`。1 = 時刻が分かる、0 = 分からない。既定 1）。取り込みはメールの案内で時刻が読めない回を 0、ほかを 1 にする。
- 結び付けは、時刻が分からない回を選んだとき `Cand.jikan` を空にする（#577 と同じく予定の手がかりにならない。同じ日の宛名の手がかりは使える）。
- 同じ取引・同じ日に時刻が分かる回と分からない回があれば、分かる回を選ぶ（分からない回どうしは `occurrence_key` の順）。
- マイグレーションは、入っている行のうちメールの案内で日本時間の 0 時ちょうどの行を 0 にする（本当に「0:00」と書かれた予定も 0 になるが、商談では起きにくい）。次に同じ取引を取り込むと正しい値で入れ直す。この見なしは **設計役の案（オーナー未合意）**。

### 4. CLI

`meetings-import [--db PATH] [--recordings DIR] [--invitations DIR]`（少なくとも一方）。出力は 1 行:
`recordings_new=N recordings_updated=N participants=N hosts_unmapped=N invitations=N invitations_missing_deal=N occurrences_without_time=N deal_names=N`（台帳にあって飛ばした受け渡しがあれば末尾に ` skipped=zoom_meeting,hubspot_invitation`）。
終了コードは RL18 の決まり（引数の不足・知らない引数・どちらのディレクトリも無い は 2、受け渡し・DB の誤りは 1）。
結び付けは続けて `link-recordings`、書き出しは `export-links`（RL07）。

### 5. 受け渡しを作るスクリプト（リポジトリの外。オーナーの手元）

`~/rikurozi-ops-work/rl40/export_recordings.py`・`export_invitations.py`（読むだけ。鍵は今の受け渡しのスクリプトと同じ読み方。鍵・本文はログに出さない。出力は権限 700 のディレクトリ）。

- 録画: Zoom のユーザー（有効・無効）のうちメールが HubSpot の担当者にある人の `GET /users/{id}/recordings`（28 日ずつ）→ 期間（日本時間）の中の録画ごとに `GET /past_meetings/{uuid}/participants`。参加者が取れない（404 など）録画は `not_fetched`。401・403 が出たらそこで止める。
- 案内: 7 つのパイプラインで商談日が期間の 31 日前以降の取引 → 取引 → メールの関連 → メールの batch read（本文から会議 ID と宛名を取り出し、本文は書かない）→ 取引の batch read（取引名と、商談日・時刻の履歴）。HubSpot の会議は期間の中の会議を Search して、Zoom の会議 ID があり取引に付いているものだけ。

## サンプル `fixtures/rl40/`（架空。RL01 の `load_sample` の上）

部屋 `91234567890`（取引 1・2 に案内）、`95550001111`（HubSpot の会議で取引 3）、`93334445555`（案内なし）。

**案内**（`hubspot_invitations/`）

| 取引 | 取引名 | 商談日の履歴 | 時刻の履歴 | 宛名 | 作られる回 |
|---|---|---|---|---|---|
| sample-d-1 | 架空 | 01-08（01-04 に入る）→ 01-12（01-09） | 10:00（01-04）→ 10:30（01-09） | サンプル太郎 | 01-08 10:00・01-12 10:30 |
| sample-d-2 | 架空 | 01-12（01-06） | なし | なし | 01-12 0:00（時刻なし） |
| sample-d-9 | 架空 | 01-12 | 11:00 | なし | DB に無い取引（入れない） |
| HubSpot の会議 sample-mtg-1 | — | 01-13 11:00（日本時間） | — | — | 取引 3 |

**録画**（`zoom_meetings/`。時刻は日本時間）

| 録画 | 部屋 | 開始 | 参加者 | 件名 | 主催者 |
|---|---|---|---|---|---|
| a | 9123… | 01-08 10:05 | 社内 1・社外 1（ゲスト） | 打ち合わせ | hs-owner-002 → m-002 |
| b | 9123… | 01-12 10:25 | 社内 1・社外 1（サンプル太郎） | 打ち合わせ | m-002 |
| c | 9123… | 01-12 14:00 | not_fetched | 打ち合わせ | 結び付かない |
| d | 9555… | 01-13 11:10 | 社内 1・社外 1 | ご相談 | hs-owner-006 → m-006 |
| f | 9123… | 01-12 12:00 | 社内 1・社外 1 | サンプル運輸様 ご相談 | m-002 |
| e | 9333… | 01-13 15:00 | 社内 2 | 社内MTG | m-002 |

## テスト（`tests_rl40.rs`。`migrate` → `load_sample` → `import_meetings`、`now = 2027-01-16T00:00:00Z`）

- 取り込みの数: `recordings_new` 6・`participants` 10・`hosts_unmapped` 1・`invitations` 4・`invitations_missing_deal` 1・`occurrences_without_time` 1・`deal_names` 2。区切り 6、台帳 2 行。
- 録画 d の値: 部屋 `95550001111`・主催者 m-006・`2027-01-13T02:10:00Z`（秒未満を切り捨て）・`2027-01-13`・3600 秒・fetched。録画 c の主催者は NULL。録画 b の参加者は (1, サンプルB, 社内)・(2, サンプル太郎, 社外)。
- 案内の 4 行（回・予定・宛名・`sent_at`・`source_updated_at`・source・`source_key`）が上の表のとおり（取引 2 の予定は `2027-01-11T15:00:00Z`）。
- 取り込んでから `link_segments`: linked 4・pending 1・internal_only 1。a → 取引 1 `schedule`（前の回）、b → 取引 1 `schedule_recipient`、c → `participants_not_fetched`、d → 取引 3 `schedule`、e → `internal_only`、f → 取引 2 `company`。
- 取引名: `ops_deals.name` を `deal-<ID>` にした DB でも、f は取引 2 `company`。`ops_deals.name` は書き換えない。`export-links` の出力に取引名・件名・参加者名が出ない。`deal_name` を外した受け渡しでは f は `no_decisive_clue`（`deal_names` 0）。
- 同じ受け渡しを 2 回: `skipped=zoom_meeting,hubspot_invitation`、表の中身は同じ。期間と `fetched_at` が同じで中身だけ違う: エラーで何も変わらない。
- 入れ直し: 次の受け渡しで録画 c が `fetched`、録画 a が `not_fetched`（件名・分が変わる）→ `recordings_updated` 2・`participants` 2、録画・区切りは 6 のまま、a の参加者 2 人は残る。人が決めた c の結び付けは `link_segments` のあとも manual のまま。
- 誤りで何も書かない: `manifest.json` が無い・`counts` が合わない・`kind` が違う・時刻の形が違う（「recordings-0002.json の 3 件目: start_time の形が違います」）・`not_fetched` なのに参加者がある。エラーの文に件名・名前・会議 ID が出ない。
- 時刻が読めない回の数（RL40b）: DB に無い取引・会議 ID の無い取引の時刻なしの回を足した受け渡しでも `occurrences_without_time` は 1。履歴の時刻が同じ記録は、ファイルの順を逆にしても同じ回と時刻になる。会議 ID の無い取引は行も回の数も 0。
- 純粋な計算: 回と時刻の決め方（日付を戻した・同じ時刻に変わった記録は次の値のもの・「9時」「13：30」を読む）、時刻が読めない回は 0 時、時刻を UTC の秒にそろえる。
- 時刻が分からない回（RL40c）: 取引 2 の行は `scheduled_time_known = 0`、ほかは 1。日本時間 00:10 に始まった同じ部屋の録画が、時刻の無い回に「予定で特定」にならない（保留）。同じ日に時刻が分かる回があればそちらを選び、時刻の無い回の `Cand.jikan` は空。マイグレーション `0036` で、入っていたメールの案内の 0 時ちょうどの行だけが 0 になる。
- CLI: 取り込み → `link-recordings` の出力 `linked=4 pending=1 internal_only=1`。2 回目は ` skipped=zoom_meeting`。引数の誤りは 2、受け渡しの誤りは 1。

## 受け入れ条件

1. `cargo fmt -- --check` が通る。
2. `cargo test --lib rikurozi_ops` が全部通る（`#[ignore]` なし。RL07 のテストも変えずに通る）。`cargo test --lib` で落ちるのは既知の日付のテストだけ。
3. 次を流して、最後の出力が `linked=4 pending=1 internal_only=1`。
   ```sh
   rm -f data/rikurozi_ops/rl40.db
   cargo run -q --bin rikurozi_ops -- load-sample --db data/rikurozi_ops/rl40.db
   cargo run -q --bin rikurozi_ops -- --now 2027-01-16T00:00:00Z meetings-import --db data/rikurozi_ops/rl40.db --recordings src/rikurozi_ops/fixtures/rl40/zoom_meetings --invitations src/rikurozi_ops/fixtures/rl40/hubspot_invitations
   cargo run -q --bin rikurozi_ops -- --now 2027-01-16T00:00:00Z link-recordings --db data/rikurozi_ops/rl40.db
   ```
4. `git diff --stat $(git merge-base origin/main HEAD)` に「触るファイル」以外が無い。既存のマイグレーションに差分が無い。`src/deal_note/` に差分が無い。
5. CI が緑（既知の失敗を除く）。

## やらないこと

- 毎日の流し方（`run-daily`）に入れること（受け渡しの側の毎日の形が決まってから）。
- 文字起こし・録画のファイル・URL を読むこと、1 本の録画を複数の区切りに分けること。
- 取引名・件名・参加者名・宛名を書き出すこと。
- RL07 の判定の決まり（読み替えの表・3 つの決まり・CS の MTG との対応）を変えること。

## 分からないとき

[`README.md`](README.md) の「分からないとき」に従う。設計役が決めた細部（台帳の形・期間の抜けを検査しない・回と時刻の決め方・時刻が読めないときの 0 時・主催者の探し方・対象の Zoom のユーザー）は **設計役の案（オーナー未合意）**。
