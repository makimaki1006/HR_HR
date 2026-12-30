// 6-2 掲載前の検査。求人ごとの指摘と、「掲載前の確認をした」の記録（HR_HR の記録。HubSpot には書かない）。
// 指摘が残っていても記録できる（最後に決めるのは CS）。
import { formatDateTimeJst } from "../../job-copy/format";
import { todayJst } from "../../crm/callResultModel";
import { DraftCard, type DraftViewProps } from "../draftParts";

/** Rust の `records::PREPUBLISH_OK` と同じ種類名（求人ごとに 1 つ）。 */
const PREPUBLISH_OK = "prepublish_ok";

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
      {group.drafts.map((draft) => {
        // 部品が付けた名前（listing-<求人の番号>）。求人の無いときの下書きには記録の欄を出さない
        const id = /^listing-(\d+)$/.exec(draft.id)?.[1];
        const record = response.records.find(
          (r) => r.kind === PREPUBLISH_OK && r.sub_id === id,
        );
        return (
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
            {id !== undefined && response.viewer_is_owner && (
              <p>
                {record === undefined ? (
                  <button
                    type="button"
                    className="jc-button"
                    aria-label={`掲載前の確認をした（${draft.title}）`}
                    disabled={busy}
                    onClick={() => void saveRecord(PREPUBLISH_OK, todayJst(), id)}
                  >
                    掲載前の確認をした
                  </button>
                ) : (
                  <>
                    確認済み: {record.value}（{record.by}・
                    {formatDateTimeJst(record.at)}）{" "}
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
                )}
              </p>
            )}
          </div>
        );
      })}
    </>
  );
}
