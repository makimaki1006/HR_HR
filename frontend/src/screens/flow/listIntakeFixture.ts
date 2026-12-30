// 試験の用の見本（値はすべて架空。会社名・電話番号は作ったもの）。
import type { ListIntakeResponse } from "../../generated/ListIntakeResponse";

/** 新しい・HubSpot にある・判断が要るが 1 件ずつある見本。 */
export function buildFixtureResponse(): ListIntakeResponse {
  return {
    limits: { max_bytes: 8388608, max_rows: 50000 },
    hubspot_source: "request",
    existing_count: 1,
    encoding: "UTF-8",
    counts: {
      total: 4,
      new: 1,
      existing: 1,
      needs_review: 2,
      no_phone: 1,
      within_list_duplicates: 1,
      skipped: 0,
    },
    rows: [
      {
        row_no: 1,
        company_name: "サンプル測量",
        address: "東京都千代田区",
        phone: "03-0000-0001",
        has_job: true,
        bucket: "new",
        reasons: ["社名の正規化も電話番号の下 9 桁も一致しない"],
        no_phone: false,
        duplicate_of: null,
        matched: [],
        team: "fs",
        assignee: null,
      },
      {
        row_no: 2,
        company_name: "サンプル工業",
        address: "大阪府大阪市",
        phone: "06-0000-0002",
        has_job: false,
        bucket: "existing",
        reasons: ["社名の正規化と電話番号の下 9 桁が、同じ HubSpot の記録に一致した"],
        no_phone: false,
        duplicate_of: null,
        matched: [
          {
            kind: "company",
            id: "1001",
            name: "サンプル工業",
            url: "https://app.hubspot.com/contacts/1234/record/0-2/1001/",
            matched_on: ["name", "phone"],
          },
        ],
        team: null,
        assignee: null,
      },
      {
        row_no: 3,
        company_name: "サンプル測量",
        address: "東京都千代田区",
        phone: "03-0000-0001",
        has_job: true,
        bucket: "needs_review",
        reasons: [
          "同じリストの 1 行目と社名が同じ（正規化後が一致）",
          "1 行目と電話番号の下 9 桁も同じ",
        ],
        no_phone: false,
        duplicate_of: 1,
        matched: [],
        team: null,
        assignee: null,
      },
      {
        row_no: 4,
        company_name: "番号なし工業",
        address: "福岡県福岡市",
        phone: "",
        has_job: null,
        bucket: "needs_review",
        reasons: [
          "電話番号が無いか 9 桁に足りない（番号なし。件数を出すだけで配らない）",
        ],
        no_phone: true,
        duplicate_of: null,
        matched: [],
        team: null,
        assignee: null,
      },
    ],
    plan: {
      total: 1,
      fs_count: 1,
      bpo_count: 0,
      per_assignee: [],
      unassigned: 1,
    },
    csv: "\u{feff}会社名,所在地,電話番号,求人,配る先,担当\nサンプル測量,東京都千代田区,03-0000-0001,あり,FS,\n",
    problems: [
      "電話番号が無い会社が 1 件あります（番号なし。件数を出すだけで配る案には入れていません）",
      "配る案のうち 1 件は担当が設定されていません（設定で担当を足せます）",
    ],
  };
}

/** HubSpot と照らしていないときの見本（新しい 0 件・CSV は見出しだけ）。 */
export function buildUncheckedResponse(): ListIntakeResponse {
  return {
    limits: { max_bytes: 8388608, max_rows: 50000 },
    hubspot_source: "none",
    existing_count: 0,
    encoding: "Shift-JIS",
    counts: {
      total: 1,
      new: 0,
      existing: 0,
      needs_review: 1,
      no_phone: 0,
      within_list_duplicates: 0,
      skipped: 0,
    },
    rows: [
      {
        row_no: 1,
        company_name: "サンプル測量",
        address: "東京都千代田区",
        phone: "03-0000-0001",
        has_job: true,
        bucket: "needs_review",
        reasons: [
          "HubSpot の会社・取引と照らしていない（照合のデータが無いため、新しいとは判定しない）",
        ],
        no_phone: false,
        duplicate_of: null,
        matched: [],
        team: null,
        assignee: null,
      },
    ],
    plan: { total: 0, fs_count: 0, bpo_count: 0, per_assignee: [], unassigned: 0 },
    csv: "\u{feff}会社名,所在地,電話番号,求人,配る先,担当\n",
    problems: [
      "HubSpot の会社・取引と照らしていません。全ての行が「判断が要る」になり、取り込み用の CSV は空です。",
    ],
  };
}
