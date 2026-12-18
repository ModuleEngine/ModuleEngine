"""Serial audit 07/08 GPU probes; build/TEMP data belongs to this stage on E:."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

out = Path(sys.argv[1]).resolve()
stage = Path(os.environ['MODULE_ENGINE_QUEUE_WORK']) / 'material'
target = stage / 'target'
temp = stage / 'temp'
for path in (out, target, temp):
    path.mkdir(parents=True, exist_ok=True)
free = shutil.disk_usage(stage).free
if free < 12 * 1024**3:
    raise RuntimeError(f'Need 12 GiB E: free before probe; got {free}')
env = dict(os.environ, CARGO_TARGET_DIR=str(target), TEMP=str(temp), TMP=str(temp),
           ME_MATERIAL_FILTERING_OUT=str(out / 'gpu'), MODULE_ENGINE_RESOURCE_ROOT=str(Path.cwd()))
command = ['cargo', 'test', '--offline', '--locked', '--release', '--target',
           'x86_64-pc-windows-msvc', '-p', 'module-engine-vulkan', '--lib',
           '--no-run', '--message-format=json']
print(json.dumps({'command': command, 'target': str(target), 'temp': str(temp), 'free_before': free}), flush=True)
executables = []
process = subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
with (out / 'build.log').open('w', encoding='utf-8') as log:
    for line in process.stdout:
        print(line, end='', flush=True)
        log.write(line)
        try:
            message = json.loads(line)
        except ValueError:
            continue
        if message.get('reason') == 'compiler-artifact' and message.get('executable'):
            executables.append(Path(message['executable']))
code = process.wait()
if code:
    raise SystemExit(code)
if len(executables) != 1:
    raise RuntimeError(f'Expected one exact test executable: {executables}')
source = executables[0]
saved = out / source.name
shutil.copy2(source, saved)
digest = hashlib.sha256(saved.read_bytes()).hexdigest()
if digest != hashlib.sha256(source.read_bytes()).hexdigest():
    raise RuntimeError('Executable copy differs')
run = [str(saved), 'material_filtering_', '--ignored', '--nocapture', '--test-threads=1']
print(json.dumps({'test_command': run, 'test_exe_sha256': digest}), flush=True)
for package, name, features in [
        ('module-engine-core', 'semantic_texture_mip', []),
        ('module-engine-content', 'mips', ['--features', 'texture-bake'])]:
    check = ['cargo', 'test', '--offline', '--locked', '--release', '--target',
             'x86_64-pc-windows-msvc', '-p', package, *features, '--lib', name,
             '--', '--nocapture', '--test-threads=1']
    print(json.dumps({'regression_command': check}), flush=True)
    subprocess.run(check, env=env, check=True)
regular = [str(saved), '--nocapture', '--test-threads=1']
print(json.dumps({'neighbor_command': regular}), flush=True)
subprocess.run(regular, env=env, check=True)
result = subprocess.run(run, env=env, check=False)
(out / 'execution.json').write_text(json.dumps({
    'build_command': command, 'test_command': run, 'exit_code': result.returncode,
    'executed_exe_sha256': digest, 'source_exe': str(source), 'saved_exe': str(saved),
    'free_before': free, 'free_after': shutil.disk_usage(stage).free}, indent=2))
raise SystemExit(result.returncode)
