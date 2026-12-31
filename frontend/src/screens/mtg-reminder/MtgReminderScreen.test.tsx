// @vitest-environment happy-dom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import type { ReminderDealCard } from "../../generated/ReminderDealCard";
import type { ReminderItem } from "../../generated/ReminderItem";
import { Card } from "./MtgReminderScreen";

afterEach(cleanup);

const card: ReminderDealCard = {
  deal_id: "1",
  deal_name: "架空の案件",
  company: "架空の会社",
  owner_name: "架空の担当",
  hubspot_url: "https://example.com/1",
  page_url: "/app/job-copy?deal=1",
  upcoming: [],
  last_mtg: null,
  minutes_date: null,
  minutes_note: "",
  items: [],
  hidden_items: null,
  mails: [],
  applicant_mails: 0,
  unsummarized_calls: [],
  unsummarized_count: 0,
  indeed: null,
};

it("担当でない人には約束の件数だけを出し、「記録が見つからない」とは書かない", () => {
  render(<Card card={{ ...card, hidden_items: 3 }} />);
  expect(screen.getByText("約束が 3 件あります。中身は、この案件の担当と管理者だけに出します。")).toBeTruthy();
  expect(screen.queryByText(/記録が見つかりませんでした/)).toBeNull();
});

it("担当と管理者には、今までどおりの文を出す", () => {
  render(<Card card={card} />);
  expect(screen.getByText(/記録が見つかりませんでした/)).toBeTruthy();
  expect(screen.queryByText(/だけに出します/)).toBeNull();
});

it("人が入れた Indeed の一覧の要約を、下調べと同じ記録から出す", () => {
  render(
    <Card
      card={{
        ...card,
        indeed: { sets: 2, own: 1, rival: 3, check: 0, zero: 1, collected_at: "2026-12-30 11:05", imported_by: "yamada" },
      }}
    />,
  );
  expect(
    screen.getByText(
      "Indeed の一覧（人が集めた）: 調べもの 2 件。相手の会社の求人 1 件・競合 3 件・調べたが 0 件 1 件（2026-12-30 11:05 に集めた・yamada が入れた）。中身は案件の下調べと同じです。",
    ),
  ).toBeTruthy();
});

it("「やること」で済みにした約束は、確かめるものから外して畳む", () => {
  const item: ReminderItem = {
    from: "minutes",
    said_on: "2026-12-11",
    text: "架空の約束 1",
    who: "ours",
    who_raw: "",
    due: null,
    due_raw: "",
    due_next_mtg: false,
    overdue: false,
    state: "check",
    evidence: null,
    quote: null,
    basis: null,
    link: null,
    link_label: "",
    stale: null,
    limit: null,
    event: false,
    old: false,
  };
  render(<Card card={{ ...card, items: [item, { ...item, text: "架空の約束 2", state: "done" }] }} />);
  const fold = screen.getByText("「やること」で済みにしたもの 1 件").closest("details");
  expect(fold?.open).toBe(false);
  expect(fold?.textContent).toContain("架空の約束 2");
  expect(fold?.textContent).toContain("✓ 済み");
  expect(fold?.textContent).not.toContain("架空の約束 1");
  expect(screen.getAllByText(/○ 確かめてください/)).toHaveLength(1);
});
