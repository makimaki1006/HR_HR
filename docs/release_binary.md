# 本番の実行ファイルを GitHub Actions で作る

2027-01-01 から。アプリの本体 (lib) をコンパイルする rustc 1 本の使うメモリが、Render のビルドの機械の上限 (8GB) を超え、本番に出せなくなったため。

## 流れ

1. main に入ると、`.github/workflows/release-binary.yml` (Release binary) が `rust:1.98-slim-bookworm` の中で `rust_dashboard` と `consulting_sync` を作る。最適化の設定は `Cargo.toml` の `[profile.release]` のまま。
2. 本番と同じ `debian:bookworm-slim` の中で起動し、`/health` が返ることを確かめる (DB・鍵なし)。
3. Release `app-binaries` に 3 つ置く: `rust_dashboard-<コミット>.gz`・`consulting_sync-<コミット>.gz`・`SHA256SUMS-<コミット>.txt`。新しいほうから 10 コミット分を残し、古い物を消す (消すのは、この Release の中の、この名前の物だけ)。
4. Render が画像を作るとき、`scripts/download_app_binary.sh` がビルド中のコミット (`RENDER_GIT_COMMIT`) の物だけを取り、sha256 を確かめて入れる。まだ無ければ最長 40 分待つ。無い・合わないときは必ず失敗し、別のコミットの物は入れない (動いている本番はそのまま)。

書き込める権限 (`contents: write`) を持つのは置く job だけで、コードをビルドする job は読むだけ。PR からは動かない。sha256 は壊れた物・取り違えを見つけるためのもので、リポジトリに書ける人による差し替えは防げない (main に書けるのと同じ扱い)。

## 困ったとき

| 起きたこと | すること |
|---|---|
| 画像のビルドが「実行ファイルがありません」で失敗 | そのコミットの Release binary が成功しているかを見る。失敗なら Re-run、成功していれば Render でもう一度デプロイする |
| 10 コミットより古いコミットを出したい | Actions の Release binary → Run workflow (main) に、コミットの番号 40 桁を入れて作り直す。main に入っていて、この仕組みが入った後のコミットだけ |
| 「コミットの番号が渡されていません」で失敗 | Render が `RENDER_GIT_COMMIT` をビルドに渡していない。Render の画面でデプロイの対象がコミットになっているかを見る |
| 手元で画像を作りたい | `docker build --build-arg RENDER_GIT_COMMIT=$(git rev-parse HEAD) .` (main に入ったコミットだけ) |

## メモリの余裕の見方

Release binary の実行の Summary に「ビルドの最大メモリ … / 機械 … (残り …)」が出る。機械の 75% を超えると注意が付く (失敗にはしない)。

## 戻し方

Render の中で作る形に戻すには、`Dockerfile` を前の版に戻す。ただし 8GB に収まる形にしないと、また同じ所で止まる。
