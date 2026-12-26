"""Authorization check for OS timing during the isolated Windows control.

Query the provider's descriptor and test whether a temporary, empty real-time
session can start. No kernel flags, providers, log files or consumers. Never
enable a provider or change permissions. This is separate from timing runs.
"""
from __future__ import annotations
import ctypes as C
from ctypes import wintypes as W
import os
import uuid

SOURCES = [
    'https://learn.microsoft.com/en-us/windows/win32/api/evntcons/nf-evntcons-eventaccessquery',
    'https://learn.microsoft.com/en-us/windows/win32/api/securitybaseapi/nf-securitybaseapi-accesscheck',
    'https://learn.microsoft.com/en-us/windows/win32/api/evntprov/ns-evntprov-event_filter_descriptor',
    'https://learn.microsoft.com/en-us/windows/win32/api/evntrace/nf-evntrace-starttracew',
]
DXGKRNL = '802ec45a-1e99-4b83-9920-87c98277ba9d'

class GUID(C.Structure):
    _fields_ = [('data', C.c_ubyte * 16)]

class Mapping(C.Structure):
    _fields_ = [('read', W.DWORD), ('write', W.DWORD),
                ('execute', W.DWORD), ('all', W.DWORD)]

class ACL(C.Structure):
    _fields_ = [('revision', C.c_ubyte), ('reserved', C.c_ubyte),
                ('size', W.WORD), ('count', W.WORD), ('reserved2', W.WORD)]

def _authorization(guid_text: str, desired: int) -> dict:
    adv = C.WinDLL('advapi32', use_last_error=True)
    kernel = C.WinDLL('kernel32', use_last_error=True)
    adv.EventAccessQuery.argtypes = [C.POINTER(GUID), C.c_void_p, C.POINTER(W.ULONG)]
    adv.EventAccessQuery.restype = W.ULONG
    adv.GetSecurityDescriptorDacl.argtypes = [C.c_void_p, C.POINTER(W.BOOL),
                                             C.POINTER(C.c_void_p), C.POINTER(W.BOOL)]
    adv.GetSecurityDescriptorDacl.restype = W.BOOL
    adv.GetAce.argtypes = [C.c_void_p, W.DWORD, C.POINTER(C.c_void_p)]
    adv.GetAce.restype = W.BOOL
    adv.OpenThreadToken.argtypes = [W.HANDLE, W.DWORD, W.BOOL, C.POINTER(W.HANDLE)]
    adv.OpenThreadToken.restype = W.BOOL
    adv.OpenProcessToken.argtypes = [W.HANDLE, W.DWORD, C.POINTER(W.HANDLE)]
    adv.OpenProcessToken.restype = W.BOOL
    adv.DuplicateToken.argtypes = [W.HANDLE, C.c_int, C.POINTER(W.HANDLE)]
    adv.DuplicateToken.restype = W.BOOL
    adv.AccessCheck.argtypes = [C.c_void_p, W.HANDLE, W.DWORD, C.POINTER(Mapping),
                               C.c_void_p, C.POINTER(W.DWORD),
                               C.POINTER(W.DWORD), C.POINTER(W.BOOL)]
    adv.AccessCheck.restype = W.BOOL
    kernel.GetCurrentProcess.restype = W.HANDLE
    kernel.GetCurrentThread.restype = W.HANDLE
    kernel.CloseHandle.argtypes = [W.HANDLE]
    kernel.CloseHandle.restype = W.BOOL
    guid = GUID((C.c_ubyte * 16).from_buffer_copy(uuid.UUID(guid_text).bytes_le))
    size = W.ULONG(0)
    rc = adv.EventAccessQuery(C.byref(guid), None, C.byref(size))
    result = {'guid': guid_text, 'desired_access': desired,
              'query_size_status': int(rc), 'acl_granted': None}
    if rc not in (0, 122) or not (20 <= size.value <= 1024 * 1024):
        result['reason'] = 'security_descriptor_unavailable'
        return result
    sd = C.create_string_buffer(size.value)
    rc = adv.EventAccessQuery(C.byref(guid), sd, C.byref(size))
    result['query_status'] = int(rc)
    if rc:
        result['reason'] = 'security_descriptor_query_failed'
        return result
    present, defaulted, dacl = W.BOOL(), W.BOOL(), C.c_void_p()
    if not adv.GetSecurityDescriptorDacl(sd, C.byref(present), C.byref(dacl), C.byref(defaulted)):
        raise C.WinError(C.get_last_error())
    # No guessed generic ETW mapping: refuse generic or unfamiliar ACE types.
    # Exact object-specific desired bits need no mapping for a concrete DACL.
    if present.value and dacl.value:
        acl = C.cast(dacl, C.POINTER(ACL)).contents
        for i in range(acl.count):
            ace = C.c_void_p()
            if not adv.GetAce(dacl, i, C.byref(ace)):
                raise C.WinError(C.get_last_error())
            header = C.string_at(ace, 4)
            if header[0] not in (0, 1) or int.from_bytes(header[2:4], 'little') < 8:
                result['reason'] = 'unsupported_ace_access_not_inferred'
                return result
            mask = C.c_uint32.from_address(ace.value + 4).value
            if mask & 0xF0000000:
                result['reason'] = 'generic_ace_mapping_not_assumed'
                return result
    original, duplicate = W.HANDLE(), W.HANDLE()
    try:
        # Effective thread identity first; process fallback ONLY for no token.
        if not adv.OpenThreadToken(kernel.GetCurrentThread(), 0xA, True, C.byref(original)):
            error = C.get_last_error()
            if error != 1008:
                raise C.WinError(error)
            if not adv.OpenProcessToken(kernel.GetCurrentProcess(), 0xA, C.byref(original)):
                raise C.WinError(C.get_last_error())
        if not adv.DuplicateToken(original, 2, C.byref(duplicate)):
            raise C.WinError(C.get_last_error())
        mapping = Mapping(0, 0, 0, 0)
        privilege_size = W.DWORD(4096)
        privileges = C.create_string_buffer(privilege_size.value)
        granted, allowed = W.DWORD(), W.BOOL()
        if not adv.AccessCheck(sd, duplicate, desired, C.byref(mapping), privileges,
                               C.byref(privilege_size), C.byref(granted), C.byref(allowed)):
            raise C.WinError(C.get_last_error())
        result.update(acl_granted=bool(allowed.value), granted_mask=int(granted.value),
                      reason='effective_token_acl_only_not_runtime_authorization')
        return result
    finally:
        if duplicate.value:
            kernel.CloseHandle(duplicate)
        if original.value:
            kernel.CloseHandle(original)

def probe(player_pid: int) -> dict:
    """PID records the owned control process. No event is collected.

    Call in the isolated job's ordinary user context. Even if ACL permits enable,
    runtime permissions and kernel PID filtering remain unproven, so availability
    stays false. Never use an unfiltered system trace.
    """
    if isinstance(player_pid, bool) or not isinstance(player_pid, int) or player_pid <= 0:
        raise ValueError('player_pid must be the positive PID owned by the caller')
    result = dict(schema='moduleengine.display-probe.v1', player_pid=player_pid,
                  observer_pid=os.getpid(), mode='provider_acl_and_empty_session',
                  sources=SOURCES, sessions_started=0, providers_enabled=0,
                  event_count=0, os_present_available=False,
                  scanout_verified=False, provider_pid_filter_verified=False,
                  reason='kernel_dxgkrnl_pid_filter_not_verified_no_collection',
                  limitation='ACL permission is not proof of timestamped events or display scanout.')
    if os.name != 'nt':
        result['authorization'] = {'reason': 'windows_only', 'acl_granted': None}
        return result
    try:
        result['authorization'] = _authorization(DXGKRNL, 0x80)  # TRACELOG_GUID_ENABLE
    except (OSError, AttributeError) as exc:
        result['authorization'] = {'reason': 'authorization_probe_failed',
                                   'error_type': type(exc).__name__,
                                   'winerror': getattr(exc, 'winerror', None),
                                   'acl_granted': None}
    try:
        test = empty_session()
        result['controller'] = test
        if test['start_status'] == 5:
            result['reason'] = 'access_denied_starting_empty_realtime_session'
        if test['start_status'] == 0:
            result['sessions_started'] = 1
            if test['stop_status']:
                raise RuntimeError("Private diagnostic session did not close: " + str(test))
    except (OSError, AttributeError) as exc:
        result['controller'] = {'error': str(exc)}
    return result


class Node(C.Structure):
    _fields_ = [('size', W.ULONG), ('provider', W.ULONG),
                ('history', C.c_uint64), ('timestamp', C.c_int64),
                ('guid', GUID), ('context', W.ULONG), ('flags', W.ULONG)]


class Properties(C.Structure):
    # EVENT_TRACE_PROPERTIES from evntrace.h, followed by the required logger
    # name buffer and spare space for the name returned by ControlTraceW.
    _fields_ = [('node', Node), ('buffer_kb', W.ULONG), ('minimum', W.ULONG),
                ('maximum', W.ULONG), ('maximum_mb', W.ULONG), ('mode', W.ULONG),
                ('flush', W.ULONG), ('enabled', W.ULONG), ('age', W.LONG),
                ('number', W.ULONG), ('free', W.ULONG), ('lost', W.ULONG),
                ('written', W.ULONG), ('log_lost', W.ULONG), ('live_lost', W.ULONG),
                ('thread', W.HANDLE), ('file_offset', W.ULONG), ('name_offset', W.ULONG),
                ('storage', W.WCHAR * 2050)]


def empty_session():
    """Try ordinary controller rights. Stop only a session we created, by handle."""
    adv = C.WinDLL('advapi32', use_last_error=True)
    handle = C.c_uint64()
    start, stop = adv.StartTraceW, adv.ControlTraceW
    start.argtypes = [C.POINTER(C.c_uint64), W.LPCWSTR, C.POINTER(Properties)]
    stop.argtypes = [C.c_uint64, W.LPCWSTR, C.POINTER(Properties), W.ULONG]
    start.restype = stop.restype = W.ULONG
    setup, finish = Properties(), Properties()
    for obj in (setup, finish):
        obj.node.size = C.sizeof(obj)
        obj.name_offset = Properties.storage.offset
    setup.node.flags = 0x00020000  # WNODE_FLAG_TRACED_GUID
    setup.node.context = 1  # QPC
    setup.mode = 0x100  # EVENT_TRACE_REAL_TIME_MODE, no output file
    name = 'ModuleEngine-Garden-' + uuid.uuid4().hex
    receipt = {'name': name, 'providers_enabled': 0, 'kernel_flags': 0}
    code = start(C.byref(handle), name, C.byref(setup))
    if code == 0:
        try:
            receipt['start_status'] = 0
        finally:
            receipt['stop_status'] = int(stop(handle, None, C.byref(finish), 1))
    else:
        receipt['start_status'] = int(code)
    return receipt
