import { useCallback, useEffect, useState } from 'react';
import { dealDraftUrl, loadRuns, RUNS_POLL_MS, STAGE_LABEL, when } from '../jobgen/autoRuns';
import type { AutoRun } from '../jobgen/autoRuns';
import { OutLink } from './Pressable';
import './deal-drafts.css';

/** はじめから見せる件数。それより古いものは「ほか N 件」で開く。 */
const SHOWN = 3;

function RunState({ dealId, run }: { dealId: string; run: AutoRun }) {
  if (run.status === 'running') return <span>作成中：{run.step ?? '順番待ち'}</span>;
  if (run.status === 'failed') return <span className="dd-failed">止まりました：{run.error}</span>;
  return <OutLink href={dealDraftUrl(dealId, run.id)} label="開く" name={`${run.title || '職種名なし'}の${STAGE_LABEL[run.stage]}を開く（新しいタブ）`} />;
}

/** 案件から求人の初稿を作り始める入口と、この案件で作った求人の一覧。求人票がまだ無い案件でも使う。 */
export function DealDrafts({ dealId }: { dealId: string }) {
  const [runs, setRuns] = useState<AutoRun[] | null>(null);
  const [error, setError] = useState('');
  const [all, setAll] = useState(false);
  const load = useCallback(() => loadRuns(dealId).then(
    found => { setRuns(found); setError(''); },
    (cause: unknown) => { setError(cause instanceof Error ? cause.message : '作った求人を読み込めませんでした'); },
  ), [dealId]);
  useEffect(() => { void load(); }, [load]);
  // 別のタブで作り始めて戻ったときに出す。作っている間は間隔を空けて読み直す。
  const running = runs?.some(run => run.status === 'running') ?? false;
  useEffect(() => {
    const refresh = () => { if (document.visibilityState === 'visible') void load(); };
    document.addEventListener('visibilitychange', refresh);
    const timer = running ? window.setInterval(refresh, RUNS_POLL_MS) : undefined;
    return () => { document.removeEventListener('visibilitychange', refresh); window.clearInterval(timer); };
  }, [load, running]);
  const shown = all ? runs ?? [] : (runs ?? []).slice(0, SHOWN);
  const rest = (runs?.length ?? 0) - shown.length;
  return <section className="fg-root dd-root" aria-label="求人の初稿">
    <header><h2>求人の初稿</h2><OutLink href={dealDraftUrl(dealId)} label="求人の初稿を作る" name="求人の初稿を作る（新しいタブ）" /></header>
    {error && <p role="alert">{error} <button type="button" className="jc-button" aria-label="求人の初稿をもう一度読み込む" onClick={() => { void load(); }}>もう一度読み込む</button></p>}
    {!runs && !error && <p role="status">作った求人を読み込んでいます…</p>}
    {runs?.length === 0 && <p>まだありません。顧客の求人票や初回MTGの記録から作れます。</p>}
    {shown.length > 0 && <ul className="dd-list">{shown.map(run => <li key={run.id}>
      <div><b>{run.title || '（職種名なし）'}</b> <span className="dd-stage">{STAGE_LABEL[run.stage]}</span><small>{when(run.created_at)}・{run.created_by.split('@')[0]}</small></div>
      <RunState dealId={dealId} run={run} />
    </li>)}</ul>}
    {rest > 0 && <button type="button" className="jc-open" onClick={() => { setAll(true); }}>ほか {rest}件 ▾</button>}
  </section>;
}
