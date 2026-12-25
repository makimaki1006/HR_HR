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
import { DraftInsert, draftErrorText, type DraftChange } from "./DraftInsert";
import { ApiHttpError } from "../../api/client";

const json = (body: unknown, status = 200): Response =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });

const option = (before: string, after: string) => ({
  changes: [{ field: "給与", before, after }],
  not_applied: [],
  already: [],
  repeated: [],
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
        only_in_draft: ["給与"],
        on_draft: option("月給25万円（賞与あり）", "月給27万円（賞与あり）"),
      }
    : null,
});

const salary: DraftChange = {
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
};

function insertWith(items: DraftChange[], itemsKey: string) {
  return (
    <DraftInsert
      dealId="100"
      meetingUuid="m-1"
      listingId="30"
      title="架空の配送スタッフ"
      items={items}
      itemsKey={itemsKey}
      disabled={false}
      fallbackError={() => "読み込めませんでした。"}
    />
  );
}

function renderIt() {
  return render(insertWith([salary], "k1"));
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
    await screen.findByText(/入ったかどうかは、まだ分かりません/);
    expect(screen.queryByText(/まだ下書きには入っていません/)).toBeNull();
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
  it("結果が分からない失敗は「入ったか確かめられません」とし、同じ操作の番号で確かめる", async () => {
    const calls: { url: string; body: unknown }[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        calls.push({
          url,
          body: typeof init?.body === "string" ? JSON.parse(init.body) : null,
        });
        if (url.endsWith("/draft/preview"))
          return Promise.resolve(json(preview(false)));
        if (url.endsWith("/api/fix-from-mtg/draft"))
          return Promise.resolve(
            json({ code: "draft_queue_unavailable" }, 503),
          );
        return Promise.resolve(
          json({ status: "saved", code: "", operation_id: "x" }),
        );
      }),
    );
    renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(/今の下書きはありません/);
    fireEvent.click(
      screen.getByRole("button", { name: "この内容で下書きに入れる" }),
    );
    await screen.findByText(/入ったか確かめられません/);
    expect(screen.queryByText(/何も入れていません/)).toBeNull();
    // 結果が分かるまで、もう一度入れるボタンは出さない
    expect(
      screen.queryByRole("button", { name: "この内容で下書きに入れる" }),
    ).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "結果を確かめる" }));
    await screen.findByText(/下書きに入りました/);
    const saved = calls.find((c) => c.url.endsWith("/api/fix-from-mtg/draft"))
      ?.body as { operation_id: string };
    const check = calls.find((c) => c.url.includes("/draft-operations/"));
    expect(check?.url).toContain(encodeURIComponent(saved.operation_id));
    expect(
      screen.queryByRole("button", { name: "この内容で下書きに入れる" }),
    ).toBeNull();
  });

  it("通信が切れたときも「入ったか確かめられません」。受け付けられていなければ、同じ番号でもう一度押せる", async () => {
    const ids: string[] = [];
    let saves = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        if (url.endsWith("/draft/preview"))
          return Promise.resolve(json(preview(false)));
        if (url.endsWith("/api/fix-from-mtg/draft")) {
          ids.push(
            (
              JSON.parse(typeof init?.body === "string" ? init.body : "{}") as {
                operation_id: string;
              }
            ).operation_id,
          );
          saves += 1;
          return saves === 1
            ? Promise.reject(new TypeError("network"))
            : Promise.resolve(
                json({
                  status: "saved",
                  code: "",
                  operation_id: "x",
                  listing_id: "30",
                }),
              );
        }
        return Promise.resolve(
          json({ code: "draft_operation_not_found" }, 404),
        );
      }),
    );
    renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(/今の下書きはありません/);
    fireEvent.click(
      screen.getByRole("button", { name: "この内容で下書きに入れる" }),
    );
    await screen.findByText(/入ったか確かめられません/);
    fireEvent.click(screen.getByRole("button", { name: "結果を確かめる" }));
    await screen.findByText(/まだ見つかりません/);
    // 受け付ける前で、これから入ることもあるので、入っていないと言い切らない
    expect(screen.queryByText(/何も入っていません/)).toBeNull();
    fireEvent.click(
      screen.getByRole("button", { name: "この内容で下書きに入れる" }),
    );
    await screen.findByText(/下書きに入りました/);
    expect(ids.length).toBe(2);
    expect(ids[0]).toBe(ids[1]);
  });

  it("反映待ちの間と保存済みのあとは、保存のボタンを出さない", async () => {
    let checks = 0;
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        if (url.endsWith("/draft/preview"))
          return Promise.resolve(json(preview(false)));
        if (url.endsWith("/api/fix-from-mtg/draft"))
          return Promise.resolve(
            json({
              status: "pending",
              code: "draft_write_failed",
              operation_id: "op",
              listing_id: "30",
            }),
          );
        checks += 1;
        return Promise.resolve(
          checks === 1
            ? json({ status: "pending", code: "", operation_id: "op" }, 202)
            : json({ status: "saved", code: "", operation_id: "op" }),
        );
      }),
    );
    renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(/今の下書きはありません/);
    fireEvent.click(
      screen.getByRole("button", { name: "この内容で下書きに入れる" }),
    );
    await screen.findByText(/入ったかどうかは、まだ分かりません/);
    expect(screen.queryByText(/まだ下書きには入っていません/)).toBeNull();
    expect(
      screen.queryByRole("button", { name: "この内容で下書きに入れる" }),
    ).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "結果を確かめる" }));
    await waitFor(() => {
      expect(checks).toBe(1);
    });
    expect(
      screen.queryByRole("button", { name: "この内容で下書きに入れる" }),
    ).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "結果を確かめる" }));
    await screen.findByText(/下書きに入りました/);
    expect(
      screen.queryByRole("button", { name: "この内容で下書きに入れる" }),
    ).toBeNull();
  });
  it("すでに入っている直し・同じ文が 2 か所・置き換えで消える欄を出し、見出しを書き分ける", async () => {
    const p = preview(true);
    p.published.repeated = [{ field: "給与", text: "25万円", count: 2 }];
    if (p.current) {
      p.current.on_draft.already = [
        {
          field: "休日",
          replace_from: "土日",
          replace_to: "土日祝",
          now: "架空の休日の全文（土日祝）",
        },
      ];
    }
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) =>
        Promise.resolve(
          url.endsWith("/draft/preview")
            ? json(p)
            : json({
                status: "failed",
                code: "draft_conflict",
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
    await screen.findByText(/すでに入っています/);
    // すでに入っている・当てられない直しには、今の下書きのその欄の全文を出す
    expect(screen.getByText("架空の休日の全文（土日祝）")).toBeTruthy();
    expect(screen.getAllByText("今の下書きのこの欄の全文").length).toBe(1);
    expect(screen.getByText(/「25万円」が 2 か所/)).toBeTruthy();
    expect(
      screen.getByText(
        /今の下書きにだけある次の欄の直しは下書きから消えます.*給与/,
      ),
    ).toBeTruthy();
    expect(screen.getByText("給与（今の下書き）")).toBeTruthy();
    expect(screen.getByText("給与（掲載中の文）")).toBeTruthy();
    fireEvent.click(screen.getByLabelText(/今の下書きの上に重ねる/));
    // 重ねるときは、消える欄の注意を出さない
    expect(screen.queryByText(/下書きから消えます/)).toBeNull();
    fireEvent.click(
      screen.getByRole("button", { name: "この内容で下書きに入れる" }),
    );
    // 入らなかった理由は、内部の言葉を出さない
    await screen.findByText(/下書きには入りませんでした/);
    expect(screen.queryByText(/draft_conflict/)).toBeNull();
  });
  it("結果が分からない間に OK の選び方を変えても、操作の番号と「結果を確かめる」を残す", async () => {
    const gets: string[] = [];
    let sent = "";
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string, init?: RequestInit) => {
        if (url.endsWith("/draft/preview"))
          return Promise.resolve(json(preview(false)));
        if (url.endsWith("/api/fix-from-mtg/draft")) {
          sent = (
            JSON.parse(typeof init?.body === "string" ? init.body : "{}") as {
              operation_id: string;
            }
          ).operation_id;
          return Promise.resolve(
            json({ code: "draft_queue_unavailable" }, 503),
          );
        }
        gets.push(url);
        return Promise.resolve(
          json({ status: "saved", code: "", operation_id: sent }),
        );
      }),
    );
    const view = renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(/今の下書きはありません/);
    fireEvent.click(
      screen.getByRole("button", { name: "この内容で下書きに入れる" }),
    );
    await screen.findByText(/入ったか確かめられません/);
    // OK を全部外した（親は、この求人の欄を残して空の直しを渡す）
    view.rerender(insertWith([], ""));
    expect(screen.getByText(/入ったか確かめられません/)).toBeTruthy();
    expect(screen.getByText(/OK の選び方を変える前に/)).toBeTruthy();
    // 確かめた内容は使えないので、入れるボタンは出さない
    expect(
      screen.queryByRole("button", { name: "この内容で下書きに入れる" }),
    ).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "結果を確かめる" }));
    await screen.findByText(/下書きに入りました/);
    expect(gets).toEqual([
      `/api/job-copy/draft-operations/${encodeURIComponent(sent)}`,
    ]);
  });

  it("読めない下書きは、管理者に知らせる文にする", () => {
    const text = draftErrorText(
      new ApiHttpError(409, { code: "draft_unreadable" }),
      () => "x",
    );
    expect(text).toMatch(/管理者/);
    expect(text).not.toMatch(/案件管理で今の下書きを確かめてください/);
  });
  it("当てられない直しには、今の下書きのその欄の全文を出し、重ねる入れ方を選ばせない", async () => {
    const p = preview(true);
    if (p.current) {
      p.current.on_draft.not_applied = [
        {
          field: "勤務時間",
          replace_from: "18時",
          replace_to: "17時",
          now: "8時〜20時（17時に休憩）",
        },
      ];
    }
    vi.stubGlobal(
      "fetch",
      vi.fn(() => Promise.resolve(json(p))),
    );
    renderIt();
    fireEvent.click(
      screen.getByRole("button", { name: /下書きに入れる内容を確かめる/ }),
    );
    await screen.findByText(/当てられないため/);
    expect(screen.getByText("8時〜20時（17時に休憩）")).toBeTruthy();
    expect(screen.getByText("今の下書きのこの欄の全文")).toBeTruthy();
    expect(
      screen.getByLabelText<HTMLInputElement>(/今の下書きの上に重ねる/)
        .disabled,
    ).toBe(true);
  });
});
