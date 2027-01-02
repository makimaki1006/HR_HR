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
    notices: [],
    candidates: [],
    ...over,
  };
}

const found = row("1", {
  state: "found",
  note: "",
  company_name: "=架空,1",
  notices: ["同じ会社に架電禁止の取引があります"],
  candidates: [
    { phone: "03-0000-0001", source: "deal", from: "取引「前」の「電話」", url: "https://example.com/d/9", name: "yes", address: "partly", branch: "no", notes: ["契約中の取引にある番号です"] },
    { phone: "03-0000-0002", source: "contact", from: "コンタクト", url: "https://example.com/p/1", name: "unknown", address: "unknown", branch: "unknown", notes: [] },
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
    stopped_deals: 4,
    blocked_phones: 5,
    unsure_phones: 2,
    unchecked_companies: 0,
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
    const csv = chosenCsv(rows, new Map([["1", "03-0000-0002"]])).split("\n");
    expect(csv).toHaveLength(3);
    expect(csv[1]).toContain(`1,"'=架空,1",03-0000-0002,`);
    expect(csv.join("")).not.toContain("03-0000-0001");
    expect(csv[1]).toContain("同じ会社に架電禁止の取引があります");
    expect(csv[1]).not.toContain("契約中");
    // 区切りを決められなかった番号は、頭の 0 が消えないようにする
    const plain = { ...found, candidates: found.candidates.slice(0, 1).map((c) => ({ ...c, phone: "0720000001" })) };
    expect(chosenCsv([plain], new Map([["1", "0720000001"]]))).toContain(",'0720000001,契約中の取引にある番号です ／ 同じ会社に");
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
    expect(text).toContain("同じ会社に架電禁止の取引があります");
    expect(text).toContain("契約中の取引にある番号です");
    expect(text).toContain("架電禁止・ブロックの印がある取引 4 件と、その印がある取引に付いた番号 5 件は外しました");
    expect(text).toContain("確かめきれない番号 2 件も外しました");
    // 1 社に 1 つだけ
    fireEvent.click(screen.getByLabelText("03-0000-0001"));
    fireEvent.click(screen.getByLabelText("03-0000-0002"));
    expect(screen.getByRole("button", { name: /選んだ 1 社/ }).hasAttribute("disabled")).toBe(false);
    expect(screen.getByLabelText<HTMLInputElement>("03-0000-0001").checked).toBe(false);
  });

  it("担当者を読み切れなかった会社は、一覧が空でも数を出す", async () => {
    serve(view({ rows: [], unchecked_companies: 7 }));
    render(<PhoneCandidates />);
    await screen.findByText(/まだ確かめていない会社が 7 社あります/);
    expect(document.body.textContent).toContain("確かめた中に、番号の無い会社はありません");
  });

  it("CSV を作る直前に読み直し、番号が入った会社を外して件数を出す", async () => {
    const other = row("4", { ...found, company_id: "4", company_name: "架空4" });
    const posted: unknown[] = [];
    let blob: Blob | undefined;
    vi.stubGlobal("URL", Object.assign(URL, { createObjectURL: (b: Blob) => ((blob = b), "blob:x"), revokeObjectURL: () => undefined }));
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        const check = url.endsWith("/check");
        if (check) posted.push(JSON.parse(init?.body as string));
        const body = check ? { empty: ["4"], filled: 1, missing: 0 } : view({ rows: [found, other] });
        return Promise.resolve(new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } }));
      }),
    );
    render(<PhoneCandidates />);
    for (const box of await screen.findAllByLabelText("03-0000-0001")) fireEvent.click(box);
    fireEvent.click(screen.getByRole("button", { name: /選んだ 2 社/ }));
    await screen.findByText("1 社の CSV を保存しました。後から番号が入っていた 1 社は外しました。");
    expect(posted).toEqual([{ company_ids: ["1", "4"] }]);
    const csv = (await blob?.text()) ?? "";
    expect(csv).toContain("架空4");
    expect(csv).not.toContain("=架空,1");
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
