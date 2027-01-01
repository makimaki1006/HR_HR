// 「やること」1 件の下書き。行を開いたときに読み（サーバーが 30 分覚える）、部品ごとに並べる。
// 作るのは自動、押すのは人。押せるのは、スイッチが「人が押す」のときだけ（サーバーでも確かめる）。
import { Suspense, useCallback, useEffect, useState } from "react";
import { apiGet, apiPost, apiPut, ApiHttpError, type ApiError, type ApiResult } from "../../api/client";
import type { FlowActRequest } from "../../generated/FlowActRequest";
import type { FlowActResponse } from "../../generated/FlowActResponse";
import type { FlowDraft } from "../../generated/FlowDraft";
import type { FlowDraftGroup } from "../../generated/FlowDraftGroup";
import type { FlowDraftResponse } from "../../generated/FlowDraftResponse";
import type { FlowPaymentMarksSaved } from "../../generated/FlowPaymentMarksSaved";
import type { FlowSettleRequest } from "../../generated/FlowSettleRequest";
import type { FlowTask } from "../../generated/FlowTask";
import { formatDateTimeJst } from "../job-copy/format";
import { DraftCard, hasContent, OWNER_ONLY, type DraftViewProps, type PaymentMark } from "./draftParts";
import { formatCount } from "./flowModel";
import "./drafts.css";
import { draftTops, draftViews } from "./drafts";

/** 下書きは HubSpot を何回か読むので、普通の画面より長く待つ。 */
const BUILD_TIMEOUT_MS = 60_000;

function errorText(error: ApiError, fallback: string): string {
  if (error instanceof ApiHttpError) {
    const body = error.body as { message?: unknown } | null | undefined;
    if (typeof body?.message === "string") return body.message;
  }
  return fallback;
}

/** 行ごとに別の部品にする（別のやることに替わったとき、前の下書きを残さない）。 */
export function DraftPanel({ task }: { task: FlowTask }) {
  return <Panel key={task.key} task={task} />;
}

function Panel({ task }: { task: FlowTask }) {
  const [data, setData] = useState<FlowDraftResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const base = `/api/flow/tasks/${encodeURIComponent(task.key)}/draft`;

  const fetchDraft = useCallback(
    (fresh: boolean, signal?: AbortSignal) =>
      apiGet<FlowDraftResponse>(fresh ? `${base}?fresh=1` : base, {
        timeoutMs: BUILD_TIMEOUT_MS,
        ...(signal ? { signal } : {}),
      }),
    [base],
  );
  const apply = useCallback((res: ApiResult<FlowDraftResponse>) => {
    if (res.ok) {
      setData(res.data);
      setError(null);
    } else {
      setError(errorText(res.error, "下書きを読めませんでした。少し待ってから作り直してください。"));
    }
  }, []);

  useEffect(() => {
    const abort = new AbortController();
    void fetchDraft(false, abort.signal).then((res) => {
      if (!abort.signal.aborted) apply(res);
    });
    return () => {
      abort.abort();
    };
  }, [fetchDraft, apply]);

  async function reload() {
    setBusy(true);
    setNotice(null);
    apply(await fetchDraft(true));
    setBusy(false);
  }

  async function act(drafter: string, draft: FlowDraft, choice: number | null) {
    setBusy(true);
    setNotice(null);
    const body: FlowActRequest = {
      drafter,
      draft_id: draft.id,
      built_at: draft.built_at,
      choice,
    };
    const res = await apiPost<FlowActResponse>(`${base}/act`, body, {
      timeoutMs: BUILD_TIMEOUT_MS,
    });
    if (!res.ok) {
      setNotice(
        errorText(
          res.error,
          "結果を受け取れませんでした。もう一度押す前に、下の表示と HubSpot で確かめてください。",
        ),
      );
    } else if (res.data.already) {
      setNotice("前に押した結果を表示しています。今回は何もしていません。");
    }
    // 押した結果と今の値で作り直す
    apply(await fetchDraft(true));
    setBusy(false);
  }

  async function settle(drafter: string, draftId: string, done: boolean, result: string) {
    setBusy(true);
    setNotice(null);
    const body: FlowSettleRequest = { drafter, draft_id: draftId, done, result };
    const res = await apiPost<FlowActResponse>(`${base}/settle`, body);
    if (!res.ok) setNotice(errorText(res.error, "結果を残せませんでした。"));
    apply(await fetchDraft(true));
    setBusy(false);
  }

  function saveRecord(kind: string, value: string, subId = ""): Promise<boolean> {
    const base = data?.records.find((r) => r.kind === kind && r.sub_id === subId)?.value ?? "";
    return putRecord(task.object_id, kind, value, base, subId);
  }

  /** base は見ていた値。ほかの人が先に変えていたら、書かずに知らせる。 */
  async function putRecord(
    dealId: string,
    kind: string,
    value: string,
    base: string,
    subId = "",
  ): Promise<boolean> {
    setBusy(true);
    setNotice(null);
    const res = await apiPut<{ notice?: string | null }>(
      `/api/flow/records/${encodeURIComponent(dealId)}/${encodeURIComponent(kind)}`,
      { value, sub_id: subId, base },
    );
    if (!res.ok) setNotice(errorText(res.error, "記録を残せませんでした。"));
    else if (res.data.notice) setNotice(`▲ ${res.data.notice}`);
    apply(await fetchDraft(true));
    setBusy(false);
    return res.ok;
  }

  /** 入金の印をまとめて入れる。ほかの人が先に変えていた請求は、変えずに件数を知らせる。 */
  async function savePaymentMarks(marks: PaymentMark[]): Promise<FlowPaymentMarksSaved | null> {
    setBusy(true);
    setNotice(null);
    const res = await apiPut<FlowPaymentMarksSaved>("/api/flow/payment-marks", { marks });
    if (!res.ok) {
      setNotice(errorText(res.error, "印を残せたか確かめられませんでした。一覧の今の印を確かめてください。"));
    } else if (res.data.changed.length > 0) {
      setNotice(
        `${formatCount(res.data.changed.length)} 件は、見ていた後でほかの人が印を変えたので、変えていません。`,
      );
    }
    apply(await fetchDraft(true));
    setBusy(false);
    return res.ok ? res.data : null;
  }

  const shown = (data?.groups ?? []).filter(hasContent);
  const propsOf = (group: FlowDraftGroup, response: FlowDraftResponse): DraftViewProps => ({
    task,
    group,
    response,
    busy,
    act: (draft, choice) => act(group.drafter, draft, choice),
    saveRecord,
    saveDealRecord: putRecord,
    savePaymentMarks,
    reload,
    settle: (draftId, done, result) => settle(group.drafter, draftId, done, result),
  });
  return (
    <div className="flow-draft-panel">
      {error !== null && <p role="alert">{error}</p>}
      {notice !== null && <p role="alert">{notice}</p>}
      {data === null && error === null && <p role="status">下書きを作っています…</p>}
      {data !== null && (
        <>
          {data.problems.map((p) => (
            <p key={p} role="alert">
              {p}
            </p>
          ))}
          {shown.length === 0 && <p>このやることに下書きはありません。</p>}
          {shown.map((group) => {
            const Top = draftTops[group.drafter];
            return Top === undefined || group.error !== null || group.drafts.length === 0 ? null : (
              <Suspense key={group.drafter} fallback={null}>
                <Top {...propsOf(group, data)} />
              </Suspense>
            );
          })}
          {shown.map((group) => {
            const props = propsOf(group, data);
            const View = draftViews[group.drafter];
            return (
              <section key={group.drafter} aria-label={group.label}>
                <h3>{group.label}</h3>
                {group.error !== null && <p role="alert">{group.error}</p>}
                {group.hidden_drafts > 0 && <p className="flow-off">{OWNER_ONLY}</p>}
                {group.error === null && group.drafts.length > 0 && View !== undefined ? (
                  <Suspense fallback={<p role="status">読み込み中…</p>}>
                    <View {...props} />
                  </Suspense>
                ) : (
                  group.drafts.map((draft) => (
                    <DraftCard key={draft.id} draft={draft} {...props} />
                  ))
                )}
              </section>
            );
          })}
        </>
      )}
      <p className="flow-draft-foot">
        {data !== null && <span>{formatDateTimeJst(data.built_at)} に作成</span>}
        <button type="button" className="jc-button" disabled={busy} onClick={() => void reload()}>
          作り直す
        </button>
      </p>
    </div>
  );
}
