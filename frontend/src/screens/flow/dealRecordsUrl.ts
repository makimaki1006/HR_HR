/** 案件の記録を開く URL（やることの行・案件管理から使う）。 */
export const dealRecordsUrl = (dealId: string): string => `/app/flow?records=${encodeURIComponent(dealId)}`;

/** 取引の番号。HubSpot の取引の URL・案件管理の URL を貼ってもよい。取引と分からなければ null。 */
export function parseDealId(text: string): string | null {
  const t = text.trim();
  if (/^\d{1,20}$/.test(t)) return t;
  return /(?:\/record\/0-3\/|\/deal\/|[?&]deal=|[?&]records=)(\d{1,20})(?!\d)/.exec(t)?.[1] ?? null;
}
