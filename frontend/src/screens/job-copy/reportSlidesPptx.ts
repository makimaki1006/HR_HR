/**
 * 報告書を PowerPoint（.pptx）にしてブラウザで保存する（2026-12-10 ユーザー依頼）。
 * 画面のスライドを測った結果（reportDeckMeasure）を、文字はテキストボックス、表は表、図は画像として置く。
 * Google の設定は要らない。できた .pptx は Google ドライブに上げれば Google スライドとしても開ける。
 * pptxgenjs は押したときだけ読み込む（ほかの画面の読み込みを重くしない）。
 */
import { hex, measureDeck } from './reportDeckMeasure';
import type { Box, Part, TextStyle } from './reportDeckMeasure';

const FONT = 'Meiryo';
const IN = (pt: number) => Math.round(pt / 72 * 10000) / 10000;
const place = (b: Box) => ({ x: IN(b.x), y: IN(b.y), w: IN(Math.max(b.w, 2)), h: IN(Math.max(b.h, 2)) });
const textOptions = (s: TextStyle) => ({
  fontFace: FONT, fontSize: Math.round(s.size * 10) / 10, bold: s.bold, align: s.align,
  ...(s.color ? { color: hex(s.color) } : {}),
  ...(s.lineSpacing ? { lineSpacingMultiple: Math.round(s.lineSpacing * 100) / 100 } : {}),
});

/** ファイル名に使えない文字を除く。 */
export function pptxFileName(title: string): string {
  return `${title.replace(/[\\/:*?"<>|]/g, '').trim() || '報告書'}.pptx`;
}

export async function savePptx(deck: HTMLElement, title: string): Promise<void> {
  const [{ default: PptxGenJS }, slides] = await Promise.all([import('pptxgenjs'), measureDeck(deck)]);
  const pptx = new PptxGenJS();
  pptx.layout = 'LAYOUT_16x9'; // 10in × 5.625in（画面のスライドと同じ）
  pptx.title = title;
  for (const measured of slides) {
    const slide = pptx.addSlide();
    if (measured.background) slide.background = { color: hex(measured.background) };
    for (const part of measured.parts) add(pptx, slide, part);
  }
  await pptx.writeFile({ fileName: pptxFileName(title) });
}

type Pptx = InstanceType<typeof import('pptxgenjs').default>;
type Slide = ReturnType<Pptx['addSlide']>;

function add(pptx: Pptx, slide: Slide, part: Part) {
  switch (part.kind) {
    case 'rect':
      slide.addShape(pptx.ShapeType.rect, {
        ...place(part.box),
        fill: part.fill ? { color: hex(part.fill), transparency: Math.round((1 - part.fill.alpha) * 100) } : { type: 'none' },
        line: part.border ? { color: hex(part.border.color), width: part.border.width } : { type: 'none' },
      });
      return;
    case 'line':
      // 線は細い塗りの四角で描く（ビューアによって高さ 0 の線が描かれないことがあるため）
      slide.addShape(pptx.ShapeType.rect, { x: IN(part.box.x), y: IN(part.box.y - part.width / 2), w: IN(part.box.w), h: IN(Math.max(part.width, 0.5)), fill: { color: hex(part.color) }, line: { type: 'none' } });
      return;
    case 'image':
      slide.addImage({ data: part.png, ...place(part.box) });
      return;
    case 'text': {
      const options = { ...place({ ...part.box, w: part.box.w + 6 }), ...textOptions(part.style), valign: 'top' as const, margin: 0, fit: 'none' as const };
      if (part.runs) {
        slide.addText(part.runs.map(run => ({ text: run.text.replace(/\n$/, ''), options: { ...textOptions(run.style), breakLine: run.text.endsWith('\n') } })), options);
      } else if (part.bullets) {
        slide.addText(part.lines.map(line => ({ text: line, options: { bullet: part.bullets === 'number' ? { type: 'number' as const } : true, breakLine: true } })), { ...options, paraSpaceAfter: 2 });
      } else slide.addText(part.lines.join('\n'), options);
      return;
    }
    case 'table': {
      const rows = part.rows.map(row => row.cells.map(cell => ({
        text: cell.text,
        options: { ...textOptions(cell.style), valign: 'middle' as const, ...(cell.colSpan > 1 ? { colspan: cell.colSpan } : {}), ...(cell.fill ? { fill: { color: hex(cell.fill) } } : {}), margin: [2, 5, 2, 5] as [number, number, number, number] },
      })));
      slide.addTable(rows, {
        x: IN(part.box.x), y: IN(part.box.y), w: IN(part.box.w), colW: part.colWidths.map(IN), rowH: part.rows.map(row => IN(row.height)),
        border: [{ type: 'none' }, { type: 'none' }, { type: 'solid', pt: 0.75, color: 'DFE4E9' }, { type: 'none' }],
        autoPage: false,
      });
      return;
    }
  }
}
