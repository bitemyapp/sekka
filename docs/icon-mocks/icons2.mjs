import { P, U, V, pts, f, frontM, topM, leftM } from './lib.mjs';
import { hull } from './icons1.mjs';

// a matrix for a sloped top: X along U, Y from the back edge (height hb) to the front (height hf)
const slopeM = (o, D, hf, hb) => {
  const [px, py] = P(o, 0, D, hb);
  return `matrix(${U[0]} ${U[1]} ${-V[0]} ${f(-V[1] + (hb - hf) / D)} ${f(px)} ${f(py)})`;
};

// a cylinder lying along the width axis: from x0 to x1, centred at depth yc and height zc
export function cylX(I, o, x0, x1, yc, zc, r, ramp, cap) {
  const n = [-U[1], U[0]];
  const S = (x, t) => P(o, x, yc + r * Math.cos(t), zc + r * Math.sin(t));
  let lo = 1e9, hi = -1e9, tl = 0, th = 0;
  for (let k = 0; k < 360; k++) {
    const t = (k * Math.PI) / 180, s = S(0, t), d = s[0] * n[0] + s[1] * n[1];
    if (d < lo) { lo = d; tl = t; }
    if (d > hi) { hi = d; th = t; }
  }
  const band = [S(x0, tl), S(x1, tl), S(x1, th), S(x0, th)];
  const capPts = [];
  for (let k = 0; k < 36; k++) capPts.push(S(x0, (k * Math.PI) / 18));
  I.add(`<polygon points="${pts(band)}" fill="${I.p.out}" stroke="${I.p.out}" stroke-width="1.5" stroke-linejoin="round"/><polygon points="${pts(capPts)}" fill="${I.p.out}" stroke="${I.p.out}" stroke-width="1.5"/>`);
  I.add(`<polygon points="${pts(band)}" fill="${I.lg(ramp[0], ramp[2], 'v', ramp[1])}"/>`);
  I.add(`<polygon points="${pts(capPts)}" fill="${I.lg((cap || ramp)[1], (cap || ramp)[2], 'd')}" stroke="${I.p.out}" stroke-width=".5"/>`);
}

// Fusen 付箋, notes: a pad of sticky notes, its top sheet curling, a blue note behind.
export function fusen(I) {
  const p = I.p, o = [13, 54], W = 31, D = 3.5, H = 31;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(32, 56, 24, 4);
  I.add(`<g transform="${frontM(o, 9, 7, H + 9)}"><g transform="rotate(9 14 14)">
    <rect width="27" height="27" fill="${I.lg(p.blue[0], p.blue[1], 'd')}" stroke="${p.out}" stroke-width=".9"/>
    <path d="M4 7h13M4 11h17" stroke="${p.blue[2]}" stroke-width="1.1" stroke-linecap="round"/></g></g>`);
  I.box(o, W, D, H, p.yellow, { top: [p.yellow[1], p.yellow[2]], front: [p.yellow[0], p.yellow[1]], left: [p.yellow[1], p.yellow[2]] });
  for (const y of [1.1, 2.3]) I.line(c(0.2, y, H), c(W, y, H), p.yellow[2], 0.35);
  for (const y of [1.1, 2.3]) I.line(c(0, y, 0.3), c(0, y, H), p.yellow[2], 0.35);
  const k = 8;
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    <path d="M4 6.5c3-.8 6 .6 9 0s5-.6 7 0" fill="none" stroke="${p.indigo[2]}" stroke-width="1.3" stroke-linecap="round"/>
    <path d="M4 11.5c3-.6 6 .5 10 0s7-.4 11 0M4 16c4-.6 8 .5 12 0M4 20.5c3-.5 6 .4 9 0" fill="none" stroke="${p.indigo[1]}" stroke-width=".9" stroke-linecap="round"/>
    <path d="M${W - k} ${H}L${W} ${H - k}V${H}Z" fill="${p.yellow[1]}"/>
    <path d="M${W - k} ${H}L${W} ${H - k}L${W - k - 1.2} ${H - k - 1.4}Z" fill="#000" fill-opacity=".18"/>
    <path d="M${W - k} ${H}C${W - k - 0.6} ${H - k * 0.55} ${W - k * 0.9} ${H - k * 1.05} ${W} ${H - k}C${W - k * 0.55} ${H - k * 0.7} ${W - k * 0.6} ${H - k * 0.4} ${W - k} ${H}Z" fill="${I.lg(p.yellow[0], p.yellow[2], 'a')}" stroke="${p.out}" stroke-width=".6" stroke-linejoin="round"/></g>`);
}

// Koyomi 暦, calendar: a tear-off day calendar, rings over its red head.
export function koyomi(I) {
  const p = I.p, o = [16, 56], W = 31, D = 8, H = 39, hd = 10;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(31, 57, 23, 4);
  I.box(o, W, D, H, p.paper, { top: [p.red[0], p.red[1]], front: [p.paper[0], p.paper[1]], left: [p.paper[2], p.paper[2]] });
  I.poly([c(0, 0, H - hd), c(0, 0, H), c(0, D, H), c(0, D, H - hd)], p.red[2]);
  for (let z = 2; z < H - hd - 1; z += 1.6) I.line(c(0, 0.3, z), c(0, D - 0.2, z), p.paper[1], 0.3);
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    <rect width="${W}" height="${hd}" fill="${I.lg(p.red[1], p.red[2], 'v')}"/>
    <path d="M0 .5H${W}" stroke="#fff" stroke-opacity=".5" stroke-width=".7"/>
    <path d="M10 6.6H21" stroke="#fff" stroke-opacity=".85" stroke-width="1.4" stroke-linecap="round"/>
    <path d="M0 ${hd + 0.4}H${W}" stroke="${p.out}" stroke-opacity=".35" stroke-width=".6"/>
    <path d="M7.6 18.2C7.8 13.6 15.4 13.6 15.4 18.4C15.4 22 8.2 25.6 7.2 31.6H15.8" fill="none" stroke="${p.ink}" stroke-width="2.6" stroke-linejoin="round" stroke-linecap="round"/>
    <ellipse cx="21.6" cy="22.7" rx="4" ry="7.2" fill="none" stroke="${p.ink}" stroke-width="2.6"/>
    <path d="M10.5 35.4H20.5" stroke="${p.red[1]}" stroke-width="1.3" stroke-linecap="round"/></g>`);
  // binding rings
  for (const x of [8, 23]) {
    I.add(`<g transform="${frontM(o, x, 0, H + 3.4)}"><rect x="-1.3" y="0" width="2.6" height="6.6" rx="1.3" fill="${I.lg(p.steel[0], p.steel[2], 'h')}" stroke="${p.out}" stroke-width=".6"/></g>`);
  }
}

// Myaku 脈, activity: an instrument's screen with a pulse running across it.
export function myaku(I) {
  const p = I.p, o = [12, 55], W = 37, D = 17, H = 28;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(31, 57, 25, 4.4);
  I.box(o, W, D, H, p.steel);
  for (let k = 0; k < 5; k++) I.line(c(0, 4 + k * 2, H - 6), c(0, 4 + k * 2, 6), p.steel[2], 0.6);
  let grid = '';
  for (let x = 6; x < 24; x += 3.6) grid += `M${f(x)} 4V22`;
  for (let y = 7.6; y < 22; y += 3.6) grid += `M3.4 ${f(y)}H24.6`;
  const trace = 'M3.6 14.6H8.2l1.2-1.8 1.2 1.8h1.6l1.4 3.6 1.8-11 1.8 9.4 1.2-2h5.6';
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    <rect x="2.2" y="2.8" width="23.6" height="20.4" rx="2.2" fill="${p.steel[2]}"/>
    <rect x="3" y="3.6" width="22" height="18.8" rx="1.8" fill="${I.lg(p.glass[0], p.glass[1])}" stroke="${p.out}" stroke-width=".5"/>
    <path d="${grid}" stroke="${p.green[1]}" stroke-opacity=".22" stroke-width=".4"/>
    <path d="${trace}" fill="none" stroke="${p.green[1]}" stroke-opacity=".45" stroke-width="2.4" stroke-linejoin="round"/>
    <path d="${trace}" fill="none" stroke="${p.green[0]}" stroke-width="1" stroke-linejoin="round" stroke-linecap="round"/>
    <path d="M3 3.6H25L3 13Z" fill="#fff" fill-opacity=".06"/>
    <circle cx="31.4" cy="7.4" r="2.6" fill="${I.lg(p.dark[0], p.dark[2], 'd')}" stroke="${p.out}" stroke-width=".5"/>
    <path d="M31.4 7.4l1.4-1.6" stroke="${p.steel[0]}" stroke-width=".6"/>
    <circle cx="31.4" cy="15" r="2.6" fill="${I.lg(p.dark[0], p.dark[2], 'd')}" stroke="${p.out}" stroke-width=".5"/>
    <path d="M31.4 15l-1.8 .6" stroke="${p.steel[0]}" stroke-width=".6"/>
    <circle cx="31.4" cy="21.2" r="1" fill="${p.red[1]}" stroke="${p.out}" stroke-width=".35"/>
    <path d="M2.2 25.4H${W - 2.2}" stroke="${p.steel[2]}" stroke-width=".6"/></g>`);
}

// Nisshi 日誌, logs: a scroll of the day's entries hung up, one line marked, a magnifier over it.
export function nisshi(I) {
  const p = I.p, o = [12, 55], W = 28, top = 39, bot = 4;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(33, 56, 22, 3.6);
  I.outline([c(0, 0, bot), c(W, 0, bot), c(W, 0, top), c(0, 0, top)], 1.5);
  I.add(`<g transform="${frontM(o, 0, 0, top)}">
    <rect x="0" y="0" width="${W}" height="${top - bot}" fill="${I.lg(p.paper[0], p.paper[1], 'd')}"/>
    <rect x="0" y="0" width="${W}" height="4" fill="${I.lg(p.indigo[1], p.indigo[2], 'v')}"/>
    <rect x="0" y="${top - bot - 3}" width="${W}" height="3" fill="${I.lg(p.indigo[1], p.indigo[2], 'v')}"/>
    ${[0, 1, 2, 3, 4, 5, 6].map((i) => {
      const y = 7.6 + i * 3.6, mark = i === 4, len = [14, 17, 11, 16, 13, 15, 9][i];
      return (mark ? `<rect x="1.4" y="${f(y - 1.5)}" width="${len + 8}" height="3" fill="${p.yellow[1]}" fill-opacity=".9"/>` : '') +
        `<path d="M3 ${f(y)}h3.4" stroke="${p.steel[2]}" stroke-width="1.2"/><path d="M8.4 ${f(y)}h${len}" stroke="${mark ? p.ink : p.indigo[1]}" stroke-width="1.2"/>`;
    }).join('')}</g>`);
  cylX(I, o, -2.4, W + 2.4, 0.4, top + 1.6, 2, p.dwood);
  cylX(I, o, -2.4, W + 2.4, 0.4, bot - 1.4, 2, p.dwood);
  const hookA = c(W / 2 - 5, 0.4, top + 3.4), hookB = c(W / 2 + 5, 0.4, top + 3.4), knot = c(W / 2, 0.4, top + 9);
  I.add(`<path d="M${f(hookA[0])} ${f(hookA[1])}L${f(knot[0])} ${f(knot[1])}L${f(hookB[0])} ${f(hookB[1])}" fill="none" stroke="${p.out}" stroke-width="1.6" stroke-linejoin="round"/><path d="M${f(hookA[0])} ${f(hookA[1])}L${f(knot[0])} ${f(knot[1])}L${f(hookB[0])} ${f(hookB[1])}" fill="none" stroke="${p.verm[1]}" stroke-width=".7" stroke-linejoin="round"/>`);
  I.add(`<path d="M42 40.4L51 50.4" stroke="${p.out}" stroke-width="5.4" stroke-linecap="round"/>
    <path d="M42 40.4L51 50.4" stroke="${I.lg(p.dwood[0], p.dwood[2], 'h')}" stroke-width="3.5" stroke-linecap="round"/>
    <circle cx="36.8" cy="33.6" r="8.8" fill="${p.blue[0]}" fill-opacity=".3" stroke="${p.out}" stroke-width="4.2"/>
    <circle cx="36.8" cy="33.6" r="8.8" fill="none" stroke="${I.lg(p.steel[0], p.steel[2], 'd')}" stroke-width="2.4"/>
    <path d="M30.8 31A6.4 6.4 0 0 1 34.8 27.4" fill="none" stroke="#fff" stroke-width="1.3" stroke-linecap="round" stroke-opacity=".9"/>`);
}

// Settei 設定, settings: a sloped console, three sliders and a switch on it.
export function settei(I) {
  const p = I.p, o = [10, 53], W = 41, D = 21, hf = 5, hb = 16;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(31, 55.5, 27, 4.6);
  I.outline([c(0, 0, 0), c(W, 0, 0), c(W, 0, hf), c(W, D, hb), c(0, D, hb), c(0, D, 0)]);
  I.poly([c(0, 0, hf), c(W, 0, hf), c(W, D, hb), c(0, D, hb)], I.lg(p.steel[0], p.steel[1], 'd'));
  I.poly([c(0, 0, 0), c(W, 0, 0), c(W, 0, hf), c(0, 0, hf)], I.lg(p.steel[1], p.steel[2], 'v'));
  I.poly([c(0, 0, 0), c(0, 0, hf), c(0, D, hb), c(0, D, 0)], I.lg(p.steel[2], p.dark[0], 'v'));
  I.hi(c(0, 0, hf), c(W, 0, hf), 0.85);
  I.hi(c(0, 0, hf), c(0, D, hb), 0.55);
  const knobs = [[17, 4.5, p.verm], [8, 10.5, p.yellow], [22, 16.5, p.blue]];
  let g = '';
  for (const [x, y] of knobs) g += `<rect x="3.5" y="${f(y - 0.8)}" width="25" height="1.6" rx=".8" fill="${p.dark[2]}"/><path d="M3.9 ${f(y + 0.9)}H28.1" stroke="#fff" stroke-opacity=".6" stroke-width=".4"/>`;
  for (const [x, y, col] of knobs) g += `<rect x="${x - 2}" y="${f(y - 2.6)}" width="4" height="5.2" rx=".7" fill="${p.out}"/><rect x="${x - 1.6}" y="${f(y - 2.6)}" width="3.2" height="4.2" rx=".5" fill="${I.lg(col[0], col[1], 'v')}"/><path d="M${x - 1.6} ${f(y - 0.5)}h3.2" stroke="${col[2]}" stroke-width=".4"/>`;
  g += `<rect x="31" y="6" width="6.4" height="11" rx="3.2" fill="${p.dark[2]}" stroke="${p.out}" stroke-width=".4"/>
    <circle cx="34.2" cy="9.4" r="2.6" fill="${I.lg(p.green[0], p.green[2], 'd')}" stroke="${p.out}" stroke-width=".5"/>
    <path d="M32.9 8.4a1.6 1.6 0 0 1 1.8-1" fill="none" stroke="#fff" stroke-width=".6" stroke-opacity=".9"/>`;
  I.add(`<g transform="${slopeM(o, D, hf, hb)}">${g}</g>`);
  I.add(`<g transform="${frontM(o, 0, 0, hf)}"><circle cx="${W - 3.4}" cy="2.5" r=".9" fill="${p.green[1]}"/><path d="M3 2.5h9" stroke="${p.steel[2]}" stroke-width=".8"/></g>`);
}

// Shashin 写真, pictures: two prints, the front one of a snowy mountain and a red sun.
export function shashin(I) {
  const p = I.p, o = [12, 55];
  I.shadow(31, 57, 23, 4);
  const sky = I.lg(p.sky[0], p.sky[1], 'v');
  I.add(`<g transform="${frontM(o, 3, 6, 41)}"><g transform="rotate(-10 13 15)">
    <rect width="26" height="30" fill="${I.lg(p.paper[0], p.paper[1], 'd')}" stroke="${p.out}" stroke-width=".9"/>
    <rect x="2.2" y="2.2" width="21.6" height="20" fill="${I.lg(p.green[0], p.green[1], 'v')}"/>
    <path d="M2.2 2.2h21.6v8C17 7 9 13 2.2 10Z" fill="${sky}"/></g></g>`);
  I.add(`<g transform="${frontM(o, 13, 0, 37)}"><g transform="rotate(7 14 16)">
    <rect width="28" height="33" fill="${I.lg(p.paper[0], p.paper[1], 'd')}" stroke="${p.out}" stroke-width=".9"/>
    <rect x="2.4" y="2.4" width="23.2" height="22.4" fill="${sky}"/>
    <circle cx="19.6" cy="8.4" r="3.4" fill="${p.red[1]}"/>
    <path d="M2.4 24.8L10.4 12.2Q12.4 10.6 14.4 12.2L25.6 24.8Z" fill="${I.lg(p.indigo[0], p.indigo[2], 'v')}"/>
    <path d="M8 15.9L10.4 12.2Q12.4 10.6 14.4 12.2L17.4 15.6 15.6 15 14.4 16.6 12.6 15.2 10.8 16.8 9.4 15.4Z" fill="${p.snow}"/>
    <path d="M2.4 21.6Q9 19.6 16 21.4T25.6 20.8V24.8H2.4Z" fill="${p.green[2]}" fill-opacity=".85"/>
    <rect x="2.4" y="2.4" width="23.2" height="22.4" fill="none" stroke="${p.out}" stroke-opacity=".35" stroke-width=".5"/>
    <path d="M0 0H28L0 20Z" fill="#fff" fill-opacity=".14"/></g></g>`);
}

// Shiori 栞, PDF: an open book propped up, its red ribbon hanging over the front edge.
export function shiori(I) {
  const p = I.p, o = [9, 54], W = 44, D = 24, hf = 3, hb = 15;
  const [ox, oy] = P(o, 0, D, hb), sy = -V[1] + (hb - hf) / D;
  const S = (X, Y, lift = 0) => [ox + U[0] * X - V[0] * Y, oy + U[1] * X + sy * Y - lift];
  const M = (lift) => `matrix(${U[0]} ${U[1]} ${-V[0]} ${f(sy)} ${f(ox)} ${f(oy - lift)})`;
  I.shadow(32, 56, 28, 4.6);
  const corners = [];
  for (const [X, Y] of [[-1.2, -1], [W + 1.2, -1], [W + 1.2, D + 1], [-1.2, D + 1]]) corners.push(S(X, Y, 0), S(X, Y, -1.3), S(X, Y, 2.4));
  I.outline(hull(corners));
  I.poly([S(-1.2, D + 1), S(W + 1.2, D + 1), S(W + 1.2, D + 1, -1.3), S(-1.2, D + 1, -1.3)], p.indigo[2]);
  I.poly([S(-1.2, -1), S(-1.2, D + 1), S(-1.2, D + 1, -1.3), S(-1.2, -1, -1.3)], p.indigo[2]);
  I.add(`<rect transform="${M(0)}" x="-1.2" y="-1" width="${W + 2.4}" height="${D + 2}" fill="${I.lg(p.indigo[0], p.indigo[1], 'd')}"/>`);
  I.poly([S(0, D), S(W / 2, D + 1.2), S(W, D), S(W, D, 2.4), S(W / 2, D + 1.2, 1.2), S(0, D, 2.4)], p.paper[1]);
  I.poly([S(0, 0), S(0, D), S(0, D, 2.4), S(0, 0, 2.4)], p.paper[2]);
  I.line(S(0.5, D + 0.1, 1.2), S(W / 2, D + 1.2, 0.6), p.paper[2], 0.3);
  I.line(S(W / 2, D + 1.2, 0.6), S(W - 0.5, D + 0.1, 1.2), p.paper[2], 0.3);
  let txt = '';
  for (let i = 0; i < 7; i++) {
    const y = 4 + i * 2.7;
    txt += `<path d="M3.5 ${f(y)}H${i === 6 ? 13 : 18.5}M25.5 ${f(y)}H${i === 2 ? 34 : 40.5}" stroke="${p.steel[1]}" stroke-width="1"/>`;
  }
  I.add(`<g transform="${M(2.4)}">
    <path d="M22 1.6C15 -.4 6 -.6 0 .3V${D}C6 ${D - 0.8} 15 ${D - 0.6} 22 ${D + 1.2}Z" fill="${I.lg(p.paper[0], p.paper[1], 'h')}" stroke="${p.out}" stroke-width=".6"/>
    <path d="M22 1.6C29 -.4 38 -.6 44 .3V${D}C38 ${D - 0.8} 29 ${D - 0.6} 22 ${D + 1.2}Z" fill="${I.lg(p.paper[1], p.paper[0], 'h')}" stroke="${p.out}" stroke-width=".6"/>
    <path d="M18.5 1V${D + 0.4}" stroke="#000" stroke-opacity=".07" stroke-width="7"/>
    ${txt}
    <path d="M22 1.6V${D + 1.2}" stroke="${p.paper[2]}" stroke-width=".7"/>
    <rect x="22.8" y="1.4" width="2.5" height="${D}" fill="${I.lg(p.red[1], p.red[2], 'h')}"/></g>`);
  const A = S(22.8, D + 1.1, 2.4), B = S(25.3, D + 1.1, 2.4);
  I.add(`<path d="M${f(A[0])} ${f(A[1])}L${f(B[0])} ${f(B[1])}L${f(B[0] + 0.6)} ${f(B[1] + 8.4)}L${f((A[0] + B[0]) / 2 + 0.3)} ${f(B[1] + 6.4)}L${f(A[0] + 0.6)} ${f(A[1] + 8.6)}Z" fill="${I.lg(p.red[1], p.red[2], 'v')}" stroke="${p.out}" stroke-width=".55" stroke-linejoin="round"/>`);
}

// Sumi 墨, text: a sheet of writing, a calligraphy brush across it.
export function sumi(I) {
  const p = I.p, o = [12, 56], W = 30, D = 1.4, H = 41, k = 7;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(31, 57, 22, 3.8);
  I.outline([c(0, 0, 0), c(W, 0, 0), c(W, 0, H - k), c(W - k, 0, H), c(W - k, D, H), c(0, D, H), c(0, D, 0)]);
  I.poly([c(0, 0, 0), c(0, 0, H), c(0, D, H), c(0, D, 0)], p.paper[2]);
  I.poly([c(0, 0, H), c(W - k, 0, H), c(W - k, D, H), c(0, D, H)], p.paper[1]);
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    <path d="M0 0H${W - k}L${W} ${k}V${H}H0Z" fill="${I.lg(p.paper[0], p.paper[1], 'd')}"/>
    <path d="M${W - k} 0V${k}H${W}Z" fill="${I.lg(p.paper[1], p.paper[2], 'd')}" stroke="${p.out}" stroke-width=".55" stroke-linejoin="round"/>
    <path d="M4 7.5H17" stroke="${p.ink}" stroke-width="2.3" stroke-linecap="round"/>
    <path d="M4 13.5H24M4 17.5H20M4 21.5H25" stroke="${p.ink}" stroke-width="1.1" stroke-linecap="round" stroke-opacity=".8"/>
    <path d="M7.5 27H19M7.5 30.5H15.5" stroke="${p.blue[1]}" stroke-width="1.1" stroke-linecap="round"/>
    <path d="M4 25v7.5" stroke="${p.blue[0]}" stroke-width="1.1"/></g>`);
  // the brush, drawn along its own axis then laid across the page
  I.add(`<g transform="translate(57.5 6.5) rotate(126)">
    <path d="M0 -1.9H31V1.9H0Z" fill="${p.out}" stroke="${p.out}" stroke-width="1.6" stroke-linejoin="round"/>
    <path d="M31 -2.1H34.5V2.1H31Z" fill="${p.out}" stroke="${p.out}" stroke-width="1.6"/>
    <path d="M34 -2C38.5 -2.9 42 -1.2 46 0C42 1.2 38.5 2.9 34 2Z" fill="${p.out}" stroke="${p.out}" stroke-width="1.6" stroke-linejoin="round"/>
    <rect x="0" y="-1.9" width="31" height="3.8" fill="${I.lg(p.wood[0], p.wood[2], 'u')}"/>
    <path d="M10.5 -1.9v3.8M21 -1.9v3.8" stroke="${p.wood[2]}" stroke-width=".9"/>
    <path d="M1 -.9H30" stroke="#fff" stroke-opacity=".55" stroke-width=".5"/>
    <rect x="31" y="-2.1" width="3.5" height="4.2" fill="${I.lg(p.red[1], p.red[2], 'u')}"/>
    <path d="M34 -2C38.5 -2.9 42 -1.2 46 0C42 1.2 38.5 2.9 34 2Z" fill="${I.lg(p.dark[0], p.ink, 'u')}"/>
    <path d="M35 -1.2C38 -1.6 40.5 -.9 43 -.2" fill="none" stroke="#fff" stroke-opacity=".35" stroke-width=".45"/>
    <circle cx="-1.6" cy="0" r="1.3" fill="none" stroke="${p.red[1]}" stroke-width=".7"/></g>`);
}
