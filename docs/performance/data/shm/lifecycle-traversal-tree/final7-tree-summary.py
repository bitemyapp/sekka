from pathlib import Path
import csv,json,statistics,re,hashlib,subprocess
p=Path('/tmp/sekka-tree-final-f533');d=p/'controlled-final-f533-20270102';groups={};samples=[]
for f in sorted(d.glob('round*-*.csv')):
 m=re.fullmatch(r'round(\d+)-(main|candidate|lookup)-(rust|system)\.csv',f.name)
 if not m:continue
 rnd,v,b=m.groups()
 for row in csv.DictReader(open(f)):
  key=(b,int(row['size']),row['mode']);value=float(row['ns_per_walk']);groups.setdefault(key,{}).setdefault(v,{})[int(rnd)]=value
  samples.append(dict(backend=b,variant=v,round=int(rnd),**row))
summary=[]
for (b,n,m),arms in sorted(groups.items()):
 row=dict(backend=b,children=n,mode=m)
 for v in ['main','candidate','lookup']:
  values=list(arms[v].values());assert len(values)==6
  row.update({f'{v}_median_ns':statistics.median(values),f'{v}_min_ns':min(values),f'{v}_max_ns':max(values)})
 for name,a,z in [('candidate_vs_main','candidate','main'),('lookup_vs_main','lookup','main'),('lookup_vs_candidate','lookup','candidate')]:row[name]=statistics.median(arms[a][i]/arms[z][i] for i in range(6))
 summary.append(row)
with open(p/'controlled-summary.tsv','w') as out:
 w=csv.DictWriter(out,fieldnames=summary[0].keys(),delimiter='\t');w.writeheader();w.writerows(summary)
def stat(f,cpu):
 vals=[int(v) for line in f.read_text().splitlines() if line.startswith(f'cpu{cpu} ') for v in line.split()[1:]]
 return sum(vals[:8]),vals[3]+vals[4]
cpu={}
for c in [5,69]:
 a,ai=stat(d/'before.proc-stat',c);z,zi=stat(d/'after.proc-stat',c);cpu[c]=dict(total_jiffies=z-a,busy_percent=100*(1-(zi-ai)/(z-a)))
clocks=[]
for f in d.glob('*.cpuinfo'):
 current=None
 for line in f.read_text().splitlines():
  if line.startswith('processor'):current=int(line.split(':')[1])
  if line.startswith('cpu MHz') and current==5:clocks.append(float(line.split(':')[1]))
result=dict(measured_observations=len(samples),samples_per_arm=6,cpu=cpu,cpu5_sampled_MHz_range=[min(clocks),max(clocks)],summary=summary)
(p/'controlled-summary.json').write_text(json.dumps(result,indent=2)+'\n')
assert len(samples)==720
assert {(r["backend"],r["children"],r["mode"]) for r in summary} == {(b,n,m) for b in ["rust","system"] for n in [0,128,512,2048] for m in ["full_light","full_state","top_state","half_state","prune"]}
print(json.dumps({"observations":len(samples),"cpu":cpu,"MHz":[min(clocks),max(clocks)],"summary":[r for r in summary if r["children"] in [128,2048] and r["mode"] in ["full_light","full_state"]]},indent=2))
