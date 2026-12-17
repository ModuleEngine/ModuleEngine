# Preparing independent branch integrations

[English](workflow-integration.md) | [Русский](ru/workflow-integration.md) | [Documentation](README.md)

[`scripts/prepare_integration.py`](../scripts/prepare_integration.py) prepares a reviewable Git tree from two committed branches. It does not install a merge driver, edit a checkout, real index, refs, repository settings or queue release, or publish a commit. Its private index and new Git objects live in a new output directory. The original object database is read through an alternate. Preserve that directory and the original repository while inspecting the result.

```powershell
python -B scripts/prepare_integration.py --ours <branch-head> --theirs <main-head> --output outputs/integration-unique
python -B -m unittest discover -s scripts -p test_prepare_integration.py -v
```

Both heads and their unique common ancestor are resolved to exact commits. Intersections outside `.module-engine-package.json` and `scripts/queue/checks.json` require human integration, even if the overlapping bytes are equal. Disjoint source changes retain their raw Git blobs and modes. Cross-branch case and file/directory collisions are refused. The output directory must be new and outside tracked checkout paths and Git metadata.

The registry accepts only independent additions. Existing route edits/removals, duplicate additions, duplicate JSON keys, and contradictory ordering are refused. Relative order from both inputs is preserved; ties between independent additions use the `ours` order first. Existing record formatting remains intact. Additions in the same gap between old keys are expanded with two-space JSON indentation. This deterministic rule changes layout, never route values.

Both `files` and `backend_files` are merged per path. Membership removal, ambiguous pins and conflicting manual metadata require review; one-sided metadata changes are preserved and listed in the report. Every input pin is checked against raw committed bytes. Declared external DXC deliveries must agree with their toolchain manifest or recognized download receipt. Undeclared missing files, external entries shadowing Git files, unsafe paths, invalid hashes and unknown external origins are refused. Only the merged registry pin is derived, in each inventory containing it. Source hashes are never silently repaired. The integrated inventory is checked again. JSON comparison distinguishes booleans, integers and floats.

`report.json` records commits, prepared tree, private object paths, changed paths, inventory/metadata changes, registry ordering/layout and pin errors. `ready_for_review` means preparation passed; independent review and CI on the final published tree remain mandatory. Semantic compatibility of disjoint source changes is not established by this tool. To inspect the tree with Git, set `GIT_OBJECT_DIRECTORY` and `GIT_ALTERNATE_OBJECT_DIRECTORIES` to the report's `object_directory` and `alternate_objects` for that command only. Do not replace a working tree or real index with the result automatically.

## Historical diagnostic

`--historical-diagnostic --expected-tree <existing-tree>` replays old integrations without treating them as publishable candidates. New or changed bad pins are always refused. Unchanged inherited pin errors are listed for ancestor, both sides and result. `ready_for_review` is always false; a tree mismatch also exits nonzero.

`--canonicalize-historical-module-sources` is available only in that diagnostic mode. It sorts only unique `module_sources` lists whose membership exactly equals the stock generator's set of `files` paths under `crates/` ending in `.rs` or `Cargo.toml`. The generator uses ordered map keys; its availability check uses membership, not list order. All changed module IDs are recorded. Other manual fields retain their order and values. The normal preparation mode does not canonicalize these lists.

The historical pilot reconstructed the complete accepted trees of [#168](https://github.com/ModuleEngine/ModuleEngine/pull/168), [#171](https://github.com/ModuleEngine/ModuleEngine/pull/171), [#172](https://github.com/ModuleEngine/ModuleEngine/pull/172), [#175](https://github.com/ModuleEngine/ModuleEngine/pull/175), [#180](https://github.com/ModuleEngine/ModuleEngine/pull/180) and [#182](https://github.com/ModuleEngine/ModuleEngine/pull/182), with the explicit module-source diagnostic normalization needed for #180. Additional source intersections were refused for [#165](https://github.com/ModuleEngine/ModuleEngine/pull/165), [#169](https://github.com/ModuleEngine/ModuleEngine/pull/169) and [#181](https://github.com/ModuleEngine/ModuleEngine/pull/181). These are historical tree comparisons, not renewed product acceptance.

Before #171, the ancestor and relevant old branches contain four inherited backend SHA mismatches (`docs/evidence/mf-3b.1/README.md`, its Russian counterpart, `scripts/queue/mf-arpg-frame-contracts.ps1`, `scripts/queue/mf-physics-probe.ps1`) and ten DXC delivery paths not yet declared externally. #168 retains all fourteen findings. #171's source-fix side is clean, its ancestor/other side retain fourteen, and its integrated result is clean. #172's ancestor/old branch retain fourteen, while the newer main and result are clean. The ordinary strict mode refuses these old invalid inputs. Historical matching cannot bypass today's pin checks.
