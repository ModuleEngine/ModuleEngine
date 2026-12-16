import ast
import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent / "queue/temporal_replay"))
import capture_patch
import run


class TemporalCaptureTests(unittest.TestCase):
    def test_current_source_anchors_fail_closed(self):
        root = Path(__file__).resolve().parents[1]
        for revision in ("HEAD",):
            with self.subTest(revision=revision), tempfile.TemporaryDirectory() as folder:
                archive = Path(folder)
                for name in ("vulkan.rs", "temporal.rs", "skinning.rs"):
                    target=archive / "crates/render-vulkan/src" / name
                    target.parent.mkdir(parents=True,exist_ok=True)
                    target.write_bytes(subprocess.check_output(["git","show",f"{revision}:crates/render-vulkan/src/{name}"],cwd=root))
                proof=capture_patch.instrument(archive)
                self.assertNotEqual(proof["before"],proof["after"])
                with self.assertRaises(ValueError):
                    capture_patch.instrument(archive)

    def test_missing_gpu_evidence_is_not_equal(self):
        with tempfile.TemporaryDirectory() as folder:
            path=Path(folder)/"log"
            path.write_text("")
            images,states=run.parse_capture(path)
            self.assertEqual((images,states),({},{}))
            # A complete equal image pair is not inferred from two empty maps.

    def test_duplicate_serial_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            path=Path(folder)/"log"
            path.write_text('ME_TEMPORAL_STATE {"serial":1}\n'*2)
            with self.assertRaises(ValueError): run.parse_capture(path)

    def test_missing_capture_cannot_be_success(self):
        import json
        with tempfile.TemporaryDirectory() as folder:
            left,right=Path(folder)/"left",Path(folder)/"right"
            for target in (left,right):
                target.mkdir()
                row={key:None for key in ("tick","time","neutral_time","camera","owners","state_sha256","systems_sha256","events_sha256","custom_state","diagnostics")}
                row.update(kind="tick",tick=1)
                (target/"ticks.jsonl").write_text(json.dumps({"kind":"header","capture_ticks":[60]})+"\n"+json.dumps(row)+"\n")
                (target/"tick-060.rgba").write_bytes(b"same")
                (target/"probe.log").write_text("")
            with self.assertRaises(ValueError): run.compare(left,right,True)

    def test_temporal_input_difference_is_not_exact_success(self):
        import json
        with tempfile.TemporaryDirectory() as folder:
            left,right=Path(folder)/"left",Path(folder)/"right"
            for index,target in enumerate((left,right)):
                target.mkdir()
                row={key:None for key in ("tick","time","neutral_time","camera","owners","state_sha256","systems_sha256","events_sha256","custom_state","diagnostics")}
                row.update(kind="tick",tick=1)
                (target/"ticks.jsonl").write_text(json.dumps({"kind":"header","capture_ticks":[60]})+"\n"+json.dumps(row)+"\n")
                (target/"tick-060.rgba").write_bytes(b"same")
                state=json.dumps({"serial":1,"rows_sha256":str(index)})
                image=json.dumps({"serial":1,"resource":"history-current","sha256":"same"})
                skin=json.dumps({"serial":1,"resource":"skin-000","sha256":"same"})
                (target/"probe.log").write_text("ME_TEMPORAL_STATE "+state+"\nME_TEMPORAL_IMAGE "+image+"\nME_TEMPORAL_IMAGE "+skin+"\n")
            result=run.compare(left,right,True)
            self.assertFalse(result["strict_temporal_state_pass"])
            self.assertTrue(result["strict_frames_pass"])

    def test_python_sources_parse(self):
        for path in (Path(__file__).parent/"queue/temporal_replay").glob("*.py"):
            ast.parse(path.read_text(encoding="utf-8"),filename=str(path))

if __name__=="__main__": unittest.main()
