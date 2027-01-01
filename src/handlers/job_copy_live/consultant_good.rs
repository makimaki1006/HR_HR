//! Good signals share the home periods and KPI CPA calculation. Read only.
use super::owner_todo::OwnerQuery;
use super::*;
use crate::handlers::cs_dashboard as cs;
use chrono::NaiveDate;

type Applications = BTreeMap<String, (i64, i64)>;
fn positives(sheets: &cs::Sheets, today: NaiveDate) -> BTreeMap<String, String> {
    let mut latest = BTreeMap::<String, (NaiveDate, String, String)>::new();
    for row in &sheets.mtg.rows {
        let get = |key| sheets.mtg.get(row, key).trim();
        let Some(day) = cs::date10(get("開催日")) else {
            continue;
        };
        if !(0..=90).contains(&(today - day).num_days()) {
            continue;
        }
        let id = get("deal_id");
        if id.is_empty() {
            continue;
        }
        let time = get("開催日時(JST)").to_string();
        let entry = latest
            .entry(id.into())
            .or_insert((day, time.clone(), String::new()));
        if (day, &time) >= (entry.0, &entry.1) {
            *entry = (day, time, get("前向きシグナル").to_string());
        }
    }
    latest
        .into_iter()
        .filter_map(|(id, (_, _, text))| {
            (!matches!(text.as_str(), "" | "なし" | "特になし" | "—")).then_some((id, text))
        })
        .collect()
}
fn signals(
    row: &Value,
    applications: Option<&(i64, i64)>,
    positive: Option<&String>,
) -> Vec<Value> {
    let mut flags = Vec::new();
    let mut add = |key: &str, label: String| {
        flags.push(json!({"key":key,"label":label,"new":false,"since":null}))
    };
    if let Some(&(prev, recent)) = applications {
        if listings::application_trend(prev, recent) == "more" {
            add(
                "applications",
                format!("応募 前の4週 {prev} → 直近4週 {recent}"),
            );
        }
    }
    // These values already use cpa_band_medians and cpa_band_of in deal_rows.
    if let (Some(value), Some(median)) = (row["cpa"].as_f64(), row["cpa_band_median"].as_f64()) {
        if value < median {
            add(
                "cpa",
                format!(
                    "採用単価 {:.1}万円（区分の中央値 {:.1}万円）",
                    value / 10000.0,
                    median / 10000.0
                ),
            );
        }
    }
    if let Some(text) = positive {
        // 一覧の札は 30 文字までにし、切ったときは「…」を付ける。全文は full で返す（画面の小窓とマウスを重ねたときに出す）。
        let short: String = text.chars().take(30).collect();
        let cut = if text.chars().count() > 30 { "…" } else { "" };
        flags.push(
            json!({"key":"positive","label":format!("MTG：{short}{cut}"),
            "full":format!("MTG：{text}"),"new":false,"since":null}),
        );
    }
    flags
}
/// 担当でない人に返すときは、前向きな話の札を 1 文に替え、全文を付けない。
const POSITIVE_HIDDEN: &str = "MTG：前向きな話が記録されています";
fn hide_positive(row: &mut Value) {
    if let Some(flags) = row["good_flags"].as_array_mut() {
        for flag in flags.iter_mut().filter(|f| f["key"] == "positive") {
            flag["label"] = json!(POSITIVE_HIDDEN);
            if let Some(map) = flag.as_object_mut() {
                map.remove("full");
            }
        }
    }
}
fn good_rows(
    mut rows: Vec<Value>,
    apps: &Applications,
    positive: &BTreeMap<String, String>,
) -> Vec<Value> {
    for row in &mut rows {
        let id = row["deal_id"].as_str().unwrap_or_default();
        let flags = signals(row, apps.get(id), positive.get(id));
        row["good_flags"] = json!(flags);
        row["risk_flags"] = json!([]);
    }
    // 満了を過ぎた案件と、アラート案件に出る案件（危ないタグが 2 つ以上）は「順調」に入れない。
    rows.retain(|r| {
        r["good_flags"].as_array().is_some_and(|f| !f.is_empty())
            && !r["days_left"].as_i64().is_some_and(|d| d < 0)
            && r["flags"].as_array().map_or(0, Vec::len) < 2
    });
    rows.sort_by(|a, b| {
        b["good_flags"]
            .as_array()
            .map(Vec::len)
            .cmp(&a["good_flags"].as_array().map(Vec::len))
            .then_with(|| {
                a["days_left"]
                    .as_i64()
                    .unwrap_or(i64::MAX)
                    .cmp(&b["days_left"].as_i64().unwrap_or(i64::MAX))
            })
            .then_with(|| a["deal_id"].as_str().cmp(&b["deal_id"].as_str()))
    });
    rows
}
/// 応答。Zoom の開催記録を一度も読めていない間は、接触・MTG の注意を確かめられず、アラート案件に入る
/// 案件まで「順調」に出てしまうので、案件を出さない (画面は `zoom_status` を見て「未取得」と出す)。
fn body(sheets: &cs::Sheets, day: Option<NaiveDate>, rows: Vec<Value>) -> Value {
    let rows = if sheets.contacts_known() {
        rows
    } else {
        vec![]
    };
    json!({"status":"ready","data_day":day.map(|d| d.to_string()),"rows":rows,
        "zoom_status":sheets.zoom_status(),"zoom_last_success_at":sheets.zoom_last_success_at()})
}
pub(super) async fn read(
    State(state): State<Arc<AppState>>,
    Extension(access): Extension<Access>,
    session: Session,
    Query(query): Query<OwnerQuery>,
) -> Result<impl IntoResponse, ReadError> {
    let email = authorized_user(&state, &access, &session).await?;
    query.validate()?;
    let service = listings::service(&access)?;
    let view = owner_todo::work_view(service).await;
    let apps = listings::consultant_applications(service).await;
    let body = if let (Some(snapshot), Some((apps, refreshing, failed))) =
        (view.snapshot.filter(|s| s.complete), apps)
    {
        let cq = crate::handlers::call_quality::routes::cq_state()
            .map_err(|_| ReadError(StatusCode::SERVICE_UNAVAILABLE, "consulting_unavailable"))?;
        // コンサルKPI と同じシートを読むので「見ている」に数える (古ければ取り直す。画面は 120 秒待つので上限付きで待つ)
        cs::note_view(Some(cs::VIEW_WAIT)).await;
        let sheets =
            Arc::new(cs::load(&cq.client, &cq.store).await.map_err(|_| {
                ReadError(StatusCode::SERVICE_UNAVAILABLE, "consulting_unavailable")
            })?);
        let day = cs::data_as_of(&sheets.meta).and_then(|d| cs::date10(&d));
        let today = day.unwrap_or_else(|| owner_todo::today(chrono::Utc::now()));
        let (copy, read) = (snapshot.clone(), sheets.clone());
        let mut rows = tokio::task::spawn_blocking(move || {
            good_rows(
                consultant_risk::rows(&read, today, &copy),
                &apps,
                &positives(&read, today),
            )
        })
        .await
        .map_err(|_| ReadError(StatusCode::INTERNAL_SERVER_ERROR, "consulting_unavailable"))?;
        let (owner, _) = snapshot.selection(&query, &email);
        rows.retain(|r| {
            snapshot.matches(
                r["deal_id"].as_str().unwrap_or_default(),
                query.field(),
                owner.as_deref(),
            )
        });
        // 前向きな話の文は、その案件の担当（取引の担当・コンサル担当）と管理者だけに返す (D275)。
        let scope = super::deal_access::promise_scope(&state, &email).await;
        for row in &mut rows {
            let id = row["deal_id"].as_str().unwrap_or_default().to_string();
            if !scope.allows(&id) {
                hide_positive(row);
            }
            row["company"] = json!(snapshot.companies.get(&id).and_then(|c| c.1.as_deref()));
            if let Some(deal) = snapshot.deals.get(&id) {
                row["contract_count"] = json!(super::todo_signals::contract_count(&deal.record));
                row["recontract"] = json!(super::todo_signals::is_recontract(&deal.record));
                row["actionyotei"] = json!(deal.assignment.actionyotei);
                row["actionnaiyou"] =
                    json!(snapshot.action_label(deal.assignment.actionnaiyou.as_deref()));
            }
        }
        let mut body = body(&sheets, day, rows);
        body["refreshing"] = json!(view.refreshing || refreshing);
        body["refresh_failed"] = json!(view.failed || failed);
        body
    } else {
        json!({"status":if view.failed {"failed"} else {"preparing"}})
    };
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(body)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::call_quality::sheets::SheetData;
    fn sheet(header: &[&str], rows: &[Vec<String>]) -> Arc<SheetData> {
        Arc::new(SheetData {
            header: header.iter().map(|s| s.to_string()).collect(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|s| Arc::from(s.as_str())).collect())
                .collect(),
            fetched_at: std::time::Instant::now(),
        })
    }
    fn sheets() -> cs::Sheets {
        let empty = sheet(&[], &[]);
        cs::Sheets {
            pending_recordings: None,
            mail_history: crate::handlers::cs_dashboard::empty_history_sheet(),
            zoom_stale: false,
            zoom_mtg: crate::handlers::cs_dashboard::empty_history_sheet(),
            deal: empty.clone(),
            owner_hist: empty.clone(),
            call: empty.clone(),
            mtg: empty.clone(),
            history: empty.clone(),
            customer: empty.clone(),
            mail_mtg: empty.clone(),
            handover: empty.clone(),
            meta: empty,
            all_cached: true,
        }
    }
    /// 担当でない人には、前向きな話の札を 1 文にし、全文を返さない。ほかの札と並びは変えない。
    #[test]
    fn positive_text_is_hidden_for_others() {
        let mut row = json!({"deal_id":"d1","cpa":1.0,"cpa_band_median":2.0});
        let text = "前向きな話の作り物の文。".repeat(5);
        row["good_flags"] = json!(signals(&row, Some(&(1, 9)), Some(&text)));
        let kept = row.clone();
        hide_positive(&mut row);
        let flags = row["good_flags"].as_array().unwrap();
        assert_eq!(flags.len(), 3);
        assert_eq!(flags[..2], kept["good_flags"].as_array().unwrap()[..2]);
        assert_eq!(flags[2]["label"], POSITIVE_HIDDEN);
        assert!(flags[2].get("full").is_none());
        assert!(!row.to_string().contains("作り物"));
        assert!(kept.to_string().contains("作り物"));
    }
    /// Zoom を一度も読めていない間は、案件を出さず「未取得」の印を返す。前の値があるときは、その時刻も返す。
    #[test]
    fn unread_zoom_returns_no_deals_and_says_so() {
        let mut sheets = sheets();
        let day = NaiveDate::from_ymd_opt(2026, 10, 19);
        let rows = vec![json!({"deal_id":"101"})];
        let missing = body(&sheets, day, rows.clone());
        assert_eq!(missing["zoom_status"], "missing");
        assert_eq!(missing["zoom_last_success_at"], Value::Null);
        assert_eq!(missing["rows"], json!([]));
        sheets.zoom_mtg = sheet(&["deal_id", "date", "kind"], &[]);
        sheets.zoom_stale = true;
        let stale = body(&sheets, day, rows.clone());
        assert_eq!(stale["zoom_status"], "stale");
        assert!(stale["zoom_last_success_at"].is_string());
        assert_eq!(stale["rows"], json!(rows));
        sheets.zoom_stale = false;
        assert_eq!(body(&sheets, day, rows)["zoom_status"], "ready");
    }
    #[test]
    fn application_and_cpa_boundaries_and_all_labels() {
        let row = json!({"cpa":50000,"cpa_band_median":100000});
        let text =
            "継続に向けて採用人数を増やすことを検討しており次回の打合せで相談する".to_string();
        let flags = signals(&row, Some(&(3, 7)), Some(&text));
        assert_eq!(
            flags
                .iter()
                .map(|f| f["label"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec![
                "応募 前の4週 3 → 直近4週 7",
                "採用単価 5.0万円（区分の中央値 10.0万円）",
                &format!("MTG：{}…", text.chars().take(30).collect::<String>())
            ]
        );
        for (prev, recent, yes) in [
            (0, 0, false),
            (0, 1, true),
            (7, 7, false),
            (3, 7, true),
            (100, 101, false),
            (100, 102, true),
        ] {
            assert_eq!(
                !signals(&json!({}), Some(&(prev, recent)), None).is_empty(),
                yes
            );
        }
        assert!(signals(&json!({"cpa":null,"cpa_band_median":100000}), None, None).is_empty());
        assert!(signals(&json!({"cpa":100000,"cpa_band_median":100000}), None, None).is_empty());
    }
    #[test]
    fn cpa_values_and_medians_come_from_kpi_including_zero_hires() {
        let mut sheets = sheets();
        let initial = sheet(
            &[
                "deal_id",
                "dealname",
                "is_active",
                "contract_kind",
                "contract_start_date",
                "contract_expiration_date",
                "amount",
                "syoudaku",
            ],
            &[
                vec![
                    "101",
                    "架空の支援A",
                    "true",
                    "本体契約",
                    "2026-08-01",
                    "2026-12-01",
                    "100000",
                    "2",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                vec![
                    "102",
                    "架空の支援B",
                    "true",
                    "本体契約",
                    "2026-08-01",
                    "2026-12-01",
                    "200000",
                    "2",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                vec![
                    "103",
                    "架空の支援C",
                    "true",
                    "本体契約",
                    "2026-08-01",
                    "2026-12-01",
                    "300000",
                    "2",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                vec![
                    "104",
                    "架空の支援D",
                    "true",
                    "本体契約",
                    "2026-08-01",
                    "2026-12-01",
                    "300000",
                    "0",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
            ],
        );
        let mut data: Vec<Vec<String>> = initial
            .rows
            .iter()
            .map(|r| r.iter().map(|v| v.to_string()).collect())
            .collect();
        for n in 0..27 {
            data.push(vec![
                (200 + n).to_string(),
                "架空の比較案件".into(),
                "true".into(),
                "本体契約".into(),
                "2026-08-01".into(),
                "2026-12-01".into(),
                "200000".into(),
                "2".into(),
            ]);
        }
        for row in &mut data {
            row.push("4".into());
        }
        let mut header: Vec<_> = initial.header.iter().map(String::as_str).collect();
        header.push("contract_period");
        sheets.deal = sheet(&header, &data);
        let day = NaiveDate::from_ymd_opt(2026, 10, 19).unwrap();
        let rows = cs::routes::deal_rows(&sheets, day).0;
        let row = |id: &str| rows.iter().find(|r| r["deal_id"] == id).unwrap();
        assert_eq!(row("101")["cpa"], 50000.0);
        assert_eq!(row("101")["cpa_band_median"], 100000.0);
        assert_eq!(signals(row("101"), None, None)[0]["key"], "cpa");
        assert!(signals(row("102"), None, None).is_empty());
        assert!(row("104")["cpa"].is_null());
        assert!(signals(row("104"), None, None).is_empty());
    }
    #[test]
    fn latest_mtg_not_latest_positive_and_ninety_day_window() {
        let mut sheets = sheets();
        let today = NaiveDate::from_ymd_opt(2026, 10, 19).unwrap();
        let mut rows = vec![];
        for (id, age, text) in [
            ("101", 0, "特になし"),
            ("102", 91, "継続する"),
            ("103", 90, "継続する"),
            ("104", 0, "なし"),
            ("105", 0, "—"),
            ("106", 0, ""),
        ] {
            rows.push(vec![
                id.into(),
                (today - chrono::Duration::days(age)).to_string(),
                String::new(),
                text.into(),
            ]);
        }
        rows.push(vec![
            "101".into(),
            "2026-10-18".into(),
            String::new(),
            "前は前向き".into(),
        ]);
        rows.push(vec![
            "107".into(),
            "2026-10-19".into(),
            "2026-10-19 10:00".into(),
            "継続".into(),
        ]);
        rows.push(vec![
            "107".into(),
            "2026-10-19".into(),
            "2026-10-19 11:00".into(),
            "なし".into(),
        ]);
        sheets.mtg = sheet(
            &["deal_id", "開催日", "開催日時(JST)", "前向きシグナル"],
            &rows,
        );
        assert_eq!(
            positives(&sheets, today),
            [("103".into(), "継続する".into())].into_iter().collect()
        );
    }
    #[test]
    fn sort_by_signal_count_then_expiration_keep_risk_flags() {
        let rows = vec![
            json!({"deal_id":"101","days_left":10,"flags":["満了まで60日以内"]}),
            json!({"deal_id":"102","days_left":5}),
            json!({"deal_id":"103","days_left":90,"cpa":5,"cpa_band_median":10}),
        ];
        let apps = ["101", "102", "103"]
            .map(|id| (id.into(), (0, 1)))
            .into_iter()
            .collect();
        let output = good_rows(rows, &apps, &BTreeMap::new());
        assert_eq!(
            output
                .iter()
                .map(|r| r["deal_id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["103", "102", "101"]
        );
        assert_eq!(output[2]["flags"], json!(["満了まで60日以内"]));
    }
}
