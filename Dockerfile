# ===== フロントエンド (React) ビルドステージ (Phase 0-5, 2026-09-29) =====
# frontend/ を Vite でビルドし、成果物 (static/app/ = ハッシュ付き JS/CSS + .vite/manifest.json)
# だけをランタイムに渡す。Node 本体と node_modules はランタイムに入らない。
# node のメジャーは CI (.github/workflows/ci.yml の frontend ジョブ) の 22 と揃える。
# 版は固定する (2026-10-21 の Node.js のセキュリティ更新 22.23.4)。上げるときは下の pdf ステージも同じ版にする。
# vite.config.ts の outDir は '../static/app' なので、リポジトリと同じ並び
# (/src/frontend → /src/static/app) で置く。
FROM node:22.23.4-bookworm-slim AS web
WORKDIR /src/frontend
# package*.json が変わらない限り npm ci の層はキャッシュに乗る
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build \
    && test -f /src/static/app/.vite/manifest.json

# ===== PDF 用の部品 =====
FROM node:22.23.4-bookworm-slim AS pdf
WORKDIR /app
COPY scripts/pdf/package.json scripts/pdf/package-lock.json ./
RUN npm ci --omit=dev --ignore-scripts

# ===== ランタイムステージ =====
FROM debian:bookworm-slim

# 2026-10-23: eMudhra の中間証明書の秘密鍵の漏えい (2026-10-19 公表) への対策。
# Debian は ca-certificates 20250419~deb12u2 (2026-10-20、bookworm-security) で
# 「emSign ECC Root CA - G3」と「Comodo AAA Services root」を外した。それより前の束だと、
# 漏えいした中間証明書の通信を信頼してしまう (修正前の束で試験用サーバーにつながることを確かめた)。
# 本番の通信 (reqwest の native-tls = OpenSSL) はこの束を使う。
# apt の層が組み立てのキャッシュで使い回されると古い束のままになるので、日付を変えて層を作り直させる。
# 証明書の更新が出たら、この日付を変えて組み立て直す。
ARG CA_REFRESH=2026-10-23
RUN echo "ca-certificates refresh: ${CA_REFRESH}" && apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libssl3 \
    chromium \
    fonts-noto-cjk \
    curl \
    && rm -rf /var/lib/apt/lists/* \
    && v="$(dpkg-query -W -f='${Version}' ca-certificates)" && echo "ca-certificates ${v}" \
    && dpkg --compare-versions "${v}" ge "20250419~deb12u2"

WORKDIR /app

# ハローワークの DB (圧縮で約 310MB)。公開の Release から取る (鍵は要らない)。
# 起動時に読むのは HELLOWORK_DB_ENABLED=1 のときだけ (既定は読まない)。戻せるように画像には入れておく。
# 毎回取り直さないよう、実行ファイルや画面の COPY より前に置く。取り直すのは、ここより上が変わったとき・
# download_db.sh を直したとき・下の 2 つの ARG を変えたときだけ。
# DB を入れ替えたら DB_VERSION を必ず変える (変えないと、前の DB がキャッシュから入る)。
ARG DB_VERSION="2.2-pyramid9-force"
ARG DB_RELEASE_URL="https://github.com/makimaki1006/HR_HR/releases/download/db-v2.0/hellowork.db.gz"
COPY scripts/download_db.sh scripts/download_db.sh
RUN chmod +x scripts/download_db.sh && \
    mkdir -p data && \
    echo "DB_VERSION=${DB_VERSION}" && \
    DB_RELEASE_URL="${DB_RELEASE_URL}" scripts/download_db.sh

COPY --from=pdf /usr/local/bin/node /usr/local/bin/node
COPY --from=pdf /app/node_modules/playwright-core /app/node_modules/playwright-core
# Playwright は executablePath に絶対パスが要る (PATH を引かない)。起動に使うパスが実在することをビルド時に確かめる
ENV PDF_CHROMIUM_PATH=/usr/bin/chromium
RUN node --version && "$PDF_CHROMIUM_PATH" --version

# アプリの実行ファイル。ここでは作らず、GitHub Actions (.github/workflows/release-binary.yml) が
# main のコミットごとに作って Release (app-binaries) に置いた物を取る。
# 2027-01-01: アプリの本体の rustc 1 本が、Render のビルドの機械の上限 (8GB) を超えるようになったため。
# 取るのはビルド中のコミットの物だけ。無い・sha256 が合わないときは、ここで必ず失敗する (古い物は入れない)。
# main に入れた直後は、Actions ができるまで最長 40 分待つ。
# 作る側は rust:1.98-slim-bookworm。土台の debian:bookworm-slim と glibc をそろえるため、片方だけ上げない。
# RENDER_GIT_COMMIT は Render が入れる。手元では --build-arg RENDER_GIT_COMMIT=$(git rev-parse HEAD) を付ける。
# この ARG はコミットごとに変わるので、これより上に置かない (上の層のキャッシュが毎回外れる)。
COPY scripts/download_app_binary.sh scripts/download_app_binary.sh
ARG RENDER_GIT_COMMIT=""
RUN bash scripts/download_app_binary.sh rust_dashboard "${RENDER_GIT_COMMIT}" /app/rust_dashboard

# テンプレート（ランタイムでは不要だがディレクトリ構造維持）
COPY templates/ templates/

# 静的ファイル（CSS/JS/ガイド画像）※GeoJSONは除外、gzから起動時解凍
COPY static/css/ static/css/
COPY static/js/ static/js/
COPY static/guide/ static/guide/

# React 画面のビルド成果物。/app/{screen} が起動時に static/app/.vite/manifest.json を読む。
# 無いと /app/* は「フロントエンド未ビルド」の注記を返す (起動は止まらない)。
COPY --from=web /src/static/app/ static/app/

# 圧縮データ（起動時に自動解凍）
COPY data/geojson_gz/ data/geojson_gz/

# キーワード需要ビューア: /api/regions が実行時に読む市区町村重心CSV
COPY data/media_engine/ data/media_engine/

# Indeed 採用市場データ（分析層・gz 5.4MB）。起動時に data/indeed_insights.db へ展開する。
COPY data/indeed_insights.db.gz data/indeed_insights.db.gz

EXPOSE 9216

ENV RUST_LOG=info

# 解放したメモリが glibc のスレッドごとのキャッシュ (tcache) と arena に残って OS に返らないのを減らす。
# 手元の Linux Docker の比較 (2026-11-05) で、重い読みの後の RSS が 1.95GB→0.16GB、軽い読み 250→65MB、速さはほぼ同じ。
# 戻すときは Render の環境変数で GLIBC_TUNABLES を空にする (実行時は Render の値が優先される)。2026-11-20 ユーザー了承。
ENV GLIBC_TUNABLES=glibc.malloc.tcache_count=0

CMD ["./rust_dashboard"]
