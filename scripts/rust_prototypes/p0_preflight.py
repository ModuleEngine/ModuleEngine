"""Queue-only short P0 gates, before any observation timing series."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import time

from p0_journal import compare, load

ROOT = Path(__file__).resolve().parents[2]


def profile(output, label, name, role, snapshot):
    destination = output / label
    destination.mkdir(parents=True, exist_ok=False)
    report_root = ROOT / 'outputs' / 'rust-p0' / label
    prior = set(report_root.glob('*/result.json'))
    env = os.environ.copy()
    env.update(MODULE_ENGINE_P0_OUTPUT=str(destination), MODULE_ENGINE_P0_OBSERVER=role,
               MODULE_ENGINE_P0_SOURCE_SHA=snapshot['head'], MODULE_ENGINE_P0_SOURCE_DIGEST=snapshot['source_digest'])
    argv = [sys.executable, '-B', str(ROOT/'scripts/verify.py'), '--profile', name, '--output-root', str(report_root)]
    begin = time.monotonic_ns()
    with (destination/'verify.log').open('wb') as log:
        code = subprocess.run(argv, cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, check=False).returncode
    fresh = set(report_root.glob('*/result.json')) - prior
    if code or len(fresh) != 1:
        raise ValueError(f'{label}: verification failed or missing unique result; see {destination}/verify.log')
    path = fresh.pop()
    report = json.loads(path.read_text(encoding='utf-8'))
    if report['status'] != 'passed' or report['source']['head'] != snapshot['head']:
        raise ValueError(f'{label}: unaccepted source/result')
    if len(report['steps']) != 1 or report['steps'][0]['status'] != 'passed' or report['steps'][0].get('passed_count') != 1:
        raise ValueError(f'{label}: expected exactly one real test without skip')
    artifact = report['steps'][0]['artifact']
    if artifact['release'] is not True or not artifact.get('sha256'):
        raise ValueError(f'{label}: missing Release executable identity')
    result = {'label':label,'profile':name,'role':role,'argv':argv,'exit_code':code,
              'wall_ns':time.monotonic_ns()-begin,'report':str(path),'artifact':artifact}
    (destination/'invocation.json').write_text(json.dumps(result,indent=2),encoding='utf-8')
    return result


def preflight(output):
    spec = importlib.util.spec_from_file_location('p0_review_snapshot', ROOT/'scripts/review_snapshot.py')
    helper = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helper)
    snapshot = helper.capture(ROOT)
    (output/'source.json').write_text(json.dumps(snapshot,indent=2),encoding='utf-8')
    cases = [('sdk', 'rust-p0-sdk', 'clean'),
             ('team','rust-p0-team','clean'), ('stale','rust-p0-stale','clean'),
             ('cancel','rust-p0-cancel','clean'),
             ('journal-clean','rust-p0-journal','clean'), ('journal-observed','rust-p0-journal','observed')]
    runs = [profile(output,label,name,role,snapshot) for label,name,role in cases]
    if len({run['artifact']['sha256'] for run in runs}) != 1:
        raise ValueError('gate tests did not use one exact Release executable')
    reference = load(output/'journal-clean/preflight-clean.jsonl')
    candidate = load(output/'journal-observed/preflight-observed.jsonl')
    equivalence = compare(reference,candidate)
    # Real negative candidates derived from actual output, not a manufactured oracle.
    import copy
    negatives = {}
    for label in ('missing_step','false_acceptance','leaked_event','wrong_input'):
        bad = copy.deepcopy(candidate)
        if label == 'missing_step': bad.pop()
        elif label == 'false_acceptance': bad[-1]['outcome']={'kind':'accepted','code':'ok'}
        elif label == 'leaked_event': bad[-1]['events']=[{'p0':'must_not_commit'}]
        else: bad[1]['input']={'unexpected':True}
        try:
            compare(reference,bad)
        except ValueError as error:
            negatives[label]=str(error)
        else:
            raise ValueError(f'negative gate falsely accepted: {label}')
    after = helper.capture(ROOT)
    if after['source_digest'] != snapshot['source_digest']:
        raise ValueError('source changed during preflight')
    result={'schema':'moduleengine.rust-prototype.p0.preflight.v1','passed':True,
            'source_sha':snapshot['head'],'source_digest':snapshot['source_digest'],
            'runs':runs,'equivalence':equivalence,'negative_controls':negatives,
            'scope':'short fixed-tick semantics and real refusal gates; no timing acceptance'}
    (output/'preflight.json').write_text(json.dumps(result,indent=2),encoding='utf-8')
    return result


def main(argv=None):
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output',type=Path)
    args=parser.parse_args(argv)
    output=args.output.resolve()
    if os.name=='nt' and output.drive.upper()!='E:':
        raise ValueError('P0 temporary outputs must stay on E')
    output.mkdir(parents=True,exist_ok=False)
    try:
        result=preflight(output)
        print(json.dumps({'passed':result['passed'],'runs':len(result['runs'])}))
        return 0
    except (ValueError,OSError,KeyError,TypeError) as error:
        (output/'failure.json').write_text(json.dumps({'passed':False,'error':str(error)}),encoding='utf-8')
        print(str(error),file=sys.stderr)
        return 1


if __name__=='__main__':
    raise SystemExit(main())
