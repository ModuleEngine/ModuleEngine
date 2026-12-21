"""P1 closed-fixture snapshot gate; not a general Cargo freshness implementation."""
from contextlib import AbstractContextManager
import hashlib
import json
import os
from pathlib import Path
import time

class Refused(RuntimeError):
    pass


class OptionalFile:
    """Named configuration input: absence itself is part of the receipt."""
    def __init__(self,path):
        self.path=Path(path)

class Reads:
    def __init__(self):
        self.files = 0
        self.bytes = 0
        self.categories={}
    def hash(self, path, group=None):
        started=time.perf_counter_ns();before=self.bytes
        self.files += 1
        digest = hashlib.sha256()
        with Path(path).open('rb') as stream:
            while True:
                block = stream.read(1024 * 1024)
                if not block:
                    break
                self.bytes += len(block)
                digest.update(block)
        if group is not None:
            row=self.categories.setdefault(group,{'files':0,'bytes':0,'read_ns':0,'inventory_ns':0})
            row['files']+=1;row['bytes']+=self.bytes-before;row['read_ns']+=time.perf_counter_ns()-started
        return digest.hexdigest()

def inventory(roots, environment, reads):
    result = {}
    for label, raw in sorted(roots.items()):
        group=('registry' if label.startswith('registry_') else 'toolchain' if label.startswith('toolchain_')
               else 'config' if label.startswith('config_') else 'sdk' if label.startswith('sdk_') else 'fixture_and_artifact')
        category=reads.categories.setdefault(group,{'files':0,'bytes':0,'read_ns':0,'inventory_ns':0})
        group_started=time.perf_counter_ns()
        optional=isinstance(raw,OptionalFile)
        if optional:raw=raw.path
        root = Path(raw)
        if root.is_symlink():raise Refused('unverifiable: link input '+label)
        if optional and not root.exists():
            result['@root/'+label]=str(root.resolve())
            result[label+'/.']='absent'
            category['inventory_ns']+=time.perf_counter_ns()-group_started
            continue
        if not root.exists():
            raise Refused('unverifiable: missing root ' + label)
        result['@root/'+label] = str(root.resolve(strict=True))
        paths = [root] if root.is_file() else [root, *sorted(root.rglob('*'))]
        for path in paths:
            info = path.lstat()
            if path.is_symlink() or getattr(info, 'st_file_attributes', 0) & 1024:
                raise Refused('unverifiable: link/reparse ' + label)
            relative = '.' if path == root else path.relative_to(root).as_posix()
            key = label + '/' + relative
            if path.is_file():
                result[key] = reads.hash(path,group)
            elif path.is_dir():
                if optional:raise Refused('unverifiable: configuration is a directory '+label)
                result[key] = 'directory'
            else:
                raise Refused('unverifiable: nonregular input ' + key)
        category['inventory_ns']+=time.perf_counter_ns()-group_started
    # No environment values are written to the evidence.
    result['environment'] = hashlib.sha256(json.dumps(dict(environment), sort_keys=True).encode()).hexdigest()
    return result

class Gate:
    def __init__(self, roots, environment, closed_fixture=False):
        if not closed_fixture:
            raise Refused('unverifiable: arbitrary generators are outside P1')
        self.roots = roots
        self.environment = environment
        self.reads = Reads()
        self.expected = inventory(roots, environment, self.reads)
    @classmethod
    def from_receipt(cls, roots, environment, expected):
        if not isinstance(expected,dict) or not expected:
            raise Refused('unverifiable: missing pinned generation')
        gate=cls.__new__(cls)
        gate.roots=roots;gate.environment=environment;gate.expected=dict(expected);gate.reads=Reads()
        return gate
    def verify(self):
        if inventory(self.roots, self.environment, self.reads) != self.expected:
            raise Refused('stale_inputs')
    def admit_result(self, result, cancelled=False):
        # The caller must not publish the candidate's effects before this check.
        if cancelled:
            raise Refused("cancelled")
        self.verify()
        return result

class ExecutableLease(AbstractContextManager):
    """Windows deny-write/delete handle, kept open across launch and admission."""
    def __init__(self, executable):
        self.path = Path(executable).resolve(strict=True)
        self.handle = None
    def __enter__(self):
        if os.name != 'nt':
            raise Refused('unverifiable: exclusive image lease implemented only for Windows')
        import ctypes
        from ctypes import wintypes
        self.api = ctypes.WinDLL('kernel32', use_last_error=True)
        self.api.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                                       wintypes.LPVOID, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
        self.api.CreateFileW.restype = wintypes.HANDLE
        self.api.CloseHandle.argtypes = [wintypes.HANDLE]
        self.api.CloseHandle.restype = wintypes.BOOL
        self.handle = self.api.CreateFileW(str(self.path), 0x80000000, 1, None, 3, 0x80, None)
        if self.handle == wintypes.HANDLE(-1).value:
            raise Refused('unverifiable: image lease ' + str(ctypes.get_last_error()))
        return self
    def __exit__(self, kind, value, traceback):
        if self.handle is not None:
            self.api.CloseHandle(self.handle)
            self.handle = None
        return False
