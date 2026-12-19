"""Queue-only cost-aware depth seed verification. All native work is serialized by Pueue."""
from pathlib import Path
import hashlib, io, json, os, shutil, subprocess, sys, zipfile
from hiz_seed_trace import instrument

FOX_SHA="f31cd2707ebc514fef0e73661fc6a252e90d13c95aead7ec92cfeeb3986e698f"
BUDGET=17*1024**3

def sha(p):
    h=hashlib.sha256()
    with Path(p).open("rb") as f:
        for b in iter(lambda:f.read(1024*1024),b""):h.update(b)
    return h.hexdigest()

def save(path,value):path.write_text(json.dumps(value,indent=2),encoding="utf-8")

def run(command,cwd,env,log):
    with log.open("w",encoding="utf-8") as f:
        subprocess.run(command,cwd=cwd,env=env,stdout=f,stderr=subprocess.STDOUT,check=True)

def verify_traces(results):
    rows=[]
    for r in results["records"]:
        if r["requested"]=="off":continue
        values=json.loads(Path(r["trace"]).read_text(encoding="utf-8-sig"))
        objects=r["objects"]
        if len(values)!=len(objects):raise RuntimeError("GPU trace logical size differs")
        decoded=[]
        for item,raw in zip(objects,values):
            if item["indices"]>=2**29 or raw>>3!=item["indices"]:raise RuntimeError("GPU trace indexCount differs from scene")
            flag=raw&7
            if flag not in (0,2,3,5):raise RuntimeError("invalid visibility flag")
            decoded.append(dict(id=item["id"],indices=raw>>3,seed=flag==5,visible=bool(flag&1),frustum=flag!=0))
        stats=r["samples"][-1]["work"]["culling_stats"]
        expected=dict(frustum_candidates=sum(x["frustum"] for x in decoded),occluders=sum(x["seed"] for x in decoded),visible=sum(x["visible"] for x in decoded),seed_indices=sum(x["indices"] for x in decoded if x["seed"]),visible_indices=sum(x["indices"] for x in decoded if x["visible"]))
        if stats!=expected:raise RuntimeError(("GPU aggregate/trace differs",stats,expected))
        rows.append(dict(variant=r["variant"],sample=r["sample"]["sample_index"],ao=r["ao"],round=r["round"],requested=r["requested"],objects=decoded,stats=stats))
    return rows

def main():
    out=Path(sys.argv[1]).resolve();out.mkdir(parents=True,exist_ok=True)
    queue=out.parents[2]
    stage=queue/"work/hiz-seed-selection"/out.parent.name
    if stage.exists():raise RuntimeError("owned stage exists; preserve evidence")
    if shutil.disk_usage(queue).free < BUDGET+2*1024**3:raise RuntimeError("need17GiB own+2GiB reserve on E")
    stage.mkdir(parents=True);source=stage/"source";source.mkdir();target=stage/"target";temp=stage/"temp";temp.mkdir()
    pilot=len(sys.argv)>2 and sys.argv[2]=="--pilot"
    head=subprocess.check_output(["git","rev-parse","HEAD"],text=True).strip()
    archive=subprocess.check_output(["git","archive","--format=zip",head])
    with zipfile.ZipFile(io.BytesIO(archive)) as z:z.extractall(source)
    config=json.loads((queue/"fixtures/visibility-route/config.json").read_text(encoding="utf-8-sig"))
    fox=Path(config["fox"])
    if sha(fox)!=FOX_SHA:raise RuntimeError("Fox pin differs from prior control696/707")
    retained=stage/"input/Fox.glb";retained.parent.mkdir();shutil.copy2(fox,retained)
    prefix=(source/"scripts/queue/visibility_probe.rs").read_text(encoding="utf-8-sig").split("fn main() -> Result<(), String> {",1)
    if len(prefix)!=2:raise RuntimeError("fixture helper anchor")
    probe=source/"crates/render-vulkan/examples/hiz_seed_selection.rs"
    probe.write_text(prefix[0]+(source/"scripts/queue/hiz_seed_probe.rs").read_text(encoding="utf-8-sig"),encoding="utf-8",newline="\n")
    # A separate untouched product example verifies that trace/reference hooks
    # are not required for actual rendering. Both use the same target cache.
    env=dict(os.environ,CARGO_TARGET_DIR=str(target),CARGO_INCREMENTAL="0",TEMP=str(temp),TMP=str(temp),TMPDIR=str(temp),MODULE_ENGINE_RESOURCE_ROOT=str(source))
    env.pop("MODULE_ENGINE_HIZ_COST_PILOT",None)
    if pilot:env["MODULE_ENGINE_HIZ_COST_PILOT"]="1"
    base=["cargo","--offline","--locked","--release","--target","x86_64-pc-windows-msvc","-p","module-engine-vulkan"]
    command=[base[0],"build",*base[1:],"--features","module-engine-content/gltf-playback","--example","hiz_material_check","--example","hiz_seed_selection"]
    binding=dict(pilot=pilot,head=head,tree=subprocess.check_output(["git","rev-parse",head+"^{tree}"],text=True).strip(),stage=str(stage),source=str(source),archive_sha256=hashlib.sha256(archive).hexdigest(),fox_sha256=FOX_SHA,own_budget_bytes=BUDGET,source_unchanged={p.relative_to(source).as_posix():sha(p) for p in source.rglob("*") if p.is_file()},commands=[])
    dxc=Path(env.get("MODULE_ENGINE_DXC",""))
    if not dxc.is_file():raise RuntimeError("queue must provide its pinned native DXC")
    binding["dxc"]=dict(path=str(dxc),sha256=sha(dxc))
    package=json.loads((source/".module-engine-package.json").read_text(encoding="utf-8"))
    binding["hiz_material_full_pin"]=package["files"]["crates/render-vulkan/examples/hiz_material_check.rs"]
    if binding["hiz_material_full_pin"]!=sha(source/"crates/render-vulkan/examples/hiz_material_check.rs"):raise RuntimeError("material example Full pin differs")
    binding["material_example_module_sources"]=[name for name,paths in package["module_sources"].items() if "crates/render-vulkan/examples/hiz_material_check.rs" in paths]
    binding["module_sources_sizes"]={name:len(paths) for name,paths in package["module_sources"].items()}
    save(out/"binding.json",binding)
    run(command,source,env,stage/"product-build.log");binding["commands"].append(command)
    product=target/"x86_64-pc-windows-msvc/release/examples/hiz_material_check.exe";saved_product=stage/"hiz_material_check.exe";shutil.copy2(product,saved_product)
    run([str(saved_product),str(stage/"product-results")],source,env,stage/"product-run.log")
    product_probe=target/"x86_64-pc-windows-msvc/release/examples/hiz_seed_selection.exe"
    saved_probe=stage/"product_hiz_seed_selection.exe";shutil.copy2(product_probe,saved_probe)
    run([str(saved_probe),str(stage/"product-route"),str(retained),str(stage/"images"),"product"],source,env,stage/"product-route.log")
    binding["product_route_exe_sha256"]=sha(saved_probe)
    # Instrument only the isolated archive, never the author's checkout.
    instrument(source)
    patched=["assets/gpu/scene_culling.hlsl","crates/render-vulkan/src/culling.rs","crates/render-vulkan/src/vulkan.rs","crates/render-vulkan/examples/hiz_seed_selection.rs"]
    binding["patched"]={p:sha(source/p) for p in patched}
    save(out/"binding.json",binding)
    command=[base[0],"build",*base[1:],"--features","module-engine-content/gltf-playback","--example","hiz_seed_selection"]
    run(command,source,env,stage/"build.log");binding["commands"].append(command)
    exe=target/"x86_64-pc-windows-msvc/release/examples/hiz_seed_selection.exe";saved=stage/"hiz_seed_selection.exe";shutil.copy2(exe,saved)
    command=[str(saved),str(stage/"results"),str(retained),str(stage/"images")]
    binding.update(exe=str(saved),exe_sha256=sha(saved),product_exe_sha256=sha(saved_product),execution=command)
    save(out/"binding.json",binding)
    run(command,source,env,stage/"run.log")
    result=json.loads((stage/"results/result.json").read_text(encoding="utf-8-sig"))
    if "RTX 4080 SUPER" not in result["adapter"]:raise RuntimeError("actual adapter differs")
    objects=verify_traces(result);save(stage/"per-object.json",objects)
    product_result=json.loads((stage/"product-route/result.json").read_text(encoding="utf-8-sig"))
    keys=("variant","ao","round","requested")
    product_rows={(tuple(r[k] for k in keys),r["sample"]["sample_index"]):r for r in product_result["records"]}
    parity=[]
    for r in result["records"]:
        if r["requested"] in ("legacy_hiz","prior_hiz"):continue
        old=product_rows[(tuple(r[k] for k in keys),r["sample"]["sample_index"])]
        stat_equal=old["samples"][-1]["work"]["culling_stats"]==r["samples"][-1]["work"]["culling_stats"]
        entry=dict(variant=r["variant"],sample=r["sample"]["sample_index"],ao=r["ao"],round=r["round"],requested=r["requested"],input_equal=old["input_sha256"]==r["input_sha256"],image_equal=old["image"]==r["image"],stats_equal=stat_equal)
        parity.append(entry)
    prior={(tuple(r[k] for k in keys if k!="requested"),r["sample"]["sample_index"]):r for r in result["records"] if r["requested"]=="prior_hiz"}
    prior_checks=[]
    for r in result["records"]:
        if r["requested"]!="hi_z":continue
        old=prior[(tuple(r[k] for k in keys if k!="requested"),r["sample"]["sample_index"])]
        stats_equal=old["samples"][-1]["work"]["culling_stats"]==r["samples"][-1]["work"]["culling_stats"]
        trace_equal=json.loads(Path(old["trace"]).read_text())==json.loads(Path(r["trace"]).read_text())
        prior_checks.append(dict(variant=r["variant"],sample=r["sample"]["sample_index"],ao=r["ao"],round=r["round"],stats_equal=stats_equal,trace_equal=trace_equal,image_equal=old["image"]==r["image"]))
    save(stage/"prior-gather-parity.json",prior_checks)
    if not all(r["stats_equal"] and r["trace_equal"] for r in prior_checks):raise RuntimeError("gather changed seed/visible policy")
    save(stage/"product-trace-parity.json",parity)
    if not all(r["input_equal"] and r["stats_equal"] for r in parity):raise RuntimeError("instrumentation changed scene/counters")
    summary=dict(scope=result["scope"],adapter=result["adapter"],size=result["size"],pixels_equal=result["pixels_equal"] and product_result["pixels_equal"] and all(r["image_equal"] for r in parity),record_count=len(result["records"]),result=str(stage/"results/result.json"),per_object=str(stage/"per-object.json"),transitions=str(stage/"results/transitions.json"))
    binding["shader_cache"]={p.relative_to(source).as_posix():sha(p) for p in (source/".work/shader-cache").rglob("*") if p.is_file()}
    binding["dxc_unchanged"]=sha(dxc)==binding["dxc"]["sha256"]
    if not binding["dxc_unchanged"]:raise RuntimeError("DXC changed")
    binding["inputs_unchanged"]=sha(fox)==sha(retained)==FOX_SHA
    if not binding["inputs_unchanged"]:raise RuntimeError("input mutated")
    for p,h in binding["source_unchanged"].items():
        if p not in patched and sha(source/p)!=h:raise RuntimeError("unmodified source changed: "+p)
    if any(sha(source/p)!=h for p,h in binding["patched"].items()):raise RuntimeError("patched source mutated")
    files={p.relative_to(stage).as_posix():sha(p) for p in stage.rglob("*") if p.is_file() and not (p.is_relative_to(target) or p.is_relative_to(source) or p.is_relative_to(temp))}
    binding["evidence"]=files
    binding["stage_bytes"]=sum(p.stat().st_size for p in stage.rglob("*") if p.is_file())
    save(out/"binding.json",binding);save(out/"summary.json",summary)
    if binding["stage_bytes"]>BUDGET:raise RuntimeError("own17GiB budget exceeded")
    if not summary["pixels_equal"]:raise RuntimeError("strict RGBA differences; retained for investigation")

if __name__=="__main__":main()
