"""Machine-specific inputs are installed separately; no private paths in source."""
from pathlib import Path
import json
import hashlib
import subprocess
import sys

out=Path(sys.argv[1])
config=Path(sys.argv[2])
if out.exists(): raise ValueError("Need new evidence index")
inputs=json.loads(config.read_text(encoding="utf-8-sig"))
required={"baseline","candidate","baseline_package","candidate_package","dxc","assignments","work","evidence"}
if not required.issubset(inputs): raise ValueError("Incomplete installed temporal input fixture")
out.mkdir(parents=True)
(out/"location.json").write_text(json.dumps(dict(inputs,config_sha256=hashlib.sha256(config.read_bytes()).hexdigest()),indent=2)+"\n")
argv=[sys.executable,"-B",str(Path(__file__).with_name("run.py")),inputs["evidence"],
      "--work",inputs["work"],"--baseline",inputs["baseline"],"--candidate",inputs["candidate"],
      "--baseline-package",inputs["baseline_package"],"--candidate-package",inputs["candidate_package"],
      "--dxc",inputs["dxc"],"--assignments",inputs["assignments"]]
for option in ("build_only","resume","rebuild"):
    if inputs.get(option): argv.append("--"+option.replace("_","-"))
if inputs.get("reuse_candidate_proof"): argv.extend(("--reuse-candidate-proof",inputs["reuse_candidate_proof"]))
if inputs.get("dump_serial"): argv.extend(("--dump-serial",str(inputs["dump_serial"])))
subprocess.run(argv,check=True)
