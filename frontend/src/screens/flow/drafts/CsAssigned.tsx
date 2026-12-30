// 2-8 担当決定の知らせ（顧客あての下書き）と、初回 MTG の予定日の記録。
// 顧客あての文は表示とコピーだけ（送るボタンは作らない。人が Gmail などで押す）。
// 予定日は HR_HR 側の記録に入れる（HubSpot には書かない）。
import { useState } from "react";
import { formatDateTimeJst } from "../../job-copy/format";
import { DraftCard, OWNER_ONLY, type DraftViewProps } from "../draftParts";

/** Rust の `records::FIRST_MTG_DATE` と同じ種類名（取引に 1 つなので sub_id は空）。 */
const FIRST_MTG_DATE = "first_mtg_date";

export default function CsAssigned({
  task,
  group,
  response,
  busy,
  act,
  settle,
  saveRecord,
}: DraftViewProps) {
  const [date, setDate] = useState("");
  const [message, setMessage] = useState("");
  const current = response.records.find(
    (r) => r.kind === FIRST_MTG_DATE && r.sub_id === "",
  );

  async function save() {
    if (!/^\d{4}-\d{2}-\d{2}$/.test(date)) {
      setMessage("予定日を日付の形で入れてください。");
      return;
    }
    const saved = await saveRecord(FIRST_MTG_DATE, date);
    setMessage(saved ? "記録を入れました。" : "");
    if (saved) setDate("");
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
        <section className="flow-draft" aria-label="初回 MTG の予定日を入れる">
          <h4>初回 MTG の予定日を入れる</h4>
          <p>
            顧客と決めた日を入れてください（HR_HR の記録。HubSpot
            には書きません）。
          </p>
          {current !== undefined && (
            <p>
              いまの記録: {current.value}（{current.by}・
              {formatDateTimeJst(current.at)}）
            </p>
          )}
          <label>
            予定日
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
              void save();
            }}
          >
            記録する
          </button>
          {message !== "" && <p role="status">{message}</p>}
        </section>
      )}
    </>
  );
}
