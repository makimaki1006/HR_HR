// 6-2 掲載前の検査。求人ごとの指摘と、「掲載前の確認をした」の記録（HR_HR の記録。HubSpot には書かない）。
// 指摘が残っていても記録できる（最後に決めるのは CS）。
import type { FlowDraft } from "../../../generated/FlowDraft";
import { formatDateTimeJst } from "../../job-copy/format";
import { todayJst } from "../../crm/callResultModel";
import { DraftCard, type DraftViewProps } from "../draftParts";

/** Rust の `records::PREPUBLISH_OK` と同じ種類名（求人ごとに 1 つ）。 */
const PREPUBLISH_OK = "prepublish_ok";

/** 部品が付けた名前（listing-<求人の番号>）から求人の番号を読む。求人の無いときの下書きは null。 */
function listingOf(draft: FlowDraft): string | null {
  return /^listing-(\d+)$/.exec(draft.id)?.[1] ?? null;
}

/** 求人 1 件の「掲載前の確認をした」。担当でない人・求人の無い下書きには出さない。 */
function OkButton({
  draft,
  response,
  busy,
  saveRecord,
}: Pick<DraftViewProps, "response" | "busy" | "saveRecord"> & { draft: FlowDraft }) {
  const id = listingOf(draft);
  if (id === null || !response.viewer_is_owner) return null;
  const record = response.records.find((r) => r.kind === PREPUBLISH_OK && r.sub_id === id);
  if (record === undefined) {
    return (
      <button
        type="button"
        className="jc-button"
        aria-label={`掲載前の確認をした（${draft.title}）`}
        disabled={busy}
        onClick={() => void saveRecord(PREPUBLISH_OK, todayJst(), id)}
      >
        掲載前の確認をした
      </button>
    );
  }
  return (
    <>
      確認済み: {record.value}（{record.by}・{formatDateTimeJst(record.at)}）{" "}
      <button
        type="button"
        className="jc-button"
        aria-label={`確認を取り消す（${draft.title}）`}
        disabled={busy}
        onClick={() => void saveRecord(PREPUBLISH_OK, "", id)}
      >
        確認を取り消す
      </button>
    </>
  );
}

/** 下書きの上に、求人ごとの押す所だけを並べる。 */
export function PrepublishTop({ group, ...rest }: DraftViewProps) {
  const drafts = group.drafts.filter((draft) => listingOf(draft) !== null);
  if (!rest.response.viewer_is_owner || drafts.length === 0) return null;
  return (
    <section className="flow-draft" aria-label="掲載前の確認を記録する">
      <ul className="flow-ok-list">
        {drafts.map((draft) => (
          <li key={draft.id}>
            <span>{draft.title}</span>
            <OkButton draft={draft} {...rest} />
          </li>
        ))}
      </ul>
    </section>
  );
}

export default function PrepublishCheck({
  task,
  group,
  response,
  busy,
  act,
  settle,
  saveRecord,
}: DraftViewProps) {
  return (
    <>
      {group.drafts.map((draft) => (
        <div key={draft.id}>
          <DraftCard
            draft={draft}
            task={task}
            group={group}
            response={response}
            busy={busy}
            act={act}
            settle={settle}
          />
          <p>
            <OkButton draft={draft} response={response} busy={busy} saveRecord={saveRecord} />
          </p>
        </div>
      ))}
    </>
  );
}
