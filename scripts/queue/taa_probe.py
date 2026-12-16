"""Serialized offscreen TAA baseline/candidate probe; no Player timing claim."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess

p = argparse.ArgumentParser()
p.add_argument('output', type=Path)
a = p.parse_args()
a.output.mkdir(parents=True, exist_ok=True)
owned = Path(os.environ['LOCALAPPDATA']) / 'MEP5' / 'taa'
owned.mkdir(parents=True, exist_ok=True)
free = shutil.disk_usage(owned).free
if free < 10 * 1024**3:
    raise SystemExit(f'C target budget needs 10 GiB free, observed {free}')
env = os.environ.copy()
env['CARGO_TARGET_DIR'] = str(owned / 'target')
env['TEMP'] = env['TMP'] = str(owned / 'tmp')
Path(env['TEMP']).mkdir(exist_ok=True)
env['ME_TAA_PROBE_OUTPUT'] = str(a.output.resolve())
command = ['cargo', 'test', '--offline', '--locked', '--release', '--target', 'x86_64-pc-windows-msvc', '-p', 'module-engine-vulkan', '--lib', 'taa_cost_probe', '--', '--ignored', '--nocapture', '--test-threads=1']
(a.output / 'invocation.json').write_text(json.dumps({'command': command, 'target': env['CARGO_TARGET_DIR'], 'free_before': free}, indent=2))
subprocess.run(command, env=env, check=True)
