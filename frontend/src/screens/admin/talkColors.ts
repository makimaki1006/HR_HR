// トークの振り返りのグラフの色。色の見え方の違い (色覚の型) によらず区別しやすい Okabe-Ito の配色を、暗い背景向けに少し明るくした。
// 良い・悪いは赤と緑にせず、青とオレンジで分ける。系列は色だけに頼らず、点の形・線の形も変える。
export const CV = {
  blue: '#56B4E9',
  orange: '#E69F00',
  green: '#3CC49A',
  purple: '#CC79A7',
  yellow: '#F0E442',
  vermilion: '#F0884A',
  grey: '#94a3b8',
  /** 良い (平均より高いなど) */
  good: '#56B4E9',
  /** 悪い (平均より低いなど) */
  bad: '#F0884A',
};
/** 人を足したときの系列の色と点の形。本人の指標の色 (青・紫・緑) と重ならない色にする */
export const PEERS: { color: string; symbol: string }[] = [
  { color: CV.orange, symbol: 'triangle' },
  { color: CV.yellow, symbol: 'diamond' },
  { color: CV.vermilion, symbol: 'rect' },
  { color: '#e5e7eb', symbol: 'pin' },
];
