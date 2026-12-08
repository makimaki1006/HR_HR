# 案件管理の負荷試験（ローカル、本物の HubSpot・Google には繋がない）

案件管理（`/app/job-copy`）の「案件一覧」→「案件ページ」を 20 人が使い続けたとき、Rust のサーバー（`rust_dashboard`）の
応答時間・失敗・メモリ（RSS）がどうなるかを手元で測る。HubSpot・Google ログイン・Google スプレッドシートは偽物に置き換える。
依存パッケージは無い（Node 18 以上と python3）。

| ファイル | 役割 |
|---|---|
| `fake_jobcopy.mjs` | 偽物 1 本。HubSpot（求人 0-420・応募 0-421・取引・会社・担当者・関連・Search・プロパティ・パイプライン）、Google ログイン（`/oidc/*`）、サービスアカウントのトークン（`POST /token`）、スプレッドシート（`/v4/spreadsheets/{id}/values/{シート}`、CS_* の 13 枚）。応答時間・HubSpot と同じ考え方の上限と 429・呼び出し回数を記録 |
| `job_copy_run.mjs` | 偽物とアプリを起動し、索引ができるのを待ってから利用者を流し、レポートを書く。アプリの RSS を 2 秒ごとに `ps -o rss=` で記録 |
| `sheets-base-url.patch` | スプレッドシートの接続先を `SHEETS_API_BASE` で差し替える一時変更（`src/db/sheets_client.rs`）。**試験のときだけ当て、終わったら戻す。コミットしない** |
| `make_indeed_min_db.py` | Indeed の市場データ DB の最小版（`insight_title_pref` だけ）。手元に `data/indeed_insights.db` が無いときに使う |
| `results/` | 結果（`<日時>-<label>.md` / `.json` / `.app.log`）。git には入れない |

## 使い方

```bash
git apply scripts/loadtest/sheets-base-url.patch                        # 一時変更を当てる
CARGO_TARGET_DIR=$PWD/target-private cargo build --bin rust_dashboard   # debug ビルド（下記）
# まず小さく
node scripts/loadtest/job_copy_run.mjs --bin target-private/debug/rust_dashboard --users 2 --duration 60 --listings 2000 --deals 200 --label small
# 本番規模（20 人・600 秒）
node scripts/loadtest/job_copy_run.mjs --bin target-private/debug/rust_dashboard --users 20 --duration 600 --label full20
git apply -R scripts/loadtest/sheets-base-url.patch                     # 戻す
git status --short src                                                  # 何も出ないこと
```

主なオプション（既定値）:

| オプション | 既定 | 意味 |
|---|---|---|
| `--users` | 20 | 利用者の数（`lt-user000@f-a-c.co.jp` 〜。偽 HubSpot の担当者 0〜59 と同じメール） |
| `--duration` | 600 | シナリオの長さ（秒）。索引を待つ時間は含まない |
| `--rush-seconds` | 30 | 全員がこの秒数の中で画面を開く |
| `--think-min` / `--think-max` | 5 / 20 | 案件ページを見ている時間（秒） |
| `--client-timeout-ms` | 35000 | 打ち切り。画面が長めに待つ API（deal-applications・listing-body-dates・company-deals 120 秒、listings/companies 60 秒、consultant-good 120 秒、weekly-benchmark 30 秒）は画面と同じ |
| `--listings` / `--deals` | 41000 / 3900 | 求人と納品管理の取引の数 |
| `--latency-ms` / `--jitter-ms` | 300 / 100 | 偽 HubSpot の応答時間（一様分布で ±jitter） |
| `--limit-10s` / `--limit-1s` / `--search-per-sec` | 190 / 19 / 5 | 偽 HubSpot の上限（既存の CRM の試験と同じ） |
| `--sheets-latency-ms` | 400 | 偽スプレッドシートの応答時間（+ 大きさ 20MB/秒ぶん） |
| `--index-timeout` | 1800 | 索引ができるのを待つ上限（秒）。過ぎたらそのままシナリオを始める |
| `--app-env K=V,..` | | アプリに足す環境変数（例: 関所の上限 `HUBSPOT_APP_RATE_PER_SEC=19`）。既定は本番と同じ（何も足さない） |
| `--indeed-db` / `--db` | | Indeed の DB / アプリの起動に要る DB を指定（既定は `data/indeed_insights.db`、DB は `make_fixture_db.py` で作る） |
| `--app-port` / `--fake-port` | 9428 / 9500 | |

## 何をしているか

### 本物に繋がないための確認（起動前に止める）

- アプリの環境変数は**空から作る**（PATH・HOME など以外はシェルから引き継がない。本物の鍵が混ざらない）。
- `.env` がアプリの作業フォルダかその上にあれば止める（アプリが `dotenvy` で読むため）。
- バイナリに `SHEETS_API_BASE`（パッチ）・`HUBSPOT_BASE_URL`・`GOOGLE_OIDC_DISCOVERY_URL_DEBUG`（debug ビルド）が入っていなければ止める。
- `HUBSPOT_BASE_URL`・`SHEETS_API_BASE`・Google ログインの Discovery・サービスアカウントの `token_uri` が `http://127.0.0.1:<偽物>` でなければ止める。起動時にこの 4 つをログに出す。
- サービスアカウントは架空（`loadtest@example.invalid`、鍵は `tests/fixtures/oidc/test_key_1.pem`）。監査 DB（Turso）は繋がない。

### 流れ

1. 偽物を起動 → アプリを起動 → RSS の記録を始める（ここから「起動〜索引」）。
2. 確認用の 1 人でログインし、`/api/job-copy/listings?offset=0` が `preparing` でなくなるまで 3 秒ごとに待つ（索引ができるまでの時間）。
   その間に `/api/job-copy/deals` が `ready` になった時刻も記録する。
3. 利用者がログイン → シナリオ（下記）を `--duration` 秒。
4. 偽物の記録とアプリのログを集めてレポートを書く。

### シナリオ（1 人あたり）

1. 0〜`--rush-seconds` 秒のどこかで画面を開く: `/api/nav`、`/api/job-copy/consultant-scope?owner=all&owner_field=consultant`（同時）。
2. 案件一覧: `/api/job-copy/deals?owner=all&owner_field=consultant`、続けて `/api/job-copy/consultant-good`（裏で、待たない）。
3. 一覧の行からランダムに 1 件開く。案件ページが同時に出す要求:
   - 同時に: `deals/{id}/todo`、`/api/crm/workspace/deals/{id}?deal_props=actionyotei,actionnaiyou`、`/api/crm/edit-schema`、`/api/crm/property-catalog`、`/api/consulting/deal-detail`、`weekly-benchmark?deal=&weeks=12`
   - 並行して求人の読み込み（`loadDealData` と同じ順）: `listings?deal=&offset=..&sort=title&descending=false` を `next_offset` が無くなるまで →
     `deal-applications` と `listing-body-dates`（50 件ずつ）を同時に → `listings/companies`（50 件ずつ）と `company-deals`（応募の応答の会社）を同時に
4. 5〜20 秒見る。3 割は同じ案件の別タブ相当（`listing-body-dates` をもう一度）。
5. 一覧に戻る（2 から繰り返し）。

`preparing` / `loading` が返ったら画面と同じく 2〜3 秒おきに取り直す（最大 `--preparing-retries` 回。`weekly-benchmark` は画面が取り直さないので 1 回だけ）。どの試行も 1 件として記録する。
求人が 1 件も無い案件の `listings?deal` は 400 `listing_deal_not_found` になる。画面はこれを「求人 0 件」として扱うので、失敗には数えず別の列に出す。

### 偽 HubSpot のデータ

- 求人 41,000（ID は 2 つおき）。媒体は HRハッカー 50%・AirWork 40%・リクロジ 7%・どれでもない 3%（索引に数えない）。HRハッカーは本文（`名前：値` の行）、
  週ごとの実績 JSON（8〜23 週）を 6〜7 割に持つ。7% は直近 7 日に更新（直近の変更）。
- 取引 3,900（`21596025` が 8 割、`743961896` が 2 割。稼働中 6 割）。コンサル担当は担当者 0〜39 を順に。取引あたりの求人は 4 件に 1 件が 0、それ以外は 1〜25（5% は 40 まで）。
- 応募は求人あたり 0〜8（取引に付いた求人で平均 1.5 前後）。会社は取引 2〜3 件に 1 社。取引ごとに担当者 1 人・通話・メモ・メール・会議。
- 関連が無いときは本物と同じく 207 と `NO_ASSOCIATIONS_FOUND` のエラー行で返す。一覧（`GET /crm/v3/objects/0-420`）の `after` は「その ID を含む」、`next.after` は最後の ID + 1（本物で確かめた形）。
- スプレッドシート: CS_取引 3,900 行・CS_通話明細 2 万行・CS_プロパティ履歴 2 万行・CS_MTG 6 千行・CS_メール履歴 6 千行・CS_MTG実施日_Zoom由来 4 千行・CS_通話要約 8 千行ほか。名前はすべて「架空の会社 123」「架空 担当7」の形。

## レポートの読み方

`results/<日時>-<label>.md`:

- **結果の要約**: 索引ができるまでの秒、RSS の最大（起動〜索引／シナリオ中／全体）と 2GB・4GB に対する割合、失敗の数、偽 HubSpot の呼び出しと 429。
- **API ごと**: 件数・失敗（HTTP の 200 以外と打ち切り）・`preparing` の回数・p50 / p95 / 最大・応答の大きさ。
- **RSS の推移**: 30 秒ごとの最大（横軸はアプリ起動からの秒）。
- **偽 HubSpot 側**: 区間ごとの呼び出し回数・毎秒の最大・10 秒の最大・429、呼び出しの種類ごとの回数。スプレッドシートの読み取りは `sheets:<シート名>`。
- **アプリのログ**: 索引作りの記録、retry・混雑（`hubspot_busy`）・WARN / ERROR の多いもの。

生データ（`.json`）は要求 1 件ごとの記録・RSS の全サンプル・偽物の毎秒の記録を持つ。

## 本番との違い（読むときの注意）

- **debug ビルド**で測る（偽 Google ログインが debug 限定）。release より CPU が遅く、メモリの使い方も違う（最適化なし・デバッグ情報つき）。RSS・応答時間は release より大きめに出る見込み。
- 偽 HubSpot の応答時間は一定の分布（既定 300 ± 100 ms）。本物は呼び出しの種類・大きさで違い、混雑や障害もある。上限も偽物の考え方（到着時に数える）。
- データの形は簡略化している（本文・週ごとの実績・履歴の中身、関連の数の分布、項目の種類）。メモリの大きさは本文と週ごとの実績の長さで変わる。
- 監査 DB（Turso）を繋がないので、索引の控えの保存・復元は動かない（毎回 HubSpot から作る）。本番は控えがあれば起動時に作り直さない。
- 同じマシンでアプリ・偽物・ドライバを動かす。偽物が大きなデータを作る CPU もアプリと取り合う。
- 1 回の実行で判断しない。応答時間は乱数で揺れる。
