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

取り込みの記録 `ops_ingest_runs`・`ops_ingest_errors` と、異常な行・再取り込みの扱いは RL03 の仕様書に書く（レビュー指摘 必-4）。要点:

| 入力 | raw | core |
|---|---|---|
| JSON として読めない・必須の ID が無い | 入れない。`ops_ingest_errors` に行番号と理由コードだけ（中身は書かない） | 変えない |
| 読めるが値が不正（許可されない値・時刻の形が違う） | `rejected` で保存（既存が `applied` なら **上書きしない**） | 変えない |
| 参照先（取引・メンバー）がまだ無い | `pending_ref` で保存 | 変えない。次の取り込み・`reprocess` で参照先が来ていれば反映して `applied` |
| `source_updated_at` が既存より古い | 上書きしない（件数だけ `stale` で数える） | 変えない |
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
- 消化の数え方（RL02）: 回の対象の取引のうち、`distributed_on` 以降 `min(締め日, 見る日の翌日)` より前に、外向きの架電が 1 件以上ある取引の割合。架電の取引は、架電そのものに付いた取引、無ければ HubSpot の通話との照合（`ops_call_matches`）で付いた取引。
- 配布の記録が HubSpot のどこにあるか（担当者の一括付け替えの履歴か、別の記録か）は未確認 [案: §6.7]。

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

[確 2026-12-17、HubSpot を読んで確認] 新規営業の取引は **同じ取引 ID のまま** パイプラインを移る: アポ前 → 商談（`TEL_アポ日確定` でワークフローが移す）→ 納品管理（商談の `成約` でワークフローが移す）。成約のときワークフローが **計上パイプラインに別の取引を作り、元の取引と取引どうしの関連** で結ぶ。だから上流の架電と後の成約は同じ `deal_id` でたどれ、計上の取引は `accounting` のつながりでたどる。継続・オプションの取引（取引名から別の取引と読める）の作られ方は確かめていない [案: `renewal`・`option` で結ぶ。元をどう特定するかは取り込みのタスクで調べる]。

### 3.4 商流の出来事と活動（RL01）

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
- 初期の軸 [案]:

| axis | source | 値 | 作り方 |
|---|---|---|---|
| `contract_type` | hubspot | HubSpot の「契約種別」の値（FS 新規 / FS 再契約 / CS 継続 / CS 深耕 / CS 紹介 / 再契約 / その他） | 取引の `contract_type` をそのまま |
| `contract_round` | hubspot | `first` / `repeat` | 取引の `number_of_sales`（売上回数）が 1 なら `first`（案件管理・コンサルKPI と同じ判定） |
| `support_pattern` | hrhr | 未定（進め方の型） | 人が選ぶ。値の候補はオーナーと決める |

#### CS 割り振り

- 割り振りの事実は HubSpot の取引の「コンサル担当」（`consultant`）の変更履歴 → `ops_deal_roles`（role `consultant`）。HubSpot が正。
- 候補の提案 `ops_cs_assignment_suggestions`（engagement_id / generated_at / rank / member_id / reason_code / open_load）: [案] CS の在籍者のうち、その日に担当している進行中の案件が少ない順に 3 人。手順の版と理由を残す。重みづけ（分類ごとの得意・地域など）は第 2 段階。
- 候補を HubSpot に書く処理は作らない（人が HubSpot か、承認後に ADR-018 の書き込み経路で）。

#### MTG・準備・議事・宿題（RL06）

- `ops_cs_meetings`: cs_meeting_id PK / engagement_id FK / kind CHECK IN (`kickoff`,`regular`,`renewal`,`other`) / seq NULL（定期の回）/ scheduled_at NULL / held_at NULL / held_date NULL / source / source_key / UNIQUE (source, source_key)。
  - 実施の事実は、納品管理のステージ（運用MTG実施前 → 運用MTG実施済、定期1〜11、継続MTG）に入った記録から作る [案]。録画との対応は RL07 の `ops_cs_meeting_segments`。
- `ops_cs_prep_items`（案件進行方法出し）: prep_id PK / engagement_id FK / cs_meeting_id NULL FK / kind CHECK IN (`mtg_deck`,`job_draft`) / status CHECK IN (`not_started`,`drafting`,`ready`,`used`) / external_kind CHECK IN (`jobgen_auto_run`,`report_slides`,`url`,`none`) / external_ref NULL / updated_at / updated_by。中身は持たず、既存の成果物（求人の自動作成の実行、報告書のスライド）を参照する。
- `ops_cs_minutes`（議事データ・社内向け）: cs_meeting_id PK FK / summary 🔒 / decisions 🔒 / risks 🔒 / status CHECK IN (`draft`,`confirmed`) / produced_by（`auto:vN` か member_id）/ updated_at / hubspot_note_id NULL。
- `ops_cs_followup_tasks`（宿題（修正）タスク・対顧客）: task_id PK / cs_meeting_id FK / engagement_id FK / party CHECK IN (`customer`,`us`)（顧客にお願いすること / こちらが直すこと）/ title 🔒 / detail 🔒 / due_date NULL / status CHECK IN (`draft`,`issued`,`done`,`cancelled`) / issued_at NULL / closed_at NULL / hubspot_task_id NULL / source_key UNIQUE。
- 議事と宿題の **本番の置き場所** は HubSpot のメモ・タスクを第一候補にする（業務の履歴は HubSpot、ADR-005/013）[案]。モック版はこの表に下書きとして持つ。

### 3.6 Zoom の録画と結び付け（RL07）

PR #1 の設計（録画・参加者・文字起こし・区切り・案内・結び付け）を、名前に `ops_` を付けて引き継ぐ。変更点:

- `ops_meeting_recordings.participants_status` CHECK IN (`fetched`,`not_fetched`) を足す。参加者を取れていない録画を「社内だけ」と取り違えない（レビュー指摘 必-7）。
- `ops_meeting_invitations` に `sent_at`・`source_updated_at` を足し、同じ取引に案内が何通もあるときは「同じ取引・同じ会議 ID のうち `source_updated_at`（無ければ `sent_at`、無ければ invitation_id）が最新の 1 通」だけを候補にする（レビュー指摘 必-6）。
- CS の MTG と録画の区切りの対応 `ops_cs_meeting_segments`（cs_meeting_id, segment_id）を足す。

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
| `ops_v_department_monthly_progress` | RL02 | 業務日 × 部門 × 指標 | 同上（メンバーの部門で合計） |
| `ops_v_batch_outcomes` | RL02 | 配布の回 × 取引 | 最初の架電・アポ・商談・成約の日（月をまたいで追う。2 か月後の分析の土台） |
| `ops_v_call_reconciliation` | RL04 | 業務日 × メンバー | Zoom Phone の架電・HubSpot の通話・対応した数・片方だけの数 |
| `ops_v_cs_current_classification` | RL05 | 案件 × 軸 | 今の分類と、人が決めたか |
| `ops_v_cs_assignment_status` | RL05 | 案件 | 受注日・今のコンサル担当・割り振りまでの日数・未割り振り |
| `ops_v_cs_open_followups` | RL06 | 宿題 | 未完了の宿題と期限切れの印（見る日は CLI で渡す） |
| `ops_v_segment_link_queue` / `ops_v_recording_link_rate` | RL07 | 区切り / 業務日 × 主催者 | 保留の一覧と候補、結び付いた率 |

リストの消化（その日時点）は日付を引数に取るので、ビューではなく Rust の関数と CLI の `report` で出す（RL02）。

---

## 5. Zoom の同じミーティング ID 問題（録画と取引の結び付け）

**問題**: 営業は個人の Zoom の部屋を同じミーティング ID のまま何人もの顧客に案内する。だから「ミーティング ID → 顧客」が決まらず、録画・文字起こしを顧客ごとに分けられない。

**解く場所**: 取り込み（raw → core）と集計の **間** の「結び付け」の段（RL07）。

1. 録画の一意キーは会議の回ごとに違う `zoom_meeting_uuid`。`zoom_meeting_id` はキーにしない。
2. 結び付けの単位は録画でなく「区切り」（1 本の録画に複数の顧客が入る場合に備える。モック版は 1 本 1 区切り）。
3. 判定は HR_HR の `src/deal_note/link.rs`（PR #577 で作り直し中）の手がかりの順に当てる: 社名 → 予定（同じ業務日・時刻の差 30 分以内）→ 同日と宛名。決めきれないときは **保留**。人が決めた結び付けは自動で上書きしない。
4. PR #1 のレビューで追加した決まり（RL07 の仕様書に書く）:
   - 社名だけが 1 社に当たっても、その取引に **録画と同じ業務日の案内が無ければ** 保留（`company_without_same_day_invitation`）。件名を使い回した部屋で、昔の案内の取引に付けないため（必-7）。
   - 参加者を取れていない録画（`not_fetched`）は「社内だけ」にしない。件名などで決まらなければ保留（`participants_not_fetched`）（必-7）。
   - 保留の一覧に出す候補は理由ごとに決める（必-6）: 社名が複数 → 社名に当たった取引 / 社名と予定が食い違う → 社名に当たった取引と予定に当たった取引 / 予定が複数 → 予定に当たった取引 / 予定が無い・同日に無い → 同じ業務日の案内の取引（無ければ同じ会議 ID の全候補）/ 同じ日の重複 → 強い方に付いた取引 / 候補なし → NULL。
5. 商談の **件数** は HubSpot の出来事（`ops_funnel_events`）で数える。録画の数では数えない。結び付けが保留でも件数は狂わない。

---

## 6. HubSpot・Zoom のどこから作るか（案）

[確 2026-12-17] は HubSpot を読むだけで確かめたこと（取引のパイプラインとステージ、項目の定義、取引の項目の変更履歴のサンプル数件）。件数は書かない。
ステージ ID とプロパティの内部名は HR_HR のコード・docs に既に出ているもの、または同日に定義を読んだもの。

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
| コールセンター（`bpo_リクロジ` `753186575`） | 取引の「接触」`bpo_51` の **変更履歴** | 「はい」になった日を接触にする。成果は「接触入力者」`bpo_56`、空なら取引担当。現場が毎夕まとめて空に戻すので、今の値では数えられない（`headless-crm-design.md` §19） |
| 照合用 | トークの振り返りの接触の判定（監査 Turso `call_contact_marks.contacted`） | 文字起こしの判定。ステージの記録と並べて差を見る |

注意: `hs_v2_date_entered_<ステージ>` は **最後に入った時刻だけ**。入り直しを落とさないよう、ステージの履歴（`propertiesWithHistory=dealstage`、新しい順 20 件まで）から `ops_deal_stage_history` を作る。20 件を超えた古い記録は取れない（既知の制約）。

### 6.3 アポ [案、既存の定義に揃える]

- 商談パイプライン `21724969` の `52035886`（アポ日確定）または `bpo_リクロジ` の `1095457875`（アポ日確定）に **入った日ごとに 1 件**（取引 × 日本時間の日。同じ日の入り直し・両方のステージは 1 件）。トークの振り返りの `talk_apo_events`（ADR-033 2026-11-15 追記）と同じ。
- 成果を持つ人: 新規営業は「アポ取得者」`aposyutokusya`、BPO は「アポ獲得者」`bpo_26`、どちらも空なら取引担当（その時点の `ops_deal_roles`）。
- キャンセル: `1422048803`（先方都合）・`1422048804`（当社都合）に入ったら `appointment_cancelled`。アポ数から引かない（別に数える）。

### 6.4 商談（実施）[案、営業KPI と同じ]

- 次のどれかに初めて入った時刻を商談の実施にする: 商談後のステージ `52035887`〜`52035891`・`52017683`、商談後のパイプライン `62583420`・`22417753`・`21596025`・`913508269`、BPO の `1325086466`（商談実施処理）。`src/handlers/sales_kpi/mod.rs` の `JISSHI` / `JISSHI_PIPELINES` と同じ。
- 成果を持つ人: その時点の取引担当。区分は `shoudanzokusei`。

### 6.5 ヨミ [案]

商談パイプラインの D/C/B/A に入った日を `yomi`。`detail` と区分・合意:

| ステージ | detail | decision_level | agreed |
|---|---|---|---|
| `52035888` Dヨミ（担当者との価値合意） | D | person | 1 |
| `52035889` Cヨミ（決定者との価値合意） | C | decider | 1 |
| `52035890` Bヨミ（決裁者との価値合意） | B | approver | 1 |
| `52035891` Aヨミ（契約手続き中） | A | approver | 1 |

商談済リード（`62583420`）の D/C/B/A の区分も同じ表で扱えるが、モック版では使わない。

### 6.6 成約・失注 [案]

- 成約: `52017683`（成約）に入った時刻。同じ取引はワークフローで納品管理 `21596025` に移り、計上 `22417753` に別の取引が作られて関連付く [確 2026-12-17]。
- 失注: 商談パイプラインに失注のステージは無い [確 2026-12-17]。商談パイプライン `21724969` から商談済リード `62583420` または `913508269` に移った時刻を失注にする [案、要確認]。

### 6.7 リストと消化 [案]

- リスト: パイプライン（`default` / `753186575` / `2791527120` 需要待ち_TSR）と、取り込み名（`hs_object_source = IMPORT` のときの `hs_object_source_detail_1`、分割の印を外す）の組。
- 配布の回: HubSpot に「配った」記録は見つかっていない。案は 2 つ。オーナーに確認する:
  1. 取引担当 `hubspot_owner_id` の変更履歴で、同じ日に同じ人へまとめて付け替えた取引の集まりを 1 回の配布とみなす。
  2. 配った人が CSV などで配布の記録を渡す（`manual` で取り込む）。
- 消化: §3.3（配った期間内に外向きの架電が 1 件以上）。参考として「未済のステージを出たか」もビューで並べる。

### 6.8 CS [案]

| CS の段 | 元 |
|---|---|
| 受注 | 商談の `52017683`（成約）に入った時刻。納品管理 `21596025` に移った取引を案件にする |
| 案件分類 | 取引の `contract_type`（契約種別）、`number_of_sales`（売上回数）。進め方の型は HR_HR で人が選ぶ |
| CS 割り振り | 取引の `consultant`（コンサル担当）の変更履歴 [確 2026-12-17: 成約の前後に人が入れている] |
| 案件進行方法出し | 求人の自動作成の実行（`jobgen_auto_runs`）、報告書のスライド、初回MTG の目標（`shokai_mtg_mokuhyou_*`） |
| MTG 実施 | 納品管理のステージ（`52016153` 運用MTG実施前 → `52016154` 運用MTG実施済、定期 `52016156`・`121846961`・…、継続MTG `52016157`）、HubSpot の会議、Zoom の録画（RL07 で取引に結び付けたもの） |
| 議事・宿題 | 文字起こし（Zoom）から作る下書き。本番の置き場所は HubSpot のメモ・タスク [案] |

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

---

## 9. 本番の接続の前に決めること（オーナー）

1. **本番 DB の置き場所**: (a) 監査 Turso に `ops_` の表を足す（AGENTS.md rule 7 で候補。ADR を足す）、(b) 新しい Turso DB（rule 7 の「新しい種類」に当たるので理由が要る）、(c) ほか。動かす所（Render の背景の処理か、ほかか）も未決（ADR-041）。
2. **読む範囲**: HubSpot（取引・通話・会議・メモ・項目の履歴）、Zoom（通話ログ・録画・参加者・文字起こし）のどれを読むか。鍵は既存のもの（`HUBSPOT_CRM_ACCESS_TOKEN` など）を読み取りだけに使い、付与した権限と実際に呼ぶ操作の一覧を PR に書く。
3. **個人情報の範囲**: 🔒 の列（顧客名・取引名・参加者名・宛名・文字起こし・議事・宿題）と raw の JSON を入れてよいか、保管期間、見られる役割。それまでは架空の値だけ。
4. **ログ**: エラー・ログに入力の本文・鍵を出さない（理由コードと ID だけ）。
5. **数字の正**: 架電数を Zoom Phone と HubSpot のどちらで数えるか（照合の結果を見て）、各出来事の定義（§6）、照合する元の画面。
6. **配布の記録**: §6.7 の案 1 か 2 か。
7. **CS**: 案件分類の「進め方の型」の値、割り振りの候補の決め方、議事・宿題を HubSpot のメモ・タスクにするか。

---

## 10. 改訂履歴

- 2026-12-17: 初版。別リポジトリ（RL_management-System PR #1）の設計を HR_HR に移し、CS を足し、レビュー指摘に対応した。
