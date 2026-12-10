/**
 * 報告書を Google スライドに出す（2026-12-09 ユーザー決定 B: 文字と表はスライドの部品、図だけ画像）。
 * 画面のスライドを測った結果（reportDeckMeasure）を、Slides API の要求（batchUpdate）にする。
 * 送る先はサーバー（/api/job-copy/report/slides/start）。サーバーが Google の許可を取り、本人のドライブにスライドを作る。
 */
import { ApiHttpError, apiPost } from '../../api/client';
import { measureDeck, visible } from './reportDeckMeasure';
import type { Box, Part, Rgb, TextStyle } from './reportDeckMeasure';

const FONT = 'Noto Sans JP';
type Req = Record<string, unknown>;

const color = (c: Rgb) => ({ rgbColor: { red: c.red, green: c.green, blue: c.blue } });
const pt = (v: number) => ({ magnitude: Math.max(0, Math.round(v * 100) / 100), unit: 'PT' });
const placed = (page: string, b: Box) => ({
  pageObjectId: page,
  size: { width: pt(Math.max(b.w, 4)), height: pt(Math.max(b.h, 4)) },
  transform: { scaleX: 1, scaleY: 1, translateX: Math.round(b.x * 100) / 100, translateY: Math.round(b.y * 100) / 100, unit: 'PT' },
});
const ALIGN = { left: 'START', center: 'CENTER', right: 'END' } as const;
const textStyle = (s: TextStyle) => ({ fontFamily: FONT, fontSize: pt(s.size), bold: s.bold, ...(s.color ? { foregroundColor: { opaqueColor: color(s.color) } } : {}) });
const WHITE = { solidFill: { color: { rgbColor: { red: 1, green: 1, blue: 1 } } } };

class Builder {
  requests: Req[] = [];
  images: Record<string, string> = {};
  private n = 0;
  id(prefix: string) { this.n += 1; return `${prefix}${String(this.n).padStart(5, '0')}`; }

  part(page: string, part: Part) {
    switch (part.kind) {
      case 'rect': {
        const id = this.id('r');
        this.requests.push({ createShape: { objectId: id, shapeType: 'RECTANGLE', elementProperties: placed(page, part.box) } });
        this.requests.push({ updateShapeProperties: { objectId: id, shapeProperties: {
          shapeBackgroundFill: part.fill ? { solidFill: { color: color(part.fill), alpha: part.fill.alpha } } : { propertyState: 'NOT_RENDERED' },
          outline: part.border ? { outlineFill: { solidFill: { color: color(part.border.color) } }, weight: pt(part.border.width) } : { propertyState: 'NOT_RENDERED' },
        }, fields: 'shapeBackgroundFill,outline' } });
        return;
      }
      case 'line': {
        const id = this.id('l');
        this.requests.push({ createLine: { objectId: id, lineCategory: 'STRAIGHT', elementProperties: placed(page, { ...part.box, h: 0.1 }) } });
        this.requests.push({ updateLineProperties: { objectId: id, lineProperties: { lineFill: { solidFill: { color: color(part.color) } }, weight: pt(part.width) }, fields: 'lineFill,weight' } });
        return;
      }
      case 'image': {
        const key = `i${String(Object.keys(this.images).length + 1)}`;
        this.images[key] = part.png;
        this.requests.push({ createImage: { objectId: this.id('p'), url: `image:${key}`, elementProperties: placed(page, part.box) } });
        return;
      }
      case 'text': {
        const id = this.id('t');
        const s = part.style;
        this.requests.push({ createShape: { objectId: id, shapeType: 'TEXT_BOX', elementProperties: placed(page, { ...part.box, w: part.box.w + 6 }) } });
        this.requests.push({ updateShapeProperties: { objectId: id, shapeProperties: { contentAlignment: 'TOP' }, fields: 'contentAlignment' } });
        const text = part.runs ? part.runs.map(run => run.text).join('') : part.lines.join('\n');
        this.requests.push({ insertText: { objectId: id, text } });
        this.requests.push({ updateTextStyle: { objectId: id, textRange: { type: 'ALL' }, style: textStyle(s), fields: 'fontFamily,fontSize,bold,foregroundColor' } });
        // 文字ごとの見た目（Slides API の位置は UTF-16 の数）
        let at = 0;
        for (const run of part.runs ?? []) {
          const end = at + run.text.length;
          const body = run.text.replace(/\n$/, '');
          if (body) this.requests.push({ updateTextStyle: { objectId: id, textRange: { type: 'FIXED_RANGE', startIndex: at, endIndex: at + body.length }, style: textStyle(run.style), fields: 'fontFamily,fontSize,bold,foregroundColor' } });
          at = end;
        }
        this.requests.push({ updateParagraphStyle: { objectId: id, textRange: { type: 'ALL' }, style: { alignment: ALIGN[s.align], spaceAbove: pt(0), spaceBelow: pt(part.bullets ? 2 : 0), ...(s.lineSpacing ? { lineSpacing: Math.round(s.lineSpacing * 100) } : {}) }, fields: 'alignment,spaceAbove,spaceBelow' + (s.lineSpacing ? ',lineSpacing' : '') } });
        if (part.bullets) this.requests.push({ createParagraphBullets: { objectId: id, textRange: { type: 'ALL' }, bulletPreset: part.bullets === 'number' ? 'NUMBERED_DIGIT_PERIOD' : 'BULLET_DISC_CIRCLE_SQUARE' } });
        return;
      }
      case 'table': {
        const id = this.id('g');
        const cols = part.colWidths.length;
        this.requests.push({ createTable: { objectId: id, rows: part.rows.length, columns: cols, elementProperties: placed(page, part.box) } });
        part.colWidths.forEach((width, c) => { this.requests.push({ updateTableColumnProperties: { objectId: id, columnIndices: [c], tableColumnProperties: { columnWidth: pt(width) }, fields: 'columnWidth' } }); });
        part.rows.forEach((row, r) => {
          let c = 0;
          for (const cell of row.cells) {
            const location = { rowIndex: r, columnIndex: c };
            if (cell.colSpan > 1) this.requests.push({ mergeTableCells: { objectId: id, tableRange: { location, rowSpan: 1, columnSpan: cell.colSpan } } });
            this.requests.push({ updateTableCellProperties: { objectId: id, tableRange: { location, rowSpan: 1, columnSpan: cell.colSpan }, tableCellProperties: { tableCellBackgroundFill: visible(cell.fill) ? { solidFill: { color: color(cell.fill) } } : { propertyState: 'NOT_RENDERED' }, contentAlignment: 'MIDDLE' }, fields: 'tableCellBackgroundFill,contentAlignment' } });
            if (cell.text) {
              this.requests.push({ insertText: { objectId: id, cellLocation: location, text: cell.text } });
              this.requests.push({ updateTextStyle: { objectId: id, cellLocation: location, textRange: { type: 'ALL' }, style: textStyle(cell.style), fields: 'fontFamily,fontSize,bold,foregroundColor' } });
              this.requests.push({ updateParagraphStyle: { objectId: id, cellLocation: location, textRange: { type: 'ALL' }, style: { alignment: ALIGN[cell.style.align] }, fields: 'alignment' } });
            }
            c += cell.colSpan;
          }
          this.requests.push({ updateTableRowProperties: { objectId: id, rowIndices: [r], tableRowProperties: { minRowHeight: pt(row.height) }, fields: 'minRowHeight' } });
        });
        // 罫線は横の線だけ（画面と同じ）
        this.requests.push({ updateTableBorderProperties: { objectId: id, borderPosition: 'ALL', tableBorderProperties: { tableBorderFill: { solidFill: { color: { rgbColor: { red: 0.87, green: 0.89, blue: 0.91 } } } }, weight: pt(0.75), dashStyle: 'SOLID' }, fields: 'tableBorderFill,weight,dashStyle' } });
        for (const position of ['INNER_VERTICAL', 'LEFT', 'RIGHT']) this.requests.push({ updateTableBorderProperties: { objectId: id, borderPosition: position, tableBorderProperties: { tableBorderFill: WHITE, weight: pt(0.75), dashStyle: 'SOLID' }, fields: 'tableBorderFill,weight,dashStyle' } });
        return;
      }
    }
  }
}

/** 印刷用に並べたスライドから、Slides API の要求と図の画像を作る。 */
export async function buildSlidesRequests(deck: HTMLElement): Promise<{ requests: Req[]; images: Record<string, string> }> {
  const b = new Builder();
  for (const slide of await measureDeck(deck)) {
    const page = b.id('s');
    b.requests.push({ createSlide: { objectId: page, slideLayoutReference: { predefinedLayout: 'BLANK' } } });
    if (slide.background) b.requests.push({ updatePageProperties: { objectId: page, pageProperties: { pageBackgroundFill: { solidFill: { color: color(slide.background) } } }, fields: 'pageBackgroundFill' } });
    for (const part of slide.parts) b.part(page, part);
  }
  return { requests: b.requests, images: b.images };
}

export type ExportResult = { ok: true; url: string } | { ok: false; message: string };

const MESSAGES: Record<string, string> = {
  slides_not_configured: 'いまは Google スライドに出せない設定です。',
  slides_busy: '出力が混み合っています。少し待ってからもう一度押してください。',
  invalid_image: '図を画像にできませんでした。',
  invalid_requests: 'スライドの組み立てを送れませんでした。',
  request_not_allowed: 'スライドの組み立てを送れませんでした。',
  csrf_required: 'もう一度押してください。',
};

/** 組み立てをサーバーに送り、Google の許可の URL を受け取る。 */
export async function startSlidesExport(title: string, deck: HTMLElement): Promise<ExportResult> {
  let built: Awaited<ReturnType<typeof buildSlidesRequests>>;
  try { built = await buildSlidesRequests(deck); } catch { return { ok: false, message: 'スライドの組み立てを作れませんでした。' }; }
  const result = await apiPost<{ url: string }>('/api/job-copy/report/slides/start', { title, ...built }, { timeoutMs: 60_000 });
  if (result.ok && typeof result.data.url === 'string') return { ok: true, url: result.data.url };
  if (!result.ok && result.error instanceof ApiHttpError) {
    const code = (result.error.body as { code?: string } | undefined)?.code ?? '';
    return { ok: false, message: MESSAGES[code] ?? `Google スライドに出せませんでした（${String(result.error.status)}）。` };
  }
  return { ok: false, message: 'Google スライドに出せませんでした。通信を確かめて、もう一度押してください。' };
}
