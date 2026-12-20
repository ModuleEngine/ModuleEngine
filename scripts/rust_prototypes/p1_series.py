"""Five predeclared preparation pairs. P0 journal module is mandatory."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import time

from p1_preflight import main as control, require
from p1_prepare import job_paths
from p1_run import Runner, prepare_and_admit, run_native, admit_launch, checked_image
from p1_snapshot import Gate, ExecutableLease, Reads
from p1_inputs import observed_inputs, copy_private_sdk
from p0_journal import validate, compare, SCHEMA
from p1_matrix import refusals, updates, native_updates

sys.path.insert(0,str(Path(__file__).resolve().parents[1]))
from bench import judge_metric
from review_snapshot import capture

ORDER=('AB','BA','AB','BA','AB')
REVERSE_ORDER=('BA','AB','BA','AB','BA')


def journal(output,label,value,provenance,outcome=None,inputs=None,fixture_id='p1-scalar-v1'):
    outcome=outcome or {'kind':'accepted','code':'ok'}
    accepted=outcome['kind']=='accepted'
    records=[{'schema':SCHEMA,'domain':'preparation','fixture_id':'p1-scalar-v1',
        'seed':1,'fixed_dt_ns':16666667,'initial_tick':0,'capabilities':['outputs'],
        'initial':{'world':{},'state':{},'files':{}},
        'expected_outcomes':[outcome],'provenance':provenance},
        {'seq':0,'tick':1 if accepted else 0,'input':inputs or {'time':1.0,'base':1.0},'outcome':outcome,
         'before':{'world':{},'state':{}},'after':{'world':{},'state':{}},
         'commands':[],'events':[],'outputs':{'speed':value} if accepted else {},'files':{}}]
    records[0]['fixture_id']=fixture_id
    validate(records)
    (output/(label+'.jsonl')).write_text(''.join(json.dumps(r,sort_keys=True)+'\n' for r in records),encoding='utf-8')
    return records


def main(output):
    work,output=job_paths(output,'p1-series');work.mkdir()
    root=Path(__file__).resolve().parents[2]
    source_binding=capture(root)
    (output/'source.json').write_text(json.dumps(source_binding,indent=2),encoding='utf-8')
    sdk=work/'sdk';sdk_delivery=copy_private_sdk(root,sdk)
    (output/'sdk-copy.json').write_text(json.dumps(sdk_delivery,indent=2),encoding='utf-8')
    # Refusal and real-execution controls run before the longer series, on the
    # same launcher and exact snapshot. A failure stops the series.
    control(output.parent/'p1-preflight',use_series_sdk=True)
    fixture_work=work.parent/'p1-preflight'
    build=json.loads((output.parent/'p1-build'/'build.json').read_text())
    launcher=Path(build['launcher'])
    fixture=fixture_work/'fixture';source=fixture/'source.rs'
    env=dict(os.environ);env['CARGO_TARGET_DIR']=str(fixture_work/'target')
    worker_logs=sorted((fixture_work/'custom-owner').glob('module_engine_worker_*/build.log'))
    worker_locks=sorted((fixture_work/'custom-owner').glob('module_engine_worker_*/Cargo.lock'))
    extra_roots,inputs_report=observed_inputs(sdk,output.parent/'p1-build',fixture_work,env,
        additional_artifacts=[*worker_logs,output.parent/'p1-preflight'/'native-cold'/'cargo.stdout.jsonl'],
        additional_locks=[*worker_locks,fixture_work/'native'/'Cargo.lock'])
    (output/'observed-inputs.json').write_text(json.dumps(inputs_report,indent=2),encoding='utf-8')
    roots={'fixture':fixture,'sdk_crates':sdk/'crates','sdk_lock':sdk/'Cargo.lock',
           'sdk_manifest':sdk/'Cargo.toml','launcher':launcher,**extra_roots}
    receipt=Gate(roots,env,True).expected
    rows=[];journals=[]
    def save():
        (output/'series.json').write_text(json.dumps({'order':ORDER,'rows':rows,
            'metric':'begin input check through first accepted result; includes worker stop and all gate/image reads',
            'not_measured':['UI/native window latency','product filesystem reads','linker invocations','system IO'],
            'source_sha':source_binding['head'],'source_digest':source_binding['source_digest']},indent=2),encoding='utf-8')
    def semantic(label,value,variant,profile):
        provenance={'source_sha':source_binding['head'],'source_digest':source_binding['source_digest'],
            'variant':variant,'profile':profile,'optimization':profile,'observer_mode':'parent-process-IO-counters-only'}
        current=journal(output,label,value,provenance)
        if journals:compare(journals[0],current)
        journals.append(current)
    # A new launcher owns a fresh in-memory store but reuses the private on-disk
    # target from control. This is a separate observation, not a warm pair.
    started=time.perf_counter_ns()
    runner=Runner(launcher,sdk,fixture_work/'custom-owner',env)
    try:
        request={'mode':'prepare_strict','source':source.read_bytes().decode('utf-8'),'asset_root':str(fixture)}
        result,observed=prepare_and_admit(runner,request,roots,env,receipt)
        rows.append({'case':'custom_new_owner_retained_disk','full_process_and_admission_ns':time.perf_counter_ns()-started,
                     'observation':observed,'result':result});save()
        semantic('custom-new-owner',result['observation']['value'],'A','Custom dev opt-level1')
        release=work/'custom-release'
        seal_started=time.perf_counter_ns()
        exported=runner.request({'mode':'export_prepared','export':str(release)})
        require(exported.get('ok'),'series export failed')
        roots['release']=release
        reads=Reads();gate=Gate(roots,env,True);receipt=gate.expected
        image=release/'worker.exe';image_sha=reads.hash(image);manifest=release/'script.json'
        seal_ns=time.perf_counter_ns()-seal_started
        rows.append({'case':'custom_B_publication_and_receipt','cold_ns':seal_ns,
                     'observed_python_file_reads':gate.reads.files+reads.files,
                     'observed_python_bytes_read':gate.reads.bytes+reads.bytes});save()
        matrix_references={};matrix_compared=[]
        def matrix_record(row):
            case=row['case']
            generation={name:(hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None)
                for name,path in {'source':source,'data':fixture/'data.txt','dependency':fixture/'dependency.rs',
                                  'sdk_core':sdk/'crates'/'engine-core'/'src'/'lib.rs'}.items()}
            generation['environment']=row.get('environment_sha256',hashlib.sha256(json.dumps(env,sort_keys=True).encode()).hexdigest())
            row['input_generation']=generation
            accepted=row['outcome']=='accepted'
            value=row.get('result',{}).get('observation',{}).get('value')
            provenance={'source_sha':source_binding['head'],'source_digest':source_binding['source_digest'],
                'variant':case,'profile':'Custom dev opt-level1','optimization':'opt-level1','observer_mode':'functional-control'}
            logical=('data_changed' if case.startswith('data_changed_') else case[:-2] if case.endswith(('_A','_B')) else case)
            records=journal(output,'matrix-'+case,value,provenance,
                outcome={'kind':'accepted' if accepted else 'rejected','code':'ok' if accepted else row['outcome']},
                inputs={'time':1.0,'base':1.0,'generation':generation},fixture_id='p1-'+logical)
            if accepted:
                if logical in matrix_references:
                    compare(matrix_references[logical],records);matrix_compared.append(logical)
                else:matrix_references[logical]=records
            rows.append({'case':'custom_input_matrix','matrix':row});save()
        refusals(runner,source,roots,env,receipt,manifest,image,image_sha,sdk,matrix_record)
        def sample(side,label):
            req={**request,'mode':'prepare_strict' if side=='A' else 'prepare_snapshot','manifest':str(manifest)}
            result,counters=prepare_and_admit(runner,req,roots,env,receipt,
                snapshot_manifest=manifest,snapshot_image=image,snapshot_sha=image_sha)
            semantic(label,result['observation']['value'],side,'Custom dev opt-level1')
            return {'side':side,'full_ms':counters['full_admission_ns']/1e6,'observation':counters,'result':result}
        for side in 'AB':rows.append({'case':'custom_warmup',**sample(side,'custom-warmup-'+side)});save()
        a=[];b=[]
        for index,order in enumerate(ORDER):
            for side in order:
                row=sample(side,'custom-'+str(index)+'-'+side)
                (a if side=='A' else b).append(row['full_ms'])
                rows.append({'case':'custom_pair','series':0,'pair':index,'order':order,**row});save()
        verdict=judge_metric('timing',a,b,True)
        initial_verdict=verdict;repeat_verdict=None
        if verdict['borderline']:
            reverse_a=[];reverse_b=[]
            for index,order in enumerate(REVERSE_ORDER):
                for side in order:
                    row=sample(side,'custom-reverse-'+str(index)+'-'+side)
                    (reverse_a if side=='A' else reverse_b).append(row['full_ms'])
                    rows.append({'case':'custom_pair','series':1,'pair':index,'order':order,**row});save()
            repeat_verdict=judge_metric('timing',reverse_a,reverse_b,True)
            verdict=judge_metric('timing',a+reverse_a,b+reverse_b,True)
        saving=verdict['baseline_median']-verdict['candidate_median']
        rows.append({'case':'custom_verdict','judgement':verdict,'initial_judgement':initial_verdict,'one_reverse_repeat':repeat_verdict,
            'extra_B_publication_ns':seal_ns,'break_even_reuses':math.ceil(seal_ns/1e6/saving) if saving>0 and verdict['verdict']=='better' else None,
            'nominal_projection_reuses':math.ceil(seal_ns/1e6/saving) if saving>0 else None,
            'break_even_scope':'observed cold publication and receipt only; common compilation cost excluded'});save()
        updates(runner,launcher,sdk,fixture_work/'custom-owner',fixture,roots,env,receipt,manifest,image,image_sha,work,matrix_record)
        require(set(matrix_compared)=={'data_changed','function_changed','dependency_baseline','dependency_changed',
            'SDK_changed','environment_changed_new_owner'},'missing Custom matrix semantic pair')
        rows.append({'case':'custom_matrix_semantic_pairs','compared':matrix_compared});save()
    finally:runner.close()
    native=fixture_work/'native';manifest=native/'Cargo.toml'
    for profile in ('dev','release'):
        target=work/('native-'+profile+'-target')
        cold_started=time.perf_counter_ns()
        cold_roots={'native':native,'sdk_crates':sdk/'crates','sdk_lock':sdk/'Cargo.lock',
                    'sdk_manifest':sdk/'Cargo.toml',**extra_roots}
        cold_gate=Gate(cold_roots,env,True)
        exe,cold=run_native(manifest,target,env,output/('native-'+profile+'-cold'),profile=profile)
        with ExecutableLease(exe):
            checked_image(exe,cold['exe_sha256'])
            cold_gate.verify()
            child=subprocess.run([str(exe)],cwd=native,input=b'1 1\n',capture_output=True,env=env,timeout=30)
            require(child.returncode==0,'native cold execution failed')
            first=json.loads(child.stdout)
            require(type(first['value']) is float and first['value']==7.0,'native cold scalar')
            cold_gate.admit_result(first)
        rows.append({'case':'native_cold','profile':profile,'observation':cold,
                     'full_cold_ns':time.perf_counter_ns()-cold_started,'result':first,
                     'gate_file_reads':cold_gate.reads.files,'gate_bytes_read':cold_gate.reads.bytes});save()
        semantic('native-'+profile+'-cold',first['value'],'A','native '+profile)
        release=work/('native-'+profile+'-release');release.mkdir()
        image=release/'p1-native.exe'
        seal_started=time.perf_counter_ns();image.write_bytes(exe.read_bytes())
        checked_image(image,cold['exe_sha256'])
        roots={'native':native,'sdk_crates':sdk/'crates','sdk_lock':sdk/'Cargo.lock',
               'sdk_manifest':sdk/'Cargo.toml','release':release,**extra_roots}
        receipt=Gate(roots,env,True).expected;seal_ns=time.perf_counter_ns()-seal_started
        def sample_native(side,label):
            observed={'cargo_invocations':0,'root_artifacts_built':0,'root_artifacts_fresh':0,
                      'dependency_artifacts_built':0,'dependency_artifacts_fresh':0,'link_invocations':None}
            image_reads=Reads()
            preexecution_gate=Gate.from_receipt(roots,env,receipt)
            guard_ns=0
            def invoke(path):
                nonlocal guard_ns
                guard_started=time.perf_counter_ns()
                with ExecutableLease(path):
                    checked_image(path,cold['exe_sha256'],image_reads)
                    preexecution_gate.verify()
                    guard_ns+=time.perf_counter_ns()-guard_started
                    child=subprocess.run([str(path)],cwd=native,input=b'1 1\n',capture_output=True,env=env,timeout=30)
                    require(child.returncode==0,'native execution failed')
                    return json.loads(child.stdout)
            def launch():
                if side=='A':
                    current,cargo=run_native(manifest,target,env,output/(label+'-cargo'),profile=profile)
                    observed.update(cargo)
                    return invoke(current)
                return invoke(image)
            result,counters=admit_launch(roots,env,image,launch,receipt,
                validator=lambda r:require(type(r['value']) is float and r['value']==7.0,'native scalar mismatch'))
            semantic(label,result['value'],side,'native '+profile)
            return {'side':side,'full_ms':counters['admission_ns']/1e6,'gate':counters,'cargo':observed,'result':result,
                'stand_defence_ns':counters['gate_validation_ns']+guard_ns,
                'launch_without_inner_guard_ns':counters['launch_ns']-guard_ns,
                'preexecution_gate_categories':preexecution_gate.reads.categories,
                'observed_python_file_reads':counters['gate_file_reads']+preexecution_gate.reads.files+image_reads.files+observed.get('observed_python_file_reads',0),
                'observed_python_bytes_read':counters['gate_bytes_read']+preexecution_gate.reads.bytes+image_reads.bytes+observed.get('observed_python_bytes_read',0)}
        for side in 'AB':rows.append({'case':'native_warmup','profile':profile,**sample_native(side,'native-'+profile+'-warmup-'+side)});save()
        a=[];b=[]
        for index,order in enumerate(ORDER):
            for side in order:
                row=sample_native(side,'native-'+profile+'-'+str(index)+'-'+side)
                (a if side=='A' else b).append(row['full_ms'])
                rows.append({'case':'native_pair','profile':profile,'series':0,'pair':index,'order':order,**row});save()
        verdict=judge_metric('timing',a,b,True);initial_verdict=verdict;repeat_verdict=None
        if verdict['borderline']:
            reverse_a=[];reverse_b=[]
            for index,order in enumerate(REVERSE_ORDER):
                for side in order:
                    row=sample_native(side,'native-'+profile+'-reverse-'+str(index)+'-'+side)
                    (reverse_a if side=='A' else reverse_b).append(row['full_ms'])
                    rows.append({'case':'native_pair','profile':profile,'series':1,'pair':index,'order':order,**row});save()
            repeat_verdict=judge_metric('timing',reverse_a,reverse_b,True)
            verdict=judge_metric('timing',a+reverse_a,b+reverse_b,True)
        saving=verdict['baseline_median']-verdict['candidate_median']
        rows.append({'case':'native_verdict','profile':profile,'judgement':verdict,
                     'initial_judgement':initial_verdict,'one_reverse_repeat':repeat_verdict,'extra_B_publication_ns':seal_ns,
                     'break_even_reuses':math.ceil(seal_ns/1e6/saving) if saving>0 and verdict['verdict']=='better' else None,
                     'nominal_projection_reuses':math.ceil(seal_ns/1e6/saving) if saving>0 else None});save()
        if profile=='release':
            native_matrix_references={};native_matrix_compared=[]
            def native_matrix_record(row):
                case=row['case'];accepted=row['outcome']=='accepted'
                provenance={'source_sha':source_binding['head'],'source_digest':source_binding['source_digest'],
                    'variant':case,'profile':'native release','optimization':'Release opt-level3','observer_mode':'functional-control'}
                logical=case[:-2] if case.endswith(('_A','_B')) else case
                records=journal(output,'matrix-'+case,row.get('result',{}).get('value'),provenance,
                    outcome={'kind':'accepted' if accepted else 'rejected','code':'ok' if accepted else row['outcome']},
                    inputs={'time':1.0,'base':1.0,'generation':row['input_generation'],
                            'environment':row['environment_sha256']},fixture_id='p1-'+logical)
                if accepted:
                    if logical in native_matrix_references:
                        compare(native_matrix_references[logical],records);native_matrix_compared.append(logical)
                    else:native_matrix_references[logical]=records
                rows.append({'case':'native_input_matrix','matrix':row});save()
            native_updates(manifest,target,sdk,roots,env,image,receipt,cold['exe_sha256'],work,output,native_matrix_record)
            require(set(native_matrix_compared)=={'native_data','native_function','native_dependency','native_SDK','native_environment'},
                'missing native matrix semantic pair')
            rows.append({'case':'native_matrix_semantic_pairs','compared':native_matrix_compared});save()
    return {'status':'passed','semantic_journals':len(list(output.glob('*.jsonl'))),'paired_semantic_journals':len(journals),'series_per_stratum':5,
            'note':'verdicts may be inconclusive or worse; process success is not a speed verdict'}


if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__);parser.add_argument('output',type=Path)
    print(json.dumps(main(parser.parse_args().output)))
