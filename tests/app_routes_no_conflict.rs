//! `build_app()` を実際に呼んで、ルートの重複で起動できなくなることを防ぐ
//!
//! 2026-09-21 追加。
//!
//! ------------------------------------------------------------------
//! なぜ要るか
//! ------------------------------------------------------------------
//! **`cargo test` が全部通っても、サーバが起動しないことがある。**
//! axum は同じパスを2度登録すると `Router::merge` / `Router::route` の時点で
//! panic するが、それは `build_app()` を通らないと起きない。
//! 各ハンドラのユニットテストは自分の `router()` しか見ないので、
//! **別のモジュールと同じパスを取り合っていても気づけない**。
//!
//! 実害の記録: マージで同じルートが2行残り、本番が 21時間出なかった。
//!
//! ここでは本物の `build_app()` をそのまま呼ぶ。panic すればテストが落ちる。
//!
//! ------------------------------------------------------------------
//! AppState について
//! ------------------------------------------------------------------
//! DB も Turso も監査も `Option` なので、**全部 `None` で組める**。
//! ルートの重複はデータに関係なく `Router` の組み立てだけで決まるので、
//! 重い依存を用意する必要はない。

use std::sync::Arc;

use rust_dashboard::auth::session::RateLimiter;
use rust_dashboard::config::AppConfig;
use rust_dashboard::db::cache::AppCache;
use rust_dashboard::{build_app, AppState};

fn bare_state() -> Arc<AppState> {
    let config = AppConfig::from_env();
    let cache = AppCache::new(config.cache_ttl_secs, config.cache_max_entries);
    let rate_limiter = RateLimiter::new(
        config.rate_limit_max_attempts,
        config.rate_limit_lockout_secs,
    );
    Arc::new(AppState {
        config,
        hw_db: None,
        indeed_db: None,
        turso_db: None,
        salesnow_db: None,
        scout_db: None,
        cache,
        rate_limiter,
        company_geo_cache: None,
        audit: None,
        google_oidc: None,
        crm_hubspot: None,
        hubspot: None,
    })
}

/// 同じパスを2つのルータが登録していたら、ここで panic して落ちる。
#[test]
fn build_appがルートの重複で落ちない() {
    let _router = build_app(bare_state());
}

/// コンサルダッシュボードのパスが、実際に `build_app()` の中に入っていること。
///
/// 重複していないことと、**そもそも配線されていること**は別。
/// `.merge()` を書き忘れても上のテストは通ってしまう。
///
/// 🔴 `protected_routes` は最後に `route_layer(auth_middleware)` を当てているので、
/// 未ログインだと 303（/login へのリダイレクト）になる。
/// **404 でなければ配線されている**、という見方をする。
#[tokio::test]
async fn コンサルダッシュボードのパスが配線されている() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let app = build_app(bare_state());
    for path in [
        "/consulting",
        "/api/consulting/focus",
        "/api/consulting/renewal",
        "/api/consulting/customer",
        "/api/consulting/headquarters",
        "/api/consulting/mtg-quality",
        "/api/consulting/phone",
        "/api/consulting/rampup",
        "/api/consulting/outcome",
        "/api/consulting/data-quality",
        "/api/consulting/contact-trend",
        "/api/consulting/deal-detail",
        // 2026-09-29 段B。満了と継続（09 の 5）
        "/api/consulting/renewal-pipe",
    ] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("リクエストを組めない"),
            )
            .await
            .expect("ルータが応答しない");
        assert_ne!(
            res.status(),
            StatusCode::NOT_FOUND,
            "{path} が 404。build_app() に配線されていない\
（src/lib.rs の protected_routes に .merge() を足したか確認）"
        );
    }
}

/// 架電クオリティと営業KPI のパスも生きていること。
///
/// コンサルを足したせいで既存の画面が消えていないか（同じパスを取り合って
/// 片方が負けていないか）を見る。
#[tokio::test]
async fn 既存の画面のパスが消えていない() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let app = build_app(bare_state());
    for path in [
        "/call-quality",
        "/api/call-quality/tabs",
        "/api/call-quality/overview",
        "/sales-kpi",
        "/api/sales-kpi/data",
    ] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("リクエストを組めない"),
            )
            .await
            .expect("ルータが応答しない");
        assert_ne!(
            res.status(),
            StatusCode::NOT_FOUND,
            "{path} が 404。コンサルを足したときに既存の画面を消していないか確認"
        );
    }
}

/// 🔴 コンサルダッシュボードが**認証の内側**に入っていること。
///
/// `protected_routes` に `.merge()` するのを間違えて外側に置くと、
/// **顧客ごとの契約金額が誰でも見られる**ことになる。
/// 未ログインで 303（`/login` へのリダイレクト）になることで確かめる。
/// 200 が返ったら、認証の外に出ている。
#[tokio::test]
async fn コンサルダッシュボードは認証の内側にある() {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    let app = build_app(bare_state());
    for path in [
        "/consulting",
        "/api/consulting/focus",
        "/api/consulting/customer",
        "/api/consulting/contact-trend",
        // 2026-09-26 追加。案件ごとの電話の要約・MTG の中身を返す
        "/api/consulting/deal-detail",
        "/api/consulting/deal-detail?deal_id=1",
        // 2026-09-29 段B。取引ごとの金額と、会社全体の満了する金額を返す
        "/api/consulting/renewal-pipe",
    ] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("リクエストを組めない"),
            )
            .await
            .expect("ルータが応答しない");
        assert_eq!(
            res.status(),
            StatusCode::SEE_OTHER,
            "{path} が {} を返した。未ログインなら 303 で /login へ飛ぶはず。200 なら認証の外に出ている（protected_routes の .route_layer より前に merge しているか確認）",
            res.status()
        );
    }
}

// ================================================================ 画面から辿れるか

/// 🔴 **ルートが生きていることと、画面から辿れることは別。**
///
/// 2026-09-21 の実害: `/consulting` は 303 を返していた（＝配線済み）のに、
/// **既存レイアウトにリンクが無かった**ので、画面を見ている人には
/// 存在しないのと同じだった。URL を直接叩けば出る、では使われない。
///
/// 2026-09-30 から、ナビの項目はテンプレートに直書きせず `src/handlers/nav.rs` の
/// `NAV_DEFS` から Rust が組み立てて `{{NAV_MENU}}` に差し込む (React の `/api/nav` と
/// 同じ定義)。ここでは `AppState` 無しで組める `render_menu()` の出力を見る。
/// 環境変数で出し分ける項目 (キーワード需要 / 求人票作成) は無い前提 (`NavFeatures::default()`)。
/// **リンクが書かれているか**だけを見る。
#[test]
fn 既存の画面からコンサルへ行ける() {
    use rust_dashboard::handlers::nav::{nav_items, render_menu, MenuHost, NavFeatures, NAV_DEFS};
    let tpl = include_str!("../templates/dashboard_inline.html");
    assert!(
        tpl.contains("{{NAV_MENU}}"),
        "templates/dashboard_inline.html にナビの差し込み口 {{{{NAV_MENU}}}} が無い"
    );
    let nav = render_menu(
        &nav_items(NAV_DEFS, &NavFeatures::default()),
        MenuHost::Shell,
    );
    assert!(
        nav.contains(r#"href="/consulting""#),
        "旧シェルのナビ (handlers::nav::NAV_DEFS) に /consulting へのリンクが無い。\
ルートが生きていても、画面から辿れなければ存在しないのと同じ: {nav}"
    );
    // 先例が消えていないことも一緒に見る（並びごと消える事故を捕まえる）
    assert!(
        nav.contains(r#"href="/sales-kpi""#),
        "旧シェルのナビから /sales-kpi のリンクが消えている: {nav}"
    );

    // 🔴 ラベルも固定する（2026-09-21 ユーザー指定「営業KPIの隣にコンサルKPI」）。
    //    リンクだけ見ていると、文言が英語や内部IDに変わっても気づけない。
    assert!(
        nav.contains("コンサルKPI"),
        "ナビのラベルが「コンサルKPI」でない。営業KPI の隣に並べる文言として指定されている"
    );
    assert!(
        nav.contains("営業KPI"),
        "ナビから「営業KPI」のラベルが消えている"
    );
    // 並びも固定する: 営業KPI のすぐ後ろにコンサルKPI、その次に前の画面
    let hrefs: Vec<&str> = nav
        .split(r#"href=""#)
        .skip(1)
        .filter_map(|s| s.split('"').next())
        .collect();
    let sales = hrefs.iter().position(|h| *h == "/sales-kpi").unwrap();
    assert_eq!(
        hrefs.get(sales + 1..sales + 3),
        Some(["/app/consulting-v2", "/consulting"].as_slice()),
        "営業KPI の隣 (後ろ) にコンサルKPI が無い: {nav}"
    );
}

/// 行きっぱなしで戻れないと使えない。
#[test]
fn コンサルから既存の画面へ戻れる() {
    let page = include_str!("../templates/tabs/cs_dashboard.html");
    assert!(
        page.contains(r#"href="/""#),
        "templates/tabs/cs_dashboard.html に戻り導線が無い。\
/sales-kpi と同じく「← ダッシュボードへ戻る」を置くこと"
    );
}

/// 🔴 画面の JS が壊れていると、**どのテストにも引っかからずに無言で死ぬ**。
///
/// 2026-09-21 の実害: テンプレートの JS に構文エラーが1つあり、`<script>` 全体が
/// 実行されなかった。API は1本も呼ばれず画面は空。それでも
///   - `cargo test` は 3,393 件すべて通る（Rust 側は無関係）
///   - `curl` で `/api/consulting/*` は 200（サーバは正常）
///   - `/consulting` も 200（HTML は出ている）
/// だったので、どの確認にも掛からなかった。
///
/// 原因は JS の文字列に `\\"` と書いたこと。JS では `\` が
/// バックスラッシュ1つになるので、次の `"` で文字列が終わってしまう。
///
/// ここでは**その1パターンだけ**を見る。構文そのものの検査は Rust からは
/// できないので、`tests/consulting_page_js.js`（Node）が担当する。
/// こちらは cargo test で毎回走る安い見張り。
#[test]
fn 画面のjsに文字列を壊すエスケープが無い() {
    for (name, src) in [(
        "templates/tabs/cs_dashboard.html",
        include_str!("../templates/tabs/cs_dashboard.html"),
    )] {
        let bad: Vec<(usize, &str)> = src
            .lines()
            .enumerate()
            .filter(|(_, l)| l.contains("\\\\\""))
            .map(|(i, l)| (i + 1, l.trim()))
            .collect();
        assert!(
            bad.is_empty(),
            "{name} の JS に `\\\\\"` がある。JS では文字列がそこで終わってしまい、\
<script> 全体が動かなくなる。HTML 属性を書きたいなら外側をシングルクォートにすること。\n{:?}",
            bad
        );
    }
}

/// 🔴 この画面は毎朝見るもの。**「このデータはいつのものか」が出ていること。**
///
/// `meta.today` は計算に使った基準日で、シートを作り直した日時とは**別物**。
/// シートは手で作り直しているので、基準日だけ今日になっていて中身は何日も前、
/// ということが起きる。画面が作成日時を出さなくなったらここで落ちる。
#[test]
fn 画面にデータの作成日時が出る() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html")
        .expect("templates/tabs/cs_dashboard.html が読めない");
    for needle in [
        "generated_at",                         // シートを作り直した時刻
        "source_as_of",                         // 🔴 元データを落とした時刻。作成時刻とは別物
        "source_age_days",                      // 何日前のデータか
        "cs-fresh",                             // 出す場所
        "setFresh",                             // 出す処理
        "このデータがいつのものか分かりません", // 取れなかったときに嘘をつかない
    ] {
        assert!(html.contains(needle), "画面から「{needle}」が消えている");
    }
}

/// ②の担当者名から③へ辿れること。
#[test]
fn コンサルタント一覧から案件の立ち位置へ辿れる() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    assert!(html.contains("drillToBoard"), "②→③の関数が無い");
    assert!(html.contains("a.drill"), "担当者名にリンクが張られていない");
    assert!(
        html.contains("boardFilter = { consultant: name"),
        "③へ飛んだときに担当で絞られていない"
    );
}

/// 🔴 **絞ったら「◯件中 N件を表示」を必ず出す。**
/// 絞ったことを忘れて「全件がこう見える」と読み違えるのを防ぐため。
#[test]
fn 案件の立ち位置は絞り込みの件数を出す() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    for needle in [
        "bf-consultant", // 担当
        "bf-flag",       // 名札
        "bf-expiry",     // 満了までの期間
        "bf-q",          // 案件名の部分一致
        "bf-clear",      // 外す
        "board-count",
        " 件中 ",
        "を表示",
    ] {
        assert!(
            html.contains(needle),
            "③の絞り込みから「{needle}」が消えている"
        );
    }
}

// ================================================================ 見た目の決まりごと

/// 画面の `<style>` から `--<名前>: #rrggbb` を拾う。
/// OS によらず明るい配色を使う。暗い配色の再追加も検出する。
fn tokens(html: &str) -> std::collections::HashMap<String, String> {
    let css = html
        .split_once("<style>")
        .and_then(|(_, r)| r.split_once("</style>"))
        .map(|(c, _)| c)
        .expect("style が無い");
    // `:root{` で始まるブロックを順に拾う
    let mut blocks = Vec::new();
    let mut rest = css;
    while let Some(i) = rest.find(":root") {
        let after = &rest[i..];
        if let Some(s) = after.find('{') {
            let mut depth = 0i32;
            let mut end = 0usize;
            for (j, ch) in after[s..].char_indices() {
                if ch == '{' {
                    depth += 1;
                } else if ch == '}' {
                    depth -= 1;
                    if depth == 0 {
                        end = s + j;
                        break;
                    }
                }
            }
            blocks.push(&after[s..end]);
            rest = &after[end.max(s + 1)..];
        } else {
            break;
        }
    }
    assert_eq!(
        blocks.len(),
        1,
        "常に明るい表示なので配色は1組だけにする（暗い配色を追加していないか確認）"
    );
    assert!(
        css.contains("color-scheme:light;"),
        "入力欄もOSによらず明るい表示にそろえる"
    );
    let block = blocks[0];
    let mut out = std::collections::HashMap::new();
    let mut it = block.split("--");
    it.next();
    for part in it {
        if let Some((name, tail)) = part.split_once(':') {
            let v: String = tail
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_hexdigit() || *c == '#')
                .collect();
            if v.len() == 7 && v.starts_with('#') {
                out.insert(name.trim().to_string(), v);
            }
        }
    }
    out
}

/// sRGB の相対輝度（WCAG の定義そのまま）。
fn luminance(hex: &str) -> f64 {
    let h = hex.trim_start_matches('#');
    let ch = |i: usize| {
        let v = u8::from_str_radix(&h[i..i + 2], 16).expect("16進") as f64 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(0) + 0.7152 * ch(2) + 0.0722 * ch(4)
}

fn contrast(a: &str, b: &str) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// 🔴 **文字のコントラストは 4.5:1 以上。**
///
/// 2026-09-22 に実測したら `--ink-3` が paper の上で **2.86:1**、
/// `--ghost` が **1.98:1** しかなかった。どちらも読ませる文字に使っている
/// （節番号・図の軸ラベル・「値が無い(—)」「記録なし」）。
/// 色を薄くし直したときにここで落ちる。
#[test]
fn 文字のコントラストが足りている() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    // 文字に使うトークン × 背景に使うトークン
    let text = [
        "ink", "ink-2", "ink-3", "ghost", "ai", "hi", "ki", "midori", "murasaki",
    ];
    let bg = ["paper", "panel", "panel-2", "panel-3"];
    let theme = "常に明るい地";
    let t = tokens(&html);
    for f in text {
        let fg = t.get(f).unwrap_or_else(|| panic!("{theme}: --{f} が無い"));
        for b in bg {
            let Some(back) = t.get(b) else { continue };
            let r = contrast(fg, back);
            assert!(
                    r >= 4.5,
                    "{theme}: --{f}({fg}) を --{b}({back}) の上に置くと {r:.2}:1。\
                     文字は 4.5:1 が要る。薄くするなら、その色を文字に使っていないことを先に確かめること"
                );
        }
    }
}

/// 押せる部品の枠は 3:1（WCAG 1.4.11）。
///
/// 表の罫線（`--rule`）まで濃くすると画面が重くなるので、
/// **部品の枠だけ** `--rule-strong` を使う。その値がここで守られる。
#[test]
fn 操作できる部品の枠が見える() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    let theme = "常に明るい地";
    let t = tokens(&html);
    let strong = t
        .get("rule-strong")
        .unwrap_or_else(|| panic!("{theme}: --rule-strong が無い"));
    for b in ["paper", "panel", "panel-2"] {
        let Some(back) = t.get(b) else { continue };
        let r = contrast(strong, back);
        assert!(
            r >= 3.0,
            "{theme}: --rule-strong を --{b} の上に置くと {r:.2}:1（3:1 が要る）"
        );
    }
    assert!(
        html.contains("border:1px solid var(--rule-strong)"),
        "--rule-strong を定義しただけで、部品に当てていない"
    );
}

/// 🔴 **並び替えはキーボードでもできること。**
///
/// `th` の `onclick` だけにしていたせいで、2026-09-22 の実測では
/// **Tab でたどり着けず、Enter でも並び替わらなかった**（tabIndex -1）。
/// `th` の中に `button` を置く形に直した。`th` の onclick に戻すとここで落ちる。
#[test]
fn 並び替えがキーボードでできる() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    assert!(
        html.contains("<button type=\"button\" class=\"sort\""),
        "見出しが button になっていない"
    );
    assert!(
        html.contains("th.sortable button.sort"),
        "button に配線していない（th 側に onclick を付け直していないか）"
    );
    assert!(
        html.contains("th button.sort:focus-visible"),
        "見出しのフォーカスリングが無い"
    );
    assert!(
        html.contains("aria-sort="),
        "いま並んでいる列を読み上げに伝えていない"
    );
    // 読み上げ用の説明（見た目には出ない）
    assert!(
        html.contains("押すとこの列で並び替わります"),
        "並び替えできることが読み上げに伝わらない"
    );
}

/// 押せるところが 24px 未満にならないこと（WCAG 2.2 AA / Target Size Minimum）。
///
/// 担当者名から③へ飛ぶリンクが実測 42.1 x **13px** しかなかった。
#[test]
fn 押せるところが小さすぎない() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    for needle in [
        "a.drill{ display:inline-block; min-height:24px",
        "min-height:28px", // 操作列の select / input / button
        "a.drill:focus-visible",
    ] {
        assert!(
            html.contains(needle),
            "当たり判定の指定「{needle}」が消えている"
        );
    }
}

/// 🔴 **色だけで意味を伝えない。**
///
/// 名札の図は3つの意味を色で分けている。棒の右に分類の言葉も書くので、
/// 色が見分けられなくても、白黒に印刷しても読める。
///
/// 2026-09-29 画面の組み替え 段A（handover 09 の 3章 1）で、今日の図「名札の内訳」を外した（案件一覧の名札の分布と同じ中身）。
/// 名札の色で塗る図は案件一覧の 1 つになったので、「2 つ以上」ではなく「名札の色で塗る図の全部が分類の言葉も書く」で見る。
#[test]
fn 図は色だけで意味を伝えない() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    assert!(
        html.contains("function flagGroup("),
        "名札の分類が1か所にまとまっていない"
    );
    let colored = html.matches("color: flagGroup(").count();
    assert!(
        colored >= 1,
        "名札の色で塗る図が見つからない（見張りが空振りしている）"
    );
    assert!(
        html.matches("note: flagGroup(").count() >= colored,
        "名札の色で塗る図のどれかが、分類の言葉を棒に書いていない"
    );
    assert!(
        html.contains("色が見分けられなくても"),
        "色に頼っていないことが画面に書かれていない"
    );
}

/// いちばん小さい文字が 11px を下回らないこと。
#[test]
fn 小さすぎる文字が無い() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    let css = html
        .split_once("<style>")
        .and_then(|(_, r)| r.split_once("</style>"))
        .map(|(c, _)| c)
        .expect("style");
    let mut small = Vec::new();
    for part in css.split("font-size:").skip(1) {
        let v: String = part
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        if let Ok(px) = v.parse::<f64>() {
            if part[v.len()..].starts_with("px") && px < 11.0 {
                small.push(px);
            }
        }
    }
    assert!(
        small.is_empty(),
        "11px より小さい文字がある: {small:?}。読ませる情報なら 11px 以上にすること"
    );
}

/// 表以外がページ全体を横に流さないこと。
///
/// ③は14列あり、`.scroll` に入れていなかったせいで
/// 1440px 幅のページが 2640px に広がっていた（2026-09-22 実測）。
#[test]
fn 広い表は枠の中でスクロールする() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    for needle in [
        "scroll(boardTable(shown, boardSort,", // ③
        // ① 今日動く先。2026-09-23 に並びを表ごとの状態（todaySort）へ移した（U6: 見出しを
        //    押しても並び替わらなかった）。見ているのは「.scroll に入っているか」で、前と同じ
        "scroll(boardTable(D.rows, todaySort[\"today-tbl\"],",
    ] {
        assert!(
            html.contains(needle),
            "表が .scroll に入っていない: {needle}"
        );
    }
    // 画面の中に px 直書きの幅を持ち込んでいないこと（max-width は可）
    assert!(
        !html.contains("style=\"width:180px\""),
        "固定 px 幅がインラインで残っている"
    );
}

/// 🔴 **画面に出す文章に絵文字を混ぜない。**
///
/// コードの注記に 🔴 を使うのはこの案件の決まりごとだが、
/// それが JSON の文字列や画面の文言に紛れ込むと、実際に赤丸が表示される
/// （2026-09-22 のスクリーンショットで「スコアや確率は出していません」の前に出ていた）。
/// 強調は `<b>` と「読み方」の見出しが担うので、印は要らない。
#[test]
fn 画面に出る文章に絵文字が無い() {
    // 拾うのはコメントでない行だけ。`//` `///` `/*` `*` で始まる行は注記なので見逃す。
    fn displayed(src: &str) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        let mut in_block = false;
        for (i, raw) in src.lines().enumerate() {
            let t = raw.trim_start();
            if t.starts_with("/*") {
                in_block = true;
            }
            let skip =
                in_block || t.starts_with("//") || t.starts_with('*') || t.starts_with("<!--");
            if t.contains("*/") {
                in_block = false;
            }
            if skip {
                continue;
            }
            if raw.chars().any(is_emoji) {
                out.push((i + 1, raw.trim().chars().take(70).collect()));
            }
        }
        out
    }
    fn is_emoji(c: char) -> bool {
        matches!(c as u32,
            0x1F300..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF | 0xFE0F | 0x1F000..=0x1F0FF)
        // ▲▼◯— など、この画面が意味を持たせて使う記号は絵文字ではない（別の範囲）
    }

    for path in [
        "src/handlers/cs_dashboard/routes.rs",
        "templates/tabs/cs_dashboard.html",
    ] {
        let src = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let hits = displayed(&src);
        assert!(
            hits.is_empty(),
            "{path} の画面に出る文字列に絵文字がある:\n{}",
            hits.iter()
                .map(|(n, t)| format!("  {n}行: {t}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}

// ================================================================ 画面の並び

/// 画面の `MENUS` から「メニュー名 → 中の項目」を抜き出す。
///
/// 画面は JS の配列で持っているので、そこを読む。
/// **項目が1つ消えただけで気づけるようにする**のがこのテストの目的。
fn menus(html: &str) -> Vec<(String, Vec<String>)> {
    let body = html
        .split_once("const MENUS = [")
        .expect("MENUS が無い")
        .1
        .split_once("\n];")
        .expect("MENUS の終わりが無い")
        .0;
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if !t.starts_with("{ key:") || !t.contains("label:") {
            continue;
        }
        // 項目の行だけが path: を持つ（API を持たない「定義と検証」も path: null で持つ）。
        // 残りがメニューの行。前はメニューの行を丸数字（no:）で見分けていたが、
        // 番号は 2026-09-28 に画面から外した（UI/UX 改善 S-7）
        if t.contains("path:") {
            out.last_mut()
                .expect("メニューより先に項目が出てきた")
                .1
                .push(take_label(t));
        } else {
            out.push((take_label(t), Vec::new()));
        }
    }
    out
}

/// `label: "…"` の中身を取る。
fn take_label(line: &str) -> String {
    let after = line.split_once("label:").expect("label が無い").1;
    let s = after.split_once('"').expect("開き").1;
    s.split_once('"').expect("閉じ").0.to_string()
}

/// 🔴 メニューの区切りは**3つ**（使う間隔: 毎日 / 調べる / 月1）。増やすときは認知の負荷が上がるので、意図して決めること。
///
/// 2026-09-29 画面の組み替え 段A（handover 09 の 3章・10章）: 前は上のメニュー「案件 / コンサルタント / 集計」＋左のサイドバーの
/// 2 段だった。上のメニューは無くし、左に 1 列で区切りの見出しと画面を並べる。
#[test]
fn メニューの区切りが三つある() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    let m = menus(&html);
    let names: Vec<&str> = m.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        vec!["毎日", "調べる", "月1"],
        "メニューの区切りの顔ぶれが変わっている"
    );
    // 上のメニュー（2 段目の入口）は置かない。1 列で一望できる
    assert!(
        !html.contains(r#"id="cs-menu""#),
        "上のメニュー（#cs-menu）が残っている"
    );
}

/// 🔴 サイドバーの項目が消えていないこと。
///
/// 折りたたみをやめて左に並べたので、**1つ消えても画面上は自然に見えてしまう**。
/// ここで顔ぶれを固定しておく。増やすのは構わないが、消すときは意図的に。
#[test]
fn サイドバーの項目がそろっている() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    let m = menus(&html);
    // 2026-09-29 画面の組み替え 段A（handover 09）: 8 画面の骨組みに、ユーザーの判断（10章⑤）で残す 3 画面
    // （担当者ごとの案件・いま見るべき顧客・電話）を足した 11 画面。残す 3 画面の置き場所も 10章のとおり
    // 2026-10-21 メニュー整理（設計の見直し 5.2）: 左に出すのは 6 項目（毎日 3・調べる 1・月1 2）。
    // 滞留した案件・いま見るべき顧客・電話・記録と数字の信頼度は左から外し、URL（ハッシュ）だけで開ける（`hidden: true`）。
    // この表は画面（ハッシュ）の総数を固定する。外した画面も区切りの中に残る
    let want: &[(&str, &[&str])] = &[
        (
            "毎日",
            &[
                "チームと担当",
                "今日",             // 前の「今日動く先」
                "案件一覧", // 前の「案件そのもの」。滞留・NPS 4以下・沈黙はここのよく使う絞り込み
                "滞留した案件", // 外した（hidden）。URL は残す
                "担当者ごとの案件", // 10章⑤: 残す（hidden）
                // 2026-09-26 追加。取引1件の MTG・電話（要約つき）・交代を時系列で。表の案件名から来る
                "案件の詳細",
            ],
        ),
        (
            "調べる",
            &[
                "顧客",             // 前の「継続を追いかける」「法人番号で見る」
                "いま見るべき顧客", // 外した（hidden）。4 つの図はこの URL にだけ残る
                "電話", // 外した（hidden）。沈黙は案件一覧の絞り込み、到達と日数の図は成果と継続の節
            ],
        ),
        (
            "月1",
            &[
                "満了と継続",         // 「調べる」から移した
                "成果と継続",         // 記録と数字・担当の交代・電話の到達を節として含む
                "記録と数字の信頼度", // 外した（hidden）。ヘッダの「色と印の意味」リンクの行き先
            ],
        ),
    ];
    assert_eq!(m.len(), want.len(), "区切りの数が違う");
    // 🔴 画面は全部で12（2026-09-29 に 17 → 11、2026-10-20 に滞留した案件を足して 12）。増やす・減らすときはここも意図して直す
    let total: usize = m.iter().map(|(_, v)| v.len()).sum();
    assert_eq!(total, 12, "メニューの画面の数が 12 でない");
    for ((got_name, got_views), (want_name, want_views)) in m.iter().zip(want) {
        assert_eq!(got_name, want_name);
        let got: Vec<&str> = got_views.iter().map(|x| x.as_str()).collect();
        assert_eq!(got, *want_views, "「{want_name}」の中の項目が変わっている");
    }
}

/// 開いたら「チームと担当」が出ること。
///
/// 既定は「先頭のメニューの、先頭の項目」。並び順を変えると既定も変わるので、
/// 両方をここで見張る。
#[test]
fn 開いたときの既定がチームと担当() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    let m = menus(&html);
    assert_eq!(m[0].0, "毎日", "先頭の区切りが「毎日」でない");
    assert_eq!(
        m[0].1[0], "チームと担当",
        "「毎日」の先頭が「チームと担当」でない"
    );
    // URL に何も無いときの戻り値
    assert!(
        html.contains(r#"return { menu: "deal", view: "team" };"#),
        "URL が空のときの行き先が「毎日 → チームと担当」でない"
    );
    // 先頭の項目を既定として開く実装が残っていること
    assert!(
        html.contains("|| m.views[0]"),
        "項目を省いたときに先頭を開く作りが無い"
    );
}

/// 🔴 左の項目名の後ろの番号（「今日動く先 1」）と上のメニューの丸数字（①②③）を出さないこと。
///
/// 番号は件数に見え（400px では次の項目とくっついていた）、体系が2つあって本文は名前で
/// 参照する方針（goLink）と揃わなかった（2026-09-28 UI/UX 改善 S-7、handover 08）。
/// 上のメニューを押したときは、そのメニューで最後に開いた項目へ戻る（`lastView`）。
#[test]
fn サイドバーと上のメニューに番号を出さない() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    let js = html.split_once("<script>").map(|(_, r)| r).unwrap_or(&html);
    assert!(
        !js.contains(r#"<span class="n" aria-hidden="true">"#),
        "左の項目名の後ろに番号（.n）が残っている"
    );
    assert!(
        !js.contains(r#"'<span class="no">' + m.no"#),
        "上のメニューに丸数字（m.no）が残っている"
    );
    // MENUS に丸数字の欄（no:）を持たせない（画面に出ないものを持たない）
    let menus = js
        .split_once("const MENUS = [")
        .and_then(|(_, r)| r.split_once("\n];"))
        .map(|(m, _)| m)
        .expect("MENUS");
    assert!(!menus.contains(" no: "), "MENUS に no: が残っている");
    // 上のメニューは最後に開いた項目へ戻す。項目を省いたときの既定（先頭）は残す
    assert!(
        html.contains("viewOf(m.key, lastView[m.key]) || m.views[0]"),
        "上のメニューが最後に開いた項目へ戻る作り（lastView）が無い"
    );
}

/// 折りたたみ（details/summary）で中身を隠していないこと。
///
/// 左に並べれば一望できるので、箱に入れる理由が無くなった。
#[test]
fn 集計を折りたたみに隠していない() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    assert!(
        !html.contains("details class=\"study\""),
        "調査の折りたたみが残っている"
    );
    assert!(
        !html.contains("function renderStudy"),
        "古い⑤の描画が残っている"
    );
    // 開いたときだけ取りに行く作りは維持する
    assert!(
        html.contains("if (!v.path) {"),
        "API を持たない項目の扱いが無い（全部まとめて取りに行っていないか）"
    );
}

/// サイドバーがキーボードでたどれて、いまどこかが読み上げに伝わること。
#[test]
fn サイドバーがキーボードでたどれる() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    for needle in [
        "<nav class=\"side\"", // nav 要素
        "aria-label=\"画面の切り替え\"",
        "aria-current=\"page\"",      // いまどこにいるか
        ".side button:focus-visible", // フォーカスリング
    ] {
        assert!(
            html.contains(needle),
            "サイドバーから「{needle}」が消えている"
        );
    }
    // 🔴 fixed で本文に重ねない。sticky なら列の中に居座るだけで重ならない
    assert!(
        html.contains(".side{ position:sticky;"),
        "サイドバーが sticky でない（fixed にすると本文に重なる）"
    );
    assert!(
        !html.contains(".side{ position:fixed"),
        "サイドバーが fixed になっている"
    );
    // 狭い画面で消さない
    assert!(
        html.contains("@media (max-width:900px){"),
        "狭い画面での振る舞いが決まっていない"
    );
}

/// 見ている場所が URL に残ること（共有と戻るボタンのため）。
///
/// 🔴 画面の中の移動は**履歴に積む**（`pushState`）。2026-09-23 まで `replaceState` だけで、
/// 何回移動しても履歴が増えず、戻るで画面そのものから出ていた（レビュー U5、実機で確認）。
/// `replaceState` は開いた直後の位置合わせと、戻る・進むで来たときだけに使う。
/// 積んだ履歴を戻るときは `popstate` が来る（`hashchange` は来ないことがある）ので両方を受ける。
/// 動き（2回移動で2件積む・戻るで積み直さない）は tests/consulting_page_js.js の U5 が見る。
#[test]
fn 見ている場所がurlに残る() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    assert!(
        html.contains("history.pushState"),
        "画面の中の移動を履歴に積んでいない（戻るで画面から出てしまう）"
    );
    assert!(
        html.contains("history.replaceState"),
        "開いた直後の位置合わせで URL を更新していない"
    );
    assert!(
        html.contains("addEventListener(\"popstate\""),
        "戻るボタン（popstate）に追従していない"
    );
    assert!(html.contains("hashchange"), "戻るボタンに追従していない");
    assert!(
        html.contains("function fromHash("),
        "URL から位置を決めていない"
    );
}

/// 担当の交代の一覧が、新しい指標を作らずに並べているだけであること。
#[test]
fn 担当の交代は記録を並べるだけ() {
    let rs = std::fs::read_to_string("src/handlers/cs_dashboard/routes.rs").expect("routes");
    assert!(
        rs.contains("pub fn build_handover("),
        "担当の交代の組み立てが無い"
    );
    assert!(
        rs.contains("/api/consulting/handover"),
        "担当の交代のパスが配線されていない"
    );
    // 🔴 from / to でまとめない（伏字が連番なので、まとめると処理が素通りする）
    assert!(
        !rs.contains("hv.get(r, \"from\")).or_insert") && !rs.contains("entry(hv.get(r, \"from\")"),
        "from / to でまとめている。拠点キー・担当者・ホスト氏名と同じ穴"
    );
}

/// 🔴 本部アプローチは**法人の粒度**なので、単独の画面（メニューの項目）にしない。
/// 2026-09-29 の組み替え（09 の 4 章）で「成果と継続」の節（rs-hq）へ移し、束（/api/consulting/results の headquarters）から描く。
/// 2026-09-30 に顧客の画面の後読み（hqSection / wireHq が /api/consulting/headquarters を別に取る）を消したので、
/// 前の「法人の画面から取りに行く」の確かめを、今の置き場（rs-hq）を確かめる形に移した（緩めていない）
#[test]
fn 本部アプローチが成果と継続の節にある() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    let rs = std::fs::read_to_string("src/handlers/cs_dashboard/routes.rs").expect("routes");
    let m = menus(&html);
    for (label, views) in &m {
        assert!(
            !views.iter().any(|x| x == "本部アプローチ"),
            "本部アプローチが単独の画面として {label} に残っている"
        );
    }
    let monthly: Vec<&str> = m[2].1.iter().map(|x| x.as_str()).collect();
    assert!(
        monthly.contains(&"成果と継続"),
        "置き場の「成果と継続」がメニューに無い: {monthly:?}"
    );
    // 成果と継続の本文に節（rs-hq）を置き、束の headquarters を描く。サーバの束に headquarters が入っている
    assert!(
        html.contains("\"rs-hq\") + renderHq(D.headquarters)"),
        "成果と継続に本部アプローチの節（rs-hq）が無い"
    );
    assert!(
        rs.contains("\"headquarters\": build_headquarters(sheets, today)"),
        "成果と継続の束（build_results）に本部アプローチが入っていない"
    );
    // 別に取りに行かない（束の中から描く。後読みの部品は消した）
    assert!(
        !html.contains("fetch(\"/api/consulting/headquarters\"")
            && !html.contains("function wireHq(")
            && !html.contains("function hqSection("),
        "本部アプローチを別に取りに行く後読みが残っている"
    );
    // 顧客（法人の画面）からは黙って消さず、成果と継続の節へのリンクを置く
    assert!(
        html.contains("hashFor(\"results\", { at: \"rs-hq\" })"),
        "顧客の画面から本部アプローチ（rs-hq）への行き先が無い"
    );
    assert!(
        html.contains("他の法人と比べる"),
        "本部アプローチの節が無い"
    );
    assert!(
        html.contains("function renderHq("),
        "本部アプローチの描画が消えている"
    );
}

/// 🔴 法人の画面は**チェックで案件を出し入れ**でき、**画面の全部が追従する**こと。
///
/// どこか1つでも全件のまま残ると、画面の中で数字が食い違う。
#[test]
fn 法人の画面は選んだ案件に全部が追従する() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    for needle in [
        "function custFilter(",
        "hj-pick",
        "hj-all",
        "hj-none",
        "hj-count",
        " 件中 ",
        "案件が1つも選ばれていません",
    ] {
        assert!(
            html.contains(needle),
            "法人の画面から「{needle}」が消えている"
        );
    }
    assert!(
        html.contains("houjinPick[id] = true;"),
        "既定で全部にチェックが入っていない"
    );
    // 図・表・KPI・合計を1か所でまとめて絞る。ここが漏れると画面の中で数字が食い違う
    for needle in [
        "deals: ds,",
        "monthly: (D.monthly",
        "cpa3: (D.cpa3",
        "funnel: {",
        "customer: D.customer &&",
    ] {
        assert!(
            html.contains(needle),
            "custFilter が「{needle}」を絞っていない"
        );
    }
}

/// 図は「案件ごと」と「全体」の両方を出すこと。切り替えではなく両方。
#[test]
fn 法人の画面は案件ごとと全体の両方を出す() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    assert!(
        html.contains("案件ごとの採用数の推移"),
        "案件ごとの図が無い"
    );
    assert!(html.contains("全体（選んだ案件の合算）"), "全体の図が無い");
    assert!(
        html.contains("LTV の推移（契約金額の累計）"),
        "LTV の推移が無い"
    );
    assert!(
        html.contains("<b>拠点をまたいで1本にしていません。</b>"),
        "拠点をまたいでいないことが図に書かれていない"
    );
    assert!(
        html.contains("<b>これは合算です。</b>") && html.contains("<b>これも合算です。</b>"),
        "合算であることが図に書かれていない"
    );
}

/// どちらの粒度で見ているかが画面に出ていること。取り違えると数字の意味が変わる。
#[test]
fn 粒度が画面に書いてある() {
    let html = std::fs::read_to_string("templates/tabs/cs_dashboard.html").expect("テンプレート");
    // 2026-09-29 に「継続を追いかける」「法人番号で見る」を「顧客」の1画面にした。粒度は画面の中の節の見出し
    // （「事業所」＝拠点1つ / 「法人」＝拠点をまたぐ）と、それぞれの節の1文で明示する
    assert!(
        html.contains(r#"sec("事業所", "事業所（拠点1つ）の契約・MTG", "cust-site")"#),
        "事業所（拠点1つ）の節の見出しが無い"
    );
    // 2026-10-21 事業所の節は案件管理「法人」へのリンクにした（契約ごとの図・MTG の履歴は二重だったので外した）
    assert!(
        html.contains("/app/job-copy?view=houjin&houjin=") && html.contains("&houjin_site="),
        "事業所の節から案件管理「法人」の拠点を開くリンクが無い"
    );
    assert!(
        html.contains(r#"sec("法人", "拠点をまたいだ図（この法人の全拠点）", "cust-houjin")"#),
        "法人（拠点をまたぐ）の節の見出しが無い"
    );
    assert!(
        !html.contains("ここから下は拠点をまたいで並べています"),
        "削除した法人の説明箱が残っている"
    );
}

/// 🔴 React 画面のシェル `/app/{screen}` (2026-09-29, Phase 0-3) が**認証の内側**にあること。
///
/// 未ログインなら既存の画面と同じく 303 で `/login` へ飛ぶ。
/// 画面名の検査 (404) より認証が先に効くので、不正な名前でも 303 になる
/// (ルートに当たらない `/app/` は 404)。
#[tokio::test]
async fn react画面のシェルは認証の内側にある() {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    let app = build_app(bare_state());
    // /api/app/ping (Phase 0-4) も同じく認証の内側。
    for path in ["/app/dummy", "/app/unknown", "/api/app/ping"] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("リクエストを組めない"),
            )
            .await
            .expect("ルータが応答しない");
        assert_eq!(
            res.status(),
            StatusCode::SEE_OTHER,
            "{path} が {} を返した。未ログインなら 303 のはず",
            res.status()
        );
        assert_eq!(
            res.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/login"),
            "{path} のリダイレクト先が /login でない"
        );
    }
}

// ================================================================ W8: admin / my の React 化 (2026-09-29)

/// 🔴 `/api/admin/*` `/api/my/*` `/app/admin` `/app/my` が配線され、かつ認証の内側にあること。
///
/// `/api/admin/*` は admin_routes (require_admin の内側)、`/api/my/*` は protected_routes に
/// 追記した。未ログインで 303 → /login なら「配線済み かつ 認証の内側」。
/// 200 なら認証の外、404 なら配線漏れ。
#[tokio::test]
async fn w8のadminとmyのjsonと画面は認証の内側にある() {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    let app = build_app(bare_state());
    for path in [
        "/api/admin/users",
        "/api/admin/users/acc-1",
        "/api/admin/login-failures",
        "/api/admin/usage?days=30",
        "/api/my/profile",
        "/api/my/activity",
        "/app/admin",
        "/app/my",
    ] {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .body(Body::empty())
                    .expect("リクエストを組めない"),
            )
            .await
            .expect("ルータが応答しない");
        assert_eq!(
            res.status(),
            StatusCode::SEE_OTHER,
            "{path} が {} を返した。未ログインなら 303 のはず (404 なら配線漏れ、200 なら認証の外)",
            res.status()
        );
        assert_eq!(
            res.headers()
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok()),
            Some("/login"),
            "{path} のリダイレクト先が /login でない"
        );
    }
    // POST /api/my/profile も同じ (書き込みは旧 /my/profile と同じ経路)。
    // Origin が無い書き込みは認証より前の CSRF 検査で 403 になるので、ブラウザと同じく Origin を付ける。
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/my/profile")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ORIGIN, "http://localhost:8080")
                .body(Body::from("{}"))
                .expect("リクエストを組めない"),
        )
        .await
        .expect("ルータが応答しない");
    assert_eq!(
        res.status(),
        StatusCode::SEE_OTHER,
        "POST /api/my/profile が認証の外にある"
    );
}
