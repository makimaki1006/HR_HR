// @vitest-environment happy-dom
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it } from "vitest";
import type { ReminderDealCard } from "../../generated/ReminderDealCard";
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
