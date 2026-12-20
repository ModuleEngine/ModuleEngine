"""One self-contained EXE, full functional admission, clean + observed P2 blocks."""
import argparse,copy,hashlib,json,os,statistics,subprocess,sys,time
from pathlib import Path
from p2_run import MODES,case,configs,inventory,journal,prepare,verify_closed_form
if not __debug__:raise RuntimeError('Assertions must remain enabled')

def orders():
    return [list(MODES) if i%2==0 else list(reversed(MODES)) for i in range(5)]

def semantic(result):
    return {k:result[k] for k in ['last','rows','tick_proofs']}

def pair_orders(candidate):
    return [[candidate,'separate'] if i%2==0 else ['separate',candidate] for i in range(5)]

def needs_confirmation(comparison):
    return any(v.get('blocking') and v.get('borderline') for v in comparison.values())

def select_cases(controls_only):
    cases = list(configs('actor32'))
    if not controls_only:
        return cases
    selected = [
        c for c in cases
        if c['instances'] in (0, 1) and c['work'] == 'fixed'
        and c['sources'] == 'same' and c['read'] == 'empty'
    ]
    if [c['instances'] for c in selected] != [0, 1]:
        raise ValueError('Expected the idle and single-owner control exactly once')
    return selected


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('output', type=Path)
    parser.add_argument('--controls-only', action='store_true',
                        help='Only the idle and one-owner controls, with independent admission')
    a = parser.parse_args()
    root=Path.cwd();out=a.output.resolve();job=out.parent.parent.name;work=Path(os.environ['MODULE_ENGINE_QUEUE_WORK']).resolve()
    assert job.isdecimal() and out==Path('E:/ModuleEngine-queue/results')/job/'artifacts/p2' and work==Path('E:/ModuleEngine-queue/work')/job
    assert not out.exists();out.mkdir();exe,crate,inputs,env=prepare(root,work,out)
    import p0_journal as checker
    sys.path.insert(0,str(root/'scripts'));from bench import judge_metric
    # No external EXE or user-selected receipt is accepted by this CLI.
    seal=env['MODULE_ENGINE_P2_SEALED_SHA'];phases={};admission=[];started=time.monotonic()
    header=dict(phase='control-pairs' if a.controls_only else 'series-all',source_sha=subprocess.check_output(['git','rev-parse','HEAD'],text=True).strip(),source_digest=os.environ['MODULE_ENGINE_QUEUE_SOURCE'],exe_sha256=seal,inputs=inputs)
    def save(current=None):
        (out/'partial-summary.json').write_text(json.dumps(dict(**header,admission=admission,phases=phases,current=current),indent=2))
    for index,c in enumerate(select_cases(a.controls_only)):
        short={**c,'warmup':1,'trace_full':True};reference=None;failures=[]
        for mode in MODES:
            r=case(exe,short,mode,4,'observed',out/f'gate-{index:02}-{mode}',env)
            if 'failure' in r:failures.append(dict(mode=mode,failure=r['failure']));continue
            verify_closed_form(r,4);proof=semantic(r)
            if reference is None:reference=proof
            else:assert proof==reference,'Same-EXE functional modes differ'
            records=journal(r,header['source_sha'],header['source_digest']);checker.validate(records)
            (out/f'gate-{index:02}-{mode}'/'journal.jsonl').write_text('\n'.join(json.dumps(v) for v in records)+'\n')
            bad=copy.deepcopy(records);bad[1]['after']['world']['dependency']+=1
            try:checker.compare(records,bad)
            except checker.InvalidJournal:pass
            else:raise AssertionError('Injected regression admitted')
        admission.append(dict(config=c,failures=failures,admitted=not failures));save(dict(stage='functional',index=index))
    for phase in (['clean'] if a.controls_only else ['clean', 'observed']):
        results=[];phases[phase]=results
        for index,admitted in enumerate(admission):
            c=admitted['config']
            if phase=='observed' and not(c['instances'] in [1,8,32] and c['work']=='fixed' and c['sources']=='same' and c['read']=='compact'):continue
            if phase=='observed' and any(r['config']==c and (r.get('failure') or r.get('excluded') or any('failure'in v for v in r.get('comparisons',{}).values())) for r in phases['clean']):
                results.append(dict(config=c,excluded='Prior clean runtime failure; not rerun as a diagnostic success'));save();continue
            if not admitted['admitted']:
                results.append(dict(config=c,excluded='Same-EXE functional admission failed',failures=admitted['failures']));save();continue
            blocks=[];failure=None
            for block,order in enumerate(orders()):
                metrics={};reference=None
                for mode in order:
                    r=case(exe,c,mode,600,phase,out/f'{phase}-{index:02}-{block}-{mode}',env)
                    if 'failure' in r:failure=dict(block=block,mode=mode,failure=r['failure']);save(dict(config=c,phase=phase,blocks=blocks,partial=metrics,failure=failure));break
                    verify_closed_form(r,600);proof=semantic(r)
                    if reference is None:reference=proof
                    else:assert proof==reference,'Complete canonical stream differs'
                    xs=r['samples_ns'];metrics[mode]=dict(mean_ms=statistics.mean(xs)/1e6,p95_ms=sorted(xs)[569]/1e6,memory=r['peak_sampled_tree_working_set'],cpu_ms=r['cpu_tree_100ns']/10000)
                    save(dict(config=c,phase=phase,block=block,order=order,partial=metrics))
                if failure:break
                blocks.append(dict(order=order,metrics=metrics))
            if failure:
                results.append(dict(config=c,failure=failure,partial_blocks=blocks));save();continue
            comparisons={}
            confirmation={}
            for mode in MODES[1:]:
                comparisons[mode]={k:judge_metric('memory' if k=='memory' else 'timing',[b['metrics']['separate'][k] for b in blocks],[b['metrics'][mode][k] for b in blocks],k!='cpu_ms') for k in ['mean_ms','p95_ms','memory','cpu_ms']}
                if phase=='clean' and needs_confirmation(comparisons[mode]):
                    reverse=[];repeat_failure=None
                    for repeat,order in enumerate(pair_orders(mode)):
                        data={}
                        for side in order:
                            r=case(exe,c,side,600,phase,out/f'confirm-{index:02}-{mode}-{repeat}-{side}',env)
                            if 'failure' in r:repeat_failure=dict(repeat=repeat,side=side,failure=r['failure']);break
                            verify_closed_form(r,600);assert semantic(r)==reference,'Reverse confirmation semantics differ'
                            samples=r['samples_ns'];data[side]=dict(mean_ms=statistics.mean(samples)/1e6,p95_ms=sorted(samples)[569]/1e6,memory=r['peak_sampled_tree_working_set'],cpu_ms=r['cpu_tree_100ns']/10000)
                        save(dict(config=c,phase=phase,confirming=mode,repeat=repeat,order=order,partial=data,failure=repeat_failure))
                        if repeat_failure:break
                        reverse.append(dict(order=order,metrics=data))
                    original=comparisons[mode]
                    confirmation[mode]=dict(original=original,reverse_blocks=reverse,failure=repeat_failure,policy='Exactly one candidate-first reverse five-block confirmation; no retry loop')
                    if repeat_failure:comparisons[mode]=dict(failure=repeat_failure,verdict='failed',blocking=True)
                    else:
                        combined=blocks+reverse
                        comparisons[mode]={k:judge_metric('memory' if k=='memory' else 'timing',[b['metrics']['separate'][k] for b in combined],[b['metrics'][mode][k] for b in combined],k!='cpu_ms') for k in ['mean_ms','p95_ms','memory','cpu_ms']}
            results.append(dict(config=c,blocks=blocks,comparisons=comparisons,confirmation=confirmation,baseline='One separate sample per original block, correlated across four comparisons'));save()
    assert inventory(crate)==inputs and hashlib.sha256(exe.read_bytes()).hexdigest()==seal
    failures=sum(bool(r.get('failure') or r.get('excluded') or any('failure'in v for v in r.get('comparisons',{}).values())) for rows in phases.values() for r in rows)
    (out/'summary.json').write_text(json.dumps(dict(**header,admission=admission,phases=phases,failed_configurations=failures,elapsed_seconds=time.monotonic()-started,scope='Synthetic snapshots, no Editor/Player/GPU; timing inconclusive is not acceptance'),indent=2))
    if failures:raise SystemExit('Independent rows retained; failed configurations have no admission')

if __name__=='__main__':main()
