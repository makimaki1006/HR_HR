// 自分が最近「済み」にしたものと、自分の担当の行をほかの人が「済み」にしたもの。間違えて押したときに戻す。開いたときだけ読む。
import { useEffect, useState } from "react";
import { apiGet, apiPost, ApiHttpError } from "../../api/client";
import type { FlowDoneItem } from "../../generated/FlowDoneItem";
import type { FlowDoneList } from "../../generated/FlowDoneList";
import { formatDateJst, formatDateTimeJst } from "../job-copy/format";
import { OutLink } from "../job-copy/Pressable";
import { formatCount } from "./flowModel";

const UNREADABLE = "済みにした分を読めませんでした。閉じて、もう一度開いてください。";
const UNDO_FAILED = "戻せたか確かめられませんでした。もう一度押してください。";

export function DoneList({
  version,
  onUndone,
}: {
  /** 変わったら読み直す（「済み」を押した数） */
  version: number;
  onUndone: (key: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [data, setData] = useState<FlowDoneList | null>(null);
  const [error, setError] = useState("");
  const [pending, setPending] = useState<string | null>(null);
  const [undone, setUndone] = useState("");

  useEffect(() => {
    if (!open) return;
    const controller = new AbortController();
    void apiGet<FlowDoneList>("/api/flow/done", { signal: controller.signal }).then((result) => {
      if (controller.signal.aborted) return;
      setError(result.ok ? "" : UNREADABLE);
      setData(result.ok ? result.data : null);
    });
    return () => {
      controller.abort();
    };
  }, [open, version]);

  const undo = async (item: FlowDoneItem): Promise<void> => {
    if (pending !== null) return;
    setPending(item.key);
    setError("");
    setUndone("");
    const result = await apiPost<unknown>(
      `/api/flow/tasks/${encodeURIComponent(item.key)}/undo`,
      {},
      { expect: "text" },
    );
    setPending(null);
    if (!result.ok) {
      const body =
        result.error instanceof ApiHttpError
          ? (result.error.body as { message?: unknown } | null | undefined)
          : null;
      setError(typeof body?.message === "string" ? body.message : UNDO_FAILED);
      return;
    }
    setData((previous) =>
      previous && { ...previous, items: previous.items.filter((i) => i.key !== item.key) },
    );
    setUndone(
      item.listed
        ? `「${item.title}」を戻しました。上の一覧に出ます。`
        : `「${item.title}」を戻しました。いまは一覧の対象から外れているため、上には出ないことがあります。`,
    );
    onUndone(item.key);
  };

  return (
    <details
      className="flow-group flow-done-list"
      onToggle={(event) => {
        setOpen(event.currentTarget.open);
      }}
    >
      <summary className="flow-group-head">
        <strong>済みにしたもの</strong>
        <span className="flow-count">間違えて押したものを戻せます</span>
      </summary>
      {undone && (
        <p className="jc-notice" role="status">
          {undone}
        </p>
      )}
      {error && (
        <p className="jc-error" role="alert">
          {error}
        </p>
      )}
      {data?.others_unread && (
        <p className="flow-rule">
          ほかの人が済みにした分は、まだ読めていません。少し待ってから開き直してください。
        </p>
      )}
      {open && data === null && !error && <p role="status">読み込んでいます…</p>}
      {data !== null && data.items.length === 0 && (
        <p className="jc-empty">直近 {data.days} 日に済みにしたものはありません。</p>
      )}
      {data !== null && data.items.length > 0 && (
        <div className="flow-scroll">
          <table className="flow-table">
            <thead>
              <tr>
                <th scope="col">済みにした日時</th>
                <th scope="col">やること</th>
                <th scope="col">取引名</th>
                <th scope="col">期限</th>
                <th scope="col">戻す</th>
              </tr>
            </thead>
            <tbody>
              {data.items.map((item) => (
                <tr key={item.key} className="flow-row">
                  <td className="flow-nowrap">
                    {formatDateTimeJst(item.marked_at, "—")}
                    {item.marked_by !== "" && (
                      <small className="flow-rule">{item.marked_by} さんが済みにしました</small>
                    )}
                  </td>
                  <th scope="row">
                    <span className="flow-action">{item.action || item.junction_label}</span>
                    {item.action !== "" && (
                      <small className="flow-rule">{item.junction_label}</small>
                    )}
                    {!item.listed && (
                      <small className="flow-rule">いまは一覧の対象から外れています</small>
                    )}
                  </th>
                  <td>
                    {item.title}{" "}
                    {item.hubspot_url && (
                      <OutLink
                        href={item.hubspot_url}
                        label="HubSpot で開く"
                        name={`${item.title} を HubSpot で開く`}
                      />
                    )}
                    {item.assignee !== "" && (
                      <small className="flow-rule">担当: {item.assignee}</small>
                    )}
                  </td>
                  <td className="flow-nowrap">{formatDateJst(item.due_on, "—")}</td>
                  <td>
                    <button
                      type="button"
                      className="jc-button"
                      disabled={pending !== null}
                      aria-label={`${item.title} の済みを戻す`}
                      onClick={() => {
                        void undo(item);
                      }}
                    >
                      戻す
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {data.more && (
            <p className="flow-rule">新しい {formatCount(data.items.length)} 件だけを出しています。</p>
          )}
        </div>
      )}
    </details>
  );
}
