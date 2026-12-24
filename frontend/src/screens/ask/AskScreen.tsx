// /app/ask: 日本語の質問に答える。質問を読み取り（/api/ask/read）、条件から数える（/api/ask/answer）。
// テスターにだけ返る。読み取りのみ。
import { useEffect, useRef, useState } from "react";
import { ApiHttpError, apiPost, AuthRequiredError, type ApiError } from "../../api/client";
import type { AskAnswerResponse } from "../../generated/AskAnswerResponse";
import type { AskQuery } from "../../generated/AskQuery";
import type { AskReadResponse } from "../../generated/AskReadResponse";
import { runWhenDue } from "../../shared/preparingRetry";
import { AppliedResult } from "./AppliedResult";
import { SimilarResult } from "./SimilarResult";

const TIMEOUT_MS = 100_000;
const PREPARING_RETRY_MS = 15_000;
const EXAMPLES = [
  "応募が来ている求人は？",
  "先週、応募が来た事務の求人は？",
  "私の担当で、直近14日に応募が来た求人は？",
  "（取引の URL）に近い顧客・職種の応募獲得実績は？",
];

type Phase = "idle" | "reading" | "counting" | "done";

export function errorText(error: ApiError): string {
  if (error instanceof AuthRequiredError) return "ログインが切れています。開き直してログインしてください。";
  if (error instanceof ApiHttpError) {
    const body = error.body as { code?: unknown } | null;
    switch (body?.code) {
      case "consulting_tester_only":
        return "この画面は、いまは決まった人だけが使えます。";
      case "ask_read_failed":
        return "質問を読み取れませんでした。もう一度押すか、言い方を変えてみてください。";
      case "ask_ai_unreachable":
        return "質問を読み取る AI につながりません。少し待ってからもう一度押してください。";
      case "ask_ai_not_configured":
        return "質問を読み取る AI が設定されていません。";
      case "question_invalid":
        return "質問は 300 文字までで入れてください。";
      case "hubspot_busy":
      case "hubspot_rate_limited":
        return "HubSpot が混み合っています。少し待ってからもう一度押してください。";
      case "ask_timeout":
        return "時間内に数え終わりませんでした。期間を短くするか、少し待ってからもう一度押してください。";
    }
    if (error.status === 403) return "この画面を見る権限がありません。";
  }
  return "読み込めませんでした。少し待ってからもう一度押してください。";
}

export function AskScreen() {
  const [question, setQuestion] = useState("");
  const [phase, setPhase] = useState<Phase>("idle");
  const [read, setRead] = useState<AskReadResponse | null>(null);
  const [answer, setAnswer] = useState<AskAnswerResponse | null>(null);
  const [error, setError] = useState("");
  const running = useRef<AbortController | null>(null);
  useEffect(() => () => running.current?.abort(), []);

  const count = async (query: AskQuery, signal: AbortSignal) => {
    setPhase("counting");
    for (;;) {
      const result = await apiPost<AskAnswerResponse>("/api/ask/answer", query, {
        timeoutMs: TIMEOUT_MS,
        signal,
      });
      if (signal.aborted) return;
      if (!result.ok) {
        setError(errorText(result.error));
        break;
      }
      setAnswer(result.data);
      if (result.data.status !== "preparing") break;
      await new Promise<void>((resolve) => {
        runWhenDue(signal, PREPARING_RETRY_MS, resolve);
      });
    }
    setPhase("done");
  };

  const begin = () => {
    running.current?.abort();
    const controller = new AbortController();
    running.current = controller;
    setAnswer(null);
    setError("");
    return controller.signal;
  };
  const ask = async (text: string) => {
    const asked = text.trim();
    if (!asked) return;
    const signal = begin();
    setRead(null);
    setPhase("reading");
    const result = await apiPost<AskReadResponse>(
      "/api/ask/read",
      { question: asked },
      { timeoutMs: TIMEOUT_MS, signal },
    );
    if (signal.aborted) return;
    if (!result.ok) {
      setError(errorText(result.error));
      setPhase("done");
      return;
    }
    setRead(result.data);
    if (result.data.query) await count(result.data.query, signal);
    else setPhase("done");
  };
  // 候補から選んだとき。質問は読み直さない。
  const choose = (id: string) => {
    const query = read?.query;
    if (!read || !query) return;
    const next: AskQuery =
      query.kind === "applied"
        ? { ...query, owner_id: id }
        : { ...query, deal_id: id, deal_name: null };
    setRead({ ...read, query: next });
    void count(next, begin());
  };

  const busy = phase === "reading" || phase === "counting";
  // 質問を読んだ段で使えなかった条件と、一覧に当たらず使わなかった条件。
  const unused = [...(read?.unused ?? []), ...(answer?.applied?.unused ?? [])];
  const choices = answer?.similar?.choices.length
    ? answer.similar.choices
    : (answer?.applied?.owner_choices ?? []);
  return (
    <main className="ask-page">
      <div className="ask-sheet">
        <p className="ask-nav">
          <a href="/app/job-copy">案件管理へ</a>
        </p>
        <h1>質問</h1>
        <form
          className="ask-form"
          onSubmit={(e) => {
            e.preventDefault();
            void ask(question);
          }}
        >
          <label htmlFor="ask-question">聞きたいこと</label>
          <div className="ask-line">
            <input
              id="ask-question"
              value={question}
              maxLength={300}
              aria-describedby="ask-care"
              autoComplete="off"
              onChange={(e) => { setQuestion(e.target.value); }}
            />
            <button type="submit" disabled={busy || !question.trim()}>
              聞く
            </button>
          </div>
          <p id="ask-care" className="ask-care">応募者の氏名や電話は書かないでください。</p>
        </form>
        {phase === "idle" && <Examples items={EXAMPLES} onPick={setQuestion} />}
        <p className="ask-progress" role="status">
          {phase === "reading" && "質問を読んでいます…"}
          {phase === "counting" &&
            (answer?.status === "preparing"
              ? "求人の一覧を準備しています。準備ができたら、このまま続けて数えます…"
              : "数えています。応募を読み直すときは 10〜20 秒かかります…")}
        </p>
        {error && <p className="ask-error" role="alert">{error}</p>}
        {read && !read.query && (
          <section className="ask-answer">
            <p>{read.message}</p>
            <Examples items={read.examples} onPick={setQuestion} />
          </section>
        )}
        {unused.length > 0 && (
          <p className="ask-warn">
            次の条件は使えていません（絞り込まずに数えています）: {unused.join("、")}
          </p>
        )}
        {answer && answer.status !== "preparing" && (
          <section className="ask-answer" aria-label="答え">
            {answer.sentences.map((s) => (
              <p key={s}>{s}</p>
            ))}
          </section>
        )}
        {choices.length > 0 && (
          <ul className="ask-choices">
            {choices.map((c) => (
              <li key={c.id}>
                <button type="button" disabled={busy} onClick={() => { choose(c.id); }}>
                  {c.label}
                </button>
                <span>{c.note}</span>
              </li>
            ))}
          </ul>
        )}
        {answer?.applied && choices.length === 0 && <AppliedResult data={answer.applied} />}
        {answer?.similar && choices.length === 0 && <SimilarResult data={answer.similar} />}
      </div>
    </main>
  );
}

function Examples({ items, onPick }: { items: string[]; onPick: (q: string) => void }) {
  return (
    <div className="ask-examples">
      <p>聞き方の例</p>
      <ul>
        {items.map((q) => (
          <li key={q}>
            <button type="button" onClick={() => { onPick(q); }}>
              {q}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}
