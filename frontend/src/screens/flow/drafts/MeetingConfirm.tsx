// 6-6 前日の確認の「確かめた」（J07）。
// 今の商談の日を HR_HR 側の記録に入れる（HubSpot には書かない）。商談の日が変わると、前の記録は効かない。
import { useState } from "react";
import { formatDateJst, formatDateTimeJst } from "../../job-copy/format";
import { DraftCard, OWNER_ONLY, type DraftViewProps } from "../draftParts";

/** Rust の `records::MEETING_CONFIRMED` と同じ種類名（取引に 1 つなので sub_id は空）。 */
const MEETING_CONFIRMED = "meeting_confirmed";

/** 下書きの名前（`day:YYYY-MM-DD`）から商談の日を読む。 */
export function meetingDay(id: string): string | null {
  return /^day:(\d{4}-\d{2}-\d{2})$/.exec(id)?.[1] ?? null;
}

/** 「確かめた」を押す所。記録を入れられるのは担当と管理者だけ（共通の口が断る）で、ほかの人には欄を出さない。 */
export function ConfirmRecord({ group, response, busy, saveRecord }: DraftViewProps) {
  const [message, setMessage] = useState("");
  const day = group.drafts.map((d) => meetingDay(d.id)).find((d) => d !== null);
  const current = response.records.find(
    (r) => r.kind === MEETING_CONFIRMED && r.sub_id === "",
  );
  const confirmed = current !== undefined && current.value === day;

  async function save(value: string, done: string) {
    const saved = await saveRecord(MEETING_CONFIRMED, value);
    setMessage(saved ? done : "");
  }

  if (!response.viewer_is_owner || day == null) return null;
  return (
    <section className="flow-draft" aria-label="前日の確認を記録する">
      {current === undefined && <p>{formatDateJst(day, "—")} の商談の前日の確認</p>}
      {current !== undefined && (
        <p>
          {confirmed
            ? "確かめてあります"
            : `前の商談の日（${current.value}）の記録です。今の商談の日はまだ確かめていません`}
          （{current.by}・{formatDateTimeJst(current.at)}）
        </p>
      )}
      {confirmed ? (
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
      ) : (
        <button
          type="button"
          className="jc-button"
          disabled={busy}
          onClick={() => {
            void save(day, "確かめた記録を入れました。次の読み直しで、この行は消えます。");
          }}
        >
          確かめた
        </button>
      )}
      {message !== "" && <p role="status">{message}</p>}
    </section>
  );
}

export default function MeetingConfirm(props: DraftViewProps) {
  const { task, group, response, busy, act, settle } = props;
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
      <ConfirmRecord {...props} />
    </>
  );
}
