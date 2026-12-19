"""Serialized offscreen TAA baseline/candidate probe; no Player timing claim."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess

p = argparse.ArgumentParser()
p.add_argument('output', type=Path)
p.add_argument('--contracts', action='store_true')
a = p.parse_args()
a.output.mkdir(parents=True, exist_ok=True)
env = os.environ.copy()
if not env.get('CARGO_TARGET_DIR'):
    raise SystemExit('Expected CARGO_TARGET_DIR from the queue runner')
target = Path(env['CARGO_TARGET_DIR']).resolve()
if target != Path('target').resolve() or target.drive.upper() != 'E:':
    raise SystemExit('Expected the queue snapshot target on E:')
free = shutil.disk_usage(target.parent).free
if free < 12 * 1024**3:
    raise SystemExit(f'E target needs 10 GiB plus 2 GiB reserve, observed {free}')
scratch = target.parent / 'work' / 'taa-temp'
scratch.mkdir(parents=True, exist_ok=True)
env['TEMP'] = env['TMP'] = env['TMPDIR'] = str(scratch)
env['ME_TAA_PROBE_OUTPUT'] = str(a.output.resolve())
command = ['cargo', 'test', '--offline', '--locked', '--release', '--target', 'x86_64-pc-windows-msvc', '-p', 'module-engine-vulkan', '--message-format=json', '--lib', 'taa_cost_probe', '--', '--ignored', '--nocapture', '--test-threads=1']
if a.contracts:
    command = command[:command.index('taa_cost_probe')] + ['temporal', '--', '--nocapture', '--test-threads=1']
(a.output / 'invocation.json').write_text(json.dumps({'command': command, 'target': env['CARGO_TARGET_DIR'], 'free_before': free}, indent=2))
result = subprocess.run(command, env=env, capture_output=True, text=True)
(a.output / 'cargo.stdout.log').write_text(result.stdout)
(a.output / 'cargo.stderr.log').write_text(result.stderr)
print(result.stderr, flush=True)
executables = set()
for line in result.stdout.splitlines():
    try:
        message = json.loads(line)
    except json.JSONDecodeError:
        print(line, flush=True)
        continue
    if message.get('reason') == 'compiler-artifact' and message.get('executable') and message.get('target', {}).get('name') == 'module_engine_vulkan':
        executables.add(message['executable'])
if len(executables) != 1:
    raise SystemExit(f'Expected one actual Vulkan test artifact, got {executables}')
executable = Path(executables.pop())
retained = a.output / 'vulkan-test.exe'
shutil.copy2(executable, retained)
sha = hashlib.sha256(executable.read_bytes()).hexdigest()
if hashlib.sha256(retained.read_bytes()).hexdigest() != sha:
    raise SystemExit('Test executable preservation mismatch')
(a.output / 'test-binary.json').write_text(json.dumps({'source': str(executable), 'retained': str(retained), 'sha256': sha, 'exit_code': result.returncode}, indent=2))
if result.returncode:
    raise SystemExit(result.returncode)
