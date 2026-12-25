//! 応募が急に減った案件の画面 `/app/proactive` の API。案件管理の認可を通ったテスターだけ。読むだけで、送らない・書かない。
//! 中身は `listings::tools::proactive`。
use super::listings::tools::proactive::{self, ProactiveResponse};
use super::*;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/api/job-copy/proactive", get(read))
}

async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
) -> Result<impl IntoResponse, ReadError> {
    authorized_user(&state, &access, &session).await?;
    crate::auth::consulting_testers::require(&session, &state).await?;
    let service = listings::service(&access)?;
    let result = proactive::current(service).await;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(ProactiveResponse::clone(&result)),
    ))
}

/// TS の型を書き出す（`app_api` のテストから呼ぶ）。
#[cfg(test)]
pub(crate) fn export_ts(cfg: &ts_rs::Config) {
    use ts_rs::TS;
    ProactiveResponse::export_all(cfg).expect("ProactiveResponse");
}

/// 運用者が手元で、本物のデータを読むだけで結果を作る（下の `operator` の試験から呼ぶ）。
/// 求人の一覧を作り直し（HubSpot を読む）、画面と同じ結果と、確かめ用の明細を返す。書き込みはしない。
pub async fn operator_dump(service: &JobReadService) -> Result<Value, String> {
    listings::refresh(
        &service.listing_index,
        service,
        vec![],
        Duration::from_millis(50),
    )
    .await
    .map_err(|e| e.code().to_owned())?;
    proactive::build_with_detail(service)
        .await
        .map_err(|e| format!("{e:?}"))
}

#[cfg(test)]
mod operator {
    /// 手元で、本物のデータを読むだけで結果を作り、ファイルに書く。普段は動かない。HubSpot に書かない・送らない。
    /// `PROACTIVE_DUMP_ENV=<鍵の .env> PROACTIVE_DUMP_OUT=<出力 JSON> cargo test --lib -- --ignored proactive_operator_dump`
    /// 出力には社名・取引の番号が入るので、リポジトリの外に置く。
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn proactive_operator_dump() {
        let (Ok(env), Ok(out)) = (
            std::env::var("PROACTIVE_DUMP_ENV"),
            std::env::var("PROACTIVE_DUMP_OUT"),
        ) else {
            return;
        };
        dotenvy::from_path(&env).expect("env");
        let token = std::env::var("HUBSPOT_ACCESS_TOKEN").expect("token");
        let service = super::JobReadService::new(token).expect("service");
        // 求人の一覧の控え（24 時間以内）があれば使い、作り直しの 10 分を省く。
        let cache = std::env::var("PROACTIVE_INDEX_CACHE").ok();
        let restored = match cache.as_deref().and_then(|p| std::fs::read(p).ok()) {
            Some(bytes) => super::listings::index_from_local(&service.listing_index, &bytes).await,
            None => false,
        };
        let value = if restored {
            super::proactive::build_with_detail(&service)
                .await
                .expect("dump")
        } else {
            let value = super::operator_dump(&service).await.expect("dump");
            if let Some(path) = cache {
                if let Some(bytes) = super::listings::index_to_local(&service.listing_index).await {
                    std::fs::write(path, bytes).unwrap();
                }
            }
            value
        };
        std::fs::write(out, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    }
}
