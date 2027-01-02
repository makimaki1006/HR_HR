// 1on1 の材料: 先頭に説明、その下に 1 人 1 枚。人が多いとき（仮の 1 チーム）は、名前だけを並べて開いた人の分を出す。
import { useState } from "react";
import { DraftCard, type DraftViewProps } from "../draftParts";
import { formatCount } from "../flowModel";

/** これより多ければ、名前だけを並べる。 */
const FOLD_OVER = 12;

export default function OneOnOne(props: DraftViewProps) {
  const [word, setWord] = useState("");
  const [head, ...people] = props.group.drafts;
  const fold = people.length > FOLD_OVER;
  const found = people.filter((d) => d.title.replace(/\s/g, "").includes(word.replace(/\s/g, "")));
  return (
    <>
      {head !== undefined && <DraftCard {...props} draft={head} />}
      {!fold && people.map((d) => <DraftCard key={d.id} {...props} draft={d} />)}
      {fold && (
        <>
          <p>
            <label>
              名前かチームで探す{" "}
              <input
                type="search"
                className="rounded border border-slate-500 px-2 py-1"
                value={word}
                onChange={(e) => {
                  setWord(e.currentTarget.value);
                }}
              />
            </label>{" "}
            {formatCount(found.length)} 人。名前を押すと中身が開きます。
          </p>
          {found.map((d) => (
            <Person key={d.id} {...props} draft={d} />
          ))}
        </>
      )}
    </>
  );
}

/** 1 人分。開いたときだけ中身を作る。 */
function Person({ draft, ...props }: DraftViewProps & { draft: DraftViewProps["group"]["drafts"][number] }) {
  const [open, setOpen] = useState(false);
  return (
    <details
      onToggle={(e) => {
        setOpen(e.currentTarget.open);
      }}
    >
      <summary>{draft.title}</summary>
      {open && <DraftCard {...props} draft={draft} />}
    </details>
  );
}
