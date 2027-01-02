import { ApiHttpError } from '../../api/client';

/** 練習の枠の口が返した、断った理由 */
export function messageOf(e: unknown): string {
  const message = e instanceof ApiHttpError ? (e.body as { message?: unknown } | undefined)?.message : undefined;
  return typeof message === 'string' && message !== '' ? message : '読めませんでした。画面を開き直してください';
}
