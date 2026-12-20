"""Build only the P1 research launcher, offline/locked. Not a measured Play."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
from p1_prepare import job_paths


def main(output):
    root=Path(__file__).resolve().parents[2]
    work,output=job_paths(output,'p1-build')
    shutil.copytree(Path(__file__).resolve().parent/'p1_runner',work)
    manifest=work/'Cargo.toml'
    text=manifest.read_text(encoding='utf-8-sig')
    for name in ['runtime-script','engine-core']:
        text=text.replace('../../../crates/'+name,(root/'crates'/name).as_posix())
    manifest.write_text(text,encoding='utf-8')
    target=work/'target'
    env=dict(os.environ);env['CARGO_TARGET_DIR']=str(target)
    command=['cargo','build','--offline','--locked','--release','--manifest-path',str(manifest),
             '--target-dir',str(target),'--message-format=json-render-diagnostics']
    process=subprocess.run(command,env=env,capture_output=True,timeout=900)
    (output/'cargo.stdout.jsonl').write_bytes(process.stdout)
    (output/'cargo.stderr.log').write_bytes(process.stderr)
    if process.returncode:raise RuntimeError('P1 launcher compile failed')
    rows=[json.loads(line) for line in process.stdout.splitlines() if line.startswith(b'{')]
    exe=[r['executable'] for r in rows if r.get('reason')=='compiler-artifact' and r.get('target',{}).get('name')=='moduleengine-rust-prototype-p1' and r.get('executable')]
    if len(exe)!=1:raise RuntimeError('ambiguous launcher product')
    source=Path(exe[0])
    if not source.is_file() or source.is_symlink() or getattr(source.lstat(),'st_file_attributes',0)&1024:
        raise RuntimeError('nonregular launcher product')
    if not source.resolve(strict=True).is_relative_to(target.resolve(strict=True)):
        raise RuntimeError('launcher product outside private target')
    destination=output/source.name
    digest=hashlib.sha256(source.read_bytes()).hexdigest()
    with source.open('rb') as incoming, destination.open('xb') as saved:
        shutil.copyfileobj(incoming,saved)
    if hashlib.sha256(destination.read_bytes()).hexdigest()!=digest or hashlib.sha256(source.read_bytes()).hexdigest()!=digest:
        raise RuntimeError('launcher copy hash mismatch')
    report={'command':command,'source_snapshot':subprocess.check_output(['git','rev-parse','HEAD'],cwd=root,text=True).strip(),
            'launcher':str(destination),'sha256':digest,'target':str(target),'lock_sha256':hashlib.sha256((work/'Cargo.lock').read_bytes()).hexdigest(),
            'profile':'release launcher; Custom worker defaults separately recorded','benchmark_executed':False}
    (output/'build.json').write_text(json.dumps(report,indent=2),encoding='utf-8')
    print(json.dumps(report,indent=2))

if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('output',type=Path)
    main(parser.parse_args().output)
