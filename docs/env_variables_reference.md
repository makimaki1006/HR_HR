# 環境変数 完全リファレンス (19 個)

**最終更新**: 2026-04-26
**対象範囲**: V2 ハローワークダッシュボードで使用される全環境変数 (config.rs 15 + main.rs 4)
**根拠**: `src/config.rs:52-108`、`src/main.rs:83-145`、`src/lib.rs:39`
**マスター**: ルート [`CLAUDE.md`](../CLAUDE.md) §8

---

## 0. 種別サマリ

| 種別 | 数 | 説明 |
|------|---|------|
| config.rs (`AppConfig::from_env`) | 15 | 統合管理、テスト容易、デフォルト値あり |
| main.rs 直接読出 (🔴 統合違反) | 4 | Turso 系。P0 #4 で config.rs に統合予定 |
| `src/lib.rs` 内ハードコード定数 | 1 | `UPLOAD_BODY_LIMIT_BYTES` (env 化候補) |

---

## 1. config.rs 管理 (15 個)

| # | 変数 | デフォルト | 用途 | 未設定時影響 | 参照行 |
|---|------|----------|------|-------------|--------|
| 1 | `PORT` | `9216` | HTTP リッスンポート | デフォルト使用 | `config.rs:52-55` |
| 2 | `AUTH_PASSWORD` | - | 2026-11-30 から使わない (読まない) | - | - |
| 3 | `AUTH_PASSWORD_HASH` | - | 2026-11-30 から使わない (読まない)。保守用は `AUTH_MAINTENANCE_PASSWORD_HASH` | - | - |
| 4 | `AUTH_PASSWORDS_EXTRA` | - | 2026-11-30 から使わない (読まない) | - | - |
| - | `AUTH_PASSWORD_LOGIN_EMAILS` | `""` | パスワードでのログインを許すメールアドレス (カンマ区切り・保守用の例外。2026-11-30) | メール+パスワードのログインは全員拒否 (Google ログインのみ) | `config.rs` |
| - | `AUTH_MAINTENANCE_PASSWORD_HASH` | `""` | 保守用パスワードの bcrypt ハッシュ (平文の変数は無い。`htpasswd -nbBC 10 x 決めたパスワード \| cut -d: -f2`)。上のアドレスだけが使う | パスワードのログインは全員拒否 | `config.rs` |
| 5 | `ALLOWED_DOMAINS` | `f-a-c.co.jp` | 社内ドメイン (カンマ区切り) | 2026-08-10 に cyxen.co.jp を削除 | `config.rs:93` |
| 6 | `ALLOWED_DOMAINS_EXTRA` | - | 2026-11-30 から使わない (読まない) | - | - |
| 7 | `HELLOWORK_DB_PATH` | `data/hellowork.db` | SQLite ファイルパス | デフォルト | `config.rs:86` |
| 7b | `HELLOWORK_DB_ENABLED` | 未設定 (読み込まない) | `1` でハローワークDBを展開・読み込む (2026-10-23 から既定 OFF、メモリ節約) | DB 無しで起動。各画面は「未接続」の扱い (赤バナーは出さない、`/health` は unhealthy にしない)。非表示の画面を戻すときは `1` にする | `config.rs` |
| 8 | `CACHE_TTL_SECS` | `1800` (30 分) | DashMap TTL | デフォルト | `config.rs:88` |
| 9 | `CACHE_MAX_ENTRIES` | `3000` | DashMap 最大エントリ | デフォルト | `config.rs:92` |
| 10 | `RATE_LIMIT_MAX_ATTEMPTS` | `5` | ログイン失敗上限 | デフォルト | `config.rs:96` |
| 11 | `RATE_LIMIT_LOCKOUT_SECONDS` | `300` (5 分) | ロックアウト秒数 | デフォルト | `config.rs:100` |
| 12 | `AUDIT_TURSO_URL` | `""` | 監査 DB URL | 監査機能 OFF (`/admin/*` 403、活動記録 OFF) | `config.rs:104` |
| 13 | `AUDIT_TURSO_TOKEN` | `""` | 監査 DB トークン | 同上 | `config.rs:105` |
| 14 | `AUDIT_IP_SALT` | `hellowork-default-salt` | IP ハッシュ用 salt | ⚠ デフォルトのままだとレインボーテーブル攻撃容易、本番では必須変更 | `config.rs:106` |
| 15 | `ADMIN_EMAILS` | `""` | 管理者メール (カンマ区切り) | role=admin 付与なし | `config.rs:108` |
| 15b | `CONSULTING_TESTER_EMAILS` | `""` | コンサル側の自動化を見せるテスターのメール (カンマ区切り、完全一致、大文字小文字は区別しない)。今ある認可に加えて絞る。管理者も一覧に無ければ見えない。変更後は再起動 | **誰にも見せない** (アドレスの形でない項目・途中に空白や引用符がある項目は使わず、件数だけログに出す) | `src/auth/consulting_testers.rs` |
| 15c | `RIKUROZI_BRANCHES_CSV` | 未設定 | HRハッカーの店舗一覧 (店舗管理の「ファイル出力」) のパス。転載案のリクロジメディアで、勤務先名と住所を入れるのに使う | 勤務先名・住所が空欄の要確認になる | `src/handlers/job_copy_live/transfer.rs` |
| 15d | `PLACEMENT_PERMIT_COMPANY` / `PLACEMENT_PERMIT_NUMBER` | 未設定 | 紹介会社の名前と、その会社の有料職業紹介の許可番号 (`00-ユ-000000` の形)。必ず両方入れる。転載案のアイデム・ジモティーで、元の求人の紹介会社がこの会社のときだけ番号を入れる。変えると、作り済みの案は確認し直しになる | 番号を入れずに「人が入れる」と出し、書くまで確認済みにできない (片方だけ・形が違うとき、紹介会社が違う・分からないときも同じ) | `src/handlers/job_copy_live/transfer.rs` |
| 15e | `NOTICE_DM_ENABLED` | - | `1` で、営業日の朝 (土日・祝日・年末年始を除く) に知らせを 1 通にまとめて Slack の DM で届ける (ADR-050)。ほかに `TALK_REVIEW_SLACK_BOT_TOKEN`・`TALK_REVIEW_SLACK_ROUTING_SHEET_ID`・`GOOGLE_SA_KEY_B64`・監査 DB が要る。変更後は再起動 | **送らない** | `src/handlers/job_copy_live/notice_dm.rs` |
| 15f | `NOTICE_DM_OWNER_EMAIL` | - | 知らせの DM の宛先 (オーナー 1 人)。`CONSULTING_TESTER_EMAILS` にもあること。ほかの人にも送るときは「朝の知らせの宛先」の `NOTICE_DM_RECIPIENTS` | 動かさない (error のログ) | `src/handlers/job_copy_live/notice_dm.rs` |
| 15g | `NOTICE_DM_TIME` | `08:45` | 知らせの DM を送る時刻 (日本時間、06:00〜21:59)。既定は仮の値 | 既定の時刻 | `src/handlers/job_copy_live/notice_dm.rs` |
| 15h | `NOTICE_DM_AIRWORK_LOG_SHEET_ID` | - | AirWork の取得の記録 (タブ「実行ログ」) があるシートの ID。サービスアカウントに閲覧の権限が要る。ブルルは `LISTING_PATROL_SHEET_ID`、アカウントの一覧は `BRURU_SHEET_ID`・`BRURU_SHEET_GID` を使う | 知らせに「AirWork のログインの記録（設定がありません）は読めませんでした」と書く | `src/handlers/job_copy_live/notice_dm/logins.rs` |
| 15i | `WEEKLY_REVIEW_WRITES_ENABLED` | - | `1` か `true` で、週 1 の案件の見直しの「次の手」を HubSpot の取引 (CSアクション予定日 `actionyotei`・CSアクション内容 `actionnaiyou`) へ保存する。保存は案件管理の既存の書き込みの経路 (`PATCH /api/crm/deals/{id}`) を通るので、`CRM_WRITES_ENABLED` も同じに開く必要がある。保存できるのは `FLOW_WRITE_ALLOWED_EMAILS` にいる人だけ | **保存しない** (画面は「まだ保存されません」と出し、次の手はこの画面の下書きだけ。HubSpot にも台帳にも触らない) | `src/handlers/job_copy_live/weekly_review.rs` |
| 15j | `WEEKLY_REVIEW_SETTINGS` | - | 週 1 の案件の見直しの設定の JSON (理由ごとの点数としきい値・1 人あたりに最初に出す件数。値は仮)。例 `{"mtg_gap_days":30,"mtg_gap_points":3,"contact_gap_days":30,"contact_gap_points":2,"expiry_days":90,"expiry_near_days":30,"expiry_mid_days":60,"expiry_near_points":4,"expiry_mid_points":3,"expiry_far_points":1,"expired_points":4,"negative_renewal_points":4,"applications_drop_points":3,"applications_few_points":2,"nps_low_flag_points":4,"no_contact_flag_points":4,"flag_points":1,"max_per_consultant":10}`。応募の減り方のしきい値は既存の計算 (`proactive`) のものを使う。**知らない名前は無視して読み進め、画面の注意書きに出す** (例: 前の版の `expiry_points`) | 既定値 (左の例と同じ) | `src/handlers/job_copy_live/weekly_review.rs` |

---

## 2. main.rs 直接読出 (4 個、🔴 config.rs 統合違反、P0 #4)

| # | 変数 | 用途 | 未設定時影響 | 参照行 |
|---|------|------|-------------|--------|
| 16 | `TURSO_EXTERNAL_URL` | country-statistics URL | 外部統計タブ全機能 OFF (詳細分析 / 地域カルテ / 採用診断 / 媒体分析の HW 統合 / 一部 insight) | `main.rs:83` |
| 17 | `TURSO_EXTERNAL_TOKEN` | country-statistics トークン | 同上 | `main.rs:84` |
| 18 | `SALESNOW_TURSO_URL` | SalesNow URL | 企業検索タブ機能 OFF + 採用診断 Panel 4 (競合) + 地図 labor-flow / company-markers が空応答 | `main.rs:113, 125` |
| 19 | `SALESNOW_TURSO_TOKEN` | SalesNow トークン | 同上 | `main.rs:114` |

🔴 **修正対象**: `team_delta_codehealth.md §4.2` 推奨どおり、`AppConfig` に `turso_external_url/token`, `salesnow_turso_url/token` を追加し、`from_env()` で一括検証。テスト容易性向上 + 未設定時警告ログを追加。

---

## 2b. handler 直接読出 (2 個、config.rs 統合違反、2026-09-28 追加)

| # | 変数 | デフォルト | 用途 | 未設定時影響 | 参照行 |
|---|------|----------|------|-------------|--------|
| 20 | `HUBSPOT_PORTAL_ID` | `23708633` (リクロジ事業部) | コンサルダッシュボードの「HubSpot で開く」「HS」リンク先 `https://app.hubspot.com/contacts/<portal_id>/record/0-3/<deal_id>/` の portal_id。全 `/api/consulting/*` の `meta.hubspot_portal_id` に載せる。`/api/crm/*` の `deep_link` (`record/0-1|0-2|0-3/{id}/`) にも使う | 既定値を使う（公開して困る値ではない。2026-09-28 ユーザー確認）。空白だけでも既定値 | `src/hubspot/deep_link.rs` `hubspot_portal_id()` (cs_dashboard からはここを経由) |
| 20b | `APPLICANT_MAIL_APP_URL` | - | 案件管理「応募の報告」(`/app/job-copy?view=applicants`) から開く、報告メールの確認画面 (社内の GAS の Web アプリ) の URL。`https://script.google.com/` で始まり `/exec` で終わるものだけ受け付け、`?sheet=<シートの ID>` を付けて開く。開くだけではメールを送らない | 確認画面のリンクを出さず、シートのメニューからの開き方を案内する。一覧とシートのリンクは出る | `src/handlers/job_copy_live/applicant_report.rs` (2026-12-22 追加) |

`freshen()`（全 API の meta を組む関数）は `AppState` を受け取らず `Sheets` だけで動くため、`AppConfig` を通さず `std::env::var` を直接読んでいる。統合するなら `freshen` の 7 か所の呼び出しに config を通す必要がある（UI/UX 改善の範囲外として据え置き）。

## 2c. Google Workspace OIDC ログイン (4 個、2026-09-29 追加、ADR-017)

`src/config.rs` `GoogleOidcConfig::from_env()` が読む。**4 つ全部が空でないときだけ有効**。1 つでも欠けると OIDC は無効で、ログイン画面に Google ボタンを出さず `/auth/google/login` `/auth/google/callback` は 404、パスワードログインは従来どおり (一部だけ設定されていると起動時に warn)。

| # | 変数 | デフォルト | 用途 | 未設定時影響 | 参照 |
|---|------|----------|------|-------------|------|
| 21 | `GOOGLE_OIDC_CLIENT_ID` | `""` | Google Cloud の OAuth クライアント ID (ウェブアプリ)。ID token の `aud` と照合 | OIDC 無効 | `src/config.rs` / `src/auth/google_oidc.rs` |
| 22 | `GOOGLE_OIDC_CLIENT_SECRET` | `""` | 同クライアントのシークレット。code → token 交換でサーバだけが使う (ブラウザに渡さない。ログにも出さない) | 同上 | 同上 |
| 23 | `GOOGLE_OIDC_REDIRECT_URL` | `""` | 承認済みリダイレクト URI と完全一致させる。本番 `https://hr-hw.onrender.com/auth/google/callback` | 同上 | 同上 |
| 24 | `GOOGLE_OIDC_HOSTED_DOMAIN` | `""` | ID token の `hd` クレームと email のドメインをこれと照合 (例 `f-a-c.co.jp`)。`ALLOWED_DOMAINS` は流用しない (`*` 設定で hd 検証が無効化されるのを避けるため) | 同上 | 同上 |
| 25 | `CSRF_EXTRA_ORIGINS_DEBUG` | `""` | **debug ビルド専用** (release では読まない)。CSRF の許可 Origin に追加する (カンマ区切り、例 `http://localhost:9217`)。PR 時 E2E の POST 用 | 追加なし | `src/lib.rs` (`origin_allowed`) |
| 26 | `PORTAL_DEV_MEMORY` | `""` | **debug ビルド専用** (release では読まない)。`1` なら顧客向け応募者画面のログイン (`/portal/*`, `/api/portal/*`) をメモリの保存先と、コードをログに出すメール (送らない) で動かす。起動時に試しのアカウント `dev@example.com` の招待のパスを出す。手元の確認用 | 顧客のログインは 503 (保存先と確認コードのメールの送信 (30) が揃うまで本番も同じ) | `src/portal/mod.rs` (`parts_from_env`) |
| 27 | `PORTAL_STORE_SPREADSHEET_ID` | `""` | 顧客向け応募者画面のアプリの情報 (顧客・シート・項目・アカウント・招待・端末・ログイン・操作の記録) を置く社内用スプレッドシートの ID (計画 `customer-applicant-portal-plan.html` 9 章) | 28 と両方そろうまで保存先は無効 (社内の管理 `/api/admin/portal/*` も顧客の `/api/portal/*` も 503) | `src/portal/mod.rs` / `src/portal/sheet_store.rs` |
| 28 | `PORTAL_STORE_SA_KEY_B64` | `""` | 社内用シートを読み書きするサービスアカウントの鍵 (base64 の JSON)。顧客のシート用・既存の `GOOGLE_SA_KEY_B64` とは別にする。社内用シートにこのアドレスを編集者として共有する。中身はログに出さない | 同上 | `src/portal/sheets.rs` |
| 29 | `PORTAL_GOOGLE_SA_KEY_B64` | `""` | 顧客のシートを読み書きするサービスアカウントの鍵 (base64 の JSON)。PR1 では社内の管理画面の「試しに読む」に使う。対象のシートにこのアドレスを編集者として共有する | 「試しに読む」・シートの登録ができない (管理画面に案内を出す) | `src/portal/sheets.rs` |
| 30 | `PORTAL_MAIL_SENDER` | `""` | 顧客向け応募者画面の確認コードのメールの送信元にする社員のメールアドレス (公開リポなので値は書かない)。その人の Gmail から送る。許可は社内の管理画面 `/app/portal-admin?view=mail` で送信元本人が押して取る (gmail.send だけ。監査 Turso の `portal_mail_grants`、ADR-036)。CRM のメール送信の許可 (`crm_gmail_grants`) は使わない。31・`CRM_EMAIL_TOKEN_KEY`・Google の設定・`AUDIT_TURSO_*` も必要 (`CRM_EMAIL_ENABLED` は要らない)。ログにはアドレス・トークンを出さない | 確認コードを送れないので、顧客の `/api/portal/*` は 503。設定はあるが許可が無い・取り消された・切れた・送信元が HR_HR で無効化されたときは、確認コードを送る操作 (新しい端末のログイン・送り直し) だけを 503 `mail_failed` で断り、ログイン中の画面・覚えた端末のログインは使える。確認コードはアカウントごとに 1 時間 5 回・全体で 1 時間 200 通まで | `src/portal/mail.rs` (`GmailMailer`) |
| 31 | `PORTAL_MAIL_REDIRECT_URL` | `""` | 送信元の Gmail の許可の戻り先。パスは `/api/admin/portal/mail/callback` 固定、HTTPS 必須 (localhost は HTTP 可)。例 `https://hr-hw.onrender.com/api/admin/portal/mail/callback`。使う Google の OAuth クライアント (`CRM_EMAIL_GOOGLE_CLIENT_ID` があればそれ、無ければ `GOOGLE_OIDC_CLIENT_ID`) の承認済みリダイレクト URI に登録する | 30 と同じ (送信の設定がそろわない扱い) | `src/portal/mail_grant.rs` |
| 31b | `PORTAL_TEST_SPREADSHEET_ID` | `""` | 顧客向け応募者画面の社内向けテスト版 (`/app/portal-test`、`/api/portal-test/*`) が読み書きする試し用のスプレッドシートの ID。2026-12-24 まではコードに書いていた (公開リポなので値は書かない)。鍵は `GOOGLE_SA_KEY_B64`。手元の橋渡しサーバー `scripts/portal_dev/sheet_bridge.py` も同じ名前で読む | `/api/portal-test/*` だけが 503「試し用のシートの設定がありません」。ほかの画面は動く | `src/handlers/portal_test/mod.rs` |

ユーザー側の準備 (Google Cloud): OAuth 同意画面を「内部」で作成 → OAuth クライアント ID (ウェブアプリ) を作成 → 承認済みリダイレクト URI に上の URL を登録 → 4 つを Render の環境変数に設定 (`render.yaml` は `sync: false` で名前だけ)。

## 2d. HubSpot API の鍵 (CRM 専用鍵は任意)

`HubSpotApiConfig::from_env()` は従来の鍵、`crm_from_env()` は CRM 専用鍵を優先して読む。前後の空白を落とし、空文字は未設定扱い。`Debug` は値を伏せ、起動ログには選択した変数名だけを出す。変更後は再起動する。

| # | 変数 | デフォルト | 用途 | 未設定時影響 | 参照 |
|---|------|----------|------|-------------|------|
| 25 | `HUBSPOT_ACCESS_TOKEN` | `""` | 従来の共通 Bearer トークン。求人文面・営業KPI など CRM 以外の機能と、専用鍵がない場合の CRM に使用 | 専用鍵もなければ CRM は 503 `not_configured`。専用鍵だけあれば CRM は利用可能 | `src/config.rs` / `src/main.rs` |
| 25b | `HUBSPOT_CRM_ACCESS_TOKEN` | `""` | CRM 専用 private app の Bearer トークン。`/api/crm/*`、メール記録、返信取り込み、保存待ちの再送で優先。共通鍵の値は変更しない | `HUBSPOT_ACCESS_TOKEN` に戻る | 同上 / `src/crm/` |
| 26 | `CRM_METADATA_ALLOWED_EMAILS` | `""` | Google Workspace ログインと既存 RBAC に加えるメールの絞り込み (カンマ区切り、完全一致)。変更後は再起動 | 追加のメール絞り込みなし。RBAC は必須 | `src/crm/rbac.rs` |
| 26b | `JOB_COPY_ALLOWED_EMAILS` | (使わない) | 2026-10-21 から読まない。案件管理の閲覧は、会社ドメイン (`ALLOWED_DOMAINS`) の Google ログインで無効化されていない人なら全員可 (パスワードログイン・`ALLOWED_DOMAINS_EXTRA` の社外ドメインは不可)。Render に値が残っていても効かないので削除してよい | — | `src/handlers/job_copy_live.rs` |

### 専用 private app に付けるスコープ

現在の `/crm/v3`・`/crm/v4` 呼び出しに対応する Legacy Private App の構成。読み取りと書き込みを下記のとおり付ける。Gmail 送信の権限は Google 側で別に取得する。

| 種別 | スコープ | 実際の API / 利用機能 |
|------|----------|---------------------|
| 読み取り | `crm.objects.deals.read` | deals の GET・batch/read・search、取引プロパティ定義・グループ、パイプライン、関連ラベル / batch/read。架電一覧・詳細・段階ルール |
| 読み取り | `crm.objects.contacts.read` | contacts の GET・batch/read・search、プロパティ定義・関連。担当者詳細・宛先・活動 (calls / notes / tasks / meetings / emails) の取得 |
| 読み取り | `crm.objects.companies.read` | companies の GET・batch/read、プロパティ定義・関連。会社情報 |
| 読み取り | `crm.objects.owners.read` | `GET /crm/v3/owners`。担当者一覧・操作者の owner ID |
| 読み取り | `sales-email-read` | emails の GET・batch/read・search の本文取得。活動ログ・送信/返信の Message-ID 重複確認 |
| 書き込み | `crm.objects.deals.write` | `PATCH /crm/v3/objects/deals/{id}`。段階・取引項目の保存 / 再送、メールの取引への関連付け |
| 書き込み | `crm.objects.contacts.write` | `PATCH /crm/v3/objects/contacts/{id}`、`POST /crm/v3/objects/emails`、emails の取引・コンタクトへの関連付け。担当者項目・送信/受信メール記録 / 再送 |
| 書き込み | `crm.objects.companies.write` | `PATCH /crm/v3/objects/companies/{id}`。会社項目の保存 / 再送 |

定義の読み取りは上記オブジェクトの読み取り権限で行える。プロパティ・パイプラインの作成変更、Call 作成、マーケティングメール送信、求人 listing の権限は CRM 専用鍵に不要。実装は `src/hubspot/client.rs` と `src/crm/{routes,workspace,write,email}.rs`。

参照: [スコープ一覧](https://developers.hubspot.com/docs/apps/developer-platform/build-apps/authentication/scopes)、[メール記録 API](https://developers.hubspot.com/docs/api-reference/legacy/crm/activities/emails/guide)、[メール本文の権限](https://developers.hubspot.com/changelog/announcement-new-scope-required-to-get-the-content-of-email-engagements)、[公式 OpenAPI 定義](https://github.com/HubSpot/HubSpot-public-api-spec-collection/tree/master/PublicApiSpecs/CRM)。

### 2d-1. Headless CRM の書き込み (3 個、2026-10-09 追加、ADR-018)

`src/crm/write.rs` `WriteConfig::from_env()` が読む (ルーターを作るときに 1 回。変更後は再起動)。**既定は書き込み OFF**。

| # | 変数 | デフォルト | 用途 | 未設定時影響 | 参照 |
|---|------|----------|------|-------------|------|
| 27 | `CRM_WRITES_ENABLED` | `""` (OFF) | `1` で `PATCH /api/crm/deals/{id}` を全案件で開く (CRM の画面・案件管理の初回 MTG の目標と契約の欄・「やること」のボタン)。応募の保存 `PATCH /api/crm/applicants/{id}` も開く (許可リストでは開かない) | 閉じている。許可リストの案件以外は 403 `writes_disabled` (HubSpot も監査 DB も触らない) | `src/crm/write.rs` |
| 28 | `CRM_WRITE_DEAL_ALLOWLIST` | `""` | 栓が閉じていても書ける案件 ID (カンマ区切り)。本番で 1 件だけ試すときに使う | 空 | `src/crm/write.rs` |
| 28b | `CRM_CONSULTANT_WRITE_REPORT_DRAFT` | `""` (OFF) | `1` で、コンサル担当 (`consultant`) が本人の取引に、定期 MTG の報告書の下書き (`teiki_mtg_houkoku_data`) だけを保存できる (D274・D282)。どの保存の口 (CRM の画面・案件管理の報告書・「やること」のボタン) でも同じ。`CRM_WRITES_ENABLED` か許可リストも開いている取引だけ | コンサル担当はどの項目も書けない (403 `not_owner`)。`CRM_WRITES_ENABLED`・許可リストの値によらない。取引担当者と管理者は変わらない | `src/crm/write.rs` |
| 28c | `CRM_CONSULTANT_WRITE_WEEKLY_REVIEW` | `""` (OFF) | `1` で、コンサル担当が本人の取引に、週 1 の見直しの次の手 (`actionyotei`・`actionnaiyou`) だけを保存できる (D274・D282)。28b とは別に開ける。どの保存の口でも同じ | 同上 | `src/crm/write.rs` |
| 29 | `CRM_PENDING_MAX` | `50000` | 一時障害で再送待ち (`crm_pending_operations.status = 'pending'`) にできる件数の上限。超えたら 503 `queue_full` で何も積まない | 既定 | `src/crm/write.rs` |
| 29b | `CRM_WRITE_RATE_PER_MIN` | `200` | 1 人あたりの保存受付の上限 (1 分あたり、最小 1)。超えたら 429 `rate_limited` で何も保存しない (再送待ちにも積まない) | 既定。0・数でない値も既定 | `src/crm/write.rs` |

書き込みには HubSpot の書き込みスコープ (`crm.objects.deals.write` ほか、担当者・会社も書くなら `contacts.write` / `companies.write`) が選択された CRM の鍵 (`HUBSPOT_CRM_ACCESS_TOKEN`、未設定時は `HUBSPOT_ACCESS_TOKEN`) に必要。監査 Turso に表 `crm_pending_operations` を起動時に自動作成する (`CREATE TABLE IF NOT EXISTS`、手動作業なし)。

### 2d-2. HubSpot 呼び出しの関所 (6 個、2026-10-08 追加)

`src/hubspot/gateway.rs` `GatewayConfig::from_env()` と `src/hubspot/client.rs` `base_url_from_env()` が読む。このプロセスで同じ鍵の HubSpot 呼び出しが同じ流量制限を共有し、異なる鍵は別の枠を持つ。CRM は専用鍵を優先し、求人票コピー・営業KPI 直読みは従来の鍵を使う。範囲外・数字以外は既定値に戻して warn を出す。設計は `docs/architecture/headless-crm-design.md` §18。選択された CRM の鍵の観測値は `/api/admin/hubspot-usage` (管理画面 `/app/admin?view=hubspot`)。

| # | 変数 | デフォルト | 用途 | 未設定時影響 | 参照 |
|---|------|----------|------|-------------|------|
| 27 | `HUBSPOT_APP_RATE_PER_SEC` | `8` (範囲 1〜19) | Search 以外の呼び出しの、鍵ごとの 1 秒あたりの上限 (どの 1 秒を切り取っても超えない) | 既定値 | `src/hubspot/gateway.rs` |
| 28 | `HUBSPOT_APP_RATE_PER_10S` | `80` (範囲 1〜190) | 鍵ごとの 10 秒あたりの上限。HubSpot の上限 190 / 10 秒のうち残りは鍵を共有する外部バッチの分 | 既定値 | 同上 |
| 29 | `HUBSPOT_APP_SEARCH_PER_SEC` | `3` (範囲 1〜5) | Search の 1 秒あたりの上限 (鍵ごとの枠。HubSpot 側はアカウントで 5 / 秒なので、別の鍵も含む合計は共有) | 既定値 | 同上 |
| 30 | `HUBSPOT_INTERACTIVE_MAX_WAIT_MS` | `5000` (範囲 100〜60000) | 画面の操作 (CRM・求人票コピーの読み取り) が順番を待てる上限。超える・超えると見込まれるときは HubSpot を呼ばずに 503 `hubspot_busy` (画面は「HubSpot が混み合っています。少し待ってから再試行してください」)。CRM のレコード読み取りの同時実行枠の待ちもこの時間まで | 既定値 | 同上 / `src/crm/routes.rs` `acquire_read_slot` |
| 31 | `HUBSPOT_BACKGROUND_MAX_WAIT_MS` | `60000` (範囲 100〜600000) | 背景の取得 (定義系キャッシュの先読み・営業KPI 直読み) が待てる上限 | 既定値 | 同上 |
| 32 | `HUBSPOT_BASE_URL` | `""` (= `https://api.hubapi.com`) | HubSpot API の接続先の差し替え。負荷試験の偽 HubSpot (`scripts/loadtest/`) 用。`http://` / `https://` で始まる値だけ使う。**鍵 (Bearer) はこの接続先に送られる**ので本番では設定しない | `https://api.hubapi.com` | `src/hubspot/client.rs` `base_url_from_env()` |

専用鍵を設定すると CRM と既存機能の短時間の枠・待ち行列・429 停止を分離する。同じ鍵を両変数に設定した場合は同じ枠。各枠の設定値は既定の 8 / 秒・80 / 10 秒・Search 3 / 秒を維持する。**日次上限は同一アカウントの全 private app で共有され、Search の公式上限もアカウントで 5 / 秒**なので、鍵を分けてもこれらの総量は増えない。日次の別枠や新しい保存先は追加しない。429 の再試行は従来どおり最大 2 回。ユーザー側の準備: 上記権限の private app を用意し、任意の専用鍵を実行環境に設定する。未設定なら従来の鍵で動く。

参照: [HubSpot 利用上限](https://developers.hubspot.com/docs/developer-tooling/platform/usage-guidelines)、[Search の上限](https://developers.hubspot.com/docs/api-reference/latest/crm/search-the-crm)。

> ⚠ この文書の見出しの「19 個」は 2026-04-26 時点の数。その後 `config.rs` に Turso 系が入り（§2 の 4 個は今は `AppConfig::from_env` にある）、`src/` の `env::var` の名前は 2026-09-28 時点で 43 個。全体の棚卸しは別作業。

---

## 3. ハードコード定数

### 3.1 `UPLOAD_BODY_LIMIT_BYTES`

`src/lib.rs:39`:
```rust
pub const UPLOAD_BODY_LIMIT_BYTES: usize = 20 * 1024 * 1024; // 20MB
```

`/api/survey/upload` のみ適用。20MB 超は 413 即拒否。env 化候補 (P2)。

---

## 4. 設定パターン早見表

### 4.1 ローカル開発 (認証 OFF、Turso なし)

```bash
# 必須なし、デフォルト値で起動
cargo run
# → http://localhost:9216
# → 認証 OFF (未推奨だが起動可能)
# → Turso 系全機能 OFF (詳細分析・地域カルテ・採用診断 等は空応答)
```

### 4.2 ローカル開発 (認証 ON、Turso 接続)

```bash
# Windows PowerShell
$env:AUTH_PASSWORD = "dev-password"
$env:TURSO_EXTERNAL_URL = "libsql://country-statistics-<org>.turso.io"
$env:TURSO_EXTERNAL_TOKEN = "..."
$env:SALESNOW_TURSO_URL = "libsql://salesnow-<org>.turso.io"
$env:SALESNOW_TURSO_TOKEN = "..."
$env:AUDIT_TURSO_URL = "libsql://audit-<org>.turso.io"
$env:AUDIT_TURSO_TOKEN = "..."
$env:AUDIT_IP_SALT = "$(uuidgen)"   # ⚠ 本番危険デフォルトを必ず変更
$env:ADMIN_EMAILS = "admin@example.com"
cargo run
```

### 4.3 本番 (Render Free)

| 設定 | 値 |
|------|-----|
| `PORT` | (Render が自動設定、9216 のまま) |
| `AUTH_PASSWORD_HASH` | bcrypt ハッシュ (sync:false) |
| `AUTH_PASSWORDS_EXTRA` | `clientA:2026-06-30,clientB:2026-12-31` |
| `ALLOWED_DOMAINS` | `f-a-c.co.jp` (デフォルト) |
| `TURSO_EXTERNAL_URL` / `_TOKEN` | (sync:false) |
| `SALESNOW_TURSO_URL` / `_TOKEN` | (sync:false) |
| `AUDIT_TURSO_URL` / `_TOKEN` | (sync:false) |
| `AUDIT_IP_SALT` | UUID 生成 (sync:false) |
| `ADMIN_EMAILS` | 管理者メール |
| `GOOGLE_OIDC_CLIENT_ID` / `_CLIENT_SECRET` / `_REDIRECT_URL` / `_HOSTED_DOMAIN` | Google ログイン (§2c、sync:false) |
| `HUBSPOT_ACCESS_TOKEN` | HubSpot CRM API 読み取り (§2d、sync:false) |

ビルドに `GITHUB_TOKEN` は要らない (2026-12-30 に `Dockerfile` から外した。DB は公開の Release から URL で取る)

---

## 5. 検証チェックリスト

起動ログで以下を確認:
```
[INFO] AppConfig loaded: port=9216, ...
[INFO] Local DB connected: data/hellowork.db (469027 rows)
[INFO] Turso country-statistics: connected
[INFO] Turso salesnow: connected
[INFO] Turso audit: connected
```

未設定時の warning 例:
```
[WARN] TURSO_EXTERNAL_URL not set; external statistics tabs will return empty
[WARN] SALESNOW_TURSO_URL not set; company search and recruitment_diag panel 4 will be empty
[WARN] AUDIT_TURSO_URL not set; admin endpoints will return 403
[WARN] AUDIT_IP_SALT is default value; production deployment requires custom salt
```

(将来 P0 #4 修正後の警告ログ案)

---

**改訂履歴**:
- 2026-04-26: 新規作成 (P4 / audit_2026_04_24 #10 対応)。Plan P4 §8 から独立リファレンス化


## 再起動後のログイン維持 (`SESSION_COOKIE_KEY`)

| 変数 | 形式 | 未設定・不正な場合 |
|------|------|------------------|
| `SESSION_COOKIE_KEY` | 64 バイト以上の暗号学的乱数を標準 base64 化した固定鍵 | 起動時に warn。従来のメモリ認証に戻る (再起動でログアウト) |

Render の環境変数に設定する。ローカルで次のコマンドを実行し、出力を秘密値として登録する。

```sh
openssl rand -base64 64 | tr -d '\n'
```

鍵はリポジトリ、ログ、PR、共有画面に載せない。同じサービスの全インスタンスと再デプロイで同じ値を使う。
鍵を変更すると既存の認証 Cookie は無効になり、再ログインが必要になる。自動生成して起動ごとに変更しない。

メール、ログイン方法、認証の有効期限、社外パスワードの利用期限と、既存ログイン履歴への参照を
認証付き暗号化した `hr_login` Cookie に持つ。HttpOnly、Path=/、本番は Secure・SameSite=Strict
(開発は SameSite=Lax)。期限は従来と同じ24時間で、既存メモリセッションの更新条件に合わせて延長する。
復元だけでは元の期限を延長しない。CSV、ヘッダーフィルタ、OIDC 開始時の一時情報は永続化しない。

**既存監査 DB の接続 (`AUDIT_TURSO_URL` / `AUDIT_TURSO_TOKEN`) も必要**。
新しい DB・表は作らず、メモリの本人・ログイン方法・ログイン履歴の参照が Cookie と一致しない場合だけ、
既存 `login_sessions` の本人・方法・成功状態・`ended_at` を1回照合して復元する。
一致する通常要求と Cookie の更新では履歴を再照会しない。
役割は Cookie に持たず、既存の認可処理で確認する。アカウント無効化の既存照会と社外パスワード期限の確認は維持する。
このため「照会を省く」の対象は追加したログイン履歴の確認であり、画面固有の DB 処理や既存の無効化照会までなくなるわけではない。
ログアウト・再ログインで元の履歴を終了する。成功した失効は同じプロセス内にも24時間保持し、
同じ履歴から復元して作られた複数のメモリ状態、更新前後の Cookie の再送を拒否する。
再起動後や未復元の別インスタンスでも、DB の終了日時を見て拒否する。
**別インスタンスで既に確認済みのメモリには即時失効を通知しない**。そのメモリが消失・期限切れになるまでは継続できる。
既存履歴の1年保持による削除も、次の復元時に再ログインが必要になる。

監査 DB が起動時に未接続なら warn を出して Cookie を発行せず、従来のメモリ認証だけに戻る。
ログイン履歴の保存に失敗した場合も Cookie は発行しない。
メモリの認証が Cookie と一致していれば、監査 DB 障害中も追加の履歴確認による503を返さない。
アカウント無効化の確認は従来どおり実行し、その照会失敗時の既存方針は変えない。
メモリからの復元が必要で履歴の確認が失敗した場合や、発行済み Cookie の鍵を失った状態のログアウトは503で拒否し、
Cookie は保持して回復後に再試行できる。認証 Cookie を使ったログアウトの失効記録が失敗した場合も503で、完了扱いにはせず再試行が必要。
鍵なしのメモリ認証では従来どおり、監査の書き込み失敗時もメモリのログイン状態を削除する。

初回導入と参照を持たない旧形式 Cookie からの更新では、一度再ログインが必要。その後は同じ鍵・同じ既存監査 DB の
再デプロイで復元できる。失効方式は [ADR-020](architecture/architecture-decisions.md#adr-020--認証-cookie-の失効を既存ログイン履歴で確認する)、復元時だけの確認に変更する理由・制約・戻すコストは ADR-021 を参照。


### CRM メール送信 (既定 OFF、ADR-022)

| 変数 | 内容 |
|---|---|
| `CRM_EMAIL_ENABLED` | `1` のときのみ有効。未設定なら実データの画面にメール送信を出さない |
| `CRM_EMAIL_TOKEN_KEY` | Base64 形式のランダムな 32 バイト AES-256-GCM 鍵。既存の Cookie / Scout の鍵を流用しない。欠落・不正なら無効。設定後の変更は保存済み token を復号できなくなるため、先に許可を取り消して再許可する |
| `CRM_EMAIL_GOOGLE_CLIENT_ID` | Gmail 追加許可専用の OAuth クライアント ID（Internal プロジェクト）。専用 ID と secret が両方あれば認可・token 交換・refresh に使用し、ID token の aud もこの ID に一致させる。両方未設定なら従来の `GOOGLE_OIDC_*` を使用。片方だけなら warn を出して Gmail 機能を無効化（空白だけは未設定扱い） |
| `CRM_EMAIL_GOOGLE_CLIENT_SECRET` | 専用クライアントの secret。サーバだけが使用し、ブラウザ・ログには出さない。上記 ID と必ずセットで設定 |
| `CRM_EMAIL_REDIRECT_URL` | Google Cloud の承認済み URI と一致する追加許可 callback。例 `https://hr-hw.onrender.com/api/crm/gmail/callback`。HTTPS 必須 (ローカルの localhost / 127.0.0.1 は HTTP 可) |

既存 `GOOGLE_OIDC_CLIENT_ID` / `GOOGLE_OIDC_CLIENT_SECRET` / `GOOGLE_OIDC_REDIRECT_URL` / `GOOGLE_OIDC_HOSTED_DOMAIN` と `AUDIT_TURSO_URL` / `AUDIT_TURSO_TOKEN` も必要。ログインのクライアント・OIDC callback は維持する。Gmail 専用クライアントを設定する場合は、そのクライアントに `CRM_EMAIL_REDIRECT_URL` を登録する（従来設定を使う場合はログイン用クライアントへ Gmail 用 URI を追加する）。署名・iss・exp・nonce・hd・email_verified・操作者本人一致の検証は維持する。取り消しは専用クライアントで得た refresh token を Google revoke endpoint に渡す（Google の revoke は client_id / secret を受け取らない）。クライアントを変更すると既存許可は使えないため、許可のある環境では取り消して再許可する。Gmail API を有効化し、同意画面は会社の Internal とする。要求する追加スコープは gmail.send と gmail.readonly。HubSpot に emails の読み取り・検索・作成・関連付けができる既存アプリの権限も必要 (本 PR では本番の権限は変更しない)。

許可の開始・callback の間だけ `hrhr_gmail_tx` (HttpOnly / SameSite=Lax / 五分 / 本番 Secure) を使う。既存ログインの Cookie を変更しない。送信の操作台帳を監査 DB に記録できなければメールを送らない。計測表だけの保存失敗は計測なしで送る。ローカル試験は偽 Gmail・偽 HubSpot・SQLite に裏打ちした偽 Turso だけを使う。

### CRM メール計測 (既定 OFF)

| 変数 | 既定 | 用途 |
|---|---|---|
| `CRM_EMAIL_ENABLED` | 未設定 | `1` のときだけメール機能と計測を有効化。計測は既存 `AUDIT_TURSO_URL` / `AUDIT_TURSO_TOKEN` を使用。Renderへの設定はユーザーが行う |
| `CRM_EMAIL_TOKEN_KEY` | 未設定 | Gmail 許可情報を暗号化する鍵 (送信PRで検証)。未設定なら計測表の初期化・計測・表示も無効 |

計測だけの独立したDB・鍵・公開URL用の環境変数は増やさない。送信時の `base_url` は信頼できるアプリ設定から渡し、受信要求の Host ヘッダーから作らない。

### トークの振り返り (既定 OFF、ADR-033)

| 変数 | 既定 | 用途 |
|------|------|------|
| `CALL_REVIEW_ENABLED` | 未設定 | `1` のときだけ worker が判定する。未設定なら worker は動かず、summary は空の 200 (`enabled: false`)、calls と詳細は 503 `not_configured`。既存の監査 DB (`AUDIT_TURSO_URL` / `AUDIT_TURSO_TOKEN`) が必要 |
| `CALL_REVIEW_MODEL` | `MiniMax-M3` | 判定に使う MiniMax のモデル名 |
| `CALL_REVIEW_INTERVAL_SECS` | `600` | 対象の Call を読みに行く間隔 (秒)。30 以上。30 未満は既定の 600 |
| `CALL_REVIEW_BACKFILL_DAYS` | `14` | 初回に過去何日まで遡るか。1〜62。範囲外は既定の 14 |
| `CALL_REVIEW_PER_PERSON_DAY` | `10` | 1 人 1 日 (JST) あたりに判定する電話の最大本数。新しい電話から。1〜1000、範囲外・数字でない値は既定の 10 |
| `CALL_REVIEW_CONCURRENCY` | `4` | 同時に判定する本数。1〜64、範囲外・数字でない値は既定の 4 |
| `CALL_CONTACT_BACKFILL_DAYS` | `7` | 接触・日程切りの判定を、初回に過去何日まで遡るか (以後は今日と昨日だけ見直す)。1〜62、範囲外・数字でない値は既定の 7。`CALL_REVIEW_ENABLED=1` のときだけ動く |
| `CALL_CONTACT_CONCURRENCY` | `16` | 接触・日程切りの判定を同時に進める本数。1〜64、範囲外・数字でない値は既定の 16 |
| `CALL_REVIEW_TEAMS` | 未設定 | 対象の HubSpot チーム名 (カンマ区切り、前後の空白は除く)。未設定なら `BPO_リクロジ` と `新規営業` |
| `TALK_REVIEW_SLACK_WEBHOOK_URL` | 未設定 | **秘密**。アポの判定結果を送る Slack のチャンネルの Incoming Webhook の URL (`https://hooks.slack.com/` で始まるもの)。未設定・形が違えば送らない。`CALL_REVIEW_ENABLED=1` のときだけ動く (設計書 §22「アポのランクと Slack への通知」) |
| `TALK_REVIEW_SLACK_TEAMS` | 未設定 | Slack に送る担当者の HubSpot チーム名 (カンマ区切り)。未設定なら `BPO_リクロジ` |
| `TALK_REVIEW_SLACK_BOT_TOKEN` | 未設定 | **秘密**。新規営業のアポをチームのチャンネルへ送る Slack Bot のトークン (`xoxb-` で始まるもの、`chat:write` が要る)。親の投稿で営業本人とリーダーをメンションしてランクだけを出し、スレッドに中身 (担当者・時刻・ランク・ヒアリング・リンク) を返信する。未設定・形が違えば新規営業の通知は丸ごと無効。BPO の Webhook の経路には影響しない。`CALL_REVIEW_ENABLED=1` のときだけ動く (`src/crm/talk_review/slack_bot.rs`) |
| `TALK_REVIEW_SLACK_ROUTING_SHEET_ID` | 未設定 | 新規営業の Slack の宛先を引くスプレッドシート「新規営業組織指定（Slack通知設定）」の ID。`GOOGLE_SA_KEY_B64` のサービスアカウントで読み取りのみ (シートを共有しておく)。タブ「①チーム設定_入力」(チーム名・Slack user ID・有効・アポ通知先チャンネルID)、「②メンバー配置_入力」(所属チームを選択・HubSpot ID・有効)、「社員マスタ_API」(HubSpot owner ID・Slack user ID) を見出し名で読み、10 分キャッシュする。アポ通知先チャンネルIDが空・無いチームには送らない。未設定なら新規営業の通知は無効 |
| `TALK_REVIEW_APP_URL` | `https://hr-hw.onrender.com` | Slack の文に入れる振り返りの画面のリンクの頭 |
| `APPLICANT_CALLBACK_SLACK_CHANNEL_ID` | 未設定 | CRM の応募の画面の「折り返しを知らせる」ボタンの送り先の Slack チャンネル ID (`C…`)。投稿は `TALK_REVIEW_SLACK_BOT_TOKEN` の Bot が `chat.postMessage` で行う (`CALL_REVIEW_ENABLED` には依らない)。Bot を送り先のチャンネルに入れておく。この変数か Bot のトークンが未設定ならボタンは押せず、理由を出す。HR_HR のリンクの頭は `TALK_REVIEW_APP_URL` (`src/crm/applicant_callback.rs`) |
| `APPLICANT_FORM_URL_TEMPLATE` | 未設定 | CRM の応募の画面の「フォームのリンクをコピー」で使う、選考フォーム (Google フォーム) の事前入力リンクのひな形。受付番号の入る所が `HRHRTOKEN`。フォームの Apps Script の `showLinkSettings` がログに出す値を入れる。`https://docs.google.com/forms/` で始まらない・`HRHRTOKEN` が 1 つでないときは未設定と同じ (`src/crm/applicant_form.rs`) |
| `APPLICANT_FORM_SIGNING_KEY` | 未設定 | 受付番号 (`<応募のレコードID>-<署名>`) の署名の鍵。フォームの Apps Script のスクリプト プロパティ `LINK_SIGNING_KEY` と同じ値。この変数かひな形が未設定ならボタンは押せず、理由を出す。回答の HubSpot への書き込みは Apps Script が行い、HR_HR は扱わない |
| `ZOOM_ACCOUNT_ID` | 未設定 | Zoom Server-to-Server OAuth のアカウント ID。Zoom Phone の録音・文字起こしの読み取りに使う |
| `ZOOM_CLIENT_ID` | 未設定 | 同 OAuth のクライアント ID |
| `ZOOM_CLIENT_SECRET` | 未設定 | 同 OAuth のクライアント secret。サーバだけが使い、ブラウザ・ログには出さない |
| `MINIMAX_API_KEY` | (なし) | 判定に使う MiniMax の鍵 (月額の枠)。未設定なら worker は起動せず警告を出すだけ |
| `MINIMAX_BASE_URL` | `https://api.minimax.io/v1` | MiniMax の API の場所 (OpenAI 互換) |

Zoom のアプリには Zoom Phone の録音・文字起こしを読むスコープを付ける。値は Render の環境変数に設定する (リポジトリには書かない)。

### アポの自動判定 (既定 OFF、ADR-035、設計書 §23)

HubSpot・Zoom (`ZOOM_*`)・MiniMax (`MINIMAX_API_KEY` / `MINIMAX_BASE_URL`) の設定は上の表と共通。監査 DB は使わない。

| 変数 | 既定 | 用途 |
|------|------|------|
| `APO_JUDGE_ENABLED` | 未設定 | `1` のときだけ worker が動く。取引のプロパティ `apo_ai_*` を先に作っておく (`scripts/ensure_apo_ai_properties.py`) |
| `APO_JUDGE_DRY_RUN` | 未設定 | `1` のとき、判定までして HubSpot に書かない (取引 ID・区分・点数と、判定に使った通話の ID・時刻の差・5 条件の真偽値・層・発言数と文字数、票の割れ方・失敗した回の種類・根拠の番号が合わなかった数・MiniMax を呼んだ回数をログに出す。本文・理由は出さない)。結果は監査 Turso の `apo_judge_trials` に取引 1 件 1 行で控え (根拠にしたお客様の発言は `apo_judge_quotes`。見えるのは取引の担当と管理者だけ)、流れの見張り役の「やること」に「試しの判定」として出す (HubSpot には書かない) |
| `APO_JUDGE_INTERVAL_SECS` | `300` | 対象の取引を探す間隔 (秒)。30〜3600、範囲外は既定 |
| `APO_JUDGE_LOOKBACK_HOURS` | `72` | アポ日確定に入ってからこの時間以内の取引だけを見る。1〜720 |
| `APO_JUDGE_WAIT_HOURS` | `6` | 文字起こしが取れるのを待つ時間 (ステージに入ってから)。過ぎたら「文字起こしなし」を書く (1 日未満の Zoom の 404 もこの時間までしか待たない)。1〜48。判定はステージに入って 30 分たってから始める |
| `APO_JUDGE_STAGES` | `52035886,1095457875` | 対象のステージ ID (カンマ区切り、数字のみ)。新規営業と BPO のアポ日確定 |
| `APO_JUDGE_MAX_PER_CYCLE` | `20` | 1 周に判定する取引の最大数。1〜100。ステージに入って 30 分未満の取引と、待ちになった取引 (15 分たつまで読み直さない) は数えない。電話を読む取引は待ちも含めてこの 2 倍まで。取引の Search はこの値によらずページを送って全部読む (1 周 10 ページ・2,000 件まで) |
| `APO_JUDGE_MIN_TALK_SEC` | `60` | 判定に使う電話の通話時間の下限 (秒)。0〜3600。候補はステージに入った時刻の 24 時間前〜2 分後の Zoom 純正連携の発信 |
| `APO_JUDGE_MODEL` | `CALL_REVIEW_MODEL` または `MiniMax-M3` | 判定に使う MiniMax のモデル名 |


### 応募の日付のカレンダー (既定 OFF、ADR-037、設計書 §24)

`CRM_EMAIL_TOKEN_KEY`・Google の設定 (`GOOGLE_OIDC_*`、`CRM_EMAIL_GOOGLE_CLIENT_ID` / `_SECRET` があればその内部のクライアント)・`AUDIT_TURSO_*`・HubSpot の鍵は上の表と共通。`CRM_EMAIL_ENABLED` は要らない。許可は管理画面 `/app/admin?view=calendar` でアカウント本人が押す (監査 Turso の `applicant_calendar_grants`)。

| 変数 | 既定 | 用途 |
|------|------|------|
| `APPLICANT_CALENDAR_ENABLED` | 未設定 | `1` のときだけ背景の周回が動く。許可は OFF のままでも先に取れる |
| `APPLICANT_CALENDAR_ACCOUNT` | 未設定 | 管理用カレンダーのアカウントのアドレス (公開リポなので値は書かない)。この人だけが許可を押せる。未設定・形が違うと機能全体が使えない (管理画面は「設定がされていません」) |
| `APPLICANT_CALENDAR_REDIRECT_URL` | 未設定 | 許可の戻り先。パスは `/api/admin/applicant-calendar/callback` 固定、HTTPS 必須 (localhost は HTTP 可)。例 `https://hr-hw.onrender.com/api/admin/applicant-calendar/callback`。使う OAuth クライアントの承認済みリダイレクト URI に登録する |
| `APPLICANT_CALENDAR_ID` | `primary` | 載せ先のカレンダー ID。`primary` は許可したアカウントの既定のカレンダー |
| `APPLICANT_CALENDAR_PROPS` | `mensetsuyoteibi:面接,nyuushayoteibi:入社,naiteinichi:内定` | 載せる応募の項目 (内部名:予定の名前の頭の種類、カンマ区切り)。内部名は英小文字・数字・`_`、種類は 1〜10 文字。形が違えば既定を使う。予定の形 (時刻つき / 終日) は HubSpot の型で決まる |
| `APPLICANT_CALENDAR_INTERVAL_SECS` | `300` | 周回の間隔 (秒)。60〜3600、範囲外は既定 |
| `APPLICANT_CALENDAR_EVENT_MINUTES` | `60` | 時刻つきの予定の長さ (分)。5〜1440 |

Google Cloud のプロジェクト (使う OAuth クライアントのもの) で Google Calendar API を有効にしておく。

### 商談後メモの自動投稿 (既定 OFF、GAS `deal_note` の移植、2026-12-06)

Zoom の商談の録画から HubSpot の取引にメモを書く (`src/deal_note/`)。判定とメモの中身は本番の GAS と同じ。状態は GAS と同じ状態シートに置く。`ZOOM_ACCOUNT_ID` / `_CLIENT_ID` / `_CLIENT_SECRET`・`MINIMAX_API_KEY`・HubSpot の鍵 (CRM の鍵、無ければ共通の鍵) は他の worker と共通。

| 変数 | 既定 | 用途 |
|------|------|------|
| `DEAL_NOTE_ENABLED` | 未設定 | `1` のときだけ周回が動く |
| `DEAL_NOTE_MODE` | 読むだけ | `live` のときだけ HubSpot にメモを書き、状態シートを更新する (GAS のトリガーを止めてから)。それ以外は HubSpot にも GAS のシートにも書かず、結果をタブ `hrhr_dryrun` に出す |
| `DEAL_NOTE_SPREADSHEET_ID` | 未設定 (必須) | 状態シートの ID (公開リポなので値は書かない) |
| `DEAL_NOTE_SA_KEY_B64` | 未設定 | 状態シートを読み書きするサービスアカウントの鍵 (base64 の JSON)。無ければ `GOOGLE_SA_KEY_B64`。起動ログの `sheet_account` のアドレスを状態シートの編集者に共有する |
| `DEAL_NOTE_SEARCH_PIPELINES_JSON` | 未設定 (必須) | 取引を探す範囲 `{パイプラインID: 名前}` (GAS のスクリプトプロパティと同じ値) |
| `DEAL_NOTE_WRITE_PIPELINES_JSON` | 未設定 (必須) | メモを書く範囲。探す範囲の部分集合でなければ起動しない |
| `DEAL_NOTE_OUT_OF_SCOPE_STAGES_JSON` | 未設定 (必須) | 書かないステージ `{ステージID: 名前}` |
| `DEAL_NOTE_TARGET_ROLES_JSON` | 未設定 (必須) | 対象の役割 `{role: 名前}` (状態シート roster の role) |
| `DEAL_NOTE_SLACK_WEBHOOK_URL` | 未設定 | 手当てが要るものの知らせ先 (Incoming Webhook)。無ければ log シートにだけ書く |
| `DEAL_NOTE_CONCURRENCY` | `2` | 同時に処理する録画の数 (1〜8)。MiniMax の枠をトークの振り返りと分け合う |
| `DEAL_NOTE_DISCOVER_SECS` | `600` | 録画を見つける間隔 (秒、60〜3600)。処理する録画が残っていれば待たずに続け、無ければ 1 分待つ |
| `DEAL_NOTE_NOTIFY_SECS` | `1800` | 知らせをまとめる間隔 (秒、300〜86400) |

拾えなかった録画の拾い直し (救済、2026-12-23。`src/deal_note/worker/rescue.rs`、ADR-045) に変数は無く、`DEAL_NOTE_ENABLED=1` なら動く。文字起こし無し・AI の読み取りに 3 回失敗・取引を決められない保留を、録画が終わってから 24 時間、1 時間おきに拾い直す。AI の読み取りに失敗したものは 1 録画 3 回まで (前の失敗から 1・4・12 時間空ける。24 時間を過ぎていても 2 回は試す)。MiniMax の枠の上限 (429) は 1 回目も拾い直しも回数に数えず、AI の呼び出しを 30 分ずつ休んで枠が戻るのを待つ。対象・回数・拾えなかった理由は状態シートのタブ `hrhr_rescue` (起動時に自動で作る。HR_HR だけが使う)。読むだけのときも動き、結果は `hrhr_dryrun` に出す。

保留の取引を管理者が選ぶ画面 (`/app/admin?view=deal-note-holds`、タブ `hrhr_hold_pick`、ADR-045 の補足) にも変数は無い。人が選んだ録画は拾い直さない。

`DEAL_NOTE_MODE=live` にする前に GAS の `uninstallTriggers` を実行し、動いている実行が終わったこと (最長 30 分) を確かめる。GAS は HR_HR の送信の予約を見ないので、両方が動くと同じ録画のメモが 2 つになりうる。

### 営業KPI のシートの日次同期 (既定 OFF、GitHub Actions `sales_kpi_daily.yml` の移植、2026-12-23)

画面 (`/sales-kpi`・`/app/sales-kpi`) が読む `KPI営業_*` のシートを HR_HR の中で作る (`src/sales_kpi_sync/`)。数え方・列・並びは非公開リポジトリの `scripts/sales_kpi/sync_daily.py` と同じ。定時は月〜土 6:30 (全部)・月〜金 18:00 (当日の架電と週次)、日本時間。再起動で逃した枠は起動後に取り戻す。切り替え手順は [`docs/sales_kpi_sync_switchover.md`](sales_kpi_sync_switchover.md)。`HUBSPOT_ACCESS_TOKEN`・`ZOOM_ACCOUNT_ID` / `_CLIENT_ID` / `_CLIENT_SECRET` は他と共通。

| 変数 | 既定 | 用途 |
|------|------|------|
| `SALES_KPI_SYNC_ENABLED` | 未設定 | `1` のときだけ定時に動く |
| `SALES_KPI_SYNC_MODE` | 数えるだけ | `live` のときだけシートに書く (Actions のワークフローを止めてから)。それ以外は数えて、書くはずだった行数をログに出す |
| `SALES_KPI_SYNC_SPREADSHEET_ID` | `SPREADSHEET_ID` | 書き先のスプレッドシート (Actions と同じもの。公開リポなので値は書かない) |
| `SALES_KPI_ROSTER_SPREADSHEET_ID` | 未設定 (必須) | 名簿のスプレッドシート (Python の `ROSTER_SPREADSHEET_ID` と同じ値) |
| `SALES_KPI_ROSTER_SHEET` | 未設定 (必須) | 名簿のシート名 (Python の `ROSTER_SHEET` と同じ値) |
| `SALES_KPI_SYNC_SA_KEY_B64` | `GOOGLE_SA_KEY_B64` | 書き先と名簿を読み書きできるサービスアカウントの鍵 (base64 の JSON)。共通の鍵が書き先の編集者・名簿の閲覧者でなければ、Actions と同じ鍵をここに入れる |

営業KPI の画面の「名簿を開く」「集計除外を開く」「KPI営業_リスト区分」のリンクも、上の `SALES_KPI_ROSTER_SPREADSHEET_ID` (名簿) と `SALES_KPI_SYNC_SPREADSHEET_ID` → `SPREADSHEET_ID` (集計除外・リスト区分) から作る (`src/handlers/sales_kpi/payload.rs` の `SheetLinks`、2026-12-24 まではコードに URL を書いていた)。無いときはリンクにせず「シートの場所の設定がありません」と出す。日次同期を動かさない場合も、リンクを出すなら `SALES_KPI_ROSTER_SPREADSHEET_ID` を入れる。

### コンサルKPI の専用のスプレッドシート (既定は共通のシート、2026-12-24)

コンサルKPI の `CS_` で始まる 15 枚のタブを、専用のスプレッドシートに分けるための設定。切り替えの順番と戻し方は [`docs/consulting_sheet_switchover.md`](consulting_sheet_switchover.md)。鍵は共通の `GOOGLE_SA_KEY_B64` (専用のシートにこのサービスアカウントを編集者として共有する)。

| 変数 | 既定 | 用途 |
|------|------|------|
| `CONSULTING_SPREADSHEET_ID` | 未設定 (`SPREADSHEET_ID` を読む) | 画面が `CS_` のタブを読むスプレッドシート。コンサルKPI・コンサルKPI v2・案件管理・架電クオリティのデータブラウザ・鮮度の見張りは同じクライアントを使うので、1 つの設定で全部が切り替わる。`CS_` 以外のタブは今までどおり `SPREADSHEET_ID` から読む。起動ログに「CS_ のタブは 専用のシート / 共通のシート から読みます」を出す (ID は出さない) |
| `CONSULTING_LINK_CHECK_SPREADSHEET_ID` | `CONSULTING_SPREADSHEET_ID` (両方無ければ「まだ用意されていません」) | 「未連携のMTG」の上の「昨夜の紐付け」が、隠しタブ「紐付けの点検」を読むスプレッドシート (`src/handlers/job_copy_live/link_check.rs`)。`CONSULTING_SPREADSHEET_ID` を入れる前に、このタブだけ先に出すときに入れる。`SPREADSHEET_ID` は見ない。`GOOGLE_SA_KEY_B64` のサービスアカウントに閲覧の権限が要る |
| `CONSULTING_WRITE_SPREADSHEET_ID` | `CONSULTING_SPREADSHEET_ID` → `SPREADSHEET_ID` | コンサルKPI の表を書くスプレッドシート (HR_HR の夜の更新。いまは書く段が無く、`consulting_sync --previous-from-sheet` が前回の表をここから読むだけ)。読み先と同じでよい。切り替えのあいだ書き先だけ先に移すときに分ける |

### コンサルKPI の夜の更新を作る段 (`src/consulting_sync/`、2026-12-24)

`consulting_sync` (手元の確かめ) と、これから足す定時の実行が読む。値は社内の情報なので、Render の設定と手元の鍵ファイルにだけ置き、リポジトリには書かない。

| 変数 | 既定 | 用途 |
|------|------|------|
| `CONSULTING_INTERNAL_DOMAINS` | 空 (メールの段を止める) | 社内のメールのドメイン (カンマ区切り)。社内の人どうしのメールと、社外の相手を分けるのに使う。**会社で使っているドメインを全部書く** (1 つでも抜けると、そのドメインの社員が社外の相手として数えられる) |
| `CONSULTING_ZOOM_DEPTS` | 空 (MTG の段を止める) | 録画を読む Zoom の部署名 (カンマ区切り、完全一致)。Python は 1 つの名前から新旧両方の部署名を読むが、こちらは書いた名前だけを読む。**部署の名前を全部書く** (古い名前を残して並べてよい)。書いた部署の全部で 1 人もいないときは止まる。書いていない似た名前の部署があるときは、その数を注意として出す (読まない) |
| `CONSULTING_LINK_SIGNALS_STAMP` | 空 | 録画の会社名の読み取り (AI) の結果のうち使う印。Python の `extract_link_signals.stamp()` の値と同じものを入れる。空のとき・前の夜の結果のどれとも合わないとき、書く回は止まる (AI で付いた結び付けが外れた表で上書きしないため)。Python 側の読み方を変えたら同じ日に入れ替える |
| `CONSULTING_DEAL_CHOICE_STAMP` | 空 | 録画の取引の選択 (AI) の結果のうち使う印。Python の `choose_deal.stamp()` の値。扱いは上と同じ |
| `CONSULTING_MAIL_BODY_LIMIT` | `200000` | 1 晩に本文を読むメールの上限 (Python と同じ) |
| `CONSULTING_SYNC_ENABLED` | 未設定 (動かさない) | `1` のときだけ夜の更新の定時の周回を始める (火〜土 2:00〜3:30)。始め方は [`docs/consulting_nightly_in_app.md`](consulting_nightly_in_app.md) |
| `CONSULTING_SYNC_MODE` | 未設定 (作って数えるだけ) | `live` のときだけ専用のシート (`CONSULTING_SPREADSHEET_ID`) に書く。`CONSULTING_SPREADSHEET_ID` が無い・`SPREADSHEET_ID` と同じ・`CONSULTING_WRITE_SPREADSHEET_ID` と違うときは始めない |
| `CONSULTING_SYNC_MEM_STOP_MB` | `1900` | 夜の更新の読み取りと組み立ての間に、匿名メモリ (cgroup の `memory.stat` の anon。読めなければプロセスの `RssAnon`) がこの MB を超えたら、夜の更新だけを止める (書かない・前の表のまま)。待たずに一気に増える所 (メールの段の始めと終わり) の手前では、今の量に増える見込みを足して確かめる。Linux 以外では測らない |
| `CONSULTING_SYNC_MEM_HEADROOM_MB` | `800` | 夜の更新を始める前に、`CONSULTING_SYNC_MEM_STOP_MB` までこの MB の空きが無ければ始めない (回数に数えず、空いたら 3:30 までに始める)。Linux 以外では測らない |
| `CONSULTING_SYNC_TRIAL_SPREADSHEET_ID` | 未設定 | 手元の道具の試し書き (`consulting_sync --nightly --trial-write`) だけが使う写しのシート。`SPREADSHEET_ID` などの本番のシートと同じなら断る。アプリは読まない |
| `CONSULTING_NIGHTLY_AI` | 未設定 (AI を使わない) | `1` のとき夜の更新の AI の段 (C6) を全部動かす (種別の判定・会社名・取引の選択・MTG の内容・メールの種類・通話の要約)。鍵は `MINIMAX_API_KEY`、モデルは `MINIMAX_MODEL` (既定 `MiniMax-M3`)。1 週間の枠の残りが `CONSULTING_MINIMAX_MIN_WEEKLY_PCT` (既定 40) %、5 時間の枠が `CONSULTING_MINIMAX_MIN_INTERVAL_PCT` (既定 30) % を切ったら止める。鍵が無いと `CS_メタ` に「止まっています」と出す |
| `CONSULTING_MTG_LIMIT` | `1000` | 夜の更新が 1 晩に MTG の内容を読む録画の数の上限 |
| `CONSULTING_MTG_WORKERS` | `8` | MTG の内容の読み取りの並列 |
| `CONSULTING_MTG_MODEL` | 未設定 (`MINIMAX_MODEL` と同じ) | 議事 (MTG の内容) だけモデルを替える。M3 以外は採用の進捗の数の決まりと検査を足す |
| `CONSULTING_MTG_CUT_MODEL` | 未設定 (使わない) | 答えが上限で切れた議事だけ、このモデルで読み直す。入れたときは、ふだんのモデルが 1 回切れた所で 2 回目からこのモデルに回す |
| `CONSULTING_MTG_NEWEST_FIRST` | 未設定 (古い順) | `1` で、たまった議事を新しい順に読む。その夜の新しい録画はどちらでも先に読む |
| `CONSULTING_MTG_GIVE_UP_TRIES` | `3` | MiniMax の答えが使えなかった夜 (切れた・形が合わない) が何回 (続けてでなくてよい) になったら、その議事を読み直さないとするか。401・402・429・通信の失敗・枠の停止・時間切れの夜は数えない。読み直さない議事は `CS_メタ` の「読めない議事」に出す (消さない)。議事の読み方の設定を替えると 0 から数え直す |
| `CONSULTING_MTG_STREAM` / `CONSULTING_MTG_REASONING_EFFORT` | `1` / `low` | 議事を M3 以外で読むときの受け取り方と考える量 |
| `CONSULTING_MTG_STRICT` | 未設定 | `1` で議事のあいさつだけの契約判定と欄の名前の書き違いを止める |
| `CONSULTING_CALL_LIMIT` / `CONSULTING_CALL_WORKERS` | `395` / `8` | 通話の要約の 1 晩の件数と並列 |
| `CONSULTING_CALL_VERIFY` | 未設定 (AI の夜だけ動かす) | 通話の要約の 2 段目。`1` で動かし `0` で止める |
| `CONSULTING_CLASSIFY_LIMIT` | `1000` | 種別の判定・会社名・取引の選択のそれぞれの 1 晩の件数 |
| `CONSULTING_MAIL_LLM_LIMIT` | `5000` | 1 晩に新しく読むメールの種類の上限 (毎晩の新しい分) |
| `CONSULTING_MAIL_BACKFILL_SECONDS` / `CONSULTING_MAIL_BACKFILL_WORKERS` | `3600` / `16` | 過去分のメールの種類の読み取りの時間の上限と並列 (ほかの段のあと、残りの時間で読む) |
| `CONSULTING_MAIL_BACKFILL_MIN_WEEKLY_PCT` | `60` | 1 週間の MiniMax の枠の残りがこの % を切ったら、過去分のメールは読まない (毎晩の分は `CONSULTING_MINIMAX_MIN_WEEKLY_PCT` まで読む) |
| `MINIMAX_STREAM` / `MINIMAX_REASONING_EFFORT` | 未設定 | 議事・通話の要約・メールの種類の答えを少しずつ受け取る (`1`) ・考える量 (`low`〜`max`、M3 では効かない) |

### コンサルKPI の日ごとの台帳 (既定 OFF、GitHub Actions `consulting_snapshot_daily.yml` の移植、2026-12-23)

納品管理パイプラインの取引の応募数・面接数・採用数などを、台帳の Turso (Actions と同じ DB) の `consulting_snapshot` 表に日ごとに積む (`src/consulting_snapshot/`)。表・列・差分の決まりは非公開リポジトリの `scripts/consulting_snapshot/collect_snapshot.py` と同じ。毎朝 4:30 (日本時間) にその日の日付で書く (これまでの Actions と同じ日付の意味)。逃したらその日の 23:50 まで取り戻す。書く設定のときに止まっていれば、コンサルKPI の画面 (新旧) の鮮度の帯に出す。手順は [`docs/consulting_snapshot_switchover.md`](consulting_snapshot_switchover.md)。`HUBSPOT_ACCESS_TOKEN` は他と共通。

| 変数 | 既定 | 用途 |
|------|------|------|
| `CONSULTING_SNAPSHOT_ENABLED` | 未設定 | `1` のときだけ定時に動く |
| `CONSULTING_SNAPSHOT_MODE` | 数えるだけ | `live` のときだけ台帳に書く。それ以外は数えて、書くはずだった行数をログに出す |
| `TURSO_RECLOG_URL` | 未設定 (必須) | 台帳の Turso の URL (Actions の Secret と同じ値。公開リポなので値は書かない) |
| `TURSO_RECLOG_TOKEN` | 未設定 (必須) | 同じ Turso のトークン |

### 案件ごとの「過去の連絡」の一覧 (2026-12-24、ADR-046)

案件管理の案件のページの「過去の連絡」(`src/handlers/job_copy_live/contact_links.rs`)。専用の Turso を読むだけで、書かない。どちらかが無い・つながらないときは、その欄だけ「いまは読めません」になる。

| 変数 | 既定 | 用途 |
|------|------|------|
| `CONTACT_LINKS_TURSO_URL` | 未設定 | 連絡の一覧の Turso の URL (公開リポなので値は書かない) |
| `CONTACT_LINKS_TURSO_TOKEN` | 未設定 | 同じ Turso の**読むだけ**のトークン。書けるトークンは入れない |

### 架電の練習 (`/app/call-practice`、管理者だけ、第 1 段。設計書 `docs/architecture/call-practice-design.md`)

| 変数 | 既定 | 用途 |
|------|------|------|
| `ANTHROPIC_API_KEY` | 未設定 | お客さん役 (Claude の Messages API) の鍵。未設定のときは練習を始められず、画面に「いまはお客さん役を呼び出せません」と出る。値はログにも画面にも出さない |
| `CALL_PRACTICE_MODEL` | `claude-sonnet-5-5` | お客さん役のモデル名 |
| `CALL_PRACTICE_SCORE_MODEL` | `claude-sonnet-5-5` | 採点 (アポ取りトークの判定と、良い例・直すとよい例のコメント) に使う Claude のモデル名。鍵はお客さん役と同じ `ANTHROPIC_API_KEY` |

- 練習の状態はサーバのメモリだけに持つ (保存しない・表を作らない)。再起動で消える。単一インスタンス前提。
- 同時に呼ぶ LLM は 2 本まで (超えたら 503 `llm_busy`)。往復は 30 回、長さは 15 分まで。

### 求人修正巡回 (週 1 回、既定 OFF、2026-12-05)

| 変数 | 既定 | 用途 |
|------|------|------|
| `LISTING_PATROL_SHEET_ID` | 未設定 | 結果を書くスプレッドシートの ID。未設定なら巡回は動かない。鍵は既存の `GOOGLE_SA_KEY_B64` で、シートにそのサービスアカウントを編集者として共有する (読めないときはログに共有するアドレスを出す) |

- 毎週月曜 7:00 (日本時間) を過ぎたら「巡回 YYYY-MM-DD」のタブを足す。求人チェック (`/app/listing-check`) と同じ読み取り・同じ判定で、HRハッカーと AirWork に掲載中の求人を判定し直し、前のタブと比べて状態 (新しく出た指摘・未修正・中身が変わったが指摘は残る・ログインで止まっている・直った・掲載終了・中身は同じで指摘が消えた) を付ける。
- 本文が変わった日時・変わった欄・前 → 後は HubSpot の本文 (`hrh_kyuujinhyou_honbun` / `aw_kyuujinhyou_honbun`) の変更履歴から読む。
- 状態は持たない。前のタブが前回の結果で、人が書いた「チェック」「メモ」は次の週へ引き継ぐ。そのタブが書き終わっているか (見出しの行があるか) を 30 分おきにタブ一覧で確かめるので、再起動しても同じ週を二度作らない。
- HubSpot は読み取りだけ (背景の優先度)。1 回あたり Search 約 40 回 + 変更履歴・関連の batch 数十回。手で回すときは `cargo run --bin listing_patrol_once -- "巡回 YYYY-MM-DD"`。
- 実装: `src/handlers/job_copy_live/listing_patrol.rs`。

- 巡回のタブを書いたあと、「修正箇所 一覧」「修正箇所 集計」を作り直す (下のブルルの毎朝の取得と同じ処理)。

### ブルルの毎朝の取得 (既定 OFF、2026-12-08)

| 変数 | 既定 | 用途 |
|------|------|------|
| `BRURU_SHEET_ID` | 未設定 | ブルルのログイン ID (メールアドレス) が載った顧客管理シートの ID。`GOOGLE_SA_KEY_B64` のサービスアカウントで読むだけ |
| `BRURU_SHEET_GID` | 未設定 | そのシートの中で読むタブの番号 (gid)。このタブ以外は読まない |
| `BRURU_PASSWORD` | 未設定 | ブルルの全社共通のパスワード。ログ・シートには出さない |
| `BRURU_BASE_URL` | 未設定 | ブルルの URL (例: `https://www.` から始まるトップ)。このリポジトリは公開のため、ホストをコードに書かない |

- 上の 4 つと `LISTING_PATROL_SHEET_ID`・`GOOGLE_SA_KEY_B64` がそろったときだけ動く (`src/handlers/job_copy_live/bruru_patrol.rs`)。GitHub Actions・専用PC では回さない。
- 毎朝 7:30 (日本時間) を過ぎ、「ブルル 取得」のタブの取得日時が今日でなければ、会社ごとにログイン → マイページ → 公開中の求人の公開ページ → ログアウトの順に読む (間隔 2 秒、1 回 30 分ほど)。開くのはこの 4 種類だけで、マイページのリンク (受付中止・再掲載) は開かない。
- 点検は `src/listing_bruru.rs` (区分は求人チェックと共有)。結果を「ブルル 取得」に書き直し、「修正箇所 一覧・集計」を作り直す。
- ログインできない会社は「ログインで止まっている」としてエスカレーションに出す (実行の失敗にはしない)。403・429 が返ったら残りの会社は回さずに止める。
- 手で 1 回回す: `cargo run --bin bruru_patrol_once`。
- 「チェックの記録」の行が足りなくなったら 200 行ずつ足して書く (`src/portal/sheets.rs` の `write_values`)。シート全体のセルが上限 (1,000 万) に近く足せないときは書かず、ログ (error) と求人チェックの画面に出す。
- 取得は書けたのに「修正箇所 一覧・集計」の作り直しだけ失敗したときは、週の巡回の見回り (30 分おき) が集計の作成時刻と取得日時を比べてやり直す。

### アイデム（jobギア求人管理）の毎朝の点検 (2026-12-14、2026-12-15 に CSV の元を専用PC へ)

| 変数 | 既定 | 用途 |
|------|------|------|
| `JOBGEAR_LOGIN_ID` | 未設定 | jobギア求人管理のログイン ID (全顧客で 1 つ)。ログ・シートには出さない |
| `JOBGEAR_PASSWORD` | 未設定 | そのパスワード。ログ・シートには出さない |
| `JOBGEAR_BASE_URL` | 未設定 | jobギア求人管理の URL (`https://ss.` から始まるトップ)。このリポジトリは公開のため、ホストをコードに書かない |

- 2026-12-15〜 CSV の元は専用PC。専用PC (recruit-media-pipeline の `batch/06_listing.ps1`、毎朝 6:00) が取った CSV を、巡回のシートの隠しタブ「アイデム 元データ」(1 行目 = `取得日時`・日時、2 行目から CSV そのもの) に写す。アプリはこのタブがあればそれを読む (Render からは媒体に 403 で弾かれたため)。このとき上の 3 つは使わない (無くてよい)。
- 動くのは `LISTING_PATROL_SHEET_ID`・`GOOGLE_SA_KEY_B64` があるとき (`src/handlers/job_copy_live/jobgear_patrol.rs`)。「アイデム 元データ」が無く、上の 3 つもそろっていなければ何もしない。
- 「アイデム 元データ」の取得日時が今日なら、その CSV で点検する (取得日時が「アイデム 取得」の一番上の行と同じなら済み)。今日の分が届いていなければ、最後に届いた CSV で点検し、一番上に「専用PC から今日の CSV が届いていない」の行 (状態「取得できない」) を添える。この行は修正箇所のエスカレーションにも出る。
- 「アイデム 元データ」が無く、上の 3 つがそろっていれば、アプリが自分で取りに行く (以下。専用PC の Playwright を移したもの)。
- 毎朝 8:00 (日本時間) を過ぎ、「アイデム 取得」のタブの取得日時が今日でなければ、ログイン (共通の認証画面) → トップ → 求人情報一覧 → 媒体別求人CSVダウンロードの条件の画面 → CSVダウンロード (全件) の順に進む。送るのはログイン・CSVダウンロードの 2 つだけで、一覧の確定・非公開・削除・CSVアップロードには触れない。
- 読み取りと点検は `src/listing_jobgear.rs` (点検はブルルと同じ決まり。給与は CSV の給与種別・下限・上限の数値から読む)。結果を「アイデム 取得」に書き直し、「修正箇所 一覧・集計」を作り直す。
- ログインできない・403/429 はその日はやり直さず、タブに 1 行で出す。通信・画面の一時的な失敗はタブを書き換えず 30 分後にやり直す。手で回すときは `cargo run --bin jobgear_patrol_once`。

### 取引の担当コンサルを求人・アポへ写す周回 (既定 ON、ADR-039 追記、2026-12-11)

HR_HR が 1 分おきに HubSpot の取引を読み、`consultant` (コンサル担当) が変わった取引の求人 (0-420) の `tantou_consultant` とアポ (0-421) の `dandangkonsarutanto` を書く (`src/hubspot/consultant_poll.rs`。1 取引の処理は下の webhook と同じ)。共通の鍵 `HUBSPOT_ACCESS_TOKEN` があるときだけ動く (背景の優先度)。

| 変数 | 既定 | 用途 |
|------|------|------|
| `HUBSPOT_CONSULTANT_POLL` | 未設定 (ON) | `0` / `false` / `off` / `no` で周回を止める (再起動が要る)。それ以外の値・未設定は ON |
| `HUBSPOT_CONSULTANT_POLL_SECS` | `60` | 周回の間隔 (秒)。30 未満は 30、数でなければ 60 |

- 1 回の周回で、取引の Search 1 回 (変更が 100 件を超えれば 100 件ごとに 1 回、最大 20 回) と、見つかった取引の履歴の読み取り (50 件ごとに 1 回)。担当が変わった取引ごとに、取引・担当者・求人の Search・関連・batch read と、変わった件数分の書き込み。
- 位置は起動時刻 - 10 分から始まり、プロセス内にだけある。止まっていた間 (10 分より前) の取りこぼしは、別の PC の夜間の `sync_consultant.py` が直す。
- ログは担当の変わった取引があった周回だけ 1 行 (件数だけ)。失敗したときは位置を進めずに次の周回でやり直す。
- スコープは下の webhook と同じ (`crm.objects.deals.read`・`crm.objects.owners.read`・listings / appointments の read と write)。

### 取引の担当コンサルを求人・アポへ写す webhook (既定 OFF、ADR-039、2026-12-10)

HubSpot の webhook (取引のプロパティ `consultant` の変更) を `POST /api/hubspot/webhooks` で受け、関連する求人 (0-420) の `tantou_consultant` とアポ (0-421) の `dandangkonsarutanto` を書く (`src/hubspot/consultant_webhook.rs`)。HubSpot の読み書きは共通の鍵 `HUBSPOT_ACCESS_TOKEN` (背景の優先度で関所を通る)。

| 変数 | 既定 | 用途 |
|------|------|------|
| `HUBSPOT_WEBHOOK_CLIENT_SECRET` | 未設定 | webhook を登録した HubSpot のアプリの client secret。署名 v3 (`X-HubSpot-Signature-v3`) の検証に使う。値はログに出さない。未設定なら受け口は 404 (機能 OFF) |
| `HUBSPOT_WEBHOOK_PUBLIC_URL` | 未設定 | HubSpot に登録した宛先の URL そのもの (例 `https://hr-hw.onrender.com/api/hubspot/webhooks`)。署名の URI に使う (Render の proxy の内側では Host を信用しない)。`https://` で始まらない・未設定なら機能 OFF (404) |

- 署名の時刻 (`X-HubSpot-Request-Timestamp`) が 5 分より古い・署名が合わない要求は 401。受け付けたら処理を待たずに 200 を返す。
- `HUBSPOT_ACCESS_TOKEN` の private app に要るスコープ: `crm.objects.deals.read`・`crm.objects.owners.read`・`crm.objects.listings.read` / `crm.objects.listings.write`・`crm.objects.appointments.read` / `crm.objects.appointments.write`。
- 取りこぼし (失敗・再起動・曖昧なアポ) は別の PC の夜間の `sync_consultant.py` が直す。止めるときは `HUBSPOT_WEBHOOK_CLIENT_SECRET` を外して再起動する。

### コンサルKPIの鮮度の見張り

| 変数 | 既定値 | 用途・未設定時の挙動 |
|------|--------|---------------------|
| `CONSULTING_NIGHTLY_DISPATCH_TOKEN` | 空 | GitHub の **fine-grained personal access token**。対象リポジトリだけを選び、リポジトリ権限 **Actions: Read and write** を付ける。Render の環境変数に設定する。未設定・空白なら見張りは動かず、起動時に info を1行出す。値はログ・画面・応答に出さない |
| `CONSULTING_NIGHTLY_REPO` | `makimaki1006/hubspot-sales-automation` | 更新を頼む対象の `owner/repo`。未設定・空白なら既定値 |

`src/handlers/cs_dashboard/freshness_watchdog.rs` が起動時から10分おきに、既存の
`SheetStore` 経由で `CS_メタ` の「データ取得時刻(JST)」（画面の `data_as_of` と同じ）を確認する。
トークンは前後の空白・改行を落として使う。
データが今日00:00 JSTより前の間は、時刻によらず同じトークンで対象ワークフローの実行履歴を読み、
画面に出す状態（実行中・失敗・今日の成功・履歴を読めない）を更新する。
01:00以上22:00未満に限り、次のすべてを満たすとき `consulting_nightly.yml` に更新を頼む
（ref=`master`、mode=`nightly`、apply=`true`）。

- 履歴を読めた（通信・応答・ページ取得の失敗、多すぎて確認しきれない履歴では頼まない）
- 今日（JST）0時以降に始まり `conclusion=success` で終わった実行が無い。
  ワークフローが「前日分が入っている」で何もせず終えた回も success なので、
  HR_HR（CS_メタの取得時刻）とワークフロー（CS_日次状態の through）の基準のずれと、
  HR_HR のシートのキャッシュ（1時間）の遅れで毎朝重ねて頼むことを防ぐ
- `queued` / `in_progress` の実行が無い（予定実行も実行中なら待つ）
- 直近2時間に `workflow_dispatch` の実行も、このプロセスの依頼（成功・失敗とも）も無い
- 今日（JST）の依頼が、履歴の `workflow_dispatch` とこのプロセスで失敗した依頼を合わせて4回未満
  （403 などで通らなかった依頼は履歴に残らないので、プロセス内で数える。単一インスタンス前提）

日時不明なら推測して呼び出さない。新たな保存先は作らず、表示用の状態と今日の依頼の記録だけをプロセス内に残す。
GitHub の履歴確認と依頼は別リクエストなので、履歴への反映前に同時に依頼する競合までは排他しない。
既存の定期先読みがシートキャッシュを更新するので、呼び出し後の強制読込は行わない。

画面（Ver1 の `setFresh`、Ver2 の `Fresh`）は、見張りが動いていて（`meta.auto_refresh`）、
データが今日00:00 JSTより前（`source_age_days` が1以上）のときだけ、鮮度の帯の「ほかの時刻」の中に
`meta.auto_state` に応じた案内を1文出す（帯の1行目は変えない）。

| `auto_state` | 画面の文 |
|---|---|
| `unknown` | 自動の更新の状態を確かめられません |
| `running` | 自動でデータを更新しています |
| `done` | 更新は済んでいます。まもなく表示に反映されます |
| `failed` | 自動の更新に失敗しました。次の更新を待っています |
| `tomorrow`（22時以降） | 自動の更新は明日1時以降に頼みます |
| `after_one`（0〜1時） | 自動の更新は1時以降に頼みます |
| `requested` | 自動で更新を頼みました（今日の依頼の時刻） |
| `request_failed` | 自動の更新を頼めていません |
| `pending` | 自動の更新はこのあと頼みます |

上から順に当てはまるものを使う。見張りが動いていなければ `auto_state` は null で、自動の依頼のことは何も出さない。

### メモリの空きを OS に返す (2026-11-11)

| 変数 | 既定値 | 用途・未設定時の挙動 |
|------|--------|---------------------|
| `MEM_TRIM_AFTER_TASKS` | 未設定 (有効) | `0` で止まる。それ以外・未設定なら、RSS が 16MB 以上増えて終わった裏の処理のあとの 15 秒おきの周回で `malloc_trim(0)` を別スレッドで呼び、glibc が手元に持っている空きを OS に返す。Linux の glibc のときだけ動く |
| `GLIBC_TUNABLES` | `glibc.malloc.tcache_count=0` (Dockerfile の ENV) | glibc の割り当ての設定。スレッドごとのキャッシュを使わず、解放した空きが OS に返りやすくなる (2026-11-20〜)。Render の環境変数に置けばそちらが優先される。空にすると glibc の既定に戻る |

`src/mem_watch.rs`。本番の 3 日分のログ (11/08〜11/11) では、使用中は 200〜300MB で横ばいなのに、
空き (解放済みだが OS に返していない分) が 550〜650MB まで残り、RSS の 6〜7 割を占めていた。
毎分の `mem` の行の `trims=` / `trimmed_mb=` / `trim_ms=` で、返した回数・量・時間を見る。
手元の 10 人・10 分の試験 (Linux の debug ビルド、同じ乱数) で、負荷の終わりの RSS 208→174MB、
無負荷 3 分後 182→144MB。1 回 3 ミリ秒で、操作の応答時間は変わらなかった。

### 表に無かった変数 (2026-12-30 にコードと照らして足した)

コードを読んで書いた。分からない意味は「未確認」とした。鍵の値はリポジトリに書かない。

| 変数 | デフォルト | 用途 | 未設定時の動き | 参照 |
|------|----------|------|-------------|------|
| `CONSULTING_FIRST_MTG_GOALS_WRITE` | - | 夜の更新が、初回 MTG の目標の案を HubSpot に書くための設定 (`1`)。今のビルドはコードの定数でも止めてあり、`1` を入れても書かない | 書かない | `src/consulting_sync/mtg/first_goals.rs` |
| `CONSULTING_ZOOM_FETCH_LIMIT` | `2000` | 夜の更新が 1 回に Zoom へ取りに行く会議の数の上限 | 既定 | `src/consulting_sync/mtg/ledger.rs` |
| `CONSULTING_MAIL_LLM` | 使う | `0` で、保存済みの MiniMax の読みを使わない | 使う | `src/consulting_sync/mail/mod.rs` |
| `CONSULTING_MAIL_NO_KIND_SINCE` | `2026-10-01` | この日以降のメールに「種類なし」を出す。空にすると出さない | 既定 | `src/consulting_sync/mail/mod.rs` |
| `CONSULTING_SYNC_APP_URL` | - | 夜の更新を別に動かすときに、版を比べるアプリの URL | 動かさない (error のログ) | `src/consulting_sync/nightly.rs` |
| `CONSULTING_SYNC_EXTRAS_SHEET_ID` | - | 書かない突き合わせのときに、台帳のタブを読む別のシート | 同じシートから読む | `src/bin/consulting_sync.rs` |
| `CONSULTING_SYNC_PREVIOUS_DUMP` | - | 書かない突き合わせのときに、前の夜の表を読むファイル | シートから読む | `src/bin/consulting_sync.rs` |
| `CRM_EMAIL_REPLY_INTERVAL_SECS` | `600` | 返信を取り込む間隔 (秒)。60〜86400 | 既定 | `src/crm/email/replies.rs` |
| `JOB_COPY_DRAFT_WRITES_ENABLED` | OFF | `true` のときだけ、求人の下書きを HubSpot に保存する (全部の求人)。`1` では入らない | 保存しない | `src/handlers/job_copy_live/drafts.rs` |
| `JOB_COPY_DRAFT_WRITE_ALLOWLIST` | - | 上が OFF でも保存を許す求人の ID (数字、カンマ区切り) | 許す求人なし | `src/handlers/job_copy_live/drafts.rs` |
| `JOB_COPY_CAPTURE_PATH` | - | 求人文面の画面が読む、媒体の取得結果のファイル | 読まない | `src/handlers/job_copy_capture.rs` |
| `JOB_COPY_MOC_PATH` | - | 非公開の確認用データの手元のファイル。下の 2 つがあればそちらを使う | 読まない | `src/handlers/job_copy_live.rs` |
| `JOB_COPY_MOC_DRIVE_FILE_ID`・`JOB_COPY_MOC_DRIVE_SHA256` | - | 非公開の確認用データの Google ドライブの ID と、中身の SHA256。両方入れる | 読まない | `src/handlers/job_copy_live.rs` |
| `JOB_COPY_DRIVE_LISTINGS` | - | 画像を読んでよい求人の ID (カンマ区切り) | 許す求人なし | `src/handlers/job_copy_live.rs` |
| `LISTING_FIX_HINT_MODEL` | `MiniMax-M3` | 求人の直し方の案のモデル | 既定 | `src/handlers/job_copy_live/listing_fix_hints.rs` |
| `REPORT_SLIDES_REDIRECT_URL` | 本番の `/api/job-copy/report/slides/callback` | 報告書を Google スライドに出すときの、Google の許可の戻り先 | 既定 | `src/handlers/job_copy_live/report_slides.rs` |
| `RIKUROZI_MODEL` | `MiniMax-M3` | リクロジ向けの案のモデル | 既定 | `src/handlers/job_copy_live/rikurozi.rs` |
| `RIKUROZI_OVERLAP_THRESHOLD`・`RIKUROZI_MIN_SENTENCE_CHARS` | `0.2`・`8` | リクロジ向けの案が、掲載中の求人と重なる割合の上限と、比べる文の短さの下限 | 既定。読めない値なら 503 | `src/handlers/job_copy_live/rikurozi.rs` |
| `GEMINI_API_KEY` | - | Gemini の鍵 | Gemini を使う機能は使えない | `src/gemini.rs` |
| `GEMINI_MODEL` | `gemini-flash-lite-latest` | Gemini のモデル | 既定 | `src/gemini.rs` |
| `JOBGEN_AUTO_MODEL` | `MiniMax-M3` | 求人の自動作成と「MTG から求人の修正案」のモデル | 既定 | `src/job_gen/auto.rs`・`src/handlers/job_copy_live/fix_from_mtg.rs` |
| `JOBGEN_AUTO_GEMINI_POLISH` | 使う | `0` で、求人の仕上げの Gemini を止める | `GEMINI_API_KEY` があれば使う | `src/job_gen/finish.rs` |
| `KNOWLEDGE_DIR` | 埋め込みの辞書 | NG ワードなどの辞書を読むフォルダ | 既定 | `src/job_gen/handlers.rs` |
| `CENTROIDS_PATH` | `data/media_engine/municipality_centroids.csv` | 市区町村の位置の表 | 既定 | `src/job_gen/commute.rs` |
| `API_AUTH_TOKEN` | - | 求人票生成などの API に、`x-api-token` の一致を求める | 求めない | `src/job_gen/handlers.rs` |
| `GOOGLE_ADS_DEVELOPER_TOKEN`・`GOOGLE_ADS_CLIENT_ID`・`GOOGLE_ADS_CLIENT_SECRET`・`GOOGLE_ADS_REFRESH_TOKEN`・`GOOGLE_ADS_LOGIN_CUSTOMER_ID` | - | Google 広告の API の鍵とアカウント (キーワードの検索数) | 空のまま。画面の見え方は未確認 | `src/media_engine/config.rs` |
| `GOOGLE_ADS_CUSTOMER_ID` | `GOOGLE_ADS_LOGIN_CUSTOMER_ID` | 照会に使うアカウント | 既定 | `src/media_engine/config.rs` |
| `GOOGLE_ADS_API_VERSION` | `v23` | Google 広告の API の版 | 既定 | `src/media_engine/config.rs` |
| `SERPAPI_API_KEY` | - | SerpApi の鍵 | 空のまま。画面の見え方は未確認 | `src/media_engine/config.rs` |
| `SERPAPI_MONTHLY_CAP` | `240` | SerpApi を 1 か月に呼ぶ上限 | 既定 | `src/media_engine/store.rs` |
| `SERPAPI_CACHE_DIR` | `../data/serpapi_cache` | SerpApi の結果を置くフォルダ。あるときだけ使う | 既定 | `src/media_engine/store.rs` |
| `SCOUT_TURSO_URL`・`SCOUT_TURSO_TOKEN` | - | スカウト用の DB | つながらない | `src/config.rs` |
| `SCOUT_ADMIN_TOKEN` | - | スカウトの管理の口の鍵 (`x-admin-token`) | 口は 403 | `src/scout/mod.rs` |
| `SCOUT_CREDENTIALS_KEY` | - | スカウトの認証情報を暗号化する鍵 (32 バイトを base64) | 認証情報の保存と読み出しが 503 | `src/scout/mod.rs` |
| `INDEED_DB_PATH` | `data/indeed_insights.db` | Indeed の採用市場のデータ | 既定 | `src/config.rs` |
| `INDEED_PUBLIC` | OFF | `on`・`1`・`true` で、顧客向けのレポートの口を開く | 閉じる | `src/indeed/mod.rs` |
| `INDEED_CONTACT` | - | レポートに出す問い合わせ先 (URL か `mailto:`) | 出さない | `src/handlers/indeed/report.rs` |
| `SALES_KPI_HUBSPOT_DIRECT` | OFF | `1`・`true` で、営業KPI が HubSpot を直接読む | シートを読む | `src/handlers/sales_kpi/hubspot_direct.rs` |
| `PDF_CHROMIUM_PATH`・`PDF_NODE_PATH`・`PDF_PLAYWRIGHT_MODULE` | 画像の中の場所・`node`・`node_modules/playwright-core` | PDF を作るブラウザ・Node・部品の場所 | 既定 | `src/handlers/competitor_pdf.rs` |

試験・手元の確かめだけで使うもの: `GOOGLE_OIDC_DISCOVERY_URL_DEBUG` (debug ビルドだけ)・`REPORT_FIXED_TIMESTAMP`・`SALES_KPI_FIXTURE_DIR`・`SALES_KPI_FIXTURE_TODAY`・`UPDATE_MAIL_HISTORY_FIXTURE`。

### 架電の点 (既定 OFF、2026-12-30、`src/crm/call_rank.rs`)

架電一覧の「つながりやすさ順」に使う点 (業種 × 曜日 × 時間帯の接触率) を、起動時と毎朝に作り直す。点の表 (業種 × 曜日 × 時間帯の件数だけ) は、作り直すたびに監査 DB の 1 行 (`flow_settings` の `call_rank_table`) に残し、再起動したら戻す (7 日まで。仮)。戻せたときの読み直しは 3:20〜6:00 まで待つ。点を作った日は一覧に出る。HubSpot は読むだけ。変更後は再起動。範囲の外・読めない値は既定を使う。

| 変数 | デフォルト | 用途 |
|------|----------|------|
| `CALL_RANK_ENABLED` | 未設定 (OFF) | `1` のときだけ点を作る。それ以外は点を作らず、点順を選ぶと 503 `score_not_ready` (HubSpot を読む前に断る) |
| `CALL_RANK_LOOKBACK_DAYS` | `90` | さかのぼる日数。1〜366 |
| `CALL_RANK_MIN_COUNT` | `20` | 枠の件数がこれ未満なら、広い枠の率に寄せる。1 以上 |
| `CALL_RANK_PRIOR_WEIGHT` | `20` | 寄せる強さ (件数換算)。0 以上 |
| `CALL_RANK_SLOT_HOURS` | `1` | 時間帯の枠の長さ (時間)。1〜12 |
| `CALL_RANK_INDUSTRY_PROPERTY` | `gyoukai` | 業種を読む取引の項目 (英数字と `_` だけ) |
| `CALL_RANK_WINDOW` | `200` | 点順に並べるときに読む件数。1〜200 |
| `CALL_RANK_REBUILD_HOUR_JST` | `7` | 作り直す時刻 (日本時間の時)。0〜23 |
| `CALL_RANK_SETTLE_DAYS` | `2` | 判定が済んでいないとみなして外す日数。0〜30 |

### 朝の知らせの宛先 (ADR-050 の追記、`src/handlers/job_copy_live/notice_dm.rs`)

| 変数 | デフォルト | 用途 | 未設定時影響 |
|------|----------|------|-------------|
| `NOTICE_DM_RECIPIENTS` | - | オーナーに加えて送る人。`メール:役割` をカンマで並べる (例 `a@example.com:cs,b@example.com:manager`)。`cs` は自分が担当の案件だけ、`manager` は自分と、自分がユニット長のユニットの人の案件だけ (ほかのユニットの分は件数も出さない。確かめたユニットの所属を使うので `FLOW_ENABLED=1` が要る。所属を読めない日は自分の案件だけ)。宛先 1 人につき 1 通。`CONSULTING_TESTER_EMAILS` に無い人・HubSpot の担当が 1 つに決まらない人には送らず、オーナーの知らせに 1 行出す。**1 つでも書き方が違えば、宛先を 0 人にしてオーナーだけに送る**。変更後は再起動 | オーナー 1 人だけ |
| `NOTICE_DM_DRY_RUN_RECIPIENTS` | - | `1` で試し。宛先には送らず、だれに何件届くかだけをオーナーの知らせに入れる (取引名は出さない)。**空・`0` のときだけ本当に送る**。`true`・`on` などほかの値は、宛先を 0 人にしてオーナーに知らせる | 宛先に送る |
| `NOTICE_DM_FLOW_SECTION` | 出す | `0` で、朝の知らせの「やること」の欄だけ止める。欄が出るのは `FLOW_ENABLED=1` のときだけ | 出す |
| `NOTICE_DM_FLOW_MAX_ROWS` | `30` | 1 通に並べる行数。残りは件数だけ。0・数でない値は既定 | 既定 |

### リクロジの毎朝の数を夜の機械で動かす設定 (2026-12-30)

`RIKUROZI_OPS_DB_PATH`・`RIKUROZI_OPS_SHEET_COPY`・`RIKUROZI_OPS_SHEET_REAL`・`RIKUROZI_OPS_SHEET_ID_MIN_LEN`・`RIKUROZI_OPS_ALLOW_REAL_SHEET` の 5 つ。道具 (`src/bin/rikurozi_ops.rs`) が読む。`RIKUROZI_OPS_DB_PATH` だけは、アプリの目標の案と 1on1 の材料も読む (読むだけ。本番では入れず、`FLOW_NUMBERS_TOKEN` の口で受け取った集計を使う。どちらも無ければ「材料が無い」と出し、数を推測しない)。意味と手順は [`rikurozi_ops/night-machine.md`](rikurozi_ops/night-machine.md) 2 章。

`RIKUROZI_NIGHT_*` は、毎朝の数を動かす Render の cron (アプリとは別のサービス) だけが読む。一覧は [`rikurozi_ops/night-cron.md`](rikurozi_ops/night-cron.md) 2 章。

## 流れの見張り役 (ADR-051)

どれも既定では、HubSpot への書き込み・会議の作成・投稿・AI の呼び出しをしない。変更後は再起動。

### 土台

| 変数 | デフォルト | 用途 | 未設定時影響 | 参照 |
|------|----------|------|-------------|------|
| `FLOW_ENABLED` | - | `1` で、流れの見張り役が HubSpot を読み (読むだけ)、つなぎ目の「やること」を作る。周回の間隔は決まりの表の `cadence_minutes` (既定 15 分)。監査 DB があれば決まりの表と「済み」の印を読み書きする | **HubSpot を 1 回も読まない**。`GET /api/flow/tasks` は `enabled: false`。下のスイッチも、「やること」が無いので使う所が無い | `src/flow/worker.rs` |
| `FLOW_FALLBACK_EMAIL` | - | 担当が決まらない行の行き先のメール。決まりの表の `fallback_email` より先に使う | 決まりの表の値 (空なら行き先なしで「担当がいない」と出す) | `src/flow/worker.rs` |

### 書く・送る・AI のスイッチ (`src/flow/drafts/switch.rs`)

値は `off` / `button` / `auto`。`button` は人が押したときだけ、`auto` は周回も動かす。**未設定・空・知らない値・その変数で開けられない値は `off`** (`1`・`on`・`true` も `off`)。`off` でも、書く値・送る文は画面で見られる。

| 変数 | 開けられる値 | on にすると | on に要るもの | 参照 |
|------|------------|-----------|-------------|------|
| `FLOW_WRITE_YOMI` | `button` | 商談メモから出した案 (ヨミのステージ・次回アクション日) を取引に書くボタン | `FLOW_WRITE_ALLOWED_EMAILS` と、`CRM_WRITES_ENABLED` | `src/flow/drafts/meeting_followup.rs` |
| `FLOW_WRITE_STAGES` | `button` | 「商談実施処理」「商談未実施処理」へ移すボタンと、次回架電日を書くボタン。未実施は記録から決めず、人が分かったときだけ押す | `FLOW_WRITE_ALLOWED_EMAILS` と、`CRM_WRITES_ENABLED` | `src/flow/drafts/bpo_outcome.rs` |
| `FLOW_WRITE_REPORT_DRAFT` | `button` | 定期 MTG の報告書の下書きを取引に保存するボタン | `FLOW_WRITE_ALLOWED_EMAILS` と、`CRM_WRITES_ENABLED` | `src/flow/drafts/regular_report.rs` |
| `FLOW_ZOOM_CREATE` | `button` | アポの引き継ぎで Zoom の会議を作るボタン | `FLOW_WRITE_ALLOWED_EMAILS` と、`ZOOM_ACCOUNT_ID`・`ZOOM_CLIENT_ID`・`ZOOM_CLIENT_SECRET` と、Zoom のアプリに会議を作る・予定を読む権限。足りているかは、管理者の「土台の止まりの見張り」の「Zoom 会議を作る権限」の行に出る (権限の名前だけを見る。会議は作らない) | `src/flow/drafts/apo_handover.rs` |
| `FLOW_ZOOM_CREATE_FIRST_MTG` | `button` | 初回 MTG の Zoom の会議を作るボタン | `FLOW_ZOOM_CREATE` と同じ | `src/flow/drafts/first_meeting.rs` |
| `FLOW_MAEKAKU_SLACK` | `button`・`auto` | 前日確認のまとめの投稿 | `FLOW_ENABLED=1`・監査 DB・Bot のトークン・投稿先のチャンネル (Bot を入れておく)。`auto` で、営業日の朝に今日と翌営業日の商談を、夕方に翌営業日の商談を 1 通ずつ送る (時刻は設定 `maekaku.slack_time` 既定 08:00 と `maekaku.evening_time` 既定 16:00。夕方は空にすると送らない)。「送れた」と言えない日 (出ていない・届いたか分からない・始められない) は、理由を付けて管理者の「土台の止まりの見張り」とオーナーの朝の知らせに出る | `src/flow/drafts/premeeting.rs` |
| `FLOW_MAEKAKU_AI` | `auto` (`button` では呼ばない) | 前日確認の判定に MiniMax を使う。通話の文字起こしが HubSpot に残っていなければ Zoom から取る (HubSpot には書かない)。呼ぶのは、人が下書きを開いたときと、`FLOW_MAEKAKU_SLACK=auto` のまとめを作るとき。1 通話につき 1〜2 回 | `MINIMAX_API_KEY`・`ZOOM_ACCOUNT_ID`・`ZOOM_CLIENT_ID`・`ZOOM_CLIENT_SECRET` (Zoom が無いと、多くの取引が「要確認」になる) | `src/flow/drafts/premeeting.rs` |
| `FLOW_MEETING_PREP_AI` | `button`・`auto` | 商談の下調べの 1 枚に MiniMax を使い、会社のサイトも読む | `MINIMAX_API_KEY` | `src/flow/drafts/meeting_prep.rs` |
| `FLOW_MEETING_PREP_AHEAD` | `auto` (`button` では動かない) | アポが取れて商談の日が入った取引の下調べを、周回のあとに裏で作って監査 DB (`flow_meeting_preps`) に残す。同じ商談では作り直さず、商談の日か主の会社が変わったときだけ作り直す。8〜22 時・1 日 120 件・同時 2 件・作り始めの間 30 秒まで (仮)。電話の文字起こしはアポから 6 時間まで待つ。MiniMax の枠が止める線 (週 40%・5 時間 30%) に当たっていれば作らない。失敗が 3 回続いたらその日は止める | `FLOW_ENABLED=1`・`FLOW_MEETING_PREP_AI` (止まっていれば動かない)・`MINIMAX_API_KEY`・監査 DB | `src/flow/drafts/meeting_prep/prewarm.rs` |
| `FLOW_ONE_ON_ONE_AI` | `auto` (`button` では呼ばない) | 1on1 の材料で、名前を開いた人の分だけ MiniMax のまとめを作る (同じ人は 1 日 1 回、同時に 2 人まで) | `MINIMAX_API_KEY` | `src/flow/drafts/one_on_one.rs` |
| `FLOW_TRANSFER_PREPARE` | `auto` (`button` では動かない) | 掲載前の確認を OK にした (記録を入れた) 求人について、4 媒体 (アイデム・AirWork・ジモティー・リクロジ) の転載案をその場で作り置く。すでに案がある媒体は作り直さない (人の直しを消さない)。確認した原稿 (保存してある求人の案) がまだ求人票の本文に入っていなければ、古い本文から作らないよう何も作らない。自動で作っただけの案は「最後に保存」が「自動で用意（掲載前の確認の後）」になり、人が保存・確認するか入れた記録を残すまで、確認の数に入れない。作るのは案だけで、確認・媒体への入力・公開は人。HubSpot は読むだけ (求人 1 件につき 1 回と、媒体ごとに 1〜6 回) | 監査 DB・転載案の画面を使える設定 (テスター) | `src/flow/drafts/listing_status.rs` |
| `FLOW_WRITE_OWNER` | なし (何を書いても `off`) | 取引の担当は書かない。案を見せるだけで、人が HubSpot で直す | - | `src/flow/drafts/apo_handover.rs` |
| `FLOW_WRITE_TARGETS` | なし (何を書いても `off`) | 目標の表には書かない。案をファイルで渡すだけ | - | `src/flow/drafts/targets.rs` |

### 練習の枠 (`src/flow/practice/`)

名前に【練習】の入った取引だけで、自動の実行を見せるための囲い。画面は `/app/admin?view=flow-practice` (オーナーだけ。メニューには出ない)。**4 つがそろわなければ何も動かず、`FLOW_PRACTICE` が無ければ、ほかの動きは今までと変わらない。** ただし、名前に【練習】の付いた取引・応募への CRM の保存とメールは、`FLOW_PRACTICE` が無くても断る。

| 変数 | デフォルト | 用途 | 未設定時影響 | 参照 |
|------|----------|------|-------------|------|
| `FLOW_PRACTICE` | - | `1` で練習の枠を使う (ほかの値は切)。入っている間、練習の一覧の取引と、それに結び付いた応募への CRM の保存・下書きの書き込み・反映待ちの再送は、HubSpot へ送らず枠の記録に回る。CRM のメールは下の 2 つのアドレスを確かめてから送る。練習の一覧の取引は、HR_HR の中の数 (アポ数・成績・KPI・朝の知らせ) からも外れる。**切るのは、HubSpot の練習の取引を消した後** (先に切ると数に入る) | 何も動かない。ほかの処理は一覧も読まない | `src/flow/practice/config.rs` |
| `FLOW_PRACTICE_ADDRESSES` | - | 届いてよいアドレス (カンマ区切り、完全一致。大文字小文字も見る)。宛先・CC・BCC・カレンダーのゲストの全部をこれで確かめる。`+` の付いた別名だけ | 空か、1 つでも書き方が違う・`+` が無ければ、全部止まる | 同上 |
| `FLOW_PRACTICE_HOSTS` | - | 会議の持ち主・カレンダーの持ち主・メールの送り主になってよいアドレス (カンマ区切り、完全一致)。ここに入れても、宛先にはできない。**会議は FS 本人の Zoom で作るので、FS 役の HubSpot の担当者のメールを入れる** | 空か 1 つでも書き方が違えば、全部止まる | 同上 |
| `FLOW_PRACTICE_OWNERS` | - | 替えてよい担当 (HubSpot の担当者の番号、カンマ区切り) | 空か 1 つでも数字でなければ、全部止まる | 同上 |
| `FLOW_PRACTICE_MAIL` | - | `auto` で、練習の取引に決まった文 (前日の知らせ・応募の受付) を、練習の日付で自動で送る。上の 4 つと、下の 2 つも要る。変更後は再起動 | 自動では送らない (何も読まない) | `src/flow/practice/auto.rs` |
| `FLOW_MAIL_COMPANY`・`FLOW_MAIL_DIVISION` | - | 文の名乗りに入れる当社の名前と事業部。値はリポジトリに書かない | どちらかが空なら送らない (起動時にログを出す) | `src/flow/practice/letters.rs` |
| `FLOW_MAIL_FIRST_MTG_SURVEY_URL` | - | 初回 MTG の案内に書く事前アンケートの URL (`https://` で始まるもの)。変更後は再起動 | アンケートの行ごと書かない | 同上 |
| `FLOW_PRACTICE_HRHACKER_STORE` | - | HRハッカーの練習の店舗の番号 (CSV の「店舗id」。英数字と `-` `_`、完全一致)。練習の取引の求人で掲載前の確認に OK を入れると、原稿から CSV を 1 行作る。行が 1 つ・求人id が空・店舗がこの番号・公開が「非公開」(公開開始日時も空) のどれかが外れれば、作らず渡さない。職種id・制作メモ・公開終了日時は空、応募時の通知先は空か `FLOW_PRACTICE_ADDRESSES` のアドレスだけ。練習でない取引にも付いた求人・OK の記録の無い求人は作らない。HRハッカーには入れない | CSV を作らない (OK を入れても何も読まない) | `src/flow/practice/hrhacker.rs` |

メールを送る動作は、CRM のメールと同じ設定 (`CRM_EMAIL_ENABLED=1` ほか) を使う。送る人が CRM の画面で Gmail の許可を押し、Gmail に署名を作ってあること。どちらかが無ければ送らない。

アポの引き渡しで会議を作るには、`ZOOM_ACCOUNT_ID` / `ZOOM_CLIENT_ID` / `ZOOM_CLIENT_SECRET` の鍵に `meeting:write:meeting:admin` と `meeting:read:list_meetings:admin` が要る (`FLOW_ZOOM_CREATE` は使わない)。 FS のカレンダーに予定を入れるには、応募のカレンダーと同じ許可の設定 (`CRM_EMAIL_TOKEN_KEY`・Google のクライアント・`APPLICANT_CALENDAR_REDIRECT_URL`) が要り、オーナーが練習の画面で「許可する」を 1 回押す (`APPLICANT_CALENDAR_ENABLED` は要らない)。案内のメールには、下のメールの設定と `FLOW_MAIL_COMPANY`・`FLOW_MAIL_DIVISION` が要る。

過去の録画を借りる欄も同じ画面にある。新しい変数は無く、今ある `ZOOM_ACCOUNT_ID` / `ZOOM_CLIENT_ID` / `ZOOM_CLIENT_SECRET` (文字起こしを読む) と `MINIMAX_API_KEY` (商談メモと議事を作る) を使う。録画の番号と元の取引の番号は画面で入れ、リポジトリには書かない。

画面を開ける・練習の取引を動かせるのは、管理者のうち `NOTICE_DM_OWNER_EMAIL` の人だけ。`FLOW_PRACTICE` が入っていれば、同じ画面に、枠の中のステージから作った練習の取引だけの「やること」も出る (ほかの人の一覧には出ない)。その間、練習の取引は本物の「やること」と件数から外れる。同じ画面で、練習の取引だけの日付を先へ進められる (HubSpot の契約日は変えない)。

### 補助の値

| 変数 | デフォルト | 用途 | 未設定時影響 | 参照 |
|------|----------|------|-------------|------|
| `FLOW_WRITE_ALLOWED_EMAILS` | - | 「やること」で HubSpot に書くボタン (`FLOW_WRITE_REPORT_DRAFT`・`FLOW_WRITE_YOMI`・`FLOW_WRITE_STAGES`) と会議を作るボタン (`FLOW_ZOOM_CREATE`・`FLOW_ZOOM_CREATE_FIRST_MTG`)、週 1 の見直しの保存 (`WEEKLY_REVIEW_WRITES_ENABLED`) を使える人のメール (カンマ区切り、完全一致、大文字小文字は区別しない)。今ある権限 (担当・管理者) に**加えて**絞り、管理者も一覧に無ければ使えない。一覧に無い人には、スイッチが切のときと同じに見える。CRM の画面・案件管理の保存と、前日確認のまとめの投稿には効かない。値はリポジトリに書かない。変更後は再起動 | **誰も押せない**。1 つでも書き方が誤っていれば一覧ごと使わず、誰も押せない (誤りの件数だけログに出す) | `src/auth/flow_writers.rs` |
| `FLOW_MAEKAKU_SLACK_CHANNEL` | - | 前日確認のまとめの投稿先のチャンネル ID。設定 `maekaku.slack_channel` があればそちらを使う | 投稿先なし (画面に注意を出す) | `src/flow/drafts/premeeting.rs` |
| `FLOW_MAEKAKU_SLACK_TOKEN` | `TALK_REVIEW_SLACK_BOT_TOKEN` | 前日確認のまとめを投稿する Bot のトークン | 既定。どちらも無ければ送らない | `src/flow/drafts/premeeting_morning.rs` |
| `CLOUDSIGN_CLIENT_ID` | - | 返った申込書を CloudSign から読む鍵 (読むだけ) | CloudSign からは読まない。`/app/flow` の行で申込書の PDF を選べば、同じ照合ができる | `src/flow/order/cloudsign.rs` |
| `CLOUDSIGN_ENV` | `production` | `production` か `sandbox`。ほかの値ではつながらない | 既定 | `src/flow/order/cloudsign.rs` |
| `FLOW_PAYMENTS_SHEET_ID` | - | 入金の記録のシートの ID (読むだけ) | シートからは照らさない。`/app/flow` の「入金を確かめる」で口座の明細の CSV を選べば照らせる (催促の案は作らない) | `src/flow/order/source.rs` |
| `FLOW_MAEKAKU_MODEL` | `CALL_REVIEW_MODEL`、無ければトークの振り返りの既定 | 前日確認の判定のモデル。接続先は `MINIMAX_BASE_URL` | 既定 | `src/flow/drafts/premeeting.rs` |
| `FLOW_FS_EXCLUDE` | - | 新規営業の候補 (アポの引き継ぎ・再契約の先) に入れない、人でないアカウント。HubSpot の担当者 ID かメールをカンマ区切りで書く。値はリポジトリに書かない | 誰も外さない | `src/flow/drafts/apo_handover.rs` |
| `FLOW_LIST_INTAKE_MAX_BYTES` | `31457280` (30 MB) | 受け取るリストのファイルの上限 (バイト)。0・数でない値は既定。口の全体の上限は 32 MB | 既定 | `src/flow/list_intake.rs` |
| `FLOW_LIST_INTAKE_MAX_ROWS` | `50000` | 受け取るリストの行数の上限。0・数でない値は既定 | 既定 | `src/flow/list_intake.rs` |
| `FLOW_LIST_INTAKE_ASSIGN` | - | 配る案の設定の JSON。`fs_assignees`・`bpo_assignees` (担当のメールの配列。メールの形でない担当の行は、HubSpot で担当が空になるので、取り込み用の CSV に入れない)・`bpo_share_percent` (0〜100。省略すると担当全員の件数を均等にする)・`rules` (配る基準の配列。`industries`・`regions`・`employees_min`・`employees_max`・`team` (`fs` / `bpo`)・`assignees`。上から見て最初に当たったものを使い、条件の無い基準は誤りとして扱う)。人の名前が入るので、値はリポジトリに書かない | 担当なしで件数だけ (取り込み用の CSV は出ない)。読めない JSON なら 500 で断る | `src/flow/list_intake.rs` |
| `FLOW_PHONE_CANDIDATES` | `button` | 「リストの受け取り」の画面で、電話番号が無い会社の番号の候補を探すボタンを使えるようにする。HubSpot の中を見て、無い会社は登録されている会社のサイトを読む。HubSpot には書かない | 探すボタンを出さない | `src/flow/phone_candidates.rs` |

文面・件数・しきい値は環境変数ではなく、管理者が画面で変える設定 (監査 Turso の `flow_settings`) に置く。一覧は `GET /api/flow/draft-settings`。

### 決まった時刻の反映 (`src/scheduled_deploy.rs`)

| 変数 | デフォルト | 用途 | 未設定時影響 |
|------|----------|------|-------------|
| `SCHEDULED_DEPLOY_HOOK_URL` | - | Render の deploy hook の URL (秘密)。入れると 12:30 と 19:00 に、CI の通った新しい版があれば 1 回呼ぶ。監査 DB (`AUDIT_TURSO_URL`) が要る (動いた版を残し、戻した版を出し直さないため)。入れるときは Render の Auto-Deploy を Off にする。手順は `docs/scheduled_deploy.md` | 何もしない |

### 土台の止まりの見張り (`src/flow/watch.rs`・`heartbeat.rs`)

止まっている背景の処理・毎朝の回・GAS・GitHub Actions を、朝の知らせ (オーナー) に出す。読むだけ。

| 変数 | デフォルト | 用途 | 未設定時影響 |
|------|----------|------|-------------|
| `FLOW_GITHUB_READ_TOKEN` | - | GitHub を読むだけのトークン (Actions と Contents の読み取り)。朝の知らせの前と、管理者が画面を開いたときに、ワークフローの定期の設定・最後の実行・その月の実行時間と、本番に出ている版を読む | GitHub は「設定が無くて見張れていない」 |
| `FLOW_WATCH_GITHUB_REPOS` | - | 見張るリポジトリ (`持ち主/名前` をカンマ区切り) | トークンがあっても見張らない |
| `FLOW_WATCH_EXPECTED_OFF` | - | 止めてあると分かっているもの。`名前=2026-12-20 理由` をカンマ区切り。名前はワークフローの `ファイル名` か `持ち主/名前:ファイル名`、心拍の名前、`mac`。知らせに出さず、画面では別の表に出す | schedule をコメントにしたもの・GitHub の画面で止めたもの以外は全部見張る |
| `FLOW_WATCH_GITHUB_GRACE_HOURS` | `12` | 動くはずの時刻からこの時間が過ぎても動いていなければ止まっている | 既定 |
| `FLOW_WATCH_GITHUB_DISPATCHED` | - | 定期でなく別の所から起動されるワークフロー。`ファイル名:時間` か `ファイル名:時間:平日` をカンマ区切り | 定期のものだけを見張る |
| `FLOW_WATCH_DEPLOY_HOURS` | `24` | main に次の版が入ってからこの時間が過ぎても本番が古い版のままなら知らせる (直らなければ 7 日ごと) | 既定 |
| `FLOW_WATCH_ACTIONS_MINUTES_ALERT` | `1400` | その月の実行時間 (分) がこれを超えたら知らせる | 既定 |
| `FLOW_WATCH_GITHUB_MAX_CALLS` | `150` | 1 回の読み取りで GitHub を呼ぶ回数の上限 | 既定 |
| `FLOW_WATCH_GITHUB_API` | GitHub の公開の API | 接続先。試験の差し替え用で、本番では入れない | 既定 |
| `FLOW_WATCH_MAC_SHEET_ID`・`FLOW_WATCH_MAC_RANGE` | - | 毎朝の回の貼り付け先のシートと、最後に貼った時刻のセル (`タブ名!B1`)。結果はオーナーにだけ出す | 毎朝の回は見張らない |
| `FLOW_WATCH_MAC_MAX_HOURS` | `26` | 最後に貼った時刻がこれ (時間) より古ければ止まっている | 既定 |
| `FLOW_NUMBERS_TOKEN` | - | 毎朝の数の集計を受け取る口 `POST /api/flow/numbers` の鍵。送る側 (Mac の `send_numbers.py`) の `FLOW_NUMBERS_TOKEN` と同じ値。保存は監査 DB の 1 行 (約 0.2MB、毎朝 1 回) | 口は 404。目標の案は「材料が無い」、1on1 は数の変化だけ出ない |
| `FLOW_HEARTBEAT_TOKEN` | - | 心拍の口 `POST /api/flow/heartbeat` の鍵 | 口は 404 |
| `FLOW_WATCH_HEARTBEAT_NAMES` | - | 受け付ける心拍の名前 (カンマ区切り)。`名前:時間` か `名前:時間:平日` でその時間を超えたら止まっている (既定 26 時間、1〜744) | 心拍を全部断る |

### on にする順 (案)

段 1 → 2 → 3 の順。1 行ずつ入れて再起動し、「確かめること」を見てから次へ進む。段 4 (AI) は、MiniMax の再開が決まった (2027-01-01) ので入れてよい。前日確認の `FLOW_MAEKAKU_AI` は 2-4 と一緒に入れる。

**共通の戻し方**: 値を外して再起動する。監査 DB の表は残っても害は無い。HubSpot に書いた値・作った会議・送った知らせは、設定を外しても戻らない。

#### 段 1: 読むだけ

HubSpot・シート・CloudSign・GitHub を読むだけ。この段で新しく送る先は無い。ただし朝の知らせ (2-1) がもう動いていれば、オーナーの知らせに「やること」と見張りの結果が増える。

| 順 | 入れる設定 | 入れる前に確かめること | 入れた後に確かめること | 戻し方 |
|---|-----------|--------------------|--------------------|-------|
| 1-1 | `FLOW_ENABLED=1`・`FLOW_FALLBACK_EMAIL` | 本番の `/health` の版が、入れたい main と同じ。監査 DB と CRM の HubSpot の鍵がある。段 2〜4 の設定が入っていない (AI の設定が残っていると、下書きを開いた時点で AI が動く)。見る人が `CONSULTING_TESTER_EMAILS` に入っている (管理者は要らない) | 数分待って `/app/flow` の「○時点」が出る。管理者の `GET /api/flow/rules` の `stored` が `false` (`true` なら、前に保存した表が使われていて新しい行や欄が効かない)。画面の注意に、項目が無い・ステージが無い、が出ていない。担当ごとの架電の件数は、初めは「まだ数えていません」と出て、数え終わった次の周回から出る | 共通。「やること」が消える |
| 1-2 | (設定なし。管理画面の担当の対応表) | 1-1 が動いている | 役割とユニットの所属を人が確かめて保存する。「担当が決まっていない」の行が減る。ユニット長を確かめると 1on1 の行が出る | 画面で確かめを外す |
| 1-3 | `CALL_RANK_ENABLED=1` | 接触の判定がたまっている | 19 時を過ぎて 約 40 分後 (夜に入れたとき) か次の朝、架電一覧の「つながりやすさ順」を選んで並ぶ。初めの 1 回だけ、できるまで点が無い | 共通。点順を選ぶと「使えない」と出る |
| 1-4 | `FLOW_LIST_INTAKE_ASSIGN` | 担当の一覧を決める。JSON の形を手元で確かめる | `/app/list-intake` に見本のファイルを入れ、配る案に担当が入る | 共通。担当なしの件数だけになる |
| 1-5 | `CLOUDSIGN_CLIENT_ID` | 申込書をいつも送っているメンバーの鍵を用意する (読めるのは、そのメンバーが関係者に入っている書類だけ) | 締結済みの数件で、読んだプラン・金額・開始日が書類と同じ。プランの書き方が違えば、設定「1 次チェックの照合」に対応を入れる | 共通。PDF を選ぶ形に戻る |
| 1-6 | `FLOW_PAYMENTS_SHEET_ID` | 入金のシートを、`GOOGLE_SA_KEY_B64` のサービスアカウントに閲覧で共有する | 期日を過ぎた請求の数件が、シートと同じ | 共通。CSV を選ぶ形に戻る |
| 1-7 | `FLOW_GITHUB_READ_TOKEN`・`FLOW_WATCH_*`・`FLOW_HEARTBEAT_TOKEN` | 読むだけのトークンを作る。止めてあるものを `FLOW_WATCH_EXPECTED_OFF` に書く。心拍は、送る側 (GAS) にも同じ鍵を入れる | `/app/flow` の見張りの表 (管理者だけ) に、止まっているものと止めてあるものが分かれて出る | 共通。「設定が無くて見張れていない」と出る |

#### 段 2: 知らせ

社員の Slack に届く。顧客・応募者に送る設定は無い。

| 順 | 入れる設定 | 入れる前に確かめること | 入れた後に確かめること | 戻し方 |
|---|-----------|--------------------|--------------------|-------|
| 2-1 | `NOTICE_DM_ENABLED=1`・`NOTICE_DM_OWNER_EMAIL` | もう入っていないかを見る (入っていれば、1-1 を入れた時点で「やること」の欄が増える)。Slack の Bot・宛先の表・`GOOGLE_SA_KEY_B64` (§1 の 15e〜15h) | 次の平日の朝、オーナーに 1 通だけ届く。件数が `/app/flow` と合う | 共通。欄だけ止めるなら `NOTICE_DM_FLOW_SECTION=0` |
| 2-2 | `NOTICE_DM_RECIPIENTS` と `NOTICE_DM_DRY_RUN_RECIPIENTS=1` を同時に | 全員が `CONSULTING_TESTER_EMAILS` に入っている。役割の書き方 (`cs` / `manager`) | オーナーの 1 通に、だれに何件届くかが出る。書き方の誤りの行が無い | 共通 |
| 2-3 | `NOTICE_DM_DRY_RUN_RECIPIENTS` を外す | 2-2 の件数と人が合っている | 次の平日の朝、本人に自分の分だけが届く | `NOTICE_DM_DRY_RUN_RECIPIENTS=1` に戻す。止めるなら `NOTICE_DM_RECIPIENTS` も外す |
| 2-4 | `FLOW_MAEKAKU_SLACK=auto`・`FLOW_MAEKAKU_SLACK_CHANNEL` | **先に、別の仕組みで動いている前日確認の知らせを止める** (止めないと 2 通届く)。Bot をチャンネルに入れる。画面でまとめの文を読む。`FLOW_MAEKAKU_AI=auto` も一緒に入れる (入れないと「前確済み」の判定は出ず、架電の記録がある取引は「要確認」になる) | 次の営業日の朝と夕方、チャンネルに 1 通ずつだけ届く。前の仕組みの投稿が無い | 共通。前の仕組みを動かし直す |

#### 段 3: 書き込みと会議の作成

「やること」のボタンは、どれも人が押したときだけ動く。

**だれが書けるか**: 管理者は全部の取引に書ける。管理者でない人は、HubSpot の「取引担当者」が本人の取引だけ。コンサル担当 (`consultant`) が本人の取引には、`CRM_CONSULTANT_WRITE_REPORT_DRAFT=1` のとき報告書の下書きだけ、`CRM_CONSULTANT_WRITE_WEEKLY_REVIEW=1` のとき週 1 の見直しの次の手だけを書ける (D274・D282)。どちらも入っていなければ、ほかの設定が何であっても、コンサル担当はどの保存の口からも書けず、「担当ではないため保存できません」で断られる。ほかの項目・ステージの移動・担当者や会社も一緒に書く保存は、スイッチを開けても断られる。管理者で試すと通ってしまうので、必ず管理者でない、使う本人で試す。

**だれがボタンを使えるか**: 3-2・3-4・3-5・3-6 のボタンは、上に加えて `FLOW_WRITE_ALLOWED_EMAILS` にいる人だけが使える。**先にこの一覧を入れてから、スイッチを開ける**。一覧が空か誤っていれば、スイッチを開けても誰にもボタンは出ない。CRM の画面・案件管理の保存は、この一覧では絞らない。

**`CRM_CONSULTANT_WRITE_REPORT_DRAFT` と `CRM_CONSULTANT_WRITE_WEEKLY_REVIEW` (3-2b・3-4 の後の設定) は、この一覧で絞られない。オーナーだけで使う間は入れない。**

**本番にはもう `CRM_WRITES_ENABLED=1` が入っている** (2027-01-01 時点)。そのため 3-1・3-3 は済んでいて、コンサル担当のスイッチ (3-2b・3-4) は、入れた時点で全部の取引の「コンサル担当が本人」の分で開く。試しの取引 1 件だけで開ける手は無い。

| 順 | 入れる設定 | 入れる前に確かめること | 入れた後に確かめること | 戻し方 |
|---|-----------|--------------------|--------------------|-------|
| 3-1 | `CRM_WRITE_DEAL_ALLOWLIST` に試しの取引 1 件 (`CRM_WRITES_ENABLED` が既に `1` なら要らない) | `CRM_WRITES_ENABLED` の今の値。`1` なら、3-2 を入れた時点で、上の「だれが書けるか」の取引の全部に書ける (応募の保存なども、もう開いている)。HubSpot の鍵に取引の書き込みの権限がある | 3-2 で使う | 共通 |
| 3-2 | `FLOW_WRITE_YOMI=button`・`FLOW_WRITE_STAGES=button`・`FLOW_WRITE_REPORT_DRAFT=button` を 1 つずつ | `FLOW_WRITE_ALLOWED_EMAILS` に使う人を入れてある。画面の「書くはずの値」を、HubSpot の今の値と数件見比べる。使う本人が、試しの取引の HubSpot の取引担当者かを見る | 管理者でない、使う本人が 1 回押す (管理者だけで始めるときは、その人が押す)。一覧に無い人の画面には、ボタンが出ない。HubSpot の変更履歴に 1 回だけ残り、HR_HR の操作の記録 (`crm_write`) に押した人が残る。断られたら、その人が使う取引の取引担当者を確かめ、次へ進まない | 共通。書いた値は、HubSpot の変更履歴を見て人が戻す |
| 3-2b | `CRM_CONSULTANT_WRITE_REPORT_DRAFT=1` | 3-2 の `FLOW_WRITE_REPORT_DRAFT` が合っている。入れると、どの取引でも、コンサル担当が本人なら報告書の下書きを保存できる (「やること」のボタンのほか、CRM の画面・案件管理の報告書の保存の口からも) | 管理者でない CS の人が、コンサル担当が本人の取引で報告書の下書きを 1 回保存し、HubSpot の変更履歴に 1 回だけ残る。次の手 (3-4) とほかの項目はまだ断られる | 共通。CS の人だけ書けなくなる |
| 3-3 | `CRM_WRITES_ENABLED=1` | 3-2 の試しが合っている。**一緒に開くもの**を使う人に伝えてある: CRM の画面の取引の保存、応募の保存 (担当で絞らず、CRM を使える人はだれでも一次対応の応募に保存できる。許可リストでは開かないので、ここで初めて開く)、案件管理の初回 MTG の目標と契約の欄の保存 (ステージの移動を含む) | 管理者でない人が、取引担当者が本人の取引には書け、ほかの人の取引では断られる。応募を 1 件保存できる | 共通。一緒に開いたものも全部止まる |
| 3-4 | `WEEKLY_REVIEW_WRITES_ENABLED=1`、1 週間見てから `CRM_CONSULTANT_WRITE_WEEKLY_REVIEW=1` | `FLOW_WRITE_ALLOWED_EMAILS` に使う人を入れてある。3-3 が入っている。3-2b を入れたなら 1 週間見て、問題が無い。後の設定を入れると、CRM の画面の保存の口からも、コンサル担当が本人の取引の次の手を書ける | 前の設定だけのとき: 取引担当者の人が 1 件保存し、HubSpot の次のアクションに入る (CS の人は断られる)。後の設定のあと: 管理者でない CS の人が、コンサル担当が本人の取引で 1 件保存できる | 共通。前の設定を外すと「まだ保存されません」と出る。後の設定だけ外すと CS の人だけ書けなくなる |
| 3-5 | `FLOW_ZOOM_CREATE=button` | `FLOW_WRITE_ALLOWED_EMAILS` に使う人を入れてある。Zoom のアプリに、会議を作る・予定を読む権限を足す | 試しに 1 件作り、日時・ホストが合い、もう一度押しても 2 つできない | 共通。作った会議は Zoom で消す |
| 3-6 | `FLOW_ZOOM_CREATE_FIRST_MTG=button` | `FLOW_WRITE_ALLOWED_EMAILS` に使う人を入れてある。3-5 が合っている | 同じ | 同じ |

#### 段 4: AI

| 順 | 入れる設定 | 入れる前に確かめること | 入れた後に確かめること | 戻し方 |
|---|-----------|--------------------|--------------------|-------|
| 4-1 | `FLOW_MEETING_PREP_AI=button`・`FLOW_ONE_ON_ONE_AI=auto` を 1 つずつ | `MINIMAX_API_KEY` と枠の残り | 数件を元の文字起こしと読み比べ、引用が合う | 共通。材料だけを出す |
| 4-2 | `FLOW_MEETING_PREP_AHEAD=auto` | 4-1 の下調べが合っている。枠の残り (1 日 120 件まで。止める線に当たれば作らない) | アポが取れて半日ほどたった後に、商談の前日の確認の行を開くと、質問の案がすぐ出て「開く前に作っておいたもの」と書いてある | 共通。開いたときに作る形に戻る (残してある分は出る) |

`FLOW_WRITE_OWNER`・`FLOW_WRITE_TARGETS` は、何を入れても動かない。
