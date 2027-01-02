// 求人の自動作成の実行 (/api/jobgen/auto/runs)。求人票生成の画面 (AutoDraftPanel) と
// 案件管理の案件のページ (DealDrafts) が同じ読み方をする。
export interface AutoRun {
  id: string;
  stage: "first" | "full";
  title: string;
  created_by: string;
  created_at: string;
  updated_at: string;
  status: "running" | "done" | "failed";
  base_run_id: string;
  error: string;
  /** 案件から始めた実行の案件 ID (HubSpot の取引 ID)。案件なしは空文字。 */
  deal_id?: string;
  step?: string;
}

export const STAGE_LABEL = { first: "初稿", full: "完全体" } as const;
/** 作っている間に一覧を読み直す間隔。 */
export const RUNS_POLL_MS = 15000;

export async function callAuto<T>(
  path: string,
  init?: RequestInit,
): Promise<T> {
  const r = await fetch(path, {
    ...init,
    headers: {
      "content-type": "application/json",
      "X-Requested-With": "fetch",
    },
  });
  const body = (await r.json().catch(() => ({}))) as {
    status?: string;
    message?: string;
  } & T;
  if (!r.ok || body.status !== "ok")
    throw new Error(
      body.message ?? `読み込めませんでした（${String(r.status)}）`,
    );
  return body;
}

/** 実行の一覧。案件 ID を渡すと、その案件の分だけ。 */
export function loadRuns(dealId: string): Promise<AutoRun[]> {
  const query = dealId ? `?deal=${encodeURIComponent(dealId)}` : "";
  return callAuto<{ runs: AutoRun[] }>(`/api/jobgen/auto/runs${query}`).then(
    (r) => r.runs,
  );
}

export function when(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime())
    ? ""
    : d.toLocaleString("ja-JP", {
        month: "numeric",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      });
}

/** 案件の求人を作る・開く画面の URL。 */
export function dealDraftUrl(dealId: string, runId = ""): string {
  const query = new URLSearchParams({ deal: dealId });
  if (runId) query.set("run", runId);
  return `/app/jobgen?${query.toString()}`;
}
/** 案件管理の案件のページの URL。 */
export function dealPageUrl(dealId: string): string {
  return `/app/job-copy?deal=${encodeURIComponent(dealId)}`;
}

/** URL の ?deal= (数字だけ) と ?run= と ?from= (開いた「やること」の番号。その案件の行だけ) を読む。 */
export function readDraftQuery(search: string): {
  dealId: string;
  runId: string;
  fromTask: string;
} {
  const query = new URLSearchParams(search);
  const deal = query.get("deal") ?? "";
  const run = query.get("run") ?? "";
  const from = query.get("from") ?? "";
  const dealId = /^\d{1,30}$/.test(deal) ? deal : "";
  return {
    dealId,
    runId: /^[0-9a-f-]{36}$/i.test(run) ? run : "",
    // 「やること」の番号は「決まり:取引:時刻…」の形。別の案件の行は受けない
    fromTask:
      dealId &&
      from.length <= 200 &&
      /^[A-Za-z0-9]+:\d{1,30}:[A-Za-z0-9:_.-]*$/.test(from) &&
      from.split(":")[1] === dealId
        ? from
        : "",
  };
}
