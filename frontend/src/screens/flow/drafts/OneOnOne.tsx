// 1on1 の材料: 先頭に説明、その下に名前を並べ、開いた人の分だけ中身と AI のまとめを出す（AI は開いたときに作る）。
import { useEffect, useState } from "react";
import { apiPost } from "../../../api/client";
import type { FlowAiNote } from "../../../generated/FlowAiNote";
import type { FlowAiRequest } from "../../../generated/FlowAiRequest";
import { DraftCard, type DraftViewProps } from "../draftParts";
import { errorText, formatCount } from "../flowModel";

/** これより多ければ、探す欄を出す。 */
const SEARCH_OVER = 12;
/** 作っている間に聞き直す間隔と回数（1 回の返事は最長 15 秒）。 */
const ASK_EVERY_MS = 5_000;
const ASK_TIMES = 20;

export default function OneOnOne(props: DraftViewProps) {
  const [word, setWord] = useState("");
  const [head, ...people] = props.group.drafts;
  const found = people.filter((d) => d.title.replace(/\s/g, "").includes(word.replace(/\s/g, "")));
  return (
    <>
      {head !== undefined && <DraftCard {...props} draft={head} />}
      {people.length > 0 && (
        <p>
          {people.length > SEARCH_OVER && (
            <>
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
            </>
          )}
          {formatCount(found.length)} 人。名前を押すと中身が開きます。
        </p>
      )}
      {found.map((d) => (
        <Person key={d.id} {...props} draft={d} />
      ))}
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
      {open && (
        <>
          <DraftCard {...props} draft={draft} />
          <AiNote taskKey={props.task.key} draftId={draft.id} />
        </>
      )}
    </details>
  );
}

/** 話すとよいこと（AI）。開いている間だけ、できるまで聞き直す。 */
function AiNote({ taskKey, draftId }: { taskKey: string; draftId: string }) {
  const [note, setNote] = useState<FlowAiNote | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const abort = new AbortController();
    let timer: number | undefined;
    const ask = async (left: number) => {
      const body: FlowAiRequest = { draft_id: draftId };
      const res = await apiPost<FlowAiNote>(`/api/flow/tasks/${encodeURIComponent(taskKey)}/draft/ai`, body, {
        timeoutMs: 30_000,
        signal: abort.signal,
      });
      if (abort.signal.aborted) return;
      if (!res.ok) {
        setError(errorText(res.error, "AI のまとめを読めませんでした。閉じて開き直してください。"));
        return;
      }
      setNote(res.data);
      if (res.data.state !== "making") return;
      if (left <= 1) setError("時間がかかっています。しばらくたってから、閉じて開き直してください。");
      else timer = window.setTimeout(() => void ask(left - 1), ASK_EVERY_MS);
    };
    void ask(ASK_TIMES);
    return () => {
      abort.abort();
      window.clearTimeout(timer);
    };
  }, [taskKey, draftId]);

  return (
    <section aria-live="polite" className="mb-4 ml-4">
      <h4>話すとよいこと（AI）</h4>
      {note !== null && note.lines.length > 0 && (
        <ul className="list-disc pl-6">
          {note.lines.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </ul>
      )}
      <p>{error ?? note?.text ?? "AI のまとめを確かめています"}</p>
    </section>
  );
}
