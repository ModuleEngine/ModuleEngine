import copy
import unittest

from p0_timeline import InvalidTimeline, account


def row(id, parent, thread, label, begin, end):
    return dict(id=id, parent=parent, thread=thread, label=label, begin_ns=begin, end_ns=end)


class TimelineContract(unittest.TestCase):
    def test_nested_prepare_is_not_added_to_seal_or_compile_again(self):
        trace = {"dropped": 0, "spans": [row(1,None,"worker","compile",10,90),
            row(2,1,"worker","seal",20,70), row(3,2,"worker","prepare",30,60),
            row(4,None,"ui","callback",0,40)]}
        actual = account(trace, 0, 100)
        self.assertEqual(actual["covered_union_ns"], 90)
        self.assertEqual(actual["cross_thread_overlap_ns"], 30)
        self.assertEqual(actual["unattributed_ns"], 10)
        self.assertEqual(actual["exclusive_by_label_ns"], {"compile":30,"seal":20,"prepare":30,"callback":40})

    def test_missing_crossing_overlapping_and_dropped_records_stop(self):
        good = {"dropped":0,"spans":[row(1,None,"w","compile",10,90),row(2,1,"w","prepare",20,50)]}
        for mutate in (lambda t:t.update(dropped=1), lambda t:t["spans"][1].update(parent=3),
                       lambda t:t["spans"][1].update(end_ns=95),
                       lambda t:t["spans"].append(row(3,1,"w","another",30,60))):
            trace=copy.deepcopy(good)
            mutate(trace)
            with self.assertRaises(InvalidTimeline):
                account(trace,0,100)
        with self.assertRaises(InvalidTimeline):
            account(good,30,100)


if __name__ == "__main__":
    unittest.main()
