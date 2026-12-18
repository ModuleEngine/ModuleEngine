"""Prepare a conservative integration tree without changing refs, checkout or real index."""
import argparse
from decimal import Decimal, DecimalException
import hashlib
import io
import json
import math
import os
from pathlib import Path
import re
import subprocess

MANIFEST = '.module-engine-package.json'
REGISTRY = 'scripts/queue/checks.json'
MANAGED = {MANIFEST, REGISTRY}
MISSING = object()
BLOBS = {}

def equal(left, right):
    if type(left) is not type(right):
        return False
    if isinstance(left, dict):
        return left.keys() == right.keys() and all(equal(left[k], right[k]) for k in left)
    if isinstance(left, list):
        return len(left) == len(right) and all(equal(a, b) for a, b in zip(left, right))
    return left == right



class Refused(ValueError):
    pass


def git(root, *args, data=None, env=None):
    return subprocess.check_output(['git', *args], cwd=root, input=data, env=env)


def revision(root, value):
    return git(root, 'rev-parse', '--verify', '--end-of-options', value + '^{commit}').decode().strip()


def safe_path(path):
    if not path or any(c in path for c in '\r\n\\:\x00<>"|?*') or path.startswith('/') or any(p in ('', '.', '..') for p in path.split('/')):
        raise Refused('Unsafe path: ' + repr(path))


def tree(root, rev):
    result = {}
    folded = set()
    for line in git(root, 'ls-tree', '-rz', rev).split(b'\0'):
        if not line:
            continue
        attr, raw_path = line.split(b'\t', 1)
        mode, kind, oid = attr.decode().split()
        path = raw_path.decode('utf-8')
        safe_path(path)
        if path.casefold() in folded:
            raise Refused('Case-colliding path: ' + path)
        folded.add(path.casefold())
        result[path] = (mode, kind, oid)
    return result


def load_json(data, label):
    def finite_lossless_number(token):
        try:
            value = float(token)
            if not math.isfinite(value) or Decimal(token) != Decimal(str(value)):
                raise Refused('JSON number cannot round-trip without loss in ' + label + ': ' + token)
            return value
        except (ValueError, OverflowError, DecimalException) as error:
            raise Refused('JSON number cannot round-trip without loss in ' + label + ': ' + token) from error

    def pairs(entries):
        value = {}
        for key, item in entries:
            if key in value:
                raise Refused('Duplicate JSON key in ' + label + ': ' + key)
            value[key] = item
        return value
    try:
        result = json.loads(data, object_pairs_hook=pairs, parse_float=finite_lossless_number,
                            parse_constant=lambda value: (_ for _ in ()).throw(Refused('Nonfinite JSON: ' + label)))
    except (UnicodeError, json.JSONDecodeError) as error:
        raise Refused('Invalid JSON: ' + label) from error
    if not isinstance(result, dict):
        raise Refused('Expected object: ' + label)
    return result


def blob(root, entries, path):
    entry = entries.get(path)
    if entry is None:
        raise Refused('Missing Git file: ' + path)
    if entry[0] not in ('100644', '100755') or entry[1] != 'blob':
        raise Refused('Expected regular Git file: ' + path)
    key = (str(root), entry[2])
    if key not in BLOBS:
        BLOBS[key] = git(root, 'cat-file', 'blob', entry[2])
    return BLOBS[key]


def encode(value):
    try:
        return (json.dumps(value, ensure_ascii=False, indent=2, allow_nan=False) + '\n').encode()
    except ValueError as error:
        raise Refused('Cannot encode nonfinite JSON number') from error


def reconcile(base, ours, theirs, label):
    if equal(ours, theirs):
        return ours
    if equal(ours, base):
        return theirs
    if equal(theirs, base):
        return ours
    raise Refused('Ambiguous field: ' + label)


def registry_merge(base, ours, theirs):
    # Only independent additions qualify; existing contracts and deletions need review.
    for side in (ours, theirs):
        for key, value in base.items():
            if key not in side or not equal(side[key], value):
                raise Refused('Existing route changed or removed: ' + key)
    for key in (ours.keys() & theirs.keys()) - base.keys():
        raise Refused('Route added on both sides: ' + key)
    result = dict(ours)
    for key, value in theirs.items():
        if key not in result:
            result[key] = value
    # Preserve relative order from both inputs, rejecting contradictory ordering.
    edges = {key: set() for key in result}
    incoming = dict.fromkeys(result, 0)
    for side in (ours, theirs):
        keys = list(side)
        for left, right in zip(keys, keys[1:]):
            if right not in edges[left]:
                edges[left].add(right)
                incoming[right] += 1
    ordered = {}
    rank = {key: index for index, key in enumerate(result)}
    while len(ordered) < len(result):
        ready = [key for key, count in incoming.items() if count == 0 and key not in ordered]
        if not ready:
            raise Refused('Contradictory registry ordering')
        key = min(ready, key=rank.get)
        ordered[key] = result[key]
        for follower in edges[key]:
            incoming[follower] -= 1
    return ordered


def registry_bytes(raw_sides, merged):
    records = {}
    decoder = json.JSONDecoder()
    for raw in reversed(raw_sides):
        text = raw.decode('utf-8')
        pos = text.index('{') + 1
        while True:
            while text[pos].isspace() or text[pos] == ',':
                pos += 1
            if text[pos] == '}':
                break
            start = pos
            key, pos = decoder.raw_decode(text, pos)
            while text[pos].isspace() or text[pos] == ':':
                pos += 1
            _, end = decoder.raw_decode(text, pos)
            records[key] = text[start:end]
            pos = end
    base_keys = set(load_json(raw_sides[0], REGISTRY))
    additions = []
    for raw in raw_sides[1:]:
        keys = list(load_json(raw, REGISTRY))
        previous = None
        gaps = {}
        for index, key in enumerate(keys):
            if key in base_keys:
                previous = key
            else:
                following = next((k for k in keys[index + 1:] if k in base_keys), None)
                gaps.setdefault((previous, following), []).append(key)
        additions.append(gaps)
    # Same-gap additions have no inherited relative layout. Expand just those entries.
    for gap in additions[0].keys() & additions[1].keys():
        for key in additions[0][gap] + additions[1][gap]:
            records[key] = encode({key: merged[key]}).decode()[4:-3]
    return ('{\n  ' + ',\n  '.join(records[key] for key in merged) + '\n}\n').encode()


def merge_manifest(base, ours, theirs):
    result = {}
    for key in dict.fromkeys([*base, *ours, *theirs]):
        if key in ('files', 'backend_files'):
            inventories = [side.get(key) for side in (base, ours, theirs)]
            if not all(isinstance(value, dict) for value in inventories):
                raise Refused('Missing or invalid inventory: ' + key)
            merged = {}
            for path in sorted(set().union(*inventories)):
                safe_path(path)
                values = [side.get(path, MISSING) for side in inventories]
                if MISSING in values:
                    # New membership from one side is allowed, removal is not automatic.
                    if values[0] is not MISSING:
                        raise Refused('Inventory removal needs review: ' + key + ':' + path)
                if path == REGISTRY and all(v is not MISSING for v in values):
                    value = values[1]  # Derived only after validating input pins.
                else:
                    value = reconcile(*values, key + ':' + path)
                if value is not MISSING:
                    merged[path] = value
            result[key] = merged
        else:
            value = reconcile(*(side.get(key, MISSING) for side in (base, ours, theirs)), key)
            if value is MISSING:
                raise Refused('Manifest metadata removal: ' + key)
            result[key] = value
    return result


def pin_errors(root, entries, manifest, overrides=None):
    overrides = overrides or {}
    needed = set().union(*(set(manifest.get(section, {})) for section in ('files', 'backend_files')))
    needed.update(('scripts/full-external-files.json', 'toolchain-manifest.json', 'scripts/linux-toolchain.json'))
    oids = list(dict.fromkeys(entries[p][2] for p in needed if p in entries and
                             entries[p][1] == 'blob' and (str(root), entries[p][2]) not in BLOBS))
    if oids:
        stream = io.BytesIO(git(root, 'cat-file', '--batch', data=('\n'.join(oids) + '\n').encode()))
        for oid in oids:
            header = stream.readline().split()
            if len(header) != 3 or header[1] != b'blob':
                raise Refused('Invalid Git object stream')
            BLOBS[(str(root), oid)] = stream.read(int(header[2]))
            if stream.read(1) != b'\n':
                raise Refused('Invalid Git object boundary')
    def read(path):
        return overrides[path] if path in overrides else blob(root, entries, path)
    external_path = 'scripts/full-external-files.json'
    external = load_json(read(external_path), external_path) if external_path in entries else {}
    windows = load_json(read('toolchain-manifest.json'), 'toolchain')['dxc']['files']
    linux_path = 'scripts/linux-toolchain.json'
    linux = load_json(read(linux_path), linux_path)['dxc']['files'] if linux_path in entries else {}
    errors = {}
    for section in ('files', 'backend_files'):
        values = manifest.get(section)
        if not isinstance(values, dict):
            raise Refused('Invalid inventory: ' + section)
        for path, expected in values.items():
            safe_path(path)
            if not isinstance(expected, str) or not re.fullmatch('[0-9a-f]{64}', expected):
                raise Refused('Invalid pin: ' + section + ':' + path)
            if path in entries:
                if path in external:
                    raise Refused('External entry shadows Git file: ' + path)
                actual = hashlib.sha256(read(path)).hexdigest()
            elif path in external and section == 'backend_files':
                record = external[path]
                if not isinstance(record, dict) or set(record) != {'source', 'sha256'}:
                    raise Refused('Invalid external declaration fields: ' + path)
                actual = record['sha256']
                if not isinstance(actual, str) or not re.fullmatch('[0-9a-f]{64}', actual):
                    raise Refused('Invalid external SHA-256: ' + path)
                source = record['source']
                canonical = {'windows-dxc': windows.get(path.removeprefix('tools/dxc/')),
                             'linux-dxc': linux.get(path), 'download-receipt': actual}.get(source)
                if source == 'download-receipt' and path not in ('tools/dxc/download.json', 'tools/dxc/download-linux.json'):
                    raise Refused('Unsupported download receipt: ' + path)
                if canonical != actual:
                    raise Refused('Invalid external declaration: ' + path)
            else:
                errors[section + ':' + path] = 'missing Git file or undeclared external delivery'
                continue
            if actual != expected:
                errors[section + ':' + path] = 'SHA-256 mismatch'
    if any(path not in manifest['backend_files'] for path in external):
        raise Refused('External declaration absent from backend inventory')
    return errors


def prepare(root, ours_value, theirs_value, output, historical=False, expected_tree=None, canonicalize_module_sources=False):
    if historical and expected_tree is None:
        raise Refused('Historical diagnostic requires an existing expected Git tree')
    if canonicalize_module_sources and not historical:
        raise Refused('Module source canonicalization is historical diagnostic only')
    expected_oid = git(root, 'rev-parse', '--verify', '--end-of-options', expected_tree + '^{tree}').decode().strip() if expected_tree else None
    ours = revision(root, ours_value)
    theirs = revision(root, theirs_value)
    bases = git(root, 'merge-base', '--all', ours, theirs).decode().split()
    if len(bases) != 1:
        raise Refused('Exactly one merge base required')
    base = bases[0]
    trees = [tree(root, rev) for rev in (base, ours, theirs)]
    b, o, t = trees
    changed = [{p for p in b.keys() | side.keys() if b.get(p) != side.get(p)} for side in (o, t)]
    overlap = sorted((changed[0] & changed[1]) - MANAGED)
    if overlap:
        raise Refused('Source overlap requires review: ' + ', '.join(overlap))
    manifests = [load_json(blob(root, entries, MANIFEST), MANIFEST) for entries in trees]
    registries = [load_json(blob(root, entries, REGISTRY), REGISTRY) for entries in trees]
    errors = [pin_errors(root, entries, manifest) for entries, manifest in zip(trees, manifests)]
    if not historical and any(errors):
        raise Refused('Input pin validation failed: ' + json.dumps(errors))
    if historical:
        # Historical mode may preserve old defects, never introduce new bad pins.
        for index in (1, 2):
            for key, reason in errors[index].items():
                section, path = key.split(':', 1)
                if key not in errors[0] or manifests[index][section].get(path) != manifests[0][section].get(path) or trees[index].get(path) != trees[0].get(path):
                    raise Refused('New invalid pin in historical input: ' + key + ': ' + reason)
    registry = registry_merge(*registries)
    manifest = merge_manifest(*manifests)
    canonicalized_modules = []
    module_source_gaps = {}
    if canonicalize_module_sources:
        modules = manifest.get('module_sources', {})
        if not isinstance(modules, dict):
            raise Refused('Invalid module_sources')
        expected_manifest = load_json(blob(root, tree(root, expected_oid), MANIFEST), 'expected manifest')
        expected_modules = expected_manifest.get('module_sources', {})
        if set(modules) != set(expected_modules):
            raise Refused('Historical module IDs differ from expected tree')
        generated_sources = {p for p in manifest['files'] if p.startswith('crates/') and p.endswith(('.rs', 'Cargo.toml'))}
        for key, paths in modules.items():
            if not isinstance(paths, list) or not all(isinstance(p, str) for p in paths) or len(set(paths)) != len(paths):
                raise Refused('Module sources must be unique path sets: ' + key)
            expected_paths = expected_modules[key]
            if not isinstance(expected_paths, list) or not all(isinstance(p, str) for p in expected_paths) or len(set(expected_paths)) != len(expected_paths) or set(paths) != set(expected_paths):
                raise Refused('Historical module source membership differs from expected tree: ' + key)
            if set(paths) != generated_sources:
                module_source_gaps[key] = {'declared_count': len(paths), 'full_native_count': len(generated_sources),
                                           'missing_from_full_native_set': sorted(generated_sources - set(paths)),
                                           'matches_full_native_set': False}
            for path in paths:
                safe_path(path)
                if path not in manifest['files'] or not path.startswith('crates/') or not path.endswith(('.rs', 'Cargo.toml')):
                    raise Refused('Invalid native module source: ' + path)
            if paths != sorted(paths):
                canonicalized_modules.append(key)
                modules[key] = sorted(paths)
    result = dict(b)
    for side, paths in zip((o, t), changed):
        for path in paths - MANAGED:
            if path in side:
                result[path] = side[path]
            else:
                result.pop(path, None)
    registry_data = registry_bytes([blob(root, entries, REGISTRY) for entries in trees], registry)
    for section in ('files', 'backend_files'):
        if REGISTRY in manifest[section]:
            manifest[section][REGISTRY] = hashlib.sha256(registry_data).hexdigest()
    folded = {}
    for path in sorted(result):
        normalized = path.casefold()
        if normalized in folded:
            raise Refused('Integrated case collision: ' + path + ' / ' + folded[normalized])
        folded[normalized] = path
    for path in result:
        parts = path.casefold().split('/')
        if any('/'.join(parts[:index]) in folded for index in range(1, len(parts))):
            raise Refused('Integrated file/directory collision: ' + path)
    overrides = {REGISTRY: registry_data, MANIFEST: encode(manifest)}
    final_errors = pin_errors(root, result, manifest, overrides)
    if final_errors and not historical:
        raise Refused('Integrated pin validation failed: ' + json.dumps(final_errors))
    if historical and any(key not in errors[0] for key in final_errors):
        raise Refused('New integrated pin error')
    output = Path(output).resolve()
    repo = Path(git(root, 'rev-parse', '--show-toplevel').decode().strip()).resolve()
    if output == repo or repo in output.parents and output.relative_to(repo).parts[0] not in ('work', 'outputs'):
        raise Refused('Output must be outside tracked checkout paths')
    if repo in output.parents:
        relative_output = output.relative_to(repo).as_posix().casefold()
        tracked = set(tree(root, 'HEAD'))
        tracked.update(path.decode('utf-8') for path in git(root, 'ls-files', '--cached', '-z').split(b'\0') if path)
        for path in tracked:
            normalized = path.casefold()
            if (normalized == relative_output or normalized.startswith(relative_output + '/')
                    or relative_output.startswith(normalized + '/')):
                raise Refused('Output overlaps tracked HEAD/index path: ' + path)
    common = Path(git(root, 'rev-parse', '--git-common-dir').decode().strip())
    if not common.is_absolute():
        common = Path(root) / common
    common = common.resolve()
    if output == common or common in output.parents:
        raise Refused('Output may not be inside Git metadata')
    output.mkdir(parents=True, exist_ok=False)
    # A private index changes no checkout, real index, branch, refs or Git settings.
    objects = output / 'objects'
    objects.mkdir()
    common = Path(git(root, 'rev-parse', '--git-common-dir').decode().strip())
    if not common.is_absolute():
        common = Path(root) / common
    env = dict(os.environ, GIT_INDEX_FILE=str(output / 'private-index'),
               GIT_OBJECT_DIRECTORY=str(objects),
               GIT_ALTERNATE_OBJECT_DIRECTORIES=str((common / 'objects').resolve()))
    try:
        git(root, 'read-tree', base, env=env)
        for path, data in overrides.items():
            mode = reconcile(*(entries[path][0] for entries in trees), 'file mode:' + path)
            oid = git(root, 'hash-object', '-w', '--stdin', data=data, env=env).decode().strip()
            result[path] = (mode, 'blob', oid)
        lines = []
        for path in sorted(b.keys() | result.keys()):
            if path not in result:
                lines.append('0 ' + '0' * 40 + '\t' + path + '\0')
            else:
                mode, kind, oid = result[path]
                lines.append(f'{mode} {oid}\t{path}\0')
        git(root, 'update-index', '-z', '--index-info', data=''.join(lines).encode(), env=env)
        oid = git(root, 'write-tree', env=env).decode().strip()
    finally:
        (output / 'private-index').unlink(missing_ok=True)
    inventory_changes = {}
    for section in ('files', 'backend_files'):
        inventory_changes[section] = [{p: ('added' if p not in manifests[0][section] else
                                           'removed' if p not in side[section] else 'changed')
                                      for p in manifests[0][section].keys() | side[section].keys()
                                      if manifests[0][section].get(p) != side[section].get(p)}
                                     for side in manifests[1:]]
    metadata_changes = [key for key in manifest if key not in ('files', 'backend_files') and
                        not equal(manifest.get(key, MISSING), manifests[0].get(key, MISSING))]
    report = {'schema_version': 1, 'base': base, 'ours': ours, 'theirs': theirs,
              'tree': oid, 'object_directory': str(objects), 'alternate_objects': env['GIT_ALTERNATE_OBJECT_DIRECTORIES'], 'ready_for_review': not historical and not final_errors,
              'historical_diagnostic': historical, 'expected_tree': expected_oid,
              'matches_expected_tree': oid == expected_oid if expected_oid else None,
              'canonicalized_module_sources': canonicalized_modules, 'module_source_gaps': module_source_gaps, 'input_pin_errors': errors,
              'integrated_pin_errors': final_errors, 'changed_paths': [sorted(p) for p in changed],
              'registry_keys': list(registry), 'inventory_changes': inventory_changes,
              'metadata_changes': metadata_changes, 'registry_layout': 'preserve raw entries; expand additions sharing one base-key gap', 'note': 'Tree preparation is not review, CI or merge authorization.'}
    (output / 'report.json').write_bytes(encode(report))
    for path, data in overrides.items():
        destination = output / path
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(data)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--ours', required=True)
    parser.add_argument('--theirs', required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--historical-diagnostic', action='store_true', help='Replay inherited bad pins; never marks result ready')
    parser.add_argument('--expected-tree', help='Existing Git tree required for a historical replay')
    parser.add_argument('--canonicalize-historical-module-sources', action='store_true')
    args = parser.parse_args()
    try:
        report = prepare(Path(__file__).resolve().parent.parent, args.ours, args.theirs,
                         args.output, args.historical_diagnostic, args.expected_tree,
                         args.canonicalize_historical_module_sources)
    except (Refused, OSError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        parser.exit(2, str(error) + '\n')
    print(json.dumps(report, indent=2))
    return 1 if report['matches_expected_tree'] is False else 0


if __name__ == '__main__':
    raise SystemExit(main())
