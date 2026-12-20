"""Cross-platform stdlib checks of P2 gates; no Rust build or native execution."""
import copy,hashlib,json,unittest
from pathlib import Path
from unittest.mock import patch
import p2_run as runner
from p2_series_all import orders,pair_orders,needs_confirmation,select_cases
import p0_journal

def one_actor():
    return dict(config=dict(instances=1,work='per-instance',sources='same',read='empty',resources=0,warmup=1,profile='actor32',fixed_bodies=32,bodies_per_instance=1),
                last=dict(accepted=True,world=dict(tick=5,dependency=5,bodies=[dict(id=1,owner=0,x_mm=5,y_mm=0,counter=5)]),
                          states=[dict(id=0,source='a',counter=5,last_dependency=4)],events=[dict(id='system-000',counter=5,dependency=4)],outputs=[dict(physics=[dict(query=dict(body=1,origin_mm=[4,1000,0],direction=[0,-1,0]),result={'object':900000,'distance_um':1000000})])]))

class Models(unittest.TestCase):
    def test_full_actor_coverage_and_no_equivalent_parameter_duplicates(self):
        configs=list(runner.configs('actor32'))
        self.assertEqual(len(configs),31)
        self.assertEqual({n:sum(c['instances']==n for c in configs) for n in [0,1,8,32]},dict(zip([0,1,8,32],[1,6,12,12])))
        self.assertEqual(len({json.dumps(c,sort_keys=True) for c in configs}),31)
        self.assertTrue(all(c['sources']=='same' for c in configs if c['instances']==1))

    def test_short_repeat_only_includes_idle_and_one_owner_controls(self):
        full = list(runner.configs("actor32"))
        self.assertEqual(select_cases(False), full)
        self.assertEqual(select_cases(True), full[:2])
        self.assertEqual([c["instances"] for c in full[:2]], [0, 1])
        self.assertEqual(full[1]["fixed_bodies"], 32)
        self.assertTrue(all(c["read"] == "empty" for c in full[:2]))

    def test_signed_order_and_shared_baseline(self):
        blocks=orders();self.assertEqual(len(blocks),5)
        for i,block in enumerate(blocks):
            self.assertEqual(block,list(runner.MODES) if i%2==0 else list(reversed(runner.MODES)))
            self.assertEqual(len(set(block)),5)
            for mode in runner.MODES[1:]:
                self.assertEqual(block.index('separate')<block.index(mode),i%2==0)

    def test_confirmation_is_one_candidate_first_series_for_blocking_borderline_only(self):
        self.assertFalse(needs_confirmation({'cpu':{'blocking':False,'borderline':True}}))
        self.assertFalse(needs_confirmation({'time':{'blocking':True,'borderline':False}}))
        self.assertTrue(needs_confirmation({'time':{'blocking':True,'borderline':True}}))
        self.assertEqual(pair_orders('shared'),[['shared','separate'],['separate','shared'],['shared','separate'],['separate','shared'],['shared','separate']])

    def test_independent_oracle_accepts_and_rejects_owned_state_order_and_physics(self):
        good=one_actor();runner.verify_closed_form(good,4)
        for mutate in [lambda r:r['last']['world'].__setitem__('dependency',6),
                       lambda r:r['last']['states'][0].__setitem__('last_dependency',0),
                       lambda r:r['last']['world']['bodies'][0].__setitem__('x_mm',6),
                       lambda r:r['last']['outputs'][0]['physics'][0]['result'].__setitem__('object',1)]:
            bad=copy.deepcopy(good);mutate(bad)
            with self.assertRaises(AssertionError):runner.verify_closed_form(bad,4)

    def test_rejected_journal_cannot_publish_effects(self):
        before=dict(world={'tick':0},state=[]);after=dict(world={'tick':1},state=[])
        raw=[dict(seq=1,input={},before=before,after=after,accepted=True,commands=[],events=[],outputs=[]),
             dict(seq=2,input={'late_failure':True},before=after,after=after,accepted=False,commands=[],events=[],outputs=[])]
        result=dict(rows=raw,config={},mode='standalone',process={})
        records=runner.journal(result,'a'*40,'b'*64);p0_journal.validate(records)
        self.assertEqual(records[-1]['outputs'],{})
        bad=copy.deepcopy(records);bad[-1]['events']=[{'uncommitted':True}]
        with self.assertRaises(p0_journal.InvalidJournal):p0_journal.validate(bad)

    def test_foreign_executable_is_refused_before_files_or_spawn(self):
        with patch.object(runner.subprocess,'Popen',side_effect=AssertionError('must not spawn')) as spawn:
            with self.assertRaises(AssertionError):
                runner.case(Path('foreign.exe'),{},'standalone',4,'clean',Path('never-created'),{'MODULE_ENGINE_P2_SEALED_EXE':'different.exe'})
            spawn.assert_not_called()

if __name__=='__main__':unittest.main()
