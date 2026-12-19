# RL29: 商談の役職の内訳に、商談属性の入力が始まった月を注記する

- ブランチ: `task/RL29-meeting-level-input-note`（`origin/main` から）
- 前提: RL25・RL26 がマージ済み（済み）
- 外部サービス: **触らない**
- マイグレーション番号: なし
- 決まり: [`README.md`](README.md)
- 決定: 9 月の商談の役職の内訳は「役職不明」のまま出す。書き出しの説明（`metrics.csv` など）に「商談属性の入力は 2026-10 から。それより前は不明が多い」と注記する（[`rikurozi-ops-jan-mock-plan.md`](../../architecture/rikurozi-ops-jan-mock-plan.md) §5 の項目 24。2026-12-19 オーナー、仮）。どの行に足すか・文の置き場所は設計役の案（オーナー未合意）

## 目的

本物のデータでは、2026-09 の商談の多くが役職不明だった。商談属性（`shoudanzokusei`）の入力が 2026-10 から始まったためで、数え方の誤りではない。シートを見る人が「9 月は不明が多い」と分かるよう、数え方の説明に書く。数え方は変えない。

## 触るファイル

| ファイル | 内容 |
|---|---|
| `src/rikurozi_ops/summary_export.rs` | `EXTRA_METRIC_ROWS` の 3 行の `note` の文 |
| `src/rikurozi_ops/mod.rs` | `#[cfg(test)] mod tests_rl29;` |
| `src/rikurozi_ops/tests_rl29.rs` | 新規 |

## やること

`EXTRA_METRIC_ROWS` の `meetings_held.decision_maker`・`meetings_held.non_decision_maker`・`meetings_held.unknown_level` の 3 行の `note` の、最後の `meetings_level.csv` の前に次の文を足す（3 行とも同じ文）:

```text
商談属性の入力は 2026-10 から。それより前は不明が多い。
```

足したあとの文（[RL25](RL25-meeting-levels-and-notes.md) の表も同じ文に直してある）:

| metric | note |
|---|---|
| `meetings_held.decision_maker` | 商談属性が「決定者商談」か「決裁者商談」の商談。接触の「決定者以上」と同じ分け方。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv |
| `meetings_held.non_decision_maker` | 商談属性が「担当者商談」の商談。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv |
| `meetings_held.unknown_level` | 商談属性が空か、上の 3 つのどれでもない商談。別に数える（2026-12-19 仮決定）。商談属性の入力は 2026-10 から。それより前は不明が多い。meetings_level.csv |

- 文に `,` を含めない（今の行と同じく `csv_field` を通す）。
- 月によって文を変えない（どの月の書き出しにも同じ文を出す）。
- 行の数・並び・`source`・`fallback_source`・ほかの行の文は変えない。`meetings_level.csv` の列も変えない。

## テスト（`tests_rl29.rs`）

架空のデータだけで書く。`tests_rl25.rs` と同じ形で DB を作り、`export-summary` を流す（月は `2027-01`）。

1. `metrics.csv` の `meetings_held.decision_maker`・`meetings_held.non_decision_maker`・`meetings_held.unknown_level` の 3 行の `note` が、上の表の文と同じ。
2. `metrics.csv` が 21 行（見出し + 20）のままで、ほかの行の `note` は RL25・RL26 の表の文のまま（`batches.deals_total` の行など、1〜2 行を確かめれば足りる）。

既存の `tests_rl25.rs`・`tests_rl18.rs` の期待値は変えない（注記の文は確かめていないので変わらないはず。変わるならコードを疑う）。

## 受け入れ条件

- `cargo fmt -- --check` が通る。
- `cargo test --lib rikurozi_ops` が通る（既存のテストの期待値は変えない）。
- `cargo clippy --all-targets` で `src/rikurozi_ops/` と `src/bin/rikurozi_ops.rs` に新しい警告を出さない（README の決まり）。

## やらないこと

- 2026-09 の行を書き出しから外すこと・内訳を出さないこと（決定は「役職不明のまま出す」）。
- 商談属性が無い商談の役職を、ほかの項目から推し量ること。

## 分からないとき

`orca orchestration ask` で設計役に聞く。
