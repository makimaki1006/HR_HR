//! アイデム（jobギア求人管理）の「媒体別求人CSV」を読み、掲載中の求人に「記載の誤り」の点検を当てる（純粋な関数。通信はしない）。
//!
//! 取得と書き出しは `handlers::job_copy_live::jobgear_patrol`。ここは CSV → 求人、求人 → 指摘だけ。
//! 読み方は recruit-media-pipeline の `scripts/listing_monitor/jobgear_parse.py`（a01、2026-11-20）を移したもの。
//! 点検はブルルと同じ決まり（[`crate::listing_bruru::check`]）を使う。共通の項目の名前がそろっているため。
//!
//! CSV の形（2026-11-20 に書き出した実物で確認）:
//! - 文字コード cp932。1 行目 = 画面の列名（同じ名前が複数ある）、2 行目 = 内部の項目名（一意）、3 行目から求人
//! - 列は 2 行目の内部名で引く。仕事 ID（`#仕事ID`）は重複しない
//! - 状態: ステータス 1=制作中 / 2=制作完了 / 5=掲載中、掲載フラグ 1=掲載 / 0=非掲載。
//!   「ステータス 5 かつ 掲載フラグ 1」はトップ画面の「掲載中」の件数と一致した（425 件）

use crate::listing_bruru::{self as bruru, Field, MyPageRow, SalaryNumbers, PUBLISHED};
use crate::listing_salary_check::Finding;
use std::collections::{BTreeMap, HashMap, HashSet};

const EXPECTED_FIRST: (&str, &str) = ("#仕事情報ID", "#仕事ID");
/// 掲載中の状態の名前。
pub const LIVE: &str = "掲載中";

/// 共通の項目 ← 内部の項目名。
const FIELD_MAP: [(&str, &str); 10] = [
    ("職種", "VAL02"),
    ("給与", "VAL04"),
    ("勤務地", "VAL10"),
    ("交通", "VAL13"),
    ("勤務時間", "VAL25"),
    ("休日", "VAL33"),
    ("仕事内容", "VAL03"),
    ("応募資格", "VAL05"),
    ("待遇・福利厚生", "VAL06"),
    ("選考", "VAL20"),
];
const EMPLOYMENT_CODE: &str = "雇用形態コード";
/// 共通の項目に無いが、点検で見る文（専用PC の点検と同じ）。
const EXTRA_TEXT: [(&str, &str); 2] = [("サブコピー", "VAL34"), ("備考", "VAL53")];

/// 1 求人。
#[derive(Clone, Debug)]
pub struct Listing {
    pub job_id: String,
    pub company: String,
    pub title: String,
    pub state: String,
    pub period_start: String,
    pub period_end: String,
    /// 社内の担当（お仕事管理ID の列。名字が入っている）。
    pub owner: String,
    pub media_code: String,
    pub fields: BTreeMap<&'static str, Field>,
    pub extra: Vec<(&'static str, String)>,
    pub salary: SalaryNumbers,
}

fn salary_kind(code: &str) -> Option<&'static str> {
    match code {
        "1" => Some("時給"),
        "2" => Some("日給"),
        "3" => Some("月給"),
        "4" => Some("年収"),
        _ => None,
    }
}

fn num(s: &str) -> Option<f64> {
    let t = s.replace(',', "");
    let t = t.trim();
    (!t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
        .then(|| t.parse::<f64>().ok())
        .flatten()
}

fn state_of(status: &str, flag: &str) -> String {
    let st = match status {
        "1" => "制作中",
        "2" => "制作完了",
        "5" => LIVE,
        "" => return "不明（ステータス=空）".into(),
        s => return format!("不明（ステータス={s}）"),
    };
    match flag {
        "0" => "非掲載".into(),
        "1" if status == "5" => LIVE.into(),
        "1" => format!("{st}（掲載フラグあり）"),
        "" => "不明（掲載フラグ=空）".into(),
        f => format!("不明（掲載フラグ={f}）"),
    }
}

/// cp932 の CSV を読む。形が想定と違えば Err（書き出す画面が変わった見込み）。
pub fn parse_csv(raw: &[u8]) -> Result<Vec<Listing>, String> {
    // encoding_rs の SHIFT_JIS は Windows の cp932（①・髙など）も読める
    let (text, _, _) = encoding_rs::SHIFT_JIS.decode(raw);
    let mut rdr = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());
    let mut rows: Vec<Vec<String>> = Vec::new();
    for r in rdr.records() {
        let r = r.map_err(|e| format!("CSV を読めない（{e}）"))?;
        rows.push(r.iter().map(str::to_string).collect());
    }
    parse_rows(rows)
}

/// CSV を行に分けたもの（1 行目 = 画面の列名、2 行目 = 内部の項目名、3 行目から求人）を読む。
/// 専用PC が巡回のシートに写した CSV もこれで読む。シートは行末の空のセルを返さないので、短い行は空で埋める。
pub fn parse_rows(rows: Vec<Vec<String>>) -> Result<Vec<Listing>, String> {
    let rows: Vec<Vec<String>> = rows
        .into_iter()
        .map(|r| {
            r.into_iter()
                .map(|c| c.replace("\r\n", "\n").replace('\r', "\n"))
                .collect()
        })
        .collect();
    if rows.len() < 2
        || rows[0].first().map(String::as_str) != Some(EXPECTED_FIRST.0)
        || rows[1].first().map(String::as_str) != Some(EXPECTED_FIRST.1)
    {
        return Err("CSV の形が想定と違う（書き出す画面が変わった見込み）".into());
    }
    let names = rows[1].clone();
    if names.iter().collect::<HashSet<_>>().len() != names.len() {
        return Err("CSV の 2 行目の内部名に重複がある".into());
    }
    let idx: HashMap<&str, usize> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    let need = FIELD_MAP.iter().map(|(_, c)| *c).chain([
        EMPLOYMENT_CODE,
        "ステータス",
        "掲載フラグ",
        "#仕事ID",
        "掲載社名",
        "求人タイトル",
        "掲載開始日",
        "掲載終了日",
    ]);
    let missing: Vec<&str> = need.filter(|n| !idx.contains_key(n)).collect();
    if !missing.is_empty() {
        return Err(format!("CSV に想定の列が無い {missing:?}"));
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for r in &rows[2..] {
        if r.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let mut r = r.clone();
        if r.len() < names.len() {
            r.resize(names.len(), String::new());
        }
        if r.len() != names.len() {
            return Err(format!(
                "CSV に列数が合わない行がある（{} / {}）",
                r.len(),
                names.len()
            ));
        }
        let v = |n: &str| idx.get(n).map_or("", |i| r[*i].as_str());
        let mut fields = BTreeMap::new();
        for (k, c) in FIELD_MAP {
            let s = v(c);
            fields.insert(
                k,
                if s.trim().is_empty() {
                    Field::Empty
                } else {
                    Field::Ok(s.to_string())
                },
            );
        }
        let emp = v(EMPLOYMENT_CODE).trim();
        fields.insert(
            "雇用形態",
            if emp.is_empty() {
                Field::Empty
            } else {
                Field::Ok(emp.to_string())
            },
        );
        let job_id = v("#仕事ID").trim().to_string();
        if !seen.insert(job_id.clone()) {
            return Err("CSV の仕事 ID が重複している".into());
        }
        let date = |n: &str| v(n).trim().replace('/', "-");
        out.push(Listing {
            job_id,
            company: v("掲載社名").trim().to_string(),
            title: v("求人タイトル").trim().to_string(),
            state: state_of(v("ステータス").trim(), v("掲載フラグ").trim()),
            period_start: date("掲載開始日"),
            period_end: date("掲載終了日"),
            owner: v("お仕事管理ID").trim().to_string(),
            media_code: v("媒体コード").trim().to_string(),
            fields,
            extra: EXTRA_TEXT
                .iter()
                .map(|(lab, c)| (*lab, v(c).to_string()))
                .collect(),
            salary: SalaryNumbers {
                kind: salary_kind(v("給与種別").trim()),
                lo: num(v("給与下限")),
                hi: num(v("給与上限")),
            },
        });
    }
    Ok(out)
}

/// 掲載中の 1 求人の指摘（ブルルと同じ決まり）。ほかの状態は空。
pub fn check(l: &Listing) -> Vec<Finding> {
    if l.state != LIVE {
        return Vec::new();
    }
    let rec = bruru::Record {
        row: MyPageRow {
            id: l.job_id.clone(),
            tab: PUBLISHED.to_string(),
            title: Some(l.title.clone()),
            period_start: None,
            period_end: None,
            applications: None,
        },
        company: l.company.clone(),
        detail_status: "fetched".into(),
        fields: l.fields.clone(),
    };
    bruru::check_with(&rec, &l.extra, Some(&l.salary))
}
