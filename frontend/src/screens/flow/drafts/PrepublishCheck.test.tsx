// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowDraft } from '../../../generated/FlowDraft';
import type { FlowDraftResponse } from '../../../generated/FlowDraftResponse';
import type { FlowRecordValue } from '../../../generated/FlowRecordValue';
import type { FlowTask } from '../../../generated/FlowTask';
import { todayJst } from '../../crm/callResultModel';
import PrepublishCheck from './PrepublishCheck';

const task = { key: 'J20b:9001:1', object_id: '9001' } as FlowTask;
const draft = (id: string): FlowDraft => ({
  id, kind: 'checklist', audience: 'owner', hidden_sources: 0, files: [], title: `架空の${id}`, body_text: '・指摘',
  mail: null, fields: [], sources: [], warnings: [], would_write: [], would_send: [], choose: 'all', switch: null,
  built_at: '2026-12-15T01:00:00Z',
});
const record: FlowRecordValue = {
  deal_id: '9001', kind: 'prepublish_ok', sub_id: '12', value: '2026-12-14', by: 'cs@example.test', at: '2026-12-14T01:00:00Z',
};

function show(owner: boolean, records: FlowRecordValue[] = [record]) {
  const save = vi.fn<(kind: string, value: string, subId?: string) => Promise<boolean>>().mockResolvedValue(true);
  const response: FlowDraftResponse = {
    key: task.key, built_at: '', groups: [], records, problems: [], viewer_is_owner: owner, viewer_can_settle: false,
  };
  render(
    <PrepublishCheck
      task={task} response={response} busy={false} saveRecord={save} act={vi.fn()} settle={vi.fn()}
      group={{ drafter: 'prepublish_check', label: '', error: null, hidden_drafts: 0, actions: [], drafts: ['listing-11', 'listing-12', 'none'].map(draft) }}
    />,
  );
  return save;
}

afterEach(() => { cleanup(); });

it('求人ごとに今日の日付で記録し、記録済みは取り消せる', () => {
  const save = show(true);
  const buttons = screen.getAllByRole('button', { name: /^掲載前の確認をした|確認を取り消す/ });
  // 求人の無いときの下書きには出さない
  expect(buttons).toHaveLength(2);
  fireEvent.click(screen.getByRole('button', { name: '掲載前の確認をした（架空のlisting-11）' }));
  expect(save).toHaveBeenLastCalledWith('prepublish_ok', todayJst(), '11');
  fireEvent.click(screen.getByRole('button', { name: '確認を取り消す（架空のlisting-12）' }));
  expect(save).toHaveBeenLastCalledWith('prepublish_ok', '', '12');
});

it('担当でない人には記録のボタンを出さない', () => {
  show(false);
  expect(screen.queryByRole('button', { name: /確認をした|取り消す/ })).toBeNull();
});

it('「直しが要る」を入れると、今の求人を直す入口と、直した後の確認を出す', () => {
  const save = show(true);
  fireEvent.click(screen.getByRole('button', { name: '直しが要る（架空のlisting-11）' }));
  expect(save).toHaveBeenLastCalledWith('prepublish_fix', todayJst(), '11');
  cleanup();
  const again = show(true, [{ ...record, kind: 'prepublish_fix', sub_id: '11' }]);
  expect(screen.getByRole('link', { name: '今の求人を直す' }).getAttribute('href')).toBe('/app/job-copy?deal=9001&listing=11');
  expect(screen.getByText('直して、確認をした')).toBeTruthy();
  fireEvent.click(screen.getByRole('button', { name: '「直しが要る」を取り消す（架空のlisting-11）' }));
  expect(again).toHaveBeenLastCalledWith('prepublish_fix', '', '11');
});
