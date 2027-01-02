#!/usr/bin/env python3
"""Scratch-only matched post-workload smaps snapshots; run under lock-measure."""
import datetime, hashlib, json, os, pathlib, signal, subprocess, time
P = pathlib.Path('/tmp/sekka-604-lifetime-cleanup.opInFxGP')
D = pathlib.Path('/tmp/sekka-604-lifetime-mappings.B7wFi9DO')
OUT = D / 'evidence'
TARGET = D / 'driver-target' / 'release'
DRIVERS = [p for p in (TARGET / 'build' / 'aizome-comp').glob('*/out/protocols-*') if p.is_file() and os.access(p, os.X_OK) and p.suffix != '.d']
if len(DRIVERS) != 1: raise RuntimeError(('driver count', DRIVERS))
DRIVER = DRIVERS[0]
ORDERS = [('main','pr600','successor'),('pr600','successor','main'),('successor','main','pr600'),('successor','pr600','main'),('pr600','main','successor'),('main','successor','pr600')]
ARTIFACTS = [P / f'compare-{b}' / f for b in ('main','pr600','successor') for f in ('aizome','libaizome_comp_core.so','libaizome_comp_logic.so')] + [P / 'compare-main' / 'examples' / 'sidestep_client', DRIVER, TARGET / 'libaizome_comp_core.so', TARGET / 'libaizome_comp_logic.so']
def sha(p):
    h = hashlib.sha256()
    with p.open('rb') as f:
        while chunk := f.read(1024 * 1024): h.update(chunk)
    return h.hexdigest()
def hashes(): return {str(p): {'sha256': sha(p), 'bytes': p.stat().st_size} for p in ARTIFACTS}
def utc(): return datetime.datetime.now(datetime.timezone.utc).isoformat()
def stopped(pid):
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        tasks = list(pathlib.Path(f'/proc/{pid}/task').glob('*/status'))
        states = {p.parent.name: next(l for l in p.read_text().splitlines() if l.startswith('State:')).split()[1] for p in tasks}
        if states and all(state in ('T','t') for state in states.values()): return states
        time.sleep(.001)
    raise RuntimeError(f'{pid} did not stop')
def resume(pid):
    if pid:
        try: os.kill(pid, signal.SIGCONT)
        except ProcessLookupError: pass
before = hashes()
(OUT/'artifacts-before.json').write_text(json.dumps(before, indent=2)+'\n')
(OUT/'started-utc.txt').write_text(utc()+'\n')
(OUT/'cpu-before.txt').write_text(pathlib.Path('/proc/stat').read_text())
with (OUT/'samples.tsv').open('w') as samples:
    samples.write('round\trenderer\tbuild\tworkload\twall_us\tframes\tserver_us\tclient_us\tserver_pss_kib\tclient_pss_kib\tserver_shmem_kib\tclient_shmem_kib\treleases\n')
    for round_no, order in enumerate(ORDERS, 1):
        for build in order:
            tag = f'{round_no}-{build}'
            trial = OUT / tag
            trial.mkdir()
            env = os.environ.copy()
            env.update(SHM_BENCH_CAPTURE='1', SHM_BENCH_RENDERER='gles', SHM_BENCH_EXE=str(P/f'compare-{build}'/'aizome'), SHM_BENCH_CLIENT=str(P/'compare-main'/'examples'/'sidestep_client'), DBUS_SESSION_BUS_ADDRESS='unix:path=/dev/null', LD_LIBRARY_PATH=f'{TARGET}:{TARGET}/deps:'+env.get('LD_LIBRARY_PATH',''))
            env.pop('WAYLAND_DEBUG',None)
            server = client = None
            proc = None
            captured = False
            started = utc()
            try:
                with (trial/'driver.log').open('w') as log:
                    proc = subprocess.Popen([str(DRIVER),'--ignored','--exact','shm_bench::process_costs','--nocapture'], cwd=D/'source', env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
                    for line in proc.stdout:
                        log.write(line)
                        log.flush()
                        if line.startswith('sample\t'):
                            samples.write(f'{round_no}\tgles\t{build}\t'+line.removeprefix('sample\t'))
                            samples.flush()
                        if line.startswith('capture\t'):
                            _, server, client = line.split()
                            server, client = int(server), int(client)
                            client_states = stopped(client)
                            os.kill(server, signal.SIGSTOP)
                            server_states = stopped(server)
                            held = utc()
                            for role,pid in [('server',server),('client',client)]:
                                (trial/f'{role}-exe.txt').write_text(os.readlink(f'/proc/{pid}/exe')+'\n')
                                (trial/f'{role}-cmdline.bin').write_bytes(pathlib.Path(f'/proc/{pid}/cmdline').read_bytes())
                                for source,suffix in [('smaps_rollup','rollup-before'),('maps','maps'),('smaps','smaps'),('smaps_rollup','rollup-after')]:
                                    (trial/f'{role}-{suffix}.txt').write_bytes(pathlib.Path(f'/proc/{pid}/{source}').read_bytes())
                            (trial/'capture.json').write_text(json.dumps({'round':round_no,'build':build,'renderer':'gles','started_utc':started,'held_utc':held,'captured_utc':utc(),'server_pid':server,'client_pid':client,'driver':str(DRIVER),'cpu_affinity':sorted(os.sched_getaffinity(0)), 'stopped_thread_states':{'server':server_states,'client':client_states}},indent=2)+'\n')
                            captured = True
                            resume(server)
                            resume(client)
                    code = proc.wait(timeout=15)
                    if code != 0 or not captured: raise RuntimeError((tag,code,captured))
            finally:
                resume(server)
                resume(client)
                if proc and proc.poll() is None:
                    proc.terminate()
                    try: proc.wait(timeout=10)
                    except subprocess.TimeoutExpired: proc.kill(); proc.wait()
            print('captured',tag,flush=True)
after = hashes()
(OUT/'artifacts-after.json').write_text(json.dumps(after,indent=2)+'\n')
if before != after: raise RuntimeError('artifacts changed')
(OUT/'cpu-after.txt').write_text(pathlib.Path('/proc/stat').read_text())
(OUT/'finished-utc.txt').write_text(utc()+'\n')
print('all 18 matched captures complete; selected artifact hashes unchanged',flush=True)
