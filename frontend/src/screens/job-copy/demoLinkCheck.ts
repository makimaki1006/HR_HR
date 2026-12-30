import type { LinkCheckAnswer } from '../../generated/LinkCheckAnswer';
/** スクリーンショット・確認用。すべて合成データ。 */
export const demoLinkCheck: LinkCheckAnswer = {
  state: 'ok', line: '昨夜の紐付け 1/5 0:54 成功・直せる漏れ 3 件・理由つきの残り 5 件', hubspot_portal_id: '0',
  detail: {
    owner_status: 'ready', everyone: true, from: '2026-12-01', to: '2027-01-04', fixable: 3, remaining: 5, excluded_in_contract: 2,
    reasons: [
      { group: '直せる漏れ', reason: '契約の期間内', count: 2 },
      { group: '直せる漏れ', reason: '候補の契約が複数', count: 1 },
      { group: '理由つきの残り', reason: '会社までしか分からない', count: 3 },
      { group: '理由つきの残り', reason: '契約の期間外', count: 2 },
    ],
    owners: [{ owner: '見本太郎', fixable: 2, remaining: 3 }, { owner: '見本花子', fixable: 1, remaining: 2 }],
    rows: [
      { date: '2027-01-04', kind: 'メール', reason: '契約の期間内', owner: '見本太郎', deals: [{ id: '9000000001', name: '見本商事_本社' }], other_deals: 0, count: 2 },
      { date: '2027-01-03', kind: 'MTG', reason: '候補の契約が複数', owner: '見本花子', deals: [{ id: '9000000002', name: '見本工業_第1' }, { id: '9000000003', name: '見本工業_第2' }], other_deals: 1, count: 1 },
    ],
  },
};
