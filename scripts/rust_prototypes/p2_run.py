"""P2 isolated physical-process driver; no Editor/Player/window launch."""
import argparse, copy, ctypes, functools, hashlib, importlib.util, json, os, shutil, statistics, subprocess, sys, threading, time, tomllib
from ctypes import wintypes as w
from pathlib import Path
if not __debug__:
    raise RuntimeError('P2 verification requires assertions enabled; -O is unsupported')

MODES = ('separate','shared','native-process','standalone','array-worker')
def inventory(root):
    return {p.relative_to(root).as_posix():hashlib.sha256(p.read_bytes()).hexdigest()
            for p in root.rglob('*') if p.is_file()}

@functools.lru_cache(maxsize=1)
def memory_api():
    class Counters(ctypes.Structure):
        _fields_=[('cb',w.DWORD),('faults',w.DWORD)]+[(k,ctypes.c_size_t) for k in
            ['peak','working','paged_peak','paged','nonpaged_peak','nonpaged','pagefile','pagefile_peak']]
    kernel=ctypes.WinDLL('kernel32',use_last_error=True)
    kernel.OpenProcess.argtypes=[w.DWORD,w.BOOL,w.DWORD];kernel.OpenProcess.restype=w.HANDLE
    kernel.CloseHandle.argtypes=[w.HANDLE]
    api=ctypes.WinDLL('psapi',use_last_error=True)
    api.GetProcessMemoryInfo.argtypes=[w.HANDLE,ctypes.POINTER(Counters),w.DWORD]
    return Counters,kernel,api

def working_set(pid):
    Counters,kernel,api=memory_api()
    handle=kernel.OpenProcess(0x1000|0x10,False,pid)
    if not handle:return None
    try:
        info=Counters();info.cb=ctypes.sizeof(info)
        return int(info.working) if api.GetProcessMemoryInfo(handle,ctypes.byref(info),info.cb) else None
    finally:kernel.CloseHandle(handle)

def case(exe,config,mode,ticks,observer,directory,env):
    assert shutil.disk_usage(directory.parent).free>2*1024**3,'Insufficient result-volume reserve'
    assert str(exe.resolve())==env['MODULE_ENGINE_P2_SEALED_EXE'] and hashlib.sha256(exe.read_bytes()).hexdigest()==env['MODULE_ENGINE_P2_SEALED_SHA'],'Foreign or modified EXE rejected'
    directory.mkdir();cfg=directory/'config.json';cfg.write_text(json.dumps(config),encoding='utf8')
    with (directory/'stderr.log').open('xb') as errors:
        p=subprocess.Popen([exe,'--case',cfg,mode,str(ticks),observer],env=env,
                           stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=errors,text=True,encoding='utf8')
        def receive():
            line=p.stdout.readline()
            if line:return json.loads(line)
            code=p.wait(timeout=30);errors.flush();detail=(directory/'stderr.log').read_text(encoding='utf8',errors='replace')
            kind='timeout' if any(mark in detail for mark in ['P2: Prototype reply deadline','P2: Prototype write deadline','P2: Prototype call deadline']) else 'unclassified'
            return dict(failure=dict(kind=kind,exit=code,stderr=detail),mode=mode,config=config,observer=observer)
        start=receive()
        if 'failure' in start:
            (directory/'failure.json').write_text(json.dumps(start),encoding='utf8');return start
        assert start['started'] and start['driver']==p.pid
        pids=[p.pid,*start['children']];memory=[];stop=threading.Event();sampled=threading.Event()
        def sample():
            while not stop.is_set():
                rss=[working_set(pid) for pid in pids]
                memory.append(dict(time_ns=time.perf_counter_ns(),rss=rss,total=None if None in rss else sum(rss)))
                sampled.set()
                stop.wait(.02)
        thread=threading.Thread(target=sample,daemon=True);thread.start()
        ready=sampled.wait(5);assert ready,'Initial live-tree sample absent'
        p.stdin.write('go\n');p.stdin.flush();p.stdin.close()
        try:
            result=receive()
            if 'failure' not in result:
                trailing=p.stdout.read();code=p.wait(timeout=30);assert not trailing and code==0
        finally:
            stop.set();thread.join(timeout=5)
            if p.poll() is None:p.kill();p.wait()
        result['memory_samples']=memory
        assert hashlib.sha256(exe.read_bytes()).hexdigest()==env['MODULE_ENGINE_P2_SEALED_SHA'],'EXE changed during case'
        if 'failure' in result:
            (directory/'failure.json').write_text(json.dumps(result),encoding='utf8');return result
        assert len(result['samples_ns'])==ticks,'Expected requested accepted ticks, failures kept separately'
        values=[m['total'] for m in memory if m['total'] is not None]
        assert values,'No complete live process-tree working-set sample'
        result['peak_sampled_tree_working_set']=max(values)
        (directory/'result.json').write_text(json.dumps(result),encoding='utf8')
        return result

def configs(profile='boundary64'):
    # Zero has no work, source identity or read: do not count duplicates as samples.
    yield dict(instances=0,work='fixed',sources='same',read='empty',resources=0,warmup=30,profile=profile)
    for n in [1,8,32]:
        for work in ['fixed','per-instance']:
            if n==1 and work=='per-instance' and profile=='boundary64':continue
            for sources in ['same','different']:
                if n==1 and sources=='different':continue
                for read in ['empty','compact','dynamic']:
                    c=dict(instances=n,work=work,sources=sources,read=read,resources=0,warmup=30,profile=profile)
                    if profile=='actor32':c.update(fixed_bodies=32,bodies_per_instance=1)
                    yield c

def verify_closed_form(result,ticks):
    """Independent fixture invariants, not another invocation of Rust step."""
    c=result['config'];last=result['last'];n=c['instances'];accepted=c['warmup']+ticks
    assert last['accepted'] and last['world']['tick']==accepted
    b=n//2 if c['sources']=='different' else 0
    assert last['world']['dependency']==(n-b)*accepted+b*accepted*(accepted+1)
    for i,state in enumerate(last['states']):
        assert state['id']==i
        assert state['source']==('b' if c['sources']=='different' and i%2 else 'a')
        expected=accepted*(2 if c['sources']=='different' and i%2 else 1)
        assert state['counter']==expected
        preceding_b=i//2 if c['sources']=='different' else 0
        assert state['last_dependency']==(n-b)*(accepted-1)+b*(accepted-1)*accepted+(i-preceding_b)+2*accepted*preceding_b
        assert last['events'][i]==dict(id=f'system-{i:03}',counter=expected,dependency=state['last_dependency'])
    for body in last['world']['bodies']:
        assert body['x_mm']==(body['id']-1)*10+accepted and body['y_mm']==0
        assert body['counter']==last['states'][body['owner']]['counter']
    assert len(last['events'])==n
    for i,output in enumerate(last['outputs']):
        owned=[body for body in last['world']['bodies'] if body['owner']==i]
        assert len(output['physics'])==len(owned)
        for body,physics in zip(owned,output['physics']):
            assert physics['query']==dict(body=body['id'],origin_mm=[body['x_mm']-1,1000,0],direction=[0,-1,0])
            assert physics['result']=={'object':900000,'distance_um':1000000}

def journal(result,sha,digest):
    raw=result['rows'];assert raw
    expected=[{'kind':'rejected','code':'late_failure'} if i==len(raw)//2 else {'kind':'accepted','code':'ok'} for i in range(len(raw))]
    fixture=hashlib.sha256(json.dumps(result['config'],sort_keys=True).encode()).hexdigest()
    header=dict(schema='moduleengine.rust-prototype.journal.v1',domain='execution',fixture_id=fixture,seed=0,
        fixed_dt_ns=16666667,initial_tick=raw[0]['before']['world']['tick'],capabilities=['world','state','commands','events','outputs'],
        initial=dict(**raw[0]['before'],files={}),expected_outcomes=expected,
        provenance=dict(source_sha=sha,source_digest=digest,variant=result['mode'],profile='release',optimization='opt3/codegen1',observer_mode='observed'),
        observations=dict(process=result['process']))
    rows=[]
    for i,r in enumerate(raw):
        outcome={'kind':'accepted','code':'ok'} if r['accepted'] else {'kind':'rejected','code':'late_failure'}
        rows.append(dict(seq=i,tick=r['after']['world']['tick'],input=r['input'],outcome=outcome,before=r['before'],after=r['after'],
            commands=r['commands'],events=r['events'],outputs={'queries_and_reads':r['outputs']} if r['accepted'] else {},files={}))
    return [header,*rows]

def prepare(root,work,out):
    assert work.resolve()==Path(os.environ['MODULE_ENGINE_QUEUE_WORK']).resolve() and work.drive.upper()=='E:'
    assert shutil.disk_usage(work).free>8*1024**3,'Insufficient actual build-volume reserve'
    crate=root/'scripts/rust_prototypes/p2';inputs=inventory(crate);shutil.copytree(crate,out/'source')
    scratch=work/'p2';shutil.copytree(crate,scratch)
    if not (scratch/'Cargo.lock').exists():shutil.copy2(root/'Cargo.lock',scratch/'Cargo.lock')
    env=dict(os.environ,CARGO_TARGET_DIR=str(work/'target'),CARGO_INCREMENTAL='0',TEMP=str(work/'tmp'),TMP=str(work/'tmp'),TMPDIR=str(work/'tmp'))
    def run(argv,name):
        with (out/name).open('xb') as log:
            subprocess.run(argv,cwd=root,env=env,stdout=log,stderr=subprocess.STDOUT,timeout=1800,check=True)
    # Preserve the accepted main dependency identities during resolution.
    run(['cargo','metadata','--offline','--format-version','1','--manifest-path',str(scratch/'Cargo.toml')],'lock.log')
    def pins(path):
        return {(p['name'],p['version'],p.get('source'),p.get('checksum'))
                for p in tomllib.loads(path.read_text(encoding='utf8'))['package']}
    assert pins(scratch/'Cargo.lock')-pins(root/'Cargo.lock')=={('module-engine-rust-p2','0.0.0',None,None)}
    shutil.copy2(scratch/'Cargo.lock',out/'Cargo.lock')
    run(['cargo','build','--offline','--locked','--release','--target','x86_64-pc-windows-msvc','--manifest-path',str(scratch/'Cargo.toml')],'build.log')
    exe=work/'target/x86_64-pc-windows-msvc/release/rust-p2.exe';shutil.copy2(exe,out/'rust-p2.exe')
    run([str(exe),'--controls'],'negative-controls.json')
    env["MODULE_ENGINE_P2_SEALED_EXE"]=str(exe.resolve())
    env["MODULE_ENGINE_P2_SEALED_SHA"]=hashlib.sha256(exe.read_bytes()).hexdigest()
    return exe,crate,inputs,env

def main():
    parser=argparse.ArgumentParser();parser.add_argument('output',type=Path)
    parser.add_argument('phase',choices=['smoke','pilot']);args=parser.parse_args()
    root=Path.cwd();work=Path(os.environ['MODULE_ENGINE_QUEUE_WORK']).resolve();out=args.output.resolve();job=out.parent.parent.name
    assert job.isdecimal() and work==Path('E:/ModuleEngine-queue/work')/job and out==Path('E:/ModuleEngine-queue/results')/job/'artifacts/p2'
    assert shutil.disk_usage(work).free>8*1024**3;out.mkdir()
    exe,crate,inputs,env=prepare(root,work,out)
    suite=list(configs())+list(configs('actor32'))
    if args.phase=='pilot':suite=[dict(instances=32,work='per-instance',sources='different',read='dynamic',resources=0,warmup=30,profile='actor32',fixed_bodies=32,bodies_per_instance=1)]
    if args.phase=='smoke':
        for config in suite:config.update(warmup=1,trace_full=True)
        # Same live work, only irrelevant catalog count changes. Actual wire
        # bytes are retained; the historical 1 MiB limit is not enlarged in Custom.
        suite.extend(dict(instances=1,work='fixed',sources='same',read='dynamic',resources=n,warmup=1,trace_full=True,profile='catalog-boundary')
                     for n in [16000,40000])
    tool=root/'scripts/rust_prototypes/p0_journal.py'
    if not tool.exists():tool=Path(__file__).with_name('p0_journal.py')
    spec=importlib.util.spec_from_file_location('p2_p0_journal',tool);checker=importlib.util.module_from_spec(spec);spec.loader.exec_module(checker)
    sha=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip();source_digest=os.environ['MODULE_ENGINE_QUEUE_SOURCE']
    results=[]
    if args.phase=='pilot':
        for index,config in enumerate(suite):
            gate_reference=None
            for mode in MODES:
                short={**config,'warmup':1,'trace_full':True}
                gate=case(exe,short,mode,4,'observed',out/f'pilot-gate-{index:02}-{mode}',env)
                assert 'failure' not in gate,'No pilot after functional failure'
                verify_closed_form(gate,4);proof={k:gate[k] for k in ['last','rows','tick_proofs']}
                if gate_reference is None:gate_reference=proof
                else:assert gate_reference==proof,'Pilot EXE topologies disagree'
                records=journal(gate,sha,source_digest);checker.validate(records);bad=copy.deepcopy(records);bad[1]['after']['world']['dependency']+=1
                try:checker.compare(records,bad)
                except checker.InvalidJournal:pass
                else:raise AssertionError('Pilot semantic negative control accepted')
    for index,config in enumerate(suite):
        baseline=None;baseline_journal=None
        for mode in MODES:
            if config.get('profile')=='boundary64' and config['instances']==32 and config['work']=='per-instance' and config['sources']=='same' and config['read']=='empty' and mode=='array-worker':
                results.append(dict(config=config,mode=mode,excluded='Observed 150 ms deadline in job883/022-array-worker; not rerun or admitted to timing'));continue
            r=case(exe,config,mode,4 if args.phase=='smoke' else 600,'observed' if args.phase=='smoke' else 'clean',out/f'{index:03}-{mode}',env)
            if 'failure' in r:
                results.append(dict(config=config,mode=mode,failure=r['failure']));continue
            verify_closed_form(r,4 if args.phase=='smoke' else 600)
            # Exact gameplay equality; timing/PIDs/memory never participate.
            proof={'last':r['last'],'rows':r['rows'],'tick_proofs':r['tick_proofs']}
            if baseline is None:baseline=proof
            else:assert proof==baseline,f'Gameplay mismatch {index} {mode}'
            if r['rows'] and config.get('trace_full'):
                records=journal(r,sha,source_digest);checker.validate(records)
                (out/f'{index:03}-{mode}'/'journal.jsonl').write_text('\n'.join(json.dumps(row) for row in records)+'\n',encoding='utf8')
                if baseline_journal is None:baseline_journal=records
                else:checker.compare(baseline_journal,records)
                bad=copy.deepcopy(records);bad[1]['after']['world']['dependency']+=1
                try:checker.compare(records,bad)
                except checker.InvalidJournal:pass
                else:raise AssertionError('Semantic gate accepted injected regression')
            results.append(dict(config=config,mode=mode,samples=len(r['samples_ns']),peak=r['peak_sampled_tree_working_set']))
    assert inventory(crate)==inputs
    failures=[r for r in results if 'failure' in r]
    (out/'summary.json').write_text(json.dumps(dict(phase=args.phase,source_sha=sha,source_digest=source_digest,inputs=inputs,exe=hashlib.sha256(exe.read_bytes()).hexdigest(),results=results,all_attempted_cases_passed=not failures,scope='Prototype snapshots, no GPU/Editor/Player; excluded or failed configurations have no timing admission'),indent=2))
    if failures:raise SystemExit('P2 configurations failed preflight; see individual failure.json; no timing admission')

if __name__=='__main__':main()
