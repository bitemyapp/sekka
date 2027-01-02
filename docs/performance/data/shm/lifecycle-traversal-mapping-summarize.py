#!/usr/bin/env python3
import csv, hashlib, json, pathlib, re, statistics
P=pathlib.Path('/tmp/sekka-604-lifecycle-traversal.yqAfr4z5'); OUT=P/'mapping-evidence'
HEADER=re.compile(r'^([0-9a-f]+)-([0-9a-f]+)\s+(\S+)\s+(\S+)\s+(\S+)\s+(\d+)\s*(.*)$')
def fields(text):
    d={}
    for l in text.splitlines():
        k,sep,v=l.partition(':')
        if sep and v.strip().split() and v.strip().split()[0].isdigit(): d[k]=int(v.strip().split()[0])
    return d
def smaps(text):
    maps=[]
    for line in text.splitlines():
        m=HEADER.match(line)
        if m:
            maps.append({'path':m[7], 'permissions':m[3]})
        elif maps:
            maps[-1].update(fields(line))
    return maps
samples={(int(r['round']),r['build']):r for r in csv.DictReader((OUT/'samples.tsv').open(),delimiter='\t') if r['workload']=='shared'}
rows=[]; paths=[]; regions=[]
for trial in sorted(p for p in OUT.iterdir() if p.is_dir() and (p/'capture.json').exists()):
    meta=json.loads((trial/'capture.json').read_text())
    for role in ['server','client']:
        roll=fields((trial/f'{role}-rollup-before.txt').read_text())
        after=fields((trial/f'{role}-rollup-after.txt').read_text())
        maps=smaps((trial/f'{role}-smaps.txt').read_text())
        bypath={}
        for m in maps:
            d=bypath.setdefault(m['path'],{k:0 for k in ['Size','Pss','Rss','Anonymous','Private_Clean','Private_Dirty','Shared_Clean','Shared_Dirty']})
            for k in d: d[k]+=m.get(k,0)
        byregion={}
        for m in maps:
            if not m['path'] or m['path'].startswith('[anon:'):
                key=(m['path'],m['permissions'],m.get('Size',0))
                d=byregion.setdefault(key,{'count':0,'pss_kib':0,'anonymous_kib':0,'private_dirty_kib':0})
                d['count']+=1
                for target,source in [('pss_kib','Pss'),('anonymous_kib','Anonymous'),('private_dirty_kib','Private_Dirty')]: d[target]+=m.get(source,0)
        for (path,perms,size),data in sorted(byregion.items()):
            regions.append({'round':meta['round'],'build':meta['build'],'role':role,'pathname':path,'permissions':perms,'region_size_kib':size,**data})
        for name,data in sorted(bypath.items()):
            if data['Pss'] and ('nvidia' in name.lower() or name=='[heap]' or 'libaizome_comp_' in name):
                paths.append({'round':meta['round'],'build':meta['build'],'role':role,'pathname':name,**{k.lower()+'_kib':v for k,v in data.items()}})
        sumpss=lambda test:sum(m.get('Pss',0) for m in maps if test(m['path']))
        sample=samples[(meta['round'],meta['build'])]
        row={'round':meta['round'],'build':meta['build'],'role':role,
        'normal_sample_pss_kib':int(sample[('server' if role=='server' else 'client')+'_pss_kib']),
        'freeze_minus_sample_pss_kib':roll['Pss']-int(sample[('server' if role=='server' else 'client')+'_pss_kib']),**{k.lower()+'_kib':roll.get(k,0) for k in ['Pss','Rss','Pss_Anon','Pss_File','Pss_Shmem','Private_Clean','Private_Dirty','Shared_Clean','Shared_Dirty']},
        'smaps_pss_kib':sum(m.get('Pss',0) for m in maps),
        'core_pss_kib':sumpss(lambda n:'libaizome_comp_core.so' in n),
        'logic_pss_kib':sumpss(lambda n:'libaizome_comp_logic.so' in n),
        'heap_pss_kib':sumpss(lambda n:n=='[heap]'),
        'nvidia_named_pss_kib':sumpss(lambda n:'nvidia' in n.lower()),
        'unnamed_pss_kib':sumpss(lambda n:not n),
        'unnamed_anonymous_kib':sum(m.get('Anonymous',0) for m in maps if not m['path']),
        'rollup_pss_change_kib':after['Pss']-roll['Pss']}
        def ordinary_file(m):
            n=m['path']
            return n.startswith('/') and not n.startswith(('/dev/','/memfd:','/SYSV')) and 'nvidia' not in n.lower()
        for mode,flag in [('private','p'),('shared','s')]:
            group=[m for m in maps if ordinary_file(m) and m['permissions'].endswith(flag)]
            for field in ['Pss','Anonymous','Private_Clean','Private_Dirty','Shared_Clean','Shared_Dirty']:
                row[f'file_{mode}_vma_{field.lower()}_kib']=sum(m.get(field,0) for m in group)
        row['device_vma_pss_kib']=sum(m.get('Pss',0) for m in maps if m['path'].startswith('/dev/') and not m['path'].startswith('/dev/shm/'))
        if not all(roll[k]==after[k] for k in ['Pss','Pss_Anon','Pss_File','Pss_Shmem']): raise RuntimeError((trial,role,roll,after))
        rows.append(row)
if len(rows)!=36: raise RuntimeError(len(rows))
expected={(round_no,build,role) for round_no in range(1,7) for build in ['main','pr600','successor'] for role in ['server','client']}
if {(r['round'],r['build'],r['role']) for r in rows}!=expected: raise RuntimeError('unbalanced capture identities')
for name,data in [('lifecycle-traversal-mappings.tsv',rows),('lifecycle-traversal-mapping-paths.tsv',paths),('lifecycle-traversal-mapping-regions.tsv',regions)]:
    with (OUT/name).open('w') as f:
        w=csv.DictWriter(f,fieldnames=data[0].keys(),delimiter='\t',lineterminator='\n');w.writeheader();w.writerows(data)
summary={}
for build in ['main','pr600','successor']:
    summary[build]={}
    for role in ['server','client']:
        data=[r for r in rows if r['build']==build and r['role']==role]
        summary[build][role]={k:{'median':statistics.median([r[k] for r in data]),'min':min(r[k] for r in data),'max':max(r[k] for r in data)} for k in data[0] if k.endswith('_kib')}
    pairs={r['round']:r['pss_kib'] for r in rows if r['build']==build and r['role']=='server'}
    for r in rows:
        if r['build']==build and r['role']=='client': pairs[r['round']]+=r['pss_kib']
    summary[build]['combined_pss_kib']={'median':statistics.median(pairs.values()),'min':min(pairs.values()),'max':max(pairs.values())}
(OUT/'summary.json').write_text(json.dumps(summary,indent=2)+'\n')
manifest=[]
for trial in sorted(p for p in OUT.iterdir() if p.is_dir() and (p/'capture.json').exists()):
    for path in sorted(trial.iterdir()):
        if not path.is_file(): continue
        manifest.append({'artifact':str(path.relative_to(OUT)),'sha256':hashlib.sha256(path.read_bytes()).hexdigest(),'bytes':path.stat().st_size})
with (OUT/'raw-capture-sha256.tsv').open('w') as f:
    w=csv.DictWriter(f,fieldnames=['artifact','sha256','bytes'],delimiter='\t',lineterminator='\n');w.writeheader();w.writerows(manifest)
print(json.dumps(summary,indent=2))
