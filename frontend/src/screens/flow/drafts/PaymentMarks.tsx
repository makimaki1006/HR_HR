// 4-4 入金の確かめ（J16d）。シートの照らしの下書きの上に、請求ごとの入金の印を置く。
// 印は HR_HR 側の記録に入れる（HubSpot・シートには書かない）。「まだ入っていない」で期日を過ぎた分だけが、
// 業務管理部と CS の「やること」に出る。印の無い分は未入金と扱わない。
import { useState } from "react";
import type { FlowPaymentRow } from "../../../generated/FlowPaymentRow";
import { formatDateTimeJst } from "../../job-copy/format";
import { OutLink } from "../../job-copy/Pressable";
import { formatCount } from "../flowModel";
import { DepositCsv } from "./DepositCsv";
import { DraftCard, safeHref, type DraftViewProps, type PaymentMark } from "../draftParts";

/** Rust の `records::PAYMENT_CHECK` と同じ種類名。 */
const PAYMENT_CHECK = "payment_check";
const MARK_LABEL: Record<string, string> = { paid: "確かめた", not_paid: "まだ入っていない" };

/** 1 回にまとめて入れられる数（Rust の `MAX_MARKS` と同じ）。 */
const MAX_MARKS = 200;

type Mark = (row: FlowPaymentRow, value: string) => void;
type Bulk = (rows: FlowPaymentRow[], value: string) => void;

const nameOf = (r: FlowPaymentRow) => (r.company === "" ? `取引 ${r.deal_id}` : r.company);

function Rows({
  rows,
  caption,
  busy,
  mark,
  bulk,
  to,
}: {
  rows: FlowPaymentRow[];
  caption: string;
  busy: boolean;
  mark: Mark | null;
  bulk: Bulk | null;
  /** 選んでまとめて入れる印（"" なら取り消し）。 */
  to: "paid" | "";
}) {
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const sheet = rows.some((r) => r.sheet !== null);
  // もうその印の請求は選べない（シートと食い違う「確かめた」が、入金を見る一覧にも並ぶため）
  const pickable = rows.filter((r) => r.mark !== to);
  const chosen = pickable.filter((r) => picked.has(r.deal_id));
  const all = pickable.slice(0, MAX_MARKS);
  const allChosen = all.length > 0 && all.every((r) => picked.has(r.deal_id));
  return (
    <>
    {bulk !== null && pickable.length > 0 && (
      <p>
        <label>
          <input
            type="checkbox"
            checked={allChosen}
            disabled={busy}
            onChange={() => {
              setPicked(new Set(allChosen ? [] : all.map((r) => r.deal_id)));
            }}
          />{" "}
          {pickable.length > MAX_MARKS ? `上から ${String(MAX_MARKS)} 件を選ぶ` : "全部選ぶ"}
        </label>{" "}
        <button
          type="button"
          className="jc-button"
          disabled={busy || chosen.length === 0 || chosen.length > MAX_MARKS}
          onClick={() => {
            bulk(chosen, to);
            setPicked(new Set());
          }}
        >
          {to === ""
            ? `選んだ ${formatCount(chosen.length)} 件の印を取り消す`
            : `選んだ ${formatCount(chosen.length)} 件を「確かめた」にする`}
        </button>
        {chosen.length > MAX_MARKS && ` 1 回に ${String(MAX_MARKS)} 件までです。`}
      </p>
    )}
    <table>
      <caption>{caption}</caption>
      <thead>
        <tr>
          {bulk !== null && <th scope="col">選ぶ</th>}
          <th scope="col">会社</th>
          <th scope="col">計上した日</th>
          <th scope="col">支払期日（仮）</th>
          <th scope="col">売上額</th>
          {sheet && <th scope="col">HubSpot・シートの照らし</th>}
          <th scope="col">印</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((r) => {
          const name = nameOf(r);
          const href = safeHref(r.hubspot_url);
          return (
            <tr key={r.deal_id}>
              {bulk !== null && (
                <td>
                  <input
                    type="checkbox"
                    aria-label={`${name}（${r.deal_id}）を選ぶ`}
                    checked={r.mark !== to && picked.has(r.deal_id)}
                    disabled={busy || r.mark === to}
                    onChange={() => {
                      const next = new Set(picked);
                      if (!next.delete(r.deal_id)) next.add(r.deal_id);
                      setPicked(next);
                    }}
                  />
                </td>
              )}
              <td>
                {href === null ? name : <OutLink href={href} label={name} name={`${name}を HubSpot で開く`} />}
                {r.plan !== "" && <div>{r.plan}</div>}
              </td>
              <td>{r.booked_on ?? "（読めません）"}</td>
              <td>
                {r.due_on ?? "（数えられません）"}
                {r.overdue && (r.mark !== "paid" || r.conflict) && <div>▲ 過ぎています</div>}
              </td>
              <td>{r.amount ?? "（読めません）"}</td>
              {sheet && (
                <td>
                  {r.sheet}
                  {r.conflict && <div>▲ 印と食い違っています</div>}
                </td>
              )}
              <td>
                {r.mark !== "" && (
                  <div>
                    {MARK_LABEL[r.mark] ?? r.mark}（{r.mark_by}・{formatDateTimeJst(r.mark_at)}）
                  </div>
                )}
                {mark !== null && (
                  <>
                    {Object.entries(MARK_LABEL)
                      .filter(([value]) => value !== r.mark)
                      .map(([value, label]) => (
                        <button
                          key={value}
                          type="button"
                          className="jc-button"
                          aria-label={`${name}（${r.deal_id}）を「${label}」にする`}
                          disabled={busy}
                          onClick={() => {
                            mark(r, value);
                          }}
                        >
                          {label}
                        </button>
                      ))}
                    {r.mark !== "" && (
                      <button
                        type="button"
                        className="jc-button"
                        aria-label={`${name}（${r.deal_id}）の印を取り消す`}
                        disabled={busy}
                        onClick={() => {
                          mark(r, "");
                        }}
                      >
                        取り消す
                      </button>
                    )}
                  </>
                )}
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
    </>
  );
}

export default function PaymentMarks(props: DraftViewProps) {
  const { group, response, busy, saveDealRecord, savePaymentMarks } = props;
  // 直前にまとめて入れた印。元の印に戻すため
  const [last, setLast] = useState<{ text: string; undo: PaymentMark[] } | null>(null);
  const mark: Mark | null =
    response.viewer_is_owner && saveDealRecord !== undefined
      ? (row, value) => {
          void saveDealRecord(row.deal_id, PAYMENT_CHECK, value, row.mark);
        }
      : null;
  const bulk: Bulk | null =
    response.viewer_is_owner && savePaymentMarks !== undefined
      ? (rows, value) => {
          setLast(null);
          void savePaymentMarks(
            rows.map((r) => ({ deal_id: r.deal_id, value, base: r.mark })),
          ).then((res) => {
            if (res === null || res.saved.length === 0) return;
            const n = formatCount(res.saved.length);
            setLast({
              text: value === "" ? `${n} 件の印を取り消しました。` : `${n} 件を「確かめた」にしました。`,
              undo: rows
                .filter((r) => res.saved.includes(r.deal_id))
                .map((r) => ({ deal_id: r.deal_id, value: r.mark, base: value })),
            });
          });
        }
      : null;
  return (
    <>
      {last !== null && (
        <p role="status">
          {last.text}{" "}
          <button
            type="button"
            className="jc-button"
            disabled={busy}
            onClick={() => {
              setLast(null);
              void savePaymentMarks?.(last.undo).then((res) => {
                // 失敗したら、もう一度押せるように残す
                if (res === null) setLast(last);
              });
            }}
          >
            この {formatCount(last.undo.length)} 件を元に戻す
          </button>
        </p>
      )}
      {group.drafts.map((draft) => {
        const rows = draft.payments ?? [];
        // 確かめた分は畳む。食い違いは、確かめた分でも先頭に残す
        const done = rows.filter((r) => r.mark === "paid" && !r.conflict);
        const open = rows.filter((r) => !done.includes(r));
        return (
          <div key={draft.id}>
            <DraftCard draft={draft} {...props} />
            {draft.payments !== undefined && open.length === 0 && (
              <p>印を付ける請求はありません。</p>
            )}
            {open.length > 0 && (
              <Rows rows={open} caption={`入金を見る請求 ${formatCount(open.length)} 件`} busy={busy} mark={mark} bulk={bulk} to="paid" />
            )}
            {done.length > 0 && (
              <details>
                <summary>確かめた請求 {formatCount(done.length)} 件</summary>
                <Rows rows={done} caption="確かめた請求" busy={busy} mark={mark} bulk={bulk} to="" />
              </details>
            )}
          </div>
        );
      })}
      {response.viewer_is_owner && <DepositCsv busy={busy} />}
    </>
  );
}
