"""Startup observations only. No automatic Save/Apply/Discard; no product verdict."""
import hashlib,json,os,shutil,subprocess,sys,time
from pathlib import Path
ROOT=Path(os.environ['LOCALAPPDATA'])/'MEG5/V'
ORIGINAL=ROOT/'699'
def read(p):return json.loads(Path(p).read_text(encoding='utf-8-sig'))
def write(p,v):Path(p).write_text(json.dumps(v,indent=2)+'\n',encoding='utf-8')
def sha(p):return hashlib.sha256(Path(p).read_bytes()).hexdigest()
def require(ok,reason):
    if not ok:raise RuntimeError(reason)
def run(args,env,log,timeout):
    print('Startup diagnostic:',list(map(str,args)),flush=True)
    with log.open('wb') as f:
        result=subprocess.run(list(map(str,args)),env=env,stdout=f,stderr=subprocess.STDOUT,timeout=timeout)
    return result.returncode

def prepare(out):
    ident=out.parent.parent.name
    require(ident.isdecimal(),'Queue ID required')
    work=ROOT/('diag-'+ident);require(not work.exists(),'Never replace diagnostic evidence');work.mkdir()
    free={d:shutil.disk_usage(d+':/').free for d in ('C','E')}
    require(free['C']>12*1024**3+512*1024**2 and free['E']>.8*1024**3,'Stand headroom')
    commit=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip()
    env=dict(os.environ,CARGO_TARGET_DIR=str(ROOT/'target'),CARGO_INCREMENTAL='0',CARGO_PROFILE_RELEASE_DEBUG='0',TEMP=str(work/'temp'),TMP=str(work/'temp'),MODULE_ENGINE_DIAGNOSTIC_USER_ROOT=str(work/'cli-personal'))
    for name in ('temp','cli-personal','logs'): (work/name).mkdir()
    args=['cargo','build','--offline','--locked','--release','--target','x86_64-pc-windows-msvc','-p','module-engine-editor','--features','verification']
    require(run(args,env,work/'logs/build.log',3600)==0,'Diagnostic build failed')
    full=work/'full';full.mkdir();archive=work/'source.tar'
    require(run(['git','archive','--format=tar','--output',archive,commit],env,work/'logs/archive.log',60)==0,'Archive')
    require(run(['tar.exe','-xf',archive,'-C',full],env,work/'logs/extract.log',60)==0,'Extract')
    editor=full/'ModuleEngine.exe';shutil.copy2(ROOT/'target/x86_64-pc-windows-msvc/release/module-engine-editor.exe',editor)
    dxc=Path(env['MODULE_ENGINE_DXC'])
    for name in ('dxc.exe','dxcompiler.dll','dxil.dll'):shutil.copy2(dxc.parent/name,full/'tools/dxc'/name)
    require(run([editor,'--seal-source-project',full],env,work/'logs/seal.log',120)==0,'Seal')
    project=full/'startup-arpg.json';shutil.copy2(ORIGINAL/'full/v050-arpg.json',project)
    document=read(project)
    for binding in document['game']['scene_assets'].values():
        dst=full/binding['path'];dst.parent.mkdir(parents=True,exist_ok=True);shutil.copy2(ORIGINAL/'full'/binding['path'],dst)
    team=work/'team';shutil.copytree(ORIGINAL/'team',team)
    marker=read(team/'.module-engine-package.json');require(marker['profile']=='team','Actual Team required')
    for field in ('sdk_files','backend_files'):
        for name,expected in marker[field].items():require(sha(team/name)==expected,'Team pin '+name)
    proof=dict(source=commit,work=str(work),editor=str(editor),editor_sha256=sha(editor),full=str(full),team=str(team),team_manifest_sha256=sha(team/'.module-engine-package.json'),team_packaged_editor_sha256=sha(team/'ModuleEngine.exe'),full_project=str(project),team_project=str(team/'project.json'),env={k:env[k] for k in ('CARGO_TARGET_DIR','CARGO_INCREMENTAL','CARGO_PROFILE_RELEASE_DEBUG','TEMP','TMP','MODULE_ENGINE_DIAGNOSTIC_USER_ROOT','MODULE_ENGINE_DXC')},scope='New diagnostic Full Editor opens a genuine copied Team project; packaged Team EXE remains unchanged and is not executed',free_before=free)
    write(out/'prepared.json',proof)

def windows(out):
    p=read(out/'prepared.json');work=Path(p['work']);editor=Path(p['editor']);require(sha(editor)==p['editor_sha256'],'Diagnostic executable changed')
    rows=[]
    for profile in ('full','team'):
        personal=work/(profile+'-personal');personal.mkdir()
        for repeat in ('initial','repeat'):
            case=work/(profile+'-'+repeat);case.mkdir();shot=case/'window.png'
            env=dict(os.environ);env.update(p['env']);env.update(dict(MODULE_ENGINE_DIAGNOSTIC_USER_ROOT=str(personal),MODULE_ENGINE_UI_SCREENSHOT_TO=str(shot),MODULE_ENGINE_CAPTURE_SIZE='1280x960',MODULE_ENGINE_CAPTURE_VIEW='settings',MODULE_ENGINE_CAPTURE_WAIT_READY='1',MODULE_ENGINE_V050_CASE='startup-only',MODULE_ENGINE_V050_EXPECT_ENGINE='true' if profile=='full' else 'false'))
            project=Path(p[profile+'_project']);before=sha(project)
            code=run([editor,project],env,case/'editor.log',150)
            dump=shot.with_suffix('.startup.json');observed=read(dump) if dump.exists() else None
            log=(case/'editor.log').read_text(errors='replace')
            collected=bool(observed and (code==0 or (code==101 and 'assertion failed: !self.has_unsaved_work()' in log)))
            row=dict(profile=profile,repeat=repeat,exit_code=code,collected=collected,observations=observed,editor=str(editor),editor_sha256=sha(editor),opened_project=str(project),project_sha256_before=before,project_sha256_after=sha(project),team_manifest_sha256=sha(Path(p['team'])/'.module-engine-package.json'),output=str(case),scope='Diagnostic collection, not V0.5.0 scenario acceptance')
            require(before==row['project_sha256_after'],'Unexpected authored file publication')
            rows.append(row);write(out/'observations.json',rows)
    write(out/'receipt.json',dict(source=p['source'],prepared=str(out/'prepared.json'),rows=rows,scope='Four initial/repeated startup observations only; startup dirty is data, not a product verdict'))
    require(all(row['collected'] for row in rows),'Incomplete startup observations')

def main():
    out=Path(sys.argv[1]).resolve();out.mkdir(parents=True,exist_ok=True)
    if sys.argv[2]=='prepare':prepare(out)
    elif sys.argv[2]=='windows':windows(out)
    else:raise RuntimeError('Unknown phase')
if __name__=='__main__':main()
