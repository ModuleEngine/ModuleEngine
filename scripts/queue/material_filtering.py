"""Serial audit 07/08 GPU probes; all build/TEMP data belongs to this stage on C:."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

out = Path(sys.argv[1]).resolve()
stage = Path(os.environ['LOCALAPPDATA']) / 'MEP5' / 'material'
target = stage / 'target'
temp = stage / 'temp'
for path in (out, target, temp):
    path.mkdir(parents=True, exist_ok=True)
free = shutil.disk_usage(stage).free
if free < 12 * 1024**3:
    raise RuntimeError(f'Need 12 GiB C: free before probe; got {free}')
env = dict(os.environ, CARGO_TARGET_DIR=str(target), TEMP=str(temp), TMP=str(temp),
           ME_MATERIAL_FILTERING_OUT=str(out / 'gpu'), MODULE_ENGINE_RESOURCE_ROOT=str(Path.cwd()))
command = ['cargo','test','--offline','--locked','--release','--target','x86_64-pc-windows-msvc',
           '-p','module-engine-vulkan','--lib','material_filtering_','--','--ignored','--nocapture','--test-threads=1']
print(json.dumps({'command':command, 'target':str(target), 'temp':str(temp),'free_before':free}),flush=True)
result = subprocess.run(command, env=env, check=False)
exe = list((target / 'x86_64-pc-windows-msvc' / 'release' / 'deps').glob('module_engine_vulkan-*.exe'))
retained=[]
for source in exe:
    dest=out / source.name
    shutil.copy2(source,dest)
    retained.append({'path':str(dest),'sha256':hashlib.sha256(dest.read_bytes()).hexdigest()})
(out/'execution.json').write_text(json.dumps({'command':command,'exit_code':result.returncode,'executables':retained,'free_before':free,'free_after':shutil.disk_usage(stage).free},indent=2))
raise SystemExit(result.returncode)
