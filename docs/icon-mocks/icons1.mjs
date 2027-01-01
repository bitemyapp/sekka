import { P, pts, f, frontM, topM, leftM } from './lib.mjs';

// convex hull, for silhouettes of convex-ish objects
export function hull(points) {
  const p = points.map((q) => [q[0], q[1]]).sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const cross = (o, a, b) => (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
  const lo = [], up = [];
  for (const q of p) { while (lo.length >= 2 && cross(lo[lo.length - 2], lo[lo.length - 1], q) <= 0) lo.pop(); lo.push(q); }
  for (const q of p.slice().reverse()) { while (up.length >= 2 && cross(up[up.length - 2], up[up.length - 1], q) <= 0) up.pop(); up.push(q); }
  return lo.slice(0, -1).concat(up.slice(0, -1));
}

// Hako 箱, files: a pale wooden box of index cards, coloured tabs standing up.
export function hako(I) {
  const p = I.p, o = [19, 55], W = 35, D = 24, H = 15, t = 1.8;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(35, 57.5, 27, 4.6);
  I.outline([c(0, 0, 0), c(W, 0, 0), c(W, 0, H), c(W, D, H), c(0, D, H), c(0, D, 0)]);
  I.poly([c(0, 0, H), c(W, 0, H), c(W, D, H), c(0, D, H)], I.lg(p.wood[0], p.wood[1], 'd'));
  I.poly([c(t, t, H), c(W - t, t, H), c(W - t, D - t, H), c(t, D - t, H)], I.lg(p.wood[2], p.dwood[2], 'v'));
  const cards = [
    { y: 19, x0: 4, x1: 30, top: H + 12, tab: [19, 28], col: p.indigo },
    { y: 14, x0: 3, x1: 29, top: H + 9, tab: [4, 13], col: p.red },
    { y: 9, x0: 5, x1: 31, top: H + 6.5, tab: [12, 21], col: p.green },
  ];
  for (const k of cards) {
    const tz = k.top, tabz = tz + 3;
    I.add(`<polygon points="${pts([c(k.tab[0], k.y, tz - 1), c(k.tab[0] + 0.6, k.y, tabz), c(k.tab[1] - 0.6, k.y, tabz), c(k.tab[1], k.y, tz - 1)])}" fill="${I.lg(k.col[0], k.col[1])}" stroke="${p.out}" stroke-width=".8" stroke-linejoin="round"/>`);
    I.add(`<polygon points="${pts([c(k.x0, k.y, 2), c(k.x1, k.y, 2), c(k.x1, k.y, tz), c(k.x0, k.y, tz)])}" fill="${I.lg(p.paper[0], p.paper[1])}" stroke="${p.out}" stroke-width=".8" stroke-linejoin="round"/>`);
    I.line(c(k.x0 + 3, k.y, tz - 2.2), c(k.x0 + 14, k.y, tz - 2.2), p.paper[2], 0.8);
    I.line(c(k.x0 + 3, k.y, tz - 4), c(k.x0 + 10, k.y, tz - 4), p.paper[2], 0.8);
  }
  // walls in front of the cards
  I.poly([c(0, 0, 0), c(W, 0, 0), c(W, 0, H), c(0, 0, H)], I.lg(p.wood[1], p.wood[2], 'v'));
  I.poly([c(0, 0, 0), c(0, 0, H), c(0, D, H), c(0, D, 0)], I.lg(p.wood[2], p.dwood[1], 'v'));
  I.poly([c(0, 0, H), c(W, 0, H), c(W - t, t, H), c(t, t, H)], p.wood[0]);
  I.poly([c(0, 0, H), c(t, t, H), c(t, D - t, H), c(0, D, H)], p.wood[0]);
  I.hi(c(0, 0, H), c(W, 0, H), 0.85);
  I.hi(c(0, 0, H), c(0, D, H), 0.6);
  // grain and a paper label on the front
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    <path d="M3 4.5 Q12 3.6 20 5 T33 4.2 M2.5 10 Q10 9 18 10.6 T33 9.6" fill="none" stroke="${p.wood[2]}" stroke-width=".5" stroke-opacity=".7"/>
    <rect x="11" y="4" width="13" height="7" fill="${p.paper[0]}" stroke="${p.wood[2]}" stroke-width=".5"/>
    <path d="M13.2 6.4h8.6M13.2 8.6h6" stroke="${p.ink}" stroke-width=".8" stroke-linecap="round"/></g>`);
}

// Tansu 箪笥, drives and partitions: a chest of drawers of different sizes, iron pulls.
export function tansu(I) {
  const p = I.p, o = [17, 57], W = 32, D = 15, H = 37;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(33, 58, 25, 4.4);
  I.box(o, W, D, H, p.dwood, { top: [p.dwood[0], p.dwood[1]], front: [p.dwood[1], p.dwood[2]], left: [p.dwood[2], p.dwood[2]] });
  const ink = p.ink;
  const drawers = [
    [1.6, 1.6, W - 1.6, 8.4],
    [1.6, 9.4, W / 2 - 0.5, 18.4],
    [W / 2 + 0.5, 9.4, W - 1.6, 18.4],
    [1.6, 19.4, W - 1.6, 27.4],
    [1.6, 28.4, W - 1.6, H - 1.6],
  ];
  let g = '';
  const face = I.lg(p.dwood[0], p.dwood[1], 'v');
  for (const [x0, y0, x1, y1] of drawers) {
    const cx = (x0 + x1) / 2, cy = (y0 + y1) / 2;
    g += `<rect x="${x0}" y="${y0}" width="${f(x1 - x0)}" height="${f(y1 - y0)}" fill="${face}" stroke="${p.out}" stroke-width=".5" stroke-opacity=".8"/>`;
    g += `<path d="M${f(x0 + 0.4)} ${f(y0 + 0.5)}H${f(x1 - 0.4)}" stroke="#fff" stroke-opacity=".28" stroke-width=".5"/>`;
    // the pull: a plate and a hanging bail
    g += `<rect x="${f(cx - 2.6)}" y="${f(cy - 2.2)}" width="5.2" height="1.6" fill="${ink}"/>`;
    g += `<path d="M${f(cx - 2.2)} ${f(cy - 0.8)}Q${f(cx)} ${f(cy + 2.4)} ${f(cx + 2.2)} ${f(cy - 0.8)}" fill="none" stroke="${ink}" stroke-width="1"/>`;
    g += `<path d="M${f(cx - 2.2)} ${f(cy - 0.6)}Q${f(cx)} ${f(cy + 2.1)} ${f(cx + 2.2)} ${f(cy - 0.6)}" fill="none" stroke="${p.steel[1]}" stroke-width=".35" stroke-opacity=".7"/>`;
  }
  // iron corner pieces
  const L = (x, y, sx, sy) => `<path d="M${x} ${y}h${sx * 4}v${sy * 1.1}h${-sx * 2.9}v${sy * 2.9}h${-sx * 1.1}z" fill="${ink}"/>`;
  g += L(0, 0, 1, 1) + L(W, 0, -1, 1) + L(0, H, 1, -1) + L(W, H, -1, -1);
  I.add(`<g transform="${frontM(o, 0, 0, H)}">${g}</g>`);
  // iron straps over the top corners
  I.poly([c(0, 0, H), c(3.6, 0, H), c(3.6, 3, H), c(0, 3, H)], ink);
  I.poly([c(W - 3.6, 0, H), c(W, 0, H), c(W, 3, H), c(W - 3.6, 3, H)], ink);
  I.hi(c(0, 0, H), c(W, 0, H), 0.5);
}

// Kura 蔵, disk usage: a white storehouse, tiled roof, namako tiles round its base.
export function kura(I) {
  const p = I.p, o = [21, 56], W = 26, D = 17, H = 19, R = 10, e = 2.6, B = 6.5;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(33, 57.5, 25, 4.4);
  I.outline([c(0, 0, 0), c(W, 0, 0), c(W, 0, H), c(0, D / 2, H + R - 1), c(0, D, H), c(0, D, 0)]);
  I.outline([c(-e, -e, H - 2.3), c(W + e, -e, H - 1), c(W + e, D / 2, H + R), c(-e, D / 2, H + R), c(-e, D + e, H - 1), c(-e, D + e, H - 2.3)]);
  I.outline([P(o, -e - 0.6, D / 2 - 1.3, H + R + 1.6), P(o, W + e + 0.6, D / 2 - 1.3, H + R + 1.6), P(o, W + e + 0.6, D / 2 + 1.3, H + R + 1.6), P(o, -e - 0.6, D / 2 + 1.3, H + R + 1.6), P(o, -e - 0.6, D / 2 + 1.3, H + R - 0.8), P(o, -e - 0.6, D / 2 - 1.3, H + R - 0.8), P(o, W + e + 0.6, D / 2 - 1.3, H + R - 0.8)]);
  // walls
  I.poly([c(0, 0, 0), c(0, 0, H), c(0, D / 2, H + R - 1), c(0, D, H), c(0, D, 0)], I.lg(p.paper[2], p.paper[1], 'v'));
  I.poly([c(0, 0, 0), c(W, 0, 0), c(W, 0, H), c(0, 0, H)], I.lg(p.paper[0], p.paper[1], 'v'));
  // namako walls: slate tiles with white raised joints, on a diagonal
  const nm = (id, w) => {
    const cl = I.clip(`<rect x="0" y="${H - B}" width="${w}" height="${B}"/>`);
    let l = '';
    for (let k = -B; k < w + B; k += 3.2) l += `M${f(k)} ${H}l${B} ${-B}M${f(k)} ${H - B}l${B} ${B}`;
    return `<g clip-path="${cl}"><rect x="0" y="${H - B}" width="${w}" height="${B}" fill="${p.steel[2]}"/><path d="${l}" stroke="${p.paper[0]}" stroke-width=".55"/></g><path d="M0 ${H - B}h${w}" stroke="${p.paper[2]}" stroke-width=".8"/>`;
  };
  I.add(`<g transform="${frontM(o, 0, 0, H)}">${nm('f', W)}
    <rect x="15" y="4" width="8" height="${H - B - 3.5}" fill="${p.dark[1]}"/>
    <rect x="16" y="5" width="6" height="${H - B - 4.5}" fill="${I.lg(p.dark[0], p.dark[1])}"/>
    <path d="M19 5v${H - B - 4.5}" stroke="${p.dark[2]}" stroke-width=".6"/>
    <rect x="4" y="4.5" width="4.6" height="4" fill="${p.dark[1]}"/>
    <path d="M5.5 4.5v4M7.1 4.5v4" stroke="${p.paper[1]}" stroke-width=".6"/></g>`);
  I.add(`<g transform="${leftM(o, 0, D, H)}" opacity=".93">${nm('l', D)}</g>`);
  I.add(`<g transform="${leftM(o, 0, D, H)}"><rect x="6.6" y="-3.4" width="3.8" height="3.4" fill="${p.dark[2]}"/><path d="M7.9 -3.4v3.4M9.1 -3.4v3.4" stroke="${p.paper[1]}" stroke-width=".5"/></g>`);
  // roof: front slope, bargeboard, ridge
  I.poly([c(-e, -e, H - 1), c(W + e, -e, H - 1), c(W + e, D / 2, H + R), c(-e, D / 2, H + R)], I.lg(p.dark[0], p.dark[1], 'v'));
  let tl = '';
  for (let x = -e + 2.4; x < W + e - 0.5; x += 2.6) tl += `<line x1="${f(c(x, -e, H - 1)[0])}" y1="${f(c(x, -e, H - 1)[1])}" x2="${f(c(x, D / 2, H + R)[0])}" y2="${f(c(x, D / 2, H + R)[1])}" stroke="${p.dark[2]}" stroke-width=".55"/>`;
  I.add(tl);
  I.poly([c(-e, -e, H - 1), c(W + e, -e, H - 1), c(W + e, -e + 0.4, H - 0.2), c(-e, -e + 0.4, H - 0.2)], p.dark[0]);
  I.poly([c(-e, -e, H - 1), c(-e, D / 2, H + R), c(-e, D + e, H - 1), c(-e, D + e, H - 2.3), c(-e, D / 2, H + R - 1.3), c(-e, -e, H - 2.3)], p.dark[2]);
  I.box(P(o, -e - 0.6, D / 2 - 1.3, H + R - 0.8), W + 2 * e + 1.2, 2.6, 2.4, p.dark, { outline: false, top: [p.dark[0], p.dark[1]], front: [p.dark[1], p.dark[2]], left: [p.dark[2], p.dark[2]] });
  I.hi(c(-e, -e, H - 1), c(W + e, -e, H - 1), 0.5);
  I.hi(c(0, 0, 0.5), c(0, 0, H - 0.5), 0.5, 0.5);
}

// Soroban 算盤, calculator: an abacus stood on its edge, dark beads on rods.
export function soroban(I) {
  const p = I.p, o = [7, 51], W = 48, D = 6, H = 30, fr = 3;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(31, 53, 26, 3.6);
  // outline round the frame only (it is open in the middle)
  I.outline([c(0, 0, 0), c(W, 0, 0), c(W, 0, H), c(W, D, H), c(0, D, H), c(0, D, 0)]);
  // backboard seen through the frame
  I.poly([c(fr, D, fr), c(W - fr, D, fr), c(W - fr, D, H - fr), c(fr, D, H - fr)], I.lg(p.wood[0], p.wood[1], 'v'));
  I.poly([c(W - fr, 0, fr), c(W - fr, 0, H - fr), c(W - fr, D, H - fr), c(W - fr, D, fr)], p.dwood[2]);
  I.poly([c(fr, 0, fr), c(W - fr, 0, fr), c(W - fr, D, fr), c(fr, D, fr)], p.dwood[0]);
  const inner = W - 2 * fr, n = 7, s = inner / n, beam = fr + (H - 2 * fr) * 0.34;
  const digits = [2, 0, 2, 6, 1, 2, 7];
  const bead = I.lg(p.dwood[1], p.dwood[2], 'v');
  let g = '';
  for (let i = 0; i < n; i++) g += `<path d="M${f(fr + s * (i + 0.5))} ${fr}V${H - fr}" stroke="${p.steel[2]}" stroke-width=".55"/>`;
  g += `<rect x="${fr}" y="${f(beam - 0.8)}" width="${inner}" height="1.6" fill="${p.dwood[1]}"/>`;
  const bh = 1.75, bw = 2.7, st = 3.4;
  const bd = (x, y) => `<path d="M${f(x - bw)} ${f(y)}Q${f(x - bw * 0.55)} ${f(y - bh)} ${f(x)} ${f(y - bh)}Q${f(x + bw * 0.55)} ${f(y - bh)} ${f(x + bw)} ${f(y)}Q${f(x + bw * 0.55)} ${f(y + bh)} ${f(x)} ${f(y + bh)}Q${f(x - bw * 0.55)} ${f(y + bh)} ${f(x - bw)} ${f(y)}Z" fill="${bead}" stroke="${p.out}" stroke-width=".4"/><path d="M${f(x - 1.4)} ${f(y - 0.7)}Q${f(x)} ${f(y - 1.5)} ${f(x + 1)} ${f(y - 1.1)}" fill="none" stroke="#fff" stroke-opacity=".75" stroke-width=".45"/>`;
  digits.forEach((d, i) => {
    const x = fr + s * (i + 0.5);
    g += bd(x, d >= 5 ? beam - 0.8 - bh : fr + bh + 0.1);
    const up = d % 5;
    for (let k = 0; k < 4; k++) {
      const y = k < up ? beam + 0.8 + bh + k * st : H - fr - bh - 0.1 - (3 - k) * st;
      g += bd(x, y);
    }
  });
  I.add(`<g transform="${frontM(o, 0, D / 2, H)}">${g}</g>`);
  // the frame's front, top and left
  I.add(`<path transform="${frontM(o, 0, 0, H)}" fill-rule="evenodd" fill="${I.lg(p.dwood[1], p.dwood[2], 'v')}" d="M0 0H${W}V${H}H0Z M${fr} ${fr}V${H - fr}H${W - fr}V${fr}Z"/>`);
  I.poly([c(0, 0, H), c(W, 0, H), c(W, D, H), c(0, D, H)], I.lg(p.dwood[0], p.dwood[1], 'd'));
  I.poly([c(0, 0, 0), c(0, 0, H), c(0, D, H), c(0, D, 0)], p.dwood[2]);
  I.hi(c(0, 0, H), c(W, 0, H), 0.6);
  I.hi(c(fr, 0, fr), c(W - fr, 0, fr), 0.35, 0.5);
}

// Hotaru 蛍, terminal: a dark terminal whose screen glows like a firefly, the light coming from its prompt.
export function hotaru(I) {
  const p = I.p, o = [12, 56], W = 41, D = 6, H = 33;
  I.shadow(32, 58, 26, 4);
  I.box(o, W, D, H, p.dark, { top: [p.dark[0], p.dark[1]], front: [p.dark[1], p.dark[2]], left: [p.dark[2], p.dark[2]] });
  const sx = 2.2, sy = 2.2, sw = W - 4.4, sh = H - 7.4, hi = '#fbffd6';
  const cx = 12.6, cy = 17.2; // the cursor, where the light comes from
  const wash = I.rg([[0, p.glow, 0.62], [0.35, p.glow, 0.26], [1, p.glow, 0]], f((cx - sx) / sw), f((cy - sy) / sh), 0.8);
  const bloom = I.rg([[0, '#fff', 1], [0.22, hi, 0.95], [0.5, p.glow, 0.55], [1, p.glow, 0]]);
  const scr = I.clip(`<rect x="${sx}" y="${sy}" width="${sw}" height="${sh}" rx=".8"/>`);
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    <rect x="${sx}" y="${sy}" width="${sw}" height="${sh}" rx=".8" fill="${I.lg(p.glass[0], p.glass[1], 'v')}" stroke="${p.out}" stroke-width=".6"/>
    <g clip-path="${scr}">
      <rect x="${sx}" y="${sy}" width="${sw}" height="${sh}" fill="${wash}"/>
      <path d="M4.8 6.6h16M4.8 10h10.5" stroke="${p.glow}" stroke-opacity=".42" stroke-width="1.2" stroke-linecap="round"/>
      <path d="M5 14.4l3.6 2.8-3.6 2.8" fill="none" stroke="${p.glow}" stroke-opacity=".45" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round"/>
      <path d="M5 14.4l3.6 2.8-3.6 2.8" fill="none" stroke="${hi}" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
      <circle cx="${cx}" cy="${cy}" r="6.2" fill="${bloom}"/>
      <rect x="${f(cx - 1.8)}" y="${f(cy - 1.8)}" width="3.6" height="3.6" rx=".6" fill="${hi}"/>
      <path d="M${sx} ${sy}H${W - sx}V9.6L${sx} 18Z" fill="#fff" fill-opacity=".06"/>
    </g>
    <rect x="${sx}" y="${sy}" width="${sw}" height="${sh}" rx=".8" fill="none" stroke="${p.glow}" stroke-opacity=".18" stroke-width=".5"/>
    <circle cx="${W - 3.6}" cy="${H - 2.6}" r=".85" fill="${p.green[1]}"/></g>`);
}

// Tokei 時計, clocks: a twin-bell alarm clock.
export function tokei(I) {
  const p = I.p, o = [14, 54], cx = 17, cz = 21, Rr = 15, D = 7;
  const at = (y) => frontM(o, cx, y, cz);
  I.shadow(32, 56.5, 22, 3.6);
  // legs and bells sit behind the body
  for (const s of [-1, 1]) {
    I.add(`<g transform="${at(D / 2)}"><path d="M${s * 8.5} 11 L${s * 11.5} 17.5 L${s * 8.2} 17.5 L${s * 6} 12.5Z" fill="${p.dark[1]}" stroke="${p.out}" stroke-width=".9" stroke-linejoin="round"/></g>`);
    I.add(`<g transform="${at(D / 2)}"><g transform="translate(${s * 9.8} -13.2) rotate(${s * 38})">
      <path d="M-6.6 0A6.6 6.4 0 0 1 6.6 0Z" fill="${I.lg(p.steel[0], p.steel[2], 'd')}" stroke="${p.out}" stroke-width=".9" stroke-linejoin="round"/>
      <path d="M-4.4 -2.6A5 4.6 0 0 1 0 -5" fill="none" stroke="#fff" stroke-width=".7" stroke-opacity=".9"/>
      <rect x="-1" y="-8" width="2" height="2" fill="${p.steel[2]}" stroke="${p.out}" stroke-width=".5"/></g></g>`);
  }
  I.add(`<g transform="${at(D / 2)}"><path d="M0 -15.5V-19.5" stroke="${p.out}" stroke-width="1"/><circle cx="0" cy="-19.8" r="1.4" fill="${p.steel[1]}" stroke="${p.out}" stroke-width=".6"/></g>`);
  // the drum: an outline pass, then the side, then the face
  let ol = '', side = '';
  for (let y = D; y >= 0; y -= 0.5) ol += `<circle transform="${at(y)}" r="${Rr}" fill="${p.out}" stroke="${p.out}" stroke-width="1.7"/>`;
  const sideFill = I.lg(p.blue[1], p.blue[2], 'v');
  for (let y = D; y >= 0.5; y -= 0.5) side += `<circle transform="${at(y)}" r="${Rr}" fill="${sideFill}"/>`;
  I.add(ol, side);
  let ticks = '';
  for (let k = 0; k < 12; k++) {
    const a = (k * Math.PI) / 6, big = k % 3 === 0;
    const r0 = big ? 8.6 : 9.6, r1 = 10.8;
    ticks += `<path d="M${f(Math.sin(a) * r0)} ${f(-Math.cos(a) * r0)}L${f(Math.sin(a) * r1)} ${f(-Math.cos(a) * r1)}" stroke="${p.ink}" stroke-width="${big ? 1.1 : 0.6}"/>`;
  }
  const hand = (deg, len, w, col) => {
    const a = (deg * Math.PI) / 180;
    return `<path d="M0 0L${f(Math.sin(a) * len)} ${f(-Math.cos(a) * len)}" stroke="${col}" stroke-width="${w}" stroke-linecap="round"/>`;
  };
  I.add(`<g transform="${at(0)}">
    <circle r="${Rr}" fill="${I.lg(p.blue[0], p.blue[1], 'd')}"/>
    <circle r="${Rr - 0.6}" fill="none" stroke="#fff" stroke-opacity=".45" stroke-width=".6"/>
    <circle r="12.4" fill="${I.lg(p.steel[2], p.steel[0], 'd')}"/>
    <circle r="11.6" fill="${I.rg([[0, p.paper[0]], [1, p.paper[1]]], 0.4, 0.35, 0.7)}"/>
    ${ticks}
    ${hand(-62, 6.2, 1.5, p.ink)}${hand(62, 9.2, 1.1, p.ink)}${hand(160, 9.6, 0.5, p.red[1])}
    <circle r="1.1" fill="${p.ink}"/>
    <path d="M-9.6 -4.2A10.4 10.4 0 0 1 -2.6 -10.2L-1.8 -7A7.6 7.6 0 0 0 -6.8 -2.8Z" fill="#fff" fill-opacity=".55"/></g>`);
}
