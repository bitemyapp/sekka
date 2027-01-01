import { P, U, V, pts, f, frontM, topM, leftM } from './lib.mjs';

// Tenki 天気, weather: the sun behind a cloud.
export function tenki(I) {
  const p = I.p, cx = 24, cy = 22, r = 10.5;
  I.shadow(35, 57, 19, 2.8, 0.2);
  const rayFill = I.lg(p.yellow[0], p.verm[1], 'd');
  let rays = '';
  for (let k = 0; k < 8; k++) {
    const a = (k * Math.PI) / 4 - Math.PI / 8, w = 0.27;
    const b1 = [cx + Math.cos(a - w) * (r + 1.6), cy + Math.sin(a - w) * (r + 1.6)];
    const b2 = [cx + Math.cos(a + w) * (r + 1.6), cy + Math.sin(a + w) * (r + 1.6)];
    const t = [cx + Math.cos(a) * (r + 7.4), cy + Math.sin(a) * (r + 7.4)];
    rays += `<polygon points="${pts([b1, t, b2])}" fill="${rayFill}" stroke="${p.out}" stroke-width=".9" stroke-linejoin="round"/>`;
  }
  I.add(rays);
  I.add(`<circle cx="${cx}" cy="${cy}" r="${r}" fill="${I.rg([[0, p.yellow[0]], [0.55, p.yellow[1]], [1, p.verm[1]]], 0.38, 0.36, 0.7)}" stroke="${p.out}" stroke-width="1.1"/>
    <path d="M${cx - 7} ${cy - 2.6}A7.6 7.6 0 0 1 ${cx - 2.2} ${cy - 7.4}" fill="none" stroke="#fff" stroke-width="1.3" stroke-linecap="round" stroke-opacity=".85"/>`);
  const cloud = 'M17 50C10.6 50 10 41 17 40.2C17 32 27.4 29.6 31 34.2C34 27 46.4 28 46 37.2C53 36.4 56.4 45.4 51 49.2C50 50 49 50 47 50Z';
  I.add(`<path d="${cloud}" fill="${p.out}" stroke="${p.out}" stroke-width="1.8" stroke-linejoin="round"/>
    <path d="${cloud}" fill="${I.lg(p.paper[0], p.steel[1], 'v')}"/>
    <path d="M14.4 44.6C14.6 41.6 16.4 40.6 18.6 40.4M19.6 37C21 32.4 26.6 31 30 34.2M34.4 31.6C37.4 28.6 44 29.6 45 35" fill="none" stroke="#fff" stroke-width="1.2" stroke-linecap="round" stroke-opacity=".9"/>
    <path d="M24 49.4C26 46.6 30 46 32.6 47.6M38 49.4C40 46.8 44.6 46.6 46.4 48.6" fill="none" stroke="${p.steel[1]}" stroke-width=".8" stroke-linecap="round"/>`);
}

// Toolchest, Aizome's applications menu: a lacquered tool chest, its steel handle up.
export function toolchest(I) {
  const p = I.p, o = [12, 55], W = 38, D = 17, H = 19, lid = 6.5;
  const c = (x, y, z) => P(o, x, y, z);
  I.shadow(32, 57, 26, 4.4);
  I.box(o, W, D, H, p.verm, { top: [p.verm[0], p.verm[1]], front: [p.verm[1], p.verm[2]], left: [p.verm[2], p.verm[2]] });
  // the lid's seam round the front and side
  I.line(c(0, 0, H - lid), c(W, 0, H - lid), p.out, 0.7, ' stroke-opacity=".75"');
  I.line(c(0, 0, H - lid), c(0, D, H - lid), p.out, 0.7, ' stroke-opacity=".75"');
  I.hi(c(0.4, 0, H - lid - 0.6), c(W - 0.4, 0, H - lid - 0.6), 0.45, 0.5);
  // latches and a name plate
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    ${[7, W - 10].map((x) => `<rect x="${x}" y="${lid - 2.6}" width="3" height="5" rx=".5" fill="${I.lg(p.steel[0], p.steel[2], 'h')}" stroke="${p.out}" stroke-width=".5"/><circle cx="${x + 1.5}" cy="${lid + 1.4}" r=".55" fill="${p.steel[2]}"/>`).join('')}
    <rect x="${W / 2 - 5}" y="${lid + 3.4}" width="10" height="4.2" fill="${I.lg(p.steel[0], p.steel[1], 'v')}" stroke="${p.out}" stroke-width=".5"/>
    <path d="M${W / 2 - 3} ${lid + 5.5}h6" stroke="${p.steel[2]}" stroke-width=".7"/></g>`);
  // handle: two mounts and a steel bail
  const a = c(10, D / 2, H), b = c(W - 10, D / 2, H), k1 = c(10, D / 2, H + 9), k2 = c(W - 10, D / 2, H + 9);
  for (const m of [a, b]) I.add(`<rect x="${f(m[0] - 1.8)}" y="${f(m[1] - 1.6)}" width="3.6" height="2.6" rx=".6" fill="${p.dark[1]}" stroke="${p.out}" stroke-width=".6"/>`);
  const d = `M${f(a[0])} ${f(a[1] - 0.6)}C${f(k1[0])} ${f(k1[1])} ${f(k2[0])} ${f(k2[1])} ${f(b[0])} ${f(b[1] - 0.6)}`;
  I.add(`<path d="${d}" fill="none" stroke="${p.out}" stroke-width="3.4" stroke-linecap="round"/>
    <path d="${d}" fill="none" stroke="${p.steel[1]}" stroke-width="1.8" stroke-linecap="round"/>
    <path d="${d}" fill="none" stroke="#fff" stroke-width=".6" stroke-opacity=".7" transform="translate(-.3 -.4)"/>`);
}

// Utsushi 映し, video and music: a film reel, film running off it onto the desk.
export function utsushi(I) {
  const p = I.p, o = [10, 53], cx = 18, cz = 21, R = 15, D = 5;
  const at = (y) => frontM(o, cx, y, cz);
  I.shadow(33, 56.5, 26, 4.2);
  let ol = '', side = '';
  for (let y = D; y >= 0; y -= 0.5) ol += `<circle transform="${at(y)}" r="${R}" fill="${p.out}" stroke="${p.out}" stroke-width="1.7"/>`;
  const sideFill = I.lg(p.steel[1], p.steel[2], 'v');
  for (let y = D; y >= 0.5; y -= 0.5) side += `<circle transform="${at(y)}" r="${R}" fill="${sideFill}"/>`;
  I.add(ol, side);
  // the wound film, seen through the holes
  I.add(`<g transform="${at(0.6)}"><circle r="11.6" fill="${I.lg(p.dark[0], p.dark[2], 'd')}"/><circle r="9" fill="none" stroke="#fff" stroke-opacity=".12" stroke-width=".5"/><circle r="6" fill="none" stroke="#fff" stroke-opacity=".12" stroke-width=".5"/></g>`);
  let holes = '';
  for (let k = 0; k < 5; k++) {
    const a = -Math.PI / 2 + (k * 2 * Math.PI) / 5, hx = Math.cos(a) * 8.4, hy = Math.sin(a) * 8.4, hr = 3.7;
    holes += `M${f(hx + hr)} ${f(hy)}A${hr} ${hr} 0 1 0 ${f(hx - hr)} ${f(hy)}A${hr} ${hr} 0 1 0 ${f(hx + hr)} ${f(hy)}Z`;
  }
  I.add(`<g transform="${at(0)}">
    <path fill-rule="evenodd" d="M${R} 0A${R} ${R} 0 1 0 ${-R} 0A${R} ${R} 0 1 0 ${R} 0Z${holes}" fill="${I.lg(p.steel[0], p.steel[2], 'd')}"/>
    <path fill-rule="evenodd" d="${holes}" fill="none" stroke="${p.out}" stroke-width=".6"/>
    <circle r="${R - 0.8}" fill="none" stroke="#fff" stroke-opacity=".5" stroke-width=".6"/>
    <circle r="2.8" fill="${I.lg(p.steel[0], p.steel[2], 'd')}" stroke="${p.out}" stroke-width=".6"/>
    <rect x="-1" y="-1" width="2" height="2" fill="${p.dark[1]}"/></g>`);
  // the film leaving the reel
  let frames = '', holesS = '';
  for (let x = 1.5; x < 24; x += 6) frames += `<rect x="${x}" y="-2" width="4.8" height="4" fill="${I.lg(p.sky[1], p.sky[0], 'v')}" fill-opacity=".9"/>`;
  for (let x = 0.6; x < 26; x += 1.7) holesS += `<rect x="${f(x)}" y="-3.05" width=".85" height=".8" fill="#fff" fill-opacity=".85"/><rect x="${f(x)}" y="2.25" width=".85" height=".8" fill="#fff" fill-opacity=".85"/>`;
  I.add(`<g transform="translate(33.5 38.5) rotate(24)">
    <rect x="0" y="-3.6" width="26" height="7.2" fill="${p.out}" stroke="${p.out}" stroke-width="1.3" stroke-linejoin="round"/>
    <rect x="0" y="-3.6" width="26" height="7.2" fill="${I.lg(p.dark[0], p.dark[1], 'v')}"/>
    ${frames}${holesS}
    <path d="M9.4 -1.2l2.4 1.2-2.4 1.2Z" fill="${p.phos}"/></g>`);
}

// Yukimi 雪見, software: a yukimi shōji, paper above and a pane of snowy night below.
export function yukimi(I) {
  const p = I.p, o = [14, 56], W = 34, D = 4.5, H = 41, fr = 2.6, rail = 21;
  I.shadow(31, 57, 23, 3.8);
  I.box(o, W, D, H, p.wood, { top: [p.wood[0], p.wood[1]], front: [p.wood[1], p.wood[2]], left: [p.wood[2], p.wood[2]] });
  const iw = W - 2 * fr, gy = rail + 2.2, gh = H - fr - gy;
  let kumiko = '';
  for (let k = 1; k < 3; k++) kumiko += `M${f(fr + (k * iw) / 3)} ${fr}V${rail}`;
  for (let k = 1; k < 4; k++) kumiko += `M${fr} ${f(fr + (k * (rail - fr)) / 4)}H${W - fr}`;
  const flakes = [[6, gy + 2.4], [11.5, gy + 5.2], [24.5, gy + 2], [28.4, gy + 6.4], [8.2, gy + 8.6], [21, gy + 9.4], [15, gy + 1.8]];
  const star = (x, y, s) => {
    let d = '';
    for (let k = 0; k < 3; k++) {
      const a = (k * Math.PI) / 3 + Math.PI / 2;
      d += `M${f(x - Math.cos(a) * s)} ${f(y - Math.sin(a) * s)}L${f(x + Math.cos(a) * s)} ${f(y + Math.sin(a) * s)}`;
    }
    return d;
  };
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    <rect x="${fr}" y="${fr}" width="${iw}" height="${rail - fr}" fill="${I.lg(p.paper[0], p.paper[1], 'd')}"/>
    <path d="${kumiko}" stroke="${p.wood[1]}" stroke-width="1"/>
    <path d="${kumiko}" stroke="#fff" stroke-opacity=".45" stroke-width=".3" transform="translate(-.3 -.3)"/>
    <rect x="${fr}" y="${rail}" width="${iw}" height="2.2" fill="${I.lg(p.wood[0], p.wood[2], 'v')}"/>
    <rect x="${fr}" y="${gy}" width="${iw}" height="${f(gh)}" fill="${I.lg(p.indigo[2], p.indigo[1], 'v')}"/>
    <path d="M${fr} ${f(gy + gh)}V${f(gy + gh - 4.2)}Q10 ${f(gy + gh - 7.6)} 17 ${f(gy + gh - 4.8)}T${W - fr} ${f(gy + gh - 5.6)}V${f(gy + gh)}Z" fill="${I.lg(p.snow, p.steel[1], 'v')}"/>
    <path d="M${W - 9} ${f(gy + gh - 5.2)}l3 -6.4 3 6.4Z" fill="${p.green[2]}"/>
    <path d="M${W - 7.6} ${f(gy + gh - 8.4)}l1.6 -3.2 1.6 3.2Z" fill="${p.snow}"/>
    ${flakes.map(([x, y]) => `<circle cx="${x}" cy="${f(y)}" r=".6" fill="${p.snow}"/>`).join('')}
    <path d="${star(16.6, gy + 6.4, 2.4)}" stroke="${p.snow}" stroke-width=".7" stroke-linecap="round"/>
    <path d="M${fr} ${gy}H${fr + 9}L${fr} ${f(gy + 8)}Z" fill="#fff" fill-opacity=".1"/>
    <rect x="${fr}" y="${fr}" width="${iw}" height="${f(H - 2 * fr)}" fill="none" stroke="${p.wood[2]}" stroke-width=".6"/></g>`);
}

// Annai 案内, the tour: a wooden signpost, a board pointing each way.
export function annai(I) {
  const p = I.p, o = [29.5, 54.5];
  I.shadow(32, 57, 18, 3.4);
  I.box(P(o, -4.5, -3.4, 0), 12.5, 10, 2.4, p.steel);
  I.box(P(o, 0, 0, 2.4), 3.6, 3.4, 40, p.wood, { top: [p.wood[0], p.wood[1]], front: [p.wood[1], p.wood[2]], left: [p.wood[2], p.wood[2]] });
  const board = (x0, z0, d, col, ink, right) => {
    const shape = right ? 'M0 0H22L27 4.3 22 8.6H0Z' : 'M5 0H28V8.6H5L0 4.3Z';
    I.add(`<g transform="${frontM(o, x0, 1, z0)}"><path d="${shape}" fill="${col[2]}" stroke="${p.out}" stroke-width="1.4" stroke-linejoin="round"/></g>
      <g transform="${frontM(o, x0, -0.4, z0)}"><path d="${shape}" fill="${I.lg(col[0], col[1], 'v')}" stroke="${p.out}" stroke-width=".7" stroke-linejoin="round"/>
      <path d="${d}" stroke="${ink}" stroke-width="1.2" stroke-linecap="round"/>
      <path d="M${right ? 0.6 : 5.6} .6H${right ? 21.6 : 27.4}" stroke="#fff" stroke-opacity=".5" stroke-width=".5"/>
      <circle cx="${right ? 6.4 : 23.6}" cy="4.3" r=".7" fill="${p.dark[1]}"/></g>`);
  };
  board(-5, 38.5, 'M9.5 3H19M9.5 5.6H16', p.indigo, p.snow, true);
  board(-17.5, 27.5, 'M7.5 3H17M7.5 5.6H13.5', p.yellow, p.ink, false);
  // a little roof on the post
  I.add(`<polygon points="${pts([P(o, -1, -1, 42.4), P(o, 4.6, -1, 42.4), P(o, 1.8, 1.7, 45.4)])}" fill="${p.dwood[1]}" stroke="${p.out}" stroke-width=".8" stroke-linejoin="round"/>
    <polygon points="${pts([P(o, -1, -1, 42.4), P(o, -1, 4.4, 42.4), P(o, 1.8, 1.7, 45.4)])}" fill="${p.dwood[2]}" stroke="${p.out}" stroke-width=".8" stroke-linejoin="round"/>`);
}

// Koe 声, dictation: a studio microphone on its stand, sound coming off it.
export function koe(I) {
  const p = I.p;
  I.shadow(30, 57.5, 15, 2.8);
  const base = I.lg(p.dark[0], p.dark[2], 'v');
  I.add(`<ellipse cx="30" cy="54.4" rx="11.4" ry="3.8" fill="${p.out}" stroke="${p.out}" stroke-width="1.7"/>
    <ellipse cx="30" cy="54.4" rx="11.4" ry="3.8" fill="${p.dark[2]}"/>
    <ellipse cx="30" cy="52.6" rx="11.4" ry="3.8" fill="${p.out}" stroke="${p.out}" stroke-width="1.2"/>
    <ellipse cx="30" cy="52.6" rx="11.4" ry="3.8" fill="${base}"/>
    <path d="M22 51.6Q30 49 38 51.6" fill="none" stroke="#fff" stroke-opacity=".35" stroke-width=".6"/>
    <rect x="28.6" y="38" width="2.8" height="14.6" fill="${p.out}" stroke="${p.out}" stroke-width="1.2"/>
    <rect x="28.6" y="38" width="2.8" height="14.6" fill="${I.lg(p.steel[0], p.steel[2], 'h')}"/>
    <path d="M20.6 27V31.6Q20.6 40.4 30 40.4Q39.4 40.4 39.4 31.6V27" fill="none" stroke="${p.out}" stroke-width="3.6" stroke-linecap="round"/>
    <path d="M20.6 27V31.6Q20.6 40.4 30 40.4Q39.4 40.4 39.4 31.6V27" fill="none" stroke="${p.dark[0]}" stroke-width="1.8" stroke-linecap="round"/>`);
  const body = 'M22.4 13.4A7.6 7.6 0 0 1 37.6 13.4V32.6Q30 35.4 22.4 32.6Z';
  const cl = I.clip(`<path d="M22.4 13.4A7.6 7.6 0 0 1 37.6 13.4V23.6Q30 26 22.4 23.6Z"/>`);
  let mesh = '';
  for (let y = 7; y < 25; y += 1.6) mesh += `M22 ${f(y)}Q30 ${f(y + 1.6)} 38 ${f(y)}`;
  for (let x = 23.6; x < 37; x += 1.9) mesh += `M${f(x)} 5V25`;
  I.add(`<path d="${body}" fill="${p.out}" stroke="${p.out}" stroke-width="1.8" stroke-linejoin="round"/>
    <path d="${body}" fill="${I.lg(p.steel[0], p.steel[2], 'h', p.steel[1])}"/>
    <g clip-path="${cl}"><path d="${mesh}" fill="none" stroke="${p.steel[2]}" stroke-width=".45"/></g>
    <path d="M22.4 23.6Q30 26 37.6 23.6V27.6Q30 30 22.4 27.6Z" fill="${I.lg(p.blue[1], p.blue[2], 'v')}" stroke="${p.out}" stroke-width=".5"/>
    <path d="M22.4 27.6Q30 30 37.6 27.6V32.6Q30 35.4 22.4 32.6Z" fill="${I.lg(p.dark[0], p.dark[2], 'h')}"/>
    <path d="M25.4 9.6V22" stroke="#fff" stroke-width="1.3" stroke-linecap="round" stroke-opacity=".7"/>
    <circle cx="30" cy="31" r=".7" fill="${p.red[1]}"/>`);
  let waves = '';
  for (const [rr, op] of [[5.4, 1], [9.4, 0.85], [13.4, 0.65]]) {
    const a0 = -0.6, a1 = 0.6, x0 = 37 + Math.cos(a0) * rr, y0 = 18 + Math.sin(a0) * rr, x1 = 37 + Math.cos(a1) * rr, y1 = 18 + Math.sin(a1) * rr;
    const d = `M${f(x0)} ${f(y0)}A${rr} ${rr} 0 0 1 ${f(x1)} ${f(y1)}`;
    waves += `<path d="${d}" fill="none" stroke="${p.out}" stroke-width="3.2" stroke-linecap="round" stroke-opacity="${op}"/><path d="${d}" fill="none" stroke="${p.blue[1]}" stroke-width="1.6" stroke-linecap="round" stroke-opacity="${op}"/>`;
  }
  I.add(waves);
}

// Genkan 玄関, the installer: an entrance, an indigo noren with the snow ring across it.
export function genkan(I) {
  const p = I.p, o = [11, 56], W = 38, H = 40, post = 3.4, Dp = 4.4;
  I.shadow(32, 57.5, 26, 4);
  I.outline([P(o, 0, 0, 0), P(o, W, 0, 0), P(o, W + 1.6, -0.6, H + 4), P(o, W + 1.6, Dp + 0.6, H + 4), P(o, -1.6, Dp + 0.6, H + 4), P(o, -1.6, Dp + 0.6, 0)]);
  // inside: warm light
  I.add(`<g transform="${frontM(o, 0, Dp, H)}"><rect x="0" y="0" width="${W}" height="${H}" fill="${I.lg(p.yellow[0], p.wood[2], 'v')}"/><path d="M0 ${H - 6}H${W}" stroke="${p.wood[2]}" stroke-width=".7"/></g>`);
  const bm = p.beam, wood = { top: [bm[0], bm[1]], front: [bm[1], bm[2]], left: [bm[2], bm[2]] };
  I.box(P(o, W - post, 0, 0), post, Dp, H, bm, { ...wood, outline: false });
  I.box(o, post, Dp, H, bm, { ...wood, outline: false });
  I.box(P(o, -1.6, -0.6, H), W + 3.2, Dp + 1.2, 4, bm, { ...wood, outline: false });
  // the noren, cut into three, the crest dyed across the slits
  const nx = post - 0.8, nw = W - 2 * post + 1.6, nh = 21, gap = 0.9, pw = (nw - 2 * gap) / 3;
  let panels = '';
  for (let k = 0; k < 3; k++) {
    const x = k * (pw + gap);
    panels += `<path d="M${f(x)} 0H${f(x + pw)}V${nh}Q${f(x + pw * 0.5)} ${nh + 1} ${f(x)} ${nh - 0.2}Z"/>`;
  }
  const clip = I.clip(`<rect x="0" y="0" width="${f(nw)}" height="5"/>${panels}`);
  const cx = nw / 2, cy = 10.6, Rc = 7.2, rc = (Rc * 76) / 112, dc = (Rc * 36) / 112;
  let crest = '';
  for (let k = 0; k < 6; k++) crest += `<circle cx="${f(cx + Math.cos((k * Math.PI) / 3) * dc)}" cy="${f(cy + Math.sin((k * Math.PI) / 3) * dc)}" r="${f(rc)}" fill="${p.snow}"/>`;
  let arms = '';
  for (let k = 0; k < 6; k++) {
    const a = (k * Math.PI) / 3 - Math.PI / 2;
    arms += `M${f(cx + Math.cos(a) * 1.3)} ${f(cy + Math.sin(a) * 1.3)}L${f(cx + Math.cos(a) * 5.4)} ${f(cy + Math.sin(a) * 5.4)}`;
  }
  I.add(`<g transform="${frontM(o, nx, -1, H + 0.4)}">
    <g fill="${p.out}" stroke="${p.out}" stroke-width="1.4" stroke-linejoin="round"><rect x="0" y="0" width="${f(nw)}" height="5"/>${panels}</g>
    <g clip-path="${clip}">
      <rect x="0" y="0" width="${f(nw)}" height="${nh + 2}" fill="${I.lg(p.indigo[1], p.indigo[2], 'v')}"/>
      ${[0, 1, 2].map((k) => `<rect x="${f(k * (pw + gap) + 0.5)}" y="0" width="1.6" height="${nh + 2}" fill="#fff" fill-opacity=".1"/>`).join('')}
      ${crest}
      <path d="${arms}" stroke="${p.indigo[1]}" stroke-width=".95" stroke-linecap="round"/>
      <circle cx="${f(cx)}" cy="${cy}" r="1.1" fill="${p.indigo[1]}"/>
    </g>
    <path d="M-1 0.4H${f(nw + 1)}" stroke="${p.dark[1]}" stroke-width="1.4" stroke-linecap="round"/></g>`);
  // the step stone
  I.box(P(o, 5, -6.5, 0), W - 10, 6, 2.6, p.steel);
}

// Kakehashi 架け橋, the USB writer: a USB stick, an arched red bridge on its label.
export function kakehashi(I) {
  const p = I.p, o = [22, 56], W = 19, D = 7, H = 30;
  I.wrap = 'translate(32 57) scale(1.2) translate(-32 -57)';
  I.shadow(32, 57.2, 16, 3.2);
  I.box(o, W, D, H, p.blue, { top: [p.blue[0], p.blue[1]], front: [p.blue[1], p.blue[2]], left: [p.blue[2], p.blue[2]] });
  I.box(P(o, 4, 1.6, H), 11, 4, 8.4, p.steel);
  I.add(`<g transform="${frontM(o, 4, 1.6, H + 8.4)}"><rect x="2.2" y="2" width="2" height="1.8" fill="${p.dark[1]}"/><rect x="6.8" y="2" width="2" height="1.8" fill="${p.dark[1]}"/></g>`);
  let posts = '';
  for (const t of [0.12, 0.3, 0.5, 0.7, 0.88]) {
    const x = 2.6 + t * 13.8, y = (1 - t) * (1 - t) * 18.6 + 2 * t * (1 - t) * 9 + t * t * 18.6;
    posts += `M${f(x)} ${f(y)}v-2.2`;
  }
  I.add(`<g transform="${frontM(o, 0, 0, H)}">
    <rect x="2" y="4" width="15" height="20.6" rx=".8" fill="${I.lg(p.paper[0], p.paper[1], 'v')}" stroke="${p.out}" stroke-width=".5"/>
    <rect x="2.6" y="18" width="13.8" height="6" fill="${I.lg(p.sky[0], p.blue[1], 'v')}"/>
    <path d="M2.6 18.6Q9.5 9 16.4 18.6" fill="none" stroke="${p.verm[1]}" stroke-width="1.7"/>
    <path d="M4.4 20.4Q9.5 13.4 14.6 20.4" fill="none" stroke="${p.verm[2]}" stroke-width=".9"/>
    <path d="${posts}" stroke="${p.verm[2]}" stroke-width=".7"/>
    <path d="M2.6 16.4Q9.5 6.8 16.4 16.4" fill="none" stroke="${p.verm[1]}" stroke-width=".8"/>
    <path d="M6.6 16.6V24M12.4 16.6V24" stroke="${p.verm[2]}" stroke-width="1.1"/>
    <path d="M3.4 22.4h2.4M13.6 23.2h2.4M8 23.4h3" stroke="#fff" stroke-opacity=".75" stroke-width=".5"/>
    <circle cx="9.5" cy="27.2" r=".8" fill="${p.green[0]}" stroke="${p.out}" stroke-width=".3"/></g>`);
}
