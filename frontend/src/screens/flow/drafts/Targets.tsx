// 目標の案: ユニットと人ごとの表（名前の順。順位は出さない）。
import { CopyButton, DraftCard, type DraftViewProps } from "../draftParts";

const COUNT = new Intl.NumberFormat("ja-JP");

function cell(value: string): string {
  return /^\d+$/.test(value) ? COUNT.format(Number(value)) : value;
}

export default function Targets(props: DraftViewProps) {
  return props.group.drafts.map((draft) => {
    const text = draft.body_text;
    const [head = [], ...rows] = (text ?? "").split("\n").map((line) => line.split("\t"));
    return (
      <div key={draft.id}>
        <DraftCard {...props} draft={{ ...draft, body_text: null }} />
        {text !== null && (
          <>
            <p>
              直近 3 か月の月平均と、割った案です。数を直すときは、下のファイルか、コピーして貼った表で直してください。この画面からは保存しません。
            </p>
            <CopyButton text={text} label="表をコピー" />
            <div style={{ overflowX: "auto" }}>
              <table className="flow-table">
                <caption>{draft.title}</caption>
                <thead>
                  <tr>
                    {head.map((h) => (
                      <th key={h} scope="col">
                        {h}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {rows.map((row, i) => (
                    <tr key={`${String(i)}:${row[1] ?? ""}`}>
                      {row.map((value, j) => (
                        <td
                          key={head[j]}
                          style={{ whiteSpace: "nowrap", ...(/^\d+$/.test(value) ? { textAlign: "right" } : {}) }}
                        >
                          {cell(value)}
                        </td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}
      </div>
    );
  });
}
