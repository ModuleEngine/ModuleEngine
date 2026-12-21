"""Generate P1 standalone lock in owned queue work; never edit the snapshot."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import subprocess


def registry_identities(text):
    identities=set()
    for part in text.split('[[package]]')[1:]:
        values={}
        for field in ('name','version','source','checksum'):
            matches=re.findall(r'^'+field+r' = "([^"\n]+)"$',part,re.M)
            if len(matches)>1:raise RuntimeError('ambiguous lock field '+field)
            values[field]=matches[0] if matches else None
        if not values['name'] or not values['version']:raise RuntimeError('incomplete lock identity')
        if values['source']:
            if not values['source'].startswith('registry+') or not values['checksum']:
                raise RuntimeError('unsupported non-registry dependency')
            identities.add(tuple(values[field] for field in ('name','version','source','checksum')))
    return identities


def job_paths(output, stage):
    if not re.fullmatch(r'p1-[a-z0-9-]+',stage):
        raise RuntimeError('invalid stage name')
    queue = Path('E:/ModuleEngine-queue').resolve(strict=True)
    if queue.drive.upper() != 'E:':
        raise RuntimeError('queue must remain on E')
    temp = Path(os.environ['TEMP']).resolve(strict=True)
    if temp.name != 'tmp' or not temp.parent.name.isdecimal():
        raise RuntimeError('unverifiable queue TEMP identity')
    ident = temp.parent.name
    if temp != queue/'work'/ident/'tmp':
        raise RuntimeError('TEMP must be this queue work/ID/tmp')
    expected_output = queue/'results'/ident/'artifacts'/stage
    output = output.resolve()
    if output != expected_output:
        raise RuntimeError('refuse output outside exact job artifact directory')
    work = temp.parent/stage
    if work.exists() or output.exists():
        raise RuntimeError('refuse existing preparation or artifact release')
    for path in [temp, temp.parent, temp.parent.parent, expected_output.parent]:
        if getattr(path.lstat(), 'st_file_attributes', 0) & 1024 or path.is_symlink():
            raise RuntimeError('refuse reparse queue path')
    if shutil.disk_usage(work.parent).free < 12 * 1024**3:
        raise RuntimeError('insufficient-space: P1 requires12GiB before preparation')
    output.mkdir(parents=False, exist_ok=False)
    return work, output


def prepare(output):
    source = Path(__file__).resolve().parent
    snapshot = Path(__file__).resolve().parents[2]
    work, output = job_paths(output, "p1-prepare")
    original = source / 'p1_runner'
    shutil.copytree(original, work)
    manifest = work/'Cargo.toml'
    text = manifest.read_text(encoding='utf-8-sig')
    for name in ['runtime-script','engine-core']:
        text = text.replace('../../../crates/'+name, (snapshot/'crates'/name).as_posix())
    manifest.write_text(text, encoding='utf-8')
    env = dict(os.environ)
    env['CARGO_TARGET_DIR'] = str(work.parent/'p1-target')
    seed = (snapshot/'Cargo.lock').read_bytes()
    (work/'Cargo.lock').write_bytes(seed)
    command = ['cargo','metadata','--offline','--format-version=1','--manifest-path',str(manifest)]
    result = subprocess.run(command, env=env, capture_output=True, timeout=180)
    (output/'metadata.stdout.json').write_bytes(result.stdout)
    (output/'metadata.stderr.log').write_bytes(result.stderr)
    if result.returncode:
        raise RuntimeError('offline seeded metadata resolution failed')
    lock = work/'Cargo.lock'
    seed_identities=registry_identities(seed.decode('utf-8'))
    resolved=registry_identities(lock.read_text(encoding='utf-8'))
    difference=sorted(resolved-seed_identities)
    if difference:raise RuntimeError('resolved dependency differs from fixed root: '+repr(difference))
    shutil.copy2(lock, output/'Cargo.lock')
    report = {'schema':'moduleengine.p1.prepare.v1','command':command,'exit':result.returncode,
              'snapshot':str(snapshot),'work':str(work),'source_snapshot_sha':subprocess.check_output(['git','rev-parse','HEAD'],cwd=snapshot,text=True).strip(),
              'registry_count':len(resolved),'registry_subset_with_checksums':not difference,
              'seed_lock_sha256':hashlib.sha256(seed).hexdigest(),
              'lock_sha256':hashlib.sha256(lock.read_bytes()).hexdigest(),
              'build_executed':False,'note':'Dependency resolution only; not a performance result.'}
    (output/'prepare.json').write_text(json.dumps(report,indent=2),encoding='utf-8')
    return report

if __name__ == '__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output',type=Path)
    print(json.dumps(prepare(parser.parse_args().output),indent=2))
