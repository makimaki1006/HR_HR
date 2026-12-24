/**
 * 報告書の下書きを HubSpot の取引に残す（2026-12-08・12-09 ユーザー決定: 新しい保存先は作らず、取引の項目に直近3件）。
 * 持つのは期間・表紙・入れるスライド・図の形・書いた文章だけ。数字は持たない（開くたびに集計から作り直す）。
 */
import type { ReportDraft } from './reportSlidesModel';

/** 取引の項目（複数行テキスト、システム用の JSON）。 */
export const REPORT_SAVE_PROP = 'teiki_mtg_houkoku_data';
/** 残す件数。 */
export const MAX_SAVED = 3;
/** HubSpot の複数行テキストの上限（65,536 文字）より少し小さく。 */
export const MAX_SAVE_CHARS = 65_000;

export interface SavedReport {
  /** 保存した時刻（ISO）。 */
  savedAt: string;
  /** 表紙の担当者名（空なら null）。 */
  savedBy: string | null;
  draft: ReportDraft;
}

const isText = (value: unknown): value is string => typeof value === 'string';

function validDraft(value: unknown): value is ReportDraft {
  if (!value || typeof value !== 'object') return false;
  const d = value as Partial<ReportDraft>;
  return isText(d.from) && isText(d.to) && isText(d.previousFrom) && isText(d.previousTo) && Array.isArray(d.off) && !!d.texts && typeof d.texts === 'object';
}

/** 取引の項目の値から、保存した下書きを新しい順に読む。読めない値は空。 */
export function readSaved(value: string | null | undefined): SavedReport[] {
  if (!value) return [];
  try {
    const parsed = JSON.parse(value) as { items?: unknown };
    if (!Array.isArray(parsed.items)) return [];
    return parsed.items.flatMap((item: unknown) => {
      const row = item as Partial<SavedReport> | null;
      return row && isText(row.savedAt) && validDraft(row.draft) ? [{ savedAt: row.savedAt, savedBy: isText(row.savedBy) ? row.savedBy : null, draft: row.draft }] : [];
    }).sort((a, b) => b.savedAt.localeCompare(a.savedAt)).slice(0, MAX_SAVED);
  } catch {
    return [];
  }
}

/**
 * 新しい下書きを先頭に足し、直近3件にした値を作る。上限の文字数を超えるときは古いものから落とす。
 * 新しい1件だけでも超えるときは null（文章が長すぎて保存できない）。
 */
export function savedValue(list: readonly SavedReport[], item: SavedReport): string | null {
  const items = [item, ...list].slice(0, MAX_SAVED);
  while (items.length) {
    const text = JSON.stringify({ version: 1, items });
    if (text.length <= MAX_SAVE_CHARS) return text;
    items.pop();
  }
  return null;
}

/** 一覧に出す日時（日本時間の M/D HH:MM）。 */
export function savedLabel(item: SavedReport): string {
  const t = new Date(item.savedAt);
  if (Number.isNaN(t.getTime())) return item.savedAt;
  const jst = new Date(t.getTime() + 9 * 3_600_000);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${String(jst.getUTCMonth() + 1)}/${String(jst.getUTCDate())} ${pad(jst.getUTCHours())}:${pad(jst.getUTCMinutes())}`;
}
