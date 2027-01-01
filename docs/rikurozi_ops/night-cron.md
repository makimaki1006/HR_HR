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
