import ast
import importlib.util
from pathlib import Path
import subprocess
import tempfile
import unittest
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent / "queue/temporal_replay"))
import capture_patch
import motion_run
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
                row={key:None for key in ("tick","time","neutral_time","camera","owners","state_sha256","systems_sha256","events_sha256","controller_state","diagnostics")}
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
                row={key:None for key in ("tick","time","neutral_time","camera","owners","state_sha256","systems_sha256","events_sha256","controller_state","diagnostics")}
                row.update(kind="tick",tick=1)
                (target/"ticks.jsonl").write_text(json.dumps({"kind":"header","capture_ticks":[60]})+"\n"+json.dumps(row)+"\n")
                (target/"tick-060.rgba").write_bytes(b"same")
                state=json.dumps({"serial":1,"rows_sha256":str(index)})
                image=json.dumps({"serial":1,"resource":"history-current","sha256":"same"})
                resources=[{"resource":name,"bytes":4} for name in ("history-current","skin-000","bounds-000","color")]
                images="".join("ME_TEMPORAL_IMAGE "+json.dumps(dict(v,serial=1,sha256="same"))+"\n" for v in resources)
                layouts="".join("ME_TEMPORAL_INVENTORY "+json.dumps({"serial":1,"domain":domain,"resources":entries})+"\n" for domain,entries in (("graph",resources[-1:]),("gpu",resources[:-1])))
                (target/"probe.log").write_text("ME_TEMPORAL_STATE "+state+"\n"+images+layouts)
            result=run.compare(left,right,True)
            self.assertFalse(result["strict_temporal_state_pass"])
            self.assertTrue(result["strict_frames_pass"])

    def test_inventory_rejects_identically_omitted_graph_and_bounds(self):
        images={(1,name):{"bytes":4,"sha256":"same"} for name in ("history-current","skin-000")}
        inventory={(1,"graph"):{"depth":4,"color":16},(1,"gpu"):{"history-current":16,"skin-000":28,"bounds-000":32}}
        with self.assertRaises(ValueError): run.validate_inventory(images,{1:{}},inventory)
        complete={(1,name):{"bytes":size,"sha256":"same"} for domain in ("graph","gpu") for name,size in inventory[1,domain].items()}
        run.validate_inventory(complete,{1:{}},inventory)
        complete[1,"depth"]["bytes"]=8
        with self.assertRaises(ValueError): run.validate_inventory(complete,{1:{}},inventory)

    def test_resume_rejects_changed_exe_and_unpatched_source(self):
        import json,hashlib
        with tempfile.TemporaryDirectory() as folder:
            root=Path(folder);repository=root/"git";repository.mkdir()
            def git(*args): return subprocess.check_output(["git","-C",str(repository),*args])
            git("init");(repository/"untouched.txt").write_text("original")
            git("add",".");git("-c","user.name=test","-c","user.email=test@example.test","commit","-m","fixture")
            commit=git("rev-parse","HEAD").decode().strip()
            source=root/"source";run.archive(repository,commit,source)
            generated=source/"examples/driver.rs";generated.parent.mkdir();generated.write_text("probe")
            executable=root/"probe.exe";executable.write_bytes(b"executable")
            proof={"commit":commit,"repo":str(source),"executable":str(executable),"executable_sha256":run.fox.sha(executable),"patch":{"before":{},"after":{r"examples\driver.rs":run.fox.sha(generated)},"temporal_capture":{"before":{},"after":{}}}}
            frozen=json.dumps(proof)
            run.validate_resume(repository,commit,source,executable,proof)
            executable.write_bytes(b"tampered")
            with self.assertRaises(ValueError): run.validate_resume(repository,commit,source,executable,proof)
            executable.write_bytes(b"executable")
            (source/"untouched.txt").write_text("tampered")
            with self.assertRaises(ValueError): run.validate_resume(repository,commit,source,executable,proof)
            (source/"untouched.txt").write_text("original")
            (source/"unexpected.hlsl").write_text("injected")
            with self.assertRaises(ValueError): run.validate_resume(repository,commit,source,executable,proof)
            self.assertEqual(json.dumps(proof),frozen)

    def test_windows_proof_paths_and_ambiguous_or_unsafe_keys(self):
        self.assertEqual(run.normalize_pins({r"crates\content\lib.rs":"a"}),{"crates/content/lib.rs":"a"})
        for pins in ({r"a\b":"a","a/b":"a"},{"A/b":"a","a/b":"a"},
                     {"../a":"a"},{r"C:\a":"a"},{r"\\host\a":"a"},{"a//b":"a"},{"a/CON":"a"}):
            with self.assertRaises(ValueError):run.normalize_pins(pins)

    def test_motion_probe_rejects_completed_but_empty_matrix(self):
        import json
        with tempfile.TemporaryDirectory() as folder:
            target=Path(folder)
            (target/"frames.jsonl").write_text(json.dumps({"kind":"complete","frames":64,"paths":2,"tracks":4})+"\n")
            with self.assertRaises(ValueError):motion_run.validate(target)

    def test_reused_proof_binding_and_safe_temp(self):
        import json
        with tempfile.TemporaryDirectory() as folder:
            root=Path(folder);proof_path=root/"proof.json"
            proof={"commit":"a"*40,"repo":str(root/"external"),"executable":str(root/"saved.exe")}
            proof_path.write_text(json.dumps(proof))
            external,bound=run.reused_proof(proof_path,"a"*40)
            self.assertEqual(external,proof)
            self.assertEqual(run.reused_proof(proof_path,"a"*40,bound)[0],proof)
            original=proof_path.read_bytes()
            with self.assertRaises(ValueError):run.reused_proof(proof_path,"b"*40,bound)
            other=root/"other.json";other.write_bytes(original)
            with self.assertRaises(ValueError):run.reused_proof(other,"a"*40,bound)
            proof_path.write_text(json.dumps(dict(proof,executable="substituted")))
            with self.assertRaises(ValueError):run.reused_proof(proof_path,"a"*40,bound)
            with self.assertRaises(ValueError):run.isolated_work_path(Path("relative"))
            self.assertEqual(run.isolated_work_path(root),root.resolve())
            temp=run.reuse_temp(root/"work");(temp/"retained").write_text("keep")
            self.assertEqual(run.reuse_temp(root/"work"),temp)
            self.assertEqual((temp/"retained").read_text(),"keep")
            bad=root/"bad"; (bad/"B").mkdir(parents=True);(bad/"B/tmp").write_text("file")
            with self.assertRaises(ValueError):run.reuse_temp(bad)

    def test_python_sources_parse(self):
        for path in (Path(__file__).parent/"queue/temporal_replay").glob("*.py"):
            ast.parse(path.read_text(encoding="utf-8"),filename=str(path))

if __name__=="__main__": unittest.main()
