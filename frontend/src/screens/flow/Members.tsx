// 件数だけの行（担当ごとの架電・失注から戻す先など）を開いたときに、入っている取引を並べる。
// 読むのは開いたときだけ。先の 50 件と、残りの件数を出す。
import { useEffect, useState } from "react";
import { ApiHttpError, apiGet } from "../../api/client";
import type { FlowMembersResponse } from "../../generated/FlowMembersResponse";
import type { FlowTask } from "../../generated/FlowTask";
import { formatDateJst } from "../job-copy/format";
import { OutLink } from "../job-copy/Pressable";
import { withBack } from "../../shared/backToFlow";
import { dealAppUrl, formatCount } from "./flowModel";
import { rememberView } from "./flowView";

const TIMEOUT_MS = 60_000;

export function Members({ task }: { task: FlowTask }) {
  const [data, setData] = useState<FlowMembersResponse | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    const abort = new AbortController();
    void apiGet<FlowMembersResponse>(
      `/api/flow/tasks/${encodeURIComponent(task.key)}/members`,
      { signal: abort.signal, timeoutMs: TIMEOUT_MS },
    ).then((res) => {
      if (abort.signal.aborted) return;
      if (res.ok) {
        setData(res.data);
        return;
      }
      const body =
        res.error instanceof ApiHttpError
          ? (res.error.body as { message?: unknown } | null | undefined)
          : null;
      setError(
        typeof body?.message === "string"
          ? body.message
          : "取引を読めませんでした。少し待ってから、もう一度開いてください。",
      );
    });
    return () => {
      abort.abort();
    };
  }, [task.key]);

  if (error !== "") return <p role="alert">{error}</p>;
  if (data === null) return <p role="status">取引を読んでいます…</p>;
  if (data.items.length === 0 && data.unverified > 0) {
    return (
      <p role="status">
        架電禁止の会社でないかを確かめられなかった取引が {formatCount(data.unverified)} 件あります（並べていません）。少し待ってから、もう一度開いてください。
      </p>
    );
  }
  if (data.items.length === 0) {
    return data.truncated ? (
      <p>途中までしか読めていません。読めた分には、当てはまる取引がありませんでした。</p>
    ) : (
      <p>いま当てはまる取引はありません。この行は、次に数え直したときに消えます（担当ごとの架電の件数は 1 日 1 回、朝に数えます）。</p>
    );
  }
  const rest = data.total - data.items.length;
  return (
    <>
      <p className="flow-members-count">
        いま {formatCount(data.total)} 件{data.truncated && "以上（途中まで読みました）"}
        {rest > 0 && `。古いものから ${formatCount(data.items.length)} 件を並べています（残り ${formatCount(rest)} 件）`}
      </p>
      {data.unverified > 0 && (
        <p className="flow-members-count" role="status">
          架電禁止の会社でないかを確かめられなかった取引が {formatCount(data.unverified)} 件あります（並べていません）。少し待ってから、もう一度開いてください。
        </p>
      )}
      <ul className="flow-members">
        {data.items.map((item) => (
          <li key={item.id}>
            <span className="flow-members-title">{item.title}</span>
            <small>
              番号 {item.id}
              {item.since !== "" && `・${formatDateJst(item.since, "—")} から`}
            </small>
            {item.note !== "" && <small className="flow-members-note">かける前に確かめること: {item.note}</small>}
            <span className="flow-links">
              <OutLink
                href={item.hubspot_url}
                label="HubSpot で開く"
                name={`${item.title} を HubSpot で開く`}
              />
              <a
                href={withBack(dealAppUrl(item.id))}
                aria-label={`${item.title} を CRM で開く`}
                onClick={() => {
                  rememberView({ task: task.key });
                }}
              >
                CRM で開く
              </a>
            </span>
          </li>
        ))}
      </ul>
    </>
  );
}
