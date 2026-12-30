//! 部品の設定 (文面・しきい値・割り当ての決まり)。
//!
//! 既定はコードに置き、管理者が保存した値 (監査 Turso の `flow_settings`、キーの頭は `draft:`) があればそれを使う。
//! 公開リポジトリなので、既定に社員のアドレス・顧客名・シートの ID を書かない。

use serde_json::{json, Value};

/// `flow_settings` のキーの頭 (決まりの表のキーと混ざらないように)
pub const KEY_PREFIX: &str = "draft:";

/// 設定 1 つ。部品のファイルに `static` で置き、`Drafter::settings` で返す。
pub struct SettingSpec {
    /// 例 `mail_templates.apo_invite`
    pub key: &'static str,
    /// 画面に出す名前
    pub label: &'static str,
    pub default: fn() -> Value,
    /// 保存の前と読むときの形の検査。`Err` は人に見せる文
    pub check: fn(&Value) -> Result<(), String>,
}

/// 保存された値の形が合えばそれ、無い・合わなければ既定
pub fn effective(spec: &SettingSpec, stored: Option<&Value>) -> Value {
    match stored {
        Some(v) if (spec.check)(v).is_ok() => v.clone(),
        Some(_) => {
            tracing::warn!(
                key = spec.key,
                "保存された設定の形が合わないので既定を使います"
            );
            (spec.default)()
        }
        None => (spec.default)(),
    }
}

/// 文面 (空でない文字列) の検査
pub fn check_text(v: &Value) -> Result<(), String> {
    match v.as_str().map(str::trim) {
        Some(s) if !s.is_empty() && s.chars().count() <= 10_000 => Ok(()),
        _ => Err("空でない 10,000 字までの文にしてください".into()),
    }
}

/// 0 以上の整数の検査
pub fn check_count(v: &Value) -> Result<(), String> {
    match v.as_u64() {
        Some(n) if n <= 100_000 => Ok(()),
        _ => Err("0〜100000 の整数にしてください".into()),
    }
}

/// 文面の `{名前}` を値に置き換える。値の無い `{名前}` はそのまま残す (人が気づけるように)
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let hit = rest.find('}').and_then(|j| {
            let (_, v) = values.iter().find(|(k, _)| *k == &rest[1..j])?;
            Some((v, j + 1))
        });
        match hit {
            Some((v, n)) => {
                out.push_str(v);
                rest = &rest[n..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// FS の割り当ての決まり (アポの引き渡しと、再契約の先の両方が使う)。
/// `owner_id` (HubSpot の担当者の番号) が空なら 1 人に決めず、候補を出して人が選ぶ
pub static FS_ASSIGN: SettingSpec = SettingSpec {
    key: "fs_assign",
    label: "新規営業の割り当て",
    default: || json!({ "owner_id": "" }),
    check: |v| match v.get("owner_id").and_then(Value::as_str) {
        Some(s) if s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit()) => Ok(()),
        _ => Err("owner_id は HubSpot の担当者の番号か空にしてください".into()),
    },
};
