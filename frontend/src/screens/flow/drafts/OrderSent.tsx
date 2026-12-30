// 2-6 申込書の準備（J10）と 6-5 申込書の返事の確かめ（J10c）。
// 下書きは共通の見せ方で出し、その下に「申込書を送った日」を入れる欄を置く。
// 送った日は HR_HR 側の記録に入れる（HubSpot には書かない）。2 営業日返事が無ければ J10c が出る。
import { useState } from "react";
import { formatDateTimeJst } from "../../job-copy/format";
import { DraftCard, OWNER_ONLY, type DraftViewProps } from "../draftParts";

/** Rust の `records::ORDER_SENT` と同じ種類名（取引に 1 つなので sub_id は空）。 */
const ORDER_SENT = "order_sent";

/** 日本時間の今日（YYYY-MM-DD）。 */
function todayJst(now: Date = new Date()): string {
  return new Date(now.getTime() + 9 * 3600 * 1000).toISOString().slice(0, 10);
}

export default function OrderSent({
  task,
  group,
  response,
  busy,
  act,
  settle,
  saveRecord,
}: DraftViewProps) {
  const [date, setDate] = useState(todayJst());
  const [message, setMessage] = useState("");
  const current = response.records.find(
    (r) => r.kind === ORDER_SENT && r.sub_id === "",
  );

  async function save(value: string, done: string) {
    if (value !== "" && !/^\d{4}-\d{2}-\d{2}$/.test(value)) {
      setMessage("送った日を日付の形で入れてください。");
      return;
    }
    const saved = await saveRecord(ORDER_SENT, value);
    setMessage(saved ? done : "");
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
      {group.hidden_drafts > 0 && <p className="flow-off">{OWNER_ONLY}</p>}
      {/* 記録を入れられるのは担当と管理者だけ（共通の口が断る）。ほかの人には欄を出さない */}
      {response.viewer_is_owner && (
        <section className="flow-draft" aria-label="申込書を送った日を入れる">
          <h4>申込書を送った日を入れる</h4>
          <p>
            申込書を送ったら、送った日を入れてください（HR_HR の記録。HubSpot
            には書きません）。2 営業日たっても返事が無ければ、確かめの「やること」が出ます。
          </p>
          {current !== undefined && (
            <p>
              いまの記録: {current.value}（{current.by}・
              {formatDateTimeJst(current.at)}）
            </p>
          )}
          <label>
            送った日
            <input
              type="date"
              value={date}
              disabled={busy}
              onChange={(event) => {
                setDate(event.target.value);
              }}
            />
          </label>
          <button
            type="button"
            className="jc-button"
            disabled={busy || date === ""}
            onClick={() => {
              void save(date, "送った日を入れました。");
            }}
          >
            送った日を記録する
          </button>
          {current !== undefined && (
            <button
              type="button"
              className="jc-button"
              disabled={busy}
              onClick={() => {
                void save("", "記録を取り消しました。");
              }}
            >
              記録を取り消す
            </button>
          )}
          {message !== "" && <p role="status">{message}</p>}
        </section>
      )}
    </>
  );
}
