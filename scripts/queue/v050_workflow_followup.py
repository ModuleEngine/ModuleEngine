"""Indexed disposable workflow fixtures, with an explicitly identified prior native build.

Preparation consumes immutable prepared.json + startup observations, not a queue ID.
Only asset_manifest is adopted from the ordinary observed index. No dirty reset.
Use a separately reviewed passive operator wrapper for the windows phase.
"""
import importlib.util
import copy
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
spec=importlib.util.spec_from_file_location('v050_route',Path(__file__).with_name('v050_practical.py'))
v=importlib.util.module_from_spec(spec);spec.loader.exec_module(v)

def clean_fixture(project, observations, profile):
    before=v.read(project)
    candidates=[r for r in observations if r['profile']==profile and r['repeat']=='initial']
    v.require(len(candidates)==1,'Unique initial native observation required')
    row=candidates[0]
    v.require(row['project_sha256_before']==row['project_sha256_after']==v.digest(project),'Native input provenance differs')
    states=row['observations']['observations']
    state=states[-1]['state'];saved=state['saved'];current=state['document']
    # Native state is hydrated; the on-disk split document is preserved separately.
    raw_before=copy.deepcopy(before)
    delta=[key for key in set(saved)|set(current) if saved.get(key)!=current.get(key)]
    v.require(delta==['asset_manifest'],'Only observed initial indexing may initialize fixture')
    indexed=current['asset_manifest']
    old=before.get('asset_manifest') or {'schema_version':1,'assets':{}}
    for key,value in old['assets'].items():
        v.require(indexed['assets'].get(key)==value,'Existing asset identity/payload changed')
    for key,asset in indexed['assets'].items():
        relative=Path(asset['path'])
        v.require(not relative.is_absolute() and not relative.drive and '..' not in relative.parts,'Unsafe indexed path')
        file=(project.parent/relative).resolve()
        v.require(file.is_relative_to(project.parent.resolve()) and file.is_file(),'Indexed resource escapes/missing')
        v.require(v.digest(file)==asset['sha256'],'Indexed resource hash differs')
    before['asset_manifest']=indexed
    v.write(project,before)
    projected=v.read(project);projected['asset_manifest']=raw_before.get('asset_manifest')
    v.require(projected==raw_before,'Split fixture changed beyond its manifest')
    return dict(before_sha256=row['project_sha256_before'],after_sha256=v.digest(project),asset_manifest=indexed,
                scope='Explicit disposable fixture initialization from native background index; not an authored save',
                observed_history=state['history'],observed_history_cursor=state['history_cursor'])

def prepare(out,config):
    p=v.read(config['prepared']);observations=v.read(config['observations'])
    v.require(p['source']==config['executable_source'],'Incorrect native source')
    v.require(p['editor_sha256']==config['editor_sha256']==v.digest(p['editor']),'Incorrect diagnostic native executable')
    ident=out.parent.parent.name;v.require(ident.isdecimal(),'Queue ID required')
    job=Path(os.environ['MODULE_ENGINE_QUEUE_WORK'])
    root=job/('workflow-'+ident);v.require(not root.exists(),'Never overwrite evidence')
    v.require(shutil.disk_usage(job).free>12*1024**3,'Insufficient isolated fixture headroom')
    root.mkdir();full=root/'full';team=root/'team'
    shutil.copytree(p['full'],full);shutil.copytree(p['team'],team)
    editor=full/Path(p['editor']).name
    v.require(v.digest(editor)==p['editor_sha256'],'Copied executable differs')
    native_source=p['source']
    env=dict(os.environ,MODULE_ENGINE_DIAGNOSTIC_USER_ROOT=str(root/'cli-personal'),
             CARGO_TARGET_DIR=str(job/'target'),CARGO_INCREMENTAL='0',CARGO_PROFILE_RELEASE_DEBUG='0',
             TEMP=str(root/'temp'),TMP=str(root/'temp'))
    (root/'cli-personal').mkdir();(root/'temp').mkdir()
    if config.get('rebuild_native'):
        native_source=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip()
        v.run(['cargo','build','--offline','--locked','--release','--target','x86_64-pc-windows-msvc',
               '-p','module-engine-editor','--features','verification'],Path.cwd(),env,root/'build.log',3600)
        archive=root/'current-source.tar'
        v.run(['git','archive','--format=tar','--output',archive,native_source],Path.cwd(),env,root/'archive.log')
        v.run(['tar.exe','-xf',archive,'-C',full],Path.cwd(),env,root/'extract.log')
        shutil.copy2(job/'target/x86_64-pc-windows-msvc/release/module-engine-editor.exe',editor)
        v.run([editor,'--seal-source-project',full],full,env,root/'seal.log')
    projects={'full':full/Path(p['full_project']).name,'team':team/Path(p['team_project']).name}
    initialized={profile:clean_fixture(project,observations,profile) for profile,project in projects.items()}
    peers={profile:str(v.prepare_recent_peer(project)) for profile,project in projects.items()}
    marker=v.read(team/'.module-engine-package.json');v.require(marker['profile']=='team','Real Team required')
    for field in ('sdk_files','backend_files'):
        for name,expected in marker[field].items():v.require(v.digest(team/name)==expected,'Team pin '+name)
    v.require(v.digest(team/'ModuleEngine.exe')==p['team_packaged_editor_sha256'],'Team packaged executable changed')
    control=full/'control-no-arpg';control.mkdir()
    v.run([editor,'--new-puzzle',control/'project.json'],full,env,root/'new-control.log')
    d=v.read(control/'project.json');v.fixture_manifest(d);v.write(control/'project.json',d)
    proof=dict(driver_source=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip(),
               executable_source=native_source,index_observation_source=p['source'],editor_sha256=v.digest(editor),root=str(root),full=str(full),team=str(team),
               editor=str(editor),projects={k:str(val) for k,val in projects.items()},control=str(control/'project.json'),
               initialized=initialized,recent_peers=peers,selected_cases=config.get('cases'),selected_capabilities=config.get('capabilities'),team_manifest_sha256=v.digest(team/'.module-engine-package.json'),
               team_packaged_editor_sha256=v.digest(team/'ModuleEngine.exe'),
               input_prepared_sha256=v.digest(config['prepared']),input_observations_sha256=v.digest(config['observations']),
               scope='Diagnostic Full Editor opens genuine Team copy under detected Team permissions; packaged Team executable not replaced or executed')
    v.write(out/'prepared.json',proof)

def authored_inventory(root):
    # Match the declared native cache namespaces; history, bindings and seals stay in scope.
    return {file.relative_to(root).as_posix():v.digest(file) for file in sorted(root.rglob('*'))
            if file.is_file() and not {'.work','.user'}.intersection(file.relative_to(root).parts)}

def capture_unchanged(roots, baseline, editor, project, out, env, **kwargs):
    before={name:authored_inventory(root) for name,root in roots.items()}
    personal=out/'personal'
    evidence={'excluded_cache_namespaces':['.work','.user'],'roots':{k:str(v) for k,v in roots.items()},
              'baseline':baseline,'before':before,'personal_before':v.inventory(personal) if personal.exists() else {}}
    if before!=baseline:
        evidence['after']=before;evidence['personal_after']=evidence['personal_before']
        out.mkdir();v.write(out/'both-roots.json',evidence)
        return {'directory':str(out),'report':{'passed':False},'error':'Not launched: authored roots differ from immutable baseline','both_roots_evidence':str(out/'both-roots.json')}
    try:
        row=v.captured(editor,project,out,env,**kwargs)
    finally:
        evidence['after']={name:authored_inventory(root) for name,root in roots.items()}
        evidence['personal_after']=v.inventory(personal) if personal.exists() else {}
        out.mkdir(exist_ok=True);v.write(out/'both-roots.json',evidence)
    row['both_roots_evidence']=str(out/'both-roots.json')
    if evidence['after']!=before:
        row['report']['passed']=False
        row['authored_roots_error']='Source or target authored files/history/binding changed'
    return row

def windows(out):
    p=v.read(out/'prepared.json');root=Path(p['root']);editor=Path(p['editor'])
    v.require(p['driver_source']==subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip(),'Driver source changed')
    v.require(v.digest(editor)==p['editor_sha256'],'Native executable changed')
    roots={name:Path(p[name]) for name in ('full','team')}
    baseline={name:authored_inventory(root) for name,root in roots.items()}
    v.write(root/'authored-baseline.json',baseline)
    rows=[]
    # Controls precede the independent scenarios. Material26 are deliberately not rerun.
    scenarios=('startup-only','discovery','open-other','recent-other','cancel-open','hidden-json-cancel',
      'hidden-inspector-cancel','hidden-inspector-recent','hidden-inspector-failure','hidden-gameplay-cancel',
      'hidden-gameplay-recent','hidden-gameplay-failure','hidden-tool-cancel','hidden-tool-recent','hidden-tool-failure',
      'picker-cancel','open-failure','save-failure')
    selected=p.get('selected_cases')
    if selected is None:selected=[(profile,case) for case in scenarios for profile in ('full','team')]
    v.require(isinstance(selected,list) and selected and all(isinstance(pair,(list,tuple)) and len(pair)==2 and pair[0] in ('full','team') and pair[1] in scenarios for pair in selected),'Invalid explicit cases')
    v.require(len({tuple(pair) for pair in selected})==len(selected),'Duplicate explicit cases')
    for profile,case in selected:
        project=Path(p['projects'][profile]);target=Path(p['projects']['team' if profile=='full' else 'full'])
        row=capture_unchanged(roots,baseline,editor,project,root/(profile+'-'+case),os.environ,case=case,
                 target=v.scenario_target(profile,case,project,target),
                 expected=v.profile_expectation(profile,case)['after']=='Full')
        v.validate_profile_evidence(row,profile,case);rows.append(row)
        v.write(root/'result.json',dict(provenance=p,cases=rows))
    if p.get('selected_cases') is None:
        rows.append(capture_unchanged(roots,baseline,editor,Path(p['control']),root/'discovery-no-ARPG',os.environ,case='discovery'))
    capabilities=p.get('selected_capabilities')
    if capabilities is None:capabilities=('Audio playback service','ARPG player intentions','ARPG sound events','ARPG host integration') if p.get('selected_cases') is None else ()
    v.require(len(set(capabilities))==len(capabilities) and all(label in ('Audio playback service','ARPG player intentions','ARPG sound events','ARPG host integration') for label in capabilities),'Invalid capability selection')
    for label in capabilities:
        rows.append(capture_unchanged(roots,baseline,editor,Path(p['projects']['full']),root/('discovery-'+label.replace(' ','-')),
                      os.environ,case='discovery',capability=label))
    for row in rows:
        if not row['report']['passed']:continue
        try:
            discovery=row['report'].get('discovery')
            if not discovery:continue
            v.require(discovery['internal_inventory_is_not_author_visibility'] is True,'Internal inventory cannot establish author access')
            v.require(any(item['record']['id']=='game.input' for item in discovery['records']),'Missing stable game.input capability')
            labels={item['record']['metadata']['label'] for item in discovery['records']}
            v.require(labels=={'Audio playback service','ARPG player intentions','ARPG sound events','ARPG host integration'},'Incomplete inventory')
            cues=discovery['audio_cues'];audio=[r for r in discovery['requests'] if r['id']=='audio.wav']
            if row['directory'].endswith('discovery-no-ARPG'):
                v.require(not cues and not audio,'Non-ARPG control requests ARPG sound')
            else:
                v.require(len(cues)==4 and len(audio)==1,'Missing real cues/audio request')
                config=audio[0]['config']
                v.require(config['event']=='Sound' and config['cue_field']=='cue','Wrong event/cue contract')
                for cue in cues:
                    v.require(isinstance(cue['resource_sha256'].get('Ok'),str),'Unresolved cue resource')
                    v.require(config['cues'][cue['event']]==cue['cue_path'] and cue['cue_path'] in audio[0]['asset_references'],'Cue resource mismatch')
            if not discovery['author_can_open_overview']:
                v.require(discovery['denied_overview_attempt']=='Engine editor unavailable in this distribution','Team access not exercised')
        except (KeyError,ValueError,TypeError,RuntimeError) as error:
            row['report']['passed']=False;row['validation_error']=str(error)
    v.write(root/'result.json',dict(provenance=p,cases=rows,scope='Native workflow callbacks and PNG, not OS picker input or novice acceptance'))
    v.write(out/'receipt.json',dict(provenance=p,result=str(root/'result.json'),sha256=v.digest(root/'result.json'),cases=len(rows)))
    v.require(all(r['report']['passed'] for r in rows),'Workflow followup FAILED; independent cases retained')

def main():
    out=Path(sys.argv[1]).resolve();out.mkdir(parents=True,exist_ok=True)
    if sys.argv[2]=='prepare':prepare(out,v.read(sys.argv[3]))
    elif sys.argv[2]=='windows':windows(out)
    else:raise RuntimeError('Unknown phase')
if __name__=='__main__':main()
