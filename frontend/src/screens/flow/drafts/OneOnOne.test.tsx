// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import type { FlowDraft } from "../../../generated/FlowDraft";
import type { FlowTask } from "../../../generated/FlowTask";
import OneOnOne from "./OneOnOne";

const draft = (id: string, title: string, body_text: string): FlowDraft => ({
  id, kind: "doc", audience: "owner", hidden_sources: 0, files: [], title, body_text, mail: null, fields: [],
  payments: [], sources: [], warnings: [], would_write: [], would_send: [], choose: "all", switch: null,
  built_at: "2026-12-15T01:00:00Z",
});

function show(n: number) {
  const people = Array.from({ length: n }, (_, i) => draft(`person_${String(i)}`, `架空 ${String(i)}号さん（見本班）`, `中身${String(i)}番`));
  render(
    <OneOnOne
      task={{ key: "J05b:cal:仮の1チーム:2026-12-18" } as FlowTask}
      group={{ drafter: "one_on_one", label: "1on1 の材料", error: null, drafts: [draft("unit", "1on1 の材料", "説明"), ...people], hidden_drafts: 0, actions: [] }}
      response={{ key: "", built_at: "", groups: [], records: [], problems: [], viewer_is_owner: true, viewer_can_settle: false }}
      busy={false}
      act={() => Promise.resolve()}
      settle={() => Promise.resolve()}
      saveRecord={() => Promise.resolve(true)}
    />,
  );
}

afterEach(cleanup);

it("人が多いときは名前だけを並べ、探して開いた人の分を出す", () => {
  show(20);
  expect(screen.getByText("説明")).toBeTruthy();
  expect(screen.queryByText("中身15番")).toBeNull();
  fireEvent.change(screen.getByRole("searchbox"), { target: { value: "架空15" } });
  expect(screen.getAllByText(/号さん/)).toHaveLength(1);
  const box = screen.getByText(/架空 15号さん/).closest("details");
  if (box === null) throw new Error("details");
  box.open = true;
  fireEvent(box, new Event("toggle"));
  expect(screen.getByText("中身15番")).toBeTruthy();
});

it("ユニットの人数なら、今までどおり全員分を並べる", () => {
  show(3);
  expect(screen.getByText("中身2番")).toBeTruthy();
  expect(screen.queryByRole("searchbox")).toBeNull();
});
