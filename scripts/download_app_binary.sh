#!/bin/bash
# GitHub Actions が作った実行ファイルを、コミットの番号で取ってくる (画像を作る途中で使う)。
# 使い方: download_app_binary.sh <実行ファイルの名前> <コミット (40 桁)> <置く場所>
#
# 隣に <置く場所>.commit (コミットの番号) も書く。アプリはこれで動いている版を見分ける (src/app_commit.rs)。
#
# このコミットの物が無い・sha256 が合わないときは必ず失敗する。別のコミットの物は入れない。
# main に入れた直後は Actions がまだ作っている途中のことがあるので、BINARY_WAIT_SECS まで待つ。
set -euo pipefail

name=$1 commit=$2 dest=$3
wait_secs=${BINARY_WAIT_SECS:-2400}
base=${BINARY_BASE_URL:-https://github.com/makimaki1006/HR_HR/releases/download/app-binaries}

if ! [[ "$commit" =~ ^[0-9a-f]{40}$ ]]; then
    echo "ERROR: コミットの番号 (40 桁) が渡されていません: '${commit}'"
    echo "Render では RENDER_GIT_COMMIT が自動で入ります。手元では --build-arg RENDER_GIT_COMMIT=\$(git rev-parse HEAD) を付けてください (main に入ったコミットだけ)。"
    exit 1
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
file="${name}-${commit}.gz"
sums="SHA256SUMS-${commit}.txt"

# SHA256SUMS は最後に置かれるので、これがあれば実行ファイルもそろっている
deadline=$((SECONDS + wait_secs))
until curl --fail --silent --show-error --location --connect-timeout 30 --max-time 60 \
        --output "$tmp/$sums" "$base/$sums"; do
    if [ "$SECONDS" -ge "$deadline" ]; then
        echo "ERROR: ${commit} の実行ファイルがありません (${wait_secs} 秒待ちました)。"
        echo "GitHub の Actions「Release binary」がこのコミットで成功しているかを見てください。古いコミットなら、同じ画面の Run workflow で作り直せます。"
        exit 1
    fi
    echo "まだありません。Actions ができるのを待っています (あと $((deadline - SECONDS)) 秒まで)"
    sleep 20
done

line=$(grep -E "^[0-9a-f]{64}  ${file}\$" "$tmp/$sums") || {
    echo "ERROR: ${sums} に ${file} の行がありません"
    exit 1
}
curl --fail --silent --show-error --location --connect-timeout 30 --max-time 300 \
    --retry 5 --retry-delay 5 --retry-all-errors --output "$tmp/$file" "$base/$file"
(cd "$tmp" && echo "$line" | sha256sum --check --strict -) || {
    echo "ERROR: ${file} の sha256 が合いません"
    exit 1
}

gzip -dc "$tmp/$file" > "$tmp/bin"
chmod 755 "$tmp/bin"
# この画像に無いライブラリを使っていないか
if ldd "$tmp/bin" | grep "not found"; then
    echo "ERROR: 実行に要るライブラリがこの画像にありません"
    exit 1
fi
mv "$tmp/bin" "$dest"
echo "$commit" > "$dest.commit"
echo "${name}: ${commit} の実行ファイルを入れました ($(stat -c%s "$dest") バイト)"
