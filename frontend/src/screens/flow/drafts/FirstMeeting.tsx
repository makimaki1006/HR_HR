// 6-2 初回 MTG の日時・会議・案内。CS が顧客の返信を見て日時を入れ、会議と案内を済ませてから予定日を記録する。
// 日時も予定日も HR_HR の記録（HubSpot には書かない）。予定日を入れると、案内の「やること」が消える。
import { useState } from "react";
import { formatDateTimeJst } from "../../job-copy/format";
import { DraftCard, type DraftViewProps } from "../draftParts";

/** Rust の `records::FIRST_MTG_AT` / `FIRST_MTG_DATE` と同じ種類名（取引に 1 つ）。 */
const FIRST_MTG_AT = "first_mtg_at";
const FIRST_MTG_DATE = "first_mtg_date";

export default function FirstMeeting({
  task,
  group,
  response,
  busy,
  act,
  settle,
  saveRecord,
}: DraftViewProps) {
  const [at, setAt] = useState("");
  const [message, setMessage] = useState("");
  const find = (kind: string) =>
    response.records.find((r) => r.kind === kind && r.sub_id === "");
  const saved = find(FIRST_MTG_AT);
  const day = find(FIRST_MTG_DATE);
  const nextDay = saved?.value.slice(0, 10) ?? "";

  async function save(kind: string, value: string, done: string) {
    const ok = await saveRecord(kind, value);
    setMessage(ok ? done : "");
    if (ok) setAt("");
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
      {/* 記録を入れられるのは担当と管理者だけ（共通の口が断る）。ほかの人には欄を出さない */}
      {response.viewer_is_owner && (
        <section className="flow-draft" aria-label="初回 MTG の日時を入れる">
          <h4>初回 MTG の日時を入れる</h4>
          <p>1. 顧客の返信で決まった日時を入れます（HR_HR の記録。HubSpot には書きません）。</p>
          {saved !== undefined && (
            <p>
              いまの日時: {saved.value.replace("T", " ")}（{saved.by}・
              {formatDateTimeJst(saved.at)}）
            </p>
          )}
          <label>
            決まった日時
            <input
              type="datetime-local"
              value={at}
              disabled={busy}
              onChange={(event) => {
                setAt(event.target.value);
              }}
            />
          </label>
          <button
            type="button"
            className="jc-button"
            disabled={busy || !/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/.test(at)}
            onClick={() => void save(FIRST_MTG_AT, at, "日時を入れました。")}
          >
            日時を入れる
          </button>
          <p>2. 上の会議と案内の文を使って、顧客に送ります。</p>
          <p>3. 送り終えたら予定日を記録します。案内の「やること」が消えます。</p>
          {day !== undefined && (
            <p>
              いまの予定日の記録: {day.value}（{day.by}・{formatDateTimeJst(day.at)}）
            </p>
          )}
          <button
            type="button"
            className="jc-button"
            disabled={busy || nextDay === "" || nextDay === day?.value}
            onClick={() => void save(FIRST_MTG_DATE, nextDay, "予定日を記録しました。")}
          >
            {nextDay === "" ? "予定日を記録する" : `${nextDay} を予定日として記録する`}
          </button>
          {message !== "" && <p role="status">{message}</p>}
        </section>
      )}
    </>
  );
}
