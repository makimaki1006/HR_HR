//! 口座の明細の CSV を、入金の一覧として読む (人が画面で選んだもの。どこにも残さない)。
//!
//! 銀行・会計ソフトで見出しが違うので、よくある見出しの名前から列を決める。決められなければ読まずに断る。
//! 出金の行は数えない。日付か金額を読めない行は数を返す (「入金が無い」と言い切らないため)。

use chrono::NaiveDate;
use unicode_normalization::UnicodeNormalization;

use super::payments::Deposit;
use super::read_form::{parse_amount, parse_date};

/// 選べる CSV の大きさ
pub const MAX_CSV_BYTES: usize = 5 * 1024 * 1024;
/// 1 回に照らす入金の数 (仮)
const MAX_DEPOSITS: usize = 3_000;
/// 見出しの行を探す行数 (先頭に口座名などが付く明細がある)
const HEADER_ROWS: usize = 30;

const DATE: [&str; 8] = [
    "入金日",
    "取引日",
    "お取引日",
    "日付",
    "年月日",
    "取引年月日",
    "勘定日",
    "計算日",
];
/// 入金だけの列
const IN: [&str; 12] = [
    "入金額",
    "お預入金額",
    "預入金額",
    "お預り金額",
    "預り金額",
    "預かり金額",
    "入金金額",
    "お預入れ",
    "お預入額",
    "預入額",
    "受入金額",
    "入金",
];
/// 入金と出金が混ざる列
const BOTH: [&str; 2] = ["金額", "取引金額"];
const DIRECTION: [&str; 5] = ["収支", "入出金", "入出金区分", "入払区分", "収支区分"];
const PAYER: [&str; 15] = [
    "振込名(整形)",
    "振込依頼人名",
    "振込人名",
    "お振込人名",
    "振込依頼人",
    "依頼人名",
    "摘要内容",
    "取引内容",
    "お取引内容",
    "お取り扱い内容",
    "お取扱内容",
    "内容",
    "摘要",
    "適用",
    "備考",
];
const INVOICE: [&str; 1] = ["請求書番号"];

/// 読んだ明細
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Statement {
    pub deposits: Vec<Deposit>,
    /// 明細の最初の日と最後の日 (出金の行も入れる)
    pub range: Option<(NaiveDate, NaiveDate)>,
    /// 日付か金額を読めない行の数
    pub unread: usize,
    /// 使った列の名前 (人に見せる文)
    pub columns: String,
    pub warnings: Vec<String>,
}

/// UTF-8 で読めなければ Shift_JIS として読む
fn decode(bytes: &[u8]) -> String {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::SHIFT_JIS.decode(bytes).0.into_owned(),
    }
}

/// 見出しをそろえる (全角・空白・「(円)」の違い)
fn norm(h: &str) -> String {
    let s: String = h.nfkc().filter(|c| !c.is_whitespace()).collect();
    s.trim_end_matches("(円)").to_string()
}

fn column(header: &[String], names: &[&str]) -> Option<usize> {
    names
        .iter()
        .find_map(|n| header.iter().position(|h| h == n))
}

fn day(s: &str) -> Option<NaiveDate> {
    let s: String = s.nfkc().collect();
    let first = s.split_whitespace().next()?;
    // 2026-12-25T10:00:00 の時刻は見ない
    let first = first.split('T').next()?;
    if first.len() == 8 && first.bytes().all(|b| b.is_ascii_digit()) {
        return NaiveDate::parse_from_str(first, "%Y%m%d").ok();
    }
    parse_date(first)
}

struct Columns {
    date: usize,
    amount: usize,
    /// 入金だけの列か
    only_in: bool,
    direction: Option<usize>,
    payer: usize,
    invoice: Option<usize>,
}

fn find(header: &[String]) -> Option<Columns> {
    let date = column(header, &DATE)?;
    let (amount, only_in) = match column(header, &IN) {
        Some(i) => (i, true),
        None => (column(header, &BOTH)?, false),
    };
    Some(Columns {
        date,
        amount,
        only_in,
        direction: column(header, &DIRECTION),
        payer: column(header, &PAYER)?,
        invoice: column(header, &INVOICE),
    })
}

/// 入金の行か。入出金の列が無ければ金額の符号で見る
fn is_in(direction: Option<&str>, amount: i64) -> bool {
    match direction.map(|d| d.nfkc().collect::<String>().trim().to_lowercase()) {
        Some(d) if !d.is_empty() => {
            d.contains("入金") || d == "入" || d == "1" || d == "income" || d == "収入"
        }
        _ => amount > 0,
    }
}

/// CSV を読む。列を決められない・多すぎるときは、人に見せる理由を返す
pub fn read(bytes: &[u8]) -> Result<Statement, String> {
    let text = decode(bytes);
    let tabs = text
        .lines()
        .take(HEADER_ROWS)
        .filter(|l| l.contains('\t'))
        .count();
    let commas = text
        .lines()
        .take(HEADER_ROWS)
        .filter(|l| l.contains(','))
        .count();
    let rows: Vec<Vec<String>> = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(if tabs > commas { b'\t' } else { b',' })
        .from_reader(text.as_bytes())
        .records()
        .map(|r| r.map(|r| r.iter().map(|c| c.trim().to_string()).collect()))
        .collect::<Result<_, _>>()
        .map_err(|_| "CSV の形が正しくないため読めません".to_string())?;
    let header = |r: &Vec<String>| r.iter().map(|h| norm(h)).collect::<Vec<_>>();
    let found = (rows.iter().take(HEADER_ROWS).enumerate())
        .find_map(|(i, r)| find(&header(r)).map(|c| (i, c)));
    let Some((top, c)) = found else {
        return Err(
            "日付・入金額・振込人の列が分かりません。見出しの行を「取引日,入金額,取引内容」のように直して、もう一度選んでください"
                .into(),
        );
    };
    let name = |i: usize| rows[top][i].clone();
    let mut out = Statement {
        columns: format!(
            "日付「{}」・金額「{}」・振込人「{}」",
            name(c.date),
            name(c.amount),
            name(c.payer)
        ),
        ..Default::default()
    };
    if !c.only_in && c.direction.is_none() {
        out.warnings.push(format!(
            "入金と出金を分ける列が無いので、「{}」がプラスの行を入金とみなしました",
            name(c.amount)
        ));
    }
    for (no, r) in rows.iter().enumerate().skip(top + 1) {
        let cell = |i: usize| r.get(i).map_or("", String::as_str);
        if r.iter().all(String::is_empty) {
            continue;
        }
        let on = day(cell(c.date));
        if let Some(d) = on {
            out.range = Some(out.range.map_or((d, d), |(a, b)| (a.min(d), b.max(d))));
        }
        // 入金だけの列が空の行は出金
        if c.only_in && cell(c.amount).is_empty() {
            out.unread += usize::from(on.is_none() && !cell(c.date).is_empty());
            continue;
        }
        let amount = parse_amount(cell(c.amount));
        let (Some(on), Some(amount)) = (on, amount) else {
            out.unread += 1;
            continue;
        };
        if amount <= 0 || !(c.only_in || is_in(c.direction.map(cell), amount)) {
            continue;
        }
        if out.deposits.len() == MAX_DEPOSITS {
            return Err(format!(
                "入金が {MAX_DEPOSITS} 件を超えています。期間を分けて選んでください"
            ));
        }
        out.deposits.push(Deposit {
            id: format!("{} 行目", no + 1),
            date: on,
            amount,
            payer_name: cell(c.payer).to_string(),
            memo: cell(c.payer).to_string(),
            invoice_no: (c.invoice.map(cell))
                .filter(|v| !v.is_empty())
                .map(String::from),
            ..Default::default()
        });
    }
    if out.unread > 0 {
        out.warnings.push(format!(
            "日付か金額を読めない行が {} 行あります。その分の入金は照らしていません",
            out.unread
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 銀行の明細の形の違いを読む() {
        // 先頭に口座の行・入金と出金が別の列・Shift_JIS・8 桁の日付
        let csv = "架空銀行 普通 0000000\n日付,摘要,摘要内容,支払い金額,預かり金額,差引残高\n\
                   20261201,振込,カ)カクウ,,\"110,000\",1\n2026/12/02,手数料,,440,,1\n2026/12/03,振込,テスト,,abc,1\n";
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode(csv);
        let s = read(&sjis).unwrap();
        assert_eq!(s.deposits.len(), 1);
        assert_eq!(
            (s.deposits[0].amount, s.deposits[0].payer_name.as_str()),
            (110_000, "カ)カクウ")
        );
        assert_eq!(s.deposits[0].id, "3 行目");
        assert_eq!(s.unread, 1);
        assert_eq!(
            s.range,
            Some(("2026-12-01".parse().unwrap(), "2026-12-03".parse().unwrap()))
        );
        // 1 つの金額の列と収支
        let s = read(
            "取引日,金額,収支,取引内容\n2026-12-01,5000,入金,架空\n2026-12-01,300,出金,架空\n"
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(s.deposits.len(), 1);
        assert!(s.warnings.is_empty());
        // 収支の列も無ければ符号で見て、そう書く
        let s = read("取引日,金額,内容\n2026-12-01,5000,架空\n2026-12-01,-300,架空\n".as_bytes())
            .unwrap();
        assert_eq!((s.deposits.len(), s.warnings.len()), (1, 1));
        assert!(read("a,b,c\n1,2,3\n".as_bytes()).is_err());
    }
}
