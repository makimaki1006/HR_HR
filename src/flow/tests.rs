//! 決まりの表・判定の試験。値はすべて架空 (取引名・担当者・メールは作ったもの)。

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone};

use super::detect::{
    detect, jst, parse_hubspot_time, sort_tasks, BusinessCalendar, DetectCtx, FlowRecord,
    OwnerInfo, RuleOutput,
};
use super::rules::{
    parse_confirmed_roles, resolve, Assignee, FlowConfig, PipelineDef, Pipelines, ResolvedRule,
    DEFAULT_RULES_JSON, HOLDER,
};
use super::{AssigneeSource, FlowObjectType, FlowTask};
use crate::crm::apo_judge::trial::{ApoTrial, Trials};

const NOU: &str = "21596025";
const BPO: &str = "753186575";
const SHO: &str = "21724969";
const KEI: &str = "22417753";
const APP: &str = "t_3c8f8179ebedb62c890f1cf2c73ff9c8";

fn pipe(id: &str, label: &str, stages: &[(&str, &str)]) -> PipelineDef {
    PipelineDef {
        id: id.into(),
        label: label.into(),
        stages: stages
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
    }
}

/// パイプライン定義の見本。表示名は本物の HubSpot と同じ (2026-12-30 に確かめた)。
/// 公開の src に無い ID (計上済み・MF計上済み) は作った値
pub(super) fn pipelines() -> Pipelines {
    Pipelines {
        deals: vec![
            pipe(
                BPO,
                "bpo_リクロジ",
                &[
                    ("1095387442", "未済"),
                    ("1095457875", "アポ日確定"),
                    ("1325086466", "商談実施処理"),
                    ("1330563334", "商談未実施処理"),
                    ("1095457877", "案件差戻"),
                    ("1274330477", "番号検索依頼中"),
                    ("1448079987", "SV依頼案件"),
                    ("1319310149", "日程確保"),
                    ("1095387443", "不通"),
                    ("1095387445", "不在"),
                    ("1325087324", "ニーズあり（無料）"),
                    ("1095387448", "ニーズあり（有料）"),
                    ("1095387444", "受付ブロック"),
                    ("1095387446", "担当者ブロック"),
                    ("1095387447", "ニーズなし"),
                    ("1325087323", "ニーズなし（2）"),
                    ("1409897995", "成果報酬のみ"),
                ],
            ),
            pipe(
                "default",
                "リクロジ受注管理_アポ前",
                &[
                    ("appointmentscheduled", "未済"),
                    ("presentationscheduled", "受付ブロック"),
                    ("decisionmakerboughtin", "担当者不在"),
                    ("closedwon", "担当者接触/担当者ブロック"),
                    ("122445644", "担当者_有料サービス利用経験ナシ"),
                    ("122445645", "担当者_有料サービス利用経験アリ"),
                    ("1435377571", "決定者_有料サービス利用経験ナシ"),
                    ("1435377572", "決定者_有料サービス利用経験アリ"),
                    ("1435440973", "決裁者_有料サービス利用経験ナシ"),
                    ("1435376679", "決裁者_有料サービス利用経験アリ"),
                    ("1332175104", "日程確保済み"),
                    ("1366400580", "アポヨミ"),
                    ("qualifiedtobuy", "TEL_不通"),
                    ("1387263026", "成果報酬のみ"),
                    ("1430705153", "パート募集のみ"),
                    ("1404735259", "ターゲット外"),
                    ("973220404", "本社一括管理"),
                ],
            ),
            pipe(
                "681393283",
                "リクロジエージェント",
                &[
                    ("1016664325", "旧ステージ　TEL_未済"),
                    ("1025335864", "旧ステージ　TEL_未済(30名未満)"),
                    ("4766234337", "未済"),
                    ("4766234338", "未済＿エリア外"),
                    ("4766327532", "開拓ヨミ"),
                    ("4766327533", "アポ確定"),
                    ("4766327534", "開拓合意"),
                    ("4766373573", "商談済｜検討中"),
                    ("4766373572", "アポ再調整"),
                    ("4766236380", "契約締結"),
                    ("4766327521", "担当者不在"),
                    ("4766373576", "不通"),
                    ("4766327520", "受付ブロック"),
                    ("4766223073", "担当者ブロック"),
                    ("1025346955", "旧ステージ　受付ブロック"),
                    ("1025346956", "旧ステージ　担当者ブロック"),
                    ("1031941508", "旧ステージ　ニーズなし"),
                    ("1025314205", "旧ステージ　不通"),
                    ("1016858793", "旧ステージ　再調整"),
                    ("1053920383", "旧ステージ　長期交渉先"),
                    ("998359423", "旧ステージ　Dヨミ"),
                    ("4766223074", "停止先1"),
                    ("4766223075", "停止先2"),
                    ("4766327530", "停止先3"),
                    ("4766327531", "停止先4"),
                    ("4766373577", "ターゲット外"),
                    ("4766373578", "本社一括"),
                    ("1025346953", "旧ステージ　TEL_本社一括"),
                    ("1031941506", "旧ステージ　成果報酬のみ"),
                    ("1031941509", "旧ステージ　ニーズなし（2）"),
                    ("1025346954", "旧ステージ　担当者不在"),
                    ("1031941507", "旧ステージ　可能性あり"),
                    ("1025314206", "旧ステージ　TEL_アポ確定"),
                    ("1031941510", "旧ステージ　ニーズあり"),
                    ("1031941511", "旧ステージ　ニーズあり（2）"),
                    ("998359424", "旧ステージ　Cヨミ"),
                    ("998359425", "旧ステージ　Bヨミ"),
                    ("998359426", "旧ステージ　Aヨミ"),
                ],
            ),
            pipe(
                "741140824",
                "リクロジバイト＿計上",
                &[
                    ("1078254418", "1次チェック中"),
                    ("1078254419", "計上待ち"),
                    ("1078254420", "差戻し"),
                ],
            ),
            pipe(
                SHO,
                "リクロジ受注管理_商談",
                &[
                    ("52035886", "アポ日確定"),
                    ("52035887", "進捗確認"),
                    ("52035888", "Dヨミ"),
                    ("52035889", "Cヨミ"),
                    ("52035890", "Bヨミ"),
                    ("52035891", "Aヨミ：90％（契約手続き中）"),
                    ("52017683", "成約"),
                    ("1422048803", "先方都合キャンセル"),
                    ("1422048804", "当社都合キャンセル"),
                ],
            ),
            pipe(
                "62583420",
                "リクロジ_商談済リード",
                &[
                    ("155012220", "T_ターゲット外案件"),
                    ("1422059151", "非価値合意案件"),
                    ("155012221", "D_担当者価値合意案件"),
                    ("155012222", "C_決定者価値合意案件"),
                    ("155012223", "B_決裁者価値合意案件"),
                    ("155012224", "A_決裁者価値合意案件_成約見込み"),
                ],
            ),
            pipe(
                "913508269",
                "新　商談実施済リード",
                &[
                    ("1388087372", "再アプローチの必要なし"),
                    ("1387986832", "担当者到達 提案未実施"),
                    ("1388087375", "担当者到達 提案済"),
                    ("1388087376", "担当者価値合意"),
                    ("1388087377", "決裁者到達"),
                    ("1388087378", "決裁者の価値合意"),
                ],
            ),
            pipe(
                KEI,
                "商談管理_計上",
                &[
                    ("53282375", "1次チェック待ち"),
                    ("53282376", "計上待ち"),
                    ("53282377", "差戻中"),
                    ("53292313", "キャンセル発生"),
                    ("53282380", "キャンセル計上済"),
                    ("900001", "計上済み"),
                    ("900002", "MF計上済み"),
                ],
            ),
            pipe(
                NOU,
                "リクロジ_納品管理",
                crate::consulting_sync::stages::STAGE_LABELS,
            ),
        ],
        applicants: vec![pipe(
            APP,
            "一次対応_BPO",
            &[
                ("1343099551", "未対応"),
                ("1431582290", "架電1"),
                ("1431574804", "架電2"),
                ("1431574805", "架電3"),
                ("1431580509", "架電4"),
                ("1431576654", "約束あり連絡"),
                ("1431589173", "架電5"),
                ("1431589174", "架電6"),
                ("1480130154", "対応開始"),
                ("999", "完了"),
            ],
        )],
    }
}

pub(super) fn config() -> FlowConfig {
    let mut cfg = FlowConfig::default_rules();
    for (role, email) in [
        ("事業部長", "head@example.com"),
        ("マネージャー", "manager@example.com"),
        ("SV", "sv@example.com"),
        ("業務管理部", "ops@example.com"),
        ("経理", "acct@example.com"),
        ("管理", "admin@example.com"),
    ] {
        cfg.roles.insert(role.into(), email.into());
    }
    // 試験の日付より前の日にして、前から残っている分として畳まない (畳み方は別の試験で見る)。
    // 動かし始める日の無い表は古い表として使わないので、空にはしない (D140)
    assert!(cfg.go_live_date.is_some(), "既定の表に動かし始める日がある");
    cfg.go_live_date = NaiveDate::from_ymd_opt(2000, 1, 3);
    cfg
}

fn resolved(cfg: &FlowConfig) -> Vec<ResolvedRule> {
    let (rules, problems) = resolve(cfg, &pipelines());
    assert!(problems.is_empty(), "{problems:?}");
    rules
}

fn owners() -> HashMap<String, OwnerInfo> {
    [
        ("101", "fs1"),
        ("102", "fs2"),
        ("201", "cs1"),
        ("301", "bpo1"),
    ]
    .into_iter()
    .map(|(id, n)| {
        (
            id.to_string(),
            OwnerInfo {
                email: format!("{n}@example.com"),
                name: format!("担当{n}"),
                teams: if n.starts_with("bpo") {
                    vec!["BPO_リクロジ".to_string()]
                } else {
                    Vec::new()
                },
                active: true,
            },
        )
    })
    .collect()
}

pub(super) fn at(s: &str) -> DateTime<FixedOffset> {
    parse_hubspot_time(s).unwrap_or_else(|| panic!("{s}"))
}

/// 水曜日 10:00 (年末年始の休みから離れた日)
pub(super) const NOW: &str = "2026-12-16T10:00:00+09:00";

fn rec(id: &str, pipeline: &str, stage: &str, props: &[(&str, &str)]) -> FlowRecord {
    FlowRecord {
        id: id.into(),
        title: format!("架空取引{id}"),
        pipeline: pipeline.into(),
        stage: stage.into(),
        props: props
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        newer_company_deal: None,
        company_deals: None,
        weight: None,
        key_suffix: String::new(),
    }
}

pub(super) struct Run {
    /// 動かし始める日 (既定の試験では None)
    go_live: Option<NaiveDate>,
    cfg: FlowConfig,
    rules: Vec<ResolvedRule>,
    owners: HashMap<String, OwnerInfo>,
    done: HashSet<String>,
    cal: BusinessCalendar,
}

impl Run {
    /// 止めてある決まり (J04) も含めて全部の決まりを試す
    pub(super) fn new() -> Self {
        let mut cfg = config();
        for r in &mut cfg.rules {
            r.enabled = true;
        }
        let (d, y) = cfg.holiday_set();
        Self {
            go_live: None,
            rules: resolved(&cfg),
            cfg,
            owners: owners(),
            done: HashSet::new(),
            cal: BusinessCalendar::new(d, y),
        }
    }
    fn rule(&self, id: &str) -> &ResolvedRule {
        self.rules
            .iter()
            .find(|r| r.rule.id == id)
            .unwrap_or_else(|| panic!("{id}"))
    }
    pub(super) fn at(&self, id: &str, now: &str, records: &[FlowRecord]) -> RuleOutput {
        self.with_ctx(now, |ctx| detect(self.rule(id), records, ctx))
    }
    /// 配る前の預かり (J03) を J04 の行に当てる
    fn holding(&self, now: &str, tasks: &mut Vec<FlowTask>) {
        self.with_ctx(now, |ctx| {
            super::detect::apply_holding(self.rule("J03"), tasks, ctx)
        })
    }
    fn with_ctx<T>(&self, now: &str, f: impl FnOnce(&DetectCtx) -> T) -> T {
        let marked = self.done.iter().map(|k| (k.clone(), at(now))).collect();
        let ctx = DetectCtx {
            now: at(now),
            cal: &self.cal,
            roles: &self.cfg.roles,
            role_candidates: &self.cfg.role_candidates,
            owners: &self.owners,
            fallback_email: "fallback@example.com",
            portal_id: "1234",
            done: &self.done,
            marked: &marked,
            default_lookback_days: self.cfg.lookback_days,
            go_live: self.go_live,
        };
        f(&ctx)
    }
    fn run(&self, id: &str, records: &[FlowRecord]) -> RuleOutput {
        self.at(id, NOW, records)
    }
    fn one(&self, id: &str, records: &[FlowRecord]) -> FlowTask {
        let out = self.run(id, records);
        assert_eq!(out.tasks.len(), 1, "{id}: {:?}", out.tasks);
        out.tasks.into_iter().next().unwrap()
    }
    fn none(&self, id: &str, records: &[FlowRecord]) {
        let out = self.run(id, records);
        assert!(out.tasks.is_empty(), "{id}: {:?}", out.tasks);
    }
}

/// 今のステージに入った日時の項目 (どのステージでも同じ項目)
fn entered(_stage: &str) -> String {
    super::rules::CURRENT_STAGE_ENTERED.to_string()
}

// ---------------------------------------------------------------------------
// 決まりの表
// ---------------------------------------------------------------------------

/// D190〜D192: 「済み」を押せない行・出し直す行・見る範囲
#[test]
fn 既定の表の済みと範囲() {
    let cfg = FlowConfig::default_rules();
    let rule = |id: &str| cfg.rules.iter().find(|r| r.id == id).unwrap();
    for id in ["J13c", "J14b"] {
        assert!(!rule(id).can_mark_done, "{id}");
    }
    let redo: Vec<(&str, u32)> = (cfg.rules.iter())
        .filter_map(|r| Some((r.id.as_str(), r.redo_after_done.as_ref()?.business_days)))
        .collect();
    let want = [
        ("J16e", 5),
        ("J17b", 5),
        ("J19f", 5),
        ("J19c", 5),
        ("J24c", 5),
    ];
    assert_eq!(redo, want);
    for (id, days) in [("J14b", 90), ("J24c", 90), ("J22", 365)] {
        assert_eq!(rule(id).lookback_days, Some(days), "{id}");
    }
    let counted: Vec<&str> = (cfg.rules.iter())
        .filter(|r| r.count_old)
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(counted, ["J19c"]);
    // 仕事が残っている間は消さない (D236)
    for id in ["J07c", "J10", "J13c", "J15", "J15b", "J15c"] {
        assert_eq!(rule(id).lookback_days, Some(3650), "{id}");
    }
    let old: Vec<&str> = (cfg.rules.iter())
        .filter(|r| r.old_rows)
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(
        old,
        ["J07b", "J08", "J09", "J09c", "J16", "J20d", "J20e", "J20f", "J21"]
    );
    // 保存した表が古いままなら、管理者に知らせる
    assert!(cfg.rules_without_redo().is_empty());
    let mut old = cfg.clone();
    for r in &mut old.rules {
        if r.id == "J13c" || r.id == "J24c" {
            r.can_mark_done = true;
            r.redo_after_done = None;
        }
    }
    let labels = [&rule("J13c").label, &rule("J24c").label];
    assert_eq!(old.rules_without_redo(), labels);
}

#[test]
fn 既定の決まりの表は形の検査を通り87行ある() {
    let cfg = FlowConfig::default_rules();
    cfg.validate().unwrap();
    let ids: Vec<&str> = cfg.rules.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "J01", "J01c", "J01b", "J03", "J03c", "J04", "J04c", "J04f", "J04g", "J04d", "J04e",
            "J04h", "J04j", "J04k", "J04i", "J05b", "J05c", "J06", "J06b", "J06c", "J06d", "J07",
            "J07b", "J07c", "J07d", "J08", "J08b", "J08c", "J08e", "J08f", "J08d", "J09", "J09b",
            "J09c", "J10", "J10c", "J13", "J13c", "J11", "J11c", "J11b", "J14b", "J14c", "J15",
            "J15b", "J15c", "J15d", "J15e", "J16", "J16b", "J16c", "J16d", "J16e", "J16f", "J17",
            "J17b", "J18", "J19", "J19b", "J19d", "J19e", "J19f", "J19c", "J20b", "J20", "J20d",
            "J20e", "J20f", "J21", "J21b", "J22", "J22b", "J22c", "J22d", "J23", "J24", "J24b",
            "J24c", "J24d", "J25", "J26", "J26b", "J26c", "J26d", "J26e", "J26f", "J26g"
        ]
    );
    // 役割は空 (誰が SV かを推測で埋めない)、fallback も空 (社員のアドレスを公開リポジトリに書かない)
    assert!(cfg.roles.values().all(String::is_empty));
    assert!(cfg.fallback_email.is_empty());
    assert_eq!(cfg.cadence_minutes, 15);
    assert_eq!(cfg.lookback_days, 90);
    assert_eq!(cfg.go_live_date, NaiveDate::from_ymd_opt(2027, 1, 4));
    // 同じ文字列を読み直しても同じ形 (保存して読み直しても変わらない)
    let again = FlowConfig::parse(&serde_json::to_string(&cfg).unwrap()).unwrap();
    assert_eq!(again, cfg);
}

#[test]
fn 前に保存された表に架電禁止のステージが無ければ既定を使い_空にはできない() {
    let mut v = serde_json::to_value(FlowConfig::default_rules()).unwrap();
    v.as_object_mut().unwrap().remove("no_call_stages");
    let mut cfg = FlowConfig::parse(&v.to_string()).unwrap();
    assert_eq!(
        cfg.no_call_stages,
        FlowConfig::default_rules().no_call_stages
    );
    cfg.no_call_stages.clear();
    assert!(cfg.validate().is_err());
}

#[test]
fn 本物の表示名の見本で全部の決まりのステージが見つかる() {
    let (rules, problems) = resolve(&FlowConfig::default_rules(), &pipelines());
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(rules.len(), 93);
    assert!(rules.iter().any(|r| r.rule.id == "J04"));
}

#[test]
fn ステージ名がhubspotと合わない決まりだけ止めてproblemsに出す() {
    let mut p = pipelines();
    // 計上済みの名前が変わった
    for d in &mut p.deals {
        if d.id == KEI {
            for s in &mut d.stages {
                if s.1 == "計上済み" {
                    s.1 = "計上完了".into();
                }
            }
        }
    }
    let (rules, problems) = resolve(&FlowConfig::default_rules(), &p);
    assert_eq!(rules.len(), 91);
    assert!(!rules.iter().any(|r| r.rule.id == "J16"));
    assert_eq!(problems.len(), 1);
    // 番号 (J16) は出さず、やることの名前で書く
    assert!(
        problems[0].starts_with("「会計ソフトへの計上」"),
        "{}",
        problems[0]
    );
    assert!(!problems[0].contains("J16"));
    assert!(problems[0].contains("設定の名前が HubSpot と合わない"));
    assert!(problems[0].contains("計上済"));
}

#[test]
fn パイプラインが無い決まりも止める_止めた決まりは黙って外す() {
    let mut p = pipelines();
    p.applicants.clear();
    let mut cfg = FlowConfig::default_rules();
    cfg.rules
        .iter_mut()
        .find(|r| r.id == "J10")
        .unwrap()
        .enabled = false;
    let (rules, problems) = resolve(&cfg, &p);
    assert!(!rules
        .iter()
        .any(|r| r.rule.id == "J21" || r.rule.id == "J10"));
    assert_eq!(problems.len(), 1);
    assert!(
        problems[0].starts_with("「応募の一次対応」"),
        "{}",
        problems[0]
    );
}

#[test]
fn 形の検査は問題を全部並べる() {
    let mut cfg = FlowConfig::default_rules();
    cfg.cadence_minutes = 1;
    cfg.roles.insert("社長".into(), "".into());
    cfg.holidays.push("12/31".into());
    let r = &mut cfg.rules[1];
    r.id = "J01".into(); // 重なる
    r.action = "".into();
    r.app_url = Some("https://example.com".into());
    let e = cfg.validate().unwrap_err();
    for want in [
        "cadence_minutes",
        "役割「社長」",
        "12/31",
        "2 回あります",
        "action は",
        "app_url",
    ] {
        assert!(e.iter().any(|x| x.contains(want)), "{want}: {e:?}");
    }
}

#[test]
fn 知らない項目は読まない() {
    let mut v: serde_json::Value = serde_json::from_str(super::rules::DEFAULT_RULES_JSON).unwrap();
    v["rules"][0]["dueday"] = serde_json::json!(3);
    let e = FlowConfig::parse(&v.to_string()).unwrap_err();
    assert!(e[0].contains("dueday"), "{e:?}");
    let mut v: serde_json::Value = serde_json::from_str(super::rules::DEFAULT_RULES_JSON).unwrap();
    v["rules"][2]["assignee"] = serde_json::json!([{ "role": "部長" }]);
    let e = FlowConfig::parse(&v.to_string()).unwrap_err();
    assert!(e.iter().any(|x| x.contains("部長")), "{e:?}");
}

#[test]
fn 読む項目は決まりに書いたものだけ() {
    let run = Run::new();
    let props = run.rule("J06").properties();
    assert_eq!(
        props,
        [
            "bpo_26",
            "dealname",
            "dealstage",
            "hs_v2_date_entered_current_stage",
            "hubspot_owner_id",
            "pipeline"
        ]
    );
    let props = run.rule("J21").properties();
    assert!(props.contains(&"hs_pipeline_stage".to_string()));
    assert!(props.contains(&"ichijitaiounoumu".to_string()));
    // 応募者の名前は読まない
    assert!(!props
        .iter()
        .any(|p| p.contains("shimei") || p == "dealname"));
}

// ---------------------------------------------------------------------------
// 営業日
// ---------------------------------------------------------------------------

fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

#[test]
fn 営業日は土日と設定の休みを飛ばす() {
    let cfg = FlowConfig::default_rules();
    let (days, yearly) = cfg.holiday_set();
    let cal = BusinessCalendar::new(days, yearly);
    // 金曜 + 1 営業日 = 月曜
    assert_eq!(cal.add(d("2026-12-18"), 1), d("2026-12-21"));
    // 年末年始 (12-29〜01-03) と土日を飛ばす
    assert_eq!(cal.add(d("2026-12-28"), 1), d("2027-01-04"));
    // 0 営業日は当日、休みなら次の営業日
    assert_eq!(cal.add(d("2026-12-19"), 0), d("2026-12-21"));
    // 前営業日
    assert_eq!(cal.sub(d("2026-12-21"), 1), d("2026-12-18"));
    assert_eq!(cal.sub(d("2027-01-04"), 1), d("2026-12-28"));
    // 間の営業日
    assert_eq!(cal.between(d("2026-12-18"), d("2026-12-22")), 2);
    assert_eq!(cal.between(d("2026-12-22"), d("2026-12-18")), 0);
    // 月の第 1 営業日・月末の営業日
    assert_eq!(cal.nth_of_month(2027, 1, 1), Some(d("2027-01-04")));
    assert_eq!(cal.month_end_from(d("2026-12-10")), d("2026-12-28"));
    assert_eq!(cal.month_end_from(d("2026-10-30")), d("2026-10-30"));
    // 月の最後の営業日より後 (休み) なら次の月
    assert_eq!(cal.month_end_from(d("2026-10-31")), d("2026-11-30"));
}

#[test]
fn hubspotの日付と日時を日本時間で読む() {
    assert_eq!(at("2026-12-01").date_naive(), d("2026-12-01"));
    // UTC の 20 時は JST の翌日
    assert_eq!(at("2026-12-01T20:00:00.000Z").date_naive(), d("2026-12-02"));
    // ミリ秒 (日付型は UTC の 0 時)
    let ms = chrono::Utc
        .with_ymd_and_hms(2026, 12, 1, 0, 0, 0)
        .unwrap()
        .timestamp_millis();
    assert_eq!(at(&ms.to_string()).date_naive(), d("2026-12-01"));
    assert!(parse_hubspot_time("").is_none());
    assert!(parse_hubspot_time("あした").is_none());
}

// ---------------------------------------------------------------------------
// 決まりごとの判定 (始まる・期限・消える)
// ---------------------------------------------------------------------------

#[test]
fn j01_月の第1営業日に管理に出て済みで消える() {
    let mut run = Run::new();
    let t = run.one("J01", &[]);
    assert_eq!(t.key, "J01:cal:2026-12-01");
    assert_eq!(t.due_on, "2026-12-01");
    assert_eq!(t.assignee_email.as_deref(), Some("admin@example.com"));
    assert!(t.can_mark_done);
    assert_eq!(t.overdue_days, 11);
    assert_eq!(t.object_id, "");
    // 済みを押すと、その回は消える
    run.done.insert(t.key);
    run.none("J01", &[]);
    // 次の月の第 1 営業日 (1/1〜1/3 は休み) に次の回が出る
    let out = run.at("J01", "2027-01-04T09:00:00+09:00", &[]);
    assert_eq!(out.tasks[0].key, "J01:cal:2027-01-04");
    assert_eq!(out.tasks[0].overdue_days, 0);
}

#[test]
fn j01b_月の最後の営業日に出て_次の回まで残る() {
    let run = Run::new();
    // 12/29〜1/3 は休みなので、12 月の最後の営業日は 12/28
    for (now, key) in [
        ("2026-12-27T09:00:00+09:00", "J01b:cal:2026-11-30"),
        ("2026-12-28T09:00:00+09:00", "J01b:cal:2026-12-28"),
        ("2027-01-28T09:00:00+09:00", "J01b:cal:2026-12-28"),
        ("2027-01-29T09:00:00+09:00", "J01b:cal:2027-01-29"),
    ] {
        assert_eq!(run.at("J01b", now, &[]).tasks[0].key, key, "{now}");
    }
}

fn import(id: &str, created: &str, name: &str, owner: &str) -> FlowRecord {
    rec(
        id,
        "default",
        "appointmentscheduled",
        &[
            ("createdate", created),
            ("hs_object_source", "IMPORT"),
            ("hs_object_source_detail_1", name),
            ("hubspot_owner_id", owner),
        ],
    )
}

#[test]
fn j03_預かり役を選ぶまでは1000件以上持つ人を_選んだ後はその人だけを事業部長に出しj04から外す() {
    let mut run = Run::new();
    let weighted = |id: &str, owner: &str, n: u32| {
        let mut r = unworked(id, owner, "2026-12-07T01:00:00Z", "");
        r.weight = Some(n);
        r
    };
    let j04 = |run: &Run| {
        run.run(
            "J04",
            &[weighted("1", "301", 1200), weighted("2", "102", 10)],
        )
        .tasks
    };
    // J03 は HubSpot を読まず、記録からは何も出さない
    assert!(run
        .run("J03", &[weighted("1", "301", 1200)])
        .tasks
        .is_empty());
    let mut tasks = j04(&run);
    run.holding(NOW, &mut tasks);
    let h = tasks
        .iter()
        .find(|t| t.junction == "J03")
        .expect("預かりの行");
    assert_eq!(h.key, "J03:holding:301");
    assert_eq!(h.count, Some(1200));
    assert_eq!(h.assignee_email.as_deref(), Some("head@example.com"));
    assert!(!h.can_mark_done);
    // 預かっている人の分の一覧を開く
    let url = h.app_url.as_deref().unwrap();
    assert!(
        url.starts_with("/app/crm?pipelines=") && url.contains("&owner=301&"),
        "{url}"
    );
    // 預かりの人の分は J04 から外し、ほかの人は残す
    let rest: Vec<&str> = tasks
        .iter()
        .filter(|t| t.junction == "J04")
        .map(|t| t.key.as_str())
        .collect();
    assert_eq!(rest, ["J04:owner:102"]);
    let note = |run: &Run, unread: bool| {
        run.with_ctx(NOW, |ctx| {
            super::detect::holders_note(run.rule("J03"), ctx, unread)
        })
    };
    assert!(note(&run, false)
        .unwrap()
        .contains("預かり役が選ばれていません"));
    assert!(note(&run, true).unwrap().contains("まだ読めていません"));
    // 選んだ後 (D287): 件数によらずその人だけ。選ばれていない人が多くためていても、架電の件数に数える
    let hold = |run: &mut Run, email: &str| {
        (run.cfg.roles).insert(super::rules::role_key(HOLDER, email), email.into());
    };
    hold(&mut run, "nobody@example.com");
    // 見つからない人だけなら、選ぶ前と同じ
    let mut tasks = j04(&run);
    run.holding(NOW, &mut tasks);
    assert!(tasks.iter().any(|t| t.key == "J03:holding:301"));
    assert!(note(&run, false)
        .unwrap()
        .contains("担当者に見つかりません。それまでは"));
    hold(&mut run, "FS2@example.com");
    let mut tasks = j04(&run);
    run.holding(NOW, &mut tasks);
    let mut keys: Vec<(&str, Option<u32>)> =
        (tasks.iter()).map(|t| (t.key.as_str(), t.count)).collect();
    keys.sort();
    assert_eq!(
        keys,
        [("J03:holding:102", Some(10)), ("J04:owner:301", Some(1200))]
    );
    // 受け取り手は今までどおり事業部長
    let h = tasks.iter().find(|t| t.junction == "J03").unwrap();
    assert_eq!(h.assignee_email.as_deref(), Some("head@example.com"));
    assert!(note(&run, false).unwrap().contains("預かり役のうち 1 人"));
}

/// 前の版が読む決まりの表に、知らない役割を混ぜない (D287)
#[test]
fn 預かり役は決まりの表に書けない() {
    assert!(!DEFAULT_RULES_JSON.contains(&format!("\"{HOLDER}\"")));
    for key in ["預かり役", "預かり役:a@example.com"] {
        let mut cfg = FlowConfig::default_rules();
        cfg.roles.insert(key.into(), "a@example.com".into());
        let e = cfg.validate().unwrap_err();
        assert!(e.iter().any(|e| e.contains("役割の画面で選んで")), "{e:?}");
    }
}

/// 預かり役は数え方の印だけで、やることの担当には書けない (D287)
#[test]
fn 預かり役はやることの担当にできない() {
    let mut cfg = FlowConfig::default_rules();
    (cfg.rules.iter_mut())
        .find(|r| r.id == "J03")
        .unwrap()
        .assignee = vec![Assignee::Role(HOLDER.into())];
    assert!(cfg
        .validate()
        .unwrap_err()
        .iter()
        .any(|e| e.contains(HOLDER)));
}

#[test]
fn 動かし始める前からの分は担当ごとに分けて残し_期限切れに数えない() {
    let mut run = Run::new();
    // 12/01・12/02 に始まった分は期限 (12/15・12/16) も動かし始める日より前。
    // 12/08 に始まった分は期限 (12/22) が動かし始める日の後なので、普通の行に出す (D108)
    run.go_live = Some(NaiveDate::from_ymd_opt(2026, 12, 21).unwrap());
    // 同じ担当に、前から (12/01) の 2 件と、新しく (12/08) 始まった 1 件
    let recs = [
        unworked("1", "301", "2026-12-01T01:00:00Z", ""),
        unworked("2", "301", "2026-12-02T01:00:00Z", ""),
        unworked("3", "301", "2026-12-08T01:00:00Z", ""),
    ];
    let out = run.run("J04", &recs);
    let new = out
        .tasks
        .iter()
        .find(|t| t.key == "J04:owner:301")
        .expect("新しい分の行");
    assert_eq!(new.count, Some(1));
    assert_eq!(new.carried_count, Some(2));
    assert_eq!(new.started_at, "2026-12-08T10:00:00+09:00");
    let old = out
        .tasks
        .iter()
        .find(|t| t.key == "J04:owner:301:before")
        .expect("前から残っている分の行");
    assert_eq!(old.count, Some(2));
    assert_eq!(old.overdue_days, 0, "前からの分は期限切れに数えない");
    // 応答では、前からの分は carried に分ける (tasks は新しい分だけ)
    assert!(super::worker::is_carried(old, run.go_live));
    assert!(!super::worker::is_carried(new, run.go_live));
    // 前からの分しか無ければ、tasks に出す行は無い
    let out = run.run("J04", &recs[..2]);
    assert!(out
        .tasks
        .iter()
        .all(|t| super::worker::is_carried(t, run.go_live)));
    // 1 件ずつの決まりも、前から始まっていたものは期限切れに数えない
    run.go_live = Some(NaiveDate::from_ymd_opt(2026, 12, 20).unwrap());
    let later = "2026-12-22T10:00:00+09:00";
    let out = run.at("J06", later, &[bpo_apo("10", "301", "301")]);
    assert_eq!(out.tasks[0].overdue_days, 0);
    assert!(super::worker::is_carried(&out.tasks[0], run.go_live));
    run.go_live = None;
    let out = run.at("J06", later, &[bpo_apo("10", "301", "301")]);
    assert!(out.tasks[0].overdue_days > 0);
    // 始まりは前でも、期限 (12/15) が動かし始める日以降なら普通の行にし、過ぎれば期限切れに数える (D108)
    run.go_live = Some(NaiveDate::from_ymd_opt(2026, 12, 15).unwrap());
    let out = run.at("J06", later, &[bpo_apo("10", "301", "301")]);
    assert_eq!(out.tasks[0].due_on, "2026-12-15");
    assert!(out.tasks[0].overdue_days > 0);
    assert!(!out.tasks[0].key.ends_with(super::detect::CARRIED_SUFFIX));
    assert!(!super::worker::is_carried(&out.tasks[0], run.go_live));
}

#[test]
fn まとめた行は中の1件ごとに期限で分け_境目は期限が動かし始める日以降になる最初の始まりの日() {
    let mut run = Run::new();
    let g = NaiveDate::from_ymd_opt(2027, 1, 4).unwrap();
    run.go_live = Some(g);
    // J04 は付け替えから 5 営業日で出て、期限はその 5 営業日後。12/15 に付いた分の期限は 1/4 (年末年始の休みをまたぐ)。
    // 12/14 に付いた分の期限は 12/28
    let split = super::detect::carry_split_day(run.rule("J04"), run.go_live, &run.cal);
    assert_eq!(split, NaiveDate::from_ymd_opt(2026, 12, 15));
    assert_eq!(
        super::detect::carry_split_day(run.rule("J04"), None, &run.cal),
        None
    );
    // 同じ担当に、12/01 に付いた取引と 12/16 に付いた取引
    let recs = [
        unworked("1", "301", "2026-12-01T01:00:00Z", ""),
        unworked("2", "301", "2026-12-16T01:00:00Z", ""),
    ];
    let out = run.at("J04", "2026-12-28T10:00:00+09:00", &recs);
    let old = out
        .tasks
        .iter()
        .find(|t| t.key == "J04:owner:301:before")
        .expect("12/01 の分は畳む");
    assert_eq!(old.count, Some(1));
    assert!(super::worker::is_carried(old, run.go_live));
    let new = out
        .tasks
        .iter()
        .find(|t| t.key == "J04:owner:301")
        .expect("12/16 の分は普通の行");
    assert_eq!(new.count, Some(1));
    assert!(!super::worker::is_carried(new, run.go_live));
    // 期限 (1/6) を過ぎれば期限切れに数える
    let out = run.at("J04", "2027-01-07T10:00:00+09:00", &recs);
    let new = out.tasks.iter().find(|t| t.key == "J04:owner:301").unwrap();
    assert!(new.overdue_days > 0, "{new:?}");
    // 境目の前の日 (12/14) に付いた分は畳み、境目の日 (12/15) に付いた分は畳まない
    let edge = [
        unworked("3", "102", "2026-12-14T01:00:00Z", ""),
        unworked("4", "201", "2026-12-15T01:00:00Z", ""),
    ];
    let out = run.at("J04", "2026-12-28T10:00:00+09:00", &edge);
    assert!(
        out.tasks.iter().any(|t| t.key == "J04:owner:102:before"),
        "{:?}",
        out.tasks
    );
    assert!(
        out.tasks.iter().any(|t| t.key == "J04:owner:201"),
        "{:?}",
        out.tasks
    );
}

#[test]
fn 商談日が動かし始める日以降の前確は畳まず_期限を動かし始める日に直す() {
    let mut run = Run::new();
    run.go_live = Some(NaiveDate::from_ymd_opt(2027, 1, 4).unwrap());
    // 1/4 (月) の商談の前確は 12/28 に始まり期限も 12/28 だが、商談が 1/4 なので畳まない (D116)
    let recs = [meeting("21", SHO, "52035886", "2027-01-04T05:00:00Z")];
    let out = run.at("J07", "2027-01-04T08:00:00+09:00", &recs);
    assert_eq!(out.tasks.len(), 1, "{:?}", out.tasks);
    let t = &out.tasks[0];
    assert_eq!(t.started_at, "2026-12-28T00:00:00+09:00");
    assert_eq!(t.due_on, "2027-01-04");
    assert_eq!(t.meeting_on.as_deref(), Some("2027-01-04"));
    assert_eq!(t.overdue_days, 0);
    assert!(!t.key.ends_with(super::detect::CARRIED_SUFFIX));
    assert!(!super::worker::is_carried(t, run.go_live));
    // 商談日が動かし始める日より前なら、今までどおり畳む
    let recs = [meeting("22", SHO, "52035886", "2026-12-28T05:00:00Z")];
    let out = run.at("J07", "2026-12-25T10:00:00+09:00", &recs);
    assert_eq!(out.tasks.len(), 1, "{:?}", out.tasks);
    assert!(super::worker::is_carried(&out.tasks[0], run.go_live));
    // J06b も同じ: 12/15 に受け取ったアポでも、商談が 1/4 以降なら出し、期限は 1/4
    let mut apo = rec(
        "23",
        BPO,
        "1095457875",
        &[
            ("hubspot_owner_id", "101"),
            ("bpo_26", "301"),
            (&entered("1095457875"), "2026-12-15T03:00:00Z"),
            ("scheduled_business_meeting_date", "2027-01-05T05:00:00Z"),
        ],
    );
    let out = run.at(
        "J06b",
        "2027-01-04T08:00:00+09:00",
        std::slice::from_ref(&apo),
    );
    assert_eq!(out.tasks.len(), 1, "{:?}", out.tasks);
    assert_eq!(out.tasks[0].due_on, "2027-01-04");
    assert_eq!(out.tasks[0].meeting_on.as_deref(), Some("2027-01-05"));
    assert!(!super::worker::is_carried(&out.tasks[0], run.go_live));
    // 商談が先なら、期限は商談の 2 営業日前 (1/11 は祝日なので、1/13 の 2 営業日前は 1/8)。D117
    apo.props.insert(
        "scheduled_business_meeting_date".into(),
        "2027-01-13T05:00:00Z".into(),
    );
    let out = run.at(
        "J06b",
        "2027-01-05T08:00:00+09:00",
        std::slice::from_ref(&apo),
    );
    assert_eq!(out.tasks[0].due_on, "2027-01-08");
    assert_eq!(out.tasks[0].overdue_days, 0);
    assert!(!super::worker::is_carried(&out.tasks[0], run.go_live));
    // 動かし始めた後に受け取ったアポの期限は、アポを取った日 (D225)
    let mut later = apo.clone();
    later
        .props
        .insert(entered("1095457875"), "2027-01-05T03:00:00Z".into());
    let out = run.at("J06b", "2027-01-05T18:00:00+09:00", &[later]);
    assert_eq!(out.tasks[0].due_on, "2027-01-05");
    // 商談日が前なら畳む
    apo.props.insert(
        "scheduled_business_meeting_date".into(),
        "2026-12-25T05:00:00Z".into(),
    );
    let out = run.at("J06b", "2027-01-04T08:00:00+09:00", &[apo]);
    assert!(out
        .tasks
        .iter()
        .all(|t| super::worker::is_carried(t, run.go_live)));
}

fn unworked(id: &str, owner: &str, assigned: &str, last_call: &str) -> FlowRecord {
    rec(
        id,
        BPO,
        "1095387442",
        &[
            ("hubspot_owner_id", owner),
            ("hubspot_owner_assigneddate", assigned),
            ("bpo_20", last_call),
        ],
    )
}

#[test]
fn j04_付け替えから5営業日たって架電の無い取引を担当ごとに数える() {
    let run = Run::new();
    let recs = [
        unworked("1", "301", "2026-12-08T01:00:00Z", ""),
        unworked("2", "301", "2026-12-07T01:00:00Z", ""),
        unworked("3", "301", "2026-12-14T01:00:00Z", ""), // まだ 5 営業日たっていない
        unworked("4", "301", "2026-12-07T01:00:00Z", "2026-12-08"), // 架電した
        unworked("5", "102", "2026-12-01T01:00:00Z", ""),
    ];
    let out = run.run("J04", &recs);
    assert_eq!(out.tasks.len(), 2);
    let t = out.tasks.iter().find(|t| t.key == "J04:owner:301").unwrap();
    assert_eq!(t.count, Some(2));
    assert_eq!(t.assignee_email.as_deref(), Some("bpo1@example.com"));
    assert_eq!(t.assignee_source, AssigneeSource::DealField);
    assert_eq!(t.title, "担当bpo1 さんの担当分");
    // 12/07 + 5 営業日 = 12/14 に出て、期限はそこから 5 営業日
    assert_eq!(t.due_on, "2026-12-21");
    // 担当・未済・架電日が空、で絞った架電一覧を、つながりやすさ順で開く
    let url = t.app_url.as_deref().unwrap();
    assert_eq!(
        urlencoding::decode(url).unwrap(),
        concat!(
            "/app/crm?pipelines=681393283,753186575,default&stage=4766234337&stage=1095387442&stage=appointmentscheduled&owner=301",
            r#"&conditions=[{"property":"bpo_20","operator":"NOT_HAS_PROPERTY","values":[]},"#,
            r#"{"property":"risuto_kadennbi","operator":"NOT_HAS_PROPERTY","values":[]}]"#,
            "&sort=contact_score_desc"
        )
    );
    // 架電して最終架電日が入れば消える
    run.none(
        "J04",
        &[unworked("1", "301", "2026-12-07T01:00:00Z", "2026-12-15")],
    );
}

/// D276: J04 が数えるステージは、全部、架電一覧にいつも出る (開いた一覧に出ないステージが無い)。
/// リクロジエージェントの「未済」も一覧に入り、「一部は架電一覧に出ない」の注意は要らない
#[test]
fn j04の数えるステージは全部_架電一覧に出る() {
    use crate::crm::queue_pipelines::{find_pipeline, StageRule};
    let run = Run::new();
    let rule = run.rule("J04");
    assert!(rule
        .stages
        .iter()
        .any(|(p, s)| p == "681393283" && s == "4766234337"));
    for (p, s) in &rule.stages {
        assert_eq!(
            find_pipeline(p).unwrap().rule(s),
            Some(StageRule::All),
            "{p}/{s}"
        );
    }
    let recs = [unworked("1", "301", "2026-12-07T01:00:00Z", "")];
    let t = run.run("J04", &recs).tasks.remove(0);
    let url = t.app_url.unwrap();
    assert!(
        url.contains("681393283") && url.contains("&stage=4766234337"),
        "{url}"
    );
    assert!(!rule.rule.action.contains("エージェント"));
}

fn bpo_apo(id: &str, owner: &str, getter: &str) -> FlowRecord {
    rec(
        id,
        BPO,
        "1095457875",
        &[
            ("hubspot_owner_id", owner),
            ("bpo_26", getter),
            (&entered("1095457875"), "2026-12-15T03:00:00Z"),
        ],
    )
}

#[test]
fn j06_担当がアポ獲得者のままのbpoのアポをsvに出す() {
    let run = Run::new();
    let t = run.one("J06", &[bpo_apo("10", "301", "301")]);
    assert_eq!(
        t.key,
        format!("J06:10:{}", at("2026-12-15T03:00:00Z").timestamp())
    );
    // 期限はアポを取った日 (D225)
    assert_eq!(t.due_on, "2026-12-15");
    assert_eq!(t.overdue_days, 1);
    assert_eq!(t.assignee_email.as_deref(), Some("sv@example.com"));
    assert_eq!(t.assignee_name.as_deref(), Some("SV"));
    assert_eq!(t.title, "架空取引10");
    assert_eq!(t.object_type, FlowObjectType::Deal);
    assert_eq!(
        t.hubspot_url,
        "https://app.hubspot.com/contacts/1234/record/0-3/10/"
    );
    // FS に付け替えたら消え、J06b (受け取る) が FS 本人に出る
    run.none("J06", &[bpo_apo("10", "101", "301")]);
    run.none("J06b", &[bpo_apo("10", "301", "301")]);
    let r = run.one("J06b", &[bpo_apo("10", "101", "301")]);
    assert_eq!(r.assignee_email.as_deref(), Some("fs1@example.com"));
    assert!(r.can_mark_done);
    assert!(r.has_draft, "2-2 の下書きは J06b にも付く");
    assert_eq!(
        r.started_at, "2026-12-15T12:00:00+09:00",
        "始まりはアポ日確定に入った日"
    );
    // アポ獲得者が空でも、担当が BPO のチームの人のままなら出る
    run.one("J06", &[bpo_apo("11", "301", "")]);
    run.none("J06", &[bpo_apo("11", "101", "")]);
    run.one("J06b", &[bpo_apo("11", "101", "")]);
    // 担当が空なら、どちらにも出さない (渡す先がまだ無い)
    run.none("J06b", &[bpo_apo("12", "", "301")]);
    // ステージから出たら消える
    let mut moved = bpo_apo("10", "301", "301");
    moved.stage = "1325086466".into();
    run.none("J06", &[moved]);
}

fn meeting(id: &str, pipeline: &str, stage: &str, date: &str) -> FlowRecord {
    rec(
        id,
        pipeline,
        stage,
        &[
            ("scheduled_business_meeting_date", date),
            ("hubspot_owner_id", "101"),
        ],
    )
}

#[test]
fn j07_商談日の前営業日から当日まで出る() {
    let run = Run::new();
    // 12/17 (木) の商談 → 12/16 に出る
    let t = run.one(
        "J07",
        &[meeting("20", SHO, "52035886", "2026-12-17T05:00:00Z")],
    );
    assert_eq!(t.started_at, "2026-12-16T00:00:00+09:00");
    assert_eq!(t.due_on, "2026-12-16");
    assert_eq!(t.assignee_email.as_deref(), Some("fs1@example.com"));
    // 12/21 (月) の商談 → 前営業日は 12/18 (金)。今日 (12/16) はまだ出ない
    run.none(
        "J07",
        &[meeting("21", SHO, "52035886", "2026-12-21T05:00:00Z")],
    );
    // 商談日が過ぎたら消える
    run.none(
        "J07",
        &[meeting("22", SHO, "52035886", "2026-12-15T05:00:00Z")],
    );
    // 商談日が空なら対象でない (始まりが読めない数にも入れない)
    let out = run.run("J07", &[rec("23", SHO, "52035886", &[])]);
    assert!(out.tasks.is_empty());
    assert_eq!(out.missing_start, 0);
}

#[test]
fn j08_商談日の翌営業日に新規営業のアポ日確定のままなら出る() {
    let run = Run::new();
    let t = run.one(
        "J08",
        &[meeting("30", SHO, "52035886", "2026-12-15T05:00:00Z")],
    );
    assert_eq!(t.started_at, "2026-12-16T00:00:00+09:00");
    // 期限は出た日 (商談の翌営業日)
    assert_eq!(t.due_on, "2026-12-16");
    // 金曜の商談の翌営業日は月曜 (まだ出ない)
    let out = run.at(
        "J08",
        "2026-12-19T10:00:00+09:00",
        &[meeting("31", SHO, "52035886", "2026-12-18T05:00:00Z")],
    );
    assert!(out.tasks.is_empty());
    // ヨミに移ったら消える
    run.none(
        "J08",
        &[meeting("30", SHO, "52035891", "2026-12-15T05:00:00Z")],
    );
}

#[test]
fn j09_商談日の翌営業日にbpoのアポ日確定のままなら取引の担当に出る() {
    let run = Run::new();
    let deal = meeting("40", BPO, "1095457875", "2026-12-14T05:00:00Z");
    let t = run.one("J09", std::slice::from_ref(&deal));
    assert_eq!(t.due_on, "2026-12-15");
    // 結果を入れるのは取引の担当。いなければ SV (D165)
    assert_eq!(t.assignee_email.as_deref(), Some("fs1@example.com"));
    let mut none = deal;
    none.props.remove("hubspot_owner_id");
    let t = run.one("J09", &[none]);
    assert_eq!(t.assignee_email.as_deref(), Some("sv@example.com"));
    // 期限を過ぎた営業日
    let t = run.one(
        "J09",
        &[meeting("41", BPO, "1095457875", "2026-12-10T05:00:00Z")],
    );
    assert_eq!(t.due_on, "2026-12-11");
    assert_eq!(t.overdue_days, 3);
    run.none(
        "J09",
        &[meeting("40", BPO, "1325086466", "2026-12-14T05:00:00Z")],
    );
}

fn staged(
    id: &str,
    pipeline: &str,
    stage: &str,
    entered_at: &str,
    extra: &[(&str, &str)],
) -> FlowRecord {
    let mut r = rec(id, pipeline, stage, extra);
    r.props.insert(entered(stage), entered_at.into());
    r
}

#[test]
fn j10_aヨミに入ったら業務管理部に2営業日で出る() {
    let run = Run::new();
    let t = run.one(
        "J10",
        &[staged("50", SHO, "52035891", "2026-12-14T01:00:00Z", &[])],
    );
    assert_eq!(t.due_on, "2026-12-16");
    assert_eq!(t.assignee_email.as_deref(), Some("ops@example.com"));
    // 決まりの表に行き先が無くても、取引 1 件の行は CRM のその取引を開く
    assert_eq!(t.app_url.as_deref(), Some("/app/crm?deal=50"));
    run.none(
        "J10",
        &[staged("50", SHO, "52017683", "2026-12-15T01:00:00Z", &[])],
    );
}

#[test]
fn j11_商談済リードから90日で担当に出て架電で消える() {
    let run = Run::new();
    // 「再契約の先」の決まりで出してよいと答えた取引 (D152)
    let lost = |last: &str, owner: &str| {
        winback(
            staged(
                "60",
                "62583420",
                "155012224",
                "2026-09-10T01:00:00Z",
                &[("bpo_20", last), ("hubspot_owner_id", owner)],
            ),
            "show",
        )
    };
    let t = run.one("J11", &[lost("", "102")]);
    assert_eq!(t.started_at, "2026-12-09T00:00:00+09:00");
    assert_eq!(t.due_on, "2026-12-16");
    assert_eq!(t.assignee_email.as_deref(), Some("fs2@example.com"));
    // 失注の前の架電は残る、始まりより後に架電したら消える
    run.one("J11", &[lost("2026-09-01", "102")]);
    run.none("J11", &[lost("2026-12-10", "102")]);
    // 練習の取引は件数に入れない。1 件ずつの行は、練習で見せるので出す
    {
        use super::practice::exclude::tests::{these, ONLY};
        let a = staged("50", SHO, "52035891", "2026-12-14T01:00:00Z", &[]);
        ONLY.sync_scope(these(&["50", "60"]), || {
            run.none("J11", &[lost("", "102")]);
            run.one("J10", &[a]);
        });
    }
    // 担当がいなければ事業部長
    let t = run.one("J11", &[lost("", "")]);
    assert_eq!(t.assignee_email.as_deref(), Some("head@example.com"));
    assert!(!t.assignee_missing);
}

#[test]
fn j15_j15b_j16_計上のステージ() {
    let run = Run::new();
    let t = run.one(
        "J15",
        &[staged("70", KEI, "53282375", "2026-12-15T01:00:00Z", &[])],
    );
    // 1 次チェックは 1 営業日 (D221)
    assert_eq!(t.due_on, "2026-12-16");
    assert_eq!(t.assignee_email.as_deref(), Some("ops@example.com"));
    let t = run.one(
        "J15b",
        &[staged("71", KEI, "53292313", "2026-12-15T01:00:00Z", &[])],
    );
    assert_eq!(t.due_on, "2026-12-22");
    assert_eq!(t.assignee_email.as_deref(), Some("acct@example.com"));
    // D124: 直接「キャンセル計上済」に置かれたものは、承認の記録が無く、動かし始める日以降に入ったものだけ
    let booked = |entered: &str, record: &str| {
        staged(
            "73",
            KEI,
            "53282380",
            entered,
            &[("record:cancel_approval", record)],
        )
    };
    let mut live = Run::new();
    live.go_live = Some(d("2026-12-15"));
    let t = live.one("J15b", &[booked("2026-12-14T15:00:00Z", "")]);
    assert_eq!(t.due_on, "2026-12-22");
    live.none("J15b", &[booked("2026-12-14T14:59:00Z", "")]);
    live.none("J15b", &[booked("2026-12-15T01:00:00Z", "{}")]);
    // 「キャンセル発生」は、動かし始める日の前でも・記録があっても、移すまで出す
    live.one(
        "J15b",
        &[staged(
            "74",
            KEI,
            "53292313",
            "2026-12-14T01:00:00Z",
            &[("record:cancel_approval", "{}")],
        )],
    );
    // 計上済は月末の営業日 (12/29〜31 は休みなので 12/28)
    let t = run.one(
        "J16",
        &[staged("72", KEI, "900001", "2026-12-02T01:00:00Z", &[])],
    );
    assert_eq!(t.due_on, "2026-12-28");
    // MF計上済に移ったら消える
    run.none(
        "J16",
        &[staged("72", KEI, "900002", "2026-12-15T01:00:00Z", &[])],
    );
    run.none(
        "J15",
        &[staged("70", KEI, "53292313", "2026-12-15T01:00:00Z", &[])],
    );
}

const BEFORE_MTG: &str = "52016153";

#[test]
fn j17_j18_cs担当の割り振りと引き継ぎ() {
    let mut run = Run::new();
    let deal = |consultant: &str, start: &str| {
        staged(
            "80",
            NOU,
            BEFORE_MTG,
            "2026-12-15T01:00:00Z",
            &[
                ("consultant", consultant),
                ("hubspot_owner_id", "101"),
                ("contract_start_date", start),
            ],
        )
    };
    let t = run.one("J17", &[deal("", "2026-12-21")]);
    assert_eq!(t.assignee_email.as_deref(), Some("manager@example.com"));
    assert_eq!(t.app_url.as_deref(), Some("/app/job-copy?deal=80"));
    run.none("J18", &[deal("", "2026-12-21")]);
    // consultant が入ると J17 は消えて J18 が FS 担当に出る
    run.none("J17", &[deal("201", "2026-12-21")]);
    let t = run.one("J18", &[deal("201", "2026-12-21")]);
    assert_eq!(t.assignee_email.as_deref(), Some("fs1@example.com"));
    // 期限は、ステージに入った日 (担当が決まった日が分かればその日) から 1 営業日 (D169)
    assert_eq!(t.due_on, "2026-12-16");
    let mut late = deal("201", "2026-12-21");
    late.props.insert(
        super::detect::VALUE_SET_AT.into(),
        "2026-12-16T09:00:00+09:00".into(),
    );
    for id in ["J17b", "J18"] {
        let t = run.one(id, std::slice::from_ref(&late));
        assert_eq!(t.due_on, "2026-12-17", "{id}");
    }
    assert!(t.can_mark_done);
    // 契約開始日が空なら、出てから 1 営業日
    let t2 = run.one("J18", &[deal("201", "")]);
    assert_eq!(t2.due_on, "2026-12-16");
    // 契約開始日の 2 営業日後 (J19 が始まる日) までは出し続け、その日から消える
    run.one("J18", &[deal("201", "2026-12-15")]);
    run.none("J18", &[deal("201", "2026-12-14")]);
    run.none("J18", &[deal("201", "2026-12-10")]);
    // 済みを押したら消える
    run.done.insert(t.key);
    run.none("J18", &[deal("201", "2026-12-21")]);
}

#[test]
fn j19_契約開始を1日目と数えた3営業日目で運用mtg実施前のままなら出る() {
    let run = Run::new();
    let deal = |stage: &str| {
        rec(
            "90",
            NOU,
            stage,
            &[("contract_start_date", "2026-12-11"), ("consultant", "201")],
        )
    };
    let t = run.one("J19", &[deal(BEFORE_MTG)]);
    assert_eq!(t.started_at, "2026-12-15T00:00:00+09:00");
    assert_eq!(t.assignee_email.as_deref(), Some("cs1@example.com"));
    run.none("J19", &[deal("52016154")]);
}

/// D154: 初回 MTG・定期 MTG が済んだかは MTG の記録で見る。記録があってステージが前のままなら、文を変える
#[test]
fn mtgの記録があってステージが前のままなら_ステージを進める文にする() {
    let run = Run::new();
    let first = || {
        rec(
            "90",
            NOU,
            BEFORE_MTG,
            &[("contract_start_date", "2026-12-11"), ("consultant", "201")],
        )
    };
    let mark = |id: &str, mut r: FlowRecord, day: &str| {
        let last: HashMap<String, NaiveDate> = [(
            r.id.clone(),
            NaiveDate::parse_from_str(day, "%Y-%m-%d").unwrap(),
        )]
        .into();
        super::detect::mark_mtg_held(run.rule(id), std::slice::from_mut(&mut r), &last, &run.cal);
        r
    };
    // 契約開始の後に初回 MTG の記録がある
    let t = run.one("J19", &[mark("J19", first(), "2026-12-14")]);
    assert_eq!(
        t.action,
        "初回 MTG の結果を入れる（議事と約束を残し、ステージを進める）（2026-12-14 の MTG の記録があります）"
    );
    // 契約開始より前の記録 (商談など) では済んだとみなさない
    let t = run.one("J19", &[mark("J19", first(), "2026-12-01")]);
    assert!(t.action.starts_with("初回 MTG を行う"), "{}", t.action);
    // 種類の名前でも分ける (朝の知らせは名前で束ねる)
    let t = run.one("J19", &[mark("J19", first(), "2026-12-14")]);
    assert_eq!(t.junction_label, "初回 MTG（結果を入れる）");
    // 契約開始日が元の初回 MTG は、開始日の当日の記録も数える
    let t = run.one("J19", &[mark("J19", first(), "2026-12-11")]);
    assert!(t.action.contains(" MTG の結果を入れる（"), "{}", t.action);
    // 記録を読めなければ今の形のまま
    let t = run.one("J19", &[first()]);
    assert!(t.action.starts_with("初回 MTG を行う"), "{}", t.action);
}

#[test]
fn j20_運用mtg実施済から10営業日() {
    let run = Run::new();
    let t = run.one(
        "J20",
        &[staged(
            "91",
            NOU,
            "52016154",
            "2026-12-01T01:00:00Z",
            &[("consultant", "201")],
        )],
    );
    assert_eq!(t.due_on, "2026-12-15");
    assert_eq!(t.overdue_days, 1);
    run.none(
        "J20",
        &[staged(
            "91",
            NOU,
            "52016155",
            "2026-12-14T01:00:00Z",
            &[("consultant", "201")],
        )],
    );
}

#[test]
fn j21_一次対応が要る未完了の応募_名前は出さない() {
    let run = Run::new();
    let app = |stage: &str, need: &str| {
        let mut r = rec(
            "500",
            APP,
            stage,
            &[
                ("ichijitaiounoumu", need),
                ("hs_createdate", "2026-12-15T01:00:00Z"),
            ],
        );
        r.title = "読んではいけない名前".into();
        r
    };
    let t = run.one("J21", &[app("1343099551", "必要")]);
    assert_eq!(t.object_type, FlowObjectType::Applicant);
    assert_eq!(t.title, "応募 500");
    assert_eq!(
        t.hubspot_url,
        "https://app.hubspot.com/contacts/1234/record/0-421/500/"
    );
    assert_eq!(
        t.app_url.as_deref(),
        Some("/app/crm?crmMode=applicants&applicant=500")
    );
    // 応募の作成日から数える
    assert_eq!(t.started_at, "2026-12-15T10:00:00+09:00");
    run.none("J21", &[app("999", "必要")]);
    run.none("J21", &[app("1343099551", "不要")]);
}

#[test]
fn j22_mtgの記録が無ければステージに入ってから31日() {
    let run = Run::new();
    let t = run.one(
        "J22",
        &[staged(
            "92",
            NOU,
            "121846961",
            "2026-11-11T01:00:00Z",
            &[("consultant", "201")],
        )],
    );
    assert_eq!(t.started_at, "2026-12-12T00:00:00+09:00");
    // 次の定期に入ったら始まりが変わり、前の key は消える
    let next = run.run(
        "J22",
        &[staged(
            "92",
            NOU,
            "164378752",
            "2026-12-15T01:00:00Z",
            &[("consultant", "201")],
        )],
    );
    assert!(next.tasks.is_empty());
}

fn expiring(stage: &str, exp: &str, teian: &str) -> FlowRecord {
    rec(
        "93",
        NOU,
        stage,
        &[
            ("contract_expiration_date", exp),
            ("teian", teian),
            ("consultant", "201"),
        ],
    )
}

#[test]
fn j23_満了90日前に出て_継続のヨミが付くか済みで消える() {
    let mut run = Run::new();
    let t = run.one("J23", &[expiring("52016156", "2027-03-10", "")]);
    assert_eq!(t.started_at, "2026-12-10T00:00:00+09:00");
    assert!(t.can_mark_done);
    // CS 提案内容メモは見ない (入っていても出る)
    run.one(
        "J23",
        &[expiring("52016156", "2027-03-10", "架空の提案メモ")],
    );
    // 継続のヨミに入ったら消える
    run.none("J23", &[expiring("1216616082", "2027-03-10", "")]);
    run.none("J23", &[expiring("1216616080", "2027-03-10", "")]);
    run.done.insert(t.key.clone());
    run.none("J23", &[expiring("52016156", "2027-03-10", "")]);
    run.done.clear();
    run.none("J23", &[expiring("52016156", "2027-04-30", "")]); // まだ 90 日前でない
    run.none("J23", &[expiring("90598807", "2027-03-10", "")]); // 解約済
}

#[test]
fn j24_満了60日前に継続のヨミに入っていなければ出る() {
    let run = Run::new();
    run.one("J24", &[expiring("52016157", "2027-02-10", "")]);
    run.none("J24", &[expiring("1216616082", "2027-02-10", "")]);
    run.none("J24", &[expiring("66848546", "2027-02-10", "")]);
}

#[test]
fn j25_解約から90日で事業部長に出て新しい取引か済みで消える() {
    let mut run = Run::new();
    let churned = |newer: Option<bool>| {
        let mut r = staged("94", NOU, "52016159", "2026-09-10T01:00:00Z", &[]);
        r.newer_company_deal = newer;
        winback(r, "show")
    };
    let t = run.one("J25", &[churned(Some(false))]);
    assert_eq!(t.assignee_email.as_deref(), Some("head@example.com"));
    assert_eq!(t.due_on, "2026-12-16");
    // 調べられなかったときは出しておく
    run.one("J25", &[churned(None)]);
    run.none("J25", &[churned(Some(true))]);
    run.done.insert(t.key);
    run.none("J25", &[churned(Some(false))]);
}

/// 周回が入れる「再契約の先」の決まりの答え (D150)
fn winback(mut r: FlowRecord, v: &str) -> FlowRecord {
    r.props.insert(super::detect::WINBACK.into(), v.into());
    r
}

/// D152: J11 も「再契約の先」の一覧と同じ決まりで外す。担当ごとの件数は、外した後の取引だけで数える
#[test]
fn j11は再契約の先の決まりで外してから担当ごとに数える() {
    let run = Run::new();
    let lost = |id: &str, v: &str| {
        winback(
            staged(
                id,
                "62583420",
                "155012224",
                "2026-09-10T01:00:00Z",
                &[("hubspot_owner_id", "102")],
            ),
            v,
        )
    };
    let out = run.run(
        "J11",
        &[
            lost("81", "show"),
            lost("82", "show"),
            lost("83", "blocked"),
            lost("84", "contracted"),
            lost("85", "unread"),
            lost("86", "pending"),
            lost("87", "newer"),
        ],
    );
    assert_eq!(out.tasks.len(), 1, "{:?}", out.tasks);
    assert_eq!(out.tasks[0].count, Some(2));
    // 答えの無い取引も数えない
    let mut bare = lost("88", "show");
    bare.props.remove(super::detect::WINBACK);
    run.none("J11", &[bare]);
    // 決まりの表の J11 に条件がある
    assert!(run
        .rule("J11")
        .rule
        .conditions
        .contains(&super::rules::Condition::WinbackClear {
            company_soft: false
        }));
}

/// D150: J25 は「再契約の先」の一覧と同じ決まりで出してよいと答えた取引だけ出す。
/// 架電禁止・契約が続いている・確かめられなかった・まだ確かめていない・答えが無い取引は出さない
#[test]
fn j25は再契約の先の決まりで出してよい取引だけ出す() {
    let run = Run::new();
    let churned = || {
        let mut r = staged("94", NOU, "52016159", "2026-09-10T01:00:00Z", &[]);
        r.newer_company_deal = Some(false);
        r
    };
    run.one("J25", &[winback(churned(), "show")]);
    for v in ["blocked", "contracted", "newer", "unread", "pending"] {
        run.none("J25", &[winback(churned(), v)]);
    }
    run.none("J25", &[churned()]);
}

// ---------------------------------------------------------------------------
// 共通の決まり
// ---------------------------------------------------------------------------

#[test]
fn 範囲より前の始まりはやることにせず数だけ返す() {
    let mut run = Run::new();
    for r in run.rules.iter_mut().filter(|r| r.rule.id == "J10") {
        r.rule.lookback_days = None;
    }
    // 何年も前に A ヨミに入ったまま
    let recs = [
        staged("1", SHO, "52035891", "2023-01-10T01:00:00Z", &[]),
        staged("2", SHO, "52035891", "2026-09-01T01:00:00Z", &[]),
        staged("3", SHO, "52035891", "2026-12-14T01:00:00Z", &[]),
    ];
    let out = run.run("J10", &recs);
    assert_eq!(out.tasks.len(), 1);
    assert_eq!(out.out_of_range, 2);
    // 決まりごとに範囲を変えられる
    let mut cfg = config();
    cfg.rules
        .iter_mut()
        .find(|r| r.id == "J10")
        .unwrap()
        .lookback_days = Some(3650);
    let mut wide = Run::new();
    wide.rules = resolved(&cfg);
    let out = wide.run("J10", &recs);
    assert_eq!(out.tasks.len(), 3);
    assert_eq!(out.out_of_range, 0);
}

#[test]
fn 始まりの日時が読めない記録は数だけ返す() {
    let run = Run::new();
    let out = run.run("J10", &[rec("1", SHO, "52035891", &[])]);
    assert!(out.tasks.is_empty());
    assert_eq!(out.missing_start, 1);
}

#[test]
fn 役割が空ならfallbackに出して印を付ける() {
    let mut run = Run::new();
    run.cfg.roles.insert("SV".into(), "".into());
    let t = run.one("J06", &[bpo_apo("10", "301", "301")]);
    assert!(t.assignee_missing);
    assert_eq!(t.assignee_source, AssigneeSource::Fallback);
    assert_eq!(t.assignee_email.as_deref(), Some("fallback@example.com"));
    assert_eq!(t.assignee_name, None);
    // 確かめた対応が無い役割は候補で出し、印を付ける
    run.cfg
        .role_candidates
        .insert("SV".into(), "sv-candidate@example.com".into());
    let t = run.one("J06", &[bpo_apo("10", "301", "301")]);
    assert!(!t.assignee_missing);
    assert_eq!(t.assignee_source, AssigneeSource::Candidate);
    assert_eq!(
        t.assignee_email.as_deref(),
        Some("sv-candidate@example.com")
    );
    run.cfg.role_candidates.clear();
    // 担当の項目が知らない owner で、代わりの役割 (D193) も確かめていなければ fallback
    run.cfg.roles.insert("事業部長".into(), "".into());
    let t = run.one(
        "J07",
        &[{
            let mut r = meeting("20", SHO, "52035886", "2026-12-17T05:00:00Z");
            r.props.insert("hubspot_owner_id".into(), "999999".into());
            r
        }],
    );
    assert!(t.assignee_missing);
}

#[test]
fn 同じ取引が2回来ても1件() {
    let run = Run::new();
    let r = staged("50", SHO, "52035891", "2026-12-14T01:00:00Z", &[]);
    let out = run.run("J10", &[r.clone(), r]);
    assert_eq!(out.tasks.len(), 1);
}

#[test]
fn 並びは期限を過ぎた日数の多い順() {
    let run = Run::new();
    let mut tasks: Vec<FlowTask> = Vec::new();
    tasks.extend(
        run.run(
            "J10",
            &[staged("1", SHO, "52035891", "2026-12-15T01:00:00Z", &[])],
        )
        .tasks,
    );
    tasks.extend(
        run.run(
            "J20",
            &[staged("2", NOU, "52016154", "2026-11-20T01:00:00Z", &[])],
        )
        .tasks,
    );
    tasks.extend(
        run.run(
            "J15",
            &[staged("3", KEI, "53282375", "2026-12-01T01:00:00Z", &[])],
        )
        .tasks,
    );
    sort_tasks(&mut tasks);
    let order: Vec<&str> = tasks.iter().map(|t| t.junction.as_str()).collect();
    assert_eq!(order, ["J15", "J20", "J10"]);
    assert!(tasks[0].overdue_days >= tasks[1].overdue_days);
}

#[test]
fn 応答の形はjsonで仕様のとおり() {
    let run = Run::new();
    let t = run.one("J06", &[bpo_apo("10", "301", "301")]);
    let v = serde_json::to_value(super::FlowTasksResponse {
        as_of: "2026-12-16T10:00:00+09:00".into(),
        stale: false,
        enabled: true,
        problems: vec![],
        tasks: vec![t],
        carried: vec![],
        unread_rules: 0,
    })
    .unwrap();
    let keys: Vec<&str> = v["tasks"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut want = vec![
        "key",
        "junction",
        "junction_label",
        "step_from",
        "action",
        "assignee_email",
        "assignee_name",
        "assignee_missing",
        "assignee_source",
        "has_draft",
        "object_type",
        "object_id",
        "title",
        "started_at",
        "due_on",
        "overdue_days",
        "carried_count",
        "count",
        "can_mark_done",
        "hubspot_url",
        "app_url",
    ];
    let mut got = keys.clone();
    got.sort();
    want.sort();
    assert_eq!(got, want);
    assert_eq!(v["tasks"][0]["object_type"], "deal");
    assert_eq!(v["tasks"][0]["assignee_source"], "confirmed");
    // J06 には 2-2 の下書きの部品が登録されているので true
    assert_eq!(v["tasks"][0]["has_draft"], true);
    assert_eq!(v["tasks"][0]["count"], serde_json::Value::Null);
    let mut top: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    top.sort();
    assert_eq!(
        top,
        [
            "as_of",
            "carried",
            "enabled",
            "problems",
            "stale",
            "tasks",
            "unread_rules"
        ]
    );
    let _ = jst();
}

// ---------------------------------------------------------------------------
// PR #756 の確認で見つかった所
// ---------------------------------------------------------------------------

#[test]
fn j04_新規営業の架電日が入っていれば数えない() {
    let run = Run::new();
    let mut called = unworked("6", "301", "2026-12-07T01:00:00Z", "");
    called
        .props
        .insert("risuto_kadennbi".into(), "2026-12-08".into());
    let out = run.run(
        "J04",
        &[called, unworked("7", "301", "2026-12-07T01:00:00Z", "")],
    );
    assert_eq!(out.tasks.len(), 1);
    assert_eq!(out.tasks[0].count, Some(1));
}

#[test]
fn j11_始まりの日にした架電でも消える() {
    let run = Run::new();
    let lost = |prop: &str, last: &str| {
        winback(
            staged(
                "61",
                "62583420",
                "155012224",
                "2026-09-10T01:00:00Z",
                &[(prop, last), ("hubspot_owner_id", "102")],
            ),
            "show",
        )
    };
    // 始まりは 2026-12-09。その日の架電 (日付型) で消える
    run.none("J11", &[lost("bpo_20", "2026-12-09")]);
    run.none("J11", &[lost("risuto_kadennbi", "2026-12-09")]);
    // 前の日の架電では消えない
    run.one("J11", &[lost("bpo_20", "2026-12-08")]);
    run.one("J11", &[lost("risuto_kadennbi", "2026-12-08")]);
}

#[test]
fn j11_ターゲット外は外し_新しい商談実施済リードも見る_読む項目に入った時刻がある() {
    let run = Run::new();
    run.none(
        "J11",
        &[winback(
            staged("62", "62583420", "155012220", "2026-09-10T01:00:00Z", &[]),
            "show",
        )],
    );
    run.one(
        "J11",
        &[winback(
            staged("63", "913508269", "1387986832", "2026-09-10T01:00:00Z", &[]),
            "show",
        )],
    );
    // 再アプローチの必要なしは外す
    run.none(
        "J11",
        &[winback(
            staged("66", "913508269", "1388087372", "2026-09-10T01:00:00Z", &[]),
            "show",
        )],
    );
    // 今のステージに入った日は 1 つの項目で読む (ステージごとの項目は無いステージがあるので読まない)
    let props = run.rule("J11").properties();
    assert!(props.contains(&super::rules::CURRENT_STAGE_ENTERED.to_string()));
    assert!(
        !props
            .iter()
            .any(|p| p.starts_with("hs_v2_date_entered_")
                && p != super::rules::CURRENT_STAGE_ENTERED),
        "{props:?}"
    );
    assert!(props.contains(&"risuto_kadennbi".to_string()));
}

#[test]
fn j11の検索はステージごとの項目を使わず_今のステージに入った日とステージで絞る() {
    let run = Run::new();
    let rule = run.rule("J11");
    let (d, y) = run.cfg.holiday_set();
    let cal = BusinessCalendar::new(d, y);
    let plan = super::read::plan(&rule, &pipelines(), at(NOW).date_naive(), &cal, 90, false)
        .expect("J11 の読み方");
    let text = format!("{:?}", plan.searches);
    // 計算していないステージの項目 (検索ごと断られる) を条件に入れない
    for s in ["1422059151", "1387986832", "1388087375", "1388087378"] {
        assert!(!text.contains(&format!("hs_v2_date_entered_{s}")), "{text}");
    }
    assert!(text.contains(super::rules::CURRENT_STAGE_ENTERED), "{text}");
    assert!(text.contains("\"IN\""), "{text}");
    assert!(text.contains("1387986832"), "ステージでは絞る: {text}");
}

#[test]
fn 範囲の外は今日の時点で消える記録を数えない() {
    let run = Run::new();
    // 1 年前に済んだ商談は「止まっている」に数えない
    let out = run.run(
        "J07",
        &[meeting("24", SHO, "52035886", "2025-10-10T05:00:00Z")],
    );
    assert!(out.tasks.is_empty());
    assert_eq!(out.out_of_range, 0);
    // 何年も前に失注し、その後に架電した取引も数えない
    let out = run.run(
        "J11",
        &[staged(
            "64",
            "62583420",
            "155012224",
            "2023-01-10T01:00:00Z",
            &[("bpo_20", "2024-01-10")],
        )],
    );
    assert_eq!(out.out_of_range, 0);
    // 架電していなければ数える
    let out = run.run(
        "J11",
        &[winback(
            staged("65", "62583420", "155012224", "2023-01-10T01:00:00Z", &[]),
            "show",
        )],
    );
    assert_eq!(out.out_of_range, 1);
}

#[test]
fn j24_継続のヨミと終わったステージのどれに入っても消える() {
    let run = Run::new();
    let ids: Vec<String> = run
        .rule("J24")
        .not_stages
        .iter()
        .map(|(_, s)| s.clone())
        .collect();
    // ヨミ 4・継続済・解約済 4 (架電禁止先を含む)・オプション 2・マーケ関連
    assert_eq!(ids.len(), 12);
    for id in &ids {
        run.none("J24", &[expiring(id, "2027-02-10", "")]);
    }
    // 継続 MTG の最中は残る (ヨミが付くまで)
    run.one("J24", &[expiring("52016157", "2027-02-10", "")]);
    run.one("J24", &[expiring("164378760", "2027-02-10", "")]);
}

#[test]
fn j23_オプション系は外し_基本料プランは残す() {
    let run = Run::new();
    for id in ["1049738304", "1281526627", "1278456227"] {
        run.none("J23", &[expiring(id, "2027-03-10", "")]);
    }
    run.one("J23", &[expiring("121846962", "2027-03-10", "")]);
}

#[test]
fn j22_求人出稿完了と早巻きも定期mtgに出る() {
    let run = Run::new();
    for id in ["52016155", "1281184160"] {
        run.one(
            "J22",
            &[staged(
                "95",
                NOU,
                id,
                "2026-11-11T01:00:00Z",
                &[("consultant", "201")],
            )],
        );
    }
}

#[test]
fn j25_解約済架電禁止先はfsに戻さない() {
    let run = Run::new();
    let mut r = staged("96", NOU, "1016664339", "2026-09-10T01:00:00Z", &[]);
    r.newer_company_deal = Some(false);
    run.none("J25", &[r]);
}

#[test]
fn 祝日と振替休日は営業日に数えない() {
    let run = Run::new();
    for h in ["2026-11-23", "2027-01-11", "2027-03-22", "2027-05-04"] {
        assert!(!run.cal.is_business_day(d(h)), "{h}");
    }
    assert!(run.cal.is_business_day(d("2027-01-12")));
    // 1/8 (金) の 1 営業日後は 1/12 (火)。1/11 は成人の日
    assert_eq!(run.cal.add(d("2027-01-08"), 1), d("2027-01-12"));
}

#[test]
fn any_ofとowner_in_teamの形の検査() {
    let mut v: serde_json::Value = serde_json::from_str(DEFAULT_RULES_JSON).unwrap();
    let j06 = v["rules"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["id"] == "J06")
        .unwrap();
    // any_of の中に時刻の条件は書けない、チームの名前が空は書けない
    j06["conditions"] = serde_json::json!([{ "op": "any_of", "conditions": [
        { "op": "date_not_passed", "property": "bpo_20" },
        { "op": "owner_in_team", "property": "hubspot_owner_id", "teams": [] }
    ]}]);
    let e = FlowConfig::parse(&v.to_string()).unwrap_err();
    assert!(e.iter().any(|x| x.contains("any_of")), "{e:?}");
    assert!(e.iter().any(|x| x.contains("チームの名前")), "{e:?}");
}

#[test]
fn ユニット長の決まりは確かめたユニットごとに1つ出る() {
    let mut run = Run::new();
    // だれも確かめていなければ、仮の 1 チームの 1 行だけ (ほかのユニット長の決まりは出さない)
    let tasks = run.run("J05b", &[]).tasks;
    assert_eq!(tasks.len(), 1);
    assert_eq!(
        super::detect::unit_of_key("J05b", &tasks[0].key),
        Some(super::rules::PROVISIONAL_UNIT)
    );
    assert_ne!(tasks[0].assignee_source, super::AssigneeSource::Confirmed);
    assert!(run.run("J01c", &[]).tasks.is_empty());
    for (k, v) in [
        ("ユニット長:第1", "lead1@example.com"),
        ("ユニット長:第2", "lead2@example.com"),
        ("ユニット長:第3", ""),
    ] {
        run.cfg.roles.insert(k.into(), v.into());
    }
    let tasks = run.run("J05b", &[]).tasks;
    let got: Vec<_> = tasks
        .iter()
        .map(|t| {
            (
                super::detect::unit_of_key("J05b", &t.key).unwrap(),
                t.assignee_email.as_deref().unwrap(),
                t.assignee_source,
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("第1", "lead1@example.com", super::AssigneeSource::Confirmed),
            ("第2", "lead2@example.com", super::AssigneeSource::Confirmed),
        ]
    );
    assert!(tasks[0].title.contains("第1"));
    // 済みの印はユニットごと
    run.done.insert(tasks[0].key.clone());
    assert_eq!(run.run("J05b", &[]).tasks.len(), 1);
    assert_eq!(
        super::detect::unit_of_key("J01b", "J01b:cal:2026-12-28"),
        None
    );
}

#[test]
fn 確かめた役割の形の検査() {
    let m = parse_confirmed_roles(r#"{"SV":"sv2@example.com","ユニット長:第1":""}"#).unwrap();
    assert!(parse_confirmed_roles(r#"{"ユニット長":"a@example.com"}"#).is_err());
    assert_eq!(m.get("SV").map(String::as_str), Some("sv2@example.com"));
    assert!(parse_confirmed_roles(r#"{"部長":"a@example.com"}"#).is_err());
    assert!(parse_confirmed_roles(r#"{"SV":"アドレスでない"}"#).is_err());
    assert!(parse_confirmed_roles("[1,2]").is_err());
}

#[test]
fn 退職した人は担当にせず次の決め方へ_最後はfallback() {
    let mut run = Run::new();
    run.owners.get_mut("102").unwrap().active = false;
    let lost = winback(
        staged(
            "67",
            "62583420",
            "155012224",
            "2026-09-10T01:00:00Z",
            &[("hubspot_owner_id", "102")],
        ),
        "show",
    );
    // J11 は担当 → 事業部長
    let t = run.one("J11", &[lost.clone()]);
    assert_eq!(t.assignee_email.as_deref(), Some("head@example.com"));
    // 事業部長も空なら fallback
    run.cfg.roles.insert("事業部長".into(), String::new());
    let t = run.one("J11", &[lost]);
    assert_eq!(t.assignee_email.as_deref(), Some("fallback@example.com"));
    assert!(t.assignee_missing);
}

/// D193: 取引の担当だけで決まる行は、担当が退職・空なら確かめた事業部長に出し、行の文にそう書く。
/// 事業部長が確かめられていなければ (候補のまま・空)、今までどおり代わりの宛先 (fallback)
#[test]
fn 担当が退職空の営業の行は確かめた事業部長に出す() {
    use super::detect::INSTEAD_ACTION;
    use super::AssigneeSource;
    let mut run = Run::new();
    run.owners.get_mut("102").unwrap().active = false;
    let apo = |owner: &str| {
        let mut r = meeting("24", SHO, "52035886", "2026-12-17T05:00:00Z");
        r.props.insert("hubspot_owner_id".into(), owner.into());
        r
    };
    // 今いる担当: その人に出し、文はそのまま
    let t = run.one("J07", &[apo("101")]);
    assert_eq!(t.assignee_email.as_deref(), Some("fs1@example.com"));
    assert_eq!(t.assignee_source, AssigneeSource::DealField);
    assert_ne!(t.action, INSTEAD_ACTION);
    // 退職した担当・空の担当: 事業部長に出す。担当を付け直してもらうだけで、
    // 下書き・「済み」は出さず、取引を HubSpot で開く (D194)
    for owner in ["102", ""] {
        let t = run.one("J07", &[apo(owner)]);
        assert_eq!(
            t.assignee_email.as_deref(),
            Some("head@example.com"),
            "{owner}"
        );
        assert!(!t.assignee_missing);
        assert_eq!(t.assignee_source, AssigneeSource::Instead);
        assert_eq!(
            t.action,
            "担当が退職・空です。HubSpot で担当を付け直してください"
        );
        assert!(!t.has_draft && !t.can_mark_done);
        // 開くのはこの行 (HubSpot へは「HubSpot で開く」の 1 つだけ)。朝の知らせで付け直しの行と分かる名前
        assert_eq!(t.app_url, Some(super::links::row_url(&t.key)));
        assert!(t.hubspot_url.contains("hubspot.com"));
        assert_eq!(t.junction_label, "商談の前日の確認（担当の付け直し）");
    }
    // 担当者の一覧をまだ一度も読めていない (空) 間は、今いる担当も退職に見えるので、代わりの役割を使わない
    let owners = std::mem::take(&mut run.owners);
    let t = run.one("J07", &[apo("101")]);
    assert_eq!(t.assignee_email.as_deref(), Some("fallback@example.com"));
    assert!(t.assignee_missing);
    run.owners = owners;
    // 事業部長が候補のままなら、候補の人には出さず fallback (今の代わりの宛先)
    run.cfg.roles.insert("事業部長".into(), String::new());
    run.cfg
        .role_candidates
        .insert("事業部長".into(), "maybe@example.com".into());
    let t = run.one("J07", &[apo("102")]);
    assert_eq!(t.assignee_email.as_deref(), Some("fallback@example.com"));
    assert!(t.assignee_missing);
    assert_ne!(t.action, INSTEAD_ACTION);
}

/// D193: コンサル担当だけで決まる行は、担当が退職・空なら確かめたマネージャーに出す
#[test]
fn コンサル担当が退職空の行は確かめたマネージャーに出す() {
    let mut run = Run::new();
    run.owners.get_mut("201").unwrap().active = false;
    // 満了日を過ぎた契約 (J24b) と、定期 MTG (J22)
    let t = run.one("J24b", &[expiring("52016156", "2026-12-15", "")]);
    assert_eq!(t.assignee_email.as_deref(), Some("manager@example.com"));
    assert_eq!(t.action, super::detect::INSTEAD_ACTION);
    assert_eq!(t.assignee_source, super::AssigneeSource::Instead);
    let mut r = staged("26", NOU, "52016156", "2026-11-01T01:00:00Z", &[]);
    r.props.insert("consultant".into(), String::new());
    let t = run.one("J22", &[r]);
    assert_eq!(t.assignee_email.as_deref(), Some("manager@example.com"));
    // 決まりの表で、取引の担当・コンサル担当だけで決まる行には全部、代わりの役割がある
    use super::rules::Assignee;
    for r in &run.cfg.rules {
        let owner = r.assignee.iter().find_map(|a| match a {
            Assignee::OwnerProperty(p) => Some(p.as_str()),
            _ => None,
        });
        let roles: Vec<&Assignee> = r
            .assignee
            .iter()
            .filter(|a| !matches!(a, Assignee::OwnerProperty(_) | Assignee::RoleWhile(_)))
            .collect();
        let want = match owner {
            Some("hubspot_owner_id")
                if roles.is_empty() || matches!(roles[..], [Assignee::Instead(_)]) =>
            {
                Some("事業部長")
            }
            Some("consultant")
                if roles.is_empty() || matches!(roles[..], [Assignee::Instead(_)]) =>
            {
                Some("マネージャー")
            }
            _ => None,
        };
        // BPO の取引 (J04d) は、担当が退職・空なら SV に出す
        let want = if r.id == "J04d" {
            want.map(|_| "SV")
        } else {
            want
        };
        if let Some(role) = want {
            assert_eq!(roles, [&Assignee::Instead(role.into())], "{}", r.id);
        }
    }
}

/// D193: 退職した人の名前のまま・担当が空の未架電の取引は、J04 と同じ条件で数えた件数を事業部長に 1 行で出す。
/// 人の名前は出さず、預かり (J03) にもしない
#[test]
fn 退職した人と担当が空の未架電は事業部長に件数の1行() {
    use super::read::{ORPHAN_EMPTY, ORPHAN_KIND, ORPHAN_RETIRED};
    let run = Run::new();
    let orphan = |id: &str, kind: &str, n: u32| {
        let mut r = unworked(id, "", "2026-12-07T01:00:00Z", "");
        r.props.remove("hubspot_owner_id");
        r.props.insert(ORPHAN_KIND.into(), kind.into());
        r.weight = Some(n);
        r
    };
    let recs = [
        unworked("1", "301", "2026-12-07T01:00:00Z", ""),
        orphan("2", ORPHAN_RETIRED, 3),
        orphan("3", ORPHAN_EMPTY, 2),
    ];
    let mut tasks = run.run("J04", &recs).tasks;
    run.holding(NOW, &mut tasks);
    let t = tasks
        .iter()
        .find(|t| t.key == "J04:owner:none")
        .expect("退職・空の行");
    assert_eq!(t.count, Some(5));
    assert_eq!(t.title, "退職した人の名前のまま・担当が空の取引");
    assert_eq!(t.assignee_email.as_deref(), Some("head@example.com"));
    assert!(
        t.action.starts_with("担当が退職・空です。HubSpot で担当を付け直してください（退職した人の名前のまま 3 件・担当が空 2 件。"),
        "{}",
        t.action
    );
    // 行を開くと「取引を並べる」(退職した人の分も並ぶ)
    assert_eq!(
        t.app_url.as_deref(),
        Some("/app/flow?task=J04%3Aowner%3Anone")
    );
    assert_eq!(t.junction_label, "配ったリストに架電する（担当の付け直し）");
    // 今いる人の行はそのまま
    assert!(tasks.iter().any(|t| t.key == "J04:owner:301"));
    assert!(!tasks.iter().any(|t| t.junction == "J03"));
}

/// D193: 担当が空の取引は、作成日が 1 年前でも数え (見る範囲の下限なし)、「前から残っているもの」に畳まない
#[test]
fn 担当が空の古い未架電も数えて普通の行に出す() {
    use super::read::{ORPHAN_EMPTY, ORPHAN_KIND};
    let mut run = Run::new();
    run.go_live = NaiveDate::from_ymd_opt(2026, 12, 21);
    let mut r = unworked("5", "", "2025-12-01T01:00:00Z", "");
    r.props.remove("hubspot_owner_id");
    r.props.insert(ORPHAN_KIND.into(), ORPHAN_EMPTY.into());
    r.weight = Some(4);
    let out = run.run("J04", &[r.clone()]);
    let t = out
        .tasks
        .iter()
        .find(|t| t.key == "J04:owner:none")
        .expect("前から残っているものに畳まない");
    assert_eq!(t.count, Some(4));
    assert!(!super::worker::is_carried(t, run.go_live));
    assert_eq!(out.out_of_range, 0);
    // ふつうの担当の取引も、90 日を過ぎても数える (D236)
    let old = unworked("6", "301", "2025-12-01T01:00:00Z", "");
    let out = run.run("J04", &[old]);
    assert_eq!((out.tasks.len(), out.out_of_range), (1, 0));
}

#[test]
fn 月の最後の営業日の3営業日前に出る() {
    let run = Run::new();
    let of = |now: &str| run.at("J16b", now, &[]).tasks[0].key.clone();
    // 2026-11 の最後の営業日は 11/30 (月)。3 営業日前は 11/25 (水)
    assert!(of("2026-11-25T09:00:00+09:00").ends_with(":cal:2026-11-25"));
    assert!(of("2026-11-24T09:00:00+09:00").contains(":cal:2026-10-"));
}

#[test]
fn 使う項目がhubspotに無い決まりだけを止め_応募は作成日から数える() {
    use super::rules::{
        check_properties, DateSource, ObjectKind, ObjectProperties, CURRENT_STAGE_ENTERED,
    };
    let run = Run::new();
    let all = |o: ObjectKind| -> std::collections::BTreeSet<String> {
        let mut s: std::collections::BTreeSet<String> = run
            .rules
            .iter()
            .filter(|r| r.rule.object == o)
            .flat_map(|r| r.properties())
            .collect();
        s.insert(CURRENT_STAGE_ENTERED.into());
        s.insert(o.created_property().into());
        s
    };
    // 全部あれば何も止めない
    let props = ObjectProperties {
        deals: all(ObjectKind::Deal),
        applicants: all(ObjectKind::Applicant),
    };
    let (kept, problems) = check_properties(run.rules.clone(), &props);
    assert_eq!(kept.len(), run.rules.len());
    assert!(problems.is_empty(), "{problems:?}");

    // J11 だけが使う項目が無い: J11 だけ止め、番号は出さない
    let mut deals = all(ObjectKind::Deal);
    deals.remove("bpo_20");
    let only_j11: Vec<&str> = run
        .rules
        .iter()
        // 電話したかを見るだけの項目 (J04c) は、無くても止めない
        .filter(|r| {
            r.properties().contains(&"bpo_20".to_string()) && r.rule.show_properties.is_empty()
        })
        .map(|r| r.rule.id.as_str())
        .collect();
    let props = ObjectProperties {
        deals,
        applicants: all(ObjectKind::Applicant),
    };
    let (kept, problems) = check_properties(run.rules.clone(), &props);
    for id in &only_j11 {
        assert!(
            !kept.iter().any(|r| r.rule.id == *id),
            "{id} を止めていない"
        );
    }
    assert_eq!(kept.len(), run.rules.len() - only_j11.len());
    assert_eq!(problems.len(), only_j11.len(), "{problems:?}");
    assert!(problems
        .iter()
        .all(|p| p.contains("項目が無いため判定できません")));
    assert!(
        problems
            .iter()
            .all(|p| !p.contains("J1") && !p.contains("bpo_20")),
        "{problems:?}"
    );

    // 応募に今のステージに入った日が無い: 作成日から数え、そう書く (止めない)
    let mut apps = all(ObjectKind::Applicant);
    apps.remove(CURRENT_STAGE_ENTERED);
    let props = ObjectProperties {
        deals: all(ObjectKind::Deal),
        applicants: apps,
    };
    let mut rules = run.rules.clone();
    for r in rules.iter_mut().filter(|r| r.rule.id == "J21") {
        // 既定の J21 は作成日から数えるので、ステージに入った日から数える形にして確かめる
        r.rule.start_property = None;
    }
    let (kept, problems) = check_properties(rules, &props);
    let j21 = kept
        .iter()
        .find(|r| r.rule.id == "J21")
        .expect("J21 は止めない");
    assert_eq!(
        j21.rule.date_source(),
        Some(DateSource::Property {
            property: "hs_createdate".into()
        })
    );
    assert!(!j21
        .properties()
        .contains(&CURRENT_STAGE_ENTERED.to_string()));
    assert!(problems
        .iter()
        .any(|p| p.contains("「応募の一次対応」") && p.contains("作成日から数えています")));
    // 取引に無ければ、その決まりは止める (作成日に落とさない)
    let mut deals = all(ObjectKind::Deal);
    deals.remove(CURRENT_STAGE_ENTERED);
    let props = ObjectProperties {
        deals,
        applicants: all(ObjectKind::Applicant),
    };
    let (kept, _) = check_properties(run.rules.clone(), &props);
    assert!(!kept.iter().any(|r| r.rule.id == "J11"));
    assert!(
        kept.iter().any(|r| r.rule.id == "J07"),
        "日付の項目で数える決まりは残す"
    );
}

#[test]
fn j21_応募から7日を過ぎた分は件数だけにし_7日以内は動かし始める日より前でも出す() {
    let app = |id: &str, created: &str| {
        rec(
            id,
            APP,
            "1343099551",
            &[("ichijitaiounoumu", "必要"), ("hs_createdate", created)],
        )
    };
    let recs = [
        app("1", "2026-12-08T14:59:00Z"),
        app("2", "2026-12-08T15:01:00Z"),
        app("3", "2026-12-15T01:00:00Z"),
    ];
    let ids = |out: &RuleOutput| -> Vec<String> {
        out.tasks.iter().map(|t| t.object_id.clone()).collect()
    };
    // 12/16 の 7 日前は 12/09 (日本時間)
    let mut run = Run::new();
    let out = run.run("J21", &recs);
    assert_eq!(ids(&out), ["2", "3"]);
    assert_eq!(out.out_of_range, 1);
    // 動かし始める日より前の応募も、7 日以内なら畳まずに出し、期限は動かし始める日にする
    run.go_live = NaiveDate::from_ymd_opt(2026, 12, 18);
    let out = run.run("J21", &recs);
    assert_eq!(ids(&out), ["2", "3"]);
    assert_eq!(out.out_of_range, 1);
    for t in &out.tasks {
        assert_eq!((t.due_on.as_str(), t.overdue_days), ("2026-12-18", 0));
        assert!(!super::worker::is_carried(t, run.go_live));
    }
    // 期限が動かし始める日より後なら、そのまま (応募の翌営業日)
    run.go_live = NaiveDate::from_ymd_opt(2026, 12, 15);
    let out = run.run("J21", &recs[2..]);
    assert_eq!(out.tasks[0].due_on, "2026-12-16");
}

#[test]
fn j21_対応開始のステージにいる応募も出る() {
    let run = Run::new();
    let r = rec(
        "501",
        APP,
        "1480130154",
        &[
            ("ichijitaiounoumu", "必要"),
            ("hs_createdate", "2026-12-15T01:00:00Z"),
        ],
    );
    run.one("J21", &[r]);
}

#[test]
fn j17b_担当が入り初回mtgの予定日の記録が無ければ担当に出て_記録か済みで消える() {
    let mut run = Run::new();
    let deal = |consultant: &str, mtg: &str| {
        staged(
            "81",
            NOU,
            BEFORE_MTG,
            "2026-12-14T01:00:00Z",
            &[("consultant", consultant), ("record:first_mtg_date", mtg)],
        )
    };
    let t = run.one("J17b", &[deal("201", "")]);
    assert_eq!(t.assignee_email.as_deref(), Some("cs1@example.com"));
    assert!(t.can_mark_done);
    assert!(t.has_draft, "2-8 の下書きが付く");
    assert_eq!(t.due_on, "2026-12-15");
    run.none("J17b", &[deal("", "")]);
    run.none("J17b", &[deal("201", "2027-01-08")]);
    run.done.insert(t.key);
    run.none("J17b", &[deal("201", "")]);
}

#[test]
fn j20b_掲載前の確認はそろうまで出て_j20より期限が先() {
    let run = Run::new();
    let deal = |ok: &str| {
        staged(
            "92",
            NOU,
            "52016154",
            "2026-12-10T01:00:00Z",
            &[("consultant", "201"), ("record:prepublish_ok", ok)],
        )
    };
    let t = run.one("J20b", &[deal("")]);
    assert!(t.has_draft, "3-5 の下書きが付く");
    let j20 = run.one("J20", &[deal("")]);
    assert!(t.due_on < j20.due_on, "{} / {}", t.due_on, j20.due_on);
    run.none("J20b", &[deal("2026-12-14")]);
}

/// D241・D133: 公開中の求人がある取引には J20 を出さず、J20b はこれから公開する求人が残っているときだけ出す。
/// 求人を読めなかった (印が無い) ときは今の形のまま出す
#[test]
fn j20は公開中の求人があれば出さず_j20bは残りがあるときだけ_読めなければ今のまま() {
    use super::detect::{LIVE_LISTING, PENDING_LISTING};
    let run = Run::new();
    let deal = |live: Option<&str>, pending: Option<&str>| {
        let mut r = staged(
            "92",
            NOU,
            "52016154",
            "2026-12-10T01:00:00Z",
            &[("consultant", "201"), ("record:prepublish_ok", "")],
        );
        for (k, v) in [(LIVE_LISTING, live), (PENDING_LISTING, pending)] {
            if let Some(v) = v {
                r.props.insert(k.into(), v.into());
            }
        }
        r
    };
    run.none("J20", &[deal(Some("yes"), Some("no"))]);
    run.none("J20", &[deal(Some("yes"), Some("yes"))]);
    run.one("J20", &[deal(Some("no"), Some("yes"))]);
    run.one("J20", &[deal(None, None)]);
    run.none("J20b", &[deal(Some("yes"), Some("no"))]);
    run.one("J20b", &[deal(Some("yes"), Some("yes"))]);
    run.one("J20b", &[deal(Some("no"), Some("no"))]);
    run.one("J20b", &[deal(None, None)]);
}

/// D318: 確かめる求人が無ければ理由を書き、「直しが要る」なら直す行に変え、公開中の求人の確認がそろえば続きの行を出す
#[test]
fn 掲載前の確認は_理由と直しと_ほかの媒体に載せる続きを出す() {
    use super::detect::{FIX_LISTINGS, LIVE_LISTING, NO_CHECK_LISTING, PENDING_LISTING};
    let run = Run::new();
    let deal = |live: &str, pending: &str, ok: &str, fix: Option<&str>| {
        let mut r = staged(
            "92",
            NOU,
            "52016154",
            "2026-12-01T01:00:00Z",
            &[("consultant", "201"), ("record:prepublish_ok", ok)],
        );
        r.props.insert(LIVE_LISTING.into(), live.into());
        r.props.insert(PENDING_LISTING.into(), pending.into());
        r.props
            .extend(fix.map(|n| (FIX_LISTINGS.to_string(), n.to_string())));
        r
    };
    let action = |d| run.one("J20b", &[d]).action;
    assert!(action(deal("no", "no", "", None)).contains(NO_CHECK_LISTING));
    assert!(!action(deal("yes", "yes", "", None)).contains(NO_CHECK_LISTING));
    let fix = action(deal("yes", "yes", "", Some("2")));
    assert!(
        fix.starts_with("今の求人を直して") && fix.contains("2 件"),
        "{fix}"
    );
    // 確認がそろう前は、公開中の求人がある取引に J20 を出さない (D241)
    run.none("J20", &[deal("yes", "yes", "", None)]);
    let next = run.one("J20", &[deal("yes", "yes", "2026-12-14", None)]);
    assert!(next.action.contains("ほかの媒体"), "{}", next.action);
    assert_eq!(next.due_on, "2026-12-21", "確認した日の 5 営業日後");
    // 公開中の求人が無ければ、今までの行のまま
    let plain = run.one("J20", &[deal("no", "yes", "2026-12-14", None)]);
    assert!(!plain.action.contains("ほかの媒体"), "{}", plain.action);
}

/// D133: 保存した決まりの表に新しい欄 (live_listing) が無ければ、今までの形で出し、画面に知らせる
#[test]
fn 保存した表にlive_listingが無ければ今の形で出して知らせる() {
    let mut cfg = super::rules::FlowConfig::default_rules();
    assert!(cfg.rules_without_live_listing().is_empty());
    for r in &mut cfg.rules {
        if r.id == "J20" || r.id == "J20b" {
            r.live_listing = None;
        }
    }
    assert_eq!(
        cfg.rules_without_live_listing(),
        ["掲載前の確認", "求人を掲載する"]
    );
    // 取引以外の決まり・中身の無い欄は保存できない
    let mut bad = super::rules::FlowConfig::default_rules();
    for r in &mut bad.rules {
        if r.id == "J21" || r.id == "J20" {
            r.live_listing = Some(Default::default());
        }
    }
    let e = bad.validate().unwrap_err();
    assert_eq!(
        e.iter().filter(|m| m.contains("live_listing")).count(),
        2,
        "{e:?}"
    );
}

#[test]
fn j18とj19は境目の日に両方出ず_すき間も無い() {
    let run = Run::new();
    let deal = |start: NaiveDate| {
        let entered = (start - chrono::Duration::days(10))
            .format("%Y-%m-%dT01:00:00Z")
            .to_string();
        staged(
            "82",
            NOU,
            BEFORE_MTG,
            &entered,
            &[
                ("consultant", "201"),
                ("hubspot_owner_id", "101"),
                ("contract_start_date", &start.format("%Y-%m-%d").to_string()),
            ],
        )
    };
    let base = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
    for s in 0..45 {
        let start = base + chrono::Duration::days(s);
        let r = deal(start);
        // 契約開始日の 2 日前から、開始日の 12 日後まで (年末年始の休みもまたぐ)
        for d in -2..=12 {
            let today = start + chrono::Duration::days(d);
            let now = format!("{}T10:00:00+09:00", today.format("%Y-%m-%d"));
            let j18 = run.at("J18", &now, std::slice::from_ref(&r)).tasks.len();
            let j19 = run.at("J19", &now, std::slice::from_ref(&r)).tasks.len();
            assert_eq!(
                j18 + j19,
                1,
                "契約開始日 {start} の {today}: J18 {j18} 件 / J19 {j19} 件"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 通しの試験で見つかった切れ目 (6-6)
// ---------------------------------------------------------------------------

/// D112: 確かめた商談の日が今の商談日と同じ間だけ、前日の確認が消える
#[test]
fn j07_確かめた記録で消え_商談日が変わればまた出る() {
    let run = Run::new();
    let with = |confirmed: &str| {
        let mut m = meeting("20", SHO, "52035886", "2026-12-17");
        m.props
            .insert("record:meeting_confirmed".into(), confirmed.into());
        m
    };
    run.one("J07", &[with("")]);
    run.none("J07", &[with("2026-12-17")]);
    // 前の商談日の確認は効かない
    run.one("J07", &[with("2026-12-10")]);
    // D121 (商談メモが付いたら J08b に譲る) と両方が残っている
    assert_eq!(run.rule("J07").rule.yield_to, ["J08b"]);
}

/// D113・D235・D237: 次の予定が過ぎたか空の商談を、担当ごとに 1 行、毎日出す
#[test]
fn j08c_止まっている商談を担当ごとに予定が過ぎた次の日から出し続ける() {
    let run = Run::new();
    let deal = |id: &str, next: &str, moved: &str| {
        staged(
            id,
            SHO,
            "52035889",
            "2026-11-16T01:00:00Z",
            &[
                ("hubspot_owner_id", "101"),
                ("risuto_saikadennbi", next),
                ("notes_last_updated", moved),
            ],
        )
    };
    let recent = "2026-12-10T01:00:00Z";
    let monday = "2026-12-21T10:00:00+09:00";
    let count = |now: &str, d: FlowRecord| {
        let out = run.at("J08c", now, &[winback(d, "show")]);
        out.tasks.first().map(|t| t.count)
    };
    // 予定 (12/15) が過ぎた次の日 (水曜) から出す。当日は出さない (D235)
    let passed = deal("1", "2026-12-15", recent);
    let day = "2026-12-15T10:00:00+09:00";
    assert_eq!(count(day, passed.clone()), None);
    assert_eq!(count(NOW, passed.clone()), Some(Some(1)));
    // 過ぎた日を別の過ぎた日に入れ直しても消えない。先の日を入れるまで残る
    assert_eq!(
        count(monday, deal("7", "2026-12-20", recent)),
        Some(Some(1))
    );
    assert_eq!(count(monday, passed.clone()), Some(Some(1)));
    // 次の日付から 90 日を過ぎても消えない (D235)
    let mut long = deal("8", "2026-07-01", recent);
    long.props
        .insert(entered("52035889"), "2026-06-01T01:00:00Z".into());
    assert_eq!(count(monday, long), Some(Some(1)));
    // 予定が先にある
    assert_eq!(count(monday, deal("2", "2026-12-25", recent)), None);
    // 今のステージに入る前の古い予定は、予定とみなさない。空なら、動いたばかりでも出す (D237)
    assert_eq!(
        count(monday, deal("3", "2026-10-01", recent)),
        Some(Some(1))
    );
    assert_eq!(count(monday, deal("9", "", recent)), Some(Some(1)));
    let old = deal("4", "2026-10-01", "2026-12-01T01:00:00Z");
    assert_eq!(count(monday, old.clone()), Some(Some(1)));
    // FS が入れる FS次回アクション日も予定に数える (D164)
    let action = |day: &str| {
        let mut d = deal("6", "", "2026-12-01T01:00:00Z");
        d.props.insert("date_of_next_action".into(), day.into());
        d
    };
    assert_eq!(count(monday, action("2026-12-25")), None);
    assert_eq!(count(monday, action("2026-12-15")), Some(Some(1)));
    // 動きの日が空なら、ステージに入った日から
    let silent = deal("5", "", "");
    let shown = [passed, old, silent].map(|d| winback(d, "show"));
    let t = run.at("J08c", monday, &shown);
    assert_eq!(t.tasks.len(), 1);
    assert_eq!(t.tasks[0].count, Some(3));
    assert_eq!(t.tasks[0].key, "J08c:owner:101");
    assert_eq!(
        t.tasks[0].assignee_email.as_deref(),
        Some("fs1@example.com")
    );
}

/// D168・D175: 新規営業のキャンセルは担当ごと、BPO の案件差戻は SV に全部で 1 行の件数で、月曜から出す
#[test]
fn キャンセルは担当ごと_差戻は全部で1行の件数にする() {
    let run = Run::new();
    let monday = "2026-12-21T10:00:00+09:00";
    let old = "2026-12-01T01:00:00Z";
    let off = |id: &str, stage: &str, next: &str| {
        let owner = ("hubspot_owner_id", "101");
        winback(
            staged(id, SHO, stage, old, &[owner, ("date_of_next_action", next)]),
            "show",
        )
    };
    let recs = [
        off("1", "1422048803", "2026-12-15"),
        off("2", "1422048804", ""),
        off("3", "1422048803", "2026-12-25"), // まだ先
        off("4", "1422048803", "2026-11-01"), // キャンセルになる前の日
    ];
    let t = run.at("J08d", monday, &recs).tasks;
    assert_eq!(t.len(), 1);
    assert_eq!((t[0].key.as_str(), t[0].count), ("J08d:owner:101", Some(3)));
    assert_eq!(t[0].assignee_email.as_deref(), Some("fs1@example.com"));
    let back = |id: &str, owner: &str| {
        staged(
            id,
            BPO,
            "1095457877",
            "2026-12-16T01:00:00Z",
            &[("hubspot_owner_id", owner)],
        )
    };
    let recs = [back("1", "101"), back("2", "301"), back("3", "")];
    run.none("J06d", &recs); // 水曜の今日は待つ
    let t = run.at("J06d", monday, &recs).tasks;
    assert_eq!(t.len(), 1);
    assert_eq!((t[0].key.as_str(), t[0].count), ("J06d:owner:all", Some(3)));
    assert_eq!(t[0].assignee_email.as_deref(), Some("sv@example.com"));
}

/// D109: 商談未実施処理。次回架電日が過ぎた翌営業日から。空のものはステージに入った翌営業日から
#[test]
fn j09b_実施できなかった商談を担当ごとに出す() {
    let run = Run::new();
    let deal = |id: &str, entered: &str, next: &str| {
        let props = [("hubspot_owner_id", "101"), ("bpo_13", next)];
        winback(staged(id, BPO, "1330563334", entered, &props), "show")
    };
    let old = "2026-12-01T01:00:00Z";
    let t = run.one(
        "J09b",
        &[
            deal("1", old, "2026-12-15"),
            deal("2", old, "2026-12-16"), // 今日が次回架電日
            deal("3", old, "2026-12-25"), // まだ先
            deal("4", old, ""),
            deal("5", old, "2026-11-01"),          // 入る前の古い日
            deal("6", "2026-12-16T00:00:00Z", ""), // 今日入った
        ],
    );
    assert_eq!(t.count, Some(3));
    assert_eq!(t.assignee_email.as_deref(), Some("fs1@example.com"));
}

fn other_deal(
    pipeline: &str,
    stage: &str,
    created_ms: i64,
    start: &str,
) -> super::detect::CompanyDeal {
    super::detect::CompanyDeal {
        id: created_ms.to_string(),
        pipeline: pipeline.into(),
        stage: stage.into(),
        created_ms,
        contract_start: NaiveDate::parse_from_str(start, "%Y-%m-%d").ok(),
        contract_end: None,
        ..Default::default()
    }
}

/// D167: 続きの契約には新しいお客様向けの 4 行 (J17b・J18・J19・J19b) を出さず、J19c だけを出す
#[test]
fn 続きの契約は1行だけにし_新しい契約と再契約は今までどおり出す() {
    let run = Run::new();
    let deal = |others: Option<Vec<super::detect::CompanyDeal>>| {
        let mut r = staged(
            "70",
            NOU,
            "52016153",
            "2026-12-08T01:00:00Z",
            &[
                ("consultant", "201"),
                ("contract_start_date", "2026-12-10"),
                ("hubspot_owner_id", "101"),
            ],
        );
        r.company_deals = others.map(std::sync::Arc::new);
        r
    };
    let shown = |r: &FlowRecord| -> Vec<&str> {
        let mut out: Vec<&str> = ["J17b", "J18", "J19", "J19c"]
            .into_iter()
            .filter(|id| {
                // J18 は契約開始日の 2 営業日後まで、J19 はその日から。どちらかの日に出るかを見る
                ["2026-12-11T10:00:00+09:00", "2026-12-16T10:00:00+09:00"]
                    .iter()
                    .any(|t| !run.at(id, t, std::slice::from_ref(r)).tasks.is_empty())
            })
            .collect();
        out.sort();
        out
    };
    let new = ["J17b", "J18", "J19"];
    let prior = |stage: &str, start: &str, end: &str| {
        let mut d = other_deal(NOU, stage, 1, start);
        d.contract_end = NaiveDate::parse_from_str(end, "%Y-%m-%d").ok();
        d
    };
    let with = |d: Vec<super::detect::CompanyDeal>| deal(Some(d));
    // 続き (D178・D228): 解約済でない前の契約 (継続済・運用中) が、前の 30 日以内に満了
    let mine = || prior("66848546", "2026-06-10", "2026-12-09");
    let other_site_ended = prior("52016159", "2026-08-01", "2026-11-30");
    let other_site_running = prior("52016156", "2026-08-01", "2027-01-31");
    for others in [
        vec![mine()],
        vec![prior("52016156", "2026-06-10", "2026-12-09")],
        // 3 日・30 日あいても続き
        vec![prior("66848546", "2026-06-10", "2026-12-06")],
        vec![prior("66848546", "2026-06-10", "2026-11-10")],
        // 別の拠点の新しい契約が解約になっていても・運用中でも、自分の前の契約で見る
        vec![mine(), other_site_ended.clone()],
        vec![other_site_running.clone(), mine()],
    ] {
        assert_eq!(shown(&with(others.clone())), ["J19c"], "{others:?}");
    }
    let t = run.one("J19c", &[with(vec![mine()])]);
    assert_eq!(t.assignee_email.as_deref(), Some("cs1@example.com"));
    assert_eq!(t.due_on, "2026-12-11");
    assert!(t.can_mark_done);
    // 初回 MTG の予定日の記録が入っていても、続きの契約に J19b は出さない
    let mut r = with(vec![mine()]);
    r.props
        .insert("record:first_mtg_date".into(), "2026-12-14".into());
    run.none("J19b", &[r.clone()]);
    r.company_deals = Some(Default::default());
    run.one("J19b", &[r]);
    // 新しい契約: 前の契約が無い・オプション・後から始まる・別のパイプライン
    let mut later = prior("52016156", "2026-12-20", "");
    later.id = "9".into();
    for others in [
        vec![],
        vec![prior("1049738304", "2026-06-10", "")],
        vec![later],
        vec![other_deal(SHO, "52017683", 1, "2026-06-10")],
        // 解約の後の再契約。前の日に満了していても、解約なら続きではない
        vec![prior("52016159", "2026-06-10", "2026-12-09")],
        vec![
            prior("66848546", "2025-06-10", "2025-12-09"),
            prior("52016159", "2025-12-10", "2026-09-30"),
        ],
        // 31 日あいたら新しい契約
        vec![prior("66848546", "2026-06-10", "2026-11-09")],
        // 始まりの日にまだ満了していない契約 (別の拠点)
        vec![prior("52016156", "2026-06-10", "2026-12-10")],
        vec![prior("52016156", "2026-07-05", "2027-01-04")],
        vec![other_site_running, other_site_ended],
        // 満了日が空
        vec![prior("66848546", "2026-06-10", "")],
    ] {
        assert_eq!(shown(&with(others.clone())), new, "{others:?}");
    }
    // 調べられない・取引の多い会社は、新しい契約の行を落とさない
    assert_eq!(shown(&deal(None)), new);
    let mut many = with(vec![mine()]);
    many.props
        .insert(super::detect::MANY_COMPANY_DEALS.into(), "yes".into());
    assert_eq!(shown(&many), new);
}

/// D166: 「商談実施処理」のまま 2 営業日動かない BPO の取引。2026-12-01 より前に入った分は件数だけ
#[test]
fn j09c_商談実施処理のまま2営業日で担当に出し_古い分は件数だけ() {
    let mut run = Run::new();
    run.go_live = NaiveDate::from_ymd_opt(2027, 1, 4);
    let deal = |at: &str| staged("41", BPO, "1325086466", at, &[("hubspot_owner_id", "101")]);
    let first = deal("2026-11-30T15:00:00Z"); // 日本時間の 12/1 0:00
    let now = "2027-01-05T10:00:00+09:00";
    let out = run.at("J09c", now, std::slice::from_ref(&first));
    let t = &out.tasks[0];
    assert_eq!(t.assignee_email.as_deref(), Some("fs1@example.com"));
    // 動かし始める前に入った分も畳まず、期限は動かし始める日
    assert_eq!(t.due_on, "2027-01-04");
    let old = run.at("J09c", now, &[deal("2026-11-30T14:59:59Z")]);
    assert!(old.tasks.is_empty());
    assert_eq!(old.out_of_range, 1);
    // 1/5 に入った取引は、1/7 から
    let new = [deal("2027-01-05T01:00:00Z")];
    let at = |t: &str| run.at("J09c", t, &new).tasks;
    assert!(at("2027-01-06T10:00:00+09:00").is_empty());
    assert_eq!(at("2027-01-07T10:00:00+09:00")[0].due_on, "2027-01-07");
    // 決まりの日付は、範囲の 90 日より前にはならない
    let rule = run.rule("J09c");
    let day = |s: &str| s.parse::<NaiveDate>().unwrap();
    assert_eq!(rule.cutoff(day("2027-01-05"), 90), day("2026-12-01"));
    assert_eq!(rule.cutoff(day("2027-04-01"), 90), day("2027-01-01"));
}

/// D110: 計上がキャンセルになった契約は、担当決め・案内・引き継ぎ・初回 MTG を出さない
#[test]
fn j17からj19はキャンセルになった契約を出さない() {
    let run = Run::new();
    let start = "2026-12-10";
    let deal = |consultant: &str, start: &str, others: Vec<super::detect::CompanyDeal>| {
        let mut r = staged(
            "70",
            NOU,
            "52016153",
            "2026-12-08T01:00:00Z",
            &[
                ("consultant", consultant),
                ("contract_start_date", start),
                ("hubspot_owner_id", "101"),
            ],
        );
        r.company_deals = Some(std::sync::Arc::new(others));
        r
    };
    let booked = other_deal(KEI, "900002", 1, start);
    let cancel = other_deal(KEI, "53282380", 2, start);
    // (決まり, コンサル担当, この契約の開始日)
    for (id, consultant, my_start) in [
        ("J17", "", start),
        ("J17b", "201", start),
        ("J18", "201", "2026-12-20"),
        ("J19", "201", start),
    ] {
        let at_start = |d: &super::detect::CompanyDeal| super::detect::CompanyDeal {
            contract_start: NaiveDate::parse_from_str(my_start, "%Y-%m-%d").ok(),
            ..d.clone()
        };
        let (booked, cancel) = (at_start(&booked), at_start(&cancel));
        run.one(id, &[deal(consultant, my_start, vec![booked.clone()])]);
        run.none(
            id,
            &[deal(
                consultant,
                my_start,
                vec![booked.clone(), cancel.clone()],
            )],
        );
        // 「閉じない」と入れた契約には、続きの計上が無くても出す
        let mut kept = deal(consultant, my_start, vec![booked.clone(), cancel.clone()]);
        kept.props
            .insert(super::detect::CONTRACT_KEPT.into(), "yes".into());
        run.one(id, &[kept]);
        // キャンセルして計上し直した契約は続いている
        let mut again = booked.clone();
        again.created_ms = 3;
        run.one(
            id,
            &[deal(
                consultant,
                my_start,
                vec![booked.clone(), cancel.clone(), again],
            )],
        );
        // 同じ日に始まる契約が 2 つあり、1 つだけキャンセルなら、どちらも出しておく。2 つともなら消える
        let mut other_booked = booked.clone();
        other_booked.created_ms = 0;
        let two = vec![other_booked, booked.clone(), cancel.clone()];
        run.one(id, &[deal(consultant, my_start, two.clone())]);
        let mut both = two;
        both.push(cancel.clone());
        run.none(id, &[deal(consultant, my_start, both)]);
        // 別の契約 (開始日が違う) のキャンセルでは消えない
        let mut other = cancel.clone();
        other.contract_start = NaiveDate::from_ymd_opt(2026, 6, 1);
        run.one(id, &[deal(consultant, my_start, vec![other])]);
        // 調べられなかったときは出しておく
        let mut unknown = deal(consultant, my_start, vec![]);
        unknown.company_deals = None;
        run.one(id, &[unknown]);
    }
}

/// D134: 取引が多く付いた会社では「別の契約がある」の見分けを使わず、行を出して注意を添える
#[test]
fn 取引の多い会社は別の契約を見分けず_行に注意を添える() {
    let run = Run::new();
    let start = "2026-12-10";
    let many = |mut r: FlowRecord| {
        r.props
            .insert(super::detect::MANY_COMPANY_DEALS.into(), "yes".into());
        r
    };
    let note = super::detect::MANY_COMPANY_DEALS_NOTE;
    // キャンセルの取引が付いていても、印があれば出す (J17b・J18)
    let cancel = other_deal(KEI, "53282380", 2, start);
    for (id, my_start) in [("J17b", start), ("J18", "2026-12-20")] {
        let mut r = staged(
            "70",
            NOU,
            "52016153",
            "2026-12-08T01:00:00Z",
            &[
                ("consultant", "201"),
                ("contract_start_date", my_start),
                ("hubspot_owner_id", "101"),
            ],
        );
        let mut c = cancel.clone();
        c.contract_start = NaiveDate::parse_from_str(my_start, "%Y-%m-%d").ok();
        r.company_deals = Some(std::sync::Arc::new(vec![c]));
        run.none(id, &[r.clone()]);
        let t = run.one(id, &[many(r)]);
        assert!(
            t.action.ends_with(&format!("（{note}）")),
            "{id}: {}",
            t.action
        );
    }
    // 次の契約が付いていても、印があれば出す (J24c)。確かめられない (None) でも印があれば出す
    let mut r = staged(
        "80",
        NOU,
        "66848546",
        "2026-12-11T01:00:00Z",
        &[("contract_start_date", "2026-09-20")],
    );
    r.company_deals = Some(std::sync::Arc::new(vec![other_deal(
        NOU,
        "52016155",
        4,
        "2026-12-20",
    )]));
    run.none("J24c", &[r.clone()]);
    let t = run.one("J24c", &[many(r.clone())]);
    assert!(t.action.contains(note), "{}", t.action);
    r.company_deals = None;
    let t = run.one("J24c", &[many(r)]);
    assert!(t.action.contains(note), "{}", t.action);
    // 同じ会社の新しい取引 (J25)
    let mut r = winback(
        staged("94", NOU, "52016159", "2026-09-10T01:00:00Z", &[]),
        "show",
    );
    r.newer_company_deal = Some(true);
    run.none("J25", &[r.clone()]);
    let t = run.one("J25", &[many(r)]);
    assert!(t.action.contains(note), "{}", t.action);
    // 別の契約を見ない決まりには添えない
    let t = run.one("J24", &[many(expiring("52016157", "2027-02-10", ""))]);
    assert!(!t.action.contains(note), "{}", t.action);
}

/// D111: 継続のヨミのまま満了日を過ぎても出る
#[test]
fn j24b_継続のヨミのまま満了しても出る() {
    let run = Run::new();
    // 満了の 10 営業日前から出ていて、期限は満了日 (D232・D180)
    let t = run.one("J24b", &[expiring("1216616083", "2026-12-15", "")]);
    assert_eq!(t.due_on, "2026-12-15");
    assert_eq!(t.assignee_email.as_deref(), Some("cs1@example.com"));
    run.none("J24b", &[expiring("66848546", "2026-12-15", "")]); // 継続済
}

/// D232・D153: 満了の 10 営業日前から、継続のヨミの有無によらず J24b を出す。期限は満了日 (休みなら前の営業日)。
/// 遅れている契約ほど先に消えないよう、満了から 1 年までさかのぼる
#[test]
fn j24b_満了の10営業日前からヨミの有無によらず出る() {
    let run = Run::new();
    let (yomi, regular) = ("1216616083", "52016156");
    for stage in [yomi, regular] {
        // 今日 (12/16 水) は、満了 1/5 (火) の 10 営業日前 (12/29〜1/3 は休み)
        let t = run.one("J24b", &[expiring(stage, "2027-01-05", "")]);
        assert_eq!(t.started_at, "2026-12-16T00:00:00+09:00");
        assert_eq!((t.due_on.as_str(), t.overdue_days), ("2027-01-05", 0));
        assert_eq!(t.assignee_email.as_deref(), Some("cs1@example.com"));
        run.none("J24b", &[expiring(stage, "2027-01-06", "")]);
        // 満了日を過ぎても出し続ける。期限は満了日 (日曜なら前の金曜。D233)
        let t = run.one("J24b", &[expiring(stage, "2026-12-15", "")]);
        assert_eq!((t.due_on.as_str(), t.overdue_days), ("2026-12-15", 1));
        let t = run.one("J24b", &[expiring(stage, "2026-12-13", "")]);
        assert_eq!(t.due_on, "2026-12-11");
        // 1 年まで
        run.one("J24b", &[expiring(stage, "2026-06-15", "")]);
        run.none("J24b", &[expiring(stage, "2025-11-15", "")]);
    }
    // 終わった契約・オプションは出さない
    for stage in ["66848546", "1049738304"] {
        run.none("J24b", &[expiring(stage, "2026-12-15", "")]);
    }
}

/// D233: 満了 60 日前 (休みなら前の営業日) を期限とし、その 5 営業日前から出す。J24b が出たら 1 行にまとめる
#[test]
fn j24は満了60日前の5営業日前から出て_続け方を決める行にまとまる() {
    let run = Run::new();
    let at = |day: &str, exp: &str| {
        let now = format!("{day}T10:00:00+09:00");
        run.at("J24", &now, &[expiring("52016156", exp, "")]).tasks
    };
    // 満了 4/10 の 60 日前は 2/9 (火)。5 営業日前は 2/2 (火)
    assert!(at("2027-02-01", "2027-04-10").is_empty());
    assert_eq!(at("2027-02-02", "2027-04-10")[0].due_on, "2027-02-09");
    // 満了 3/3 の 60 日前は 1/2 (休み) → 前の営業日 12/28。5 営業日前は 12/21
    assert!(at("2026-12-20", "2027-03-03").is_empty());
    assert_eq!(at("2026-12-21", "2027-03-03")[0].due_on, "2026-12-28");
    // 満了の 10 営業日前から満了日までは、どちらも出るので J24b にまとめる
    let deal = [expiring("52016156", "2026-12-18", "")];
    let mut tasks = vec![run.one("J24", &deal), run.one("J24b", &deal)];
    super::worker::apply_fold_into(&run.rules, None, &mut tasks);
    assert_eq!((tasks.len(), tasks[0].junction.as_str()), (1, "J24b"));
    assert!(tasks[0].title.contains("継続 MTG とヨミがまだです"));
}

/// D155: 納品管理の取引のうち、紹介料の取引と名前でオプションと分かる取引は、案件管理と同じく「やること」に出さない
#[test]
fn 紹介料と名前だけのオプションの取引は納品管理の決まりに出さない() {
    let run = Run::new();
    let named = |name: &str| {
        let mut r = expiring("52016156", "2027-03-10", "");
        r.title = name.into();
        r
    };
    run.one("J23", &[named("架空の会社＿採用支援")]);
    run.none("J23", &[named("9月分紹介料＿架空の会社")]);
    run.none("J23", &[named("求人追加①＿架空の会社")]);
    run.none(
        "J24b",
        &[{
            let mut r = named("AirWork広告運用②＿架空の会社");
            r.props
                .insert("contract_expiration_date".into(), "2026-12-15".into());
            r
        }],
    );
}

/// D180: 動かし始めの週に満了するヨミの契約は、10 営業日前に出し始めても期限が満了日なので畳まれず、満了前に期限切れにならない
#[test]
fn j24bのヨミの契約は動かし始めの週に満了しても畳まれない() {
    let mut run = Run::new();
    run.cfg.go_live_date = NaiveDate::from_ymd_opt(2027, 1, 4);
    run.go_live = run.cfg.go_live_date;
    for exp in ["2027-01-08", "2027-01-11"] {
        let out = run.at(
            "J24b",
            "2027-01-05T09:00:00+09:00",
            &[expiring("1216616083", exp, "")],
        );
        assert_eq!(out.tasks.len(), 1, "{exp}: {:?}", out.tasks);
        let t = &out.tasks[0];
        // 1/11 は祝日なので、期限は前の営業日 (D233)
        assert_eq!(t.due_on, "2027-01-08");
        assert_eq!(t.overdue_days, 0, "{exp}");
        assert!(!super::worker::is_carried(t, run.cfg.go_live_date), "{exp}");
    }
    // D183: 動かし始める直前の休み (12/29〜1/3) に満了した契約は、前に寄せずに 1/4 を期限にし、畳まない
    for exp in ["2026-12-29", "2026-12-31", "2027-01-03"] {
        let out = run.at(
            "J24b",
            "2027-01-05T09:00:00+09:00",
            &[expiring("1216616083", exp, "")],
        );
        let t = &out.tasks[0];
        assert_eq!(t.due_on, "2027-01-04", "{exp}");
        assert!(!super::worker::is_carried(t, run.cfg.go_live_date), "{exp}");
    }
    // 満了 1/25 の契約は、満了前の 1/20 に期限切れにならない
    let out = run.at(
        "J24b",
        "2027-01-20T09:00:00+09:00",
        &[expiring("1216616083", "2027-01-25", "")],
    );
    assert_eq!(out.tasks[0].overdue_days, 0);
}

/// 実施できなかった商談 (J09b) は、架電禁止の会社でないと確かめた取引だけを数える (D202)。
/// 配ったリスト (J04) は担当 1 人の件数の検索が条件 6 個ちょうどで足せないので、数えていることを行の文に書く
#[test]
fn j09bは架電禁止でないと確かめた取引だけを数え_j04は行の文に書く() {
    let run = Run::new();
    let owner = [("hubspot_owner_id", "102")];
    let lost = staged("70", BPO, "1330563334", "2026-12-01T01:00:00Z", &owner);
    let t = run.one("J09b", &[winback(lost.clone(), "show")]);
    assert_eq!(t.count, Some(1));
    for v in ["blocked", "pending", "unread"] {
        run.none("J09b", &[winback(lost.clone(), v)]);
    }
    run.none("J09b", &[lost]);
    assert!(run
        .rule("J04")
        .rule
        .action
        .contains("架電禁止・ブロックの理由のある取引も数えています"));
}

/// D114: 継続済にして 3 営業日たっても、次の契約の取引が無い
#[test]
fn j24c_継続済のあと次の契約の取引が無ければ出る() {
    let mut run = Run::new();
    let deal = |entered: &str, others: Vec<super::detect::CompanyDeal>| {
        let mut r = staged(
            "80",
            NOU,
            "66848546",
            entered,
            &[("contract_start_date", "2026-09-20")],
        );
        r.company_deals = Some(std::sync::Arc::new(others));
        r
    };
    let entered = "2026-12-11T01:00:00Z"; // 金曜。3 営業日後は水曜 (今日)
    let same = other_deal(NOU, "52016155", 1, "2026-09-20"); // 同じ時期の別の拠点
    let option = other_deal(NOU, "1049738304", 2, "2026-12-20"); // オプションは次の契約でない
    let booked = other_deal(KEI, "900002", 3, "2026-12-20"); // 計上だけ
    let t = run.one("J24c", &[deal(entered, vec![same, option, booked])]);
    assert_eq!(t.assignee_email.as_deref(), Some("ops@example.com"));
    assert!(t.can_mark_done);
    for (pipeline, stage) in [(NOU, "52016155"), (SHO, "52035891")] {
        let next = other_deal(pipeline, stage, 4, "2026-12-20");
        run.none("J24c", &[deal(entered, vec![next])]);
    }
    run.none("J24c", &[deal("2026-12-14T01:00:00Z", vec![])]);
    // 確かめられないもの (読めない・会社が無い・契約開始日が空) は出さず、件数を数える
    let mut unread = deal(entered, vec![]);
    unread.company_deals = None;
    let mut undated = deal(entered, vec![]);
    undated.props.remove("contract_start_date");
    undated.id = "81".into();
    let out = run.run("J24c", &[unread, undated]);
    assert!(out.tasks.is_empty(), "{:?}", out.tasks);
    assert_eq!(out.unverified, 2);
    run.done.insert(t.key);
    run.none("J24c", &[deal(entered, vec![])]);
}

/// D198・D205: 継続済から 91 日を過ぎても次の契約の取引が無ければ、業務管理部に全部で 1 行の件数で出す。
/// 確かめられないもの (会社が無い・契約開始日が空) も件数に入れて理由を添える
#[test]
fn j24d_継続済から91日を過ぎて次の契約が無ければ件数で出す() {
    let mut run = Run::new();
    let deal = |id: &str, entered: &str| {
        let mut r = staged(
            id,
            NOU,
            "66848546",
            entered,
            &[("contract_start_date", "2026-03-01")],
        );
        r.company_deals = Some(std::sync::Arc::new(vec![]));
        r
    };
    let old = "2026-08-01T01:00:00Z";
    let next = other_deal(SHO, "52035891", 4, "2026-12-20");
    let mut has_next = deal("82", old);
    has_next.company_deals = Some(std::sync::Arc::new(vec![next]));
    let mut undated = deal("81", old);
    undated.props.remove("contract_start_date");
    let recs = [
        deal("80", old),
        undated,
        has_next,
        deal("83", "2026-12-01T01:00:00Z"),
    ];
    let out = run.run("J24d", &recs);
    assert_eq!(out.unverified, 0);
    assert_eq!(out.tasks.len(), 1, "{:?}", out.tasks);
    let t = &out.tasks[0];
    assert_eq!(t.count, Some(2));
    assert_eq!(t.assignee_email.as_deref(), Some("ops@example.com"));
    assert!(
        t.action
            .contains(&format!("{}が 1 件", super::detect::UNKNOWN_NEXT_NOTE)),
        "{}",
        t.action
    );
    // J24c は 90 日の範囲の外を「止まっている」と書かない (J24d が数える)
    assert_eq!(run.rule("J24d").rule.older_of.as_deref(), Some("J24c"));
    assert_eq!(run.rule("J11b").rule.older_of.as_deref(), Some("J11"));
}

/// 2028 年の祝日 (見込み) も営業日に数えない
#[test]
fn 暦の表に2028年の祝日がある() {
    let run = Run::new();
    for day in ["2028-01-10", "2028-03-20", "2028-07-17", "2028-09-22"] {
        assert!(!run.cal.is_business_day(d(day)), "{day}");
    }
    assert!(run.cal.is_business_day(d("2028-01-11")));
}

#[test]
fn j06c_新規営業が自分で取ったアポは当日中に担当へ_bpoのアポとは重ならない() {
    let mut run = Run::new();
    run.owners.insert(
        "401".into(),
        OwnerInfo {
            email: "sales1@example.com".into(),
            name: "担当sales1".into(),
            teams: vec!["新規営業".into()],
            active: true,
        },
    );
    let apo = |getter: &str, owner: &str| {
        rec(
            "40",
            SHO,
            "52035886",
            &[
                ("hubspot_owner_id", owner),
                ("bpo_26", getter),
                (&entered("52035886"), "2026-12-16T00:30:00Z"),
                ("scheduled_business_meeting_date", "2026-12-21T05:00:00Z"),
            ],
        )
    };
    let t = run.one("J06c", &[apo("", "401")]);
    assert_eq!(t.assignee_email.as_deref(), Some("sales1@example.com"));
    assert_eq!(t.due_on, "2026-12-16");
    assert!(t.can_mark_done);
    // 前の BPO のアポ獲得者が残っていても、今ここにいるのは新規営業のアポなので出す (D163)
    run.one("J06c", &[apo("301", "401")]);
    // ほかのチームの担当でも、本人に出す。担当が BPO の人なら SV に出す (D234)
    let t = run.one("J06c", &[apo("", "101")]);
    assert_eq!(t.assignee_email.as_deref(), Some("fs1@example.com"));
    let t = run.one("J06c", &[apo("", "301")]);
    assert_eq!(t.assignee_email.as_deref(), Some("sv@example.com"));
    assert!(t.action.contains("担当が BPO の人のまま"), "{}", t.action);
    // 新規営業のアポには J06・J06b は出ず、BPO のアポには J06c は出ない
    run.none("J06", &[apo("", "401")]);
    run.none("J06b", &[apo("", "401")]);
    run.none("J06c", &[bpo_apo("10", "401", "")]);
    // 商談の日 (12/21) までは出し、翌営業日からは J08 だけ (済みを押さなくても 2 行にならない)
    let on = "2026-12-21T18:00:00+09:00";
    assert_eq!(run.at("J06c", on, &[apo("", "401")]).tasks.len(), 1);
    let next = "2026-12-22T10:00:00+09:00";
    assert!(run.at("J06c", next, &[apo("", "401")]).tasks.is_empty());
    assert_eq!(run.at("J08", next, &[apo("", "401")]).tasks.len(), 1);
}

/// D171・D172・D175: 日を決め直したら済みの後でも出る。商談の日を過ぎたら消える。日が空の間は J07b だけ
#[test]
fn 会議と案内は商談の日ごとに済みを覚え_日が空ならj07bに譲る() {
    let mut run = Run::new();
    let apo = |day: &str| {
        let mut r = bpo_apo("23", "101", "301");
        r.props
            .insert("scheduled_business_meeting_date".into(), day.into());
        r
    };
    let first = run.one("J06b", &[apo("2026-12-21")]);
    assert!(first.key.ends_with(":on:2026-12-21"), "{}", first.key);
    assert!(!first.due_on.is_empty());
    run.done.insert(first.key.clone());
    run.none("J06b", &[apo("2026-12-21")]);
    // 決め直した: 期限は新しい日の前の営業日 (12/25 は金曜) で、出たとたんに期限切れにしない
    let again = run.one("J06b", &[apo("2026-12-25")]);
    assert_eq!(again.due_on, "2026-12-24");
    assert_eq!(again.overdue_days, 0);
    run.done.insert(again.key.clone());
    run.none("J06b", &[apo("2026-12-25")]);
    // 商談の日までは出し、翌日からは J09 だけ
    run.one("J06b", &[apo("2026-12-16")]);
    run.none("J06b", &[apo("2026-12-15")]);
    // 日が空: 両方の判定に入るが、J07b に譲って 1 行
    let empty = [apo("")];
    let mut tasks = run.run("J06b", &empty).tasks;
    tasks.extend(run.run("J07b", &empty).tasks);
    super::worker::apply_yield_to(&run.rules, run.go_live, &mut tasks);
    let left: Vec<&str> = tasks.iter().map(|t| t.junction.as_str()).collect();
    assert_eq!(left, ["J07b"]);
    assert_eq!(tasks[0].assignee_email.as_deref(), Some("fs1@example.com"));
    run.none("J07b", &[apo("2026-12-21")]);
    // 継続 MTG・満了した契約の続け方の行がある取引には、定期 MTG の行を出さない (D172・D186)
    assert!(run
        .rule("J22")
        .rule
        .yield_to
        .starts_with(&["J24".into(), "J24b".into()]));
    // 「済み」を押せない決まりには書けない
    let mut cfg = FlowConfig::default_rules();
    let r = cfg.rules.iter_mut().find(|r| r.id == "J07b").unwrap();
    r.done_per_date = Some("scheduled_business_meeting_date".into());
    assert!(cfg.validate().is_err());
}

/// 前日の確認 (J07) が同じ担当に出る日は、BPO のアポの受け取り (J06b) を別の行にせず、J07 の題に添える
#[test]
fn 受け取りは同じ担当の前日の確認にまとめる() {
    let mut run = Run::new();
    let apo = |day: &str| {
        let mut r = bpo_apo("23", "101", "301");
        r.props
            .insert("scheduled_business_meeting_date".into(), day.into());
        r
    };
    let both = |run: &Run, day: &str| -> Vec<FlowTask> {
        ["J06b", "J07"]
            .iter()
            .flat_map(|j| run.run(j, &[apo(day)]).tasks)
            .collect()
    };
    let rows = |tasks: &[FlowTask]| -> Vec<(String, bool)> {
        let noted = |t: &FlowTask| t.title.ends_with("（受け取りの確認もまだです）");
        (tasks.iter())
            .map(|t| (t.junction.clone(), noted(t)))
            .collect()
    };
    let row = |j: &str, noted: bool| (j.to_string(), noted);
    let fold = |run: &Run, tasks: &mut Vec<FlowTask>| {
        super::worker::apply_fold_into(&run.rules, run.go_live, tasks);
    };
    // 商談は翌営業日 (12/17): 1 行にまとめて添える
    let mut tasks = both(&run, "2026-12-17");
    assert_eq!(rows(&tasks), [row("J06b", false), row("J07", false)]);
    let into = super::worker::apply_fold_into(&run.rules, run.go_live, &mut tasks);
    let into: std::collections::HashMap<_, _> = (into.into_iter())
        .map(|(k, mut f)| (k, f.remove(0)))
        .collect();
    assert_eq!(rows(&tasks), [row("J07", true)]);
    let from = &into[&tasks[0].key];
    assert_eq!((into.len(), from.rule.as_str()), (1, "J06b"));
    assert!(from.entered.is_some());
    assert_eq!(from.meeting, NaiveDate::from_ymd_opt(2026, 12, 17));
    // 案内を送ってあれば「まだです」と書かず、送った日を書く。読めなければ言い切らない
    use super::drafts::premeeting::InviteSent;
    for (sent, want) in [
        (
            Some(InviteSent::On("12/15".into())),
            "（案内らしいメールを 12/15 に送っています）",
        ),
        (
            Some(InviteSent::Unsure("12/15".into())),
            "（案内らしいメールを 12/15 に送っています。日時と URL を確かめてください）",
        ),
        (Some(InviteSent::NotYet), "（受け取りの確認もまだです）"),
        (
            Some(InviteSent::Unknown),
            "（案内をもう送ったかは確かめられていません）",
        ),
        (None, "（案内をもう送ったかは確かめられていません）"),
    ] {
        let mut tasks = tasks.clone();
        let invites = (sent.into_iter())
            .map(|s| (from.deal_id.clone(), s))
            .collect();
        super::worker::note_invites(&into, &invites, &mut tasks);
        let title = &tasks[0].title;
        assert!(title.ends_with(want), "{title}");
        assert_eq!(title.matches('（').count(), 1, "{title}");
    }
    // 前日の確認がまだ出ない日は、受け取りの行のまま
    let mut tasks = both(&run, "2026-12-25");
    fold(&run, &mut tasks);
    assert_eq!(rows(&tasks), [row("J06b", false)]);
    // 担当が違えば両方出す
    let mut tasks = both(&run, "2026-12-17");
    tasks[0].assignee_email = Some("other@example.com".into());
    fold(&run, &mut tasks);
    assert_eq!(rows(&tasks), [row("J06b", false), row("J07", false)]);
    // 前日の確認だけが「前から残っているもの」にたたまれる行なら、受け取りの行を消さない
    let mut tasks = both(&run, "2026-12-17");
    run.go_live = NaiveDate::from_ymd_opt(2026, 12, 16);
    for t in &mut tasks {
        let day = if t.junction == "J07" { "14" } else { "16" };
        t.started_at = format!("2026-12-{day}T09:00:00+09:00");
        t.due_on = format!("2026-12-{day}");
    }
    fold(&run, &mut tasks);
    assert_eq!(rows(&tasks), [row("J06b", false), row("J07", false)]);
    run.go_live = None;
    // 受け取りを「済み」にしていれば添えない
    let key = run.one("J06b", &[apo("2026-12-17")]).key;
    run.done.insert(key);
    let mut tasks = both(&run, "2026-12-17");
    fold(&run, &mut tasks);
    assert_eq!(rows(&tasks), [row("J07", false)]);
    // 新規営業のアポの会議と案内 (J06c) も同じ形。添える文は、受け取りでなく会議と案内
    let sales = |id: &str| OwnerInfo {
        email: format!("{id}@example.com"),
        name: format!("担当{id}"),
        teams: vec!["新規営業".into()],
        active: true,
    };
    run.owners.insert("401".into(), sales("sales1"));
    let own = |day: &str| {
        rec(
            "40",
            SHO,
            "52035886",
            &[
                ("hubspot_owner_id", "401"),
                (&entered("52035886"), "2026-12-16T00:30:00Z"),
                ("scheduled_business_meeting_date", day),
            ],
        )
    };
    let both = |run: &Run, day: &str| -> Vec<(String, bool)> {
        let mut tasks: Vec<FlowTask> = ["J06c", "J07"]
            .iter()
            .flat_map(|j| run.run(j, &[own(day)]).tasks)
            .collect();
        fold(run, &mut tasks);
        let noted = |t: &FlowTask| t.title.ends_with("（会議と案内の用意もまだです）");
        (tasks.iter())
            .map(|t| (t.junction.clone(), noted(t)))
            .collect()
    };
    assert_eq!(both(&run, "2026-12-17"), [row("J07", true)]);
    assert_eq!(both(&run, "2026-12-25"), [row("J06c", false)]);
    let key = run.one("J06c", &[own("2026-12-17")]).key;
    run.done.insert(key);
    assert_eq!(both(&run, "2026-12-17"), [row("J07", false)]);
    // 表に無い決まり・自分の ID には書けない
    for bad in ["J99", "J06b"] {
        let mut cfg = FlowConfig::default_rules();
        let r = cfg.rules.iter_mut().find(|r| r.id == "J06b").unwrap();
        r.fold_into.as_mut().unwrap().rule = bad.into();
        assert!(cfg.validate().is_err(), "{bad}");
    }
}

/// 継続 MTG (J24) が「前から残っているもの」にたたまれている契約では、定期 MTG (J22) を消さない (#834 の確認)
#[test]
fn 前から残っている継続mtgには定期mtgを譲らない() {
    let mut run = Run::new();
    // 満了 60 日前は 12/12、定期 MTG の期限は 12/2 + 35 日 = 1/6
    let deal = staged(
        "24",
        NOU,
        "52016156",
        "2026-12-02T01:00:00Z",
        &[
            ("consultant", "201"),
            ("contract_start_date", "2026-02-10"),
            ("contract_expiration_date", "2027-02-10"),
        ],
    );
    let left = |run: &Run| -> Vec<String> {
        let mut tasks: Vec<FlowTask> = ["J22", "J24"]
            .iter()
            .flat_map(|j| {
                run.at(j, "2027-01-08T10:00:00+09:00", std::slice::from_ref(&deal))
                    .tasks
            })
            .collect();
        assert_eq!(tasks.len(), 2, "{tasks:?}");
        super::worker::apply_yield_to(&run.rules, run.go_live, &mut tasks);
        tasks.into_iter().map(|t| t.junction).collect()
    };
    // 動かし始める日が 1/4: J24 はたたまれるので、J22 を残す
    run.go_live = NaiveDate::from_ymd_opt(2027, 1, 4);
    assert_eq!(left(&run), ["J22", "J24"]);
    // J24 がふつうの行で出ていれば譲る
    run.go_live = NaiveDate::from_ymd_opt(2026, 12, 1);
    assert_eq!(left(&run), ["J24"]);
    // どちらも前からのものなら譲る (同じ契約を 2 件と数えない)
    run.go_live = NaiveDate::from_ymd_opt(2027, 1, 8);
    assert_eq!(left(&run), ["J24"]);
}

/// D186: 満了した契約の続け方 (J24b) が出ている契約でも、定期 MTG (J22) は譲る
#[test]
fn 満了した契約の続け方には定期mtgを譲る() {
    let mut run = Run::new();
    // 定期1 に 11/01 に入った契約 (定期 MTG の期限 12/06)。満了日 12/15 を過ぎたので J24 は終わり、J24b が出る
    let deal = staged(
        "25",
        NOU,
        "52016156",
        "2026-11-01T01:00:00Z",
        &[
            ("consultant", "201"),
            ("contract_start_date", "2025-12-16"),
            ("contract_expiration_date", "2026-12-15"),
        ],
    );
    let left = |run: &Run| -> Vec<String> {
        let mut tasks: Vec<FlowTask> = ["J22", "J24", "J24b"]
            .iter()
            .flat_map(|j| run.run(j, std::slice::from_ref(&deal)).tasks)
            .collect();
        let found: Vec<&str> = tasks.iter().map(|t| t.junction.as_str()).collect();
        assert_eq!(found, ["J22", "J24b"], "{tasks:?}");
        super::worker::apply_yield_to(&run.rules, run.go_live, &mut tasks);
        tasks.into_iter().map(|t| t.junction).collect()
    };
    // J24b がふつうの行で出ていれば譲る
    run.go_live = NaiveDate::from_ymd_opt(2026, 11, 1);
    assert_eq!(left(&run), ["J24b"]);
    // どちらも前からのものなら、J24b の 1 行だけ (同じ契約を 2 件と数えない)
    run.go_live = NaiveDate::from_ymd_opt(2026, 12, 17);
    assert_eq!(left(&run), ["J24b"]);
}

#[test]
fn j08b_商談の日に作られたメモがあれば当日だけ出て_同じ取引のj07を消す() {
    let run = Run::new();
    // 読み取り側が、商談の日が今日の取引だけメモを読んで答えを入れる
    let deal = |note: Option<&str>| {
        let mut r = meeting("41", SHO, "52035886", "2026-12-16T05:00:00Z");
        if let Some(n) = note {
            r.props
                .insert(super::detect::NOTE_ON_START_DAY.into(), n.into());
        }
        r
    };
    let t = run.one("J08b", &[deal(Some("yes"))]);
    assert_eq!(t.started_at, "2026-12-16T00:00:00+09:00");
    assert_eq!(t.due_on, "2026-12-16");
    run.none("J08", &[deal(Some("yes"))]);
    // メモが無い・読めていないときは出さない
    run.none("J08b", &[deal(Some("no"))]);
    run.none("J08b", &[deal(None)]);
    // 翌営業日は J08 だけ
    let next = "2026-12-17T10:00:00+09:00";
    assert!(run.at("J08b", next, &[deal(Some("yes"))]).tasks.is_empty());
    assert_eq!(run.at("J08", next, &[deal(Some("yes"))]).tasks.len(), 1);
    // 同じ取引に J08b が出たら、J07 (商談の前日の確認) は消す。別の取引の J07 は残す
    let other = meeting("45", SHO, "52035886", "2026-12-16T05:00:00Z");
    let mut tasks: Vec<FlowTask> = ["J07", "J08b"]
        .iter()
        .flat_map(|j| run.run(j, &[deal(Some("yes")), other.clone()]).tasks)
        .collect();
    assert!(tasks
        .iter()
        .any(|t| t.junction == "J07" && t.object_id == "41"));
    super::worker::apply_yield_to(&run.rules, run.go_live, &mut tasks);
    let left: Vec<(&str, &str)> = tasks
        .iter()
        .map(|t| (t.junction.as_str(), t.object_id.as_str()))
        .collect();
    assert_eq!(left, [("J07", "45"), ("J08b", "41")]);
    // 表にない ID・自分の ID は yield_to に書けない
    let mut cfg = FlowConfig::default_rules();
    cfg.rules
        .iter_mut()
        .find(|r| r.id == "J07")
        .unwrap()
        .yield_to = vec!["J99".into()];
    assert!(cfg.validate().is_err());
    cfg.rules
        .iter_mut()
        .find(|r| r.id == "J07")
        .unwrap()
        .yield_to = vec!["J07".into()];
    assert!(cfg.validate().is_err());
}

#[test]
fn j10c_申込書を送った日から2日で業務管理部に出て_j10は消える() {
    let run = Run::new();
    let deal = |sent: &str| {
        let mut r = staged(
            "42",
            SHO,
            "52035891",
            "2026-12-10T01:00:00Z",
            &[("hubspot_owner_id", "101")],
        );
        if !sent.is_empty() {
            r.props.insert("record:order_sent".into(), sent.into());
        }
        r
    };
    // 12/14 (月) に送った → 12/16 (水) に出る
    let t = run.one("J10c", &[deal("2026-12-14")]);
    assert_eq!(t.started_at, "2026-12-16T00:00:00+09:00");
    assert_eq!(t.assignee_email.as_deref(), Some("ops@example.com"));
    assert_eq!(t.due_on, "2026-12-16");
    // 12/11 (金) に送った → 日曜なので、期限は 12/14 (月)
    let t = run.one("J10c", &[deal("2026-12-11")]);
    assert_eq!(t.due_on, "2026-12-14");
    // J10 は記録の入った取引には出さない (周回は記録を読めたときだけ記録を付ける)
    run.none("J10", &[deal("2026-12-14")]);
    run.none("J10", &[deal("2026-12-11")]);
    // 12/15 に送ったものはまだ出ない
    run.none("J10c", &[deal("2026-12-15")]);
    // 送った記録が無ければ J10 のまま
    run.none("J10c", &[deal("")]);
    run.one("J10", &[deal("")]);
    // hide_when_recorded は取引に 1 つの記録だけ書ける
    let mut cfg = FlowConfig::default_rules();
    cfg.rules
        .iter_mut()
        .find(|r| r.id == "J10")
        .unwrap()
        .hide_when_recorded = Some("record:prepublish_ok".into());
    assert!(cfg.validate().is_err());
}

#[test]
fn j14b_成約から1営業日たって計上の取引が関連に無いときだけ出る() {
    let run = Run::new();
    let won = |booking: Option<&str>| {
        let mut r = rec(
            "43",
            NOU,
            BEFORE_MTG,
            &[("hs_v2_date_entered_52017683", "2026-12-14T03:00:00Z")],
        );
        if let Some(b) = booking {
            r.props.insert(super::detect::BOOKING_DEAL.into(), b.into());
        }
        r
    };
    let t = run.one("J14b", &[won(Some("no"))]);
    assert_eq!(t.started_at, "2026-12-14T00:00:00+09:00");
    assert_eq!(t.due_on, "2026-12-15");
    // 計上の取引がある・確かめられなかったときは出さない
    run.none("J14b", &[won(Some("yes"))]);
    run.none("J14b", &[won(None)]);
    // 成約の当日はまだ出さない
    assert!(run
        .at("J14b", "2026-12-14T15:00:00+09:00", &[won(Some("no"))])
        .tasks
        .is_empty());
}

#[test]
fn j19b_初回mtgの予定日の記録があれば当日から_無ければj19() {
    let run = Run::new();
    let deal = |planned: &str| {
        let mut r = rec(
            "44",
            NOU,
            BEFORE_MTG,
            &[("contract_start_date", "2026-12-11"), ("consultant", "201")],
        );
        if !planned.is_empty() {
            r.props
                .insert("record:first_mtg_date".into(), planned.into());
        }
        r
    };
    // 予定日 12/15 (火) の当日から J19b
    let t = run.one("J19b", &[deal("2026-12-15")]);
    assert_eq!(t.started_at, "2026-12-15T00:00:00+09:00");
    assert_eq!(t.assignee_email.as_deref(), Some("cs1@example.com"));
    run.none("J19", &[deal("2026-12-15")]);
    // 予定日がまだ先なら出さない
    run.none("J19b", &[deal("2026-12-18")]);
    // 記録が無ければ J19 のまま
    run.none("J19b", &[deal("")]);
    run.one("J19", &[deal("")]);
}

#[test]
fn 毎日1回読む決まりは朝の時刻を過ぎた最初の周回で読む() {
    use super::worker::daily_read_due;
    let t = chrono::NaiveTime::from_hms_opt(7, 30, 0).unwrap();
    let at = |s: &str| DateTime::parse_from_rfc3339(s).unwrap();
    // 前の日に読んだ → 7:30 を過ぎたら読む
    assert!(!daily_read_due(
        at("2026-12-15T10:00:00+09:00"),
        at("2026-12-16T07:29:00+09:00"),
        t
    ));
    assert!(daily_read_due(
        at("2026-12-15T10:00:00+09:00"),
        at("2026-12-16T07:31:00+09:00"),
        t
    ));
    // 今日の 7:30 より後に読んだら、明日まで読まない
    assert!(!daily_read_due(
        at("2026-12-16T07:31:00+09:00"),
        at("2026-12-16T15:00:00+09:00"),
        t
    ));
    // 今日の 7:30 より前に読んだ (起動の直後など) なら、7:30 を過ぎた周回で読み直す
    assert!(daily_read_due(
        at("2026-12-16T06:00:00+09:00"),
        at("2026-12-16T07:45:00+09:00"),
        t
    ));
    // 形の違う時刻は表の検査で断る
    let mut cfg = FlowConfig::default_rules();
    let r = cfg.rules.iter_mut().find(|r| r.id == "J14b").unwrap();
    r.read_daily_at = Some("7時半".into());
    assert!(cfg.validate().is_err());
}

fn search_limits(cfg: &FlowConfig) -> Vec<String> {
    let (days, yearly) = cfg.holiday_set();
    super::read::search_limit_problems(
        &resolved(cfg),
        &pipelines(),
        at(NOW).date_naive(),
        &BusinessCalendar::new(days, yearly),
        cfg.lookback_days,
    )
}

#[test]
fn 既定の表の検索はhubspotの上限に収まる() {
    assert_eq!(search_limits(&config()), Vec::<String>::new());
    assert_eq!(
        search_limits(&FlowConfig::default_rules()),
        Vec::<String>::new()
    );
}

#[test]
fn 条件が多すぎる決まりは名前を挙げて知らせる() {
    use super::rules::Condition;
    let with = |id: &str, n: usize| {
        let mut cfg = config();
        let r = cfg.rules.iter_mut().find(|r| r.id == id).unwrap();
        for i in 0..n {
            r.conditions.push(Condition::NotEmpty {
                property: format!("kakuu_{i}"),
            });
        }
        search_limits(&cfg)
    };
    // J04 は担当を名指しする条件を入れてちょうど 6 個。日付の窓を BETWEEN 1 つにまとめても、2 つ足すと 7 個
    let j04 = with("J04", 2);
    assert_eq!(j04.len(), 1, "{j04:?}");
    assert!(j04[0].contains("「配ったリストに架電する」"), "{j04:?}");
    assert!(j04[0].contains("条件が 7 個（上限 6 個"), "{j04:?}");
    // 記録を読む決まりも同じ
    assert_eq!(with("J10", 6).len(), 1);
}

#[test]
fn 担当の条件が無い表では_名指しする分を足して数える() {
    use super::rules::Condition;
    let mut cfg = config();
    let r = cfg.rules.iter_mut().find(|r| r.id == "J04").unwrap();
    for c in &mut r.conditions {
        if matches!(c, Condition::NotEmpty { property } if property == "hubspot_owner_id") {
            *c = Condition::NotEmpty {
                property: "kakuu".into(),
            };
        }
    }
    // 表に書いた条件だけなら 6 個 (日付の窓を BETWEEN 1 つにまとめる)。担当 1 人ずつの検索は 7 個
    r.conditions.push(Condition::NotEmpty {
        property: "kakuu_2".into(),
    });
    let got = search_limits(&cfg);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].contains("7 個"), "{got:?}");
}

#[test]
fn 動かし始める日の無い保存した表は使わず既定の表で動かし役割だけ引き継ぐ() {
    use super::worker::{FlowState, StoredSettings};
    let mut old = FlowConfig::default_rules();
    old.go_live_date = None;
    old.rules.truncate(3);
    old.roles.insert("営業".into(), "sales@example.com".into());
    old.fallback_email = "fallback@example.com".into();
    let s = StoredSettings {
        config: Some(old),
        ..Default::default()
    };
    let cfg = FlowState::base_config(&s);
    let defaults = FlowConfig::default_rules();
    assert_eq!(
        cfg.rules.len(),
        defaults.rules.len(),
        "決まりは既定の表のもの"
    );
    assert_eq!(cfg.go_live_date, defaults.go_live_date);
    assert_eq!(
        cfg.roles.get("営業").map(String::as_str),
        Some("sales@example.com")
    );
    assert_eq!(cfg.fallback_email, "fallback@example.com");
    let problems = FlowState::stored_table_problems(&s);
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("動かし始める日"), "{problems:?}");
    assert!(
        problems[0].contains(&format!("{} 本", defaults.rules.len())),
        "{problems:?}"
    );
}

#[test]
fn 既定より決まりが少ない保存した表は何本少ないかを出す() {
    use super::worker::{FlowState, StoredSettings};
    let mut stored = FlowConfig::default_rules();
    let removed: Vec<String> = stored.rules.drain(..2).map(|r| r.label).collect();
    let s = StoredSettings {
        config: Some(stored.clone()),
        ..Default::default()
    };
    // 動かし始める日がある表はそのまま使う
    assert_eq!(FlowState::base_config(&s).rules.len(), stored.rules.len());
    let problems = FlowState::stored_table_problems(&s);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("既定より 2 本少ない"), "{problems:?}");
    for label in &removed {
        assert!(problems[0].contains(label.as_str()), "{problems:?}");
    }
    // 既定と同じ表・保存の無いときは何も出さない
    let same = StoredSettings {
        config: Some(FlowConfig::default_rules()),
        ..Default::default()
    };
    assert!(FlowState::stored_table_problems(&same).is_empty());
    assert!(FlowState::stored_table_problems(&StoredSettings::default()).is_empty());
}

fn expiring_from(stage: &str, start: &str, exp: &str) -> FlowRecord {
    let mut r = expiring(stage, exp, "");
    if !start.is_empty() {
        r.props.insert("contract_start_date".into(), start.into());
    }
    r
}

/// D139: 120 日以下の短い契約には満了 90 日前の材料集め (J23) を出さず、J24 の行で材料集めもする
#[test]
fn j23は短い契約に出さず_j24の行に材料集めを入れる() {
    let run = Run::new();
    // 開始から満了まで 120 日 (短い) → J23 は出ない
    run.none(
        "J23",
        &[expiring_from("52016156", "2026-11-10", "2027-03-10")],
    );
    // 121 日 → 出る
    run.one(
        "J23",
        &[expiring_from("52016156", "2026-11-09", "2027-03-10")],
    );
    // 開始日が無ければ長さが分からないので今のまま出る
    run.one("J23", &[expiring_from("52016156", "", "2027-03-10")]);

    let normal = run.rule("J24").rule.action.clone();
    let short = run
        .rule("J24")
        .rule
        .short_contract
        .clone()
        .expect("J24 に短い契約の文がある")
        .action;
    assert_ne!(normal, short);
    // 短い契約 (開始から 14 日たった) は材料集めも入れた文
    let t = run.one(
        "J24",
        &[expiring_from("52016157", "2026-12-02", "2027-02-10")],
    );
    assert_eq!(t.action, short);
    // 長い契約・開始日が無い契約は今の文
    let t = run.one(
        "J24",
        &[expiring_from("52016157", "2026-10-01", "2027-02-10")],
    );
    assert_eq!(t.action, normal);
    let t = run.one("J24", &[expiring_from("52016157", "", "2027-02-10")]);
    assert_eq!(t.action, normal);
}

/// D139: J24 は契約開始から 14 日たつまで出さない
#[test]
fn j24は契約開始から14日たつまで出さない() {
    let run = Run::new();
    // 12/03 開始は 12/16 で 13 日 → 出ない。12/02 開始は 14 日 → 出る
    run.none(
        "J24",
        &[expiring_from("52016157", "2026-12-03", "2027-02-10")],
    );
    run.none(
        "J24",
        &[expiring_from("52016157", "2026-12-10", "2027-02-10")],
    );
    run.one(
        "J24",
        &[expiring_from("52016157", "2026-12-02", "2027-02-10")],
    );
}

/// D139: 保存した表に短い契約の扱いが無ければ知らせる
#[test]
fn 保存した表に短い契約の扱いが無ければ知らせる() {
    let mut cfg = super::rules::FlowConfig::default_rules();
    assert!(cfg.rules_without_short_contract().is_empty());
    for r in &mut cfg.rules {
        if r.id == "J23" {
            r.conditions.clear();
        }
        if r.id == "J24" {
            r.short_contract = None;
        }
    }
    assert_eq!(
        cfg.rules_without_short_contract(),
        ["満了 90 日前の継続の情報", "満了 60 日前の継続 MTG"]
    );
    let mut bad = super::rules::FlowConfig::default_rules();
    for r in &mut bad.rules {
        if let Some(sc) = r.short_contract.as_mut() {
            sc.action = " ".into();
        }
    }
    let e = bad.validate().unwrap_err();
    assert!(e.iter().any(|m| m.contains("short_contract")), "{e:?}");
}

/// D139 の確認の直し: 短い契約の J24 の期限と「前から残っているもの」の判定は、
/// 満了 60 日前と契約開始 + 14 日の遅い方から決める (出た日に期限切れにも、前から残っているものにもしない)
#[test]
fn 短い契約のj24は出た日に期限切れにならず_動かし始めた後の契約を畳まない() {
    let mut run = Run::new();
    run.go_live = NaiveDate::from_ymd_opt(2027, 1, 4);
    for (start, exp, shown) in [
        ("2027-01-10", "2027-02-09", "2027-01-24"), // 30 日
        ("2027-01-10", "2027-02-24", "2027-01-24"), // 45 日
        ("2027-01-10", "2027-03-11", "2027-01-24"), // 60 日
        ("2027-03-01", "2027-03-31", "2027-03-15"), // 30 日
        ("2027-03-01", "2027-04-30", "2027-03-15"), // 60 日
    ] {
        let recs = [expiring_from("52016157", start, exp)];
        let day = NaiveDate::parse_from_str(shown, "%Y-%m-%d").unwrap();
        // 前の日には出ない
        let before = format!("{}T10:00:00+09:00", day - chrono::Duration::days(1));
        assert!(
            run.at("J24", &before, &recs).tasks.is_empty(),
            "{start} {exp}"
        );
        let now = format!("{shown}T10:00:00+09:00");
        let out = run.at("J24", &now, &recs);
        assert_eq!(out.tasks.len(), 1, "{start} {exp}: {:?}", out.tasks);
        let t = &out.tasks[0];
        assert!(t.due_on.as_str() >= shown, "{start} {exp}: {}", t.due_on);
        assert_eq!(t.overdue_days, 0, "{start} {exp}");
        assert!(
            !super::worker::is_carried(t, run.go_live),
            "{start} {exp}: 動かし始めた後の契約を畳まない"
        );
        assert_eq!(t.started_at, format!("{shown}T00:00:00+09:00"));
    }
    // 長い契約は今までどおり満了 60 日前から
    let recs = [expiring_from("52016157", "2026-10-01", "2027-03-31")];
    let t = &run.at("J24", "2027-01-30T10:00:00+09:00", &recs).tasks[0];
    // 60 日前は 1/30 (土) → 期限は前の営業日 1/29、5 営業日前の 1/22 から (D233)
    assert_eq!(t.started_at, "2027-01-22T00:00:00+09:00");
    assert_eq!(t.due_on, "2027-01-29");
}

/// D139 の確認の直し: 契約開始日が満了日より後 (入力の誤り) は長さが分からないとして、J23・J24 とも今までどおり出す
#[test]
fn 契約開始日が満了日より後なら長さが分からないとして出す() {
    let run = Run::new();
    run.one(
        "J23",
        &[expiring_from("52016156", "2027-04-01", "2027-03-10")],
    );
    let t = run.one(
        "J24",
        &[expiring_from("52016157", "2027-03-01", "2027-02-10")],
    );
    assert_eq!(t.action, run.rule("J24").rule.action);
}

/// D139 の確認の直し: 日数だけ直した表には「新しい欄が無い」を出さない
#[test]
fn 短い契約の日数だけ直した表には欄が無いと知らせない() {
    use super::rules::Condition;
    let mut cfg = super::rules::FlowConfig::default_rules();
    for r in &mut cfg.rules {
        for c in &mut r.conditions {
            match c {
                Condition::DaysPassedSince { days, .. } => *days = 21,
                Condition::SpanLongerThan { days, .. } => *days = 90,
                _ => {}
            }
        }
        if let Some(sc) = r.short_contract.as_mut() {
            sc.days = 90;
        }
    }
    assert!(cfg.rules_without_short_contract().is_empty());
}

/// D140 の確認の直し: 古い表を使わないとき、引き継がない直しがあることも知らせの文に書く
#[test]
fn 古い表を使わない知らせに引き継がない直しを書く() {
    use super::worker::{FlowState, StoredSettings};
    let mut old = FlowConfig::default_rules();
    old.go_live_date = None;
    let s = StoredSettings {
        config: Some(old),
        ..Default::default()
    };
    let p = FlowState::stored_table_problems(&s);
    assert!(p[0].contains("ほかの直し"), "{p:?}");
}

/// #829 の確認: 保存した表に「再契約の先」の決まりで外す条件が無ければ知らせる
#[test]
fn 保存した表に再契約の先の条件が無ければ知らせる() {
    use super::rules::Condition;
    let mut cfg = super::rules::FlowConfig::default_rules();
    assert!(cfg.rules_without_winback_clear().is_empty());
    assert!(cfg.rules_without_no_call_clear().is_empty());
    for r in &mut cfg.rules {
        if r.id == "J25" {
            r.conditions
                .retain(|c| !matches!(c, Condition::WinbackClear { .. }));
        }
        if r.id == "J09b" {
            r.conditions.clear();
        }
    }
    assert_eq!(
        cfg.rules_without_winback_clear(),
        ["解約から 3 か月、再契約の先"]
    );
    assert_eq!(
        cfg.rules_without_no_call_clear(),
        ["実施できなかった商談を取り直す"]
    );
}

/// D203: 後から足したステージが HubSpot から消えても、そのステージだけを外して知らせ、もとからの行は動かす。
/// もとからのステージが無い・1 つも残らないときは、決まりごと止める
#[test]
fn 足した側のステージが消えたらそのステージだけを外す() {
    let without = |gone: &[&str]| {
        let mut p = pipelines();
        for d in &mut p.deals {
            d.stages.retain(|(id, _)| !gone.contains(&id.as_str()));
        }
        resolve(&super::rules::FlowConfig::default_rules(), &p)
    };
    let (rules, problems) = without(&["4766327533", "1078254418", "1078254419", "4766373572"]);
    for id in ["J07", "J08", "J09b", "J15", "J15c"] {
        let r = rules.iter().find(|r| r.rule.id == id).expect(id);
        assert!(!r.stages.is_empty(), "{id}");
        let label = format!("「{}」: {}", r.rule.label, super::rules::STAGE_DROPPED);
        assert!(
            problems.iter().any(|p| p.starts_with(&label)),
            "{problems:?}"
        );
    }
    // アポ確定だけを見る J07c は止まる
    assert!(!rules.iter().any(|r| r.rule.id == "J07c"));
    // もとからのステージが無い
    let (rules, _) = without(&["52035886"]);
    assert!(!rules
        .iter()
        .any(|r| ["J07", "J08"].contains(&r.rule.id.as_str())));
    // 1 つも残らない
    let (rules, _) = without(&[
        "4766327532",
        "4766327534",
        "4766373573",
        "4766327521",
        "4766373576",
    ]);
    assert!(!rules.iter().any(|r| r.rule.id == "J08e"));
}

/// 行の仕事をする画面を開く (13 番)。保存した決まりの表の行き先が古くても、行の形から決める
#[test]
fn 行の行き先は仕事をする画面になる() {
    use super::links::{app_url, row_url};
    let run = Run::new();
    let url = |id: &str, key: &str, object: &str| app_url(run.rule(id), key, object);
    // 再契約の先は、解約した案件ではなく一覧
    assert_eq!(url("J25", "J25:9:1", "9"), "/app/crm?list=winback");
    // CRM の入口だけの行も、行き先の無い行も、取引 1 件ならその取引
    assert_eq!(url("J07", "J07:9:1", "9"), "/app/crm?deal=9");
    assert_eq!(url("J16", "J16:9:1", "9"), "/app/crm?deal=9");
    assert_eq!(url("J22", "J22:9:1", "9"), "/app/job-copy?deal=9");
    // 取引が 1 件に決まらない行は「やること」でその行を開いた形
    let key = "J01:cal:2027-01-04";
    assert_eq!(url("J01", key, ""), "/app/flow?task=J01%3Acal%3A2027-01-04");
    assert_eq!(url("J01", key, ""), row_url(key));
    // 次回日が来るまで架電対象に出ないステージは「すべての取引」で、次回日の古い順
    let mut plain = run.rule("J09b").clone();
    plain.rule.conditions = vec![super::rules::Condition::Empty {
        property: "bpo_3".into(),
    }];
    assert_eq!(
        app_url(&plain, "J09b:owner:101:before", ""),
        "/app/crm?pipelines=753186575&scope=all&stage=1330563334&owner=101&conditions=%5B%7B%22property%22%3A%22bpo_3%22%2C%22operator%22%3A%22NOT_HAS_PROPERTY%22%2C%22values%22%3A%5B%5D%7D%5D&sort=next_call_asc"
    );
    assert!(app_url(&plain, "J09b:owner:none", "").contains("&owner=unassigned&"));
    // 架電禁止の会社を外す件数の行も、その行を開く (D202)
    for id in ["J08c", "J08d", "J08e", "J09b"] {
        let key = format!("{id}:owner:101");
        assert_eq!(url(id, &key, ""), row_url(&key));
    }
    // 架電禁止・契約が続いている会社を外す件数の行 (J11) は、架電一覧には外した会社も並ぶので、その行を開く (D152)
    assert_eq!(url("J11", "J11:owner:101", ""), row_url("J11:owner:101"));
}

// ---------------------------------------------------------------------------
// 初回 MTG の前後と、MTG・掲載の後の連絡 (D214〜D218)
// ---------------------------------------------------------------------------

/// 運用MTG実施前の、新しい契約の取引
fn first_mtg_deal(start: &str, planned: &str) -> FlowRecord {
    let mut r = staged(
        "90",
        NOU,
        BEFORE_MTG,
        "2026-12-01T01:00:00Z",
        &[("contract_start_date", start), ("consultant", "201")],
    );
    if !planned.is_empty() {
        (r.props).insert("record:first_mtg_date".into(), planned.into());
    }
    r
}

/// その日に出る行 (番号, 期限, 担当)
fn rows_on(run: &Run, ids: &[&str], day: &str, r: &FlowRecord) -> Vec<(String, String, String)> {
    let now = format!("{day}T10:00:00+09:00");
    ids.iter()
        .flat_map(|id| run.at(id, &now, std::slice::from_ref(r)).tasks)
        .map(|t| (t.junction, t.due_on, t.assignee_email.unwrap_or_default()))
        .collect()
}

#[test]
fn 初回mtgの準備は予定日の2営業日前から_前営業日が期限() {
    let run = Run::new();
    let on = |day: &str, r: &FlowRecord| rows_on(&run, &["J19d"], day, r);
    let row = |due: &str| {
        vec![(
            "J19d".to_string(),
            due.to_string(),
            "cs1@example.com".to_string(),
        )]
    };
    // 予定日 12/16 (水): 12/14 (月) から、期限は 12/15
    let r = first_mtg_deal("2026-12-11", "2026-12-16");
    assert!(on("2026-12-13", &r).is_empty());
    assert_eq!(on("2026-12-14", &r), row("2026-12-15"));
    assert_eq!(on("2026-12-16", &r), row("2026-12-15"));
    assert!(on("2026-12-17", &r).is_empty(), "予定日を過ぎたら消える");
    // 年末年始をまたぐ: 1/5 (火) の 2 営業日前は 12/28 (月)、前の営業日は 1/4
    let r = first_mtg_deal("2026-12-25", "2027-01-05");
    assert!(on("2026-12-27", &r).is_empty());
    assert_eq!(on("2026-12-28", &r), row("2027-01-04"));
    // 予定日が空なら出さない (契約開始日の行 J19e に書く)・ステージが進めば消える
    assert!(on("2026-12-28", &first_mtg_deal("2026-12-25", "")).is_empty());
    let mut r = first_mtg_deal("2026-12-11", "2026-12-16");
    r.stage = "52016154".into();
    assert!(on("2026-12-15", &r).is_empty());
}

#[test]
fn 予定日が空なら契約開始日に当日の期限で出し_3営業日目から初回mtgの行に移る() {
    let run = Run::new();
    let ids = ["J17b", "J19e", "J19", "J19f"];
    let shown = |day: &str, r: &FlowRecord| -> Vec<(String, String, String)> {
        let now = format!("{day}T10:00:00+09:00");
        let mut tasks: Vec<FlowTask> = (ids.iter())
            .flat_map(|id| run.at(id, &now, std::slice::from_ref(r)).tasks)
            .collect();
        super::worker::apply_yield_to(&run.rules, None, &mut tasks);
        (tasks.into_iter())
            .map(|t| (t.junction, t.due_on, t.assignee_email.unwrap_or_default()))
            .collect()
    };
    let row = |j: &str, due: &str, who: &str| (j.to_string(), due.to_string(), who.to_string());
    // 契約開始日 12/25 (金)。3 営業日目は 1/4 (12/25・12/28・1/4)
    let mut r = first_mtg_deal("2026-12-25", "");
    r.props.insert(
        super::rules::CURRENT_STAGE_ENTERED.into(),
        "2026-12-21T01:00:00Z".into(),
    );
    let cs = "cs1@example.com";
    assert_eq!(shown("2026-12-24", &r), [row("J17b", "2026-12-22", cs)]);
    assert_eq!(shown("2026-12-25", &r), [row("J19e", "2026-12-25", cs)]);
    assert_eq!(shown("2026-12-28", &r), [row("J19e", "2026-12-25", cs)]);
    assert_eq!(shown("2027-01-04", &r), [row("J19", "2027-01-04", cs)]);
    // 過ぎた翌営業日に、マネージャーにも出す
    let late = shown("2027-01-05", &r);
    assert_eq!(late[0], row("J19", "2027-01-04", cs));
    assert_eq!((late.len(), late[1].0.as_str()), (2, "J19f"));
    assert_eq!(late[1].1, "2027-01-05");
    assert_ne!(late[1].2, cs);
    // 日が入れば、日を決める行は出ない。マネージャーの行は、日が先でも出る
    let planned = first_mtg_deal("2026-12-25", "2027-01-15");
    assert!(shown("2026-12-25", &planned).is_empty());
    let got = shown("2027-01-05", &planned);
    assert_eq!((got.len(), got[0].0.as_str()), (1, "J19f"));
}

#[test]
fn mtgの記録があれば日を決める行とマネージャーの行は出さない() {
    let run = Run::new();
    for (id, day) in [("J19e", "2026-12-14"), ("J19f", "2026-12-16")] {
        let now = format!("{day}T10:00:00+09:00");
        for (held, want) in [("2026-12-11", 0), ("2026-12-10", 1)] {
            let mut r = first_mtg_deal("2026-12-11", "");
            let last = [(r.id.clone(), held.parse::<NaiveDate>().unwrap())].into();
            super::detect::mark_mtg_held(
                run.rule(id),
                std::slice::from_mut(&mut r),
                &last,
                &run.cal,
            );
            assert_eq!(run.at(id, &now, &[r]).tasks.len(), want, "{id} {held}");
        }
    }
}

#[test]
fn mtgと掲載の後の行は_期限と担当が決まりどおり() {
    let run = Run::new();
    // 12/29〜1/3 は休み
    for (id, prop, start, due) in [
        ("J20d", "mtg_done_on", "2026-12-28", "2026-12-28"),
        ("J20e", "new_live_on", "2026-12-28", "2027-01-04"),
        ("J20f", "homework_remind_on", "2026-12-28", "2026-12-28"),
    ] {
        let r = rec(
            "90",
            NOU,
            "52016155",
            &[(prop, start), ("consultant", "201")],
        );
        let out = run.at(id, "2026-12-28T10:00:00+09:00", &[r]);
        assert_eq!(out.tasks.len(), 1, "{id}");
        let t = &out.tasks[0];
        assert_eq!(t.due_on, due, "{id}");
        assert_eq!(t.assignee_email.as_deref(), Some("cs1@example.com"), "{id}");
        assert!(t.can_mark_done && t.has_draft, "{id}");
    }
}

/// D215: 同じ取引の CS の行は、MTG の当日などは 1 行にまとめ、消えた行の分も残す
#[test]
fn 同じ日の連絡の行は1行にまとめ_いくつまとめたかを残す() {
    let run = Run::new();
    let cs = |id: &str, prop: &str| {
        let r = rec(
            "90",
            NOU,
            "52016155",
            &[(prop, "2026-12-16"), ("consultant", "201")],
        );
        run.one(id, &[r])
    };
    let after = || {
        vec![
            cs("J20d", "mtg_done_on"),
            cs("J20e", "new_live_on"),
            cs("J20f", "homework_remind_on"),
        ]
    };
    let names = |t: &[FlowTask]| t.iter().map(|t| t.junction.clone()).collect::<Vec<_>>();
    // まとめの行に、掲載の知らせと催促をまとめる
    let mut tasks = after();
    let into = super::worker::apply_fold_into(&run.rules, None, &mut tasks);
    assert_eq!(names(&tasks), ["J20d"]);
    let rules: Vec<&str> = (into[&tasks[0].key].iter())
        .map(|f| f.rule.as_str())
        .collect();
    assert_eq!(rules, ["J20e", "J20f"]);
    assert!(tasks[0].title.contains("掲載中になった求人も知らせる"));
    assert!(tasks[0].title.contains("宿題も催促する"));
    // まとめの行が無ければ、催促は掲載の知らせにまとめる
    let mut tasks = after();
    tasks.remove(0);
    super::worker::apply_fold_into(&run.rules, None, &mut tasks);
    assert_eq!(names(&tasks), ["J20e"]);
    // 初回 MTG の当日: まとめの行は初回 MTG の行へ。担当が違えばまとめない
    let first = run.one("J19b", &[first_mtg_deal("2026-12-11", "2026-12-16")]);
    let mut tasks = vec![first.clone(), cs("J20d", "mtg_done_on")];
    super::worker::apply_fold_into(&run.rules, None, &mut tasks);
    assert_eq!(names(&tasks), ["J19b"]);
    assert!(tasks[0].title.contains("まとめと宿題を今日中に送る"));
    let mut tasks = vec![first, cs("J20d", "mtg_done_on")];
    tasks[1].assignee_email = Some("other@example.com".into());
    super::worker::apply_fold_into(&run.rules, None, &mut tasks);
    assert_eq!(names(&tasks), ["J19b", "J20d"]);
}

// ---------------------------------------------------------------------------
// 図とのずれ (D220〜D235)
// ---------------------------------------------------------------------------

/// D231: BPO のアポの担当がまだ FS に替わっていなければ、前日の確認は SV に出す
#[test]
fn j07_担当がfsに替わっていないbpoのアポはsvに出す() {
    let mut run = Run::new();
    let apo = |pipeline: &str, stage: &str, owner: &str| {
        let mut r = meeting("10", pipeline, stage, "2026-12-17");
        r.props.insert("hubspot_owner_id".into(), owner.into());
        r.props.insert("bpo_26".into(), "301".into());
        r
    };
    let t = run.one("J07", &[apo(BPO, "1095457875", "301")]);
    assert_eq!(t.assignee_email.as_deref(), Some("sv@example.com"));
    assert!(
        t.action.contains("まだ FS に渡っていません"),
        "{}",
        t.action
    );
    // 渡った後は本人
    let t = run.one("J07", &[apo(BPO, "1095457875", "101")]);
    assert_eq!(t.assignee_email.as_deref(), Some("fs1@example.com"));
    assert!(!t.action.contains("渡っていません"));
    // 新規営業のアポ日確定でも、担当が BPO の人なら SV
    let t = run.one("J07", &[apo(SHO, "52035886", "301")]);
    assert_eq!(t.assignee_email.as_deref(), Some("sv@example.com"));
    // SV が決まっていなければ、BPO の人には出さず代わりの宛先に出す
    run.cfg.roles.insert("SV".into(), String::new());
    let t = run.one("J07", &[apo(BPO, "1095457875", "301")]);
    assert_eq!(t.assignee_email.as_deref(), Some("fallback@example.com"));
    assert!(t.assignee_missing);
    // 見分け方は「FS に渡す」(J06) と同じ
    use super::rules::Assignee;
    let Some(Assignee::RoleWhile(w)) = run.rule("J07").rule.assignee.first() else {
        panic!("J07 の最初の担当の決め方が違う");
    };
    assert_eq!(w.conditions, run.rule("J06").rule.conditions);
    assert!(run.rule("J07").properties().iter().any(|p| p == "bpo_26"));
}

/// D220: 差戻中の計上は、商談の担当に 1 件ずつ、業務管理部に件数で 1 行
#[test]
fn j15d_差戻中は商談の担当に翌営業日まで_業務管理部には件数() {
    let mut run = Run::new();
    // 12/18 は金曜なので、期限は月曜
    let entered = "2026-12-18T01:00:00Z";
    let now = "2026-12-18T12:00:00+09:00";
    let back = |id: &str, pipeline: &str, stage: &str, owner: &str| {
        staged(id, pipeline, stage, entered, &[("hubspot_owner_id", owner)])
    };
    let recs = [
        back("70", KEI, "53282377", "101"),
        back("71", "741140824", "1078254420", "102"),
    ];
    let t = run.at("J15d", now, &recs).tasks;
    assert_eq!(t.len(), 2);
    assert!(t.iter().all(|t| t.due_on == "2026-12-21"));
    assert_eq!(t[0].assignee_email.as_deref(), Some("fs1@example.com"));
    let t = run.at("J15e", now, &recs).tasks;
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].count, Some(2));
    assert_eq!(t[0].assignee_email.as_deref(), Some("ops@example.com"));
    // 1 次チェックのステージへ戻したら、どちらも消える
    for id in ["J15d", "J15e"] {
        let fixed = back("70", KEI, "53282375", "101");
        assert!(run.at(id, now, &[fixed]).tasks.is_empty());
    }
    // 担当が退職していたら、ほかの行と同じく事業部長
    run.owners.get_mut("101").unwrap().active = false;
    run.cfg
        .roles
        .insert("事業部長".into(), "head@example.com".into());
    let t = run.at("J15d", now, &recs[..1]).tasks;
    assert_eq!(t[0].assignee_email.as_deref(), Some("head@example.com"));
}

/// D221: 計上待ちは月の 24 日から、期限は 30 日 (2 月は月末) までの最後の営業日
#[test]
fn j15c_計上待ちは24日から出て_期限は30日までの最後の営業日() {
    let run = Run::new();
    let wait = |entered: &str| [staged("70", KEI, "53282376", entered, &[])];
    // (入った時刻, 見る日, 出る期限)
    for (entered, now, due) in [
        // 24 日まで出ない。12/29〜31 は休みなので 12/28
        ("2026-12-10T01:00:00Z", "2026-12-23", None),
        ("2026-12-10T01:00:00Z", "2026-12-24", Some("2026-12-28")),
        // 24 日を過ぎて入ったら、その日から
        ("2026-12-25T01:00:00Z", "2026-12-25", Some("2026-12-28")),
        // 期限の後に入ったら翌営業日 (1/1〜1/3 は休み)
        ("2026-12-30T01:00:00Z", "2026-12-30", Some("2027-01-04")),
        // 2 月は月末 (28 日は日曜) まで
        ("2027-02-03T01:00:00Z", "2027-02-24", Some("2027-02-26")),
        // 31 日に入った
        ("2027-03-31T01:00:00Z", "2027-03-31", Some("2027-04-01")),
        // 30 日が平日
        ("2027-03-02T01:00:00Z", "2027-03-24", Some("2027-03-30")),
    ] {
        let now = format!("{now}T12:00:00+09:00");
        let got = run.at("J15c", &now, &wait(entered)).tasks;
        assert_eq!(
            got.first().map(|t| t.due_on.as_str()),
            due,
            "{entered} {now}"
        );
    }
}

fn lead_units() -> super::units::Units {
    super::units::Units::for_test(
        &[
            ("fs1@example.com", "第1"),
            ("fs2@example.com", "第1"),
            ("lead@example.com", "第1"),
            ("cs1@example.com", "第2"),
        ],
        &[("第1", "lead@example.com")],
        &[],
    )
}

/// D223: 同席するか決める。ユニット長ごとに 1 行で、済みは並んでいた分だけに効く
#[test]
fn j07d_同席の判断はユニット長ごとに1行で_後から入ったアポはまた出る() {
    let mut run = Run::new();
    let units = lead_units();
    let apo = |id: &str, owner: &str, day: &str, entered_at: &str, more: &[(&str, &str)]| {
        let mut r = meeting(id, SHO, "52035886", day);
        r.props.insert("hubspot_owner_id".into(), owner.into());
        r.props.insert(entered("52035886"), entered_at.into());
        for (k, v) in more {
            r.props.insert(k.to_string(), v.to_string());
        }
        r
    };
    let took = "2026-12-10T01:00:00Z";
    // 1 件目だけ、試しの判定が同席推奨
    let trials = Trials::for_test(vec![ApoTrial {
        deal_id: "1".into(),
        entered_ms: parse_hubspot_time(took).unwrap().timestamp_millis(),
        grade: "attend".into(),
        met: ["budget", "timing", "decision_maker", "competing"]
            .map(String::from)
            .to_vec(),
        call_ms: None,
        quotes: vec![("budget".into(), "架空の発言".into())],
        judged_at: String::new(),
    }]);
    let rows = |run: &Run, now: &str, recs: &[FlowRecord]| {
        run.with_ctx(now, |ctx| {
            super::unit_rows::attend_rows(run.rule("J07d"), recs, ctx, &units, &trials)
        })
    };
    let ranked = [
        ("jikan", "14:00"),
        ("talk_apo_rank", "A"),
        ("talk_apo_rank_entered_at", took),
    ];
    let s_rank = [("talk_apo_rank", "S"), ("talk_apo_rank_entered_at", took)];
    let recs = [
        apo("1", "101", "2026-12-21", took, &ranked),
        apo("2", "102", "2026-12-21", took, &s_rank),
    ];
    // ランクの無い商談・B・C・電話なし・前のアポのランクが残っているだけの商談は出さない。ユニット長が
    // 決まっていない担当の商談でも、件数に数えない
    for (rank, at) in [
        ("", ""),
        ("B", took),
        ("C", took),
        ("電話なし", took),
        ("S", "2026-11-01T01:00:00Z"),
        ("A", ""),
    ] {
        let more = [("talk_apo_rank", rank), ("talk_apo_rank_entered_at", at)];
        let other = [
            apo("7", "101", "2026-12-21", took, &more),
            apo("8", "201", "2026-12-21", took, &more),
        ];
        let out = rows(&run, "2026-12-17T09:00:00+09:00", &other);
        assert!(out.tasks.is_empty() && out.no_lead == 0, "{rank} {at}");
    }
    // 12/21 (月) の 2 営業日前は 12/17 (木)
    assert!(rows(&run, "2026-12-16T09:00:00+09:00", &recs)
        .tasks
        .is_empty());
    let now = "2026-12-17T09:00:00+09:00";
    let out = rows(&run, now, &recs);
    assert_eq!(out.tasks.len(), 1);
    let t = out.tasks[0].clone();
    assert_eq!(t.due_on, "2026-12-18", "期限は商談の前営業日");
    // お客様の発言は、行にも並べる商談にも出さない
    assert!(!format!("{out:?}").contains("架空の発言"));
    let mut noted = out.tasks.clone();
    noted[0].object_id = "1".into();
    super::unit_rows::note_trials(&recs, &trials, &mut noted);
    assert!(noted[0].action.contains("試しの判定 同席推奨"));
    assert!(!format!("{noted:?}").contains("架空の発言"));
    assert_eq!(t.count, Some(2));
    assert_eq!(t.assignee_email.as_deref(), Some("lead@example.com"));
    assert!(t.title.contains("12/21 2 件"), "{}", t.title);
    assert!(t.can_mark_done);
    let list: Vec<&str> = out.lists[&t.key].iter().map(|m| m.title.as_str()).collect();
    assert!(list
        .iter()
        .any(|x| x.contains("12/21 14:00・担当 担当fs1・ランク A・試しの判定 同席推奨 4/5 点")));
    assert!(
        t.action
            .ends_with("（試しの判定で同席推奨: 1 件・判定なし: 1 件）"),
        "{}",
        t.action
    );
    assert!(list
        .iter()
        .any(|x| x.contains("時刻なし") && x.contains("ランク S")));
    // 済みにすると消え、後から入ったアポだけでまた出る。期限を過ぎて入ったら、その日が期限
    run.done.insert(t.key.clone());
    assert!(rows(&run, now, &recs).tasks.is_empty());
    // 前からあるアポでも、後から担当が移ってきた・日を早めた商談は、その分だけで出る
    let moved = apo("9", "102", "2026-12-18", took, &s_rank);
    let earlier = apo("2", "102", "2026-12-18", took, &s_rank);
    for r in [moved, earlier] {
        let out = rows(&run, now, &[recs[0].clone(), r]);
        assert_eq!(out.tasks.len(), 1);
        assert_eq!(out.tasks[0].count, Some(1));
    }
    let late_rank = [
        ("talk_apo_rank", "A"),
        ("talk_apo_rank_entered_at", "2026-12-21T00:00:00Z"),
    ];
    let late = apo("3", "101", "2026-12-21", "2026-12-21T00:00:00Z", &late_rank);
    let out = rows(
        &run,
        "2026-12-21T10:00:00+09:00",
        &[recs[0].clone(), late.clone()],
    );
    assert_eq!(out.tasks.len(), 1);
    assert_eq!(out.tasks[0].count, Some(1));
    assert_eq!(out.tasks[0].due_on, "2026-12-21");
    assert_ne!(out.tasks[0].key, t.key);
    // 商談の日を過ぎたら消える
    assert!(rows(&run, "2026-12-22T10:00:00+09:00", &[late])
        .tasks
        .is_empty());
    // ユニット長・所属の無い担当は、件数だけ。ユニット長が自分でする商談は並べない
    run.done.clear();
    run.owners.insert(
        "500".into(),
        OwnerInfo {
            email: "lead@example.com".into(),
            name: "長".into(),
            teams: vec![],
            active: true,
        },
    );
    let out = rows(
        &run,
        now,
        &[
            apo("4", "201", "2026-12-21", took, &s_rank),
            apo("5", "301", "2026-12-21", took, &s_rank),
            apo("6", "500", "2026-12-21", took, &s_rank),
        ],
    );
    assert!(out.tasks.is_empty(), "{:?}", out.tasks);
    assert_eq!(out.no_lead, 2);
}

/// D236・D237・D244・D260〜D262: どのステージを、どの行が、どこまで前から見るか。
/// 1 つ外しても気づけるように、表のまま並べて見る
#[test]
fn 架電と商談の行のステージと見る範囲() {
    let run = Run::new();
    let stages = |id: &str| -> Vec<&str> {
        let mut s: Vec<&str> = (run.rule(id).stages.iter())
            .map(|(_, s)| s.as_str())
            .collect();
        s.sort();
        s
    };
    #[rustfmt::skip]
    let want: [(&str, &[&str]); 7] = [
        ("J04d", &["1095387445", "1325087324", "1095387448", "1319310149", "1448079987", "1274330477"]),
        ("J04e", &["decisionmakerboughtin", "122445644", "122445645", "1435377571", "1435377572",
                   "1435440973", "1435376679", "1332175104", "1366400580", "qualifiedtobuy"]),
        ("J04h", &["1095387444", "1095387446", "1095387447", "1325087323", "1409897995"]),
        ("J04j", &["1095387443"]),
        ("J04i", &["presentationscheduled", "closedwon", "1387263026", "1430705153", "1404735259",
                   "155012220", "4766327520", "4766223073", "4766223074", "4766223075", "4766327530",
                   "4766327531", "4766373577", "973220404", "4766373578", "4766234337", "4766234338"]),
        ("J08e", &["4766327532", "4766327534", "4766373573", "4766327521", "4766373576"]),
        ("J08f", &["1016664325", "1025335864", "1025314205", "1025346954", "1031941507", "1025314206",
                   "1016858793", "1031941510", "1031941511", "1053920383", "998359423", "998359424",
                   "998359425", "998359426", "1025346955", "1025346956", "1031941508", "1031941509",
                   "1025346953", "1031941506"]),
    ];
    for (id, want) in want {
        let mut want = want.to_vec();
        want.sort();
        assert_eq!(stages(id), want, "{id}");
    }
    for id in [
        "J04", "J04d", "J04e", "J04h", "J04i", "J04j", "J06d", "J08c", "J08d", "J08e", "J08f",
        "J09b", "J15d", "J15e",
    ] {
        let days = run.rule(id).rule.lookback_days;
        assert_eq!(days, Some(super::rules::WHOLE_DAYS), "{id}");
    }
    // 止めている先は、かけてよいと読める文にしない
    for id in ["J04h", "J04i", "J04j"] {
        let r = &run.rule(id).rule;
        assert!(r.can_mark_done && r.month_from_day == Some(1), "{id}");
        for word in ["架電する", "かける", "かけて"] {
            assert!(!r.action.contains(word), "{id}: {}", r.action);
        }
    }
}

/// D237・D260: 止めている先は、次の日付が空の取引を数える。架電一覧に出ないステージは、日付が過ぎた取引も。
/// 先の日付が入っていれば数えない
#[test]
fn 止めている先は空と_一覧に出ないステージの過ぎた日付を数える() {
    let run = Run::new();
    let deal = |id: &str, stage: &str, next: &str| {
        staged(
            id,
            "default",
            stage,
            "2026-01-10T01:00:00Z",
            &[("risuto_saikadennbi", next)],
        )
    };
    let recs = [
        deal("1", "closedwon", ""),
        deal("2", "closedwon", "2026-12-01"), // 過ぎた分は J04c
        deal("3", "1404735259", ""),
        deal("4", "1404735259", "2026-12-15"),
        deal("5", "1404735259", "2026-12-16"), // 今日
        deal("6", "973220404", "2026-12-01"),
    ];
    let t = run.one("J04i", &recs);
    assert_eq!(t.count, Some(4));
    assert_eq!(t.key, "J04i:owner:all:month:2026-12");
    assert_eq!(t.assignee_email.as_deref(), Some("head@example.com"));
    assert_eq!(t.due_on, "2026-12-08");
}

/// D264: リクロジエージェントの「未済」は、もう電話したものだけを見直しに入れる。「未済＿エリア外」は全部。
/// 検索のまとまりは重ならない (件数はまとまりごとの合計を足すため)
#[test]
fn エージェントの電話済みの未済とエリア外は見直しに入る() {
    let run = Run::new();
    let deal = |id: &str, stage: &str, next: &str, fs: &str, bpo: &str| {
        staged(
            id,
            "681393283",
            stage,
            "2026-01-10T01:00:00Z",
            &[
                ("risuto_saikadennbi", next),
                ("risuto_kadennbi", fs),
                ("bpo_20", bpo),
            ],
        )
    };
    let (new, out_of_area) = ("4766234337", "4766234338");
    let count = |r: FlowRecord| {
        run.at("J04i", "2026-12-16T10:00:00+09:00", &[r])
            .tasks
            .len()
    };
    for (next, fs, bpo, want) in [
        ("", "", "", 0), // まだ電話していない分は J04
        ("", "2026-06-01", "", 1),
        ("", "", "2026-06-01", 1),
        ("2026-12-01", "2026-06-01", "2026-06-01", 1),
        ("2027-01-20", "2026-06-01", "", 0), // 先の日付がある
    ] {
        assert_eq!(
            count(deal("1", new, next, fs, bpo)),
            want,
            "{next} {fs} {bpo}"
        );
    }
    assert_eq!(count(deal("1", out_of_area, "", "", "")), 1);
    assert_eq!(count(deal("1", out_of_area, "2027-01-20", "", "")), 0);

    let today = "2026-12-16".parse().unwrap();
    let plan =
        super::read::plan(run.rule("J04i"), &pipelines(), today, &run.cal, 90, false).unwrap();
    let groups: Vec<_> = plan.searches.iter().flat_map(|s| &s.groups).collect();
    // ほかのステージ・架電日あり・架電日が空で最終架電日あり の 3 つ × 空・過ぎた の 2 つ
    assert_eq!(groups.len(), 6);
    let has = |g: &super::read::GroupSpec, p: &str, op: &str| {
        (g.extra.iter()).any(|f| f["propertyName"] == p && f["operator"] == op)
    };
    for g in &groups {
        // 窓を入れても 1 まとまり 6 個まで
        assert!(g.extra.len() <= 5);
        if has(g, "bpo_20", "HAS_PROPERTY") {
            assert!(has(g, "risuto_kadennbi", "NOT_HAS_PROPERTY"));
        }
    }
}

/// D236・D263: 見る範囲を過ぎた分は、1 件ずつの行と二重にも抜けにもならず、担当ごとに 1 行。
/// 担当が退職・空の分は、人ごとに分けず 1 行
#[test]
fn 前から残っている分は担当ごとに1行で_退職した人の分は1行にまとめる() {
    let mut run = Run::new();
    for (id, name) in [("701", "辞めた人1"), ("702", "辞めた人2")] {
        run.owners.insert(
            id.into(),
            OwnerInfo {
                email: format!("{id}@example.com"),
                name: name.into(),
                teams: vec![],
                active: false,
            },
        );
    }
    let of = |id: &str, day: &str, owner: &str| -> FlowRecord {
        let mut r = match id {
            "J07b" => staged(
                "50",
                SHO,
                "52035886",
                &format!("{day}T01:00:00Z"),
                &[("scheduled_business_meeting_date", "")],
            ),
            "J08" => meeting("50", SHO, "52035886", day),
            "J09" => meeting("50", BPO, "1095457875", day),
            _ => staged("50", BPO, "1325086466", &format!("{day}T01:00:00Z"), &[]),
        };
        r.props.insert("hubspot_owner_id".into(), owner.into());
        r
    };
    for id in ["J07b", "J08", "J09", "J09c"] {
        let old = format!("{id}old");
        // 範囲の境目をまたいで、毎日ちょうど 1 つの行に入る
        let mut seen = (0, 0);
        for back in 8..120 {
            let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap() - chrono::Duration::days(back);
            let r = [of(id, &day.to_string(), "101")];
            let (new, left) = (run.run(id, &r).tasks.len(), run.run(&old, &r).tasks.len());
            // (出るまでの営業日の待ちが明けた日だけを見る)
            assert_eq!(new + left, 1, "{id} {day}");
            seen = (seen.0 + new, seen.1 + left);
        }
        assert!(seen.0 > 0 && seen.1 > 0, "{id} {seen:?}");
        let many: Vec<FlowRecord> = (["101", "101", "102", "701", "702", ""].iter().enumerate())
            .map(|(i, owner)| {
                let mut r = of(id, "2026-05-15", owner);
                r.id = format!("6{i}");
                r
            })
            .collect();
        let rows: Vec<(String, Option<u32>)> = (run.run(&old, &many).tasks.iter())
            .map(|t| {
                assert_eq!((t.junction.as_str(), t.due_on.as_str()), (id, ""));
                assert!(!t.can_mark_done);
                (t.key.clone(), t.count)
            })
            .collect();
        let want = [("none", 3), ("101", 2), ("102", 1)];
        assert_eq!(
            rows,
            want.map(|(o, n)| (format!("{old}:owner:{o}"), Some(n)))
        );
        let none = run.run(&old, &many).tasks.remove(0);
        let to = if id == "J08" { "head" } else { "sv" };
        assert_eq!(
            none.assignee_email.as_deref(),
            Some(format!("{to}@example.com").as_str()),
            "{id}"
        );
        let n = "退職した人の名前のまま 2 件・担当が空 1 件";
        assert!(none.action.contains(n), "{id}: {}", none.action);
    }
}

/// D263: 前日の確認が SV に出る日は、渡す行をその行にまとめる。下書きは渡す行の分も並べる
#[test]
fn bpoのままのアポは前日の確認と渡す行を1行にまとめる() {
    let run = Run::new();
    let mut r = bpo_apo("10", "301", "301");
    r.props.insert(
        "scheduled_business_meeting_date".into(),
        "2026-12-17".into(),
    );
    let r = [r];
    let mut tasks = vec![run.one("J06", &r), run.one("J07", &r)];
    let into = super::worker::apply_fold_into(&run.rules, None, &mut tasks);
    assert_eq!((tasks.len(), tasks[0].junction.as_str()), (1, "J07"));
    assert_eq!(tasks[0].assignee_email.as_deref(), Some("sv@example.com"));
    assert!(tasks[0].title.contains("FS に付け替えるのもまだです"));
    assert_eq!(into[&tasks[0].key][0].rule, super::worker::HAND_OVER);
}

/// D243: BPO と新規営業の両方のチームに入っている人は、アポの受け渡しでは新規営業とみなす
#[test]
fn 両方のチームに入っている人は新規営業とみなす() {
    let mut run = Run::new();
    let both = vec!["BPO_リクロジ".to_string(), "新規営業".to_string()];
    run.owners.get_mut("301").unwrap().teams = both;
    // 自分で取ったアポでも、渡す行でなく受け取る行が本人に出る
    for taken_by in ["301", "101", ""] {
        let apo = bpo_apo("10", "301", taken_by);
        run.none("J06", std::slice::from_ref(&apo));
        let t = run.one("J06b", &[apo]);
        assert_eq!(t.assignee_email.as_deref(), Some("bpo1@example.com"));
    }
    // 前日の確認も、SV でなく本人に
    let mut r = bpo_apo("10", "301", "301");
    r.props.insert(
        "scheduled_business_meeting_date".into(),
        "2026-12-17".into(),
    );
    let t = run.one("J07", &[r]);
    assert_eq!(t.assignee_email.as_deref(), Some("bpo1@example.com"));
    assert!(!t.action.contains("渡って"), "{}", t.action);
}

/// D224: 毎営業日、期限切れの多い人をユニット長に 1 行で出す。月初の第 1 営業日は目標の割り振り
#[test]
fn j05c_声をかける人は期限切れの多い順で_休みの日は出さない() {
    let mut run = Run::new();
    run.cfg.roles.insert(
        super::rules::role_key(super::rules::UNIT_LEAD, "第1"),
        "lead@example.com".into(),
    );
    let units = lead_units();
    let names: HashMap<String, String> = [("fs1@example.com", "い"), ("fs2@example.com", "ろ")]
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .into();
    let late = |owner: &str, id: &str| {
        let r = staged(
            id,
            SHO,
            "52035886",
            "2026-12-01T01:00:00Z",
            &[
                ("hubspot_owner_id", owner),
                ("scheduled_business_meeting_date", "2026-12-08"),
            ],
        );
        run.one("J08", &[r])
    };
    let rows = |now: &str, others: Vec<FlowTask>| {
        let mut tasks = run.at("J05c", now, &[]).tasks;
        tasks.extend(others);
        let problems = super::unit_rows::fill_people(
            &run.rules,
            Some(&units),
            &names,
            at(now).date_naive(),
            None,
            &mut tasks,
        );
        tasks.retain(|t| t.junction == "J05c");
        (tasks, problems)
    };
    let others = || vec![late("101", "1"), late("102", "2"), late("102", "3")];
    let (t, problems) = rows(NOW, others());
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(t.len(), 1, "{t:?}");
    assert_eq!(t[0].assignee_email.as_deref(), Some("lead@example.com"));
    assert_eq!(t[0].due_on, "2026-12-16");
    assert!(
        t[0].action.contains("期限切れ: ろ 2 件・い 1 件"),
        "{}",
        t[0].action
    );
    // 次の営業日は新しい行になる。休みの日は出さず、週明けに出る
    let next = rows("2026-12-17T10:00:00+09:00", others()).0;
    assert_ne!(next[0].key, t[0].key);
    assert!(rows("2026-12-20T10:00:00+09:00", others()).0.is_empty());
    assert_eq!(rows("2026-12-21T10:00:00+09:00", others()).0.len(), 1);
    // 期限切れの人がいなければ出さない
    assert!(rows(NOW, vec![]).0.is_empty());
    // 目標の割り振りは、月の第 1 営業日 (1/4) から
    let t = run.at("J01c", "2027-01-04T10:00:00+09:00", &[]).tasks;
    assert_eq!(t[0].due_on, "2027-01-04");
    assert_eq!(t[0].assignee_email.as_deref(), Some("lead@example.com"));
}

/// D222: 申込書の返事待ち (業務管理部の行) を、商談の担当の「止まっている商談」に添える
#[test]
fn 申込書の返事待ちは止まっている商談の行に件数と名前で添える() {
    let run = Run::new();
    let waiting = staged(
        "42",
        SHO,
        "52035891",
        "2026-12-10T01:00:00Z",
        &[
            ("hubspot_owner_id", "101"),
            ("record:order_sent", "2026-12-14"),
        ],
    );
    let stuck = |owner: &str| {
        winback(
            staged(
                "43",
                SHO,
                "52035889",
                "2026-11-01T01:00:00Z",
                &[("hubspot_owner_id", owner)],
            ),
            "show",
        )
    };
    let wait = run.one("J10c", &[waiting]);
    let owner = HashMap::from([(wait.key.clone(), "fs1@example.com".to_string())]);
    let mut tasks = vec![
        wait,
        run.one("J08c", &[stuck("101")]),
        run.one("J08c", &[stuck("102")]),
    ];
    super::unit_rows::mention(&run.rules, &owner, None, &mut tasks);
    assert!(
        tasks[1].action.contains("1 件: 「架空取引42」"),
        "{}",
        tasks[1].action
    );
    assert!(!tasks[2].action.contains("架空取引42"));
}

/// D227: 差し戻された案件は、差戻のステージを出るまで残す
#[test]
fn j06d_差戻は90日を過ぎても残る() {
    let run = Run::new();
    let back = |entered: &str| staged("60", BPO, "1095457877", entered, &[]);
    let monday = "2026-12-21T10:00:00+09:00";
    for day in ["2026-12-15T01:00:00Z", "2026-07-24T01:00:00Z"] {
        let t = run.at("J06d", monday, &[back(day)]).tasks;
        assert_eq!(t.len(), 1, "{day}");
        assert_eq!(t[0].count, Some(1));
    }
}

/// D265: 失注の 90 日目以降に電話し、次の日付が無い取引を担当に出す。それより前の電話は J11・J11b に出るので数えない
#[test]
fn j04k_失注の後に電話して次の日付が無い取引は_失注の一覧と入れ替わりに出る() {
    let run = Run::new();
    // 失注に入った日は 9/10。90 日目は 12/9
    let lost = |stage: (&str, &str), props: &[(&str, &str)]| {
        let mut all = vec![("hubspot_owner_id", "102")];
        all.extend(props);
        let r = staged("60", stage.0, stage.1, "2026-09-10T01:00:00Z", &all);
        winback(r, "show")
    };
    let a = ("62583420", "155012224");
    let shown = |now: &str, r: &FlowRecord| -> Vec<&str> {
        (["J11", "J11b", "J11c", "J04k"].into_iter())
            .filter(|id| !run.at(id, now, std::slice::from_ref(r)).tasks.is_empty())
            .collect()
    };
    let now = "2026-12-16T10:00:00+09:00";
    for (props, want) in [
        (vec![], "J11"),
        (vec![("risuto_kadennbi", "2026-12-08")], "J11"),
        (vec![("risuto_kadennbi", "2026-12-09")], "J04k"),
        (vec![("bpo_20", "2026-12-16")], "J04k"),
        // 新しい方の電話で見る
        (
            vec![("bpo_20", "2026-09-20"), ("risuto_kadennbi", "2026-12-14")],
            "J04k",
        ),
    ] {
        assert_eq!(shown(now, &lost(a, &props)), [want], "{props:?}");
    }
    // 次の日付がどれか 1 つでも入っていれば出さない (過ぎた日付は、電話から 90 日で J11c に出る)
    for next in ["risuto_saikadennbi", "bpo_13", "date_of_next_action"] {
        for day in ["2027-01-20", "2026-12-15"] {
            let r = lost(a, &[("risuto_kadennbi", "2026-12-14"), (next, day)]);
            assert!(shown(now, &r).is_empty(), "{next} {day}");
        }
    }
    let called = [("risuto_kadennbi", "2026-12-14")];
    // ターゲット外・再アプローチの必要なしは外す。新　商談実施済リードも見る
    for (stage, n) in [
        (("62583420", "155012220"), 0),
        (("913508269", "1388087372"), 0),
        (("913508269", "1388087377"), 1),
    ] {
        assert_eq!(shown(now, &lost(stage, &called)).len(), n, "{stage:?}");
    }
    // 架電禁止・契約が続いている会社は J11 と同じに外す
    for v in ["blocked", "contracted", "newer", "pending"] {
        let r = winback(lost(a, &called), v);
        assert!(shown(now, &r).is_empty(), "{v}");
    }
    // 電話した日から、翌営業日の期限で担当ごとに件数で。年末の休みをまたいでも期限は営業日
    let t = run.one("J04k", &[lost(a, &called)]);
    assert_eq!(t.assignee_email.as_deref(), Some("fs2@example.com"));
    assert_eq!((t.count, t.due_on.as_str()), (Some(1), "2026-12-15"));
    assert!(!t.can_mark_done);
    let r = lost(a, &[("risuto_kadennbi", "2026-12-28")]);
    let out = run.at("J04k", "2027-01-04T10:00:00+09:00", &[r]);
    let due = run.cal.add(d("2026-12-28"), 1).to_string();
    assert_eq!(out.tasks[0].due_on, due);
    // 何年たっても、次の日付が入るまで残る
    let years = "2029-06-14T10:00:00+09:00";
    assert_eq!(shown(years, &lost(a, &called)), ["J04k"]);
    // 担当が空なら、担当の付け直し
    let t = run.one("J04k", &[lost(a, &[called[0], ("hubspot_owner_id", "")])]);
    assert_eq!(t.assignee_email.as_deref(), Some("head@example.com"));
}

/// D271: 失注の後に電話し、入れた次の日付が過ぎた取引は、最後の電話から 90 日で J11 に戻す
#[test]
fn j11c_次の日付が過ぎた取引は最後の電話から90日で失注の一覧に戻る() {
    let run = Run::new();
    // 失注に入った日は 1/10。90 日目は 4/10
    let lost = |props: &[(&str, &str)]| {
        let mut all = vec![("hubspot_owner_id", "102")];
        all.extend(props);
        let at = "2026-01-10T01:00:00Z";
        winback(staged("60", "62583420", "155012224", at, &all), "show")
    };
    let shown = |day: &str, r: &FlowRecord| -> Vec<&str> {
        let now = format!("{day}T10:00:00+09:00");
        (["J11", "J11b", "J11c", "J04k"].into_iter())
            .filter(|id| !run.at(id, &now, std::slice::from_ref(r)).tasks.is_empty())
            .collect()
    };
    let (fs, bpo, next) = ("risuto_kadennbi", "bpo_20", "risuto_saikadennbi");
    // 最後の電話 (新しい方) は 9/16。90 日後は 12/15
    let r = lost(&[
        (bpo, "2026-05-01"),
        (fs, "2026-09-16"),
        (next, "2026-10-01"),
    ]);
    assert!(shown("2026-12-14", &r).is_empty());
    assert_eq!(shown("2026-12-15", &r), ["J11c"]);
    // 何年たっても、電話するか先の日付を入れるまで残る
    assert_eq!(shown("2028-12-15", &r), ["J11c"]);
    // 次の日付が 90 日より後なら、その翌日から。期限もその日から数える
    let r = lost(&[(fs, "2026-09-16"), ("bpo_13", "2026-12-21")]);
    assert!(shown("2026-12-21", &r).is_empty());
    assert_eq!(shown("2026-12-22", &r), ["J11c"]);
    let t = &run.at("J11c", "2026-12-22T10:00:00+09:00", &[r]).tasks[0];
    let due = run.cal.add(d("2026-12-22"), 5).to_string();
    assert_eq!((t.due_on.as_str(), t.overdue_days), (due.as_str(), 0));
    assert_eq!(t.assignee_email.as_deref(), Some("fs2@example.com"));
    // 90 日目より前の電話だけなら J11b のまま。次の日付が後から過ぎても二重にしない
    let r = lost(&[(fs, "2026-04-09"), (next, "2026-12-01")]);
    assert_eq!(shown("2026-12-15", &r), ["J11b"]);
    // 次の日付が 3 つとも空なら J04k だけ
    let r = lost(&[(fs, "2026-09-16")]);
    assert_eq!(shown("2026-12-15", &r), ["J04k"]);
    // 先の予定がある・電話し直した・架電禁止の会社は出さない
    for r in [
        lost(&[
            (fs, "2026-09-16"),
            (next, "2026-10-01"),
            ("bpo_13", "2027-01-20"),
        ]),
        lost(&[(fs, "2026-12-10"), (next, "2026-10-01")]),
        winback(lost(&[(fs, "2026-09-16"), (next, "2026-10-01")]), "blocked"),
    ] {
        assert!(shown("2026-12-15", &r).is_empty(), "{r:?}");
    }

    // 検索は電話の日の 2 つの項目のどちらかが 90 日前まで
    let today = d("2026-12-15");
    let plan =
        super::read::plan(run.rule("J11c"), &pipelines(), today, &run.cal, 90, false).unwrap();
    let props: Vec<&str> = (plan.searches.iter().flat_map(|s| &s.groups))
        .map(|g| g.time_prop.as_str())
        .collect();
    assert_eq!(props, [bpo, fs]);
    let hi = chrono::DateTime::from_timestamp_millis(plan.hi_ms).unwrap();
    assert_eq!(hi.with_timezone(&jst()).date_naive(), d("2026-09-16"));
}

/// D230: アポ前のかけ直すステージで再架電日が空の取引を、担当ごとに数える。「要らない」先のステージは入れない
#[test]
fn j04e_次の日付が空の取引のステージと条件() {
    let run = Run::new();
    let r = run.rule("J04e");
    let of = |id: &str| -> Vec<String> {
        run.rule(id)
            .rule
            .stages
            .iter()
            .map(|s| s.stage_id.clone())
            .collect()
    };
    let mut want = of("J04c");
    // 止めている先 (受付・担当者ブロック・成果報酬のみ・パート募集のみ) は、月に 1 回の J04i へ (D237)
    let stopped = [
        "presentationscheduled",
        "closedwon",
        "1387263026",
        "1430705153",
    ];
    want.retain(|s| !stopped.contains(&s.as_str()));
    let review = of("J04i");
    assert!(stopped.iter().all(|s| review.iter().any(|x| x == s)));
    assert!(want.iter().all(|s| !review.contains(s)));
    let (call, stop) = (of("J04d"), of("J04h"));
    assert!(call.iter().all(|s| !stop.contains(s)));
    assert_eq!(of("J04e"), want);
    assert_eq!(r.rule.due.business_days, 1);
    assert!(!r.rule.can_mark_done && r.rule.lookback_days == Some(3650));
}

// ---------------------------------------------------------------------------
// ステージを通らない契約・定期 MTG の間隔・短い契約の継続の情報 (D238〜D241)
// ---------------------------------------------------------------------------

/// MTG の記録を読めた周回の印を付ける (`day` が空なら記録は無い)
fn with_mtg(run: &Run, id: &str, mut r: FlowRecord, day: &str) -> FlowRecord {
    let last = (day.parse::<NaiveDate>().ok())
        .map(|d| (r.id.clone(), d))
        .into_iter()
        .collect();
    super::detect::mark_mtg_held(run.rule(id), std::slice::from_mut(&mut r), &last, &run.cal);
    r
}

/// D239: 「運用MTG実施前」を通らず「求人出稿完了」に直に置かれた新しい契約にも、引き継ぎ〜初回 MTG の行を出す
#[test]
fn ステージを通らずに置かれた新しい契約にも引き継ぎから初回mtgの行を出す() {
    let run = Run::new();
    let direct = |planned: &str| {
        let mut r = first_mtg_deal("2026-12-11", planned);
        r.stage = "52016155".into();
        r
    };
    // (決まり, 出る日, 初回 MTG の予定日の記録)
    let rows = [
        ("J18", "2026-12-11", ""),
        ("J17b", "2026-12-11", ""),
        ("J19e", "2026-12-11", ""),
        ("J19", "2026-12-15", ""),
        ("J19f", "2026-12-16", ""),
        ("J19d", "2026-12-14", "2026-12-16"),
        ("J19b", "2026-12-16", "2026-12-16"),
    ];
    for (id, day, planned) in rows {
        let now = format!("{day}T10:00:00+09:00");
        let shown = |r: FlowRecord| run.at(id, &now, &[r]).tasks.len();
        assert_eq!(shown(with_mtg(&run, id, direct(planned), "")), 1, "{id}");
        // 契約の始まりより前の MTG (商談など) では消えない。後の MTG があれば消える
        let before = with_mtg(&run, id, direct(planned), "2026-12-10");
        assert_eq!(shown(before), 1, "{id}");
        let after = with_mtg(&run, id, direct(planned), "2026-12-11");
        assert_eq!(shown(after), 0, "{id}");
        // ステージを通った契約は、MTG の記録が無くても済んだとみなす
        for passed in ["hs_v2_date_entered_52016153", "hs_v2_date_entered_52016154"] {
            let mut r = with_mtg(&run, id, direct(planned), "");
            r.props.insert(passed.into(), "2026-12-09T01:00:00Z".into());
            assert_eq!(shown(r), 0, "{id} {passed}");
        }
        // MTG の記録を読めない間は、済んだ契約まで並べない
        assert_eq!(shown(direct(planned)), 0, "{id}");
    }
}

/// D238: 定期 MTG は、契約の開始か前の MTG の遅い方から 31 日
#[test]
fn 定期mtgは契約の開始か前のmtgの遅い方から31日() {
    let run = Run::new();
    let due = |start: &str, moved: &str, held: &str| {
        let props = [("contract_start_date", start), ("consultant", "201")];
        let r = staged("92", NOU, "121846961", moved, &props);
        let r = with_mtg(&run, "J22", r, held);
        (run.at("J22", "2027-03-31T10:00:00+09:00", &[r]).tasks)
            .first()
            .map(|t| t.started_at[..10].to_string())
    };
    let day = |d: &str| Some(d.to_string());
    // 前の MTG から。ステージに入った日が数日遅くても、MTG の日から数える
    let got = due("2026-12-01", "2027-01-15T01:00:00Z", "2027-01-12");
    assert_eq!(got, day("2027-02-12"));
    // 開始より先にステージへ置いた契約は、開始日から
    let got = due("2027-02-01", "2027-01-10T01:00:00Z", "");
    assert_eq!(got, day("2027-03-04"));
    // 開始より前の MTG は数えない
    let got = due("2027-02-01", "2027-01-10T01:00:00Z", "2027-01-20");
    assert_eq!(got, day("2027-03-04"));
    // 記録の無い契約は、ステージに入った日を前の MTG とみなす
    let got = due("2026-12-01", "2027-01-15T01:00:00Z", "");
    assert_eq!(got, day("2027-02-15"));
    // 記録から 14 日より後にステージが進んでいれば、記録の残らない MTG があったとみなす
    let got = due("2026-12-01", "2027-02-10T01:00:00Z", "2027-01-12");
    assert_eq!(got, day("2027-03-13"));
    // 前の MTG から 31 日たっていなければ、次の行は出ない (行が出る 2/15 より前の MTG)
    let got = due("2026-12-01", "2027-03-15T01:00:00Z", "2027-03-02");
    assert_eq!(got, None);
    // 行が出た後の MTG なら、元の始まりのまま「結果を入れる」行を残す (D246)
    let got = due("2026-12-01", "2027-01-15T01:00:00Z", "2027-03-02");
    assert_eq!(got, day("2027-02-15"));
}

/// D240: 120 日以下の契約の、初回の次の定期 MTG (開始から 45 日まで) にだけ、継続の情報を聞くことを書く
#[test]
fn 短い契約の初回の次の定期mtgに継続の情報を聞くことを添える() {
    let run = Run::new();
    let asks = |end: &str, prepare: &str| {
        let props = [
            ("contract_start_date", "2026-11-10"),
            ("contract_expiration_date", end),
            ("consultant", "201"),
            ("mtg_prepare_on", prepare),
            ("mtg_ready_by", prepare),
        ];
        let r = rec("92", NOU, "52016155", &props);
        let out = run.at("J22d", &format!("{prepare}T10:00:00+09:00"), &[r]);
        assert!(out.tasks[0].action.starts_with("報告書を直し"));
        out.tasks[0].action.contains("継続の情報")
    };
    assert!(asks("2027-02-09", "2026-12-14"));
    assert!(!asks("2027-02-09", "2027-01-14"), "2 回目の定期 MTG");
    assert!(!asks("2027-05-09", "2026-12-14"), "長い契約は満了 90 日前");
    assert!(!asks("", "2026-12-14"));
    // 予定日の分からない取引 (J22) は準備の行が出ないので、契約の長さによらず準備の文を書く (D266)
    let regular = |end: &str, held: &str| {
        let props = [
            ("contract_start_date", "2026-11-10"),
            ("contract_expiration_date", end),
            ("consultant", "201"),
        ];
        let r = staged("92", NOU, "52016155", "2026-11-13T01:00:00Z", &props);
        let r = with_mtg(&run, "J22", r, held);
        let out = run.at("J22", "2027-01-20T10:00:00+09:00", &[r]);
        out.tasks[0].action.clone()
    };
    for (end, held) in [
        ("2027-02-09", "2026-11-12"),
        ("2027-02-09", "2026-12-10"),
        ("2027-11-09", "2026-12-10"),
    ] {
        let action = regular(end, held);
        for want in ["報告書を直し", "成果", "採用の結果", "継続の情報"] {
            assert!(action.contains(want), "{end} {held}: {action}");
        }
    }
}

/// D239: 範囲より前の件数は判定を通さないので、直に置かれたステージの分を数えない
#[test]
fn 範囲より前の件数には直に置かれたステージの分を入れない() {
    let run = Run::new();
    let today = NaiveDate::from_ymd_opt(2027, 1, 4).unwrap();
    let body = |old: bool| {
        let (rule, defs) = (run.rule("J19"), super::worker_tests::real_like());
        let p = super::read::plan(rule, &defs, today, &run.cal, 90, old);
        serde_json::to_string(&p.unwrap().searches[0].base).unwrap()
    };
    assert!(body(false).contains("52016155"));
    assert!(!body(true).contains("52016155") && body(true).contains("52016153"));
}

/// D251: 契約種別が「新規」なら、前の契約が 30 日以内に満了していても新しい契約とする (同じ会社の別の拠点)
#[test]
fn 契約種別が新規なら30日以内に続いていても新しい契約とする() {
    let run = Run::new();
    // (決まり, 続きの契約に出すか)
    let ids = ["J17b", "J18", "J19", "J19b", "J19d", "J19e", "J19f", "J19c"];
    for id in ids {
        let (day, planned) = match id {
            "J19" => ("2026-12-15", ""),
            "J19f" => ("2026-12-16", ""),
            "J19d" => ("2026-12-14", "2026-12-16"),
            "J19b" => ("2026-12-16", "2026-12-16"),
            _ => ("2026-12-11", ""),
        };
        let now = format!("{day}T10:00:00+09:00");
        for (kind, renewal) in [
            ("継続契約", true),
            ("再契約", true),
            ("", true),
            ("新規契約", false),
            ("CS - 新規契約深耕", false),
            ("CS - 新規契約紹介", false),
        ] {
            let mut r = first_mtg_deal("2026-12-11", planned);
            r.props.insert("contract_type".into(), kind.into());
            r.company_deals = Some(std::sync::Arc::new(vec![super::detect::CompanyDeal {
                pipeline: NOU.into(),
                stage: "66848546".into(),
                contract_end: NaiveDate::from_ymd_opt(2026, 12, 3),
                ..Default::default()
            }]));
            let shown = !run.at(id, &now, &[r]).tasks.is_empty();
            assert_eq!(shown, renewal == (id == "J19c"), "{id} {kind}");
        }
    }
}

/// D254: 契約種別が「継続契約」なら、前の契約が見つからない・読めないときも続きの契約とする
#[test]
fn 契約種別が継続契約なら前の契約が無くても続きの契約とする() {
    let run = Run::new();
    for deals in [None, Some(std::sync::Arc::new(vec![]))] {
        let shown = |id: &str, kind: &str| {
            let mut r = first_mtg_deal("2026-12-11", "");
            r.props.insert("contract_type".into(), kind.into());
            r.company_deals = deals.clone();
            !run.at(id, "2026-12-11T10:00:00+09:00", &[r])
                .tasks
                .is_empty()
        };
        for id in ["J17b", "J18", "J19e"] {
            assert!(!shown(id, "継続契約"), "{id}");
            assert!(shown(id, "再契約") && shown(id, ""), "{id}");
        }
        assert!(shown("J19c", "継続契約") && !shown("J19c", "再契約"));
    }
}

/// D252: まとめ・掲載の知らせ・宿題の行は、日数で消さない。14 日を過ぎたら名前だけを分け (画面が 1 行にたたむ)、期限は残す。
/// 「済み」は 1 件ずつ押せ、番号は変わらない
#[test]
fn mtgと掲載の後の行は90日を過ぎても残る() {
    let run = Run::new();
    for (id, prop) in [
        ("J20d", "mtg_done_on"),
        ("J20e", "new_live_on"),
        ("J20f", "homework_remind_on"),
    ] {
        let props = [(prop, "2026-12-14"), ("consultant", "201")];
        let r = rec("90", NOU, "52016155", &props);
        let at = |day: &str| {
            let out = run.at(
                id,
                &format!("{day}T10:00:00+09:00"),
                std::slice::from_ref(&r),
            );
            assert_eq!((out.tasks.len(), out.out_of_range), (1, 0), "{id} {day}");
            out.tasks[0].clone()
        };
        let fresh = at("2026-12-28");
        assert!(!fresh.due_on.is_empty() && !fresh.junction_label.contains("前から"));
        // 2027-06-14 は 90 日の既定の範囲も過ぎている
        for day in ["2026-12-29", "2027-06-14", "2028-06-14"] {
            let old = at(day);
            let label = format!("{}（前から残っている分）", fresh.junction_label);
            assert_eq!(old.junction_label, label, "{id}");
            assert_eq!(old.due_on, fresh.due_on, "{id}");
            assert!(old.overdue_days > 0, "{id}");
            assert!(old.can_mark_done && old.key == fresh.key, "{id}");
        }
    }
}

/// D252: 古いまとめの行が残る取引に、新しい掲載・宿題が来たら、その行にまとめ、期限切れのまま残す
#[test]
fn 古いまとめの行に新しい掲載と宿題が入っても期限が残る() {
    let run = Run::new();
    let now = "2027-01-26T10:00:00+09:00";
    let row = |id: &str, prop: &str, day: &str| {
        let r = rec("90", NOU, "52016155", &[(prop, day), ("consultant", "201")]);
        run.at(id, now, &[r]).tasks.remove(0)
    };
    let old = row("J20d", "mtg_done_on", "2027-01-08");
    assert!(old.junction_label.contains("前から残っている分"));
    for new in [
        row("J20e", "new_live_on", "2027-01-26"),
        row("J20f", "homework_remind_on", "2027-01-26"),
    ] {
        assert!(!new.due_on.is_empty() && !new.junction_label.contains("前から"));
        let mut tasks = vec![old.clone(), new];
        super::worker::apply_fold_into(&run.rules, None, &mut tasks);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].due_on, "2027-01-08");
        assert!(tasks[0].overdue_days > 0 && tasks[0].title != old.title);
    }
}

/// 準備の行は予定日の当日に初回 MTG の行へ譲り、遅れの行は担当が同じなら初回 MTG の行にまとめる
#[test]
fn 初回mtgの行があれば準備は譲り_同じ担当の遅れの行はまとめる() {
    let run = Run::new();
    let deal = [first_mtg_deal("2026-12-11", "2026-12-16")];
    let mut tasks = vec![run.one("J19d", &deal), run.one("J19b", &deal)];
    super::worker::apply_yield_to(&run.rules, None, &mut tasks);
    assert_eq!((tasks.len(), tasks[0].junction.as_str()), (1, "J19b"));
    for (planned, main) in [("2026-12-16", "J19b"), ("", "J19")] {
        let deal = [first_mtg_deal("2026-12-11", planned)];
        let (first, mut late) = (run.one(main, &deal), run.one("J19f", &deal));
        late.assignee_email = first.assignee_email.clone();
        let mut tasks = vec![first, late];
        super::worker::apply_fold_into(&run.rules, None, &mut tasks);
        assert_eq!((tasks.len(), tasks[0].junction.as_str()), (1, main));
        assert!(tasks[0].title.contains("3 営業日目を過ぎています"));
    }
}

/// D245〜D249: 1 人がさばける量にする分け方・まとめ方
#[path = "stale_tests.rs"]
mod stale_tests;
#[path = "volume_tests.rs"]
mod volume_tests;
