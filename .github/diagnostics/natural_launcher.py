"""Observe only owned target tests; do not prebuild or change their scheduling."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import stat
import xml.etree.ElementTree as ET

CASES = {
    "native": "game_ui::tests::interactive_game_ui_keeps_drawing_and_applying_rust_during_slow_ticks",
    "workspace": "game_worker_verification::tests::worker_slow_custom_client_stays_nonblocking_and_preserves_edges_lifecycle",
}
ENV = ["CARGO_HOME", "CARGO_TARGET_DIR", "CARGO_INCREMENTAL", "CARGO_TERM_COLOR", "RUSTUP_TOOLCHAIN", "RUST_TEST_THREADS", "MODULE_ENGINE_VERIFY_SERIAL", "MODULE_ENGINE_DXC", "VK_DRIVER_FILES", "LD_LIBRARY_PATH", "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS", "MODULE_ENGINE_LATENCY_TRACE", "MODULE_ENGINE_LATENCY_CASE_FILTER"]


def observe(root_pid, case):
    # Read process identity/argv only. Hash executable bytes after outcomes,
    # never before or during the timed Custom calls.
    processes = {}
    for entry in Path('/proc').iterdir():
        if not entry.name.isdigit():
            continue
        try:
            raw = (entry / 'stat').read_text()
            fields = raw[raw.rfind(')') + 2:].split()
            processes[int(entry.name)] = (int(fields[1]), fields[19])
        except (OSError, ValueError, IndexError):
            continue
    owned = {root_pid}
    for _ in range(len(processes)):
        added = {pid for pid, (parent, _) in processes.items() if parent in owned} - owned
        if not added:
            break
        owned.update(added)
    rows = []
    for pid in owned:
        if pid not in processes:
            continue
        proc = Path('/proc') / str(pid)
        try:
            argv = (proc / 'cmdline').read_bytes().decode().strip(chr(0)).split(chr(0))
            if case not in argv or '--exact' not in argv or '--list' in argv:
                continue
            rows.append(dict(pid=pid, parent=processes[pid][0], start_ticks=processes[pid][1],
                             executable=os.readlink(proc / 'exe'), argv=argv,
                             observed_mono_ns=time.monotonic_ns()))
        except (OSError, UnicodeError):
            continue
    return rows


def owned_markers(observations):
    root = Path.cwd() / '.work' / 'worker-tests'
    rows = []
    for pid in sorted({row['pid'] for row in observations}):
        row = dict(host=pid, read_started_mono_ns=time.monotonic_ns(),
                   read_started_wall_ns=time.time_ns(), status='missing')
        # Only this test host's non-recursive fixture prefix, never another case's contents.
        matches = sorted(root.glob(f'slow-custom-{pid}-*'))
        if len(matches) != 1:
            row.update(status='missing' if not matches else 'ambiguous', count=len(matches))
            rows.append(row); continue
        folder = matches[0]; marker = folder / 'worker-started.txt'
        try:
            assert not root.is_symlink() and not folder.is_symlink() and not marker.is_symlink()
            assert folder.resolve().parent == root.resolve()
            before = marker.stat()
            assert stat.S_ISREG(before.st_mode) and before.st_size <= 20
            with marker.open('rb') as source:
                data = source.read(21)
            after = marker.stat()
            assert len(data) <= 20 and data and data.isdigit()
            assert (before.st_ino, before.st_size, before.st_mtime_ns) == (after.st_ino, after.st_size, after.st_mtime_ns)
            row.update(status='read', counter=int(data), raw_ascii=data.decode('ascii'),
                       inode=after.st_ino, mtime_wall_ns=after.st_mtime_ns,
                       fixture=folder.name, read_ended_wall_ns=time.time_ns(),
                       read_ended_mono_ns=time.monotonic_ns(),
                       interpretation='aggregate non-atomic counter; mtime not elapsed time; child identity not established')
        except (OSError, AssertionError, ValueError):
            row['status'] = 'rejected_or_unavailable'
        rows.append(row)
    return rows


def launch(args):
    command = ([sys.executable, 'scripts/verify.py', '--profile', 'native', '--require-capabilities', '--timeout', '1800']
               if args.scenario == 'native' else [sys.executable, 'scripts/ci_workspace_tests.py', '--nextest'])
    record = dict(command=command, cwd=str(Path.cwd()), environment={key: os.environ.get(key) for key in ENV},
                  cpu_affinity=sorted(os.sched_getaffinity(0)), start_mono_ns=time.monotonic_ns(), observations=[])
    seen = set()
    with (args.output / (args.scenario + '-launcher.log')).open('w') as log:
        process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT)
        record['launcher_pid'] = process.pid
        while process.poll() is None:
            for row in observe(process.pid, CASES[args.scenario]):
                key = row['pid'], row['start_ticks']
                if key not in seen:
                    record['observations'].append(row)
                    seen.add(key)
            time.sleep(.2)
        record['exit'] = process.wait()
    record['end_mono_ns'] = time.monotonic_ns()
    # Strictly after the original launcher/test process outcome. No timed-path marker IO.
    record['owned_markers'] = owned_markers(record['observations'])
    (args.output / 'launch.json').write_text(json.dumps(record, indent=2))
    return record['exit']


def receipt(args):
    case = CASES[args.scenario]
    launch = json.loads((args.output / 'launch.json').read_text()) if (args.output / 'launch.json').is_file() else {}
    outcomes = []
    if args.scenario == 'native':
        for file in Path('outputs/verification').glob('**/result.json'):
            report = json.loads(file.read_text())
            for step in report.get('steps', []):
                if step['id'] in ['native-reuse', 'native-slow-ui']:
                    outcomes.append(dict(step=step, report=str(file)))
    else:
        for file in Path('outputs/verification').glob('**/workspace.xml'):
            for item in ET.parse(file).getroot().iter('testcase'):
                if item.attrib.get('name') == case:
                    outcomes.append(dict(name=case, attributes=item.attrib,
                        status='skipped' if item.find('skipped') is not None else 'failed' if item.find('failure') is not None or item.find('error') is not None else 'passed', report=str(file)))
    pids = {row['pid'] for row in launch.get('observations', [])}
    phases = []
    malformed = []
    for file in (args.output / 'trace').glob('*.jsonl'):
        for number, line in enumerate(file.read_text().splitlines(), 1):
            try:
                event = json.loads(line)
                if event['pid'] in pids and event['phase'].startswith('host_'):
                    phases.append(dict(file=str(file), line=number, phase=event['phase'], pid=event['pid'], peer=event['peer'], request=event['request']))
            except (ValueError, KeyError):
                malformed.append(dict(file=str(file), line=number))
    packages = []
    for file in (args.output / 'trace' / 'packages').glob('*/metadata.json'):
        metadata = json.loads(file.read_text())
        if metadata['host'] in pids:
            packages.append(dict(path=str(file.parent), metadata=metadata))
    frozen=[]
    for file in (args.output/'trace'/'postmortem').glob('*.jsonl'):
        for number,line in enumerate(file.read_text().splitlines(),1):
            try:
                record=json.loads(line)
                if record['host'] in pids:frozen.append(record)
            except (ValueError,KeyError):malformed.append(dict(file=str(file),line=number))
    diagnostic = os.environ['LATENCY_VARIANT'] == 'diagnostic'
    evidence = bool(outcomes and pids) and not malformed
    if diagnostic:
        evidence = evidence and bool((phases or frozen) and packages)
    result = dict(scenario=args.scenario, variant=os.environ['LATENCY_VARIANT'], case=case,
                  outcomes=outcomes, observed_target_processes=launch.get('observations', []),
                  host_phases=phases, frozen_outcomes=frozen, packages=packages, malformed=malformed,
                  evidence_status='available_for_analysis' if evidence else 'inapplicable_or_setup_failure',
                  note='Evidence availability is not a test-success, timeout-cause or product-acceptance verdict.')
    (args.output / 'target-receipt.json').write_text(json.dumps(result, indent=2))
    return 0 if evidence else 1


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('mode', choices=['launch', 'receipt'])
    parser.add_argument('--scenario', choices=CASES, required=True)
    parser.add_argument('--output', type=Path, required=True)
    arguments = parser.parse_args()
    arguments.output.mkdir(parents=True, exist_ok=True)
    raise SystemExit(launch(arguments) if arguments.mode == 'launch' else receipt(arguments))
