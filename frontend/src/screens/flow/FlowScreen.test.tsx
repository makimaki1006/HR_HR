// @vitest-environment happy-dom
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { buildEmptyResponse, buildFixtureResponse } from "./fixture";
import { FlowScreen } from "./FlowScreen";
import type { FlowTask } from "../../generated/FlowTask";
import type { FlowTasksResponse } from "../../generated/FlowTasksResponse";

const NAV_DEFAULT = {
  user_email: "synthetic@example.test",
  is_admin: false,
  consulting_tester: true,
  header_links: [],
  items: [],
  groups: [],
};

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

interface Stub {
  /** `/api/flow/tasks` を読んだ回数と URL。 */
  calls: string[];
  /** 「済み」で押した URL。 */
  doneCalls: string[];
}

function installFetch(
  tasks: (url: string) => Response,
  nav: unknown = NAV_DEFAULT,
  done: () => Response | Promise<Response> = () =>
    new Response("OK", { status: 200, headers: { "Content-Type": "text/plain" } }),
): Stub {
  const calls: string[] = [];
  const doneCalls: string[] = [];
  const fetcher = vi.fn((input: unknown): Promise<Response> => {
    const url = typeof input === "string" ? input : String(input);
    if (url.startsWith("/api/nav")) return Promise.resolve(jsonResponse(nav));
    if (url.endsWith("/done")) {
      doneCalls.push(url);
      return Promise.resolve(done());
    }
    calls.push(url);
    return Promise.resolve(tasks(url));
  });
  vi.stubGlobal("fetch", fetcher);
  return { calls, doneCalls };
}

function row(index: number, junction: string, dueOn: string): FlowTask {
  return {
    key: `${junction}:${String(index)}`,
    junction,
    junction_label: "合成の見出し",
    step_from: "合成の前の工程",
    action: `合成のやること ${String(index)}`,
    assignee_email: "synthetic@example.test",
    assignee_name: "合成担当",
    assignee_missing: false,
    assignee_source: "confirmed",
    has_draft: false,
    object_type: "deal",
    object_id: String(index),
    title: `合成案件 ${String(index)}`,
    started_at: "2026-12-01T09:00:00+09:00",
    due_on: dueOn,
    overdue_days: 0,
    count: null,
    carried_count: null,
    can_mark_done: false,
    hubspot_url: "https://app.hubspot.com/contacts/0/record/0-3/1",
    app_url: "/app/job-copy?deal=1",
  };
}

function groupOf(stage: string): HTMLDetailsElement | undefined {
  const groups = document.querySelectorAll<HTMLDetailsElement>("details.flow-group");
  return [...groups].find(
    (el) => el.querySelector(".flow-stage")?.textContent === stage,
  );
}

function at<T>(items: readonly T[], index: number): T {
  const item = items[index];
  if (item === undefined) throw new Error("要素が無い");
  return item;
}

function setUrl(query: string): void {
  window.history.replaceState(null, "", `/app/flow${query}`);
}

function stageLabels(): (string | null)[] {
  return [...document.querySelectorAll(".flow-stage")].map((el) => el.textContent);
}

function actionsOf(stage: string): (string | null)[] {
  const group = [...document.querySelectorAll(".flow-group")].find(
    (el) => el.querySelector(".flow-stage")?.textContent === stage,
  );
  return [...(group?.querySelectorAll("tbody th .flow-action") ?? [])].map(
    (el) => el.textContent,
  );
}

const NOW = "期限切れと今日の分";
/** 見本の期限切れ（早い期限から）と今日の分 */
const NOW_ACTIONS = [
  "架電を始める（番号が空の先は調べる）",
  "申込書を作って送る",
  "FS へ担当を替え、会議と案内を用意する",
  "明日の商談の前確の電話をする",
  "初回 MTG の日程を決める",
  "応募者に一次対応をする",
];

/** 期限切れと今日の分が一番上、そのあとは残りの工程の順。 */
const STAGE_ORDER = [
  NOW,
  "引き継ぎ",
  "継続",
  "再契約",
  "そのほか",
];

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(document, "visibilityState");
});

describe("見本（?mode=fixture）", () => {
  it("期限切れと今日の分が一番上、そのあとは工程の順、「済み」は押せる行だけに出る", async () => {
    setUrl("?mode=fixture");
    const stub = installFetch(() => jsonResponse(buildFixtureResponse()));
    render(<FlowScreen />);
    await screen.findByText("架電を始める（番号が空の先は調べる）");

    // 見本では API を読まない
    expect(stub.calls).toEqual([]);
    // 見本だと分かる文面を出す（本物のデータと取り違えない）
    expect(screen.getByText(/架空の 10 行で表示しています/)).toBeTruthy();

    // 工程の順（表に無い番号 J26 は最後の「そのほか」）
    expect(stageLabels()).toEqual(STAGE_ORDER);

    // 行数が少ない（仮: 20 行まで）ので、畳んだ工程も全部開く
    expect(
      [...document.querySelectorAll<HTMLDetailsElement>("details.flow-group")].every(
        (el) => el.open,
      ),
    ).toBe(true);

    // 期限を過ぎた行 → 今日の行を、工程によらず一番上に並べる
    expect(actionsOf(NOW)).toEqual(NOW_ACTIONS);

    // 集計
    const summary = document.querySelector(".jc-snapshot-summary");
    expect(summary?.textContent).toContain("期限を過ぎた 3 件");
    expect(summary?.textContent).toContain("今日 3 件");
    expect(summary?.textContent).toContain("あと 4 件");

    // 「済み」は can_mark_done の行だけ（見本は 2 行）
    const doneButtons = screen.getAllByRole("button", { name: "済み" });
    expect(doneButtons).toHaveLength(2);
    const handoverRow = screen
      .getByText("引き継ぎの 4 行を渡す")
      .closest("tr") as HTMLElement;
    expect(within(handoverRow).getByRole("button", { name: "済み" })).toBeTruthy();
    const callRow = screen
      .getByText("架電を始める（番号が空の先は調べる）")
      .closest("tr") as HTMLElement;
    expect(within(callRow).queryByRole("button", { name: "済み" })).toBeNull();

    // 印は文字と記号つき（色だけに頼らない）
    expect(screen.getAllByText("▲ 期限を過ぎた").length).toBeGreaterThan(0);
    expect(screen.getAllByText("◆ 今日").length).toBeGreaterThan(0);

    // リンク: HubSpot は新しいタブ、案件管理・CRM の該当ページへ
    const hubspotLinks = screen.getAllByRole("link", { name: /HubSpot で開く/ });
    expect(hubspotLinks).toHaveLength(10);
    expect(hubspotLinks[0]?.getAttribute("target")).toBe("_blank");
    expect(screen.getAllByRole("link", { name: /を案件管理で開く$/ })).toHaveLength(9);
    expect(screen.getAllByRole("link", { name: /をCRM の応募で開く$/ })).toHaveLength(1);

    // 応募の行に名前は出さない
    expect(screen.getByText("応募 900006")).toBeTruthy();

    // 作り手の言葉（つなぎ目の番号）は画面に出さない
    expect(screen.queryByText(/^J\d/)).toBeNull();

    // 担当の決まり方を文字で出す（候補・決まっていない）。応答に項目が無い行には印を出さない
    expect(screen.getAllByText("担当は候補")).toHaveLength(1);
    expect(screen.getAllByText("担当が決まっていない")).toHaveLength(1);

    // 新しいデータでは無いので、stale・problems の行は出さない
    expect(screen.queryByText(/最後に確かめたのは/)).toBeNull();
  });
});

describe("API を読む", () => {
  it("1-1 の応答でも同じ並びになる", async () => {
    setUrl("");
    const stub = installFetch(() => jsonResponse(buildFixtureResponse()));
    render(<FlowScreen />);
    await screen.findByText("架電を始める（番号が空の先は調べる）");
    expect(stub.calls).toEqual(["/api/flow/tasks?owner=me"]);
    expect(stageLabels()).toEqual(STAGE_ORDER);
    expect(actionsOf(NOW)).toEqual(NOW_ACTIONS);
    expect(screen.queryByText(/架空の 10 行で表示しています/)).toBeNull();
  });


  it("請負の案件が入っていないことと、担当者ブロックの扱いの違いをいつも書く（D156・D157）", async () => {
    setUrl("");
    installFetch(() => jsonResponse(buildEmptyResponse()));
    render(<FlowScreen />);
    expect(await screen.findByText(/請負の案件は入っていません/)).toBeTruthy();
    expect(screen.getByText(/担当者ブロックの会社は、新規の架電一覧では次回日が来ればかけます/)).toBeTruthy();
  });

  it("行数が多いときは、一番上のまとまりだけ開く", async () => {
    setUrl("");
    const base: FlowTasksResponse = buildFixtureResponse();
    const filler = Array.from({ length: 21 }, (_, index) =>
      row(1000 + index, "J01", "2099-01-01"),
    );
    installFetch(() => jsonResponse({ ...base, tasks: [...base.tasks, ...filler] }));
    render(<FlowScreen />);
    await screen.findByText("架電を始める（番号が空の先は調べる）");
    expect(groupOf(NOW)?.open).toBe(true);
    expect(groupOf("リスト")?.open).toBe(false);
  });

  it("期限切れも今日の分も無いときは、最初の工程を開く", async () => {
    setUrl("");
    const tasks = Array.from({ length: 21 }, (_, index) =>
      row(index, index < 3 ? "J01" : "J22", "2099-01-01"),
    );
    installFetch(() => jsonResponse({ ...buildEmptyResponse(), tasks }));
    render(<FlowScreen />);
    await screen.findByText("合成案件 0");
    expect(stageLabels()).toEqual(["リスト", "運用"]);
    expect([groupOf("リスト")?.open, groupOf("運用")?.open]).toEqual([true, false]);
  });

  it("同じ人・同じ番号が 5 件を超えたら 1 行にたたみ、開くと商談の近い順に 1 件ずつ「済み」を押せる", async () => {
    setUrl("");
    const tasks = Array.from({ length: 6 }, (_, index) => ({
      ...row(index, "J06b", "2099-01-05"),
      can_mark_done: true,
      assignee_source: index < 2 ? "candidate" : "deal_field",
      meeting_on: `2099-01-${String(20 - index)}`,
    }));
    const stub = installFetch(() => jsonResponse({ ...buildEmptyResponse(), tasks }));
    render(<FlowScreen />);
    const toggle = await screen.findByRole("button", { name: "合成の見出し 6 件を開く" });
    expect(screen.queryByText("合成案件 0")).toBeNull();
    // 開かなくても、担当が候補の件数が分かる
    expect(screen.getByText("担当は候補 2 件")).toBeTruthy();
    expect(screen.queryByText(/担当が決まっていない/)).toBeNull();
    expect(screen.queryByRole("button", { name: "済み" })).toBeNull();
    expect(screen.getByText(/一番近い商談/).textContent).toContain("15");

    fireEvent.click(toggle);
    expect(actionsOf("アポ").slice(1)).toEqual(
      [5, 4, 3, 2, 1, 0].map((n) => `合成のやること ${String(n)}`),
    );
    fireEvent.click(at(screen.getAllByRole("button", { name: "済み" }), 0));
    // 1 件だけ消え、5 件になったのでたたまずに並ぶ
    await waitFor(() => {
      expect(screen.queryByText("合成案件 5")).toBeNull();
    });
    expect(stub.doneCalls).toEqual(["/api/flow/tasks/J06b%3A5/done"]);
    expect(screen.queryByRole("button", { name: /件を閉じる/ })).toBeNull();
    expect(screen.getAllByRole("button", { name: "済み" })).toHaveLength(5);
  });

  it("まだ読めていない決まりがあれば、0 件と言い切らない", async () => {
    setUrl("");
    installFetch(() => jsonResponse({ ...buildEmptyResponse(), unread_rules: 2 }));
    render(<FlowScreen />);
    expect(
      await screen.findByText(/まだ確かめられていないものがあります（2 種類）/),
    ).toBeTruthy();
    expect(screen.queryByText("いま、やることはありません（0 件）。")).toBeNull();
  });

  it("計算から受け取る決まり・件数の決まりが読めていないときも、0 件と言い切らず注意書きを開いておく", async () => {
    setUrl("");
    const problems = [
      "「7 日応募が無い」: まだ確かめていません（この決まりのやることは出していません）",
      "「架電を始める」: 担当者 5 人のうち 2 人はまだ数えていません（これから数え、次の周回で出します）",
    ];
    // unread_rules には、この 2 つは入らない
    installFetch(() => jsonResponse({ ...buildEmptyResponse(), problems, unread_rules: 0 }));
    render(<FlowScreen />);
    expect(await screen.findByText(/まだ確かめられていないものがあります（2 種類）/)).toBeTruthy();
    expect(screen.queryByText(/やることはありません/)).toBeNull();
    const notes = document.querySelector("details.flow-notes");
    expect(notes?.hasAttribute("open")).toBe(true);
    expect(document.querySelector(".jc-snapshot-summary")?.textContent).toContain("読めなかったもの・注意 2 件（下）");
  });

  it("前から残っているものだけなら、そう書く", async () => {
    setUrl("");
    const sample = buildFixtureResponse().tasks[0];
    installFetch(() =>
      jsonResponse({ ...buildEmptyResponse(), carried: [{ ...sample, key: "J04:owner:1:before" }] }),
    );
    render(<FlowScreen />);
    expect(
      await screen.findByText(/新しく始まったやることは 0 件です/),
    ).toBeTruthy();
    expect(screen.queryByText("いま、やることはありません（0 件）。")).toBeNull();
  });

  it("内容が古いときの 0 件は、いつの時点かを書き、「いま」と言わない", async () => {
    setUrl("");
    const old = { ...buildEmptyResponse(), as_of: "2027-01-03T18:00:00+09:00", stale: true };
    const zero = () => document.querySelector(".flow-zero")?.textContent;
    let body: object = old;
    installFetch(() => jsonResponse(body));
    const first = render(<FlowScreen />);
    await waitFor(() => {
      expect(zero()).toBe(
        "2027/01/03 18:00 の時点では、やることはありません（0 件）。そのあとに増えた分は、まだ確かめていません。",
      );
    });
    first.unmount();
    // 確かめられていないものもあるとき
    body = { ...old, unread_rules: 1 };
    const second = render(<FlowScreen />);
    await waitFor(() => { expect(zero()).toContain("（1 種類）。2027/01/03 18:00 の時点では、出せるやることは 0 件"); });
    second.unmount();
    // 前から残っているものだけのとき
    body = { ...old, carried: [{ ...buildFixtureResponse().tasks[0], key: "J04:owner:1:before" }] };
    render(<FlowScreen />);
    await waitFor(() => { expect(zero()).toContain("2027/01/03 18:00 の時点では、新しく始まったやることは 0 件"); });
  });

  it("やること 0 件は「読めなかった」と別に出す", async () => {
    setUrl("");
    installFetch(() => jsonResponse(buildEmptyResponse()));
    render(<FlowScreen />);
    expect(
      await screen.findByText("いま、やることはありません（0 件）。"),
    ).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText(/読み込めませんでした/)).toBeNull();
    expect(screen.queryByText(/まだ動いていません/)).toBeNull();
    const summary = document.querySelector(".jc-snapshot-summary");
    expect(summary?.textContent).toContain("期限を過ぎた 0 件");
  });

  it("読めなかったときはエラーとして出し、0 件とは区別する", async () => {
    setUrl("");
    const stub = installFetch(() => jsonResponse({ message: "boom" }, 500));
    render(<FlowScreen />);
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("読み込めませんでした");
    expect(screen.queryByText(/0 件/)).toBeNull();
    expect(screen.queryByText(/まだ動いていません/)).toBeNull();
    // 読み直すと API をもう一度読む
    const retryButtons = screen.getAllByRole("button", { name: "読み直す" });
    fireEvent.click(at(retryButtons, retryButtons.length - 1));
    await waitFor(() => { expect(stub.calls).toHaveLength(2); });
  });

  it("API がまだ無い（404）ときは「まだ動いていません」（エラーにしない）", async () => {
    setUrl("");
    installFetch(() => new Response("Not Found", { status: 404 }));
    render(<FlowScreen />);
    expect(await screen.findByText(/まだ動いていません/)).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText(/読み込めませんでした/)).toBeNull();
    expect(screen.queryByText(/0 件/)).toBeNull();
  });

  it("enabled=false のときは「まだ動いていません」（行は出さない）", async () => {
    setUrl("");
    installFetch(() =>
      jsonResponse({ ...buildFixtureResponse(), enabled: false }),
    );
    render(<FlowScreen />);
    expect(await screen.findByText(/まだ動いていません/)).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText("架電を始める（番号が空の先は調べる）")).toBeNull();
  });

  it("テスターでない人が開いたときは proactive と同じ文面（エラーにしない）", async () => {
    setUrl("");
    installFetch(() =>
      jsonResponse(
        { error: "consulting_tester_only", message: "…" },
        403,
      ),
    );
    render(<FlowScreen />);
    expect(
      await screen.findByText("この画面は、いまは決まった人だけが使えます。"),
    ).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText(/読み込めませんでした/)).toBeNull();
    expect(screen.queryByText(/まだ動いていません/)).toBeNull();
  });

  it("403 でも、テスター以外の理由なら権限の文面", async () => {
    setUrl("");
    installFetch(() => jsonResponse({ error: "forbidden", message: "…" }, 403));
    render(<FlowScreen />);
    expect(await screen.findByText("この画面を見る権限がありません。")).toBeTruthy();
    expect(screen.queryByText(/読み込めませんでした/)).toBeNull();
  });

  it("注意書きは 1 行にたたんで一覧の下に置き、開けば全部読める", async () => {
    setUrl("");
    const problems = ["ステージ名「A」が HubSpot にありません", "「合成の決まり」: まだ確かめていません"];
    installFetch(() =>
      jsonResponse({ ...buildFixtureResponse(), stale: true, problems }),
    );
    render(<FlowScreen />);
    const notes = (await screen.findByText(/読めなかったもの・注意 2 件/, { selector: "summary" })).closest("details");
    if (!notes) throw new Error("注意書きの枠が無い");
    expect(notes.open).toBe(false);
    expect([...notes.querySelectorAll("li")].map((li) => li.textContent)).toEqual(problems);
    expect(notes.textContent).toContain("最後に確かめたのは");
    // 一覧より下にある
    const last = at([...document.querySelectorAll(".flow-group")], -1 + stageLabels().length);
    expect(last.compareDocumentPosition(notes) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    // 古い内容であることだけは、件数の横に出す
    expect(document.querySelector(".jc-snapshot-summary")?.textContent).toContain("少し古い内容です");
    // 注意があることも件数の行に出し、下の注意書きへ飛べる
    expect(screen.getByRole("link", { name: "読めなかったもの・注意 2 件（下）" }).getAttribute("href")).toBe(`#${notes.id}`);
  });

  it("前から残っている行には「期限を過ぎた」「休みのみ」を出さない", async () => {
    setUrl("");
    installFetch(() =>
      jsonResponse({
        ...buildEmptyResponse(),
        carried: [row(1, "J23", "2026-10-21")],
      }),
    );
    render(<FlowScreen />);
    const summary = await screen.findByText("前から残っているもの 1 件");
    // 中の行は、開くまで作らない
    expect(screen.queryByText("合成案件 1")).toBeNull();
    const details = summary.closest("details");
    if (!details) throw new Error("枠が無い");
    details.open = true;
    fireEvent(details, new Event("toggle"));
    const line = (await screen.findByText("合成案件 1")).closest("tr");
    expect(line?.textContent).not.toContain("期限を過ぎた");
    expect(line?.textContent).not.toContain("休みのみ");
    expect(line?.className).toBe("flow-row");
  });

  it("件数だけの行を開くと取引が並び、残りの件数が出る。全件一覧へのリンクは出さない", async () => {
    setUrl("");
    const reads: string[] = [];
    const task: FlowTask = {
      ...row(1, "J04", "2099-01-01"),
      key: "J04:owner:101",
      object_id: "",
      title: "合成 太郎 さんの担当分",
      count: 120,
      hubspot_url: "https://app.hubspot.com/contacts/0/objects/0-3/views/all/list",
      app_url: "/app/crm",
    };
    installFetch((url) => {
      if (!url.endsWith("/members")) return jsonResponse({ ...buildEmptyResponse(), tasks: [task] });
      reads.push(url);
      return jsonResponse({
        total: 120,
        truncated: false,
        items: [
          { id: "71", title: "合成案件 71", since: "2026-12-01", hubspot_url: "https://app.hubspot.com/contacts/0/record/0-3/71/", note: "" },
          {
            id: "72",
            title: "合成案件 72",
            since: "",
            hubspot_url: "https://app.hubspot.com/contacts/0/record/0-3/72/",
            note: "取引に会社が付いていません",
          },
        ],
      });
    });
    render(<FlowScreen />);
    const toggle = await screen.findByRole("button", { name: "合成 太郎 さんの担当分 の取引を並べる" });
    expect(screen.queryByRole("link", { name: /HubSpot で開く/ })).toBeNull();
    expect(reads).toEqual([]);
    fireEvent.click(toggle);
    expect(await screen.findByText("合成案件 71")).toBeTruthy();
    expect(reads).toEqual(["/api/flow/tasks/J04%3Aowner%3A101/members"]);
    expect(screen.getByText(/残り 118 件/)).toBeTruthy();
    expect(screen.getByText(/番号 71・/)).toBeTruthy();
    // かける前に確かめることのある取引だけに注意を出す (D152)
    expect(screen.getByText("かける前に確かめること: 取引に会社が付いていません")).toBeTruthy();
    expect(screen.getAllByText(/かける前に確かめること/)).toHaveLength(1);
    expect(
      screen.getByRole("link", { name: /^合成案件 71 を HubSpot で開く/ }).getAttribute("href"),
    ).toContain("/0-3/71/");
    expect(
      screen.getByRole("link", { name: "合成案件 72 を CRM で開く" }).getAttribute("href"),
    ).toBe("/app/crm?deal=72&back=flow");
  });

  it.each([
    [false, /次に数え直したときに消えます/],
    [true, /途中までしか読めていません/],
  ])("件数だけの行の中が 0 件のとき（途中まで: %s）", async (truncated, text) => {
    setUrl("");
    const task = { ...row(1, "J11", "2099-01-01"), key: "J11:owner:101", object_id: "", count: 3 };
    installFetch((url) =>
      url.endsWith("/members")
        ? jsonResponse({ total: 0, truncated, unverified: 0, items: [] })
        : jsonResponse({ ...buildEmptyResponse(), tasks: [task] }),
    );
    render(<FlowScreen />);
    fireEvent.click(await screen.findByRole("button", { name: /の取引を並べる/ }));
    expect(await screen.findByText(text)).toBeTruthy();
    if (truncated) expect(screen.queryByText(/取引はありません/)).toBeNull();
  });

  it("J11 の件数の行は架電一覧へ進ませず、確かめられなかった取引は件数だけ出す（D152）", async () => {
    setUrl("");
    const task = {
      ...row(1, "J11", "2099-01-01"),
      key: "J11:owner:101",
      object_id: "",
      count: 3,
      // サーバーは、架電一覧でなくこの行を開いた形を返す
      app_url: "/app/flow?task=J11%3Aowner%3A101",
    };
    installFetch((url) =>
      url.endsWith("/members")
        ? jsonResponse({
            total: 1,
            truncated: false,
            unverified: 2,
            items: [{ id: "71", title: "合成案件 71", since: "", hubspot_url: "", note: "" }],
          })
        : jsonResponse({ ...buildEmptyResponse(), tasks: [task] }),
    );
    render(<FlowScreen />);
    fireEvent.click(await screen.findByRole("button", { name: /の取引を並べる/ }));
    expect(await screen.findByText("合成案件 71")).toBeTruthy();
    expect(screen.getByText(/確かめられなかった取引が 2 件あります（並べていません）/)).toBeTruthy();
    expect(screen.queryByRole("link", { name: /架電一覧/ })).toBeNull();
    expect(screen.queryByText(/対象の取引だけを見るときは/)).toBeNull();
  });

  it("件数だけの行の中を読めなければ、理由を出す", async () => {
    setUrl("");
    const task = { ...row(1, "J11", "2099-01-01"), key: "J11:owner:101", object_id: "", count: 3 };
    installFetch((url) =>
      url.endsWith("/members")
        ? jsonResponse({ error: "unreadable", message: "HubSpot を読めませんでした。" }, 503)
        : jsonResponse({ ...buildEmptyResponse(), tasks: [task] }),
    );
    render(<FlowScreen />);
    fireEvent.click(await screen.findByRole("button", { name: /の取引を並べる/ }));
    expect((await screen.findByRole("alert")).textContent).toBe("HubSpot を読めませんでした。");
  });

  it("朝の知らせから開いた行（?task=）は、まとまり・たたんだ行・取引の並びを開いて出す", async () => {
    const tasks: FlowTask[] = [
      ...Array.from({ length: 30 }, (_, i) => row(i + 1, "J07", "2099-01-01")),
      { ...row(99, "J11", "2099-02-01"), key: "J11:owner:101", object_id: "", title: "合成 花子 さんの担当分", count: 3 },
    ];
    installFetch((url) =>
      url.endsWith("/members")
        ? jsonResponse({
            total: 1,
            truncated: false,
            unverified: 0,
            items: [{ id: "71", title: "合成案件 71", since: "", hubspot_url: "", note: "" }],
          })
        : jsonResponse({ ...buildEmptyResponse(), tasks }),
    );
    setUrl("?task=J11%3Aowner%3A101");
    const first = render(<FlowScreen />);
    expect(await screen.findByText("合成案件 71")).toBeTruthy();
    expect(screen.getByText("合成 花子 さんの担当分").closest("tr")?.className).toContain("flow-row-focused");
    first.unmount();
    // たたんだ行（同じ人・同じ種類が 6 件以上）の中の 1 件
    setUrl(`?task=${encodeURIComponent(row(20, "J07", "2099-01-01").key)}`);
    const second = render(<FlowScreen />);
    expect((await screen.findByText("合成案件 20")).closest("tr")?.className).toContain("flow-row-focused");
    second.unmount();
    // もう無い行は、そう言う
    setUrl("?task=J99%3A1");
    render(<FlowScreen />);
    expect(await screen.findByText(/開こうとした行は、いまの一覧にありません/)).toBeTruthy();
  });

  it("行から進んで「やることへ戻る」で戻ると、絞り込みと行の場所が戻る。ナビから開けば最初の見え方", async () => {
    sessionStorage.clear();
    const reads: string[] = [];
    installFetch((url) => {
      if (url.startsWith("/api/flow/tasks")) reads.push(url);
      return jsonResponse({ ...buildEmptyResponse(), tasks: [row(7, "J07", "2099-01-01")] });
    }, { ...NAV_DEFAULT, is_admin: true });
    setUrl("");
    const first = render(<FlowScreen />);
    fireEvent.click(await screen.findByRole("button", { name: "全員" }));
    const link = await screen.findByRole("link", { name: "合成案件 7 を案件管理で開く" });
    expect(link.getAttribute("href")).toMatch(/&back=flow$/);
    fireEvent.click(link);
    first.unmount();
    setUrl("?keep=1");
    const second = render(<FlowScreen />);
    const back = await screen.findByText("合成案件 7");
    expect(back.closest("tr")?.className).toContain("flow-row-focused");
    expect(reads.at(-1)).toContain("owner=all");
    second.unmount();
    setUrl("");
    render(<FlowScreen />);
    await screen.findByText("合成案件 7");
    expect(reads.at(-1)).toContain("owner=me");
  });

  it("件数の行には、開く一覧が件数と合わない理由を書く。一覧に出ない分は J03 だけに足す（J04 は行の文にある）", async () => {
    setUrl("");
    const list = (junction: string): FlowTask => ({
      ...row(1, junction, "2099-01-01"),
      key: `${junction}:owner:101`,
      object_id: "",
      count: 3,
      app_url: "/app/crm?owner=101",
    });
    installFetch(() =>
      jsonResponse({ ...buildEmptyResponse(), tasks: [list("J03"), list("J04"), list("J08d"), row(7, "J07", "2099-01-01")] }),
    );
    render(<FlowScreen />);
    const notes = await screen.findAllByText(/対象でない取引も入ります。.*「取引を並べる」/);
    expect(notes).toHaveLength(3);
    expect(notes.map((note) => note.textContent.includes("新しい「未済」"))).toEqual([true, false, false]);
  });

  it("今週の見直しへ行ける", async () => {
    setUrl("");
    installFetch(() => jsonResponse(buildEmptyResponse()));
    render(<FlowScreen />);
    const link = await screen.findByRole("link", { name: "今週の見直しを開く" });
    expect(link.getAttribute("href")).toBe("/app/job-copy?view=weekly&back=flow");
  });

  it("1 周目がまだ終わっていない（as_of が空）ときは「まだ 1 回も確かめていません」だけ", async () => {
    setUrl("");
    installFetch(() =>
      jsonResponse({
        as_of: "",
        stale: true,
        enabled: true,
        problems: ["まだ 1 回も確かめていません。数分後に開き直してください"],
        tasks: [],
      }),
    );
    render(<FlowScreen />);
    expect(await screen.findByText("まだ 1 回も確かめていません。")).toBeTruthy();
    // 0 件の文も 3 つの件数も、古い内容の行も出さない
    expect(screen.queryByText(/0 件/)).toBeNull();
    expect(document.querySelector(".jc-snapshot-summary")).toBeNull();
    expect(screen.queryByText(/最後に確かめたのは/)).toBeNull();
    expect(screen.queryByText(/数分後に開き直してください/)).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("読み直しが 1 回失敗しても、出ていた一覧を残す", async () => {
    setUrl("");
    let fail = false;
    installFetch(() =>
      fail ? jsonResponse({ message: "boom" }, 500) : jsonResponse(buildFixtureResponse()),
    );
    render(<FlowScreen />);
    await screen.findByText("架電を始める（番号が空の先は調べる）");
    fail = true;
    fireEvent.click(screen.getByRole("button", { name: "読み直す" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("読み直せませんでした");
    // 一覧は残る（エラーの文に入れ替わらない）
    expect(screen.getByText("架電を始める（番号が空の先は調べる）")).toBeTruthy();
    expect(screen.queryByText(/読み込めませんでした/)).toBeNull();
    // 読めたら元に戻る
    fail = false;
    fireEvent.click(screen.getByRole("button", { name: "読み直す" }));
    await waitFor(() => {
      expect(screen.queryByText(/読み直せませんでした/)).toBeNull();
    });
    expect(screen.getByText("架電を始める（番号が空の先は調べる）")).toBeTruthy();
  });

  it("期限が過ぎていても営業日で 0 日なら「休みのみ」と出す", async () => {
    setUrl("");
    const yesterday = new Date(Date.now() + 9 * 3600_000 - 86_400_000)
      .toISOString()
      .slice(0, 10);
    const base = buildEmptyResponse();
    installFetch(() =>
      jsonResponse({ ...base, tasks: [row(1, "J04", yesterday)] }),
    );
    render(<FlowScreen />);
    await screen.findByText("合成のやること 1");
    expect(screen.getByText("▲ 期限を過ぎた")).toBeTruthy();
    expect(screen.getByText("休みのみ")).toBeTruthy();
  });

  it("タブが隠れている間は読まず、見えたときに読む", async () => {
    setUrl("");
    let state = "hidden";
    Object.defineProperty(document, "visibilityState", {
      configurable: true,
      get: () => state,
    });
    const stub = installFetch(() => jsonResponse(buildFixtureResponse()));
    render(<FlowScreen />);
    expect(await screen.findByRole("status")).toBeTruthy();
    expect(stub.calls).toHaveLength(0);
    state = "visible";
    document.dispatchEvent(new Event("visibilitychange"));
    expect(
      await screen.findByText("架電を始める（番号が空の先は調べる）"),
    ).toBeTruthy();
    expect(stub.calls).toHaveLength(1);
  });
});


describe("見本を出す相手", () => {
  it("テスターでも管理者でもない人には見本を出さない", async () => {
    setUrl("?mode=fixture");
    installFetch(() => jsonResponse(buildFixtureResponse()), {
      ...NAV_DEFAULT,
      consulting_tester: false,
      is_admin: false,
    });
    render(<FlowScreen />);
    expect(
      await screen.findByText("この画面は、いまは決まった人だけが使えます。"),
    ).toBeTruthy();
    expect(screen.queryByText("架電を始める（番号が空の先は調べる）")).toBeNull();
    expect(screen.queryByText(/架空の 10 行/)).toBeNull();
  });

  it("管理者には見本を出す", async () => {
    setUrl("?mode=fixture");
    installFetch(() => jsonResponse(buildFixtureResponse()), {
      ...NAV_DEFAULT,
      consulting_tester: false,
      is_admin: true,
    });
    render(<FlowScreen />);
    expect(
      await screen.findByText("架電を始める（番号が空の先は調べる）"),
    ).toBeTruthy();
  });
});

describe("管理者の切り替え", () => {
  it("管理者には「全員」「担当が決まっていない」が出る", async () => {
    setUrl("");
    const stub = installFetch(() => jsonResponse(buildFixtureResponse()), {
      ...NAV_DEFAULT,
      is_admin: true,
    });
    render(<FlowScreen />);
    await screen.findByText("架電を始める（番号が空の先は調べる）");
    // 自分の範囲では担当列を出さない
    expect(screen.queryByRole("columnheader", { name: "担当" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "全員" }));
    await waitFor(() => {
      expect(stub.calls).toContain("/api/flow/tasks?owner=all");
    });
    expect(
      (await screen.findAllByRole("columnheader", { name: "担当" })).length,
    ).toBeGreaterThan(0);
    expect(screen.getAllByText("合成担当A").length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "担当が決まっていない" }));
    await waitFor(() => {
      expect(
        screen.queryByText("架電を始める（番号が空の先は調べる）"),
      ).toBeNull();
    });
    expect(
      screen.getByText("前の成果と解約の理由を添えて FS に回す"),
    ).toBeTruthy();
    // 行の印は 1 つ（切り替えの札にも同じ文字があるので、印のクラスで数える）
    expect(document.querySelectorAll(".flow-mark-missing")).toHaveLength(1);
    // 候補の行は「担当が決まっていない」には出さない
    expect(screen.queryByText("担当は候補")).toBeNull();
  });

  it("「全員」は人で絞れ、前からの分は決まりごとに 1 行にまとめる", async () => {
    setUrl("");
    const x = { assignee_email: "x@example.test", assignee_name: "合成X" };
    const y = { assignee_email: "y@example.test", assignee_name: "合成Y" };
    installFetch(
      () =>
        jsonResponse({
          ...buildEmptyResponse(),
          tasks: [{ ...row(1, "J22", "2099-01-01"), ...x }, { ...row(2, "J22", "2099-01-01"), ...y }],
          carried: [
            { ...row(3, "J23", "2026-10-21"), ...x },
            { ...row(4, "J23", "2026-10-21"), ...y },
            { ...row(5, "J23", "2026-10-21"), ...y },
          ],
        }),
      { ...NAV_DEFAULT, is_admin: true },
    );
    render(<FlowScreen />);
    await screen.findByText("合成案件 1");
    // 自分の範囲では絞る欄を出さず、前からの分は担当ごと
    expect(screen.queryByLabelText("人で絞る")).toBeNull();
    expect(document.querySelectorAll(".flow-carried-group")).toHaveLength(2);

    fireEvent.click(screen.getByRole("button", { name: "全員" }));
    const select = await screen.findByLabelText<HTMLSelectElement>("人で絞る");
    expect([...select.options].map((o) => o.textContent)).toEqual([
      "全員",
      "合成X（2 行）",
      "合成Y（3 行）",
    ]);
    const heads = () =>
      [...document.querySelectorAll(".flow-carried-group summary")].map((el) => el.textContent);
    expect(heads()).toEqual(["合成の見出し2 人前から残っているもの 3 件"]);

    fireEvent.change(select, { target: { value: "y@example.test" } });
    expect(screen.queryByText("合成案件 1")).toBeNull();
    expect(screen.getByText("合成案件 2")).toBeTruthy();
    expect(heads()).toEqual(["合成の見出し1 人前から残っているもの 2 件"]);
    expect(document.querySelector(".jc-snapshot-summary")?.textContent).toContain("あと 1 件");
  });

  it("管理者でない人には切り替えが出ない", async () => {
    setUrl("");
    installFetch(() => jsonResponse(buildFixtureResponse()));
    render(<FlowScreen />);
    await screen.findByText("架電を始める（番号が空の先は調べる）");
    expect(screen.queryByRole("button", { name: "全員" })).toBeNull();
    expect(screen.queryByRole("button", { name: "担当が決まっていない" })).toBeNull();
  });
});

describe("済み", () => {
  it("押すと API に POST して、その行が消える", async () => {
    setUrl("");
    const stub = installFetch(() => jsonResponse(buildFixtureResponse()));
    render(<FlowScreen />);
    const buttons = await screen.findAllByRole("button", { name: "済み" });
    expect(buttons).toHaveLength(2);
    fireEvent.click(at(buttons, 0));
    await waitFor(() => { expect(stub.doneCalls).toHaveLength(1); });
    expect(stub.doneCalls[0]).toMatch(/^\/api\/flow\/tasks\/.+\/done$/);
    await waitFor(() => {
      expect(screen.getAllByRole("button", { name: "済み" })).toHaveLength(1);
    });
  });


  it("続けて押しても 1 回だけ送る（押している間は止める）", async () => {
    setUrl("");
    let release: (() => void) | undefined;
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const stub = installFetch(
      () => jsonResponse(buildFixtureResponse()),
      NAV_DEFAULT,
      () =>
        gate.then(
          () =>
            new Response("OK", {
              status: 200,
              headers: { "Content-Type": "text/plain" },
            }),
        ),
    );
    render(<FlowScreen />);
    const buttons = await screen.findAllByRole("button", { name: "済み" });
    fireEvent.click(at(buttons, 0));
    fireEvent.click(at(buttons, 0));
    await waitFor(() => {
      expect(stub.doneCalls).toHaveLength(1);
    });
    expect(at(buttons, 0).hasAttribute("disabled")).toBe(true);
    release?.();
    await waitFor(() => {
      expect(screen.getAllByRole("button", { name: "済み" })).toHaveLength(1);
    });
  });

  it("API が理由を返したら、その理由を出す", async () => {
    setUrl("");
    installFetch(
      () => jsonResponse(buildFixtureResponse()),
      NAV_DEFAULT,
      () =>
        jsonResponse(
          { error: "not_markable", message: "このやることは「済み」を押せません" },
          400,
        ),
    );
    render(<FlowScreen />);
    const buttons = await screen.findAllByRole("button", { name: "済み" });
    fireEvent.click(at(buttons, 0));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("このやることは「済み」を押せません");
  });

  it("API が断ったら理由を出し、行は残す", async () => {
    setUrl("");
    const stub = installFetch(
      () => jsonResponse(buildFixtureResponse()),
      NAV_DEFAULT,
      () => jsonResponse({ status: "error" }, 500),
    );
    render(<FlowScreen />);
    const buttons = await screen.findAllByRole("button", { name: "済み" });
    fireEvent.click(at(buttons, 0));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("済みにできませんでした");
    expect(stub.doneCalls).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "済み" })).toHaveLength(2);
  });
});

describe("下書き", () => {
  it("下書きのある行だけに開く所が出て、開いたときだけ読む", async () => {
    setUrl("");
    const drafts: string[] = [];
    const base = { ...buildEmptyResponse(), as_of: "2026-12-16T10:00:00+09:00" };
    installFetch((url) => {
      if (url.includes("/draft")) {
        drafts.push(url);
        return jsonResponse({
          key: "J06:1",
          built_at: "2026-12-16T10:00:00.000+09:00",
          groups: [
            {
              drafter: "synthetic",
              label: "合成の部品",
              error: null,
              drafts: [],
              hidden_drafts: 1,
              actions: [],
            },
          ],
          records: [],
          problems: ["記録を読めませんでした"],
          viewer_is_owner: false,
          viewer_can_settle: false,
        });
      }
      return jsonResponse({
        ...base,
        tasks: [{ ...row(1, "J06", "2026-12-01"), has_draft: true }, row(2, "J07", "2026-12-01")],
      });
    });
    render(<FlowScreen />);
    const buttons = await screen.findAllByRole("button", { name: /下書きを見る/ });
    expect(buttons).toHaveLength(1);
    expect(drafts).toHaveLength(0);
    fireEvent.click(at(buttons, 0));
    expect(await screen.findByText("担当の人だけが見られます。")).toBeTruthy();
    expect(screen.getByText("記録を読めませんでした")).toBeTruthy();
    expect(drafts).toEqual(["/api/flow/tasks/J06%3A1/draft"]);
    fireEvent.click(screen.getByRole("button", { name: /下書きを閉じる/ }));
    expect(screen.queryByText("合成の部品")).toBeNull();
  });
});
