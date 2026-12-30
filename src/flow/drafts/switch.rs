//! 書く・送るのスイッチ (環境変数)。値は `off` / `button` / `auto`。
//! **未設定・空・知らない値は `off`** (書かない・送らない)。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FlowSwitchMode {
    /// 見せるだけ
    #[default]
    Off,
    /// 人が押したときだけ
    Button,
    /// 周回が書く・送る
    Auto,
}

/// 画面に返すスイッチの今の値。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FlowSwitch {
    /// 環境変数の名前
    pub name: String,
    pub mode: FlowSwitchMode,
}

/// スイッチの定義。部品のファイルに `static` で置く。
///
/// ```ignore
/// static WRITE_OWNER: Switch = Switch::button("FLOW_WRITE_OWNER");
/// // 下書きに入れる
/// switch: Some(WRITE_OWNER.read()),
/// ```
#[derive(Debug, Clone, Copy)]
pub struct Switch {
    pub name: &'static str,
    allow_auto: bool,
}

impl Switch {
    /// `button` までしか開けない (HubSpot への書き込みはこれ)。`auto` と書いても `off` になる
    pub const fn button(name: &'static str) -> Self {
        Self {
            name,
            allow_auto: false,
        }
    }

    /// `auto` も開ける (社内の決まったチャンネルへの投稿など、周回が 1 日 1 回送るもの)
    pub const fn up_to_auto(name: &'static str) -> Self {
        Self {
            name,
            allow_auto: true,
        }
    }

    pub fn mode(&self) -> FlowSwitchMode {
        self.mode_from(std::env::var(self.name).ok().as_deref())
    }

    pub fn mode_from(&self, value: Option<&str>) -> FlowSwitchMode {
        match value.map(str::trim) {
            Some("button") => FlowSwitchMode::Button,
            Some("auto") if self.allow_auto => FlowSwitchMode::Auto,
            None | Some("" | "off") => FlowSwitchMode::Off,
            Some(_) => {
                tracing::warn!(switch = self.name, "知らない値なので off として扱います");
                FlowSwitchMode::Off
            }
        }
    }

    pub fn read(&self) -> FlowSwitch {
        FlowSwitch {
            name: self.name.to_string(),
            mode: self.mode(),
        }
    }
}
