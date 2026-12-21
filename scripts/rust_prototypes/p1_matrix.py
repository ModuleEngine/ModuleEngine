"""Real, private input-generation cases. Separate from unchanged-input pairs."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
from p1_run import Runner, prepare_and_admit, run_native, admit_launch, checked_image
from p1_snapshot import Gate, Refused, ExecutableLease


def restore(path,data,stamp):
    path.write_bytes(data)
    os.utime(path,ns=(stamp.st_atime_ns,stamp.st_mtime_ns))


def refusals(runner,source,roots,env,receipt,manifest,image,image_sha,sdk,record):
    def attempt(case,environment=env,request=None):
        before=runner.execution_requests;started=time.perf_counter_ns()
        try:
            prepare_and_admit(runner,request or {'mode':'prepare_snapshot','manifest':str(manifest)},
                roots,environment,receipt,snapshot_manifest=manifest,snapshot_image=image,snapshot_sha=image_sha)
        except Refused as error:
            code='artifact_changed' if str(error).startswith('artifact_changed') else 'stale_inputs' if str(error).startswith('stale_inputs') else 'unverifiable'
            expected='artifact_changed' if case=='corrupt_image_old_B' else 'stale_inputs'
            if code!=expected:raise Refused('unexpected refusal: '+case+': '+str(error))
            if runner.execution_requests!=before:raise Refused('refused input executed')
            record({'case':case,'outcome':code,'admitted':False,'execute_requests':0,
                    'refusal_ns':time.perf_counter_ns()-started,'failure_gate_read_count':None,
                    'environment_sha256':hashlib.sha256(json.dumps(environment,sort_keys=True).encode()).hexdigest()})
        else:raise Refused('changed input admitted: '+case)
    original=source.read_bytes();stamp=source.stat()
    try:
        source.write_bytes(original.replace(b'7.0',b'8.0'));os.utime(source,ns=(stamp.st_atime_ns,stamp.st_mtime_ns))
        attempt('function_changed_same_metadata_old_B')
    finally:restore(source,original,stamp)
    attempt('memory_payload_changed',request={'mode':'prepare_strict','source':'fn speed(_:f64,_:f64)->f64{99.0}'})
    try:
        source.unlink();attempt('missing_source_old_B')
    finally:restore(source,original,stamp)
    core=sdk/'crates'/'engine-core'/'src'/'lib.rs';original_core=core.read_bytes();core_stamp=core.stat()
    try:
        core.write_bytes(original_core+b'\n// P1 private SDK generation\n')
        attempt('SDK_changed_old_B')
    finally:restore(core,original_core,core_stamp)
    changed_env={**env,'CARGO_ENCODED_RUSTFLAGS':'-C\x1fdebuginfo=1'}
    attempt('environment_changed_old_B',environment=changed_env)
    original_image=image.read_bytes();image_stamp=image.stat()
    try:
        image.write_bytes(b'changed'+original_image[7:])
        attempt('corrupt_image_old_B')
    finally:restore(image,original_image,image_stamp)


def updates(runner,launcher,sdk,owner_work,fixture,roots,env,receipt,manifest,image,image_sha,work,record):
    source=fixture/'source.rs';data=fixture/'data.txt'
    initial=source.read_bytes();initial_stamp=source.stat()
    def strict(case,expected,active_runner=runner,environment=env):
        current=Gate(roots,environment,True).expected
        result,observed=prepare_and_admit(active_runner,{'mode':'prepare_strict',
            'source':source.read_bytes().decode('utf-8'),'asset_root':str(fixture)},roots,environment,current,
            expected_output=expected)
        record({'case':case,'outcome':'accepted','result':result,'observation':observed,
                'environment_sha256':hashlib.sha256(json.dumps(environment,sort_keys=True).encode()).hexdigest()})
        return result
    def fresh_B(case,expected,active_runner=runner,environment=env):
        release=work/case;started=time.perf_counter_ns()
        published=active_runner.request({'mode':'export_prepared','export':str(release)})
        if not published.get('ok'):raise Refused('publication failed')
        current_roots={**roots,'release':release}
        current=Gate(current_roots,environment,True).expected
        current_image=release/'worker.exe';sha=hashlib.sha256(current_image.read_bytes()).hexdigest()
        publication_ns=time.perf_counter_ns()-started
        result,observed=prepare_and_admit(active_runner,{'mode':'prepare_snapshot','manifest':str(release/'script.json'),
            'asset_root':str(fixture)},current_roots,environment,current,snapshot_manifest=release/'script.json',
            snapshot_image=current_image,snapshot_sha=sha,expected_output=expected)
        record({'case':case,'outcome':'accepted','result':result,'observation':observed,'publication_ns':publication_ns,
                'environment_sha256':hashlib.sha256(json.dumps(environment,sort_keys=True).encode()).hexdigest()})
        return current_roots,current,release/'script.json',current_image,sha
    original_data=data.read_bytes();data_stamp=data.stat()
    try:
        data.write_bytes(b'1')
        strict('data_changed_A',8.0)
        # Only the known runtime-data entry changes; never reseal changed build
        # inputs against an old executable by recapturing the whole receipt.
        data_receipt={**receipt,'fixture/data.txt':hashlib.sha256(b'1').hexdigest()}
        result,observed=prepare_and_admit(runner,{'mode':'prepare_snapshot','manifest':str(manifest),'asset_root':str(fixture)},
            roots,env,data_receipt,snapshot_manifest=manifest,snapshot_image=image,snapshot_sha=image_sha,expected_output=8.0)
        record({'case':'data_changed_B_same_binary','outcome':'accepted','result':result,'observation':observed})
    finally:restore(data,original_data,data_stamp)
    try:
        source.write_bytes(initial.replace(b'7.0',b'8.0'))
        strict('function_changed_A',8.0);fresh_B('function_changed_B',8.0)
    finally:restore(source,initial,initial_stamp)
    dependency=fixture/'dependency.rs'
    if dependency.exists():raise Refused('dependency fixture already exists')
    try:
        dependency.write_bytes(b'fn dep_value()->f64{7.0}\n')
        body='include!(r#"'+dependency.as_posix()+'"#); fn speed(_:f64,_:f64)->f64{dep_value()}\n'
        source.write_bytes(body.encode('utf-8'))
        strict('dependency_baseline_A',7.0);dependency_packet=fresh_B('dependency_baseline_B',7.0)
        dependency.write_bytes(b'fn dep_value()->f64{9.0}\n')
        packet_roots,packet_receipt,packet_manifest,packet_image,packet_sha=dependency_packet
        before=runner.execution_requests;started=time.perf_counter_ns()
        try:
            prepare_and_admit(runner,{'mode':'prepare_snapshot','manifest':str(packet_manifest),'asset_root':str(fixture)},
                packet_roots,env,packet_receipt,snapshot_manifest=packet_manifest,snapshot_image=packet_image,snapshot_sha=packet_sha)
        except Refused as error:
            if not str(error).startswith('stale_inputs') or runner.execution_requests!=before:raise
            record({'case':'dependency_changed_old_B','outcome':'stale_inputs','admitted':False,
                    'execute_requests':0,'refusal_ns':time.perf_counter_ns()-started})
        else:raise Refused('stale dependency result admitted')
        strict('dependency_changed_A',9.0);fresh_B('dependency_changed_B',9.0)
    finally:
        restore(source,initial,initial_stamp)
        if dependency.exists():dependency.unlink()
    core=sdk/'crates'/'engine-core'/'src'/'lib.rs';original_core=core.read_bytes();core_stamp=core.stat()
    try:
        core.write_bytes(original_core+b'\n// P1 private SDK generation\n')
        strict('SDK_changed_A',7.0);fresh_B('SDK_changed_B',7.0)
    finally:restore(core,original_core,core_stamp)
    # The unchanged new-owner control is recorded before warm pairs. Here a new
    # owner additionally receives real compiler flags; its cold cost is separate.
    changed_env={**env,'CARGO_ENCODED_RUSTFLAGS':'-C\x1fdebuginfo=1'}
    changed=Runner(launcher,sdk,owner_work,changed_env)
    try:
        strict('environment_changed_new_owner_A',7.0,changed,changed_env)
        fresh_B('environment_changed_new_owner_B',7.0,changed,changed_env)
    finally:changed.close()
    # Abnormal interruption after preparation but before tick. No worker or
    # candidate output is published. Mid-compilation interruption is not covered.
    cancelled=Runner(launcher,sdk,owner_work,env);started=time.perf_counter_ns()
    try:
        def interrupt():
            cancelled.process.kill();cancelled.process.wait(timeout=30)
            raise Refused('cancelled')
        try:
            prepare_and_admit(cancelled,{'mode':'prepare_snapshot','manifest':str(manifest),'asset_root':str(fixture)},
                roots,env,receipt,snapshot_manifest=manifest,snapshot_image=image,snapshot_sha=image_sha,
                mutate_after_prepare=interrupt)
        except Refused as error:
            if str(error)!='cancelled' or cancelled.execution_requests:raise
            record({'case':'abnormal_interruption_after_prepare','outcome':'cancelled','admitted':False,
                    'execute_requests':0,'refusal_ns':time.perf_counter_ns()-started})
        else:raise Refused('cancelled preparation admitted')
    finally:
        if cancelled.process.poll() is None:cancelled.process.kill();cancelled.process.wait(timeout=30)
        cancelled.process.stdin.close();cancelled.process.stdout.close();cancelled.error_log.close()


def native_updates(manifest,target,sdk,roots,env,image,receipt,image_sha,work,output,record):
    """Real edit cases on Release only; dev edit cases are not claimed."""
    native=manifest.parent
    candidates=[('data',native/'data.txt',b'1',8.0),
        ('function',native/'src'/'main.rs',None,8.0),
        ('dependency',native/'dependency'/'src'/'lib.rs',b'pub fn value()->f64{9.0}\n',9.0),
        ('SDK',sdk/'crates'/'engine-core'/'src'/'lib.rs',None,7.0),
        ('environment',None,None,7.0)]
    for case,path,updated,expected in candidates:
        original=path.read_bytes() if path is not None else None
        environment={**env,'CARGO_ENCODED_RUSTFLAGS':'-C\x1fdebuginfo=1'} if case=='environment' else env
        def emit(row):
            row['environment_sha256']=hashlib.sha256(json.dumps(environment,sort_keys=True).encode()).hexdigest()
            row['input_generation']={name:hashlib.sha256(path.read_bytes()).hexdigest()
                for name,path in {'data':native/'data.txt','source':native/'src'/'main.rs',
                    'dependency':native/'dependency'/'src'/'lib.rs','sdk_core':sdk/'crates'/'engine-core'/'src'/'lib.rs'}.items()}
            record(row)
        try:
            if case=='function':updated=original.replace(b'p1_dependency::value()',b'(p1_dependency::value()+1.0)')
            if case=='SDK':updated=original+b'\n// P1 private SDK generation\n'
            if path is not None:path.write_bytes(updated)
            started=time.perf_counter_ns();called=[]
            try:
                admit_launch(roots,environment,image,lambda:called.append(True),receipt)
            except Refused as error:
                if str(error)!='stale_inputs' or called:raise
                emit({'case':'native_'+case+'_old_B','outcome':'stale_inputs','admitted':False,
                        'execute_requests':0,'refusal_ns':time.perf_counter_ns()-started})
            else:raise Refused('native changed input admitted')
            current_receipt=Gate(roots,environment,True).expected
            prepared={};inner_gate=Gate.from_receipt(roots,environment,current_receipt)
            def launch():
                exe,observed=run_native(manifest,target,environment,output/('native-'+case+'-update-cargo'),profile='release')
                prepared.update({'exe':exe,'cargo':observed})
                with ExecutableLease(exe):
                    checked_image(exe,observed['exe_sha256']);inner_gate.verify()
                    child=subprocess.run([str(exe)],cwd=native,input=b'1 1\n',capture_output=True,env=environment,timeout=30)
                    if child.returncode:raise Refused('native update execution failed')
                    return json.loads(child.stdout)
            result,counters=admit_launch(roots,environment,image,launch,current_receipt,
                validator=lambda r:require_scalar(r,expected))
            emit({'case':'native_'+case+'_A','outcome':'accepted','result':result,'observation':counters,
                    'cargo':prepared['cargo'],'inner_gate_reads':inner_gate.reads.files})
            # Publish the actually prepared image, never the old B file.
            publication_started=time.perf_counter_ns();release=work/('native-'+case+'-updated-release');release.mkdir()
            updated_image=release/'p1-native.exe'
            with ExecutableLease(prepared['exe']):
                checked_image(prepared['exe'],prepared['cargo']['exe_sha256'])
                updated_image.write_bytes(prepared['exe'].read_bytes())
            checked_image(updated_image,prepared['cargo']['exe_sha256'])
            updated_roots={**roots,'release':release};updated_receipt=Gate(updated_roots,environment,True).expected
            publication_ns=time.perf_counter_ns()-publication_started
            def immutable_launch():
                checked_image(updated_image,prepared['cargo']['exe_sha256'])
                child=subprocess.run([str(updated_image)],cwd=native,input=b'1 1\n',capture_output=True,env=environment,timeout=30)
                if child.returncode:raise Refused('native updated immutable execution failed')
                return json.loads(child.stdout)
            result,counters=admit_launch(updated_roots,environment,updated_image,immutable_launch,updated_receipt,
                validator=lambda r:require_scalar(r,expected))
            emit({'case':'native_'+case+'_B','outcome':'accepted','result':result,'observation':counters,
                    'publication_ns':publication_ns,'cargo_invocations':0,
                    'same_image_as_baseline':prepared['cargo']['exe_sha256']==image_sha})
        finally:
            # Cargo also tracks the edit by mtime. Backdating a compiled
            # dependency here can leave the previous edit in the next EXE.
            if path is not None:
                path.write_bytes(original)
                if path.read_bytes() != original:
                    raise Refused('native fixture restore failed')
        if case in ('function', 'dependency', 'SDK'):
            # Verify recovery outside both the timed pairs and publication.
            Gate.from_receipt(roots, env, receipt).verify()
            directory = output / ('native-' + case + '-restore-cargo')
            exe, baseline = run_native(manifest, target, env, directory, profile='release')
            with ExecutableLease(exe):
                checked_image(exe, baseline['exe_sha256'])
                child = subprocess.run([str(exe)], cwd=native, input=b'1 1\n',
                                       capture_output=True, env=env, timeout=30, check=True)
                value = json.loads(child.stdout)
                require_scalar(value, 7.0)
            Gate.from_receipt(roots, env, receipt).verify()
            (directory / 'baseline-restore.json').write_text(
                json.dumps({'result': value, 'build': baseline}, indent=2), encoding='utf-8')


def require_scalar(row,expected):
    if type(row.get('value')) is not float or row['value']!=expected:
        raise Refused('unverifiable: native update scalar')
