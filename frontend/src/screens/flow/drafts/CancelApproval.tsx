// 6-2 キャンセルの承認の記録（誰が・いつ・理由）。HR_HR の記録に残す（HubSpot は変えない）。
import { useState } from "react";
import { formatDateTimeJst } from "../../job-copy/format";
import { todayJst } from "../../crm/callResultModel";
import { DraftCard, type DraftViewProps } from "../draftParts";

/** Rust の `records::CANCEL_APPROVAL` と同じ種類名（取引に 1 つ。値は承認した人・日・理由の JSON）。 */
const CANCEL_APPROVAL = "cancel_approval";

export default function CancelApproval({
  task,
  group,
  response,
  busy,
  act,
  settle,
  saveRecord,
}: DraftViewProps) {
  const [approver, setApprover] = useState("");
  const [on, setOn] = useState("");
  const [reason, setReason] = useState("");
  const [message, setMessage] = useState("");
  const current = response.records.find((r) => r.kind === CANCEL_APPROVAL);

  async function save(value: string, done: string) {
    const ok = await saveRecord(CANCEL_APPROVAL, value);
    setMessage(ok ? done : "");
    if (ok) {
      setApprover("");
      setOn("");
      setReason("");
    }
  }

  return (
    <>
      {group.drafts.map((draft) => (
        <DraftCard
          key={draft.id}
          draft={draft}
          task={task}
          group={group}
          response={response}
          busy={busy}
          act={act}
          settle={settle}
        />
      ))}
      {/* 「キャンセルの相談」で入った承認を写したもの（sub_id "from_request"）は、ここで入れ直させない */}
      {response.viewer_is_owner && current?.sub_id !== "from_request" && (
        <section className="flow-draft" aria-label="承認を記録する">
          <h4>{current === undefined ? "承認を記録する" : "承認の記録を入れ直す"}</h4>
          {current !== undefined && (
            <p>
              入れた人: {current.by}・{formatDateTimeJst(current.at)}{" "}
              <button
                type="button"
                className="jc-button"
                disabled={busy}
                onClick={() => void save("", "記録を取り消しました。")}
              >
                記録を取り消す
              </button>
            </p>
          )}
          <label>
            承認した人
            <input
              type="text"
              value={approver}
              maxLength={50}
              disabled={busy}
              onChange={(event) => {
                setApprover(event.target.value);
              }}
            />
          </label>
          <label>
            承認した日
            <input
              type="date"
              value={on}
              max={todayJst()}
              disabled={busy}
              onChange={(event) => {
                setOn(event.target.value);
              }}
            />
          </label>
          <label>
            理由
            <textarea
              value={reason}
              maxLength={500}
              rows={3}
              disabled={busy}
              onChange={(event) => {
                setReason(event.target.value);
              }}
            />
          </label>
          <button
            type="button"
            className="jc-button"
            disabled={busy || approver.trim() === "" || on === "" || on > todayJst() || reason.trim() === ""}
            onClick={() =>
              void save(
                JSON.stringify({
                  approver: approver.trim(),
                  approved_on: on,
                  reason: reason.trim(),
                }),
                "承認を記録しました。",
              )
            }
          >
            承認を記録する
          </button>
          {message !== "" && <p role="status">{message}</p>}
        </section>
      )}
    </>
  );
}
