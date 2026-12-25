/** Zoom の開催記録を読めたか。サーバは一度も読めていなければ missing、前の値を使っていれば stale を返す。 */
export interface ZoomMeta { zoom_status?: 'ready' | 'stale' | 'missing'; zoom_last_success_at?: string | null }

/** 画面の注記。コンサルKPI と案件管理で同じ文を出す。読めていれば空。旧画面 (cs_dashboard.html の setFresh) とも同じ文にする。 */
export function zoomNote(meta: ZoomMeta): string {
  if (meta.zoom_status === 'stale') return `Zoom 開催記録は前回取得分を表示しています${meta.zoom_last_success_at ? `（最終取得 ${meta.zoom_last_success_at}）` : ''}。`;
  if (meta.zoom_status === 'missing') return 'Zoom 開催記録は未取得です。接触回数・接触率は判定できません。注意が2つ以上・MTGが60日以上空いている・手が回っていない案件の件数も、実際と違うことがあります。';
  return '';
}
