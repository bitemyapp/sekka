// Draws every icon mock into svg/{A,B,C}/.
//   nix shell nixpkgs#nodejs -c node docs/icon-mocks/build.mjs [NAME...]
import { mkdirSync, writeFileSync } from 'node:fs';
import { Icon, PALETTES } from './lib.mjs';
import * as one from './icons1.mjs';
import * as two from './icons2.mjs';
import * as three from './icons3.mjs';

const ICONS = Object.entries({ ...one, ...two, ...three }).filter(([k, v]) => typeof v === 'function' && !['hull', 'cylX'].includes(k));
const only = process.argv.slice(2);
const out = new URL('./svg/', import.meta.url).pathname;
const TILE = '<rect x="4" y="4" width="60" height="60" fill="#0b0c12"/><rect width="60" height="60" fill="#24283b"/><rect x="1" y="1" width="58" height="1" fill="#fff" fill-opacity=".08"/><rect x=".5" y=".5" width="59" height="59" fill="none" stroke="#0b0c12"/>';
for (const pal of [...Object.values(PALETTES), { ...PALETTES.B, key: 'C', name: 'Aizome tile' }]) {
  mkdirSync(`${out}${pal.key}`, { recursive: true });
  for (const [name, draw] of ICONS) {
    if (only.length && !only.includes(name)) continue;
    const I = new Icon(`${name}${pal.key}`, pal);
    draw(I);
    const svg = pal.key === 'C'
      ? `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">${TILE}<g transform="translate(30 30.5) scale(.8) translate(-32 -33)">${I.inner()}</g></svg>\n`
      : I.svg();
    writeFileSync(`${out}${pal.key}/${name}.svg`, svg);
  }
}
console.log(ICONS.map(([n]) => n).join(' '));
