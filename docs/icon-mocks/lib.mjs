// Shared camera and drawing helpers for the Be-style Sekka icon mocks.
// One camera for every icon: width runs right and a little up (U), depth runs
// back and to the left (V), height is straight up. Light from the upper left:
// tops are lightest, fronts mid, left sides darkest.
export const U = [0.95, -0.28];
export const V = [-0.55, -0.38];

export const f = (n) => +(+n).toFixed(2);
export const P = (o, x, y, z) => [o[0] + U[0] * x + V[0] * y, o[1] + U[1] * x + V[1] * y - z];
export const pts = (a) => a.map((p) => `${f(p[0])},${f(p[1])}`).join(' ');

// Flat drawing spaces mapped onto a box's faces. In each, X runs along the
// face to the right and Y runs down (or toward the viewer, on a top).
export const frontM = (o, x0, y0, z0) => {
  const [px, py] = P(o, x0, y0, z0);
  return `matrix(${U[0]} ${U[1]} 0 1 ${f(px)} ${f(py)})`;
};
export const topM = (o, x0, y0, z0) => {
  // origin at the back-left corner (x0, y0 is the back edge), Y comes forward
  const [px, py] = P(o, x0, y0, z0);
  return `matrix(${U[0]} ${U[1]} ${-V[0]} ${-V[1]} ${f(px)} ${f(py)})`;
};
export const leftM = (o, x0, y0, z0) => {
  // origin at the back-top corner, X comes forward, Y goes down
  const [px, py] = P(o, x0, y0, z0);
  return `matrix(${-V[0]} ${-V[1]} 0 1 ${f(px)} ${f(py)})`;
};

export class Icon {
  constructor(name, p) {
    this.name = name;
    this.p = p;
    this.defs = [];
    this.n = 0;
    this.body = [];
  }
  id() {
    return `${this.name}-${this.n++}`;
  }
  // linear gradient in the shape's own box: v top→bottom, h left→right, d diagonal
  lg(c1, c2, dir = 'v', mid) {
    const id = this.id();
    const [x1, y1, x2, y2] = { v: [0, 0, 0, 1], h: [0, 0, 1, 0], d: [0, 0, 1, 1], r: [1, 0, 0, 0], u: [0, 1, 0, 0], a: [1, 0, 0, 1] }[dir];
    const stops = mid
      ? `<stop offset="0" stop-color="${c1}"/><stop offset=".5" stop-color="${mid}"/><stop offset="1" stop-color="${c2}"/>`
      : `<stop offset="0" stop-color="${c1}"/><stop offset="1" stop-color="${c2}"/>`;
    this.defs.push(`<linearGradient id="${id}" x1="${x1}" y1="${y1}" x2="${x2}" y2="${y2}">${stops}</linearGradient>`);
    return `url(#${id})`;
  }
  // radial gradient in the shape's box, stops as [offset, colour, opacity]
  rg(stops, cx = 0.5, cy = 0.5, r = 0.5, fx, fy) {
    const id = this.id();
    const s = stops.map(([o, c, a = 1]) => `<stop offset="${o}" stop-color="${c}"${a < 1 ? ` stop-opacity="${a}"` : ''}/>`).join('');
    this.defs.push(`<radialGradient id="${id}" cx="${cx}" cy="${cy}" r="${r}"${fx != null ? ` fx="${fx}" fy="${fy}"` : ''}>${s}</radialGradient>`);
    return `url(#${id})`;
  }
  clip(inner) {
    const id = this.id();
    this.defs.push(`<clipPath id="${id}">${inner}</clipPath>`);
    return `url(#${id})`;
  }
  add(...s) {
    this.body.push(...s);
    return this;
  }
  // soft oval shadow on the ground
  shadow(cx, cy, rx, ry = rx * 0.2, a = 0.36) {
    const g = this.rg([[0, '#000', a], [0.55, '#000', a * 0.45], [1, '#000', 0]]);
    this.add(`<ellipse cx="${f(cx)}" cy="${f(cy)}" rx="${f(rx)}" ry="${f(ry)}" fill="${g}"/>`);
  }
  // the dark silhouette outline: a polygon drawn wide under the fills
  outline(points, w = 1.7) {
    const o = this.p.out;
    this.add(`<polygon points="${pts(points)}" fill="${o}" stroke="${o}" stroke-width="${w}" stroke-linejoin="round"/>`);
  }
  outlinePath(d, w = 1.7, transform) {
    const o = this.p.out;
    this.add(`<path d="${d}" fill="${o}" stroke="${o}" stroke-width="${w}" stroke-linejoin="round"${transform ? ` transform="${transform}"` : ''}/>`);
  }
  poly(points, fill, extra = '') {
    this.add(`<polygon points="${pts(points)}" fill="${fill}"${extra}/>`);
  }
  line(a, b, stroke, w = 0.7, extra = '') {
    this.add(`<line x1="${f(a[0])}" y1="${f(a[1])}" x2="${f(b[0])}" y2="${f(b[1])}" stroke="${stroke}" stroke-width="${w}" stroke-linecap="round"${extra}/>`);
  }
  hi(a, b, op = 0.75, w = 0.7) {
    this.line(a, b, '#fff', w, ` stroke-opacity="${op}"`);
  }
  // a box with its three visible faces; ramp = [light, mid, dark]
  box(o, W, D, H, ramp, opts = {}) {
    const [l, m, d] = ramp;
    const c = (x, y, z) => P(o, x, y, z);
    if (opts.outline !== false)
      this.outline([c(0, 0, 0), c(W, 0, 0), c(W, 0, H), c(W, D, H), c(0, D, H), c(0, D, 0)], opts.ow);
    const top = opts.top || [l, m];
    const front = opts.front || [m, d];
    const left = opts.left || [d, d];
    if (opts.noTop !== true) this.poly([c(0, 0, H), c(W, 0, H), c(W, D, H), c(0, D, H)], typeof top === 'string' ? top : this.lg(top[0], top[1], 'd'));
    this.poly([c(0, 0, 0), c(W, 0, 0), c(W, 0, H), c(0, 0, H)], typeof front === 'string' ? front : this.lg(front[0], front[1], 'v'));
    this.poly([c(0, 0, 0), c(0, 0, H), c(0, D, H), c(0, D, 0)], typeof left === 'string' ? left : this.lg(left[0], left[1], 'v'));
    if (opts.hi !== false) {
      this.hi(c(0, 0, H), c(W, 0, H), 0.8);
      this.hi(c(0, 0, H), c(0, D, H), 0.55);
      this.hi(c(0, 0, 0.6), c(0, 0, H - 0.4), 0.35, 0.5);
    }
  }
  svg(size) {
    const s = size ? ` width="${size}" height="${size}"` : '';
    return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"${s}>${this.inner()}</svg>\n`;
  }
  inner() {
    const b = this.body.join('');
    return `<defs>${this.defs.join('')}</defs>${this.wrap ? `<g transform="${this.wrap}">${b}</g>` : b}`;
  }
}

// Two palettes over the same drawings. Each ramp is [light, mid, dark].
export const PALETTES = {
  A: {
    key: 'A',
    name: 'Be colours',
    out: '#1b1b1f',
    paper: ['#ffffff', '#efeee9', '#c9c7c0'],
    wood: ['#f4d6a2', '#dcaa66', '#a5743a'],
    dwood: ['#b0703f', '#7c4524', '#4a2812'],
    steel: ['#fbfbfc', '#cdced3', '#878891'],
    dark: ['#5d5e68', '#34353d', '#17171b'],
    blue: ['#a3ccff', '#3b84e6', '#1a4c9f'],
    indigo: ['#6f8bdc', '#2f4c9c', '#182a60'],
    red: ['#ff8f80', '#e2392b', '#981b13'],
    verm: ['#ffa36c', '#ec5a1f', '#a5320b'],
    yellow: ['#fff8b5', '#ffd73a', '#d29d00'],
    green: ['#b6ee7a', '#4ebb2d', '#237714'],
    glass: ['#3b4458', '#141823'],
    glow: '#eaff5c',
    ink: '#202026',
    phos: '#ffc23a',
    sky: ['#8cc8ff', '#d8eeff'],
    snow: '#ffffff',
    beam: ['#b0703f', '#7c4524', '#4a2812'],
  },
  B: {
    key: 'B',
    name: 'Aizome inks',
    out: '#0b0c12',
    paper: ['#f6f7ff', '#cfd6f3', '#9aa5ce'],
    wood: ['#f2cf98', '#e0af68', '#9d743c'],
    dwood: ['#56679c', '#34416f', '#1b2244'],
    steel: ['#e6ebff', '#a9b1d6', '#565f89'],
    dark: ['#454c6e', '#252a3d', '#121420'],
    blue: ['#bcd4ff', '#7aa2f7', '#3d59a1'],
    indigo: ['#7c95da', '#3d59a1', '#22315f'],
    red: ['#ffb3c0', '#f7768e', '#a9455a'],
    verm: ['#ffc69e', '#ff9e64', '#b8693a'],
    yellow: ['#f8e0b4', '#e0af68', '#a27a3f'],
    green: ['#d4f1a6', '#9ece6a', '#5b8535'],
    glass: ['#2c3249', '#121420'],
    glow: '#d8ff96',
    ink: '#1a1b26',
    phos: '#e0af68',
    sky: ['#7dcfff', '#c8e6ff'],
    snow: '#f6f7ff',
    beam: ['#4a5170', '#2a2f45', '#151826'],
  },
};
