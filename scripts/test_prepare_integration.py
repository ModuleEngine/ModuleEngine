"""Isolated Git integration regressions. No production refs/index/settings are edited."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from prepare_integration import MANIFEST, REGISTRY, Refused, encode, git, prepare

def result_git(root, result, *args):
    return git(root, *args, env=dict(os.environ, GIT_OBJECT_DIRECTORY=result['object_directory'],
                                   GIT_ALTERNATE_OBJECT_DIRECTORIES=result['alternate_objects']))


class IntegrationTests(unittest.TestCase):
    def setUp(self):
        # Windows stand build/work material stays on E; CI uses its isolated temp root.
        parent = Path('E:/ModuleEngine/work') if os.name == 'nt' else None
        if parent:
            parent.mkdir(parents=True, exist_ok=True)
        self.tmp = tempfile.TemporaryDirectory(prefix='integration-test-', dir=parent)
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / 'repo'
        self.root.mkdir()
        git(self.root, 'init', '-q')
        git(self.root, 'config', 'user.name', 'Test')
        git(self.root, 'config', 'user.email', 'test@example.invalid')
        git(self.root, 'config', 'core.autocrlf', 'false')
        self.write('a', b'first\n')
        self.write('b', b'second\n')
        self.write(REGISTRY, encode({'stock': {'steps': [['echo', 'stock']]}}))
        self.write('toolchain-manifest.json', encode({'dxc': {'files': {}}}))
        self.write('scripts/linux-toolchain.json', encode({'dxc': {'files': {}}}))
        self.write('scripts/full-external-files.json', encode({}))
        self.manifest = {'schema_version': 1, 'profile': 'full', 'files': {}, 'backend_files': {}}
        self.refresh()
        self.base = self.commit()

    def write(self, path, data):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)

    def refresh(self):
        for section, paths in [('files', ('a', REGISTRY)), ('backend_files', ('b', REGISTRY))]:
            for path in paths:
                self.manifest[section][path] = hashlib.sha256((self.root / path).read_bytes()).hexdigest()
        self.write(MANIFEST, encode(self.manifest))

    def commit(self):
        git(self.root, 'add', '.')
        git(self.root, 'commit', '-qm', 'fixture')
        return git(self.root, 'rev-parse', 'HEAD').decode().strip()

    def checkout_base(self):
        git(self.root, 'checkout', '-q', self.base)
        self.manifest = json.loads((self.root / MANIFEST).read_bytes())

    def branch(self, filename, value, route):
        self.write(filename, value)
        registry = json.loads((self.root / REGISTRY).read_bytes())
        registry[route] = {'steps': [['echo', route]]}
        self.write(REGISTRY, encode(registry))
        self.refresh()
        return self.commit()

    def independent(self):
        ours = self.branch('a', b'ours\n', 'ours')
        self.checkout_base()
        theirs = self.branch('b', b'theirs\n', 'theirs')
        return ours, theirs

    def run_prepare(self, ours, theirs, historical=False):
        out = Path(self.tmp.name) / 'result'
        return prepare(self.root, ours, theirs, out, historical, expected_tree=ours if historical else None)

    def test_independent_sources_and_routes_preserve_real_state(self):
        ours, theirs = self.independent()
        self.write('dirty-untracked', b'keep')
        self.write('a', b'dirty tracked\r\n')
        index = (self.root / '.git/index').read_bytes()
        refs = git(self.root, 'show-ref')
        objects = sorted(p.relative_to(self.root) for p in (self.root / '.git/objects').rglob('*') if p.is_file())
        status = git(self.root, 'status', '--porcelain=v1', '-uall')
        config = (self.root / '.git/config').read_bytes()
        result = self.run_prepare(ours, theirs)
        self.assertTrue(result['ready_for_review'])
        self.assertEqual(result_git(self.root, result, 'show', result['tree'] + ':a'), b'ours\n')
        self.assertEqual(result_git(self.root, result, 'show', result['tree'] + ':b'), b'theirs\n')
        manifest = json.loads(result_git(self.root, result, 'show', result['tree'] + ':' + MANIFEST))
        raw = result_git(self.root, result, 'show', result['tree'] + ':' + REGISTRY)
        self.assertEqual(list(json.loads(raw)), ['stock', 'ours', 'theirs'])
        for section in ('files', 'backend_files'):
            self.assertEqual(manifest[section][REGISTRY], hashlib.sha256(raw).hexdigest())
        self.assertEqual((self.root / '.git/index').read_bytes(), index)
        self.assertEqual(git(self.root, 'show-ref'), refs)
        self.assertEqual(sorted(p.relative_to(self.root) for p in (self.root / '.git/objects').rglob('*') if p.is_file()), objects)
        self.assertEqual(git(self.root, 'status', '--porcelain=v1', '-uall'), status)
        self.assertEqual((self.root / '.git/config').read_bytes(), config)

    def test_source_overlap_refused_even_when_identical(self):
        ours = self.branch('a', b'same\n', 'ours')
        self.checkout_base()
        theirs = self.branch('a', b'same\n', 'theirs')
        with self.assertRaisesRegex(Refused, 'Source overlap.*a'):
            self.run_prepare(ours, theirs)

    def test_shared_added_route_refused(self):
        ours = self.branch('a', b'ours\n', 'duplicate')
        self.checkout_base()
        theirs = self.branch('b', b'theirs\n', 'duplicate')
        with self.assertRaisesRegex(Refused, 'added on both sides'):
            self.run_prepare(ours, theirs)

    def test_existing_route_edit_refused(self):
        ours, _ = self.independent()
        registry = json.loads((self.root / REGISTRY).read_bytes())
        registry['stock']['steps'] = [['echo', 'changed']]
        self.write(REGISTRY, encode(registry))
        self.refresh()
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Existing route changed'):
            self.run_prepare(ours, theirs)

    def test_existing_route_removal_refused(self):
        ours, _ = self.independent()
        self.write(REGISTRY, encode({'theirs': {'steps': []}}))
        self.refresh()
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Existing route changed'):
            self.run_prepare(ours, theirs)

    def test_stale_pin_refused(self):
        ours, _ = self.independent()
        self.write('b', b'new without repinning\n')
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Input pin validation'):
            self.run_prepare(ours, theirs)
        with self.assertRaisesRegex(Refused, 'New invalid pin'):
            self.run_prepare(ours, theirs, historical=True)

    def test_missing_file_refused(self):
        ours, _ = self.independent()
        (self.root / 'b').unlink()
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Input pin validation'):
            self.run_prepare(ours, theirs)

    def test_inventory_removal_refused(self):
        ours, _ = self.independent()
        del self.manifest['backend_files']['b']
        self.write(MANIFEST, encode(self.manifest))
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Inventory removal'):
            self.run_prepare(ours, theirs)

    def test_conflicting_metadata_refused(self):
        self.manifest['profile'] = 'ours'
        self.refresh()
        ours = self.commit()
        self.checkout_base()
        self.manifest['profile'] = 'theirs'
        self.refresh()
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Ambiguous field: profile'):
            self.run_prepare(ours, theirs)

    def test_duplicate_json_key_refused(self):
        ours, _ = self.independent()
        raw = (self.root / MANIFEST).read_bytes().replace(b'"profile": "full"', b'"profile": "full", "profile": "full"')
        self.write(MANIFEST, raw)
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Duplicate JSON key'):
            self.run_prepare(ours, theirs)

    def test_external_delivery_pins_preserved_and_checked(self):
        external = {'tools/dxc/dxc.exe': {'source': 'windows-dxc', 'sha256': 'a' * 64}}
        self.write('toolchain-manifest.json', encode({'dxc': {'files': {'dxc.exe': 'a' * 64}}}))
        self.write('scripts/full-external-files.json', encode(external))
        self.manifest['backend_files']['tools/dxc/dxc.exe'] = 'a' * 64
        self.refresh()
        self.base = self.commit()
        ours, theirs = self.independent()
        result = self.run_prepare(ours, theirs)
        manifest = json.loads(result_git(self.root, result, 'show', result['tree'] + ':' + MANIFEST))
        self.assertEqual(manifest['backend_files']['tools/dxc/dxc.exe'], 'a' * 64)

    def test_bad_external_delivery_refused(self):
        ours, _ = self.independent()
        self.write('scripts/full-external-files.json', encode({'tools/dxc/dxc.exe': {'source': 'windows-dxc', 'sha256': 'a' * 64}}))
        self.manifest['backend_files']['tools/dxc/dxc.exe'] = 'a' * 64
        self.refresh()
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Invalid external declaration'):
            self.run_prepare(ours, theirs)

    def test_symlink_inventory_refused(self):
        ours, _ = self.independent()
        oid = git(self.root, 'hash-object', '-w', '--stdin', data=b'elsewhere').decode().strip()
        git(self.root, 'update-index', '--cacheinfo', '120000,' + oid + ',b')
        git(self.root, 'commit', '-qm', 'symlink fixture')
        theirs = git(self.root, 'rev-parse', 'HEAD').decode().strip()
        with self.assertRaisesRegex(Refused, 'regular Git file'):
            self.run_prepare(ours, theirs)

    def test_raw_blobs_and_executable_modes(self):
        ours = self.branch('a', b'ours\r\n', 'ours')
        if os.name != 'nt':
            source = self.root / 'a'
            source.chmod(source.stat().st_mode | 0o111)
        git(self.root, 'update-index', '--chmod=+x', 'a')
        git(self.root, 'commit', '-qm', 'executable')
        ours = git(self.root, 'rev-parse', 'HEAD').decode().strip()
        self.assertEqual(git(self.root, 'status', '--porcelain'), b'')
        self.checkout_base()
        theirs = self.branch('b', b'theirs\n', 'theirs')
        result = self.run_prepare(ours, theirs)
        self.assertEqual(result_git(self.root, result, 'show', result['tree'] + ':a'), b'ours\r\n')
        self.assertTrue(result_git(self.root, result, 'ls-tree', result['tree'], 'a').startswith(b'100755 '))

    def test_boolean_and_integer_metadata_are_not_equal(self):
        self.manifest['marker'] = False
        self.refresh()
        self.base = self.commit()
        self.manifest['marker'] = True
        self.refresh()
        ours = self.commit()
        self.checkout_base()
        self.manifest['marker'] = 1
        self.refresh()
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Ambiguous field: marker'):
            self.run_prepare(ours, theirs)

    def test_cross_branch_case_collision_refused(self):
        ours = self.branch('Name', b'ours', 'ours')
        self.checkout_base()
        theirs = self.branch('name', b'theirs', 'theirs')
        with self.assertRaisesRegex(Refused, 'Integrated case collision'):
            self.run_prepare(ours, theirs)

    def test_cross_branch_file_directory_collision_refused(self):
        ours = self.branch('new', b'ours', 'ours')
        self.checkout_base()
        theirs = self.branch('new/child', b'theirs', 'theirs')
        with self.assertRaisesRegex(Refused, 'file/directory collision'):
            self.run_prepare(ours, theirs)

    def test_output_inside_git_metadata_refused(self):
        ours, theirs = self.independent()
        with self.assertRaisesRegex(Refused, 'Git metadata|outside tracked'):
            prepare(self.root, ours, theirs, self.root / '.git/new-output')

    def test_contradictory_route_order_refused(self):
        from prepare_integration import registry_merge
        with self.assertRaisesRegex(Refused, 'Contradictory registry ordering'):
            registry_merge({'a': {}, 'b': {}}, {'a': {}, 'b': {}}, {'b': {}, 'a': {}})

    def test_unknown_external_source_refused(self):
        ours, _ = self.independent()
        self.write('scripts/full-external-files.json', encode({'tools/dxc/extra': {'source': 'unknown', 'sha256': 'a' * 64}}))
        self.manifest['backend_files']['tools/dxc/extra'] = 'a' * 64
        self.refresh()
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'Invalid external declaration'):
            self.run_prepare(ours, theirs)

    def test_historical_diagnostic_preserves_and_labels_old_defect(self):
        self.manifest['backend_files']['b'] = 'a' * 64
        self.write(MANIFEST, encode(self.manifest))
        self.base = self.commit()
        # Only registry additions, so the inherited wrong pin remains unchanged.
        self.write(REGISTRY, encode({'stock': {'steps': [['echo', 'stock']]}, 'ours': {}}))
        self.manifest['files'][REGISTRY] = hashlib.sha256((self.root / REGISTRY).read_bytes()).hexdigest()
        self.manifest['backend_files'][REGISTRY] = self.manifest['files'][REGISTRY]
        self.write(MANIFEST, encode(self.manifest))
        ours = self.commit()
        self.checkout_base()
        self.write(REGISTRY, encode({'stock': {'steps': [['echo', 'stock']]}, 'theirs': {}}))
        self.manifest['files'][REGISTRY] = hashlib.sha256((self.root / REGISTRY).read_bytes()).hexdigest()
        self.manifest['backend_files'][REGISTRY] = self.manifest['files'][REGISTRY]
        self.write(MANIFEST, encode(self.manifest))
        theirs = self.commit()
        result = self.run_prepare(ours, theirs, historical=True)
        self.assertFalse(result['ready_for_review'])
        self.assertEqual(result['integrated_pin_errors'], {'backend_files:b': 'SHA-256 mismatch'})

    def test_lossy_json_numbers_refuse_before_tree_preparation(self):
        for token in ('1e400', '-1e400', '1e-400', '-1e-400', '1e-324',
                      '1.0000000000000001', '9007199254740993.0', '0.10000000000000001'):
            with self.subTest(token=token):
                self.checkout_base()
                ours = self.branch('a', b'ours\n', 'ours')
                raw = (self.root / MANIFEST).read_bytes().replace(
                    b'"schema_version": 1,', b'"schema_version": 1, "number": ' + token.encode() + b',')
                self.write(MANIFEST, raw)
                ours = self.commit()
                self.checkout_base()
                theirs = self.branch('b', b'theirs\n', 'theirs')
                with self.assertRaisesRegex(Refused, 'cannot round-trip without loss'):
                    self.run_prepare(ours, theirs)
                self.assertFalse((Path(self.tmp.name) / 'result').exists())

    def test_representable_numbers_roundtrip_exact_decimal_value(self):
        from decimal import Decimal
        from prepare_integration import load_json
        for token in ('0.1', '1.25', '1e30', '1e-300', '-0.0', '9007199254740993'):
            with self.subTest(token=token):
                decoded = load_json(('{"number":' + token + '}').encode(), 'numeric fixture')
                output = json.loads(encode(decoded), parse_float=Decimal, parse_int=Decimal)
                self.assertEqual(output['number'], Decimal(token))
        for value in (float('inf'), float('-inf'), float('nan')):
            with self.assertRaisesRegex(Refused, 'Cannot encode nonfinite'):
                encode({'nested': [value]})

    def test_historical_requires_existing_expected_tree(self):
        ours, theirs = self.independent()
        with self.assertRaisesRegex(Refused, 'requires an existing expected'):
            prepare(self.root, ours, theirs, Path(self.tmp.name) / 'result', historical=True)

    def test_canonicalization_is_diagnostic_and_same_declared_set_only(self):
        for path in ('crates/x/src/a.rs', 'crates/x/src/z.rs'):
            self.write(path, b'native')
            self.manifest['files'][path] = hashlib.sha256(b'native').hexdigest()
        self.manifest['module_sources'] = {'sample': ['crates/x/src/z.rs', 'crates/x/src/a.rs']}
        self.refresh()
        self.base = self.commit()
        ours, theirs = self.independent()
        with self.assertRaisesRegex(Refused, 'historical diagnostic only'):
            prepare(self.root, ours, theirs, Path(self.tmp.name) / 'result', canonicalize_module_sources=True)
        result = prepare(self.root, ours, theirs, Path(self.tmp.name) / 'result', historical=True,
                         expected_tree=ours, canonicalize_module_sources=True)
        self.assertEqual(result['canonicalized_module_sources'], ['sample'])
        self.assertFalse(result['ready_for_review'])
        self.assertFalse(result['matches_expected_tree'])
        manifest = json.loads(result_git(self.root, result, 'show', result['tree'] + ':' + MANIFEST))
        self.assertEqual(manifest['module_sources']['sample'], ['crates/x/src/a.rs', 'crates/x/src/z.rs'])
        self.manifest['module_sources']['sample'] = ['crates/x/src/z.rs']
        self.refresh()
        theirs = self.commit()
        with self.assertRaisesRegex(Refused, 'membership differs from expected tree'):
            prepare(self.root, ours, theirs, Path(self.tmp.name) / 'result-invalid', historical=True,
                    expected_tree=ours, canonicalize_module_sources=True)

    def test_missing_tracked_output_refused_from_head_and_index(self):
        path = 'work/missing/report.json'
        self.write(path, b'authored')
        self.base = self.commit()
        ours, theirs = self.independent()
        tracked = self.root / path
        tracked.unlink()
        tracked.parent.rmdir()
        output = self.root / 'work/missing'
        index = (self.root / '.git/index').read_bytes()
        with self.assertRaisesRegex(Refused, 'Output overlaps tracked HEAD/index path'):
            prepare(self.root, ours, theirs, output)
        self.assertFalse(output.exists())
        self.assertEqual((self.root / '.git/index').read_bytes(), index)
        # A staged removal still belongs to HEAD and must remain absent.
        git(self.root, 'update-index', '--force-remove', path)
        with self.assertRaisesRegex(Refused, 'Output overlaps tracked HEAD/index path'):
            prepare(self.root, ours, theirs, output)
        self.assertFalse(output.exists())
        # A newly staged path need not exist in HEAD or physically on disk.
        self.write('outputs/New/report.json', b'staged authored')
        git(self.root, 'add', '-f', 'outputs/New/report.json')
        (self.root / 'outputs/New/report.json').unlink()
        (self.root / 'outputs/New').rmdir()
        for target in ('outputs/New', 'outputs/new', 'outputs/New/report.json/child'):
            with self.subTest(target=target):
                with self.assertRaisesRegex(Refused, 'Output overlaps tracked HEAD/index path'):
                    prepare(self.root, ours, theirs, self.root / target)
                self.assertFalse((self.root / target).exists())

    def test_output_collision_refused_without_overwrite(self):
        ours, theirs = self.independent()
        out = Path(self.tmp.name) / 'result'
        out.mkdir()
        (out / 'keep').write_bytes(b'keep')
        with self.assertRaises(FileExistsError):
            self.run_prepare(ours, theirs)
        self.assertEqual((out / 'keep').read_bytes(), b'keep')

    def test_tracked_output_path_refused(self):
        ours, theirs = self.independent()
        with self.assertRaisesRegex(Refused, 'Output must be outside'):
            prepare(self.root, ours, theirs, self.root / 'scripts/overwrite')


if __name__ == '__main__':
    unittest.main()
