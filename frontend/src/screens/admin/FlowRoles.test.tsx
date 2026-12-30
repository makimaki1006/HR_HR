// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CandidateRow } from '../../generated/CandidateRow';
import type { FlowRolesResponse } from '../../generated/FlowRolesResponse';
import { FIXTURE, FlowRolesPanel } from './FlowRoles';
import { adminApiPath, parseAdminRoute } from './route';

interface Call {
  url: string;
  method: string;
  body: unknown;
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

/** fetch を差し替える。呼ばれた内容を返す */
function stub(handler: (call: Call) => Response): Call[] {
  const calls: Call[] = [];
  vi.stubGlobal(
    'fetch',
    vi.fn((url: string, init?: RequestInit) => {
      const call: Call = {
        url,
        method: init?.method ?? 'GET',
        body: typeof init?.body === 'string' ? (JSON.parse(init.body) as unknown) : null,
      };
      calls.push(call);
      return Promise.resolve(handler(call));
    }),
  );
  return calls;
}

const BASE_ROW: CandidateRow = {
  role: 'SV',
  unit: 'BPO',
  unit_note: '',
  function: 'CS',
  email: 'leader@example.com',
  name: '架空 一郎',
  teams: ['BPO_リクロジ'],
  confidence: 'mid',
  evidence: [
    {
      source: 'owner_history',
      count: 12,
      window_days: 90,
      text: '直近 90 日に、ほかの人の取引 12 件の担当をまとめて付け替えた（1 回・担当の変更履歴から）',
    },
  ],
  evidence_text: '直近 90 日に、ほかの人の取引 12 件の担当をまとめて付け替えた（1 回・担当の変更履歴から）',
  also_roles: ['事業部長'],
  confirmable: true,
  confirmed_state: 'none',
  changed: false,
  change_note: '',
  dismissed: false,
};

const OTHER_ROW: CandidateRow = {
  ...BASE_ROW,
  role: '事業部長',
  unit: 'BPO・FS',
  function: '',
  also_roles: ['SV'],
};

function row(over: Partial<CandidateRow> = {}): CandidateRow {
  return { ...BASE_ROW, ...over };
}

function withRows(rows: CandidateRow[], extra: Partial<FlowRolesResponse> = {}): FlowRolesResponse {
  return { ...FIXTURE, rows, ...extra };
}

const posts = (calls: Call[]): Call[] => calls.filter((c) => c.method === 'POST');

beforeEach(() => {
  window.history.replaceState(null, '', '/app/admin?view=flow-roles');
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('担当の対応表の候補', () => {
  it('画面の経路は ?view=flow-roles', () => {
    expect(parseAdminRoute('?view=flow-roles')).toEqual({ view: 'flow-roles' });
    expect(adminApiPath({ view: 'flow-roles' })).toBe('/api/flow/roles/candidates');
  });

  it('候補の表に、役割・ユニット・人・根拠（件数つき）・確からしさが出る', async () => {
    const calls = stub(() => json(FIXTURE));
    render(<FlowRolesPanel />);
    const tr = await screen.findByTestId('flow-role-SV-leader@example.com');
    const text = tr.textContent;
    expect(text).toContain('SV');
    expect(text).toContain('BPO');
    expect(text).toContain('架空 一郎');
    expect(text).toContain('leader@example.com');
    expect(text).toContain('まとめて付け替えた');
    expect(text).toContain('12 件');
    expect(text).toContain('90 日分');
    expect(text).toContain('中 ○');
    expect(text).toContain('同じ人が次の役割の候補でもあります: 事業部長');
    expect(text).toContain('変わった');
    // 開くだけでは何も送らない (読むだけ)
    expect(posts(calls)).toHaveLength(0);
    expect(calls[0]?.url).toBe('/api/flow/roles/candidates');
  });

  it('確かめられない役割には、確かめるボタンが無く理由が出る', async () => {
    stub(() => json(FIXTURE));
    render(<FlowRolesPanel />);
    const tr = await screen.findByTestId('flow-role-ユニット長-unit@example.com');
    expect(within(tr).queryByRole('button', { name: 'このまま確かめる' })).toBeNull();
    expect(tr.textContent).toContain('流れの見張り役の表にまだ無い役割なので、確かめられません');
    expect(within(tr).getByRole('button', { name: '直す' })).toBeTruthy();
    expect(within(tr).getByRole('button', { name: '外す' })).toBeTruthy();
    expect(tr.textContent).toContain('HubSpot のチームに入っていません');
  });

  it('「このまま確かめる」を押した行だけが、確かめた対応に入る', async () => {
    const calls = stub((c) => {
      if (c.method === 'POST') {
        return json(
          withRows([row({ confirmed_state: 'same' }), OTHER_ROW], {
            confirmed: [
              {
                role: 'SV',
                email: 'leader@example.com',
                name: '架空 一郎',
                unit: 'BPO',
                decided_by: 'owner@example.com',
                decided_at: '2026-12-30T09:10:00+09:00',
                teams: ['BPO_リクロジ'],
              },
            ],
          }),
        );
      }
      return json(FIXTURE);
    });
    render(<FlowRolesPanel />);
    const tr = await screen.findByTestId('flow-role-SV-leader@example.com');
    fireEvent.click(within(tr).getByRole('button', { name: 'このまま確かめる' }));
    await screen.findByTestId('flow-roles-confirmed');
    expect(posts(calls)).toHaveLength(1);
    expect(posts(calls)[0]?.url).toBe('/api/flow/roles/decide');
    expect(posts(calls)[0]?.body).toMatchObject({
      role: 'SV',
      email: 'leader@example.com',
      action: 'confirm',
      unit: 'BPO',
    });
    // 確かめた対応に SV だけが出る (ほかの役割は候補のまま)
    const confirmed = screen.getByTestId('flow-roles-confirmed');
    expect(confirmed.textContent).toContain('SV');
    expect(confirmed.textContent).toContain('leader@example.com');
    expect(confirmed.textContent).not.toContain('事業部長');
    expect(screen.getByTestId('flow-roles-message').textContent).toContain('保存しました');
    // 確かめた行は「確かめを外す」に変わる
    const after = screen.getByTestId('flow-role-SV-leader@example.com');
    expect(within(after).getByRole('button', { name: '確かめを外す' })).toBeTruthy();
    expect(within(after).queryByRole('button', { name: 'このまま確かめる' })).toBeNull();
  });

  it('「外す」を押すと、外した行に出て、確かめた対応には入らない', async () => {
    const calls = stub((c) =>
      c.method === 'POST' ? json(withRows([row({ dismissed: true })])) : json(FIXTURE),
    );
    render(<FlowRolesPanel />);
    const tr = await screen.findByTestId('flow-role-SV-leader@example.com');
    fireEvent.click(within(tr).getByRole('button', { name: '外す' }));
    await screen.findByTestId('flow-roles-dismissed');
    expect(posts(calls)[0]?.body).toMatchObject({ role: 'SV', action: 'dismiss' });
    expect(screen.getByTestId('flow-roles-dismissed').textContent).toContain('leader@example.com');
    expect(screen.queryByTestId('flow-roles-confirmed')).toBeNull();
    expect(screen.getByText(/まだ確かめた対応はありません/)).toBeTruthy();
  });

  it('「直す」で役割と人を変えて確かめると、元の行を外す記録も添える', async () => {
    const calls = stub(() => json(FIXTURE));
    render(<FlowRolesPanel />);
    const tr = await screen.findByTestId('flow-role-SV-leader@example.com');
    fireEvent.click(within(tr).getByRole('button', { name: '直す' }));
    const form = await screen.findByTestId('flow-roles-edit');
    fireEvent.change(within(form).getByLabelText('役割'), { target: { value: 'マネージャー' } });
    fireEvent.change(within(form).getByLabelText('人（メール）'), {
      target: { value: 'new@example.com' },
    });
    fireEvent.change(within(form).getByLabelText('ユニット'), { target: { value: 'FS' } });
    fireEvent.click(within(form).getByRole('button', { name: '直して確かめる' }));
    await waitFor(() => {
      expect(posts(calls)).toHaveLength(1);
    });
    expect(posts(calls)[0]?.body).toMatchObject({
      role: 'マネージャー',
      email: 'new@example.com',
      action: 'confirm',
      unit: 'FS',
      from_role: 'SV',
      from_email: 'leader@example.com',
    });
  });

  it('確かめた人と違う候補には、確かめるボタンが出ない', async () => {
    stub(() =>
      json(
        withRows([row({ confirmed_state: 'different' })], {
          confirmed: [
            {
              role: 'SV',
              email: 'other@example.com',
              name: '架空 四郎',
              unit: 'BPO',
              decided_by: 'owner@example.com',
              decided_at: '2026-12-30T09:10:00+09:00',
              teams: ['BPO_リクロジ'],
            },
          ],
        }),
      ),
    );
    render(<FlowRolesPanel />);
    const tr = await screen.findByTestId('flow-role-SV-leader@example.com');
    expect(within(tr).queryByRole('button', { name: 'このまま確かめる' })).toBeNull();
    expect(tr.textContent).toContain('確かめた人と違う候補です');
    expect(within(tr).getByRole('button', { name: '外す' })).toBeTruthy();
    expect(screen.getByTestId('flow-roles-confirmed').textContent).toContain('other@example.com');
  });

  it('保存に失敗したら、理由が出て、確かめた対応は変わらない', async () => {
    const calls = stub((c) =>
      c.method === 'POST'
        ? json(
            {
              error: 'role_taken',
              message:
                '役割「SV」はすでに別の人が確かめ済みです。置き換えるには、先に確かめた人を外してください',
            },
            409,
          )
        : json(FIXTURE),
    );
    render(<FlowRolesPanel />);
    const tr = await screen.findByTestId('flow-role-SV-leader@example.com');
    fireEvent.click(within(tr).getByRole('button', { name: 'このまま確かめる' }));
    const alert = await screen.findByTestId('flow-roles-error');
    expect(alert.textContent).toContain('すでに別の人が確かめ済みです');
    expect(screen.queryByTestId('flow-roles-confirmed')).toBeNull();
    expect(posts(calls)).toHaveLength(1);
  });

  it('オーナーと管理者以外は、403 の文面が出る', async () => {
    stub(() =>
      json({ error: 'owner_or_admin_only', message: 'この画面は、オーナーと管理者だけが見られます' }, 403),
    );
    render(<FlowRolesPanel />);
    const alert = await screen.findByTestId('flow-roles-error');
    expect(alert.textContent).toContain('オーナーと管理者だけ');
  });

  it('HubSpot を読み直すと、refresh=1 で読み直す', async () => {
    const calls = stub(() => json(FIXTURE));
    render(<FlowRolesPanel />);
    await screen.findByTestId('flow-roles-table');
    fireEvent.click(screen.getByRole('button', { name: 'HubSpot を読み直す' }));
    await waitFor(() => {
      expect(calls.length).toBeGreaterThan(1);
    });
    expect(calls[calls.length - 1]?.url).toContain('refresh=1');
    expect(posts(calls)).toHaveLength(0);
  });

  it('架空の見本では、保存しない', async () => {
    window.history.replaceState(null, '', '/app/admin?view=flow-roles&mode=fixture');
    const calls = stub(() => json(FIXTURE));
    render(<FlowRolesPanel />);
    const tr = await screen.findByTestId('flow-role-SV-leader@example.com');
    fireEvent.click(within(tr).getByRole('button', { name: 'このまま確かめる' }));
    expect(await screen.findByTestId('flow-roles-message')).toBeTruthy();
    expect(calls).toHaveLength(0);
    expect(screen.queryByTestId('flow-roles-confirmed')).toBeNull();
  });
});
