import { useCallback } from 'react';
import { updateJobCopyQuery, useJobCopySearch } from './navigation';

/**
 * 案件ページ（と事業所のまとめ）で選んだ表示の状態（タブ・グラフの見かた・媒体ごとの期間や職種など）を URL に残す。
 * タブを行き来しても、ブラウザの戻る・再読み込みでも同じ状態に戻る。
 *
 * - 名前は `ds_` で始める。どの案件の状態かを `ds_deal` に入れ、別の案件では前の案件の値を読まない。
 * - 書き換えは置き換え（replace）。ブラウザの戻るはタブを 1 つずつさかのぼらず、前の画面（一覧など）へ戻る。
 * - 既定の値は URL に書かない（URL を短く保つ）。
 * - メニューで別の画面へ移るときは消す（ConsultantMenu の viewParams）。
 */
export const DEAL_VIEW_PREFIX = 'ds_';
const OWNER_KEY = 'ds_deal';

function ownedParams(search: string, owner: string): URLSearchParams | null {
  const params = new URLSearchParams(search);
  return params.get(OWNER_KEY) === owner ? params : null;
}

/** 書き換える値。持ち主が変わったら、前の持ち主の `ds_` の値をまとめて消す。 */
function write(owner: string, values: Record<string, string | null>) {
  const params = new URLSearchParams(window.location.search);
  const update: Record<string, string | null> = { ...values, [OWNER_KEY]: owner };
  if (params.get(OWNER_KEY) !== owner) {
    for (const key of params.keys()) if (key.startsWith(DEAL_VIEW_PREFIX) && key !== OWNER_KEY && !(key in values)) update[key] = null;
  }
  updateJobCopyQuery(update, 'replace');
}

/** 決まった選択肢の中から 1 つ選ぶ状態。 */
export function useDealViewChoice<T extends string>(owner: string, key: string, fallback: T, allowed: readonly T[]): [T, (value: T) => void] {
  const search = useJobCopySearch();
  const raw = ownedParams(search, owner)?.get(key) ?? null;
  const value = raw !== null && (allowed as readonly string[]).includes(raw) ? raw as T : fallback;
  const set = useCallback((next: T) => { write(owner, { [key]: next === fallback ? null : next }); }, [owner, key, fallback]);
  return [value, set];
}

/** 自由な文字（日付など）。空は既定。 */
export function useDealViewText(owner: string, key: string, valid: (text: string) => boolean = () => true): [string, (value: string) => void] {
  const search = useJobCopySearch();
  const raw = ownedParams(search, owner)?.get(key) ?? '';
  const value = valid(raw) ? raw : '';
  const set = useCallback((next: string) => { write(owner, { [key]: next === '' ? null : next }); }, [owner, key]);
  return [value, set];
}

/** 文字の並び（選んだ職種など）。「|」でつなぐ。空は既定。 */
export function useDealViewList(owner: string, key: string): [string[], (value: string[]) => void] {
  const search = useJobCopySearch();
  const raw = ownedParams(search, owner)?.get(key) ?? '';
  const value = raw === '' ? [] : raw.split('|').filter(item => item !== '');
  const set = useCallback((next: string[]) => { write(owner, { [key]: next.length ? next.join('|') : null }); }, [owner, key]);
  return [value, set];
}

export const isIsoDay = (text: string) => /^\d{4}-\d{2}-\d{2}$/.test(text);
