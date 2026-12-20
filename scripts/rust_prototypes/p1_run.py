"""P1 orchestration helpers. No GUI, no product policy or implicit downloads."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time
from contextlib import ExitStack

from p1_snapshot import Gate, ExecutableLease, Refused, Reads


def checked_image(path, expected_sha, reads=None):
    path=Path(path)
    if path.is_symlink() or getattr(path.lstat(),'st_file_attributes',0)&1024 or not path.is_file():
        raise Refused('artifact_changed')
    if (reads or Reads()).hash(path)!=expected_sha:
        raise Refused('artifact_changed')
    return path.resolve(strict=True)


def prepare_and_admit(runner, request, roots, environment, receipt,
                      snapshot_manifest=None, snapshot_image=None, snapshot_sha=None,
                      mutate_after_prepare=None, expected_output=7.0,
                      source_receipt_key='fixture/source.rs'):
    """Same launcher version for A/B. No tick before pinned image/manifest leases.

    Snapshot paths and image SHA come from the trusted publication receipt, never
    by parsing an unleased, mutable candidate manifest at launch time.
    """
    started=time.perf_counter_ns()
    if hasattr(runner,'environment') and dict(environment)!=runner.environment:
        raise Refused('stale_inputs: requested environment differs from actual owner')
    io_before=runner.io_counters() if hasattr(runner,'io_counters') else None
    gate=Gate.from_receipt(roots,environment,receipt)
    image_reads=Reads()
    with ExitStack() as leases:
        if request['mode']=='prepare_strict':
            source=request.get('source')
            if not isinstance(source,str) or hashlib.sha256(source.encode('utf-8')).hexdigest()!=receipt.get(source_receipt_key):
                raise Refused('stale_inputs: request source differs from pinned generation')
        if request['mode']=='prepare_snapshot':
            if snapshot_manifest is None or snapshot_image is None or snapshot_sha is None:
                raise Refused('unverifiable: missing snapshot identity')
            # Acquire exactly the pinned paths, then recheck all bytes. An ABA
            # substitution before acquisition fails the receipt check; write or
            # rename while held fails the actual Windows handle permissions.
            leases.enter_context(ExecutableLease(snapshot_manifest))
            leases.enter_context(ExecutableLease(snapshot_image))
            checked_image(snapshot_image,snapshot_sha,image_reads)
            manifest_bytes=Path(snapshot_manifest).read_bytes()
            image_reads.files+=1;image_reads.bytes+=len(manifest_bytes)
            manifest_value=json.loads(manifest_bytes)
            bound_source=manifest_value.get('source')
            if not isinstance(bound_source,str) or hashlib.sha256(bound_source.encode('utf-8')).hexdigest()!=receipt.get(source_receipt_key):
                raise Refused('stale_inputs: precompiled source differs from pinned generation')
        gate.verify()
        precheck_ns=time.perf_counter_ns()-started
        prepare_started=time.perf_counter_ns()
        ready=runner.request(request)
        prepare_roundtrip_ns=time.perf_counter_ns()-prepare_started
        validation_started=time.perf_counter_ns()
        if not ready.get('ok'):
            raise Refused('compile_failed: '+ready.get('error','unknown'))
        image=Path(ready['observation']['executable']).resolve(strict=True)
        if request['mode']=='prepare_snapshot':
            if not os.path.samefile(image,snapshot_image):
                raise Refused('artifact_changed')
        else:
            leases.enter_context(ExecutableLease(image))
        image_sha=image_reads.hash(image)
        if snapshot_sha is not None and image_sha!=snapshot_sha:
            raise Refused('artifact_changed')
        if mutate_after_prepare:mutate_after_prepare()
        # Reject changed inputs before running their prepared code.
        gate.verify()
        before_execution_validation_ns=time.perf_counter_ns()-validation_started
        execution_started=time.perf_counter_ns()
        candidate=runner.request({'mode':'execute_prepared','time':request.get('time',1.)})
        execution_roundtrip_ns=time.perf_counter_ns()-execution_started
        validation_started=time.perf_counter_ns()
        if not candidate.get('ok'):
            raise Refused('execution_failed: '+candidate.get('error','unknown'))
        value=candidate.get('observation',{}).get('value')
        if type(value) is not type(expected_output) or value!=expected_output:
            raise Refused('unverifiable: unexpected scalar result')
        result=gate.admit_result(candidate)
        reply_validation_ns=time.perf_counter_ns()-validation_started
    io_after=runner.io_counters() if hasattr(runner,'io_counters') else None
    io_delta=({name:io_after[name]-io_before[name] for name in io_before}
              if io_before is not None and io_after is not None else None)
    before_stats=ready['observation'].get('before',{})
    after_stats=ready['observation'].get('after',{})
    return result,{'full_admission_ns':time.perf_counter_ns()-started,
                  'runner_process_IO_delta':io_delta,
                  'runner_process_IO_available':io_delta is not None,
                  'runner_process_IO_scope':'launcher only; includes IPC, excludes all children and Python gate',
                  'nonfresh_root_image_outcomes_lower_bound':(after_stats['root_artifacts_built']-before_stats['root_artifacts_built']
                      if 'root_artifacts_built' in before_stats and 'root_artifacts_built' in after_stats else None),
                  'stand_defence_ns':precheck_ns+before_execution_validation_ns+reply_validation_ns,
                  'prepare_roundtrip_ns':prepare_roundtrip_ns,'execution_roundtrip_ns':execution_roundtrip_ns,
                  'rust_prepare_and_execute_ms':(ready['observation']['to_control_ms']+candidate['observation']['to_control_ms']
                      if ready['observation'].get('to_control_ms') is not None and candidate['observation'].get('to_control_ms') is not None else None),
                  'preparation':ready['observation'],'executed_image_sha256':image_sha,
                  'gate_file_reads':gate.reads.files,'gate_bytes_read':gate.reads.bytes,
                  'gate_input_categories':gate.reads.categories,
                  'image_hash_reads':image_reads.files,'image_hash_bytes':image_reads.bytes,
                  'observed_python_file_reads':gate.reads.files+image_reads.files,
                  'observed_python_bytes_read':gate.reads.bytes+image_reads.bytes,
                  'gate_passes':3,'product_file_reads':None,'link_invocations':None}

class Runner:
    def __init__(self, executable, sdk, work, environment=None):
        Path(work).mkdir(parents=True,exist_ok=True)
        self.error_log=(Path(work)/'runner.stderr.log').open('ab')
        self.environment=dict(os.environ if environment is None else environment)
        self.process=subprocess.Popen([str(executable),str(sdk),str(work)],stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,stderr=self.error_log,
            text=True,env=self.environment)
        self.execution_requests=0
    def io_counters(self):
        if os.name!='nt':return None
        import ctypes
        class IoCounters(ctypes.Structure):
            _fields_=[(name,ctypes.c_ulonglong) for name in ('ReadOperationCount','WriteOperationCount',
                'OtherOperationCount','ReadTransferCount','WriteTransferCount','OtherTransferCount')]
        api=ctypes.WinDLL('kernel32',use_last_error=True)
        api.GetProcessIoCounters.argtypes=[ctypes.c_void_p,ctypes.POINTER(IoCounters)]
        api.GetProcessIoCounters.restype=ctypes.c_int
        value=IoCounters()
        if not api.GetProcessIoCounters(int(self.process._handle),ctypes.byref(value)):return None
        return {name:int(getattr(value,name)) for name,_ in value._fields_}
    def request(self, request):
        if request.get('mode')=='execute_prepared':self.execution_requests+=1
        self.process.stdin.write(json.dumps(request)+'\n');self.process.stdin.flush()
        line=self.process.stdout.readline()
        if not line:raise Refused('runner exited before response')
        return json.loads(line)
    def close(self):
        self.process.stdin.close()
        self.process.wait(timeout=30)
        self.error_log.close()
        if self.process.returncode:raise Refused('runner exited unsuccessfully')


def run_native(manifest, target, environment, output, profile):
    """Cargo messages count build outcomes, not linker invocations."""
    command=['cargo','build','--offline','--locked','--manifest-path',str(manifest),
             '--target-dir',str(target),'--message-format=json-render-diagnostics']
    if profile=='release':command.append('--release')
    elif profile!='dev':raise Refused('unknown native profile')
    before=time.perf_counter_ns()
    process=subprocess.run(command,capture_output=True,env=environment,timeout=600)
    elapsed=time.perf_counter_ns()-before
    output.mkdir(parents=True,exist_ok=True)
    (output/'cargo.stdout.jsonl').write_bytes(process.stdout)
    (output/'cargo.stderr.log').write_bytes(process.stderr)
    if process.returncode:raise Refused('compile_failed')
    artifacts=[]
    for line in process.stdout.splitlines():
        try:row=json.loads(line)
        except ValueError:continue
        if row.get('reason')=='compiler-artifact':artifacts.append(row)
    binary=[row for row in artifacts if row.get('executable') and row.get('target',{}).get('name')=='p1-native']
    if len(binary)!=1:raise Refused('unverifiable native executable')
    exe=Path(binary[0]['executable']);reads=Reads();digest=reads.hash(exe)
    root=binary[0]
    return exe,{'cargo_invocations':1,'artifact_built':sum(not r.get('fresh',False) for r in artifacts),
                'artifact_fresh':sum(bool(r.get('fresh')) for r in artifacts),'link_invocations':None,
                'root_artifacts_built':int(not root.get('fresh',False)),
                'root_artifacts_fresh':int(bool(root.get('fresh'))),
                'dependency_artifacts_built':sum(not r.get('fresh',False) for r in artifacts if r is not root),
                'dependency_artifacts_fresh':sum(bool(r.get('fresh')) for r in artifacts if r is not root),
                'profile_requested':profile,'root_codegen_profile':root.get('profile'),
                'observed_python_file_reads':reads.files,'observed_python_bytes_read':reads.bytes,
                'prepare_ns':elapsed,'exe_sha256':digest,'command':command}


def admit_launch(roots, environment, executable, launch, expected_generation, mutate_before_launch=None, validator=None):
    """Controlled fixture admission, with no caller-visible effect before checks."""
    started=time.perf_counter_ns()
    gate=Gate.from_receipt(roots,environment,expected_generation)
    with ExecutableLease(executable):
        validation_started=time.perf_counter_ns()
        gate.verify()
        precheck_ns=time.perf_counter_ns()-validation_started
        if mutate_before_launch:mutate_before_launch()
        launch_started=time.perf_counter_ns()
        candidate=launch()
        launch_ns=time.perf_counter_ns()-launch_started
        validation_started=time.perf_counter_ns()
        if validator:validator(candidate)
        result=gate.admit_result(candidate)
        postcheck_ns=time.perf_counter_ns()-validation_started
    return result,{'admission_ns':time.perf_counter_ns()-started,
                  'gate_validation_ns':precheck_ns+postcheck_ns,'launch_ns':launch_ns,
                  'gate_file_reads':gate.reads.files,'gate_bytes_read':gate.reads.bytes,
                  'gate_input_categories':gate.reads.categories,
                  'product_file_reads':None,'link_invocations':None}


def create_native_fixture(directory, sdk):
    """Controlled native analogue: real path dependency plus the same scalar work."""
    if directory.exists():raise Refused('existing native fixture')
    (directory/'src').mkdir(parents=True)
    (directory/'dependency'/'src').mkdir(parents=True)
    core=(Path(sdk)/'crates'/'engine-core').as_posix()
    manifest='[package]\nname="p1-native"\nversion="0.1.0"\nedition="2024"\n[workspace]\n[dependencies]\np1-dependency={path="dependency"}\nmodule-engine-core={path="'+core+'"}\n[profile.dev]\nopt-level=1\n'
    (directory/'Cargo.toml').write_text(manifest,encoding='utf-8')
    (directory/'dependency'/'Cargo.toml').write_text('[package]\nname="p1-dependency"\nversion="0.1.0"\nedition="2024"\n',encoding='utf-8')
    (directory/'dependency'/'src'/'lib.rs').write_text('pub fn value()->f64{7.0}\n',encoding='utf-8')
    source=Path(__file__).with_name('p1_native.rs').read_text(encoding='utf-8-sig')
    (directory/'src'/'main.rs').write_text(source,encoding='utf-8')
    return directory/'Cargo.toml'
