// 件数だけの行（担当ごとの架電・失注から戻す先など）を開いたときに、入っている取引を並べる。
// 読むのは開いたときだけ。先の 50 件と、残りの件数を出す。
import { useEffect, useState } from "react";
import { ApiHttpError, apiGet } from "../../api/client";
import type { FlowMemberPart } from "../../generated/FlowMemberPart";
import type { FlowMembersResponse } from "../../generated/FlowMembersResponse";
import { formatDateJst } from "../job-copy/format";
import { OutLink } from "../job-copy/Pressable";
import { withBack } from "../../shared/backToFlow";
import { dealAppUrl, formatCount } from "./flowModel";
import { rememberView } from "./flowView";

const TIMEOUT_MS = 60_000;

/** 応募 1 件を CRM で開く URL */
function applicantAppUrl(id: string): string {
  return `/app/crm?crmMode=applicants&applicant=${encodeURIComponent(id)}`;
}

/** まとめた行の中の 1 まとまり。開いたときだけ読む */
function Part({ part, rowKey }: { part: FlowMemberPart; rowKey: string }) {
  const [open, setOpen] = useState(false);
  return (
    <li>
      <details
        open={open}
        onToggle={(event) => {
          setOpen(event.currentTarget.open);
        }}
      >
        <summary>
          {part.title} <span className="flow-count">{formatCount(part.count)} 件</span>
        </summary>
        {open && <Members taskKey={part.key} rowKey={rowKey} applicant={false} />}
      </details>
    </li>
  );
}

export function Members({
  taskKey,
  rowKey,
  applicant,
}: {
  /** 中を読む行（まとめた行の中のまとまりなら、そのまとまり）の key */
  taskKey: string;
  /** 一覧に出ている行の key（戻ってきたときに、この行を見せる） */
  rowKey: string;
  applicant: boolean;
}) {
  const [data, setData] = useState<FlowMembersResponse | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    const abort = new AbortController();
    void apiGet<FlowMembersResponse>(
      `/api/flow/tasks/${encodeURIComponent(taskKey)}/members`,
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
  }, [taskKey]);

  if (error !== "") return <p role="alert">{error}</p>;
  if (data === null) return <p role="status">取引を読んでいます…</p>;
  if (data.parts !== undefined) {
    return (
      <ul className="flow-members">
        {data.parts.map((part) => (
          <Part key={part.key} part={part} rowKey={rowKey} />
        ))}
      </ul>
    );
  }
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
        {rest > 0 && `。${applicant ? "新しい" : "古い"}ものから ${formatCount(data.items.length)} 件を並べています（残り ${formatCount(rest)} 件）`}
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
                href={withBack(applicant ? applicantAppUrl(item.id) : dealAppUrl(item.id))}
                aria-label={`${item.title} を CRM で開く`}
                onClick={() => {
                  rememberView({ task: rowKey });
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
