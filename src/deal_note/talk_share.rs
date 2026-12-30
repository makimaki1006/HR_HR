//! 商談で自社と先方が話した長さ (D129)。1on1 の材料の「話す割合」に使う。
//!
//! - 商談メモを作るとき、文字起こし (Zoom の VTT) の発言の時刻と話し手から、自社・先方・分からない話し手の秒数を足す
//! - 残すのは秒数だけ (監査 Turso の `deal_talk_shares`、録画 1 本に 1 行)。文字起こしの文・名前・メールは残さない
//! - 話し手の分け方: 参加者の一覧で名前が同じ人を探し、社内のメールなら自社、社外のメール・メールの無い人なら先方。
//!   名簿 (社員の名前) にある名前も自社。名前が一覧に無い・自社と先方の両方に同じ名前がいる・話し手の無い発言は「分からない」
//! - AI は使わない。HubSpot のメモには書かない。残せなくても商談メモを作るのは止めない

use std::collections::HashSet;

use serde_json::Value;

use super::zoom::is_internal;
use crate::audit::AuditDb;
use crate::crm::talk_review::store::blocking;

/// 1 本の商談で話した秒数
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TalkSeconds {
    /// 自社
    pub ours: i64,
    /// 先方
    pub theirs: i64,
    /// 話し手が分からない
    pub unknown: i64,
}

impl TalkSeconds {
    pub fn total(&self) -> i64 {
        self.ours + self.theirs + self.unknown
    }

    pub fn add(&mut self, o: &TalkSeconds) {
        self.ours += o.ours;
        self.theirs += o.theirs;
        self.unknown += o.unknown;
    }
}

/// 残した 1 行
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TalkShareRow {
    /// 録画の UUID
    pub recording: String,
    pub deal_id: String,
    /// 商談の始まり (JST、`YYYY-MM-DDTHH:MM`)
    pub met_at: String,
    pub seconds: TalkSeconds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Ours,
    Theirs,
    Unknown,
}

/// 名前を比べる形 (NFKC で文字の形をそろえ、空白を除き、英字の大小を無視)。
/// 部首用の文字 (⼭ など) も通常の漢字になる
fn norm(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    s.nfkc()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 自社の印 (表示名に付けることがある。比べる形で書く)
const OUR_MARKS: &[&str] = &["リクロジ", "りくろじ", "rikuroji", "rikurozi"];
/// 部署・役割の言葉 (これだけの表示名は、だれか決めない。比べる形で書く)
const DEPT_WORDS: &[&str] = &[
    "営業部",
    "営業",
    "事業部",
    "本部",
    "部署",
    "人事部",
    "人事",
    "採用担当",
    "インサイドセールス",
    "カスタマーサクセス",
    "cs",
    "fs",
    "bpo",
];
/// 区切りの記号 (比べる形にしたあと)
const SEPARATORS: &[char] = &[
    '_', '-', '・', '/', '|', '(', ')', '[', ']', '.', ':', '、', '。',
];

/// 社員の名簿 (比べる形)。姓名と、姓名の分かれている人の姓
struct Staff {
    full: Vec<String>,
    surnames: HashSet<String>,
}

impl Staff {
    fn new(names: &[String]) -> Self {
        let mut full = Vec::new();
        let mut surnames = HashSet::new();
        for name in names {
            let n = norm(name);
            // 1 文字の名前は、ほかの名前に含まれやすいので姓名として使わない
            if n.chars().count() >= 2 {
                full.push(n);
            }
            let parts: Vec<&str> = name.split_whitespace().collect();
            if parts.len() >= 2 {
                let sur = norm(parts[0]);
                if !sur.is_empty() {
                    surnames.insert(sur);
                }
            }
        }
        Staff { full, surnames }
    }
}

/// 表示名が名簿のだれかか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaffHit {
    /// 名簿の姓名を含む
    Yes,
    /// 自社の印・部署の言葉だけ・姓だけが合うなど、決めきれない
    Maybe,
    No,
}

fn staff_hit(n: &str, staff: &Staff) -> StaffHit {
    if staff.full.iter().any(|f| n == f || n.contains(f.as_str())) {
        return StaffHit::Yes;
    }
    if OUR_MARKS.iter().any(|m| n.contains(m)) || staff.surnames.contains(n) {
        return StaffHit::Maybe;
    }
    // 部署・役割の言葉と区切りだけの名前
    let mut rest: String = n.chars().filter(|c| !SEPARATORS.contains(c)).collect();
    let mut changed = true;
    while changed && !rest.is_empty() {
        changed = false;
        for w in DEPT_WORDS {
            if rest.contains(w) {
                rest = rest.replace(w, "");
                changed = true;
            }
        }
    }
    if rest.chars().all(|c| c.is_ascii_digit()) {
        return StaffHit::Maybe;
    }
    StaffHit::No
}

/// `HH:MM:SS.mmm` か `MM:SS.mmm` をミリ秒に
fn millis(s: &str) -> Option<i64> {
    let s = s.trim().replace(',', ".");
    let (hms, ms) = s.split_once('.').unwrap_or((s.as_str(), "0"));
    let parts: Vec<i64> = hms
        .split(':')
        .map(|p| p.parse::<i64>().ok())
        .collect::<Option<_>>()?;
    let sec = match parts.as_slice() {
        [h, m, s] => h * 3600 + m * 60 + s,
        [m, s] => m * 60 + s,
        _ => return None,
    };
    let ms: String = ms.chars().take(3).collect();
    let ms = format!("{ms:0<3}").parse::<i64>().ok()?;
    Some(sec * 1000 + ms)
}

/// 発言の話し手 (`名前: 文` の名前)。無ければ `None`
fn speaker(text: &str) -> Option<&str> {
    let (name, _) = text.split_once(": ")?;
    let name = name.trim();
    (!name.is_empty() && name.chars().count() <= 60).then_some(name)
}

fn side_of(name: &str, participants: &[(String, String)], staff: &Staff) -> Side {
    let n = norm(name);
    let same: Vec<&str> = participants
        .iter()
        .filter(|(p, _)| norm(p) == n)
        .map(|(_, e)| e.as_str())
        .collect();
    let internal = same.iter().any(|e| is_internal(e));
    let external = same.iter().any(|e| !e.is_empty() && !is_internal(e));
    let guest = same.iter().any(|e| e.is_empty());
    let hit = staff_hit(&n, staff);
    match (internal, external) {
        // 社内と社外のメールの両方に同じ名前
        (true, true) => Side::Unknown,
        (true, false) => Side::Ours,
        // 社員らしい名前で社外のメールなら決めない
        (false, true) => match hit {
            StaffHit::No => Side::Theirs,
            _ => Side::Unknown,
        },
        // メールの無い参加者は先方。ただし名簿の姓名を含む名前はログインせずに入った社員、
        // 決めきれない名前 (自社の印・部署だけ・姓だけ) は分からない
        (false, false) if guest => match hit {
            StaffHit::Yes => Side::Ours,
            StaffHit::Maybe => Side::Unknown,
            StaffHit::No => Side::Theirs,
        },
        (false, false) => match hit {
            StaffHit::Yes => Side::Ours,
            _ => Side::Unknown,
        },
    }
}

/// VTT の発言ごとに長さを足す。`participants` は (名前, 小文字のメール)、`staff` は社員の名前
pub fn measure(vtt: &str, participants: &[(String, String)], staff: &[String]) -> TalkSeconds {
    let staff = Staff::new(staff);
    let mut out = TalkSeconds::default();
    let lines: Vec<&str> = vtt.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let Some((a, b)) = lines[i].split_once("-->") else {
            i += 1;
            continue;
        };
        // 時刻の行の後ろに設定 (`align:start` など) が続くことがある
        let end = b.split_whitespace().next().unwrap_or("");
        let len = match (millis(a), millis(end)) {
            (Some(s), Some(e)) if e > s => e - s,
            _ => 0,
        };
        let text = lines.get(i + 1).map(|l| l.trim()).unwrap_or("");
        i += 1;
        if len == 0 {
            continue;
        }
        let side = match speaker(text) {
            Some(name) => side_of(name, participants, &staff),
            None => Side::Unknown,
        };
        // ミリ秒で足し、最後に秒にする
        match side {
            Side::Ours => out.ours += len,
            Side::Theirs => out.theirs += len,
            Side::Unknown => out.unknown += len,
        }
    }
    TalkSeconds {
        ours: out.ours / 1000,
        theirs: out.theirs / 1000,
        unknown: out.unknown / 1000,
    }
}

/// 1 行を残す (同じ録画は上書き)
pub async fn save(audit: &AuditDb, row: &TalkShareRow) -> Result<(), String> {
    let row = row.clone();
    let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    blocking(audit, move |t| {
        t.execute(
            "INSERT INTO deal_talk_shares (recording_uuid, deal_id, met_at, ours_sec, theirs_sec, unknown_sec, saved_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
             ON CONFLICT (recording_uuid) DO UPDATE SET deal_id = excluded.deal_id, met_at = excluded.met_at, \
             ours_sec = excluded.ours_sec, theirs_sec = excluded.theirs_sec, unknown_sec = excluded.unknown_sec, \
             saved_at = excluded.saved_at",
            &[
                &row.recording,
                &row.deal_id,
                &row.met_at,
                &row.seconds.ours,
                &row.seconds.theirs,
                &row.seconds.unknown,
                &at,
            ],
        )
    })
    .await
}

/// 商談の始まりが `from` 以上 `to` 未満 (どちらも `YYYY-MM-DD`、JST) の行
pub async fn between(audit: &AuditDb, from: &str, to: &str) -> Result<Vec<TalkShareRow>, String> {
    let (from, to) = (from.to_string(), to.to_string());
    blocking(audit, move |t| {
        t.query(
            "SELECT recording_uuid, deal_id, met_at, ours_sec, theirs_sec, unknown_sec FROM deal_talk_shares \
             WHERE met_at >= ?1 AND met_at < ?2 ORDER BY met_at LIMIT 5000",
            &[&from, &to],
        )
        .map(|rows| {
            rows.into_iter()
                .map(|r| {
                    let s = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                    let n = |k: &str| r.get(k).and_then(Value::as_i64).unwrap_or(0).max(0);
                    TalkShareRow {
                        recording: s("recording_uuid"),
                        deal_id: s("deal_id"),
                        met_at: s("met_at"),
                        seconds: TalkSeconds {
                            ours: n("ours_sec"),
                            theirs: n("theirs_sec"),
                            unknown: n("unknown_sec"),
                        },
                    }
                })
                .collect()
        })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const VTT: &str = "WEBVTT

1
00:00:01.000 --> 00:00:11.000
架空 太郎: 本日はよろしくお願いします

2
00:00:11.000 --> 00:00:41.500
先方 花子: よろしくお願いします。今の募集の話ですが

3
00:00:41.500 --> 00:00:51.500
ゲスト: はい

4
00:00:51.500 --> 00:01:01.500 align:start
名乗っていない人: えっと

5
00:01:01.500 --> 00:01:06.500
話し手の無い発言

6
00:01:06.500 --> 00:01:16.500
社員 次郎: 補足します
";

    fn people() -> Vec<(String, String)> {
        vec![
            ("架空 太郎".into(), "taro@f-a-c.co.jp".into()),
            ("先方 花子".into(), "hanako@example.test".into()),
            ("ゲスト".into(), String::new()),
            // 社員がログインせずに入った
            ("社員次郎".into(), String::new()),
        ]
    }

    #[test]
    fn 話し手ごとに秒数を足し_分からない分は別にする() {
        let got = measure(VTT, &people(), &["社員 次郎".to_string()]);
        // 自社: 架空 太郎 10 秒 + 社員 次郎 10 秒。先方: 30.5 秒 + 10 秒。分からない: 10 秒 + 5 秒
        assert_eq!(
            got,
            TalkSeconds {
                ours: 20,
                theirs: 40,
                unknown: 15,
            }
        );
    }

    #[test]
    fn 同じ名前が自社と先方の両方にいれば分からない() {
        let mut p = people();
        p.push(("架空太郎".into(), "taro@example.test".into()));
        let got = measure(VTT, &p, &[]);
        // 架空 太郎は社内と社外の両方にいる。社員の名簿が無ければ、メールの無い社員次郎は先方に数える
        assert_eq!(
            got,
            TalkSeconds {
                ours: 0,
                theirs: 50,
                unknown: 25,
            }
        );
    }

    #[test]
    fn 名簿との比べは文字の形をそろえ_決めきれない名前は分からない() {
        let staff = Staff::new(&["社員 次郎".to_string(), "山田 太郎".to_string()]);
        let guest = |name: &str| vec![(name.to_string(), String::new())];
        let side = |name: &str, s: &Staff| side_of(name, &guest(name), s);
        // 自社の印つきの表示名で、名簿の姓名を含む → 自社
        assert_eq!(side("リクロジ＿社員 次郎", &staff), Side::Ours);
        // 部首用の文字 (⼭) も同じ人
        assert_eq!(side("⼭田 太郎", &staff), Side::Ours);
        // 自社の印・部署だけ・姓だけは決めない
        assert_eq!(side("リクロジ＿営業", &staff), Side::Unknown);
        assert_eq!(side("リクロジ 架空", &staff), Side::Unknown);
        assert_eq!(side("営業部", &staff), Side::Unknown);
        assert_eq!(side("社員", &staff), Side::Unknown);
        // 名簿に当たらないメールの無い参加者は、今までどおり先方
        assert_eq!(side("架空 花子", &staff), Side::Theirs);
        assert_eq!(side("人事 架空", &staff), Side::Theirs);
        // 名簿が空なら、自社の印の付いた名前は先方にしない
        let none = Staff::new(&[]);
        assert_eq!(side("リクロジ＿社員 次郎", &none), Side::Unknown);
        // 社外のメールで名簿の姓名を含むなら決めない
        let ext = vec![("社員 次郎".to_string(), "x@example.test".to_string())];
        assert_eq!(side_of("社員 次郎", &ext, &staff), Side::Unknown);
    }

    #[test]
    fn 時刻の形() {
        assert_eq!(millis("00:01:02.500"), Some(62_500));
        assert_eq!(millis("01:02.5"), Some(62_500));
        assert_eq!(millis("1:00:00.000"), Some(3_600_000));
        assert_eq!(millis("x"), None);
        assert_eq!(measure("WEBVTT\n", &[], &[]), TalkSeconds::default());
    }

    #[tokio::test]
    async fn 秒数だけを残し_同じ録画は上書きする() {
        let (audit, conn) = crate::audit::fake_turso::start_sqlite_audit().await;
        let row = |uuid: &str, deal: &str, at: &str, ours: i64| TalkShareRow {
            recording: uuid.into(),
            deal_id: deal.into(),
            met_at: at.into(),
            seconds: TalkSeconds {
                ours,
                theirs: 30,
                unknown: 0,
            },
        };
        save(&audit, &row("u1", "100", "2026-12-21T10:00", 10))
            .await
            .unwrap();
        save(&audit, &row("u1", "100", "2026-12-21T10:00", 20))
            .await
            .unwrap();
        save(&audit, &row("u2", "200", "2026-12-28T10:00", 5))
            .await
            .unwrap();
        let got = between(&audit, "2026-12-21", "2026-12-28").await.unwrap();
        assert_eq!(got, vec![row("u1", "100", "2026-12-21T10:00", 20)]);
        // 列は数字と番号だけ
        let cols: Vec<String> = conn
            .lock()
            .unwrap()
            .prepare("SELECT * FROM deal_talk_shares")
            .unwrap()
            .column_names()
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(
            cols,
            [
                "recording_uuid",
                "deal_id",
                "met_at",
                "ours_sec",
                "theirs_sec",
                "unknown_sec",
                "saved_at"
            ]
        );
    }
}
