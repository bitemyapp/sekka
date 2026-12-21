// Writes the review canvas's files (project/canvas.json and the artboards)
// from the uploaded icon addresses in urls-{a,b,c}.txt.
//   node gen-canvas.mjs OUTDIR ISO_TIME
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';

const [outDir, now] = process.argv.slice(2);
const here = new URL('.', import.meta.url).pathname;
const urls = {};
for (const k of ['a', 'b', 'c']) {
  urls[k] = Object.fromEntries(readFileSync(`${here}urls-${k}.txt`, 'utf8').trim().split('\n').map((l) => { const [n, id] = l.split(' '); return [n, `/_blob/${id}`]; }));
}

const APPS = [
  ['annai', 'Annai', '案内', 'The tour', 'a wooden signpost, a board pointing each way'],
  ['fusen', 'Fusen', '付箋', 'Notes', 'a pad of sticky notes, its top sheet curling'],
  ['genkan', 'Genkan', '玄関', 'Installer', 'an entrance, the snow ring dyed across its noren'],
  ['hako', 'Hako', '箱', 'Files', 'a wooden box of index cards, tabs up'],
  ['hotaru', 'Hotaru', '蛍', 'Terminal', 'a dark terminal, its screen glowing like a firefly'],
  ['kakehashi', 'Kakehashi', '架け橋', 'USB writer', 'a USB stick, an arched bridge on its label'],
  ['koe', 'Koe', '声', 'Dictation', 'a studio microphone, sound coming off it'],
  ['koyomi', 'Koyomi', '暦', 'Calendar', 'a tear-off day calendar'],
  ['kura', 'Kura', '蔵', 'Disk usage', 'a white storehouse, namako tiles round its base'],
  ['myaku', 'Myaku', '脈', 'Activity', 'an instrument screen with a pulse across it'],
  ['nisshi', 'Nisshi', '日誌', 'Logs', 'a hanging scroll of entries, one line marked'],
  ['settei', 'Settei', '設定', 'Settings', 'a sloped console of sliders and a switch'],
  ['shashin', 'Shashin', '写真', 'Pictures', 'two prints, a snowy mountain under a red sun'],
  ['shiori', 'Shiori', '栞', 'PDF', 'an open book, its red ribbon hanging out'],
  ['soroban', 'Soroban', '算盤', 'Calculator', 'an abacus stood on its edge'],
  ['sumi', 'Sumi', '墨', 'Text', 'a sheet of writing, a brush laid across it'],
  ['tansu', 'Tansu', '箪笥', 'Drives', 'a chest of drawers in different sizes, like partitions'],
  ['tenki', 'Tenki', '天気', 'Weather', 'the sun behind a cloud'],
  ['tokei', 'Tokei', '時計', 'Clocks', 'a twin-bell alarm clock'],
  ['toolchest', 'Toolchest', '', 'Applications menu', 'a tool chest, its handle up'],
  ['utsushi', 'Utsushi', '映し', 'Video and music', 'a film reel, film running off it'],
  ['yukimi', 'Yukimi', '雪見', 'Software', 'a yukimi shōji: paper above, snowy night below'],
];
const DIRS = {
  a: ['A', 'Be colours', 'Natural materials and saturated primaries, as Haiku and Olo colour them. Closest to the reference, and the brightest on a dark desk.'],
  b: ['B', 'Aizome inks', 'The same drawings coloured from Tokyo Night: indigo for dark wood and cloth, amber for light wood and notes. Reads as part of Aizome, though dark objects sink into Night.'],
  c: ['C', 'On Aizome’s tile', 'Direction B set on the square kon tile and hard shadow every Aizome icon has today. Keeps a launcher grid even; each object gives up a fifth of its size.'],
};

const MONO = "'JetBrains Mono', ui-monospace, monospace";
const SANS = "'Atkinson Hyperlegible Next', 'Atkinson Hyperlegible', system-ui, sans-serif";
const JP = "'Noto Serif JP', 'Noto Serif CJK JP', serif";
const head = (title) => `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>${title}</title>
<script src="./support.js"></script>
</head>
<body>
<x-dc>
<helmet>
<link rel="preconnect" href="https://fonts.googleapis.com">
<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin="anonymous">
<link href="https://fonts.googleapis.com/css2?family=Atkinson+Hyperlegible+Next:wght@400;700&amp;family=JetBrains+Mono:wght@400;700;800&amp;family=Noto+Serif+JP:wght@600&amp;display=swap" rel="stylesheet">
<style>
body{margin:0;background:#1a1b26}
a{color:#7aa2f7}a:hover{color:#a9c4ff}
img{display:block}
</style>
</helmet>
`;
const tail = (props, vals) => `</x-dc>
<script type="text/x-dc" data-dc-script data-props='${JSON.stringify(props)}'>
class Component extends DCLogic {
renderVals() {
${vals}
}
}
</script>
</body>
</html>
`;

// ---- Main: the three directions side by side
const SAMPLE = ['hotaru', 'hako', 'settei', 'yukimi', 'tansu', 'koyomi', 'tokei', 'genkan'];
const nameOf = Object.fromEntries(APPS.map((a) => [a[0], a]));
let rows = '';
for (const [k, [letter, title, desc]] of Object.entries(DIRS)) {
  rows += `<section style="display:grid;grid-template-columns:260px minmax(0,1fr);gap:32px;align-items:center;padding:28px 0;border-top:2px solid #292e42">
<div style="display:flex;flex-direction:column;gap:8px">
<h2 style="margin:0;font-family:${MONO};font-size:20px;line-height:26px;font-weight:700;color:#c0caf5">${letter} · ${title}</h2>
<p style="margin:0;font-size:15px;line-height:22px;color:#939aba">${desc}</p>
</div>
<div style="display:grid;grid-template-columns:repeat(8,minmax(0,1fr));gap:8px">
${SAMPLE.map((n) => `<figure style="margin:0;display:flex;flex-direction:column;align-items:center;gap:8px"><img src="${urls[k][n]}" alt="${nameOf[n][1]}, ${title}" style="width:96px;height:96px"><figcaption style="font-family:${MONO};font-size:12px;line-height:16px;color:#a9b1d6">${nameOf[n][1]}</figcaption></figure>`).join('\n')}
</div>
</section>
`;
}
const main = head('Sekka icons, three directions') + `<div style="width:1280px;box-sizing:border-box;padding:56px 64px 64px;background:#1a1b26;color:#a9b1d6;font-family:${SANS};display:flex;flex-direction:column;gap:40px">
<header style="display:flex;flex-direction:column;gap:12px;max-width:900px">
<p style="margin:0;font-family:${MONO};font-size:13px;line-height:18px;color:#939aba">Mocks for review · 20 December 2026</p>
<h1 style="margin:0;font-family:${MONO};font-weight:800;font-size:40px;line-height:44px;letter-spacing:-0.4px;color:#c0caf5">Sekka icons, Be-inspired</h1>
<p style="margin:0;font-size:18px;line-height:28px">Each app is drawn as the thing its name means, the way BeOS and Haiku draw icons and Olo carries on: one camera above and to the left, a dark outline, lit tops, a soft shadow on the desk. The same 22 drawings are shown three ways.</p>
</header>
<div style="display:flex;flex-direction:column">
${rows}</div>
<p style="margin:0;font-size:15px;line-height:22px;color:#939aba;border-top:2px solid #292e42;padding-top:24px">Beside this: the full set in each direction, and every icon at 48, 32, 24 and 16 px on Night and Day.</p>
</div>
` + tail({ $preview: { width: 1280, height: 1020 } }, 'return {};');

// ---- Full sets, one artboard per direction, with a Night/Day ground switch
const setBoard = (k) => {
  const [letter, title, desc] = DIRS[k];
  const cards = APPS.map(([n, name, kanji, job, obj]) => `<figure style="margin:0;display:flex;flex-direction:column;align-items:center;gap:10px;text-align:center">
<img src="${urls[k][n]}" alt="${name}: ${obj}" style="width:128px;height:128px">
<figcaption style="display:flex;flex-direction:column;gap:4px">
<span style="font-family:${MONO};font-size:15px;line-height:20px;font-weight:700;color:{{strong}}">${name}${kanji ? ` <span style="font-family:${JP};font-weight:600">${kanji}</span>` : ''}</span>
<span style="font-size:14px;line-height:20px;color:{{secondary}}">${job} · ${obj}</span>
</figcaption>
</figure>`).join('\n');
  return head(`${letter} · ${title}, full set`) + `<div style="width:1280px;box-sizing:border-box;padding:56px 64px 64px;background:{{bg}};color:{{text}};font-family:${SANS};display:flex;flex-direction:column;gap:40px">
<header style="display:flex;flex-direction:column;gap:12px;max-width:900px">
<p style="margin:0;font-family:${MONO};font-size:13px;line-height:18px;color:{{secondary}}">Direction ${letter} of 3 · full set</p>
<h1 style="margin:0;font-family:${MONO};font-weight:800;font-size:40px;line-height:44px;letter-spacing:-0.4px;color:{{strong}}">${title}</h1>
<p style="margin:0;font-size:18px;line-height:28px">${desc}</p>
</header>
<div style="display:grid;grid-template-columns:repeat(6,minmax(0,1fr));column-gap:24px;row-gap:40px">
${cards}
</div>
</div>
` + tail({ ground: { editor: 'enum', options: ['Night', 'Day'], default: 'Night' }, $preview: { width: 1280, height: 1400 } },
`const day = (this.props.ground ?? 'Night') === 'Day';
return day
  ? { bg: '#e1e2e7', strong: '#1a1b26', text: '#3156ab', secondary: '#47578f' }
  : { bg: '#1a1b26', strong: '#c0caf5', text: '#a9b1d6', secondary: '#939aba' };`);
};

// ---- Small sizes: every icon at 48/32/24/16 on Night and Day
const GROUNDS = [['Night', '#1a1b26', '#939aba'], ['Day', '#e1e2e7', '#47578f']];
let blocks = '';
for (const [k, [letter, title]] of Object.entries(DIRS)) {
  let strips = '';
  for (const [g, bg, fg] of GROUNDS) {
    strips += `<div style="padding:20px 24px;display:flex;flex-direction:column;gap:10px;background:${bg}">
${[48, 32, 24, 16].map((px) => `<div style="display:flex;align-items:center;gap:16px">
<span style="width:80px;flex:none;font-family:${MONO};font-size:12px;line-height:16px;color:${fg}">${g} ${px}</span>
<div style="display:flex;gap:4px;align-items:flex-end">
<sc-for list="{{${k}}}" as="ic" hint-placeholder-count="22"><img src="{{ic.src}}" alt="{{ic.alt}}" style="width:${px}px;height:${px}px"></sc-for>
</div>
</div>`).join('\n')}
</div>
`;
  }
  blocks += `<section style="display:flex;flex-direction:column;gap:12px">
<h2 style="margin:0;font-family:${MONO};font-size:20px;line-height:26px;font-weight:700;color:#c0caf5">${letter} · ${title}</h2>
<div style="display:flex;flex-direction:column;border:2px solid #292e42">
${strips}</div>
</section>
`;
}
const lists = Object.keys(DIRS).map((k) => `  ${k}: ${JSON.stringify(APPS.map(([n, name]) => ({ src: urls[k][n], alt: name })))}`).join(',\n');
const sizes = head('Small sizes on Night and Day') + `<div style="width:1440px;box-sizing:border-box;padding:56px 48px 64px;background:#1a1b26;color:#a9b1d6;font-family:${SANS};display:flex;flex-direction:column;gap:40px">
<header style="display:flex;flex-direction:column;gap:12px;max-width:920px">
<p style="margin:0;font-family:${MONO};font-size:13px;line-height:18px;color:#939aba">Legibility check · same order as the full sets</p>
<h1 style="margin:0;font-family:${MONO};font-weight:800;font-size:40px;line-height:44px;letter-spacing:-0.4px;color:#c0caf5">Small sizes</h1>
<p style="margin:0;font-size:18px;line-height:28px">Be-style drawings carry more detail than small sizes can hold. At 32 px the objects still read; at 16 px most become a coloured shape. Haiku drops detail at small sizes; these mocks don’t do that yet.</p>
</header>
${blocks}</div>
` + tail({ $preview: { width: 1440, height: 1680 } }, `return {\n${lists}\n};`);

mkdirSync(`${outDir}/project`, { recursive: true });
writeFileSync(`${outDir}/project/Main.dc.html`, main);
writeFileSync(`${outDir}/project/SetA.dc.html`, setBoard('a'));
writeFileSync(`${outDir}/project/SetB.dc.html`, setBoard('b'));
writeFileSync(`${outDir}/project/SetC.dc.html`, setBoard('c'));
writeFileSync(`${outDir}/project/Sizes.dc.html`, sizes);

const row2 = 1680 + 120;
const canvas = {
  v: 3,
  createdOnFiles: { v: 1, at: now },
  title: 'Sekka icons, Be-inspired mocks',
  launch: { view: 'canvas' },
  pages: [],
  boards: {
    'Main.dc.html': { x: 0, y: 0, w: 1280, h: 1020, title: 'Overview: three directions' },
    'Sizes.dc.html': { x: 1360, y: 0, w: 1440, h: 1680, title: 'Small sizes on Night and Day' },
    'SetA.dc.html': { x: 0, y: row2, w: 1280, h: 1400, title: 'A · Be colours, full set' },
    'SetB.dc.html': { x: 1360, y: row2, w: 1280, h: 1400, title: 'B · Aizome inks, full set' },
    'SetC.dc.html': { x: 2720, y: row2, w: 1280, h: 1400, title: 'C · On Aizome’s tile, full set' },
  },
  order: ['Main.dc.html', 'Sizes.dc.html', 'SetA.dc.html', 'SetB.dc.html', 'SetC.dc.html'],
  notes: {},
  designSystems: [{ title: 'Sekka', namespace: 'sekka', artifact: 'https://claude.ai/artifact/By8x3AVo2c2BofsRRiAe6o', version: '1795211811-cbc6', copiedAt: now }],
};
writeFileSync(`${outDir}/project/canvas.json`, JSON.stringify(canvas, null, 1) + '\n');
for (const f of ['Main', 'SetA', 'SetB', 'SetC', 'Sizes']) console.log(f, readFileSync(`${outDir}/project/${f}.dc.html`, 'utf8').length);
