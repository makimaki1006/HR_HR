# RL41: CS の応募〜採用の数を取引の項目から取り込み、定期 MTG を定期1〜11 まとめて数える

- ブランチ: `makimaki1006/rl41-cs-oubo-teiki`（ワークスペースのブランチ）
- 前提: RL05・RL06・RL11・RL33・RL38（マージ済み）
- 決定:
  - 2026-12-21 オーナー: 応募の数と定期3〜11 の取り込みを進める。定期は 11 まで分けなくてよい（定期1〜11 を 1 つの「定期 MTG」として数える）。
  - 2026-12-21 オーナー: CS の MTG は「初回MTG」「定期MTG」「継続MTG」の 3 つに分けて数える（下の「定期 MTG のまとめ方」）。
  - 2026-12-21 オーナー: 足すのは応募・面接・内定・採用の 4 つの数だけ。契約満了日・CS アクション・NPS・継続意向は今回は足さない。
- 外部サービス: **リポジトリのコードは触らない**（受け渡しのファイルを読むだけ）。受け渡しを作るのはリポジトリの外のスクリプト（HubSpot を読むだけ）。
- マイグレーション番号: `0031`（`0030` は RL40）
- 決まり: [`README.md`](README.md)。受け渡しの形: [`data-request.md`](../data-request.md) 3 章

## 目的

2026-12-21 の調べで、次の 2 つが分かった。

1. 応募・面接・内定・採用の数の元は HubSpot の取引の項目（`oubo`・`mensetu`・`naite`・`syoudaku`）。現場が定期 MTG のステージなどで入れ、上書きする。別の Turso（`reclog-analytics` の `consulting_snapshot`）はその **日々の控え** で、元ではない。設計（§6.0）と README の「別の Turso にあるので持たない」は誤りだった。
2. `ops_cs_meeting_stage_map`（`0006`）は 運用MTG実施済・定期1・定期2・継続MTG の 4 つだけで、定期3〜定期11 が入っていない。定期3 以降に進んだ案件の MTG を数えていなかった。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/hubspot_export.rs` | 取引の読む項目・履歴を読む項目に 4 つを足す（定数だけ） |
| `src/rikurozi_ops/ingest.rs` | 取り込みの許可リスト（`DEAL_PROPERTIES`・`HISTORY_PROPERTIES`）に 4 つを足す |
| `src/rikurozi_ops/migrations/0031_cs_regular_meetings.sql` | 新規。定期3〜定期11 を足し、定期 MTG の回の番号を外す |
| `src/rikurozi_ops/db.rs` | `MIGRATIONS` に 1 行 |
| `src/rikurozi_ops/cs_meetings.rs` | 予定・人の実施の印との突き合わせで、定期 MTG は回の番号を見ない（SQL 2 か所） |
| `src/rikurozi_ops/cs_export.rs` | `cs_engagements.csv` の末尾に 4 列 |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl41;` |
| `src/rikurozi_ops/tests_rl41.rs` | 新規 |
| `src/rikurozi_ops/tests_rl06.rs`・`tests_rl09.rs`・`tests_rl33.rs`・`tests_rl38.rs` | 期待値の直し（定期 MTG の回の番号が空になる・一覧の列が 4 つ増える） |
| `docs/rikurozi_ops/data-request.md` | 3.1 の読む項目・履歴を読む項目 |
| `docs/rikurozi_ops/tasks/README.md` | 一覧の 1 行・「持たない」の文・マイグレーションの番号 |
| `docs/architecture/rikurozi-ops-data-foundation.md` | §6.0 の表の行・§6.10 の「持たない」の文 |

## やること

### 1. 受け渡しの列（data-request.md 3.1）

- 取引で読む項目（`properties`）に `oubo`（応募数）・`mensetu`（面接数）・`naite`（内定数）・`syoudaku`（採用数）を足す。HubSpot の型はどれも number（値は文字列で返る）。
- 取引で履歴を読む項目（`propertiesWithHistory`）にも同じ 4 つを足す。HubSpot は 1 項目あたり新しい順に **20 件まで** しか返さない。それより前の変更は受け渡しに出ない。受け渡しを続けて出せば、取り込みの側（`ops_deal_property_history`）で積み上がる（主キーは取引・項目・時刻なので、重なった分は増えない）。日々の控えの代わりにはならない（20 件より前・受け渡しを始める前の値は戻らない）。
- 変換（`hubspot-export`）は 4 つを `deal.data.properties` と `deal_history.data.properties` にそのまま出す（空の値は null）。

### 2. 取り込み

- `ingest` は 4 つを `ops_deal_properties`（今の値）と `ops_deal_property_history`（変更履歴）に入れる。値は文字列のまま持つ。
- 数として読めるかは取り込みでは確かめない（形の違う値で取引ごと受け付けなくしない）。読む側（下の 4.）が確かめる。

### 3. 定期 MTG のまとめ方

CS の MTG は次の 3 つに分けて数える（2026-12-21 オーナー決定）。`ops_cs_meetings.kind` の値と、ステージの対応（`ops_cs_meeting_stage_map`）は次のとおり。

| MTG | `kind` | ステージ（リクロジ_納品管理 `21596025`） | 回の番号（`seq`） |
|---|---|---|---|
| 初回MTG（運用MTG） | `kickoff` | 運用MTG実施済 `52016154`（運用MTG実施前 `52016153` から移ったとき） | なし |
| 定期MTG | `regular` | 定期1 `52016156`・定期2 `121846961`・定期3 `164378752`・定期4 `164378755`・定期5 `164378758`・定期6〜定期11 `1177549843`〜`1177549848` | **なし**（回で分けない） |
| 継続MTG | `renewal` | 継続MTG `52016157` | なし |

- 求人出稿完了 `52016155`・継続MTG前_壁打ち済 `164378760`・ヨミ 4 段（`1216616080`〜`1216616083`）は MTG として数えない（対応表に入れない。今までどおり）。継続_定期実施前（早巻き）`1281184160` も入れない（今回の決定の外。入れるかは未決）。
- 今の作り（`0006`）は、初回・定期・継続の 3 つの `kind` をすでに持っていた（`other` は使っていない）。変えたのは定期の中身だけ。
- 一番小さい直し:
  - `0031` で、対応表の定期1・定期2 の `seq` を NULL にし、定期3〜定期11 を `regular`・`seq` NULL で足す。
  - ステージの記録から作った既存の定期 MTG（`source = 'hubspot'`）の `seq` も NULL にする（前の DB を流し直さなくても、回で分かれた行が残らない）。人が入れた予定（`source = 'manual'`）の `seq` はそのまま残す（人が入れた値を消さない）。
  - `cs_meetings::sync_meetings` の突き合わせ（人が付けた実施の印・人の予定）は、定期 MTG なら回の番号を見ない（同じ案件の、いちばん早い定期 MTG の予定・印につなぐ）。初回・継続は今までどおり。
  - `cs-meeting-add --seq` はそのまま受け付ける（回を書いた予定も、定期 MTG として数える）。
- MTG の 1 件は、今までどおり「対応表にあるステージに入った記録 1 件」。定期1 → 定期2 → 定期3 と進めば 3 件。同じ取引が同じステージに 2 回入れば 2 件。
- 数え方・書き出しで定期 MTG を回ごとに分けている所は無かった（`cs_export` の `meetings_held` は種類を問わず数える。`cs_steps` は MTG ごとの段で `seq` を見ない）。

### 4. CS の書き出し（設計役の案、オーナー未合意）

- `cs_engagements.csv`（RL33・RL38 のどちらの見出しでも）の末尾に `applications`・`interviews`・`offers`・`hires` の 4 列を足す。値は取引の項目 `oubo`・`mensetu`・`naite`・`syoudaku` の **今の値**（見る日では絞らない。履歴から見る日の時点の値を出すのは後）。
- 書き出す文字: 前後の空白を除き、0 以上の整数として読めればその整数（`3.0` は `3`）、整数でない 0 以上の数はそのまま、それ以外（空・数でない・負・無限）と項目の無い取引は空（0 と見せない）。
- `export-views` は列の名前で分けるので、列が増えても見せ分けは変わらない。`overview.csv` の CS の節は 4 列を読まない（まとめに足すかは後）。
- 4 列で出すのは今の値だけ。月ごとの増え方（履歴の差）・採用目標数 `saiyomokuhyou` との比・定期 MTG ごとの数は出さない（後）。

## テスト（`tests_rl41.rs`、架空の値だけ）

1. 対応表が 初回 1・定期 11・継続 1 の 13 行で、定期はすべて `seq` NULL。MTG として数えないステージは入っていない。
2. 定期3・定期6・定期11 に入った記録から定期 MTG ができ、回の番号は付かない。求人出稿完了・壁打ち済・ヨミからはできない。2 度流しても増えない。
3. 回の番号 5 で入れた定期の予定が、定期1 のステージの記録で実施になる（新しい行を作らない）。
4. `0031` より前の形で作った定期 MTG に `0031` を当てると、ステージの記録から作った行の `seq` が消え、人の予定の `seq` は残る。
5. 受け渡しの取引に 4 項目と変更履歴があれば、`hubspot-export` → `ingest` で `ops_deal_properties` と `ops_deal_property_history` に入る（空は null）。
6. 書き出す文字（整数・`3.0`・小数・負・数でない・空・NaN・inf）。
7. `cs_engagements.csv` の末尾 4 列に今の値が出て、項目の無い取引は空。

## 受け入れ条件

- `cargo test --lib rikurozi_ops` が通る（既存のテストは上の期待値の直しだけ）。
- 本物のデータ（手元。件数は PR に書かない）で、`init-db`（`0031` が当たる）→ 4 項目を足した受け渡しの `hubspot-export` → `ingest` → `cs-meetings-sync` が通り、応募の数が入った取引があること、定期 MTG の数が定期3〜11 の分だけ増えることを確かめる。

## やらないこと

- 契約満了日・CS アクション・NPS・継続意向・採用目標数・掲載求人数の取り込み（オーナーが選んだのは 4 つの数だけ）。
- 別の Turso（`consulting_snapshot`）を読む口。
- 求人票 0-420・応募 0-421 の取り込み（§6.10 の「後」のまま）。
- マージ済みのマイグレーション（`0006`）の書き換え。`ops_cs_meetings.seq` の列は消さない（初回・継続・人の予定で使える）。
- 継続_定期実施前（早巻き）を MTG に入れるかの判断。
