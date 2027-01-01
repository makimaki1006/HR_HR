//! 動いている版 (コミットの番号)。
//!
//! 画像を作るとき、`scripts/download_app_binary.sh` が、取ってきた実行ファイルの隣に
//! `<実行ファイル>.commit` を書く。動いている版はそれだけで見分ける。
//! Render の環境変数 (`RENDER_GIT_COMMIT`) は使わない。前の版に戻した (Rollback) ときに戻した先の番号になると、
//! 公式の文書で言い切れないため (2027-01-01)。画像は戻した先の物なので、隣のファイルは必ず中身と合う。

use std::path::Path;
use std::sync::OnceLock;

/// 動いている版 (40 桁)。手元・番号の無い画像では None (「分からない」)
pub fn get() -> Option<&'static str> {
    static V: OnceLock<Option<String>> = OnceLock::new();
    V.get_or_init(|| read(&std::env::current_exe().ok()?))
        .as_deref()
}

/// `/health` の `commit` に出す文字
pub fn label() -> &'static str {
    get().unwrap_or("unknown")
}

fn read(exe: &Path) -> Option<String> {
    let mut file = exe.as_os_str().to_owned();
    file.push(".commit");
    let sha = std::fs::read_to_string(file).ok()?.trim().to_string();
    let ok = sha.len() == 40 && sha.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
    ok.then_some(sha)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 隣のファイルの番号だけを使い_無い_形が違うなら分からないとする() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("rust_dashboard");
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(read(&exe), None);
        for (text, want) in [
            (format!("{sha}\n"), Some(sha.to_string())),
            (String::new(), None),
            (sha[..12].to_string(), None),
            (sha.to_uppercase(), None),
        ] {
            std::fs::write(dir.path().join("rust_dashboard.commit"), &text).unwrap();
            assert_eq!(read(&exe), want, "{text}");
        }
        // 試験の実行ファイルの隣には無い
        assert_eq!((get(), label()), (None, "unknown"));
    }
}
