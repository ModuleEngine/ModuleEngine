"""Isolated diagnostic controller; never an automatic acceptance verdict."""
import argparse
import copy
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import time


class GateError(RuntimeError):
    pass


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(',', ':'))


def sha(path):
    try:
        digest = hashlib.sha256()
        with path.open('rb') as stream:
            for block in iter(lambda: stream.read(1024 * 1024), b''):
                digest.update(block)
        return digest.hexdigest()
    except OSError as error:
        raise GateError(f'Missing/unreadable input {path}: {error}') from error


def require(value, reason):
    if not value:
        raise GateError(reason)


def owned_marker(path, workspace, role, host, working):
    path = Path(path).absolute()
    workspace = workspace.resolve()
    require(path.resolve() == path, f'Symlink/noncanonical fixture marker: {path}')
    require(path.is_relative_to(workspace / '.work'), f'Outside fixture .work: {path}')
    require(not path.exists() or path.is_file(), f'Non-file marker: {path}')
    if role == 'warm_ui':
        require(working.resolve() == workspace, 'Unexpected UI working directory')
        require(path.parent == workspace / '.work', 'Unexpected UI marker parent')
        require(re.fullmatch(rf'game-ui-worker-{host}-\d+\.marker', path.name), 'Wrong UI marker owner')
    else:
        prefix = 'fault-latch' if role == 'negative240' else 'slow-custom'
        require(working.absolute() == working.resolve(), 'Noncanonical case directory')
        require(working.parent == workspace / '.work' / 'worker-tests', 'Unexpected probe parent')
        require(re.fullmatch(rf'{prefix}-{host}-\d+', working.name), 'Wrong case owner')
        require(path == working / 'worker-started.txt', 'Wrong probe marker name')
    return path


def marker_for(record, workspace):
    package = Path(record['package'])
    manifest = json.loads((package / 'script.json').read_text())
    metadata = record['metadata']
    working = Path(metadata['working_dir'])
    if record['role'] == 'warm_ui':
        literals = re.findall(r'std::fs::write\(("(?:\\.|[^"\\])*")\s*,\s*b"tick"', manifest['source'])
        require(len(literals) == 1, 'Missing/ambiguous UI marker literal')
        path = Path(json.loads(literals[0]))
        normalized = b'tick'
    else:
        require('std::fs::read_to_string("worker-started.txt")' in manifest['source'], 'Not the known probe read')
        require('std::fs::write("worker-started.txt", attempts.to_string())' in manifest['source'], 'Not the known probe write')
        path = working / 'worker-started.txt'
        normalized = b'0'
    path = owned_marker(path, workspace, record['role'], metadata['host'], working)
    return path, normalized


def verify(record):
    package = Path(record['package'])
    for name, key in [('worker', 'worker_sha256'), ('script.json', 'manifest_sha256'),
                      ('context.json', 'context_sha256'), ('metadata.json', 'metadata_sha256')]:
        require(sha(package / name) == record[key], f'Input hash mismatch: {record["role"]}/{name}')
    metadata = json.loads((package / 'metadata.json').read_text())
    require(canonical(metadata) == canonical(record['metadata']), 'Captured metadata changed')
    require(type(metadata.get('physics_queries')) is bool, 'Missing captured outer physics flag')


def owner_dead(record):
    for field in ['host', 'child']:
        pid = record['metadata'][field]
        require(type(pid) is int and pid > 1, f'Invalid fixture owner {field}')
        require(not Path(f'/proc/{pid}').exists(), f'Original fixture owner still alive/unresolved: {pid}')


def rejected(operation, name):
    try:
        operation()
    except (GateError, OSError, ValueError):
        return {'name': name, 'rejected': True}
    raise GateError(f'Negative guard accepted: {name}')


def run_case(command, env, directory, log):
    started = time.clock_gettime_ns(time.CLOCK_MONOTONIC)
    with log.open('w') as output:
        result = subprocess.run(command, env=env, cwd=directory, stdout=output, stderr=subprocess.STDOUT)
    return {'exit': result.returncode, 'start_ns': started,
            'end_ns': time.clock_gettime_ns(time.CLOCK_MONOTONIC)}


def marker_sample(path):
    try:
        return {'path': str(path), 'mtime_ns': path.stat().st_mtime_ns, 'sha256': sha(path)}
    except (OSError, GateError):
        return None


@contextmanager
def ordinary_companion(condition, pair, baseline, cpu, out):
    evidence = None
    if condition not in ['onecpu-ui', 'onecpu-lifecycle']:
        yield None, evidence
        return
    is_ui = condition == 'onecpu-ui'
    case = ('game_ui::tests::interactive_game_ui_keeps_drawing_and_applying_rust_during_slow_ticks' if is_ui else
            'game_worker_verification::tests::worker_slow_custom_client_stays_nonblocking_and_preserves_edges_lifecycle')
    command = ['taskset', '-c', str(cpu), baseline['executable'], case, '--exact', '--nocapture']
    if is_ui:
        command.append('--ignored')
    env = dict(os.environ, CARGO_TARGET_DIR=baseline['target'])
    env.pop('MODULE_ENGINE_LATENCY_TRACE', None)
    log = out / f'companion-{pair}-{condition}.log'
    with log.open('w') as output:
        process = subprocess.Popen(command, cwd=baseline['working_dir'], env=env, stdout=output, stderr=subprocess.STDOUT)
        evidence = {'pid': process.pid, 'log': str(log), 'ready': None, 'exit': None}
        try:
            deadline = time.monotonic() + 180
            base = Path(baseline['working_dir'])
            pattern = (f'.work/game-ui-worker-{process.pid}-*.marker' if is_ui else
                       f'.work/worker-tests/slow-custom-{process.pid}-*/worker-started.txt')
            while time.monotonic() < deadline and process.poll() is None:
                matches = list(base.glob(pattern))
                require(len(matches) <= 1, 'Ambiguous ordinary companion stimulus')
                if len(matches) == 1:
                    sample = marker_sample(matches[0])
                    if sample is not None:
                        evidence['ready'] = sample
                        break
                time.sleep(.01)
            yield process, evidence
        finally:
            # Only ordinary owned test processes. Let their original assertions
            # and watchdogs finish; never kill a global process or service.
            evidence['exit'] = process.wait(timeout=600)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--workspace', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--baseline', type=Path, required=True)
    parser.add_argument('--guards-only', action='store_true')
    args = parser.parse_args()
    require(os.name == 'posix' and Path('/proc/self').exists(), 'This controller requires the hosted Linux fixture')
    workspace, out = args.workspace.resolve(), args.output.resolve()
    trace = out / 'trace'
    records = json.loads((out / 'replay-selection.json').read_text())
    gates = json.loads((out / 'preflight-gates.json').read_text())
    require(len(records) == 3 and {x['role'] for x in records} == {'warm_ui', 'retained_retry', 'negative240'}, 'Unexpected/duplicate replay roles')
    require(len(gates) == 3, 'Unexpected/duplicate preflight gates')
    require({x['role'] for x in gates if x['passed']} == {x['role'] for x in records}, 'Incomplete short preflight gates')
    baseline = json.loads(args.baseline.read_text())
    exes = json.loads((out / 'executables.json').read_text())
    replay_exe = exes['module_engine_script']['executable']
    require(sha(Path(replay_exe)) == exes['module_engine_script']['sha256'], 'Replay harness differs from recorded build')
    require(sha(Path(baseline['executable'])) == baseline['sha256'], 'Baseline harness differs from recorded build')
    cpu = min(os.sched_getaffinity(0))
    conditions = ['natural-off', 'natural-on', 'onecpu-on', 'onecpu-ui',
                  'reverse-on', 'onecpu-lifecycle', 'reverse-off']
    protocol = {'rounds': 32, 'pairs': 3, 'conditions': conditions, 'cpu': cpu,
                'clock': 'CLOCK_MONOTONIC', 'normalization': 'Known fixture markers only: UI tick bytes, probe canonical0; model inputs, not historical pre-read bytes',
                'boot_id': Path('/proc/sys/kernel/random/boot_id').read_text().strip(),
                'github_run_id': os.environ.get('GITHUB_RUN_ID'),
                'source_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip()}
    (out / 'long-protocol.json').write_text(json.dumps(protocol, indent=2))
    originals = []
    for record in records:
        package = Path(record['package'])
        require(package.resolve().is_relative_to(trace.resolve() / 'packages'), 'Package outside owned trace output')
        metadata = json.loads((package / 'metadata.json').read_text())
        require(canonical(metadata) == canonical(record['metadata']), 'Metadata changed before controller admission')
        record['metadata_sha256'] = sha(package / 'metadata.json')
        verify(record)
        owner_dead(record)
        marker, normalized = marker_for(record, workspace)
        originals.append({'record': record, 'path': marker, 'bytes': marker.read_bytes() if marker.exists() else None,
                          'normalized': normalized, 'last_hash': sha(marker) if marker.exists() else None})
    (out / 'long-selection.json').write_text(json.dumps(records, indent=2))
    guards = []
    first = records[0]
    bad = copy.deepcopy(first); bad['context_sha256'] = '0' * 64
    guards.append(rejected(lambda: verify(bad), 'wrong-context-hash'))
    bad = copy.deepcopy(first); bad['metadata']['physics_queries'] = not bad['metadata']['physics_queries']
    guards.append(rejected(lambda: verify(bad), 'changed-outer-flag'))
    guards.append(rejected(lambda: owned_marker(workspace / 'project.json', workspace, 'warm_ui', 1, workspace), 'outside-fixture-root'))
    guards.append(rejected(lambda: sha(out / 'absent-input.json'), 'missing-input'))
    results = []
    try:
        for item in originals:
            owner_dead(item['record'])
            item['path'].parent.mkdir(parents=True, exist_ok=True)
            item['path'].write_bytes(item['normalized'])
            item['last_hash'] = sha(item['path'])
            require(item['last_hash'] == hashlib.sha256(item['normalized']).hexdigest(), 'Positive normalization guard failed')
        outside = out / 'guard-outside.marker'
        outside.write_bytes(b'keep')
        guards.append(rejected(lambda: owned_marker(outside, workspace, 'warm_ui', 1, workspace), 'existing-outside-file'))
        require(outside.read_bytes() == b'keep', 'Rejected guard modified external file')
        link = workspace / '.work' / f'game-ui-worker-{os.getpid()}-0.marker'
        require(not link.exists() and not link.is_symlink(), 'Guard symlink path already occupied')
        link.symlink_to(outside)
        try:
            guards.append(rejected(lambda: owned_marker(link, workspace, 'warm_ui', os.getpid(), workspace), 'symlink-outside-fixture'))
            require(outside.read_bytes() == b'keep', 'Rejected symlink guard modified external file')
        finally:
            link.unlink()
        (out / 'long-guards.json').write_text(json.dumps(guards, indent=2))
        if args.guards_only:
            return
        for pair in range(3):
            ordered = list(records) if pair % 2 == 0 else list(reversed(records))
            for condition in conditions:
                with ordinary_companion(condition, pair, baseline, cpu, out) as (companion_process, companion):
                    if companion is not None and companion['ready'] is None:
                        results.append({'pair': pair, 'condition': condition, 'applicable': False,
                                        'reason': 'ordinary companion did not enter its real Custom callback', 'companion': companion})
                        continue
                    for record in ordered:
                        run_record(record, originals, workspace, trace, replay_exe, exes, condition, cpu,
                                   pair, out, companion_process, companion, results)
                (out / 'long-results.json').write_text(json.dumps(results, indent=2))
    finally:
        restored = []
        errors = []
        for item in originals:
            try:
                owner_dead(item['record'])
                owned_marker(item['path'], workspace, item['record']['role'], item['record']['metadata']['host'], Path(item['record']['metadata']['working_dir']))
                if item['last_hash'] is None and not item['path'].exists():
                    restored.append({'path': str(item['path']), 'original_present': False, 'untouched': True})
                    continue
                require(sha(item['path']) == item['last_hash'], 'Ambient file changed outside recorded controller writes; retain for review')
                if item['bytes'] is None:
                    item['path'].unlink()
                else:
                    item['path'].write_bytes(item['bytes'])
                restored.append({'path': str(item['path']), 'original_present': item['bytes'] is not None,
                                 'original_sha256': hashlib.sha256(item['bytes']).hexdigest() if item['bytes'] is not None else None})
            except (GateError, OSError) as error:
                errors.append({'path': str(item['path']), 'retained_reason': str(error)})
        (out / 'ambient-restoration.json').write_text(json.dumps({'restored': restored, 'errors': errors}, indent=2))
        (out / 'long-results.json').write_text(json.dumps(results, indent=2))
        require(not errors, 'Ambient restoration needs review; evidence preserved')


def run_record(record, originals, workspace, trace, replay_exe, exes, condition, cpu, pair, out, companion_process, companion, results):
    # The function is deliberately independent of timing verdicts:
    # every material/input check must pass before starting a group.
    verify(record)
    item = next(x for x in originals if x['record']['role'] == record['role'])
    owner_dead(record)
    owned_marker(item['path'], workspace, record['role'], record['metadata']['host'], Path(record['metadata']['working_dir']))
    item['path'].write_bytes(item['normalized'])
    initial_hash = sha(item['path'])
    require(initial_hash == hashlib.sha256(item['normalized']).hexdigest(), 'Ambient input reset mismatch')
    require(sha(Path(replay_exe)) == exes['module_engine_script']['sha256'], 'Replay harness changed')
    if condition.endswith('off'):
        (trace / 'enabled').unlink(missing_ok=True)
    else:
        (trace / 'enabled').touch()
    rounds = '1' if record['role'] == 'negative240' else '32'
    env = dict(os.environ, MODULE_ENGINE_LATENCY_TRACE=str(trace), MODULE_ENGINE_LATENCY_REPLAY_PACKAGE=record['package'], MODULE_ENGINE_LATENCY_REPLAY_ROUNDS=rounds)
    command = [replay_exe, 'persistent::tests::diagnostic_replay_precompiled_latency_packet', '--exact', '--ignored', '--nocapture']
    if condition.startswith('onecpu'):
        command = ['taskset', '-c', str(cpu)] + command
    old = set(trace.glob('replay-*.json'))
    log = out / f'long-{pair}-{condition}-{record["role"]}.log'
    stimulus_before = marker_sample(Path(companion['ready']['path'])) if companion else None
    active_before = companion_process is None or companion_process.poll() is None
    run = run_case(command, env, workspace, log)
    item['last_hash'] = sha(item['path'])
    new = set(trace.glob('replay-*.json')) - old
    require(run['exit'] == 0 and len(new) == 1, 'Replay infrastructure failed; stop instead of accepting')
    report = json.loads(new.pop().read_text())
    require(canonical(report['restored_state']) == canonical(record['context']['state']), 'State input mismatch before main group')
    require(report['physics_queries'] == record['metadata']['physics_queries'], 'Outer flag mismatch')
    require(report['captured_child'] == record['metadata']['child'] and report['captured_request_id'] == record['metadata']['request_id'], 'Captured child/request mismatch')
    if record['role'] == 'negative240':
        require(len(report['rows']) == 1 and report['rows'][0]['outcome'] == 'timeout150', 'Real240ms was accepted; stop')
    previous = copy.deepcopy(record['context']['state'])
    for index, row in enumerate(report['rows']):
        require(row['round'] == index and canonical(row['state_before']) == canonical(previous), 'Replay state chain mismatch')
        if row['outcome'] == 'accepted':
            expected = copy.deepcopy(previous)
            expected['ticks'] += 1
            if record['role'] == 'retained_retry':
                expected['interacts'] += 1
                expected['aims'].append(record['context']['input']['aim_world'][0])
            require(canonical(row['state']) == canonical(expected), 'Accepted replay effect/unknown payload changed')
            previous = copy.deepcopy(row['state'])
        else:
            require(row['outcome'] == 'timeout150', 'Unknown replay outcome')
            require(index == len(report['rows']) - 1, 'Replay continued after timeout')
        if row['outcome'] == 'timeout150':
            require(row['pid_after'] is None and canonical(row['state_before']) == canonical(row['state']), 'Timeout published or retained process')
        if row['pid_after'] is not None:
            require(not Path(f'/proc/{row["pid_after"]}').exists(), 'Replay left a live worker')
    require(report['rows'], 'Empty replay group')
    if report['rows'][-1]['outcome'] != 'timeout150':
        require(len(report['rows']) == int(rounds), 'Successful replay group omitted calls')
    verify(record)
    stimulus_after = marker_sample(Path(companion['ready']['path'])) if companion else None
    active_after = companion_process is None or companion_process.poll() is None
    progressed = (companion is None or (stimulus_before is not None and stimulus_after is not None
                  and stimulus_after['mtime_ns'] > stimulus_before['mtime_ns']))
    results.append({'pair': pair, 'condition': condition, 'role': record['role'], 'applicable': active_before and active_after and progressed,
                    'stimulus_progressed': progressed,
                    'companion': companion, 'stimulus_before': stimulus_before, 'stimulus_after': stimulus_after,
                    'ambient_input_sha256': initial_hash, 'run': run, 'report': report})
    (out / 'long-results.json').write_text(json.dumps(results, indent=2))


if __name__ == '__main__':
    main()
