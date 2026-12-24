import { useState } from 'react';
import type { ReactNode } from 'react';
import { CloseListButton } from './Pressable';

/** 求人のページで手を動かす入口。ボタンを押すと、タブの上にその作業が開く。 */
export type ListingTask = 'edit' | 'rikurozi' | 'transfer';

export interface ListingTaskOptions {
  active: ListingTask | null;
  onChange: (task: ListingTask | null) => void;
  /** 文面を手直しする。押せないときは理由。 */
  edit: { disabled: string | null; onOpen: () => void; panel: ReactNode };
  /** リクロジ向けの案を作る。押せないときは理由。 */
  rikurozi: { disabled: string | null; panel: ReactNode };
  /** ほかの媒体に載せるための案を作る。押せないときは理由。テスターでない人には渡さず、ボタンも出さない。 */
  transfer?: { disabled: string | null; panel: ReactNode };
  /** くわしい分析を開く（横から開く）。 */
  onAnalysis: () => void;
}

const TITLES: Record<ListingTask, string> = { edit: '文面を手直しする', rikurozi: 'リクロジ向けの案を作る', transfer: 'ほかの媒体に載せる案' };

/** 見出しの右に並べるボタン（文面を手直しする・リクロジ向けの案）と、小さな「くわしい分析」。 */
export function ListingTaskButtons({ options }: { options: ListingTaskOptions }) {
  const { active, onChange } = options;
  const toggle = (task: ListingTask) => { onChange(active === task ? null : task); };
  return <>
    <button type="button" className="jc-button jc-primary" aria-pressed={active === 'edit'} disabled={options.edit.disabled !== null} title={options.edit.disabled ?? undefined} onClick={() => { if (active !== 'edit') options.edit.onOpen(); toggle('edit'); }}>文面を手直しする</button>
    <button type="button" className="jc-button" aria-pressed={active === 'rikurozi'} disabled={options.rikurozi.disabled !== null} title={options.rikurozi.disabled ?? undefined} onClick={() => { toggle('rikurozi'); }}>リクロジ向けの案</button>
    {options.transfer && <button type="button" className="jc-button" aria-pressed={active === 'transfer'} disabled={options.transfer.disabled !== null} title={options.transfer.disabled ?? undefined} onClick={() => { toggle('transfer'); }}>ほかの媒体に載せる案</button>}
  </>;
}

/** 見出しの右のボタンの並びの最後に小さく置く「くわしい分析」。 */
export function ListingAnalysisLink({ options }: { options: ListingTaskOptions }) {
  return <button type="button" className="jc-open lt-analysis" onClick={options.onAnalysis}>くわしい分析を開く ›</button>;
}

/** 手直し・リクロジ向けの案の作業欄。閉じても入力は消さず、開いていない欄は隠す。 */
export function ListingTaskPanels({ options }: { options: ListingTaskOptions }) {
  const { active, onChange } = options;
  const [opened, setOpened] = useState<readonly ListingTask[]>(active ? [active] : []);
  if (active && !opened.includes(active)) setOpened([...opened, active]);
  const panels: [ListingTask, ReactNode][] = [['edit', options.edit.panel], ['rikurozi', options.rikurozi.panel], ['transfer', options.transfer?.panel]];
  return <>{panels.map(([task, panel]) => panel && (active === task || opened.includes(task)) ? <section key={task} className="lt-panel" role="region" aria-label={TITLES[task]} hidden={active !== task}>
    <div className="lt-panel-head"><h3>{TITLES[task]}</h3><CloseListButton label={TITLES[task]} onClick={() => { onChange(null); }} /></div>
    {panel}
  </section> : null)}</>;
}
