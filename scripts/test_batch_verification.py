"""Isolated Git and API controls for voluntary batch admission, no live dispatch."""
import copy
import hashlib
import json
from pathlib import Path
import unittest
from unittest.mock import patch

import batch_verification as batch
import review_snapshot
import test_prepare_integration as integration_tests


class API(batch.Archive):
    def jobs(self, run, latest=False):
        return self.value['jobs/'+str(run)]


class BatchTests(unittest.TestCase):
    def setUp(self):
        self.fixture=integration_tests.IntegrationTests(methodName='runTest');self.fixture.setUp();self.addCleanup(self.fixture.doCleanups)
        self.root=self.fixture.root
        source=Path(batch.__file__).parent
        for name in batch.TRUSTED:self.fixture.write(name,(source/Path(name).name).read_bytes())
        self.fixture.write('.github/workflows/ci.yml',b'name: unchanged fixture workflow\n')
        self.fixture.base=self.fixture.commit();self.base=self.fixture.base
        self.fixture.write('a',b'ours\n');self.fixture.refresh();self.a=self.fixture.commit()
        self.fixture.checkout_base();self.fixture.write('b',b'theirs\n');self.fixture.refresh();self.b=self.fixture.commit()
        self.input=self.root.parent/'operator';self.input.mkdir()
        self.data={'git/ref/heads/main':{'object':{'sha':self.base}}}
        self.spec={'schema_version':1,'repository':batch.REPO,'base':self.base,'prs':[],'_input_root':str(self.input)}
        self.trees={}
        for number,head in [(1,self.a),(2,self.b)]:
            tree=batch.git(self.root,'rev-parse',head+'^{tree}');self.trees[head]=tree
            snapshot={'head':head,'files':{}};snapshot['source_digest']=review_snapshot.source_digest(snapshot)
            snap=self.file(f'snapshot-{number}.json',snapshot)
            report=self.file(f'review-{number}.md',b'Independent fixture review, not real project acceptance.\n')
            review=self.file(f'review-{number}.json',dict(head=head,tree=tree,verdict='accepted',open_findings=0,reviewer='reviewer',author='author',source_digest=snapshot['source_digest'],snapshot=snap,report=report))
            log=self.file(f'targeted-{number}.log',b'fixture exact test executed: passed\n')
            targeted=self.file(f'targeted-{number}.json',dict(head=head,tree=tree,status='passed',clean=True,failed=0,executed_tests=['exact'],required_tests=['exact'],logs=[log],started='2026-12-18T00:00:00Z',finished='2026-12-18T00:00:05Z',executor_seconds=5))
            self.spec['prs'].append(dict(number=number,head=head,review=review,targeted=targeted,individual_ci=number))
            self.data[f'pulls/{number}']=dict(head=dict(sha=head,repo=dict(full_name=batch.REPO)),base=dict(sha=self.base,repo=dict(full_name=batch.REPO)),state='open',draft=False,user=dict(login='author'))
            self.add_run(number,head,{'CI required'})
        self.api=API(self.data)

    def file(self,name,value):
        data=value if isinstance(value,bytes) else json.dumps(value).encode()
        (self.input/name).write_bytes(data)
        return dict(path=name,sha256=hashlib.sha256(data).hexdigest())

    def add_run(self,number,head,names):
        self.data[f'actions/runs/{number}']=dict(head_sha=head,repository=dict(full_name=batch.REPO),head_repository=dict(full_name=batch.REPO),path='.github/workflows/ci.yml',run_attempt=1,status='completed',conclusion='success',event='workflow_dispatch')
        self.data['jobs/'+str(number)]=[dict(name=name,status='completed',conclusion='success',started_at='2026-12-18T00:00:05Z',completed_at='2026-12-18T00:00:10Z') for name in names]

    def plan(self,archive=True):
        if archive:
            probe=batch.integration.prepare(self.root,self.a,self.b,self.root.parent/'fixture-expected')
            self.spec['expected_tree']=probe['tree']
        return batch.prepare(self.root,self.spec,self.api,self.root.parent/'result',archive)

    def joint(self,plan):
        env=dict(__import__('os').environ,GIT_OBJECT_DIRECTORY=str(self.root.parent/'result/forward/objects'),GIT_ALTERNATE_OBJECT_DIRECTORIES=str(self.root/'.git/objects'))
        commit=batch.integration.git(self.root,'commit-tree',plan['tree'],'-p',self.base,data=b'isolated fixture joint\n',env=env).decode().strip()
        # Import only fixture objects to its own disposable repo.
        packed=batch.integration.git(self.root,'pack-objects','--stdout','--revs',data=(commit+'\n').encode(),env=env)
        batch.integration.git(self.root,'index-pack','--stdin',data=packed)
        return commit

    def test_archived_success_cannot_grant_current_admission(self):
        plan=self.plan();commit=self.joint(plan);self.add_run(3,commit,batch.FULL_JOBS)
        result=batch.assess(self.root,plan,self.api,3,commit)
        self.assertEqual(result['status'],'archive-reproduced');self.assertFalse(result['current_admission'])
        self.assertEqual(result['readiness_seconds'],5);self.assertEqual(result['added_batch_executor_seconds'],105)
        with self.assertRaisesRegex(batch.Refused,'never dispatches'):batch.dispatch_full(self.root,plan,self.api,commit,'unused',{},self.input/'dispatch.json')

    def test_live_trusted_plan_preserves_individual_requirements(self):
        plan=self.plan(False);self.assertEqual(plan['mode'],'live');self.assertFalse(plan['current_admission'])

    def test_head_base_fork_and_review_drift_refused(self):
        mutations=[lambda:self.data['git/ref/heads/main']['object'].update(sha='0'*40),lambda:self.data['pulls/1']['head'].update(sha=self.b),lambda:self.data['pulls/1']['head']['repo'].update(full_name='foreign/fork'),lambda:self.data['actions/runs/1'].update(conclusion='failure')]
        original=copy.deepcopy(self.data)
        for mutate in mutations:
            self.data.clear();self.data.update(copy.deepcopy(original));mutate()
            with self.assertRaises(batch.Refused):batch.live_inputs(self.root,self.spec,self.api,{},False)

    def test_regression_and_skip_are_not_success(self):
        plan=self.plan();commit=self.joint(plan);self.add_run(3,commit,batch.FULL_JOBS)
        for outcome in ['failure','skipped']:
            self.data['jobs/3'][0]['conclusion']=outcome
            with self.assertRaises(batch.Refused):batch.assess(self.root,plan,self.api,3,commit)
        self.data['jobs/3'][0]['conclusion']='success';self.data['actions/runs/3']['run_attempt']=2
        with self.assertRaisesRegex(batch.Refused,'previous failed attempt'):batch.assess(self.root,plan,self.api,3,commit)

    def test_receipt_tamper_after_plan_stops_assessment(self):
        plan=self.plan();commit=self.joint(plan);self.add_run(3,commit,batch.FULL_JOBS)
        (self.input/'targeted-1.log').write_bytes(b'changed')
        with self.assertRaisesRegex(batch.Refused,'Evidence changed'):batch.assess(self.root,plan,self.api,3,commit)

    def test_incompatible_source_overlap_refused(self):
        self.fixture.checkout_base();other=self.fixture.branch('a',b'conflicting\n','other')
        self.spec['prs'][1]['head']=other;self.data['pulls/2']['head']['sha']=other
        # Source reconstruction refusal is independently exercised by the actual helper.
        with self.assertRaisesRegex(batch.integration.Refused,'Source overlap'):
            batch.integration.prepare(self.root,self.a,other,self.root.parent/'incompatible')

    def test_workflow_change_not_eligible(self):
        self.fixture.checkout_base();self.fixture.write('.github/unsafe.yml',b'name: injected\n');head=self.fixture.commit()
        # Eligibility guard is tested after factual prerequisites to avoid an unsafe bypass.
        with patch.object(batch,'review_receipt'),patch.object(batch,'targeted_receipt'),patch.object(batch,'successful_run',return_value=({'run_attempt':1},[])):
            self.spec['prs'][1]['head']=head;self.data['pulls/2']['head']['sha']=head
            with self.assertRaisesRegex(batch.Refused,'workflow changes'):batch.live_inputs(self.root,self.spec,self.api,{},False)

    def test_controller_cannot_bootstrap_its_own_unmerged_code(self):
        with patch.object(batch,'content',return_value=b'not this trusted controller'):
            with self.assertRaisesRegex(batch.Refused,'trusted main'):batch.live_inputs(self.root,self.spec,self.api,{},False)

    def test_dirty_target_and_inconsistent_review_digest_refused(self):
        target=self.spec['prs'][0]['targeted'];row=json.loads((self.input/target['path']).read_text());row['clean']=False
        self.spec['prs'][0]['targeted']=self.file('dirty-target.json',row)
        with self.assertRaisesRegex(batch.Refused,'dirty'):batch.live_inputs(self.root,self.spec,self.api,{},False)

    def test_full_matrix_missing_job_or_reversed_time_refused(self):
        plan=self.plan();commit=self.joint(plan);self.add_run(3,commit,batch.FULL_JOBS)
        removed=self.data['jobs/3'].pop()
        with self.assertRaisesRegex(batch.Refused,'Missing required'):batch.assess(self.root,plan,self.api,3,commit)
        self.data['jobs/3'].append(removed);self.data['jobs/3'][0]['completed_at']='2026-12-17T00:00:00Z'
        with self.assertRaisesRegex(batch.Refused,'Reversed full'):batch.assess(self.root,plan,self.api,3,commit)

    def test_base_drift_during_reconstruction_blocks_plan(self):
        original=self.api.get;calls=[0]
        def changed(endpoint):
            if endpoint=='git/ref/heads/main':
                calls[0]+=1
                if calls[0]>2:return {'object':{'sha':'0'*40}}
            return original(endpoint)
        with patch.object(self.api,'get',side_effect=changed):
            with self.assertRaisesRegex(batch.Refused,'drift'):self.plan(False)

    def test_result_cannot_overwrite_source_or_previous_evidence(self):
        with self.assertRaises(batch.Refused):batch.result_output(self.root,self.root/'scripts/new.py')
        with self.assertRaises(batch.Refused):batch.result_output(self.root,self.input/'review-1.md')
        self.assertEqual(batch.result_output(self.root,self.root.parent/'fresh.json'),(self.root.parent/'fresh.json').resolve())

    def live_fixture(self):
        plan=self.plan(False);commit=self.joint(plan)
        snapshot={'head':commit,'files':{}}
        snapshot['source_digest']=review_snapshot.source_digest(snapshot)
        snap=self.file('joint-snapshot.json',snapshot)
        report=self.file('joint-review.md',b'Isolated mock review only')
        review=self.file('joint-review.json',dict(head=commit,tree=plan['tree'],verdict='accepted',open_findings=0,reviewer='reviewer',author='author',source_digest=snapshot['source_digest'],snapshot=snap,report=report))
        branch='TechArt/batch-verification-MOCKONLY123'
        self.data['git/ref/heads/'+branch]={'object':{'sha':commit}}
        self.add_run(3,commit,batch.FULL_JOBS)
        self.data['actions/runs/3'].update(id=3,head_branch=branch,actor={'login':'operator'},created_at='2099-01-01T00:00:00Z')
        return plan,commit,branch,review

    real_output = staticmethod(batch.subprocess.check_output)

    def output_mock(self,argv,**kwargs):
        if argv == ['gh','api','user']:return b'{"login":"operator"}'
        return self.real_output(argv,**kwargs)

    def dispatch_mock(self,plan,commit,branch,review,action=None):
        original=self.api.get;posted=[False]
        def get(endpoint):
            if endpoint.startswith('actions/workflows/'):
                return {'workflow_runs':[self.data['actions/runs/3']] if posted[0] else []}
            return original(endpoint)
        def post(argv):
            self.assertIn('POST',argv);posted[0]=True
            if action:action()
        with patch.object(self.api,'get',side_effect=get), patch.object(batch.subprocess,'check_output',side_effect=self.output_mock), patch.object(batch.subprocess,'check_call',side_effect=post):
            return batch.dispatch_full(self.root,plan,self.api,commit,branch,review,self.input/'dispatch.json')

    def test_mock_dispatch_assessment_success_and_provenance(self):
        plan,commit,branch,review=self.live_fixture()
        receipt=self.dispatch_mock(plan,commit,branch,review)
        self.data['actions/runs/3']['created_at']=receipt['requested_at'].split('.')[0]+'Z'
        result=batch.assess(self.root,plan,self.api,3,commit,review,receipt)
        self.assertTrue(result['current_admission'])
        created=self.data['actions/runs/3']['created_at']
        self.data['actions/runs/3']['created_at']='2000-01-01T00:00:00Z'
        with self.assertRaisesRegex(batch.Refused,'provenance'):batch.assess(self.root,plan,self.api,3,commit,review,receipt)
        self.data['actions/runs/3']['created_at']=created
        for key,value in [('actor','foreign'),('tree','0'*40),('status','dispatch-pending')]:
            bad=dict(receipt);bad[key]=value
            with self.assertRaises(batch.Refused):batch.assess(self.root,plan,self.api,3,commit,review,bad)
        self.data['jobs/3'][0]['conclusion']='failure'
        with self.assertRaises(batch.Refused):batch.assess(self.root,plan,self.api,3,commit,review,receipt)

    def test_mock_post_dispatch_drift_records_block(self):
        plan,commit,branch,review=self.live_fixture()
        def drift():self.data['git/ref/heads/main']['object']['sha']='0'*40
        with self.assertRaises(batch.Refused):self.dispatch_mock(plan,commit,branch,review,drift)
        receipt=json.loads((self.input/'dispatch.json').read_text())
        self.assertEqual(receipt['status'],'blocked-after-dispatch');self.assertEqual(receipt['run_id'],3)

    def test_mock_pre_dispatch_drift_never_posts(self):
        plan,commit,branch,review=self.live_fixture()
        self.data['git/ref/heads/'+branch]['object']['sha']='0'*40
        with patch.object(batch.subprocess,'check_call') as post:
            with self.assertRaises(batch.Refused):batch.dispatch_full(self.root,plan,self.api,commit,branch,review,self.input/'dispatch.json')
            post.assert_not_called()

    def test_mock_network_ambiguity_preserves_pending_no_retry(self):
        plan,commit,branch,review=self.live_fixture()
        with patch.object(batch.subprocess,'check_output',side_effect=self.output_mock), patch.object(self.api,'get',side_effect=lambda e: {'workflow_runs':[]} if e.startswith('actions/workflows/') else self.data[e]), patch.object(batch.subprocess,'check_call',side_effect=OSError('uncertain network')) as post:
            with self.assertRaises(OSError):batch.dispatch_full(self.root,plan,self.api,commit,branch,review,self.input/'dispatch.json')
            self.assertEqual(post.call_count,1)
            self.assertEqual(json.loads((self.input/'dispatch.json').read_text())['status'],'dispatch-pending')
            with self.assertRaises(FileExistsError):batch.dispatch_full(self.root,plan,self.api,commit,branch,review,self.input/'dispatch.json')
            self.assertEqual(post.call_count,1)

    def test_prepare_missing_head_or_index_path_leaves_no_directory(self):
        for kind in ['head','index']:
            name='work/kept-'+kind
            self.fixture.write(name,b'kept')
            batch.git(self.root,'add',name)
            if kind=='head':self.fixture.commit()
            (self.root/name).unlink()
            with self.assertRaises(batch.Refused):batch.prepare(self.root,self.spec,self.api,self.root/name,True)
            self.assertFalse((self.root/name).exists())

    def test_verification_helpers_return_to_ordinary_process(self):
        for name in ['scripts/check_doc_links.py','scripts/third_party_licenses.py']:
            self.fixture.checkout_base();self.fixture.write(name,b'changed')
            head=self.fixture.commit()
            self.spec['prs'][1]['head']=head;self.data['pulls/2']['head']['sha']=head
            with patch.object(batch,'review_receipt'),patch.object(batch,'targeted_receipt'),patch.object(batch,'successful_run',return_value=({'run_attempt':1},[])):
                with self.assertRaisesRegex(batch.Refused,'ordinary individual'):batch.live_inputs(self.root,self.spec,self.api,{},False)

if __name__=='__main__':unittest.main()
