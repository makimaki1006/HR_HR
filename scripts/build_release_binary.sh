#!/bin/bash
# 本番に載せる実行ファイル (rust_dashboard・consulting_sync・rikurozi_ops) を作る。
# GitHub Actions (.github/workflows/release-binary.yml) が rust:1.98-slim-bookworm のコンテナの中で動かす。
#   /src  リポジトリ (読むだけ)
#   /out  できた物と、使ったメモリの記録
set -euo pipefail

apt-get update -qq
apt-get install -y -qq --no-install-recommends pkg-config libssl-dev build-essential >/dev/null

# 作る場所は /app に固定する (パニックの文に入るパスを、これまでの画像と同じにする)
mkdir -p /app/src && cd /app
rustc --version

# 依存だけを先に並列で作る (中身が空の本体で作り、本体の分だけ捨てる)
cp /src/Cargo.toml /src/Cargo.lock .
echo 'fn main() {}' > src/main.rs
: > src/lib.rs
cargo build --release --locked --lib
cargo clean --release -p rust_dashboard
rm -rf src
cp -r /src/. .
# 空の本体より新しくして、必ず作り直させる
touch src/main.rs src/lib.rs

# 余裕を見るため、コンテナの匿名メモリ (ファイルの控えを除いた分) の最大を記録する
( max=0
  while :; do
    now=$(awk '$1 == "anon" { print $2 }' /sys/fs/cgroup/memory.stat)
    if [ "$now" -gt "$max" ]; then max=$now; echo "$max" > /out/peak-anon-bytes; fi
    sleep 1
  done ) &
watcher=$!

# 最適化の設定は Cargo.toml の [profile.release] のまま。ここで上書きしない
# 一番メモリを使うのは本体の lib の rustc 1 本。並列を絞って低く抑える。
# 2027-01-01 の実測 (-j 1) は 8.8 GiB で、型の検査から metadata までの解析だけでほぼその量になる。
# codegen-units・LTO・opt-level を変えても 8 GiB を下回らなかった (Render の中で作るのをやめた理由)。
cargo build --release --locked -j 2 --lib
cargo build --release --locked --bin rust_dashboard --bin consulting_sync --bin rikurozi_ops
kill "$watcher"

cp target/release/rust_dashboard target/release/consulting_sync target/release/rikurozi_ops /out/
sha256sum /out/rust_dashboard /out/consulting_sync /out/rikurozi_ops
