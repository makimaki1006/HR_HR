//! 空欄の項目に入れる候補（人が直す欄を減らすため）。候補は必ず「要確認」として、出どころと根拠の文を添えて出す。
//! 出どころは 3 つ。
//! 1. 同じ顧客の前の案で人が決めた値（[`carry`]）。元の求人の書き方と条件が同じ欄だけ。
//!    転載先のアカウントを決める媒体では、アカウントが同じ案だけを呼び出し側が渡す。
//! 2. 元の求人の文（媒体の [`Medium::guess`]）。根拠の文が元の求人に無いものは作らない。
//! 3. 同じ顧客のいまの AirWork の求人（媒体の側で [`Hint`] にする）。
//!
//! 元の求人に書かれておらず、1 と 3 にも無いことは、候補にせず空欄のまま理由を出す。
use super::{airwork, airwork_guess, medium, Kind, Made, Medium, Row, Source};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Read};
use ts_rs::TS;
use unicode_normalization::UnicodeNormalization;

/// 候補の根拠（画面の契約）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(rename = "TransferBasis")]
pub struct Basis {
    /// どこから入った値か（「元の求人の勤務時間」「前の案（だれ、いつ）」など）。
    pub origin: String,
    /// 根拠にした文。前の案の値のように文が無いときは空。
    pub text: String,
    /// 根拠が弱く、1 つずつ見てもらうか。
    pub weak: bool,
    /// 人に確かめてほしいこと（1 文）。無ければ空。
    pub ask: String,
}
impl Basis {
    /// 要確認の文。
    pub(super) fn check(&self) -> String {
        let text = match self.text.as_str() {
            "" => String::new(),
            text => format!("「{text}」"),
        };
        format!("候補を入れました（{}{text}）。{}", self.origin, self.ask)
    }
}
/// 外から来た候補（前の案・AirWork の求人）。案と一緒に残し、あとで読み直しても同じ候補になるようにする。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hint {
    pub value: String,
    pub basis: Basis,
    /// 前の案で人が決めた値か。元の求人の文からの候補より先に使う。
    pub decided: bool,
}
pub type Hints = BTreeMap<String, Hint>;

/// 同じ顧客の前の案。
pub struct Prior {
    pub source: Source,
    pub values: Row,
    pub by: String,
    /// 画面に出す日付（「12月24日」）。
    pub on: String,
    pub seen: Seen,
}
/// 前の案の確認の印。画面の表示と同じ条件で決める。上ほど先に使う。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Seen {
    /// いまの中身を人が全部見て確認し、期限も切れていない。
    Confirmed,
    /// 確認した中身のままだが、期限が切れている。弱い候補にする。
    Expired,
    /// 確認していないか、確認のあとで中身が変わった。人が入れたと分かる値だけを、弱い候補にする。
    Draft,
}
impl Seen {
    /// 「○○さんが○月○日に」の続き。
    pub fn did(self) -> &'static str {
        match self {
            Self::Confirmed => "確認",
            Self::Expired => "確認、いまは期限切れ",
            Self::Draft => "入力、まだ確認前",
        }
    }
}

/// 項目の値。元の求人から写せればその値、写せなければ候補。候補も無ければ空欄と理由。
pub(super) fn made(m: &Medium, f: &super::Field, source: &Source) -> Made {
    let base = (f.make)(source);
    // 候補を入れる仕組みより前に作った案は、作り直すまで変えない（確認済みの中身を変えないため）。
    let Some(hints) = &source.hints else {
        return base;
    };
    if !base.value.is_empty() {
        return base;
    }
    let hint = hints.get(f.key);
    let from = |h: &Hint| Made::candidate(h.value.clone(), h.basis.clone());
    hint.filter(|h| h.decided)
        .map(from)
        .or_else(|| (m.guess)(source, f.key))
        .or_else(|| hint.map(from))
        // 一覧に無い値は候補にしない。
        .filter(|made| f.options.is_empty() || f.options.iter().any(|(v, _)| *v == made.value))
        .unwrap_or(base)
}

/// 前の案から引き継ぐ条件。
pub(super) enum Same {
    /// 引き継がない。
    Never,
    /// 並べた列の値がどれも同じときだけ引き継ぐ。
    Columns(&'static [&'static str]),
    /// 事業所ごとに違うことがある項目（応募の知らせ先など）。列の条件に加えて、勤務地の住所が
    /// 番地まで同じと言えなければ、弱い候補にする。
    Office(&'static [&'static str]),
}
/// [`Same::Columns`] で、勤務地の住所を表す名前。
pub(super) const ADDRESS: &str = "住所";
/// 番地まで書かれた、同じ住所か。市区町村までの住所が同じだけでは、同じ事業所とは言えない。
fn same_office(a: &Source, b: &Source) -> bool {
    let (a, b) = (key(&a.place()), key(&b.place()));
    a == b && a.contains(|c: char| c.is_ascii_digit())
}

/// 同じ顧客の前の案から、人が決めた値を引き継ぐ。元の求人で決められない理由（元の文を含む）が同じで、
/// [`Medium::same`] の列も同じ欄だけ。`priors` は新しい順。
fn carry(medium_id: &str, source: &Source, priors: &[Prior]) -> Hints {
    let mut out = Hints::new();
    let Some(m) = medium(medium_id) else {
        return out;
    };
    let fields = (m.fields)();
    let now = source.for_medium(m);
    let column = |s: &Source, c: &str| {
        if c == ADDRESS {
            key(&s.place())
        } else {
            s.get(c).to_owned()
        }
    };
    // 確認済みの案を先に見る（それぞれの中は新しい順のまま）。
    let mut order: Vec<&Prior> = priors.iter().collect();
    order.sort_by_key(|p| p.seen);
    for prior in order {
        let before = prior.source.for_medium(m);
        let office = same_office(&now, &before);
        let value = |k: &str| prior.values.get(k).map_or("", |v| v.trim());
        for f in fields.iter().filter(|f| f.kind != Kind::Text) {
            let (same, by_office) = match (m.same)(f.key) {
                Same::Never => continue,
                Same::Columns(same) => (same, same.contains(&ADDRESS)),
                Same::Office(same) => (same, true),
            };
            let (a, b) = ((f.make)(&now), (f.make)(&before));
            if out.contains_key(f.key)
                || value(f.key).is_empty()
                || !a.value.is_empty()
                || !b.value.is_empty()
                || a.reason.is_none()
                || a.reason != b.reason
                || same.iter().any(|c| column(&now, c) != column(&before, c))
                // 確認していない案では、入れた候補がそのまま残っているだけの値を使わない。
                || prior.seen == Seen::Draft && made(m, f, &before).value == value(f.key)
            {
                continue;
            }
            let other = by_office && !office;
            let basis = |label: &str| Basis {
                origin: format!(
                    "前の案。{}さんが{}に{}{label}",
                    prior.by,
                    prior.on,
                    prior.seen.did()
                ),
                weak: other || prior.seen != Seen::Confirmed,
                ask: if other {
                    format!(
                        "前の案の勤務地は「{}」で、同じ事業所とは言い切れません。この求人でも同じかを確かめてください。",
                        before.place()
                    )
                } else {
                    String::new()
                },
                ..Basis::default()
            };
            let mut put = |k: &str, label: &str| {
                out.insert(
                    k.into(),
                    Hint {
                        value: value(k).into(),
                        basis: basis(label),
                        decided: true,
                    },
                );
            };
            put(f.key, "");
            // 選んだ内容によって要る項目（手当の額・時間など）も、同じ案から一緒に入れる。
            for k in (m.follow)(f.key, value(f.key)) {
                if !value(k).is_empty() {
                    put(k, &format!("。「{}」と一緒に入れた値", f.label));
                }
            }
        }
    }
    out
}

/// 元の求人の外から来る候補。案を作るときに 1 度だけ集め、[`Source::hints`] に残す。
/// `bodies` は、同じ顧客の掲載中の AirWork の求人の本文。人が決めた値を、ほかの候補より先に使う。
pub fn collect(medium_id: &str, source: &Source, bodies: &[String], priors: &[Prior]) -> Hints {
    let mut out = Hints::new();
    if medium_id == airwork::MEDIUM.id {
        out.extend(airwork_guess::posted(source, bodies));
        out.extend(
            airwork_guess::postcode_hint(source).map(|h| ("working_location_postcode".into(), h)),
        );
    }
    out.extend(carry(medium_id, source, priors));
    out
}

/// 案を作ったあとで転載先のアカウントが変わったとき、アカウントをもとに入れた候補を 1 つずつ見る側にする。
pub fn mind_account(source: &mut Source, login_id: &str) {
    if source.hints_login.is_empty() || source.hints_login == login_id {
        return;
    }
    for (key, hint) in source.hints.iter_mut().flatten() {
        // 住所から引いた郵便番号は、アカウントによらない。
        if hint.decided || key != "working_location_postcode" {
            hint.basis.weak = true;
            hint.basis.ask = "この案を作ったときとログイン ID が違います。いまのアカウントでも同じかを確かめてください。".into();
        }
    }
}

/// 住所を比べるための形。
fn key(address: &str) -> String {
    address
        .nfkc()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            'ヶ' => 'ケ',
            '‐' | '−' | '–' | '—' | 'ー' => '-',
            c => c,
        })
        .collect()
}

/// 日本郵便の郵便番号データから作った表（`scripts/build_postcodes.py`）。
const POSTCODES: &[u8] = include_bytes!("postcodes.tsv.gz");

/// 住所の町域の郵便番号 (番号, 当たった町域)。1 つに決まらない町域・専用の番号を持つビルでは None。
/// 表は使うときだけ読み、手元に残さない。
pub(super) fn postcode(prefecture: &str, city: &str, address: &str) -> Option<(String, String)> {
    let (prefecture, city, full) = (key(prefecture), key(city), key(address));
    let rest = full.strip_prefix(&prefecture).unwrap_or(&full);
    let rest = rest.strip_prefix(&city)?;
    let rest = ["大字", "字"]
        .iter()
        .find_map(|w| rest.strip_prefix(w))
        .unwrap_or(rest);
    if prefecture.is_empty() || city.is_empty() || rest.is_empty() {
        return None;
    }
    let mut table = String::new();
    flate2::read::GzDecoder::new(POSTCODES)
        .read_to_string(&mut table)
        .ok()?;
    let head = format!("#{prefecture}\t{city}\n");
    let start = table.find(&head)? + head.len();
    let lines = table[start..].lines().take_while(|l| !l.starts_with('#'));
    let mut best: Option<(&str, &str)> = None;
    for line in lines {
        if let Some(building) = line.strip_prefix('!') {
            if rest.contains(building) {
                return None;
            }
        } else if let Some((town, code)) = line.split_once('\t') {
            let name = ["大字", "字"]
                .iter()
                .find_map(|w| town.strip_prefix(w))
                .unwrap_or(town);
            let longer = best.is_none_or(|(b, _)| name.len() > b.len());
            if rest.starts_with(name) && longer {
                best = Some((name, code));
            }
        }
    }
    let (town, code) = best?;
    // 「北」の町域に「北町」の住所が当たるなど、町域の名前の途中で切れた当たりは使わない。
    let after = rest[town.len()..].chars().next();
    let ends = after.is_none_or(|c| {
        c.is_ascii_digit()
            || "一二三四五六七八九十字番-".contains(c)
            || town.ends_with(['町', '目'])
    });
    (!code.is_empty() && ends).then(|| (code.to_owned(), town.to_owned()))
}
