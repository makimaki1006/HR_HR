import { useEffect, useRef, useState } from 'react';
import type { TransferEntry } from '../../generated/TransferEntry';

/** 媒体の画面に人が入れるときの一覧。上から順に写し、入れた項目に印を付ける。 */
export function TransferEntries({ medium, entries, onClose }: { medium: string; entries: TransferEntry[]; onClose: () => void }) {
  const [done, setDone] = useState<ReadonlySet<string>>(new Set());
  const [message, setMessage] = useState('');
  const top = useRef<HTMLElement>(null);
  // 開くボタンは画面の下にあるので、一覧の頭まで動かす。
  useEffect(() => { top.current?.scrollIntoView({ block: 'start' }); }, []);
  async function copy(entry: TransferEntry) {
    try { await navigator.clipboard.writeText(entry.text); setMessage(`「${entry.label}」をコピーしました。`); } catch { setMessage('コピーできませんでした。文字を選んでコピーしてください。'); }
  }
  const mark = (label: string, on: boolean) => { setDone(current => { const next = new Set(current); if (on) next.add(label); else next.delete(label); return next; }); };
  return <section ref={top} className="td-entries" aria-label="入力用の一覧">
    <div className="td-entries-head">
      <h4>{medium}に入れる内容</h4>
      <span role="status">{`${String(entries.length)}項目のうち${String(done.size)}項目を入れました。${message}`}</span>
      <button type="button" className="jc-button" onClick={onClose}>閉じる</button>
    </div>
    <p className="td-hint">{medium}の画面を別のタブで開き、上から順に入れてください。「入れた」の印は、この一覧を閉じるか画面を読み込み直すと消えます。</p>
    <ol>{entries.map(entry => <li key={entry.label} className={done.has(entry.label) ? 'td-done' : undefined}>
      <div><strong>{entry.label}</strong><small>{entry.group}</small></div>
      <p>{/^https:\/\/\S+$/.test(entry.text) ? <a href={entry.text} target="_blank" rel="noreferrer">{entry.text}</a> : entry.text}</p>
      <div>
        <button type="button" className="jc-button" aria-label={`${entry.label}をコピー`} onClick={() => { void copy(entry); }}>コピー</button>
        <label className="td-seen"><input type="checkbox" aria-label={`${entry.label}を入れた`} checked={done.has(entry.label)} onChange={event => { mark(entry.label, event.target.checked); }} />入れた</label>
      </div>
    </li>)}</ol>
  </section>;
}
