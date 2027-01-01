//! 周回の中身を Render のログに出す (画面を開かずに、本番で正しく動いているかを見るため)。
//!
//! どの行も日本語の決まった文で始め、値も文の中に入れる (`項目=値` の形はログの色の記号で探せないため)。
//! 会社名・人名・メール・取引の番号は出さない。決まりの番号・件数・役割の名前だけを出す。
//! 注意 (problems) は、名前が入りうる文を種類と数だけにする ([`is_plain`])。

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use chrono::NaiveDate;

use super::rules::FlowConfig;
use super::worker::{is_carried, StoredSettings};
use super::FlowTask;

/// 周回が作る、ログに出す材料 (取引の中身は持たない)
#[derive(Debug, Clone, Default)]
pub struct CycleDiag {
    /// 決まりの表の有効な決まり (番号, 見出し)。表の順
    pub rules: Vec<(String, String)>,
    /// 記録を Search で読む決まりのうち、まだ一度も読めていないもの
    pub unread: Vec<String>,
    /// 架電禁止の確かめの残り (決まり, 件数)
    pub winback_pending: Vec<(String, usize)>,
}

/// 決まり 1 つ分の数
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    pub id: String,
    /// 今の行の数 (前から残っている行を除く)
    pub rows: usize,
    /// 今の行の件数 (集計の行は件数、1 件ずつの行は 1)
    pub count: u64,
    /// 前から残っている行の数
    pub carried_rows: usize,
    /// 前から残っている件数
    pub carried: u64,
    /// 期限を過ぎた行の数
    pub overdue: usize,
}

/// 保存した決まりの表の様子
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredView {
    pub present: bool,
    pub unreadable: bool,
    /// 保存した表を使っている (古い表・読めない表は使わず既定で動く)
    pub used: bool,
    /// 既定にあって保存した表に無い決まり
    pub missing: Vec<String>,
    /// 既定と中身が違う決まり
    pub differs: Vec<String>,
    /// 確かめ済みの役割の名前 (人は出さない)
    pub roles: Vec<String>,
    pub roles_unreadable: bool,
}

impl StoredView {
    pub fn of(s: &StoredSettings) -> Self {
        let defaults = FlowConfig::default_rules();
        let (missing, differs) = match &s.config {
            Some(c) => {
                let missing = c.missing_from_default().into_iter().map(|r| r.id).collect();
                let differs = (c.rules.iter())
                    .filter(|r| {
                        defaults.rules.iter().any(|d| {
                            d.id == r.id
                                && serde_json::to_value(d).ok() != serde_json::to_value(r).ok()
                        })
                    })
                    .map(|r| r.id.clone())
                    .collect();
                (missing, differs)
            }
            None => (Vec::new(), Vec::new()),
        };
        Self {
            present: s.config.is_some(),
            unreadable: s.unreadable,
            used: s.config.as_ref().is_some_and(|c| !c.is_outdated()),
            missing,
            differs,
            roles: role_names(s.confirmed_roles.iter().flatten().map(|(k, _)| k.as_str())),
            roles_unreadable: s.roles_unreadable,
        }
    }
}

/// 確かめ済みの役割の名前。ユニット長はユニットの名前 (自由な文) を出さず、「ユニット長 3 人分」のように数にする
fn role_names<'a>(keys: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut by: BTreeMap<&str, usize> = BTreeMap::new();
    for k in keys {
        *by.entry(super::rules::split_role_key(k).0).or_default() += 1;
    }
    (by.into_iter())
        .map(|(role, n)| {
            if role == super::rules::UNIT_LEAD {
                format!("{role} {n} 人分")
            } else {
                role.to_string()
            }
        })
        .collect()
}

/// 決まりごとの数 (「済み」で隠した行は、呼ぶ側が外して渡す)。0 行の決まりも番号は残す
pub fn tally(
    rules: &[(String, String)],
    tasks: &[&FlowTask],
    go_live: Option<NaiveDate>,
) -> Vec<Tally> {
    let mut by: BTreeMap<&str, Tally> = BTreeMap::new();
    for t in tasks {
        let e = by.entry(t.junction.as_str()).or_insert_with(|| Tally {
            id: t.junction.clone(),
            ..Default::default()
        });
        let n = u64::from(t.count.unwrap_or(1));
        if is_carried(t, go_live) {
            e.carried_rows += 1;
            e.carried += n;
        } else {
            e.rows += 1;
            e.count += n;
            e.overdue += usize::from(t.overdue_days > 0);
        }
    }
    let mut out: Vec<Tally> = (rules.iter())
        .map(|(id, _)| {
            by.remove(id.as_str()).unwrap_or_else(|| Tally {
                id: id.clone(),
                ..Default::default()
            })
        })
        .collect();
    // 表に無い決まりの行 (止めた直後など) も落とさない
    out.extend(by.into_values());
    out
}

/// 数に桁の区切りを入れる (12,345)
pub(super) fn comma(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 1 行にまとめる決まりの数
const PER_LINE: usize = 6;

/// 「流れの件数」の行 (1 行に [`PER_LINE`] 本ずつ)
pub fn tally_lines(t: &[Tally]) -> Vec<String> {
    let parts: Vec<String> = (t.iter())
        .map(|x| {
            let mut s = format!("{} {}行/{}件", x.id, x.rows, comma(x.count));
            if x.carried_rows > 0 {
                s.push_str(&format!(
                    "/前から{}行/{}件",
                    x.carried_rows,
                    comma(x.carried)
                ));
            }
            s.push_str(&format!("/超過{}", x.overdue));
            s
        })
        .collect();
    let n = parts.len().div_ceil(PER_LINE).max(1);
    parts
        .chunks(PER_LINE)
        .enumerate()
        .map(|(i, c)| format!("流れの件数 ({}/{n}): {}", i + 1, c.join(" ・ ")))
        .collect()
}

/// 名前 (会社・人)・メール・取引の番号が入りうる文の印
const NAME_MARKS: &[&str] = &[
    "@",
    "http",
    "さん",
    "様",
    "殿",
    "株式会社",
    "有限会社",
    "合同会社",
    "(株)",
    "（株）",
    "(有)",
    "（有）",
];

/// 注意の文に出てくる、名前ではない「」の言葉 (決まりの見出しのほか)
const PLAIN_QUOTES: &[&str] = &[
    "済み",
    "やること",
    "再契約の先",
    "まだ入っていない",
    "前から残っているもの",
    "未入金",
    "着金待ち",
    "入金の確かめと未入金",
    "計上済み",
    "確かめた",
    "無い",
    "0 件",
    "送った",
    "返った",
    "空",
    "申込書を送った",
    "申込書が返った日",
    "担当が空でない",
    "別の契約がある",
    "出さない",
    "債権管理",
    "今いる所",
    "まだです",
    "MF計上済み",
    "HubSpot で開く",
    "開く",
    "返ってきた",
    "返った日",
    "記録あり",
    "計上の取引が無い",
    "見つからない",
    "続け方を決める",
    "約束",
    "範囲より前から止まっている",
    "範囲より前から止まっている取引",
    "空でない",
    "確かめ中",
    "確かめられない",
    "確かめた結果",
    "着金済み",
    "申込書を送った日",
    "決まったこと",
    "止まっている",
    "架電禁止先",
    "未済",
    "期限なし",
    "新しい取引が無い",
    "掲載前の確認",
    "担当なし",
    "担当が退職・空のため",
    "担当が付いた日",
    "成約へ移す",
    "成約",
    "応募の報告",
];

/// 文のまま出してよい注意か。
/// 名前の印が無く、8 桁以上の数字 (取引の番号) が無く、「」の中が決まりの見出しか決まった言葉だけのもの
pub fn is_plain(text: &str, labels: &BTreeSet<&str>) -> bool {
    if NAME_MARKS.iter().any(|m| text.contains(m)) {
        return false;
    }
    let mut run = 0;
    for c in text.chars() {
        run = if c.is_ascii_digit() { run + 1 } else { 0 };
        if run >= 8 {
            return false;
        }
    }
    let mut rest = text;
    while let Some(i) = rest.find('「') {
        let after = &rest[i + '「'.len_utf8()..];
        let Some(j) = after.find('」') else {
            return false;
        };
        let q = &after[..j];
        if !labels.contains(q) && !PLAIN_QUOTES.contains(&q) {
            return false;
        }
        rest = &after[j + '」'.len_utf8()..];
    }
    true
}

/// 注意を決まりの番号に付け替え、名前が入りうるものは種類と数にまとめる
pub fn problem_lines(problems: &[String], rules: &[(String, String)]) -> Vec<String> {
    let mut labels: BTreeSet<&str> = rules.iter().map(|(_, l)| l.as_str()).collect();
    labels.insert(super::external::LABEL);
    let mut plain = Vec::new();
    let mut hidden: BTreeMap<String, usize> = BTreeMap::new();
    for p in problems {
        // 「見出し」: で始まる文は、見出しを決まりの番号にする
        let (who, rest) = match (rules.iter()).find(|(_, l)| p.starts_with(&format!("「{l}」: ")))
        {
            Some((id, l)) => (id.clone(), &p[format!("「{l}」: ").len()..]),
            None if p.starts_with(&format!("「{}」: ", super::external::LABEL)) => (
                "議事の約束".to_string(),
                &p[format!("「{}」: ", super::external::LABEL).len()..],
            ),
            None => ("全体".to_string(), p.as_str()),
        };
        if is_plain(rest, &labels) {
            plain.push(format!("流れの注意: {who}: {rest}"));
        } else {
            *hidden.entry(who).or_default() += 1;
        }
    }
    if !hidden.is_empty() {
        let s: Vec<String> = hidden.iter().map(|(k, n)| format!("{k} {n}件")).collect();
        plain.push(format!(
            "流れの注意（名前が入りうるので文を伏せたもの）: {}",
            s.join(" ・ ")
        ));
    }
    plain
}

fn ids_or_none(v: &[String]) -> String {
    if v.is_empty() {
        "なし".into()
    } else {
        v.join("・")
    }
}

fn pairs_or_none(v: &[(String, usize)], unit: &str) -> String {
    if v.is_empty() {
        "なし".into()
    } else {
        (v.iter())
            .map(|(k, n)| format!("{k} {}{unit}", comma(*n as u64)))
            .collect::<Vec<_>>()
            .join(" ・ ")
    }
}

/// 読めていない決まり・確かめの残り・数え残りの行
pub fn progress_lines(d: &CycleDiag, owner_left: &[(String, usize)]) -> Vec<String> {
    vec![
        format!("流れの読めていない決まり: {}", ids_or_none(&d.unread)),
        format!(
            "流れの架電禁止の確かめの残り: {}",
            pairs_or_none(&d.winback_pending, "件")
        ),
        format!(
            "流れの担当ごとの件数の数え残り: {}",
            pairs_or_none(owner_left, "人")
        ),
    ]
}

/// 保存した決まりの表の行
pub fn stored_lines(s: &StoredView) -> Vec<String> {
    let table = if s.unreadable {
        "保存した決まりの表は読めず、既定で動いています".to_string()
    } else if !s.present {
        "保存した決まりの表は無く、既定で動いています".to_string()
    } else if s.used {
        format!(
            "保存した決まりの表を使っています（足りない決まり {}、既定と中身が違う決まり {}）",
            ids_or_none(&s.missing),
            ids_or_none(&s.differs)
        )
    } else {
        format!(
            "保存した決まりの表は古いので使わず、既定で動いています（足りない決まり {}、既定と中身が違う決まり {}）",
            ids_or_none(&s.missing),
            ids_or_none(&s.differs)
        )
    };
    let roles = if s.roles_unreadable {
        "確かめ済みの役割は読めませんでした".to_string()
    } else {
        format!("確かめ済みの役割: {}", ids_or_none(&s.roles))
    };
    vec![
        format!("流れの決まりの表: {table}"),
        format!("流れの役割: {roles}"),
    ]
}

/// 担当が決まっていない行の数の行
pub fn unassigned_line(tasks: &[&FlowTask]) -> String {
    let n = tasks.iter().filter(|t| t.assignee_missing).count();
    format!("流れの担当が決まっていない行: {n} 行")
}

/// 起動から何周目までは毎回出すか
const EVERY_CYCLE_UNTIL: u32 = 3;
/// 中身が変わらなくても出す間隔
const AT_LEAST_EVERY: Duration = Duration::from_secs(60 * 60);

/// いつログに出すかを決める (起動から 3 周目まで・1 時間に 1 回・注意と進み具合が変わった周)
#[derive(Default)]
pub struct Gate {
    cycles: u32,
    last: Option<(Instant, Vec<String>)>,
}

impl Gate {
    /// `changing` は注意・進み具合・決まりの表の行 (変わったら出す)
    pub fn open(&mut self, now: Instant, changing: &[String]) -> bool {
        self.cycles += 1;
        let open = self.cycles <= EVERY_CYCLE_UNTIL
            || match &self.last {
                None => true,
                Some((at, prev)) => {
                    now.duration_since(*at) >= AT_LEAST_EVERY || prev.as_slice() != changing
                }
            };
        if open {
            self.last = Some((now, changing.to_vec()));
        }
        open
    }
}

/// 周回 1 回分のログの行 (件数 → 注意 → 進み具合 → 決まりの表 → 担当なし)
pub struct CycleLines {
    pub counts: Vec<String>,
    /// 変わったら出す部分
    pub changing: Vec<String>,
    pub unassigned: String,
}

pub fn build(
    diag: &CycleDiag,
    tasks: &[&FlowTask],
    go_live: Option<NaiveDate>,
    problems: &[String],
    owner_left: &[(String, usize)],
    stored: &StoredView,
) -> CycleLines {
    let mut changing = problem_lines(problems, &diag.rules);
    changing.extend(progress_lines(diag, owner_left));
    changing.extend(stored_lines(stored));
    CycleLines {
        counts: tally_lines(&tally(&diag.rules, tasks, go_live)),
        changing,
        unassigned: unassigned_line(tasks),
    }
}

/// 起動時に 1 回: 管理者の役割 (accounts.role = admin) なのに ADMIN_EMAILS に無い人の人数 (メールは出さない)
pub fn spawn_admin_check(state: std::sync::Arc<crate::AppState>) {
    let Some(audit) = state.audit.clone() else {
        return;
    };
    let admins = state.config.admin_emails.clone();
    tokio::spawn(async move {
        let got = tokio::task::spawn_blocking(move || {
            crate::audit::dao::admins_not_listed(&audit, &admins)
        })
        .await;
        match got {
            Ok(Ok((n, disabled))) => tracing::info!(
                "管理者の確かめ: 管理者の役割なのに ADMIN_EMAILS に無い人は {n} 人です（うち無効 {disabled} 人）"
            ),
            _ => tracing::warn!("管理者の確かめ: 管理者の役割の人を読めませんでした"),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::{AssigneeSource, FlowObjectType};

    /// 出してはいけない値 (見本の会社名・人名・メール・取引の番号)
    const SECRETS: &[&str] = &["架空商事", "山田", "yamada@example.com", "1234567890"];

    fn task(rule: &str, started: &str, due: &str) -> FlowTask {
        FlowTask {
            key: format!("{rule}:1234567890:{started}"),
            junction: rule.into(),
            junction_label: "見出し".into(),
            step_from: "前".into(),
            action: "架空商事の山田様に電話する".into(),
            assignee_email: Some("yamada@example.com".into()),
            assignee_name: Some("山田".into()),
            assignee_missing: false,
            assignee_source: AssigneeSource::DealField,
            has_draft: false,
            object_type: FlowObjectType::Deal,
            object_id: "1234567890".into(),
            title: "架空商事".into(),
            started_at: started.into(),
            due_on: due.into(),
            overdue_days: 0,
            count: None,
            carried_count: None,
            meeting_on: None,
            ends_on: None,
            can_mark_done: true,
            hubspot_url: "https://app.hubspot.com/contacts/1/record/0-3/1234567890".into(),
            app_url: None,
        }
    }

    fn rules() -> Vec<(String, String)> {
        vec![
            ("J04".into(), "担当ごとの架電".into()),
            ("J06".into(), "アポの会議".into()),
            ("J99".into(), "動いていない決まり".into()),
        ]
    }

    fn all(l: &CycleLines) -> String {
        let mut v = l.counts.clone();
        v.extend(l.changing.clone());
        v.push(l.unassigned.clone());
        v.join("\n")
    }

    #[test]
    fn 決まりごとの行数と件数と前からと超過を数え名前は出さない() {
        let go_live = NaiveDate::from_ymd_opt(2027, 1, 4);
        let mut agg = task("J04", "2027-01-05T09:00:00+09:00", "");
        agg.count = Some(3640);
        let mut old = task("J04", "2026-12-01T09:00:00+09:00", "2026-12-10");
        old.count = Some(9000);
        let mut late = task("J06", "2027-01-05T09:00:00+09:00", "2027-01-06");
        late.overdue_days = 2;
        let mut none = task("J06", "2027-01-05T09:00:00+09:00", "2027-01-09");
        none.assignee_missing = true;
        let tasks = [agg, old, late, none];
        let refs: Vec<&FlowTask> = tasks.iter().collect();
        let diag = CycleDiag {
            rules: rules(),
            ..Default::default()
        };
        let l = build(&diag, &refs, go_live, &[], &[], &StoredView::default());
        assert_eq!(
            l.counts,
            vec!["流れの件数 (1/1): J04 1行/3,640件/前から1行/9,000件/超過0 ・ J06 2行/2件/超過1 ・ J99 0行/0件/超過0"]
        );
        assert_eq!(l.unassigned, "流れの担当が決まっていない行: 1 行");
        let text = all(&l);
        for s in SECRETS {
            assert!(!text.contains(s), "{s} がログに出ています: {text}");
        }
    }

    #[test]
    fn 決まりが多ければ1行に6本ずつに分ける() {
        let rules: Vec<(String, String)> = (1..=13)
            .map(|i| (format!("J{i:02}"), format!("見出し{i}")))
            .collect();
        let lines = tally_lines(&tally(&rules, &[], None));
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("流れの件数 (1/3): J01 0行/0件/超過0 ・ J02"));
        assert!(lines[2].starts_with("流れの件数 (3/3): J13 "));
    }

    #[test]
    fn 注意は番号に付け替え名前が入りうる文は種類と数だけにする() {
        let problems = vec![
            "「担当ごとの架電」: 件数が多く、読み取りの上限で途中までしか数えていません".to_string(),
            "「アポの会議」: 「架空商事」の取引を読めませんでした".to_string(),
            "「アポの会議」: 山田さんの担当の取引を読めませんでした".to_string(),
            "「担当ごとの架電」: 取引 1234567890 を読めませんでした".to_string(),
            "HubSpot の担当者の一覧を読めないため、担当を決められない行があります".to_string(),
            "yamada@example.com を読めませんでした".to_string(),
            "「議事の約束」: 電話の約束を読めていません（前に読めた分があれば、それを出しています）"
                .to_string(),
            "「アポの会議」: 「済み」を押しても「担当ごとの架電」の行は残ります".to_string(),
        ];
        let lines = problem_lines(&problems, &rules());
        assert_eq!(
            lines,
            vec![
                "流れの注意: J04: 件数が多く、読み取りの上限で途中までしか数えていません",
                "流れの注意: 全体: HubSpot の担当者の一覧を読めないため、担当を決められない行があります",
                "流れの注意: 議事の約束: 電話の約束を読めていません（前に読めた分があれば、それを出しています）",
                "流れの注意: J06: 「済み」を押しても「担当ごとの架電」の行は残ります",
                "流れの注意（名前が入りうるので文を伏せたもの）: J04 1件 ・ J06 2件 ・ 全体 1件",
            ]
        );
        let text = lines.join("\n");
        for s in SECRETS {
            assert!(!text.contains(s), "{s} がログに出ています: {text}");
        }
    }

    #[test]
    fn 読めていない決まりと確かめの残りと数え残りを出す() {
        let diag = CycleDiag {
            rules: rules(),
            unread: vec!["J06".into(), "J99".into()],
            winback_pending: vec![("J11".into(), 1354)],
        };
        assert_eq!(
            progress_lines(&diag, &[("J04".into(), 12)]),
            vec![
                "流れの読めていない決まり: J06・J99",
                "流れの架電禁止の確かめの残り: J11 1,354件",
                "流れの担当ごとの件数の数え残り: J04 12人",
            ]
        );
        assert_eq!(
            progress_lines(&CycleDiag::default(), &[]),
            vec![
                "流れの読めていない決まり: なし",
                "流れの架電禁止の確かめの残り: なし",
                "流れの担当ごとの件数の数え残り: なし",
            ]
        );
    }

    #[test]
    fn 保存した表は足りない決まりと違う決まりと役割の名前だけを出す() {
        let mut cfg = FlowConfig::default_rules();
        let gone = cfg.rules.remove(0).id;
        let changed = cfg.rules[0].id.clone();
        cfg.rules[0].label.push_str("（直した）");
        let mut roles = BTreeMap::new();
        roles.insert("事業部長".to_string(), "yamada@example.com".to_string());
        for unit in ["山田チーム", "東ユニット", "西ユニット"] {
            roles.insert(
                format!("ユニット長:{unit}"),
                "yamada@example.com".to_string(),
            );
        }
        let s = StoredSettings {
            config: Some(cfg),
            confirmed_roles: Some(roles),
            ..Default::default()
        };
        let lines = stored_lines(&StoredView::of(&s));
        assert_eq!(
            lines,
            vec![
                format!(
                    "流れの決まりの表: 保存した決まりの表を使っています（足りない決まり {gone}、既定と中身が違う決まり {changed}）"
                ),
                "流れの役割: 確かめ済みの役割: ユニット長 3 人分・事業部長".to_string(),
            ]
        );
        let text = lines.join("\n");
        for s in ["yamada", "山田", "東ユニット", "西ユニット"] {
            assert!(!text.contains(s), "{s} がログに出ています: {text}");
        }
        let none = stored_lines(&StoredView::of(&StoredSettings::default()));
        assert_eq!(
            none,
            vec![
                "流れの決まりの表: 保存した決まりの表は無く、既定で動いています",
                "流れの役割: 確かめ済みの役割: なし",
            ]
        );
    }

    #[test]
    fn 起動から3周目までと1時間ごとと中身が変わった周だけ出す() {
        let t0 = Instant::now();
        let a = vec!["流れの注意: 全体: あ".to_string()];
        let b = vec!["流れの注意: 全体: い".to_string()];
        let mut g = Gate::default();
        assert!(g.open(t0, &a));
        assert!(g.open(t0 + Duration::from_secs(900), &a));
        assert!(g.open(t0 + Duration::from_secs(1800), &a));
        assert!(!g.open(t0 + Duration::from_secs(2700), &a));
        assert!(g.open(t0 + Duration::from_secs(3600), &b));
        assert!(!g.open(t0 + Duration::from_secs(4500), &b));
        assert!(!g.open(t0 + Duration::from_secs(7100), &b));
        assert!(g.open(t0 + Duration::from_secs(7200), &b));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn 管理者の役割なのにadmin_emailsに無い人を数える() {
        let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        for (id, email, role, disabled) in [
            ("a1", "listed@example.com", "admin", None),
            ("a2", "extra@example.com", "admin", None),
            (
                "a3",
                "gone@example.com",
                "admin",
                Some("2026-12-01T00:00:00Z"),
            ),
            ("a4", "user@example.com", "user", None),
        ] {
            conn.lock()
                .unwrap()
                .execute(
                    "INSERT INTO accounts (id, email, role, first_seen_at, last_login_at, login_count, disabled_at) \
                     VALUES (?1, ?2, ?3, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 1, ?4)",
                    rusqlite::params![id, email, role, disabled],
                )
                .unwrap();
        }
        let admins = vec![" LISTED@example.com ".to_string()];
        let got = tokio::task::spawn_blocking(move || {
            crate::audit::dao::admins_not_listed(&audit, &admins)
        })
        .await
        .unwrap();
        assert_eq!(got, Ok((2, 1)));
    }
}
