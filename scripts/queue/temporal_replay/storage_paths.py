"""Machine-supplied temporal replay paths must stay on the queue's work volume."""
import json
import os
from pathlib import Path


def register_build_roots(*paths):
    job = Path(os.environ["MODULE_ENGINE_QUEUE_WORK"])
    parent = job.parent.resolve(strict=True)
    if parent.drive.lower() != "e:" or job.resolve(strict=True) != job:
        raise ValueError(f"Expected an isolated E: queue job directory, got {job}")
    owned = []
    for value in paths:
        path = Path(value)
        if (not path.is_absolute() or ".." in path.parts or path == parent
                or not path.is_relative_to(parent) or path.resolve() != path):
            raise ValueError(f"Build directory must be below {parent} without redirects: {path}")
        owned.append(str(path))
    with (job / "build-roots.json").open("x", encoding="utf-8") as record:
        json.dump(owned, record, indent=2)
