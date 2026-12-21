"""Short real-process suitability control. Not a paired performance series."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

from p1_prepare import job_paths, registry_identities
from p1_run import Runner, admit_launch, prepare_and_admit, checked_image, create_native_fixture, run_native
from p1_snapshot import Gate, Refused, ExecutableLease
from p1_build import main as build_launcher


def require(condition, message):
    if not condition:
        raise Refused(message)


def main(output,use_series_sdk=False):
    # This exact immutable source snapshot supplies both launcher and SDK.
    sdk = Path(__file__).resolve().parents[2]
    build_output = output.parent/'p1-build'
    build_launcher(build_output)
    launcher_build=json.loads((build_output/'build.json').read_text())
    launcher=Path(launcher_build['launcher'])
    work, output = job_paths(output, 'p1-preflight')
    work.mkdir()
    if use_series_sdk:
        from p1_inputs import verify_private_sdk
        private=work.parent/'p1-series'/'sdk'
        verify_private_sdk(private,sdk)
        sdk=private
    require(hashlib.sha256(launcher.read_bytes()).hexdigest() == launcher_build['sha256'], 'launcher changed')
    environment = dict(os.environ)
    environment['CARGO_TARGET_DIR'] = str(work/'target')
    fixture = work/'fixture'
    fixture.mkdir()
    data = fixture/'data.txt'
    data.write_text('0', encoding='utf-8')
    source = fixture/'source.rs'
    source.write_text('fn speed(_:f64,_:f64)->f64{7.0+std::fs::read_to_string("data.txt").unwrap().trim().parse::<f64>().unwrap()}\n', encoding='utf-8')
    rows = []
    def save():
        (output/'preflight.json').write_text(json.dumps({'rows':rows, 'performance_series':False,
            'launcher_build':launcher_build,'sdk_snapshot':str(sdk),
            'sdk_source_sha':launcher_build['source_snapshot'],
            'native_profile':'dev opt-level=1; matches Custom worker; not Release benchmark',
            'gate_scope':'controlled fixture; SDK crates/manifest/lock and exported bytes; not arbitrary Cargo generators',
            'unobserved':['product_file_reads','linker_invocations','system_IO','UI_latency']}, indent=2), encoding='utf-8')
    roots = {'fixture':fixture, 'sdk_crates':sdk/'crates', 'sdk_lock':sdk/'Cargo.lock',
             'sdk_manifest':sdk/'Cargo.toml', 'launcher':launcher}
    cold_started=time.perf_counter_ns()
    cold_gate=Gate(roots,environment,True)
    runner = Runner(launcher, sdk, work/'custom-owner', environment)
    try:
        built = runner.request({'mode':'prepare_strict', 'source':source.read_bytes().decode('utf-8'), 'asset_root':str(fixture)})
        require(built.get('ok') and built['observation']['prepared'],'custom preparation')
        with ExecutableLease(built['observation']['executable']):
            cold_gate.verify()
            first=runner.request({'mode':'execute_prepared'})
            require(first.get('ok') and first['observation']['value']==7.0,'custom cold output')
            cold_gate.admit_result(first)
        rows.append({'case':'custom_cold_build', 'full_bracket_ns':time.perf_counter_ns()-cold_started,
            'result':first,'preparation':built,'gate_file_reads':cold_gate.reads.files,'gate_bytes_read':cold_gate.reads.bytes})
        save()
        seal_started=time.perf_counter_ns()
        exported=runner.request({'mode':'export_prepared','export':str(work/'release')})
        require(exported.get('ok'),'custom export failed')
        manifest = work/'release'/'script.json'
        require(manifest.is_file(), 'missing exported manifest')
        # A fixed source snapshot (not the moving checkout), dependency closure and
        # launcher are pinned. Work/targets are deliberately outside input roots.
        roots['release']=work/'release'
        receipt = Gate(roots, environment, True).expected
        image=work/'release'/'worker.exe'
        image_sha=hashlib.sha256(image.read_bytes()).hexdigest()
        rows.append({'case':'custom_B_publication_and_receipt','cold_ns':time.perf_counter_ns()-seal_started,
                     'image_sha256':image_sha,'result':exported})
        save()
        for variant in ('strict','snapshot'):
            request = {'mode':'prepare_'+variant, 'source':source.read_bytes().decode('utf-8'), 'manifest':str(manifest), 'asset_root':str(fixture)}
            result, counters = prepare_and_admit(runner,request,roots,environment,receipt,
                snapshot_manifest=manifest,snapshot_image=image,snapshot_sha=image_sha)
            require(result.get('ok') and result['observation']['value']==7.0, variant+' output')
            rows.append({'case':'custom_'+variant, 'result':result, 'full_bracket':counters})
            save()
        require(rows[-1]['result']['observation']['pid'] != rows[-2]['result']['observation']['pid'], 'worker must be a new process')
        save()
        # A same-size/mtime source edit invalidates the prepared candidate before
        # executing its code. No observer event is consulted.
        original = source.read_bytes()
        stamp = source.stat()
        def change():
            source.write_bytes(original.replace(b'7.0',b'8.0'))
            os.utime(source, ns=(stamp.st_atime_ns,stamp.st_mtime_ns))
        execution_before=runner.execution_requests
        try:
            prepare_and_admit(runner,{'mode':'prepare_snapshot','manifest':str(manifest),'asset_root':str(fixture)},
                roots,environment,receipt,snapshot_manifest=manifest,snapshot_image=image,
                snapshot_sha=image_sha,mutate_after_prepare=change)
        except Refused as error:
            require(str(error)=='stale_inputs','unexpected handoff refusal')
            require(runner.execution_requests==execution_before,'stale prepared code executed')
            rows.append({'case':'custom_changed_during_handoff','outcome':'stale_inputs','admitted':False,
                         'execute_requests':runner.execution_requests-execution_before})
        else:
            raise Refused('stale result admitted')
        finally:
            source.write_bytes(original)
            os.utime(source,ns=(stamp.st_atime_ns,stamp.st_mtime_ns))
        blocked=[]
        def try_aba():
            for path in (manifest,image):
                before=path.read_bytes()
                try:path.write_bytes(b'changed')
                except OSError:blocked.append(path.name+':write')
                else:raise Refused('held artifact accepted write')
                try:path.rename(path.with_suffix('.substituted'))
                except OSError:blocked.append(path.name+':rename')
                else:raise Refused('held artifact accepted rename')
                require(path.read_bytes()==before,'held artifact bytes changed')
        result,counters=prepare_and_admit(runner,{'mode':'prepare_snapshot','manifest':str(manifest),'asset_root':str(fixture)},
            roots,environment,receipt,snapshot_manifest=manifest,snapshot_image=image,snapshot_sha=image_sha,
            mutate_after_prepare=try_aba)
        require(result['observation']['value']==7.0 and len(blocked)==4,'ABA control')
        rows.append({'case':'custom_artifact_ABA_blocked','blocked':blocked,'result':result,'full_bracket':counters})
        save()
    finally:
        runner.close()
    # Native analogue has real Cargo, a path dependency and runtime data. Resolve
    # only from the same root lock seed; no downloads or dependency upgrades.
    native = work/'native'
    manifest = create_native_fixture(native,sdk)
    (native/'data.txt').write_text('0',encoding='utf-8')
    seed = (sdk/'Cargo.lock').read_bytes()
    (native/'Cargo.lock').write_bytes(seed)
    command=['cargo','metadata','--offline','--format-version=1','--manifest-path',str(manifest)]
    metadata=subprocess.run(command,capture_output=True,env=environment,timeout=180)
    (output/'native-metadata.stdout.json').write_bytes(metadata.stdout)
    (output/'native-metadata.stderr.log').write_bytes(metadata.stderr)
    require(metadata.returncode==0,'native offline metadata failed')
    require(not registry_identities((native/'Cargo.lock').read_text())-registry_identities(seed.decode()), 'native dependency drift')
    exe, build = run_native(manifest,work/'native-target',environment,output/'native-cold',profile='dev')
    release=work/'native-release'
    release.mkdir()
    immutable=release/'p1-native.exe'
    shutil.copy2(exe,immutable)
    require(hashlib.sha256(immutable.read_bytes()).hexdigest()==build['exe_sha256'],'native copy changed')
    roots={'native_source':native,'sdk_core':sdk/'crates'/'engine-core','release':release}
    receipt=Gate(roots,environment,True).expected
    def invoke(path):
        result=subprocess.run([str(path)],input=b'1 1\n',cwd=native,capture_output=True,env=environment,timeout=30)
        require(result.returncode==0,'native execution failed')
        return json.loads(result.stdout)
    result,counters=admit_launch(roots,environment,immutable,lambda:invoke(immutable),receipt,
        validator=lambda row:require(type(row['value']) is float and row['value']==7.0,'native immutable scalar'))
    require(result['value']==7.0,'native immutable output')
    rows.append({'case':'native_cold_build','observation':build})
    rows.append({'case':'native_immutable','result':result,'full_bracket':counters})
    def strict():
        current, observed=run_native(manifest,work/'native-target',environment,output/'native-warm',profile='dev')
        with ExecutableLease(current):
            checked_image(current,build['exe_sha256'])
            return {'result':invoke(current),'cargo':observed}
    result,counters=admit_launch(roots,environment,immutable,strict,receipt,
        validator=lambda row:require(type(row['result']['value']) is float and row['result']['value']==7.0,'native strict scalar'))
    require(result['result']['value']==7.0,'native strict output')
    rows.append({'case':'native_strict','result':result,'full_bracket':counters})
    save()
    return {'rows':len(rows),'status':'passed','performance_series':False}


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output',type=Path)
    print(json.dumps(main(parser.parse_args().output)))
