"""The connection: NDJSON framing, request ids, and sorting responses from notifications.

One JSON-RPC 2.0 message per newline-terminated line. A frame with an ``id`` and a ``result`` or
``error`` answers the request with that id; a frame with a ``method`` and no ``id`` is a
notification and goes to the listener. Nothing here knows any method's meaning.
"""

from __future__ import annotations

import asyncio
import enum
import json
from typing import Any, Callable, Optional

from .types import ConnectionLost, MarionError, error_from_wire

# A contract carries its diff and its verification output, so one line can be large. The
# supervisor bounds a contract at 64 MiB when it reads one back.
LINE_LIMIT = 64 * 1024 * 1024


class ConnectionState(enum.Enum):
    """Where a connection is. It only moves forward: OPEN, then READY once the hello is answered,
    then CLOSED, after which every call raises :class:`ConnectionLost`."""

    OPEN = "open"
    READY = "ready"
    CLOSED = "closed"


NotificationListener = Callable[[str, dict[str, Any]], None]
ClosedListener = Callable[[str], None]


class Wire:
    """One connection's frames. Requests may be in flight concurrently; each waits on its own id."""

    def __init__(
        self,
        reader: asyncio.StreamReader,
        writer: asyncio.StreamWriter,
        on_notification: NotificationListener,
        on_closed: ClosedListener,
    ) -> None:
        self._reader = reader
        self._writer = writer
        self._on_notification = on_notification
        self._on_closed = on_closed
        self._pending: dict[int, asyncio.Future[Any]] = {}
        self._next_id = 1
        self._closed_because: Optional[str] = None
        self.state = ConnectionState.OPEN
        self._read_task = asyncio.get_running_loop().create_task(self._read_loop())

    @classmethod
    async def open_unix(
        cls,
        path: str,
        on_notification: NotificationListener,
        on_closed: ClosedListener,
        absent: str = "",
    ) -> "Wire":
        """Connect to ``path``. ``absent`` is what to say when nothing is listening there (no
        socket file, or a stale one nobody accepts on)."""
        try:
            reader, writer = await asyncio.open_unix_connection(path, limit=LINE_LIMIT)
        except OSError as e:
            if absent and isinstance(e, (FileNotFoundError, ConnectionRefusedError)):
                raise ConnectionLost(absent) from None
            raise ConnectionLost(f"marion could not connect to the supervisor at {path}: {e}") from None
        return cls(reader, writer, on_notification, on_closed)

    def socket(self) -> Any:
        """The connected socket, for asking the kernel who serves it."""
        return self._writer.get_extra_info("socket")

    def mark_ready(self) -> None:
        if self.state is ConnectionState.OPEN:
            self.state = ConnectionState.READY

    async def call(self, method: str, params: dict[str, Any]) -> Any:
        """Send one request and return its ``result``, or raise the error it was answered with."""
        if self.state is ConnectionState.CLOSED:
            raise ConnectionLost(self._closed_because or "the connection to the supervisor is closed")
        request_id = self._next_id
        self._next_id += 1
        future: asyncio.Future[Any] = asyncio.get_running_loop().create_future()
        self._pending[request_id] = future
        frame = {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params}
        try:
            self._writer.write(json.dumps(frame, separators=(",", ":")).encode() + b"\n")
            await self._writer.drain()
        except (OSError, RuntimeError) as e:
            self._pending.pop(request_id, None)
            self._close(f"writing `{method}` to the supervisor failed: {e}")
            raise ConnectionLost(self._closed_because or str(e)) from None
        return await future

    async def close(self) -> None:
        self._close("the connection was closed by this client")
        self._read_task.cancel()
        try:
            await self._read_task
        except (asyncio.CancelledError, Exception):
            pass
        self._writer.close()
        try:
            await self._writer.wait_closed()
        except (OSError, RuntimeError):
            pass

    @property
    def closed_because(self) -> Optional[str]:
        return self._closed_because

    def _close(self, why: str) -> None:
        if self.state is ConnectionState.CLOSED:
            return
        self.state = ConnectionState.CLOSED
        self._closed_because = why
        for future in self._pending.values():
            if not future.done():
                future.set_exception(ConnectionLost(why))
        self._pending.clear()
        self._on_closed(why)

    async def _read_loop(self) -> None:
        why = "the supervisor closed the connection"
        try:
            while True:
                try:
                    line = await self._reader.readline()
                except (asyncio.LimitOverrunError, ValueError):
                    why = f"the supervisor sent a line longer than {LINE_LIMIT} bytes"
                    break
                except OSError as e:
                    why = f"reading from the supervisor failed: {e}"
                    break
                if not line:
                    break
                if line.strip():
                    self._dispatch(line)
        finally:
            self._close(why)

    def _dispatch(self, line: bytes) -> None:
        try:
            frame = json.loads(line)
        except ValueError:
            self._close("the supervisor sent a line that is not JSON")
            return
        if not isinstance(frame, dict):
            self._close("the supervisor sent a frame that is not a JSON object")
            return
        if "id" in frame and ("result" in frame or "error" in frame):
            future = self._pending.pop(frame["id"], None) if isinstance(frame["id"], int) else None
            if future is None or future.done():
                return
            if "error" in frame:
                error = frame["error"] if isinstance(frame["error"], dict) else {}
                future.set_exception(error_from_wire(error))
            else:
                future.set_result(frame["result"])
        elif "method" in frame and "id" not in frame:
            params = frame.get("params")
            self._on_notification(str(frame["method"]), params if isinstance(params, dict) else {})
        # A request from the supervisor is not part of this protocol; it is ignored.


__all__ = ["ConnectionState", "LINE_LIMIT", "MarionError", "Wire"]
