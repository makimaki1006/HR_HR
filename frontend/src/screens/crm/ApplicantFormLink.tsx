import { useState } from 'react';
import './write.css';

interface Result { kind: 'ok' | 'error'; text: string }

async function copy(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/**
 * 応募者に送る選考フォームの、この応募専用のリンクをコピーする。
 * 応募者がこのリンクから回答すると、内容が HubSpot のこの応募に入る。応募ごとに `key` を付けて使う。
 */
export function ApplicantFormLink({ url }: { url: string | null }) {
  const [result, setResult] = useState<Result | null>(null);
  if (!url) return <p className="applicant-callback"><button type="button" disabled>フォームのリンクをコピー</button><span className="applicant-callback-note">フォームのリンクがまだ設定されていないため使えません。</span></p>;
  return <div className="applicant-callback applicant-form-link">
    <button type="button" onClick={() => {
      void copy(url).then(ok => {
        setResult(ok
          ? { kind: 'ok', text: 'この応募専用のリンクをコピーしました。応募者に送ってください。' }
          : { kind: 'error', text: 'コピーできませんでした。下のリンクを選んでコピーしてください。' });
      });
    }}>フォームのリンクをコピー</button>
    <span className="applicant-callback-note">回答は HubSpot のこの応募に入ります。</span>
    {result && <p className={`wr-status ${result.kind === 'ok' ? 'wr-saved' : 'wr-error'}`} role={result.kind === 'ok' ? 'status' : 'alert'}>{result.text}</p>}
    {result?.kind === 'error' && <input className="applicant-form-link-url" type="text" readOnly value={url} aria-label="フォームのリンク" onFocus={e => { e.currentTarget.select(); }} />}
  </div>;
}
