import './transcript-fold.css';

/**
 * 要約を作れなかった電話の文字起こし全文（案件のページと、アラート・順調な案件の詳細で使う）。長いので畳む。
 * 全文は案件の担当と管理者にだけ届く。ほかの人には全文の代わりに `note`（読める人の一言）が届くので、それを出す。
 */
export function TranscriptFold({ text, note }: { text: string | null | undefined; note?: string | null | undefined }) {
  if (!text) return note ? <p className="jc-transcript-note">{note}</p> : null;
  return <details className="jc-transcript"><summary>文字起こし全文を開く</summary><div>{text}</div><p>電話番号・住所・メールなどは伏せています（すべてを伏せられるとは限りません）。</p></details>;
}
