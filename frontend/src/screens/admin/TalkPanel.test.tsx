// @vitest-environment happy-dom
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { parseAdminRoute, adminHref } from './route';
import { ApoBreakdownView, TalkCallsTable, TalkDetailView, TalkPanel, TalkSummaryTable, type TalkRoute } from './TalkPanel';
import { activePeriod, callStatusText, describeDays, fixtureApo, fixtureCalls, fixtureDetail, fixtureSummary, periodRange, sortPeople, judgeItem, judgeAppointment, donePct, workerProblemText } from './talkModel';

afterEach(cleanup);

const summary = fixtureSummary('2026-10-19', '2026-10-19', '');
const rowOf = (name: string) => within(screen.getByTestId('talk-table')).getByText(name).closest('tr') as HTMLElement;
const route = (patch: Partial<TalkRoute> = {}): TalkRoute => ({ view: 'talk', from: '2026-10-19', to: '2026-10-19', team: '', subteams: '', owner: '', call: '', people: '', only: '', cmp_from: '', cmp_to: '', vs_team: '', tab: '', ...patch });

describe('トークの振り返り: 人ごとの表', () => {
  it('アポ率は小数2桁、印のセルだけ目立たせる', () => {
    const { unmount } = render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    // 数字のタブ: 名前・チーム・発信数・架電数・アポ・アポ率・担当者と話せた電話・担当者と話せた割合・日程切り本数・日程切り率・話せた電話1本あたり
    const jiro = Array.from(rowOf('サンプル 二郎').querySelectorAll('td'));
    expect(jiro).toHaveLength(11);
    expect(jiro[3]?.textContent).toBe('310');
    expect(jiro[5]?.textContent).toBe('0.65%');
    expect(jiro[5]?.getAttribute('data-flagged')).toBe('true');
    const hanako = Array.from(rowOf('架空 花子').querySelectorAll('td'));
    expect(hanako[5]?.textContent).toBe('2.27%');
    expect(hanako[5]?.getAttribute('data-flagged')).toBeNull();
    unmount();
    // アポ前のタブ: 名前・チーム・アポ数・判定数・10項目 (日程が決まった後の6項目はアポ後のタブ)
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} tab="talk" />);
    const talk = Array.from(rowOf('サンプル 二郎').querySelectorAll('td'));
    expect(talk).toHaveLength(14);
    expect(talk[2]?.textContent).toBe(jiro[4]?.textContent);
    expect(talk[3]?.textContent).toContain('70');
    expect(talk[3]?.textContent).toContain('待ち 6 ・ 取れない 4');
    // 最初の打診は近々の日: 36/45 = 80% が印、前回の時期と用件は 25% で印なし
    expect(talk[6]?.textContent).toBe('20%できた 9/45本');
    expect(talk[6]?.getAttribute('data-flagged')).toBe('true');
    expect(talk[4]?.getAttribute('data-flagged')).toBeNull();
    // 項目の印は別の人 (断られた後 14/16)
    expect(Array.from(rowOf('ダミー 三郎').querySelectorAll('td'))[13]?.getAttribute('data-flagged')).toBe('true');
  });

  it('発信数にマウスを当てると、発信の内訳が本数と割合で出る（内線 0 件は行ごと出さない）', () => {
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    expect(screen.queryByTestId('talk-outbound-tip')).toBeNull();
    // サンプル 二郎: 発信 713 = つながった 570 / 失敗 ... / 切った 71 / モニタリング 4 / 内線 0
    const trigger = within(rowOf('サンプル 二郎')).getByTestId('talk-outbound-trigger');
    fireEvent.mouseEnter(trigger);
    const tip = screen.getByTestId('talk-outbound-tip');
    const rows = Array.from(tip.querySelectorAll('tbody tr')).map(tr => Array.from(tr.querySelectorAll('td')).map(td => td.textContent));
    expect(rows).toEqual([
      ['つながった', '570', '79.9%'],
      ['発信に失敗した（相手側の回線・番号の問題など）', '68', '9.5%'],
      ['こちらで切った', '71', '10.0%'],
      ['モニタリング（他の人の通話を聞いた）', '4', '0.6%'],
    ]);
    expect(tip.textContent).toContain('Zoom の記録から数えた内訳（合計 713 本）');
    fireEvent.mouseLeave(trigger);
    expect(screen.queryByTestId('talk-outbound-tip')).toBeNull();
    // キーボードでも出て、内線がある人は行が増える
    const hanako = within(rowOf('架空 花子')).getByTestId('talk-outbound-trigger');
    fireEvent.focus(hanako);
    expect(within(screen.getByTestId('talk-outbound-tip')).getByText('社内の内線').closest('tr')?.textContent).toBe('社内の内線20.4%');
    fireEvent.blur(hanako);
    // 合計行は人の内訳の合計
    fireEvent.focus(within(screen.getByTestId('talk-total-row')).getByTestId('talk-outbound-trigger'));
    expect(screen.getByTestId('talk-outbound-tip').textContent).toContain('合計 1771 本');
  });

  it('内訳が集計中なら「内訳を集計中です」、取れないときは出さない', () => {
    const noBreakdown = { ...summary, people: summary.people.map(p => ({ ...p, dial_breakdown: null })), total: { ...summary.total, dial_breakdown: null } };
    const { unmount } = render(<TalkSummaryTable data={{ ...noBreakdown, dial_breakdown_pending: true }} onOpen={() => undefined} />);
    fireEvent.mouseEnter(within(rowOf('サンプル 二郎')).getByTestId('talk-outbound-trigger'));
    expect(screen.getByTestId('talk-outbound-tip').textContent).toBe('内訳を集計中です');
    unmount();
    render(<TalkSummaryTable data={noBreakdown} onOpen={() => undefined} />);
    expect(screen.queryByTestId('talk-outbound-trigger')).toBeNull();
  });

  it('見出しに資料の全体の割合と決まりを出し、最後の行はこの表の全体', () => {
    const lastCells = () => Array.from(within(screen.getByTestId('talk-table')).getAllByRole('row').at(-1)?.querySelectorAll('td') ?? []).map(td => td.textContent);
    const { unmount } = render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    expect(lastCells().slice(0, 6)).toEqual(['この表の全体', '-', '1771', '770', '12', '1.56%']);
    // 数字のタブには場面のまとまりの行が無い
    expect(document.querySelectorAll('th.talk-group')).toHaveLength(0);
    unmount();
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} tab="talk" />);
    const head = screen.getByRole('columnheader', { name: /最初の打診は近々の日で出す/ });
    expect(head.textContent).toContain('この表の全体 43%');
    expect(head.getAttribute('title')).not.toContain('資料の全体');
    expect(head.getAttribute('title')).toContain('1週間以内の具体的な日');
    expect(screen.getByRole('columnheader', { name: /最初の打診は時刻まで出す/ }).textContent).toContain('この表の全体 64%');
    const last = lastCells();
    expect(last.slice(0, 2)).toEqual(['この表の全体', '-']);
    expect(last[6]).toBe('43%できた 54/125本');
    // 場面ごとのまとまり
    expect(Array.from(document.querySelectorAll('th.talk-group')).map(t => `${t.textContent}:${t.getAttribute('colspan') ?? ''}`)).toEqual(['入り:2', '最初の打診:3', '断られた後:2', '何の件:2', '断られた後:1']);
    // 時期改めの項目は本番から外した
    expect(screen.queryByRole('columnheader', { name: /時期改め/ })).toBeNull();
    expect(head.querySelector('[data-testid="talk-hearing-basis"]')).toBeNull();
    expect(screen.getByTestId('talk-hearing-rule').textContent).toContain('先方から相応しい答えが得られた電話の割合');
    expect(screen.getByTestId('talk-hearing-rule').textContent).toContain('その電話の取引が HubSpot でアポ日確定に入った電話です');
    cleanup();
    // アポ後のタブ: 日程が決まった後の6項目。割合の分母を見出しに書く
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} tab="after" />);
    expect(Array.from(document.querySelectorAll('th.talk-group')).map(t => `${t.textContent}:${t.getAttribute('colspan') ?? ''}`)).toEqual(['日程が決まった後:6']);
    const budget = screen.getByRole('columnheader', { name: /^予算/ });
    expect(budget.querySelector('[data-testid="talk-hearing-basis"]')?.textContent).toBe('日程が決まった電話のうち');
    expect(budget.getAttribute('title')).toContain('割合は日程が決まった電話のうち、相応しい答えが得られた電話の割合です。');
    // 予算: 二郎 2/2 本得られず → 0%、全体 8/12 本得られず → 33%
    expect(budget.textContent).toContain('この表の全体 33%');
    expect(screen.getByTestId('talk-hearing-rule').textContent).toContain('先方から相応しい答えが得られた電話の割合');
    // アポのランクの内訳: 花子 S1・A2・B1・C3、四郎は無し、全体は足した値
    const ranks = screen.getAllByTestId('talk-apo-ranks').map(td => td.textContent);
    expect(ranks[0]).toBe('S 1A 2B 1C 1判定待ち 0・電話なし 0・取れない 0合計 5 件');
    expect(ranks[3]).toBe('S 0A 0B 0C 0判定待ち 1・電話なし 0・取れない 0合計 1 件');
    expect(screen.getByRole('columnheader', { name: /^アポのランク/ }).textContent).toContain('この表の全体 S 3・A 4・B 2・C 2');
    expect(screen.getByTestId('talk-rank-rule').textContent).toContain('3つ＝S、2つ＝A、1つ＝B、0＝C。聞けていない答えは満たさないとして数えます');
    // 決め方は「数え方」を開かなくても表の上に出す
    expect(screen.getByTestId('talk-rank-legend').textContent).toContain('予算が具体額・入社時期が3か月以内・判断する人が本人');
  });

  it('色の凡例を表の上に出し、割合はできた割合だと書く', () => {
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    const legend = screen.getByTestId('talk-legend').textContent;
    expect(legend).toContain('できた割合が 50% 未満');
    expect(legend).toContain('5 本以上の人だけ');
    expect(legend).toContain('本数が少ないので色を付けていない');
    expect(legend).toContain('架電数 100 本以上');
    expect(legend).toContain('半分未満');
    expect(screen.getByTestId('talk-rules').textContent).toContain('できた電話の割合です');
  });

  it('判定した本数と対象の本数を並べ、割合は判定した電話の中の割合だと書く', () => {
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} tab="talk" />);
    // 二郎: 判定 70、待ち 6、取れない 4、枠を超えて判定していない 35 → 対象 115
    const cell = Array.from(rowOf('サンプル 二郎').querySelectorAll('td'))[3]?.textContent ?? '';
    expect(cell).toContain('70');
    expect(cell).toContain('対象 115 本');
    const note = screen.getByTestId('talk-sampling').textContent;
    expect(note).toContain('判定した電話の中での割合');
    expect(note).toContain('1 人 1 日あたり新しい電話から 10 本まで');
  });

  it('架電数は営業KPI と同じ数だと書き、読めなければ「—」を出す', () => {
    expect(screen.queryByTestId('talk-dials-rule')).toBeNull();
    const { unmount } = render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    expect(screen.getByRole('columnheader', { name: '架電数' })).toBeTruthy();
    expect(screen.getByRole('columnheader', { name: '発信数' })).toBeTruthy();
    const heads = screen.getAllByRole('columnheader').map(h => h.textContent);
    expect(heads.findIndex(t => t.startsWith('発信数'))).toBe(heads.findIndex(t => t.startsWith('架電数')) - 1);
    expect(screen.getByTestId('talk-dials-rule').textContent).toBe('発信数は Zoom の発信すべて（相手が出る前に切ったもの・つながらなかったものを含む）、架電数はそのうちつながった通話の数で、営業KPI と同じです。アポ率 ＝ アポ数 ÷ 架電数です。');
    // 発信数・架電数の列の値と、チーム全体の行は人の合計
    const first = Array.from(rowOf('サンプル 二郎').querySelectorAll('td'));
    const me = summary.people.find(p => p.name === 'サンプル 二郎');
    expect(first[2]?.textContent).toBe(String(me?.outbound));
    expect(first[3]?.textContent).toBe(String(me?.dials));
    expect(summary.total.outbound).toBe(summary.people.reduce((a, p) => a + (p.outbound ?? 0), 0));
    expect(summary.total.outbound).toBeGreaterThan(summary.total.dials ?? 0);
    unmount();
    const none = { ...summary, people: summary.people.map(p => ({ ...p, dials: null, appointment_rate_pct: null })) };
    render(<TalkSummaryTable data={none} onOpen={() => undefined} />);
    const cells = Array.from(rowOf('サンプル 二郎').querySelectorAll('td'));
    expect(cells[3]?.textContent).toBe('—');
    expect(cells[5]?.textContent).toBe('-');
  });

  it('接触・日程切りの5列に値を出し、判定待ちの本数を添える', () => {
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    const heads = screen.getAllByRole('columnheader').map(h => h.textContent);
    const at = heads.findIndex(t => t.startsWith('アポ率'));
    expect(heads.slice(at + 1, at + 6)).toEqual(['担当者と話せた電話', '担当者と話せた割合', '日程切り本数', '日程切り率', '話せた電話1本あたりの日程切り回数']);
    // 数字のタブは 話せた電話1本あたりで終わる (判定数・9 項目はトークのタブ)
    expect(heads).toHaveLength(at + 6);
    // 二郎: 発信 713 本、接触 190 (26.6%)、日程切り 90 本 (12.6%)、合計 120 回 ÷ 接触 190 = 0.6、判定待ちなし
    const jiro = Array.from(rowOf('サンプル 二郎').querySelectorAll('td')).map(td => td.textContent);
    expect(jiro.slice(6, 11)).toEqual(['190', '26.6%', '90', '12.6%', '0.6']);
    // 花子: 接触の判定待ち 4 本
    const hanako = rowOf('架空 花子').querySelector('[data-testid="talk-contacts"]');
    expect(hanako?.textContent).toBe('150接触の判定待ち 4 本');
    expect(rowOf('サンプル 二郎').querySelector('[data-testid="talk-contact-pending"]')).toBeNull();
    // チーム全体: 接触 480、日程切り 205 本、発信 1771 本、全員の判定待ち 6 本
    const last = Array.from(within(screen.getByTestId('talk-table')).getAllByRole('row').at(-1)?.querySelectorAll('td') ?? []).map(td => td.textContent);
    expect(last.slice(6, 11)).toEqual(['480接触の判定待ち 6 本', '27.1%', '205', '11.6%', '0.6']);
    // 説明の1行
    const rule = screen.getByTestId('talk-contact-rule').textContent;
    expect(rule).toContain('担当者と話せた割合 ＝ 担当者と話せた電話 ÷ 発信数');
    expect(rule).toContain('日程切り率 ＝ 日程切り本数 ÷ 発信数');
    expect(rule).toContain('担当者と話せた電話で日時を出した回数の合計 ÷ 担当者と話せた電話');
    expect(rule).toContain('担当者と話せた割合・日程切り率の分母からも外します');
  });

  it('接触・日程切りの見出しで並べ替え、値の無い人は向きによらず最後に置く', () => {
    const names = () => within(screen.getByTestId('talk-table')).getAllByTestId('talk-row').map(r => r.querySelector('td')?.textContent);
    const { unmount } = render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    fireEvent.click(screen.getByRole('button', { name: /^担当者と話せた割合/ }));
    expect(names()).toEqual(['架空 花子', 'ダミー 三郎', 'サンプル 二郎', '架空 四郎']);
    fireEvent.click(screen.getByRole('button', { name: /^担当者と話せた割合/ }));
    expect(screen.getByRole('columnheader', { name: /担当者と話せた割合/ }).getAttribute('aria-sort')).toBe('ascending');
    expect(names()).toEqual(['架空 四郎', 'サンプル 二郎', 'ダミー 三郎', '架空 花子']);
    fireEvent.click(screen.getByRole('button', { name: /^日程切り本数/ }));
    expect(names()).toEqual(['サンプル 二郎', '架空 花子', 'ダミー 三郎', '架空 四郎']);
    fireEvent.click(screen.getByRole('button', { name: /^話せた電話1本あたりの日程切り回数/ }));
    expect(names()).toEqual(['ダミー 三郎', '架空 花子', 'サンプル 二郎', '架空 四郎']);
    unmount();
    // 読めなかった人 (null) は降順でも昇順でも最後
    const gap = { ...summary, people: summary.people.map(p => (p.name === '架空 花子' ? { ...p, contacts: null, contact_rate_pct: null, contact_pending: 0 } : p)) };
    render(<TalkSummaryTable data={gap} onOpen={() => undefined} />);
    fireEvent.click(screen.getByRole('button', { name: /^担当者と話せた電話/ }));
    expect(names()).toEqual(['サンプル 二郎', 'ダミー 三郎', '架空 四郎', '架空 花子']);
    fireEvent.click(screen.getByRole('button', { name: /^担当者と話せた電話/ }));
    expect(names()).toEqual(['架空 四郎', 'ダミー 三郎', 'サンプル 二郎', '架空 花子']);
    expect(Array.from(rowOf('架空 花子').querySelectorAll('td')).slice(6, 8).map(td => td.textContent)).toEqual(['—', '-']);
  });

  it('数えている途中の日を日付でまとめて伝える', () => {
    expect(describeDays(['2026-10-08', '2026-10-06', '2026-10-07', '2026-10-10'])).toBe('10/06〜10/08、10/10');
    expect(describeDays(['2026-10-06'])).toBe('10/06');
    expect(describeDays([])).toBe('');
  });

  it('アポ率の見出しで並べ替える', () => {
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    const names = () => within(screen.getByTestId('talk-table')).getAllByTestId('talk-row').map(r => r.querySelector('td')?.textContent);
    fireEvent.click(screen.getByRole('button', { name: /アポ率/ }));
    expect(names()).toEqual(['ダミー 三郎', '架空 花子', '架空 四郎', 'サンプル 二郎']);
    fireEvent.click(screen.getByRole('button', { name: /アポ率/ }));
    expect(names()[0]).toBe('サンプル 二郎');
  });

  it('架電数・アポ数・判定した電話数の見出しでも降順→昇順に並べ替える', () => {
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} />);
    const names = () => within(screen.getByTestId('talk-table')).getAllByTestId('talk-row').map(r => r.querySelector('td')?.textContent);
    fireEvent.click(screen.getByRole('button', { name: /^架電数/ }));
    expect(names()[0]).toBe('サンプル 二郎'); // 310 ではなく最多の人
    fireEvent.click(screen.getByRole('button', { name: /^架電数/ }));
    expect(screen.getByRole('columnheader', { name: /架電数/ }).getAttribute('aria-sort')).toBe('ascending');
    fireEvent.click(screen.getByRole('button', { name: /^アポ数/ }));
    expect(screen.getByRole('columnheader', { name: /アポ数/ }).getAttribute('aria-sort')).toBe('descending');
    cleanup();
    render(<TalkSummaryTable data={summary} onOpen={() => undefined} tab="talk" />);
    fireEvent.click(screen.getByRole('button', { name: /^判定した電話数/ }));
    expect(screen.getByRole('columnheader', { name: /判定した電話数/ }).getAttribute('aria-sort')).toBe('descending');
  });

  it('名前を押すと担当者 ID で開く', () => {
    const onOpen = vi.fn();
    render(<TalkSummaryTable data={summary} onOpen={onOpen} />);
    fireEvent.click(screen.getByRole('button', { name: '架空 花子' }));
    expect(onOpen).toHaveBeenCalledWith('9001');
  });

  it('動いていないときは案内を出す', () => {
    render(<TalkSummaryTable data={{ ...summary, enabled: false, people: [] }} onOpen={() => undefined} />);
    expect(screen.getByTestId('talk-disabled').textContent).toContain('まだ動いていません');
    expect(screen.queryByTestId('talk-table')).toBeNull();
  });
});

describe('トークの振り返り: 電話の一覧と詳細', () => {
  it('状態を平易な言葉で出し、判定は ○ × −', () => {
    render(<TalkCallsTable data={fixtureCalls('9001', '2026-10-19', '2026-10-19')} onOpen={() => undefined} />);
    const rows = screen.getAllByTestId('talk-call-row');
    expect(rows).toHaveLength(6);
    expect(Array.from(rows[0]?.querySelectorAll('td') ?? []).map(td => td.textContent)).toEqual(
      // ランク・先方の答えと直すとよい点は最後の 1 列にまとめる (日程が決まらなかった電話は直すとよい点だけ)
      ['10/19 15:42', '3分32秒', '日程が決まらなかった', '×', '○', '×', '−', '×', '−', '×', '−', '−', '−', '前回の時期と用件を言っていません。']);
    // ヒアリングの項目は ○× の列にせず、先方の答えを 1 行で出す (答えが得られなかった項目は「得られず」)
    expect(screen.getAllByRole('columnheader').map(h => h.textContent)).not.toContain('予算');
    expect(rows[1]?.querySelector('[data-testid="talk-call-answers"]')?.textContent)
      .toBe('先方の答え: 入社 3か月以内・職種 現場系・理由 欠員・予算 得られず（未定）・本人が判断者');
    expect(rows[3]?.querySelector('[data-testid="talk-call-answers"]')).toBeNull();
    // ランク: 予算は未定・入社時期は3か月以内・判断する人は本人で、満たすのは 2 つなので A。日程が決まらなかった電話は空
    // ランクの下に、3 つの条件 (予算・時期・判断) のどれを満たしたかを出す
    expect(rows[1]?.querySelector('[data-testid="talk-call-rank"] .talk-rank')?.textContent).toBe('A');
    expect(rows[1]?.querySelector('[data-testid="talk-call-rank-checks"]')?.textContent).toBe('予算×時期○判断○');
    expect(rows[0]?.querySelector('[data-testid="talk-call-rank"]')).toBeNull();
    expect(rows[3]?.textContent).toContain('文字起こし待ち');
    // 取れない・判定できなかった電話は理由を添える
    expect(rows[4]?.querySelector('[data-testid="talk-call-status"]')?.textContent).toBe('取れない（録音が残っていません）');
    expect(rows[5]?.querySelector('[data-testid="talk-call-status"]')?.textContent).toBe('判定できなかった（判定が続けて失敗しました）');
  });

  it('できていない根拠の発言に色が付き、営業と先方を見分けられる', () => {
    render(<TalkDetailView data={fixtureDetail('fx-9001-1')} />);
    const turns = screen.getAllByTestId('talk-turn');
    expect(turns).toHaveLength(10);
    const marked = turns.filter(t => t.getAttribute('data-evidence') === 'true').map(t => t.textContent);
    expect(marked).toHaveLength(5); // 発言 4・5・7・8・9
    expect(marked[1]).toContain('できていない根拠: 日付の前に需要を聞かない');
    expect(turns[4]?.className).toContain('rep');
    expect(turns[5]?.className).toContain('customer');
    expect(turns[4]?.textContent).toContain('営業');
    expect(turns[5]?.textContent).toContain('先方');
    expect(screen.getByText(/30 分で終わるようにします/).textContent).toContain('次に言うとよいこと');
    expect(screen.getByRole('link', { name: 'HubSpot で開く' }).getAttribute('href')).toContain('hubspot.com');
  });

  it('詳細では、ヒアリングの項目を場面ごとに分けて先方の答えを出す', () => {
    const { unmount } = render(<TalkDetailView data={fixtureDetail('fx-9001-2')} />);
    // 既存の 10 項目とは別のまとまり
    expect(screen.getAllByTestId('talk-item')).toHaveLength(10);
    const groups = screen.getAllByTestId('talk-hearing-group');
    const g1 = groups[0];
    if (g1 === undefined) throw new Error('まとまりが無い');
    expect(groups.map(g => g.querySelector('h3')?.textContent)).toEqual(['日程が決まった後に聞くこと']);
    const items = within(g1).getAllByTestId('talk-hearing-item');
    expect(items).toHaveLength(6);
    expect(items[0]?.textContent).toContain('入社時期');
    expect(items[0]?.textContent).toContain('答えが得られた・営業が質問した');
    expect(items[0]?.querySelector('[data-testid="talk-hearing-answer"]')?.textContent).toBe('先方の答え: 3か月以内');
    expect(items[3]?.textContent).toContain('答えが得られていない・営業が質問した');
    expect(items[3]?.querySelector('[data-testid="talk-hearing-answer"]')?.textContent).toBe('先方の答え: 未定（金額は出ず「上と相談」なので未定）');
    expect(items[5]?.textContent).toContain('該当なし');
    // ランク: 条件ごとに満たす答え・先方の答え・判定を出す
    expect(screen.getByTestId('talk-detail-rank').textContent).toContain('3 つの条件のうち 2 つを満たす');
    expect(screen.getByTestId('talk-detail-rank-how').textContent).toContain('文字起こしを AI（架空モデル）が読み');
    const conds = screen.getAllByTestId('talk-detail-rank-check');
    expect(conds.map(r => r.firstElementChild?.textContent)).toEqual([
      '× 予算：先方の答え「未定」→ 条件「具体額」を満たさない',
      '○ 入社時期：先方の答え「3か月以内」→ 条件「3か月以内」を満たす',
      '○ 判断する人：先方の答え「本人が判断者」→ 条件「本人が判断者」を満たす',
    ]);
    expect(screen.getAllByTestId('talk-detail-rank-quote').map(q => q.textContent)).toEqual([
      '根拠の発言: 「予算はまだ決めていなくて、上と相談してからですね。」 （発言 8）',
      '根拠の発言: 「来月中には入ってほしいですね。」 （発言 6）',
      '根拠の発言: 「採用は私が決めています。」 （発言 10）',
    ]);
    expect(conds[0]?.textContent).toContain('AI のメモ: 金額は出ず「上と相談」なので未定');
    expect(conds[0]?.textContent).toContain('営業が質問した・答えが得られていない');
    expect(conds[0]?.querySelector('details')?.textContent).toContain('「分からない」「上と相談」「未定」は相応しい答えではない');
    // 画面に開発者用語を出さない
    expect(document.body.textContent).not.toMatch(/asked|answered|status|aq_|tk_/);
    unmount();
    // 日程が決まらなかった電話: ヒアリングのまとまりは当てはまらない (時期改めのまとまりは無い)
    render(<TalkDetailView data={fixtureDetail('fx-9001-1')} />);
    const g2 = screen.getAllByTestId('talk-hearing-group');
    expect(g2).toHaveLength(1);
    expect(g2[0]?.textContent).toContain('この電話は当てはまりません。');
    expect(document.body.textContent).not.toContain('時期改め');
  });

  it('文字起こしが取れないときは理由を出す', () => {
    render(<TalkDetailView data={fixtureDetail('fx-9001-2')} />);
    expect(screen.getByTestId('talk-transcript').textContent).toContain('録音が残っていません');
    expect(screen.queryAllByTestId('talk-turn')).toHaveLength(0);
  });

  it('取れない電話の詳細の見出しに理由を出す（ランクのためだけの電話も同じ）', () => {
    render(<TalkDetailView data={fixtureDetail('fx-9001-5')} />);
    expect(screen.getByText(/取れない（録音が残っていません）/)).toBeTruthy();
  });

  it('理由が残っていない行は状態だけを出す', () => {
    expect(callStatusText({ status: 'unavailable', reason: null })).toBe('取れない');
    expect(callStatusText({ status: 'unavailable', reason: '短すぎる通話か、設定により文字起こしできません' })).toBe('取れない（短すぎる通話か、設定により文字起こしできません）');
    expect(callStatusText({ status: 'waiting', reason: 'x' })).toBe('文字起こし待ち');
  });

  it('reason の無い古い API の応答でも「取れない（undefined）」にしない', () => {
    const old = { status: 'unavailable' } as unknown as Parameters<typeof callStatusText>[0];
    expect(callStatusText(old)).toBe('取れない');
  });
});

describe('トークの振り返り: 画面とルート', () => {
  it('架空サンプルで表が出て、名前を押すと owner 付きで移る', () => {
    const navigate = vi.fn();
    render(<TalkPanel route={route()} navigate={navigate} fixture />);
    expect(screen.getByText('架空サンプルを表示中です。')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: '架空 花子' }));
    expect(navigate).toHaveBeenCalledWith(route({ owner: '9001' }));
  });

  it('期間とチームの切り替えは from / to / team を変える', () => {
    const navigate = vi.fn();
    render(<TalkPanel route={route()} navigate={navigate} fixture />);
    fireEvent.change(screen.getByLabelText('チームで絞り込む'), { target: { value: '架空営業チーム' } });
    expect(navigate).toHaveBeenLastCalledWith(route({ team: '架空営業チーム' }));
    fireEvent.click(screen.getByRole('button', { name: '昨日' }));
    const last = navigate.mock.calls[navigate.mock.calls.length - 1]?.[0] as TalkRoute;
    expect(last.from).toBe(last.to);
    expect(last.owner).toBe('');
  });

  it('日付を変えただけでは読み直さず、「決定」で from / to を変える', () => {
    const navigate = vi.fn();
    render(<TalkPanel route={route()} navigate={navigate} fixture />);
    const apply = screen.getByRole<HTMLButtonElement>('button', { name: '決定' });
    expect(apply.disabled).toBe(true);
    fireEvent.change(screen.getByLabelText('開始日'), { target: { value: '2026-10-01' } });
    fireEvent.change(screen.getByLabelText('終了日'), { target: { value: '2026-10-15' } });
    expect(navigate).not.toHaveBeenCalled();
    fireEvent.click(apply);
    expect(navigate).toHaveBeenCalledTimes(1);
    expect(navigate).toHaveBeenLastCalledWith(route({ from: '2026-10-01', to: '2026-10-15' }));
  });

  it('開始日が終了日より後なら「決定」を押せない', () => {
    const navigate = vi.fn();
    render(<TalkPanel route={route()} navigate={navigate} fixture />);
    fireEvent.change(screen.getByLabelText('開始日'), { target: { value: '2026-10-25' } });
    expect(screen.getByRole<HTMLButtonElement>('button', { name: '決定' }).disabled).toBe(true);
    expect(navigate).not.toHaveBeenCalled();
  });

  it('週は月曜始まり', () => {
    // 2026-10-19 は月曜
    expect(periodRange('thisWeek', '2026-10-21')).toEqual({ from: '2026-10-19', to: '2026-10-21' });
    expect(periodRange('lastWeek', '2026-10-21')).toEqual({ from: '2026-10-12', to: '2026-10-18' });
    expect(periodRange('lastWeek', '2026-10-18')).toEqual({ from: '2026-10-05', to: '2026-10-11' });
    expect(periodRange('yesterday', '2026-11-01')).toEqual({ from: '2026-10-31', to: '2026-10-31' });
    expect(activePeriod('2026-10-12', '2026-10-18', '2026-10-21')).toBe('lastWeek');
    expect(activePeriod('2026-10-01', '2026-10-03', '2026-10-21')).toBe('custom');
  });

  it('URL のクエリを往復できる', () => {
    const r = parseAdminRoute('?view=talk&from=2026-10-12&to=2026-10-18&team=A&owner=9001&call=c1');
    expect(r).toEqual({ view: 'talk', from: '2026-10-12', to: '2026-10-18', team: 'A', subteams: '', owner: '9001', call: 'c1', people: '', only: '', cmp_from: '', cmp_to: '', vs_team: '', tab: '' });
    expect(adminHref(r)).toBe('?view=talk&from=2026-10-12&to=2026-10-18&team=A&owner=9001&call=c1');
    expect(parseAdminRoute('?view=talk')).toEqual({ view: 'talk', from: '', to: '', team: '', subteams: '', owner: '', call: '', people: '', only: '', cmp_from: '', cmp_to: '', vs_team: '', tab: '' });
  });
});

describe('トークの振り返り: 集計中と未設定', () => {
  const mockFetch = (responses: { status: number; body: unknown }[]) => {
    const f = vi.fn().mockImplementation(() => {
      const r = responses.shift() ?? { status: 200, body: {} };
      return Promise.resolve(new Response(JSON.stringify(r.body), { status: r.status, headers: { 'Content-Type': 'application/json' } }));
    });
    vi.stubGlobal('fetch', f);
    return f;
  };
  afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); });

  it('503 counting のあいだは「集計しています…」を出し、数秒おきに取り直して表を出す', async () => {
    vi.useFakeTimers();
    const f = mockFetch([{ status: 503, body: { error_kind: 'counting' } }, { status: 200, body: summary }]);
    render(<TalkPanel route={route()} navigate={() => undefined} fixture={false} />);
    await act(async () => { await vi.advanceTimersByTimeAsync(50); });
    expect(screen.getByTestId('talk-counting').textContent).toContain('集計しています');
    expect(f).toHaveBeenCalledTimes(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(4100); });
    expect(f).toHaveBeenCalledTimes(2);
    expect(screen.getByTestId('talk-table')).toBeTruthy();
    expect(screen.queryByTestId('talk-counting')).toBeNull();
  });

  it('集計が終わらないときは取り直しを打ち切って案内を出す', async () => {
    vi.useFakeTimers();
    const f = mockFetch(Array.from({ length: 30 }, () => ({ status: 503, body: { error_kind: 'counting' } })));
    render(<TalkPanel route={route()} navigate={() => undefined} fixture={false} />);
    await act(async () => { await vi.advanceTimersByTimeAsync(4100 * 20); });
    expect(f).toHaveBeenCalledTimes(15);
    expect(screen.getByTestId('admin-error').textContent).toContain('集計がまだ終わっていません');
  });

  it('電話の一覧が 503 not_configured のときは「まだ動いていません」', async () => {
    mockFetch([{ status: 503, body: { error_kind: 'not_configured' } }]);
    render(<TalkPanel route={route({ owner: '9001' })} navigate={() => undefined} fixture={false} />);
    expect((await screen.findByTestId('talk-disabled')).textContent).toContain('まだ動いていません');
  });
});

describe('トークの振り返り: 並べ替えと色の決まり (具体値)', () => {
  const rules = { item_min_applicable: 5, item_done_below_pct: 50, appointment_min_dials: 100, appointment_rate_ratio: 0.5 };
  const ri = (nd: number, ap: number) => ({ id: 'x', not_done: nd, applicable: ap, rate_pct: ap === 0 ? null : (nd / ap) * 100, flagged: false });

  it('できた割合は (該当 - できていない) ÷ 該当', () => {
    expect(donePct(ri(7, 9))).toBeCloseTo(22.22, 1);
    expect(donePct(ri(1, 5))).toBe(80);
    expect(donePct(ri(0, 0))).toBeNull();
  });

  it('1/1本は灰色、9本で22%は赤、5本で80%は色なし', () => {
    expect(judgeItem(ri(0, 1), rules)).toMatchObject({ state: 'grey' });
    expect(judgeItem(ri(0, 1), rules).reason).toBe('当てはまる電話が 1 本で、5 本未満なので色を付けていません。');
    const red = judgeItem(ri(7, 9), rules);
    expect(red.state).toBe('red');
    expect(red.reason).toBe('できた 2/9本（22%）。50% 未満なので赤。');
    const none = judgeItem(ri(1, 5), rules);
    expect(none.state).toBe('none');
    expect(none.reason).toBe('できた 4/5本（80%）。50% 以上。');
  });

  it('境界: できたちょうど50%は色なし、49%は赤、該当ちょうど5本は判定する、4本は灰色', () => {
    expect(judgeItem(ri(50, 100), rules).state).toBe('none');
    expect(judgeItem(ri(51, 100), rules).state).toBe('red');
    expect(judgeItem(ri(3, 5), rules).state).toBe('red'); // 40%
    expect(judgeItem(ri(4, 4), rules).state).toBe('grey');
    expect(judgeItem(ri(0, 0), rules).state).toBe('empty');
  });

  const person = (dials: number | null, rate: number | null) => ({ ...summary.total, dials, appointment_rate_pct: rate });
  it('アポ率: 架電数不足は灰色、全体の半分未満は赤、以上は色なし', () => {
    const total = person(1000, 2);
    expect(judgeAppointment(person(99, 0), total, rules).state).toBe('grey');
    expect(judgeAppointment(person(100, 0.99), total, rules).state).toBe('red');
    expect(judgeAppointment(person(100, 1), total, rules).state).toBe('none'); // ちょうど半分は赤にしない
    expect(judgeAppointment(person(null, null), total, rules).state).toBe('empty');
    expect(judgeAppointment(person(310, 0.65), total, rules).reason).toBe('アポ率 0.65% が、この表の全体 2.00% の半分（1.00%）未満なので赤。');
  });

  it('並べ替え: 架電数・アポ数・判定数・アポ率は降順/昇順で、値の無い人は常に最後', () => {
    const mk = (name: string, dials: number | null, appts: number, reviewed: number, r: number | null) => ({ ...summary.total, name, dials, appointments: appts, reviewed, appointment_rate_pct: r });
    const ps = [mk('A', 50, 2, 10, 4), mk('B', null, 0, 30, null), mk('C', 200, 1, 20, 0.5)];
    const names = (k: Parameters<typeof sortPeople>[1]) => sortPeople(ps, k).map(p => p.name).join('');
    const ob = ps.map((p, i) => ({ ...p, outbound: [70, null, 300][i] ?? null }));
    const obNames = (dir: 'asc' | 'desc') => sortPeople(ob, { key: { kind: 'outbound' }, dir }).map(p => p.name).join('');
    expect(obNames('desc')).toBe('CAB');
    expect(obNames('asc')).toBe('ACB');
    expect(names({ key: { kind: 'dials' }, dir: 'desc' })).toBe('CAB');
    expect(names({ key: { kind: 'dials' }, dir: 'asc' })).toBe('ACB');
    expect(names({ key: { kind: 'appointments' }, dir: 'desc' })).toBe('ACB');
    expect(names({ key: { kind: 'appointments' }, dir: 'asc' })).toBe('BCA');
    expect(names({ key: { kind: 'reviewed' }, dir: 'desc' })).toBe('BCA');
    expect(names({ key: { kind: 'reviewed' }, dir: 'asc' })).toBe('ACB');
    expect(names({ key: { kind: 'rate' }, dir: 'asc' })).toBe('CAB');
    expect(names({ key: { kind: 'rate' }, dir: 'desc' })).toBe('ACB');
  });

  it('項目の並べ替えはできた割合。昇順はできていない人が上、該当0本は最後', () => {
    const mk = (name: string, nd: number, ap: number) => ({ ...summary.total, name, items: [{ ...ri(nd, ap), id: 'k' }] });
    const ps = [mk('A', 1, 10), mk('B', 9, 10), mk('C', 0, 0)];
    const key = { kind: 'item', id: 'k' } as const;
    expect(sortPeople(ps, { key, dir: 'asc' }).map(p => p.name).join('')).toBe('BAC');
    expect(sortPeople(ps, { key, dir: 'desc' }).map(p => p.name).join('')).toBe('ABC');
  });
});

describe('トークの振り返り: タブとアポの内訳', () => {
  const heads = () => screen.getAllByRole('columnheader').map(h => h.textContent);

  it('タブで列が入れ替わり、選んだタブは URL の tab に残る', () => {
    const navigate = vi.fn();
    const { unmount } = render(<TalkPanel route={route()} navigate={navigate} fixture />);
    expect(screen.getByRole('tab', { name: '数字' }).getAttribute('aria-selected')).toBe('true');
    expect(heads()).toContain('アポ率');
    expect(heads().some(h => h.startsWith('判定した電話数'))).toBe(false);
    // 上は 人ごとの表 / 時間帯・曜日・月 / リストの架電状況、表の中は 数字 / アポ前 / アポ後 / トークの判定（グラフ）
    expect(within(screen.getByTestId('talk-tabs')).getAllByRole('tab').map(t => t.textContent)).toEqual(['数字', 'アポ前', 'アポ後', 'トークの判定（グラフ）']);
    fireEvent.click(screen.getByRole('tab', { name: 'アポ前' }));
    expect(navigate).toHaveBeenLastCalledWith(route({ tab: 'talk' }));
    unmount();
    // 比べる期間・選んだ人と一緒に URL に残る
    render(<TalkPanel route={route({ tab: 'talk', people: '9001', cmp_from: '2026-10-18', cmp_to: '2026-10-18' })} navigate={navigate} fixture />);
    expect(screen.getByRole('tab', { name: 'アポ前' }).getAttribute('aria-selected')).toBe('true');
    expect(heads()).not.toContain('アポ率');
    expect(heads().filter(h => h.startsWith('判定した電話数'))).toHaveLength(1);
    expect(screen.getByRole('columnheader', { name: /最初の打診は近々の日で出す/ })).toBeTruthy();
    fireEvent.click(screen.getByRole('tab', { name: '数字' }));
    expect(navigate).toHaveBeenLastCalledWith(route({ people: '9001', cmp_from: '2026-10-18', cmp_to: '2026-10-18' }));
    expect(adminHref(route({ tab: 'talk', vs_team: '1' }))).toBe('?view=talk&from=2026-10-19&to=2026-10-19&vs_team=1&tab=talk');
    expect(parseAdminRoute('?view=talk&tab=talk&people=9001').view === 'talk' && (parseAdminRoute('?view=talk&tab=talk&people=9001') as TalkRoute).tab).toBe('talk');
  });

  it('説明文は「数え方」に畳み、押すと開く', () => {
    render(<TalkPanel route={route()} navigate={() => undefined} fixture />);
    const how = screen.getByTestId<HTMLDetailsElement>('talk-howto');
    expect(how.tagName).toBe('DETAILS');
    expect(how.open).toBe(false);
    expect(how.querySelector('summary')?.textContent).toBe('数え方');
    expect(within(how).getByTestId('talk-dials-rule').textContent).toContain('アポ率 ＝ アポ数 ÷ 架電数');
  });

  it('アポ数を押すと、その人の内訳の件数と明細が開き、もう一度押すと閉じる', () => {
    render(<TalkPanel route={route()} navigate={() => undefined} fixture />);
    expect(screen.queryByTestId('talk-apo')).toBeNull();
    const btn = within(rowOf('架空 花子')).getByTestId('talk-apo-trigger');
    expect(btn.textContent).toBe('5');
    fireEvent.click(btn);
    expect(btn.getAttribute('aria-expanded')).toBe('true');
    const box = screen.getByTestId('talk-apo');
    expect(box.textContent).toContain('架空 花子 のアポの内訳');
    const counts = Array.from(within(box).getByTestId('talk-apo-counts').querySelectorAll('li')).map(li => li.textContent);
    expect(counts).toEqual(['過去客（会社で判定）1 件', '再商談1 件', '再アポ1 件うち履歴不足 1', '純粋なアポ2 件']);
    const rows = within(box).getAllByTestId('talk-apo-row').map(tr => Array.from(tr.querySelectorAll('td')).map(td => td.textContent));
    expect(rows).toHaveLength(5);
    expect(rows[1]?.slice(0, 4)).toEqual(['過去客（会社で判定）', 'サンプル運輸', 'サンプル運輸_2', 'BPO']);
    // 履歴不足の印は、その取引 (4 件目) の区分の横だけ。区分は変わらない
    expect(rows[3]?.[0]).toBe('再アポ（履歴不足で不確か）');
    expect(within(box).getAllByTestId('talk-apo-flag')).toHaveLength(1);
    expect(box.querySelector('[data-kind="re_apo"] [data-testid="talk-apo-short"]')?.textContent).toBe('うち履歴不足 1');
    expect(box.querySelector('[data-kind="fresh"] [data-testid="talk-apo-short"]')).toBeNull();
    expect(within(box).getByText(/履歴の上限のため再アポ・再商談が少なめに出ることがあります/)).toBeTruthy();
    expect(rows[2]?.[3]).toBe('新規営業');
    expect(within(box).getAllByRole('link', { name: 'HubSpot で開く' })[0]?.getAttribute('href')).toBe('https://app.hubspot.com/contacts/23708633/record/0-3/70000/');
    // 内訳は開いた人の行のすぐ下
    expect(rowOf('架空 花子').nextElementSibling?.getAttribute('data-testid')).toBe('talk-apo-open');
    fireEvent.click(btn);
    expect(screen.queryByTestId('talk-apo')).toBeNull();
  });

  it('同じ取引が別の日に再び入っても、明細の key が重ならず 2 行出る', () => {
    const err = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const base = fixtureApo('9001', '2026-10-19', '2026-10-19', '');
    const d0 = base.deals[0];
    if (d0 === undefined) throw new Error('fixture');
    const data = { ...base, deals: [d0, { ...d0, entered_at: '2026-10-12T01:00:00Z', kind: 're_apo' }] };
    render(<ApoBreakdownView data={data} onClose={() => undefined} />);
    expect(screen.getAllByTestId('talk-apo-row')).toHaveLength(2);
    expect(err.mock.calls.filter(c => String(c[0]).includes('same key'))).toHaveLength(0);
    err.mockRestore();
  });

  it('全体の行のアポ数を押すと、表の全体の内訳が出る', () => {
    render(<TalkPanel route={route()} navigate={() => undefined} fixture />);
    fireEvent.click(within(screen.getByTestId('talk-total-row')).getByTestId('talk-apo-trigger'));
    const box = screen.getByTestId('talk-apo');
    expect(box.textContent).toContain('この表の全体 のアポの内訳');
    const counts = Array.from(within(box).getByTestId('talk-apo-counts').querySelectorAll('li')).map(li => li.textContent);
    expect(counts).toEqual(['過去客（会社で判定）2 件', '再商談2 件', '再アポ3 件うち履歴不足 1', '純粋なアポ5 件']);
    fireEvent.click(within(box).getByRole('button', { name: '閉じる' }));
    expect(screen.queryByTestId('talk-apo')).toBeNull();
  });

  it('本番では開いたときだけ内訳の API を読む (人は owner、全体は team)', async () => {
    const calls: string[] = [];
    vi.stubGlobal('fetch', vi.fn().mockImplementation((url: string) => {
      calls.push(url);
      const body = url.includes('/appointments')
        ? { owner_id: '9001', name: '架空 花子', from: '2026-10-19', to: '2026-10-19', counts: { past_customer: 0, re_meeting: 0, re_apo: 1, fresh: 0, total: 1 }, deals: [{ deal_id: '1', deal_name: '取引A', company_name: '会社A', kind: 're_apo', via: 'sales', entered_at: '2026-10-19T01:00:00Z', hubspot_url: 'https://app.hubspot.com/x' }] }
        : summary;
      return Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { 'Content-Type': 'application/json' } }));
    }));
    try {
      render(<TalkPanel route={route({ team: '架空BPOチーム' })} navigate={() => undefined} fixture={false} />);
      await screen.findByTestId('talk-table');
      expect(calls.some(c => c.includes('/appointments'))).toBe(false);
      fireEvent.click(within(rowOf('架空 花子')).getByTestId('talk-apo-trigger'));
      expect((await screen.findByTestId('talk-apo-table')).textContent).toContain('会社A');
      expect(calls.filter(c => c.includes('/appointments'))).toEqual(['/api/crm/talk-review/appointments?from=2026-10-19&to=2026-10-19&owner=9001']);
      fireEvent.click(within(screen.getByTestId('talk-total-row')).getByTestId('talk-apo-trigger'));
      await screen.findByTestId('talk-apo');
      expect(calls.filter(c => c.includes('/appointments')).at(-1)).toBe('/api/crm/talk-review/appointments?from=2026-10-19&to=2026-10-19&team=%E6%9E%B6%E7%A9%BABPO%E3%83%81%E3%83%BC%E3%83%A0');
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('アポ前・アポ後のタブにもアポ数を出し、押すと内訳が開く', () => {
    for (const tab of ['talk', 'after'] as const) {
      const { unmount } = render(<TalkPanel route={route({ tab })} navigate={() => undefined} fixture />);
      const heads = within(screen.getByTestId('talk-table')).getAllByRole('columnheader').map(h => h.textContent);
      expect(heads).toContain('アポ数');
      expect(screen.getAllByTestId('talk-apo-count').length).toBeGreaterThan(0);
      const trigger = screen.getAllByTestId('talk-apo-trigger')[0];
      if (trigger === undefined) throw new Error('アポ数のボタンが無い');
      fireEvent.click(trigger);
      expect(screen.getByTestId('talk-apo-open')).toBeTruthy();
      unmount();
    }
  });

  it('表のタブは数字・アポ前・アポ後・トークの判定で、アポ前とアポ後で出す項目が分かれる', () => {
    const { unmount } = render(<TalkPanel route={route({ tab: 'talk' })} navigate={() => undefined} fixture />);
    expect(within(screen.getByTestId('talk-tabs')).getAllByRole('tab').map(b => b.textContent)).toEqual(['数字', 'アポ前', 'アポ後', 'トークの判定（グラフ）']);
    const before = within(screen.getByTestId('talk-table')).getAllByRole('columnheader').map(h => h.textContent);
    expect(before.some(t => t.includes('前回の時期と用件を言う'))).toBe(true);
    expect(before.some(t => t.includes('時期改め'))).toBe(false);
    expect(before.some(t => t.includes('入社時期'))).toBe(false);
    unmount();
    render(<TalkPanel route={route({ tab: 'after' })} navigate={() => undefined} fixture />);
    const after = within(screen.getByTestId('talk-table')).getAllByRole('columnheader').map(h => h.textContent);
    expect(after.some(t => t.includes('入社時期'))).toBe(true);
    expect(after.some(t => t.includes('予算'))).toBe(true);
    expect(after.some(t => t.includes('前回の時期と用件を言う'))).toBe(false);
    expect(after.some(t => t.startsWith('日程が決まった電話'))).toBe(true);
    expect(screen.getAllByTestId('talk-after-calls').length).toBeGreaterThan(0);
  });
});

describe('取引ごとのアポランク', () => {
  it('ランクと判定待ち・電話なし・取れないを足した件数がアポ数になる', () => {
    const ranks = { s: 1, a: 2, b: 3, c: 4, pending: 5, no_call: 6, unavailable: 7 };
    const data = { ...summary, people: [{ ...summary.total, owner_id: '9001', name: '架空の取得者', appointments: 28, apo_ranks: ranks }], total: { ...summary.total, appointments: 28, apo_ranks: ranks } };
    render(<TalkSummaryTable data={data} tab="after" onOpen={() => undefined} />);
    const cells = screen.getAllByTestId('talk-apo-ranks');
    expect(cells.map(c => c.textContent)).toEqual(Array(2).fill('S 1A 2B 3C 4判定待ち 5・電話なし 6・取れない 7合計 28 件'));
    expect(screen.getAllByTestId('talk-apo-count').map(c => c.textContent)).toEqual(['28', '28']);
    const rule = screen.getByText(/ランクはアポ数の取引ごとに1つです/).textContent;
    expect(rule).toContain('24時間前から10分後');
    expect(rule).toContain('日程が決まった電話');
    expect(rule).toContain('後の電話で聞けた答え');
  });
  it('ヒアリングだけの電話は一覧の10項目が−で、詳細はヒアリングだけを表示する', () => {
    const data = fixtureCalls('9001', '2026-10-19', '2026-10-19');
    const detail = fixtureDetail('fx-9001-2');
    const hearingIds = new Set(data.checks.filter(c => c.stage === '日程が決まった後').map(c => c.id));
    const onlyCall = { ...detail.call, items: detail.call.items.filter(i => hearingIds.has(i.id)) };
    const { unmount } = render(<TalkCallsTable data={{ ...data, calls: [onlyCall] }} onOpen={() => undefined} />);
    const row = screen.getByTestId('talk-call-row');
    expect(Array.from(row.querySelectorAll('td')).slice(3, 13).map(td => td.textContent)).toEqual(Array(10).fill('−'));
    expect(within(row).getByTestId('talk-call-rank').textContent).toContain('A');
    expect(within(row).getByTestId('talk-call-answers').textContent).toContain('3か月以内');
    unmount();
    render(<TalkDetailView data={{ ...detail, call: onlyCall, items: detail.items.filter(i => hearingIds.has(i.id)) }} />);
    expect(screen.queryAllByTestId('talk-item')).toHaveLength(0);
    expect(screen.getAllByTestId('talk-hearing-item')).toHaveLength(6);
    expect(screen.getByTestId('talk-detail-rank').textContent).toContain('A');
  });
});

describe('トークの振り返り: 判定の裏の処理の状態の 1 行', () => {
  const base = { name: 'talk_review.known_ids', failing_since: '2026-12-23T09:46:00Z', next_try_at: '2026-12-23T09:48:00Z', last_ok_at: null };
  it('全部動いていれば何も出さない', () => {
    expect(workerProblemText(undefined)).toBeNull();
    expect(workerProblemText([])).toBeNull();
  });
  it('やり直し中だけなら出さない。止まっていれば続けて読めない回数と最後に動き始めた時刻、管理者への知らせ', () => {
    expect(workerProblemText([{ ...base, state: 'retrying', failures: 2 }])).toBeNull();
    expect(workerProblemText([
      { ...base, state: 'retrying', failures: 1 },
      { ...base, name: 'talk_review.contact_known_ids', state: 'stuck', failures: 6, last_ok_at: '2026-12-22T23:00:00Z' },
    ])).toBe(
      '判定の裏の処理が動いていません（12/23 18:46 からデータベースを続けて 6 回読めず、10 分おきにやり直しています）。その間、新しい電話の判定は進みません。最後に動き始めたのは 12/23 08:00 です。管理者に知らせてください。',
    );
    expect(workerProblemText([{ ...base, state: 'stuck', failures: 5 }])).toBe(
      '判定の裏の処理が動いていません（12/23 18:46 からデータベースを続けて 5 回読めず、10 分おきにやり直しています）。その間、新しい電話の判定は進みません。この起動では、まだ一度も動き始めていません。管理者に知らせてください。',
    );
  });
});
