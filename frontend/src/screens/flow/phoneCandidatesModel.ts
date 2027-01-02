// 番号の候補（A04）の画面で使う純粋な部品。
import type { PhoneMatch } from "../../generated/PhoneMatch";
import type { PhoneRow } from "../../generated/PhoneRow";

export const MATCH_LABEL: Record<PhoneMatch, string> = {
  yes: "合う",
  partly: "一部だけ合う",
  no: "合わない",
  unknown: "確かめてください",
};

/** 取引の拠点と同じか */
export const BRANCH_LABEL: Record<PhoneMatch, string> = {
  yes: "同じ",
  partly: "本社の番号",
  no: "別の拠点の番号",
  unknown: "確かめてください",
};

/** 表計算ソフトに式として読ませない（サーバの guard_csv_value と同じ決まり）。 */
function cell(value: string): string {
  const safe = /^\s*[=+\-@＝＋－＠\t\r]/.test(value) ? `'${value}` : value;
  return /[",\n\r]/.test(safe) ? `"${safe.replaceAll('"', '""')}"` : safe;
}

/** 区切りを決められなかった番号は、先頭に ' を付けて頭の 0 を残す（リストの取り込み用 CSV と同じ）。 */
function phoneCell(phone: string): string {
  return /^\d+$/.test(phone) ? `'${phone}` : phone;
}

/** 会社の注意と番号の注意を 1 つの欄にする */
function notes(row: PhoneRow, phone?: string): string {
  const own = row.candidates.find((c) => c.phone === phone)?.notes ?? [];
  return [...own, ...row.notices].join(" ／ ");
}

function toCsv(rows: string[][]): string {
  return `\uFEFF${rows.map((r) => r.map(cell).join(",")).join("\n")}\n`;
}

/** 人が選んだ番号だけの、HubSpot に取り込む CSV。`chosen` は会社の ID → 番号 */
export function chosenCsv(rows: PhoneRow[], chosen: ReadonlyMap<string, string>): string {
  const picked = rows.flatMap((r) => {
    const c = r.candidates.find((x) => x.phone === chosen.get(r.company_id));
    return c === undefined
      ? []
      : [
          [
            r.company_id,
            r.company_name,
            phoneCell(c.phone),
            notes(r, c.phone),
            c.from,
            c.url,
            MATCH_LABEL[c.name],
            MATCH_LABEL[c.address],
            BRANCH_LABEL[c.branch],
          ],
        ];
  });
  return toCsv([
    [
      "会社_レコードID",
      "会社_会社名",
      "会社_電話番号",
      "参考_注意",
      "参考_出どころ",
      "参考_リンク",
      "参考_会社名が合うか",
      "参考_所在地が合うか",
      "参考_取引の拠点と同じか",
    ],
    ...picked,
  ]);
}

/** 人が調べる会社（サイトの登録が無い・読んでも見つからない）。 */
export function byHand(rows: PhoneRow[]): PhoneRow[] {
  return rows.filter((r) => r.state === "by_hand" || r.state === "not_found");
}

export function byHandCsv(rows: PhoneRow[]): string {
  return toCsv([
    ["会社_レコードID", "会社_会社名", "会社_電話番号", "参考_注意", "参考_所在地", "参考_理由", "参考_会社", "参考_取引"],
    ...byHand(rows).map((r) => [
      r.company_id,
      r.company_name,
      "",
      notes(r),
      r.address,
      r.note,
      r.company_url,
      r.deal_url,
    ]),
  ]);
}
