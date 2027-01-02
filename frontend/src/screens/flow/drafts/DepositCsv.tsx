// 口座の明細の CSV を選んで、HubSpot の債権管理の請求と照らす欄（J16d）。
// CSV も結果もどこにも残さない。HubSpot には書かない（着金済みへ移すのは人が HubSpot でする）。
import { useState } from "react";
import { ApiHttpError, apiUpload } from "../../../api/client";
import type { FlowBill } from "../../../generated/FlowBill";
import type { FlowDepositCheck } from "../../../generated/FlowDepositCheck";
import type { FlowDepositGroup } from "../../../generated/FlowDepositGroup";
import type { FlowDepositRow } from "../../../generated/FlowDepositRow";
import { OutLink } from "../../job-copy/Pressable";
import { safeHref } from "../draftParts";
import { formatCount } from "../flowModel";

/** Rust の `MAX_CSV_BYTES` と同じ。 */
const MAX_BYTES = 5 * 1024 * 1024;

const GROUPS: { group: FlowDepositGroup; title: string; open: boolean }[] = [
  { group: "to_move", title: "○ 入金がある請求。HubSpot を「着金済み」へ移す", open: true },
  { group: "review", title: "▲ 決めきれない入金。候補から人が確かめる", open: true },
  { group: "none", title: "？ 合う請求が見つからない入金", open: false },
  { group: "settled", title: "入金があり、HubSpot も着金済み", open: false },
];

function Bill({ bill }: { bill: FlowBill }) {
  const href = safeHref(bill.hubspot_url);
  return (
    <div>
      {href === null ? bill.company : <OutLink href={href} label={bill.company} name={`${bill.company}を HubSpot で開く`} />}
      <div>
        {bill.amount}・{bill.stage}・期日 {bill.due_on ?? "なし"}
        {bill.invoice_no !== null && `・番号 ${bill.invoice_no}`}
      </div>
      {bill.note !== "" && <div>{bill.note}</div>}
    </div>
  );
}

function Deposits({ rows }: { rows: FlowDepositRow[] }) {
  return (
    <table>
      <thead>
        <tr>
          <th scope="col">入金日</th>
          <th scope="col">振込人</th>
          <th scope="col">入金額</th>
          <th scope="col">照らし方</th>
          <th scope="col">HubSpot の請求</th>
        </tr>
      </thead>
      <tbody>
        {rows.map((r) => (
          <tr key={r.line}>
            <td>
              {r.on}
              <div>{r.line}</div>
            </td>
            <td>{r.payer}</td>
            <td>{r.amount}</td>
            <td>{r.reason}</td>
            <td>
              {r.bills.length === 0
                ? "なし"
                : r.bills.map((b, i) => <Bill key={`${String(i)}${b.hubspot_url}`} bill={b} />)}
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function DepositCsv({ busy }: { busy: boolean }) {
  const [result, setResult] = useState<FlowDepositCheck | null>(null);
  const [message, setMessage] = useState("");
  const [reading, setReading] = useState(false);

  async function read(file: File) {
    setResult(null);
    setMessage("");
    if (file.size > MAX_BYTES) {
      setMessage("CSV が大きすぎます（5MB まで）。期間を分けて選んでください。");
      return;
    }
    setReading(true);
    const res = await apiUpload<FlowDepositCheck>("/api/flow/payments/check", file, { timeoutMs: 120_000 });
    setReading(false);
    if (res.ok) {
      setResult(res.data);
      return;
    }
    const body = res.error instanceof ApiHttpError ? (res.error.body as { message?: unknown } | null | undefined) : null;
    setMessage(typeof body?.message === "string" ? body.message : "照らせませんでした。もう一度選んでください。");
  }

  return (
    <section className="flow-draft" aria-label="口座の明細の CSV で照らす">
      <h4>口座の明細の CSV で照らす</h4>
      <p>
        銀行や会計ソフトから出した入金の明細（CSV）を選ぶと、HubSpot の債権管理の請求と照らします。CSV も結果も HR_HR
        に残しません。HubSpot には書きません。画面を閉じると消えます。
      </p>
      <label>
        明細の CSV{" "}
        <input
          type="file"
          accept=".csv,.tsv,.txt,text/csv"
          disabled={busy || reading}
          onChange={(event) => {
            const file = event.target.files?.[0];
            event.target.value = "";
            if (file !== undefined) void read(file);
          }}
        />
      </label>
      {reading && <p role="status">HubSpot の請求と照らしています…</p>}
      {message !== "" && <p role="alert">{message}</p>}
      {result !== null && (
        <div>
          <p role="status">
            {result.from} 〜 {result.until} の入金 {formatCount(result.rows.length)} 件を照らしました。使った列: {result.columns}
          </p>
          {result.warnings.length > 0 && (
            <ul className="flow-warnings">
              {result.warnings.map((w) => <li key={w}>▲ {w}</li>)}
            </ul>
          )}
          {GROUPS.map(({ group, title, open }) => {
            const rows = result.rows.filter((r) => r.group === group);
            return rows.length === 0 ? null : (
              <details key={group} open={open}>
                <summary>
                  {title}（{formatCount(rows.length)} 件）
                </summary>
                <Deposits rows={rows} />
              </details>
            );
          })}
          <details open={result.late.length > 0 || result.late_hidden !== null}>
            <summary>
              期日を過ぎていて、この明細に入金が見つからない請求（
              {result.late_hidden === null ? `${formatCount(result.late.length)} 件` : "分かりません"}）
            </summary>
            {result.late_hidden !== null ? (
              <p>▲ {result.late_hidden}</p>
            ) : result.late.length === 0 ? (
              <p>ありません。</p>
            ) : (
              <>
                <p>入金が無いとは言い切れません。別の口座・別の名義・明細の外の日付も見てください。</p>
                <ul className="flow-ok-list">
                  {result.late.map((b) => (
                    <li key={b.hubspot_url}>
                      <Bill bill={b} />
                    </li>
                  ))}
                </ul>
              </>
            )}
          </details>
        </div>
      )}
    </section>
  );
}
