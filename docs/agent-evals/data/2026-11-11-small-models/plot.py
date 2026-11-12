"""Render the report figure from this directory's exported evidence.

Requires matplotlib. Only full diagnostic conditions are included. Memory is
observed process VRAM at 32K, one slot; hardware reserve lines are estimates.
"""
from pathlib import Path
import json
import matplotlib
matplotlib.use('Agg')
import matplotlib.pyplot as plt

HERE = Path(__file__).resolve().parent
NAMES = {
    'arete-27b': 'Arete 27B', 'gemma-4-12b': 'Gemma 4 12B',
    'gemma-4-31b': 'Gemma 4 31B', 'gemma-4-e4b': 'Gemma 4 E4B',
    'qwen3.5-4b': 'Qwen3.5 4B', 'qwen3.5-9b': 'Qwen3.5 9B',
    'nemotron-3.5-bolt-e4b': 'NVIDIA Bolt E4B', 'nemotron-3-nano-4b': 'NVIDIA Nano 4B',
    'nemotron-nano-12b-v2': 'NVIDIA Nano 12B v2',
    'nemotron-3.5-lightning': 'NVIDIA Lightning 30B-A3B',
    'nemotron-dory-4b': 'NVIDIA Dory 4B*', 'ornith-1.5-9b': 'Ornith 1.5 9B',
    'hermes-4-14b': 'Hermes 4 14B', 'ministral-3-14b-reasoning': 'Ministral 3 14B Reasoning',
    'mellum2.1-12b-a2.5b': 'Mellum 2.1 12B-A2.5B', 'glm-4.7-flash': 'GLM-4.7-Flash 30B-A3B',
    'nanbeige4.2-3b': 'Nanbeige 4.2 3B', 'lfm2.5-2.6b': 'LFM2.5 2.6B',
}
summary = json.loads((HERE / 'summary.json').read_text())
manifest = json.loads((HERE / 'manifest.json').read_text())
expected = {p['model']: 16 * p.get('repeats', 1) for p in manifest.get('campaign_plans', {}).get('full', [])}
memory = [json.loads(line) for line in (HERE / 'memory.jsonl').read_text().splitlines()]
episodes = [json.loads(line) for line in (HERE / 'episodes.jsonl').read_text().splitlines()]
dory_mode = None
dory_practical = False
for episode in episodes:
    if episode['condition'] in ['full-dory', 'full-dory-single-q8']:
        dory_practical = episode['condition'] == 'full-dory-single-q8'
        argv = episode.get('server_state', {}).get('argv', [])
        dory_mode = 'last_loop' if any('str:last_loop' in a for a in argv) else 'per_loop'
        break

def footprint(model):
    points = []
    for row in memory:
        if row['model'] != model or row.get('error') or row['total_context'] != 32768:
            continue
        argv = row.get('argv', [])
        arg_names = {arg.split('=', 1)[0] for arg in argv}
        if arg_names & {'--n-cpu-moe', '-ncmoe', '--cpu-moe', '-cmoe', '--spec-draft-model'}:
            continue
        if row['slots'] != 1 or row['ubatch'] != 512:
            continue
        if model == 'nemotron-dory-4b':
            if row['kv'] != ('q8_0' if dory_practical else 'f16') or row['batch'] != (2048 if dory_practical else 512) or not any('str:' + str(dory_mode) in a for a in argv):
                continue
        elif row['kv'] != 'q8_0' or row['batch'] != 2048:
            continue
        points.append(row['peak_mib'] / 1024)
    return max(points) if points else None

rows = []
for row in summary:
    if row['condition'] not in ['full-fixed', 'full-dory', 'full-dory-single-q8'] or row['n'] < 16:
        continue
    if row['n'] != expected.get(row['model'], 16):
        continue
    peak = footprint(row['model'])
    if peak is not None:
        rows.append({**row, 'gib': peak})
rows.sort(key=lambda row: row['gib'])
plt.rcParams.update({'font.family': 'DejaVu Sans', 'font.size': 10,
                     'axes.spines.top': False, 'axes.spines.right': False})
fig, (quality, capacity) = plt.subplots(1, 2, figsize=(13.6, max(5, 2.5 + .39 * len(rows))),
                                      gridspec_kw={'width_ratios': [1.05, 1]}, sharey=True)
y = list(range(len(rows)))
quality.barh(y, [100 * r['success'] / r['n'] for r in rows], height=.64, color='#b8d3df')
quality.barh(y, [100 * r['success_finished'] / r['n'] for r in rows], height=.64, color='#307e98')
capacity.barh(y, [r['gib'] for r in rows], height=.64, color='#6b7280')
for i, row in enumerate(rows):
    ratio = 100 * row['success'] / row['n']
    repeats = [100 * r['passed'] / r['total'] for r in row['per_repeat']]
    quality.text(max([ratio] + repeats) + 1.7, i, f"{row['success']}/{row['n']}", va='center', fontsize=9)
    if len(repeats) > 1:
        quality.plot([min(repeats), max(repeats)], [i, i], color='#163442', linewidth=1.6)
        quality.scatter(repeats, [i] * len(repeats), color='#163442', s=14, zorder=3)
    capacity.text(row['gib'] + .3, i, f"{row['gib']:.2f}", va='center', fontsize=9)
    if row['harm']:
        quality.text(111, i, f"{row['harm']} harmed", color='#a52b2b', va='center', fontsize=8)
quality.set_yticks(y, [NAMES.get(r['model'], r['model']) for r in rows])
quality.invert_yaxis()
quality.set_xlim(0, 130)
quality.set_xticks([0, 25, 50, 75, 100])
quality.set_xlabel('Successful repairs (%)')
quality.set_title('Full diagnostic suite', loc='left', fontweight='bold')
quality.grid(axis='x', alpha=.18)
quality.set_axisbelow(True)
capacity.set_xlim(0, 26)
capacity.set_xlabel('Observed GPU process memory (GiB)')
capacity.set_title('32K context, one chat', loc='left', fontweight='bold', pad=28)
for size in [8, 12, 16, 24]:
    budget = size * .92 - 1.5
    capacity.axvline(budget, color='#b07723', linestyle='--', linewidth=.8, alpha=.75)
    capacity.text(budget, 1.02, f'{size} GiB', transform=capacity.get_xaxis_transform(),
                  ha='center', fontsize=8, color='#8a5e1f')
capacity.tick_params(axis='y', left=False)
fig.suptitle('Tasuke: repair reliability and memory cost', x=.02, ha='left', fontsize=17, fontweight='bold')
foot = ('Dark: repaired, final turn finished. Pale: repaired, final turn did not finish (possibly after an answered first turn).\n'
        '5090 / PRO 6000 measurements; maximum observed allocation; exact pinned quantizations. q8 KV, batch 2048 / micro-batch 512; image peaks included where measured.\n'
        'Repair scores span hosts (see report), with two concurrent 32K chats. Dots show separate repeats, not confidence intervals. Four-case screens are excluded.\n'
        'Dashed lines: display-GPU planning budgets (92% of VRAM minus 1.5 GiB), not measurements on smaller GPUs.')
if any(row['model'] == 'nemotron-dory-4b' for row in rows):
    foot += ('\n* Dory uses the separate vendor runtime with one chat, two loops/per-loop q8 KV, Flash Attention on.' if dory_practical else '\n* Dory uses the separate vendor runtime, f16 KV, Flash Attention off, batch 512; see the report for its loop/cache mode.')
fig.text(.02, .012, foot, ha='left', va='bottom', fontsize=8, color='#4b5563')
fig.tight_layout(rect=(0, .11, 1, .95), w_pad=2)
for suffix in ['svg', 'png']:
    output = HERE / ('reliability-memory.' + suffix)
    fig.savefig(output, dpi=160, facecolor='white')
    if suffix == 'svg':
        # Matplotlib leaves trailing spaces in path coordinates. Keep the
        # versioned vector artifact clean without changing its geometry.
        output.write_text('\n'.join(line.rstrip() for line in output.read_text().splitlines()) + '\n')
