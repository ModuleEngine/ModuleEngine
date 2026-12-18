import copy,unittest
from phase_receipt import classify
class ReceiptTests(unittest.TestCase):
 def fixture(self):
  order=[1,2,8,10,11,22,23,20,21,30,31,12,44,45,42,43,40,41,3,4,49]
  return {'workers':[{'host':10,'child':11,'nonce':1,'overflow':False,'rows':[[p,1,i+1,i+1,11 if p in {10,11,12,20,21,22,23,30,31,40,41,42,43,44,45} else 10,1] for i,p in enumerate(order)]}],'quiescence_ok':True,'case_end_ns':100,'quiescence_end_ns':200,'issues':[]}
 def test_positive_and_negative_mutations(self):
  good=self.fixture();self.assertTrue(classify(good)['evidence_complete'])
  for change in ['hostonly','duplicate','clockzero','clockreverse','identity','missingencode','barrier','readpair']:
   d=copy.deepcopy(good);r=d['workers'][0]['rows']
   if change=='hostonly':d['workers'][0]['rows']=[x for x in r if x[4]==10]
   if change=='duplicate':r.append(r[-1][:])
   if change=='clockzero':r[3][2]=0
   if change=='clockreverse':r[-1][2]=1
   if change=='identity':r[3][4]=99
   if change=='missingencode':d['workers'][0]['rows']=[x for x in r if x[0]!=42]
   if change=='readpair':d['workers'][0]['rows']=[x for x in r if x[0]!=23]
   if change=='barrier':d['quiescence_ok']=False
   self.assertFalse(classify(d)['evidence_complete'],change)
 def test_reader_can_finish_before_child_publishes_write_end(self):
  d=self.fixture();rows=d['workers'][0]['rows'];end=next(r for r in rows if r[0]==41);rows.remove(end);rows.append(end)
  end[2]=22;end[3]=22
  self.assertTrue(classify(d)['evidence_complete'])
 def test_interrupted_marker_read_and_write_are_valid_timeout_prefixes(self):
  for phases in [[1,2,8,10,11,22,5,50],[1,2,8,10,11,22,23,20,5,50]]:
   d=self.fixture();d['workers'][0]['rows']=[[phase,1,i+1,i+1,11 if phase in {10,11,20,22,23} else 10,1] for i,phase in enumerate(phases)]
   self.assertTrue(classify(d)['evidence_complete'])
 def test_corrupt_timeout_prefix_is_not_interrupted_execution(self):
  for corruption in ['end_without_begin','write_end_without_begin','partial_atomic','duplicate_outcome']:
   d=self.fixture();phases=[1,2,8,10,11,22,5,50]
   rows=[[phase,1,i+1,i+1,11 if phase in {10,11,22} else 10,1] for i,phase in enumerate(phases)]
   if corruption=='end_without_begin':rows[5][0]=23
   if corruption=='write_end_without_begin':rows[5][0]=21
   if corruption=='partial_atomic':rows.insert(5,None)
   if corruption=='duplicate_outcome':rows.append(rows[-1][:])
   d['workers'][0]['rows']=rows
   self.assertFalse(classify(d)['evidence_complete'],corruption)
 def test_timeout_sleep_requires_completed_marker_write_for_these_fixtures(self):
  for phases in [[1,2,8,10,11,30,5,50],[1,2,8,10,11,22,23,30,5,50]]:
   d=self.fixture();d['workers'][0]['rows']=[[phase,1,i+1,i+1,11 if phase in {10,11,22,23,30} else 10,1] for i,phase in enumerate(phases)]
   self.assertFalse(classify(d)['evidence_complete'])
if __name__=='__main__':unittest.main()
