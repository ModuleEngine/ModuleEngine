"""The synthetic reader for the native scene wire. No test input is injected into the desktop."""
import ctypes
import hashlib
import json
import socket

from metrics import WIDTH, HEIGHT, PROTOCOL, SIZE, require


def state_record(row, previous, hello, image):
    expected = SIZE if image else 0
    require((row["protocol"], row["game_id"], row["session"]) ==
            (PROTOCOL, hello["game_id"], hello["session"]), "Stale session or game")
    require(row["width"] == WIDTH and row["height"] == HEIGHT
            and row["frame_len"] == expected, "Unexpected scene payload")
    require(all(type(row[k]) is int and row[k] >= 0 for k in
                ("tick", "frame_seq", "revision", "render_done_qpc")), "Invalid frame identity")
    if previous:
        require(row["frame_seq"] > previous["frame_seq"]
                and row["tick"] >= previous["tick"] and row["revision"] >= previous["revision"],
                "Out-of-order frame")
    return {k: row[k] for k in ("tick", "frame_seq", "revision", "render_done_qpc")}


def read_header(stream):
    line = stream.readline(256 * 1024 + 1)
    if not line or not line.endswith(b"\n"):
        raise EOFError("Incomplete scene header")
    require(len(line) <= 256 * 1024, "Oversized header")
    return json.loads(line)


def observe(ready, token, variant, finished, output):
    """Drain, delay, stop or disconnect. Only a terminal partial frame may be discarded."""
    image = variant != "state"
    result = {"variant": variant, "received": [], "partial": 0}
    output["reader"] = result
    try:
        with socket.create_connection(("127.0.0.1", ready["port"]), timeout=10) as sock:
            sock.sendall(json.dumps(dict(op="hello", protocol=PROTOCOL,
                                         game_id=ready["game_id"], token=token,
                                         image=image)).encode("ascii") + b"\n")
            with sock.makefile("rb", buffering=65536) as incoming:
                hello = read_header(incoming)
                require(hello["op"] == "welcome" and hello["protocol"] == PROTOCOL
                        and hello["game_id"] == ready["game_id"], "Unrelated server")
                result["session"] = hello["session"]
                before = None
                pixels = bytearray(SIZE) if image else None
                while not finished.is_set():
                    frame = read_header(incoming)
                    require(frame["op"] == "state", "Unexpected streaming response")
                    info = state_record(frame, before, hello, image)
                    if image:
                        size = incoming.readinto(pixels)
                        if size != SIZE:
                            result["partial"] = size
                            raise EOFError("Terminal fragment")
                        if frame.get("rgba_sha256"):
                            require(hashlib.sha256(pixels).hexdigest() == frame["rgba_sha256"],
                                    "Wire digest does not match actual image")
                    stamp = ctypes.c_longlong()
                    require(ctypes.windll.kernel32.QueryPerformanceCounter(ctypes.byref(stamp)), "QPC")
                    info.update(received_qpc=stamp.value, completed=frame["completed"])
                    result["received"].append(info)
                    if info["completed"]:
                        return
                    before = info
                    if variant == "hung":
                        finished.wait(120)
                        return
                    if variant == "disconnect":
                        return
                    if variant == "slow":
                        finished.wait(.08)
    except (ConnectionResetError, EOFError) as exc:
        result["eof"] = str(exc)
    except Exception as exc:
        output["error"] = f"{type(exc).__name__}: {exc}"
