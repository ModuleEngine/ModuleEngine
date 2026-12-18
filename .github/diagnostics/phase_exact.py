"""Pure exact-test log gate shared by the SHORT driver and synthetic regressions."""
import re
def exact_pass(code,stdout,stderr):
 return (code==0 and 'MODULEENGINE_TEST_SKIP' not in stdout+stderr
         and re.search(r'(?m)^test result: ok\. 1 passed; 0 failed; 0 ignored;',stdout) is not None)
