/**
 * 議事の約束・発言の引用・電話の要約を、担当（コンサル担当・取引の担当者）と管理者でないため
 * サーバが外したときの一言（D275）。件数だけを出す。
 */
export function hiddenPromises(n: number | null | undefined): string {
  const head = n && n > 0 ? `約束が ${String(n)} 件あります` : '記録があります';
  return `${head}（中身はこの案件の担当と管理者だけが見られます）`;
}
