// 「やること」の見え方（誰の分か・人の絞り込み・開いた行）を、同じタブの中だけで覚える。
// 行から別の画面へ進み「やることへ戻る」（?keep=1）で戻ったときだけ使う。
// ?task=<行の key> は、朝の知らせなどから、その行を開いた形で出すため。

const STORE = "hrhr.flow.view.v1";

export type Scope = "me" | "all" | "unassigned";

export interface FlowView {
  scope: Scope;
  /** 絞っている人のメール。null なら絞らない */
  person: string | null;
  /** 最後に開いた行の key */
  task: string | null;
}

const EMPTY: FlowView = { scope: "me", person: null, task: null };

function read(): FlowView {
  try {
    const raw = JSON.parse(sessionStorage.getItem(STORE) ?? "null") as Partial<FlowView> | null;
    return {
      scope: raw?.scope === "all" || raw?.scope === "unassigned" ? raw.scope : "me",
      person: typeof raw?.person === "string" ? raw.person : null,
      task: typeof raw?.task === "string" ? raw.task : null,
    };
  } catch {
    return EMPTY;
  }
}

export function rememberView(patch: Partial<FlowView>): void {
  try {
    sessionStorage.setItem(STORE, JSON.stringify({ ...read(), ...patch }));
  } catch {
    // 覚えられない設定のブラウザでは、戻ったときに最初の見え方になるだけ
  }
}

/** はじめに見せる 1 行。open は下書き・取引の並びも開くか（戻ってきたときは場所だけ合わせる） */
export interface Focus {
  key: string;
  open: boolean;
}

/** 開いたときの見え方。 */
export function startView(search: string): { scope: Scope; person: string | null; focus: Focus | null } {
  const query = new URLSearchParams(search);
  const kept = query.get("keep") === "1" ? read() : EMPTY;
  const key = query.get("task") ?? kept.task;
  return {
    scope: kept.scope,
    person: kept.person,
    focus: key ? { key, open: query.has("task") } : null,
  };
}
