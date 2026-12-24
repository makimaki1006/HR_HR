//! リクロジメディア。列・店舗一覧・写した値の検査・書き出しは「リクロジ向けの案」と同じ [`job_gen::rikurozi`](crate::job_gen::rikurozi) を使う。
//! ここは元の求人をそのまま写す。AI が書き直す案は、これまでどおり「リクロジ向けの案を作る」で作る。
use super::{
    candidate, join, plain, Field, File, Kind, Kind::*, Made, Medium, Must, Need, Placement, Row,
    Source, Where, NO_LOT,
};
use crate::job_gen::rikurozi as base;

pub(super) static MEDIUM: Medium = Medium {
    id: "rikurozi",
    name: "リクロジメディア",
    notes: &[
        "CSV は、確認済みにしてから出せます。",
        "求人の一括登録に入れる 54 列の CSV です。取り込めるかは、まだ確かめていません。",
        "文章は元の求人のままです。書き直した案が要るときは「リクロジ向けの案を作る」を使ってください。",
        "取り込み用の CSV は、表計算ソフトで開いて保存し直さないでください（頭の 0 が落ちる・文が式になることがあります）。",
        "投稿日時・掲載判定・URL など、メディアの側で決まる列は空で出します。",
    ],
    fields,
    rules,
    cross: |_| Vec::new(),
    // 許可番号は、求人サイトの全ページの下に出ている。
    writes,
    guess: |_, _| None,
    // 番号・連絡先・会社名は、同じ顧客なら前の案から引き継ぐ。
    same: |key| match key {
        "勤務先名" | "受動喫煙防止措置事項" => candidate::Same::Columns(&[candidate::ADDRESS]),
        "試用期間" | "雇用期間" => candidate::Same::Columns(&["雇用形態"]),
        _ => candidate::Same::Never,
    },
    follow: |_, _| Vec::new(),
    placement: Some(Placement {
        fields: &["人材紹介会社名"],
        text: "職務内容",
        permit: false,
    }),
    covers: &["案件名", "仕事内容", "応募資格", "画像1", "雇用形態", "採用予定人数", "勤務時間", "受動喫煙対策",
        "受動喫煙についての補足情報", "最寄り駅", "通勤経路", "キャッチコピー", "メリット", "応募方法", "応募後のプロセス"],
    other_items: 8,
    account: false,
    files: &[("csv", "CSVを出す")],
    export,
};

fn writes(must: Must) -> Where {
    match must {
        Must::Work => Where::Fields(&["職務内容"]),
        Must::Scope => Where::Text(&["職務内容"]),
        Must::Employment => Where::Fields(&["雇用形態"]),
        Must::Contract => Where::Fields(&["雇用期間"]),
        Must::Trial => Where::Fields(&["試用期間"]),
        Must::Place => Where::Fields(&["都道府県", "市区町村", "番地・建物"]),
        Must::Hours => Where::Fields(&["勤務時間"]),
        Must::Break => Where::Text(&["勤務時間", "職務内容"]),
        Must::Overtime => Where::Fields(&["時間外労働"]),
        Must::Holiday => Where::Fields(&["休日・休暇"]),
        Must::Pay => Where::Fields(&["給与体系", "給与下限"]),
        Must::Insurance => Where::Fields(&["加入保険"]),
        Must::Smoking => Where::Fields(&["受動喫煙防止措置事項"]),
        Must::Company => Where::Fields(&["勤務先名"]),
    }
}
/// 元の求人と店舗一覧から写したメディアの行。求人に書いた駅・アクセスは、店舗の値より優先する。
fn row(s: &Source) -> Row {
    let st = s.store.clone().unwrap_or_default();
    let first = |job: &str, store: &str| if job.is_empty() { store.trim() } else { job }.to_owned();
    let (prefecture, city) = match s.store {
        Some(_) => (st.prefecture.trim(), st.city.trim()),
        None => (s.prefecture.as_str(), s.city.as_str()),
    };
    [
        ("応募タイプ", "直接応募".to_owned()),
        ("ピックアップ", "いいえ".to_owned()),
        ("求人情報タイトル", s.get("案件名").to_owned()),
        ("職務内容", work(s)),
        ("必要資格について", s.get("応募資格").to_owned()),
        ("休日・休暇", s.holidays()),
        ("福利厚生", s.welfare()),
        ("加入保険", insurance(s)),
        ("雇用期間", s.contract().map_or(String::new(), |m| m.value)),
        ("時間外労働", overtime(s)),
        // 固定残業代・条件付きの給与もここに書く（メディアに分けて書く列が無い）。
        ("給与備考", s.salary_text()),
        ("試用期間", s.trial_or_none()),
        ("アイキャッチ画像", s.get("画像1").to_owned()),
        ("雇用形態", s.employment().to_owned()),
        ("募集予定人数", s.people()),
        (
            "勤務時間",
            base::strip_label(s.get("勤務時間"), &["勤務時間"]),
        ),
        (
            "受動喫煙防止措置事項",
            join(
                &[
                    base::strip_label(s.get("受動喫煙対策"), &["受動喫煙対策", "受動喫煙"]),
                    s.get("受動喫煙についての補足情報").to_owned(),
                ],
                "\n",
            ),
        ),
        ("給与体系", s.get("給与形態").to_owned()),
        ("給与下限", s.get("基本給与 最小").to_owned()),
        ("給与上限", s.get("基本給与 最大").to_owned()),
        (
            "勤務先名",
            base::workplace_name(&st.name).unwrap_or_default(),
        ),
        ("郵便番号", base::zip(&st.zip)),
        ("都道府県", prefecture.to_owned()),
        ("市区町村", city.to_owned()),
        ("町域", st.town.trim().to_owned()),
        (
            "番地・建物",
            match s.store {
                Some(_) => join(&[st.banchi, st.building], " "),
                None => street(s),
            },
        ),
        ("最寄駅", first(s.get("最寄り駅"), &st.station)),
        ("最寄駅からのアクセス", first(s.get("通勤経路"), &st.access)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect()
}
/// メディアに分けて書く列が無いものを、見出しを付けて仕事内容に続ける。
fn work(s: &Source) -> String {
    let mut parts = vec![s.get("キャッチコピー").to_owned(), s.work_with_items()];
    for (title, text) in [
        ("応募方法", s.own("応募方法")),
        ("応募後の流れ", s.own("応募後のプロセス")),
        ("職業紹介", s.placement_text()),
    ] {
        if !text.is_empty() {
            parts.push(format!("【{title}】\n{text}"));
        }
    }
    join(&parts, "\n\n")
}
/// 保険の見出しの項目。無ければ、福利厚生・給与補足・メリットの保険の行を書いてあるとおりに抜き出す。
fn insurance(s: &Source) -> String {
    let own = s.titled(&["保険"]);
    if !own.is_empty() {
        return own;
    }
    const NAMES: &[&str] = &[
        "社会保険",
        "社保",
        "健康保険",
        "厚生年金",
        "雇用保険",
        "労災",
        "各種保険",
        "国保",
        "国民年金",
        "加入条件",
    ];
    let welfare = s.welfare();
    let mut out: Vec<&str> = Vec::new();
    let mut lines = welfare.lines().chain(s.get("給与補足").lines()).peekable();
    while let Some(line) = lines.next() {
        // 「見舞金制度（社会保険加入者）」のように、別の待遇の行に名前が出てくるだけのもの。
        let other = ["手当", "見舞金", "常備薬", "保養", "手続", "上乗せ"]
            .iter()
            .any(|w| line.contains(w))
            && !line.contains("完備");
        if other || !NAMES.iter().any(|w| line.contains(w)) {
            continue;
        }
        out.push(line.trim());
        // 「※加入条件あり」「（雇用・労災…）」のような続きも一緒に写す。
        while let Some(next) = lines.next_if(|l| {
            l.trim_start()
                .starts_with(['※', '（', '(', '└', '┗', '*', '＊'])
        }) {
            out.push(next.trim());
        }
    }
    if out.is_empty() {
        out = s
            .get("メリット")
            .split([',', '\n'])
            .filter(|t| NAMES.iter().any(|w| t.contains(w)))
            .map(str::trim)
            .collect();
    }
    out.join("\n")
}
/// 勤務時間・補足・仕事内容にある、残業の有無や時間の行。手当・固定残業代の行は給与備考に入る。
fn overtime(s: &Source) -> String {
    let pick = |columns: &[&str]| {
        let mut out: Vec<String> = Vec::new();
        for (_, text) in s.units().iter().filter(|(c, _)| columns.contains(c)) {
            for line in text.lines().map(str::trim) {
                if ["残業", "時間外労働"].iter().any(|w| line.contains(w))
                    && !["手当", "固定", "残業代", "割増"]
                        .iter()
                        .any(|w| line.contains(w))
                    && !out.iter().any(|l| plain(l) == plain(line))
                {
                    out.push(line.to_owned());
                }
            }
        }
        out.join("\n")
    };
    // 勤務時間に書いてあれば、それだけを使う。
    match pick(&["勤務時間"]) {
        text if text.is_empty() => pick(&["補足", "仕事内容"]),
        text => text,
    }
}
/// 店舗一覧が無いときの、求人票の住所の市区町村より後ろ。
fn street(s: &Source) -> String {
    let rest = s
        .address
        .strip_prefix(&s.prefecture)
        .unwrap_or(&s.address)
        .trim();
    rest.strip_prefix(s.city.as_str())
        .unwrap_or(rest)
        .trim()
        .to_owned()
}
/// 店舗一覧と求人票の食い違いなど、写した値をそのまま信じてよいか人に聞くもの。
fn differs(column: &str, value: &str, s: &Source) -> Option<Made> {
    let place = |listing: &str| {
        (s.store.is_some() && !listing.is_empty() && plain(value) != plain(listing)).then(|| {
            Made::check(
                value,
                format!("店舗一覧は「{value}」、求人票は「{listing}」です。どちらが勤務地か確かめてください。"),
            )
        })
    };
    match column {
        "都道府県" => place(&s.prefecture),
        "市区町村" => place(&s.city),
        "雇用形態" if value.contains("職業紹介") => Some(Made::blank(format!(
            "元の求人は「{value}」で、紹介先での雇用形態が書かれていません。確かめて入れてください。"
        ))),
        "雇用形態" if !value.is_empty() => s.agency_note().map(|note| Made::check(value, note)),
        "雇用期間" => s.contract(),
        "番地・建物" if s.store.is_none() && !s.has_lot() => Some(Made::check(value, NO_LOT)),
        "町域" if s.store.is_none() && s.has_lot() => Some(Made::default()),
        "勤務先名" if s.store.is_none() => s.company().map(|name| {
            Made::check(
                name.value,
                "会社概要の会社名を入れています。勤務先の名前が違うときは直してください。",
            )
        }),
        "勤務先名" => {
            let name = s.store.as_ref()?.name.trim();
            (!value.is_empty() && plain(value) != plain(name)).then(|| {
                Made::check(
                    value,
                    format!("店舗一覧の名前「{name}」から、社内用とみた番号かメモを除いています。合っているか確かめてください。"),
                )
            })
        }
        _ => None,
    }
}
fn fields() -> Vec<Field> {
    const EMPTY: &str = "元の求人に書かれていません。";
    const STORE: &str = "店舗の情報を読めないため空欄です。確かめて入れてください。";
    let copy = |group, column: &'static str, kind: Kind, from, empty: Option<&'static str>| {
        Field::new(group, column, column, kind, from, move |s: &Source| {
            let value = row(s).remove(column).unwrap_or_default();
            if let Some(made) = differs(column, &value, s) {
                return made;
            }
            match empty {
                Some(reason) => Made::or_blank(value, reason),
                None => Made::new(value),
            }
        })
    };
    let ask = |group, column: &'static str, reason: &'static str| {
        Field::new(group, column, column, Choice, "", move |_| {
            Made::blank(reason)
        })
    };
    let yes_no = &[("はい", "はい"), ("いいえ", "いいえ")];
    let (work, terms, place, setting) = ("仕事", "条件", "勤務地", "掲載の設定");
    vec![
        copy(work, "求人情報タイトル", Text, "案件名", Some(EMPTY)),
        ask(
            work,
            "職種",
            "元の求人に職種の名前がありません。メディアの職種を入れてください。",
        ),
        // 補足には契約の期間などの条件も入るので、AI には渡さない。
        copy(
            work,
            "職務内容",
            Fact,
            "キャッチコピー・仕事内容・補足・メリット・応募方法",
            Some(EMPTY),
        ),
        copy(work, "必要資格について", Fact, "応募資格", Some(EMPTY)),
        Field::new(work, "こだわり", "こだわり", Choice, "メリット", |s| {
            let tags = s.get("メリット");
            Made::blank(if tags.is_empty() {
                "メディアで使われているタグの中から、元の求人に合うものを選んで入れてください。".into()
            } else {
                format!("メディアで使われているタグの中から、元の求人に合うものを選んで入れてください。元の求人のメリットは「{tags}」です。")
            })
        }),
        ask(work, "求職者へのメッセージ", "元の求人に項目がありません。"),
        copy(work, "アイキャッチ画像", Fact, "画像1", None).need(Need::No),
        copy(terms, "雇用形態", Fact, "雇用形態", Some(EMPTY)),
        copy(terms, "募集予定人数", Fact, "採用予定人数", Some(EMPTY)),
        copy(
            terms,
            "雇用期間",
            Fact,
            "「契約期間：」と書いてある所",
            Some("契約の期間に定めがあるかを確かめて入れてください。定めがあれば、期間と更新も書いてください。"),
        ),
        copy(terms, "試用期間", Fact, "試用・研修の詳細情報", Some(EMPTY)),
        copy(terms, "勤務時間", Fact, "勤務時間", Some(EMPTY)),
        copy(
            terms,
            "時間外労働",
            Fact,
            "勤務時間・補足・仕事内容の残業の行",
            Some("残業の有無と時間が元の求人に見当たりません。確かめて入れてください。"),
        ),
        copy(
            terms,
            "休日・休暇",
            Fact,
            "見出しに休日・休暇がある項目",
            Some(EMPTY),
        ),
        copy(
            terms,
            "福利厚生",
            Fact,
            "見出しに福利厚生・待遇・手当・保険がある項目",
            Some(EMPTY),
        ),
        copy(
            terms,
            "加入保険",
            Fact,
            "見出しに保険がある項目・福利厚生などの保険の行",
            Some("元の求人に保険のことが見当たりません。確かめて入れてください。"),
        ),
        copy(
            terms,
            "受動喫煙防止措置事項",
            Fact,
            "受動喫煙対策",
            Some(EMPTY),
        ),
        copy(terms, "給与体系", Fact, "給与形態", Some(EMPTY)),
        copy(terms, "給与下限", Fact, "基本給与 最小", Some(EMPTY)),
        copy(terms, "給与上限", Fact, "基本給与 最大", None),
        copy(
            terms,
            "給与備考",
            Fact,
            "給与形態・基本給与・固定残業代・条件付き給与・給与補足",
            None,
        ),
        copy(place, "勤務先名", Fact, "店舗名", Some(STORE)),
        Field::new(
            place,
            "人材紹介会社名",
            "人材紹介会社名",
            Fact,
            "「○○で応募受付」と書いてある会社",
            |s| match s.placement_agency() {
                Some(name) => Made::new(name),
                None if s.placement() => {
                    Made::blank("紹介会社の名前が元の求人にありません。人が入れてください。")
                }
                None => Made::default(),
            },
        )
        .need(Need::No),
        copy(place, "郵便番号", Fact, "店舗の郵便番号", Some(STORE)),
        copy(
            place,
            "都道府県",
            Fact,
            "店舗か求人票の都道府県",
            Some(EMPTY),
        ),
        copy(
            place,
            "市区町村",
            Fact,
            "店舗か求人票の市区町村",
            Some(EMPTY),
        ),
        copy(place, "町域", Fact, "店舗の町名", Some(STORE)),
        copy(place, "番地・建物", Fact, "店舗の番地・建物名", Some(STORE)),
        copy(place, "最寄駅", Fact, "最寄り駅", Some(EMPTY)),
        copy(place, "最寄駅からのアクセス", Fact, "通勤経路", None),
        ask(
            setting,
            "公開",
            "「いいえ」を選んでください。空や「はい」で取り込むと、そのまま公開されるおそれがあります。公開は、リクロジメディアの画面で中身を見てから人が決めます。",
        )
        .options(yes_no)
        .need(Need::Yes),
        copy(setting, "応募タイプ", Fact, "決まった値（直接応募）", None),
        copy(setting, "ピックアップ", Fact, "決まった値（いいえ）", None).options(yes_no),
    ]
}
/// 書き出しで壊れた値（読めなくなった字・日付に化けた番地・列のずれ）は「リクロジ向けの案」と同じ決まりで見る。
fn rules(f: &Field, value: &str, _: &Source) -> Vec<String> {
    let label = match f.key {
        "番地・建物" => "勤務地",
        other => other,
    };
    let mut out: Vec<String> = base::value_damaged_reason(label, value)
        .map(str::to_owned)
        .into_iter()
        .collect();
    // 取り込んだだけで公開されないよう、「いいえ」のほかは進ませない（空欄は必須の項目として止まる）。
    if f.key == "公開" && value != "いいえ" {
        out.push("「いいえ」にしてください。公開は、リクロジメディアの画面で中身を見てから人が決めます。".into());
    }
    if ["給与下限", "給与上限"].contains(&f.key) && !value.bytes().all(|b| b.is_ascii_digit())
    {
        out.push("半角の数字だけで入れてください。".into());
    }
    out
}
fn export(_: &str, values: &Row) -> anyhow::Result<File> {
    Ok(File {
        name: "rikurozi.csv".into(),
        mime: "text/csv; charset=utf-8",
        bytes: base::csv(values)?.into_bytes(),
    })
}
