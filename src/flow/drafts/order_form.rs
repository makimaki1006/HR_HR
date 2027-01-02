//! 2-6 申込書に入る値の案 (A16)。申込書のシート (GAS) の転記と同じ決まりで、取引の値から組み立てる。
//!
//! 申込書そのものは作らない (作るのは今のシート)。転記した申込書と見比べ、抜けを先に直すための表。
//! 決まりは申込書のシートの転記に合わせる (2026-12-25 の写しで確かめた):
//! - 単価 = 売上額 ÷ 契約期間 (割り切れなければ入らない)。数量 = 契約期間。値引があれば割引の行を足す
//! - 契約満了日 = 契約開始日から契約期間だけ後の前日。見積有効期限 = クラウドサイン回収日 (契約開始日まで)
//! - 支払回数は、一括なら 1 回、分割なら契約期間と同じ回数
//! - 請負の品目だけは、単価に売上額をそのまま入れ、数量を 1 にする。どのプランが請負かはシートの側の
//!   設定にあって取引からは決められないので、単価と数量は空にして、月額と請負の 2 通りを理由に並べる
//! - 契約満了日は HubSpot の値をそのまま使う。今の契約の満了日に合わせた取引では、計算と違うのが正しい

use chrono::{Datelike, Days, Months, NaiveDate};

use super::meeting_followup::meeting_note::{prop, yen};
use super::*;
use crate::flow::detect::parse_hubspot_time;
use crate::hubspot::HubSpotRecord;

/// 取引から読む項目 (申込書の準備の表で読むものに足す分)
pub(super) const PROPS: [&str; 16] = [
    "contract_type",
    "sales_amount",
    "discount_amount",
    "contract_expiration_date",
    "payment_method",
    "number_of_payments",
    "keisaisu",
    "postal_code_main_office",
    "head_office_address",
    "position_of_representative",
    "representative_name",
    "daihyou",
    "name_of_person_in_charge",
    "sending_address_of_cloud_sign",
    "deadline_of_cloud_sign",
    "scheduled_date_of_conclusion_cloud_sign",
];

/// 申込書を作って送るまでの手順
const STEPS: &str = "作り方\n\
1. 下の「確かめること」を見て、誤りがあれば HubSpot の取引を直す\n\
2. 申込書のシートのメニュー「申込書ツール」→「①HubSpotから転記」で、この取引を選ぶ\n\
3. 転記された値をこの表と見比べ、「②セルフチェックして依頼を送る」\n\
4. クラウドサインの下書きを確かめて送る\n\
5. 下の欄に「申込書を送った日」を入れる";

/// 契約満了日 (開始日から契約期間だけ後の前日。月末で日が詰まるときはその日)
pub(crate) fn expiry(start: NaiveDate, months: u32) -> Option<NaiveDate> {
    let e = start.checked_add_months(Months::new(months))?;
    if e.day() == start.day() {
        e.checked_sub_days(Days::new(1))
    } else {
        Some(e)
    }
}

fn whole(v: Option<&str>) -> Option<i64> {
    let n: f64 = v?.trim().parse().ok()?;
    (n.is_finite() && n.fract() == 0.0 && n.abs() < 1e12).then_some(n as i64)
}

fn money(n: i64) -> String {
    yen(&n.to_string())
}

#[derive(Default)]
struct Sheet {
    fields: Vec<FlowDraftField>,
    warnings: Vec<String>,
}

impl Sheet {
    /// 1 行。値が無ければ「確かめること」に足す
    fn must(&mut self, label: &str, value: Option<String>, source: &str) {
        if value.is_none() {
            self.warnings.push(format!("{label}が空です（{source}）"));
        }
        self.show(label, value, source);
    }

    fn show(&mut self, label: &str, value: Option<String>, source: &str) {
        self.fields.push(FlowDraftField {
            label: label.into(),
            current: Some(value.unwrap_or_else(|| "（空）".into())),
            proposed: None,
            source: source.into(),
        });
    }
}

/// `tax_rate` は請求書・1 次チェックと同じ設定の税率
pub(super) fn draft(deal: &HubSpotRecord, tax_rate: f64) -> FlowDraft {
    let text = |k: &str| prop(deal, k).map(str::to_string);
    let day = |k: &str| {
        prop(deal, k)
            .and_then(parse_hubspot_time)
            .map(|t| t.date_naive())
    };
    let mut s = Sheet::default();
    s.must(
        "宛名",
        text("company_name").map(|c| format!("{c}御中")),
        "取引の「会社名」",
    );
    s.must(
        "提供サービス",
        text("contract_plan"),
        "取引の「契約プラン」",
    );
    s.show("契約種別", text("contract_type"), "取引の「契約種別」");

    let sales = whole(prop(deal, "sales_amount"));
    let discount = match prop(deal, "discount_amount") {
        None => Some(0),
        Some(v) => {
            let n = whole(Some(v));
            if n.is_none() {
                s.warnings
                    .push("商品値引額が整数で読めません。値引と合計は出していません".into());
            }
            n
        }
    };
    let months = whole(prop(deal, "contract_period")).filter(|m| (1..=120).contains(m));
    let per_month = |total: i64| months.filter(|m| total % m == 0).map(|m| total / m);
    // 月額か請負かは取引から決められない。どちらの値も「決まった値」に見えるようには出さない
    match (sales, months) {
        (Some(total), Some(m)) => {
            let monthly = match per_month(total) {
                Some(unit) => format!("月額の品目なら {} × {m}", money(unit)),
                None => format!(
                    "月額の品目なら {} が {m} か月で割り切れないので、単価は手で入れる",
                    money(total)
                ),
            };
            let both = format!("{monthly}。請負の品目なら {} × 1", money(total));
            let why = "品目が月額か請負かは取引から決められないため、空にしています";
            s.show("単価（税別）", None, why);
            s.show("数量", None, why);
            s.warnings
                .push(format!("単価と数量は品目で決まります。{both}"));
        }
        _ => {
            s.must("売上額", sales.map(money), "取引の「売上額」");
            s.must(
                "契約期間",
                months.map(|m| format!("{m} か月")),
                "取引の「契約期間」",
            );
        }
    }
    let start = day("contract_start_date");
    s.must(
        "契約開始日",
        start.map(|d| d.to_string()),
        "取引の「契約開始日」",
    );
    let end = day("contract_expiration_date");
    s.must(
        "契約満了日",
        end.map(|d| d.to_string()),
        "取引の「契約満了日」",
    );
    if let (Some(start), Some(end), Some(m)) = (start, end, months) {
        if let Some(want) = expiry(start, m as u32).filter(|w| *w != end) {
            s.warnings.push(format!(
                "契約満了日 {end} は、契約開始日から {m} か月の {want} と違います。今の契約の満了日に合わせたものなら、このままで正しいです。そうでなければ確かめてください"
            ));
        }
    }
    if let Some(discount) = discount.filter(|d| *d > 0) {
        let each = per_month(discount);
        s.show(
            "割引の行（月額の品目なら 1 か月あたり）",
            each.map(|d| money(-d)),
            "取引の「商品値引額」÷「契約期間」。請負の品目なら値引額のまま",
        );
        if each.is_none() && months.is_some() {
            s.warnings.push(format!(
                "値引額 {} が契約期間で割り切れません。月額の品目なら、割引の行は手で入れます（請負ならこのままでよい）",
                money(discount)
            ));
        }
    }
    // 売上額が無い・値引額が読めないときに、違う合計を出さない
    let subtotal = sales.zip(discount).map(|(v, d)| v - d);
    // 小数のまま掛けると 1 円ずれることがあるので、万分率の整数で掛ける
    let bp = (tax_rate * 10_000.0).round() as i64;
    let tax = subtotal.map(|v| v * bp / 10_000);
    s.show("小計（税別）", subtotal.map(money), "売上額 − 値引額");
    s.show(
        "消費税",
        tax.map(money),
        "小計 × 税率（1 円未満は切り捨て）",
    );
    s.show(
        "総計（税込）",
        subtotal.zip(tax).map(|(a, b)| money(a + b)),
        "小計 + 消費税",
    );

    let method = prop(deal, "payment_method");
    let times = whole(prop(deal, "number_of_payments"));
    s.must("支払方法", method.map(str::to_string), "取引の「支払方法」");
    s.must(
        "支払回数",
        times.map(|n| format!("{n} 回")),
        "取引の「支払回数」",
    );
    let want = match method {
        Some("一括") => Some(1),
        Some("分割") => months,
        _ => None,
    };
    if let (Some(got), Some(want), Some(method)) = (times, want, method) {
        if got != want {
            s.warnings.push(format!(
                "支払回数が {got} 回ですが、支払方法「{method}」なら {want} 回です"
            ));
        }
    }
    s.must(
        "掲載求人数",
        text("keisaisu"),
        "取引の「掲載求人数」。備考の掲載枠に入る",
    );

    let until = day("scheduled_date_of_conclusion_cloud_sign");
    s.must(
        "見積有効期限",
        until.map(|d| d.to_string()),
        "取引の「クラウドサイン回収日」",
    );
    if let (Some(u), Some(start)) = (until, start) {
        if u > start {
            s.warnings.push(format!(
                "見積有効期限 {u} が契約開始日 {start} より後です（契約開始日までにする）"
            ));
        }
    }
    s.must(
        "本社住所",
        text("head_office_address").map(|a| match prop(deal, "postal_code_main_office") {
            Some(p) => format!("〒{} {a}", p.replace(['〒', ' ', '　'], "")),
            None => a,
        }),
        "取引の「郵便番号（本社）」「本社住所」",
    );
    s.must(
        "代表者",
        text("representative_name")
            .or_else(|| text("daihyou"))
            .map(|n| match prop(deal, "position_of_representative") {
                Some(p) => format!("{p}　{n}"),
                None => n,
            }),
        "取引の「代表者役職」「代表者氏名」（空なら「代表者名」）",
    );
    s.must(
        "担当者",
        text("name_of_person_in_charge"),
        "取引の「担当者氏名」",
    );
    s.must(
        "クラウドサインの送り先",
        text("sending_address_of_cloud_sign"),
        "取引の「クラウドサイン送付アドレス」",
    );
    s.show(
        "送る期限",
        day("deadline_of_cloud_sign").map(|d| d.to_string()),
        "取引の「クラウドサイン送付期限」",
    );

    let head = match s.warnings.len() {
        0 => "この表の値はそろっています。".to_string(),
        n => format!("確かめることが {n} 件あります。"),
    };
    FlowDraft {
        id: "form".into(),
        kind: FlowDraftKind::Doc,
        title: "申込書に入る値の案".into(),
        body_text: Some(format!("{head}\n\n{STEPS}")),
        fields: s.fields,
        warnings: s.warnings,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deal(over: &[(&str, &str)]) -> HubSpotRecord {
        let mut p: BTreeMap<String, Option<String>> = [
            ("company_name", "株式会社架空"),
            ("contract_plan", "架空プラン"),
            ("sales_amount", "360000"),
            ("discount_amount", "60000"),
            ("contract_period", "6"),
            ("contract_start_date", "2027-02-01"),
            ("contract_expiration_date", "2027-07-31"),
            ("payment_method", "分割"),
            ("number_of_payments", "6"),
            ("keisaisu", "3"),
            ("postal_code_main_office", "〒100-0001"),
            ("head_office_address", "東京都架空区1-1"),
            ("position_of_representative", "代表取締役"),
            ("representative_name", "架空太郎"),
            ("name_of_person_in_charge", "架空花子"),
            ("sending_address_of_cloud_sign", "sign@example.com"),
            ("scheduled_date_of_conclusion_cloud_sign", "2027-01-29"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), Some(v.to_string())))
        .collect();
        for (k, v) in over {
            p.insert(k.to_string(), Some(v.to_string()));
        }
        HubSpotRecord {
            id: "1".into(),
            properties: p,
            created_at: None,
            updated_at: None,
            archived: false,
        }
    }

    fn value(d: &FlowDraft, label: &str) -> String {
        let f = d.fields.iter().find(|f| f.label == label);
        f.and_then(|f| f.current.clone()).unwrap_or_default()
    }

    #[test]
    fn シートの転記と同じ値を組み立てる() {
        let d = draft(&deal(&[]), 0.1);
        // 月額か請負かは決められないので、単価と数量は空にして 2 通りを並べる
        assert_eq!(
            d.warnings,
            ["単価と数量は品目で決まります。月額の品目なら ¥60,000 × 6。請負の品目なら ¥360,000 × 1"]
        );
        for (label, want) in [
            ("宛名", "株式会社架空御中"),
            ("単価（税別）", "（空）"),
            ("数量", "（空）"),
            ("割引の行（月額の品目なら 1 か月あたり）", "-¥10,000"),
            ("小計（税別）", "¥300,000"),
            ("消費税", "¥30,000"),
            ("総計（税込）", "¥330,000"),
            ("本社住所", "〒100-0001 東京都架空区1-1"),
            ("代表者", "代表取締役　架空太郎"),
            ("見積有効期限", "2027-01-29"),
        ] {
            assert_eq!(value(&d, label), want, "{label}");
        }
        assert!(d.would_write.is_empty() && d.would_send.is_empty() && d.switch.is_none());
    }

    #[test]
    fn 合わない値と抜けを並べる() {
        let d = draft(
            &deal(&[
                ("sales_amount", "100000"),
                ("discount_amount", "0"),
                ("contract_expiration_date", "2027-08-01"),
                ("number_of_payments", "1"),
                ("scheduled_date_of_conclusion_cloud_sign", "2027-02-02"),
                ("name_of_person_in_charge", ""),
            ]),
            0.1,
        );
        let w = d.warnings.join("／");
        for part in [
            "割り切れないので、単価は手で入れる",
            "2027-07-31 と違います。今の契約の満了日に合わせたものなら、このままで正しいです",
            "請負の品目なら ¥100,000 × 1",
            "「分割」なら 6 回",
            "契約開始日 2027-02-01 より後",
            "担当者が空です",
        ] {
            assert!(w.contains(part), "{part}: {w}");
        }
        // 満了日が違うだけで「直す」とは言わない
        assert!(!w.contains("直"), "{w}");
        // 「代表者名」にだけ入っている代表者
        let d = draft(
            &deal(&[("representative_name", ""), ("daihyou", "架空次郎")]),
            0.1,
        );
        assert_eq!(value(&d, "代表者"), "代表取締役　架空次郎");
        // 読めない値引を「値引なし」にしない
        let d = draft(&deal(&[("discount_amount", "1万")]), 0.1);
        assert_eq!(value(&d, "総計（税込）"), "（空）");
        assert!(d.warnings.iter().any(|w| w.contains("商品値引額")));
        // 売上額が無いときに 0 円の合計を出さない
        assert_eq!(
            value(&draft(&deal(&[("sales_amount", "")]), 0.1), "総計（税込）"),
            "（空）"
        );
    }

    #[test]
    fn 満了日は月末も数える() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        assert_eq!(expiry(d("2027-01-15"), 3), Some(d("2027-04-14")));
        // 1/31 の 1 か月後は 2 月末 (前日にしない)
        assert_eq!(expiry(d("2027-01-31"), 1), Some(d("2027-02-28")));
    }
}
