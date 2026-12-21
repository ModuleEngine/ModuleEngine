"""Bounded loopback wire-v1 measurement client, never an Editor UI."""
import hashlib
import json
import socket
import time

from evidence import require


class Client:
    def __init__(self, port, game_id, token, image=True):
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
        self.socket.settimeout(3)
        self.socket.connect(("127.0.0.1", port))
        self.pending = bytearray()
        self.frame_header = None
        self.game_id = game_id
        self.messages = []
        self.states = []
        self.image_digest = hashlib.sha256()
        self.image_bytes = 0
        self.sent_bytes = 0
        self.received_bytes = 0
        self.send(dict(op="hello", game_id=game_id, token=token, image=image))
        welcome = self.receive()
        require(welcome["op"] == "welcome" and welcome["game_id"] == game_id,
                "Invalid welcome or wrong Game")
        self.welcome = welcome
        self.session = welcome["session"]

    def send(self, value):
        raw = json.dumps(value, separators=(",", ":")).encode("utf8") + b"\n"
        require(len(raw) <= 1024, "Client message exceeds wire limit")
        self.socket.sendall(raw)
        self.sent_bytes += len(raw)

    def _more(self, deadline):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("Wire response deadline")
        self.socket.settimeout(min(remaining, .2))
        try:
            raw = self.socket.recv(65536)
        except socket.timeout:
            return
        if not raw:
            raise EOFError("Game closed connection")
        self.received_bytes += len(raw)
        self.pending.extend(raw)
        require(len(self.pending) <= 256 * 1024 + 57600 + 65536,
                "Unbounded incoming client buffer")

    def receive(self, timeout=3):
        deadline = time.monotonic() + timeout
        if self.frame_header is None:
            while b"\n" not in self.pending:
                require(len(self.pending) <= 256 * 1024, "Oversized header")
                self._more(deadline)
            position = self.pending.index(b"\n")
            require(position <= 256 * 1024, "Oversized header")
            row = json.loads(self.pending[:position])
            del self.pending[:position + 1]
        else:
            row = self.frame_header
        if row.get("op") == "state":
            require(row["game_id"] == self.game_id and
                    row["session"] == self.session, "Stale state identity")
            length = row["frame_len"]
            require(type(length) is int and length in (0, 57600),
                    "Unexpected frame size")
            self.frame_header = row
            while len(self.pending) < length:
                self._more(deadline)
            pixels = bytes(self.pending[:length])
            del self.pending[:length]
            self.frame_header = None
            self.image_digest.update(pixels)
            self.image_bytes += length
            observation = dict(tick=row["tick"], revision=row["revision"],
                               paused=row["paused"], speed=row["speed"],
                               last_applied=row["last_applied"],
                               observed_ns=time.perf_counter_ns(),
                               frame_sha256=hashlib.sha256(pixels).hexdigest()
                               if pixels else None)
            if self.states:
                require(observation["tick"] >= self.states[-1]["tick"] and
                        observation["revision"] >= self.states[-1]["revision"],
                        "State regressed within session")
            self.states.append(observation)
        else:
            self.messages.append(dict(observed_ns=time.perf_counter_ns(), **row))
        return row

    def until(self, predicate, timeout=3):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            row = self.receive(max(.001, deadline - time.monotonic()))
            if predicate(row):
                return row
        raise TimeoutError("Expected protocol observation missing")

    def command(self, seq, kind, **fields):
        request = dict(op="command", session=self.session, seq=seq,
                       kind=kind, **fields)
        sent_ns = time.perf_counter_ns()
        self.send(request)
        result = self.until(lambda r: r.get("op") in ("result", "rejected")
                            and r.get("seq") == seq)
        return dict(request=request, sent_ns=sent_ns,
                    observed_ns=time.perf_counter_ns(), result=result)

    def evidence(self):
        return dict(welcome=self.welcome, states=self.states,
                    messages=self.messages, sent_bytes=self.sent_bytes,
                    received_bytes=self.received_bytes,
                    image_bytes=self.image_bytes,
                    image_stream_sha256=self.image_digest.hexdigest(),
                    scope="emulated network client; no Editor or shown frame")

    def close(self):
        try:
            self.socket.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.socket.close()
