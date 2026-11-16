"""A supervisor that answers from the golden frames in ``sdk/fixtures/frames.json``.

The Rust types wrote those frames (``crates/marion-core/src/proto/sdk_schema.rs``), so a reply
here is byte for byte one the real supervisor would send, with only its id changed to the
request's. Each test scripts which frames answer which method.
"""

from __future__ import annotations

import asyncio
import json
import os
import shutil
import tempfile
from pathlib import Path
from typing import Any, Awaitable, Callable, Optional

FIXTURES = Path(__file__).resolve().parents[2] / "fixtures"
GOLDEN: dict[str, str] = json.loads((FIXTURES / "frames.json").read_text())

FAKE_OPERATOR_KEY = "fake-operator-key-for-tests-only"
FAKE_NODE_TOKEN = "fake-node-token-for-tests-only"
ROOT = "00000000-0000-7000-8000-00000000000a"
CHILD = "00000000-0000-7000-8000-00000000000b"
OTHER = "00000000-0000-7000-8000-00000000000c"
TASK = "00000000-0000-7000-8000-0000000000f1"


def golden(name: str) -> dict[str, Any]:
    return json.loads(GOLDEN[name])


def answer(name: str, request: dict[str, Any]) -> dict[str, Any]:
    """Golden frame ``name`` as the answer to ``request``."""
    frame = golden(name)
    frame["id"] = request["id"]
    return frame


def retarget(name: str, agent_id: str) -> dict[str, Any]:
    """Golden notification ``name``, about ``agent_id`` instead."""
    frame = golden(name)
    frame["params"]["agent_id"] = agent_id
    return frame


Handler = Callable[["Session", dict[str, Any]], Awaitable[None]]


class Session:
    """One client connection to the fake."""

    def __init__(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        self.reader = reader
        self.writer = writer

    async def send(self, *frames: dict[str, Any]) -> None:
        for frame in frames:
            self.writer.write(json.dumps(frame).encode() + b"\n")
        await self.writer.drain()

    def drop(self) -> None:
        self.writer.close()


async def hello_operator(session: Session, request: dict[str, Any]) -> None:
    await session.send(answer("hello_ok_operator", request))


class FakeSupervisor:
    """A unix socket in a short temporary directory, a state directory holding a fake operator key
    and a fake node token file, and a script of handlers by method."""

    def __init__(self, handlers: Optional[dict[str, Handler]] = None) -> None:
        self.handlers: dict[str, Handler] = {"session/hello": hello_operator}
        self.handlers.update(handlers or {})
        self.requests: list[dict[str, Any]] = []
        self.sessions: list[Session] = []
        # /tmp, not the test's own temporary directory: a unix socket path must fit in 103 bytes.
        self.dir = Path(tempfile.mkdtemp(prefix="mn-sdk-", dir="/tmp"))
        self.socket = self.dir / "s.sock"
        self.state = self.dir / "state"
        self.state.mkdir(mode=0o700)
        key = self.state / "operator.key"
        key.write_text(FAKE_OPERATOR_KEY)
        os.chmod(key, 0o600)
        self.token_file = self.dir / "node.token"
        self.token_file.write_text(FAKE_NODE_TOKEN + "\n")
        os.chmod(self.token_file, 0o600)
        self._server: Optional[asyncio.AbstractServer] = None

    async def __aenter__(self) -> "FakeSupervisor":
        self._server = await asyncio.start_unix_server(self._serve, path=str(self.socket))
        return self

    async def __aexit__(self, *exc: object) -> None:
        assert self._server is not None
        self._server.close()
        for session in self.sessions:
            session.drop()
        await self._server.wait_closed()
        shutil.rmtree(self.dir, ignore_errors=True)

    def of(self, method: str) -> list[dict[str, Any]]:
        return [r for r in self.requests if r.get("method") == method]

    async def _serve(self, reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
        session = Session(reader, writer)
        self.sessions.append(session)
        while True:
            line = await reader.readline()
            if not line:
                return
            request = json.loads(line)
            self.requests.append(request)
            handler = self.handlers.get(request["method"])
            if handler is None:
                await session.send(
                    {
                        "jsonrpc": "2.0",
                        "id": request["id"],
                        "error": {"code": -32601, "message": f"the fake has no {request['method']}"},
                    }
                )
            else:
                await handler(session, request)
