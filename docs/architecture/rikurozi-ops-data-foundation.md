# リクロジ FS・CS データ基盤（モック版）設計

更新日: 2026-12-17
状態: 設計（モック版の実装前）。技術の選択は ADR-041（`architecture-decisions.md`）。
実装エージェント向けのタスク仕様書: `docs/rikurozi_ops/tasks/`。

この文書が **スキーマと定義の正**。実装（`src/rikurozi_ops/migrations/*.sql`）と食い違ったら、勝手に直さずに PR で質問を残す。
印: **[決]** オーナーが決めたこと（日付つき） / **[案]** 設計役の案（未合意） / **[確]** HubSpot・コードを読んで確かめた事実（日付つき）。

---

## 0. 目的と範囲

### 目的（機能の要件として一般化したもの）

1. **FS（新規営業・アポ取りのコールセンターを含む）**: マネジメントする人が、結果の KPI（商談数・成約数）だけでなく、商流の上流（どのリストをどれだけ消化したか、どれだけ接触・アポに進んだか）の積み上げと、それが数か月後の成績にどうつながるかを見られるようにする。
   - 第 1 段階（このモック版）: プレイヤー単位で数字とログが自動で集まる形を作る（データ集め）。
   - 第 2 段階（後）: 集めたデータで予測・アラート・フィードバックの材料作りに進む。
2. **CS（カスタマーサクセス。社内では「コンサル」）**: 受注から最初の MTG とその後までの流れのうち、次の 4 つをシステムで支援する。[決 2026-12-17]
   - 案件分類 / CS 割り振り / 議事データ（MTG 後・社内向け）/ 宿題（修正）タスク発行（MTG 後・対顧客）
   - CS の流れ: 受注 → 案件分類 → CS 割り振り → 案件進行方法出し（MTG 資料・初稿）→ MTG 実施 → 議事データ・宿題タスク
   - [案 2026-12-18] 加えて、受注から運用までの **業務の段階**（引き継ぎ・契約開始の連絡・MTG の準備と後・求人の修正から掲載・週ごとの整理）を案件ごとのチェック表と期限で持ち、漏れを見えるようにする（§3.5「CS の業務の段階」、RL09）。オーナーの手書きのメモ（CS の案件管理の流れ、2026-12-18）を一般的な形にしたもので、段階の中身は [仮]。

### 見る人

| 見る人 | 見たいもの（要約） |
|---|---|
| メンバー | 自分の活動量と結果、上位者との差分、事例 |
| ユニット長・MGR | 配下の KPI 進捗と結果、トーク・商談・ヨミの中身、ステータス更新の漏れ |
| 事業部の管理 | 予実（全体 ＞ ユニット ＞ 個人、営業日進捗）、数か月先の着地 |

### モック版の範囲（2027-01 初め）[決 2026-12-17]

- HR_HR の中に作る（別リポジトリは使わない）。顧客情報は HR_HR・HubSpot にあるものを使う。
- DB は手元の SQLite ファイル（`data/rikurozi_ops/*.db`、コミットしない）。本番の置き場所はあとで決める（ADR-041）。
- 架電数は Zoom Phone と HubSpot の **両方** を取って突き合わせる。
- モック版の DB には **架空のサンプルデータだけ** を入れる。HubSpot・Zoom から読む取り込みは、オーナーが「読む範囲・個人情報の範囲」を承認してから（§9）。
- 画面は作らない（CLI とビュー、件数の出力まで）。画面は React の移行方針（ADR-002/014）に沿って後で作る。

### やらないこと

- HubSpot・Zoom・Google・Slack への書き込み。議事データ・宿題タスクを HubSpot のメモ・タスクにする処理は、書き込みの承認と ADR-018 の書き込み経路に乗せる別タスク。
- CRM の別マスタを作ること（ADR-005/006）。この DB は HubSpot の **集計用の写し** と、HR_HR 固有の作業データ（分類の判断、割り振りの候補、議事・宿題の下書き）だけを持つ。

---

## 1. 既存の HR_HR と重ならないようにする

| 既存 | この基盤での扱い |
|---|---|
| 営業KPI（`src/handlers/sales_kpi`。ステージ定義 `ST_APO` / `JISSHI` など） | 商談の実施・未実施の判定は同じ定義を使う（§6）。数字が食い違ったら照合する元画面 |
| トークの振り返り（`src/crm/talk_review`、監査 Turso の `call_contact_marks`・`talk_apo_events`） | アポの数え方（取引 × 日本時間の日ごとに 1 件）を揃える。接触の判定（MiniMax）は FS の接触の照合用に使う（§6） |
| リストの母数（`src/crm/list_segments.rs`、取り込み名の正規化） | リストのキーの作り方を揃える（§3.3） |
| 商談メモ（`src/deal_note`、録画と取引の結び付けは PR #577 で作り直し中） | 結び付けの判定は deal_note の関数を使う（§5、RL07 は #577 のマージ後） |
| 案件管理（`src/handlers/job_copy_live`）・コンサルKPI（`src/handlers/cs_dashboard`） | CS の案件の表示はここにある。この基盤は分類・割り振り・議事・宿題の **記録と集計** を受け持ち、画面は後で案件管理に足す |
| 求人の自動作成（`jobgen_auto_runs`、ADR-040）・報告書のスライド | 「案件進行方法出し」の初稿・MTG 資料は、既存の成果物を参照で持つだけ（作り直さない） |
| HubSpot の関所（`src/hubspot/gateway.rs`）・Zoom の取得（`talk_review`） | 本番の取り込み（後のタスク）はこれを使う。モック版では使わない |
| 監査 Turso・`data/hellowork.db` | モック版では触らない。表の名前はすべて `ops_` で始め、将来どこに置いても既存の表とぶつからないようにする |

### 1.1 既存の画面と数字が違うところと、その照合（PR #602 レビュー 必-4）

同じ言葉で違う数を出さないよう、この基盤の数には別の名前を付け、違いの中身を出せるようにする。

| この基盤 | 既存 | 違い | 照合のしかた |
|---|---|---|---|
| 配布の回の消化（RL02。名前は「配布の回の消化」とし、「リストの架電状況」とは呼ばない） | トークの振り返りの「リストの架電状況」（`src/crm/talk_review/list_coverage.rs`）。母数 ＝ **今の** 条件に合う取引、架電 ＝ Zoom 純正連携の HubSpot の通話を取引と **コンタクト経由** の関連で結んだもの、直近 90 日 | 母数を **配った時点** の対象で固定する。架電は版の元（今は Zoom Phone）の架電に、架電そのもの・照合した HubSpot の通話の **取引への直接の関連** で付ける。コンタクト経由だけの関連は消化に入れない | `list_consumption` がコンタクト経由だけで付く取引の数を別の列（`deals_contact_only`）で返す。これを足すと既存の画面の数え方に近づく。架空データで、コンタクト経由だけの通話がある取引を入れて確かめる（RL02） |
| アポの成果を持つ人（RL04） | トークの振り返りのアポ数（`src/crm/talk_review/counts.rs`）。アポ取得者（BPO はアポ獲得者）に付けるのは、取得日（`aposyutokubi` / `bpo_appo_date`）がステージに入った日と **同じ月** のときだけ。違えば取引担当 | 同じにする（§6.3）。取得者が残り続ける取引で、月をまたいで再取得したアポを担当に付ける | 架空データで、取得日が前の月の再取得のアポを入れて確かめる（RL04） |
| 架電数（RL01 の `calls`、版 1 は Zoom Phone） | 営業KPI の「架電数」（Zoom の通話ログの `Auto Recorded`） | 版 1 の `calls` は外向きの発信の全部。つながったものは `connected_calls` | `ops_v_call_reconciliation`（RL04）で Zoom Phone と HubSpot を並べる。どちらを正にするかは照合の結果を見てオーナーが決める（§9） |

本番の取り込み（後のタスク）は、既存の読み取り（`list_coverage.rs` の日ごとの通話の検索と関連の読み取り、`live_dials` の Zoom の通話ログ）と **同じ日を二重に読まない** ようにする。新しく Zoom・HubSpot を読む所は作らず、HR_HR の中の共有の読み口から書き出す（§6.9）。

---

## 2. 構成

```
src/rikurozi_ops/            … ライブラリ（`src/lib.rs` に `pub mod rikurozi_ops;` の 1 行だけ足す）
  mod.rs / db.rs / readonly.rs / time.rs …
  migrations/NNNN_*.sql      … 素の SQL。include_str! で埋め込む（src/ の下なので Docker のコンテキストに入る）
  fixtures/*.sql, *.jsonl    … 架空のサンプル
src/bin/rikurozi_ops.rs      … CLI（init-db / load-sample / query / report / ingest …）
data/rikurozi_ops/           … 手元の DB（コミットしない。.gitignore 済み）
```

- アプリの起動・ルーター（`main.rs`・`lib.rs` の `build_app`）には **つながない**。Docker のビルド対象（`--bin rust_dashboard`）も変わらない。
- 層は 3 つ: **raw**（取り込んだ元の JSON）→ **core**（メンバー・ユニット・日付で切れる表）→ **ビュー**（`ops_v_` で始まる。画面・報告・照合はビューだけを読む）。
- SQL は SQLite の方言のうち libSQL（Turso）でもそのまま通るものだけ（`STRICT`・`CHECK`・外部キー・トリガー・ビュー・`WITH`・ウィンドウ関数は可。拡張モジュール・`ATTACH` は不可）。

### 型と書き方の決まり（全テーブル共通）

- テーブルは `STRICT`。接続のたびに `PRAGMA foreign_keys = ON`。
- 時刻 `*_at`: `TEXT`、UTC の `YYYY-MM-DDTHH:MM:SSZ`（秒まで・末尾 `Z`）。
- 業務日 `*_date` / `day`: `TEXT`、日本時間の `YYYY-MM-DD`（時刻に 9 時間足した日付）。
- 月 `month`: `TEXT`、`YYYY-MM`。真偽: `INTEGER` 0/1。
- メンバー・ユニットの ID は人が読める `TEXT`（`m-001`、`u-fs-1`）。それ以外の ID は `INTEGER PRIMARY KEY`。
- 外部の ID は `TEXT`。`UNIQUE (source, 外部ID)` で取り直しを上書きにする。
- 🔒 = 個人情報・顧客情報になりうる列。モック版では架空の値だけ。本番で入れるかは §9 で決める。
- 現在時刻は CLI の入口でだけ取る。ライブラリの関数は時刻を引数で受け取る（テストで固定するため）。

---

## 3. テーブル

### 3.1 組織・暦・指標（RL01）

#### `ops_units`

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| unit_id | TEXT | PK | 例 `u-fs-1` |
| name | TEXT | NOT NULL | |
| department | TEXT | NOT NULL, CHECK IN (`fs`,`bpo`,`cs`) | 新規営業 / アポ取りのコールセンター / CS |
| active_from | TEXT | NOT NULL | 業務日 |
| active_to | TEXT | NULL | 業務日（この日を含まない）。NULL＝今も |

#### `ops_members`

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| member_id | TEXT | PK | 例 `m-001` |
| display_name | TEXT | NOT NULL | 🔒 |
| role | TEXT | NOT NULL, CHECK IN (`player`,`unit_lead`,`manager`) | |
| department | TEXT | NOT NULL, CHECK IN (`fs`,`bpo`,`cs`) | |
| cohort | TEXT | NULL | 入社のまとまり |
| joined_on / left_on | TEXT | NULL | 業務日 |

#### `ops_member_identities`

| 列 | 型 | 制約 |
|---|---|---|
| source | TEXT | NOT NULL, CHECK IN (`hubspot_owner`,`zoom_user`,`zoom_phone_user`,`google`) |
| external_id | TEXT | NOT NULL 🔒（メールを ID にする場合がある） |
| member_id | TEXT | NOT NULL, FK → ops_members |
| | | PK (source, external_id) |

担当者がこの表に無い活動は `member_id` を NULL で入れ、`ops_v_unmapped_activities` に件数を出す。推測で人に当てない。

#### `ops_unit_memberships` — 所属の期間

| 列 | 型 | 制約 |
|---|---|---|
| member_id | TEXT | NOT NULL, FK → ops_members |
| unit_id | TEXT | NOT NULL, FK → ops_units |
| valid_from | TEXT | NOT NULL（含む） |
| valid_to | TEXT | NULL（含まない）。CHECK (valid_to IS NULL OR valid_to > valid_from) |
| | | PK (member_id, valid_from) |

- **同じメンバーの期間の重なりは書き込みのときに拒否する**（トリガー。レビュー指摘 必-5）。異動日は `前.valid_to = 次.valid_from` で重ならない。
  ```sql
  CREATE TRIGGER ops_unit_memberships_no_overlap_ins BEFORE INSERT ON ops_unit_memberships
  WHEN EXISTS (SELECT 1 FROM ops_unit_memberships m
               WHERE m.member_id = NEW.member_id
                 AND (NEW.valid_to IS NULL OR m.valid_from < NEW.valid_to)
                 AND (m.valid_to IS NULL OR NEW.valid_from < m.valid_to))
  BEGIN SELECT RAISE(ABORT, 'ops_unit_membership_overlap'); END;
  -- UPDATE 用も同じ条件に `AND m.rowid <> OLD.rowid` を足して作る
  ```
- 日付 `d` の所属: `valid_from <= d AND (valid_to IS NULL OR d < valid_to)`。これでメンバー × 業務日の所属は 1 つに決まる。

#### `ops_calendar_days`

| 列 | 型 | 制約 |
|---|---|---|
| day | TEXT | PK |
| month | TEXT | NOT NULL |
| is_business_day | INTEGER | NOT NULL, CHECK IN (0,1) |
| note | TEXT | NULL |

- 日ごとの実績のビューは **暦から日を作らない**（活動・出来事の日から作る）。暦に無い日の実績も個人・ユニットの集計から欠けない（レビュー指摘 必-5）。
- 暦に無いのに実績がある日は `ops_v_calendar_gaps` に出す。営業日の進捗（RL02）は暦が要るので、欠けた日が月にあればその月の進捗に印を付ける。

#### `ops_metrics` / `ops_metric_definitions` — 指標と、その数え方の版（レビュー指摘 直-1）

`ops_metrics`: metric TEXT PK、label TEXT NOT NULL。

`ops_metric_definitions`:

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| metric | TEXT | NOT NULL, FK → ops_metrics | |
| version | INTEGER | NOT NULL, CHECK (version >= 1) | |
| source | TEXT | NOT NULL | 数える元（`ops_activities.source` または `ops_funnel_events.source` の値） |
| valid_from_month | TEXT | NOT NULL | この版を使う最初の月 |
| valid_to_month | TEXT | NULL | この月から使わない（含まない）。NULL＝今も |
| reference | TEXT | NULL | 照合する元（例 `営業KPI の架電数`） |
| note | TEXT | NULL | |
| | | PK (metric, version) | |

- 版の期間は同じ指標で重ならない（トリガーで拒否）。
- **版は書き換えない**: `metric`・`version`・`source`・`valid_from_month` の UPDATE はトリガーで拒否。`valid_to_month` は NULL → 値 のときだけ書ける。数え方を変えるときは、今の版を閉じて新しい版を足す。これで過去の月の数字は、その月に使っていた版のまま変わらない。
- ビューは「出来事の業務日の月に有効な版」の `source` で数える。

初期値（版 1、`valid_from_month = '2026-01'`）:

| metric | label | source | 定義（§6 で HubSpot・Zoom のどこから作るか） |
|---|---|---|---|
| `calls` | 架電数 | `zoom_phone` | `ops_activities` の `activity_type='call'`・`direction='outbound'` の件数 |
| `connected_calls` | つながった架電 | `zoom_phone` | 上のうち `call_result='connected'` |
| `contacts` | 接触数 | `hubspot` | `ops_funnel_events` の `contact` |
| `decision_maker_contacts` | 決定者以上との接触 | `hubspot` | 上のうち `decision_level IN ('decider','approver')` |
| `appointments` | アポ数 | `hubspot` | `appointment` |
| `meetings_held` | 商談数 | `hubspot` | `meeting_held` |
| `yomi` | ヨミ数 | `hubspot` | `yomi` |
| `won` | 成約数 | `hubspot` | `won` |
| `lost` | 失注数 | `hubspot` | `lost` |

架電数は Zoom Phone を数える元にし、HubSpot の通話は照合（`ops_v_call_reconciliation`、RL04）で並べる [決 2026-12-17: 両方取って突き合わせる。どちらを正にするかは照合の結果を見て決める]。

#### `ops_settings` — しきい値・重みなどの設定（RL01 で表だけ作る）

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| key | TEXT | PK | 例 `list_batch.min_deals`・`cs_assign.load_weight` |
| value | TEXT | NOT NULL | 数値も文字で持ち、読む側で検査する |
| note | TEXT | NULL | 何の値か・仮かどうか |

- しきい値・重み・既定値は **コード（Rust の定数）に書かず**、この表から読む。初期値は各タスクのマイグレーションの `INSERT OR IGNORE` で入れる（手元で変えた値は、後のマイグレーションで上書きされない）。
- 読むときに値が無い・形が違うときはエラーにする（黙って既定値に戻さない）。
- RL01 が入れる行: `funnel.rule_version` = `1`（集計に使う出来事の決まりの版。§3.4）。

#### `ops_monthly_targets`

| 列 | 型 | 制約 |
|---|---|---|
| month | TEXT | NOT NULL |
| scope_type | TEXT | NOT NULL, CHECK IN (`member`,`unit`,`department`) |
| scope_id | TEXT | NOT NULL（member_id / unit_id / `fs`・`bpo`・`cs`） |
| metric | TEXT | NOT NULL, FK → ops_metrics |
| target_value | INTEGER | NOT NULL, CHECK (>= 0) |
| | | PK (month, scope_type, scope_id, metric) |

目標の元（誰がどこで決めているか）は未確認。モック版は手で入れる。

### 3.2 raw（RL01・RL03）

#### `ops_raw_records`（RL01）

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| raw_id | INTEGER | PK | |
| source | TEXT | NOT NULL, CHECK IN (`hubspot`,`zoom_phone`,`zoom_meeting`,`sheet`,`manual`) | 取り込み元。`ops_activities.source` と同じ語を使う（レビュー指摘 必-3） |
| object_type | TEXT | NOT NULL | 例 `deal`・`deal_stage_history`・`call`・`call_log`・`recording` |
| external_id | TEXT | NOT NULL | |
| payload_json | TEXT | NOT NULL, CHECK (json_valid(payload_json)) | 🔒 |
| source_updated_at | TEXT | NULL | 元での最終更新 |
| fetched_at | TEXT | NOT NULL | |
| status | TEXT | NOT NULL, CHECK IN (`applied`,`rejected`,`pending_ref`) | core に反映したか |
| error_code | TEXT | NULL | `rejected`・`pending_ref` の理由コード |
| | | UNIQUE (source, object_type, external_id) | |

取り込みの記録 `ops_ingest_runs`・`ops_ingest_errors` と、異常な行・再取り込みの扱いは RL03 の仕様書に書く（レビュー指摘 必-4、PR #602 レビュー 必-2）。要点:

- `ops_raw_records` の 1 行 ＝ その記録の **受理した版**（`applied`）。一度も受理していない記録だけ、最後に来た版を `rejected` か `pending_ref` で持つ。
- 受理した版がある記録に、参照先がまだ無い新しい版が来たら、raw も core も変えずに **参照待ちの版** を `ops_raw_pending`（記録ごとに 1 つ）に置く。参照先が来たら、その版が受理した版より新しいときだけ反映して raw を置き換える。
- 不正な版は、受理した版も参照待ちの版も上書きしない（件数と `ops_ingest_errors` に残すだけ）。
- 新しいかどうかは `source_updated_at` を **マイクロ秒まで** 比べる（小数を 6 桁にそろえる。7 桁目以降は切り捨て）。同じ時刻なら後に届いた方を新しいとする。core の時刻（`occurred_at` など）は秒にそろえる。
- 参照待ちの版がある記録に、さらに部分の更新が来たら、`data` を項目ごとに重ねる（新しい版にある項目で上書きし、無い項目は前の版の値を残す）。

| 入力 | raw | core |
|---|---|---|
| JSON として読めない・必須の ID が無い | 入れない。`ops_ingest_errors` に行番号と理由コードだけ（中身は書かない） | 変えない |
| 読めるが値が不正 | 受理した版・参照待ちの版が無ければ `rejected` で保存。あれば変えない | 変えない |
| 参照先がまだ無い | 受理した版が無ければ `pending_ref` で保存、あれば `ops_raw_pending` に置く | 変えない。参照先が来たら反映 |
| 受理した版（または参照待ちの版）より古い | 変えない（件数だけ `stale`） | 変えない |
| 同じか新しい | 上書きして `applied` | 反映。入力に **無い** 任意の項目は既存の値を残す。**null と書かれた** 項目は空にする |

### 3.3 顧客・リスト・取引（RL01）

#### `ops_companies`

company_id INTEGER PK / hubspot_company_id TEXT UNIQUE NULL / name TEXT NOT NULL 🔒。

#### `ops_lists` と `ops_list_sources` — リストと、その出どころ（レビュー指摘 必-1）

`ops_lists`: list_id INTEGER PK / list_key TEXT NOT NULL UNIQUE / name TEXT NOT NULL / segment TEXT NULL。

`ops_list_sources`:

| 列 | 型 | 制約 |
|---|---|---|
| source | TEXT | NOT NULL, CHECK IN (`hubspot_pipeline`,`hubspot_import`,`manual`) |
| source_key | TEXT | NOT NULL |
| list_id | INTEGER | NOT NULL, FK → ops_lists |
| | | PK (source, source_key) |

- 1 つのリストに出どころを複数ぶら下げられる（パイプラインと取り込み名が同じ配布を指す場合、両方を同じ `list_id` に当てる）。同じかどうかは `ops_list_sources` で決め、推測で寄せない。
- `list_key` の作り方 [案]: `{source}:{source_key}`。取り込み名は `list_segments.rs` の `import_name` と同じく、末尾の「 (31-40)」のような分割の印を外してから使う。

#### `ops_list_batches` と `ops_list_batch_deals` — 配布の回（レビュー指摘 必-1）

`ops_list_batches`:

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| batch_id | INTEGER | PK | |
| list_id | INTEGER | NOT NULL, FK → ops_lists | |
| batch_key | TEXT | NOT NULL | 例 `2027-01`。UNIQUE (list_id, batch_key) |
| distributed_on | TEXT | NOT NULL | 配った業務日 |
| closes_on | TEXT | NULL | 締め日（この日を含まない）。NULL＝締めていない |

`ops_list_batch_deals`（配った時点の対象。後から取引が増えたり移ったりしても、この回の母数は変わらない）:

| 列 | 型 | 制約 |
|---|---|---|
| batch_id | INTEGER | NOT NULL, FK → ops_list_batches |
| deal_id | INTEGER | NOT NULL, FK → ops_deals |
| member_id | TEXT | NULL, FK → ops_members（配った相手。全体に配ったなら NULL） |
| | | PK (batch_id, deal_id) |

- 同じリストを翌月に配り直したら、別の回（`batch_key` が違う）として持つ。
- 回の **結果**（アポ・商談・成約）の付け方（PR #602 レビュー 必-1）: 同じ取引が何回も配られたとき、結果の出来事はその出来事の日 **以前で最も新しい回** だけに付ける（1 つの出来事は 1 つの回にだけ）。見る期間は配った日から `ops_settings` の `list_batch.outcome_days` 日（初期値 120 日、[仮]）まで。回の **活動**（最初の架電）は、その回の期間（配った日から締め日の前日まで）の架電だけ。
- 消化の数え方（RL02）: 回の対象の取引のうち、`distributed_on` 以降 `min(締め日, 見る日の翌日)` より前に、外向きの架電が 1 件以上ある取引の割合。架電の取引は、架電そのものに付いた取引、無ければ HubSpot の通話との照合（`ops_call_matches`）で付いた取引。
- 配布の回の作り方 [決 2026-12-17 オーナー: §6.7 の案 1]: 取引担当（`hubspot_owner_id`）を同じ日に同じ人へまとめて付け替えた取引の集まりを 1 回の配布とみなし、`ops_list_batches` を作る（RL08）。手で入れた回（`manual`）も同じ表に並べられる。

#### `ops_deals`

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| deal_id | INTEGER | PK | |
| hubspot_deal_id | TEXT | NULL, UNIQUE | |
| company_id | INTEGER | NULL, FK → ops_companies | |
| name | TEXT | NOT NULL | 🔒 |
| pipeline | TEXT | NOT NULL | 今のパイプライン ID |
| stage | TEXT | NOT NULL | 今のステージ ID |
| owner_member_id | TEXT | NULL, FK → ops_members | 今の取引担当 |
| created_at | TEXT | NOT NULL | |

#### `ops_deal_stage_history`

deal_id FK / pipeline / stage / entered_at / entered_date / PK (deal_id, stage, entered_at)。

#### `ops_deal_roles` — 取引の役割ごとの担当の履歴（レビュー指摘 必-2、CS 割り振り）

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| deal_id | INTEGER | NOT NULL, FK → ops_deals | |
| role | TEXT | NOT NULL, CHECK IN (`owner`,`consultant`,`appointment_setter`,`bpo_appointment_setter`,`contact_recorder`) | 取引担当 / コンサル担当 / アポ取得者 / アポ獲得者（BPO）/ 接触入力者 |
| member_id | TEXT | NULL, FK → ops_members | 対応表に無ければ NULL |
| external_owner_id | TEXT | NULL | HubSpot の owner ID（対応表に無い人も残す） |
| valid_from_at | TEXT | NOT NULL | この担当になった時刻 |
| | | PK (deal_id, role, valid_from_at) | |

- 「その時点の担当」を引ける。受け渡し（アポ取得者 → 商談の担当、営業 → コンサル）を、受け渡した当時の担当で分析できる。
- 空にした変更も `member_id` と `external_owner_id` が NULL の行として残す。

#### `ops_deal_links` — 別の取引とのつながり（レビュー指摘 必-2）

| 列 | 型 | 制約 |
|---|---|---|
| from_deal_id | INTEGER | NOT NULL, FK → ops_deals |
| to_deal_id | INTEGER | NOT NULL, FK → ops_deals |
| link_type | TEXT | NOT NULL, CHECK IN (`accounting`,`renewal`,`option`,`other`) |
| source | TEXT | NOT NULL |
| | | PK (from_deal_id, to_deal_id, link_type), CHECK (from_deal_id <> to_deal_id) |

- 向き: `from` ＝ 元の取引（商談・成約した取引）、`to` ＝ そこから作られた取引（計上・継続・オプション）。取り込みでもこの向きで入れる。
- `accounting` の `to` 側（計上の取引）からは商流の出来事を作らない（同じ受注を二重に数えないため。RL04）。

[確 2026-12-17、HubSpot を読んで確認] 新規営業の取引は **同じ取引 ID のまま** パイプラインを移る: アポ前 → 商談（`TEL_アポ日確定` でワークフローが移す）→ 納品管理（商談の `成約` でワークフローが移す）。成約のときワークフローが **計上パイプラインに別の取引を作り、元の取引と取引どうしの関連** で結ぶ。だから上流の架電と後の成約は同じ `deal_id` でたどれ、計上の取引は `accounting` のつながりでたどる。継続・オプションの取引（取引名から別の取引と読める）の作られ方は確かめていない [案: `renewal`・`option` で結ぶ。元をどう特定するかは取り込みのタスクで調べる]。

### 3.4 商流の出来事と活動（RL01）

> **前提: 商談と CS の MTG の事実は、HubSpot の取引のステージの記録だけにある。** HubSpot の会議（会議のオブジェクト）はごく一部しか記録されないので、商談・MTG を数える元にしない。Zoom の録画は、取引に結び付けて中身を見るための材料で、件数は数えない（§5）。「商談をした」の正は、人が取引を商談後のステージへ移したこと（§6.4）。

#### `ops_funnel_events`

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| event_id | INTEGER | PK | |
| deal_id | INTEGER | NOT NULL, FK → ops_deals | |
| member_id | TEXT | NULL, FK → ops_members | その出来事の成果を持つ人（§6 の付け方） |
| event_type | TEXT | NOT NULL, CHECK IN (`contact`,`appointment`,`appointment_cancelled`,`meeting_held`,`yomi`,`won`,`lost`) | |
| occurred_at | TEXT | NOT NULL | |
| occurred_date | TEXT | NOT NULL | 業務日 |
| decision_level | TEXT | NULL, CHECK IN (`person`,`decider`,`approver`) | 担当者 / 決定者 / 決裁者。不明は NULL |
| agreed | INTEGER | NULL, CHECK IN (0,1) | 価値合意があったか（ヨミで使う） |
| detail | TEXT | NULL | 例 ヨミの区分 `A`〜`D` |
| source | TEXT | NOT NULL, CHECK IN (`hubspot`,`zoom_phone`,`zoom_meeting`,`manual`) | |
| source_event_key | TEXT | NOT NULL | 元で一意になる文字列 |
| | | UNIQUE (source, source_event_key) | |

手書きメモの「決裁者以上か」「合意しているか」は `decision_level` と `agreed` で持つ。HubSpot のヨミのステージ名（D＝担当者との価値合意、C＝決定者、B＝決裁者、A＝契約手続き中）から作れる（§6）。

#### `ops_activities` / `ops_activity_bodies`

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| activity_id | INTEGER | PK | |
| source | TEXT | NOT NULL, CHECK IN (`hubspot`,`zoom_phone`,`zoom_meeting`) | |
| source_activity_id | TEXT | NOT NULL | UNIQUE (source, source_activity_id) |
| activity_type | TEXT | NOT NULL, CHECK IN (`call`,`meeting`,`email`,`note`,`task`) | |
| member_id | TEXT | NULL, FK → ops_members | |
| deal_id | INTEGER | NULL, FK → ops_deals | |
| company_id | INTEGER | NULL, FK → ops_companies | |
| occurred_at / occurred_date | TEXT | NOT NULL | |
| duration_sec | INTEGER | NULL, CHECK (>= 0) | |
| direction | TEXT | NULL, CHECK IN (`outbound`,`inbound`) | |
| call_result | TEXT | NULL, CHECK IN (`connected`,`no_answer`,`busy`,`voicemail`,`other`) | |
| counterpart_tail | TEXT | NULL | 相手番号の下 9 桁（照合用）🔒 |
| deal_via | TEXT | NULL, CHECK IN (`direct`,`contact`) | `deal_id` の付き方。`direct` ＝ 活動と取引の直接の関連、`contact` ＝ コンタクト経由の関連だけ（§1.1） |
| raw_id | INTEGER | NULL, FK → ops_raw_records | |

`ops_activity_bodies`: activity_id PK FK / body_text 🔒（本文だけ分け、本番で入れない選択をできるようにする）。

#### `ops_call_matches` — Zoom Phone と HubSpot の通話の対応（表は RL01、作るのは RL04）

| 列 | 型 | 制約 |
|---|---|---|
| zoom_activity_id | INTEGER | PK, FK → ops_activities |
| hubspot_activity_id | INTEGER | NOT NULL UNIQUE, FK → ops_activities |
| method | TEXT | NOT NULL（例 `tail9_3min:v1`） |
| matched_at | TEXT | NOT NULL |

照合の決まり [案、`talk_review` の既存の照合に揃える]: 同じメンバー・外向き・相手番号の下 9 桁が同じ・開始時刻の差が 3 分以内のうち、いちばん近いもの。1 本は 1 本にだけ。これで Zoom Phone の架電にも取引が付き、リストの消化に入る。付かない架電は総数には入るが消化には入らず、`ops_v_call_reconciliation` に件数を出す。
- 決めきれない組は付けない: いちばん近い候補が同じ差で 2 本以上あり、それぞれの取引が違うときは、どれにも付けず件数を出す（PR #602 レビュー 直-2）。
- 訂正が来たら付け直す: 取り込みで活動の時刻・相手番号・メンバーが変わったら、その活動の対応を消し、照合をやり直す（RL03・RL04）。
- この「同じ通話」の窓（3 分）は、トークの振り返りで発信者を探す窓（`talk_review/zoom.rs`）とは用途が違う。

### 3.5 CS（RL05・RL06）

#### `ops_cs_engagements` — CS の案件（受注 1 回 ＝ 1 行）

| 列 | 型 | 制約 | 説明 |
|---|---|---|---|
| engagement_id | INTEGER | PK | |
| deal_id | INTEGER | NOT NULL UNIQUE, FK → ops_deals | 納品管理に移った取引（§6.8） |
| received_at / received_date | TEXT | NOT NULL | 受注（成約のステージに入った時刻） |
| status | TEXT | NOT NULL, CHECK IN (`active`,`ended`) | |

#### 案件分類: `ops_cs_class_axes` / `ops_cs_class_values` / `ops_cs_classifications`

- 軸（`axis`）ごとに値の候補を持つ。軸は表のデータで足せる（コードに書かない）。
- `ops_cs_class_axes`: axis PK / label / source CHECK IN (`hubspot`,`hrhr`)。
- `ops_cs_class_values`: axis FK / value / label / PK (axis, value)。
- `ops_cs_classifications`（履歴）:

| 列 | 型 | 制約 |
|---|---|---|
| engagement_id | INTEGER | NOT NULL, FK |
| axis | TEXT | NOT NULL |
| value | TEXT | NOT NULL。FK (axis, value) → ops_cs_class_values |
| method | TEXT | NOT NULL, CHECK IN (`auto`,`manual`) |
| decided_by | TEXT | NOT NULL（`auto:v1` のような手順の版、または member_id） |
| decided_at | TEXT | NOT NULL |
| | | PK (engagement_id, axis, decided_at) |

- 今の分類 ＝ その案件・軸の最新の行。**人が決めた（manual）後は、自動の手順は書かない。**
- 初期の軸。HubSpot の項目から決まる 2 つと、HR_HR で持つ 6 つ:

| axis | source | 値 | 作り方 |
|---|---|---|---|
| `contract_type` | hubspot | HubSpot の「契約種別」の値（FS 新規 / FS 再契約 / CS 継続 / CS 深耕 / CS 紹介 / 再契約 / その他） | 取引の `contract_type` をそのまま |
| `contract_round` | hubspot | `first` / `repeat` | 取引の `number_of_sales`（売上回数）が 1 なら `first`（案件管理・コンサルKPI と同じ判定） |
| `job_category` | hrhr | 職種の大分類（ドライバー・物流 / 製造・軽作業 / 介護・医療・福祉 / 販売・接客・サービス / 事務・管理 / 技術・IT / 建設・設備 / その他） | 人が選ぶ |
| `hiring_difficulty` | hrhr | 採用難易度（高い / 普通 / 低い） | 人が選ぶ |
| `headcount_band` | hrhr | 募集人数（1 名 / 2〜4 名 / 5〜9 名 / 10 名以上） | 人が選ぶ |
| `primary_media` | hrhr | 主な媒体（Indeed / AirWork / その他の求人媒体 / 複数 / 未定） | 人が選ぶ |
| `region` | hrhr | 地域（北海道・東北 / 関東 / 中部 / 近畿 / 中国・四国 / 九州・沖縄） | 人が選ぶ |
| `support_pattern` | hrhr | 進め方の型（軽め / 標準 / 重点 / 未定） | 下の決まりで自動の案を出し、人が直せる |

> **[仮・一般論] オーナーの業務に合わせて後で改修する前提。**
> 2026-12-17 オーナー決定: 「進め方の型」と割り振りの決め方は「一般論で設計してよい。ただし後で改修の余地があるとメモを残す」。
> 上の `job_category` 〜 `support_pattern` の値と、下の進め方の型・割り振りの決め方は、採用コンサルの一般的な型として置いた仮のもの。**値・決まり・重みはコードに書かず、表（`ops_cs_class_values`・`ops_cs_pattern_rules`）と `ops_settings` の行で持つ**ので、業務に合わせるときは行を変える・足すだけで済む。
> 今は人が選ぶ軸も、元になる情報が決まれば自動にできる（例: 職種・勤務地は求人票（0-420）の項目、採用難易度は HR_HR の求人市場の分析）。どこから取るかは後で決める。

- 進め方の型の決まり（`ops_cs_pattern_rules`、版つき）[仮・一般論]: 優先の高い順に最初に当たった行の型。どれにも当たらず、`hiring_difficulty` か `headcount_band` のどちらかが分かっていれば `ops_settings` の `cs_pattern.default`（標準）。どちらも分からなければ書かない。
  - 採用難易度が高い → 重点
  - 募集人数が 10 名以上 → 重点
  - 採用難易度が低い かつ 募集人数が 1 名 → 軽め
  - 型の意味（仮）: 軽め ＝ 原稿の見直しが中心で MTG は少なめ、標準 ＝ 原稿の改善と定期 MTG、重点 ＝ 媒体を足し MTG の回数を増やす。

#### CS 割り振り

- 割り振りの事実は HubSpot の取引の「コンサル担当」（`consultant`）の変更履歴 → `ops_deal_roles`（role `consultant`）。HubSpot が正。
- 候補の提案 `ops_cs_assignment_suggestions`（engagement_id / generated_at / rank / member_id / score / open_load / reason_code / rule）[仮・一般論。後で改修する前提]:
  - 候補になる人: CS の担当者（在籍中）。**最後は人が選ぶ**（候補は提案だけ）。
  - 点数 ＝ 得意の一致の加点 − 担当の負荷。得意は `ops_cs_member_specialties`（メンバー × 軸 × 値。例 得意な職種・地域）に持ち、案件の今の分類と一致した軸ごとに `ops_settings` の `cs_assign.match_weight.<軸>` を足す（初期値: 職種 2・地域 1）。負荷は進行中の担当件数 × `cs_assign.load_weight`（初期値 1）。
  - 点数の高い順、同じなら負荷の少ない順、member_id の順で `cs_assign.max_candidates`（初期値 3）人まで。どの軸が一致したかを `reason_code` に残し、手順の版を `rule` に残す。
  - 重みを変える・軸を足す（例 媒体の経験）ときは `ops_settings` の行を足すだけ。
- 時点をそろえる（PR #602 レビュー 必-6）: 割り振りの状態・負荷・候補は、すべて **見る日（`as_of`、業務日）の終わりの時点** で決める。受注はその日までのもの、担当はその日までに入った最後の値、負荷はその日の時点で担当している進行中の案件の数。
- 担当の状態は 3 つに分ける: `assigned`（対応表にいる人）、`unmapped`（HubSpot に担当はいるが対応表に無い）、`unassigned`（担当なし）。候補を出すのは `unassigned` だけ。
- 初めて割り振った時刻（受注の時点で担当がいれば受注の時刻、いなければ受注の後に最初に担当が入った時刻）と、今の担当に替わった時刻を分けて持つ。割り振りまでの日数は前者で数える。
- 案件の単位: 取引 1 件につき 1 案件（同じ取引がもう一度成約に入っても最初の受注のまま）。再契約が別の取引として作られた場合は、その取引で別の案件になる [案。再契約の取引の作られ方は本番のデータで確かめる]。
- 候補を HubSpot に書く処理は作らない（人が HubSpot か、承認後に ADR-018 の書き込み経路で）。

#### MTG・準備・議事・宿題（RL06）

- `ops_cs_meetings`: cs_meeting_id PK / engagement_id FK / kind CHECK IN (`kickoff`,`regular`,`renewal`,`other`) / seq NULL（回の番号。定期 MTG（`regular`）は回で分けないので、ステージの記録から作る行は NULL。初回・継続・人の予定のためだけに残る。RL41）/ scheduled_at NULL / held_at NULL / held_date NULL / source / source_key / held_source_key NULL UNIQUE（予定の行に入れた実施の記録のキー）/ moved_from_engagement_id NULL FK（RL45 で元の契約の案件に移した MTG の、もともとの案件）/ UNIQUE (source, source_key)。人が入れた予定の行は、同じ案件・種類・回（定期 MTG は回を見ない。RL41）の実施の記録が来たら **同じ行に** 実施の時刻を入れる（予定に付けた準備が実施の MTG に残る）。継続 MTG（`renewal`）は、継続MTG のステージとヨミ 4 段のうち、同じ契約の回でいちばん早く入った記録 1 件だけ（契約の回は継続済・解約済に入った記録で区切る。表 `ops_cs_renewal_round_ends`。RL42）。別の取引として作った継続は `ops_deal_links` の `renewal`（`source = 'derived'`）で元の契約に結び付け、継続の取引の契約開始日・作成日の遅い方までの記録を元の契約の回に数える（RL45）。
- `ops_unit_feedback_records`: record_no PK / day / target_member_id FK / issue / next_action。ユニット長の声かけ・1on1・FB の記録（1 行 1 件）。シートの入力のタブを `feedback-import` で丸ごと入れ替える。見張り R18（FB の記録が 0 件のユニット）が使う。見張りそのもの（`export-watch`）は表を持たず、毎回 DB から判定して書き出す（RL44）。
  - 実施の事実は、納品管理のステージ（運用MTG実施前 → 運用MTG実施済、定期1〜11、継続MTG・ヨミ 4 段（RL42））に入った記録から作る [案]。早巻き（継続_定期実施前）は数えない（2026-12-21 オーナー決定）。録画との対応は RL07 の `ops_cs_meeting_segments`。
- `ops_cs_prep_items`（案件進行方法出し・引き継ぎの材料）: prep_id PK / engagement_id FK / cs_meeting_id NULL FK（(engagement_id, `COALESCE(cs_meeting_id, 0)`, kind) の式の UNIQUE INDEX で、MTG なしでも 1 行）/ kind FK → `ops_cs_prep_kinds`（kind PK / label。初期の行は `mtg_deck`・`job_draft`・`handoff_sheet`（初回シート）[仮]・`plan`（プラン）[仮]。行を足せば種類が増える）/ status CHECK IN (`not_started`,`drafting`,`ready`,`used`) / external_kind CHECK IN (`jobgen_auto_run`,`report_slides`,`url`,`none`) / external_ref NULL / updated_at / updated_by。中身は持たず、既存の成果物（求人の自動作成の実行、報告書のスライド）を参照する。
- `ops_cs_minutes`（議事データ・社内向け）: cs_meeting_id PK FK / summary 🔒 / decisions 🔒 / risks 🔒 / status CHECK IN (`draft`,`confirmed`) / produced_by（`auto:vN` か member_id。作った人）/ confirmed_by NULL / confirmed_at NULL（確定した人と時刻）/ updated_at / hubspot_note_id NULL。
- `ops_cs_followup_tasks`（宿題（修正）タスク・対顧客）: task_id PK / cs_meeting_id FK / engagement_id FK / party CHECK IN (`customer`,`us`)（顧客にお願いすること / こちらが直すこと）/ title 🔒 / detail 🔒 / due_date NULL / status CHECK IN (`draft`,`issued`,`done`,`cancelled`) / issued_at NULL / closed_at NULL / hubspot_task_id NULL / source_key UNIQUE。
- 議事と宿題の **本番の置き場所** は HubSpot のメモ・タスクを第一候補にする（業務の履歴は HubSpot、ADR-005/013）[案]。モック版はこの表に下書きとして持つ。

#### CS の業務の段階（RL09）[案・仮]

- 2026-12-18 のオーナーのメモ（CS の案件管理の流れ）の段階を、案件ごとのチェック表にする。目的は、マネジメントする人が漏れ（期限を過ぎた段階）を見られることと、業務の手順書の骨組みにすること。
- `ops_cs_step_defs`（段階の定義）: step_key / seq / phase（引き継ぎ・契約開始・MTG の準備・MTG・MTG の後・求人の掲載・運用）/ label / scope（案件に 1 つ・MTG ごと・週ごと）/ meeting_kind / actor（`fs`・`cs`・`lead`・`external`）/ anchor と offset_days（期限）/ auto（自動で済みにする事実）/ active。**段階・期限・担い手は行で持ち、コードに書かない。**
- `ops_cs_step_marks`（人が付けた「済み」「対象外」の履歴）: (案件, 段階, scope_ref, decided_at)・decided_by・証拠の種類と URL / HubSpot の ID。本文は持たない。
- 既にある事実（割り振り・MTG の実施・準備・議事の確定・宿題の発行）から分かる段階は自動で済みにし、同じ事実を 2 か所に持たない。状態と期限は見る日（`as_of`）の時点で決める（割り振りと同じ）。
- 初期の段階（[仮]。オーナーのメモの読みに自信のない所は確認中）:

| まとまり | 段階 |
|---|---|
| 引き継ぎ | 担当を決める（自動）、引き継ぎの材料（求人・プラン・初回シート）、FS から CS への引き継ぎ |
| 契約開始 | 契約開始日の電話、メール（起点は取引の契約開始日 `contract_start_date`） |
| MTG の準備 | MTG の資料（定期も）、求人の初稿、LD との壁打ち、ロープレ、ヒアリング項目・確認項目の用意、CS から LD への引き継ぎ |
| MTG・MTG の後 | 実施（自動）、議事の記録（自動）、上の担当への報告、宿題の発行（自動）、顧客へのメール、HubSpot へのメモ・項目の入力 |
| 求人の掲載 | 初稿へのアドバイス（分岐）、修正、校正、掲載前の確認、掲載、掲載の通知、一次対応の依頼（分岐） |
| 運用 | 週 1 の案件整理、応募のフォロー（週ごとの確認） |

- 読みに自信のない所の扱い: 「LD」は担い手 `lead`（CS の上位の担当）として置き、誰かが決まったら値の意味を書き足す。「一次対応の依頼」は依頼先を決めずに段階として置く。「gate」は掲載前の確認として置く。どれも行を変えるだけで直せる。

### 3.6 Zoom の録画と結び付け（RL07）

PR #1 の設計（録画・参加者・文字起こし・区切り・案内・結び付け）を、名前に `ops_` を付けて引き継ぐ。変更点:

- `ops_meeting_recordings.participants_status` CHECK IN (`fetched`,`not_fetched`) を足す。参加者を取れていない録画を「社内だけ」と取り違えない（レビュー指摘 必-7）。
- `ops_meeting_invitations` に `occurrence_key`（会議の **回** のキー。HubSpot の会議の ID。再送・日程変更は同じ回）・`recipient_names`（宛名）・`sent_at`・`source_updated_at` を足す。同じ回に案内が何通もあるときは `source_updated_at`（無ければ `sent_at`、無ければ invitation_id）が最新の 1 通だけを使う（レビュー指摘 必-6）。翌週の定例など **別の回** の案内が来ても、前の回の案内は残る（PR #602 レビュー 必-8）。
- 録画ごとに、取引ごとの「その録画に当てる回」を 1 つ決める: 録画と同じ業務日の回があれば、そのうち予定の時刻がいちばん近い回。無ければ、予定がいちばん新しい回。
- CS の MTG と録画の区切りの対応 `ops_cs_meeting_segments`（PK segment_id。1 つの区切りは 1 つの MTG にだけ）を足す。同じ案件で同じ業務日の MTG のうち、実施の時刻が録画の開始に **2 時間以内でいちばん近い** もの。同じ近さの MTG が 2 つ以上なら付けず、数を出す。

結び付けの決まりは §5。

---

## 4. ビュー

| ビュー | タスク | 1 行の単位 | 主な列 |
|---|---|---|---|
| `ops_v_member_daily_metrics` | RL01 | 業務日 × メンバー（何か 1 件でもある日） | day, member_id, unit_id（その日の所属。無ければ NULL）, 9 指標 |
| `ops_v_unit_daily_metrics` | RL01 | 業務日 × ユニット | day, unit_id, 9 指標 |
| `ops_v_unmapped_activities` | RL01 | 業務日 × source × 種類 | member_id が NULL の活動の件数 |
| `ops_v_calendar_gaps` | RL01 | 業務日 | 暦に無いのに活動・出来事がある日 |
| `ops_v_business_day_progress` | RL02 | 業務日 | 月の何営業日目か、月の営業日数、暦の欠けの印 |
| `ops_v_member_monthly_progress` | RL02 | 業務日 × メンバー × 指標 | 月初からの累積と目標 |
| `ops_v_unit_monthly_progress` | RL02 | 業務日 × ユニット × 指標 | 同上（出来事の日の所属で合計） |
| `ops_v_department_monthly_progress` | RL02 | 業務日 × 部門 × 指標 | 同上（その日の所属ユニットの部門で合計。所属が無ければメンバーの部門） |
| `ops_v_month_gaps` | RL02 | 月 | 実績があるのに暦が無い・欠けている月（月次の進捗の行が出ない・不完全な月） |
| `ops_v_unit_unresolved_metrics` | RL02 | 業務日 × メンバー × 指標 | 所属ユニットが決まらない日の実績（ユニットの合計と個人の合計の差の中身） |
| `ops_v_batch_outcomes` | RL02 | 配布の回 × 取引 | 回の期間内の最初の架電、回に付いたアポ・商談・成約の日（§3.3 の付け方。1 つの出来事は 1 つの回にだけ） |
| `ops_v_call_reconciliation` | RL04 | 業務日 × メンバー | Zoom Phone の架電・HubSpot の通話・対応した数・片方だけの数 |
| `ops_v_cs_current_classification` | RL05 | 案件 × 軸 | 今の分類と、人が決めたか |
| `ops_v_cs_open_followups` | RL06 | 宿題 | 未完了の宿題と期限切れの印（見る日は CLI で渡す） |
| `ops_v_segment_link_queue` / `ops_v_recording_link_rate` | RL07 | 区切り / 業務日 × 主催者 | 保留の一覧と候補、結び付いた率 |

リストの消化（その日時点）と CS の割り振りの状態（その日時点）は日付を引数に取るので、ビューではなく Rust の関数と CLI で出す（RL02 の `list_consumption`、RL05 の `assignment_status`）。

---

## 5. Zoom の同じミーティング ID 問題（録画と取引の結び付け）

**問題**: 営業は個人の Zoom の部屋を同じミーティング ID のまま何人もの顧客に案内する。だから「ミーティング ID → 顧客」が決まらず、録画・文字起こしを顧客ごとに分けられない。

**解く場所**: 取り込み（raw → core）と集計の **間** の「結び付け」の段（RL07）。

1. 録画の一意キーは会議の回ごとに違う `zoom_meeting_uuid`。`zoom_meeting_id` はキーにしない。
2. 結び付けの単位は録画でなく「区切り」（1 本の録画に複数の顧客が入る場合に備える。モック版は 1 本 1 区切り）。
3. 判定は HR_HR の `src/deal_note/link.rs`（PR #577 で作り直し中）の `link_one`・`resolve_same_day` を **そのまま呼ぶ**（処理を複製しない。PR #602 レビュー 必-7）。手がかりの順は 社名 → 予定（同じ業務日・時刻の差 30 分以内）→ 予定と宛名 → 同日と宛名。決めきれないときは **保留**。人が決めた結び付けは自動で上書きしない。
   - 呼ぶ境界: この基盤の表から `link_one` の入力（`LinkInput` の件名・開始・社外の参加者名、`Cand` の取引名・回の予定日と時刻・宛名）を作る。結果の `zoom_id_check` をこの基盤の理由コードに読み替える（対応表は RL07）。
   - この基盤が足す決まりは下の 4 の 3 つだけで、`link_one` の結果のあとに当てる。
4. この基盤が足す決まり（RL07 の仕様書に書く）:
   - 参加者を取れていて全員が社内なら「社内だけ」（`link_one` より先に当てる）。
   - 社名だけが 1 社に当たっても、その取引に **録画と同じ業務日の案内が無ければ** 保留（`company_without_same_day_invitation`）。件名を使い回した部屋で、昔の案内の取引に付けないため（必-7）。
   - 参加者を取れていない録画（`not_fetched`）は「社内だけ」にしない。件名などで決まらなければ保留（`participants_not_fetched`）（必-7）。
   - 保留の一覧に出す候補は `link_one` が保留のときに返す候補（理由ごとの集合。#577 の決まり）をそのまま使う（必-6）。この基盤が足した保留は、社名の取引 1 件（`company_without_same_day_invitation`）、`link_one` の候補（`participants_not_fetched`）。
5. 商談の **件数** は HubSpot の出来事（`ops_funnel_events`）で数える。録画の数では数えない。結び付けが保留でも件数は狂わない。

---

## 6. HubSpot・Zoom のどこから作るか（案）

[確 2026-12-17] は HubSpot を読むだけで確かめたこと（取引のパイプラインとステージ、項目の定義、取引の項目の変更履歴のサンプル数件）。件数は書かない。
ステージ ID とプロパティの内部名は HR_HR のコード・docs に既に出ているもの、または同日に定義を読んだもの。

### 6.0 データの出どころ（データ台帳の要点、2026-12-17）

事業部のデータが、いつ・どこで生まれ、どこに置かれ、何がつないでいるかを、読むだけで洗い出した台帳（リポジトリの外に置いている）の要点。仕組みだけを書く（件数・顧客名・社員名・体制は書かない）。「この基盤」の列は §6.10 の [案]。

| 段 | データ | 生まれるとき | ツール・置き場所 | つないでいるもの | この基盤 |
|---|---|---|---|---|---|
| リスト | 架電対象の取引（取り込み名） | リストをインポートしたとき、媒体の掲載の観測で候補を足したとき | HubSpot の取引（アポ前・BPO・需要待ちのパイプライン）、取り込み名は `hs_object_source_detail_1` | インポートは手作業。媒体の観測は社内の常時起動の PC のスクレイピング | 入れる（RL03・RL08） |
| リスト | 配布（取引担当の付け替え） | 担当をまとめて付け替えたとき | 取引担当の変更履歴だけ。「配った」記録は無い | なし | 入れる（RL08） |
| リスト | 企業の属性・架電禁止 | インポート・人の修正・断られたとき | 取引の項目 | HR_HR のリストの母数・架電画面が読む | 後 |
| 架電 | Zoom Phone の通話ログ | 発信したとき | Zoom Phone | すでに 3 か所が別々に読む（営業KPI の日次バッチ・HR_HR・コンサルの夜間バッチ） | 入れる（§6.9 の読み口から） |
| 架電 | HubSpot の通話 | 純正連携が記録したとき（応募者への一次対応の電話は記録されない） | HubSpot の通話（取引・コンタクトに関連） | Zoom の純正連携 | 入れる（照合用） |
| 架電 | 録音・文字起こし | 録音したとき（短い通話は文字起こしできない） | Zoom（期限あり）。判定した通話は HubSpot の通話の `hrhr_transcript` | HR_HR のトークの振り返り | 持たない（§9） |
| 架電 | 架電結果（次回架電日・メモ） | 電話のあと人が入力したとき | 取引の項目 | HR_HR の架電画面が書く | 後（日程切り `nitteigiri` の履歴だけ入れる） |
| 接触 | 接触の印（BPO） | 担当者と話せたとき。毎夕まとめて空に戻す | 取引の項目 `bpo_51` の変更履歴 | ワークフローが接触入力者を入れる | 入れる（RL03・RL04） |
| 接触 | 接触の段階（新規営業） | 人がステージを移したとき | 取引のステージの履歴 | なし | 入れる（RL04） |
| 接触・架電 | 接触・日程切りの判定、トークの判定 | つながった・接触した電話ごと | 監査 Turso（HR_HR） | HR_HR の周回（MiniMax） | 後（読む口を作り、作り直さない） |
| アポ | アポ・取得者・取得日・キャンセル | 人がステージを移したとき | 取引のステージ・項目（`hs_v2_date_entered_*` は最後の入りだけ） | ワークフローが商談パイプラインへ移す | 入れる（RL04） |
| アポ | アポの控え | アポ日確定に入った日ごと | 監査 Turso `talk_apo_events` | HR_HR | 後（ステージの履歴の上限より前の入りの補い） |
| アポ | アポのランク・アポの自動判定 | アポ日確定に入ったあと | 取引の項目（`talk_apo_rank` ほか・`apo_ai_*`） | HR_HR | 後（取引の項目として取り込めば足りる） |
| アポ | 事前アンケート | 顧客がフォームに答えたとき | 回答のシートと取引の項目 | フォームのトリガー（GAS） | 後 |
| アポ → 商談 | 商談の段取り（担当決定・案内）・前日の確認 | BPO のアポのとき、商談の前日 | 取引の項目・シート・Slack | GAS とバッチ | 後 |
| 商談 | 商談の実施・ヨミ・失注 | 人がステージを移したとき | 取引のステージ | なし | 入れる（RL04。§3.4 の前提） |
| 商談 | 商談の予定日時 | アポのとき | 取引の項目・担当者のカレンダー | 段取りの自動化 | 後 |
| 商談・MTG | HubSpot の会議 | 記録されたとき | HubSpot の会議 | ごく一部しか記録されない | 使わない |
| 商談・MTG | 録画 | 録画したとき | Zoom のクラウド録画（同じ部屋を何社にも使う） | 商談メモ（GAS、HR_HR へ移植中）・コンサルの夜間バッチが読む | 入れる（RL07。#577 の結び付けを使う） |
| 商談 | 商談後のメモ | 録画が取引に結び付いたとき | HubSpot のメモ | 商談メモの処理 | 後 |
| 受注 | 成約・計上の取引 | 人が成約へ移したとき | 取引のステージ。ワークフローが納品管理へ移し、計上の取引を別に作って関連で結ぶ | ワークフロー | 入れる（RL03・RL04・RL05） |
| 受注 | 契約種別・売上回数 | 受注のとき | 取引の項目 | なし | 入れる（RL05） |
| 受注 | 申込書・契約の締結・計上 | 申込書を作ったとき・締結したとき・計上したとき | シート・電子契約のサービス・会計ソフト。HubSpot には戻らない | 手作業 | 後（受注作業の中身を聞いてから） |
| CS | コンサル担当 | 成約の前後に人が入れたとき | 取引 `consultant` の変更履歴 | HR_HR が求人票・応募へ写す（ADR-039） | 入れる（RL05） |
| CS | MTG の実施（ステージ） | 人がステージを移したとき | 取引のステージ | なし | 入れる（RL06） |
| CS | MTG の実施日（メール・Zoom 由来）・結び付け待ち | 夜間 | コンサルの夜間バッチのシート（`CS_MTG` で始まるタブ） | メールと Zoom の参加者で取引に結び付ける | 後（RL07 と同じ問題を別の方法で解いている。本番の前にどちらかに寄せる。§9） |
| CS | 初回MTG の目標 | 初回MTG の文字起こしから夜間に作り、人が確定したとき | 取引の項目 `shokai_mtg_mokuhyou_*` | 夜間バッチ・案件管理 | 後（準備から参照する） |
| CS | 応募・面接・内定・採用の数 | 現場が取引の項目に入力したとき（上書き） | 取引の項目（`oubo`・`mensetu`・`naite`・`syoudaku`）が元。別の Turso（`reclog-analytics` の `consulting_snapshot`）は毎晩の控え | 毎晩のバッチ（控え） | 入れる（RL41。今の値と変更履歴。履歴は HubSpot が 1 項目 20 件まで） |
| CS | 満足度 | 顧客が答えたとき | 取引の項目 | 不明 | 後 |
| CS | 議事・宿題 | （仕組みが無い） | — | — | 入れる（RL06 の下書き） |
| CS | タスク | ほとんど使われていない。次の行動は取引の項目で持つ | HubSpot のタスク | — | 使わない |
| 求人・応募 | 求人（媒体ごと）・媒体の週次実績 | 掲載・更新したとき、週 1 回 | HubSpot の求人票（0-420）の項目 | 社内の専用 PC が取り込む、一部は手作業 | 後（型の職種・媒体を自動で決める材料） |
| 求人・応募 | 応募・一次対応・面接などの日付 | 応募したとき・人が入力したとき | HubSpot の応募（0-421。求人票とだけ関連）、顧客ごとの応募者管理シート | 専用 PC・HR_HR の応募画面 | 後（数は上の控えを読む。顧客のシートは持たない） |
| 全体 | メール・メモ | 送受信・記録したとき | Gmail、HubSpot のメール・メモ | HubSpot の Gmail 連携（推測）・HR_HR | 後（`ops_activities` の型はある。取り込みの形は後で決める） |
| 全体 | 担当者と所属 | 人事・異動 | HubSpot の担当者とチーム、各シートの名簿。ID の対応表は無い | 手作業（メールで突き合わせ） | 入れる（RL01。モック版は手で入れる） |
| 全体 | 月の目標 | 不明 | 不明 | 不明 | 入れる（RL01。手で入れる。元は未確認） |
| 請求・入金 | 債権・着金・突合 | 請求・入金のとき | HubSpot の債権管理のパイプライン・会計ソフト・経理のシート | 手作業と GAS | 範囲外 |

### 6.1 アプローチ（架電）[案]

| 元 | 取り方 | 入れ先 |
|---|---|---|
| Zoom Phone の通話ログ（`phone/call_logs`） | 外向き・通話ログ ID で重複除外・日本時間の日。つながった ＝ `result = "Auto Recorded"`（営業KPI の「架電数」と同じ）。発信すべて ＝ 営業KPI の「発信数」 | `ops_activities`（source `zoom_phone`）。`call_result` は `Auto Recorded` → `connected`、それ以外 → `no_answer` など |
| HubSpot の通話 | `hs_call_source = INTEGRATIONS_PLATFORM`（Zoom の純正連携）・`hs_call_direction = OUTBOUND`・`hs_call_duration`（ミリ秒）・`hs_call_disposition`（接続済み・応答なし・話し中・留守録 など）・`hs_call_to_number` | `ops_activities`（source `hubspot`）。取引・コンタクトとの関連から `deal_id` |

- 担当者: Zoom はユーザー → メール → `ops_member_identities`、HubSpot は `hubspot_owner_id`。
- 二重に数えない: `calls` は版の `source` 1 つだけで数え、もう片方は照合に使う（§3.1）。

### 6.2 接触 [案]

| 対象 | 元 | 決め方 |
|---|---|---|
| 新規営業（アポ前パイプライン `default`） | ステージの記録 | 次のステージに入った日を接触にする（取引 × 業務日で 1 件）: `closedwon`（担当者接触/担当者ブロック）、`122445644`・`122445645`（担当者_…）→ `person`、`1435377571`・`1435377572`（決定者_…）→ `decider`、`1435440973`・`1435376679`（決裁者_…）→ `approver`、`1332175104`（日程確保済み）・`1366400580`（アポヨミ）・`51997752`（TEL_アポ日確定）→ 区分は商談属性 `shoudanzokusei`（担当者 / 決定者 / 決裁者商談）があればそれ、無ければ NULL |
| コールセンター（`bpo_リクロジ` `753186575`） | 取引の「接触」`bpo_51` の **変更履歴** | 「はい」になった日を接触にする。成果は「接触入力者」`bpo_56`（印の数秒後にワークフローが入れるので、印から 10 分以内に入った人を先に見る。2027-01-02）、空なら取引担当。現場が毎夕まとめて空に戻すので、今の値では数えられない（`headless-crm-design.md` §19） |
| 照合用 | トークの振り返りの接触の判定（監査 Turso `call_contact_marks.contacted`） | 文字起こしの判定。ステージの記録と並べて差を見る |

注意: 毎夕まとめて空に戻す `bpo_51` は「はい／空」を毎日行き来するので、項目の変更履歴（新しい順に件数の上限がある）が早く上限に届く。本番の取り込みは毎日行い、上限より前の日が欠けないことを確かめる。

注意: `hs_v2_date_entered_<ステージ>` は **最後に入った時刻だけ**。入り直しを落とさないよう、ステージの履歴（`propertiesWithHistory=dealstage`、新しい順 20 件まで）から `ops_deal_stage_history` を作る。20 件を超えた古い記録は取れない（既知の制約）。

### 6.3 アポ [案、既存の定義に揃える]

- 商談パイプライン `21724969` の `52035886`（アポ日確定）または `bpo_リクロジ` の `1095457875`（アポ日確定）に **入った日ごとに 1 件**（取引 × 日本時間の日。同じ日の入り直し・両方のステージは 1 件）。トークの振り返りの `talk_apo_events`（ADR-033 2026-11-15 追記）と同じ。
- 成果を持つ人（トークの振り返りのアポ数 `counts.rs` と同じ）: 新規営業は「アポ取得者」`aposyutokusya`、BPO は「アポ獲得者」`bpo_26`。ただし取得日（新規営業 `aposyutokubi`、BPO `bpo_appo_date`）がステージに入った日と **同じ月** のときだけ。取得者が空・取得日の月が違う・取得日が無いときは取引担当（その時点の `ops_deal_roles`）。
- キャンセル: `1422048803`（先方都合）・`1422048804`（当社都合）に入ったら `appointment_cancelled`。アポ数から引かない（別に数える）。

### 6.4 商談（実施）[案、営業KPI と同じ]

- 次のどれかに初めて入った時刻を商談の実施にする: 商談後のステージ `52035887`〜`52035891`・`52017683`、商談後のパイプライン `62583420`・`22417753`・`21596025`・`913508269`、BPO の `1325086466`（商談実施処理）。`src/handlers/sales_kpi/mod.rs` の `JISSHI` / `JISSHI_PIPELINES` と同じ。
- 成果を持つ人: その時点の取引担当。区分は `shoudanzokusei`。
- 計上の取引（`ops_deal_links` の `accounting` の `to` 側）からは作らない。計上パイプライン `22417753` に入った記録で商談が数えられるのは、元の取引がそこに入った場合だけ（PR #602 レビュー 必-3）。
- 出来事を作る決まりは版で持つ（`ops_stage_event_map.rule_version`）。日次・月次の集計に使うのは `ops_settings` の `funnel.rule_version` の版で作った出来事だけ（版を切り替えても 2 重に数えない）。

### 6.5 ヨミ [案]

商談パイプラインの D/C/B/A に入った日を `yomi`。`detail` と区分・合意:

| ステージ | detail | decision_level | agreed |
|---|---|---|---|
| `52035888` Dヨミ（担当者との価値合意） | D | person | 1 |
| `52035889` Cヨミ（決定者との価値合意） | C | decider | 1 |
| `52035890` Bヨミ（決裁者との価値合意） | B | approver | 1 |
| `52035891` Aヨミ（契約手続き中） | A | approver | 1 |

商談済リード（`62583420`）の D/C/B/A の区分も同じ表で扱えるが、モック版では使わない。

### 6.6 成約・失注

- 成約 [案]: `52017683`（成約）に入った時刻。同じ取引はワークフローで納品管理 `21596025` に移り、計上 `22417753` に別の取引が作られて関連付く [確 2026-12-17]。
- 失注: 商談パイプラインに失注のステージは無い [確 2026-12-17]。商談パイプライン `21724969` から商談済リード `62583420` または `913508269` に移った時刻を失注にする [決 2026-12-17 オーナー]。

### 6.7 リストと消化 [案]

- リスト: パイプライン（`default` / `753186575` / 需要待ちのパイプライン。ID はこの文書に書かず、本番の設定で持つ）と、取り込み名（`hs_object_source = IMPORT` のときの `hs_object_source_detail_1`、分割の印を外す）の組。
- 配布の回 [決 2026-12-17 オーナー]: HubSpot に「配った」記録は無いので、取引担当 `hubspot_owner_id` の変更履歴で、**同じ日（業務日）に同じ人へまとめて付け替えた取引の集まりを 1 回の配布とみなす**（案 1。案 2 の「配った人が記録を渡す」は採らない）。決め方（RL08）:
  - 取引担当がその人に替わった記録（`ops_deal_roles` の role `owner`、前の担当と違うもの。最初の担当も含む）を、業務日 × 人 × リストでまとめる。同じ日に何度替わったら、その日の最後の担当で決める。対応表に無い人への付け替えは数えない。
  - 対象は、付け替えた時点のパイプラインが `ops_settings` の `list_batch.pipelines`（初期値 `default,753186575`、[仮]。需要待ちのパイプラインは本番の設定で足す）にある取引だけ。
  - リストは、取り込み名（`hs_object_source = IMPORT` の `hs_object_source_detail_1`、分割の印を外す）があればその取り込み、無ければ付け替えた時点のパイプライン。この組（リストの出どころ）からリストを引き、まとめるのはリストで行う（1 つのリストに出どころが 2 つ以上あっても、同じ日・同じ人へ付け替えた取引は 1 回の配布）。リストの出どころに無ければ、回を作るときにリストと出どころを作る。
  - 「まとめて」は `ops_settings` の `list_batch.min_deals` 件以上（初期値 10、[仮] 実データを見て決め直す）。少ない付け替え（個別の引き継ぎなど）は回にしない。
  - 同じリスト・同じ人の次の回が来たら、前の回の締め日をその日にする（消化の期間が重ならない）。
- 消化: §3.3（配った期間内に外向きの架電が 1 件以上）。参考として「未済のステージを出たか」もビューで並べる。

### 6.8 CS [案]

| CS の段 | 元 |
|---|---|
| 受注 | 商談の `52017683`（成約）に入った時刻。納品管理 `21596025` に移った取引を案件にする |
| 案件分類 | 取引の `contract_type`（契約種別）、`number_of_sales`（売上回数）。職種・難易度・人数・媒体・地域は HR_HR で人が選び、進め方の型はそこから案を出す（§3.5、[仮・一般論]） |
| CS 割り振り | 取引の `consultant`（コンサル担当）の変更履歴 [確 2026-12-17: 成約の前後に人が入れている] |
| 引き継ぎ・契約開始の連絡 | 引き継ぎの材料は準備（`ops_cs_prep_items` の `plan`・`handoff_sheet`）、ほかは人が付ける（RL09）。契約開始日は取引の `contract_start_date`（取り込みの許可リストに足すのは本番の取り込みのタスク） |
| 案件進行方法出し | 求人の自動作成の実行（`jobgen_auto_runs`）、報告書のスライド、初回MTG の目標（`shokai_mtg_mokuhyou_*`） |
| MTG 実施 | 納品管理のステージ（`52016153` 運用MTG実施前 → `52016154` 運用MTG実施済、定期 `52016156`・`121846961`・…、継続MTG `52016157`・ヨミ 4 段 `1216616080`〜`1216616083`（RL42。契約の回ごとに最初の 1 件））。Zoom の録画（RL07 で取引に結び付けたもの）は中身の材料。HubSpot の会議は少ししか記録されないので使わない（§3.4 の前提） |
| 議事・宿題 | 文字起こし（Zoom）から作る下書き。本番の置き場所は HubSpot のメモ・タスク [案] |
| 求人の修正〜掲載・通知、週 1 の整理、応募のフォロー | モック版は人が付ける段階（RL09）。求人 1 件ごと（求人票 0-420 の状態）・応募 1 件ごとに見るのは後（下の §6.10） |

### 6.9 Zoom Phone の通話ログの読み口（4 か所目を作らない）

- 今読んでいる所: HR_HR の中で `ZoomClient::call_log_pages`（`src/crm/talk_review/zoom.rs`）を呼ぶ所が 4 つある（今日の架電数 `live_dials.rs`、過去の日の内訳 `dial_breakdown.rs`、接触の判定 `contact_worker.rs`、発信者を探す `callers_for`）。それぞれが同じ日の通話ログを別々に読む。HR_HR の外では、別リポジトリの営業KPI の日次バッチとコンサルの夜間バッチが読む。
- 決め [案]: この基盤は Zoom を呼ぶ所を **作らない**。本番の取り込みのタスクで、HR_HR の中に「日ごとの通話ログの共有の読み口」を 1 つ作る（`call_log_pages` の前に日単位の写しを置く。今日の分は決まった間隔で読み直し、確定した日は読み直さない）。上の 4 つとこの基盤の書き出しは、すべてこの読み口から読む。この基盤は読み口の結果を RL03 の形（`zoom_phone` / `call_log`）に書き出して取り込むだけ。
  - `CallLog` に無い欄（通話の秒数、かけてきた側の番号）は、読み口で足す。
  - HubSpot の通話も同じ考え方: トークの振り返りの `list_coverage.rs` が日ごとに読む Search と関連を共有の読み口にし、この基盤は書き出すだけ（関所 §18 の枠を増やさない）。
- HR_HR の外の 2 つはこの基盤では変えない。理由: 別リポジトリのバッチで、出しているシート（営業KPI の `KPI営業_架電日次` など、コンサルの `CS_通話明細`）を今の画面が読んでいる。止めるのは、同じ数をこの基盤か HR_HR の読み口から作れるようになり、照合（§1.1）が済んでから。
- 読み口を作るのは既存の HR_HR のコード（`src/crm/talk_review`）を変える作業なので、本番の取り込みのタスクでオーナーの承認を着手の条件にする（§9）。モック版のタスク（RL01〜RL08）は Zoom を呼ばない。

### 6.10 モック版に入れるもの・後にするもの [案]

§6.0 の「この基盤」の列のまとめ。

- **モック版に入れる**: 架電対象の取引と配布、Zoom Phone と HubSpot の通話、接触・アポ・商談・ヨミ・成約・失注（ステージと項目の履歴から）、受注（成約・計上の取引とのつながり・契約種別・売上回数）、CS の案件・分類・割り振り（コンサル担当の履歴）・MTG（ステージ）・準備・議事・宿題・業務の段階のチェック表（RL09）、録画と取引の結び付け、担当者と所属・月の目標（手で入れる）。CS は受注を起点にするので、受注と割り振り・議事・宿題に要るものはすべて入れている。
- **後にする**: トークの判定・接触の判定・アポの控え（監査 Turso。読む口を作り、作り直さない）、アポのランク・アポの自動判定・事前アンケート・満足度・初回MTG の目標（取引の項目として取り込めば足りる。許可リストに足す別のタスク）、求人・応募・媒体の実績、メール・メモ、商談の予定日時・段取り、申込書・契約・計上の中身。
- **後にする（CS の業務の段階、2026-12-18 のメモから）**: 求人 1 件ごと（求人票 0-420 の状態・掲載日）と応募 1 件ごとの段階、電話・メールの記録から契約開始の連絡を自動で済みにすること、週 1 の案件整理の中身（接触の仕方・数字の欄）の形、取引の `contract_start_date` を取り込みの許可リストに足すこと。モック版は段階を人が付けるチェック表まで（RL09）。
- **後にする（第 2 段階: AI で相談したいこと、2026-12-18 のメモ）**: (1) FS の育成 — 架電・商談のデータからのトーク分析・フィードバック・アラート（まず決裁者以上との会話など範囲を絞る）、個人の適性 × 数字の経年 × ログを合わせて本人に返す仕組み。(2) CS の案件管理 — 求人・市場データ・選考の進み・採用要件から案件の着地を見込み、初回 MTG と運用の方向を整理する。(3) 適性データ・組織サーベイ・日々のメモ（上長・本人）を配置・育成・面接の評価に使う。どれもこの基盤が集めるデータ（§0 の第 1 段階）が前提で、適性・サーベイ・メモは個人情報の範囲の承認（§9）が要る。モック版では表もタスクも作らない。
- **持たない**: 応募・面接・内定・採用の数の日々の控え（別の Turso `reclog-analytics`。数そのものは取引の項目から入れる、RL41）、文字起こしの全文（§9）、顧客の応募者管理シート、HubSpot の会議とタスク（ほとんど使われていない）、請求・入金（範囲外）。

---

## 7. タスクの並び

| ID | 内容 | 前提 | 外部 | マイグレーション |
|---|---|---|---|---|
| RL01 | DB の骨組み（組織・指標の版・raw・取引・出来事・活動・照合の表、日次のビュー、CLI、読み取り専用の query、サンプル） | なし | 触らない | `0001` |
| RL02 | FS の予実・営業日進捗・リストの消化（配布の回）・report | RL01 | 触らない | `0002` |
| RL03 | ファイルからの取り込み（raw → core、異常・再送の扱い） | RL01 | 触らない | `0003` |
| RL04 | HubSpot のステージ記録から出来事を作る（§6 の表）・Zoom Phone と HubSpot の通話の照合 | RL03 | 触らない | `0004` |
| RL05 | CS の案件・案件分類・割り振りの記録と候補 | RL04 | 触らない | `0005` |
| RL06 | CS の MTG・準備・議事データ・宿題タスク（下書き） | RL05 | 触らない | `0006` |
| RL07 | 録画と取引の結び付け | RL06、HR_HR PR #577 のマージ | 触らない | `0007` |
| RL08 | 配布の回を取引担当の付け替えの履歴から作る（§6.7） | RL03 | 触らない | `0008` |
| RL09 | CS の業務の段階（チェック表と期限。§3.5） | RL06 | 触らない | `0009` |

HubSpot・Zoom から実際に読む取り込み、画面、本番の置き場所は、§9 の確認のあとで別のタスクにする。

---

## 8. PR #1（別リポジトリ）のレビュー指摘への対応

| 指摘 | 対応 |
|---|---|
| 必-1 リスト消化の過去時点 | 配布の回 `ops_list_batches` と、配った時点の対象 `ops_list_batch_deals` を持つ。リストの同一性は `ops_list_sources`。消化は回の期間と見る日で数える（§3.3、RL02） |
| 必-2 上流と後月の成約をたどるキー | HubSpot を読んで、同じ取引 ID がアポ前 → 商談 → 納品管理と移ることを確かめた（§3.3）。計上の別の取引は `ops_deal_links`。その時点の担当は `ops_deal_roles`。Zoom Phone の架電は HubSpot の通話との照合で取引に付ける（`ops_call_matches`）。別取引・担当替え・照合できない架電を入れたサンプルで確かめる（RL01・RL02・RL04） |
| 必-3 Zoom Phone を raw に入れられない | raw の `source` を `ops_activities.source` と同じ語にした（`zoom_phone` を許可）。raw → core を `raw_id` で引けることを受け入れ条件に入れる（RL03） |
| 必-4 異常行・再取り込み | §3.2 の表で決めた。混在・訂正・再送・古い更新・参照先の後着を件数と中身でテストする（RL03） |
| 必-5 所属の一意・暦の欠け | 重なりをトリガーで拒否。日次のビューは暦から日を作らず、欠けは `ops_v_calendar_gaps` で出す（§3.1、RL01） |
| 必-6 保留一覧の候補 | 理由ごとに候補の集合を決め、同じ取引の案内は最新の 1 通だけ使う（§3.6・§5、RL07） |
| 必-7 手がかりが欠けたときの自動確定 | 同じ業務日の案内が無ければ社名だけで付けない。参加者の未取得を「社内だけ」と区別する（§5、RL07） |
| 必-8 query の読み取り専用 | 読み取り専用で開き `query_only` を立てる。受け付けるのは SELECT / WITH と許可した PRAGMA の 1 文だけ。`Statement::readonly()` が偽なら断る。ATTACH・VACUUM INTO・複数文などを断るテストを入れる（RL01） |
| 直-1 指標の正と元画面との差 | 指標の版 `ops_metric_definitions`（期間・照合する元つき、書き換え不可）。アポの入り直しは取引 × 日に 1 件、キャンセルは別に数える（§3.1・§6.3）。モック版は架空の期待値、本番の照合は合意した元の指標で行う（§9） |
| 直-2 予実・消化の提供範囲 | ユニット別・全体の消化と、部門の予実のビューを RL02 に入れる。同じユニットの 2 人が同じ取引に架電した場合の期待値を置く |
| 直-3 時刻の供給元 | 現在時刻は CLI の入口でだけ取る（`--now` で上書き可）。ライブラリは引数で受け取り、形を検査する（§2） |
| 直-4 共通ファイルの担当順 | 共通ファイル（`mod.rs` の `pub mod` 1 行・マイグレーション一覧の 1 行・CLI のサブコマンド 1 つ）は各タスクが 1 か所ずつ足すだけにする。差分の基点は `git merge-base origin/main HEAD`（タスクの README） |
| 直-5 接続前の承認の範囲 | §9 に raw・ログ・閲覧の役割・保管期間・エラーに本文を出さない決まりを入れた |
| 直-6 誤コミットの防止 | `.gitignore` に `data/rikurozi_ops/` と SQLite の拡張子・補助ファイル（`*.sqlite`・`*.sqlite3`・`*-wal`・`*-shm`・`*-journal`）を足した。架空のサンプルは `src/rikurozi_ops/fixtures/` に置いて追跡する |
| 直-7 CI の Actions の固定 | **見送り**。HR_HR では新しいワークフローを足さず、既存の `rust-test`（`cargo test --lib`）で回す。Actions の SHA 固定と `persist-credentials` はリポジトリ全体の CI の判断なので、この作業では変えない |
| 直-8 受け入れ未達と緑の CI の区別 | 受け入れ条件のテストに `#[ignore]` を付けない。仕様の食い違いで満たせないときは PR を下書きにして「受け入れ保留」と先頭に書く。終了コードと警告の内容はテストで直接確かめる（タスクの README） |

### 8.1 PR #602 のレビュー（2026-12-17）への対応

| 指摘 | 対応 |
|---|---|
| 必-1 回の結果の重複・計上の向き | 結果は出来事の日以前で最も新しい回だけに付け、見る期間を `list_batch.outcome_days` にした。活動は回の期間内だけ。計上のつながりは「元 → 計上」に揃えた（§3.3）。再配布・担当替え・照合できない架電・計上の別取引・2 か月後の成約を 1 つのテストで通す（RL02） |
| 必-2 参照待ちと受理した版 | 受理した版と参照待ちの版を分け（`ops_raw_pending`）、不正な版で上書きしない、マイクロ秒で比べる、保留中の部分更新は重ねる、と決めた（§3.2、RL03） |
| 必-3 出来事の版と計上の二重計上 | 集計は `funnel.rule_version` の版だけ。計上の取引からは出来事を作らない（§6.4、RL01・RL04） |
| 必-4 既存の画面との照合 | §1.1 に違いと照合のしかたを書いた。コンタクト経由だけの通話（RL02）と、月をまたいだ再取得のアポ（RL04）を架空データで確かめる。本番の取り込みは既存の読み取りと二重にしない（§9） |
| 必-5 SQL を 1 文に限る | rusqlite 0.32 の `prepare` に頼らず、文字列・識別子・注釈を読み飛ばす自前の検査で、最初の `;` の後に文があれば断る。読み取りだけの 2 文も断るテストを入れる（RL01） |
| 必-6 割り振りの時点 | 状態・負荷・候補を見る日の終わりの時点で決め、`assigned` / `unmapped` / `unassigned` を分け、初めて割り振った時刻を別に持つ（§3.5、RL05） |
| 必-7 #577 との共有 | `link_one`・`resolve_same_day` をそのまま呼び、この基盤の決まりは 3 つだけ足す。読み替えの表と、同じ入力で #577 と同じ結果になるテストを着手の条件にした（§5、RL07） |
| 必-8 会議の回 | 案内を会議の回（`occurrence_key`）でまとめ、録画ごとに取引の回を選ぶ。CS の MTG は 2 時間以内でいちばん近い 1 つだけ、同点なら付けない（§3.6、RL07） |
| 必-9 公開してよい値 | main の既存ファイルで確かめられない ID（需要待ちのパイプライン、計上のステージ）を架空の値・「本番の設定で持つ」に置き換えた。電話番号に見える値は `0000` で始まる架空の番号に、会議 ID は `sample-room-1` にした |
| 直-1 モックの到達点 | 1 つの DB で RL01〜RL08 を通す手順と、承認後の本番の照合の条件を分けて書いた（タスクの README）。議事・宿題も CLI で動かせるようにした（RL06） |
| 直-2 照合のやり直し | 同じ差で取引が違う候補は付けない、訂正が来たら付け直す（§3.4、RL03・RL04） |
| 直-3 暦・所属の欠け | 暦の無い月を出すビュー、所属が決まらない実績のビュー、部門はその日の所属ユニットで決める（§4、RL02） |
| 直-4 任意の場所のファイル | 手元の DB と受け取ったファイルは `data/rikurozi_ops/` の下だけに置く決まりと、コミット前の確かめ方を書いた（タスクの README）。CLI で場所を縛るのは、テストが一時ディレクトリを使うので見送った |
| 直-5 読み取りの権限と本文 | 読み取りに限った権限で接続する、文字起こしの全文は持たない（持つなら ADR）と §9 に書いた |
| 直-6 仕様どうしの食い違い・CI の基準 | README の CLI の場所を `cli.rs` に、RL03 の表の数を直した。CI は必須のジョブと、main でも落ちるもの（`security-audit`、日付で落ちる 2 本）の確かめ方を書いた。CI の権限の明示は、リポジトリ全体の判断なので見送り |
| 直-7 CS の履歴 | 予定と実施を同じ行にまとめる、準備の 1 行を式の UNIQUE で保証、議事の作った人と確定した人を両方持つ、案件の単位（取引 1 件に 1 案件）を書いた（§3.5、RL05・RL06） |

---

## 9. 本番の接続の前に決めること（オーナー）

1. **本番 DB の置き場所**: (a) 監査 Turso に `ops_` の表を足す（AGENTS.md rule 7 で候補。ADR を足す）、(b) 新しい Turso DB（rule 7 の「新しい種類」に当たるので理由が要る）、(c) ほか。動かす所（Render の背景の処理か、ほかか）も未決（ADR-041）。
2. **読む範囲と鍵**: HubSpot（取引・通話・会議・メモ・項目の履歴）、Zoom（通話ログ・録画・参加者・文字起こし）のどれを読むか。書き込みの権限を持つ既存の鍵をそのまま使うのでなく、**読み取りに限った権限** の鍵（または読み取りの呼び出しだけを通す仕組み）を接続の前に用意し、付与した権限と実際に呼ぶ操作の一覧を PR に書く。既存の読み取り（トークの振り返りの通話・関連、Zoom の通話ログ）と同じ日を二重に読まない（§1.1）。
3. **個人情報の範囲**: 🔒 の列（顧客名・取引名・参加者名・宛名・文字起こし・議事・宿題）と raw の JSON を入れてよいか、保管期間、見られる役割。それまでは架空の値だけ。raw に入れる項目は取り込みの許可リスト（RL03）に限る。ファイル名・ログに顧客名を入れない。
   - 文字起こしの全文はこの基盤に保存しない（今の設計）。トークの振り返りは文字起こしを HubSpot の通話の項目に持ち、必要なときに読む（ADR-033 2026-11-11 追記）。この基盤で全文を持つ案を採るなら、その違いと保管期限を ADR に足してから。
4. **ログ**: エラー・ログに入力の本文・鍵を出さない（理由コードと ID だけ）。
5. **数字の正**: 架電数を Zoom Phone と HubSpot のどちらで数えるか（照合の結果を見て）、各出来事の定義（§6。失注は決定済み）、照合する元の画面。
6. **CS**: 議事・宿題を HubSpot のメモ・タスクにするか。
7. **MTG の実施の結び付け**: コンサルの夜間バッチ（メールと Zoom の参加者）と RL07（商談メモの `link_one`）のどちらに寄せるか（§6.0）。
8. **通話ログの読み口**: HR_HR の中に共有の読み口を作り、既存の 4 か所をそこへ寄せる作業の承認。HR_HR の外の 2 つのバッチをいつ止めるか（§6.9）。

決定済み（2026-12-18 オーナー）: 1 月のモック版は [`rikurozi-ops-jan-mock-plan.md`](rikurozi-ops-jan-mock-plan.md) §5 のとおり（おすすめどおり）。1 月は手元の SQLite、読む範囲は FS と CS の受注・割り振りに要るものだけで 2026-09-01 から、読み取り専用の鍵は発行せず HR_HR を操作している別のセッションがファイルにして出す（[`data-request.md`](../rikurozi_ops/data-request.md)）。顧客名・取引名は入れない。上の 1・8 は 1 月のあとに決める。

決定済み（2026-12-17 オーナー）: 配布の回は §6.7 の案 1。失注は商談パイプラインから商談済リードへ移った時刻。CS の進め方の型と割り振りは一般論で仮に設計し、後で業務に合わせて改修する（§3.5、[仮・一般論]）。改修のときに、型の値・決まり・得意の軸・重みと、`list_batch.min_deals`・`list_batch.pipelines`・`list_batch.outcome_days` をオーナーと見直す。

---

## 10. 改訂履歴

- 2026-12-18: 1 月のモック版の決定（オーナー: おすすめどおり）を §9 に書いた。本物のデータは別のセッションがファイルで出す形にした（RL11・RL12 は変換だけ）。
- 2026-12-18: オーナーの手書きのメモ（CS の案件管理の流れ）を反映。業務の段階のチェック表（§3.5、RL09）、準備の種類の表（RL06）、後にするもの（§6.10。第 2 段階の AI を含む）を足した。
- 2026-12-17: データ台帳の要点を足した（§6.0）。Zoom Phone の通話ログの読み口（§6.9）、モック版に入れるもの・後にするもの（§6.10）、商談・MTG の事実はステージだけという前提（§3.4）を書いた。
- 2026-12-17: PR #602 のレビュー（必ず直す 9 件・直した方がよい 7 件）に対応（§8.1）。
- 2026-12-17: オーナーの決定を反映（配布の回は案 1・失注の定義・CS の進め方の型と割り振りは一般論で仮に設計）。設定の表 `ops_settings` と RL08 を足した。
- 2026-12-17: 初版。別リポジトリ（RL_management-System PR #1）の設計を HR_HR に移し、CS を足し、レビュー指摘に対応した。
