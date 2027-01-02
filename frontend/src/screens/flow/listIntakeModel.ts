// リストの受け取りと配る案（/app/list-intake、5-6）の画面で使う純粋な部品。
// 数と文はサーバ（Rust の src/flow/list_intake.rs）が作る。ここは並べ替えと表示の言い回しだけ。
import { ApiHttpError, AuthRequiredError } from "../../api/client";
import type { ClassifiedRow } from "../../generated/ClassifiedRow";
import type { ListIntakeResponse } from "../../generated/ListIntakeResponse";
import type { OverlapBucket } from "../../generated/OverlapBucket";
import type { Team } from "../../generated/Team";

/** 重なりの 3 区分の表示名。 */
export const BUCKET_LABEL: Record<OverlapBucket, string> = {
  new: "新しい",
  existing: "HubSpot にある",
  needs_review: "判断が要る",
};

/** 配る先の表示名。 */
export const TEAM_LABEL: Record<Team, string> = {
  fs: "FS",
  bpo: "BPO",
};

/** 重なりの 3 区分と、番号なし（番号なしの行は「判断が要る」にも入る）。 */
export type BucketFilter = "all" | OverlapBucket | "no_phone";

/** 区分の絞り込み（全部 → 新しい → HubSpot にある → 判断が要る → 番号なし）。 */
export const BUCKET_FILTERS: BucketFilter[] = [
  "all",
  "new",
  "existing",
  "needs_review",
  "no_phone",
];

export function bucketFilterLabel(filter: BucketFilter): string {
  if (filter === "all") return "全部";
  return filter === "no_phone" ? "番号なし" : BUCKET_LABEL[filter];
}

/** 絞り込んだ行。 */
export function filterRows(
  rows: ClassifiedRow[],
  filter: BucketFilter,
): ClassifiedRow[] {
  if (filter === "all") return rows;
  if (filter === "no_phone") return rows.filter((row) => row.no_phone);
  return rows.filter((row) => row.bucket === filter);
}

/** 画面に並べる行の上限（仮）。残りは「ほか N 件」と出す。 */
export const MAX_ROWS_SHOWN = 200;

export function visibleRows(
  rows: ClassifiedRow[],
  filter: BucketFilter,
): { rows: ClassifiedRow[]; hidden: number } {
  const all = filterRows(rows, filter);
  return {
    rows: all.slice(0, MAX_ROWS_SHOWN),
    hidden: Math.max(0, all.length - MAX_ROWS_SHOWN),
  };
}

/** 取り込み用の CSV があるか（本物の HubSpot と照らし終わるまで、サーバは空を返す）。 */
export function hasImportRows(response: ListIntakeResponse): boolean {
  return response.csv !== "" && response.import_count > 0;
}

/** 保存する CSV のファイル名（時刻つき。中の値は入れない）。 */
export function csvFileName(now: Date, prefix = "list-intake"): string {
  const pad = (n: number): string => String(n).padStart(2, "0");
  const stamp =
    `${String(now.getFullYear())}${pad(now.getMonth() + 1)}${pad(now.getDate())}` +
    `-${pad(now.getHours())}${pad(now.getMinutes())}`;
  return `${prefix}-${stamp}.csv`;
}

/** HubSpot を読んでいる間の進み具合。見込みの件数が分かるまでは件数だけを出す。 */
export function checkProgress(read: number, expected: number): string {
  const n = (v: number): string => v.toLocaleString("ja-JP");
  if (expected === 0) return "HubSpot を読み始めています。";
  const pct = Math.min(99, Math.floor((read / expected) * 100));
  return `HubSpot の会社・取引を読んでいます（${n(read)} / 約 ${n(expected)} 件、${String(pct)}%）。終わるまでは、照らし終わっていません。`;
}

/** 求人の有無の表示。読めなかった値は「—」。 */
export function jobLabel(hasJob: boolean | null): string {
  if (hasJob === true) return "あり";
  if (hasJob === false) return "なし";
  return "—";
}

/** 読み込めなかったときの文。サーバが返した文があればそれを出す。 */
export function errorText(error: unknown): string {
  if (error instanceof AuthRequiredError) {
    return "ログインが切れています。開き直してログインしてください。";
  }
  if (error instanceof ApiHttpError) {
    if (error.status === 403) {
      return "この画面は管理者だけが見られます。";
    }
    const body = error.body as { message?: unknown } | null | undefined;
    if (body && typeof body.message === "string" && body.message !== "") {
      return body.message;
    }
    if (error.status === 413) {
      return "ファイルが大きすぎます。読まずに止めました。ファイルを分けてください。";
    }
  }
  return "読み込めませんでした。少し待ってからやり直してください。";
}

/** 取り込み用の CSV を保存する。保存できない環境（画面が無い等）では false。 */
export function downloadCsv(csv: string, fileName: string): boolean {
  try {
    const url = URL.createObjectURL(new Blob([csv], { type: "text/csv;charset=utf-8" }));
    const link = document.createElement("a");
    link.href = url;
    link.download = fileName;
    document.body.appendChild(link);
    link.click();
    link.remove();
    URL.revokeObjectURL(url);
    return true;
  } catch {
    return false;
  }
}
