"""Read-only prerequisite control on a split Engine scene; not a rendering proof."""
import argparse
import hashlib
import json
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", type=Path)
    parser.add_argument("--ticks", type=int, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    raw = args.scene.read_bytes()
    document = json.loads(raw)
    if document["scene_asset_version"] != 1 or args.ticks <= 0:
        raise ValueError("Unsupported scene or interval")
    samples = []
    for _ in range(args.ticks):
        objects = document["scene"]["objects"]
        paths = [node.get("components", {}).get("mesh", {}).get("path", "") for node in objects]
        samples.append(sum(path.lower().endswith((".gltf", ".glb")) for path in paths))
    args.output.write_text(json.dumps({"scene_asset_version": 1, "input_sha256": hashlib.sha256(raw).hexdigest(),
                                      "samples": len(samples), "gltf_nodes_min": min(samples),
                                      "objects": len(objects)}, indent=2), encoding="utf-8")


if __name__ == "__main__":
    main()
