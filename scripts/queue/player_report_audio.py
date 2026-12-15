"""Mute only the WASAPI session of a live Player process owned by the caller."""
from contextlib import ExitStack, contextmanager
import ctypes as c
from ctypes import wintypes as w
import time
from uuid import UUID


class GUID(c.Structure):
    _fields_ = [("first", w.DWORD), ("second", w.WORD), ("third", w.WORD),
                ("tail", c.c_ubyte * 8)]


def guid(value):
    return GUID.from_buffer_copy(UUID(value).bytes_le)


DEVICE_ENUMERATOR_CLASS = guid("BCDE0395-E52F-467C-8E3D-C4579291692E")
DEVICE_ENUMERATOR_IID = guid("A95664D2-9614-4F35-A746-DE8DB63617E6")
SESSION_MANAGER_IID = guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F")
SESSION_CONTROL_2_IID = guid("BFB7FF88-7239-4FC9-8FA2-07C950BE9C6D")
SIMPLE_VOLUME_IID = guid("87CE5498-68D6-44E5-9215-6DA47EF883D8")
GUID_PTR = c.POINTER(GUID)
COM_PTR = c.c_void_p
COM_OUT = c.POINTER(COM_PTR)
OLE = c.OleDLL("ole32")
OLE.CoInitializeEx.argtypes = [COM_PTR, w.DWORD]
OLE.CoCreateInstance.argtypes = [GUID_PTR, COM_PTR, w.DWORD, GUID_PTR, COM_OUT]
OLE.CoUninitialize.argtypes = []
OLE.CoUninitialize.restype = None


def call(instance, index, result, argument_types, *values):
    vtable = c.cast(instance, c.POINTER(c.POINTER(COM_PTR)))[0]
    return c.WINFUNCTYPE(result, COM_PTR, *argument_types)(vtable[index])(instance, *values)


def check(result, operation):
    if result < 0:
        raise OSError(f"{operation} failed with HRESULT 0x{result & 0xffffffff:08x}")
    return result


def release(instance):
    call(instance, 2, w.ULONG, ())


def interface(stack, instance, index, operation, types, *values):
    value = COM_PTR()
    check(call(instance, index, c.HRESULT, (*types, COM_OUT), *values, c.byref(value)), operation)
    if not value:
        raise RuntimeError(f"{operation} returned an empty interface")
    stack.callback(release, value)
    return value


@contextmanager
def audio_sessions():
    # CPAL's ordinary WASAPI output uses the default render endpoint (eConsole).
    OLE.CoInitializeEx(None, 0)
    with ExitStack() as stack:
        stack.callback(OLE.CoUninitialize)
        devices = COM_PTR()
        OLE.CoCreateInstance(c.byref(DEVICE_ENUMERATOR_CLASS), None, 23,
                             c.byref(DEVICE_ENUMERATOR_IID), c.byref(devices))
        if not devices:
            raise RuntimeError("CoCreateInstance returned an empty device enumerator")
        stack.callback(release, devices)
        endpoint = interface(stack, devices, 4, "GetDefaultAudioEndpoint",
                             (c.c_int, c.c_int), 0, 0)
        yield interface(stack, endpoint, 3, "IMMDevice.Activate",
                        (GUID_PTR, w.DWORD, COM_PTR), c.byref(SESSION_MANAGER_IID), 23, None)


@contextmanager
def volumes_for(manager, pid):
    with ExitStack() as stack:
        sessions = interface(stack, manager, 5, "GetSessionEnumerator", ())
        count = c.c_int()
        check(call(sessions, 3, c.HRESULT, (c.POINTER(c.c_int),), c.byref(count)),
              "IAudioSessionEnumerator.GetCount")
        matches = []
        for index in range(count.value):
            control = interface(stack, sessions, 4, "GetSession", (c.c_int,), index)
            session = interface(stack, control, 0, "QueryInterface(IAudioSessionControl2)",
                                (GUID_PTR,), c.byref(SESSION_CONTROL_2_IID))
            owner = w.DWORD()
            # S_OK denotes exclusive ownership. Ignore multi-process sessions.
            status = check(call(session, 14, c.HRESULT, (c.POINTER(w.DWORD),), c.byref(owner)),
                           "IAudioSessionControl2.GetProcessId")
            if status != 0 or owner.value != pid:
                continue
            if check(call(session, 15, c.HRESULT, ()), "IsSystemSoundsSession") == 0:
                continue
            matches.append(interface(stack, control, 0, "QueryInterface(ISimpleAudioVolume)",
                                     (GUID_PTR,), c.byref(SIMPLE_VOLUME_IID)))
        yield matches


def muted(volume):
    state = w.BOOL()
    check(call(volume, 6, c.HRESULT, (c.POINTER(w.BOOL),), c.byref(state)), "GetMute")
    return bool(state.value)


def set_muted(volume, state):
    check(call(volume, 5, c.HRESULT, (w.BOOL, GUID_PTR), state, None), "SetMute")
    if muted(volume) != state:
        raise RuntimeError("The Player session did not retain its requested mute state")


@contextmanager
def mute_owned_player(process, timeout_seconds=60):
    """Yield a receipt after muting the sole session of the still-live Popen PID."""
    deadline = time.monotonic() + timeout_seconds
    with audio_sessions() as manager:
        while process.poll() is None and time.monotonic() < deadline:
            with volumes_for(manager, process.pid) as matches:
                if len(matches) > 1:
                    raise RuntimeError(f"Multiple WASAPI sessions for Player PID {process.pid}")
                if matches and process.poll() is None:
                    volume = matches[0]
                    previous = muted(volume)
                    receipt = {"pid": process.pid, "previously_muted": previous, "restored": False}
                    try:
                        set_muted(volume, True)
                        receipt["muted_before_arming"] = True
                        yield receipt
                    finally:
                        set_muted(volume, previous)
                        receipt["restored"] = True
                    return
            time.sleep(0.005)
    raise RuntimeError(f"No exclusive WASAPI output session for Player PID {process.pid}")
