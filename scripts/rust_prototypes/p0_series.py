"""Queue-only P0 observer comparison with blocking fresh gates in one job.

No executable path can be supplied by the caller. The runner resolves it from all six
successful gate reports and revalidates the source closure and executable bytes.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import time

from p0_preflight import ROOT, preflight
from p0_timeline import account

ORDER = ('clean', 'observed', 'observed', 'clean') * 3
REVERSE_ORDER = ('observed', 'clean', 'clean', 'observed') * 3
FILTER = 'game_ui::tests::p0_native_control'


def read(path):
    return json.loads(path.read_text(encoding='utf-8'))


def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            h.update(block)
    return h.hexdigest()


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


def accepted_gate(path):
    gate = read(path)
    labels = ['sdk','team','stale','cancel','journal-clean','journal-observed']
    if (gate.get('schema') != 'moduleengine.rust-prototype.p0.preflight.v1'
            or not gate.get('passed') or [r['label'] for r in gate.get('runs', [])] != labels
            or set(gate.get('negative_controls', {})) != {'missing_step','false_acceptance','leaked_event','wrong_input'}):
        raise ValueError('missing six successful blocking gates')
    source = read(path.parent / 'source.json')
    if gate['source_sha'] != source['head'] or gate['source_digest'] != source['source_digest']:
        raise ValueError('gate/source identity mismatch')
    artifacts = []
    for run in gate['runs']:
        report = read(Path(run['report']))
        if (report['status'] != 'passed' or report['source']['head'] != source['head']
                or len(report['steps']) != 1 or report['steps'][0].get('passed_count') != 1):
            raise ValueError('gate no longer has an accepted exact test')
        artifact = report['steps'][0]['artifact']
        if artifact != run['artifact'] or artifact['release'] is not True:
            raise ValueError('gate artifact identity changed')
        artifacts.append(artifact)
    if len({a['sha256'] for a in artifacts}) != 1 or len({a['path'] for a in artifacts}) != 1:
        raise ValueError('blocking gates did not use one exact executable')
    exe = Path(artifacts[0]['path']).resolve(strict=True)
    # The binary embeds CARGO_MANIFEST_DIR; preserve that exact source root/cwd.
    roots = {str(Path(r['argv'][2]).parents[1].resolve()) for r in gate['runs']}
    if len(roots) != 1:
        raise ValueError('gate source roots differ')
    root = Path(roots.pop())
    helper = module('p0_series_source', root / 'scripts/review_snapshot.py')
    current = helper.capture(root)
    if current['head'] != source['head'] or current['source_digest'] != source['source_digest']:
        raise ValueError('gate source closure changed')
    if digest(exe) != artifacts[0]['sha256']:
        raise ValueError('gate executable changed')
    target = Path(os.environ['CARGO_TARGET_DIR']).resolve(strict=True)
    if not exe.is_relative_to(target):
        raise ValueError('gate executable escapes this queue job target')
    sys.path.insert(0,str(root/'scripts'))
    verifier = module('p0_series_verify',root/'scripts/verify.py')
    verifier.validate_executable(str(exe),str(target),artifacts[0]['native_host'])
    if os.name == 'nt' and any(p.drive.upper() != 'E:' for p in (root, exe)):
        raise ValueError('source and executable must remain on E')
    return gate, source, root, exe, helper


def sample(output, index, role, source, root, exe, executable_sha):
    destination = output / f'{index:02d}-{role}'
    destination.mkdir()
    env = os.environ.copy()
    env.update(MODULE_ENGINE_VERIFY_SERIAL='1', CARGO_INCREMENTAL='0',
               MODULE_ENGINE_P0_OUTPUT=str(destination), MODULE_ENGINE_P0_OBSERVER=role,
               MODULE_ENGINE_P0_SOURCE_SHA=source['head'],
               MODULE_ENGINE_P0_SOURCE_DIGEST=source['source_digest'])
    if os.name == 'nt':
        for key in ('TEMP', 'TMP', 'CARGO_TARGET_DIR'):
            value = env.get(key)
            if not value or not Path(value).is_absolute() or Path(value).drive.upper() != 'E:':
                raise ValueError(f'{key} must be an absolute isolated E path')
    if digest(exe) != executable_sha:
        raise ValueError('binary changed before measured process')
    argv = [str(exe), FILTER, '--exact', '--ignored', '--nocapture', '--test-threads=1']
    start = time.monotonic_ns()
    with (destination / 'stdout.log').open('wb') as out, (destination / 'stderr.log').open('wb') as err:
        proc = subprocess.run(argv, cwd=root, env=env, stdout=out, stderr=err, timeout=1200, check=False)
    text = (destination / 'stdout.log').read_text(encoding='utf-8', errors='replace')
    stderr = (destination / 'stderr.log').read_text(encoding='utf-8', errors='replace')
    if proc.returncode or not re.search(r'^test result: ok\. 1 passed; 0 failed; 0 ignored;', text, re.M):
        raise ValueError(f'run {index}: one exact real test did not pass')
    if 'SKIP' in text + stderr or 'Vulkan validation ERROR:' in stderr:
        raise ValueError(f'run {index}: skip or Vulkan validation error')
    if digest(exe) != executable_sha:
        raise ValueError('binary changed during measured process')
    control = read(destination / 'control.json')
    samples = control.get('samples', [])
    if len(samples) != 2 or [s['phase'] for s in samples] != [0, 1]:
        raise ValueError('missing equal warmup and warm repeat')
    warm = samples[1]
    warm['preparation_ms'] = (warm['ready_ns']-warm['origin_start_ns'])/1_000_000
    warm['ack_ms'] = (warm['ack_ns']-warm['origin_start_ns'])/1_000_000
    if warm['root_built'] != 0 or warm['root_fresh'] != 1 or warm['hits'] != 1:
        raise ValueError('warm comparison is not a genuine no-build hit')
    for row in samples:
        if (row['observed'] != (role == 'observed') or not row['input_acknowledged']
                or row['controlled_tick'] is None or row['request_tick'] is None
                or row['frame_tick'] < row['controlled_tick'] or row['player'] is None
                or not row['origin_start_ns'] < row['ready_ns'] <= row['ack_ns'] <= row['origin_end_ns']):
            raise ValueError('missing actual acknowledged first control frame')
    if role == 'observed':
        timeline = account(control['trace'], warm['origin_start_ns'], warm['origin_end_ns'])
        required = {'compile','prepare_inputs','seal_from_build','sdk_lease_acquire',
                    'sdk_receipt_verify','sdk_receipt_publish','sdk_output_scan','cargo_fresh_check'}
        if required - timeline['inclusive_by_label_ns'].keys():
            raise ValueError('missing required preparation phase in observed warm hit')
        compile_spans = [s for s in control['trace']['spans'] if s['label']=='compile'
                         and warm['origin_start_ns'] <= s['begin_ns'] <= s['end_ns'] <= warm['origin_end_ns']]
        if len(compile_spans) != 1:
            raise ValueError('expected exactly one warm Custom compilation request')
        compilation = compile_spans[0]
        edges = [warm['origin_start_ns'], compilation['begin_ns'], compilation['end_ns'],
                 warm['ready_ns'], warm['ack_ns'], warm['origin_end_ns']]
        if edges != sorted(edges):
            raise ValueError('observed preparation/control milestones are not ordered')
        timeline['sequential_milestones_ns'] = dict(zip(
            ['before_compile','compile','compile_to_ready','ready_to_ack','ack_to_reported_frame'],
            [b-a for a,b in zip(edges,edges[1:])]))
        timeline['milestones_are_causal_wait_states'] = False
    else:
        if control['trace'] is not None:
            raise ValueError('clean side unexpectedly recorded spans')
        timeline = None
    result = {'index':index,'role':role,'argv':argv,'cwd':str(root),'source_sha':source['head'],
              'source_digest':source['source_digest'],'exe_sha256':executable_sha,
              'process_wall_ns':time.monotonic_ns()-start,'control':str(destination/'control.json'),
              'warmup':samples[0],'warm':warm,'timeline':timeline,
              'logical_sdk_io':None,
              'logical_sdk_io_reason':'No in-scan file/byte counter; phase spans do not prove physical IO or exact bytes read.'}
    (destination / 'invocation.json').write_text(json.dumps(result, indent=2), encoding='utf-8')
    return result


def series(output, gate_path):
    gate, source, root, exe, helper = accepted_gate(gate_path)
    bench = module('p0_series_bench', root / 'scripts/bench.py')
    criteria = {'order':ORDER,'measured_processes':12,'warmup_per_process':1,'warm_samples_per_process':1,
                'blocking_metrics':['preparation_ms','ack_ms','play_to_control_frame_ms'],
                'tracking_metrics':['max_ui_callback_ms','max_callback_interval_ms'],
                'conditional_reverse_order':REVERSE_ORDER,
                'conditional_reverse_trigger':'Exactly once if any first-series blocking Bench metric is borderline; retain both series and combined result; no further repeats.',
                'judge':'scripts/bench.py judge_metric timing blocking=True; only same/better accepted',
                'no_new_product_budget':True,'gate':str(gate_path),'exe_sha256':gate['runs'][0]['artifact']['sha256'],
                'source_sha':source['head'],'source_digest':source['source_digest'],
                'warm_cache':'fresh process/store, equal cold warmup; repeat must built=0 fresh=1 hit=1',
                'scope':'offscreen real Editor workbench, acknowledged completed control frame; no OS scanout'}
    (output/'criteria.json').write_text(json.dumps(criteria,indent=2),encoding='utf-8')
    rows = [sample(output,i,role,source,root,exe,criteria['exe_sha256']) for i,role in enumerate(ORDER)]
    def judge(selected):
        return {key:bench.judge_metric('timing',
                [r['warm'][key] for r in selected if r['role']=='clean'],
                [r['warm'][key] for r in selected if r['role']=='observed'],
                key in criteria['blocking_metrics'])
                for key in criteria['blocking_metrics']+criteria['tracking_metrics']}
    first_metrics = judge(rows)
    reverse_metrics = None
    if any(first_metrics[k]['borderline'] for k in criteria['blocking_metrics']):
        reverse = [sample(output,12+i,role,source,root,exe,criteria['exe_sha256'])
                   for i,role in enumerate(REVERSE_ORDER)]
        reverse_metrics = judge(reverse)
        rows.extend(reverse)
    metrics = judge(rows)
    if len({(r['warm']['player'],r['warm']['device']) for r in rows}) != 1:
        raise ValueError('player or actual device differs')
    after = helper.capture(root)
    if after['source_digest'] != source['source_digest']:
        raise ValueError('source closure changed during series')
    # Paired deltas describe evidence; the existing Bench rule determines admission.
    paired = [rows[i+1]['warm']['play_to_control_frame_ms']-rows[i]['warm']['play_to_control_frame_ms']
              if rows[i]['role']=='clean' else rows[i]['warm']['play_to_control_frame_ms']-rows[i+1]['warm']['play_to_control_frame_ms']
              for i in range(0,len(rows),2)]
    result = {'schema':'moduleengine.rust-prototype.p0.series.v1','criteria':criteria,'runs':rows,
              'blocking_gate_preparation_wall_ns':sum(r['wall_ns'] for r in gate['runs']),
              'first_series_metrics':first_metrics,'conditional_reverse_metrics':reverse_metrics,
              'metrics':metrics,'paired_control_delta_ms':paired,'paired_median_delta_ms':statistics.median(paired),
              'part_outcome_disagreement':{k:{'first':first_metrics[k]['verdict'],'reverse':reverse_metrics[k]['verdict']}
                                           for k in criteria['blocking_metrics']
                                           if reverse_metrics and first_metrics[k]['verdict']!=reverse_metrics[k]['verdict']},
              'accepted':all(metrics[k]['verdict'] in ('same','better') for k in criteria['blocking_metrics']),
              'limitations':['Phase spans are wall intervals, not CPU cycles or kernel I/O.',
                             'Unattributed time is not evidence of idle.',
                             'Ack/frame ticks are asynchronous observations, not fixed-tick equivalence.',
                             'No conclusion about the natural Ubuntu 150 ms failure.']}
    (output/'series.json').write_text(json.dumps(result,indent=2),encoding='utf-8')
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output',type=Path)
    args = parser.parse_args(argv)
    output = args.output.resolve()
    if os.name=='nt' and output.drive.upper()!='E:':
        raise ValueError('all P0 temporary data must remain on E')
    output.mkdir(parents=True,exist_ok=False)
    try:
        gates = output/'gates'
        gates.mkdir()
        preflight(gates)
        gate_path = gates/'preflight.json'
        result = series(output,gate_path)
        print(json.dumps({'accepted':result['accepted'],'runs':len(result['runs']),'metrics':result['metrics']}))
        return 0 if result['accepted'] else 2
    except (ValueError,OSError,KeyError,TypeError,subprocess.SubprocessError) as error:
        (output/'failure.json').write_text(json.dumps({'accepted':False,'error':str(error)}),encoding='utf-8')
        print(str(error),file=sys.stderr)
        return 1


if __name__=='__main__':
    raise SystemExit(main())
