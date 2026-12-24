//! Python の夜の処理がシートに書いていた値の形を、そのまま作る。
//!
//! 元の `build_sheets.write_tsv` は値を `_flat` (Python の `str()`) で文字にし、RAW で書いていた。
//! 画面 (`handlers::cs_dashboard`) はその文字を読むので、数の書き方まで同じにする:
//! - 小数は Python の `repr(float)` (`12.0`、`0.3333333333333333`、`1e-05`、`1e+16`)
//! - 真偽は `TRUE` / `FALSE`、無い値は空
//! - 一覧・辞書は `json.dumps(..., ensure_ascii=False)` (区切りは `", "` と `": "`)
//! - タブと改行は空白に置き換える (TSV を通していたため)

/// Python の `repr(float)`。最短で元に戻る桁を使い、指数が -4 以上 16 未満なら小数、それ以外は指数で書く。
pub fn py_float(v: f64) -> String {
    if v.is_nan() {
        return "nan".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    // `{:e}` は最短で元に戻る桁を `d.ddde±x` の形で出す
    let e = format!("{v:e}");
    let (mant, exp) = e.split_once('e').unwrap_or((e.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(char::is_ascii_digit).collect();
    let sign = if neg { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let point = exp + 1; // 小数点より前の桁数
        let body = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if (point as usize) >= digits.len() {
            format!("{}{}.0", digits, "0".repeat(point as usize - digits.len()))
        } else {
            let (a, b) = digits.split_at(point as usize);
            format!("{a}.{b}")
        };
        format!("{sign}{body}")
    } else {
        let m = if digits.len() > 1 {
            format!("{}.{}", &digits[..1], &digits[1..])
        } else {
            digits
        };
        let es = if exp < 0 { "-" } else { "+" };
        format!("{sign}{m}e{es}{:02}", exp.abs())
    }
}

pub fn opt_float(v: Option<f64>) -> String {
    v.map(py_float).unwrap_or_default()
}

pub fn py_bool(b: bool) -> String {
    if b { "TRUE" } else { "FALSE" }.into()
}

fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// `json.dumps(list_of_str, ensure_ascii=False)`
pub fn json_list(items: &[String]) -> String {
    let parts: Vec<String> = items.iter().map(|s| json_str(s)).collect();
    format!("[{}]", parts.join(", "))
}

/// `json.dumps({k: bool, ...}, ensure_ascii=False)` (並びは渡した順)
pub fn json_bool_map(items: &[(&str, bool)]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|(k, v)| format!("{}: {}", json_str(k), if *v { "true" } else { "false" }))
        .collect();
    format!("{{{}}}", parts.join(", "))
}

/// TSV を通していたときと同じく、タブと改行を空白にする
pub fn cell(s: impl AsRef<str>) -> String {
    s.as_ref().replace(['\t', '\r', '\n'], " ")
}

/// Python の `float(str(v).replace(",", ""))`。読めなければ None
pub fn parse_float(v: &str) -> Option<f64> {
    let s = v.replace(',', "");
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 小数は_python_の_repr_と同じ() {
        for (v, want) in [
            (12.0, "12.0"),
            (0.5, "0.5"),
            (1.0 / 3.0, "0.3333333333333333"),
            (100000.0 / 3.0, "33333.333333333336"),
            (1e-5, "1e-05"),
            (0.0001, "0.0001"),
            (1e16, "1e+16"),
            (1.5e16, "1.5e+16"),
            (123456789012345.0, "123456789012345.0"),
            (-2.5, "-2.5"),
            (0.0, "0.0"),
            (300000.0, "300000.0"),
        ] {
            assert_eq!(py_float(v), want, "{v}");
        }
    }

    #[test]
    fn 一覧と辞書は_json_dumps_の区切り() {
        assert_eq!(json_list(&[]), "[]");
        assert_eq!(
            json_list(&["a".into(), "前=2 → 今=1".into()]),
            "[\"a\", \"前=2 → 今=1\"]"
        );
        assert_eq!(
            json_bool_map(&[("x", true), ("y", false)]),
            "{\"x\": true, \"y\": false}"
        );
    }
}

/// `json.dumps(v, ensure_ascii=False)` (区切りは `", "` と `": "`、小数は `repr(float)`)
pub fn py_dumps(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                n.to_string()
            } else {
                py_float(n.as_f64().unwrap_or(0.0))
            }
        }
        Value::String(s) => json_str(s),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(py_dumps).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, v)| format!("{}: {}", json_str(k), py_dumps(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Python の `build_sheets._flat` (セル 1 つの文字。タブ・改行はそのまま)
pub fn py_flat(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => py_bool(*b),
        Value::String(s) => s.clone(),
        Value::Number(_) | Value::Array(_) | Value::Object(_) => py_dumps(v),
    }
}
