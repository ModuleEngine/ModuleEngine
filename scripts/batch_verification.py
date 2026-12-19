"""Voluntary exact-tree batch verification; never replaces individual CI or authorizes merge."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
import math
from pathlib import Path
import re
import subprocess
import time

import prepare_integration as integration
import review_snapshot

REPO = 'ModuleEngine/ModuleEngine'
SHA = re.compile(r'^[0-9a-f]{40}$')
DIGEST = re.compile(r'^[0-9a-f]{64}$')
# Candidate changes to their own verifier cannot establish trust in that verifier.
TRUSTED = ('scripts/batch_verification.py', 'scripts/prepare_integration.py',
           'scripts/review_snapshot.py', 'scripts/check_full_pins.py')
# Conservative boundary: scripts may execute transitively from verification.
POLICY = ('.github/', '.config/nextest.toml', 'scripts/')
FULL_JOBS = {'Select verification routes', 'Documentation and site checks', 'CI required'} | {
    f'{job} ({system})' for job in ('workspace', 'release', 'clippy', 'contracts',
        'player', 'feature subsets', 'native', 'package')
    for system in ('windows-2025', 'ubuntu-24.04')}

class Refused(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise Refused(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(',', ':'), ensure_ascii=False).encode()


def stamp(value):
    parsed = datetime.fromisoformat(value.replace('Z', '+00:00'))
    require(parsed.tzinfo is not None, 'Timestamp must have a timezone')
    return parsed


def oid(value):
    require(isinstance(value, str) and SHA.fullmatch(value), 'Expected full commit/tree SHA')
    return value


def git(root, *args, data=None):
    return integration.git(root, *args, data=data).decode().strip()


def content(root, revision, name):
    return integration.git(root, 'show', oid(revision) + ':' + name)


class GitHub:
    """Read only except the separately confirmed existing-workflow dispatch."""
    def get(self, endpoint):
        return json.loads(subprocess.check_output(['gh', 'api', 'repos/' + REPO + '/' + endpoint]))

    def jobs(self, run, latest=False):
        result = []
        for page in range(1, 101):
            mode = 'latest' if latest else 'all'
            rows = self.get(f'actions/runs/{int(run)}/jobs?filter={mode}&per_page=100&page={page}')['jobs']
            result.extend(rows)
            if len(rows) < 100:
                return result
        raise Refused('Job pagination bound exceeded')


class Archive(GitHub):
    def __init__(self, value):
        self.value = value

    def get(self, endpoint):
        require(endpoint in self.value, 'Missing frozen API evidence: ' + endpoint)
        return self.value[endpoint]


def read_json(path):
    return integration.load_json(Path(path).read_bytes(), str(path))


def referenced(root, reference, files):
    require(isinstance(reference, dict) and DIGEST.fullmatch(reference.get('sha256', '')),
            'Evidence must have its pinned SHA-256')
    name = reference.get('path', '')
    integration.safe_path(name)
    path = root / name
    require(not path.is_symlink() and path.is_file(), 'Missing/nonregular evidence: ' + name)
    require(root.resolve() in path.resolve().parents, 'Evidence leaves operator input directory')
    require(path.stat().st_size <= 64 * 1024 * 1024, 'Evidence size bound')
    data = path.read_bytes()
    require(digest(data) == reference['sha256'], 'Evidence changed: ' + name)
    files[name] = digest(data)
    return data


def review_receipt(root, reference, head, tree, author, files):
    row = integration.load_json(referenced(root, reference, files), 'independent review')
    require(row.get('head') == head and row.get('tree') == tree,
            'Review does not cover the exact head/tree')
    require(row.get('verdict') == 'accepted' and row.get('open_findings') == 0,
            'Independent review has unresolved findings')
    require(bool(row.get('reviewer')) and row['reviewer'] != author, 'Reviewer must differ from author')
    require(DIGEST.fullmatch(row.get('source_digest', '')), 'Missing reviewed source digest')
    require(bool(row.get('author')) and row['author'] != row['reviewer'], 'Review author/reviewer identity is ambiguous')
    referenced(root, row['report'], files)
    snapshot = integration.load_json(referenced(root, row['snapshot'], files), 'review snapshot')
    require(snapshot.get('head') == head and snapshot.get('source_digest') == row['source_digest'],
            'Review snapshot/head/digest mismatch')
    require(review_snapshot.source_digest(snapshot) == row['source_digest'], 'Review snapshot content digest mismatch')
    # The receipt is the coordinator's explicit attestation of human/agent review,
    # not a machine assertion that a report was actually read or understood.
    return row


def targeted_receipt(root, reference, head, tree, files):
    row = integration.load_json(referenced(root, reference, files), 'targeted execution')
    require(row.get('head') == head and row.get('tree') == tree, 'Targeted checks cover another source')
    require(row.get('clean') is True, 'Targeted checks ran on dirty/unknown sources')
    require(row.get('status') == 'passed' and row.get('failed') == 0, 'Targeted regression/setup failure')
    executed = row.get('executed_tests', [])
    required = row.get('required_tests', [])
    require(bool(required) and isinstance(executed, list) and len(set(executed)) == len(executed),
            'Missing/duplicate executed test identities')
    require(set(required) <= set(executed), 'Required test was missing or skipped')
    require(bool(row.get('logs')), 'Missing original targeted logs')
    for log in row['logs']:
        referenced(root, log, files)
    require(stamp(row['finished']) >= stamp(row['started']), 'Reversed targeted timestamps')
    require(type(row.get('executor_seconds')) in (int,float) and math.isfinite(row['executor_seconds']) and row['executor_seconds'] >= 0, 'Invalid measured targeted executor time')
    return row


def successful_run(api, run_id, head, required, event=None, archived_retries=False):
    run = api.get(f'actions/runs/{int(run_id)}')
    require(run.get('head_sha') == head, 'CI source drift')
    require(run.get('repository', {}).get('full_name') == REPO and
            run.get('head_repository', {}).get('full_name') == REPO, 'Fork/foreign CI evidence')
    require(run.get('path') == '.github/workflows/ci.yml', 'Wrong verification workflow')
    require(run.get('run_attempt') == 1 or archived_retries, 'A previous failed attempt cannot be erased by a batch rerun')
    require(run.get('status') == 'completed' and run.get('conclusion') == 'success',
            'CI has not passed; stop batch and return to ordinary PR process')
    if event:
        require(run.get('event') == event, 'Wrong CI trigger')
    jobs = api.jobs(run_id, latest=archived_retries and run['run_attempt'] != 1)
    by_name = {}
    for job in jobs:
        require(job['name'] not in by_name, 'Duplicate CI job name')
        by_name[job['name']] = job
    require(set(required) <= by_name.keys(), 'Missing required CI jobs')
    if required == FULL_JOBS:
        require(set(by_name) == FULL_JOBS, 'Full matrix inventory differs from trusted controller')
    for name in required:
        job = by_name[name]
        require(job.get('status') == 'completed' and job.get('conclusion') == 'success',
                'Failed/skipped/missing check: ' + name)
    return run, jobs


def live_inputs(root, spec, api, files, archive=False):
    base = oid(spec['base'])
    if not archive:
        require(api.get('git/ref/heads/main')['object']['sha'] == base, 'Live main/base drift')
    require(spec.get('repository') == REPO, 'Repository must be explicit and canonical')
    prs = spec.get('prs', [])
    require(len(prs) == 2 and len({row['number'] for row in prs}) == 2, 'This version requires two distinct PRs')
    heads = []
    for item in prs:
        head = oid(item['head']); pr = api.get(f'pulls/{int(item["number"])}')
        if archive and item.get('historical_selection'):
            selection=integration.load_json(referenced(Path(spec['_input_root']),item['historical_selection'],files),'original pilot selection')
            require(selection.get(item['selection_key'])==head and selection.get('common_base')==base, 'Historical source selection mismatch')
        else:
            require(pr['head']['sha'] == head and pr['base']['sha'] == base, 'PR head/base drift')
        require(pr['head']['repo']['full_name'] == REPO and pr['base']['repo']['full_name'] == REPO,
                'Fork/foreign PR is outside this opt-in process')
        if not archive:
            require(pr.get('state') == 'open' and not pr.get('draft'), 'Input PR must be open and Ready')
        tree = git(root, 'rev-parse', head + '^{tree}')
        require(git(root, 'merge-base', base, head) == base and head != base, 'Input must descend from the pinned base')
        if archive and item.get('historical_review'):
            claim=integration.load_json(referenced(Path(spec['_input_root']),item['historical_review'],files),'recorded historical review')
            original=integration.load_json(referenced(Path(spec['_input_root']),claim['original_pr'],files),'original archived PR')
            require(head in original.get('body','') and claim.get('head')==head and claim.get('verdict')=='recorded-accepted', 'Historical review claim/source mismatch')
            require(DIGEST.fullmatch(claim.get('source_digest','')) and claim['source_digest'] in original.get('body',''), 'Historical reviewed digest absent from original evidence')
        else:
            review_receipt(Path(spec['_input_root']), item['review'], head, tree, pr['user']['login'], files)
        targeted_receipt(Path(spec['_input_root']), item['targeted'], head, tree, files)
        individual,_=successful_run(api,item['individual_ci'],head,{'CI required'},archived_retries=archive)
        if archive and individual['run_attempt']!=1:
            prior=integration.load_json(referenced(Path(spec['_input_root']),item['prior_ci_failure'],files),'historical failed attempt')
            require(prior.get('id')==individual['id'] and prior.get('head_sha')==head and prior.get('run_attempt')==1 and prior.get('conclusion')=='failure', 'Missing original historical CI failure')
        heads.append(head)
    require(git(root, 'merge-base', *heads) == base, 'Inputs are dependent or have a different common base')
    if not archive:
        base_entries = integration.tree(root, base)
        for name in TRUSTED:
            require(name in base_entries, 'Controller is not installed/trusted on live main: ' + name)
            actual = (Path(__file__).parent / Path(name).name).read_bytes()
            expected = content(root, base, name)
            require(actual == expected or actual.replace(b'\r\n', b'\n') == expected,
                    'Run the unchanged controller from trusted main, not its own PR')
        for head in heads:
            changed = git(root, 'diff', '--name-only', base, head).splitlines()
            require(not any(name.startswith(POLICY) for name in changed),
                    'Verification/controller/workflow changes require the ordinary individual process')
    if not archive:
        require(api.get('git/ref/heads/main')['object']['sha'] == base, 'Main changed while reading inputs')
    return base, heads


def prepare(root, spec, api, output, archive=False):
    files = {}
    base, heads = live_inputs(root, spec, api, files, archive)
    repo = Path(git(root, 'rev-parse', '--show-toplevel')).resolve()
    resolved = output.resolve()
    require(resolved != repo and (repo not in resolved.parents or resolved.relative_to(repo).parts[0] in ('work','outputs')), 'Output overlaps tracked checkout')
    require(not any(resolved == path.resolve() or path.resolve() in resolved.parents for path in [Path(git(root,'rev-parse','--git-common-dir'))]), 'Output overlaps Git metadata')
    result_output(root, output)
    output.mkdir(parents=True, exist_ok=False)
    forward = integration.prepare(root, *heads, output / 'forward')
    reverse = integration.prepare(root, *reversed(heads), output / 'reverse')
    require(forward['base'] == base and reverse['base'] == base and
            forward['tree'] == reverse['tree'] and forward['ready_for_review'] and reverse['ready_for_review'],
            'Order-dependent, incompatible or invalid integrated tree')
    if archive:
        require(forward['tree'] == spec.get('expected_tree'), 'Historical exact tree differs from measured matrix')
    # Observe both live API and operator receipts again after integration.
    after = {}; live_inputs(root, spec, api, after, archive)
    require(files == after, 'Input receipts changed during preparation')
    plan = dict(schema_version=1, mode='archive-replay' if archive else 'live', base=base,
                heads=heads, tree=forward['tree'], spec=spec, evidence_files=files,
                prepared_at=datetime.now(timezone.utc).isoformat(),
                current_admission=False, status='prepared', note='Not review, CI, merge or individual-check substitution')
    plan['plan_digest'] = digest(canonical(plan))
    (output / 'plan.json').write_bytes(integration.encode(plan))
    return plan


def load_plan(path):
    plan = read_json(path); expected = plan.pop('plan_digest')
    require(expected == digest(canonical(plan)), 'Plan was edited')
    plan['plan_digest'] = expected
    return plan


def assess(root, plan, api, run_id, commit, joint_review=None, dispatch=None):
    files = {}; live_inputs(root, plan['spec'], api, files, plan['mode'] == 'archive-replay')
    require(files == plan['evidence_files'], 'Evidence drift after plan')
    require(git(root, 'rev-parse', oid(commit) + '^{tree}') == plan['tree'], 'Full run does not cover the exact joint tree')
    run, jobs = successful_run(api, run_id, commit, FULL_JOBS, 'workflow_dispatch')
    if plan['mode'] == 'live':
        require(dispatch is not None and dispatch.get('status')=='dispatched' and dispatch.get('run_id') == run_id and dispatch.get('commit') == commit and dispatch.get('plan_digest') == plan['plan_digest'], 'Missing exact explicit dispatch receipt')
        require(run.get('actor', {}).get('login') == dispatch.get('actor') and stamp(run['created_at']).replace(microsecond=0) >= stamp(dispatch['requested_at']).replace(microsecond=0), 'Dispatch actor/time provenance mismatch')
        require(dispatch.get('tree') == plan['tree'], 'Dispatch tree provenance mismatch')
        require(run.get('head_branch') == dispatch['branch'] and api.get('git/ref/heads/'+dispatch['branch'])['object']['sha'] == commit, 'Published batch ref drift')
        require(joint_review is not None, 'Joint exact source requires independent review')
        review_receipt(Path(plan['spec']['_input_root']), joint_review, commit, plan['tree'], '', files)
    live_inputs(root, plan['spec'], api, {}, plan['mode'] == 'archive-replay')
    targeted = [targeted_receipt(
        Path(plan['spec']['_input_root']), item['targeted'], item['head'],
        git(root, 'rev-parse', item['head'] + '^{tree}'), {}) for item in plan['spec']['prs']]
    ready = max(stamp(row['finished']) for row in targeted)
    end = max(stamp(job['completed_at']) for job in jobs)
    durations = [(stamp(job['completed_at']) - stamp(job['started_at'])).total_seconds() for job in jobs]
    require(all(value >= 0 for value in durations), 'Reversed full job timestamps')
    seconds = sum(durations)
    individual_seconds = 0
    for item in plan['spec']['prs']:
        _, individual_jobs = successful_run(api,item['individual_ci'],item['head'],{'CI required'},archived_retries=plan['mode']=='archive-replay')
        all_individual_jobs=api.jobs(item['individual_ci'])
        spans=[(stamp(job['completed_at'])-stamp(job['started_at'])).total_seconds() for job in all_individual_jobs if job.get('conclusion')!='skipped']
        require(all(value >= 0 for value in spans), 'Reversed individual job timestamps')
        individual_seconds += sum(spans)
    result = dict(schema_version=1, mode=plan['mode'], base=plan['base'], heads=plan['heads'],
                  tree=plan['tree'], full_commit=commit, run_id=run_id, run_attempt=run['run_attempt'],
                  current_admission=plan['mode'] == 'live', status='archive-reproduced' if plan['mode'] != 'live' else 'verified',
                  readiness_seconds=(end-ready).total_seconds(), full_executor_seconds=seconds,
                  targeted_executor_seconds=sum(row['executor_seconds'] for row in targeted),
                  added_batch_executor_seconds=seconds+sum(row['executor_seconds'] for row in targeted),
                  mandatory_individual_executor_seconds=individual_seconds,
                  lifecycle_executor_seconds=individual_seconds+seconds+sum(row['executor_seconds'] for row in targeted),
                  cost_note='Individual CI remains mandatory; added batch cost is not the full lifecycle and claims no savings',
                  note='No merge authorization; every individual PR and ordinary merge-queue check remains required')
    final_files = {}; live_inputs(root, plan['spec'], api, final_files, plan['mode'] == 'archive-replay')
    require(final_files == plan['evidence_files'], 'Inputs changed before final receipt')
    require(result['readiness_seconds'] >= 0, 'Full result predates targeted readiness')
    return result


def dispatch_full(root, plan, api, commit, branch, joint_review, output):
    require(plan['mode'] == 'live', 'Archive replay never dispatches or admits')
    require(re.fullmatch(r'TechArt/batch-verification-[a-zA-Z0-9-]{8,64}', branch), 'Use a dedicated operator-owned batch ref')
    files={}; live_inputs(root, plan['spec'], api, files)
    require(files == plan['evidence_files'], 'Inputs changed before dispatch')
    require(git(root,'rev-parse',oid(commit)+'^{tree}') == plan['tree'], 'Published commit has another tree')
    review_receipt(Path(plan['spec']['_input_root']), joint_review, commit, plan['tree'], '', files)
    require(content(root,commit,'.github/workflows/ci.yml') == content(root,plan['base'],'.github/workflows/ci.yml'), 'Workflow changed')
    require(api.get('git/ref/heads/'+branch)['object']['sha'] == commit, 'Batch ref does not point at reviewed commit')
    endpoint='actions/workflows/ci.yml/runs?event=workflow_dispatch&per_page=100'
    before={row['id'] for row in api.get(endpoint)['workflow_runs']}
    actor=json.loads(subprocess.check_output(['gh','api','user']))['login']
    receipt=dict(plan_digest=plan['plan_digest'],commit=commit,tree=plan['tree'],branch=branch,actor=actor,requested_at=datetime.now(timezone.utc).isoformat(),run_id=None,status='dispatch-pending',joint_review=joint_review)
    # Exclusive write before the mutation. Network ambiguity must never redispatch.
    with output.open('x',encoding='utf-8') as stream:json.dump(receipt,stream,indent=2)
    immediate={};live_inputs(root,plan['spec'],api,immediate)
    require(immediate==plan['evidence_files'] and api.get('git/ref/heads/'+branch)['object']['sha']==commit,'Inputs/ref changed immediately before dispatch')
    subprocess.check_call(['gh','api','--method','POST','repos/'+REPO+'/actions/workflows/ci.yml/dispatches','-f','ref='+branch])
    for _ in range(30):
        candidates=[row for row in api.get(endpoint)['workflow_runs'] if row['id'] not in before and row.get('head_branch') == branch]
        if candidates:
            require(len(candidates)==1, 'Ambiguous dispatch result: do not repeat; inspect existing run IDs')
            run=candidates[0]
            require(run['head_sha']==commit and run.get('actor',{}).get('login')==actor, 'Dispatch source/actor changed')
            receipt.update(run_id=run['id'],status='dispatched')
            try:
                final={};live_inputs(root,plan['spec'],api,final)
                require(final==plan['evidence_files'] and api.get('git/ref/heads/'+branch)['object']['sha']==commit,'Inputs/ref changed after dispatch')
            except (Refused,integration.Refused) as error:
                receipt.update(status='blocked-after-dispatch',error=str(error))
                output.write_bytes(integration.encode(receipt))
                raise
            output.write_bytes(integration.encode(receipt))
            return receipt
        time.sleep(1)
    raise Refused('Dispatch outcome unknown; receipt retained, never auto-repeat')


def result_output(root,path):
    path=path.resolve();repo=Path(git(root,'rev-parse','--show-toplevel')).resolve()
    require(not path.exists(), 'Output already exists; preserve previous receipt')
    common=Path(git(root,'rev-parse','--git-common-dir'))
    if not common.is_absolute():common=root/common
    common=common.resolve()
    require(path!=common and common not in path.parents,'Output overlaps Git metadata')
    if repo in path.parents:
        name=path.relative_to(repo).as_posix()
        require(name.split('/')[0] in ('work','outputs'),'Output overlaps tracked checkout')
        tracked=set(git(root,'ls-files','--cached').splitlines()) | set(git(root,'ls-tree','-r','--name-only','HEAD').splitlines())
        folded=name.casefold()
        require(not any(folded==p.casefold() or folded.startswith(p.casefold()+'/') or p.casefold().startswith(folded+'/') for p in tracked),'Output intersects tracked index paths')
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, default=Path(__file__).resolve().parent.parent)
    sub = parser.add_subparsers(dest='command', required=True)
    for name in ('prepare', 'replay'):
        p = sub.add_parser(name); p.add_argument('--spec', type=Path, required=True); p.add_argument('--output', type=Path, required=True)
        if name == 'replay': p.add_argument('--archive', type=Path, required=True)
    p = sub.add_parser('dispatch'); p.add_argument('--plan',type=Path,required=True); p.add_argument('--commit',required=True); p.add_argument('--branch',required=True); p.add_argument('--joint-review',type=Path,required=True); p.add_argument('--output',type=Path,required=True); p.add_argument('--confirm',action='store_true',required=True)
    p = sub.add_parser('assess'); p.add_argument('--plan', type=Path, required=True); p.add_argument('--run', type=int, required=True); p.add_argument('--commit', required=True); p.add_argument('--archive', type=Path); p.add_argument('--dispatch',type=Path); p.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.command in ('prepare','replay'):
            spec = read_json(args.spec); spec['_input_root'] = str(args.spec.resolve().parent)
            if args.command == 'replay':
                require(digest(args.archive.read_bytes()) == spec.get('archive_sha256'), 'Frozen API archive changed')
            api = Archive(read_json(args.archive)) if args.command == 'replay' else GitHub()
            result = prepare(args.root, spec, api, args.output, args.command == 'replay')
        elif args.command == 'dispatch':
            args.output=result_output(args.root,args.output)
            result=dispatch_full(args.root,load_plan(args.plan),GitHub(),args.commit,args.branch,read_json(args.joint_review),args.output)
        else:
            args.output=result_output(args.root,args.output)
            plan = load_plan(args.plan)
            require((plan['mode'] == 'archive-replay') == bool(args.archive), 'Archive and live modes cannot be mixed')
            if args.archive:
                require(digest(args.archive.read_bytes()) == plan['spec'].get('archive_sha256'), 'Frozen API archive changed')
            api = Archive(read_json(args.archive)) if args.archive else GitHub()
            dispatch=read_json(args.dispatch) if args.dispatch else None
            result = assess(args.root, plan, api, args.run, args.commit,dispatch.get('joint_review') if dispatch else None,dispatch)
            with args.output.open('xb') as stream:
                stream.write(integration.encode(result))
        print(json.dumps(result, indent=2)); return 0
    except (Refused,integration.Refused,KeyError,TypeError,OSError,subprocess.CalledProcessError) as error:
        parser.exit(2, str(error)+'\n')

if __name__ == '__main__':
    raise SystemExit(main())
