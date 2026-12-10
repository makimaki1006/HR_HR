/**
 * 報告書を Google スライドに出す（2026-12-09 ユーザー決定 B: 文字と表はスライドの部品、図だけ画像）。
 * 印刷用に並べたスライド（.rs-print-deck、幅 10in = 960px）の部品の位置と大きさを測り、そのまま Slides API の
 * 要求（batchUpdate）にする。スライドの種類ごとに作り分けないので、画面と PDF と同じ並びになる。
 * - 文字だけの部品 → テキストボックス（文字の大きさ・太さ・色・背景・枠を写す）。箇条書きは箇条書きのまま。
 * - 表 → 表（見出し・合計の行の色、右寄せ）。
 * - 図（SVG・棒の部品）→ 画像（2 倍の解像度の PNG）。
 * 送る先はサーバー（/api/job-copy/report/slides/start）。サーバーが Google の許可を取り、本人のドライブにスライドを作る。
 */
import { ApiHttpError, apiPost } from '../../api/client';

const PT_PER_PX = 0.75; // 10in のスライド = 960px = 720pt
const FONT = 'Noto Sans JP';
type Req = Record<string, unknown>;

interface Rgb { red: number; green: number; blue: number; alpha: number }
function rgb(value: string): Rgb | null {
  const m = /rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)/.exec(value);
  if (!m) return null;
  return { red: Number(m[1]) / 255, green: Number(m[2]) / 255, blue: Number(m[3]) / 255, alpha: m[4] === undefined ? 1 : Number(m[4]) };
}
const color = (c: Rgb) => ({ rgbColor: { red: c.red, green: c.green, blue: c.blue } });
const visible = (c: Rgb | null): c is Rgb => c !== null && c.alpha > 0.05;

interface Box { x: number; y: number; w: number; h: number }
function boxOf(el: Element, origin: DOMRect): Box {
  const r = el.getBoundingClientRect();
  return { x: (r.left - origin.left) * PT_PER_PX, y: (r.top - origin.top) * PT_PER_PX, w: r.width * PT_PER_PX, h: r.height * PT_PER_PX };
}
const pt = (v: number) => ({ magnitude: Math.max(0, Math.round(v * 100) / 100), unit: 'PT' });
const placed = (page: string, b: Box) => ({
  pageObjectId: page,
  size: { width: pt(Math.max(b.w, 4)), height: pt(Math.max(b.h, 4)) },
  transform: { scaleX: 1, scaleY: 1, translateX: Math.round(b.x * 100) / 100, translateY: Math.round(b.y * 100) / 100, unit: 'PT' },
});

/** 図として画像にする部品か（SVG を含む・棒の部品）。 */
function isGraphic(el: Element): boolean {
  if (el.tagName.toLowerCase() === 'svg') return true;
  if (el.querySelector('svg')) return true;
  return el.matches('.rs-vbars, .rs-hb, .rs-hbars') || el.querySelector('.rs-vbars, .rs-hb, i[style*="height"], i[style*="width"]') !== null;
}
const BLOCK = new Set(['block', 'flex', 'grid', 'list-item', 'table', 'flow-root']);
function blockChildren(el: Element): Element[] {
  return [...el.children].filter(child => BLOCK.has(getComputedStyle(child).display) && child.getBoundingClientRect().width > 0);
}

/** 部品を PNG にする（計算済みの見た目を書き込んだ写しを SVG の foreignObject で描く）。 */
async function toPng(el: HTMLElement): Promise<string> {
  const rect = el.getBoundingClientRect();
  const clone = el.cloneNode(true) as HTMLElement;
  const copy = (from: Element, to: Element) => {
    const style = getComputedStyle(from);
    let text = '';
    for (let i = 0; i < style.length; i += 1) { const name = style.item(i); text += `${name}:${style.getPropertyValue(name)};`; }
    (to as HTMLElement).setAttribute('style', text);
    [...from.children].forEach((child, i) => { const target = to.children[i]; if (target) copy(child, target); });
  };
  copy(el, clone);
  clone.style.visibility = 'visible';
  clone.style.margin = '0';
  const scale = 2;
  const w = Math.ceil(rect.width);
  const h = Math.ceil(rect.height);
  const xml = new XMLSerializer().serializeToString(clone);
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${String(w * scale)}" height="${String(h * scale)}"><foreignObject x="0" y="0" width="${String(w)}" height="${String(h)}" transform="scale(${String(scale)})"><div xmlns="http://www.w3.org/1999/xhtml">${xml}</div></foreignObject></svg>`;
  const img = new Image();
  img.decoding = 'sync';
  await new Promise<void>((resolve, reject) => { img.onload = () => { resolve(); }; img.onerror = () => { reject(new Error('image')); }; img.src = `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`; });
  const canvas = document.createElement('canvas');
  canvas.width = w * scale;
  canvas.height = h * scale;
  const ctx = canvas.getContext('2d');
  if (!ctx) throw new Error('canvas');
  ctx.fillStyle = '#ffffff';
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  ctx.drawImage(img, 0, 0);
  return canvas.toDataURL('image/png');
}

class Builder {
  requests: Req[] = [];
  images: Record<string, string> = {};
  private n = 0;
  id(prefix: string) { this.n += 1; return `${prefix}${String(this.n).padStart(5, '0')}`; }

  /** 背景・枠だけの四角。 */
  rect(page: string, b: Box, el: Element) {
    const s = getComputedStyle(el);
    const fill = rgb(s.backgroundColor);
    const border = rgb(s.borderTopColor);
    const bw = parseFloat(s.borderTopWidth) || 0;
    if (!visible(fill) && !(bw > 0 && visible(border))) return;
    const id = this.id('r');
    this.requests.push({ createShape: { objectId: id, shapeType: 'RECTANGLE', elementProperties: placed(page, b) } });
    const props: Record<string, unknown> = {};
    const fields: string[] = [];
    props.shapeBackgroundFill = visible(fill) ? { solidFill: { color: color(fill), alpha: fill.alpha } } : { propertyState: 'NOT_RENDERED' };
    fields.push('shapeBackgroundFill');
    props.outline = bw > 0 && visible(border) ? { outlineFill: { solidFill: { color: color(border) } }, weight: pt(bw * PT_PER_PX) } : { propertyState: 'NOT_RENDERED' };
    fields.push('outline');
    this.requests.push({ updateShapeProperties: { objectId: id, shapeProperties: props, fields: fields.join(',') } });
  }

  /** 文字の箱。lines は段落。bullets は箇条書き。 */
  text(page: string, b: Box, el: Element, lines: string[], bullets: 'disc' | 'number' | null = null) {
    const content = lines.map(line => line.replace(/\s+$/g, '')).filter((line, i, all) => line !== '' || (i > 0 && i < all.length - 1)).join('\n');
    if (!content.trim()) return;
    const s = getComputedStyle(el);
    const id = this.id('t');
    this.requests.push({ createShape: { objectId: id, shapeType: 'TEXT_BOX', elementProperties: placed(page, { ...b, w: b.w + 6 }) } });
    this.requests.push({ updateShapeProperties: { objectId: id, shapeProperties: { contentAlignment: 'TOP' }, fields: 'contentAlignment' } });
    this.requests.push({ insertText: { objectId: id, text: content } });
    const fg = rgb(s.color);
    const size = parseFloat(s.fontSize) * PT_PER_PX;
    const bold = Number(s.fontWeight) >= 600;
    this.requests.push({ updateTextStyle: { objectId: id, textRange: { type: 'ALL' }, style: { fontFamily: FONT, fontSize: pt(size), bold, ...(fg ? { foregroundColor: { opaqueColor: color(fg) } } : {}) }, fields: 'fontFamily,fontSize,bold,foregroundColor' } });
    const align = s.textAlign === 'center' ? 'CENTER' : s.textAlign === 'right' || s.textAlign === 'end' ? 'END' : 'START';
    const lh = parseFloat(s.lineHeight);
    this.requests.push({ updateParagraphStyle: { objectId: id, textRange: { type: 'ALL' }, style: { alignment: align, spaceAbove: pt(0), spaceBelow: pt(bullets ? 2 : 0), ...(Number.isFinite(lh) && lh > 0 ? { lineSpacing: Math.round(lh / parseFloat(s.fontSize) * 100) } : {}) }, fields: 'alignment,spaceAbove,spaceBelow' + (Number.isFinite(lh) && lh > 0 ? ',lineSpacing' : '') } });
    if (bullets) this.requests.push({ createParagraphBullets: { objectId: id, textRange: { type: 'ALL' }, bulletPreset: bullets === 'number' ? 'NUMBERED_DIGIT_PERIOD' : 'BULLET_DISC_CIRCLE_SQUARE' } });
  }

  table(page: string, b: Box, table: HTMLTableElement) {
    const rows = [...table.rows].filter(row => row.getBoundingClientRect().height > 0);
    if (!rows.length) return;
    const widths = rows.map(row => [...row.cells].reduce((sum, cell) => sum + cell.colSpan, 0));
    const cols = Math.max(...widths);
    const id = this.id('g');
    this.requests.push({ createTable: { objectId: id, rows: rows.length, columns: cols, elementProperties: placed(page, b) } });
    // 列の幅（全部の列が埋まる行で測る）
    const full = rows.find(row => row.cells.length === cols);
    if (full) [...full.cells].forEach((cell, c) => {
      this.requests.push({ updateTableColumnProperties: { objectId: id, columnIndices: [c], tableColumnProperties: { columnWidth: pt(cell.getBoundingClientRect().width * PT_PER_PX) }, fields: 'columnWidth' } });
    });
    rows.forEach((row, r) => {
      let c = 0;
      [...row.cells].forEach(cell => {
        const s = getComputedStyle(cell);
        const text = cell.innerText.replace(/\s+\n/g, '\n').trim();
        const location = { rowIndex: r, columnIndex: c };
        if (cell.colSpan > 1) this.requests.push({ mergeTableCells: { objectId: id, tableRange: { location, rowSpan: 1, columnSpan: cell.colSpan } } });
        const fill = rgb(s.backgroundColor) ?? rgb(getComputedStyle(row).backgroundColor);
        this.requests.push({ updateTableCellProperties: { objectId: id, tableRange: { location, rowSpan: 1, columnSpan: cell.colSpan }, tableCellProperties: { tableCellBackgroundFill: visible(fill) ? { solidFill: { color: color(fill) } } : { propertyState: 'NOT_RENDERED' }, contentAlignment: 'MIDDLE' }, fields: 'tableCellBackgroundFill,contentAlignment' } });
        if (text) {
          this.requests.push({ insertText: { objectId: id, cellLocation: location, text } });
          const fg = rgb(s.color);
          this.requests.push({ updateTextStyle: { objectId: id, cellLocation: location, textRange: { type: 'ALL' }, style: { fontFamily: FONT, fontSize: pt(parseFloat(s.fontSize) * PT_PER_PX), bold: Number(s.fontWeight) >= 600, ...(fg ? { foregroundColor: { opaqueColor: color(fg) } } : {}) }, fields: 'fontFamily,fontSize,bold,foregroundColor' } });
          const align = s.textAlign === 'center' ? 'CENTER' : s.textAlign === 'right' || s.textAlign === 'end' ? 'END' : 'START';
          this.requests.push({ updateParagraphStyle: { objectId: id, cellLocation: location, textRange: { type: 'ALL' }, style: { alignment: align }, fields: 'alignment' } });
        }
        c += cell.colSpan;
      });
    });
    // 行の高さは中身で決まる。最小の高さだけ、画面の行の高さに合わせる。
    rows.forEach((row, r) => {
      this.requests.push({ updateTableRowProperties: { objectId: id, rowIndices: [r], tableRowProperties: { minRowHeight: pt(row.getBoundingClientRect().height * PT_PER_PX) }, fields: 'minRowHeight' } });
    });
    // 罫線は横の線だけ（画面と同じ）
    this.requests.push({ updateTableBorderProperties: { objectId: id, borderPosition: 'ALL', tableBorderProperties: { tableBorderFill: { solidFill: { color: { rgbColor: { red: 0.87, green: 0.89, blue: 0.91 } } } }, weight: pt(0.75), dashStyle: 'SOLID' }, fields: 'tableBorderFill,weight,dashStyle' } });
    this.requests.push({ updateTableBorderProperties: { objectId: id, borderPosition: 'INNER_VERTICAL', tableBorderProperties: { tableBorderFill: { solidFill: { color: { rgbColor: { red: 1, green: 1, blue: 1 } } } }, weight: pt(0.75), dashStyle: 'SOLID' }, fields: 'tableBorderFill,weight,dashStyle' } });
    this.requests.push({ updateTableBorderProperties: { objectId: id, borderPosition: 'LEFT', tableBorderProperties: { tableBorderFill: { solidFill: { color: { rgbColor: { red: 1, green: 1, blue: 1 } } } }, weight: pt(0.75), dashStyle: 'SOLID' }, fields: 'tableBorderFill,weight,dashStyle' } });
    this.requests.push({ updateTableBorderProperties: { objectId: id, borderPosition: 'RIGHT', tableBorderProperties: { tableBorderFill: { solidFill: { color: { rgbColor: { red: 1, green: 1, blue: 1 } } } }, weight: pt(0.75), dashStyle: 'SOLID' }, fields: 'tableBorderFill,weight,dashStyle' } });
  }

  async image(page: string, b: Box, el: HTMLElement) {
    const key = `i${String(Object.keys(this.images).length + 1)}`;
    this.images[key] = await toPng(el);
    this.requests.push({ createImage: { objectId: this.id('p'), url: `image:${key}`, elementProperties: placed(page, b) } });
  }

  /** 部品を写す。表 → 表、図 → 画像、中に段の部品があれば中へ、文字だけなら文字の箱。 */
  async node(page: string, el: HTMLElement, origin: DOMRect) {
    const b = boxOf(el, origin);
    if (b.w < 1 || b.h < 1) return;
    const tag = el.tagName.toLowerCase();
    if (tag === 'table') { this.table(page, b, el as HTMLTableElement); return; }
    if (isGraphic(el)) { await this.image(page, b, el); return; }
    if (tag === 'ul' || tag === 'ol') {
      const items = [...el.children].filter(child => child.tagName.toLowerCase() === 'li').map(li => (li as HTMLElement).innerText.replace(/\n+/g, ' ').trim());
      const marker = getComputedStyle(el).listStyleType;
      this.text(page, b, el, items, marker === 'none' ? null : tag === 'ol' || marker === 'decimal' ? 'number' : 'disc');
      return;
    }
    this.rect(page, b, el);
    const children = blockChildren(el);
    if (children.length) { for (const child of children) await this.node(page, child as HTMLElement, origin); return; }
    this.text(page, b, el, el.innerText.split('\n'));
  }
}

/** 印刷用に並べたスライドから、Slides API の要求と図の画像を作る。 */
export async function buildSlidesRequests(deck: HTMLElement): Promise<{ requests: Req[]; images: Record<string, string> }> {
  const b = new Builder();
  const slides = [...deck.querySelectorAll<HTMLElement>('.rs-slide')];
  for (const slide of slides) {
    const page = b.id('s');
    b.requests.push({ createSlide: { objectId: page, slideLayoutReference: { predefinedLayout: 'BLANK' } } });
    const bg = rgb(getComputedStyle(slide).backgroundColor);
    if (visible(bg)) b.requests.push({ updatePageProperties: { objectId: page, pageProperties: { pageBackgroundFill: { solidFill: { color: color(bg) } } }, fields: 'pageBackgroundFill' } });
    const origin = slide.getBoundingClientRect();
    for (const part of [...slide.children] as HTMLElement[]) {
      if (part.classList.contains('rs-in')) { for (const child of blockChildren(part)) await b.node(page, child as HTMLElement, origin); }
      else if (part.classList.contains('rs-foot')) {
        // 下の帯: 上の線と、左（資料名・期間）・右（ページ番号）の文字
        const r = boxOf(part, origin);
        const line = b.id('l');
        b.requests.push({ createLine: { objectId: line, lineCategory: 'STRAIGHT', elementProperties: placed(page, { x: r.x, y: r.y, w: r.w, h: 0.1 }) } });
        b.requests.push({ updateLineProperties: { objectId: line, lineProperties: { lineFill: { solidFill: { color: { rgbColor: { red: 0.88, green: 0.9, blue: 0.91 } } } }, weight: pt(0.75) }, fields: 'lineFill,weight' } });
        for (const span of [...part.children] as HTMLElement[]) b.text(page, boxOf(span, origin), span, [span.innerText.replace(/\s*\n\s*/g, '　')]);
      } else await b.node(page, part, origin);
    }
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
