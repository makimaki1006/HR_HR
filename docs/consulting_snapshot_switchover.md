# コンサルKPI の日ごとの台帳を HR_HR に切り替える手順

更新日: 2026-12-23

納品管理パイプラインの取引は、応募数・面接数・採用数などを 1 つの項目で持ち、更新のたびに上書きされる。
その日の値を残すため、非公開リポジトリの GitHub Actions (`consulting_snapshot_daily.yml` →
`scripts/consulting_snapshot/collect_snapshot.py`) が、毎日 22:00 に 台帳の Turso (Actions と同じ DB) の
`consulting_snapshot` 表へ差分を積んでいた。Actions の無料枠が尽きたため、同じ処理を HR_HR の中で動かす
(`src/consulting_snapshot/`)。**止まっていた日の値は後から取り直せない** (HubSpot 側が上書きされているため)。

鍵・ID の値はここに書かない。変数の一覧は [`env_variables_reference.md`](env_variables_reference.md) の
「コンサルKPI の日ごとの台帳」。

## 何をするか

- 毎日 22:00 (日本時間) に 1 回。再起動などで逃したら 23:50 まで取り戻す。日付をまたいだら取り戻さない
  (その日の日付の値にならないため。変わった値は次の日の行として入る)。
- 流す前に台帳の `_meta` (前回うまくいった時刻) を読み、その日の 21:00 より後に済んでいれば流さない
  (Actions が先に済ませた日は二重に流さない)。
- 1 回の中身は Python と同じ。
  - HubSpot から納品管理パイプラインの取引を全部読む (読み取りだけ。取った数が total と違えば止める)。
  - 稼働中 (書込可) の取引と、稼働中から外れた回の取引だけを対象にする。台帳が空なら全件 (基準点)。
  - 前回記録した行と全部の項目が同じなら書かない。空は空のまま (0 にしない)。
  - `INSERT OR REPLACE` で 200 行ずつ書き、書いた取引がその日の分に入っているかを数えて確かめ、`_meta` を更新する。
  - 記録する行が 20,000 行を超えたら、想定違いとして書かない。
- 失敗したら 15 分あけて、その日のうちに 3 回まで試す。
- Python と違う点:
  - 書いた行の確かめが合わなかったときは `_meta` を更新しない (止まりとして画面に出す)。Python は更新していた。
  - 失敗の知らせは Slack に送らず、コンサルKPI の画面 (新旧) の鮮度の帯に出す。最後に済んだのがその日の 21:00 より前のまま
    23:50 を過ぎると、帯を赤くして「応募・面接・採用の日ごとの記録が止まっています（最後に記録できたのは …）」と、
    前回の失敗の理由を出す。画面は台帳の `_meta` を 1 時間おきと、流す直前に読む。
- HubSpot は関所の背景の優先度 (画面の操作が先)。1 回で検索が 20 回ほど。単一インスタンス前提。

## 切り替え

1. この PR をマージし、デプロイが済んで `/health` が返ることを確かめる (この時点では何も動かない)。
2. Render の HR_HW に次を入れて再起動する。`CONSULTING_SNAPSHOT_MODE` はまだ入れない (数えるだけ)。
   - `CONSULTING_SNAPSHOT_ENABLED=1`
   - `TURSO_RECLOG_URL` / `TURSO_RECLOG_TOKEN` (Actions の Secret と同じ値)
3. その日の 22:00 以降にログの `consulting snapshot: 完了` (`written=false` と `rows`) か、Actions が済ませていれば
   `今日の分は済んでいます` が出ることを確かめる。`失敗` が出たら理由を見る。
4. 非公開リポジトリの `consulting_snapshot_daily.yml` を止める (Disable workflow)。
5. Render に `CONSULTING_SNAPSHOT_MODE=live` を足して再起動する。
6. 次の 22:00 以降に、ログの `consulting snapshot: 完了` が `written=true` になり、画面に止まりの知らせが出ていないことを確かめる。

Actions と HR_HR の両方が動いても、同じ日の行を同じ値で上書きするだけなので壊れない (後から流した方は、差分が無く 0 行になる)。

## 手で流す

```sh
cargo run --release --bin consulting_snapshot -- [--live] [--scope writable|all] [--date YYYY-MM-DD] [--dump 出力.json]
```

既定は書かない。`--dump` は記録するはずだった行を JSON に出す (実データが入るので、リポジトリの外に置く)。
`--date` で日付を変えても、値は HubSpot の今の値になる (過去の日の値は取れない)。

## 戻す

1. Render の `CONSULTING_SNAPSHOT_MODE` を外す (数えるだけに戻る) か、`CONSULTING_SNAPSHOT_ENABLED` を外して再起動する。
2. 非公開リポジトリの `consulting_snapshot_daily.yml` を Enable workflow に戻す。表の形は同じなので、そのまま続く。
