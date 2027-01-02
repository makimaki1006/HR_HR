//! 照らしの速さと、速くする前と答えが変わっていないこと。値はすべて架空。

use super::*;
use sha2::{Digest, Sha256};

struct Rng(u64);

impl Rng {
    fn n(&mut self, max: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % max
    }
}

/// (漢字の会社名, カナの会社名, 振込の名義)
fn company(i: usize) -> (String, String, String) {
    const HEAD: [(&str, &str); 12] = [
        ("緑", "ミドリ"),
        ("空", "ソラ"),
        ("海", "ウミ"),
        ("山", "ヤマ"),
        ("川", "カワ"),
        ("森", "モリ"),
        ("星", "ホシ"),
        ("月", "ツキ"),
        ("花", "ハナ"),
        ("鳥", "トリ"),
        ("風", "カゼ"),
        ("雪", "ユキ"),
    ];
    const TAIL: [(&str, &str); 7] = [
        ("物産", "ブッサン"),
        ("運送", "ウンソウ"),
        ("工業", "コウギョウ"),
        ("商事", "ショウジ"),
        ("建設", "ケンセツ"),
        ("サービス", "サービス"),
        ("フーズ", "フーズ"),
    ];
    let (a, b, t) = (HEAD[i % 12], HEAD[i / 12 % 12], TAIL[i % 7]);
    let kana = format!("{}{}{}", a.1, b.1, t.1);
    (
        format!("株式会社架空{}{}{}", a.0, b.0, t.0),
        format!("株式会社{kana}"),
        format!("カ){kana}"),
    )
}

/// 架空の入金と請求。会社の 3 つに 1 つはカナの名前、金額は決まった料金か散らばった額
fn sample(seed: u64, bills: usize, deposits: usize) -> (Vec<Deposit>, Vec<Receivable>) {
    let mut g = Rng(seed * 7919 + 1);
    let day0 = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
    let day = |n: usize| day0 + chrono::Days::new(n as u64);
    let companies = bills * 2 / 3 + 1;
    let mut of = Vec::new();
    let recs: Vec<Receivable> = (0..bills)
        .map(|i| {
            let c = g.n(companies);
            of.push(c);
            let (kanji, kana, _) = company(c);
            Receivable {
                deal_id: (1000 + i).to_string(),
                company: if c.is_multiple_of(3) { kana } else { kanji },
                amount: match seed % 2 {
                    0 => [55_000, 88_000, 110_000, 165_000, 220_000][g.n(5)] * (1 + g.n(3) as Yen),
                    _ => 11_000 + 11 * g.n(90_000) as Yen,
                },
                invoice_no: Some(format!("T-{i:05}")),
                issued_on: (seed % 3 > 0).then(|| day(g.n(45))),
                ..Default::default()
            }
        })
        .collect();
    let deps = (0..deposits)
        .map(|i| {
            let k = g.n(bills);
            let amount = match g.n(10) {
                0 => recs[k].amount - 440,
                1 => recs[k].amount + recs[g.n(bills)].amount,
                2 => recs[k].amount / 2,
                3 => 1_000 + g.n(900_000) as Yen,
                _ => recs[k].amount,
            };
            Deposit {
                id: format!("{} 行目", i + 2),
                date: day(20 + g.n(50)),
                amount,
                payer_name: company(of[k]).2,
                ..Default::default()
            }
        })
        .collect();
    (deps, recs)
}

/// 速くする前 (2027-01-02 の main) の同じ見本の答えの要約値。
/// 照らし方を意図して変えたときだけ、中身を見たうえで直す
#[test]
fn 速くする前と同じ答えになる() {
    // (請求, 入金, 探索の上限, 答えの要約値)
    let cases = [
        (30, 12, 200_000, "74b5585e7d0f04cc"),
        (30, 12, 200_000, "130f8d591ce0dc0e"),
        (45, 15, 200_000, "bc3cbe579268408b"),
        (45, 15, 200_000, "d76f4cb728564414"),
        (60, 10, 50, "379efd896438f956"),
        (60, 10, 50, "32297a9fe3053797"),
        (40, 20, 2_000, "0da4ad36cab8e0f5"),
        (40, 20, 2_000, "f25789d2558fe7c6"),
    ];
    let mut got = Vec::new();
    for (seed, (bills, deposits, search_budget, _)) in cases.iter().enumerate() {
        let (deps, recs) = sample(seed as u64, *bills, *deposits);
        let settings = MatchSettings {
            search_budget: *search_budget,
            ..Default::default()
        };
        let rep = match_deposits(&deps, &recs, &settings);
        let hash = Sha256::digest(serde_json::to_string(&rep).unwrap());
        got.push(format!("{hash:x}")[..16].to_string());
    }
    let want: Vec<&str> = cases.iter().map(|c| c.3).collect();
    assert_eq!(got, want);
}

/// 本番の作りでは 2 秒以内。最適化の無い試験の作りは十数倍遅いので、その分だけゆるめて見る
#[test]
fn 請求1500件と入金300件が2秒以内に終わる() {
    let limit = if cfg!(debug_assertions) { 30.0 } else { 2.0 };
    std::thread::scope(|s| {
        for seed in 0..2 {
            s.spawn(move || {
                let (deps, recs) = sample(seed, 1_500, 300);
                let from = Instant::now();
                let rep = match_deposits(&deps, &recs, &MatchSettings::default());
                let took = from.elapsed().as_secs_f64();
                println!("見本 {seed}: {took:.2} 秒");
                assert_eq!(rep.results.len(), 300);
                assert!(rep.count(Verdict::Review) > 0);
                assert!(took < limit, "{took} 秒かかった");
            });
        }
    });
}

#[test]
fn 時間の上限を過ぎたら計算をやめる() {
    let (_, recs) = sample(1, 200, 1);
    // 同じ会社の名義の入金を並べ、上限が無いと終わらない探索にする
    let deps: Vec<Deposit> = (0..60)
        .map(|i| Deposit {
            id: i.to_string(),
            date: NaiveDate::from_ymd_opt(2027, 1, 10).unwrap(),
            amount: 10_007 + 2 * i,
            payer_name: company(0).2,
            ..Default::default()
        })
        .collect();
    let settings = MatchSettings {
        search_budget: usize::MAX,
        fee_tolerance: 0,
        ..Default::default()
    };
    let from = Instant::now();
    let until = from + std::time::Duration::from_millis(300);
    assert_eq!(match_deposits_until(&deps, &recs, &settings, until), None);
    let took = from.elapsed().as_secs_f64();
    assert!((0.3..5.0).contains(&took), "{took} 秒");
}
