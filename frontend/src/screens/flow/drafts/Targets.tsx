// 目標の案: ユニットと人ごとの表（名前の順。順位は出さない）。
import { CopyButton, DraftCard, type DraftViewProps } from "../draftParts";

const COUNT = new Intl.NumberFormat("ja-JP");

function cell(value: string): string {
  return /^\d+$/.test(value) ? COUNT.format(Number(value)) : value;
}

/** 表の最後の列。画面では、狭い幅でも見えるように名前の下に出す（コピーする表では列のまま）。 */
const CHECK = "確かめる所";

export default function Targets(props: DraftViewProps) {
  return props.group.drafts.map((draft) => {
    const text = draft.body_text;
    const [all = [], ...rows] = (text ?? "").split("\n").map((line) => line.split("\t"));
    const check = all.indexOf(CHECK);
    const head = all.filter((h) => h !== CHECK);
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
                      {row.slice(0, head.length).map((value, j) => (
                        <td
                          key={head[j]}
                          style={{ whiteSpace: "nowrap", ...(/^\d+$/.test(value) ? { textAlign: "right" } : {}) }}
                        >
                          {cell(value)}
                          {j === 1 && check >= 0 && (row[check] ?? "") !== "" && (
                            <div
                              style={{
                                width: "clamp(9em, 22vw, 26em)",
                                whiteSpace: "normal",
                                fontSize: "0.85em",
                              }}
                            >
                              ▲ {row[check]}
                            </div>
                          )}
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
