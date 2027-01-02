// 練習の取引だけの「やること」。枠の中のステージと値から作る。オーナーの画面にだけ出し、ほかの人の一覧・件数・知らせには入らない。
import { useEffect, useState } from 'react';
import { ApiAbortedError, ApiHttpError, apiGet, apiPost, apiPut, type ApiResult } from '../../api/client';
import type { FlowPracticeTasks } from '../../generated/FlowPracticeTasks';
import type { FlowTask } from '../../generated/FlowTask';
import { describeApiError } from './useApiGet';

const PATH = '/api/flow/practice/tasks';
const CLOCK_PATH = '/api/flow/practice/clock';
/** 「次へ進める」に出す行き先の数。ほかは日付で選ぶ */
const STEPS = 4;
/** その場で HubSpot を読んで作るので、長く待つ */
const WAIT = { timeoutMs: 90_000 };

function assignee(t: FlowTask): string {
  const who = t.assignee_name ?? t.assignee_email ?? '決まっていません';
  return t.assignee_missing ? `${who}（担当が決まらないため）` : who;
}

function Row({ t, done, busy, mark }: { t: FlowTask; done: boolean; busy: boolean; mark: (t: FlowTask) => void }) {
  return (
    <tr>
      <td>{t.due_on}{t.overdue_days > 0 && <div><strong>▲ {t.overdue_days} 営業日過ぎ</strong></div>}</td>
      <td>{assignee(t)}</td>
      <td><strong>{t.junction_label}</strong><div style={{ whiteSpace: 'pre-wrap' }}>{t.action}</div></td>
      <td>{t.hubspot_url === '' ? t.title : <a className="w8-link" href={t.hubspot_url} target="_blank" rel="noreferrer">{t.title}</a>}{t.count !== null && <div>{t.count} 件</div>}</td>
      <td>{t.can_mark_done && <button type="button" className="w8-button" disabled={busy} onClick={() => { mark(t); }}>{done ? '戻す' : '済みにする'}</button>}</td>
    </tr>
  );
}

/** 練習の日付と、次に行が出る日へ進めるボタン */
function Clock({ data, busy, go }: { data: FlowPracticeTasks; busy: boolean; go: (date: string) => void }) {
  const [day, setDay] = useState('');
  return (
    <div style={{ margin: '12px 0', padding: '12px 16px', border: '1px solid currentColor', borderRadius: 6 }}>
      <p style={{ margin: 0, display: 'flex', gap: 16, alignItems: 'center', flexWrap: 'wrap' }}>
        <strong style={{ fontSize: 20 }} data-testid="practice-clock">
          {data.clock === '' ? `練習の日付: 今日（${data.today}）` : `練習の日付: ${data.clock}（実際は ${data.today}）`}
        </strong>
        {data.clock !== '' && <button type="button" className="w8-button" disabled={busy} onClick={() => { go(''); }}>実際の日付に戻す</button>}
      </p>
      <p style={{ display: 'flex', gap: 8, alignItems: 'center', flexWrap: 'wrap', margin: '12px 0 0' }}>
        <span>次へ進める:</span>
        {data.next.slice(0, STEPS).map((s) => (
          <button key={`${s.date}${s.label}${s.deal}`} type="button" className="w8-button" title={s.deal} disabled={busy} onClick={() => { go(s.date); }}>{s.label}（{s.date}）</button>
        ))}
        <label>日付で選ぶ <input type="date" value={day} min={data.today} onChange={(e) => { setDay(e.target.value); }} /></label>
        <button type="button" className="w8-button" disabled={busy || day === ''} onClick={() => { go(day); }}>この日へ</button>
      </p>
      <p className="w8-subtle" style={{ marginBottom: 0 }}>変わるのは、この練習の取引を見る日付だけです。HubSpot の契約日は変えません。会議やメールの日時は、実際の日付のままです。</p>
    </div>
  );
}

function messageOf(e: ApiResult<FlowPracticeTasks>): string {
  if (e.ok) return '';
  const body = e.error instanceof ApiHttpError ? (e.error.body as { message?: unknown } | undefined) : undefined;
  return typeof body?.message === 'string' && body.message !== '' ? body.message : describeApiError(e.error).title;
}

function Rows({ tasks, done, busy, mark }: { tasks: FlowTask[]; done: boolean; busy: boolean; mark: (t: FlowTask) => void }) {
  return (
    <div className="w8-table-wrap">
      <table className="w8-table w8-table-dense">
        <thead><tr><th>期限</th><th>だれに</th><th>すること</th><th>取引</th><th /></tr></thead>
        <tbody>{tasks.map((t) => <Row key={t.key} t={t} done={done} busy={busy} mark={mark} />)}</tbody>
      </table>
    </div>
  );
}

export function PracticeTasks({ fixture }: { fixture: boolean }) {
  const [data, setData] = useState<FlowPracticeTasks | null>(fixture ? TASKS_FIXTURE : null);
  const [busy, setBusy] = useState(!fixture);
  const [error, setError] = useState('');
  const take = (r: ApiResult<FlowPracticeTasks>) => {
    if (!r.ok && r.error instanceof ApiAbortedError) return;
    setBusy(false);
    if (r.ok) { setData(r.data); setError(''); } else { setError(messageOf(r)); }
  };
  useEffect(() => {
    if (fixture) return;
    const c = new AbortController();
    void apiGet<FlowPracticeTasks>(PATH, { ...WAIT, signal: c.signal }).then(take);
    return () => { c.abort(); };
  }, [fixture]);
  const run = (call: () => Promise<ApiResult<FlowPracticeTasks>>) => {
    if (fixture) { setError('架空の見本なので、何も保存しません'); return; }
    setBusy(true);
    void call().then(take);
  };
  const mark = (done: boolean) => (t: FlowTask) => { run(() => apiPost<FlowPracticeTasks>(`${PATH}/done`, { key: t.key, done }, WAIT)); };
  const tasks = data === null ? [] : [...data.list.tasks, ...data.list.carried];
  return (
    <div className="w8-card" style={{ marginBottom: 16 }} aria-busy={busy}>
      <p style={{ display: 'flex', gap: 16, alignItems: 'center', margin: 0 }}>
        <strong style={{ fontSize: 18 }}>練習の「やること」</strong>
        <button type="button" className="w8-button" disabled={busy} onClick={() => { run(() => apiGet<FlowPracticeTasks>(`${PATH}?fresh=1`, WAIT)); }}>読み直す</button>
        {busy && <span className="w8-subtle">作っています…</span>}
      </p>
      <p className="w8-subtle">枠の中のステージと値で作った、練習の取引だけの行です。見えるのはこの画面だけで、担当の人の一覧には出ません。</p>
      {data !== null && <Clock data={data} busy={busy} go={(date) => { run(() => apiPut<FlowPracticeTasks>(CLOCK_PATH, { date }, WAIT)); }} />}
      {error !== '' && <p className="w8-alert w8-alert-red" role="alert">{error}</p>}
      {data !== null && (data.list.stale || data.list.unread_rules > 0) && (
        <p className="w8-alert" role="status">読めなかった決まりがあります。出ていない行があるかもしれません。「読み直す」を押してください（理由は下の「作るときの注意」）。</p>
      )}
      {data !== null && (tasks.length === 0
        ? <p className="w8-empty">{data.list.as_of === '' ? 'まだ作れていません。' : '今のステージで出る行はありません。'}</p>
        : <Rows tasks={tasks} done={false} busy={busy} mark={mark(true)} />)}
      {data !== null && data.done.length > 0 && (
        <details>
          <summary>済みにしたもの（{data.done.length} 件）</summary>
          <Rows tasks={data.done} done busy={busy} mark={mark(false)} />
        </details>
      )}
      <details>
        <summary>ここに出ないもの{data !== null && data.list.problems.length > 0 && `・作るときの注意（${String(data.list.problems.length)} 件）`}</summary>
        <ul style={{ paddingLeft: 24 }}>
          <li>応募の行、日付だけで出る行（月初の目標など）、会議の約束の行</li>
          <li>申込書・入金・掲載の数を、外のシートや記録から読んで出す行</li>
          <li>行を開いたときの下書き</li>
          {data?.list.problems.map((p) => <li key={p}>{p}</li>)}
        </ul>
      </details>
    </div>
  );
}

const task = (over: Partial<FlowTask>): FlowTask => ({
  key: 'J06:7001:1', junction: 'J06', junction_label: 'BPO のアポを FS に渡す', step_from: 'BPO がアポを取った', action: '取引の担当を FS に付け替える',
  assignee_email: 'sv@example.com', assignee_name: '架空 責任者', assignee_missing: false, assignee_source: 'confirmed', has_draft: false,
  object_type: 'deal', object_id: '7001', title: '【練習】架空運輸', started_at: '2027-01-05T10:00:00+09:00', due_on: '2027-01-05', overdue_days: 0,
  count: null, carried_count: null, can_mark_done: false, hubspot_url: 'https://app.hubspot.com/', app_url: null, ...over,
});

export const TASKS_FIXTURE: FlowPracticeTasks = {
  list: {
    as_of: '2027-01-05T10:05:00+09:00', stale: false, enabled: true, problems: [], unread_rules: 0, carried: [],
    tasks: [
      task({}),
      task({ key: 'J06b:7001:1', junction: 'J06b', junction_label: 'BPO のアポを受け取る', action: '会議と案内を用意する', assignee_name: '架空 営業', can_mark_done: true }),
    ],
  },
  done: [],
  clock: '2027-01-06', today: '2027-01-05',
  next: [
    { date: '2027-01-08', label: '商談の前営業日', deal: '【練習】架空運輸' },
    { date: '2027-01-12', label: '商談の日', deal: '【練習】架空運輸' },
  ],
};
