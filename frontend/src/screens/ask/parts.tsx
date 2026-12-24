import { useState, type ReactNode } from "react";

const PAGE = 50;

export const num = (n: number) => n.toLocaleString("ja-JP");
export const day = (iso: string | null) =>
  iso ? `${String(Number(iso.slice(5, 7)))}/${String(Number(iso.slice(8, 10)))}` : "—";
export const stamp = (iso: string) => {
  const at = new Date(iso);
  return Number.isNaN(at.getTime())
    ? "—"
    : at.toLocaleString("ja-JP", {
        timeZone: "Asia/Tokyo",
        month: "numeric",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      });
};

export function Out({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a href={href} target="_blank" rel="noreferrer">
      {children}
    </a>
  );
}

/** 50 行ずつ出す表。 */
export function PagedTable<T>({
  caption,
  head,
  rows,
  render,
}: {
  caption: string;
  head: ReactNode;
  rows: T[];
  render: (row: T) => ReactNode;
}) {
  const [shown, setShown] = useState(PAGE);
  return (
    <>
      <div className="ask-table-wrap">
        <table className="ask-table">
          <caption>
            {caption}
            {rows.length > shown && `（${num(shown)}件まで表示）`}
          </caption>
          <thead>{head}</thead>
          <tbody>{rows.slice(0, shown).map(render)}</tbody>
        </table>
      </div>
      {rows.length > shown && (
        <button type="button" className="ask-more" onClick={() => { setShown(shown + 200); }}>
          続きを表示（残り {num(rows.length - shown)}件）
        </button>
      )}
    </>
  );
}

export function Notes({ items }: { items: string[] }) {
  return (
    <section className="ask-notes">
      <h2>数え方と、入っていないもの</h2>
      <ul>
        {items.map((n) => (
          <li key={n}>{n}</li>
        ))}
      </ul>
    </section>
  );
}
