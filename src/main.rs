use std::net::SocketAddr;
use std::sync::Arc;
use tracing_subscriber::EnvFilter;

use rust_dashboard::auth::session::RateLimiter;
use rust_dashboard::config::AppConfig;
use rust_dashboard::db::cache::AppCache;
use rust_dashboard::db::local_sqlite::LocalDb;
use rust_dashboard::{build_app, decompress_db_if_needed, decompress_geojson_if_needed, AppState};

#[tokio::main]
async fn main() {
    // 起動直後の重い処理の順番待ち (rust_dashboard::startup_queue) が数える起動の時刻
    rust_dashboard::startup_queue::mark_process_start();
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let config = AppConfig::from_env();
    let port = config.port;
    tracing::info!("Starting hellowork_dashboard on port {}", port);
    tracing::info!(
        "Auth: password_login_emails={}, maintenance_hash={}, domains={:?}",
        config.password_login_emails.len(),
        if config.auth_password_hash.is_empty() {
            "none"
        } else {
            "set"
        },
        config.allowed_domains,
    );

    // 2026-08-16: 架電クオリティの Sheets クライアントを起動時に初期化する。
    // 呼ばなくても初回リクエストで遅延初期化されるが、**起動時に呼んでおくと
    // 環境変数の設定漏れ(GOOGLE_SA_KEY_B64 / SPREADSHEET_ID)がデプロイ直後の
    // ログで分かる**。呼ばないと最初にアクセスした人が 503 を見ることになる。
    // 失敗しても起動は止めない（他の機能は動くため）。
    if let Err(e) = rust_dashboard::handlers::call_quality::routes::init_from_env() {
        tracing::warn!("架電クオリティ: 初期化に失敗（該当タブのみ利用不可）: {e:#}");
    }

    // コンサルダッシュボード（/consulting）が読む9枚（cs_dashboard::SHEETS）を先読みしておく。
    // 先読みが無いと最初に開いた人だけが 24.4秒待つ（2026-09-21 実測）。
    // await しない（SheetStore は取得中ずっと書き込みロックを持つため）。
    // prefetch は戻ってこない。以降は TTL が切れる前に取り直し続ける。
    // 失敗しても起動は止めない。
    tokio::spawn(async {
        rust_dashboard::handlers::cs_dashboard::prefetch().await;
    });

    rust_dashboard::handlers::cs_dashboard::freshness_watchdog::spawn();

    // メモリ計測 (rust_dashboard::mem_watch): 起動時の 1 回の読み込みも「裏の処理」として数える
    let task = rust_dashboard::mem_watch::task("startup.geojson");
    decompress_geojson_if_needed();
    drop(task);
    // I-P0-2: precompress_geojson() の呼び出しを削除 (二重 I/O / dead I/O)
    //   理由: 生成される `static/geojson/*.json.gz` はどこからも参照されない。
    //   GeoJSON 配信は `/api/geojson/{filename}` (handlers/api.rs) が
    //   `static/geojson/{filename}` の生 JSON を `read_to_string` で読込み、
    //   キャッシュして Json として返す経路のみ。
    //   `ServeDir::new("static").precompressed_gzip()` 経由 (`/static/geojson/*.json`)
    //   は templates / JS いずれからも未参照のため、再 gzip は dead I/O。
    //   削除により Render cold start を 5-20s 短縮見込 (AUDIT_I_PERFORMANCE.md P0-2)。
    // ハローワークDBは既定で読み込まない (2026-10-23)。展開 (約1.6GB) と ANALYZE を省き、
    // メモリと起動時間を減らす。非表示の画面を戻すときは HELLOWORK_DB_ENABLED=1 にする。
    // 読まないときは hw_db = None で、各画面は従来の「未接続」の扱いになる。
    let hw_db = if !config.hellowork_db_enabled {
        tracing::info!("HelloWork DB disabled (set HELLOWORK_DB_ENABLED=1 to load)");
        None
    } else {
        // メモリ計測: 起動時の展開・INDEX 付与・ANALYZE (この分岐の終わりまで)
        let _task = rust_dashboard::mem_watch::task("startup.hw_db");
        decompress_db_if_needed(&config.hellowork_db_path);

        match LocalDb::new(&config.hellowork_db_path) {
            Ok(db) => {
                tracing::info!("HelloWork DB loaded: {}", config.hellowork_db_path);
                // インデックス自動作成
                let idx_sqls = [
                "CREATE INDEX IF NOT EXISTS idx_postings_job_pref ON postings (job_type, prefecture)",
                "CREATE INDEX IF NOT EXISTS idx_postings_job_lat_lng ON postings (job_type, latitude, longitude)",
                "CREATE INDEX IF NOT EXISTS idx_postings_lat_lng ON postings (latitude, longitude)",
                "CREATE INDEX IF NOT EXISTS idx_postings_prefecture ON postings (prefecture)",
                "CREATE INDEX IF NOT EXISTS idx_postings_employment ON postings (employment_type)",
                "CREATE INDEX IF NOT EXISTS idx_postings_occ_major ON postings (occupation_major)",
                "CREATE INDEX IF NOT EXISTS idx_postings_salary_type ON postings (salary_type)",
                "CREATE INDEX IF NOT EXISTS idx_postings_recruitment ON postings (recruitment_reason)",
                "CREATE INDEX IF NOT EXISTS idx_postings_pref_muni ON postings (prefecture, municipality)",
                "CREATE INDEX IF NOT EXISTS idx_postings_pref_job ON postings (prefecture, job_type)",
                "CREATE INDEX IF NOT EXISTS idx_postings_industry_raw ON postings (industry_raw)",
                "CREATE INDEX IF NOT EXISTS idx_postings_industry_raw_pref ON postings (industry_raw, prefecture)",
                "CREATE INDEX IF NOT EXISTS idx_postings_salary_min ON postings (salary_min)",
                "CREATE INDEX IF NOT EXISTS idx_postings_facility ON postings (facility_name)",
                "CREATE INDEX IF NOT EXISTS idx_postings_license1 ON postings (license_1)",
                "CREATE INDEX IF NOT EXISTS idx_postings_license2 ON postings (license_2)",
                "CREATE INDEX IF NOT EXISTS idx_postings_license3 ON postings (license_3)",
                "CREATE INDEX IF NOT EXISTS idx_postings_pref_salary ON postings (prefecture, salary_min DESC)",
                "CREATE INDEX IF NOT EXISTS idx_postings_pref_muni_job ON postings (prefecture, municipality, job_type)",
            ];
                for sql in &idx_sqls {
                    if let Err(e) = db.execute(sql, &[]) {
                        tracing::warn!("Index creation failed: {e}");
                    }
                }
                if let Err(e) = db.execute("ANALYZE", &[]) {
                    tracing::warn!("ANALYZE failed: {e}");
                }
                Some(db)
            }
            Err(e) => {
                tracing::warn!("HelloWork DB not available: {e}");
                None
            }
        }
    };

    // Indeed 採用市場データ（分析層・約19MB）。
    // これが無くても他の機能は動くので、読めなければ None にして起動を続ける。
    let task = rust_dashboard::mem_watch::task("startup.indeed_db");
    decompress_db_if_needed(&config.indeed_db_path);
    let indeed_db = match LocalDb::new(&config.indeed_db_path) {
        Ok(db) => {
            tracing::info!("Indeed insights DB loaded: {}", config.indeed_db_path);
            Some(db)
        }
        Err(e) => {
            tracing::warn!("Indeed insights DB not available: {e}");
            None
        }
    };
    drop(task);

    // 3つのTurso接続 (外部統計 / SalesNow / 監査) を tokio::join! で並列初期化する。
    // 各接続は相互に独立しており、cold start 時に直列 await すると 3回分の
    // network round-trip + 接続テスト (SELECT 1) が積算される。並列化により
    // 起動時間を「3接続の合計」から「最も遅い1接続」へ短縮する見込み (効果は未計測)。
    //
    // reqwest::blocking::Client はasyncコンテキスト内で作成するとパニックするため
    // 各接続は引き続き spawn_blocking で別スレッドで初期化する。
    // エラーハンドリングは各接続独立を維持 (1つ失敗しても他は継続)。

    // --- 外部統計DB接続 future ---
    let turso_db_fut = async {
        if !config.turso_external_url.is_empty() && !config.turso_external_token.is_empty() {
            let url = config.turso_external_url.clone();
            let token = config.turso_external_token.clone();
            match tokio::task::spawn_blocking(move || {
                rust_dashboard::db::turso_http::TursoDb::new(&url, &token)
            })
            .await
            {
                Ok(Ok(db)) => Some(db),
                Ok(Err(e)) => {
                    tracing::warn!("Turso external DB not available: {e}");
                    None
                }
                Err(e) => {
                    tracing::warn!("Turso external DB init failed: {e}");
                    None
                }
            }
        } else {
            tracing::info!(
                "Turso external DB not configured (TURSO_EXTERNAL_URL / TURSO_EXTERNAL_TOKEN)"
            );
            None
        }
    };

    // --- SalesNow Turso DB接続 future (企業分析タブ用) ---
    let salesnow_db_fut = async {
        if !config.salesnow_turso_url.is_empty() && !config.salesnow_turso_token.is_empty() {
            let url = config.salesnow_turso_url.clone();
            let token = config.salesnow_turso_token.clone();
            let url_for_log = url.clone();
            match tokio::task::spawn_blocking(move || {
                rust_dashboard::db::turso_http::TursoDb::new(&url, &token)
            })
            .await
            {
                Ok(Ok(db)) => {
                    tracing::info!("SalesNow DB connected: {}", url_for_log);
                    Some(db)
                }
                Ok(Err(e)) => {
                    tracing::warn!("SalesNow DB not available: {e}");
                    None
                }
                Err(e) => {
                    tracing::warn!("SalesNow DB init failed: {e}");
                    None
                }
            }
        } else {
            tracing::info!(
                "SalesNow DB not configured (SALESNOW_TURSO_URL / SALESNOW_TURSO_TOKEN)"
            );
            None
        }
    };

    // --- Scout Turso DB接続 future (スカウト自動化・中央バックエンド用) ---
    let scout_db_fut = async {
        if !config.scout_turso_url.is_empty() && !config.scout_turso_token.is_empty() {
            let url = config.scout_turso_url.clone();
            let token = config.scout_turso_token.clone();
            let url_for_log = url.clone();
            match tokio::task::spawn_blocking(move || {
                rust_dashboard::db::turso_http::TursoDb::new(&url, &token)
            })
            .await
            {
                Ok(Ok(db)) => {
                    tracing::info!("Scout DB connected: {}", url_for_log);
                    Some(db)
                }
                Ok(Err(e)) => {
                    tracing::warn!("Scout DB not available: {e}");
                    None
                }
                Err(e) => {
                    tracing::warn!("Scout DB init failed: {e}");
                    None
                }
            }
        } else {
            tracing::info!("Scout DB not configured (SCOUT_TURSO_URL / SCOUT_TURSO_TOKEN)");
            None
        }
    };

    // --- 監査DB接続 future (AUDIT_TURSO_URL 未設定なら None = 監査機能OFF) ---
    // 接続成功 → schema init の順序依存はこの future 内部で維持される。
    // 他2接続とは独立しているため join! で並列実行可能。
    let audit_fut = async {
        if !config.audit_turso_url.is_empty() && !config.audit_turso_token.is_empty() {
            let url = config.audit_turso_url.clone();
            let token = config.audit_turso_token.clone();
            let salt = config.audit_ip_salt.clone();
            match tokio::task::spawn_blocking(move || {
                rust_dashboard::db::turso_http::TursoDb::new(&url, &token)
            })
            .await
            {
                Ok(Ok(turso)) => {
                    let audit_db = rust_dashboard::audit::AuditDb::new(turso, salt);
                    // テーブル初期化（冪等）
                    let turso_clone = audit_db.turso().clone();
                    let init_res = tokio::task::spawn_blocking(move || {
                        rust_dashboard::audit::schema::ensure_audit_tables(&turso_clone)
                    })
                    .await;
                    match init_res {
                        Ok(Ok(())) => {
                            tracing::info!("Audit DB ready");
                            Some(audit_db)
                        }
                        Ok(Err(e)) => {
                            tracing::warn!("Audit schema init failed: {e}");
                            None
                        }
                        Err(e) => {
                            tracing::warn!("Audit schema init task failed: {e}");
                            None
                        }
                    }
                }
                Ok(Err(e)) => {
                    tracing::warn!("Audit DB connection failed: {e}");
                    None
                }
                Err(e) => {
                    tracing::warn!("Audit DB init task failed: {e}");
                    None
                }
            }
        } else {
            tracing::info!(
                "Audit DB not configured (AUDIT_TURSO_URL / AUDIT_TURSO_TOKEN) - 監査機能OFF"
            );
            None
        }
    };

    // 3接続を並列実行 (独立処理のみ。各 future 内のエラーハンドリングで継続性を担保)
    let (turso_db, salesnow_db, scout_db, audit) =
        tokio::join!(turso_db_fut, salesnow_db_fut, scout_db_fut, audit_fut);

    // 練習の取引を数から外す一覧。数える処理より先に読む (FLOW_PRACTICE が無ければ何もしない)
    rust_dashboard::flow::practice::exclude::start(audit.clone()).await;

    let cache = AppCache::new(config.cache_ttl_secs, config.cache_max_entries);
    let rate_limiter = RateLimiter::new(
        config.rate_limit_max_attempts,
        config.rate_limit_lockout_secs,
    );

    // 企業ジオコードキャッシュは無効化（Render無料プラン512MBでOOM発生のため）
    // 代わりにリクエスト時にTursoに直接クエリする方式に変更
    let company_geo_cache: Option<
        Vec<rust_dashboard::handlers::jobmap::company_markers::CompanyGeoEntry>,
    > = None;
    tracing::info!("企業ジオコードキャッシュ: 無効（オンデマンドクエリモード）");

    // 監査DB (audit) は上の tokio::join! で turso_db / salesnow_db と並列に初期化済み。

    // Google Workspace OIDC (ADR-017)。起動時には Google と通信しない
    // (Discovery / JWKS は最初のログイン時に取得してキャッシュ)。
    let google_oidc = rust_dashboard::config::GoogleOidcConfig::from_env().map(|cfg| {
        tracing::info!(
            "Google OIDC ログイン: 有効 (hd={}, redirect={})",
            cfg.hosted_domain,
            cfg.redirect_url
        );
        Arc::new(rust_dashboard::auth::google_oidc::GoogleOidc::new(cfg))
    });
    if google_oidc.is_none() {
        tracing::info!("Google OIDC ログイン: 無効 (GOOGLE_OIDC_* 未設定)");
    }

    // 従来の共通 HubSpot クライアント。起動時には HubSpot と通信しない。
    let hubspot = match rust_dashboard::config::HubSpotApiConfig::from_env() {
        None => {
            tracing::info!("HubSpot 共通 API: 無効 (HUBSPOT_ACCESS_TOKEN 未設定)");
            None
        }
        // 接続先は HUBSPOT_BASE_URL (負荷試験用。未設定なら api.hubapi.com)、流量は同じ鍵で共有する関所
        Some(cfg) => match rust_dashboard::hubspot::HubSpotClient::for_production(
            cfg.access_token,
            rust_dashboard::hubspot::ClientOptions::default(),
        ) {
            Ok(client) => {
                tracing::info!("HubSpot 共通 API: 有効");
                Some(Arc::new(client))
            }
            Err(e) => {
                // 未設定ではなく設定済みで初期化に失敗した場合。「未設定」ログは出さない
                tracing::warn!("HubSpot 共通 API: 初期化に失敗 ({e})");
                None
            }
        },
    };

    let crm_hubspot = match rust_dashboard::config::HubSpotApiConfig::crm_from_env() {
        None => {
            tracing::info!("HubSpot CRM API: 無効 (鍵未設定)");
            None
        }
        Some((cfg, source)) => {
            tracing::info!(
                credential_source = source,
                "HubSpot CRM API の鍵を選択しました"
            );
            if source == "HUBSPOT_ACCESS_TOKEN" {
                hubspot.clone()
            } else {
                match rust_dashboard::hubspot::HubSpotClient::for_production(
                    cfg.access_token,
                    rust_dashboard::hubspot::ClientOptions::default(),
                ) {
                    Ok(client) => Some(Arc::new(client)),
                    Err(e) => {
                        tracing::warn!(
                            error_kind = e.error_kind(),
                            "HubSpot CRM API: 初期化に失敗"
                        );
                        None
                    }
                }
            }
        }
    };

    let state = Arc::new(AppState {
        config,
        hw_db,
        indeed_db,
        turso_db,
        salesnow_db,
        scout_db,
        cache,
        rate_limiter,
        company_geo_cache,
        audit,
        google_oidc,
        hubspot,
        crm_hubspot,
    });

    // Phase 3-C: 監査ログ自動削除バッチ (1年より古い entry を削除)
    // 24時間ごとに purge_old_activity を実行。失敗しても本番継続。
    if let Some(audit_for_purge) = state.audit.clone() {
        tokio::spawn(async move {
            // 起動時に 10分 待ってから初回実行 (cold start と競合避け)
            tokio::time::sleep(std::time::Duration::from_secs(600)).await;
            loop {
                let audit_clone = audit_for_purge.clone();
                // メモリ計測: 監査ログの掃除 1 回 (次の 24 時間の眠りは数えない)
                let task = rust_dashboard::mem_watch::task("audit.purge");
                let res = tokio::task::spawn_blocking(move || {
                    rust_dashboard::audit::purge_old_activity(&audit_clone)
                })
                .await;
                drop(task);
                match res {
                    Ok(Ok(())) => tracing::info!("audit purge completed"),
                    Ok(Err(e)) => tracing::warn!("audit purge failed: {e}"),
                    Err(e) => tracing::warn!("audit purge task join failed: {e}"),
                }
                // 次回は 24時間後
                tokio::time::sleep(std::time::Duration::from_secs(86_400)).await;
            }
        });
        tracing::info!("Audit purge scheduler started (every 24h)");
    }

    // Headless CRM: 書き込みの再送 worker と、ステージ必須項目の設定のずれの検査 (どちらも背景の優先度。
    // HubSpot / 監査 DB 未接続なら何もしない。書き込み自体は CRM_WRITES_ENABLED 等が開くまで受け付けない)
    rust_dashboard::crm::write::spawn_worker(state.clone());
    rust_dashboard::crm::email::replies::spawn_worker(state.clone());
    rust_dashboard::crm::stage_rules::spawn_drift_check(state.clone());
    // 今日の架電成績の最初の読み込みを要求を待たずに始める
    rust_dashboard::crm::caller_metrics::spawn_warmup(state.clone());
    // トークの振り返り (CALL_REVIEW_ENABLED=1 のときだけ。ADR-033)
    rust_dashboard::crm::talk_review::spawn_worker(state.clone());
    // アポの自動判定 (APO_JUDGE_ENABLED=1 のときだけ。ADR-035)
    rust_dashboard::crm::apo_judge::spawn_worker(state.clone());
    // 応募の日付を管理用カレンダーに載せる (APPLICANT_CALENDAR_ENABLED=1 のときだけ。ADR-037)
    rust_dashboard::crm::applicant_calendar::spawn_worker(state.clone());
    // 架電の点の作り直し (CALL_RANK_ENABLED=1 のときだけ。毎朝 7:00。読むだけで、点はプロセス内に持つ)
    rust_dashboard::crm::call_rank::spawn_worker(state.clone());
    // 商談後メモの自動投稿 (GAS から移したもの。DEAL_NOTE_ENABLED=1 のときだけ。既定は読むだけ)
    rust_dashboard::deal_note::spawn_worker(state.clone());
    // 流れの見張り役 (FLOW_ENABLED=1 のときだけ。読むだけ)
    rust_dashboard::flow::worker::spawn_worker(state.clone());
    // 練習の取引だけで、決まった文を自動で送る (FLOW_PRACTICE=1 と FLOW_PRACTICE_MAIL=auto のときだけ。既定は切)
    rust_dashboard::flow::practice::auto::spawn(state.clone());
    // 前確のまとめを営業日の朝に 1 通 (FLOW_ENABLED=1 と FLOW_MAEKAKU_SLACK=auto のときだけ。既定は送らない)
    rust_dashboard::flow::drafts::premeeting::spawn_morning(state.clone());
    // 営業KPI のシートの日次同期 (GitHub Actions から移したもの。SALES_KPI_SYNC_ENABLED=1 のときだけ。既定は数えるだけ)
    rust_dashboard::sales_kpi_sync::spawn_worker();
    // コンサルKPI の夜の更新 (Python の夜の更新から移すもの。CONSULTING_SYNC_ENABLED=1 のときだけ。既定は作って数えるだけ)
    rust_dashboard::consulting_sync::nightly::spawn_worker();
    // コンサルKPI の日ごとの台帳 (GitHub Actions から移したもの。CONSULTING_SNAPSHOT_ENABLED=1 のときだけ。既定は数えるだけ)
    rust_dashboard::consulting_snapshot::spawn_worker();
    rust_dashboard::job_gen::auto::spawn_recover(state.clone());
    // 取引の担当コンサルの変更を 1 分おきに読み、求人・アポへ写す (既定 ON、HUBSPOT_CONSULTANT_POLL=0 で止める。ADR-039 追記)
    rust_dashboard::hubspot::consultant_poll::spawn_poller(state.hubspot.clone());

    // 本番への反映を 12:30 と 19:00 にまとめる (SCHEDULED_DEPLOY_HOOK_URL があるときだけ。docs/scheduled_deploy.md)
    rust_dashboard::scheduled_deploy::spawn_worker(state.audit.clone());

    // メモリの使用量を 1 分おきに記録し、急増したら処理中の要求と一緒に出す
    rust_dashboard::mem_watch::spawn();

    let app = build_app(state);

    let addr = format!("0.0.0.0:{port}");
    tracing::info!("Listening on http://localhost:{port}");

    // 起動失敗時は unwrap() による panic ではなく、明確なエラーログ + process::exit(1)
    // で終了する。Render のログで原因を即座に把握できるようにする。
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!("Failed to bind to {addr}: {e}");
            std::process::exit(1);
        }
    };

    if let Err(e) = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    {
        tracing::error!("HTTP server terminated with error: {e}");
        std::process::exit(1);
    }
}
