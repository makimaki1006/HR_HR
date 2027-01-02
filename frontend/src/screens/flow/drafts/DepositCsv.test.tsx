// @vitest-environment happy-dom
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import type { FlowBill } from '../../../generated/FlowBill';
import type { FlowDepositCheck } from '../../../generated/FlowDepositCheck';
import { DepositCsv } from './DepositCsv';

const bill = (company: string): FlowBill => ({
  company, amount: '110,000 円', stage: '着金待ち', due_on: '2026-12-31', invoice_no: null, note: '', hubspot_url: '',
});
const result: FlowDepositCheck = {
  from: '2026-12-01', until: '2026-12-31', columns: '日付・入金額・振込人', late: [bill('架空山')], late_hidden: null, warnings: ['1 行を読めません'],
  rows: [
    { line: '2 行目', on: '2026-12-25', payer: 'カクウウミ', amount: '110,000 円', group: 'to_move', reason: '名義と金額が同じ', bills: [bill('架空海')] },
    { line: '3 行目', on: '2026-12-26', payer: 'ナゾ', amount: '999 円', group: 'none', reason: '', bills: [] },
  ],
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

it('CSV を選ぶと照らした結果を分けて出し、読めなければ理由を出す', async () => {
  answer([result, 200], [{ ...result, late: [], late_hidden: '区分が読めない行があります' }, 200], [{ code: 'invalid', message: '日付の列が見つかりません' }, 400]);
  render(<DepositCsv busy={false} />);
  const pick = () => {
    fireEvent.change(screen.getByLabelText('明細の CSV'), { target: { files: [new File(['a'], '架空.csv')] } });
  };
  pick();
  expect(await screen.findByText(/着金済み」へ移す（1 件）/)).toBeTruthy();
  expect(screen.getByText(/合う請求が見つからない入金（1 件）/)).toBeTruthy();
  expect(screen.getByText(/入金が見つからない請求（1 件）/)).toBeTruthy();
  expect(screen.getByText('▲ 1 行を読めません')).toBeTruthy();
  pick();
  expect(await screen.findByText('▲ 区分が読めない行があります')).toBeTruthy();
  expect(screen.getByText(/入金が見つからない請求（分かりません）/)).toBeTruthy();
  pick();
  expect((await screen.findByRole('alert')).textContent).toBe('日付の列が見つかりません');
  expect(screen.queryByText('架空海')).toBeNull();
});
