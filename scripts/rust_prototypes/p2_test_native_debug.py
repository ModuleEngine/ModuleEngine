"""Offline checks for the debugger transcript boundary. No debugger invocation."""
import unittest

from native_recovery.debug_game import observation


class NativeBreakpoint(unittest.TestCase):
    LOG = """Temporary breakpoint 1 at 0x1000
Thread 1 hit Temporary breakpoint 1, 0x1000 in recovery_debug_probe ()
GAME_STOP 1 1
#0  0x1000 in recovery_debug_probe ()
#1  0x2000 in main ()
[Inferior 1 (process 123) exited normally]
"""

    def test_stop_and_continuation(self):
        self.assertEqual(observation(self.LOG),
                         {"symbol": "recovery_debug_probe", "tick": 1, "revision": 1})

    def test_reject_incomplete_or_wrong_breakpoints(self):
        for changed in (
            self.LOG.replace("Temporary breakpoint 1,", "Temporary breakpoint 1 pending,"),
            self.LOG.replace("recovery_debug_probe", "some_other_function"),
            self.LOG.replace("GAME_STOP 1 1", "GAME_STOP 0 0"),
            self.LOG.replace("GAME_STOP 1 1", "GAME_STOP 2 3"),
            self.LOG.replace("GAME_STOP 1 1", "GAME_STOP 1 2"),
            self.LOG.replace("#0", "#2"),
            self.LOG.replace("exited normally", "exited with code 01"),
            self.LOG + "GAME_STOP 2 2\n",
        ):
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                observation(changed)


if __name__ == "__main__":
    unittest.main()
