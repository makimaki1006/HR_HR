# 毎朝の数を Render の cron で動かす

- 作成: 2027-01-01
- 決まったこと (オーナー、D288): Render の cron と Cloudflare R2 に移す。まず 1 回だけ試し、置き場が足りなければ止めて知らせる。Mac の方は、7 日続けて数が合うまで止めない
- 前の設計 (ワーカー + ディスク) は [`night-machine.md`](night-machine.md)。貼り先の確かめ (`night-check`) はこちらでもそのまま使う

## 1. 1 回だけの試し

`Dockerfile.rikurozi-night` と `scripts/rikurozi_night/probe.py`。cron の機械 (1 CPU・2GB) で動かし、次を測ってログに出す。

| 測るもの | やり方 | 足りると見なす値 |
|---|---|---|
| メモリ | 128MiB ずつ本当に使って 1,536MiB まで | 1,280MiB |
| DB の作成・圧縮・暗号化・戻し | 作り物の DB 3GiB を SQLite で作り、`zstd` と `age` を通して戻し、同じかを比べる | 同じに戻る |
| 置き場 | メモリを 1,280MiB 持ったまま 12GiB まで書く。10GiB と 12GiB で 150 秒ずつ書いたまま待つ | 10GiB |

- 中身は作り物だけ。鍵・環境変数・ネットワークは使わない。HubSpot・シート・R2 には触らない。
- 書くのは `/work` の下に自分で作った一時フォルダだけで、終わり方によらず消す。
- 6〜8 分で終わる見込み。中で 25 分、外から 30 分で必ず止まる。
- 書いたまま待つのは、置き場の上限を超えた機械が、書いた瞬間でなく、1〜2 分おきの見回りで止められることがあるため。
- `/tmp` は使わない。Render の利用者の掲示板に「`/tmp` が 2GB を超えると止められる」という報告がある (公式の文書には無い)。本体でも、大きいファイルと SQLite の作業ファイルは `/work` に置く。

### ログの読み方

最後の 1 行:

```text
RESULT enough=yes disk_gib=12.00 memory_mib=1536 db_round_trip=ok memory_peak=… problem=none cleaned=yes
```

- `enough=yes`: 足りる。本体に進む。
- `enough=no`: 足りない、または測りきれていない (`problem` が `none` でないとき)。本体に進まない。
- **`RESULT` の行が無い**: 機械ごと止められた。その前の最後の `disk held` か `memory held_mib` の行までは使えた、と読む。Render の Runs に止まった理由が出る。

### 手元で確かめる

```sh
docker build -f Dockerfile.rikurozi-night -t hrhr-night-probe .
docker run --rm --memory 2g --memory-swap 2g --cpus 1 hrhr-night-probe \
  python3 -I scripts/rikurozi_night/probe.py --db-gib 0.5 --need-disk-gib 0.5 --disk-gib 1 --settle 2
```

### Render での作り方

`docs/consulting_nightly_in_app.md` §12 の cron job と同じ形で、違うのは次の所だけ。

- `dockerfilePath`: `./Dockerfile.rikurozi-night`、`dockerCommand`: 入れない (イメージの `CMD` を使う)
- `plan`: `1c-2g`、`autoDeployTrigger`: `off`、環境変数: 無し
- `schedule`: `0 20 1 12 *` (年に 1 回。試しは「Trigger Run」で動かし、ひとりでには動かない)

## 2. 毎朝の 1 回 (`scripts/rikurozi_night/night.py`)

| 順 | すること | 落ちたとき |
|---|---|---|
| 1 | R2 の `current.json` を読む。作る日 (昨日) がもう済んでいれば終わる | 前の版のまま |
| 2 | 前の版の DB を下ろし、ほどいて、SHA-256 が合うかを見る。合わなければ 1 つ前の版を使う | 前の版のまま |
| 3 | 使わない控えの表 `ops_raw_links` を空にする。空きが大きければ詰め直す | 同上 |
| 4 | HubSpot・Zoom を読む (`export/`。Mac と同じ読み方)。録画・案内は、失敗しても数を続ける | 同上 |
| 5 | `run-daily` → 録画の結び付け → 書き出し 6 種 → 見張り → 見せ分け (Mac の `run.sh` と同じ順) | 同上 |
| 6 | 作った数 (書き出し) を暗号化して置く | 同上 |
| 7 | DB を圧縮・暗号化し、**別の名前で**置く。下ろし直してほどき、元と同じかを見る | 同上 |
| 8 | `current.json` を書き換えて切り替える。3 日分より古い DB と、14 回分より古い数を消す | 切り替わった後に落ちても、次の回で片付く |

- 途中で落ちた日は、次の回が抜けた日も合わせて読む (読み始めは、DB の台帳の最後の日の前日)。**毎朝 1 回だけ試し、その日のうちに自動ではやり直さない。** 急ぐときは「Trigger Run」を押す。
- HubSpot を読まない時間帯 (毎日 0:10〜1:30、平日 7:00〜9:30) の 40 分前から中にかけては始めない。読んでいる途中で入ったら止める。
- シートは読まない・書かない。ユニット長の FB の記録は、種にした DB の中身のまま。`RIKUROZI_NIGHT_PASTE` は書く側のスイッチの名前で、**書く所がまだ入っていないので、入れると止まる**。
- 録画・案内の読み取りが終わってから取り込みを始める (Mac は並べて動かす)。2GB の機械で、メモリが重ならないようにするため。
- `size …` の行に、使った置き場と、一番メモリを使った段の最大が出る。
- ログに出すのは件数・時間・段の名前だけ。最後の行は `RESULT ok …` か `RESULT failed step=<段> …`。
- 大きいファイルと SQLite の作業ファイルは `/work` に置き、終わり方によらず消す。

`ops_raw_links` は取り込みが書くだけで、アプリ・道具・毎朝の処理のどこからも読んでいない (2027-01-01 にコードを探して確かめた。読むのは試験 `tests_rl03.rs` だけ)。生の記録から元の行をたどって調べたいときは、Mac の DB を使う。

### 暗号化

DB と数は、送る前に `age` で暗号化する。R2 に置かれるのは開けない物だけで、`current.json` には日付・大きさ・SHA-256 だけを入れる。開ける鍵は `RIKUROZI_NIGHT_AGE_KEY` の 1 つ。**なくすと R2 の中身は誰にも開けない**ので、鍵は 2 か所に控える。

### 環境変数 (cron に入れる。値はここに書かない)

| 変数 | 中身 |
|---|---|
| `RIKUROZI_NIGHT_R2_ENDPOINT`・`_BUCKET`・`_ACCESS_KEY_ID`・`_SECRET_ACCESS_KEY` | R2 の接続先・置き場・鍵 (この置き場だけを読み書きできる鍵) |
| `RIKUROZI_NIGHT_AGE_KEY` | 暗号化の鍵 (`AGE-SECRET-KEY-` で始まる 1 行) |
| `RIKUROZI_NIGHT_ZOOM_DEPTS` | 架電を読む Zoom の部署の名前 (カンマ区切り。Mac と同じ 4 つ) |
| `RIKUROZI_NIGHT_INTERNAL_DOMAINS` | 社内のメールのドメイン (カンマ区切り。`CONSULTING_INTERNAL_DOMAINS` と同じ値) |
| `RIKUROZI_NIGHT_COMPANY_HOLIDAYS` | 会社の休み (`MM-DD` のカンマ区切り。Mac の `config.json` と同じ) |
| `HUBSPOT_ACCESS_TOKEN`・`ZOOM_ACCOUNT_ID`・`ZOOM_CLIENT_ID`・`ZOOM_CLIENT_SECRET` | アプリと同じ値 |
| `RIKUROZI_NIGHT_HEARTBEAT_URL`・`RIKUROZI_NIGHT_HEARTBEAT_TOKEN` | アプリの `/api/flow/heartbeat` の URL と、アプリの `FLOW_HEARTBEAT_TOKEN` と同じ値。無くても動くが、止まっても知らせが出ない |

### 止まった・遅れた・数が合わないときの知らせ

新しい送り先は作らず、HR_HR の「土台の止まりの見張り」(心拍) を使う。できた回・合った回だけが心拍を送り、**届かなくなると、朝の知らせでオーナーだけに「止まっている」と出る**。

アプリの `FLOW_WATCH_HEARTBEAT_NAMES` に足す:

```text
毎朝の数（Render）:26,毎朝の数が Mac と合った:24
```

- 1 つ目は Render の回、2 つ目は Mac との比べ。7 日の比べが終わって Mac を止めたら、2 つ目は外す。
- 心拍の口と朝の知らせ (`FLOW_HEARTBEAT_TOKEN`・`NOTICE_DM_ENABLED`) が本番で動いていることが前提。朝の知らせは営業日だけなので、土日・祝日に止まったことは次の営業日に出る。
- 理由は知らせには出ない。Render の Runs のログの最後の `RESULT` の行と、比べた結果の `history.csv` を見る。

### Render の設定

1 章の cron をそのまま使い、次を変える。

- `schedule`: `0 20 * * *` (毎日、日本時間 5:00)
- 命令: 入れない (イメージの `CMD`。中で 2 時間で止まる)。1 章の試しをもう一度するときだけ、命令に `python3 -I scripts/rikurozi_night/probe.py` を入れる
- 実行ファイルは `Release binary` が作った物を取る。残るのは新しいほうから 10 コミット分なので、出し直すときは新しいコミットを選ぶ

## 3. 最初の DB を置く (1 回だけ。Mac)

```sh
python3 -I scripts/rikurozi_night/seed.py --db <Mac の ops.db>
```

- Mac の DB は読むだけ。7:00〜8:30 と、毎朝の処理が動いている間は始めない。
- 要る物: `age` と `zstd`、R2 の書ける鍵と `RIKUROZI_NIGHT_AGE_KEY` (環境変数)。
- 置いた日の次の回から、Render の DB は Mac と別に育つ。

## 4. Mac の数と比べる (毎朝。Mac)

```sh
python3 -I scripts/rikurozi_night/compare.py --mac <毎朝の処理の場所> --out <結果を残す場所> --env-file <鍵のファイル>
```

- Mac の毎朝の処理が終わったあと、8:45 の朝の知らせの前に動かす。Mac の中身と R2 は読むだけ (R2 は読むだけの鍵でよい)。
- 残すのは件数と合計だけ: `<日>.json` と、1 日 1 行の `history.csv`。画面には続けて合った日数が出る。
- 終わりの番号: 0 = 合った、1 = 合わない、2 = 比べられない。

合ったとみなす線 (**仮**。`compare.py` の先頭の値):

| 見るもの | 線 |
|---|---|
| 進み具合のユニット・部門の合計 (架電・接触・アポなど) | 差が 2 以内か、0.5% 以内 |
| 書き出しのファイルごとの行 | 98% 以上がまったく同じか、違う行が 2 行以内 |

- まったく同じを求めないのは、Render は 5:00、Mac は 7:30 に読むため (その間に HubSpot で変わった分だけ違う)。
- 比べない物: FB の記録、毎回の動き方そのものを見る見張り (R5)、FB の見張り (R18)。

## 5. 費用の見方

毎回のログの `cost … month_usd_max=` が、その回の長さと送った量が 30 日続いたときの上の見込み (Render の込みの送信量を全部使い切っているとして計算)。DB が増えると送る量も増えるので、3.4 に近づいたら見直す。

## 6. 戻し方

cron を止める (Render の画面の「Suspend」)。Mac の毎朝の処理は変えていないので、そのまま続く。R2 の置き場を消せば、置いた物も消える。

## 7. シートに書く側に切り替える前に要ること

- 貼る所 (Mac の `paste_sheets.py` にあたる物) と、FB の記録を読む所。`night-check` と、貼る直前にシートの名前を見る確かめ (`night-machine.md` 9.1) も一緒に入れる。
- Google の認証。Mac は人がログインしたもので動いている。サービスアカウントにすると、月の初めにシートを複製する所が、自分の容量を持たないため失敗するおそれがある (未確認)。
- 7 日続けて合うことと、オーナーの了承。
