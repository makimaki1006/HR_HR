//! 自動で送る 4 本の文。前の案内の仕組みの書き方 (宛名・名乗り・【お打ち合わせに関しまして】・結び) にそろえる。
//!
//! - 中身の材料を受け取って文を返すだけ (読む・送るはしない)
//! - 終わりは送る人の Gmail の署名 ([`super::mail`] が付ける)。ここには書かない
//! - 当社の名前と事業部は環境変数から。無ければ文を作らない
//! - 応募の受付に、面接の日程のことは書かない

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime};

use super::mail::Letter;

pub const COMPANY: &str = "FLOW_MAIL_COMPANY";
pub const DIVISION: &str = "FLOW_MAIL_DIVISION";
const SURVEY: &str = "FLOW_MAIL_FIRST_MTG_SURVEY_URL";

/// 初回 MTG の事前アンケートの URL。無い・`https://` で始まらないなら None
pub(super) fn survey_from_env() -> Option<String> {
    let url = std::env::var(SURVEY).ok()?.trim().to_string();
    (url.starts_with("https://") && !url.contains(char::is_whitespace)).then_some(url)
}

/// 当社の名乗り
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Us {
    pub company: String,
    pub division: String,
}

impl Us {
    /// どちらかが空なら None (名乗りの欠けた文を送らない)
    pub fn from_env() -> Option<Self> {
        let get = |k| {
            std::env::var(k)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Some(Self {
            company: get(COMPANY)?,
            division: get(DIVISION)?,
        })
    }
}

/// 送る人 (当社)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Me {
    pub name: String,
    pub email: String,
}

/// 受け取る人 (顧客の担当者)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Customer {
    pub company: String,
    /// 空なら「ご担当者様」と書く
    pub person: String,
    pub email: String,
}

impl Customer {
    fn sama(&self) -> String {
        match self.person.trim() {
            "" => "ご担当者様".into(),
            p => format!("{p}様"),
        }
    }
}

/// お打ち合わせの日時と場所
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub at: NaiveDateTime,
    pub minutes: u32,
    pub url: String,
}

pub fn day_text(d: NaiveDate) -> String {
    let w = ["月", "火", "水", "木", "金", "土", "日"][d.weekday().num_days_from_monday() as usize];
    format!("{}年{}月{}日（{w}）", d.year(), d.month(), d.day())
}

impl Slot {
    fn lines(&self) -> String {
        let end = self.at + Duration::minutes(self.minutes.into());
        format!(
            "【お打ち合わせに関しまして】\n日時：{} {}〜{}\n\nURL：{}",
            day_text(self.at.date()),
            self.at.format("%H:%M"),
            end.format("%H:%M"),
            self.url
        )
    }
}

const ENTER: &str = "お時間になりましたらご入室をお願い致します。";
pub(super) const CHANGE: &str =
    "ご都合が合わなくなった場合は、このメールへのご返信でご希望の日時をお知らせください。";
const ASK: &str = "ご不明点やご相談等ございましたら、どうぞお気軽にご連絡くださいませ。";
const END: &str = "何卒よろしくお願い申し上げます。";

fn letter(us: &Us, me: &Me, to: &Customer, title: &str, parts: &[&str]) -> Letter {
    Letter {
        from: me.email.clone(),
        to: to.email.clone(),
        subject: format!("【{title}】{} {}", us.company, me.name),
        body: format!(
            "{}\n{}\n\nお世話になっております。\n{},{}の{}と申します。\n\n{}",
            to.company,
            to.sama(),
            us.company,
            us.division,
            me.name,
            parts.join("\n\n")
        ),
    }
}

/// 1 商談の案内。`called_today` はアポの電話が今日か。`confirm` は前日の知らせを兼ねるとき。
/// `survey` は事前の質問のフォームの URL (取引ごとに発行したもの)。無ければフォームのことは書かない
pub fn invite(
    us: &Us,
    me: &Me,
    to: &Customer,
    slot: &Slot,
    called_today: bool,
    confirm: bool,
    survey: Option<&str>,
) -> Letter {
    let sama = to.sama();
    let thanks = format!(
        "{}はお電話でのご対応ありがとうございました。\n本件につきましては、私{}が担当させていただくこととなりましたので、ご報告申し上げます。",
        if called_today { "本日" } else { "先日" },
        me.name
    );
    let guide = format!("改めまして、下記にzoomURLを記載致しますので、{ENTER}");
    let lines = slot.lines();
    let form = survey.map(|url| {
        format!(
            "{sama}の貴重なお時間を頂戴するにあたり、貴社のご状況に即したご提案ができるよう、事前に準備を進めさせていただきたく存じます。\n\n\
             ご多忙の折、誠に恐縮ではございますが、下記の簡単なご質問にご回答いただけますと幸いです。\n\n\
             以下のフォームよりご回答をお願いいたします（所要時間：2〜3分程度）。\n\n{url}"
        )
    });
    let end = format!(
        "{ASK}\nオンラインでの実施とはなりますが、{sama}とお話しできますことを心より楽しみにしております。\n{END}"
    );
    let mut parts = vec![thanks.as_str(), &guide, &lines];
    if confirm {
        parts.push(CHANGE);
    }
    parts.extend(form.as_deref());
    parts.push(&end);
    letter(us, me, to, "お打ち合わせのご案内", &parts)
}

/// 2 商談の前日の知らせ
pub fn day_before(us: &Us, me: &Me, to: &Customer, slot: &Slot) -> Letter {
    let end = format!(
        "{ASK}\n{}とお話しできますことを心より楽しみにしております。\n{END}",
        to.sama()
    );
    letter(
        us,
        me,
        to,
        "お打ち合わせ日時のご確認",
        &[
            &format!(
                "お打ち合わせの日が近づいてまいりましたので、改めて日時とzoomURLをご連絡致します。\n{ENTER}"
            ),
            &slot.lines(),
            CHANGE,
            &end,
        ],
    )
}

/// 前に送った案内から変わったこと (どちらも false なら会議の URL だけ)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub time: bool,
    pub person: bool,
}

/// 3 担当の挨拶と初回 MTG の案内 (1 通)。`change` は、前に送った後で選び直したとき。
/// `survey` は事前アンケートの URL。無ければアンケートのことは書かない
pub fn first_mtg(
    us: &Us,
    me: &Me,
    to: &Customer,
    slot: &Slot,
    change: Option<Change>,
    survey: Option<&str>,
) -> Letter {
    let (title, hello): (_, String) = match change {
        None => (
            "担当のご挨拶と初回お打ち合わせのご案内",
            format!(
                "このたび、貴社の採用支援につきまして、私{}が担当させていただくこととなりましたので、ご報告申し上げます。",
                me.name
            ),
        ),
        Some(c) if c.person => (
            "担当変更と初回お打ち合わせのご案内",
            format!(
                "このたび、貴社の採用支援につきまして、担当が私{}に変更となりましたので、ご報告申し上げます。\n先日お送りした初回のお打ち合わせのご案内に代えて、下記のとおりご案内いたします。",
                me.name
            ),
        ),
        Some(c) => {
            let (title, what) = if c.time {
                ("初回お打ち合わせの日時変更のご案内", "日時")
            } else {
                ("初回お打ち合わせのURL変更のご案内", "zoomURL")
            };
            let hello = format!("先日ご案内いたしました初回のお打ち合わせの{what}を、下記のとおり変更いたします。");
            (title, hello)
        }
    };
    let guide = format!("初回のお打ち合わせについて、下記にzoomURLを記載致しますので、{ENTER}");
    let form = survey.map_or_else(String::new, |url| {
        format!(
            "\n・事前アンケートへのご回答（初回お打ち合わせの前日まで、所要時間：5〜10分程度）\n{url}"
        )
    });
    let bring = format!(
        "つきましては、次のご用意をお願いいたします。\n・今お使いの求人票（ハローワークに掲載中のものなど）{form}"
    );
    let end = format!(
        "{ASK}\n{}とお話しできますことを心より楽しみにしております。\n{END}",
        to.sama()
    );
    let lines = slot.lines();
    let parts: [&str; 6] = [&hello, &guide, &lines, &bring, CHANGE, &end];
    letter(us, me, to, title, &parts)
}

/// 4 応募の受付。`hiring` は募集している会社、`job` は求人名
pub fn applied(us: &Us, me: &Me, name: &str, email: &str, hiring: &str, job: &str) -> Letter {
    Letter {
        from: me.email.clone(),
        to: email.into(),
        subject: format!("【ご応募の受付】{job}"),
        body: format!(
            "{name}様\n\n\
             このたびは「{job}」にご応募いただき、誠にありがとうございます。\n\
             {hiring}の応募受付を担当しております、{}と申します。\n\n\
             ご応募を受け付けました。\n\
             担当者からあらためてお電話またはメールでご連絡いたします。\n\n\
             お心当たりが無い場合や、ご応募の取り消しをご希望の場合は、このメールへのご返信でお知らせください。\n\
             {END}",
            us.company
        ),
    }
}
