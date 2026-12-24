/**
 * 印刷用に並べた報告書のスライド（.rs-print-deck、幅 10in = 960px）の部品の位置・大きさ・見た目を測る。
 * Google スライド（reportSlidesExport）と PowerPoint（reportSlidesPptx）の書き出しで共用する。
 * スライドの種類ごとに作り分けないので、画面・PDF と同じ並びになる。
 * - 文字だけの部品 → 文字（大きさ・太さ・色・寄せ）。箇条書きは箇条書き。背景・枠があれば四角を下に敷く。
 * - 表 → 表（列の幅・行の高さ・セルの背景・文字の見た目）。
 * - 図（SVG・棒の部品）→ 画像（2 倍の解像度の PNG）。
 * 位置と大きさは pt（スライドは 720pt × 405pt）。
 */

const PT_PER_PX = 0.75; // 10in のスライド = 960px = 720pt

export interface Rgb { red: number; green: number; blue: number; alpha: number }
export interface Box { x: number; y: number; w: number; h: number }
export interface TextStyle { size: number; bold: boolean; color: Rgb | null; align: 'left' | 'center' | 'right'; lineSpacing: number | null }
export interface TableCell { text: string; colSpan: number; style: TextStyle; fill: Rgb | null }
export type Part =
  | { kind: 'rect'; box: Box; fill: Rgb | null; border: { color: Rgb; width: number } | null }
  /** runs: 部品の中で文字の大きさ・太さが違うとき（数字のカードの見出しと値など）の、文字ごとの見た目。改行は文字の中の \n。 */
  | { kind: 'text'; box: Box; lines: string[]; bullets: 'disc' | 'number' | null; style: TextStyle; runs?: { text: string; style: TextStyle }[] | undefined }
  | { kind: 'table'; box: Box; colWidths: number[]; rows: { height: number; cells: TableCell[] }[] }
  | { kind: 'image'; box: Box; png: string }
  | { kind: 'line'; box: Box; color: Rgb; width: number };
export interface MeasuredSlide { background: Rgb | null; parts: Part[] }

export function rgb(value: string): Rgb | null {
  const m = /rgba?\(([\d.]+),\s*([\d.]+),\s*([\d.]+)(?:,\s*([\d.]+))?\)/.exec(value);
  if (!m) return null;
  return { red: Number(m[1]) / 255, green: Number(m[2]) / 255, blue: Number(m[3]) / 255, alpha: m[4] === undefined ? 1 : Number(m[4]) };
}
export const visible = (c: Rgb | null): c is Rgb => c !== null && c.alpha > 0.05;
/** 6 桁の 16 進（# なし）。 */
export const hex = (c: Rgb) => [c.red, c.green, c.blue].map(v => Math.round(v * 255).toString(16).padStart(2, '0')).join('').toUpperCase();

function boxOf(el: Element, origin: DOMRect): Box {
  const r = el.getBoundingClientRect();
  return { x: (r.left - origin.left) * PT_PER_PX, y: (r.top - origin.top) * PT_PER_PX, w: r.width * PT_PER_PX, h: r.height * PT_PER_PX };
}
function styleOf(el: Element): TextStyle {
  const s = getComputedStyle(el);
  const size = parseFloat(s.fontSize);
  const lh = parseFloat(s.lineHeight);
  return {
    size: size * PT_PER_PX,
    bold: Number(s.fontWeight) >= 600,
    color: rgb(s.color),
    align: s.textAlign === 'center' ? 'center' : s.textAlign === 'right' || s.textAlign === 'end' ? 'right' : 'left',
    lineSpacing: Number.isFinite(lh) && lh > 0 && size > 0 ? lh / size : null,
  };
}

/** 図として画像にする部品か（SVG を含む・棒の部品）。 */
function isGraphic(el: Element): boolean {
  if (el.tagName.toLowerCase() === 'svg' || el.querySelector('svg')) return true;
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
    to.setAttribute('style', text);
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

/** 背景・枠。四方に枠があれば枠付きの四角、上だけに線があれば（数字のカードなど）四角の上に線。 */
function rectParts(el: Element, box: Box): Part[] {
  const s = getComputedStyle(el);
  const fill = rgb(s.backgroundColor);
  const side = (name: 'top' | 'right' | 'bottom' | 'left') => {
    const width = parseFloat(s.getPropertyValue(`border-${name}-width`)) || 0;
    const color = rgb(s.getPropertyValue(`border-${name}-color`));
    return width > 0 && visible(color) ? { color, width: width * PT_PER_PX } : null;
  };
  const top = side('top');
  const all = top !== null && side('right') !== null && side('bottom') !== null && side('left') !== null;
  const out: Part[] = [];
  if (visible(fill) || all) out.push({ kind: 'rect', box, fill: visible(fill) ? fill : null, border: all ? top : null });
  if (top && !all) out.push({ kind: 'line', box: { x: box.x, y: box.y + top.width / 2, w: box.w, h: 0 }, color: top.color, width: top.width });
  return out;
}

function tablePart(table: HTMLTableElement, box: Box): Part | null {
  const rows = [...table.rows].filter(row => row.getBoundingClientRect().height > 0);
  if (!rows.length) return null;
  const cols = Math.max(...rows.map(row => [...row.cells].reduce((sum, cell) => sum + cell.colSpan, 0)));
  const full = rows.find(row => row.cells.length === cols);
  const colWidths = full ? [...full.cells].map(cell => cell.getBoundingClientRect().width * PT_PER_PX) : Array.from({ length: cols }, () => box.w / cols);
  return {
    kind: 'table', box, colWidths,
    rows: rows.map(row => ({
      height: row.getBoundingClientRect().height * PT_PER_PX,
      cells: [...row.cells].map(cell => {
        const fill = rgb(getComputedStyle(cell).backgroundColor);
        const rowFill = rgb(getComputedStyle(row).backgroundColor);
        return { text: cell.innerText.replace(/\s+\n/g, '\n').trim(), colSpan: cell.colSpan, style: styleOf(cell), fill: visible(fill) ? fill : visible(rowFill) ? rowFill : null };
      }),
    })),
  };
}

async function walk(el: HTMLElement, origin: DOMRect, parts: Part[]): Promise<void> {
  const box = boxOf(el, origin);
  if (box.w < 1 || box.h < 1) return;
  const tag = el.tagName.toLowerCase();
  if (tag === 'table') { const t = tablePart(el as HTMLTableElement, box); if (t) parts.push(t); return; }
  if (isGraphic(el)) { parts.push({ kind: 'image', box, png: await toPng(el) }); return; }
  if (tag === 'ul' || tag === 'ol') {
    const items = [...el.children].filter(child => child.tagName.toLowerCase() === 'li').map(li => (li as HTMLElement).innerText.replace(/\n+/g, ' ').trim()).filter(Boolean);
    const marker = getComputedStyle(el).listStyleType;
    if (items.length) parts.push({ kind: 'text', box, lines: items, bullets: marker === 'none' ? null : tag === 'ol' || marker === 'decimal' ? 'number' : 'disc', style: styleOf(el.querySelector('li') ?? el) });
    return;
  }
  parts.push(...rectParts(el, box));
  // 中の部品がすべて段（ブロック）のときだけ中へ。行の中の文字が混ざる部品（見出しと数など）は、まとめて1つの文字にする。
  const children = blockChildren(el);
  const loose = [...el.childNodes].some(node => node.nodeType === Node.TEXT_NODE ? (node.textContent ?? '').trim() !== '' : node instanceof Element && !children.includes(node) && (node as HTMLElement).innerText.trim() !== '');
  if (children.length && !loose) { for (const child of children) await walk(child as HTMLElement, origin, parts); return; }
  const lines = el.innerText.split('\n').map(line => line.replace(/\s+$/g, ''));
  while (lines.length && !lines[0]) lines.shift();
  while (lines.length && !lines[lines.length - 1]) lines.pop();
  if (lines.length) parts.push({ kind: 'text', box, lines, bullets: null, style: styleOf(el), runs: runsOf(el, lines) });
}

/**
 * 中の部品ごとの見た目が違うときだけ、行ごとの見た目を返す。行の分け方は画面の文字の改行（innerText）に合わせ、
 * 行と同じ文字の中の部品の見た目を使う（数字のカードの見出しと値など）。
 */
function runsOf(el: HTMLElement, lines: readonly string[]): { text: string; style: TextStyle }[] | undefined {
  const inner = [...el.querySelectorAll<HTMLElement>('*')];
  if (!inner.length) return undefined;
  const base = styleOf(el);
  const runs = lines.map((line, i) => {
    const owner = inner.find(child => child.innerText.trim() === line.trim());
    return { text: i < lines.length - 1 ? `${line}\n` : line, style: owner ? styleOf(owner) : base };
  });
  return runs.every(run => run.style.size === base.size && run.style.bold === base.bold) ? undefined : runs;
}

/** 印刷用に並べたスライドを測る。 */
export async function measureDeck(deck: HTMLElement): Promise<MeasuredSlide[]> {
  // 印刷用の束は画面の外で visibility: hidden。そのままだと文字（innerText）が空になるので、測る間だけ見える状態にする
  // （画面の外に置いたままなので、画面には映らない）。
  const before = deck.style.visibility;
  deck.style.visibility = 'visible';
  try { return await measureSlides(deck); } finally { deck.style.visibility = before; }
}

async function measureSlides(deck: HTMLElement): Promise<MeasuredSlide[]> {
  const out: MeasuredSlide[] = [];
  for (const slide of deck.querySelectorAll<HTMLElement>('.rs-slide')) {
    const origin = slide.getBoundingClientRect();
    const bg = rgb(getComputedStyle(slide).backgroundColor);
    const parts: Part[] = [];
    for (const part of [...slide.children] as HTMLElement[]) {
      if (part.classList.contains('rs-in')) { for (const child of blockChildren(part)) await walk(child as HTMLElement, origin, parts); }
      else if (part.classList.contains('rs-foot')) {
        // 下の帯: 上の線と、左（資料名・期間）・右（ページ番号）の文字
        const r = boxOf(part, origin);
        parts.push({ kind: 'line', box: { x: r.x, y: r.y, w: r.w, h: 0 }, color: { red: 0.88, green: 0.9, blue: 0.91, alpha: 1 }, width: 0.75 });
        for (const span of [...part.children] as HTMLElement[]) {
          // 資料名と期間（中の別の部品）の間は空ける
          const text = [...span.childNodes].map(node => (node.textContent ?? '').trim()).filter(Boolean).join('　');
          if (text) parts.push({ kind: 'text', box: boxOf(span, origin), lines: [text], bullets: null, style: styleOf(span) });
        }
      } else await walk(part, origin, parts);
    }
    out.push({ background: visible(bg) ? bg : null, parts });
  }
  return out;
}
