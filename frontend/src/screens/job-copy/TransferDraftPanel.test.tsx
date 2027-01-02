// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { TransferDraft } from '../../generated/TransferDraft';
import type { TransferPost } from '../../generated/TransferPost';
import type { TransferField } from '../../generated/TransferField';
import { TransferDraftPanel } from './TransferDraftPanel';

const field = (over: Partial<TransferField>): TransferField => ({ key: 'k', label: '項目', group: '仕事', kind: 'fact', from: '', need: 'unknown', max_chars: null, options: [], value: '', original: '', basis: null, advice: '', checks: [], stops: [], ...over });
const draft = (over: Partial<TransferDraft> = {}): TransferDraft => ({
  medium: 'aidem', medium_name: 'アイデム', notes: ['取り込めるかは確かめていません。'], files: [['csv', 'CSVを出す']], account: null, account_checks: [], confirmation: null, confirmation_expired: false, source_customer: null,
  source_listing_id: '1001', source_hrh_id: '2002', source_name: '見本の求人', source_findings: [],
  fields: [field({ key: 'VAL02', label: '職種（表示用）', kind: 'text', value: '仕分けスタッフ', original: '仕分けスタッフ' }),
    field({ key: '職種コード', label: '職種の番号', kind: 'choice', checks: ['番号の一覧が公開されていません。'] })],
  created_by: 'a@example.test', created_at: '2026-12-22T03:00:00Z', updated_by: 'a@example.test', updated_at: 't1', ...over,
});
const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });
afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it('案を作り、要確認を出し、直して保存し、確認するまでファイルを出させない', async () => {
  const calls: { method: string; url: string; body: unknown }[] = [];
  let conflict = true;
  vi.stubGlobal('fetch', vi.fn().mockImplementation((url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    calls.push({ method, url, body: typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : null });
    if (method === 'GET') return Promise.resolve(json({ media: [['aidem', 'アイデム'], ['airwork', 'AirWork']], drafts: [], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }));
    if (url.endsWith('/confirm')) return Promise.resolve(json(draft({ updated_at: 't2', confirmation: { by: 'a@example.test', at: '2026-12-22T04:00:00Z', content_hash: 'h' } })));
    if (method === 'POST') return Promise.resolve(json(draft()));
    if (conflict) { conflict = false; return Promise.resolve(json({ code: 'transfer_conflict' }, 409)); }
    return Promise.resolve(json(draft({ updated_at: 't2', fields: draft().fields.map(item => item.key === 'VAL02' ? { ...item, value: '倉庫の仕分け' } : item) })));
  }));
  render(<TransferDraftPanel listingId="1001" />);
  fireEvent.click(await screen.findByRole('button', { name: 'アイデム向けの案を作る' }));
  expect(await screen.findByText('要確認 1件')).toBeTruthy();
  expect(screen.getByText('番号の一覧が公開されていません。')).toBeTruthy();
  // 載せ方の表示は AirWork だけに出す。
  expect(screen.queryByText('お客様の直接の募集として載せます。')).toBeNull();
  expect(screen.getByText(/HRハッカーの求人番号 2002/)).toBeTruthy();
  const file = screen.getByRole<HTMLButtonElement>('button', { name: 'CSVを出す' });
  expect(file.disabled).toBe(true);
  // 確認の前に出せるのは、「未確認」と書いた表だけ。
  const preview = screen.getByRole<HTMLButtonElement>('button', { name: '途中の案を見る表を出す（未確認）' });
  expect(preview.disabled).toBe(false);
  fireEvent.change(screen.getByLabelText('職種（表示用）'), { target: { value: '倉庫の仕分け' } });
  expect(file.disabled).toBe(true);
  const save = screen.getByRole('button', { name: '保存して確かめ直す' });
  fireEvent.click(save);
  expect((await screen.findByRole('alert')).textContent).toContain('ほかの人が先に保存しています');
  // 断られても入力は残る。
  expect(screen.getByLabelText<HTMLTextAreaElement>('職種（表示用）').value).toBe('倉庫の仕分け');
  fireEvent.click(save);
  await waitFor(() => { expect(preview.disabled).toBe(false); });
  expect(file.disabled).toBe(true);
  expect(calls.at(-1)).toEqual({ method: 'PUT', url: '/api/job-copy/listings/1001/transfer-drafts/aidem', body: { values: { VAL02: '倉庫の仕分け', 職種コード: '' }, account: null, base: 't1' } });
  fireEvent.click(screen.getByLabelText('職種の番号の要確認を見ました'));
  fireEvent.click(screen.getByRole('button', { name: 'この内容で確認した' }));
  await waitFor(() => { expect(file.disabled).toBe(false); });
  expect(calls.at(-1)?.url).toBe('/api/job-copy/listings/1001/transfer-drafts/aidem/confirm');
  expect(screen.queryByRole('button', { name: '途中の案を見る表を出す（未確認）' })).toBeNull();
  // 作り直しは確かめてから。
  fireEvent.click(screen.getByRole('button', { name: '元の求人から作り直す' }));
  fireEvent.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: '作り直す' }));
  await waitFor(() => { expect(calls.at(-1)?.body).toEqual({ replaces: 't2' }); });
});

it('AirWork は、アカウントを入れて確認した案だけを転載作業へ渡せる', async () => {
  const account = { client_code: '', login_id: 'login-sample', login_note: '' };
  const airwork = draft({ medium: 'airwork', medium_name: 'AirWork', account, account_checks: ['クライアントコードを入れてください。'] });
  const saved = draft({ ...airwork, updated_at: 't2', account: { ...account, client_code: 'C-SAMPLE' }, account_checks: [] });
  const calls: { method: string; url: string; body: unknown }[] = [];
  vi.stubGlobal('fetch', vi.fn().mockImplementation((url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    calls.push({ method, url, body: typeof init?.body === 'string' ? JSON.parse(init.body) as unknown : null });
    if (method === 'GET') return Promise.resolve(json({ media: [['airwork', 'AirWork']], drafts: [airwork], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }));
    if (method === 'PUT') return Promise.resolve(json(saved));
    return Promise.resolve(json({ ...saved, confirmation: { by: 'b@example.test', at: '2026-12-22T04:00:00Z', content_hash: 'h' } }));
  }));
  render(<TransferDraftPanel listingId="1001" />);
  const confirm = await screen.findByRole<HTMLButtonElement>('button', { name: 'この内容で確認した' });
  const handoff = screen.getByRole<HTMLButtonElement>('button', { name: '転載作業へ渡すファイルを出す' });
  expect([confirm.disabled, handoff.disabled]).toEqual([true, true]);
  fireEvent.change(screen.getByLabelText('クライアントコード'), { target: { value: 'C-SAMPLE' } });
  fireEvent.click(screen.getByRole('button', { name: '保存して確かめ直す' }));
  await waitFor(() => { expect(calls.at(-1)?.method).toBe('PUT'); });
  // 要確認を1件ずつ見るまで、確認できない。
  const seen = await screen.findByLabelText<HTMLInputElement>('職種の番号の要確認を見ました');
  expect(confirm.disabled).toBe(true);
  await waitFor(() => { expect(screen.queryByText(/保存していない変更/)).toBeNull(); });
  fireEvent.click(screen.getByLabelText('職種の番号の要確認を見ました'));
  expect(seen).toBeTruthy();
  await waitFor(() => { expect(confirm.disabled).toBe(false); });
  expect(calls.at(-1)?.body).toMatchObject({ account: { client_code: 'C-SAMPLE', login_id: 'login-sample' }, base: 't1' });
  fireEvent.click(confirm);
  await waitFor(() => { expect(handoff.disabled).toBe(false); });
  expect(calls.at(-1)).toEqual({ method: 'POST', url: '/api/job-copy/listings/1001/transfer-drafts/airwork/confirm', body: { base: 't2', seen: { 職種コード: ['番号の一覧が公開されていません。'] } } });
  fireEvent.change(screen.getByLabelText('職種（表示用）'), { target: { value: '別の文' } });
  expect(handoff.disabled).toBe(true);
});

it('7日を過ぎた確認は、確認し直しと出して渡させない', async () => {
  const old = draft({ medium: 'airwork', account: { client_code: 'C-SAMPLE', login_id: 'login-sample', login_note: '' }, confirmation: { by: 'b@example.test', at: '2026-12-01T04:00:00Z', content_hash: 'h' }, confirmation_expired: true });
  vi.stubGlobal('fetch', vi.fn().mockImplementation(() => Promise.resolve(json({ media: [['airwork', 'AirWork']], drafts: [old], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }))));
  render(<TransferDraftPanel listingId="1001" />);
  expect(await screen.findByText(/確認から7日を過ぎました/)).toBeTruthy();
  fireEvent.click(screen.getByLabelText('職種の番号の要確認を見ました'));
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'この内容で確認した' }).disabled).toBe(false);
  expect(screen.getByRole<HTMLButtonElement>('button', { name: '転載作業へ渡すファイルを出す' }).disabled).toBe(true);
});

const airworkDraft = (over: Partial<TransferDraft>) => draft({ medium: 'airwork', account: { client_code: 'C-SAMPLE', login_id: 'login-sample', login_note: '' }, ...over });

it('直すまで確認できない項目があると確認させず、見た印も付けさせない', async () => {
  const item = airworkDraft({ files: [['xlsx', 'Excelを出す']], fields: [field({ key: 'holiday', label: '休日', need: 'yes', checks: ['必ず書く項目が空です。'], stops: ['必ず書く項目が空です。'] })] });
  vi.stubGlobal('fetch', vi.fn().mockImplementation(() => Promise.resolve(json({ media: [['airwork', 'AirWork']], drafts: [item], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }))));
  render(<TransferDraftPanel listingId="1001" />);
  expect(await screen.findByText('お客様の直接の募集として載せます。')).toBeTruthy();
  expect(await screen.findByText('直すまで確認できない')).toBeTruthy();
  expect(screen.queryByLabelText('休日の要確認を見ました')).toBeNull();
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'この内容で確認した' }).disabled).toBe(true);
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'Excelを出す' }).disabled).toBe(true);
});

it('変えた文章は元の文と並べ、違うところに印を付ける', async () => {
  const item = draft({ fields: [field({ key: 'body', label: '仕事内容', kind: 'text', original: '夜勤なし。\n荷物の仕分け。', value: '夜勤あり。\n荷物の仕分け。', checks: ['元の文から消えた条件の言葉：夜勤なし'] })] });
  vi.stubGlobal('fetch', vi.fn().mockImplementation(() => Promise.resolve(json({ media: [['aidem', 'アイデム']], drafts: [item], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }))));
  const { container } = render(<TransferDraftPanel listingId="1001" />);
  expect(await screen.findByText('元の文')).toBeTruthy();
  expect([...container.querySelectorAll('mark')].map(mark => mark.textContent)).toEqual(['夜勤なし。', '夜勤あり。']);
});

it('元の求人が変わっていたら、確認を断られた理由と違いを出す', async () => {
  const item = airworkDraft({ fields: [], source_findings: ['写していない元の項目　メリット：制服貸与'] });
  vi.stubGlobal('fetch', vi.fn().mockImplementation((_url: string, init?: RequestInit) => Promise.resolve(init?.method === 'POST'
    ? json({ code: 'transfer_source_changed', changes: [{ label: '基本給与 最小', before: '250000', after: '240000' }] }, 409)
    : json({ media: [['airwork', 'AirWork']], drafts: [item], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }))));
  render(<TransferDraftPanel listingId="1001" />);
  const confirm = await screen.findByRole<HTMLButtonElement>('button', { name: 'この内容で確認した' });
  expect(confirm.disabled).toBe(true);
  fireEvent.click(screen.getByLabelText(/^見ました：写していない元の項目/));
  fireEvent.click(confirm);
  expect((await screen.findByRole('alert')).textContent).toContain('元の求人が変わっています');
  expect(within(screen.getByRole('table')).getByText('240000')).toBeTruthy();
});

it('ジモティーのコピーは、確認のあとに、サーバで確かめた文だけを写す', async () => {
  const item = draft({ medium: 'jmty', medium_name: 'ジモティー', fields: [field({ key: 'body', label: '内容', value: '画面の文', original: '画面の文' })] });
  let changed = false;
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  vi.stubGlobal('fetch', vi.fn().mockImplementation((url: string, init?: RequestInit) => {
    if (init?.method === 'POST') return Promise.resolve(json({ ...item, confirmation: { by: 'a@example.test', at: '2026-12-22T04:00:00Z', content_hash: 'h' } }));
    if (!url.endsWith('/files/copy')) return Promise.resolve(json({ media: [['jmty', 'ジモティー']], drafts: [item], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }));
    return Promise.resolve(changed ? json({ code: 'transfer_source_changed', changes: [] }, 409) : json({ values: { body: 'サーバの文' } }));
  }));
  render(<TransferDraftPanel listingId="1001" />);
  const copy = () => screen.getByRole<HTMLButtonElement>('button', { name: 'コピー' });
  await screen.findByRole('button', { name: 'コピー' });
  expect(copy().disabled).toBe(true);
  fireEvent.click(screen.getByRole('button', { name: 'この内容で確認した' }));
  await waitFor(() => { expect(copy().disabled).toBe(false); });
  fireEvent.click(copy());
  await waitFor(() => { expect(writeText).toHaveBeenCalledWith('サーバの文'); });
  changed = true;
  await waitFor(() => { expect(copy().disabled).toBe(false); });
  fireEvent.click(copy());
  expect(await screen.findByText(/元の求人が変わっています/)).toBeTruthy();
  expect(writeText).toHaveBeenCalledTimes(1);
});

it('根拠のはっきりした候補は一覧で1回で確認し、弱い候補は1つずつ見る', async () => {
  const strong = (key: string, label: string) => field({ key, label, value: '01', options: [['01', 'なし'], ['02', 'あり']], basis: { origin: '前の案。a@example.testさんが12月24日に確認', text: '', weak: false, ask: '' }, checks: [`候補を入れました（${label}）。`] });
  const weak = field({ key: 'smoking', label: '喫煙所', value: '屋外', basis: { origin: '元の求人の受動喫煙対策', text: '屋外に喫煙所あり', weak: true, ask: '確かめてください。' }, checks: ['候補を入れました（喫煙所）。'] });
  const banned = field({ key: 'note', label: '補足', value: '文', advice: '年齢に触れない書き方に直してください。', checks: ['見てください。'] });
  const item = airworkDraft({ fields: [strong('a', '出向'), strong('b', '一律の手当'), weak, banned] });
  const posts: unknown[] = [];
  vi.stubGlobal('fetch', vi.fn().mockImplementation((_url: string, init?: RequestInit) => {
    if (init?.method === 'POST') { posts.push(JSON.parse(init.body as string)); return Promise.resolve(json({ ...item, confirmation: { by: 'b@example.test', at: '2026-12-24T04:00:00Z', content_hash: 'h' } })); }
    return Promise.resolve(json({ media: [['airwork', 'AirWork']], drafts: [item], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }));
  }));
  render(<TransferDraftPanel listingId="1001" />);
  const table = within(await screen.findByRole('region', { name: 'まとめて確かめる候補' }));
  expect(table.getAllByText('前の案。a@example.testさんが12月24日に確認')).toHaveLength(2);
  expect(table.queryByText('喫煙所')).toBeNull();
  // まとめて確かめる項目には、1 つずつの印を出さない。
  expect(screen.queryByLabelText('出向の要確認を見ました')).toBeNull();
  expect(screen.getByText('年齢に触れない書き方に直してください。')).toBeTruthy();
  const confirm = screen.getByRole<HTMLButtonElement>('button', { name: 'この内容で確認した' });
  fireEvent.click(table.getByRole('button', { name: '2件をまとめて確認した' }));
  expect(table.getByText('2件を確認しました。')).toBeTruthy();
  expect(confirm.disabled).toBe(true);
  fireEvent.click(screen.getByLabelText('喫煙所の要確認を見ました'));
  fireEvent.click(screen.getByLabelText('補足の要確認を見ました'));
  expect(confirm.disabled).toBe(false);
  fireEvent.click(confirm);
  await waitFor(() => { expect(posts).toHaveLength(1); });
  expect(posts[0]).toMatchObject({ seen: { a: ['候補を入れました（出向）。'], b: ['候補を入れました（一律の手当）。'], smoking: ['候補を入れました（喫煙所）。'], note: ['見てください。'] } });
  // 候補を直したら、保存するまでまとめて確認できない。
  fireEvent.click(table.getByRole('button', { name: '取り消す' }));
  fireEvent.change(screen.getByLabelText('出向'), { target: { value: '02' } });
  expect(table.getByText('直しました（保存前）')).toBeTruthy();
  expect(table.getByRole<HTMLButtonElement>('button', { name: '2件をまとめて確認した' }).disabled).toBe(true);
});

const post = (over: Partial<TransferPost>): TransferPost => ({ id: 'p1', medium: 'aidem', posted: true, private: true, media_ref: 'JOB-1', by: 'b@example.test', at: '2026-12-23T03:00:00Z', voided: null, ...over });
const ready = () => draft({ fields: [field({ key: 'VAL02', value: '仕分け' })], confirmation: { by: 'a@example.test', at: '2026-12-22T04:00:00Z', content_hash: 'h' } });

it('入れた記録があれば知らせ、見たと印を付けるまでファイルを出させない。新しい記録が増えたら印を外す', async () => {
  const urls: string[] = [];
  const newer = post({ id: 'p2', posted: false, private: null, media_ref: '', by: 'c@example.test' });
  vi.stubGlobal('fetch', vi.fn().mockImplementation((url: string) => {
    urls.push(url);
    return Promise.resolve(url.includes('/files/') ? json({ code: 'transfer_already_posted', posts: [post({}), newer] }, 409)
      : json({ media: [['aidem', 'アイデム']], drafts: [ready()], posts: [post({}), post({ id: 'p0', voided: { by: 'b@example.test', at: '2026-12-23T04:00:00Z' } })], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }));
  }));
  render(<TransferDraftPanel listingId="1001" />);
  expect(await screen.findByText('この求人は、もうアイデムに入れた記録があります。')).toBeTruthy();
  const box = screen.getByLabelText<HTMLInputElement>('記録を見て確かめた。このまま進める');
  const file = screen.getByRole<HTMLButtonElement>('button', { name: 'CSVを出す' });
  const start = screen.getByRole<HTMLButtonElement>('button', { name: '入れ始める' });
  expect([file.disabled, start.disabled]).toEqual([true, true]);
  expect(screen.getByRole('button', { name: /^アイデム/ }).textContent).toContain('入れた記録あり');
  fireEvent.click(box);
  expect([file.disabled, start.disabled]).toEqual([false, false]);
  fireEvent.click(file);
  await waitFor(() => { expect(box.checked).toBe(false); });
  expect(urls.at(-1)).toBe('/api/job-copy/listings/1001/transfer-drafts/aidem/files/csv?seen=p1');
  expect(file.disabled).toBe(true);
  expect(screen.getAllByText(/c@example\.test/).length).toBeGreaterThan(0);
});

it('入れ始めと入れたことを記録し、押し直しは同じ番号で送る', async () => {
  const bodies: Record<string, unknown>[] = [];
  let fail = true;
  const mine = post({ posted: false, private: null, media_ref: '', by: 'a@example.test' });
  vi.stubGlobal('fetch', vi.fn().mockImplementation((_: string, init?: RequestInit) => {
    if (typeof init?.body !== 'string') return Promise.resolve(json({ media: [['aidem', 'アイデム']], drafts: [ready()], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }));
    const body = JSON.parse(init.body) as Record<string, unknown>;
    bodies.push(body);
    if (body.kind === 'started') return Promise.resolve(json([mine]));
    if (fail) { fail = false; return Promise.resolve(json({ code: 'transfer_unavailable' }, 503)); }
    return Promise.resolve(json([mine, post({ id: 'p2', by: 'a@example.test', private: false, media_ref: '' })]));
  }));
  render(<TransferDraftPanel listingId="1001" />);
  const start = await screen.findByRole<HTMLButtonElement>('button', { name: '入れ始める' });
  fireEvent.click(start);
  expect(await screen.findByText('入れ始めたことを記録しました。')).toBeTruthy();
  // 自分の入れ始めだけなら、知らせも止めもしない。
  expect(start.disabled).toBe(true);
  expect(screen.getByRole<HTMLButtonElement>('button', { name: 'CSVを出す' }).disabled).toBe(false);
  fireEvent.click(screen.getByRole('button', { name: '入れた' }));
  const save = screen.getByRole<HTMLButtonElement>('button', { name: '入れたことを記録する' });
  fireEvent.click(screen.getByLabelText('公開されている'));
  expect(save.disabled).toBe(true);
  fireEvent.click(screen.getByLabelText('番号もURLも画面に出ていない'));
  fireEvent.click(save);
  expect((await screen.findByRole('alert')).textContent).toContain('つながりません');
  fireEvent.click(save);
  expect(await screen.findByText('入れたことを記録しました。')).toBeTruthy();
  expect(bodies[1]).toMatchObject({ kind: 'posted', private: false, media_ref: '' });
  expect(bodies[2]).toEqual(bodies[1]);
  expect(bodies[0]?.id).not.toBe(bodies[1]?.id);
  expect(screen.getByText('この求人は、もうアイデムに入れた記録があります。')).toBeTruthy();
});

it('画面に1件ずつ入れる媒体は、確認のあとに入力用の一覧を開き、項目ごとに写せる', async () => {
  const confirmation = { by: 'a@example.test', at: '2026-12-22T04:00:00Z', content_hash: 'h' };
  const item = draft({ files: [['copy', '入力用の一覧を開く'], ['xlsx', 'Excelを出す']], confirmation, fields: [field({ key: 'VAL02', label: '職種（表示用）', value: '仕分け', original: '仕分け' })] });
  let changed = true;
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  vi.stubGlobal('fetch', vi.fn().mockImplementation((url: string) => {
    if (!url.endsWith('/files/copy')) return Promise.resolve(json({ media: [['aidem', 'アイデム']], drafts: [item], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }));
    return Promise.resolve(changed ? json({ code: 'transfer_source_changed', changes: [{ label: '基本給与 最小', before: '250000', after: '240000' }] }, 409)
      : json({ values: {}, entries: [{ group: '仕事', label: '給与の種類', text: '月給' }, { group: '仕事', label: '仕事内容', text: '荷物の仕分け。\n運搬。' }] }));
  }));
  render(<TransferDraftPanel listingId="1001" />);
  const open = await screen.findByRole('button', { name: '入力用の一覧を開く' });
  // 元の求人が変わっていたら、一覧を出さずに違いを出す。
  fireEvent.click(open);
  expect(await screen.findByText('240000')).toBeTruthy();
  expect(screen.queryByRole('region', { name: '入力用の一覧' })).toBeNull();
  changed = false;
  fireEvent.click(open);
  const list = within(await screen.findByRole('region', { name: '入力用の一覧' }));
  expect(list.getByText('月給')).toBeTruthy();
  fireEvent.click(list.getByRole('button', { name: '仕事内容をコピー' }));
  await waitFor(() => { expect(writeText).toHaveBeenCalledWith('荷物の仕分け。\n運搬。'); });
  fireEvent.click(list.getByLabelText('仕事内容を入れた'));
  expect(list.getByRole('status').textContent).toContain('2項目のうち1項目');
  // 案を直し始めたら、古い一覧は出さない。
  fireEvent.change(screen.getByLabelText('職種（表示用）'), { target: { value: '倉庫の仕分け' } });
  expect(screen.queryByRole('region', { name: '入力用の一覧' })).toBeNull();
});

it('入力用の一覧も、記録を見た印を付けてから開き、記録が増えたら隠す', async () => {
  const urls: string[] = [];
  const old = post({}), newer = post({ id: 'p2' });
  let more = false;
  const item = { ...ready(), files: [['copy', '入力用の一覧を開く'], ['xlsx', 'Excelを出す']] };
  vi.stubGlobal('fetch', vi.fn().mockImplementation((url: string, init?: RequestInit) => {
    urls.push(url);
    if (init?.method === 'POST') return Promise.resolve(json([old, newer]));
    if (!url.includes('/files/copy')) return Promise.resolve(json({ media: [['aidem', 'アイデム']], drafts: [item], posts: [old], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false }));
    return Promise.resolve(more ? json({ code: 'transfer_already_posted', posts: [old, newer, post({ id: 'p3', by: 'c@example.test' })] }, 409)
      : json({ values: {}, entries: [{ group: '仕事', label: '仕事内容', text: '荷物の仕分け' }] }));
  }));
  render(<TransferDraftPanel listingId="1001" />);
  const open = await screen.findByRole<HTMLButtonElement>('button', { name: '入力用の一覧を開く' });
  const box = screen.getByLabelText<HTMLInputElement>('記録を見て確かめた。このまま進める');
  const region = () => screen.queryByRole('region', { name: '入力用の一覧' });
  expect(open.disabled).toBe(true);
  fireEvent.click(box);
  fireEvent.click(open);
  await waitFor(() => { expect(region()).toBeTruthy(); });
  expect(urls.at(-1)).toBe('/api/job-copy/listings/1001/transfer-drafts/aidem/files/copy?seen=p1');
  // 一覧を開いたまま記録が増えたら、隠して知らせ直す。
  fireEvent.click(screen.getByRole('button', { name: '入れた' }));
  fireEvent.click(screen.getByLabelText('公開されている'));
  fireEvent.click(screen.getByLabelText('番号もURLも画面に出ていない'));
  fireEvent.click(screen.getByRole('button', { name: '入れたことを記録する' }));
  await waitFor(() => { expect(box.checked).toBe(false); });
  expect(region()).toBeNull();
  // 開くときに断られたら、返ってきた記録を出す。
  more = true;
  fireEvent.click(box);
  fireEvent.click(open);
  await waitFor(() => { expect(screen.getAllByText(/c@example\.test/).length).toBeGreaterThan(0); });
  expect(box.checked).toBe(false);
  expect(region()).toBeNull();
});

it('同じ求人がもう公開中の媒体は案を作らせず、決めきれない・読めないときは先頭で知らせる', async () => {
  const live = (same: boolean) => [{ medium: 'airwork', same, more: 0, jobs: [{ listing_id: '3003', title: '合成の公開中の求人', place: '見本市', other_deal: !same, matched: true }] }];
  const show = async (over: object) => {
    vi.stubGlobal('fetch', vi.fn().mockImplementation(() => Promise.resolve(json({ media: [['airwork', 'AirWork'], ['aidem', 'アイデム']], drafts: [], posts: [], me: 'a@example.test', live: [], live_unread: false, live_company_unread: false, ...over }))));
    render(<TransferDraftPanel listingId="1001" />);
    await screen.findByRole('group', { name: '媒体' });
  };
  const create = () => screen.queryByRole('button', { name: 'AirWork向けの案を作る' });
  await show({ live: live(true) });
  expect(screen.getByText(/もう公開中です/)).toBeTruthy();
  expect(screen.getByRole('link', { name: '合成の公開中の求人' }).getAttribute('href')).toBe('/app/job-copy?listing=3003');
  expect(create()).toBeNull();
  fireEvent.click(screen.getByRole('button', { name: /アイデム/ }));
  expect(screen.getByText(/ここでは見られません/)).toBeTruthy();
  cleanup();
  await show({ live: live(false), live_company_unread: true });
  expect(screen.getByText(/別の取引の求人。求人名と勤務地が同じ/)).toBeTruthy();
  expect(screen.getByText(/ほかの取引の求人は見られませんでした/)).toBeTruthy();
  expect(screen.getByText(/同じ求人でないか確かめてください/)).toBeTruthy();
  expect(create()).not.toBeNull();
  cleanup();
  await show({ live_unread: true });
  expect(screen.getByRole('alert').textContent).toContain('読めませんでした');
});
