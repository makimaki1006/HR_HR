# リクロジ FS・CS データ基盤: 実装タスクの決まり

実装エージェント（MiniMax M4 ほか）に渡すタスク仕様書の置き場所と、実装の決まり。
1 本 ＝ 1 ワークスペース ＝ 1 PR。設計の正は [`docs/architecture/rikurozi-ops-data-foundation.md`](../../architecture/rikurozi-ops-data-foundation.md)、技術の決まりは ADR-041（[`architecture-decisions.md`](../../architecture/architecture-decisions.md)）。

## タスクの一覧

| ID | タイトル | 前提 | 外部サービス | マイグレーション |
|---|---|---|---|---|
| [RL01](RL01-db-skeleton.md) | DB の骨組み（スキーマ・マイグレーション・CLI・読み取り専用の query・サンプル） | なし | 触らない | `0001` |
| [RL02](RL02-fs-progress-and-list-consumption.md) | FS の予実・営業日進捗・リストの消化・report | RL01 | 触らない | `0002` |
| [RL03](RL03-file-ingest.md) | ファイルからの取り込み（raw → core、異常・再送の扱い） | RL01 | 触らない | `0003` |
| [RL04](RL04-funnel-derivation-and-call-matching.md) | ステージの記録から出来事を作る・通話の照合 | RL03 | 触らない | `0004` |
| [RL05](RL05-cs-engagement-classification-assignment.md) | CS の案件・案件分類・割り振り | RL04（成約の出来事を使う） | 触らない | `0005` |
| [RL06](RL06-cs-meeting-minutes-followups.md) | CS の MTG・準備・議事データ・宿題タスク | RL05 | 触らない | `0006` |
| [RL07](RL07-recording-deal-linking.md) | 録画と取引の結び付け | RL06、HR_HR PR #577 のマージ | 触らない | `0007` |
| [RL08](RL08-list-batches-from-owner-history.md) | 配布の回を取引担当の付け替えの履歴から作る | RL03 | 触らない | `0008` |
| [RL09](RL09-cs-workflow-steps.md) | CS の業務の段階（チェック表と期限） | RL06 | 触らない | `0009` |

- RL02 と RL03 は RL01 のマージ後に並べて進められる。RL04 からは RL04 → RL05 → RL06 → RL07 の順（前のタスクのサンプルと出来事を使う）。RL07 は HR_HR PR #577 のマージも待つ。RL08 は RL03 のあと、RL04〜RL07 と並べて進められる。RL09 は RL06 のあと、RL07 と並べて進められる。
- [仮] と書いた値（進め方の型・割り振りの重み・配布の件数・回の結果を見る日数など）は、`ops_settings` などの表の行で持ち、コードに書かない。オーナーの業務に合わせて後で行を変えて直す前提。

### モック版の完了条件（PR #602 レビュー 直-1）

RL01〜RL09 がすべてマージされたら、**1 つの DB で** 次を通して流し、各段の出力が各仕様書の受け入れ条件と同じになることを確かめる（設計役が流し、結果を設計 §10 に書く）:
`load-sample` → `ingest`（RL03 の batch1〜3、RL04〜RL06・RL08 の jsonl）→ `derive-events` → `match-calls` → `detect-batches` → `report`（RL02）→ `cs-sync` → `cs-classify` → `cs-status` → `cs-suggest` → `cs-meetings-sync` → `cs-meeting-add`〜`cs-followup-set` → `cs-steps` → `load-sample-rl07` → `link-recordings`。
これはモック版（架空のデータ）の完了条件。本番のデータでの照合（既存の画面の数字と合うか。設計 §1.1）は、§9 の承認のあとの別のタスク。
- HubSpot・Zoom から実際に読むタスクは、オーナーが読む範囲と個人情報の範囲を承認してから作る（設計 §9）。そのタスクでも、Zoom・HubSpot を新しく呼ぶ所は作らず、HR_HR の中の共有の読み口から書き出す（設計 §6.9。Zoom Phone の通話ログはすでに複数の所が別々に読んでいる）。
- どのデータを入れるか・後にするか・持たないかは設計 §6.0・§6.10。応募・面接・採用の数は別の Turso にあるので、この基盤には持たない。

---

## 実装エージェントの決まり

返答・コミットメッセージ・PR・コードのコメントは日本語（識別子・コマンドは英語のまま）。

### 最初に読むもの（この順）

1. 渡されたタスク仕様書 `docs/rikurozi_ops/tasks/RLxx-*.md`
2. 設計 `docs/architecture/rikurozi-ops-data-foundation.md`（スキーマの正）
3. ADR-041（`docs/architecture/architecture-decisions.md` の末尾）
4. リポジトリ直下の `AGENTS.md`（HR_HR 全体の決まり）

HR_HR は大きい。**タスクの「触るファイル」以外は読まなくてよい**（仕様書が名指しした既存のファイルは読むだけ読む）。

### 絶対にしないこと

1. **外部サービスに書き込まない・読まない**: HubSpot・Zoom・Google Workspace・Slack・MiniMax・Gemini など。ネットワークに出るコードを書かない（仕様書に書かれていれば別）。
2. **秘密情報をコミットしない**: API キー・トークン・パスワード・`.env`。
3. **実在のデータを書かない**: HR_HR は GitHub で **公開** されている。サンプル・テストは架空の値だけ（社名は `株式会社サンプル物流`、人名は `サンプルA` のように）。実在の人名・社名・電話番号・メールアドレス・社内の数字を書かない。
4. **仕様にないことを決めない**: 仕様書・設計に無いこと、食い違うことに当たったら、もっともらしい答えで埋めずに質問として残す（下の「分からないとき」）。
5. **「触るファイル」以外を変えない**。直した方がよい所を見つけたら PR の「気づいたこと」に書くだけにする。既存の HR_HR のコード（`src/crm`、`src/handlers` など）は変えない。
6. **アプリにつながない**: `src/main.rs`・`build_app`・ルーター・起動処理・`Dockerfile`・CI のワークフローを変えない。
7. **自分でマージしない**。`main` に直接 push しない。force push しない。
8. **依存（crate）を足さない**。使ってよいのは `Cargo.toml` に既にあるもの（`rusqlite`・`serde`・`serde_json`・`chrono`・`anyhow`・`tempfile`・`unicode-normalization` など）。足したいときは PR で理由を書いて質問する。

### 道具とコマンド

- 書式: `cargo fmt -- --check`（CI と同じ。通ること）
- テスト: `cargo test --lib rikurozi_ops`（自分のタスクの分）、最後に `cargo test --lib` を 1 回（全体）
  - 既存の main に、日付によって落ちるテストが 2 本ある（このタスクと無関係。落ちたテストの名前を PR に書く）。それ以外が落ちたら直す。
- Clippy: `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない
- CLI: `cargo run --bin rikurozi_ops -- <サブコマンド> ...`
- DB は `rusqlite`（同期）。ORM は使わない。

### 置き場所

| もの | 場所 |
|---|---|
| ライブラリ | `src/rikurozi_ops/`（`mod.rs` に `pub mod xxx;` を足す） |
| マイグレーション | `src/rikurozi_ops/migrations/NNNN_名前.sql`（番号は仕様書が決める）。`src/rikurozi_ops/db.rs` の `MIGRATIONS` に 1 行足して `include_str!` で埋め込む |
| サンプル | `src/rikurozi_ops/fixtures/`（架空の値だけ。追跡する） |
| テスト | 各ファイルの `#[cfg(test)] mod tests`、またはタスクごとの `src/rikurozi_ops/tests_rlxx.rs`（仕様書が決める） |
| CLI | 中身は `src/rikurozi_ops/cli.rs`（`cli::run`。サブコマンドを 1 つずつ足す。既存のサブコマンドは変えない）。`src/bin/rikurozi_ops.rs` は `--now` を決めて `cli::run` を呼ぶだけで、変えない |
| 手元の DB・取り込みのファイル | `data/rikurozi_ops/`（コミットしない。`.gitignore` 済み）。本物のデータから作った JSONL・DB はここ以外に置かない |

### コードの決まり

- 時刻 `*_at` は UTC の `YYYY-MM-DDTHH:MM:SSZ`、業務日 `*_date` は日本時間の `YYYY-MM-DD`。
- **現在時刻をライブラリで取らない**。`chrono::Utc::now()` を呼んでよいのは `src/bin/rikurozi_ops.rs` の入口だけ（`--now` が渡されなかったとき）。ライブラリの関数は時刻を `&str` で受け取り、`time::parse_utc` で形を検査する（形が違えばエラー）。
- 接続したら必ず `PRAGMA foreign_keys = ON`。
- 外に出る処理（DB への読み書き）と、純粋な計算（判定・変換）は分ける。純粋な計算は DB を使わない単体テストで確かめる。
- 既存のマイグレーションファイルは書き換えない（マージ前の自分のタスクのファイルは除く）。
- エラー・ログに入力の本文や個人情報を出さない（理由コードと ID だけ）。

### 共通ファイル（複数のタスクが触る）の扱い

次の 3 か所は、各タスクが **自分の分を 1 か所ずつ足すだけ** にする。並べ替え・書き直しはしない。

- `src/rikurozi_ops/mod.rs`: `pub mod xxx;` を 1 行
- `src/rikurozi_ops/db.rs` の `MIGRATIONS`: `("000N_name", include_str!("migrations/000N_name.sql"))` を 1 行（番号の順に並べる）
- `src/rikurozi_ops/cli.rs`: サブコマンドの分岐を足す（既存の分岐は変えない）

ほかのタスクが先にマージされて衝突したら、`origin/main` に rebase して自分の 1 行を足し直す。

### ブランチ・コミット・PR

- ブランチ: `task/RLxx-短い英語`（例 `task/RL01-db-skeleton`）。`origin/main` から切る。
- コミット: 小さく分ける。1 行目は `種類(rikurozi_ops): 何をしたか`（種類は `feat` / `fix` / `test` / `docs` / `chore`）。
- PR は 1 タスク 1 本。タイトルは `RLxx: 仕様書のタイトル`。本文:
  1. 何をしたか
  2. 受け入れ条件ごとの確かめ方と結果（実際に流したコマンドと出力の要点）
  3. やらなかったこと
  4. 質問（分からなかったこと）
  5. 気づいたこと
- 「触るファイル」以外を変えていないことは `git diff --stat $(git merge-base origin/main HEAD)` で確かめる（`main` との単純な diff だと、分岐後に入った他のタスクの変更を拾うため）。
- コミットの前に `git status --porcelain` を見て、`src/rikurozi_ops/fixtures/` の外に `.db`・`.sqlite`・`.jsonl` があれば止める（手元の DB・本物のデータを公開のリポジトリに入れないため。PR #602 レビュー 直-4）。`git add -A`・`git add .` は使わず、ファイル名を指定する。
- PR を出す前に受け入れ条件のコマンドを **全部** 自分で流す。

### 受け入れ条件と CI

- 受け入れ条件のテストに `#[ignore]` を付けない。`#[ignore]` で CI を緑にしても受け入れにはならない。
- 仕様の食い違いで受け入れ条件を満たせないときは、PR を **下書き（draft）** で出し、本文の先頭に「受け入れ保留: 理由」と書く。
- CI（GitHub Actions の `CI`）が緑になるまで直す（日付で落ちる既知の 2 本は除く。名前を PR に書く）。
  - 通す必要があるジョブ: `rust-test`・`frontend`・`lint-*`・`docker-context-check`・`e2e-pr`・`offline-images`。
  - `security-audit`（依存の監査）は main でも失敗している既知のもので、`continue-on-error` になっている。このジョブだけが赤でも、このタスクでは直さない（PR に「既知」と書く）。

### 分からないとき

- 仕様書と設計が食い違う、仕様書に無い判断が要る、受け入れ条件が満たせない — どれも **推測で進めない**。
- 止めずに済む場合: いちばん保守的な形（何も足さない・決めない）で進め、PR の「質問」に「何が分からないか・考えた選択肢・どれを仮に選んだか」を書く。コードにも `// 質問: ...` を残す。
- 止めないと進めない場合: そこで止めて、PR を下書きで出し、「質問」に書く。

### レビュー

- レビューは実装と別のモデルが行う。指摘には、直したコミットか、直さない理由を返す。
- 同じタスクで 2 回差し戻されたら、PM が担当を替えることがある。

---

## 仕様書の書き方（設計役向け）

各仕様書に必ず書く: 目的 / 前提 / 触るファイル / やること / 受け入れ条件（コマンドで確かめられる形）/ やらないこと / 分からないときの扱い。
期待値は架空のサンプルに対する具体的な値で書く（「要素がある」ではなく値）。
