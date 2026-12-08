//! 録画を HubSpot の取引に突き合わせる (GAS の `Link.gs` の `linkOneGas_`)。
//! 根拠は「案内メールの Zoom 会議ID」だけ。使い回された会議IDは 宛名 → 同日 → 担当者 → 予定時刻 の順に絞る。

use std::collections::HashMap;

use unicode_normalization::UnicodeNormalization;

/// 会議IDにぶら下がる取引 1 件 (状態シート mapping の 1 行)
#[derive(Debug, Clone, Default)]
pub struct Cand {
    pub deal_id: String,
    pub dealname: String,
    pub meeting_date: String,
    pub pipeline: String,
    pub mail_persons: Vec<String>,
    pub owner_id: String,
    pub dealstage: String,
    pub jikan: String,
}

#[derive(Debug, Clone, Default)]
pub struct LinkResult {
    pub deal_id: String,
    pub dealname: String,
    pub pipeline_id: String,
    pub dealstage: String,
    pub zoom_id_check: String,
    /// 高 / 中 / 低
    pub confidence: String,
    pub reason: String,
    pub candidates: String,
}

/// 結び付けに使う録画の情報
pub struct LinkInput<'a> {
    pub meeting_id: &'a str,
    pub start_jst: &'a str,
    /// 社外参加者 (メールが空) の表示名
    pub guest_names: Vec<String>,
    /// 録画のホストに対応する HubSpot の担当者 ID (roster の owner_id。無ければ空)
    pub host_owner_id: &'a str,
}

const TIME_THRESHOLD_MIN: i64 = 30;

fn nfkc_lower(s: &str) -> String {
    s.nfkc().collect::<String>().to_lowercase()
}

fn from_cand(c: &Cand, check: &str, conf: &str, reason: String) -> LinkResult {
    LinkResult {
        deal_id: c.deal_id.clone(),
        dealname: c.dealname.clone(),
        pipeline_id: c.pipeline.clone(),
        dealstage: c.dealstage.clone(),
        zoom_id_check: check.into(),
        confidence: conf.into(),
        reason,
        candidates: String::new(),
    }
}

/// 案内メールの宛名で会議IDの候補を絞る (`linkNarrowByPerson_`)
fn narrow_by_person<'a>(guests: &[String], cands: &[&'a Cand]) -> Vec<&'a Cand> {
    let g: Vec<String> = guests
        .iter()
        .map(|n| nfkc_lower(n))
        .filter(|n| !n.is_empty())
        .collect();
    if g.is_empty() {
        return Vec::new();
    }
    cands
        .iter()
        .copied()
        .filter(|c| {
            c.mail_persons.iter().any(|p| {
                let pn = nfkc_lower(p);
                pn.encode_utf16().count() >= 2 && g.iter().any(|x| x.contains(&pn))
            })
        })
        .collect()
}

/// 取引の商談日と録画日の差 (日)。どちらか欠けていたら 999 (`linkDayDiff_`)
pub fn day_diff(deal_date: &str, rec_day: &str) -> i64 {
    let norm = |s: &str| s.chars().take(10).collect::<String>().replace('/', "-");
    let parse = |s: &str| {
        chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .ok()
            .filter(|_| s.len() == 10)
    };
    match (parse(&norm(deal_date)), parse(&norm(rec_day))) {
        (Some(a), Some(b)) => (a - b).num_days().abs(),
        _ => 999,
    }
}

/// 自由記述の時刻 (「11：00」「13時」「9:30」) を 0 時からの分に (`linkParseJikan_`)
pub fn parse_jikan(s: &str) -> Option<i64> {
    let t: String = s
        .replace('：', ":")
        .replace('時', ":00")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    // JS の /^(\d{1,2}):?(\d{0,2})/: 先頭の数字を2桁まで時、続く数字を2桁まで分
    let h_str: String = t.chars().take_while(char::is_ascii_digit).take(2).collect();
    if h_str.is_empty() {
        return None;
    }
    let rest: String = t.chars().skip(h_str.chars().count()).collect();
    let rest = rest.strip_prefix(':').unwrap_or(&rest);
    let m_str: String = rest
        .chars()
        .take_while(char::is_ascii_digit)
        .take(2)
        .collect();
    let h: i64 = h_str.parse().ok()?;
    let mm: i64 = if m_str.is_empty() {
        0
    } else {
        m_str.parse().ok()?
    };
    if h > 23 || mm > 59 {
        return None;
    }
    Some(h * 60 + mm)
}

/// 予定時刻と録画の開始時刻 ("…THH:MM") の差 (分)
pub fn time_diff_min(jikan: &str, start_jst: &str) -> Option<i64> {
    let a = parse_jikan(jikan)?;
    let pos = start_jst.find(['T', ' '])?;
    let hm = &start_jst[pos + 1..];
    let mut it = hm.splitn(2, ':');
    let h: String = it
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let m: String = it
        .next()?
        .chars()
        .take_while(char::is_ascii_digit)
        .take(2)
        .collect();
    if h.is_empty() || h.len() > 2 || m.len() != 2 {
        return None;
    }
    let b = h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?;
    Some((a - b).abs())
}

pub fn link_one(input: &LinkInput, zmap: &HashMap<String, Vec<Cand>>) -> LinkResult {
    let zcands: Vec<&Cand> = zmap
        .get(input.meeting_id)
        .map(|v| v.iter().collect())
        .unwrap_or_default();
    if zcands.is_empty() {
        return LinkResult {
            confidence: "低".into(),
            reason: format!(
                "この録画の会議ID({})が案内メールの表に無い",
                if input.meeting_id.is_empty() {
                    "?"
                } else {
                    input.meeting_id
                }
            ),
            ..Default::default()
        };
    }
    if zcands.len() == 1 {
        return from_cand(
            zcands[0],
            "ID単独",
            "高",
            "案内メールのZoom IDがこの取引にしか無い".into(),
        );
    }
    let n = zcands.len();
    let narrowed = narrow_by_person(&input.guest_names, &zcands);
    if narrowed.len() == 1 {
        return from_cand(
            narrowed[0],
            "宛名で特定",
            "高",
            format!("会議IDの候補 {n}件を、Zoomの参加者名と案内メールの宛名で1件に絞った"),
        );
    }
    let day: String = input.start_jst.chars().take(10).collect();
    let mut pool: Vec<&Cand> = if narrowed.is_empty() {
        zcands.clone()
    } else {
        narrowed
    };
    let same_day: Vec<&Cand> = pool
        .iter()
        .copied()
        .filter(|c| day_diff(&c.meeting_date, &day) == 0)
        .collect();
    if same_day.len() == 1 {
        return from_cand(
            same_day[0],
            "同日で特定",
            "高",
            format!("会議IDの候補 {n}件を、商談日が録画日と同じ1件に絞った"),
        );
    }
    if !input.host_owner_id.is_empty() {
        let base = if same_day.is_empty() {
            &pool
        } else {
            &same_day
        };
        let by_owner: Vec<&Cand> = base
            .iter()
            .copied()
            .filter(|c| c.owner_id == input.host_owner_id)
            .collect();
        if by_owner.len() == 1 {
            return from_cand(
                by_owner[0],
                "担当者で特定",
                "高",
                format!("会議IDの候補 {n}件を、録画のホストと取引の担当者が同じ1件に絞った"),
            );
        }
        if by_owner.len() > 1 {
            pool = by_owner;
        }
    }
    if pool.len() > 1 {
        let timed: Vec<(&Cand, i64)> = pool
            .iter()
            .filter_map(|c| time_diff_min(&c.jikan, input.start_jst).map(|d| (*c, d)))
            .filter(|(_, d)| *d <= TIME_THRESHOLD_MIN)
            .collect();
        if timed.len() == 1 {
            let (c, d) = timed[0];
            return from_cand(
                c,
                "時刻で特定",
                "高",
                format!(
                    "会議IDに取引が {n}件ぶら下がっており、宛名・商談日・担当者でも絞れなかったが、商談予定時刻({})が録画の開始時刻に最も近い1件に絞った(差 {d}分)",
                    c.jikan
                ),
            );
        }
    }
    let mut r = from_cand(
        pool[0],
        "絞れない",
        "中",
        format!("会議IDに取引が {n}件ぶら下がっており、宛名でも商談日でも1件に絞れない"),
    );
    r.candidates = pool
        .iter()
        .take(5)
        .map(|c| {
            format!(
                "{}:{}",
                c.deal_id,
                c.dealname.chars().take(20).collect::<String>()
            )
        })
        .collect::<Vec<_>>()
        .join(" / ");
    r
}
