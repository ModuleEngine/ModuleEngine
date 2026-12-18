"""One bounded method SHORT. No natural-series or root-cause acceptance claim."""
import argparse,hashlib,json,os,pathlib,shutil,subprocess,time
from phase_exact import exact_pass
p=argparse.ArgumentParser();p.add_argument('--scenario',choices=['native','lifecycle'],required=True);a=p.parse_args()
out=pathlib.Path('outputs/phase-short');out.mkdir(parents=True,exist_ok=True);records=[]
def run(label,cmd,env=None):
 start=time.monotonic_ns()
 with (out/(label+'.stdout.log')).open('w') as stdout,(out/(label+'.stderr.log')).open('w') as stderr:
  r=subprocess.run(cmd,stdout=stdout,stderr=stderr,env=env,timeout=1800)
 row=dict(label=label,command=cmd,exit=r.returncode,start_ns=start,end_ns=time.monotonic_ns());records.append(row);(out/'commands.json').write_text(json.dumps(records,indent=2));return r.returncode
build=['cargo','test','--offline','--locked','--no-run','-p','module-engine-editor','-p','module-engine-script','--features','module-engine-editor/verification','--config','profile.test.debug=0','--config','target.x86_64-unknown-linux-gnu.rustflags=["-C","link-arg=-fuse-ld=lld"]','--message-format=json']
if a.scenario=='native':build.append('--release')
assert run('build',build)==0
rows=[json.loads(x) for x in (out/'build.stdout.log').read_text().splitlines() if x.startswith('{')];executables={}
for name in ['module-engine-editor','module_engine_script']:
 chosen=[r for r in rows if r.get('reason')=='compiler-artifact' and r.get('executable') and r['profile']['test'] and r['target']['name']==name];assert len(chosen)==1;executables[name]=chosen[0]['executable']
issues=[]
def exact(label,exe,test,ignored=False,env=None):
 cmd=[exe,test,'--exact','--nocapture','--test-threads=1']+(['--ignored'] if ignored else [])
 code=run(label,cmd,env);stdout=(out/(label+'.stdout.log')).read_text();stderr=(out/(label+'.stderr.log')).read_text();valid=exact_pass(code,stdout,stderr)
 if not valid:issues.append(label+' missing actual pass (failure, skip or setup)')
script=executables['module_engine_script'];editor=executables['module-engine-editor']
exact('atomic',script,'phase_memory::tests::atomic_memory_preserves_partial_overflow_and_identity')
exact('method',script,'phase_memory::tests::observation_smoke_and_overhead',True)
exact('kill240',script,'phase_memory::tests::failure_and_kill_controls',True)
exact('policy',editor,'game_worker_verification::tests::progress_wait_preserves_ready_fault_and_restart_boundaries')
exact('canonical-source',script,'freshness::tests::seal_accepts_canonical_diagnostic_inputs_and_rejects_replacement')
if issues:
 (out/'report.json').write_text(json.dumps(dict(scenario=a.scenario,issues=issues,commands=records,scope='method gate failed; natural fixture series not executed'),indent=2))
 for name,original in executables.items():shutil.copyfile(original,out/(name+'.test'))
 raise SystemExit(1)
for heartbeat in ['0','1']:
 env=os.environ.copy();directory=out/('trace-'+heartbeat);env.update(MODULE_ENGINE_PHASE_MODE='memory',MODULE_ENGINE_PHASE_HEARTBEAT=heartbeat,MODULE_ENGINE_PHASE_OUTPUT=str(directory.resolve()))
 if a.scenario=='native':
  # Same EXE and explicit order, but prewarmed method SHORT, not original cold-native acceptance.
  exact('reuse-'+heartbeat,editor,'game_ui::tests::scene_and_game_reuse_code_after_stop_with_independent_initial_state_and_workers',ignored=True,env=env)
  test='game_ui::tests::interactive_game_ui_keeps_drawing_and_applying_rust_during_slow_ticks';ignored=True
 else:test='game_worker_verification::tests::worker_slow_custom_client_stays_nonblocking_and_preserves_edges_lifecycle';ignored=False
 exact('scenario-'+heartbeat,editor,test,ignored,env)
 exact('fault240-'+heartbeat,editor,'game_worker_verification::tests::worker_fault_latches_without_retry_until_explicit_restart',env=env)
 for trace in directory.glob('phase-*.json'):
  if run('receipt-'+trace.stem+'-'+heartbeat,['python','.github/diagnostics/phase_receipt.py',str(trace)]):issues.append(str(trace)+' incomplete evidence')
 if not list(directory.glob('phase-*.json')):issues.append('no actual owned phase evidence '+heartbeat)
# Preserve exact harnesses only after every case; never bulk copy between calls.
retained=[]
for name,original in executables.items():
 path=pathlib.Path(original);h=hashlib.sha256(path.read_bytes()).hexdigest();target=out/(name+'.test');shutil.copyfile(path,target);assert hashlib.sha256(target.read_bytes()).hexdigest()==h;retained.append(dict(original=original,retained=str(target),sha256=h))
(out/'retained.json').write_text(json.dumps(retained,indent=2));(out/'report.json').write_text(json.dumps(dict(scenario=a.scenario,issues=issues,commands=records,scope='prewarmed SHORT, native Release or debug lifecycle, no full original Nextest prefix; not product acceptance/cause'),indent=2));raise SystemExit(bool(issues))
