import { describe, expect, it } from 'vitest';
import { interactionsFromDetail } from './dealInteractions';

// 人・会社・文は作り物。
describe('担当と管理者でないため外した議事と電話の要約（D275）', () => {
  it('中身の代わりに約束の件数を出し、AI 要約の印を付けない', () => {
    const data = interactionsFromDetail({
      meta: { found: true, elsewhere: 'ok' },
      events: [
        { kind: 'mtg', date: '2030-01-10', subject: '見本の会議', extracted: true, risk: '中', todo: null, text_hidden: true, hidden_promises: 2 },
        { kind: 'call', date: '2030-01-09', duration_sec: 90, summary: { summary: null, next_action: null, concern: null, text_hidden: true, hidden_promises: 1 } },
      ],
    });
    const [mtg, call] = data.items;
    expect(mtg?.details).toEqual([
      { label: '約束', text: '約束が 2 件あります（中身はこの案件の担当と管理者だけが見られます）' },
      { label: 'リスク', text: '中' },
    ]);
    expect(mtg?.ai).toBe(false);
    expect(call?.details).toEqual([{ label: 'AI 要約', text: '約束が 1 件あります（中身はこの案件の担当と管理者だけが見られます）' }]);
    expect(call?.line).toBe('通話 1分30秒');
  });
});
