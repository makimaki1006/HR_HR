// 4-4 入金の確かめ（J16d）。シートの照らしの下書きの上に、請求ごとの入金の印を置く。
// 印は HR_HR 側の記録に入れる（HubSpot・シートには書かない）。「まだ入っていない」で期日を過ぎた分だけが、
// 業務管理部と CS の「やること」に出る。印の無い分は未入金と扱わない。
import type { FlowPaymentRow } from "../../../generated/FlowPaymentRow";
import { formatDateTimeJst } from "../../job-copy/format";
import { OutLink } from "../../job-copy/Pressable";
import { DraftCard, safeHref, type DraftViewProps } from "../draftParts";

/** Rust の `records::PAYMENT_CHECK` と同じ種類名。 */
const PAYMENT_CHECK = "payment_check";
const MARK_LABEL: Record<string, string> = { paid: "確かめた", not_paid: "まだ入っていない" };

type Mark = (row: FlowPaymentRow, value: string) => void;

function Rows({
  rows,
  caption,
  busy,
  mark,
}: {
  rows: FlowPaymentRow[];
  caption: string;
  busy: boolean;
  mark: Mark | null;
}) {
  const sheet = rows.some((r) => r.sheet !== null);
  return (
    <table>
      <caption>{caption}</caption>
      <thead>
        <tr>
          <th scope="col">会社</th>
          <th scope="col">計上した日</th>
          <th scope="col">支払期日（仮）</th>
          <th scope="col">売上額</th>
          {sheet && <th scope="col">シートの照らし</th>}
          <th scope="col">印</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((r) => {
          const name = r.company === "" ? `取引 ${r.deal_id}` : r.company;
          const href = safeHref(r.hubspot_url);
          return (
            <tr key={r.deal_id}>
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
  );
}

export default function PaymentMarks(props: DraftViewProps) {
  const { group, response, busy, saveDealRecord } = props;
  const mark: Mark | null =
    response.viewer_is_owner && saveDealRecord !== undefined
      ? (row, value) => {
          void saveDealRecord(row.deal_id, PAYMENT_CHECK, value, row.mark);
        }
      : null;
  return (
    <>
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
              <Rows rows={open} caption={`入金を見る請求 ${String(open.length)} 件`} busy={busy} mark={mark} />
            )}
            {done.length > 0 && (
              <details>
                <summary>確かめた請求 {done.length} 件</summary>
                <Rows rows={done} caption="確かめた請求" busy={busy} mark={mark} />
              </details>
            )}
          </div>
        );
      })}
    </>
  );
}
