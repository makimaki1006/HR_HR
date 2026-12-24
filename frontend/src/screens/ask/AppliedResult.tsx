import { useState } from "react";
import type { AppliedAnswer } from "../../generated/AppliedAnswer";
import type { ContractState } from "../../generated/ContractState";
import { day, Notes, num, Out, PagedTable, stamp } from "./parts";

const LABEL: Record<ContractState, string> = {
  active: "契約中",
  expired: "満了日は過ぎたが契約中のステージ",
  ended: "契約が終わった先",
  unlinked: "契約に結び付いていない",
};

export function AppliedResult({ data }: { data: AppliedAnswer }) {
  const groups = data.groups.filter((g) => g.counts.some((c) => c.listings > 0));
  const [picked, setPicked] = useState<ContractState | null>(null);
  const contract = picked ?? groups[0]?.contract;
  const rows = data.rows.filter((r) => r.contract === contract);
  const last = data.windows.at(-1);
  return (
    <>
      <section className="ask-basis ask-basis-line">
        <h2>使った条件</h2>
        <ul>
          <li>
            期間: {data.windows
              .map((w) => (w.label.includes("/") ? w.label : `${w.label}（${day(w.from)}〜${day(w.to)}）`))
              .join("、")}
          </li>
          {data.conditions.map((c) => (
            <li key={c}>{c}</li>
          ))}
          <li>
            応募は {stamp(data.applications_at)} に HubSpot から読んだもの。求人・契約・担当は{" "}
            {stamp(data.listings_at)} 時点の一覧。
          </li>
        </ul>
      </section>
      {groups.length > 1 && (
        <div className="ask-tabs" role="group" aria-label="一覧に出す契約の状態">
          {groups.map((g) => (
            <button
              type="button"
              key={g.contract}
              aria-pressed={g.contract === contract}
              onClick={() => { setPicked(g.contract); }}
            >
              {LABEL[g.contract]}
            </button>
          ))}
        </div>
      )}
      {contract && rows.length > 0 && (
        <PagedTable
          key={contract}
          caption={`応募が来ている求人（${LABEL[contract]}）${num(rows.length)}件。応募の多い順`}
          rows={rows}
          head={
            <tr>
              <th scope="col">会社</th>
              <th scope="col">求人</th>
              <th scope="col">勤務地</th>
              <th scope="col">媒体</th>
              {data.windows.map((w) => (
                <th scope="col" key={w.label}>{w.label}</th>
              ))}
              <th scope="col">最後の応募</th>
              <th scope="col">担当</th>
              <th scope="col">受付のまま</th>
              <th scope="col">未対応案件</th>
            </tr>
          }
          render={(r) => (
            <tr key={r.id}>
              <td>
                {r.deal_url ? <Out href={r.deal_url}>{r.company}</Out> : r.company}
                {r.expires && <small>満了 {r.expires}</small>}
              </td>
              <td>
                <Out href={r.url}>{r.occupation ?? r.title ?? "（題名なし）"}</Out>
                {r.title && r.title !== r.occupation && <small>{r.title}</small>}
              </td>
              <td>{r.place ?? "—"}</td>
              <td>
                {r.media}
                <small>{r.publication ?? "状態不明"}</small>
              </td>
              {r.counts.map((n, i) => (
                <td className="ask-num" key={data.windows[i]?.label ?? i}>{num(n)}</td>
              ))}
              <td className="ask-num">{day(r.last)}</td>
              <td>{r.owner ?? "—"}</td>
              <td className="ask-num">{num(r.received)}</td>
              <td className="ask-num">{num(r.unhandled)}</td>
            </tr>
          )}
        />
      )}
      {groups.length > 0 && (
        <details className="ask-fold">
          <summary>契約の状態ごとの数</summary>
          <table className="ask-table ask-sum" aria-label="契約の状態ごとの数">
            <thead>
              <tr>
                <th scope="col">契約</th>
                {data.windows.map((w) => (
                  <th scope="col" key={w.label}>{w.label}の求人 / 応募 / 会社</th>
                ))}
                <th scope="col">応募受付のまま{last && `（${last.label}）`}</th>
                <th scope="col">コンサル側の未対応案件</th>
              </tr>
            </thead>
            <tbody>
              {groups.map((g) => {
                const c = g.counts.at(-1);
                return (
                  <tr key={g.contract}>
                    <th scope="row">{LABEL[g.contract]}</th>
                    {g.counts.map((n, i) => (
                      <td className="ask-num" key={data.windows[i]?.label ?? i}>
                        {num(n.listings)} / {num(n.applications)} /{" "}
                        {g.contract === "unlinked" ? "—" : num(n.companies)}
                      </td>
                    ))}
                    <td className="ask-num">{num(c?.received ?? 0)}</td>
                    <td className="ask-num">{num(c?.unhandled ?? 0)}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </details>
      )}
      <Notes items={data.notes} />
    </>
  );
}
