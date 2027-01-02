import hashlib, pathlib, sys
p = pathlib.Path(sys.argv[1])
runtime = (p/'runtime-id.txt').read_text().strip()
origin = (p/'build-origin-id.txt').read_text().strip()
main = 'ede121c1cacdee1efe1e1bd3c3125ccce3535f60'
pr600 = 'a8c13206c55c293cf244c5cdee22a4c1e914e0e3'
paths = []
for variant, rev in [('main',main),('pr600',pr600),('successor',origin)]:
    for name in ('aizome','libaizome_comp_core.so','libaizome_comp_logic.so'):
        paths.append((rev,f'{variant}/{name}',p/f'compare-{variant}'/name))
paths.append((main,'shared-client/sidestep_client',p/'compare-main/examples/sidestep_client'))
drivers = list((p/'driver-target/release/build/aizome-comp').glob('*/out/protocols-*'))
drivers = [f for f in drivers if f.is_file() and f.suffix != '.d']
if len(drivers)!=1: raise RuntimeError(f'expected exactly one protocol driver: {drivers}')
paths.append((origin,'shared-driver/protocols',drivers[0]))
for name in ('libaizome_comp_core.so','libaizome_comp_logic.so'):
    paths.append((origin,f'shared-driver/{name}',p/'driver-target/release'/name))
paths.append((runtime,'aizome-source-content-manifest',p/'source-aizome.sha256'))
paths.append((runtime,'git-archive-whole-repository',p/'source.tar'))
paths.append((main,'git-archive-whole-repository',pathlib.Path('/tmp/sekka-604-perf.UHAMincb/main-whole-source.tar')))
paths.append((pr600,'git-archive-whole-repository',pathlib.Path('/tmp/sekka-604-perf.UHAMincb/pr600-source.tar')))
paths.append(('e756c762deaac48052273be633d3d324e5b658f4','logical-main-snapshot-git-archive',p/'main-source.tar'))
paths.append((origin,'original-compile-source-git-archive',p/'setup-f8c5eda5/source.tar'))
print('revision\tartifact\tsha256\tbytes')
for rev,label,path in paths:
    digest = hashlib.file_digest(path.open('rb'),'sha256').hexdigest()
    print(f'{rev}\t{label}\t{digest}\t{path.stat().st_size}')
