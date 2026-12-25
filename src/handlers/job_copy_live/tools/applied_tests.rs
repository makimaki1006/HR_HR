//! 応募を区切って並べて読む所のテスト。値はすべて作り物。
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Mutex;

/// 応募は 1 日 1 件、番号は 1970-01-01 からの日数。求人は番号と同じ。
struct Fake {
    /// 検索の（始まりの日, 続きの位置）。
    searches: Mutex<Vec<(i64, usize)>>,
    /// 結び付きを聞かれた応募の数。
    links: Mutex<Vec<usize>>,
    per_day: i64,
    now: AtomicUsize,
    most: AtomicUsize,
}
async fn fake(per_day: i64) -> (JobReadService, Arc<Fake>) {
    use axum::{extract::State as S, http::Uri};
    let fake = Arc::new(Fake {
        searches: Mutex::default(),
        links: Mutex::default(),
        per_day,
        now: AtomicUsize::new(0),
        most: AtomicUsize::new(0),
    });
    let router = Router::new()
        .fallback(
            |S(fake): S<Arc<Fake>>, uri: Uri, Json(body): Json<Value>| async move {
                fake.most
                    .fetch_max(fake.now.fetch_add(1, SeqCst) + 1, SeqCst);
                tokio::time::sleep(Duration::from_millis(20)).await;
                fake.now.fetch_sub(1, SeqCst);
                if uri.path().ends_with("/search") {
                    let day = |key: &str| {
                        let ms: i64 = body["filterGroups"][0]["filters"][0][key]
                            .as_str()
                            .unwrap()
                            .parse()
                            .unwrap();
                        ms / 86_400_000
                    };
                    let after: usize = body["after"].as_str().map_or(0, |v| v.parse().unwrap());
                    fake.searches.lock().unwrap().push((day("value"), after));
                    let ids = day("value") * fake.per_day..(day("highValue") + 1) * fake.per_day;
                    let total = ids.clone().count();
                    let results: Vec<Value> = ids
                        .skip(after)
                        .take(200)
                        .map(|id| {
                            let day = NaiveDate::default()
                                + chrono::Duration::days(id.div_euclid(fake.per_day));
                            json!({"id": id.to_string(), "properties": {"yingmuri": day.to_string()}})
                        })
                        .collect();
                    return Json(json!({"total": total, "results": results}));
                }
                let inputs = body["inputs"].as_array().unwrap();
                fake.links.lock().unwrap().push(inputs.len());
                Json(json!({"results": inputs.iter().map(|i| json!({
                    "from": {"id": i["id"]}, "to": [{"toObjectId": i["id"]}]
                })).collect::<Vec<_>>()}))
            },
        )
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = JobReadService::for_test(format!("http://{}", listener.local_addr().unwrap()));
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (service, fake)
}
fn date(text: &str) -> NaiveDate {
    text.parse().unwrap()
}
/// 期間に入る応募の番号（求人の番号と同じ）。
fn inside(parts: &[Arc<Vec<App>>], from: NaiveDate, to: NaiveDate) -> Vec<i64> {
    let mut ids: Vec<i64> = parts
        .iter()
        .flat_map(|p| p.iter())
        .filter(|a| a.day >= from && a.day <= to)
        .map(|a| a.listings[0].parse().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}

/// 区切りと 200 件のページをまたいでも、抜けも重なりも無い。ほかの画面より後ろの優先度で並ぶ。
#[tokio::test]
async fn parts_and_pages_cover_the_period_once_in_the_background() {
    let (s, fake) = fake(45).await;
    let (from, to) = (date("2026-05-03"), date("2026-06-20"));
    let (parts, _) = applications(&s, from, to).await.unwrap();
    let first = (from - NaiveDate::default()).num_days() * 45;
    let last = ((to - NaiveDate::default()).num_days() + 1) * 45;
    assert_eq!(inside(&parts, from, to), (first..last).collect::<Vec<_>>());
    // 1 区切り 450 件 = 3 ページ。結び付きは 500 件までなので 1 回。
    let searches = fake.searches.lock().unwrap().clone();
    assert_eq!(searches.len(), parts.len() * 3);
    assert_eq!(*fake.links.lock().unwrap(), vec![450; parts.len()]);
    assert!(fake.most.load(SeqCst) <= CALLS_AT_ONCE);
    let granted = s.hs.gateway().snapshot().granted_by_priority;
    assert_eq!(
        (granted["interactive"], granted["background"]),
        (0, parts.len() as u64 * 4)
    );
}

/// 読んだ区切りは使い回し、足りない区切りだけを読む。同時の同じ質問は 1 回にまとまる。
#[tokio::test]
async fn read_parts_are_shared() {
    let (s, fake) = fake(1).await;
    let (from, to) = (date("2026-05-03"), date("2026-05-28"));
    let (a, b) = tokio::join!(applications(&s, from, to), applications(&s, from, to));
    let parts = a.unwrap().0.len();
    assert_eq!(b.unwrap().0.len(), parts);
    let count = || fake.searches.lock().unwrap().len();
    assert_eq!(count(), parts);
    applications(&s, date("2026-05-10"), to).await.unwrap();
    assert_eq!(count(), parts);
    let (more, _) = applications(&s, from, date("2026-06-15")).await.unwrap();
    assert_eq!(count(), more.len());
}

/// 古い期間の枠が全部ふさがっていても、直近 30 日は読める。
#[tokio::test]
async fn old_periods_do_not_block_recent_ones() {
    let (s, _) = fake(1).await;
    let cache = s.ask_applications.clone();
    let _busy = cache.old.acquire_many(CALLS_AT_ONCE as u32).await.unwrap();
    let wait = Duration::from_secs(5);
    let recent = applications(&s, today() - Days::new(29), today());
    assert!(tokio::time::timeout(wait, recent).await.unwrap().is_ok());
    let day = date("2025-01-10");
    let old = tokio::time::timeout(Duration::from_millis(300), applications(&s, day, day));
    assert!(old.await.is_err());
}

/// 覚えるのは 40 区切りまで。最後に使ったのが一番前のものから捨てる。
#[test]
fn the_least_recently_used_part_is_dropped() {
    let cache = Cache::default();
    for n in 0..PARTS_KEPT as i64 {
        cache.slot(n);
        std::thread::sleep(Duration::from_millis(1));
    }
    cache.slot(0);
    std::thread::sleep(Duration::from_millis(1));
    cache.slot(100);
    let parts = cache.parts.lock().unwrap();
    assert_eq!(parts.len(), PARTS_KEPT);
    assert!(parts.contains_key(&0) && !parts.contains_key(&1) && parts.contains_key(&100));
}

/// 混雑で断られたときだけ、2 回まで呼び直す。同時の数は枠を超えない。
#[tokio::test(start_paused = true)]
async fn busy_calls_are_retried_twice() {
    let turn = tokio::sync::Semaphore::new(1);
    let tries = AtomicUsize::new(0);
    let answer = |ok_at: usize, error: fn() -> HubSpotError| {
        let n = tries.fetch_add(1, SeqCst) + 1;
        std::future::ready(if n == ok_at { Ok(n) } else { Err(error()) })
    };
    let busy = || HubSpotError::Busy;
    assert_eq!(call(&turn, || answer(3, busy)).await.unwrap(), 3);
    tries.store(0, SeqCst);
    let r = call(&turn, || answer(4, busy)).await;
    assert!(matches!(r, Err(HubSpotError::Busy)));
    assert_eq!(tries.load(SeqCst), 3);
    tries.store(0, SeqCst);
    let broken = || HubSpotError::Decode("作り物".into());
    assert!(call(&turn, || answer(2, broken)).await.is_err());
    assert_eq!(tries.load(SeqCst), 1);

    let turn = tokio::sync::Semaphore::new(CALLS_AT_ONCE);
    let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let one = || async {
        most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
        tokio::time::sleep(Duration::from_secs(1)).await;
        now.fetch_sub(1, SeqCst);
        Ok(())
    };
    let all = (0..20).map(|_| call(&turn, one));
    assert!(futures::future::join_all(all)
        .await
        .iter()
        .all(Result::is_ok));
    assert_eq!(most.load(SeqCst), CALLS_AT_ONCE);
}
