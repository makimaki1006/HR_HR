// 契約のキャンセルの流れの入力欄（D286）。「やること」の下書き・案件の記録・案件の画面で同じものを使う。
// どれも HR_HR の記録に入れる（HubSpot には書かない）。形は Rust の `flow::records` と同じ JSON。
import { useState } from "react";
import type { FlowRecordValue } from "../../../generated/FlowRecordValue";
import { todayJst } from "../../crm/callResultModel";
import { formatDateTimeJst } from "../../job-copy/format";
import { parseDealId } from "../dealRecordsUrl";

export const REQUEST = "cancel_request";
export const OK_MANAGER = "cancel_ok_manager";
export const OK_HEAD = "cancel_ok_head";
export const DOC_SENT = "cancel_doc_sent";
export const DOC_RETURNED = "cancel_doc_returned";
export const DOC_SKIPPED = "cancel_doc_skipped";
export const BOOKING = "cancel_booking";
export const KEPT = "cancel_kept";
export const REFUND_DUE = "cancel_refund_due";
export const REFUNDED = "cancel_refunded";

export interface CancelRequest {
  reason: string;
  refund: boolean;
  amount: number | null;
  asked_on: string;
  wish: string;
}

interface FormProps {
  records: readonly FlowRecordValue[];
  busy: boolean;
  save: (kind: string, value: string) => Promise<boolean>;
}

const find = (records: readonly FlowRecordValue[], kind: string) =>
  records.find((r) => r.kind === kind && r.sub_id === "");

function parse(value: string | undefined): unknown {
  if (value === undefined || value === "") return null;
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

export const yen = (amount: number) => `${amount.toLocaleString("ja-JP")} 円`;

export function requestText(q: CancelRequest): string {
  const money = q.refund && q.amount !== null ? `返金あり ${yen(q.amount)}` : "返金なし";
  const wish = q.wish === "" ? "" : `・希望: ${q.wish}`;
  return `申し出 ${q.asked_on}・${money}・理由: ${q.reason}${wish}`;
}

/** キャンセルの記録の値を人が読む形にする。読めなければ null。 */
export function cancelValueText(input: string, value: string): string | null {
  if (input === "cancel_request") {
    const q = parse(value) as CancelRequest | null;
    return q && requestText(q);
  }
  if (input === "cancel_decision") {
    const d = parse(value) as { decision: string; note: string } | null;
    if (d === null) return null;
    return `${d.decision === "approve" ? "承認" : "見送り"}${d.note === "" ? "" : `・${d.note}`}`;
  }
  if (input === "cancel_refunded") {
    const r = parse(value) as { on: string; how: string } | null;
    return r && `${r.how === "offset" ? "相殺した" : "返金した"}（${r.on}）`;
  }
  return null;
}

/** 相談を入れる・直す・取り消す。 */
export function RequestForm({ records, busy, save }: FormProps) {
  const current = find(records, REQUEST);
  const now = parse(current?.value) as CancelRequest | null;
  const [reason, setReason] = useState(now?.reason ?? "");
  const [refund, setRefund] = useState<boolean | null>(now?.refund ?? null);
  const [amount, setAmount] = useState(now?.amount == null ? "" : String(now.amount));
  const [askedOn, setAskedOn] = useState(now?.asked_on ?? "");
  const [wish, setWish] = useState(now?.wish ?? "");
  const [message, setMessage] = useState("");
  const digits = amount.normalize("NFKC").replace(/[,、\s円]/g, "");
  const money = /^\d{1,12}$/.test(digits) ? Number(digits) : 0;
  const ready =
    reason.trim() !== "" && refund !== null && askedOn !== "" && (!refund || money > 0);

  async function submit() {
    const value: CancelRequest = {
      reason: reason.trim(),
      refund: refund === true,
      amount: refund === true ? money : null,
      asked_on: askedOn,
      wish: wish.trim(),
    };
    const ok = await save(REQUEST, JSON.stringify(value));
    setMessage(ok ? "相談を入れました。CS マネージャーの「やること」に出ます（最大 15 分）。" : "");
  }

  return (
    <div className="flow-cancel-form">
      {current !== undefined && (
        <p>
          入れた人: {current.by}・{formatDateTimeJst(current.at)}
        </p>
      )}
      <label>
        理由
        <textarea
          value={reason}
          maxLength={500}
          rows={2}
          disabled={busy}
          onChange={(event) => {
            setReason(event.target.value);
          }}
        />
      </label>
      <fieldset disabled={busy}>
        <legend>返金</legend>
        {[false, true].map((v) => (
          <label key={String(v)}>
            <input
              type="radio"
              checked={refund === v}
              onChange={() => {
                setRefund(v);
              }}
            />
            {v ? "あり" : "なし"}
          </label>
        ))}
        {refund === true && (
          <label>
            返金の額（円）
            <input
              type="text"
              inputMode="numeric"
              value={amount}
              onChange={(event) => {
                setAmount(event.target.value);
              }}
            />
          </label>
        )}
      </fieldset>
      <label>
        お客様の申し出の日
        <input
          type="date"
          value={askedOn}
          max={todayJst()}
          disabled={busy}
          onChange={(event) => {
            setAskedOn(event.target.value);
          }}
        />
      </label>
      <label>
        お客様の希望（無ければ空）
        <textarea
          value={wish}
          maxLength={500}
          rows={2}
          disabled={busy}
          onChange={(event) => {
            setWish(event.target.value);
          }}
        />
      </label>
      <p>
        <button
          type="button"
          className="jc-button"
          disabled={busy || !ready}
          onClick={() => void submit()}
        >
          {current === undefined ? "相談を入れる" : "相談を直す"}
        </button>{" "}
        {current !== undefined && (
          <button
            type="button"
            className="jc-button"
            disabled={busy}
            onClick={() => {
              void save(REQUEST, "").then((ok) => {
                setMessage(ok ? "相談を取り消しました。止めていた「やること」が戻ります。" : "");
              });
            }}
          >
            相談を取り消す
          </button>
        )}
      </p>
      {current !== undefined && (
        <p>申し出の日・返金の有無・額を直すと、承認はやり直しになります。</p>
      )}
      {message !== "" && <p role="status">{message}</p>}
    </div>
  );
}

/** 相談への答え（承認・見送り）。 */
export function DecisionForm({ records, busy, save, kind }: FormProps & { kind: string }) {
  const request = parse(find(records, REQUEST)?.value) as CancelRequest | null;
  const current = find(records, kind);
  const [note, setNote] = useState("");
  const [message, setMessage] = useState("");
  const who = kind === OK_HEAD ? "事業部長" : "CS マネージャー";
  if (request === null) return <p>キャンセルの相談が入っていません。</p>;
  const send = async (decision: "approve" | "decline") => {
    const ok = await save(
      kind,
      JSON.stringify({
        decision,
        note: note.trim(),
        asked_on: request.asked_on,
        refund: request.refund,
        amount: request.amount,
      }),
    );
    setMessage(!ok ? "" : decision === "approve" ? "承認を入れました。" : "見送りを入れました。止めていた「やること」が戻ります。");
  };
  return (
    <div className="flow-cancel-form">
      <p>{requestText(request)}</p>
      {kind === OK_HEAD && !request.refund && <p>返金が無いので、事業部長の承認は要りません。</p>}
      <label>
        ひとこと（無ければ空）
        <textarea
          value={note}
          maxLength={500}
          rows={2}
          disabled={busy}
          onChange={(event) => {
            setNote(event.target.value);
          }}
        />
      </label>
      <p>
        <button type="button" className="jc-button" disabled={busy} onClick={() => void send("approve")}>
          {who}として承認する
        </button>{" "}
        <button type="button" className="jc-button" disabled={busy} onClick={() => void send("decline")}>
          見送る（契約を続ける）
        </button>{" "}
        {current !== undefined && (
          <button
            type="button"
            className="jc-button"
            disabled={busy}
            onClick={() => {
              void save(kind, "").then((ok) => {
                setMessage(ok ? "答えを取り消しました。" : "");
              });
            }}
          >
            {who}の答えを取り消す
          </button>
        )}
      </p>
      {message !== "" && <p role="status">{message}</p>}
    </div>
  );
}

/** 日付の記録 1 つ（合意書を送った日・返った日・返金日）。 */
export function CancelDay({
  records,
  busy,
  save,
  kind,
  label,
  future = false,
}: FormProps & { kind: string; label: string; future?: boolean }) {
  const current = find(records, kind);
  const [on, setOn] = useState(current?.value ?? (future ? "" : todayJst()));
  const [message, setMessage] = useState("");
  return (
    <p className="flow-cancel-day">
      <label>
        {label}{" "}
        <input
          type="date"
          value={on}
          disabled={busy}
          {...(future ? {} : { max: todayJst() })}
          onChange={(event) => {
            setOn(event.target.value);
          }}
        />
      </label>{" "}
      <button
        type="button"
        className="jc-button"
        aria-label={`${label}を入れる`}
        disabled={busy || on === ""}
        onClick={() => {
          void save(kind, on).then((ok) => {
            setMessage(ok ? "入れました。" : "");
          });
        }}
      >
        入れる
      </button>{" "}
      {current !== undefined && (
        <button
          type="button"
          className="jc-button"
          aria-label={`${label}を取り消す`}
          disabled={busy}
          onClick={() => {
            void save(kind, "").then((ok) => {
              setMessage(ok ? "取り消しました。" : "");
            });
          }}
        >
          取り消す
        </button>
      )}
      {message !== "" && <span role="status">{message}</span>}
    </p>
  );
}

/** 返金したか、相殺したか。 */
export function RefundedForm({ records, busy, save }: FormProps) {
  const current = find(records, REFUNDED);
  const now = parse(current?.value) as { on: string; how: string } | null;
  const [on, setOn] = useState(now?.on ?? todayJst());
  const [message, setMessage] = useState("");
  const send = async (value: string, done: string) => {
    setMessage((await save(REFUNDED, value)) ? done : "");
  };
  return (
    <p className="flow-cancel-day">
      <label>
        返金・相殺をした日{" "}
        <input
          type="date"
          value={on}
          max={todayJst()}
          disabled={busy}
          onChange={(event) => {
            setOn(event.target.value);
          }}
        />
      </label>{" "}
      {(["refunded", "offset"] as const).map((how) => (
        <button
          key={how}
          type="button"
          className="jc-button"
          disabled={busy || on === ""}
          onClick={() => void send(JSON.stringify({ on, how }), "入れました。")}
        >
          {how === "refunded" ? "返金した" : "相殺した"}
        </button>
      ))}{" "}
      {current !== undefined && (
        <button
          type="button"
          className="jc-button"
          disabled={busy}
          onClick={() => void send("", "取り消しました。")}
        >
          返金・相殺の記録を取り消す
        </button>
      )}
      {message !== "" && <span role="status">{message}</span>}
    </p>
  );
}

/** 理由を入れて決める記録（合意書を出さない・納品管理を閉じない）。 */
const REASONS = {
  [DOC_SKIPPED]: {
    name: "合意書は出さない",
    label: "合意書を出さない理由",
    done: "入れました。次は計上の行が出ます（最大 15 分）。",
    undone: "取り消しました。合意書の行に戻ります。",
  },
  [KEPT]: {
    name: "閉じない（続きの契約がある）",
    label: "閉じない理由（続きの契約など）",
    done: "入れました。この行は消え、止めていた「やること」が戻ります（最大 15 分）。",
    undone: "取り消しました。",
  },
};
export type ReasonKind = keyof typeof REASONS;

export function ReasonForm({ records, busy, save, kind }: FormProps & { kind: ReasonKind }) {
  const text = REASONS[kind];
  const current = find(records, kind);
  const [reason, setReason] = useState(current?.value ?? "");
  const [message, setMessage] = useState("");
  const send = async (value: string, done: string) => {
    setMessage((await save(kind, value)) ? done : "");
  };
  return (
    <div className="flow-cancel-form">
      {current !== undefined && (
        <p>
          {text.name}: {current.value}（{current.by}・{formatDateTimeJst(current.at)}）
        </p>
      )}
      <label>
        {text.label}
        <textarea
          value={reason}
          maxLength={500}
          rows={2}
          disabled={busy}
          onChange={(event) => {
            setReason(event.target.value);
          }}
        />
      </label>
      <p>
        <button
          type="button"
          className="jc-button"
          disabled={busy || reason.trim() === "" || reason.trim() === current?.value}
          onClick={() => void send(reason.trim(), text.done)}
        >
          {text.name}
        </button>{" "}
        {current !== undefined && (
          <button
            type="button"
            className="jc-button"
            disabled={busy}
            onClick={() => void send("", text.undone)}
          >
            「{text.name}」を取り消す
          </button>
        )}
      </p>
      {message !== "" && <p role="status">{message}</p>}
    </div>
  );
}

/** この契約の分と確かめた、計上のキャンセルの取引（番号か HubSpot の URL。2 件以上は空白か読点で区切る）。 */
export function BookingForm({ records, busy, save }: FormProps) {
  const current = find(records, BOOKING);
  const [text, setText] = useState(current?.value.replaceAll(",", " ") ?? "");
  const [message, setMessage] = useState("");
  const parts = text.split(/[\s,、]+/).filter((p) => p !== "");
  const ids = parts.map(parseDealId).filter((id) => id !== null);
  const value = [...new Set(ids)].join(",");
  const send = async (next: string, done: string) => {
    setMessage((await save(BOOKING, next)) ? done : "");
  };
  return (
    <div className="flow-cancel-form">
      <label>
        この契約のキャンセルの計上（取引の番号か HubSpot の URL。2 件以上は空白で区切る）
        <input
          type="text"
          value={text}
          disabled={busy}
          onChange={(event) => {
            setText(event.target.value);
          }}
        />
      </label>
      <p>
        <button
          type="button"
          className="jc-button"
          disabled={busy || value === "" || ids.length !== parts.length || value === current?.value}
          onClick={() => void send(value, "入れました。番号が全部見つかれば、次の更新（最大 15 分）で先へ進みます。")}
        >
          この契約の分として入れる
        </button>{" "}
        {current !== undefined && (
          <button
            type="button"
            className="jc-button"
            disabled={busy}
            onClick={() => void send("", "取り消しました。")}
          >
            入れた計上を取り消す
          </button>
        )}
      </p>
      {ids.length !== parts.length && <p>取引の番号と分からないものがあります。</p>}
      {message !== "" && <p role="status">{message}</p>}
    </div>
  );
}
