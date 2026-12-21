# 本物のデータの受け渡し（1 月のモック版）

- 作成: 2026-12-18
- 対象: 1 月のモック版に入れる HubSpot と Zoom Phone のデータ。出すのは HR_HR を操作している別のセッション、受け取って取り込むのは rikurozi_ops（RL11・RL12 の変換 → RL03 の取り込み）
- 決定（2026-12-18 オーナー）: 読む期間は 2026-09 から（直近 3 か月）。読み取り専用の鍵は発行しない。本物のデータは、HR_HR を操作している別のセッションがファイルにして出す。置き場所はリポジトリの外にし、実データはコミットしない

この文書は、そのセッションに渡す依頼文の案（1 章）と、ファイルの形の決まり（2〜4 章）。変換（RL11・RL12）はこの形だけを読む。形を変えるときは、この文書と RL11・RL12 の仕様書を同じ PR で直す。

## 1. 依頼文の案（そのまま渡せる形）

> rikurozi_ops（リクロジ FS・CS のデータ基盤のモック版）に入れる本物のデータを、ファイルにして出してください。読むだけで、HubSpot・Zoom には何も書き込まないでください。
>
> **期間**: 2026-09-01 〜 依頼した日の前日（日本時間の日付、両端を含む）。2 回目からは、前回の終わりの翌日から依頼した日の前日まで。
>
> **置き場所**: `~/rikurozi-ops-handoff/<出した日 YYYY-MM-DD>/hubspot/` と `~/rikurozi-ops-handoff/<出した日 YYYY-MM-DD>/zoom/`。どの Git リポジトリの中にも置かないでください（HR_HR は公開リポジトリです）。ディレクトリは本人だけが読めるようにしてください（`chmod 700`）。
>
> **出すもの**: 下の「ファイルの形」（この文書の 2〜4 章）のとおり。HubSpot は取引・取引のステージと担当の履歴・許可した項目・通話（外向き）と、それらの関連の ID。Zoom Phone は外向きの通話ログ。どちらも、担当者・ユーザーの一覧（ID とメールだけ）。
>
> **出さないもの**: 取引名・会社名・コンタクトの名前と連絡先・担当者の名前・通話の本文・録音・文字起こし・メール・メモ・ミーティング・タスク。電話番号は末尾 9 桁だけにしてから書いてください。Zoom は他部署のユーザーの発信を除いてください（部署の名前の一覧はこちらから別に渡します。リポジトリには書きません）。
>
> **例外（7 章の録画・会議の案内だけ。2026-12-21 オーナー決定）**: 7 章の受け渡しには取引名（`deal_name`）、録画の件名・参加者の表示名、メールの宛名を入れてよい。取り込みの側は手元の DB（リポジトリの外）にだけ置き、録画と取引の結び付けの判定にだけ使う。書き出し・シート・ログ・エラーの文・PR・テストには出さない。7 章でもメールの本文・録画のファイル・URL・文字起こし・メールアドレスは出さない。
>
> **最後に**: 各ディレクトリの `manifest.json` を最後に書いてください（途中で止まったときは書かない）。終わったら、ディレクトリのパスと `manifest.json` の `counts` を返してください（件数は公開の場所に貼らないでください）。
>
> **分からないとき**: 形がこの文書のとおりに作れない所（API の応答の形が違う、項目が無いなど）は、推測で埋めずに、その所を返してください。

## 2. 共通の決まり

- 文字コードは UTF-8（BOM なし）。JSON は 1 ファイル 1 つの JSON。CSV は見出しの行あり・カンマ区切り。
- 日時は HubSpot・Zoom が返した形のまま（UTC の ISO 8601）。
- 期間の `since`・`until` は日本時間の日付 `YYYY-MM-DD`（両端を含む）。「期間の中」は `since` の日本時間 0 時から `until` の翌日の日本時間 0 時の前まで。
- ファイル名の `NNNN` は 0001 からの通し番号（ページや 100 件ずつの束ごと）。変換は名前の順に読むので、番号は 4 桁で揃える。
- `manifest.json` は最後に書く。変換は `manifest.json` が無いディレクトリを受け付けない。`counts` の数が中身と合わないときも受け付けない（途中で切れたファイルを取り込まないため）。
- 個人情報の決まり（決定: §5 項目 5）: 名前・連絡先は書かない。電話番号は末尾 9 桁（数字だけを取り出し、9 桁以上なら末尾 9 桁、足りなければ null）。変換の側でも同じ処理をもう一度かけ、名前の項目は読まない（出し忘れがあっても取り込みには入らない）が、ファイルに書かないのが先。

## 3. HubSpot（`hubspot/`）

### 3.1 何を読むか

| 対象 | 条件 |
|---|---|
| 取引 | パイプラインが下の「対象のパイプライン」のどれかで、`hs_lastmodifieddate` が `since` の日本時間 0 時以降（**上限を付けない**。書き出しの当日に更新された取引も入れる）。加えて、下の通話に関連する取引（通話 → 取引、通話 → コンタクト → 取引）。パイプラインが対象外の取引は、出しても変換で捨てる |
| 通話 | `hs_timestamp` が期間の中、`hs_call_direction` が `OUTBOUND` |
| 関連 | 通話 → 取引、通話 → コンタクト、コンタクト → 取引、取引 → 会社、取引 → 取引（ID だけ） |
| 定義 | 取引のパイプラインとステージの定義、担当者の一覧（ID・メール・無効か） |

**対象のパイプライン**（ID は main のコードにあるもの）: `default`（リクロジ受注管理_アポ前）、`753186575`（bpo_リクロジ）、`21724969`（リクロジ受注管理_商談）、`62583420`（リクロジ_商談済リード）、`913508269`（新 商談実施済リード）、`21596025`（リクロジ_納品管理）、`22417753`（商談管理_計上）。そのうち **計上のパイプライン** は `22417753`。

**取引で読む項目**（`properties`）: `pipeline`・`dealstage`・`createdate`・`hs_lastmodifieddate`・`hubspot_owner_id`・`contract_type`・`number_of_sales`・`shoudanzokusei`・`hs_object_source`・`hs_object_source_detail_1`・`aposyutokubi`・`bpo_appo_date`・`contract_start_date`・`scheduled_business_meeting_date`・`talk_apo_rank`・`apo_ai_grade`（この 2 つは 2026-12-19 RL34 で追加。アポのランクとアポの自動判定の区分）・`oubo`・`mensetu`・`naite`・`syoudaku`（この 4 つは 2026-12-21 RL41 で追加。CS の応募・面接・内定・採用の数、HubSpot の型は number）・`contract_expiration_date`（2026-12-21 RL42 で追加。契約満了日、HubSpot の型は date）・`teian`（2026-12-22 RL44 で追加。CS 提案内容メモ。変換で記入の有無だけにし、本文は DB に入れない）。`dealname` は読まない。

**足せる項目**（RL44）: 見張りの項目（初回 MTG の予定日・同席など）が HubSpot にできたら、`manifest.json` に任意のキー `"extra_deal_properties":["<内部名>",…]`（英小文字・数字・`_`、20 個まで。上の項目と重ねない）を書き、その項目も `properties` で読む。キーが無ければ足さない。変換は `extra.<内部名>` として通す。見張りの設定に同じ内部名を入れて使う（[`tasks/RL44-watch-rules.md`](tasks/RL44-watch-rules.md) 3 章）。

**取引で履歴を読む項目**（`propertiesWithHistory`）: `dealstage`・`pipeline`・`hubspot_owner_id`・`consultant`・`aposyutokusya`・`bpo_26`・`bpo_56`・`bpo_51`・`nitteigiri`・`shoudanzokusei`・`aposyutokubi`・`bpo_appo_date`・`oubo`・`mensetu`・`naite`・`syoudaku`（最後の 4 つは RL41 で追加）。HubSpot は 1 項目あたり新しい順に 20 件までしか返さない（応募〜採用の数も、20 件より前の変更と受け渡しを始める前の値は取れない）。そのまま出してよい（2 回目以降を続けて出せば、取り込みの側で積み上がる）。

**通話で読む項目**: `hs_timestamp`・`hs_call_direction`・`hubspot_owner_id`・`hs_call_duration`・`hs_call_to_number`（末尾 9 桁にしてから書く）・`hs_lastmodifieddate`。本文（`hs_call_body`）は読まない。

### 3.2 ファイル

| ファイル | 中身（HubSpot の API の応答と同じ形） |
|---|---|
| `pipelines.json` | `GET /crm/v3/pipelines/deals` の応答（`{"results":[{"id","label","stages":[{"id","label"}]}]}`） |
| `hubspot_stages.csv` | 見出し `pipeline,stage,label`。`pipelines.json` の全ステージ（パイプライン ID・ステージ ID の順） |
| `hubspot_owners.csv` | 見出し `owner_id,email,archived`（`archived` は `true`/`false`）。有効と無効の両方。名前は書かない |
| `deals-batch-NNNN.json` | `POST /crm/v3/objects/deals/batch/read`（`properties` と `propertiesWithHistory` は 3.1 のとおり）の応答。`{"results":[{"id","properties":{…},"propertiesWithHistory":{…}}]}` |
| `calls-search-NNNN.json` | `POST /crm/v3/objects/calls/search` の応答（`{"total","results":[{"id","properties":{…}}]}`）。`hs_call_to_number` は末尾 9 桁にしたもの |
| `assoc-calls-deals-NNNN.json` | `POST /crm/v4/associations/calls/deals/batch/read` の応答（`{"results":[{"from":{"id"},"to":[{"toObjectId","associationTypes":[…]}]}]}`） |
| `assoc-calls-contacts-NNNN.json` | 同じく通話 → コンタクト |
| `assoc-contacts-deals-NNNN.json` | 同じくコンタクト → 取引（`assoc-calls-contacts` に出たコンタクトの分） |
| `assoc-deals-companies-NNNN.json` | 同じく取引 → 会社（`deals-batch` の取引の分）。`associationTypes` は消さない（`typeId` 5 が主の会社） |
| `assoc-deals-deals-NNNN.json` | 同じく取引 → 取引（`deals-batch` の取引の分） |
| `manifest.json` | `{"format":1,"since":"YYYY-MM-DD","until":"YYYY-MM-DD","pipelines":[…],"accounting_pipelines":["22417753"],"fetched_at":"<UTC の ISO 8601>","counts":{"deals":<deals-batch の results の合計>,"calls":<calls-search の results の合計>}}` |

- HubSpot の Search は 1 回の条件で 1 万件までしか返さない。`hs_object_id` の昇順に並べ、前のページの最後の ID より大きいもの（`hs_object_id` GT）を続けて読む（keyset）。応答の `total` はその条件の残りの件数で、全体の件数ではない。期間を分けて読んでもよい。ファイルの通し番号は続ける（同じ通話が 2 回出ても、変換は ID で 1 つにする）。
- 取引の `hs_lastmodifieddate` に上限を付けない理由（2026-12-19 の初回の取り込みで分かった）: 上限を `until` の翌日 0 時にすると、書き出しの当日に更新された取引が 1 件も入らない（その日に動いた CS の継続の取引などが、過去の成約ごと抜けた）。通話は `hs_timestamp` が期間の中のままでよい（通話は後から日時が変わらない）。
- v4 の関連の batch read は、関連が無い ID を `errors`（category `OBJECT_NOT_FOUND` など）で返す。そのまま出してよい（変換は `errors` を読まない）。
- 3.1 に無い項目が `properties` に入っていてもよい（変換は 3.1 の項目だけを読む）。ただし名前・連絡先の項目は書かない（2 章）。
- 通話 → 取引・コンタクト → 取引の関連の先には、対象外のパイプラインの取引もある。それらの取引も `deals-batch` に入れてよい（変換が対象外として捨て、その関連の数を `dropped_deal_refs` に数える）。`createdate` が無い取引は取り込みで受け付けない（1 件ずつ記録に残る）。
- 同じ取引が 2 つの `deals-batch` に出たときは、変換は後のファイルのものを使う。

## 4. Zoom Phone（`zoom/`）

### 4.1 何を読むか

- 通話ログ（`GET /v2/phone/call_logs`）: 期間の中の各日（日本時間）。`direction` が `outbound` のものだけ。部署の名前の一覧（別に渡す。2026-12-19 オーナーの仮決定で 4 部署。名前はこのリポジトリに書かない）にあるユーザーの発信だけ。ユーザーの一覧に無い `user_id` の発信は残す。
- ユーザーの一覧（`GET /v2/phone/users`）: 部署の名前の一覧にあるユーザーだけ。

### 4.2 ファイル

| ファイル | 中身 |
|---|---|
| `zoom_phone_users.csv` | 見出し `user_id,email,department`。名前は書かない |
| `call-logs-YYYY-MM-DD-NNNN.json` | `{"call_logs":[{"id","user_id","direction","start_time","duration","result","callee_number"}]}`。日付は日本時間の日。欄はこの 7 つだけ（`caller_number`・名前の欄は書かない）。`callee_number` は末尾 9 桁 |
| `manifest.json` | `{"format":1,"since":"YYYY-MM-DD","until":"YYYY-MM-DD","fetched_at":"<UTC の ISO 8601>","departments_filtered":true,"counts":{"days":<日数>,"calls":<call-logs の call_logs の合計（重なりを含む）>}}`。部署の名前は書かない |

- Zoom の `call_logs` の行は、時刻が `date_time`、ID が `call_id` に入っていることがある（HR_HR の既存のコードはそれを読んでいる）。受け渡しでは、時刻を `start_time`（UTC の `YYYY-MM-DDTHH:MM:SSZ`、秒まで）、ID を `id` に入れ直す。変換は時刻と ID を `start_time` と `id` からだけ読む。無い・形が違う行が 1 行でもあると、変換全体が止まり 1 行も書かない（黙って抜けない）。
- Zoom はページの境目で同じ行を返すことがある。そのまま出してよい（変換が ID で 1 つにする）。
- Zoom の 1 日の呼び出しの上限はアカウントで共有し、HR_HR のアプリも使う。初回（2026-09-01 から）は月ごとに分けて、何日かに分けて出してよい（そのときは月ごとに別のディレクトリにし、それぞれに `manifest.json` を書く）。

## 5. 受け取ったあと（rikurozi_ops の側）

```sh
cargo run -q --bin rikurozi_ops -- hubspot-export --in ~/rikurozi-ops-handoff/<日>/hubspot --out data/rikurozi_ops/jsonl/<日>-hubspot.jsonl
cargo run -q --bin rikurozi_ops -- zoom-export --in ~/rikurozi-ops-handoff/<日>/zoom --out data/rikurozi_ops/jsonl/<日>-zoom.jsonl
cargo run -q --bin rikurozi_ops -- ingest --file data/rikurozi_ops/jsonl/<日>-hubspot.jsonl
cargo run -q --bin rikurozi_ops -- ingest --file data/rikurozi_ops/jsonl/<日>-zoom.jsonl
cargo run -q --bin rikurozi_ops -- org-import --dir <対応表のディレクトリ>   # RL10。hubspot_owners.csv・zoom_phone_users.csv をここに写す
```

あとの順番（対応表 → 出来事 → 点検 → 集計の書き出し）は [`tasks/README.md`](tasks/README.md) の「1 月の流し方」。`data/rikurozi_ops/` はコミットしない（`.gitignore` 済み）。

## 6. 毎日の受け渡し（案。オーナー・受け渡しの側と未合意）

1 月以後は、上の形のまま毎日出してもらい、同じ DB に足していく（設計 §4.3「受け渡しのたびに足す」）。以下は設計役の案。

- **期間**: `until` = 前の日（日本時間）、`since` = 前回の `until` の前日（前回の `until` の前日と当日の 2 日が重なる）。前回と 2 日重ねるのは、遅れて記録された通話・ステージの変更を拾い直すため（重なった分は取り込みの側で同じ版として扱い、二重に数えない）。
- **形**: 1〜5 と同じ。ディレクトリは日ごとに分ける（例: `~/rikurozi-ops-handoff/<until>/hubspot`・`.../zoom`）。`manifest.json` の `fetched_at` は毎回変わる。同じ期間を出し直すときも `fetched_at` を変える（取り込みの側は、期間と `fetched_at` が同じで中身が違う受け渡しを止める）。
- **抜け**: 出せなかった日があれば、次の回の `since` をその日まで戻す（期間が長くなるだけで形は同じ）。取り込みの側（RL24 の `run-daily`）は、前回の `until` の翌日より後から始まる受け渡しを止める。
- **担当者・Zoom のユーザーの一覧**（`hubspot_owners.csv`・`zoom_phone_users.csv`）: 毎回、その時点の全員を出す。
- **取り込み**: [`tasks/README.md`](tasks/README.md) の「毎日の流し方」（RL24 のあと）。

## 7. 録画と会議の案内（`zoom_meetings/`・`hubspot_invitations/`。RL40）

RL07 の録画と取引の結び付けに使う。取り込みは `meetings-import`（RL40）、結び付けは `link-recordings`、書き出しは `export-links`（RL07）。
決定（2026-12-21 オーナー）: このタスクを足す。取引名は受け渡しに入れてよい（1 章の例外）。案内は #577（`src/deal_note/worker.rs`）と同じ作り方（取引に付いたメールの Zoom の会議 ID と、商談日・時刻の項目）にする（設計役の案、コーディネーター了承）。
置き場所は 1 章と同じ決まり（リポジトリの外、`chmod 700`）。

### 7.1 何を読むか

| 対象 | 条件 |
|---|---|
| Zoom の録画 | Zoom のユーザー（有効・無効）のうちメールが HubSpot の担当者にある人の、クラウド録画（`GET /users/{id}/recordings`）。開始が期間の中（日本時間）のもの |
| 録画の参加者 | 録画ごとに `GET /past_meetings/{uuid}/participants`。取れなければその録画は `not_fetched` |
| 案内（メール） | 3 章の対象のパイプラインで、商談日 `scheduled_business_meeting_date` が `since` の 31 日前以降の取引。取引に付いたメールのうち、本文・件名に Zoom の会議 ID があるもの |
| 案内（HubSpot の会議） | 開始が期間の中の会議のうち、Zoom の会議 ID があり取引に付いているもの |

### 7.2 ファイル

`zoom_meetings/recordings-NNNN.json`:

```json
{"recordings":[{"uuid":"…","meeting_id":"91234567890","host_id":"…","host_hubspot_owner_id":"…",
  "topic":"…","start_time":"2027-01-08T01:05:00Z","duration":45,
  "participants_status":"fetched","participants":[{"name":"…","internal":true}]}]}
```

- `meeting_id` は部屋の番号（数字 9〜12 桁）。`duration` は分。`host_hubspot_owner_id` は主催者のメールに当たる HubSpot の担当者 ID（無ければ null）。
- `participants_status` は `fetched` か `not_fetched`。`not_fetched` なら `participants` は空。`internal` は参加者のメールが社内のドメインか（メールは書かない）。

`hubspot_invitations/invitations-NNNN.json`:

```json
{"deals":[{"deal_id":"…","deal_name":"…","rooms":[{"meeting_id":"91234567890","last_email_at":"…"}],
  "recipients":["…"],"schedule":[{"value":"2027-01-08","at":"…"}],"jikan":[{"value":"10:00","at":"…"}]}]}
```

- `rooms`: メールにあった Zoom の会議 ID と、それを含む最後のメールの時刻。メールが 1 通も会議 ID を含まない取引は書かない。
- `recipients`: 会議 ID が見つかった後の外向きメールの冒頭の宛名（#577 の決まり）。`schedule`・`jikan`: 項目の変更履歴（新しい順でも古い順でもよい。値が空の記録も入れる）。

`hubspot_invitations/meetings-NNNN.json`: `{"meetings":[{"id":"…","meeting_id":"…","start_time":"…","updated_at":"…","deal_ids":["…"]}]}`

`manifest.json`（どちらも最後に書く。`format` は 1）:

- `zoom_meetings`: `{"format":1,"kind":"zoom_meetings","since":"…","until":"…","fetched_at":"…","counts":{"recordings":N,"participants":N}}`
- `hubspot_invitations`: `{"format":1,"kind":"hubspot_invitations","since":"…","until":"…","fetched_at":"…","counts":{"deals":N,"meetings":N}}`

`counts` はファイルの行の数（重なりを含む）。決まりの細部は [`tasks/RL40-meeting-handoff-import.md`](tasks/RL40-meeting-handoff-import.md)。

### 7.3 受け取ったあと

```sh
cargo run -q --bin rikurozi_ops -- meetings-import --recordings <日>/zoom_meetings --invitations <日>/hubspot_invitations
cargo run -q --bin rikurozi_ops -- link-recordings
cargo run -q --bin rikurozi_ops -- export-links --month YYYY-MM --out-dir <書き出し先>
```
