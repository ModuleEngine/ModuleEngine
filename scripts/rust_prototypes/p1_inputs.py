"""Observed Cargo source and tool/config fingerprints, not a Cargo sandbox."""
import json
import hashlib
import os
from pathlib import Path
import subprocess
import tarfile
import time
from p1_snapshot import OptionalFile, Refused
from p1_prepare import registry_identities


def copy_private_sdk(snapshot,destination):
    """Exact tracked SDK fixture, only at this job's fixed P1 location."""
    temp=Path(os.environ['TEMP']).resolve(strict=True)
    if temp!=Path('E:/ModuleEngine-queue/work')/temp.parent.name/'tmp' or not temp.parent.name.isdecimal():
        raise Refused('unverifiable: private SDK job identity')
    expected=temp.parent/'p1-series'/'sdk'
    if destination.resolve()!=expected or destination.exists():
        raise Refused('unverifiable: private SDK path or existing copy')
    destination.mkdir()
    started=time.perf_counter_ns();entries={};total=0
    head=subprocess.check_output(['git','-C',str(snapshot),'rev-parse','HEAD'],text=True).strip()
    for row in subprocess.check_output(['git','-C',str(snapshot),'ls-tree','-rz',head]).split(b'\0'):
        if not row:continue
        attributes,name=row.split(b'\t');mode,kind,oid=attributes.split()
        path=name.decode('utf-8')
        if path.split('/')[0] in ('.git','target','outputs','work'):continue
        if kind!=b'blob' or mode not in (b'100644',b'100755'):
            raise Refused('unverifiable: SDK source is not a regular Git blob')
        incoming=snapshot/path
        if incoming.is_symlink():raise Refused('unverifiable: linked SDK source')
        payload=incoming.read_bytes()
        actual=hashlib.sha1(b'blob '+str(len(payload)).encode()+b'\0'+payload).hexdigest().encode()
        if actual!=oid:raise Refused('unverifiable: SDK source changed before copy')
        target=destination/path;target.parent.mkdir(parents=True,exist_ok=True)
        target.write_bytes(payload)
        digest=hashlib.sha256(payload).hexdigest()
        if hashlib.sha256(target.read_bytes()).hexdigest()!=digest:raise Refused('unverifiable: SDK copy differs')
        entries[path]=digest;total+=len(payload)
    report={'source_sha':head,'destination':str(destination),'files':entries,'bytes':total,
            'setup_ns':time.perf_counter_ns()-started,'source_modified':False}
    (destination.parent/'sdk-copy.json').write_text(json.dumps(report,indent=2),encoding='utf-8')
    return report


def verify_private_sdk(destination,snapshot):
    receipt=json.loads((destination.parent/'sdk-copy.json').read_text())
    head=subprocess.check_output(['git','-C',str(snapshot),'rev-parse','HEAD'],text=True).strip()
    if receipt['source_sha']!=head or Path(receipt['destination'])!=destination:
        raise Refused('unverifiable: private SDK receipt identity')
    for name,digest in receipt['files'].items():
        path=destination/name
        if not path.resolve().is_relative_to(destination) or path.is_symlink() or hashlib.sha256(path.read_bytes()).hexdigest()!=digest:
            raise Refused('unverifiable: private SDK receipt changed')
    actual={p.relative_to(destination).as_posix() for p in destination.rglob('*') if p.is_file()}
    if actual!=set(receipt['files']):raise Refused('unverifiable: private SDK membership changed')
    return receipt


def verify_registry_archive(source,identity,locked):
    registry,package=identity.rsplit('#',1)
    name,version=package.rsplit('@',1)
    checksum=locked.get((name,version,registry))
    if checksum is None:raise Refused('unverifiable: observed registry package absent from lock')
    archive=source.parents[2]/'cache'/source.parent.name/(name+'-'+version+'.crate')
    if not archive.is_file():raise Refused('unverifiable: missing locked registry archive')
    if hashlib.sha256(archive.read_bytes()).hexdigest()!=checksum:
        raise Refused('unverifiable: registry archive differs from Cargo.lock')
    expected=set()
    with tarfile.open(archive,'r:gz') as package_tar:
        for member in package_tar:
            parts=member.name.split('/')
            if not parts or parts[0]!=name+'-'+version or any(p in ('','..','.') for p in parts) or '\\' in member.name:
                raise Refused('unverifiable: unsafe registry archive member')
            if member.isdir():continue
            if not member.isfile():raise Refused('unverifiable: nonregular registry archive member')
            relative='/'.join(parts[1:])
            if not relative:raise Refused('unverifiable: missing archive file name')
            path=source/relative
            if not path.is_file() or path.is_symlink():raise Refused('unverifiable: registry source missing')
            payload=package_tar.extractfile(member).read()
            if hashlib.sha256(path.read_bytes()).digest()!=hashlib.sha256(payload).digest():
                raise Refused('unverifiable: unpacked registry source differs from locked archive')
            expected.add(relative)
    actual={p.relative_to(source).as_posix() for p in source.rglob('*') if p.is_file()}
    if actual-expected-{'.cargo-ok'} or expected-actual:
        raise Refused('unverifiable: unexpected unpacked registry membership')
    return archive,checksum,len(expected)


def observed_inputs(snapshot,build_output,work,environment,additional_artifacts=(),additional_locks=()):
    started=time.perf_counter_ns()
    roots={}
    packages={}
    locked={(name,version,registry):checksum for name,version,registry,checksum
            in registry_identities((snapshot/'Cargo.lock').read_text(encoding='utf-8'))}
    observed_by_file={}
    for artifact_file in (build_output/'cargo.stdout.jsonl',*additional_artifacts):
        observed=set()
        for raw in artifact_file.read_bytes().splitlines():
            try:row=json.loads(raw)
            except ValueError:continue
            if row.get('reason')!='compiler-artifact':continue
            identity=row.get('package_id','')
            if not identity.startswith('registry+'):continue
            observed.add(identity)
            manifest=Path(row['manifest_path']).resolve(strict=True)
            previous=packages.setdefault(identity,manifest.parent)
            if not os.path.samefile(previous,manifest.parent):raise Refused('unverifiable: ambiguous registry source')
        observed_by_file[str(artifact_file)]=sorted(observed)
    if not packages:raise Refused('unverifiable: no observed registry input')
    archives=[]
    for index,(identity,path) in enumerate(sorted(packages.items())):
        archive,checksum,file_count=verify_registry_archive(path,identity,locked)
        roots['registry_'+str(index).zfill(3)]=path
        roots['registry_archive_'+str(index).zfill(3)]=archive
        archives.append({'identity':identity,'archive':str(archive),'sha256':checksum,'source_files':file_count})
    commands={}
    for name,args in [('rustc',['-vV']),('cargo',['-vV']),('rustc_sysroot',['--print','sysroot'])]:
        tool='rustc' if name.startswith('rustc') else 'cargo'
        result=subprocess.run([tool,*args],env=environment,capture_output=True,timeout=30)
        if result.returncode:raise Refused('unverifiable: toolchain fingerprint failed')
        commands[name]=result.stdout.decode('utf-8').strip()
    sysroot=Path(commands['rustc_sysroot']).resolve(strict=True)
    # Fingerprint actual selected toolchain binaries, not just rustup proxies.
    for name in ('rustc','cargo'):
        path=sysroot/'bin'/(name+'.exe' if os.name=='nt' else name)
        if not path.is_file():raise Refused('unverifiable: selected toolchain binary missing')
        roots['toolchain_'+name]=path
    for index,path in enumerate(sorted((sysroot/'bin').glob('*rustc_driver*.dll'))):
        roots['toolchain_driver_'+str(index)]=path
    cargo_home=Path(environment.get('CARGO_HOME',str(Path.home()/'.cargo')))
    if not cargo_home.is_absolute():raise Refused('unverifiable: relative Cargo home')
    configs={cargo_home/'config',cargo_home/'config.toml'}
    # Known invocation ancestry only. Arbitrary generator/discovered inputs are
    # outside this experiment and must not be described as comprehensively sealed.
    for directory in (snapshot,work,work.parent):
        for parent in (directory,*directory.parents):
            configs.update((parent/'.cargo'/'config',parent/'.cargo'/'config.toml'))
    for index,path in enumerate(sorted(configs)):
        roots['config_'+str(index).zfill(3)]=OptionalFile(path)
    report={'registry_packages':[{ 'identity':name,'path':str(path)} for name,path in sorted(packages.items())],
        'verified_locked_archives':archives,
        'observed_by_artifact_file':observed_by_file,
        'locked_registry_not_observed':{str(path):sorted(source+'#'+name+'@'+version
            for name,version,source,checksum in registry_identities(path.read_text(encoding='utf-8'))
            if source+'#'+name+'@'+version not in packages) for path in additional_locks},
        'toolchain':commands,'configuration_paths':[str(p) for p in sorted(configs)],
        'fingerprint_setup_ns':time.perf_counter_ns()-started,
        'applicability':'controlled fixture, fixed host/feature set, and union of actually observed registry/tool/config inputs only',
        'excluded':['arbitrary Cargo generators and undeclared inputs','hostile source/toolchain ABA in an unheld read window'],
        'product_policy_changed':False}
    return roots,report
