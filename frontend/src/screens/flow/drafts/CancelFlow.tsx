// 契約のキャンセルの流れ（J26〜J26g、D286）。相談と進み具合を出し、その行の人が入れる欄だけを置く。
import { DraftCard, type DraftViewProps } from "../draftParts";
import {
  BookingForm,
  CancelDay,
  DecisionForm,
  DOC_RETURNED,
  DOC_SENT,
  DOC_SKIPPED,
  KEPT,
  OK_HEAD,
  OK_MANAGER,
  REFUND_DUE,
  ReasonForm,
  RefundedForm,
} from "./cancelForms";

export default function CancelFlow(props: DraftViewProps) {
  const { task, group, response, busy, act, settle, saveRecord } = props;
  const form = { records: response.records, busy, save: saveRecord };
  const step = {
    J26: <DecisionForm {...form} kind={OK_MANAGER} />,
    J26b: <DecisionForm {...form} kind={OK_HEAD} />,
    J26c: (
      <>
        <p>解除合意書は HR_HR では作りません。作って送ったら、送った日を入れてください。</p>
        <CancelDay {...form} kind={DOC_SENT} label="合意書を送った日" />
        <CancelDay {...form} kind={REFUND_DUE} label="合意書に書いた返金日（あれば）" future />
        <details>
          <summary>合意書を出さないとき</summary>
          <ReasonForm {...form} kind={DOC_SKIPPED} />
        </details>
      </>
    ),
    J26d: (
      <>
        <CancelDay {...form} kind={DOC_RETURNED} label="合意書が返った日" />
        <CancelDay {...form} kind={DOC_SENT} label="合意書を送り直した日" />
        <details>
          <summary>合意書を出さないことになったとき</summary>
          <ReasonForm {...form} kind={DOC_SKIPPED} />
        </details>
      </>
    ),
    J26e: (
      <>
        <p>
          HubSpot の計上に、この契約と同じ会社・同じ契約開始日で、名前に「キャンセル」を入れた取引を作ります。できると、この行は消えます（最大で 1 時間ほど）。
        </p>
        <p>もう作ってあるのに消えないときや、どの契約の分か決まらないと出ているときは、この契約の分の取引を入れてください。</p>
        <BookingForm {...form} />
        {response.records.some((r) => r.kind === DOC_SKIPPED) && <ReasonForm {...form} kind={DOC_SKIPPED} />}
      </>
    ),
    J26f: <RefundedForm {...form} />,
    J26g: (
      <>
        <p>
          HubSpot の納品管理で解約済へ移すと、この行は消えます。掲載中の求人を止め、応募の対応も終わりにしてください。
        </p>
        <p>同じ契約を続けるときは、閉じずに理由を入れてください。</p>
        <ReasonForm {...form} kind={KEPT} />
      </>
    ),
  }[task.junction];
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
      {response.viewer_is_owner && step !== undefined && (
        <section className="flow-draft" aria-label="この段ですること">
          <h4>この段ですること</h4>
          {step}
        </section>
      )}
    </>
  );
}
