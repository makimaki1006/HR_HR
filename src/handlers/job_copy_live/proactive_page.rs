//! 応募が急に減った案件の画面 `/app/proactive` の API。案件管理の認可を通ったテスターだけ。読むだけで、送らない・書かない。
//! 中身は `listings::tools::proactive`。`?owner=<担当者ID>`（`,` で複数）で、その担当の案件だけにする。
use super::listings::tools::proactive::{self, ProactiveResponse, ProactiveStatus};
use super::owner_todo::{self, OwnerQuery};
use super::*;

pub(super) fn router() -> Router<Arc<AppState>> {
    Router::new().route("/api/job-copy/proactive", get(read))
}

/// `me` の人が、HubSpot の担当者に見つからない (か 1 人に決まらない)。
pub(super) const NOT_AN_OWNER: &str =
    "ログインした方の担当者情報が HubSpot で見つからないため、案件を出していません。";

async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    crate::auth::consulting_testers::require(&session, &state).await?;
    let service = listings::service(&access)?;
    query.validate()?;
    let result = proactive::current(service).await;
    let body = if query.owner.is_none() {
        ProactiveResponse::clone(&result)
    } else {
        let view = owner_todo::view(service).await;
        scoped(&result, view.snapshot.as_deref(), &query, &email)
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}

/// 担当の分だけにする。担当の一覧がまだ無い間は、全員分を出さずに待ってもらう。
/// `me` で本人の担当者が見つからないときも、全員分にせず、空と理由を返す。
pub(super) fn scoped(
    result: &ProactiveResponse,
    snapshot: Option<&owner_todo::Snapshot>,
    query: &OwnerQuery,
    email: &str,
) -> ProactiveResponse {
    let empty = |status, message: &str| ProactiveResponse {
        status,
        message: Some(message.into()),
        open: Vec::new(),
        acted: Vec::new(),
        expiring: Vec::new(),
        long: Vec::new(),
        expired: Vec::new(),
        few: Vec::new(),
        ..result.clone()
    };
    let Some(snapshot) = snapshot.filter(|s| s.complete) else {
        return empty(
            ProactiveStatus::Preparing,
            "担当の一覧を準備しています。少し待ってください。",
        );
    };
    let (owner, unknown) = snapshot.selection(query, email);
    if unknown.is_some() && result.status == ProactiveStatus::Ready {
        return empty(ProactiveStatus::Ready, NOT_AN_OWNER);
    }
    let only = snapshot
        .deals
        .keys()
        .filter(|id| snapshot.matches(id, query.field(), owner.as_deref()))
        .cloned()
        .collect();
    super::notice_dm::drops_for(result, Some(&only))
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
