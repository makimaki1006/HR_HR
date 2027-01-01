# 毎朝の数を夜の機械で動かす（3-1）

- 作成: 2026-12-30
- 対象: 夜の機械（Render）への切り替えを検討する人、3-1 の実装者
- 決定: D01（毎朝の数は夜の機械へ移せる形まで作る。切り替えは費用を見せてから）・D14（新しく作る定期の処理は HR_HR 側に置く）
- 今の動き: Mac の `~/rikurozi-ops-work/daily/run.sh`（Orca の自動実行、朝 7:30）。**この PR では Mac の動きを変えない**（`run.sh` も書き換えない）
- 2027-01-01: ディスクの無い cron と R2 で動かすことに決まった。新しい形は [`night-cron.md`](night-cron.md)

## 1. この PR でやったこと・やらないこと

やったこと:

- 夜の機械用の設定の読み方（`src/rikurozi_ops/night.rs`）
- 貼る前に確かめるサブコマンド `rikurozi_ops night-check`（`src/rikurozi_ops/cli.rs`・`src/bin/rikurozi_ops.rs` 経由）
- 手順と設定の一覧（この文書）と、費用の見積もり
- 試験（`src/rikurozi_ops/tests_night.rs`。値はすべて架空）

やらないこと:

- Render に新しいサービス・ディスクを作らない（費用。オーナーが見積もりを見てから）
- 本物のシートに貼らない（試しは写しのシートだけ）
- Mac の自動実行を止めない・`run.sh` を書き換えない
- 本物の DB（`~/rikurozi-ops-work/` の中）を開かない

この PR の段階では、費用もシートへの書き込みも起きない（夜の機械のサービスを作っていない。`night-check` は、`RIKUROZI_OPS_SHEET_REAL` に正しく入っている本物のシートなら必ず止める。許可の設定 `RIKUROZI_OPS_ALLOW_REAL_SHEET=1` を入れたときだけ貼れる。REAL の書き間違いで開く穴は 9.1）。費用が出るのは、サービスとディスクを作ったときから。

## 2. 設定の一覧

### 2.1 `night-check` が読む環境変数（5 つ）

| 変数 | 用途 | 形 | 無いとき |
|---|---|---|---|
| `RIKUROZI_OPS_DB_PATH` | DB の置き場所（ディスクのパス 1 つ） | 絶対パス | 止まる |
| `RIKUROZI_OPS_SHEET_COPY` | 試しの貼り先（写しのシートの ID） | カンマ区切りで複数可 | 止まる |
| `RIKUROZI_OPS_SHEET_REAL` | 本物のシートの ID（貼ってはいけない先） | カンマ区切りで複数可。**本物は全部入れる（2 枚なら 2 枚とも）** | 止まる（写しが本物でないことを確かめられないため） |
| `RIKUROZI_OPS_SHEET_ID_MIN_LEN` | シートの ID の最小の長さ（仮の既定は 20） | 1 以上の整数 | 既定の 20 で動く |
| `RIKUROZI_OPS_ALLOW_REAL_SHEET` | 本物のシートに貼ることを許す設定（切り替えのときにだけ入れる） | `1` だけ（`true`・`on`・前後の空白つきでは効かない） | 止まる（本物のシートには貼れない） |

- 値（鍵・シートの ID）は、コードにもこの文書にも書かない。Render の環境変数（または secret）としてだけ入れる。
- DB の置き場所は、この 5 つのほかに `rikurozi_ops` の各サブコマンドの `--db` でも指定できる。夜の機械では環境変数 1 つに寄せる（`--db` を付けない）。
- `RIKUROZI_OPS_DB_PATH` を入れ忘れると、既定の `data/rikurozi_ops/mock.db`（作業ディレクトリの中）が使われ、容器を作り直したときに DB が消える。だから `night-check` は「設定が無い」「相対パス」「親ディレクトリが無い」を止めて知らせる。
- シートの ID は、**形を確かめてから比べる**。英数字と `-` と `_` 以外の文字（URL・空白つき）や、最小の長さより短いものは止める。本物の ID の形が違うときは、比べずに止める。
- 本物かどうかの比べだけは、大文字小文字を区別しない（写しのシートとの比べは区別する）。
- `RIKUROZI_OPS_ALLOW_REAL_SHEET` は、オーナーの了承の後にだけ入れる（5 章）。入れていない間は、`RIKUROZI_OPS_SHEET_REAL` に正しく入っている本物のシートなら必ず止まる（REAL の書き間違いで開く穴は 9.1）。

### 2.2 夜の機械へ持っていくもの（値はこの文書に書かない）

| もの | 用途 | 夜の機械での形（未確認の所を含む） |
|---|---|---|
| 写しの段の Python（`lib/export_hs.py`・`lib/export_zoom.py`・`lib/rl40/`） | HubSpot・Zoom を読むだけ | Mac では鍵をリポジトリの外の鍵ファイルから読む。夜の機械では同じ名前の環境変数（`HUBSPOT_ACCESS_TOKEN`・`ZOOM_ACCOUNT_ID`・`ZOOM_CLIENT_ID`・`ZOOM_CLIENT_SECRET`）で渡す形へ直す必要がある（**未確認**。直すのは切り替えの前） |
| 貼り付けの Python（`lib/paste_sheets.py`・`lib/feedback_sheet.py`） | シートに貼る・FB の記録を読む | 認証は gws（Google Workspace CLI）。Mac は対話の OAuth ログイン済み。夜の機械では `GOOGLE_WORKSPACE_CLI_TOKEN` か `GOOGLE_WORKSPACE_CLI_CREDENTIALS_FILE` を使う形になる（**未確認**。期限の扱いと、写しのシートへの権限を確かめる） |
| 設定ファイル（`config.json` 相当） | 貼り先・会社の休み | 本物の設定の写しを作り、`sheets[].spreadsheet_id` を写しのシートの ID に差し替える。**本物の ID を残したまま `night-check` に通すと止まる** |
| 祝日表（`holidays.csv`） | 暦 | そのまま置く |
| `sqlite3` コマンド | 台帳（前回の `until`）を読む | 容器に入れる |

- これらの Python は HR_HR のリポジトリには入っていない（`~/rikurozi-ops-work/daily/` にある）。夜の機械への置き方は切り替えのときに決める。
- 写しのシートは、本物のシートを複製して作る（タブ構成が同じで、`paste_sheets.py` が足りないタブを足す手間がない）。

## 3. 起動の形（コマンド）

Mac の `run.sh` と同じ順。DB の置き場所は環境変数 1 つ、貼り先は写しのシートだけ。
**止めたら先に進まない**ように、止めたい段には `|| exit 1` を付ける（警告だけの段には付けない。`set -e` は使わない）。

```sh
# 設定（値は入れない。Render の環境変数で入れる）
export RIKUROZI_OPS_DB_PATH=/var/data/ops.db      # ディスクのパス 1 つ（例）
export RIKUROZI_OPS_SHEET_COPY=<写しのシートの ID>
export RIKUROZI_OPS_SHEET_REAL=<本物のシートの ID（全部）>
# export RIKUROZI_OPS_ALLOW_REAL_SHEET=1          # 切り替えのときにだけ入れる（5 章）。今は入れない

B=rikurozi_ops
CFG=<夜の設定ファイル>            # 貼り先が写しのシートのもの
R=<1 日分の作業ディレクトリ>
UNTIL=<昨日（日本時間）>
MONTH=$(printf '%s' "$UNTIL" | cut -c1-7)

# 0. 始める前の確かめ（DB は開かない）。止めたら先に進まない
$B night-check --paste-config $CFG || exit 1

# 1. 写し（HubSpot・Zoom を読むだけ。Python）
python3 -I lib/export_hs.py   $R/handoff/hubspot $R/state/hubspot $S_HS $UNTIL || exit 1
python3 -I lib/export_zoom.py $R/handoff/zoom    $R/state/zoom    $S_ZM $UNTIL || exit 1
#    録画・案内（警告だけ。失敗しても数とシートは止めない）
python3 -I lib/rl40/export_recordings.py  $R/meetings/zoom_meetings       $R/state/rec $S_REC $UNTIL
python3 -I lib/rl40/export_invitations.py $R/meetings/hubspot_invitations $R/state/inv $S_INV $UNTIL

# 1b. 暦（祝日の一覧に、設定ファイルの会社の休みを足した表を作る。run.sh の同じスクリプト）
python3 -I - $D/holidays.csv $CFG $UNTIL $R/holidays.csv < 会社の休みを足すスクリプト> || exit 1

# 2. 取り込み〜点検
$B run-daily --hubspot $R/handoff/hubspot --zoom $R/handoff/zoom --work-dir $R/work \
  --org-provisional --holidays $R/holidays.csv --stages $R/handoff/hubspot/hubspot_stages.csv || exit 1

# 2b. 録画と取引の結び付け（警告だけ）
$B meetings-import --recordings $R/meetings/zoom_meetings --invitations $R/meetings/hubspot_invitations
$B link-recordings
$B export-links --month $MONTH --out-dir $R/links

# 2c. ユニット長の FB の記録。終了コード 3（行が 0）は失敗ではないので、止めずに先へ進む。
#     0 と 3 以外（読めないなど）は止める。取り込みは 0 のときだけ（行が 0 のときは前の記録を残す。
#     写しのシートの FB_記録 を読むので、試しの間は毎日 3 になる）
python3 -I lib/feedback_sheet.py $CFG $R/feedback.csv; rc=$?
[ "$rc" -eq 0 ] || [ "$rc" -eq 3 ] || exit 1
[ "$rc" -eq 0 ] && $B feedback-import --file $R/feedback.csv

# 3. 書き出し 6 種（1 つでも失敗したら貼らない）
$B export-summary     --month $MONTH --as-of $UNTIL --out-dir $R/export/summary     || exit 1
$B export-calls-check --month $MONTH --as-of $UNTIL --out-dir $R/export/calls_check || exit 1
$B export-stale       --as-of $UNTIL --out-dir $R/export/stale                     || exit 1
$B export-cs          --as-of $UNTIL --out-dir $R/export/cs                        || exit 1
$B export-quality     --month $MONTH --as-of $UNTIL --out-dir $R/export/quality     || exit 1
$B export-pace        --month $MONTH --as-of $UNTIL --out-dir $R/export/pace        || exit 1

# 3b. 見張り（警告だけ）。--run-status には、この回の段の成否と前の回の結果を入れた CSV を渡す
#     （run.sh と同じ形で作る。作れていないときは、警告にして前の状態を保つ）
$B export-watch --as-of $UNTIL --out-dir $R/export/watch --run-status $R/run_status.csv

# 4. 見せ分け
$B export-views --in-dir $R/export --as-of $UNTIL --out-dir $R/views || exit 1

# 5. 貼る直前の確かめ → 貼る（ここまで全部通ったときだけ）
$B night-check --paste-config $CFG || exit 1
python3 -I lib/paste_sheets.py $R/views $CFG || exit 1
```

- `S_HS`・`S_ZM`（写しの始まり）は、台帳（`ops_handoff_imports`）の前回の `until` の前日から決める（`run.sh` と同じ。`sqlite3` で読む）。**最初の 1 回は、Mac の DB をディスクへ写してから始める**（台帳が空だと期間が決められない）。
- `paste_sheets.py` の終了コード 2 は、月替わりのシートの複製の失敗（`run.sh` と同じ扱い。`|| exit 1` で止める）。
- `feedback_sheet.py` の終了コードは 3 つある（0: 行がある、1: 読めない、3: 行が 0 で失敗ではない）。3 は止めずに先へ進み、取り込みは 0 のときだけ（`run.sh` と同じ。行が 0 のときは前の記録を残す）。
- 二重に動かさない仕組み（`run.sh` の `.lock`）と、古い写しを消す段（`runs/` の 7 日・ログ 60 日）は、夜の機械の起動の仕組み（定時の実行）側で持つ。
- 定時の実行は、朝 7:00（設定）。

## 4. 貼る先の確かめ（`night-check`）

`night-check` は DB を開かない。環境変数 5 つと設定ファイルだけを見る。**出力にシートの ID は出さない**（枚数と理由だけ）。

| 止める条件 | 理由 |
|---|---|
| `RIKUROZI_OPS_SHEET_COPY` が無い・空白だけ | 試しの貼り先が無い |
| `RIKUROZI_OPS_SHEET_COPY` が `RIKUROZI_OPS_SHEET_REAL` と同じ ID を含む（大文字小文字は区別しない） | 写しのつもりが本物 |
| `RIKUROZI_OPS_SHEET_REAL` が無い | 写しが本物でないことを確かめられない |
| 写しの ID・本物の ID に形が違うもの（URL・空白つき）や短すぎるものがある | ID の書き間違い。**本物の ID の形が違うときは、比べずに止める** |
| `RIKUROZI_OPS_SHEET_ID_MIN_LEN` が 1 以上の整数でない | 設定の書き間違い |
| `RIKUROZI_OPS_DB_PATH` が無い・相対パス | 既定の作業ディレクトリに DB ができてしまう |
| `RIKUROZI_OPS_DB_PATH` の親ディレクトリが無い | ディスクが載っていない（容器の中の消える領域に DB ができてしまう） |
| 設定ファイルが読めない・JSON でない・`sheets` が無い | 貼り先が分からない |
| 貼り先が 0 枚 | 貼る先が無い |
| 貼り先の ID が空 | ID が無いと `paste_sheets.py` が新しいシートを作る |
| 貼り先の ID に形が違うもの（空白つき・URL）や短すぎるもの | 貼り付けの道具は ID をそのまま使う（空白つきのままだと貼れない） |
| 貼り先が本物のシート | 本物に貼ってしまう。`RIKUROZI_OPS_ALLOW_REAL_SHEET=1` を入れたときだけ許す |
| 貼り先が写しのシートではない（許可の設定を入れていても同じ） | 設定の間違い |

- 終了コード: 通れば 0、止める理由があれば 1、引数が違う・足りなければ 2。
- 通ったときの出力は `night-check ok db_path=absolute copy_ids=… real_ids=… targets=… allow_real=off` の 1 行（許可の設定を入れたときだけ `allow_real=on`）。
- 止める理由は 1 行ずつ標準エラーへ出す（`night-check: …`）。設定ファイルの中身（ID・名前）はエラー文に出さない。
- 始める前と、貼る直前の **2 回**通す（設定ファイルは貼る直前に読み直す）。
- 形と完全一致の比べでは見つからない間違いがある（本物の ID の 1 字違い・本物の ID の書き忘れ・COPY と REAL の入れ替え）。**`RIKUROZI_OPS_SHEET_REAL` は本物のシートを全部入れる**こと。残る穴は 9 章。

## 5. 入れるときの手順・戻すとき

入れるとき:

1. マージ → この文書の見積もり（6 章）をオーナーに見せる。
2. 了承の後に、夜の機械（サービスとディスク）を作る。**この PR では作らない。**
3. 写しのシートを作り、`RIKUROZI_OPS_SHEET_COPY` と `RIKUROZI_OPS_SHEET_REAL`（本物のシート全部）を入れる。Mac の DB をディスクへ写す。
4. **試しの間は、夜の機械で使う Google のアカウントを「写しのシートだけを共有した専用のサービスアカウント」にする。本物のシートは共有しない。** 設定を書き間違えても、本物のシートには貼れない（9.1 の穴は、この権限の無い間だけ安全）。
5. 7 日間、Mac の結果と並べる（貼るのは写しだけ。本物に貼るのは Mac だけ）。件数の突き合わせは別の確認役が行う。
6. 切り替えの前に、貼る直前にシートの名前を読む確かめ（名前に「写し」が付いていなければ止める）を作る。**今はまだ無い**（9.1）。
7. 切り替えの日に、オーナーの了承の後に `RIKUROZI_OPS_ALLOW_REAL_SHEET=1` を足し、夜の設定ファイルの貼り先を本物のシートにする。**このときに限り、本物のシートをそのアカウントに共有する。**
8. Mac の自動実行を止める。

- **本物のシートに貼れるのは `RIKUROZI_OPS_ALLOW_REAL_SHEET=1` を足したときだけ。** その設定が無い今は、`RIKUROZI_OPS_SHEET_REAL` に正しく入っている本物のシートなら `night-check` が必ず止める（3 章の `|| exit 1` で、貼る段まで進まない）。REAL の書き間違い（1 字違い・書き忘れ・入れ替え）で穴が開く点は 9.1。
- 許可の設定を入れていても、写しでも本物でもないシートは止まる。

戻すとき: 逆（`RIKUROZI_OPS_ALLOW_REAL_SHEET` を外す → 夜の機械の貼り先を写しに戻す → Mac の自動実行を戻す）。夜の機械の DB は消さずに残す（台帳が次の回の期間を決めるため）。

## 6. 費用の見積もり

### 6.1 料金表の値（2026-12-30 に Render の公開ページで見た値）

出典: <https://render.com/pricing>（Services & Workers・Cron Jobs・Workspace features）、<https://docs.render.com/disks>、<https://docs.render.com/cronjobs>（2026-12-30 取得）

| もの | 料金表の値 |
|---|---|
| 永続ディスク | $0.25 / GB / 月 |
| バックグラウンドワーカー（1 CPU・2 GB RAM） | $25 / 月 |
| バックグラウンドワーカー（0.5 CPU・512 MB RAM） | $7 / 月 |
| cron ジョブ（1 CPU・2 GB RAM） | $0.00058 / 分（秒単位の按分） |
| cron ジョブ（0.5 CPU・512 MB RAM） | $0.00016 / 分 |
| cron ジョブの最低料金 | 1 つにつき月 $1 |

- ディスクを付けられるのは web サービス・private サービス・バックグラウンドワーカーだけ。**cron ジョブにはディスクを付けられない**（Render のドキュメント「You can't add a disk to a cron job service」）。
- ディスクを足すと、そのサービスはゼロダウンタイムのデプロイができなくなる（Render のドキュメント）。
- ディスクの大きさはあとから増やせるが、**減らせない**（Render のドキュメント「You can increase your disk's size later, but you can't decrease it」）。大きく作りすぎると、使わない分も払い続ける。

### 6.2 測る値（未測定）

| 値 | 状態 | 測り方 |
|---|---|---|
| ディスクの大きさ | **未測定**。仕様の見込みは 5GB だが、**5GB では足りない見込み。10GB 以上で見る**（DB は毎日増える。実測の値は社内の資料に置き、この文書には書かない） | 切り替えの前に、Mac の DB と 1 日分の写しの大きさを測る（本物の DB はこの作業では開かない） |
| 1 回の実行時間 | **未測定** | 夜の機械で 1 回流し、`run.sh` と同じ `elapsed=` を記録する |
| 使うメモリ | **未測定** | 512 MB のワーカーで足りるかを、夜の機械で 1 回流して確かめる |

### 6.3 計算

- ディスク: 10GB × $0.25 = **約 $2.50 / 月**（20GB なら約 $5。5GB では足りない見込み）
- 機械（DB をディスクに置く場合）: バックグラウンドワーカー 1 CPU・2GB = **$25 / 月**（常時動くので、毎朝の 1 回以外も課金される）
- 合計の見込み: **約 $27.50 / 月**（ディスク 10GB・ワーカー 1 CPU・2GB。20GB なら約 $30）
- 512 MB のワーカー（$7 / 月）で足りるかは、使うメモリを測ってから決める（未確認）。足りれば、ディスク 10GB と合わせて **約 $9.50 / 月**。
- 参考（ディスク無しで済む場合）: cron ジョブ 1 CPU・2GB なら 1 回 N 分 × $0.00058 × 30 日 = N × $0.0174 / 月（最低 $1 / 月）。N が未測定なので金額も未確定。**ただし cron ジョブにはディスクを付けられない**ので、DB をディスクに置く今の形では使えない。

- 既存の HR_HW（web サービス）にディスクが既にあるか、ワークスペースのプラン（Pro $25/月）に払っているかは **未確認**。見る場所: Render のダッシュボードの Billing と、各サービスの Disk のページ。

## 7. コンテナでの確かめ方（架空の小さなデータ）

Docker が動く環境で、リポジトリのソースから `rikurozi_ops` をビルドし、**架空の小さなデータ**（`src/rikurozi_ops/fixtures/`）で 3 章の形を 1 回流す。本物の DB・本物のシート・鍵には触らない。

```sh
# ビルド（作業場に target/ を作らない。コンテナの中の volume に置く）
docker volume create rikurozi-night-target
docker run --rm -v "$PWD:/src:ro" -v rikurozi-night-target:/target -w /src \
  rust:1.98-slim-bookworm bash -c '
    export PATH=/usr/local/cargo/bin:$PATH
    apt-get update -qq && apt-get install -y -qq --no-install-recommends pkg-config libssl-dev build-essential
    cargo build --locked --bin rikurozi_ops --target-dir /target'

# 1 回流す（DB は載せた volume の上。写しの ID・本物の ID は架空の値）
docker volume create rikurozi-night-disk
docker run --rm -v rikurozi-night-target:/target:ro \
  -v "$PWD/src/rikurozi_ops/fixtures:/fixtures:ro" -v rikurozi-night-disk:/disk \
  -w /work rust:1.98-slim-bookworm bash <手順のスクリプト>
```

流す中身（`run.sh` の段と同じ順。写しの段は fixtures の受け渡しを写して使う）:

```sh
export RIKUROZI_OPS_DB_PATH=/disk/ops.db
export RIKUROZI_OPS_SHEET_COPY=fictional-copy-sheet-a,fictional-copy-sheet-b
export RIKUROZI_OPS_SHEET_REAL=fictional-real-sheet-a,fictional-real-sheet-b
B=/target/debug/rikurozi_ops
R=/work/runs/2027-01-07
E=$R/export
V=$R/views
mkdir -p /disk $R/handoff/hubspot $R/handoff/zoom $R/work
# 受け渡し（HubSpot・Zoom）を /work へ写し、担当者の一覧を足す
cp /fixtures/hubspot_export/* $R/handoff/hubspot/ && cp /fixtures/org/hubspot_owners.csv $R/handoff/hubspot/
cp /fixtures/zoom_export/* $R/handoff/zoom/     && cp /fixtures/org/zoom_phone_users.csv $R/handoff/zoom/
# 夜の設定ファイル（貼り先は写しのシートだけ。ID は架空）
cat > /work/night-config.json <<'JSON'
{"sheets": [
  {"label": "貼り先", "view": "all", "spreadsheet_id": "fictional-copy-sheet-a"},
  {"label": "貼り先", "view": "units/u-provisional", "spreadsheet_id": "fictional-copy-sheet-b"}
]}
JSON
# 1) 始める前の確かめ → 2) run-daily → 3) 書き出し 6 種 → 4) 見張り → 5) 見せ分け → 6) 貼る直前の確かめ
$B night-check --paste-config /work/night-config.json
$B --now 2027-01-12T03:00:00Z run-daily --hubspot $R/handoff/hubspot --zoom $R/handoff/zoom \
  --work-dir $R/work --org-provisional --holidays /fixtures/org/holidays.csv --stages /fixtures/check/hubspot_stages.csv
$B --now … export-summary --month 2027-01 --as-of 2027-01-07 --out-dir $E/summary   # ほか 5 種も同じ形
$B --now … export-watch --as-of 2027-01-07 --out-dir $E/watch
$B --now … export-views --in-dir $E --as-of 2027-01-07 --out-dir $V
$B night-check --paste-config /work/night-config.json
```

2026-12-30 に確かめた結果（件数だけ。値はすべて架空）:

| 段 | 結果 |
|---|---|
| ビルド | `cargo build --locked --bin rikurozi_ops` が通る（debug、3 分 16 秒） |
| `night-check`（正しい設定） | `night-check ok db_path=absolute copy_ids=2 real_ids=2 targets=2`、終了コード 0 |
| `night-check`（写しの ID が無い） | 止めて終了コード 1 |
| `night-check`（写しの ID が本物と同じ） | 止めて終了コード 1 |
| `night-check`（貼り先が本物） | 止めて終了コード 1 |
| `night-check`（貼り先の ID が無い） | 止めて終了コード 1 |
| `night-check`（貼り先が写しではない） | 止めて終了コード 1 |
| `night-check`（DB の親ディレクトリが無い） | 止めて終了コード 1 |
| `run-daily` | 全段 ok（`ingest lines=15 applied=15 rejected=0`・`org units=1 members=6`・`calendar days=59 business_days=38`・`derive created=4`） |
| 書き出し 6 種 | 全部終了コード 0（`progress_rows=14`・`rows=6 flagged_days=1`・`deals=0`・`engagements=0`・`yomi_rows=0 appointment_rows=3`・`rows=14 no_target=14`） |
| `export-watch` | 終了コード 0（`alerts=0 rules_data_pending=17`） |
| `export-views` | 終了コード 0（`files=20 members=0 units=1`） |
| DB | 載せた volume の上（`/disk/ops.db`）にできた |
| かかった時間 | 1 秒未満（**架空の小さなデータ。本物のデータでの実行時間ではない**） |

- 上の表は、2026-12-30 のレビューより前に確かめた形。**そのあと足した「ID の形の確かめ」「本物との大文字小文字を区別しない比べ」「本物のシートに貼る許可の設定」「ID の最小の長さ」は、試験（`tests_night.rs`）で確かめていて、コンテナでは流し直していない。** 通ったときの 1 行には `allow_real=off` が付くようになる。

- 止めたときの文には、シートの ID は出ない（枚数と理由だけ）。
- 写しの段（HubSpot・Zoom を読む Python）と貼り付け（`paste_sheets.py`）は、鍵と Google の認証が要るのでコンテナでは流していない。確かめたのは「`night-check` の止め方」と「`run-daily` → 書き出し → 見せ分け までの形」。
- **Mac の同じ日の件数（R1〜R26）との突き合わせは別の確認役が行う**（この作業では本物の DB を開かない。上の件数は架空のデータなので、Mac の数とは合わない）。
- ビルドは debug（`cargo build --bin rikurozi_ops`）。確かめるのは「コマンドの形・環境変数の形・`night-check` の止め方」で、速度ではない。

## 8. 仮に決めたこと

| 仮 | 中身 | 理由 | ほかの選び方 | 変え方 |
|---|---|---|---|---|
| 仮 | `RIKUROZI_OPS_SHEET_REAL` が無いときも止める | 写しが本物でないことを確かめられない | 本物の ID を入れずに、写しの ID だけで動かす | `night.rs` の `from_lookup` |
| 仮 | 貼り先の ID が空のときも止める | ID が無いと `paste_sheets.py` が新しいシートを作る | 空を許す | `night.rs` の `check_targets` |
| 仮 | 貼り先が写しの ID の一覧に無いときも止める | 設定の間違い（別のシートへの貼り替え）を先に止める | 本物の ID だけを止める | `night.rs` の `check_targets` |
| 仮 | 貼り先が 0 枚のときも止める | 設定の不備 | 0 枚で通す | `night.rs` の `check_targets` |
| 仮 | DB の親ディレクトリが無いときも止める | ディスクが載っていないまま走るのを止める | 止めるのは設定の誤りだけ | `night.rs` の `check` |
| 仮 | シートの ID は形を確かめる（英数字と `-` と `_` だけ・最小の長さ 20） | URL や書き間違いを、比べる前に止める | 形を見ない | `night.rs` の `id_shape_problem`、長さは `RIKUROZI_OPS_SHEET_ID_MIN_LEN` |
| 仮 | 本物の ID の形が違うときは、比べずに止める | 比べ相手がいない（URL で書かれた場合など） | 既定の形だけ直す | `night.rs` の `from_lookup` |
| 仮 | 本物かどうかの比べだけ、大文字小文字を区別しない | 大文字小文字の書き間違いは本物と見て止める | 区別する | `night.rs` の `contains_ignoring_case` |
| 仮 | 本物のシートに貼れるのは `RIKUROZI_OPS_ALLOW_REAL_SHEET=1` のときだけ（`true`・`on`・空白つきでは効かない） | 切り替えは明示の設定を 1 つ足したときだけ。設定が無い今は、`RIKUROZI_OPS_SHEET_REAL` に正しく入っている本物のシートなら必ず止める | 常に許す・別の名前 | `night.rs` の `from_lookup` |
| 仮 | 手順の段は `|| exit 1` で止める（`set -e` は使わない） | 警告だけの段があるので、段ごとに止める | 全体に `set -e` | 手順（3 章） |
| 仮 | `night-check` は始める前と貼る直前の 2 回 | 貼る直前に設定を読み直す | 1 回だけ | 手順（3 章） |

## 9. 確かめていないこと・残る穴

### 9.1 残る穴（形と完全一致の比べでは見つからない）

- 本物の ID の **1 字違い**（`RIKUROZI_OPS_SHEET_REAL` を 1 字間違える）
- 本物の ID の **書き忘れ**（本物 2 枚のうち 1 枚だけ入れる。残りの 1 枚が写しの設定と貼り先にある）
- **COPY と REAL の入れ替え**（設定ファイルを Mac から写して ID を差し替え忘れる）

これらは `night-check` では止められません（試験で「通る」ことを確かめてあります）。確実なのは、**貼る直前にシートの名前を読み、「写し」が付いていなければ止める**ことです。**この確かめはまだ作っていません。切り替えの前に作ります。** それまでの間は、`RIKUROZI_OPS_SHEET_REAL` に本物のシートを全部入れること。

- 試しの間は、夜の機械で使う Google のアカウントを「写しのシートだけを共有した専用のサービスアカウント」にし、本物のシートを共有しない（5 章 4）。その間は、設定を書き間違えても本物のシートには貼れない。**本物のシートを共有するのは、切り替えの日（5 章 7）だけ。**
- 切り替えの日以降は、この穴がそのまま本物への貼り替えミスにつながる。

### 9.2 確かめていないこと

- 本物のデータで 1 回流し、Mac の同じ日の件数（R1〜R26）と全部合うか（**別の確認役がする**）
- 1 回の実行時間、ディスクの大きさ、使うメモリの実測（6.2）
- 夜の機械での gws の認証（期限の扱い・写しのシートへの権限・Drive の権限）
- 写しの段の Python を環境変数で動かす形への直し（2.2）
- Render の既存のディスクとプラン（6.3）
- Render の側で定時の実行（7:00）を作る手順
- 2026-12-30 のレビューで足した確かめ（ID の形・許可の設定・ID の最小の長さ）を、コンテナで流し直すこと（7 章。試験では確かめてあります）

### 9.3 夜の機械で動かすのに、まだ足りないもの

切り替えのときに漏れないように、2026-12-30 のレビューで挙がった分を書いておきます。

- **つなぐ先**
  - HubSpot・Zoom の鍵を環境変数で読む形（`lib/apis.py`・`lib/rl40/hs.py`・`lib/rl40/zoomc.py` が Mac の鍵ファイルの場所を直書き）
  - gws の導入と認証（Mac は人がログインしたもの。期限が切れたときの扱いも要る）
  - gws の Drive の権限（月替わりに `paste_sheets.py` がシートを複製する）
  - 写しのシート 2 枚（FB の記録は写しでは空になる）
- **機械**
  - `rikurozi_ops`・python3・sqlite3・gws の入ったイメージ（今の Dockerfile は `rust_dashboard` しか作らない）
  - `run.sh` の Linux 版（今は zsh と Mac の `date` の書き方、`/opt/homebrew` が前提）
  - `lib/`・`config.json`・`holidays.csv` の置き方（リポジトリの外にある）
  - 最初の DB の運び方
  - 顧客の情報を Render のディスクに置いてよいかの了承と、控えの取り方（Render の自動の控えは 7 日分）
- **起動の形**
  - `run_status.csv` を作る段（3 章は注記だけ）
  - 読み始めの日（`S_HS`・`S_ZM`）の計算（3 章は文だけ）
- **毎日回すために**
  - 定時に始める仕組み（ワーカーは動き続ける。cron にはディスクを付けられない）
  - 二重に動かさない仕組み、古い写しとログの掃除
  - 失敗の知らせ
  - 途中でデプロイ・再起動が来たときのやり直し
- **切り替えの前に**
  - 貼る直前にシートの名前を読む確かめ（9.1）
  - 本物に貼ることを許す設定 `RIKUROZI_OPS_ALLOW_REAL_SHEET=1`（5 章。了承の後にだけ入れる）
