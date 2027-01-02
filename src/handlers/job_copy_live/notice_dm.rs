//! 決まった時刻に、知らせを 1 通にまとめて Slack の DM で届ける (ADR-050)。既定は止まっている。
//!
//! 流れ:
//! 1. 営業日の決めた時刻 (`NOTICE_DM_TIME`、既定 8:45 日本時間。仮の値) に、画面と同じ計算を呼ぶ。計算は作り直さない。
//!    時間のかかる計算は 30 分前から始めておく。間に合わなければ 15 分だけ待ち、読めなかったと書いて送る。
//! 2. 監査 DB の `notice_dm_sends` に今日の行を取る。取れた人だけが送るので、再起動しても同じ日に 2 通送らない。
//! 3. 送る。届いたか分からないときは送り直さず `unknown` と残す。
//!    届かなかった日は、次に届く知らせの頭に書く。続いている間は管理者の口 (`/api/admin/background-tasks`) にも出る。
//!
//! 決まり:
//! - 宛先は `NOTICE_DM_OWNER_EMAIL` の 1 人が基本。この人が `CONSULTING_TESTER_EMAILS` (画面を見られる人の一覧) に無ければ送らない。
//! - 土日・祝日・年末年始は送らず、「届かなかった日」にも数えない。休みは「やること」と同じ表で決める (D158)。
//! - 同じ用件は 1 通に 1 回だけ出す (D159)。今日 MTG がある案件の約束と準備は「今日の MTG」、応募の減りは
//!   「やること」に名前の出ている案件なら「やること」だけ、今週の見直しの件数は、担当には「やること」に行が無い用件だけ (D177)。
//! - 知らせることが無い日は送らない。元の数字が古い・読めないときは「読めませんでした」と書き、0 件とは書かない。
//! - 電話・メール・MTG の本文と引用、メールの件名、応募者のこと、ID・パスワードは載せない。約束は件数だけ。
//! - ログに宛先・会社名・文面を出さない。
//!
//! 宛先を増やす (`NOTICE_DM_RECIPIENTS`、2026-12-30):
//! - `メール:役割` をカンマで並べる。役割は `cs` (自分が `consultant` の案件だけ) と `manager` (自分と、自分が
//!   ユニット長のユニットの人の案件だけ。D143。所属を読めない日は自分の案件だけ)。
//! - 既定は空 (オーナー 1 人のまま。読む計算も文面も、宛先が無ければ今と同じ)。
//! - 1 つでも形が違うときは、広く送る側に倒さず、オーナーだけに送る (オーナーの知らせに 1 行入れる)。
//! - 担当が決められない人 (HubSpot の担当に見つからない・一覧を読めない) には送らない。
//! - 担当の一覧などを読めない回は、その宛先だけを後の回で送り直す (送る時間の終わり、既定で 10:00 まで)。
//!   オーナーは 1 日 1 通のまま。最後まで送れなかった人は、次のオーナーの知らせに書く。
//! - ログインできない会社の欄は、どの設定でもオーナー以外には出さない ([`Kind::for_role`] と、宛先ごとの
//!   読み取り ([`Collected::reads`]) の両方で守る)。
//! - `NOTICE_DM_DRY_RUN_RECIPIENTS=1` のときは、宛先には送らず、「この人にはこう届く」を件数と案件の数だけで
//!   オーナーにまとめて 1 通で送る (取引名は出さない)。
//!
//! 知らせの種類を足すには、[`Kind`] に 1 つ足し、[`collect`] で [`Read`] を作る。
use super::listings::tools;
use super::listings::tools::{
    mtg_reminder::{self, ReminderQuery},
    proactive::{self, ProactiveStatus},
    ToolError,
};
use super::owner_todo;
use super::weekly_review;
use super::JobReadService;
use crate::audit::AuditDb;
use crate::auth::consulting_testers::ConsultingTesters;
use crate::crm::talk_review::{
    slack::app_url_from,
    slack_bot::{self, SheetSource},
};
use crate::flow::{detect::BusinessCalendar, practice::exclude, worker::FlowState};
use chrono::{DateTime, Duration as Span, NaiveDate, NaiveTime, Utc};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
    time::Duration,
};

mod flow_section;
mod logins;
mod message;
mod store;
#[cfg(test)]
#[path = "notice_dm/tests.rs"]
mod tests;
mod watch_section;

const ENABLED: &str = "NOTICE_DM_ENABLED";
const OWNER: &str = "NOTICE_DM_OWNER_EMAIL";
const TIME: &str = "NOTICE_DM_TIME";
const RECIPIENTS: &str = "NOTICE_DM_RECIPIENTS";
const DRY_RUN: &str = "NOTICE_DM_DRY_RUN_RECIPIENTS";
const TOKEN: &str = "TALK_REVIEW_SLACK_BOT_TOKEN";
const ROUTING_SHEET: &str = "TALK_REVIEW_SLACK_ROUTING_SHEET_ID";
/// 送る時刻の既定 (日本時間)。仮の値で、オーナーの決定ではない。
const DEFAULT_TIME: &str = "08:45";
/// 時間のかかる計算を、送る時刻のこの分だけ前に始める。
const WARMUP_MIN: i64 = 30;
/// 計算が終わらないとき、送る時刻からこの分まで待つ。過ぎたら読めなかったと書いて送る。
const WAIT_MIN: i64 = 15;
/// 送る時刻からこの分を過ぎたら、その日は送らない (昼に起動して朝の知らせを送らない)。
const WINDOW_MIN: i64 = 75;
/// 送りかけの行がこの分だけ動かなければ、送っている途中で止まったとみなす。
const STUCK_MIN: i64 = 10;
/// Slack がはっきり断ったとき (届いていないと分かるとき) だけ、この回数まで送る。
const ATTEMPTS: u32 = 3;
const POLL: Duration = Duration::from_secs(60);
/// 応募が急に減った案件の結果を受け取る上限 (計算そのものは裏で走る)。
const DROPS_TIMEOUT: Duration = Duration::from_secs(30);
/// MTG の計算の上限。ログインの記録 ([`logins::LIMIT`]) と同時に読むので、1 回の読み取りは全体で 4 分以内。
const MTG_TIMEOUT: Duration = Duration::from_secs(180);
/// 宛先 1 人あたりの待ちの上限 (Slack が応答しないとき、後の宛先とオーナーが遅れないように)。
/// 行を取る前 (宛先の表などを読む間) と、Slack へ送る間に、それぞれこの上限を付ける。
/// 前で切れたら「送れなかった」、送る間で切れたら「届いたか分からない」と記録し、どちらもオーナーに知らせる。
const PER_RECIPIENT: Duration = Duration::from_secs(30);
/// 土台の止まりの見張り (2-14) の上限。GitHub は全体で [`crate::flow::watch::GITHUB_BUDGET`] まで
const WATCH_TIMEOUT: Duration = Duration::from_secs(90);
/// 担当で絞るための対応 (取引の一覧・担当の一覧) を読む上限。
const OWNERS_TIMEOUT: Duration = Duration::from_secs(30);
/// 今週の見直しの件数 (月曜だけ) を読む上限。
const WEEKLY_TIMEOUT: Duration = Duration::from_secs(60);
/// 同じ会社の別の契約を見分けるための、会社の契約の一覧を読む上限。
/// 過ぎたら読めなかったとして、空の集まりで進める (知らせは止めない)。
const SHARED_TIMEOUT: Duration = Duration::from_secs(30);
/// 媒体の週の数字・求人の一覧が、この日数・時間より古ければ「読めなかった」とする。
const WEEKS_MAX_AGE_DAYS: i64 = 14;
const LISTINGS_MAX_AGE_HOURS: i64 = 48;

/// 知らせの種類。並びが DM の並び。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// 前の知らせが届かなかった宛先 (オーナーにだけ。いちばん先頭に出す)
    Undelivered,
    /// 止まっている土台 (2-14。オーナーにだけ。先頭に出す)
    Watch,
    /// 期限を過ぎた・今日が期限の「やること」 (1-1 の今の一覧)
    Flow,
    /// 今日の MTG
    Mtg,
    /// 応募が急に減った案件 (前に知らせた後で新しく入ったものだけ)
    Drops,
    /// 媒体にログインできなくなった会社 (増えた・直った・対象から外れた会社だけ)
    Logins,
    /// 宛先について (試しの見本・今日送らなかった宛先)
    Recipients,
}
impl Kind {
    /// 記録 (`seen`) の鍵。変えると、前に知らせたものを忘れる。
    fn key(self) -> &'static str {
        match self {
            Kind::Undelivered => "undelivered",
            Kind::Watch => "watch",
            Kind::Flow => "flow",
            Kind::Mtg => "mtg",
            Kind::Drops => "drops",
            Kind::Logins => "logins",
            Kind::Recipients => "recipients",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Kind::Undelivered => "知らせが届かなかった人",
            Kind::Watch => "裏の処理で止まっているもの",
            Kind::Flow => "やること",
            Kind::Mtg => "今日の MTG",
            Kind::Drops => "応募が急に減った案件",
            Kind::Logins => "媒体にログインできない会社",
            Kind::Recipients => "宛先について",
        }
    }
    /// その人に出してよいか。ログインの知らせと宛先については、オーナー本人にだけ出す (オーナーの決定)。
    fn for_role(self, role: Role) -> bool {
        match self {
            Kind::Undelivered | Kind::Watch | Kind::Logins | Kind::Recipients => {
                role == Role::Owner
            }
            Kind::Flow | Kind::Mtg | Kind::Drops => true,
        }
    }
}

/// 宛先の立場。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    /// オーナー本人。全部を出す (ログインの知らせも)。
    Owner,
    /// 担当。自分が `consultant` の案件だけ。
    Cs,
    /// マネージャー。自分と、自分がユニット長のユニットの人の案件だけ (D143)。
    Manager,
}
impl Role {
    /// 設定に書く名前。
    fn label(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Cs => "cs",
            Role::Manager => "manager",
        }
    }
}

/// `NOTICE_DM_RECIPIENTS` の 1 人。
#[derive(Clone, Debug, PartialEq, Eq)]
struct Recipient {
    email: String,
    role: Role,
    /// 知らせのリンク先の画面を見られる人か (`CONSULTING_TESTER_EMAILS`)。
    /// 見られない人には送らない (押しても断られるだけ)。
    can_view: bool,
}

/// メールアドレスの形か (中の値は見ない。宛先の表で Slack の ID が 1 つに決まることが本番の確かめ)。
/// Slack の文や URL の形を壊す文字 (< > & " ' \ と制御文字) を含むものは、書き間違いとして受け付けない。
fn is_mail(s: &str) -> bool {
    let mut parts = s.split('@');
    matches!((parts.next(), parts.next(), parts.next()), (Some(l), Some(d), None)
        if !l.is_empty() && !d.is_empty())
        && s.len() <= 254
        && !s.chars().any(|c| {
            c.is_whitespace()
                || c.is_control()
                || matches!(c, '<' | '>' | '&' | '"' | '\'' | '\\' | '/')
        })
}

/// `メール:役割` をカンマで並べた設定を読む。読めないときは理由 (値は入れない)。
/// 形が 1 つでも違うときは、呼んだ側が「オーナーだけ」に倒す (広く送る側に倒さない)。
fn parse_recipients(text: &str, owner: &str) -> Result<Vec<Recipient>, &'static str> {
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut out: Vec<Recipient> = Vec::new();
    for entry in text.split(',') {
        let Some((mail, role)) = entry.trim().split_once(':') else {
            return Err("メールと役割が「:」で分かれていない");
        };
        let email = mail.trim().to_lowercase();
        let role = match role.trim().to_ascii_lowercase().as_str() {
            "cs" => Role::Cs,
            "manager" => Role::Manager,
            _ => return Err("役割が cs か manager でない"),
        };
        // アドレスの形・オーナーの重複・同じ人の重複は、書き間違いとして扱う。
        if !is_mail(&email) || email == owner {
            return Err("メールアドレスの形が違う");
        }
        if out.iter().any(|r| r.email == email) {
            return Err("同じ人が 2 回出てきた");
        }
        out.push(Recipient {
            email,
            role,
            // 画面を見られる人かは、設定を読む側が入れる。
            can_view: false,
        });
    }
    Ok(out)
}

/// 1 種類の計算の結果。
#[derive(Clone, Debug, PartialEq)]
enum Read {
    /// まだ計算が終わっていない。
    Wait,
    /// 読めなかった・古すぎる。そのまま出す 1 文 ([`message::not_shown`])。
    Unread(String),
    /// 毎日そのまま並べる。
    Daily {
        items: Vec<String>,
        /// 見出しに添える 1 行 (いつの記録か、など)。
        about: String,
        gaps: Vec<String>,
        /// 0 件でも書くこと。
        notes: Vec<String>,
        /// 項目の後ろに出す 1 行 (並べる数の上限で切らない)。
        rest: Vec<String>,
        /// 0 件でも、読めなかったことを知らせる (0 件と言い切れない)。
        uncertain: bool,
        path: String,
        /// 初めての日と、そのあとは週 1 回だけ並べる項目 (鍵 → 1 行)。
        weekly: BTreeMap<String, String>,
    },
    /// 前に知らせた後で新しく入ったものだけを並べる (番号 → 1 行と前の契約の番号)。
    Listed {
        now: BTreeMap<String, message::Listed>,
        path: String,
    },
    /// 媒体ごとのログインの状態。前と比べて変わった会社だけを並べる。
    Logins(Vec<logins::Media>),
    /// そのまま 1 つの欄として並べる文 (宛先について)。
    Plain(Vec<String>),
}

/// 誰に何を出すか。
struct Audience {
    role: Role,
    /// この取引だけを出す (None なら全部)。
    only: Option<HashSet<String>>,
}

/// 1 回の読み取りの結果。宛先ごとに、ここから担当分だけを抜き出して文面にする。
struct Collected {
    /// 応募が急に減った案件の画面の結果。読めなかった・計算中のときは `Err`。
    drops: Result<proactive::ProactiveResponse, Read>,
    /// MTG の画面の結果。
    mtg: Result<mtg_reminder::ReminderAnswer, Read>,
    /// 媒体ごとのログインの状態 (オーナーにだけ出す)。
    logins: Vec<logins::Media>,
    /// 止まっている土台 (2-14。オーナーにだけ出す)。
    watch: Read,
    /// 同じ会社の別の契約を見分けるための、稼働中の契約が 2 つ以上ある会社。
    shared: HashSet<String>,
    /// 取引 ID → コンサル担当の ID。読めなかったら None。
    consultants: Option<BTreeMap<String, String>>,
    /// メール → 担当の ID。読めなかったら None。
    owner_ids: Option<Vec<(String, String)>>,
    /// 今週の見直しで理由のある案件 (月曜だけ読む。中が None なら読めなかった)。
    weekly: Option<Option<weekly_review::Flagged>>,
    /// 確かめたユニットの所属。`manager` の宛先があるときだけ読む。読めなかったら None。
    units: Option<crate::flow::units::Units>,
    /// 所属をまだ読めていないが、後の回で読めるかもしれない (マネージャーには、読めてから送る)。
    units_later: bool,
    /// 営業日の暦。
    cal: BusinessCalendar,
}
impl Collected {
    /// その宛先に出す読み取り結果。ログインの知らせは、オーナー以外の宛先には渡さない
    /// ([`Kind::for_role`] と重ねて守る)。
    /// `flow` は、同じ 1 通に入れる「やること」の欄 (同じ用件を 2 回出さないために見る)。
    fn reads(
        &self,
        day: NaiveDate,
        now: DateTime<Utc>,
        who: &Audience,
        flow: Option<&flow_section::Section>,
    ) -> Vec<(Kind, Read)> {
        let none = HashSet::new();
        let (prep, named) = flow.map_or((&none, &none), |f| (&f.prep, &f.quiet));
        let drops = match &self.drops {
            Ok(r) => told_by_flow(
                read_drops(&drops_for(r, who.only.as_ref()), day, now, &self.shared),
                named,
            ),
            Err(read) => read.clone(),
        };
        let mtg = match &self.mtg {
            Ok(a) => {
                let read = read_mtg(
                    &mtg_for(a, who.only.as_ref()),
                    day,
                    &self.shared,
                    prep,
                    &self.cal,
                );
                // 担当の画面は、ログインした自分の担当だけを開く。
                if who.role == Role::Cs {
                    own_links(read)
                } else {
                    read
                }
            }
            Err(read) => read.clone(),
        };
        let mut out = vec![(Kind::Mtg, mtg), (Kind::Drops, drops)];
        if who.role == Role::Owner {
            out.insert(0, (Kind::Watch, self.watch.clone()));
            out.push((Kind::Logins, Read::Logins(self.logins.clone())));
        }
        out
    }

    /// その宛先に出す読み取り結果に、「やること」の欄を足す (2-1)。先頭か、「止まっているもの」の次。
    fn reads_for(
        &self,
        day: NaiveDate,
        now: DateTime<Utc>,
        who: &Audience,
        email: &str,
    ) -> Vec<(Kind, Read)> {
        let flow = flow_section::read(
            day,
            now,
            who,
            email,
            self.weekly.as_ref(),
            self.units.as_ref(),
            &self.in_mtg(day, who),
        );
        let mut out = self.reads(day, now, who, flow.as_ref());
        if let Some(flow) = flow {
            // 所属を読めなかったことは、「やること」の欄に書いてある
            add_flow(&mut out, (Kind::Flow, flow.read));
        } else if who.role == Role::Manager && self.units.is_none() {
            own_deals_only(&mut out);
        }
        if who.role == Role::Manager {
            let scope = self.scope_of(who);
            out = out
                .into_iter()
                .map(|(kind, read)| (kind, scoped_links(read, &scope)))
                .collect();
        }
        out
    }

    /// 「今日の MTG」の欄に出るもの (「やること」の欄から外す)。オーナーの「やること」は件数だけで、
    /// 画面と同じ数え方なので外さない (D142)。
    fn in_mtg(&self, day: NaiveDate, who: &Audience) -> message::InMtg {
        match &self.mtg {
            Ok(a) if who.role != Role::Owner => {
                message::in_mtg(&mtg_for(a, who.only.as_ref()), day)
            }
            _ => message::InMtg::default(),
        }
    }

    /// その宛先が見る担当の ID (`,` 区切り)。画面の `owner=` に渡す。案件を持つ人がいなければ `me`。
    fn scope_of(&self, who: &Audience) -> String {
        let (Some(only), Some(consultants)) = (&who.only, &self.consultants) else {
            return "me".into();
        };
        let ids: BTreeSet<&str> = consultants
            .iter()
            .filter(|(deal, _)| only.contains(*deal))
            .map(|(_, id)| id.as_str())
            .collect();
        if ids.is_empty() {
            return "me".into();
        }
        ids.into_iter().collect::<Vec<_>>().join(",")
    }

    /// その宛先に出す範囲。決められなければ理由 (値は入れない)。
    fn who(&self, role: Role, email: &str) -> Result<Audience, &'static str> {
        if role == Role::Owner {
            return Ok(Audience { role, only: None });
        }
        let (Some(consultants), Some(owners)) = (&self.consultants, &self.owner_ids) else {
            return Err(OWNERS_UNREAD);
        };
        // 担当が分からない取引は入れない (広く出す側に倒さない)。
        let deals_of = |ids: &[&str]| -> Option<HashSet<String>> {
            Some(
                consultants
                    .iter()
                    .filter(|(_, c)| ids.contains(&c.as_str()))
                    .map(|(deal, _)| deal.clone())
                    .collect(),
            )
        };
        if role == Role::Manager {
            if self.units.is_none() && self.units_later {
                return Err(UNITS_UNREAD);
            }
            // 自分と、自分がユニット長のユニットの人 (確かめた所属だけ)。読めない日は自分だけ (D143)。
            let mut mails = vec![email];
            if let Some(units) = &self.units {
                mails.extend(units.people_of_lead(email));
            }
            let ids: Vec<&str> = owners
                .iter()
                .filter(|(mail, _)| mails.iter().any(|m| mail.eq_ignore_ascii_case(m.trim())))
                .map(|(_, id)| id.as_str())
                .collect();
            return Ok(Audience {
                role,
                only: deals_of(&ids),
            });
        }
        let same: Vec<&str> = owners
            .iter()
            .filter(|(mail, _)| mail.eq_ignore_ascii_case(email))
            .map(|(_, id)| id.as_str())
            .collect();
        // 同じメールの担当が複数あるとき (古い・使われていない記録が残っているとき) は、
        // 案件を持っている方を優先する。決まらなければ送らない。
        let id = match same.as_slice() {
            [] => return Err("担当が見つからない"),
            [one] => *one,
            many => {
                let used: Vec<&&str> = many
                    .iter()
                    .filter(|id| consultants.values().any(|c| c.as_str() == **id))
                    .collect();
                match used.as_slice() {
                    [one] => **one,
                    _ => return Err("担当が 1 つに決まらない"),
                }
            }
        };
        Ok(Audience {
            role,
            only: deals_of(&[id]),
        })
    }
}

/// 後の回で読めるかもしれない理由 (その宛先だけ、後の回で送り直す)。
const OWNERS_UNREAD: &str = "担当の一覧を読めなかった";
const UNITS_UNREAD: &str = "ユニットの所属を読めなかった";

/// 応募が急に減った案件の画面の結果から、担当分の案件だけを抜き出す
/// (`only` が None なら全部 = 宛先が無ければ今と同じ)。知らせと、担当で絞った画面が使う。
pub(super) fn drops_for(
    r: &proactive::ProactiveResponse,
    only: Option<&HashSet<String>>,
) -> proactive::ProactiveResponse {
    let Some(only) = only else {
        return r.clone();
    };
    let items = |v: &[proactive::ProactiveItem]| -> Vec<proactive::ProactiveItem> {
        v.iter()
            .filter(|i| only.contains(&i.deal_id))
            .cloned()
            .collect()
    };
    proactive::ProactiveResponse {
        open: r
            .open
            .iter()
            .filter_map(|o| {
                let items = items(&o.items);
                (!items.is_empty()).then(|| proactive::ProactiveOwner {
                    name: o.name.clone(),
                    items,
                })
            })
            .collect(),
        acted: items(&r.acted),
        expiring: items(&r.expiring),
        long: items(&r.long),
        expired: r
            .expired
            .iter()
            .filter(|e| only.contains(&e.deal_id))
            .cloned()
            .collect(),
        few: r
            .few
            .iter()
            .filter(|f| only.contains(&f.deal_id))
            .cloned()
            .collect(),
        ..r.clone()
    }
}

/// 練習の取引を、知らせの数と行から外す
fn without_practice_drops(r: &proactive::ProactiveResponse) -> proactive::ProactiveResponse {
    let practice = exclude::ids();
    if practice.is_empty() {
        return r.clone();
    }
    let items = (r.open.iter().flat_map(|o| &o.items))
        .chain(&r.acted)
        .chain(&r.expiring)
        .chain(&r.long)
        .map(|i| &i.deal_id);
    let keep = (items.chain(r.expired.iter().map(|e| &e.deal_id)))
        .chain(r.few.iter().map(|f| &f.deal_id))
        .filter(|id| !practice.contains(*id))
        .cloned()
        .collect();
    drops_for(r, Some(&keep))
}

fn without_practice_mtg(mut a: mtg_reminder::ReminderAnswer) -> mtg_reminder::ReminderAnswer {
    a.cards.retain(|c| !exclude::is_out(&c.deal_id));
    a.unknown_deals.retain(|d| !exclude::is_out(&d.deal_id));
    a.later_deals.retain(|d| !exclude::is_out(&d.deal_id));
    a
}

/// MTG の画面の結果から、担当分の案件だけを抜き出す (`only` が None なら全部 = 宛先が無ければ今と同じ)。
fn mtg_for(
    a: &mtg_reminder::ReminderAnswer,
    only: Option<&HashSet<String>>,
) -> mtg_reminder::ReminderAnswer {
    let Some(only) = only else {
        return a.clone();
    };
    mtg_reminder::ReminderAnswer {
        cards: a
            .cards
            .iter()
            .filter(|c| only.contains(&c.deal_id))
            .cloned()
            .collect(),
        unknown_deals: a
            .unknown_deals
            .iter()
            .filter(|d| only.contains(&d.deal_id))
            .cloned()
            .collect(),
        later_deals: a
            .later_deals
            .iter()
            .filter(|d| only.contains(&d.deal_id))
            .cloned()
            .collect(),
        // どの案件か分からない Zoom の予定は、だれのものか分からないので出さない。
        unlinked_zoom: Vec::new(),
        // 読めなかったもの。人の名前が入る行 (Zoom の予定の失敗) は、名前を落として残す。
        // 消すと、その担当は「今日は MTG が無い」と読む (0 件とは書かない)。
        gaps: a
            .gaps
            .iter()
            .map(|g| mtg_reminder::Gap {
                what: if g.what.contains('（') {
                    "Zoom の予定の一部".to_string()
                } else {
                    g.what.clone()
                },
                plans: g.plans,
            })
            .collect(),
        ..a.clone()
    }
}

/// 所属を読めず、自分の案件だけにしたことを、MTG の欄に書く (「やること」の欄が無いとき)。
fn own_deals_only(reads: &mut [(Kind, Read)]) {
    for (kind, read) in reads {
        if let (
            Kind::Mtg,
            Read::Daily {
                gaps, uncertain, ..
            },
        ) = (kind, read)
        {
            gaps.push("ユニットの所属（自分の案件だけを出しています）".into());
            *uncertain = true;
        }
    }
}

/// MTG の欄のリンクを `owner=me` に直す (担当的画面は、ログインした自分の担当だけを開く)。
fn own_links(read: Read) -> Read {
    match read {
        Read::Daily {
            items,
            about,
            gaps,
            notes,
            rest,
            uncertain,
            path,
            weekly,
        } => Read::Daily {
            items: items.iter().map(|l| own_link(l)).collect(),
            about,
            gaps,
            notes,
            rest: rest.iter().map(|l| own_link(l)).collect(),
            uncertain,
            path: own_link(&path),
            weekly,
        },
        other => other,
    }
}
fn own_link(text: &str) -> String {
    const KEY: &str = "/app/mtg-reminder?owner=";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(KEY) {
        let (head, tail) = rest.split_at(at + KEY.len());
        let end = tail.find(['&', '|', '>']).unwrap_or(tail.len());
        out.push_str(head);
        out.push_str("me");
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// マネージャーのリンクの先を、その人が見る担当の分だけの画面にする (全員分の画面を開かせない)。
/// 会社ごとの「確かめる」は、もともとその案件の担当の画面を開くので変えない。
fn scoped_links(read: Read, scope: &str) -> Read {
    let to = |text: &str| text.replace("owner=all", &format!("owner={scope}"));
    match read {
        Read::Daily {
            items,
            about,
            gaps,
            notes,
            rest,
            uncertain,
            path,
            weekly,
        } => Read::Daily {
            items: items.iter().map(|l| to(l)).collect(),
            about,
            gaps,
            notes,
            rest: rest.iter().map(|l| to(l)).collect(),
            uncertain,
            path: to(&path),
            weekly,
        },
        Read::Listed { now, path } => Read::Listed {
            now,
            path: format!("{path}?owner={scope}"),
        },
        other => other,
    }
}

/// 同じ 1 通の「やること」に名前が出ている案件は、「応募が急に減った案件」に並べない (知らせたことにはする)。
fn told_by_flow(read: Read, named: &HashSet<String>) -> Read {
    match read {
        Read::Listed { mut now, path } => {
            for (deal, item) in &mut now {
                item.told = named.contains(deal);
            }
            Read::Listed { now, path }
        }
        other => other,
    }
}

/// 「やること」の欄を足す。先頭か、「止まっているもの」(2-14、止まっている日だけ文面に出る) の次。
fn add_flow(reads: &mut Vec<(Kind, Read)>, flow: (Kind, Read)) {
    let at = usize::from(reads.first().is_some_and(|(k, _)| *k == Kind::Watch));
    reads.insert(at, flow);
}

/// 試しの見本の 1 行 (件数と案件の数だけ。取引名は出さない)。
fn preview_line(email: &str, role: Role, reads: &[(Kind, Read)], would_send: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (kind, read) in reads {
        let name = match kind {
            Kind::Flow => "やること",
            Kind::Mtg => "今日の MTG",
            Kind::Drops => "応募が急に減った案件",
            _ => continue,
        };
        parts.push(match read {
            Read::Daily { about, .. } => format!("{name} {about}"),
            Read::Listed { now, .. } => format!("{name} {} 件", now.len()),
            Read::Wait => format!("{name} は計算が終わっていません"),
            Read::Unread(_) => format!("{name} は出せません"),
            _ => continue,
        });
    }
    let tail = if would_send {
        "1 通届きます。"
    } else {
        "今日は届くものがありません。"
    };
    let parts = if parts.is_empty() {
        "読めるものがありません".to_string()
    } else {
        parts.join("・")
    };
    format!("• {email}（{}）: {parts}。{tail}", role.label())
}

struct Config {
    owner: String,
    time: NaiveTime,
    token: String,
    api: String,
    app_url: String,
    /// オーナー以外に送る宛先 (既定は空)。
    recipients: Vec<Recipient>,
    /// 宛先には送らず、オーナーに「こう届く」と知らせるだけにする。
    dry_run: bool,
    /// 宛先の設定が読めなかった (オーナーだけに送る)。
    recipients_broken: bool,
    /// 試しの設定が `1` でも `0` でも空でもなかった (宛先には送らない)。
    dry_run_broken: bool,
}
impl Config {
    /// 動かさないとき `Ok(None)`、設定がおかしいとき `Err` (理由に値を入れない)。
    fn from_lookup(
        get: impl Fn(&str) -> Option<String>,
        testers: &ConsultingTesters,
    ) -> Result<Option<Self>, String> {
        let text = |k: &str| {
            get(k)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        if text(ENABLED).as_deref() != Some("1") {
            return Ok(None);
        }
        let owner = text(OWNER)
            .ok_or(format!("{OWNER} が未設定"))?
            .to_lowercase();
        if !testers.contains(&owner) {
            return Err(format!(
                "{OWNER} の人が {} の一覧に無い (宛先は 1 人だけ書く)",
                crate::auth::consulting_testers::ENV
            ));
        }
        let time = text(TIME).unwrap_or_else(|| DEFAULT_TIME.into());
        let time = NaiveTime::parse_from_str(&time, "%H:%M")
            .ok()
            // 前の用意と送る時間が、日をまたがない範囲だけ。
            .filter(|t| (6..22).contains(&chrono::Timelike::hour(t)))
            .ok_or(format!("{TIME} が 06:00〜21:59 の時刻でない"))?;
        let token = text(TOKEN)
            .filter(|t| t.starts_with("xoxb-"))
            .ok_or(format!("{TOKEN} が無いか、Bot の鍵の形でない"))?;
        // 宛先の設定が読めないときは、広く送る側に倒さず、オーナーだけにする (値はログに出さない)。
        let (mut recipients, recipients_broken) = match text(RECIPIENTS) {
            None => (Vec::new(), false),
            Some(v) => {
                match parse_recipients(&v, &owner) {
                    Ok(r) => (r, false),
                    Err(e) => {
                        tracing::error!("知らせの DM: {RECIPIENTS} が読めないため、オーナーだけに送ります ({e})");
                        (Vec::new(), true)
                    }
                }
            }
        };
        // 試しの設定は、空か `0` のときだけ本当に送り、`1` が試し。`true`・`on`・`yes` などは
        // 試しのつもりが本物になりうるので、宛先を 0 人にして、オーナーに 1 行出す。
        let (dry_run, dry_run_broken) = match text(DRY_RUN).as_deref() {
            None | Some("0") => (false, false),
            Some("1") => (true, false),
            Some(_) => {
                tracing::error!(
                    "知らせの DM: {DRY_RUN} が 1 でも 0 でもないため、宛先には送りません"
                );
                (false, true)
            }
        };
        if dry_run_broken {
            recipients.clear();
        }
        for r in &mut recipients {
            r.can_view = testers.contains(&r.email);
        }
        Ok(Some(Self {
            owner,
            time,
            token,
            api: slack_bot::SLACK_API.into(),
            app_url: app_url_from(&get),
            recipients,
            dry_run,
            recipients_broken,
            dry_run_broken,
        }))
    }
}

/// 担当で絞るための対応 (取引 → 担当・メール → 担当) を読む必要があるか。
/// `cs` の宛先がいなければ読まない (宛先が 0 人のときは、読む計算を一切増やさない)。
fn needs_consultants(recipients: &[Recipient]) -> bool {
    recipients.iter().any(|r| r.role != Role::Owner)
}

/// 「止めた」を残してよいか。本番 (Render) で動かしているときだけ。
/// 手元や試しのプロセスが本番の DB につながっても、本番が止まったことにならないようにする。
fn records_stopped(configured: bool, on_render: bool) -> bool {
    !configured && on_render
}

/// 起動時に呼ぶ。設定がそろっていなければ何もしない。
pub(super) fn start_worker(service: &Arc<JobReadService>, testers: &ConsultingTesters) {
    let env = |k: &str| std::env::var(k).ok();
    let cfg = match Config::from_lookup(env, testers) {
        Ok(Some(c)) => c,
        Ok(None) => {
            // 動かしていたのを止めたときだけ、止めた時刻を残す (止めていた日を「送れなかった日」に数えない)。
            // 手元や試しのプロセスは、本番の DB につながっても書かない (設定が無い: `configured` は false)。
            if records_stopped(false, crate::config::is_production_env()) {
                if let Some(audit) = service.audit.clone() {
                    tokio::spawn(async move {
                        if let Err(e) = store::switch(&audit, None, Utc::now()).await {
                            tracing::warn!(error = %e, "知らせの DM: 止めたことを記録できませんでした");
                        }
                    });
                }
            }
            return;
        }
        Err(e) => {
            tracing::error!("知らせの DM: {e}ため動かしません");
            broken(TASK);
            return;
        }
    };
    let Some(audit) = service.audit.clone() else {
        tracing::error!("知らせの DM: 監査 DB につながらず、送った記録を残せないため動かしません");
        broken(TASK);
        return;
    };
    let sheet = env(ROUTING_SHEET)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("{ROUTING_SHEET} が未設定"))
        .and_then(crate::db::sheets_client::SheetsClient::from_env_for);
    let sheet: Arc<dyn SheetSource> = match sheet {
        Ok(s) => Arc::new(s),
        Err(e) => {
            tracing::error!(error = %e, "知らせの DM: 宛先の表を開けないため動かしません");
            broken(TASK);
            return;
        }
    };
    // 読み取りは、画面の操作の後ろに並ぶ。
    let mut reader = JobReadService::clone(service);
    reader.hs = service.hs.background();
    tracing::info!(time = %cfg.time, "知らせの DM: 営業日に送ります");
    let mut worker = Worker::new(cfg, audit, sheet);
    tokio::spawn(async move {
        loop {
            worker.tick(&reader, Utc::now()).await;
            tokio::time::sleep(POLL).await;
        }
    });
}

/// 今日の行を、ほかの起動が取っていた。
const TAKEN: &str = "taken";
/// 宛先だけがまだ送れていない (オーナーの分は済んでいる)。後の回で、その宛先だけをやり直す。
const LATER: &str = "宛先にまだ送れていない人がいます";
/// 行を取る前に時間切れになり、「送れなかった」と記録した (今日はもう送らない)。
const TIMED_OUT: &str = "timed_out";

/// 送る前の準備の結果。
enum Prepared {
    /// 知らせることが無い (見たものだけ残す)
    Quiet(store::Seen),
    /// 送る (Slack の ID が 1 つに決まらなければ `person` は None)
    Send {
        text: message::Text,
        seen: store::Seen,
        person: Option<String>,
    },
}
/// 管理者の口に出す名前。
const TASK: &str = "job_copy.notice_dm";
/// 管理者の画面に出す、知らせが届かなかった宛先の名前。
const TASK_RECIPIENTS: &str = crate::flow::watch::NOTICE_RECIPIENTS;
/// オーナーの行の `seen` に残す、宛先ごとの状態の鍵 ([`TOLD`] か [`WAITING`])。
const ROSTER: &str = "recipients";
/// 送れなかったことを、その日のオーナーの知らせに書いた。
const TOLD: &str = "told";
/// まだ書いていない (後の回で送れなければ、次の知らせに書く)。
const WAITING: &str = "waiting";
/// 続けてこの日数届かなければ「止まっている」と出す。
const STUCK_DAYS: u32 = 2;
/// 動かす設定なのに、始められなかった。
fn broken(task: &'static str) {
    crate::bg_retry::report(task, 1, 1, Some(Utc::now()), None);
}

/// 宛先 1 人の、今日の行の状態。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    /// これから送ってよい。
    Send,
    /// ほかの起動が送っている。
    Wait,
    /// もう済んでいる (送り直さない)。
    Done,
}

/// 今どうするか。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    /// 計算だけ始めておく。
    Warmup,
    /// 送る。`last_call` なら、終わっていない計算を待たない。
    Send {
        last_call: bool,
    },
    /// 送る時間を過ぎた。
    Missed,
}
/// 日本時間の今日と、今どうするか。
fn phase(now: DateTime<Utc>, at: NaiveTime, cal: &BusinessCalendar) -> (NaiveDate, Phase) {
    let jst = (now + Span::hours(9)).naive_utc();
    let day = jst.date();
    if !cal.is_business_day(day) {
        return (day, Phase::Idle);
    }
    let min = (jst - day.and_time(at)).num_seconds().div_euclid(60);
    let phase = match min {
        m if m < -WARMUP_MIN => Phase::Idle,
        m if m < 0 => Phase::Warmup,
        m if m < WINDOW_MIN => Phase::Send {
            last_call: m >= WAIT_MIN,
        },
        _ => Phase::Missed,
    };
    (day, phase)
}

struct Worker {
    cfg: Config,
    audit: AuditDb,
    sheet: Arc<dyn SheetSource>,
    http: reqwest::Client,
    /// この起動の印。自分が取った行かを見分ける。
    claim: String,
    /// 動かし始めたことを残したか。
    switched: bool,
    /// 今日の分が済んだ日。
    done: Option<NaiveDate>,
    retry_wait: Duration,
    /// この起動で、行を取った (送った・送ろうとした) 宛先。記録だけが失敗しても送り直さない。
    attempted: BTreeSet<(NaiveDate, String)>,
    /// 送った結果をまだ記録できていない宛先 (状態, メモ)。次の回で記録だけをやり直す。
    unsettled: BTreeMap<(NaiveDate, String), (&'static str, String)>,
    /// 送らないと決めた宛先 (担当が見つからない・画面を見られない)。同じ日に何度も読み直さない。
    skipped: BTreeSet<(NaiveDate, String)>,
    /// オーナーに送り終え、まだ送れていない宛先がいる日の、読み終えたもの。後の回はこれを使い、
    /// 読めなかった担当の一覧と所属だけを読み直す (重い計算を 1 分ごとに繰り返さない)。
    held: Option<(NaiveDate, Collected)>,
    /// この起動が、送る時間に動いていた日。昼に宛先を足して起動した日は入らない。
    in_window: Option<NaiveDate>,
    /// オーナーの行に残す宛先ごとの状態 ([`ROSTER`])。
    roster: BTreeMap<String, String>,
    /// 宛先 1 人あたりの待ちの上限 ([`PER_RECIPIENT`]。試験では短くする)。
    per_recipient: Duration,
    /// 状態を書く名前 ([`TASK`]・[`TASK_RECIPIENTS`])。状態の表はプロセスに 1 つなので、
    /// 並んで走る試験どうしで書き換え合わないよう、試験では Worker ごとに変える。
    task: &'static str,
    task_recipients: &'static str,
    /// 営業日の暦 (使う回に読み直す。試験では土日だけ)。
    cal: BusinessCalendar,
}

impl Worker {
    fn new(cfg: Config, audit: AuditDb, sheet: Arc<dyn SheetSource>) -> Self {
        Self {
            cfg,
            audit,
            sheet,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            claim: crate::audit::new_uuid(),
            switched: false,
            done: None,
            retry_wait: Duration::from_secs(5),
            attempted: BTreeSet::new(),
            unsettled: BTreeMap::new(),
            skipped: BTreeSet::new(),
            held: None,
            in_window: None,
            roster: BTreeMap::new(),
            per_recipient: PER_RECIPIENT,
            task: TASK,
            task_recipients: TASK_RECIPIENTS,
            cal: BusinessCalendar::default(),
        }
    }

    async fn tick(&mut self, service: &JobReadService, now: DateTime<Utc>) {
        let (day, weekday) = phase(now, self.cfg.time, &BusinessCalendar::default());
        let busy = weekday != Phase::Idle && self.done != Some(day);
        // 休みの表は、使う回だけ読む (監査 DB の SELECT。FlowState が 60 秒覚える)。
        if !self.switched || busy {
            self.cal = FlowState::global().calendar(Some(&self.audit)).await;
        }
        if busy && !self.cal.is_business_day(day) {
            // 祝日・年末年始は送らない。その日はもう見ない。
            self.done = Some(day);
        }
        let (_, phase) = phase(now, self.cfg.time, &self.cal);
        if matches!(phase, Phase::Send { .. }) {
            self.in_window = Some(day);
        }
        if !self.switched {
            match store::switch(&self.audit, Some(&self.cfg.owner), now).await {
                Ok(()) => {
                    self.switched = true;
                    if phase != Phase::Missed {
                        self.report(day, now).await;
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "知らせの DM: 動かし始めたことを記録できませんでした")
                }
            }
        }
        // 送ったのに記録できなかった宛先は、記録だけをやり直す (送り直さない)。
        if phase != Phase::Idle {
            self.settle_pending(day).await;
        }
        if self.done == Some(day) {
            return;
        }
        match phase {
            Phase::Idle => {}
            Phase::Warmup => {
                let _ = tokio::time::timeout(DROPS_TIMEOUT, proactive::current(service)).await;
            }
            Phase::Missed => {
                self.held = None;
                // 送りかけで止まった行があれば、ここで残す。送れなかった宛先も記録に残す。
                if self.open(day, now).await.is_ok() {
                    self.record_missed(day, now).await;
                    self.done = Some(day);
                    self.report(day + Span::days(1), now).await;
                }
            }
            Phase::Send { last_call } => {
                match self.open(day, now).await {
                    Ok(true) => {}
                    // 今日の分はもう済んでいる・ほかの起動が送っている。
                    Ok(false) => {
                        if self.done == Some(day) {
                            self.report(day + Span::days(1), now).await;
                        }
                        return;
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "知らせの DM: 送った記録を読めないため、まだ送りません");
                        return;
                    }
                }
                let _task = crate::mem_watch::task("job_copy.notice_dm");
                let narrow = needs_consultants(&self.cfg.recipients);
                let held = self.held.take().filter(|(d, _)| *d == day);
                let mut got = match held {
                    Some((_, mut got)) => {
                        if got.consultants.is_none() || got.owner_ids.is_none() {
                            (got.consultants, got.owner_ids) = read_consultants(service).await;
                        }
                        got
                    }
                    None => {
                        match collect(service, &self.audit, day, now, last_call, narrow, &self.cal)
                            .await
                        {
                            Some(got) => got,
                            None => return,
                        }
                    }
                };
                let managers = self.cfg.recipients.iter().any(|r| r.role == Role::Manager);
                if managers && got.units.is_none() {
                    got.units = flow_section::read_units(self.audit.clone(), now).await;
                }
                // 見張り役が動いていなければ、待っても読めない。待つのは MTG の計算と同じ時間まで。
                got.units_later = !last_call && flow_section::watching();
                self.round(day, now, got).await;
            }
        }
    }

    /// 1 回送り、終わったか・後の回でやり直すかを決める。
    async fn round(&mut self, day: NaiveDate, now: DateTime<Utc>, got: Collected) {
        match self.deliver_all(day, now, &got).await {
            // ほかの起動が送っている。結果は次の回に見る。
            Ok(TAKEN) => {}
            Ok(status) => {
                tracing::info!(%day, status, "知らせの DM: 今日の分を終えました");
                self.done = Some(day);
                self.report(day + Span::days(1), now).await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "知らせの DM: まだ送れていません (1 分後にやり直します)");
                if e == LATER {
                    self.held = Some((day, got));
                }
            }
        }
    }

    /// 送った結果を記録できていない宛先の、記録だけをやり直す。
    async fn settle_pending(&mut self, day: NaiveDate) {
        let pending: Vec<_> = self
            .unsettled
            .keys()
            .filter(|(d, _)| *d == day)
            .cloned()
            .collect();
        for key in pending {
            let Some((status, note)) = self.unsettled.get(&key).cloned() else {
                continue;
            };
            let to = key.1.clone();
            if let Err(e) = store::finish(
                &self.audit,
                key.0,
                &to,
                &self.claim,
                status,
                &note,
                Utc::now(),
            )
            .await
            {
                tracing::warn!(error = %e, "知らせの DM: 送った結果をまだ記録できません (送り直しません)");
            } else {
                self.unsettled.remove(&key);
            }
        }
    }

    /// 送る時間が終わったのに送れなかった宛先を、記録に残す (次の知らせで本人に知らせる)。
    /// 試しの宛先・送らないと決めた宛先には残さない。オーナーは今と同じ (行の無い日は数える)。
    /// 送る時間に動いていなかった起動では、朝の宛先 (オーナーの行に残したもの) だけを書く
    /// (昼に足した宛先を「送れなかった」としない)。
    async fn record_missed(&mut self, day: NaiveDate, now: DateTime<Utc>) {
        if self.cfg.dry_run || self.cfg.recipients.is_empty() {
            return;
        }
        let morning = if self.in_window == Some(day) {
            None
        } else {
            match store::roster(&self.audit, day, &self.cfg.owner).await {
                Ok(r) => Some(r),
                Err(e) => {
                    tracing::warn!(error = %e, "知らせの DM: 朝の宛先を読めませんでした");
                    return;
                }
            }
        };
        for r in self.cfg.recipients.clone() {
            if !r.can_view || self.skipped.contains(&(day, r.email.clone())) {
                continue;
            }
            if morning.as_ref().is_some_and(|m| !m.contains_key(&r.email)) {
                continue;
            }
            let seen = BTreeMap::new();
            match store::claim(
                &self.audit,
                day,
                &r.email,
                &self.claim,
                store::FAILED,
                &seen,
                now,
            )
            .await
            {
                Ok(true) => {
                    self.attempted.insert((day, r.email.clone()));
                    tracing::error!("知らせの DM: 送る時間が終わっても送れなかった宛先があります");
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "知らせの DM: 送れなかった宛先を記録できませんでした")
                }
            }
        }
    }

    /// その日の送る時間の終わり。
    fn end(&self, day: NaiveDate) -> DateTime<Utc> {
        day.and_time(self.cfg.time).and_utc() - Span::hours(9) + Span::minutes(WINDOW_MIN)
    }

    /// `until` より前で、最後に届いた後の届いていない日数を、管理者の口に出す。
    async fn report(&self, until: NaiveDate, now: DateTime<Utc>) {
        let b = match store::before(&self.audit, until, &self.cfg.owner, &self.cal, |d| {
            self.end(d)
        })
        .await
        {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "知らせの DM: 送った記録を読めませんでした");
                return;
            }
        };
        let since = b.failed.iter().chain(&b.unsure).min().map(|d| self.end(*d));
        let days = (b.failed.len() + b.unsure.len()) as u32;
        if days > 0 {
            tracing::error!(days, "知らせの DM: 届いていない日があります");
        }
        crate::bg_retry::report(self.task, days, STUCK_DAYS, since, b.sent_at);
        // 知らせが届かなかった宛先 (次のオーナーの知らせが届くまで出す)。
        match self.undelivered(until, now).await {
            Ok(missed) => {
                let since = missed.first().map(|m| self.end(m.day));
                let (people, note) = missed_note(missed);
                crate::bg_retry::report(self.task_recipients, people, 1, since, None);
                crate::bg_retry::describe(self.task_recipients, note);
            }
            Err(e) => {
                tracing::warn!(error = %e, "知らせの DM: 宛先の記録を読めませんでした")
            }
        }
    }

    /// 送る宛先 (担当 → オーナーの順。オーナーの知らせに、宛先のことを書けるように最後に送る)。
    fn targets(&self) -> Vec<Recipient> {
        let mut v = self.cfg.recipients.clone();
        v.push(Recipient {
            email: self.cfg.owner.clone(),
            role: Role::Owner,
            can_view: true,
        });
        v
    }

    /// 今日の分をこれから送ってよいか。送りかけのまま止まった行は、届いたか分からないと残す。
    /// 宛先が複数のときは、1 人でもまだ送っていなければ送ってよい (1 人ずつ行を見るので、2 通にはならない)。
    /// 送らない宛先 (試し・画面を見られない・担当が決められない) と、この起動で送った宛先は済みとみなす。
    async fn open(&mut self, day: NaiveDate, now: DateTime<Utc>) -> Result<bool, String> {
        let mut send = false;
        let mut wait = false;
        for to in self.targets() {
            if to.role != Role::Owner && !self.will_send(day, &to) {
                continue;
            }
            match self.open_one(day, now, &to.email).await? {
                Open::Send => send = true,
                Open::Wait => wait = true,
                Open::Done => {}
            }
        }
        if send {
            return Ok(true);
        }
        if wait {
            // ほかの起動が送っている。結果は次の回に見る。
            return Ok(false);
        }
        self.done = Some(day);
        Ok(false)
    }

    /// その宛先に、今日この起動から送るか。
    fn will_send(&self, day: NaiveDate, to: &Recipient) -> bool {
        to.can_view
            && !self.cfg.dry_run
            && !self.skipped.contains(&(day, to.email.clone()))
            && !self.attempted.contains(&(day, to.email.clone()))
    }

    async fn open_one(&self, day: NaiveDate, now: DateTime<Utc>, to: &str) -> Result<Open, String> {
        // この起動で送った (送ろうとした) 宛先は、記録だけをやり直すので、送り直さない。
        if self.attempted.contains(&(day, to.to_string())) {
            return Ok(Open::Done);
        }
        let Some(row) = store::row(&self.audit, day, to).await? else {
            return Ok(Open::Send);
        };
        if row.status == store::SENDING {
            // 自分が行を取った応答だけ届かなかったとき。まだ送っていない (送ったら `done` になる)。
            if row.claim == self.claim {
                return Ok(Open::Send);
            }
            if now - row.updated_at < Span::minutes(STUCK_MIN) {
                return Ok(Open::Wait);
            }
            store::finish(
                &self.audit,
                day,
                to,
                &row.claim,
                store::UNKNOWN,
                "stopped_while_sending",
                now,
            )
            .await?;
            tracing::error!(%day, "知らせの DM: 送っている途中で止まった記録があります。届いたか分からないため送り直しません");
        }
        Ok(Open::Done)
    }

    /// 1 通にまとめて送る (オーナー 1 人のとき)。`Err` は、まだ送っていない (やり直してよい)。
    /// 本番は [`deliver_all`] を使い、これは「宛先 0 人のときは昔と同じ文面になる」ことを確かめる試験用。
    #[cfg(test)]
    async fn deliver(
        &mut self,
        day: NaiveDate,
        now: DateTime<Utc>,
        reads: &[(Kind, Read)],
    ) -> Result<&'static str, String> {
        let owner = self.cfg.owner.clone();
        self.deliver_one(day, now, &owner, Role::Owner, reads, None)
            .await
    }

    /// 宛先ごとに 1 通ずつ作る。`Err` は、まだ送れていない宛先が残っている (やり直してよい)。
    async fn deliver_all(
        &mut self,
        day: NaiveDate,
        now: DateTime<Utc>,
        got: &Collected,
    ) -> Result<&'static str, String> {
        let mut about: Vec<String> = Vec::new();
        // 今日送れなかったことを、この回のオーナーの知らせに書いた宛先。
        let mut told: BTreeSet<String> = BTreeSet::new();
        let mut any = false;
        let mut retry = false;
        let jst = (self.end(day) + Span::hours(9)).format("%H:%M");
        let later =
            format!("まだ送っていません。{jst} まで送り直し、送れなければ次の知らせに書きます。");
        if self.cfg.recipients_broken {
            about.push(format!(
                "⚠ {RECIPIENTS} が読めなかったため、オーナーだけに送っています。"
            ));
            any = true;
        }
        if self.cfg.dry_run_broken {
            about.push(format!(
                "⚠ {DRY_RUN} が 1 でも 0 でもなかったため、宛先には送っていません。"
            ));
            any = true;
        }
        for r in self.cfg.recipients.clone() {
            if !r.can_view {
                // 画面を見られない人には送らない (リンクを押しても断られる)。
                self.skipped.insert((day, r.email.clone()));
                told.insert(r.email.clone());
                about.push(format!(
                    "• {}（{}）: 画面を見られる人の一覧に無いため、送っていません。",
                    r.email,
                    r.role.label()
                ));
                any = true;
                continue;
            }
            let who = match got.who(r.role, &r.email) {
                Ok(w) => w,
                // 読めなかっただけなら、その宛先だけ後の回でやり直す (混んでいるだけかもしれない)。
                Err(why) if [OWNERS_UNREAD, UNITS_UNREAD].contains(&why) && !self.cfg.dry_run => {
                    retry = true;
                    any = true;
                    about.push(format!(
                        "• {}（{}）: {why}ため、{later}",
                        r.email,
                        r.role.label()
                    ));
                    continue;
                }
                Err(why) => {
                    tracing::error!(
                        role = r.role.label(),
                        "知らせの DM: 宛先の担当が決められないため送りません"
                    );
                    // 担当が見つからない・決まらないときは、設定の問題なので、今日は済みにする。
                    self.skipped.insert((day, r.email.clone()));
                    // オーナーに送った後の回では、もう書けない。行を残し、次の知らせに書く。
                    if store::row(&self.audit, day, &self.cfg.owner)
                        .await?
                        .is_some()
                    {
                        let none = store::Seen::default();
                        store::claim(
                            &self.audit,
                            day,
                            &r.email,
                            &self.claim,
                            store::FAILED,
                            &none,
                            now,
                        )
                        .await?;
                    }
                    told.insert(r.email.clone());
                    about.push(format!(
                        "• {}（{}）: {why}ため、送っていません。",
                        r.email,
                        r.role.label()
                    ));
                    any = true;
                    continue;
                }
            };
            // ユニットの分が届かないマネージャーがいれば、オーナーに知らせる (本人だけでは気づけない)。
            if r.role == Role::Manager {
                let why = match &got.units {
                    None => Some("ユニットの所属を読めないため、本人の案件だけを出しています。"),
                    Some(u) if u.units_of_lead(&r.email).is_empty() => Some(
                        "ユニット長として確かめられていないため、本人の案件だけを出しています（管理画面の「担当の対応表」で確かめると、ユニットの分も届きます）。",
                    ),
                    Some(_) => None,
                };
                if let Some(why) = why {
                    about.push(format!("• {}（{}）: {why}", r.email, r.role.label()));
                    any = true;
                }
            }
            let reads = got.reads_for(day, now, &who, &r.email);
            if self.cfg.dry_run {
                // 試しのときは、宛先には送らない。届くものだけを、オーナーに知らせる。
                let last =
                    store::before(&self.audit, day, &r.email, &self.cal, |d| self.end(d)).await?;
                let would = message::compose(day, r.role, &reads, &last, &self.cfg.app_url)
                    .text
                    .is_some();
                any |= would;
                about.push(preview_line(&r.email, r.role, &reads, would));
                continue;
            }
            // 1 人あたりの待ちに上限を付ける (Slack が応答しないと、後の宛先とオーナーが遅れる)。
            // 上限は行を取る前と送る間に分けて付ける (どちらで切れても、記録に残してオーナーに知らせる)。
            let limit = Some(self.per_recipient);
            let result = self
                .deliver_one(day, now, &r.email, r.role, &reads, limit)
                .await;
            match result {
                Ok(TAKEN) | Ok(store::SENT) | Ok(store::QUIET) => {}
                Ok(TIMED_OUT) => {
                    told.insert(r.email.clone());
                    about.push(format!(
                        "• {}（{}）: 宛先の表などを時間内に読めなかったため、今日の知らせは送れませんでした。",
                        r.email,
                        r.role.label()
                    ));
                    any = true;
                }
                Ok(store::FAILED) => {
                    told.insert(r.email.clone());
                    about.push(format!(
                        "• {}（{}）: 今日の知らせは送れませんでした。",
                        r.email,
                        r.role.label()
                    ));
                    any = true;
                }
                Ok(_) => {
                    told.insert(r.email.clone());
                    about.push(format!(
                        "• {}（{}）: 今日の知らせは、届いたか確かめられませんでした。",
                        r.email,
                        r.role.label()
                    ));
                    any = true;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "知らせの DM: 宛先にまだ送れていません (1 分後にやり直します)");
                    retry = true;
                    // 送った後の記録だけの失敗は、ここに書かない (届いているかもしれない)。
                    if !self.attempted.contains(&(day, r.email.clone())) {
                        about.push(format!(
                            "• {}（{}）: 宛先の表などを読めなかったため、{later}",
                            r.email,
                            r.role.label()
                        ));
                        any = true;
                    }
                }
            }
        }
        let owner = self.cfg.owner.clone();
        // オーナーの分は 1 日 1 通。宛先だけをやり直す回では、もう作らない。
        let key = (day, owner.clone());
        if self.attempted.contains(&key) && !self.unsettled.contains_key(&key) {
            return if retry {
                Err(LATER.into())
            } else {
                Ok(store::SENT)
            };
        }
        // 前の日と、今日の前の回 (オーナーの分を作れなかった回・ほかの起動) で届かなかった宛先。
        let mut missed = self.undelivered(day + Span::days(1), now).await?;
        missed.retain(|m| !m.told && !(m.day == day && told.contains(&m.to)));
        told.extend(missed.iter().filter(|m| m.day == day).map(|m| m.to.clone()));
        self.roster = if self.cfg.dry_run {
            BTreeMap::new()
        } else {
            let state = |to: &String| if told.contains(to) { TOLD } else { WAITING };
            self.cfg
                .recipients
                .iter()
                .map(|r| (r.email.clone(), state(&r.email).to_string()))
                .collect()
        };
        let mut reads = got.reads_for(
            day,
            now,
            &Audience {
                role: Role::Owner,
                only: None,
            },
            &self.cfg.owner,
        );
        if any {
            if self.cfg.dry_run {
                about.insert(
                    0,
                    format!("試し（{DRY_RUN}=1）のため、宛先には送っていません。届くのは次のとおりです。"),
                );
            }
            reads.push((Kind::Recipients, Read::Plain(about)));
        }
        if !missed.is_empty() {
            let lines = by_day(missed)
                .into_iter()
                .map(|((on, why), to)| {
                    let what = match why {
                        store::Why::Failed => "送れませんでした",
                        store::Why::Unknown => "届いたか確かめられませんでした",
                        store::Why::Removed => "送る前に宛先から外したため、送っていません",
                    };
                    format!(
                        "⚠ {} の知らせは、{what}: {}",
                        message::md(on),
                        to.join("・")
                    )
                })
                .collect();
            reads.insert(0, (Kind::Undelivered, Read::Plain(lines)));
        }
        let status = self
            .deliver_one(day, now, &owner, Role::Owner, &reads, None)
            .await?;
        if retry {
            return Err(LATER.into());
        }
        Ok(status)
    }

    /// 最後にオーナーへ届いた日から `until` の前日までに、知らせが届かなかった宛先。
    /// 送ろうとして失敗した人・届いたか分からない人・送る時間のうちに送れなかった人の全部。
    /// 行を作れないまま終わった人も入れる。ただし、まだ送り直している間 (その日の送る時間の終わりより前) は入れない。
    async fn undelivered(
        &self,
        until: NaiveDate,
        now: DateTime<Utc>,
    ) -> Result<Vec<store::Missed>, String> {
        // 宛先の設定を読めないときは、外したのかどうか分からない。
        let known = !self.cfg.recipients_broken && !self.cfg.dry_run_broken;
        let mut missed = store::undelivered(&self.audit, &self.cfg.owner, until, now).await?;
        for m in missed.iter_mut().filter(|m| m.no_row && !m.told) {
            if known && !self.cfg.recipients.iter().any(|r| r.email == m.to) {
                m.why = store::Why::Removed;
            }
        }
        missed.retain(|m| {
            !m.no_row || m.told || m.why == store::Why::Removed || now >= self.end(m.day)
        });
        Ok(missed)
    }

    /// 1 人ぶんを作って送る。`Err` は、まだ送っていない (やり直してよい)。
    ///
    /// `limit` があれば、行を取る前 (前の記録・宛先の表を読む間) と、Slack へ送る間に、それぞれ上限を付ける。
    /// - 行を取る前に切れたら、行を取って「送れなかった」(`failed`、メモ `timeout_before_send`) と記録し、
    ///   [`TIMED_OUT`] を返す (今日はもう送らない。オーナーに知らせる)
    /// - 送る間に切れたら、届いたか分からないので「分からない」(`unknown`、メモ `timeout`) と記録する
    async fn deliver_one(
        &mut self,
        day: NaiveDate,
        now: DateTime<Utc>,
        to: &str,
        role: Role,
        reads: &[(Kind, Read)],
        limit: Option<Duration>,
    ) -> Result<&'static str, String> {
        let key = (day, to.to_string());
        // 送ったのに記録だけできなかったときは、送り直さない。記録だけをやり直す。
        if let Some((status, note)) = self.unsettled.get(&key).cloned() {
            return match store::finish(&self.audit, day, to, &self.claim, status, &note, Utc::now())
                .await
            {
                Ok(()) => {
                    self.unsettled.remove(&key);
                    Ok(status)
                }
                Err(e) => Err(e),
            };
        }
        let prep = self.prepare(day, role, to, reads);
        let prepared = match limit {
            None => Some(prep.await?),
            Some(l) => tokio::time::timeout(l, prep).await.ok().transpose()?,
        };
        let Some(prepared) = prepared else {
            tracing::error!(
                role = role.label(),
                "知らせの DM: 宛先の表などを時間内に読めなかったため、今日は送りません"
            );
            return self.record_timeout(day, now, to).await;
        };
        let (text, seen, person) = match prepared {
            Prepared::Quiet(seen) => {
                // 送らない日も、見たものは残す (次に比べるため)。
                store::claim(&self.audit, day, to, &self.claim, store::QUIET, &seen, now).await?;
                self.attempted.insert(key);
                return Ok(store::QUIET);
            }
            Prepared::Send { text, seen, person } => (text, seen, person),
        };
        if !store::claim(
            &self.audit,
            day,
            to,
            &self.claim,
            store::SENDING,
            &seen,
            now,
        )
        .await?
        {
            return Ok(TAKEN);
        }
        // 行を取ったら、この起動では二度と送らない (記録だけが失敗しても送り直さない)。
        self.attempted.insert(key.clone());
        let (status, note) = match person {
            None => {
                tracing::error!(
                    "知らせの DM: 宛先の表で Slack の ID が 1 つに決まらないため送りません"
                );
                (store::FAILED, "slack_id_not_found".to_string())
            }
            Some(person) => {
                let body = text.body(&person);
                match limit {
                    None => self.post(&body).await,
                    Some(l) => match tokio::time::timeout(l, self.post(&body)).await {
                        Ok(r) => r,
                        Err(_) => {
                            // 届いたか分からない。送り直さない。
                            tracing::error!(
                                "知らせの DM: 宛先への送信が時間内に終わらなかったため、送り直しません"
                            );
                            (store::UNKNOWN, "timeout".to_string())
                        }
                    },
                }
            }
        };
        self.settle(key, status, note).await
    }

    /// 送る前の準備 (前の記録・文面・宛先の表)。書き込みはしない。
    async fn prepare(
        &self,
        day: NaiveDate,
        role: Role,
        to: &str,
        reads: &[(Kind, Read)],
    ) -> Result<Prepared, String> {
        let last = store::before(&self.audit, day, to, &self.cal, |d| self.end(d)).await?;
        let mut composed = message::compose(day, role, reads, &last, &self.cfg.app_url);
        if role == Role::Owner {
            composed.seen.remove(ROSTER);
            if !self.roster.is_empty() {
                composed.seen.insert(ROSTER.into(), self.roster.clone());
            }
        }
        let Some(text) = composed.text else {
            return Ok(Prepared::Quiet(composed.seen));
        };
        let staff = self
            .sheet
            .table(slack_bot::TAB_STAFF)
            .await
            .map_err(|e| format!("宛先の表を読めない: {e}"))?;
        let ids = slack_bot::slack_ids_of(&staff, to);
        // 人の ID (U・W で始まる) が 1 つに決まるときだけ。チャンネルには送らない。
        let person = match ids.as_slice() {
            [one] if one.starts_with(['U', 'W']) => Some(one.clone()),
            _ => None,
        };
        Ok(Prepared::Send {
            text,
            seen: composed.seen,
            person,
        })
    }

    /// 行を取る前に時間切れになった宛先を「送れなかった」と記録する (今日はもう送らない)。
    /// 行がもうあれば (ほかの起動が取った) 何も書かない。
    async fn record_timeout(
        &mut self,
        day: NaiveDate,
        now: DateTime<Utc>,
        to: &str,
    ) -> Result<&'static str, String> {
        let key = (day, to.to_string());
        if !store::claim(
            &self.audit,
            day,
            to,
            &self.claim,
            store::SENDING,
            &store::Seen::default(),
            now,
        )
        .await?
        {
            return Ok(TAKEN);
        }
        self.attempted.insert(key.clone());
        self.settle(key, store::FAILED, "timeout_before_send".to_string())
            .await
            .map(|s| if s == store::FAILED { TIMED_OUT } else { s })
    }

    /// 取った行に結果を書く。記録に失敗しても送り直さない (次の回で記録だけをやり直す)。
    async fn settle(
        &mut self,
        key: (NaiveDate, String),
        status: &'static str,
        note: String,
    ) -> Result<&'static str, String> {
        let (day, to) = (key.0, key.1.clone());
        for attempt in 1..=3u32 {
            match store::finish(
                &self.audit,
                day,
                &to,
                &self.claim,
                status,
                &note,
                Utc::now(),
            )
            .await
            {
                Ok(()) => return Ok(status),
                Err(e) => {
                    tracing::error!(error = %e, attempt, status, "知らせの DM: 送った結果を記録できませんでした")
                }
            }
            tokio::time::sleep(self.retry_wait).await;
        }
        // 記録だけできなかった。送り直さない (届いたかもしれない)。次の回で記録をやり直す。
        self.unsettled.insert(key, (status, note));
        Err("送った結果を記録できていません".into())
    }

    async fn post(&self, body: &serde_json::Value) -> (&'static str, String) {
        let mut reason = String::new();
        for attempt in 1..=ATTEMPTS {
            match slack_bot::chat_post(&self.http, &self.cfg.api, &self.cfg.token, body).await {
                Ok(_) => return (store::SENT, String::new()),
                Err(e)
                    if e.maybe_sent
                        || crate::crm::talk_review::slack_bot::MAYBE_POSTED
                            .contains(&e.reason.as_str()) =>
                {
                    tracing::error!(error = %e.reason, "知らせの DM: 届いたか分かりません。送り直しません");
                    return (store::UNKNOWN, e.reason);
                }
                Err(e) => {
                    tracing::warn!(error = %e.reason, attempt, "知らせの DM: Slack に送れませんでした");
                    reason = e.reason;
                }
            }
            if attempt < ATTEMPTS {
                tokio::time::sleep(self.retry_wait).await;
            }
        }
        (store::FAILED, reason)
    }
}

/// 日と理由ごとに、宛先をまとめる。
fn by_day(missed: Vec<store::Missed>) -> BTreeMap<(NaiveDate, store::Why), Vec<String>> {
    let mut out: BTreeMap<_, Vec<String>> = BTreeMap::new();
    for m in missed {
        out.entry((m.day, m.why)).or_default().push(m.to);
    }
    out
}

/// 管理者の表に出す、届かなかった人数と説明。
fn missed_note(missed: Vec<store::Missed>) -> (u32, String) {
    let people = missed.len() as u32;
    let note: Vec<String> = by_day(missed)
        .into_iter()
        .map(|((on, why), to)| {
            let what = match why {
                store::Why::Failed => "に送れなかった",
                store::Why::Unknown => "に届いたか分からない",
                store::Why::Removed => "は送る前に宛先から外したため、送っていない",
            };
            format!("{} {what}: {}", message::md(on), to.join("・"))
        })
        .collect();
    (people, note.join("／"))
}

/// 全部の種類を読む。まだ計算中のものがあれば None (`last_call` なら、読めなかったことにして進める)。
/// 宛先ごとに担当分を抜き出すので、読めるものは元の結果のまま持つ。
/// `narrow` は、担当で絞るための対応 (取引 → 担当・メール → 担当) を読むか。
/// `cs` の宛先がいなければ読まない (宛先が 0 人のときは、読む計算を一切増やさない)。
async fn collect(
    service: &JobReadService,
    audit: &AuditDb,
    day: NaiveDate,
    now: DateTime<Utc>,
    last_call: bool,
    narrow: bool,
    cal: &BusinessCalendar,
) -> Option<Collected> {
    // 待つことの多い方を先に見る。同じ会社の別の契約を見分けるための一覧も、同時に読む。
    let (drops, shared) = tokio::join!(
        tokio::time::timeout(DROPS_TIMEOUT, proactive::current(service)),
        tokio::time::timeout(SHARED_TIMEOUT, tools::shared_companies(service)),
    );
    // 読めなくても知らせは止めない (短い名前は足さない)。
    let shared = match shared {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            tracing::warn!(error = ?e, "知らせの DM: 会社の契約の一覧を読めませんでした");
            HashSet::new()
        }
        Err(_) => {
            tracing::warn!("知らせの DM: 会社の契約の一覧が時間内に読めませんでした");
            HashSet::new()
        }
    };
    let raw_drops = drops.ok().map(|r| without_practice_drops(&r));
    let drops = raw_drops
        .as_ref()
        .map_or(Read::Wait, |r| read_drops(r, day, now, &shared));
    let drops = settle(drops, Kind::Drops, message::COUNTING, last_call)?;
    // 読めたときだけ、宛先ごとに抜き直すための元を持つ。
    let drops = match (&raw_drops, &drops) {
        (Some(r), Read::Listed { .. }) => Ok(r.clone()),
        _ => Err(drops),
    };
    let query = ReminderQuery {
        owner: Some("all".into()),
        days: Some(1),
    };
    let ((logins, retry), mtg) = tokio::join!(
        logins::read(service, day, cal),
        tokio::time::timeout(MTG_TIMEOUT, mtg_reminder::run(service, &query, "")),
    );
    if retry && !last_call {
        return None;
    }
    let (raw_mtg, why) = match mtg {
        Ok(Ok(answer)) => (Some(without_practice_mtg(answer)), ""),
        Err(_) => (None, message::COUNTING),
        Ok(Err(e)) => {
            tracing::warn!(error = ?e, "知らせの DM: MTG の記録を読めませんでした");
            let no_sheet = crate::handlers::call_quality::routes::cq_state().is_err();
            (None, mtg_why(&e, no_sheet))
        }
    };
    let mtg = raw_mtg.as_ref().map_or(Read::Wait, |a| {
        read_mtg(a, day, &shared, &HashSet::new(), cal)
    });
    let mtg = settle(mtg, Kind::Mtg, why, last_call)?;
    let mtg = match raw_mtg {
        Some(answer) => Ok(answer),
        None => Err(mtg),
    };
    // 担当で絞るための対応 (取引 → コンサル担当、メール → 担当)。MTG の計算が読んだものを使い回す。
    // 読むのはオーナーのほかに宛先があるときだけ。時間の上限を付ける (混んでいる朝に、オーナーの分まで遅れない)。
    let (consultants, owner_ids) = if narrow {
        read_consultants(service).await
    } else {
        (None, None)
    };
    // 今週の見直しの件数。週の最初の営業日で「やること」の欄を出すときだけ読む (ほかの日は計算しない)。
    // MTG の計算が読んだシートの控えを使うので、ふだんは読み直しが無い。読めなくても知らせは止めない。
    let weekly = if flow_section::wants_weekly(day, cal) {
        let read = tokio::time::timeout(WEEKLY_TIMEOUT, weekly_review::flagged(service)).await;
        if !matches!(read, Ok(Ok(_))) {
            tracing::warn!("知らせの DM: 今週の見直しの件数を読めませんでした");
        }
        Some(read.ok().and_then(Result::ok))
    } else {
        None
    };
    // 土台の止まりの見張り (2-14)。1 つの読み先が落ちても、ほかの欄は止めない
    let watch = match tokio::time::timeout(
        WATCH_TIMEOUT,
        crate::flow::watch::check(
            Some(audit),
            now.fixed_offset(),
            true,
            crate::flow::watch::FRESH_FOR_NOTICE,
        ),
    )
    .await
    {
        Ok(w) => watch_section::read(&w),
        Err(_) => Read::Unread(message::not_shown(
            Kind::Watch.title(),
            "見に行く処理が時間内に終わらなかった",
        )),
    };
    Some(Collected {
        drops,
        mtg,
        logins,
        shared,
        consultants,
        owner_ids,
        weekly,
        units: None,
        units_later: false,
        cal: cal.clone(),
        watch,
    })
}

/// 担当で絞るための対応 (取引 → コンサル担当、メール → 担当)。読めなければ None。
async fn read_consultants(
    service: &JobReadService,
) -> (
    Option<BTreeMap<String, String>>,
    Option<Vec<(String, String)>>,
) {
    let consultants = tokio::time::timeout(OWNERS_TIMEOUT, owner_todo::view(service))
        .await
        .ok()
        .and_then(|v| v.snapshot)
        .filter(|s| s.complete)
        .map(|s| {
            s.deals
                .iter()
                .filter_map(|(id, d)| {
                    d.assignment
                        .consultant
                        .as_ref()
                        .map(|c| (id.clone(), c.clone()))
                })
                .collect::<BTreeMap<_, _>>()
        });
    let owner_ids = match &consultants {
        Some(_) => tokio::time::timeout(OWNERS_TIMEOUT, owner_todo::owners(service))
            .await
            .ok()
            .and_then(Result::ok)
            .map(|owners| {
                owners
                    .iter()
                    .filter(|o| !o.email().is_empty())
                    .map(|o| (o.email().to_lowercase(), o.id.clone()))
                    .collect::<Vec<_>>()
            }),
        None => None,
    };
    (consultants, owner_ids)
}

/// まだ読めていない欄を、待つ (None) か、出せない理由の 1 文にするか。
/// 設定が無いときは、待っても変わらないので待たない。
fn settle(read: Read, kind: Kind, why: &str, last_call: bool) -> Option<Read> {
    match read {
        Read::Wait if last_call || why == message::NO_SHEET => {
            Some(Read::Unread(message::not_shown(kind.title(), why)))
        }
        Read::Wait => None,
        r => Some(r),
    }
}

/// MTG の欄を出せない理由。準備中・設定が無い・読めなかった、を分ける。
fn mtg_why(e: &ToolError, no_sheet: bool) -> &'static str {
    match e {
        ToolError::Preparing => message::COUNTING,
        _ if no_sheet => message::NO_SHEET,
        _ => "元の記録を読めなかった",
    }
}

/// 「応募が急に減った案件」の画面の結果から。
fn read_drops(
    r: &proactive::ProactiveResponse,
    day: NaiveDate,
    now: DateTime<Utc>,
    shared: &HashSet<String>,
) -> Read {
    let age = |at: &str| {
        DateTime::parse_from_rfc3339(at)
            .ok()
            .map(|t| now - t.with_timezone(&Utc))
    };
    // 古い結果は、裏の作り直しが終わるのを待つ。
    let fresh =
        age(&r.computed_at).is_some_and(|a| a.num_seconds() < proactive::TTL.as_secs() as i64);
    if r.status != ProactiveStatus::Ready || !fresh {
        return Read::Wait;
    }
    let what = Kind::Drops.title();
    match r.recent_to {
        Some(to) if (day - to).num_days() <= WEEKS_MAX_AGE_DAYS => {}
        Some(to) => {
            return Read::Unread(message::not_shown(
                what,
                &format!("媒体の週の数字が {} までしか届いていない", message::md(to)),
            ))
        }
        None => return Read::Unread(message::not_shown(what, "媒体の週の数字がまだ無い")),
    }
    if age(&r.listings_at).is_none_or(|a| a.num_hours() >= LISTINGS_MAX_AGE_HOURS) {
        return Read::Unread(message::not_shown(what, "求人の一覧が古いままの"));
    }
    Read::Listed {
        now: message::drops(r, shared),
        path: "/app/proactive".into(),
    }
}

/// 「MTG の前に確かめること」の画面の結果から、今日の分だけ。
/// `prep` は、「定期 MTG の準備」がまだ済みになっていない案件。
fn read_mtg(
    a: &mtg_reminder::ReminderAnswer,
    day: NaiveDate,
    shared: &HashSet<String>,
    prep: &HashSet<String>,
    cal: &BusinessCalendar,
) -> Read {
    let meetings = message::meetings(a, day, shared, prep);
    // 夜の更新は平日の分だけなので、前の営業日より古ければ「古いまま」とする。
    let old = match a.data_day {
        Some(d) if d >= cal.sub(day, 1) => None,
        Some(d) => Some(format!(
            "コンサルKPI のシート（{} の記録のままです）",
            message::md(d)
        )),
        None => Some("コンサルKPI のシートの日付".into()),
    };
    let uncertain = old.is_some() || a.gaps.iter().any(|g| g.plans);
    let mut gaps: Vec<String> = old.into_iter().collect();
    // MTG が 1 件も無い日は、予定に関わるものだけを書く。
    gaps.extend(
        a.gaps
            .iter()
            .filter(|g| g.plans || meetings.all > 0)
            .map(|g| g.what.clone()),
    );
    // 見出しの件数は、推定の時刻不明を除いた数と、そのうち並べる会社の数。
    let mut about = vec![format!(
        "{} 件・うち弊社の作業が残る会社 {} 件",
        meetings.all,
        meetings.items.len()
    )];
    about.extend(
        a.data_day
            .map(|d| format!("記録は {} 時点", message::md(d))),
    );
    let unlinked = a
        .unlinked_zoom
        .iter()
        .filter(|z| z.date == day.to_string())
        .count();
    // どの案件か分からない予定だけの日も、MTG があるかもしれないので書く。
    let notes = (unlinked > 0)
        .then(|| format!("ほかに、どの案件か分からない Zoom の予定が {unlinked} 件あります。"))
        .into_iter()
        .collect();
    Read::Daily {
        items: meetings.items,
        about: about.join("・"),
        gaps,
        notes,
        rest: meetings.rest,
        uncertain,
        path: message::REMINDER_PATH.into(),
        weekly: BTreeMap::new(),
    }
}
