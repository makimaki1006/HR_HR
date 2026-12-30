# 毎朝の数を夜の機械で動かす（3-1）

- 作成: 2026-12-30
- 対象: 夜の機械（Render）への切り替えを検討する人、3-1 の実装者
- 決定: D01（毎朝の数は夜の機械へ移せる形まで作る。切り替えは費用を見せてから）・D14（新しく作る定期の処理は HR_HR 側に置く）
- 今の動き: Mac の `~/rikurozi-ops-work/daily/run.sh`（Orca の自動実行、朝 7:30）。**この PR では Mac の動きを変えない**（`run.sh` も書き換えない）

## 1. この PR でやったこと・やらないこと

やったこと:

- 夜の機械用の設定の読み方（`src/rikurozi_ops/night.rs`）
- 貼る前に確かめるサブコマンド `rikurozi_ops night-check`（`src/rikurozi_ops/cli.rs`・`src/bin/rikurozi_ops.rs` 経由）
- 手順と設定の一覧（この文書）と、费用的見積もり
- 試験（`src/rikurozi_ops/tests_night.rs`。値はすべて架空）

やらないこと:

- Render に新しいサービス・ディスクを作らない（費用。オーナーが見積もりを見てから）
- 本物のシートに貼らない（試しは写しのシートだけ）
- Mac の自動実行を止めない・`run.sh` を書き換えない
- 本物の DB（`~/rikurozi-ops-work/` の中）を開かない

この PR の段階では、費用もシートへの書き込みも起きない（夜の機械のサービスを作っていない。`night-check` は写しのシートだけを許可する）。費用が出るのは、サービスとディスクを作ったときから。

## 2. 設定の一覧

### 2.1 `night-check` が読む環境変数（3 つ）

| 変数 | 用途 | 形 | 無いとき |
|---|---|---|---|
| `RIKUROZI_OPS_DB_PATH` | DB の置き場所（ディスクのパス 1 つ） | 絶対パス | 止まる |
| `RIKUROZI_OPS_SHEET_COPY` | 試しの貼り先（写しのシートの ID） | カンマ区切りで複数可 | 止まる |
| `RIKUROZI_OPS_SHEET_REAL` | 本物のシートの ID（貼ってはいけない先） | カンマ区切りで複数可 | 止まる（写しが本物でないことを確かめられないため） |

- 値（鍵・シートの ID）は、コードにもこの文書にも書かない。Render の環境変数（または secret）としてだけ入れる。
- DB の置き場所は、この 3 つのほかに `rikurozi_ops` の各サブコマンドの `--db` でも指定できる。夜の機械では環境変数 1 つに寄せる（`--db` を付けない）。
- `RIKUROZI_OPS_DB_PATH` を入れ忘れると、既定の `data/rikurozi_ops/mock.db`（作業ディレクトリの中）が使われ、容器を作り直したときに DB が消える。だから `night-check` は「設定が無い」「相対パス」「親ディレクトリが無い」を止めて知らせる。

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

```sh
# 設定（値は入れない。Render の環境変数で入れる）
export RIKUROZI_OPS_DB_PATH=/var/data/ops.db      # ディスクのパス 1 つ（例）
export RIKUROZI_OPS_SHEET_COPY=<写しのシートの ID>
export RIKUROZI_OPS_SHEET_REAL=<本物のシートの ID>

B=rikurozi_ops
CFG=<夜の設定ファイル>            # 貼り先が写しのシートのもの
R=<1 日分の作業ディレクトリ>
UNTIL=<昨日（日本時間）>
MONTH=$(printf '%s' "$UNTIL" | cut -c1-7)

# 0. 始める前の確かめ（DB は開かない）
$B night-check --paste-config $CFG

# 1. 写し（HubSpot・Zoom を読むだけ。Python）
python3 -I lib/export_hs.py   $R/handoff/hubspot $R/state/hubspot $S_HS $UNTIL
python3 -I lib/export_zoom.py $R/handoff/zoom    $R/state/zoom    $S_ZM $UNTIL
#    録画・案内（lib/rl40/）は並行して走らせ、失敗しても数とシートは止めない（警告だけ）

# 2. 取り込み〜点検
$B run-daily --hubspot $R/handoff/hubspot --zoom $R/handoff/zoom --work-dir $R/work \
  --org-provisional --holidays $R/holidays.csv --stages $R/handoff/hubspot/hubspot_stages.csv

# 2b. 録画と取引の結び付け（警告だけ）
$B meetings-import --recordings $R/meetings/zoom_meetings --invitations $R/meetings/hubspot_invitations
$B link-recordings
$B export-links --month $MONTH --out-dir $R/links

# 2c. ユニット長の FB の記録（警告だけ。写しのシートの FB_記録 を読むので、試しの間は空になる）
python3 -I lib/feedback_sheet.py $CFG $R/feedback.csv
$B feedback-import --file $R/feedback.csv

# 3. 書き出し 6 種
$B export-summary     --month $MONTH --as-of $UNTIL --out-dir $R/export/summary
$B export-calls-check --month $MONTH --as-of $UNTIL --out-dir $R/export/calls_check
$B export-stale       --as-of $UNTIL --out-dir $R/export/stale
$B export-cs          --as-of $UNTIL --out-dir $R/export/cs
$B export-quality     --month $MONTH --as-of $UNTIL --out-dir $R/export/quality
$B export-pace        --month $MONTH --as-of $UNTIL --out-dir $R/export/pace

# 3b. 見張り（警告だけ。--run-status にはこの回の段の成否と前の回の結果を渡す）
$B export-watch --as-of $UNTIL --out-dir $R/export/watch --run-status $R/run_status.csv

# 4. 見せ分け
$B export-views --in-dir $R/export --as-of $UNTIL --out-dir $R/views

# 5. 貼る直前の確かめ → 貼る（ここまで全部通ったときだけ）
$B night-check --paste-config $CFG
python3 -I lib/paste_sheets.py $R/views $CFG
```

- `S_HS`・`S_ZM`（写しの始まり）は、台帳（`ops_handoff_imports`）の前回の `until` の前日から決める（`run.sh` と同じ。`sqlite3` で読む）。**最初の 1 回は、Mac の DB をディスクへ写してから始める**（台帳が空だと期間が決められない）。
- 二重に動かさない仕組み（`run.sh` の `.lock`）と、古い写しを消す段（`runs/` の 7 日・ログ 60 日）は、夜の機械の起動の仕組み（定時の実行）側で持つ。
- 定時の実行は、朝 7:00（設定）。

## 4. 貼る先の確かめ（`night-check`）

`night-check` は DB を開かない。環境変数 3 つと設定ファイルだけを見る。**出力にシートの ID は出さない**（枚数と理由だけ）。

| 止める条件 | 理由 |
|---|---|
| `RIKUROZI_OPS_SHEET_COPY` が無い・空白だけ | 試しの貼り先が無い |
| `RIKUROZI_OPS_SHEET_COPY` が `RIKUROZI_OPS_SHEET_REAL` と同じ ID を含む | 写しのつもりが本物 |
| `RIKUROZI_OPS_SHEET_REAL` が無い | 写しが本物でないことを確かめられない |
| `RIKUROZI_OPS_DB_PATH` が無い・相対パス | 既定の作業ディレクトリに DB ができてしまう |
| `RIKUROZI_OPS_DB_PATH` の親ディレクトリが無い | ディスクが載っていない（容器の中の消える領域に DB ができてしまう） |
| 設定ファイルが読めない・JSON でない・`sheets` が無い | 貼り先が分からない |
| 貼り先が 0 枚 | 貼る先が無い |
| 貼り先の ID が空 | ID が無いと `paste_sheets.py` が新しいシートを作る |
| 貼り先が本物のシート | 本物に貼ってしまう |
| 貼り先が写しのシートではない | 設定の間違い |

- 終了コード: 通れば 0、止める理由があれば 1、引数が違う・足りなければ 2。
- 通ったときの出力は `night-check ok db_path=absolute copy_ids=… real_ids=… targets=…` の 1 行。
- 止める理由は 1 行ずつ標準エラーへ出す（`night-check: …`）。設定ファイルの中身（ID・名前）はエラー文に出さない。
- 始める前と、貼る直前の **2 回**通す（設定ファイルは貼る直前に読み直す）。

## 5. 入れるときの手順・戻すとき

入れるとき:

1. マージ → この文書の見積もり（6 章）をオーナーに見せる。
2. 了承の後に、夜の機械（サービスとディスク）を作る。**この PR では作らない。**
3. 写しのシートを作り、`RIKUROZI_OPS_SHEET_COPY` と `RIKUROZI_OPS_SHEET_REAL` を入れる。Mac の DB をディスクへ写す。
4. 7 日間、Mac の結果と並べる（貼るのは写しだけ。本物に貼るのは Mac だけ）。件数の突き合わせは別の確認役が行う。
5. 切り替えの日に、Mac の自動実行を止め、夜の機械の貼り先を本物にする。

戻すとき: 逆（夜の機械の貼り先を写しに戻す → Mac の自動実行を戻す）。夜の機械の DB は消さずに残す（台帳が次の回の期間を決めるため）。

## 6. 費用の見積もり

### 6.1 料金表の値（2026-12-30 に Render の公開ページで見た値）

出典: <https://render.com/pricing>（Services & Workers・Cron Jobs・Workspace features）、<https://docs.render.com/disks>（2026-12-30 取得）

| もの | 料金表の値 |
|---|---|
| 永続ディスク | $0.25 / GB / 月 |
| バックグラウンドワーカー（1 CPU・2 GB RAM） | $25 / 月 |
| cron ジョブ（1 CPU・2 GB RAM） | $0.00058 / 分（秒単位の按分） |
| cron ジョブ（0.5 CPU・512 MB RAM） | $0.00016 / 分 |

- ディスクを付けられるのは web サービス・private サービス・バックグラウンドワーカーだけ。**cron ジョブにはディスクを付けられない**（Render のドキュメント「You can't add a disk to a cron job service」）。
- ディスクを足すと、そのサービスはゼロダウンタイムのデプロイができなくなる（Render のドキュメント）。
- ディスクの大きさはあとから増やせるが、**減らせない**（Render のドキュメント「You can increase your disk's size later, but you can't decrease it」）。大きく作りすぎると、使わない分も払い続ける。

### 6.2 測る値（未測定）

| 値 | 状態 | 測り方 |
|---|---|---|
| ディスクの大きさ | **未測定**。仕様の見込みは約 5GB | 切り替えの前に、Mac の DB と 1 日分の写しの大きさを測る（本物の DB はこの作業では開かない） |
| 1 回の実行時間 | **未測定** | 夜の機械で 1 回流し、`run.sh` と同じ `elapsed=` を記録する |

### 6.3 計算

- ディスク: 5GB × $0.25 = **約 $1.25 / 月**（5GB は仕様の見込み。実測で変わる）
- 機械（DB をディスクに置く場合）: バックグラウンドワーカー 1 CPU・2GB = **$25 / 月**（常時動くので、毎朝の 1 回以外も課金される）
- 合計の見込み: **約 $26.25 / 月**（ディスク 5GB・ワーカー 1 台。実行時間は含まない）
- 参考（ディスク無しで済む場合）: cron ジョブ 1 CPU・2GB なら 1 回 N 分 × $0.00058 × 30 日 = N × $0.0174 / 月。N が未測定なので金額も未確定。**ただし cron ジョブにはディスクを付けられない**ので、DB をディスクに置く今の形では使えない。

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
| 仮 | `night-check` は始める前と貼る直前の 2 回 | 貼る直前に設定を読み直す | 1 回だけ | 手順（3 章） |

## 9. 確かめていないこと

- 本物のデータで 1 回流し、Mac の同じ日の件数（R1〜R26）と全部合うか（**別の確認役がする**）
- 1 回の実行時間と、ディスクの大きさの実測（6.2）
- 夜の機械での gws の認証（期限の扱い・写しのシートへの権限）
- 写しの段の Python を環境変数で動かす形への直し（2.2）
- Render の既存のディスクとプラン（6.3）
- Render の側で定時の実行（7:00）を作る手順
