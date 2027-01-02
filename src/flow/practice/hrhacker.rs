//! 自社の HRハッカーの練習の店舗に入れる CSV (84 列・1 行)。
//!
//! 同じアカウントに全顧客の求人があるので、ここが一番危ない所。**次の 4 つがそろわなければ渡さない**:
//!
//! 1. 行が 1 つ
//! 2. 求人id が空 (入っていると、その番号の求人を上書きするおそれがある)
//! 3. 店舗id が練習の店舗 (`FLOW_PRACTICE_HRHACKER_STORE`) と 1 文字も違わない
//! 4. 公開が「非公開」(公開開始日時も空)
//!
//! ほかに、原稿から持ち込まないもの: 職種id (元の店舗の職種を指す)・制作メモ・公開終了日時は空。
//! 応募時の通知先は空か、送ってよい練習のアドレス (`FLOW_PRACTICE_ADDRESSES`) だけ。
//!
//! 作ったときと渡すときの両方で、CSV を読み直して確かめる ([`check`])。
//! 列の並びの正本は [`HRHACKER_COLUMNS`]。文字は Shift_JIS (書けない文字があれば作らない)。
//! HRハッカーに入れる操作は、ここには無い (人が先に 1 件試した後に作る)。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use unicode_normalization::UnicodeNormalization;

use super::config::PracticeEnv;
use super::gate::{Act, Gate, Stopped};
use crate::flow::actions::FlowActResponse;
use crate::flow::drafts::prepublish_check::{hrh_manuscript, MANUSCRIPT_PROPERTIES};
use crate::job_gen::hrhacker::HRHACKER_COLUMNS;
use crate::AppState;

const LISTING: &str = "0-420";

pub const JOB_ID: &str = "求人id";
pub const STORE_ID: &str = "店舗id";
pub const PUBLIC: &str = "公開";
pub const START: &str = "公開開始日時";
pub const JOB_KIND: &str = "職種id";
pub const MEMO: &str = "制作メモ";
pub const END: &str = "公開終了日時";
pub const NOTIFY: &str = "応募時通知先メールアドレス（カンマ区切りで複数指定可）";
/// 原稿の値を使わず、空にする列
const BLANK: [&str; 6] = [JOB_ID, START, JOB_KIND, MEMO, END, NOTIFY];
/// 公開の列に入れる値
pub const PRIVATE: &str = "非公開";

/// 店舗の番号として受け付ける形 (英数字と - _ だけ)
pub fn valid_store(store: &str) -> bool {
    !store.is_empty()
        && store.len() <= 40
        && store
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 原稿 (84 列) から CSV を作る。求人id・店舗id・公開・公開開始日時は、原稿の値を使わず決めた値にする。
/// 作った CSV は読み直して [`check`] を通す (通らなければ作らない)
pub fn build(row: &BTreeMap<String, String>, store: &str) -> Result<Vec<u8>, String> {
    if !valid_store(store) {
        return Err("練習の店舗の番号が設定されていないか、形が違います".into());
    }
    let values: Vec<String> = HRHACKER_COLUMNS
        .iter()
        .map(|c| match *c {
            c if BLANK.contains(&c) => String::new(),
            STORE_ID => store.to_string(),
            PUBLIC => PRIVATE.to_string(),
            _ => for_shift_jis(
                &row.get(*c)
                    .map(|v| v.replace("\r\n", "\n"))
                    .unwrap_or_default(),
            ),
        })
        .collect();
    // 置き換えても Shift_JIS で書けない文字 (文字参照に置き換えて入れない)。字と場所を出す
    let bad: Vec<String> = HRHACKER_COLUMNS
        .iter()
        .zip(&values)
        .flat_map(|(c, v)| {
            v.chars().enumerate().filter_map(move |(i, ch)| {
                let mut buf = [0u8; 4];
                encoding_rs::SHIFT_JIS
                    .encode(ch.encode_utf8(&mut buf))
                    .2
                    .then(|| format!("「{c}」の {} 文字目の「{ch}」", i + 1))
            })
        })
        .collect();
    if !bad.is_empty() {
        let more = if bad.len() > 10 {
            format!(" ほか {} か所", bad.len() - 10)
        } else {
            String::new()
        };
        return Err(format!(
            "HRハッカーの CSV（Shift_JIS）で書けない字があります: {}{more}。原稿を直してから作り直してください",
            bad.iter().take(10).cloned().collect::<Vec<_>>().join("、")
        ));
    }
    let mut w = csv::WriterBuilder::new()
        .quote_style(csv::QuoteStyle::Always)
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    let wrote = w
        .write_record(HRHACKER_COLUMNS)
        .and_then(|()| w.write_record(&values))
        .and_then(|()| w.flush().map_err(csv::Error::from));
    wrote.map_err(|_| "CSV を作れませんでした".to_string())?;
    let text = w
        .into_inner()
        .ok()
        .and_then(|b| String::from_utf8(b).ok())
        .ok_or("CSV を作れませんでした")?;
    let bytes = encoding_rs::SHIFT_JIS.encode(&text).0.into_owned();
    check(&bytes, store, &BTreeSet::new())?;
    Ok(bytes)
}

/// Shift_JIS (HRハッカーの CSV の文字コード) に無い字を、見た目の同じ有る字にする。
/// 波ダッシュ「〜」は「～」、マイナス「−」は「－」など (会計ソフトのファイルと同じ直し方)
fn for_shift_jis(s: &str) -> String {
    s.nfc()
        .map(|c| match c {
            '\u{301C}' => '\u{FF5E}',
            '\u{2212}' => '\u{FF0D}',
            '\u{2016}' => '\u{2225}',
            '\u{2014}' => '\u{2015}',
            '\u{00A2}' => '\u{FFE0}',
            '\u{00A3}' => '\u{FFE1}',
            '\u{00AC}' => '\u{FFE2}',
            _ => c,
        })
        .collect()
}

/// CSV を読み直し、4 つがそろっているかを確かめる。1 つでも外れれば理由を返す。
/// あわせて、職種id・制作メモ・公開終了日時が空で、応募時の通知先が空か `addresses` のアドレスだけかを見る
pub fn check(bytes: &[u8], store: &str, addresses: &BTreeSet<String>) -> Result<(), String> {
    if !valid_store(store) {
        return Err("練習の店舗の番号が設定されていないか、形が違います".into());
    }
    let (text, _, bad) = encoding_rs::SHIFT_JIS.decode(bytes);
    if bad {
        return Err("CSV の文字が Shift_JIS として読めません".into());
    }
    let mut r = csv::ReaderBuilder::new()
        .has_headers(true)
        .flexible(false)
        .from_reader(text.as_bytes());
    let header = r
        .headers()
        .map_err(|_| "CSV の見出しを読めません".to_string())?
        .clone();
    if header.iter().ne(HRHACKER_COLUMNS.iter().copied()) {
        return Err("CSV の列が HRハッカーの 84 列と違います".into());
    }
    let rows = r
        .records()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "CSV の行を読めません".to_string())?;
    if rows.len() != 1 {
        return Err(format!(
            "CSV の行が 1 つではありません（{} 行）",
            rows.len()
        ));
    }
    let col = |name: &str| {
        let i = HRHACKER_COLUMNS.iter().position(|c| *c == name)?;
        rows[0].get(i)
    };
    if col(JOB_ID) != Some("") {
        return Err(
            "求人id が入っています。入れると、その番号の求人を上書きするおそれがあります".into(),
        );
    }
    if col(STORE_ID) != Some(store) {
        return Err("店舗id が練習の店舗ではありません".into());
    }
    if col(PUBLIC) != Some(PRIVATE) {
        return Err(format!("公開が「{PRIVATE}」ではありません"));
    }
    if col(START) != Some("") {
        return Err("公開開始日時が入っています".into());
    }
    for (c, why) in [
        (
            JOB_KIND,
            "職種id が入っています（元の店舗の職種を指すおそれがあります）",
        ),
        (MEMO, "制作メモが入っています"),
        (END, "公開終了日時が入っています"),
    ] {
        if col(c) != Some("") {
            return Err(why.into());
        }
    }
    let notify = col(NOTIFY).unwrap_or("x");
    if (notify.split(',').map(str::trim))
        .filter(|a| !a.is_empty())
        .any(|a| !addresses.contains(a))
    {
        return Err("応募時の通知先に、練習で許したアドレスのほかが入っています".into());
    }
    Ok(())
}

/// 同じ原稿を二重に作らないための短い印 (CSV の中身から)
pub fn fingerprint(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(bytes);
    d.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// 掲載前の確認が OK になった求人で呼ぶ。練習の一覧の取引で、スイッチと練習の店舗の設定がそろっているときだけ、
/// 裏で CSV を作る。ほかの取引は何も読まない (既定は切)
pub fn prepare_on_ok(state: &Arc<AppState>, deal_id: &str, listing_id: &str, by: &str) {
    let env = PracticeEnv::from_env();
    if !env.on || env.hrhacker_store.is_none() {
        return;
    }
    let Some(audit) = state.audit.clone() else {
        return;
    };
    let gate = Gate::with_env(state, env.clone());
    let (deal, listing, by) = (deal_id.to_string(), listing_id.to_string(), by.to_string());
    tokio::spawn(async move {
        if !matches!(super::any_listed(&env, &audit, &[&deal]).await, Ok(true)) {
            return;
        }
        if let Err(Stopped(why)) = make(&gate, &deal, &listing, &by).await {
            tracing::warn!(target: "flow", deal = %deal, listing = %listing, "練習の HRハッカーの CSV を作りませんでした: {why}");
        }
    });
}

/// 求人の原稿 (掲載前の確認が見たもの) から CSV を作り、門を通して残す。
/// 掲載前の確認の OK の記録が無い求人は作らない。同じ原稿を続けて作っても 1 回だけ残す。
/// 作れなかった理由は、練習の画面の記録にも残す (門で断った分は門が残す)
pub async fn make(
    gate: &Gate,
    deal_id: &str,
    listing_id: &str,
    by: &str,
) -> Result<FlowActResponse, Stopped> {
    let placeholder = || Act::HrhackerCsv {
        listing_id: listing_id.to_string(),
        csv: Vec::new(),
    };
    match prepare(gate, deal_id, listing_id).await {
        Ok((name, act)) => gate.run(deal_id, &name, act, by).await,
        Err(Stopped(why)) => {
            gate.note_refused(deal_id, "作る前", &placeholder(), by, &why)
                .await;
            Err(Stopped(why))
        }
    }
}

/// 門に渡す動作と名前を作る
async fn prepare(gate: &Gate, deal_id: &str, listing_id: &str) -> Result<(String, Act), Stopped> {
    if listing_id.is_empty() || !listing_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("求人の番号が数字ではありません".into());
    }
    let store = gate
        .hrhacker_store()
        .ok_or("HRハッカーの練習の店舗（FLOW_PRACTICE_HRHACKER_STORE）が設定されていません")?
        .to_string();
    let audit = gate.audit().ok_or("記録を読めないため、作れません")?;
    let ok = (crate::flow::records::of_deal(audit, deal_id).await)
        .map_err(|_| Stopped::from("掲載前の確認の記録を読めませんでした"))?
        .into_iter()
        .any(|r| {
            r.kind == crate::flow::records::PREPUBLISH_OK
                && r.sub_id == listing_id
                && !r.value.trim().is_empty()
        });
    if !ok {
        return Err("この求人は、掲載前の確認で OK になっていません".into());
    }
    let hs = gate.hubspot().ok_or("HubSpot の鍵がありません")?;
    let record = hs
        .get_object_fresh(LISTING, listing_id, &MANUSCRIPT_PROPERTIES)
        .await
        .map_err(|_| Stopped::from("求人票を読めませんでした"))?;
    let row = hrh_manuscript(Some(&record)).map_err(Stopped)?;
    let csv = build(&row, &store).map_err(Stopped)?;
    // 名前に、今残っている CSV の時刻を入れる。原稿を戻して前と同じ中身になっても、残っている別の版と入れ替える
    let kept = (super::store::hrhacker_csv_at(audit, deal_id, listing_id).await)
        .map_err(|_| Stopped::from("作った CSV を読めませんでした"))?;
    // 残っている中身と同じなら、時刻によらず同じ名前にする (続けて押しても 1 回だけ)
    let fp = fingerprint(&csv);
    let after = match kept {
        None => "none".to_string(),
        Some((old, _)) if fingerprint(&old) == fp => "same".to_string(),
        Some((_, at)) => at,
    };
    let name = format!("{listing_id}@{fp}@{after}");
    let act = Act::HrhackerCsv {
        listing_id: listing_id.to_string(),
        csv,
    };
    Ok((name, act))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> BTreeMap<String, String> {
        BTreeMap::from([
            (JOB_ID.to_string(), "123456".to_string()),
            (STORE_ID.to_string(), "store-customer".to_string()),
            (PUBLIC.to_string(), "公開".to_string()),
            (START.to_string(), "2027-01-05 09:00".to_string()),
            ("案件名".to_string(), "架空の倉庫スタッフ".to_string()),
            (
                "仕事内容".to_string(),
                "架空の仕事\r\n\"引用\", 2 行目".to_string(),
            ),
        ])
    }

    fn read(bytes: &[u8]) -> Vec<Vec<String>> {
        let text = encoding_rs::SHIFT_JIS.decode(bytes).0.into_owned();
        let mut r = csv::ReaderBuilder::new()
            .has_headers(false)
            .from_reader(text.as_bytes());
        r.records()
            .map(|x| x.unwrap().iter().map(String::from).collect())
            .collect()
    }

    #[test]
    fn 原稿の値によらず_求人idは空_店舗は練習_公開は非公開_開始日は空() {
        let bytes = build(&row(), "store-practice").unwrap();
        let rows = read(&bytes);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], HRHACKER_COLUMNS.to_vec());
        let get = |c: &str| rows[1][HRHACKER_COLUMNS.iter().position(|x| *x == c).unwrap()].clone();
        assert_eq!(get(JOB_ID), "");
        assert_eq!(get(STORE_ID), "store-practice");
        assert_eq!(get(PUBLIC), PRIVATE);
        assert_eq!(get(START), "");
        assert_eq!(get("案件名"), "架空の倉庫スタッフ");
        // 改行・引用符・カンマも 1 つの欄のまま
        assert_eq!(get("仕事内容"), "架空の仕事\n\"引用\", 2 行目");
        assert!(check(&bytes, "store-practice", &BTreeSet::new()).is_ok());
    }

    #[test]
    fn 読み直して_4_つのどれかが外れれば渡さない() {
        let bytes = build(&row(), "store-practice").unwrap();
        let text = encoding_rs::SHIFT_JIS.decode(&bytes).0.into_owned();
        let (header, line) = text.split_once("\r\n").unwrap();
        let sjis = |t: &str| encoding_rs::SHIFT_JIS.encode(t).0.into_owned();
        for (csv, why) in [
            (
                format!("{header}\r\n{line}{line}"),
                "1 つではありません（2 行）",
            ),
            (format!("{header}\r\n"), "1 つではありません（0 行）"),
            (text.replacen("\"\",", "\"9\",", 1), "求人id"),
            (text.replace("\"非公開\"", "\"公開\""), "非公開"),
            (text.replace("\"非公開\"", "\"公開開始前\""), "非公開"),
            // 列の数が違う行
            (
                text.replacen("\"非公開\"\r\n", "\"非公開\",\"余分\"\r\n", 1),
                "行を読めません",
            ),
            (text.replacen("求人id", "求人ID", 1), "列が"),
        ] {
            let got = check(&sjis(&csv), "store-practice", &BTreeSet::new()).unwrap_err();
            assert!(got.contains(why), "{got} に {why} が無い");
        }
        assert!(check(&bytes, "store-other", &BTreeSet::new())
            .unwrap_err()
            .contains("練習の店舗"));
        assert!(check(&bytes, "", &BTreeSet::new()).is_err());
        // 公開開始日時 (83 列目) に値を入れたもの
        let mut cols = read(&bytes)[1].clone();
        cols[HRHACKER_COLUMNS.iter().position(|c| *c == START).unwrap()] = "2027-01-05".into();
        let mut w = csv::WriterBuilder::new().from_writer(Vec::new());
        w.write_record(HRHACKER_COLUMNS).unwrap();
        w.write_record(&cols).unwrap();
        let t = String::from_utf8(w.into_inner().unwrap()).unwrap();
        assert!(check(&sjis(&t), "store-practice", &BTreeSet::new())
            .unwrap_err()
            .contains("公開開始日時"));
        // Shift_JIS として読めない
        assert!(
            check(&[0x82, 0xff, 0xff], "store-practice", &BTreeSet::new())
                .unwrap_err()
                .contains("Shift_JIS")
        );
    }

    #[test]
    fn 職種id_制作メモ_公開終了日時_通知先は原稿のまま入れない() {
        let mut r = row();
        r.insert(JOB_KIND.into(), "999".into());
        r.insert(MEMO.into(), "架空の社内メモ".into());
        r.insert(END.into(), "2027-03-31".into());
        r.insert(NOTIFY.into(), "customer@example.test".into());
        let bytes = build(&r, "store-practice").unwrap();
        let rows = read(&bytes);
        for c in [JOB_KIND, MEMO, END, NOTIFY] {
            let i = HRHACKER_COLUMNS.iter().position(|x| *x == c).unwrap();
            assert_eq!(rows[1][i], "", "{c}");
        }
        // 読み直しでも、入っていれば止める。通知先は許した練習のアドレスだけ通す
        let mut cols = rows[1].clone();
        let write = |cols: &[String]| {
            let mut w = csv::WriterBuilder::new().from_writer(Vec::new());
            w.write_record(HRHACKER_COLUMNS).unwrap();
            w.write_record(cols).unwrap();
            let t = String::from_utf8(w.into_inner().unwrap()).unwrap();
            encoding_rs::SHIFT_JIS.encode(&t).0.into_owned()
        };
        let at = |c: &str| HRHACKER_COLUMNS.iter().position(|x| *x == c).unwrap();
        let allowed = BTreeSet::from(["boss+oubo@example.test".to_string()]);
        cols[at(NOTIFY)] = "boss+oubo@example.test".into();
        assert!(check(&write(&cols), "store-practice", &allowed).is_ok());
        cols[at(NOTIFY)] = "boss+oubo@example.test, customer@example.test".into();
        assert!(check(&write(&cols), "store-practice", &allowed)
            .unwrap_err()
            .contains("通知先"));
        cols[at(NOTIFY)] = String::new();
        for (c, why) in [
            (JOB_KIND, "職種id"),
            (MEMO, "制作メモ"),
            (END, "公開終了日時"),
        ] {
            let mut bad = cols.clone();
            bad[at(c)] = "x".into();
            assert!(check(&write(&bad), "store-practice", &allowed)
                .unwrap_err()
                .contains(why));
        }
    }

    #[test]
    fn 波ダッシュとマイナスは_shift_jis_の字に置き換える() {
        let mut r = row();
        r.insert("勤務時間".into(), "9時〜18時（−）".into());
        let bytes = build(&r, "store-practice").unwrap();
        let text = encoding_rs::SHIFT_JIS.decode(&bytes).0.into_owned();
        assert!(text.contains("9時～18時（－）"), "{text}");
    }

    #[test]
    fn shift_jis_で書けない文字があれば_字と場所を出して作らない() {
        let mut r = row();
        r.insert("キャッチコピー".into(), "架空の寿司🍣".into());
        let got = build(&r, "store-practice").unwrap_err();
        assert!(
            got.contains("「キャッチコピー」の 6 文字目の「🍣」"),
            "{got}"
        );
        assert!(build(&row(), "store practice").is_err());
        assert!(!valid_store("") && !valid_store("a/b") && valid_store("store-1_a"));
    }
}
