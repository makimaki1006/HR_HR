# 営業KPI の日次同期を HR_HR に切り替える手順

更新日: 2026-12-23

営業KPI の画面が読む `KPI営業_*` のシートは、これまで非公開リポジトリの GitHub Actions
(`sales_kpi_daily.yml` → `scripts/sales_kpi/sync_daily.py`) が作っていた。Actions の無料枠が尽き、
2026-12-23 07:21 から止まっている。同じ表を HR_HR の中で作る (`src/sales_kpi_sync/`)。

鍵・ID の値はここに書かない。変数の一覧は [`env_variables_reference.md`](env_variables_reference.md) の
「営業KPI のシートの日次同期」。

## 何をするか

| 枠 (日本時間) | 中身 | Actions のときの所要 |
|---|---|---|
| 月〜土 6:30 | 商談・アポ・Cヨミ・決定者・メンバー・架電リスト (全社・担当別)・リスト在庫・架電日次 (前日と当日)・週次・取得条件 | 約 6 分 |
| 月〜金 18:00 | 架電日次 (当日)・週次・取得条件 | 約 1 分 |

- 全部を数え終えてから書く。途中で失敗したら何も書かず、前回の表が残る。取得条件は最後に書く。
- 書くのは `KPI営業_` で始まるシートだけ。ほかのシート (`_consulting_nightly_lock` など) は読まない・確かめない。
- 枠を再起動・デプロイで逃したら、起動後に取り戻す。済んだかは `KPI営業_取得条件` の「取得時刻」「架電の取得時刻」で見る。
  朝が済まないまま 18:00 を過ぎたら朝の分 (全部) を流す。
- 止まっていた日の架電は自動で埋める。架電を取る最初の日を、取得条件の「架電の最終日」まで下げる (最大 14 日前)。
- 失敗したら 15 分あけて 3 回まで試す。ログは `sales kpi sync: 失敗`、取得条件の「同期の失敗」に時刻と種類を残す。成功すると空に戻る。
- HubSpot は関所の背景の優先度で 1 本ずつ (画面の操作が先)。単一インスタンス前提。

## 切り替え

1. この PR をマージし、デプロイが済んで `/health` が返ることを確かめる (この時点では何も動かない)。
2. Render の HR_HW に次を入れて再起動する。`SALES_KPI_SYNC_MODE` はまだ入れない (数えるだけ)。
   - `SALES_KPI_SYNC_ENABLED=1`
   - `SALES_KPI_ROSTER_SPREADSHEET_ID` / `SALES_KPI_ROSTER_SHEET` (Python の `ROSTER_SPREADSHEET_ID` / `ROSTER_SHEET` と同じ値)
   - 共通の `GOOGLE_SA_KEY_B64` が書き先の編集者・名簿の閲覧者でなければ、Actions と同じ鍵を `SALES_KPI_SYNC_SA_KEY_B64` に
3. 起動の 2 分後以降、次の枠の時刻 (または取り戻し) でログに `sales kpi sync: 完了` と `planned_rows` が出ることを確かめる。
   `設定が足りないため起動しません` や `失敗` が出たら、その種類 (`kind`) を見て直す。
4. 非公開リポジトリの `sales_kpi_daily.yml` を止める (Actions の画面の Disable workflow、または
   `gh workflow disable sales_kpi_daily.yml`)。走っている実行が無いことを確かめる。
5. Render に `SALES_KPI_SYNC_MODE=live` を足して再起動する。起動の 2 分後に、逃した枠があれば取り戻す。
6. 取得条件の「取得元」が `HR_HR sales_kpi_sync`、「取得時刻」「架電の取得時刻」が今日になったこと、
   画面の営業KPI に今日の時刻が出ることを確かめる。

## 止まっていた日

- 架電日次: 上の自動の取り戻しで、「架電の最終日」から今日までを取り直す (12-23 07:21 から止まっているので、最初の朝の実行で 12-23 以降が入る)。
- 週次: 先週の行は毎回入れ直すので、最初の実行で先週の架電と「週_」の列が埋まる。
- 決定者 (`KPI営業_決定者`): その日の時点の状態を記録する表なので、止まっていた日の行は作れない (欠けたままになる)。
- それ以外の表 (商談・アポ・Cヨミ・メンバー・架電リスト・リスト在庫) は毎回全部を作り直すので、取り戻しは要らない。

手で 1 回流すときは CLI を使う (書くのは `--live` のときだけ。鍵は上と同じ環境変数):

```sh
cargo run --release --bin sales_kpi_sync -- --skip-shodan --skip-weekly --kaden-from 2026-12-23 --kaden-to 2026-12-24 --live
```

## 戻す

1. Render の `SALES_KPI_SYNC_MODE` を外す (数えるだけに戻る) か、`SALES_KPI_SYNC_ENABLED` を外して再起動する。
2. 非公開リポジトリの `sales_kpi_daily.yml` を Enable workflow に戻す (Actions の枠が残っていれば次の定時から動く)。
3. 表の形は同じなので、どちらが書いた表も画面はそのまま読める。

## コンサルKPI の夜の更新 (この PR では移さない)

`consulting_nightly.yml` (`scripts/consulting_dashboard/nightly.py`) は今回は移さない。
手元で書き込みなしで流すと、子プロセスを含めて約 4.6GB のメモリを使った (Render の HR_HW は 2GB)。
同じコンテナで Python をそのまま回すと画面ごと落ちる。Python は約 2.8 万行あり、この PR で Rust に移す量を超える。
`freshness_watchdog` (古ければ Actions を起こす) もそのまま残す。
