#!/bin/bash
# 毎朝の数の実行ファイル (rikurozi_ops) だけを作る。アプリの実行ファイル (build_release_binary.sh) とは別に動く。
# GitHub Actions (.github/workflows/rikurozi-ops-binary.yml) が rust:1.98-slim-bookworm のコンテナの中で動かす。
#   /src  リポジトリ (読むだけ)
#   /out  できた物
set -euo pipefail

apt-get update -qq
apt-get install -y -qq --no-install-recommends pkg-config libssl-dev build-essential >/dev/null

mkdir -p /app && cd /app
cp -r /src/. .
rustc --version
# 一番メモリを使うのは本体の lib。並列を絞って低く抑える (build_release_binary.sh の説明を参照)
cargo build --release --locked -j 2 --bin rikurozi_ops
cp target/release/rikurozi_ops /out/
