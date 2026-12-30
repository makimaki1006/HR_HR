import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { FlowActionStatus } from "../../generated/FlowActionStatus";
import type { FlowDraft } from "../../generated/FlowDraft";
import type { FlowDraftGroup } from "../../generated/FlowDraftGroup";
import { DraftCard, safeHref } from "./draftParts";

const draft: FlowDraft = {
  id: "memo",
  kind: "fields",
  title: "メモの案",
  body_text: null,
  mail: null,
  fields: [],
  sources: [],
  warnings: [],
  would_write: [
    {
      label: "タスクメモ",
      object: "deals",
      id: "7001",
      property: "bpo_16",
      from: null,
      to: "新しいメモ",
      from_text: null,
      to_text: null,
      pipeline_id: null,
    },
  ],
  would_send: [],
  choose: "all",
  switch: { name: "FLOW_TEST", mode: "off" },
  built_at: "2026-12-16T10:00:00.000+09:00",
};

function html(d: Partial<FlowDraft>, state?: FlowActionStatus["state"]): string {
  const group: FlowDraftGroup = {
    drafter: "sample",
    label: "見本",
    error: null,
    drafts: [],
    actions: state
      ? [
          {
            drafter: "sample",
            draft_id: "memo",
            state,
            by: "tester@example.com",
            at: "2026-12-16T01:00:00Z",
            result: "結果の文",
          },
        ]
      : [],
  };
  return renderToStaticMarkup(
    <DraftCard
      draft={{ ...draft, ...d }}
      group={group}
      busy={false}
      act={() => Promise.resolve()}
    />,
  );
}

const button: FlowDraft["switch"] = { name: "FLOW_TEST", mode: "button" };

describe("DraftCard", () => {
  it("OFF でも書く値を見せ、押す所は出さない", () => {
    for (const s of [draft.switch, null, { name: "X", mode: "auto" } as const]) {
      const h = html({ switch: s });
      expect(h).toContain("新しいメモ");
      expect(h).toContain("（空）");
      expect(h).not.toContain("この案で書く");
    }
    expect(html({})).toContain("いまは見るだけの設定です");
  });

  it("button なら押せる。済み・分からない・実行中は押せず、できなかったときだけ押し直せる", () => {
    expect(html({ switch: button })).toContain("この案で書く");
    expect(html({ switch: button }, "failed")).toContain("この案で書く");
    for (const s of ["done", "unknown", "reserved"] as const) {
      const h = html({ switch: button }, s);
      expect(h).not.toContain("この案で書く");
      expect(h).toContain("結果の文");
    }
  });

  it("取引の担当は HubSpot で替えるよう案内する", () => {
    const h = html({
      would_write: draft.would_write.map((w) => ({ ...w, property: "hubspot_owner_id" })),
    });
    expect(h).toContain("HubSpot の取引を開いて替えてください");
    expect(h).not.toContain("この案で書く");
  });

  it("候補から選ぶまで押せない", () => {
    const h = html({ switch: button, choose: "one" });
    expect(h).toContain('type="radio"');
    expect(h).toMatch(/<button[^>]*disabled=""[^>]*>この案で書く/);
  });
});

it("https と社内の画面だけをリンクにする", () => {
  expect(safeHref("https://example.com/")).toBe("https://example.com/");
  expect(safeHref("/app/crm")).toBe("/app/crm");
  for (const bad of ["javascript:alert(1)", "http://example.com", "/app//evil.example", "//evil.example", null]) {
    expect(safeHref(bad)).toBeNull();
  }
});
