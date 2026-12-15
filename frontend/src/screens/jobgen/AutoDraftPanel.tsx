// 裏で作る（MiniMax）: 求人の自動作成（設計 docs/architecture/jobgen-auto-draft-plan.html）。
// 初稿 = 顧客の求人票だけ、完全体 = 初稿を土台に初回MTGの記録で直す。作っている間は画面を閉じてよい。
// 「開く」と結果をこの画面の84列の表示・案の保存・CSVに読み込む。
import { useCallback, useEffect, useState } from "react";

export interface AutoRun {
  id: string;
  stage: "first" | "full";
  title: string;
  created_by: string;
  created_at: string;
  updated_at: string;
  status: "running" | "done" | "failed";
  base_run_id: string;
  error: string;
  step?: string;
}

export interface AutoResult {
  source_text: string;
  facts: unknown;
  facts_text: string;
  hrhacker: unknown;
  tidy_notes?: string[];
  review_notes?: Record<string, string>;
  digest?: { quoted: number; dropped: number } | null;
}

async function call<T>(path: string, init?: RequestInit): Promise<T> {
  const r = await fetch(path, {
    ...init,
    headers: {
      "content-type": "application/json",
      "X-Requested-With": "fetch",
    },
  });
  const body = (await r.json().catch(() => ({}))) as {
    status?: string;
    message?: string;
  } & T;
  if (!r.ok || body.status !== "ok")
    throw new Error(
      body.message ?? `読み込めませんでした（${String(r.status)}）`,
    );
  return body;
}

function when(iso: string): string {
  const d = new Date(iso);
  return Number.isNaN(d.getTime())
    ? ""
    : d.toLocaleString("ja-JP", {
        month: "numeric",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      });
}

const STAGE_LABEL = { first: "初稿", full: "完全体" } as const;

export function AutoDraftPanel({
  onOpen,
}: {
  onOpen: (run: AutoRun, result: AutoResult) => void;
}) {
  const [runs, setRuns] = useState<AutoRun[]>([]);
  const [listError, setListError] = useState("");
  const [title, setTitle] = useState("");
  const [posting, setPosting] = useState("");
  const [mtg, setMtg] = useState("");
  const [fullFor, setFullFor] = useState<string | null>(null);
  const [fullMtg, setFullMtg] = useState("");
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);

  const load = useCallback(
    () =>
      call<{ runs: AutoRun[] }>("/api/jobgen/auto/runs").then(
        (r) => {
          setRuns(r.runs);
          setListError("");
        },
        (e: unknown) => {
          setListError(
            e instanceof Error ? e.message : "一覧を読み込めませんでした",
          );
        },
      ),
    [],
  );

  useEffect(() => {
    const t = window.setTimeout(() => {
      void load();
    }, 0);
    return () => {
      window.clearTimeout(t);
    };
  }, [load]);
  const anyRunning = runs.some((r) => r.status === "running");
  useEffect(() => {
    if (!anyRunning) return;
    const t = window.setInterval(() => {
      if (!document.hidden) void load();
    }, 15000);
    return () => {
      window.clearInterval(t);
    };
  }, [anyRunning, load]);

  const start = async (body: Record<string, string>) => {
    setBusy(true);
    setMessage("");
    try {
      await call<{ id: string }>("/api/jobgen/auto/runs", {
        method: "POST",
        body: JSON.stringify(body),
      });
      setMessage(
        "作り始めました。数十分かかります。この画面を閉じても裏で進みます。",
      );
      await load();
      return true;
    } catch (e) {
      setMessage(e instanceof Error ? e.message : "始められませんでした");
      return false;
    } finally {
      setBusy(false);
    }
  };

  const open = async (run: AutoRun) => {
    try {
      const r = await call<{ run: { result: AutoResult } }>(
        `/api/jobgen/auto/runs/${encodeURIComponent(run.id)}`,
      );
      onOpen(run, r.run.result);
      document
        .getElementById("res-hrhacker")
        ?.scrollIntoView({ behavior: "smooth" });
    } catch (e) {
      setMessage(e instanceof Error ? e.message : "開けませんでした");
    }
  };

  return (
    <div className="panel jg-auto" aria-label="裏で作る">
      <h2>裏で作る（MiniMax）</h2>
      <p className="note">
        顧客の求人票だけなら初稿、初回MTGの記録もあれば MTG
        を反映して作ります。作るのは84列の本文で、数十分かかります。閉じても裏で進み、下の一覧から開けます。
      </p>
      <label htmlFor="autoTitle">職種名</label>
      <input
        id="autoTitle"
        type="text"
        value={title}
        maxLength={60}
        onChange={(e) => {
          setTitle(e.target.value);
        }}
        disabled={busy}
      />
      <label htmlFor="autoPosting">顧客の求人票</label>
      <textarea
        id="autoPosting"
        value={posting}
        onChange={(e) => {
          setPosting(e.target.value);
        }}
        disabled={busy}
        placeholder="顧客からもらった求人票の本文を貼り付けてください。"
      />
      <label htmlFor="autoMtg">初回MTGの文字起こし・メモ（任意）</label>
      <textarea
        id="autoMtg"
        value={mtg}
        onChange={(e) => {
          setMtg(e.target.value);
        }}
        disabled={busy}
        placeholder="MTG の後なら貼り付けてください。求人票が無くても作れます。"
      />
      <div style={{ marginTop: "8px" }}>
        <button
          type="button"
          className="btn"
          disabled={busy || (!posting.trim() && !mtg.trim())}
          onClick={() => {
            const stage = mtg.trim() ? "full" : "first";
            void start({
              stage,
              title,
              posting_text: posting,
              mtg_text: mtg,
            }).then((ok) => {
              if (ok) {
                setPosting("");
                setMtg("");
              }
            });
          }}
        >
          {mtg.trim() ? "MTGを反映して作る" : "初稿を作る"}
        </button>
      </div>
      {message ? <p role="status">{message}</p> : null}

      <h3>作ったもの</h3>
      {listError ? <p className="err">{listError}</p> : null}
      {runs.length === 0 && !listError ? (
        <p className="note">まだありません。</p>
      ) : null}
      <ul className="jg-auto-list">
        {runs.map((run) => (
          <li key={run.id}>
            <div>
              <b>{run.title || "（職種名なし）"}</b>{" "}
              <span className="tag">{STAGE_LABEL[run.stage]}</span>{" "}
              <span className="note">
                {when(run.created_at)}・{run.created_by.split("@")[0]}
              </span>
            </div>
            <div>
              {run.status === "running" ? (
                <span>作成中：{run.step ?? "順番待ち"}</span>
              ) : null}
              {run.status === "failed" ? (
                <span className="err">止まりました：{run.error}</span>
              ) : null}
              {run.status === "done" ? (
                <>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => {
                      void open(run);
                    }}
                  >
                    開く
                  </button>{" "}
                  {run.stage === "first" ? (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => {
                        setFullFor(fullFor === run.id ? null : run.id);
                        setFullMtg("");
                      }}
                    >
                      初回MTGで完全体を作る
                    </button>
                  ) : null}
                </>
              ) : null}
            </div>
            {fullFor === run.id ? (
              <div>
                <label htmlFor={`fullMtg-${run.id}`}>
                  初回MTGの文字起こし・メモ
                </label>
                <textarea
                  id={`fullMtg-${run.id}`}
                  value={fullMtg}
                  onChange={(e) => {
                    setFullMtg(e.target.value);
                  }}
                  disabled={busy}
                />
                <button
                  type="button"
                  className="btn"
                  disabled={busy || !fullMtg.trim()}
                  onClick={() => {
                    void start({
                      stage: "full",
                      title: run.title,
                      mtg_text: fullMtg,
                      base_run_id: run.id,
                    }).then((ok) => {
                      if (ok) setFullFor(null);
                    });
                  }}
                >
                  この初稿を土台に作る
                </button>
              </div>
            ) : null}
          </li>
        ))}
      </ul>
    </div>
  );
}
