import './transcript-fold.css';

/** 要約を作れなかった電話の文字起こし全文。長いので畳み、開いたときだけ読む（案件のページと、アラート・順調な案件の詳細で使う）。 */
export function TranscriptFold({ text }: { text: string | null | undefined }) {
  if (!text) return null;
  return <details className="jc-transcript"><summary>文字起こし全文を開く</summary><div>{text}</div><p>電話番号・住所・メールなどは伏せています（すべてを伏せられるとは限りません）。</p></details>;
}
