//! すべて合成データ。
use super::*;

fn at(value: &str) -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(&format!("2026-12-{value}:00+09:00")).unwrap()
}
fn who(created: &str, name: &str) -> Applicant {
    Applicant {
        created: Some(at(created)),
        name: name.into(),
        ..Applicant::default()
    }
}
/// 応募（HubSpot に入った時刻・名前）と、メール（時刻・件名・本文）から決める。
fn judge(people: &[(&str, &str)], mails: &[(&str, &str, &str)]) -> Vec<Evidence> {
    let people: Vec<Applicant> = people.iter().map(|(t, n)| who(t, n)).collect();
    judge_all(&people, mails)
}
fn judge_all(people: &[Applicant], mails: &[(&str, &str, &str)]) -> Vec<Evidence> {
    let apps: Vec<_> = people
        .iter()
        .map(|p| (p.created.unwrap().date_naive(), p))
        .collect();
    let contents: Vec<_> = mails
        .iter()
        .map(|(t, s, b)| (at(t), content(s, b).unwrap()))
        .collect();
    let mails: Vec<_> = contents.iter().map(|(t, c)| (*t, c)).collect();
    evidence(&apps, &mails)
}
const NEWS: &str = "【架空】応募者発生のご連絡";
const HELLO: &str = "架空商事 御中\n見本様\nお世話になっております。\n";
use Evidence::{Check, Earlier, Mail, None as Nothing};

#[test]
fn news_of_an_application_is_told_apart_from_other_mail() {
    use Kind::{About, Maybe, Report};
    for (subject, body, want) in [
        (NEWS, "", Some(Report)),
        // 別の件名でも、本文に応募の知らせがある
        ("Re: 定例の件", "製造職に1名のご応募がございました。", Some(Report)),
        ("お打ち合わせの件", "新たに応募をいただいております。", Some(Report)),
        ("お打ち合わせの御礼", "52歳の方から応募が発生しております。", Some(Report)),
        // 件名だけでは決めきれない
        ("【架空】応募者について", "", Some(Maybe)),
        ("【架空】応募者情報のご確認", "シートに記載しております。", Some(Maybe)),
        ("選考スタートのお願い", "", Some(Maybe)),
        (NEWS, "応募者1名より書類を回収いたしました。", Some(Maybe)),
        // 定期報告・合計の数は、どの応募のことか分からない
        ("【架空】数値の週次報告", "本日、応募1件が発生しております。", Some(Maybe)),
        ("お打ち合わせの件", "合計12件の応募がございました。", Some(Maybe)),
        // 返信の件名だけでは、応募の知らせとみなさない
        ("Re: 【架空】応募者発生のご連絡", "面接は25日でお願いします。", Some(About)),
        (
            "Re: 【架空】応募者発生のご連絡",
            "応募者より、面接日程についてご連絡がございました。",
            Some(About),
        ),
        // 休業のお知らせへの返信でも、本文の連絡は見る
        ("Re: 年末年始の応募者対応について", "架空様の面接の件です。", Some(About)),
        // 引用の中の知らせは数えない
        (
            "Re: ご確認",
            "面接の件、承知しました。\n2026年12月1日(火) 10:00 架空 <a@own.test>:\n> 応募が発生しました",
            Some(About),
        ),
        ("書類提出のご連絡", "履歴書をお送りします。", Some(About)),
        ("原稿の件", "応募が発生した際はご連絡します。", Some(About)),
        ("施策のご相談", "新たな応募獲得に向けた案です。", Some(About)),
        ("年末年始の応募者対応について", "応募が発生しました場合は1月に", None),
        ("面接のご案内", "ご応募ありがとうございます。", None),
        ("請求書の件", "ご確認ください。", None),
    ] {
        let got = content(subject, body).map(|c| c.kind);
        assert_eq!(got, want, "{subject} / {body}");
    }
}

#[test]
fn news_about_someone_else_is_no_record_for_the_others() {
    let two = [("17T10:00", "架空 一郎"), ("18T10:00", "合成 花子")];
    let other = format!("{HELLO}応募が発生しました。\n・例示 三郎様（52歳）");
    assert_eq!(
        judge(&two, &[("19T10:00", NEWS, &other)]),
        [Nothing, Nothing]
    );
    let one = format!("{HELLO}応募が発生しました。\n・合成様（52歳）");
    assert_eq!(judge(&two, &[("19T10:00", NEWS, &one)]), [Nothing, Mail]);
    // 名前のある人のほかに、人数の残りがある
    let more = format!("{HELLO}2名の応募が発生しました。合成様は書類も届いています。");
    assert_eq!(judge(&two, &[("19T10:00", NEWS, &more)]), [Mail, Mail]);
    // 宛名の「見本様」は応募者ではない
    let plain = format!("{HELLO}応募が発生しました。");
    assert_eq!(judge(&two[..1], &[("19T10:00", NEWS, &plain)]), [Mail]);
}

#[test]
fn news_covers_no_more_people_than_it_says() {
    let three = [
        ("17T10:00", "架空 一郎"),
        ("17T11:00", "合成 花子"),
        ("17T12:00", "例示 三郎"),
    ];
    let news = |body: &str| judge(&three, &[("18T09:00", NEWS, body)]);
    // 誰のことか決めきれないときは、全員を「確かめる」にする
    assert_eq!(news("1名応募が発生しました。"), [Check(0); 3]);
    assert_eq!(news("応募が発生しました。"), [Check(0); 3]);
    assert_eq!(
        news("応募が発生しました。\n・男性（50歳）\n・女性（25歳）"),
        [Check(0); 3]
    );
    assert_eq!(news("３名の応募が発生しました。"), [Mail, Mail, Mail]);
    // 次の知らせは、まだ知らせの無い応募に当てる
    let each = "応募が発生しました。";
    assert_eq!(
        judge(
            &three[..2],
            &[("17T10:30", NEWS, each), ("17T11:30", NEWS, each)]
        ),
        [Mail, Mail]
    );
    // 週次の報告だけでは、記録ありにしない
    assert_eq!(
        judge(
            &three[..1],
            &[("18T09:00", "週次報告", "本日、応募1件が発生しております。")]
        ),
        [Check(0)]
    );
    // 「本日」の応募の知らせは、前の日の応募のものと決めない
    assert_eq!(news("本日、応募が発生しました。"), [Check(0); 3]);
}

#[test]
fn news_before_the_application_arrived_is_left_to_a_person() {
    let one = [("20T10:00", "架空 一郎")];
    let judged = |t: &str| judge(&one, &[(t, NEWS, "応募が発生しました。")]);
    assert_eq!(judged("20T10:05"), [Mail]);
    assert_eq!(judged("20T09:55"), [Earlier(0)]);
    assert_eq!(judged("19T09:55"), [Nothing]);
    // 前の応募の知らせだった分は、あとの応募に回さない
    let two = [("20T08:00", "合成 花子"), one[0]];
    let news = [("20T09:55", NEWS, "応募が発生しました。")];
    assert_eq!(judge(&two, &news), [Mail, Nothing]);
}

#[test]
fn a_name_is_found_in_the_ways_it_is_written() {
    let found = |name: &str, body: &str| {
        let body = format!("{HELLO}{body}");
        judge(&[("20T10:00", name)], &[("21T10:00", "書類の件", &body)]) == [Mail]
    };
    assert!(found("架空 一郎", "架空一郎を面接します"));
    assert!(found("架空　一郎", "架空様の書類"));
    assert!(found("架空一郎", "架空様の書類"));
    assert!(found("架　空　一　郎", "架空様の書類"));
    assert!(found("架 一郎", "応募者の架様の書類"));
    assert!(found("ミホン　タロウ", "みほん様の書類"));
    // 長い名字の終わり・敬称なし・顧客の担当者の名字
    assert!(!found("空 一郎", "架空様の書類"));
    assert!(!found("架空 一郎", "架空の書類"));
    assert!(!found("見本 一郎", "書類をお送りします"));
    assert!(!found("", "様の書類"));
    let kana = Applicant {
        kana: "カクウ タロウ".into(),
        ..who("20T10:00", "KAKU TARO")
    };
    let mail = [("21T10:00", "書類の件", "カクウ・タロウさまの書類")];
    assert_eq!(judge_all(&[kana], &mail), [Mail]);
}

#[test]
fn a_name_in_another_script_is_left_to_a_person() {
    let news = [("21T10:00", NEWS, "応募が発生しました。\n・カクウ様（30歳）")];
    let people = [("20T10:00", "KAKU TARO"), ("20T11:00", "合成 花子")];
    assert_eq!(judge(&people[..1], &news), [Check(0)]);
    // HubSpot は名前がカタカナだけ、メールは漢字の名字。
    let news = [("21T10:00", NEWS, "応募が発生しました。\n・架空様（30歳）")];
    let people = [("20T10:00", "カクウ イチロウ"), ("20T11:00", "合成 花子")];
    assert_eq!(judge(&people, &news), [Check(0), Nothing]);
}

#[test]
fn talk_about_the_future_or_an_earlier_person_is_no_news() {
    for text in [
        "応募の状況について気になる点がございましたら、お申し付けください。",
        "先日ご応募いただきました、ごうせい様より書類の回収が完了いたしました。",
        "応募者様の備考欄に以下の記載がございました。",
        "新たな応募者発生に向けて努めてまいります。",
    ] {
        let kind = content("お打ち合わせの御礼", text).map(|c| c.kind);
        assert_ne!(kind, Some(Kind::Report), "{text}");
    }
}

#[test]
fn a_person_who_applied_twice_counts_once() {
    let twice = [("20T10:00", "架空 一郎"), ("20T11:00", "架空一郎")];
    let news = [("21T10:00", NEWS, "1名の応募が発生しました。")];
    assert_eq!(judge(&twice, &news), [Mail, Mail]);
}

#[test]
fn people_written_in_the_news_are_counted_once() {
    let people = [("20T10:00", "合成 花子"), ("20T11:00", "見本 さくら")];
    // 2 名とも名前がある知らせは、ほかの応募の根拠にしない。
    let both = "新たに2名の応募が発生しました。\n・架空 一郎様（30歳）\n・見本 さくら様（40歳）";
    assert_eq!(judge(&people, &[("21T10:00", NEWS, both)]), [Nothing, Mail]);
    // 「2件目」は 2 名ではなく、同じ年齢の書き直しも 1 名。
    let people = [("20T10:00", "合成 花子"), ("20T11:00", "架空 一郎")];
    for text in [
        "2件目となりますが、応募が発生しました。",
        "応募者が発生しました。\n・60歳\nこちらの方、60歳のため見合わせでよろしいでしょうか。",
    ] {
        let news = [("21T10:00", NEWS, text)];
        assert_eq!(judge(&people, &news), [Check(0); 2], "{text}");
    }
}

#[test]
fn news_about_another_age_or_sex_is_no_record() {
    let person = |created: &str, name: &str, age: u8, female: bool| Applicant {
        age: Some(age),
        female: Some(female),
        ..who(created, name)
    };
    let two = [
        person("17T10:00", "架空 一郎", 44, true),
        person("18T10:00", "合成 花子", 31, true),
    ];
    let news = |people: &[Applicant], body: &str| {
        let body = format!("応募が発生しました。\n{body}");
        judge_all(people, &[("19T09:00", NEWS, &body)])
    };
    // 1 件しか待っていなくても、年齢か性別が違えば別の人の知らせ
    assert_eq!(news(&two[..1], "61歳の方です。"), [Check(0)]);
    assert_eq!(news(&two[..1], "・44歳、男性"), [Check(0)]);
    assert_eq!(news(&two[..1], "・男性（44歳）"), [Check(0)]);
    assert_eq!(news(&two[..1], "20代女性"), [Check(0)]);
    assert_eq!(news(&two[..1], "・44歳、女性"), [Mail]);
    assert_eq!(news(&two[..1], "50歳以上は対象外と伺っています。"), [Mail]);
    // 先に入った応募でなく、年齢が合う応募に当てる
    assert_eq!(news(&two, "・31歳、女性"), [Check(0), Mail]);
    assert_eq!(news(&two, "・女性（31歳）\n・女性（44歳）"), [Mail, Mail]);
    // 同じ年齢の人が 2 人いれば、どちらかは決めきれない
    let twins = [two[1].clone(), person("18T11:00", "例示 桃子", 31, true)];
    assert_eq!(news(&twins, "・31歳、女性"), [Check(0); 2]);
    // HubSpot に年齢が無ければ、人数だけで決める。年齢が合う人がほかにいれば、その人に当てる
    assert_eq!(
        news(&[who("17T10:00", "例示 三郎")], "・31歳、男性"),
        [Mail]
    );
    let mixed = [who("17T10:00", "例示 三郎"), two[1].clone()];
    assert_eq!(news(&mixed, "・31歳、女性"), [Check(0), Mail]);
}

#[test]
fn news_for_everyone_together_is_a_record_for_each() {
    let two = [("17T10:00", "架空 一郎"), ("17T11:00", "合成 花子")];
    let one = "1名の応募が発生しました。";
    // 1 通目だけでは誰か分からないが、2 通で 2 人分
    let mails = [("18T09:00", NEWS, one), ("19T09:00", NEWS, one)];
    assert_eq!(judge(&two, &mails[..1]), [Check(0); 2]);
    assert_eq!(judge(&two, &mails), [Mail, Mail]);
}
