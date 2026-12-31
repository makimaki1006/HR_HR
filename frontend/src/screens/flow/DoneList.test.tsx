// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { buildEmptyResponse, buildFixtureResponse } from "./fixture";
import { FlowScreen } from "./FlowScreen";

const NAV = {
  user_email: "synthetic@example.test",
  is_admin: false,
  consulting_tester: true,
  header_links: [],
  items: [],
  groups: [],
};

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

it("済みにした行を、画面の中で戻せる。戻せなければ理由を出して一覧に残す", async () => {
  window.history.replaceState(null, "", "/app/flow");
  const sample = buildFixtureResponse().tasks.find((t) => t.can_mark_done);
  if (sample === undefined) throw new Error("見本が無い");
  const task = { ...sample, key: "J23:1:9", title: "合成案件", has_draft: false };
  let done = false;
  let refuse = true;
  const sent: string[] = [];
  const json = (body: unknown, status = 200) =>
    Promise.resolve(
      new Response(JSON.stringify(body), {
        status,
        headers: { "Content-Type": "application/json" },
      }),
    );
  vi.stubGlobal(
    "fetch",
    vi.fn((input: unknown) => {
      const url = String(input);
      if (url.startsWith("/api/nav")) return json(NAV);
      if (url.endsWith("/undo")) {
        sent.push(url);
        if (refuse) return json({ message: "いまは「済み」を戻せません" }, 503);
        done = false;
        return json({ ok: true });
      }
      if (url.endsWith("/tasks/J23%3A1%3A9/done")) {
        done = true;
        return json({ ok: true });
      }
      if (url === "/api/flow/done") {
        const item = {
          key: task.key,
          marked_at: "2026-12-30T01:00:00+00:00",
          marked_by: "架空 管理者",
          assignee: "架空 担当",
          junction_label: task.junction_label,
          action: task.action,
          title: task.title,
          due_on: task.due_on,
          hubspot_url: "",
          listed: true,
        };
        return json({ days: 30, items: done ? [item] : [], more: false, others_unread: true });
      }
      return json({ ...buildEmptyResponse(), tasks: done ? [] : [task] });
    }),
  );
  render(<FlowScreen />);
  fireEvent.click(await screen.findByRole("button", { name: "済み" }));
  await waitFor(() => {
    expect(screen.queryByText("合成案件")).toBeNull();
  });

  const list = document.querySelector<HTMLDetailsElement>("details.flow-done-list");
  if (list === null) throw new Error("一覧が無い");
  list.open = true;
  fireEvent(list, new Event("toggle"));
  const undo = await screen.findByRole("button", { name: "合成案件 の済みを戻す" });
  // だれが済みにしたかと、自分の担当でない行の担当を添える
  expect(screen.getByText("架空 管理者 さんが済みにしました")).toBeTruthy();
  expect(screen.getByText("担当: 架空 担当")).toBeTruthy();
  expect(screen.getByText(/ほかの人が済みにした分は、まだ読めていません/)).toBeTruthy();
  fireEvent.click(undo);
  expect((await screen.findByRole("alert")).textContent).toBe("いまは「済み」を戻せません");
  expect(screen.queryByRole("button", { name: "済み" })).toBeNull();

  refuse = false;
  fireEvent.click(screen.getByRole("button", { name: "合成案件 の済みを戻す" }));
  // 上の一覧に行が戻る
  expect(await screen.findByRole("button", { name: "済み" })).toBeTruthy();
  expect(screen.getByText(/「合成案件」を戻しました/)).toBeTruthy();
  expect(screen.queryByRole("button", { name: "合成案件 の済みを戻す" })).toBeNull();
  expect(sent).toEqual(Array(2).fill("/api/flow/tasks/J23%3A1%3A9/undo"));
});
