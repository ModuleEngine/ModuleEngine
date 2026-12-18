import unittest
from phase_exact import exact_pass
PASS='test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.01s\n'
class ExactTests(unittest.TestCase):
 def test_positive(self):self.assertTrue(exact_pass(0,PASS,''))
 def test_negative_logs(self):
  cases=[(1,PASS,''),(0,'', ''),(0,PASS+'MODULEENGINE_TEST_SKIP: missing Vulkan',''),(0,PASS,'MODULEENGINE_TEST_SKIP: missing SDK'),(0,PASS.replace('1 passed','0 passed').replace('0 ignored','1 ignored'),''),(0,PASS.replace('1 passed','11 passed'),''),(0,PASS.replace('0 failed','1 failed'),'')]
  for code,out,err in cases:
   with self.subTest(code=code,out=out,err=err):self.assertFalse(exact_pass(code,out,err))
if __name__=='__main__':unittest.main()
