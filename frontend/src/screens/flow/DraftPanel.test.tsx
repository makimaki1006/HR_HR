import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { FlowActionStatus } from "../../generated/FlowActionStatus";
import type { FlowDraft } from "../../generated/FlowDraft";
import type { FlowDraftGroup } from "../../generated/FlowDraftGroup";
import type { FlowDraftResponse } from "../../generated/FlowDraftResponse";
import type { FlowTask } from "../../generated/FlowTask";
import { DraftCard, hasContent, isTextToSend, plainText, safeHref } from "./draftParts";

const task: FlowTask = {
  key: "TEST1-7001-1",
  junction: "TEST1",
  junction_label: "試験",
  step_from: "前",
  action: "次",
  assignee_email: null,
  assignee_name: null,
  assignee_missing: true,
  assignee_source: "fallback",
  has_draft: true,
  object_type: "deal",
  object_id: "7001",
  title: "合成案件",
  started_at: "2026-12-16T10:00:00+09:00",
  due_on: "2026-12-16",
  overdue_days: 0,
  count: null,
  carried_count: null,
  can_mark_done: false,
  hubspot_url: "",
  app_url: null,
};

const response: FlowDraftResponse = {
  key: task.key,
  built_at: "2026-12-16T10:00:00.000+09:00",
  groups: [],
  records: [],
  problems: [],
  viewer_is_owner: true,
  viewer_can_settle: false,
};

const draft: FlowDraft = {
  id: "memo",
  kind: "fields",
  audience: "owner",
  title: "メモの案",
  body_text: null,
  mail: null,
  fields: [],
  sources: [],
  hidden_sources: 0,
  files: [],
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

function html(
  d: Partial<FlowDraft>,
  state?: FlowActionStatus["state"],
  more: { response?: Partial<FlowDraftResponse>; action?: Partial<FlowActionStatus> } = {},
): string {
  const group: FlowDraftGroup = {
    drafter: "sample",
    label: "見本",
    error: null,
    drafts: [],
    hidden_drafts: 0,
    actions: state
      ? [
          {
            drafter: "sample",
            draft_id: "memo",
            state,
            by: "tester@example.com",
            at: "2026-12-16T01:00:00Z",
            result: "結果の文",
            choice: null,
            choice_label: "",
            settled_by: null,
            settled_at: null,
            can_settle: state === "unknown",
            ...more.action,
          },
        ]
      : [],
  };
  return renderToStaticMarkup(
    <DraftCard
      draft={{ ...draft, ...d }}
      task={task}
      group={group}
      response={{ ...response, ...more.response }}
      busy={false}
      act={() => Promise.resolve()}
      settle={() => Promise.resolve()}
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

  it("担当でない人には押す所を出さず、外した根拠の数だけを出す", () => {
    const h = html({ switch: button, hidden_sources: 2 }, undefined, {
      response: { viewer_is_owner: false },
    });
    expect(h).not.toContain("この案で書く");
    expect(h).toContain("押せるのは担当の人だけです");
    expect(h).toContain("根拠 2 件は、担当の人だけが見られます");
  });

  it("「分からない」の結果を入れる所は、入れられるときの管理者にだけ出す", () => {
    const admin = { response: { viewer_can_settle: true } };
    expect(html({ switch: button }, "unknown", admin)).toContain("できていなかった");
    expect(html({ switch: button }, "unknown")).not.toContain("できていなかった");
    expect(
      html({ switch: button }, "unknown", { ...admin, action: { can_settle: false } }),
    ).not.toContain("できていなかった");
    expect(html({ switch: button }, "done", admin)).not.toContain("できていなかった");
  });

  it("ファイルは、見ていた下書きの時刻をつけてダウンロードする", () => {
    const h = html({ files: [{ name: "架空.csv", kind: "csv", size: 2048 }] });
    expect(h).toContain("2 KB");
    expect(h).toContain("draft/file?drafter=sample&amp;draft_id=memo");
    expect(h).toContain("built_at=2026-12-16T10%3A00%3A00.000%2B09%3A00");
  });

  it("選んだ案を残して出す", () => {
    const h = html({}, "done", { action: { choice: 1, choice_label: "担当: 合成担当" } });
    expect(h).toContain("選んだ案: 担当: 合成担当");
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

it("下書きを作らなかった部品は出さない（失敗・隠した数・押した結果があれば出す）", () => {
  const empty: FlowDraftGroup = { drafter: "x", label: "部品", error: null, drafts: [], hidden_drafts: 0, actions: [] };
  expect(hasContent(empty)).toBe(false);
  expect(hasContent({ ...empty, error: "読めませんでした" })).toBe(true);
  expect(hasContent({ ...empty, drafts: [draft] })).toBe(true);
  expect(hasContent({ ...empty, hidden_drafts: 1 })).toBe(true);
});

it("「本文をコピー」は、人に送る文・渡す文だけに付ける", () => {
  const body = { ...draft, body_text: "本文", would_write: [] };
  const slack = { channel: "slack", to: "架空", summary: "1 通" } as FlowDraft["would_send"][number];
  expect(isTextToSend({ ...body, kind: "mail" }, "x")).toBe(true);
  expect(isTextToSend({ ...body, kind: "notice" }, "x")).toBe(true);
  expect(isTextToSend({ ...body, kind: "doc" }, "handover")).toBe(true);
  // 朝のまとめの説明・確かめることの一覧・資料
  expect(isTextToSend({ ...body, kind: "notice", would_send: [slack] }, "x")).toBe(false);
  expect(isTextToSend({ ...body, kind: "checklist" }, "x")).toBe(false);
  expect(isTextToSend({ ...body, kind: "doc" }, "x")).toBe(false);
  expect(html({ kind: "checklist", body_text: "説明の文" })).not.toContain("本文をコピー");
  expect(html({ kind: "mail", body_text: "送る文" })).toContain("本文をコピー");
});

it("表や設定の内部の名前を画面に出さない", () => {
  expect(plainText("HR_HR の記録（flow_records の prepublish_ok）")).toBe("HR_HR の記録");
  expect(plainText("FLOW_SAMPLE_SWITCH が無い")).toBe("設定 が無い");
  const h = html({
    warnings: ["FLOW_SAMPLE_SWITCH を見てください"],
    fields: [{ label: "確認", current: "2026-12-14", proposed: null, source: "HR_HR の記録（flow_records の prepublish_ok）" }],
  });
  expect(h).not.toMatch(/flow_records|prepublish_ok|FLOW_SAMPLE/);
  expect(h).toContain("HR_HR の記録");
});
