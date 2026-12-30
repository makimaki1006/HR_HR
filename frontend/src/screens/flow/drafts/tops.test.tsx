// @vitest-environment happy-dom
// 「確かめた」「掲載前の確認をした」は、下書きの上にも出す（下まで送らずに押せるように）。
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import type { FlowDraft } from "../../../generated/FlowDraft";
import type { FlowDraftGroup } from "../../../generated/FlowDraftGroup";
import type { FlowTask } from "../../../generated/FlowTask";
import { DraftPanel } from "../DraftPanel";

const draft = (id: string, title: string): FlowDraft => ({
  id, kind: "checklist", audience: "owner", hidden_sources: 0, files: [], title, body_text: "説明の文",
  mail: null, fields: [], sources: [], warnings: [], would_write: [], would_send: [], choose: "all", switch: null,
  built_at: "2027-01-04T01:00:00Z",
});
const group = (drafter: string, drafts: FlowDraft[]): FlowDraftGroup => ({
  drafter, label: `合成の${drafter}`, error: null, drafts, hidden_drafts: 0, actions: [],
});

function show(groups: FlowDraftGroup[]) {
  const puts: { url: string; body: unknown }[] = [];
  vi.stubGlobal("fetch", vi.fn((url: string, init?: RequestInit) => {
    if (init?.method === "PUT") puts.push({ url, body: JSON.parse(init.body as string) as unknown });
    return Promise.resolve(new Response(JSON.stringify({
      key: "k", built_at: "2027-01-04T01:00:00Z", groups, records: [], problems: [], viewer_is_owner: true, viewer_can_settle: false,
    }), { status: 200, headers: { "Content-Type": "application/json" } }));
  }));
  render(<DraftPanel task={{ key: "k", object_id: "9001" } as FlowTask} />);
  return puts;
}

/** a が b より上にあるか */
const above = (a: Element | undefined, b: Element) =>
  a !== undefined && (a.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it("前日の確認の「確かめた」は、下書きの上と下の両方にあり、上でも記録できる", async () => {
  const puts = show([group("premeeting", [draft("mail", "合成の知らせ")]), group("meeting_confirm", [draft("day:2027-01-05", "合成の確認")])]);
  await waitFor(() => { expect(screen.getAllByRole("button", { name: "確かめた" })).toHaveLength(2); });
  const [top, bottom] = screen.getAllByRole("button", { name: "確かめた" });
  const first = screen.getByRole("heading", { name: "合成の知らせ" });
  expect(above(top, first)).toBe(true);
  expect(above(bottom, first)).toBe(false);
  if (top) fireEvent.click(top);
  await waitFor(() => { expect(puts).toHaveLength(1); });
  expect(puts[0]).toEqual({
    url: "/api/flow/records/9001/meeting_confirmed",
    body: { value: "2027-01-05", sub_id: "", base: "" },
  });
});

it("掲載前の確認は、求人ごとの押す所を上にも並べる", async () => {
  show([group("prepublish_check", [draft("listing-11", "合成の求人 11"), draft("listing-12", "合成の求人 12"), draft("none", "求人なし")])]);
  const name = "掲載前の確認をした（合成の求人 11）";
  await waitFor(() => { expect(screen.getAllByRole("button", { name })).toHaveLength(2); });
  expect(above(screen.getAllByRole("button", { name })[0], screen.getByRole("heading", { name: "合成の求人 11" }))).toBe(true);
  // 求人の無い下書きには出さない
  expect(screen.getAllByRole("button", { name: /掲載前の確認をした/ })).toHaveLength(4);
});
