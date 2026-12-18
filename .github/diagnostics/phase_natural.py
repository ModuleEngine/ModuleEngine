"""Finite natural observer experiment; failures and missing evidence never become acceptance."""
import argparse,json,os,pathlib,subprocess,sys,time,hashlib,shutil,signal,xml.etree.ElementTree as ET
from phase_exact import exact_pass
def bounded(command, env, stdout, stderr, timeout):
 process=subprocess.Popen(command,env=env,stdout=stdout,stderr=stderr,start_new_session=True)
 try:return process.wait(timeout=timeout)
 except subprocess.TimeoutExpired:
  # The launcher owns this exact newly-created process group; no PID-directory scan.
  try:os.killpg(process.pid,signal.SIGTERM)
  except ProcessLookupError:pass
  try:process.wait(timeout=5)
  except subprocess.TimeoutExpired:
   try:os.killpg(process.pid,signal.SIGKILL)
   except ProcessLookupError:pass
   process.wait(timeout=5)
  raise

def hash_file(file):
 h=hashlib.sha256()
 with file.open('rb') as stream:
  for block in iter(lambda:stream.read(1024*1024),b''):h.update(block)
 return h.hexdigest()

p=argparse.ArgumentParser();p.add_argument('--scenario',choices=['native','workspace'],required=True);p.add_argument('--variant',choices=['off','on'],required=True);a=p.parse_args();out=pathlib.Path('outputs/phase-natural');out.mkdir(parents=True,exist_ok=True)
case=('game_ui::tests::interactive_game_ui_keeps_drawing_and_applying_rust_during_slow_ticks' if a.scenario=='native' else 'game_worker_verification::tests::worker_slow_custom_client_stays_nonblocking_and_preserves_edges_lifecycle')
env=os.environ.copy();env.update(MODULE_ENGINE_PHASE_CAPTURE='1',MODULE_ENGINE_PHASE_CASE_FILTER=case,MODULE_ENGINE_PHASE_MODE='memory' if a.variant=='on' else 'off',MODULE_ENGINE_PHASE_HEARTBEAT='0',MODULE_ENGINE_PHASE_OUTPUT=str((out/'trace').resolve()))
env.pop('MODULE_ENGINE_PHASE_FD',None);env.pop('MODULE_ENGINE_PHASE_NONCE',None)
command=([sys.executable,'scripts/verify.py','--profile','native','--require-capabilities','--timeout','1800'] if a.scenario=='native' else [sys.executable,'scripts/ci_workspace_tests.py','--nextest'])
receipt=dict(command=command,scenario=a.scenario,variant=a.variant,source=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip(),start_ns=time.monotonic_ns(),target=case,heartbeat=0,setup_failure=None)
try:
 with (out/'original.stdout.log').open('w') as stdout,(out/'original.stderr.log').open('w') as stderr:code=bounded(command,env,stdout,stderr,4500)
 receipt['exit']=code
except subprocess.TimeoutExpired:receipt.update(exit=None,setup_failure='original command exceeded bounded4500s; not Script150outcome')
finally:
 receipt['end_ns']=time.monotonic_ns();(out/'command.json').write_text(json.dumps(receipt,indent=2))
 # Frozen small phase receipts already exist before any rescuecopy; no new /proc reads.
 if pathlib.Path('outputs/verification').is_dir():shutil.copytree('outputs/verification',out/'verification',dirs_exist_ok=True)
 for file in pathlib.Path('target/nextest/ci').glob('*.xml'):shutil.copyfile(file,out/file.name)
 hashes=[]
 for file in (out/'trace').glob('*.bin'):
  h=hashlib.sha256()
  with file.open('rb') as stream:
   for block in iter(lambda:stream.read(1024*1024),b''):h.update(block)
  hashes.append(dict(file=str(file),sha256=h.hexdigest(),bytes=file.stat().st_size))
 (out/'retained.json').write_text(json.dumps(hashes,indent=2))
issues=[]
if receipt['exit']!=0:issues.append('original historical command failed or setup incomplete; stop finite series')
# One expected240 control only after the original process outcome and after frozen receipts.
# It is a distinct directory, never substituted for missing natural evidence.
harnesses=list((out/'trace').glob('harness-*.bin'))
# Exactly one predeclared post-outcome target execution on the SAME retained harness.
# Never rerun the original native route/workspace prefix; cold outcome remains immutable.
if len(harnesses)==1 and receipt.get('setup_failure') is None:
 post_env=env.copy();post_env.update(MODULE_ENGINE_PHASE_OUTPUT=str((out/'post-target').resolve()))
 harnesses[0].chmod(0o700);post_command=[str(harnesses[0].resolve()),case,'--exact','--nocapture','--test-threads=1']+(['--ignored'] if a.scenario=='native' else [])
 post=dict(command=post_command,start_ns=time.monotonic_ns(),exit=None,classification='predeclared warm post-outcome target, not replacement for cold result')
 try:
  with (out/'post-target.stdout.log').open('w') as stdout,(out/'post-target.stderr.log').open('w') as stderr:post['exit']=bounded(post_command,post_env,stdout,stderr,600)
 except subprocess.TimeoutExpired:post['setup_failure']='post-outcome outer timeout, not Script150 outcome'
 finally:post['end_ns']=time.monotonic_ns();(out/'post-target.json').write_text(json.dumps(post,indent=2))
 if not exact_pass(post['exit'],(out/'post-target.stdout.log').read_text(),(out/'post-target.stderr.log').read_text()):issues.append('post target did not actually pass; original cold outcome remains separate')
else:
 (out/'post-target.json').write_text(json.dumps(dict(classification='inapplicable',reason='cannot bind post-outcome target to unique actually executed harness or cold setup failed'),indent=2))
if len(harnesses)==1 and receipt.get('setup_failure') is None:
 control_case='game_worker_verification::tests::worker_fault_latches_without_retry_until_explicit_restart'
 control_env=env.copy();control_env.update(MODULE_ENGINE_PHASE_CASE_FILTER=control_case,MODULE_ENGINE_PHASE_OUTPUT=str((out/'control240').resolve()))
 harnesses[0].chmod(0o700);command240=[str(harnesses[0].resolve()),control_case,'--exact','--nocapture','--test-threads=1']
 control=dict(command=command240,start_ns=time.monotonic_ns(),exit=None)
 try:
  with (out/'control240.stdout.log').open('w') as stdout,(out/'control240.stderr.log').open('w') as stderr:control['exit']=bounded(command240,control_env,stdout,stderr,600)
 except subprocess.TimeoutExpired:control['setup_failure']='negative control outer timeout, not Script150 outcome'
 finally:control['end_ns']=time.monotonic_ns();(out/'control240.json').write_text(json.dumps(control,indent=2))
 stdout=(out/'control240.stdout.log').read_text();stderr=(out/'control240.stderr.log').read_text()
 if not exact_pass(control['exit'],stdout,stderr):issues.append('240 control not actually passed')
elif receipt['exit']==0:issues.append('cannot bind240 control to unique actually executed harness')
phases=list((out/'trace').glob('phase-*.json'))
if not phases or not hashes:issues.append('missing actual owned target phase/worker/harness evidence')
if not any(pathlib.Path(x['file']).name.startswith('harness-') for x in hashes):issues.append('missing executed target harness')
if a.variant=='on':
 for directory in [out/'trace',out/'post-target',out/'control240']:
  if not directory.exists():continue
  for file in directory.glob('phase-*.json'):
   with (out/(directory.name+'-'+file.stem+'-receipt.log')).open('w') as log:
    if subprocess.run([sys.executable,'.github/diagnostics/phase_receipt.py',str(file)],stdout=log,stderr=subprocess.STDOUT).returncode:issues.append('incomplete observation '+str(file.relative_to(out)))
final_inventory=[];markers=[]
for directory in [out/'trace',out/'post-target',out/'control240']:
 if not directory.exists():continue
 for file in sorted(directory.iterdir()):
  if file.is_file():final_inventory.append(dict(file=str(file.relative_to(out)),sha256=hash_file(file),bytes=file.stat().st_size))
 for inventory in directory.glob('inventory-*.json'):
  declared=json.loads(inventory.read_text())
  if declared.get('complete') is not True:issues.append('incomplete expected inventory '+str(inventory.relative_to(out)))
  for key in ['source','worker','harness','sdk']:
   name=declared.get(key,'')
   if not name or pathlib.Path(name).name!=name or not (directory/name).is_file():issues.append('missing declared '+key+' '+inventory.name)
  child,nonce=declared.get('child'),declared.get('nonce')
  for key in declared.get('contexts',[]):
   if not (directory/f'context-{child}-{nonce}-{key}.json').is_file():issues.append('missing declared context '+inventory.name)
  sdk=directory/declared.get('sdk','missing-sdk')
  if sdk.is_file():
   value=json.loads(sdk.read_text())
   if value.get('complete') is not True or value.get('errors'):issues.append('SDK raw-input binding incomplete '+sdk.name)
 for file in directory.glob('phase-*.json'):
  value=json.loads(file.read_text())
  if value.get('issues') or value.get('quiescence_ok') is not True:issues.append('quiescence/early-setup incompleteness '+str(file.relative_to(out)))
  for worker in value.get('workers',[]):
   if not (directory/('inventory-'+str(worker['child'])+'-'+str(worker['nonce'])+'.json')).is_file():issues.append('missing expected worker inventory')
   if worker.get('exec_attested') is not True or worker.get('exec_actual')!=worker.get('exec_expected'):issues.append('executed worker identity not attested')
 for file in directory.glob('*.bin.receipt.json'):
  receipt_copy=json.loads(file.read_text())
  if receipt_copy.get('complete') is not True or receipt_copy.get('verified_byte_equal') is not True:issues.append('incomplete owned export '+str(file.relative_to(out)))
 for file in directory.glob('source-*.json'):
  metadata=json.loads(file.read_text());source=metadata.get('source','')
  # Only the exact lifecycle fixture's known relative marker, never source-discovered arbitrary paths.
  if '// module-engine-state: {"schema":"worker.probe.v1"' not in source or 'std::fs::read_to_string("worker-started.txt")' not in source:continue
  asset=pathlib.Path(metadata.get('asset_root',''))
  row=dict(source_record=str(file.relative_to(out)),phase='after all original process outcomes',available=False)
  try:
   if not asset.is_absolute():raise ValueError('fixture root not absolute')
   marker=asset/'worker-started.txt'
   # O_NOFOLLOW protects this one literal marker; no traversal or directory enumeration.
   fd=os.open(marker,os.O_RDONLY|os.O_NOFOLLOW)
   try:
    stat=os.fstat(fd);raw=os.read(fd,65)
    if len(raw)>64 or not raw.strip().isdigit():raise ValueError('invalid or oversized marker counter')
    row.update(available=True,counter=int(raw),mtime_ns=stat.st_mtime_ns,device=stat.st_dev,inode=stat.st_ino,clock_claim='mtime retained only; no duration or cross-clock ordering inferred')
   finally:os.close(fd)
  except (OSError,ValueError) as error:row['unavailable_reason']=type(error).__name__
  markers.append(row)
control_directory=out/'control240'
if control_directory.exists():
 errors240=[];fault_contexts=[]
 for file in control_directory.glob('context-*.json'):
  value=json.loads(file.read_text())
  if value.get('outcome')=='timeout':fault_contexts.append(value)
 if len(fault_contexts)!=3:errors240.append('expected exactly3 typed Script timeouts in240 control')
 if a.variant=='on':
  from phase_receipt import classify
  groups=[]
  for file in control_directory.glob('phase-*.json'):groups.extend(classify(json.loads(file.read_text()))['groups'])
  if len(groups)!=3 or any(group.get('outcome')!='timeout' for group in groups):errors240.append('240 phase outcomes missing/not alltimeouts')
 issues.extend(errors240)
 (out/'control240-observed.json').write_text(json.dumps(dict(errors=errors240,typed_timeout_contexts=len(fault_contexts),recording=a.variant),indent=2))
(out/'markers-after-process.json').write_text(json.dumps(markers,indent=2))
(out/'final-retained.json').write_text(json.dumps(final_inventory,indent=2))
# Actual original test execution is separate from observer availability.
if a.scenario=='workspace':
 xml=out/'workspace.xml'
 if not xml.is_file():issues.append('missing real Nextest JUnit')
 else:
  matches=[node for node in ET.parse(xml).iter('testcase') if node.get('name')==case]
  if len(matches)!=1 or matches[0].find('skipped') is not None:issues.append('original lifecycle missing, ambiguous or skipped')
  elif matches[0].find('failure') is not None:issues.append('original lifecycle test failed; preserve product outcome')
else:
 reports=[]
 for file in (out/'verification').rglob('result.json'):
  value=json.loads(file.read_text())
  if value.get('profile')=='native':reports.append(value)
 if len(reports)!=1:issues.append('missing or ambiguous original native verification result')
 else:
  steps=reports[0].get('steps',[])
  selected=[step for step in steps if step.get('id') in {'native-reuse','native-slow-ui'}]
  if [step.get('id') for step in selected]!=['native-reuse','native-slow-ui']:issues.append('native prefix/order not executed')
  for step in selected:
   if step.get('status')!='passed' or step.get('passed_count')!=1:issues.append('native target failed/skipped/incomplete '+step.get('id','unknown'))
   if step.get('artifact',{}).get('release') is not True:issues.append('native target did not bind Release artifact')
(out/'report.json').write_text(json.dumps(dict(issues=issues,original=receipt,retained=hashes,limitation='Incremental observer off/on, not pristine original binary. Distinct VMs and marker PID may alter worker SHA. Hard job abort can lose live process-local keepers. No cause or acceptance from green wrapper.'),indent=2));raise SystemExit(bool(issues))
