// @vitest-environment happy-dom
// 人・求人・取引はすべて作り物。
import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { FixDraftPreview } from "../../generated/FixDraftPreview";
import { DraftInsert } from "./DraftInsert";

const json = (body: unknown, status = 200): Response =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });

const option = (before: string, after: string) => ({
  changes: [{ field: "給与", before, after }],
  not_applied: [],
  preview_hash: `h-${after}`,
});

const preview = (current: boolean): FixDraftPreview => ({
  listing_id: "30",
  listing_title: "架空の配送スタッフ",
  draft_revision: "r".repeat(64),
  can_write: true,
  published: option("月給25万円", "月給27万円"),
  current: current
    ? {
        draft_id: "d-1",
        created_at: "2026-12-01T01:00:00Z",
        author: null,
        mtg_date: null,
        manual: true,
        review_status: "pending",
        on_draft: option("月給25万円（賞与あり）", "月給27万円（賞与あり）"),
      }
    : null,
});

function renderIt() {
  return render(
    <DraftInsert
      dealId="100"
      meetingUuid="m-1"
      listingId="30"
      title="架空の配送スタッフ"
      items={[
        {
          field: "給与",
          before: "月給25万円",
          replaceFrom: "25万円",
          replaceTo: "27万円",
          quotes: [
            {
              n: 3,
              at: "01:05",
              offset_sec: 65,
              speaker: "話者B",
              side: "customer",
              text: "27万円にします",
              utterance: "27万円にします",
            },
          ],
        },
      ]}
      disabled={false}
      fallbackError={() => "読み込めませんでした。"}
    />,
  );
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("DraftInsert", () => {
  it("今の下書きがあれば、置き換えを初めから選ばず、作った人が不明と出す", async () => {
    const calls: { url: string; body: unknown }[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        calls.push({
          url,
          body: typeof init?.body === "string" ? JSON.parse(init.body) : null,
        });
        if (url.endsWith("/draft/preview"))
          return Promise.resolve(json(preview(true)));
        return Promise.resolve(
          json({
            status: "saved",
            code: "",
            operation_id: "op",
            listing_id: "30",
          }),
        );
      }),
    );
    renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(/この求人には今の下書きがあります/);
    expect(screen.getAllByText(/作った人は不明/).length).toBeGreaterThan(0);
    const radios = screen.getAllByRole("radio");
    expect(radios.every((r) => !(r as HTMLInputElement).checked)).toBe(true);
    const go = screen.getByRole("button", { name: "この内容で下書きに入れる" });
    expect(go).toHaveProperty("disabled", true);
    // 両方の入れ方の変わり方を見せる
    expect(screen.getByText("月給27万円（賞与あり）")).toBeTruthy();
    expect(screen.getByText("月給27万円")).toBeTruthy();
    fireEvent.click(screen.getByLabelText(/今の下書き.*を置き換える/));
    expect(go).toHaveProperty("disabled", false);
    fireEvent.click(go);
    await screen.findByText(/下書きに入りました/);
    const save = calls.find((c) => c.url.endsWith("/api/fix-from-mtg/draft"));
    expect(save?.body).toMatchObject({
      base: "published",
      draft_id: "d-1",
      preview_hash: "h-月給27万円",
      quotes: [{ field: "給与", n: 3, at: "01:05", text: "27万円にします" }],
    });
  });

  it("確かめたあとにほかの人が保存したら、何も入れていないと出し、自動でやり直さない", async () => {
    const fetchMock = vi.fn((url: string) =>
      Promise.resolve(
        url.endsWith("/draft/preview")
          ? json(preview(false))
          : json({ code: "draft_conflict" }, 409),
      ),
    );
    vi.stubGlobal("fetch", fetchMock);
    renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(/今の下書きはありません/);
    fireEvent.click(
      screen.getByRole("button", { name: "この内容で下書きに入れる" }),
    );
    await screen.findByText(
      /ほかの人がこの求人の下書きを保存しました。何も入れていません/,
    );
    expect(screen.queryByText(/下書きに入りました/)).toBeNull();
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledTimes(2);
    });
  });

  it("反映待ちは「入った」と見せない", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) =>
        Promise.resolve(
          url.endsWith("/draft/preview")
            ? json(preview(false))
            : json({
                status: "pending",
                code: "draft_write_failed",
                operation_id: "op",
                listing_id: "30",
              }),
        ),
      ),
    );
    renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(/今の下書きはありません/);
    fireEvent.click(
      screen.getByRole("button", { name: "この内容で下書きに入れる" }),
    );
    await screen.findByText(/まだ下書きには入っていません/);
    expect(screen.queryByText(/下書きに入りました/)).toBeNull();
  });

  it("AirWork の求人は、ファイルを使う道を示す", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn(() =>
        Promise.resolve(json({ code: "airwork_not_supported" }, 422)),
      ),
    );
    renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(
      /AirWork の求人は、いまは下書きに入れられません。.*ファイルの中身を作る/,
    );
  });
});
