// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowOrderFormRead } from '../../../generated/FlowOrderFormRead';
import type { FlowOrderFormValues } from '../../../generated/FlowOrderFormValues';
import type { FlowTask } from '../../../generated/FlowTask';
import { OrderPdfPanel } from './OrderPdf';

const read: FlowOrderFormRead = {
  values: {
    company: '株式会社架空', corporate_name: null, subtotal: 450000, tax: 45000, total: 495000,
    lines: [{ plan: '架空プラン', unit_price: 150000, months: 3, start: null, end: '2027-04-30' }],
    from_pdf: true, left: 1, left_checked: false, others_checked: false, edited: [],
  },
  problems: ['開始日を読めません'],
  unread: ['備考: 架空の一文'],
};

/** apiUpload は XMLHttpRequest を使うので、応答だけ差し替える。 */
function answer(...answers: [unknown, number][]): string[] {
  const paths: string[] = [];
  vi.stubGlobal('XMLHttpRequest', class {
    status = 200;
    responseText = '';
    responseURL = '';
    responseType = '';
    upload = {};
    onload: (() => void) | null = null;
    open(_method: string, path: string) { paths.push(path); }
    setRequestHeader() { /* 見ない */ }
    getResponseHeader() { return 'application/json'; }
    abort() { /* 使わない */ }
    send() {
      const [body, status] = answers.shift() ?? [null, 500];
      this.status = status;
      this.responseText = JSON.stringify(body);
      this.onload?.();
    }
  });
  return paths;
}

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

it('PDF を選ぶと読んだ値が欄に入り、読めない欄は空のまま。直して確かめた値だけを残す', async () => {
  const paths = answer([read, 200]);
  const save = vi.fn<(kind: string, value: string) => Promise<boolean>>().mockResolvedValue(true);
  render(
    <OrderPdfPanel
      task={{ object_id: '9001' } as FlowTask}
      response={{ key: '', built_at: '', groups: [], records: [], problems: [], viewer_is_owner: true, viewer_can_settle: false }}
      busy={false}
      saveRecord={save}
    />,
  );
  const pdf = new File(['%PDF-'], '架空.pdf', { type: 'application/pdf' });
  fireEvent.change(screen.getByLabelText('PDF のファイル'), { target: { files: [pdf] } });
  const start = await screen.findByLabelText<HTMLInputElement>('開始日 ▲ 空');
  expect(paths[0]).toBe('/api/flow/order-form/9001/read');
  expect(screen.getByLabelText<HTMLInputElement>('小計（税別）').value).toBe('450000');
  expect(save).not.toHaveBeenCalled();
  fireEvent.change(start, { target: { value: '2027-02-01' } });
  expect(screen.getByLabelText('開始日 ● 人が直した')).toBe(start);
  fireEvent.click(screen.getByRole('checkbox', { name: /読んでいない 1 か所/ }));
  fireEvent.click(screen.getByRole('button', { name: 'この値で照らす' }));
  await screen.findByText(/この値で照らしました/);
  const [kind, value] = save.mock.calls[0] ?? ['', '{}'];
  const sent = JSON.parse(value) as FlowOrderFormValues;
  expect(kind).toBe('order_form');
  expect(sent.lines[0]?.start).toBe('2027-02-01');
  expect([sent.edited, sent.from_pdf, sent.left_checked, sent.others_checked]).toEqual([['開始日'], true, true, false]);
});
