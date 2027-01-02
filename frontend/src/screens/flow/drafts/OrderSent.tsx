// 2-6 申込書の準備（J10）・6-5 申込書の返事の確かめ（J10c）・申込書が返ってきた（J13）。
// 下書きは共通の見せ方で出し、その下に「申込書を送った日」「申込書が返った日」を入れる欄を置く。
// どちらも HR_HR 側の記録に入れる（HubSpot には書かない）。送って 2 営業日返事が無ければ J10c、
// 返った日を入れれば J13 が出る。
import { useState, type ReactNode } from "react";
import { formatDateTimeJst } from "../../job-copy/format";
import { DraftCard, OWNER_ONLY, type DraftViewProps } from "../draftParts";
import { OrderPdfPanel } from "./OrderPdf";

interface Field {
  /** Rust の `records` の種類名（取引に 1 つなので sub_id は空）。 */
  kind: string;
  /** 「送った日」「返った日」。 */
  day: string;
  title: string;
  note: string;
}

const SENT: Field = {
  kind: "order_sent",
  day: "送った日",
  title: "申込書を送った日を入れる",
  note: "申込書を送ったら、送った日を入れてください（HR_HR の記録。HubSpot には書きません）。2 営業日たっても返事が無ければ、確かめの「やること」が出ます。",
};
const RETURNED: Field = {
  kind: "order_returned",
  day: "返った日",
  title: "申込書が返った日を入れる",
  note: "申込書が締結されて返ってきたら、返った日を入れてください（HR_HR の記録。HubSpot には書きません）。業務管理部に、申込書を確かめる「やること」が出ます。取り消すと元に戻ります。",
};

/** 日本時間の今日（YYYY-MM-DD）。 */
function todayJst(now: Date = new Date()): string {
  return new Date(now.getTime() + 9 * 3600 * 1000).toISOString().slice(0, 10);
}

function DayRecord({
  field,
  response,
  busy,
  saveRecord,
}: Pick<DraftViewProps, "response" | "busy" | "saveRecord"> & { field: Field }) {
  const [date, setDate] = useState(todayJst());
  const [message, setMessage] = useState("");
  const current = response.records.find((r) => r.kind === field.kind && r.sub_id === "");

  async function save(value: string, done: string) {
    if (value !== "" && !/^\d{4}-\d{2}-\d{2}$/.test(value)) {
      setMessage(`${field.day}を日付の形で入れてください。`);
      return;
    }
    const saved = await saveRecord(field.kind, value);
    setMessage(saved ? done : "");
  }

  return (
    <section className="flow-draft" aria-label={field.title}>
      <h4>{field.title}</h4>
      <p>{field.note}</p>
      {current !== undefined && (
        <p>
          いまの記録: {current.value}（{current.by}・{formatDateTimeJst(current.at)}）
        </p>
      )}
      <label>
        {field.day}
        <input
          type="date"
          value={date}
          max={todayJst()}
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
          void save(date, `${field.day}を入れました。`);
        }}
      >
        {field.day}を記録する
      </button>
      {current !== undefined && (
        <button
          type="button"
          className="jc-button"
          aria-label={field === SENT ? undefined : `${field.day}の記録を取り消す`}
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
  );
}

function OrderDays({ fields, children, ...props }: DraftViewProps & { fields: Field[]; children?: ReactNode }) {
  return (
    <>
      {props.group.drafts.map((draft) => (
        <DraftCard key={draft.id} draft={draft} {...props} />
      ))}
      {props.group.hidden_drafts > 0 && <p className="flow-off">{OWNER_ONLY}</p>}
      {/* 記録を入れられるのは担当と管理者だけ（共通の口が断る）。ほかの人には欄を出さない */}
      {props.response.viewer_is_owner && children}
      {props.response.viewer_is_owner &&
        fields.map((field) => <DayRecord key={field.kind} field={field} {...props} />)}
    </>
  );
}

/** 申込書の準備・返事の確かめ: 送った日と返った日。 */
export default function OrderSent(props: DraftViewProps) {
  return <OrderDays fields={[SENT, RETURNED]} {...props} />;
}

/** 申込書が返ってきた: PDF を選んで照らす欄と、返った日（直す・取り消す）。 */
export function OrderReturned(props: DraftViewProps) {
  return (
    <OrderDays fields={[RETURNED]} {...props}>
      <OrderPdfPanel {...props} />
    </OrderDays>
  );
}
