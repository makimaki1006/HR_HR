// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { LinkCheckAnswer } from '../../generated/LinkCheckAnswer';
import type { LinkCheckDetail } from '../../generated/LinkCheckDetail';
import { updateJobCopyQuery } from './navigation';
import { UnlinkedMtg } from './UnlinkedMtg';
import { demoLinkCheck } from './demoLinkCheck';
import { demoUnlinkedMtg } from './demoUnlinkedMtg';
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

const json = (body: unknown, status = 200) => Promise.resolve(new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } }));
if (!demoLinkCheck.detail) throw new Error('fixture');
const demoDetail: LinkCheckDetail = demoLinkCheck.detail;
/** 未連携のMTG の一覧はいつも読める。昨夜の紐付けの返事だけを替える。 */
function open(reply: (url: string) => Promise<Response>, search = '?view=unlinked&owner=all') {
  window.history.replaceState(null, '', `/app/job-copy${search}`);
  vi.stubGlobal('fetch', vi.fn((url: string) => url.startsWith('/api/job-copy/link-check') ? reply(url) : url.startsWith('/api/job-copy/unlinked-mtg') ? json(demoUnlinkedMtg) : json({}, 404)));
  render(<UnlinkedMtg />);
}
const toggle = () => screen.findByRole('button', { name: /昨夜の紐付け/ });

it('1 行だけを出し、押すと一覧が開き、もう一度押すと閉じる', async () => {
  open(() => json(demoLinkCheck));
  const button = await toggle();
  expect(button.textContent).toContain('昨夜の紐付け 1/5 0:54 成功・直せる漏れ 3 件・理由つきの残り 5 件');
  expect(button.getAttribute('aria-expanded')).toBe('false');
  expect(screen.queryByRole('table')).toBeNull();
  fireEvent.click(button);
  expect(button.getAttribute('aria-expanded')).toBe('true');
  const rows = within(screen.getByRole('table', { name: '直せる漏れ' })).getAllByRole('row');
  expect(rows).toHaveLength(3);
  expect(rows[2]?.textContent).toContain('2027/01/03見本花子MTG候補の契約が複数');
  expect(rows[2]?.textContent).toContain('ほか1件');
  expect(screen.getByRole('link', { name: '見本商事_本社をHubSpotで開く' }).getAttribute('href')).toBe('https://app.hubspot.com/contacts/0/record/0-3/9000000001');
  expect(within(screen.getByRole('table', { name: '理由ごとの件数' })).getByText('契約の期間外')).toBeTruthy();
  expect(within(screen.getByRole('table', { name: '担当ごとの件数' })).getAllByRole('row')).toHaveLength(3);
  fireEvent.click(button);
  expect(screen.queryByRole('table')).toBeNull();
});
it('数を出せないときは言葉だけを出し、未連携のMTG の一覧は出したままにする', async () => {
  const none: LinkCheckAnswer = { ...demoLinkCheck, state: 'not_prepared', line: '昨夜の紐付けは、まだ用意されていません', detail: null };
  open(() => json(none));
  expect(await screen.findByText('昨夜の紐付けは、まだ用意されていません')).toBeTruthy();
  expect(screen.queryByRole('button', { name: /昨夜の紐付け/ })).toBeNull();
  expect(await screen.findByText('【合成商事】採用定例MTG')).toBeTruthy();
});
it('API が失敗しても、未連携のMTG の一覧は出したままにする', async () => {
  open(() => json({ code: 'session_unavailable' }, 500));
  expect(await screen.findByText('昨夜の紐付けを読めませんでした')).toBeTruthy();
  expect(await screen.findByText('【合成商事】採用定例MTG')).toBeTruthy();
});
it('昨夜の紐付けが返らない間も、未連携のMTG の一覧は出る', async () => {
  open(() => new Promise<Response>(() => undefined));
  expect(await screen.findByText('【合成商事】採用定例MTG')).toBeTruthy();
});
it('件数が多いときは 30 行ずつ出す', async () => {
  const rows = Array.from({ length: 65 }, (_, i) => ({ ...demoDetail.rows[0], count: i + 1 }));
  open(() => json({ ...demoLinkCheck, detail: { ...demoDetail, rows } }));
  fireEvent.click(await toggle());
  const lines = () => within(screen.getByRole('table', { name: '直せる漏れ' })).getAllByRole('row').length - 1;
  expect(lines()).toBe(30);
  fireEvent.click(screen.getByRole('button', { name: 'もっと見る（残り35行）' }));
  expect(lines()).toBe(60);
  fireEvent.click(screen.getByRole('button', { name: 'もっと見る（残り5行）' }));
  expect(lines()).toBe(65);
  expect(screen.queryByRole('button', { name: /もっと見る/ })).toBeNull();
});
it('上の担当を切り替えると、その人の分を読み直し、前の人の一覧は残さない', async () => {
  let release: () => void = () => undefined;
  const second = new Promise<void>(resolve => { release = resolve; });
  open(async url => {
    if (!url.includes('owner=12')) return json(demoLinkCheck);
    await second;
    return json({ ...demoLinkCheck, detail: { ...demoDetail, everyone: false, fixable: 1, remaining: 2, rows: demoDetail.rows.slice(1), owners: demoDetail.owners.slice(1) } });
  });
  fireEvent.click(await toggle());
  expect(screen.getAllByText('見本太郎').length).toBeGreaterThan(0);
  updateJobCopyQuery({ owner: '12' });
  expect(await screen.findByText('担当の分を準備しています…')).toBeTruthy();
  expect(screen.queryByText('見本太郎')).toBeNull();
  release();
  expect(await screen.findByText(/^選んだ担当の分：直せる漏れ 1件・理由つきの残り 2件/)).toBeTruthy();
  expect(screen.queryByText('見本太郎')).toBeNull();
});
