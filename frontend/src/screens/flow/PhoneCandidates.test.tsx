// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PhoneCandidatesResponse } from "../../generated/PhoneCandidatesResponse";
import type { PhoneRow } from "../../generated/PhoneRow";
import { PhoneCandidates } from "./PhoneCandidates";
import { byHandCsv, chosenCsv } from "./phoneCandidatesModel";

function row(id: string, over: Partial<PhoneRow> = {}): PhoneRow {
  return {
    company_id: id,
    company_name: `架空${id}`,
    company_url: `https://example.com/c/${id}`,
    address: "",
    deal_name: "取引",
    deal_url: `https://example.com/d/${id}`,
    state: "by_hand",
    note: "登録がありません",
    candidates: [],
    ...over,
  };
}

const found = row("1", {
  state: "found",
  note: "",
  company_name: "=架空,1",
  candidates: [
    { phone: "03-0000-0001", source: "deal", from: "取引「前」の「電話」", url: "https://example.com/d/9", name: "yes", address: "partly", branch: "no" },
    { phone: "03-0000-0002", source: "contact", from: "コンタクト", url: "https://example.com/p/1", name: "unknown", address: "unknown", branch: "unknown" },
  ],
});

function view(over: Partial<PhoneCandidatesResponse> = {}): PhoneCandidatesResponse {
  return {
    switch: { name: "FLOW_PHONE_CANDIDATES", mode: "button" },
    status: "ready",
    started_at: null,
    finished_at: null,
    days: 365,
    deals: 3,
    sites_done: 0,
    sites_total: 0,
    message: null,
    rows: [row("2"), row("3", { state: "waiting" }), found],
    ...over,
  };
}

function serve(body: PhoneCandidatesResponse): void {
  vi.stubGlobal(
    "fetch",
    vi.fn(() =>
      Promise.resolve(
        new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } }),
      ),
    ),
  );
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("番号の候補", () => {
  it("選んだ番号だけが取り込み用の CSV に入り、式として読まれない", () => {
    const rows = view().rows;
    const csv = chosenCsv(rows, new Map([["1", 1]])).split("\n");
    expect(csv).toHaveLength(3);
    expect(csv[1]).toContain(`1,"'=架空,1",03-0000-0002,`);
    expect(csv.join("")).not.toContain("03-0000-0001");
    // 人が調べる一覧には、まだサイトを読んでいない会社は入れない
    const hand = byHandCsv(rows);
    expect(hand).toContain("架空2");
    expect(hand).not.toContain("架空3");
  });

  it("出どころと合うかを出し、選ぶまで CSV は保存できない", async () => {
    serve(view());
    render(<PhoneCandidates />);
    const save = await screen.findByRole("button", { name: /選んだ 0 社/ });
    expect(save.hasAttribute("disabled")).toBe(true);
    const text = document.body.textContent;
    expect(text).toContain("候補あり 1 社・サイトをまだ読んでいない 1 社・人が調べる 1 社");
    expect(text).toContain("会社名: 合う ／ 所在地: 一部だけ合う ／ 拠点: 別の拠点の番号");
    expect(text).toContain("取引「前」の「電話」");
    // 1 社に 1 つだけ
    fireEvent.click(screen.getByLabelText("03-0000-0001"));
    fireEvent.click(screen.getByLabelText("03-0000-0002"));
    expect(screen.getByRole("button", { name: /選んだ 1 社/ }).hasAttribute("disabled")).toBe(false);
    expect(screen.getByLabelText<HTMLInputElement>("03-0000-0001").checked).toBe(false);
  });

  it("設定で止まっている間は、探すボタンを出さない", async () => {
    serve(view({ status: "none", rows: [], switch: { name: "FLOW_PHONE_CANDIDATES", mode: "off" } }));
    render(<PhoneCandidates />);
    await waitFor(() => {
      expect(document.body.textContent).toContain("いまは設定で止まっています");
    });
    expect(screen.queryByRole("button", { name: "候補を探す" })).toBeNull();
  });
});
