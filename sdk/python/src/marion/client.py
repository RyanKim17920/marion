"""The client: say who this connection speaks for, then spawn, wait, review, steer and cancel.

Everything here is a composition of the supervisor's own methods, the same compositions marion's
MCP bridge makes: ``wait`` is ``node/attach`` until the node's stream ends, then ``node/get`` for
the task's contract. The SDK keeps no state the supervisor does not have; it only remembers which
nodes it is attached to on this connection and which of them have ended.
"""

from __future__ import annotations

import asyncio
import builtins
import itertools
import os
import socket
import struct
import sys
from contextlib import asynccontextmanager
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, AsyncIterator, Iterable, Mapping, Optional, Sequence, Union

from . import _paths
from ._wire import Wire
from .types import (
    Cancelled,
    Contract,
    ConnectionLost,
    Delivery,
    Event,
    Handle,
    InvalidFrame,
    MarionError,
    NodeAborted,
    NodeStatus,
    ProcessExit,
    ProtocolMismatch,
    Refused,
    RootEnded,
)

#: The protocol number this SDK speaks. It names breaking revisions only; see ``sdk/protocol.json``.
PROTOCOL_VERSION = 1

Ended = Union[Contract, RootEnded]
Target = Union[Handle, Contract, str]


@dataclass(frozen=True)
class _Identity:
    """Whom a connection speaks for. The secret is never printed."""

    agent_id: Optional[str]
    secret: str = field(repr=False)

    def hello_params(self) -> dict[str, Any]:
        if self.agent_id is None:
            return {"operator": self.secret, "protocol": PROTOCOL_VERSION}
        return {
            "node": {"agent_id": self.agent_id, "node_token": self.secret},
            "protocol": PROTOCOL_VERSION,
        }

    def caller(self) -> Optional[dict[str, str]]:
        if self.agent_id is None:
            return None
        return {"agent_id": self.agent_id, "node_token": self.secret}


@dataclass(frozen=True)
class _Place:
    socket: Path
    repo: Path
    identity: _Identity = field(repr=False)


def _peer_uid(sock: Any) -> Optional[int]:
    """The uid of the process serving ``sock``, as the kernel reports it, or ``None``."""
    try:
        if sys.platform.startswith("linux"):
            creds = sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, struct.calcsize("3i"))
            return int(struct.unpack("3i", creds)[1])
        if sys.platform == "darwin" or "bsd" in sys.platform:
            sol_local, local_peercred = 0, 0x001
            creds = sock.getsockopt(sol_local, local_peercred, 76)
            return int(struct.unpack_from("I", creds, 4)[0])
    except OSError:
        return None
    return None


def _place(
    repo: Optional[Union[str, os.PathLike[str]]],
    state_dir: Optional[Union[str, os.PathLike[str]]],
    socket_path: Optional[Union[str, os.PathLike[str]]],
    agent_id: Optional[str],
    token_file: Optional[Union[str, os.PathLike[str]]],
) -> _Place:
    env = os.environ
    agent_id = agent_id or env.get("MARION_AGENT_ID") or None
    token_file = token_file or env.get("MARION_NODE_TOKEN_FILE") or None
    if (agent_id is None) != (token_file is None):
        raise Refused(
            "a node's identity needs both its agent id and its token file (MARION_AGENT_ID and "
            "MARION_NODE_TOKEN_FILE); only one was given, so marion will not guess whom this "
            "connection speaks for."
        )
    repo_path = Path(repo or env.get("MARION_REPO") or os.getcwd()).resolve()
    state = _paths.state_dir(state_dir)
    if socket_path is None:
        sock, fallback = _paths.socket_path(state, _paths.project_root(repo_path), os.getuid())
        if fallback:
            _paths.check_fallback_dir(sock.parent, os.getuid())
    else:
        sock = Path(socket_path)
    if agent_id is not None and token_file is not None:
        identity = _Identity(agent_id, _paths.read_secret_file(Path(token_file), "node token file"))
    else:
        identity = _Identity(None, _paths.read_secret_file(state / "operator.key", "operator key"))
    return _Place(socket=sock, repo=repo_path, identity=identity)


class Client:
    """One connection to a supervisor, after its hello. Made by :func:`connect`."""

    def __init__(self, place: _Place) -> None:
        self._place = place
        self._wire: Optional[Wire] = None
        self.principal: str = ""
        self.supervisor_protocol: Optional[int] = None
        self._ends: dict[str, asyncio.Future[tuple[str, Any]]] = {}
        self._end_order: dict[str, int] = {}
        self._seq = itertools.count()
        self._attached: set[str] = set()
        self._queues: set[asyncio.Queue[Optional[Event]]] = set()
        self._subscribed = False

    # -----------------------------------------------------------------------------------------
    # The connection.
    # -----------------------------------------------------------------------------------------

    async def _open(self) -> None:
        self._wire = await _open_wire(self._place, self._on_notification, self._on_closed)
        result = await _hello(self._wire, self._place.identity)
        principal = result.get("principal")
        self.principal = "operator" if principal == "operator" else str((principal or {}).get("node", ""))
        self.supervisor_protocol = result.get("protocol")
        self._wire.mark_ready()

    async def close(self) -> None:
        if self._wire is not None:
            await self._wire.close()

    @property
    def wire(self) -> Wire:
        if self._wire is None:
            raise ConnectionLost("this client is not connected")
        return self._wire

    def _on_notification(self, method: str, params: dict[str, Any]) -> None:
        for queue in self._queues:
            queue.put_nowait(Event(method, params))
        if method != "node/event":
            return
        payload = params.get("payload")
        lifecycle = payload.get("Lifecycle") if isinstance(payload, dict) else None
        if not isinstance(lifecycle, dict):
            return
        agent_id = str(params.get("agent_id", ""))
        future = self._end_future(agent_id)
        if future.done():
            return
        if "Exited" in lifecycle:
            future.set_result(("Exited", lifecycle["Exited"]))
        elif "Aborted" in lifecycle:
            future.set_result(("Aborted", lifecycle["Aborted"]))
        else:
            return
        self._end_order[agent_id] = next(self._seq)

    def _on_closed(self, why: str) -> None:
        for future in self._ends.values():
            if not future.done():
                future.set_exception(ConnectionLost(why))
                # A wait still on it gets the error all the same; this only keeps an end nobody
                # waits for any more (a wait that timed out) from being logged as unretrieved.
                future.exception()
        for queue in self._queues:
            queue.put_nowait(None)

    def _end_future(self, agent_id: str) -> asyncio.Future[tuple[str, Any]]:
        future = self._ends.get(agent_id)
        if future is None:
            future = asyncio.get_running_loop().create_future()
            self._ends[agent_id] = future
        return future

    def _with_caller(self, params: dict[str, Any]) -> dict[str, Any]:
        caller = self._place.identity.caller()
        if caller is not None:
            params["caller"] = caller
        return params

    # -----------------------------------------------------------------------------------------
    # Spawning.
    # -----------------------------------------------------------------------------------------

    async def spawn(
        self,
        agent_type: str,
        task: str,
        *,
        model: Optional[str] = None,
        writable_scope: Optional[Sequence[str]] = None,
        verification: Optional[Sequence[str]] = None,
        acceptance_criteria: Optional[Sequence[str]] = None,
        timeout_secs: Optional[int] = None,
        budget_tokens: Optional[int] = None,
        isolation: Optional[str] = None,
    ) -> Handle:
        """Start a node and return as soon as its process exists.

        By default the node runs in its own worktree on a ``marion/`` branch and ends with a
        contract: as a child when a node calls, and as a contracted node at the top of the tree
        when the operator does. ``isolation="shared-cwd"`` runs it in the caller's directory
        instead; for the operator that is a root in the repository's own checkout, with no
        contract. Whether the node may write at all is its agent type's (a read-only type cannot),
        narrowed by ``writable_scope``.
        """
        if self._place.identity.caller() is None:
            # A spawn with no caller is a root unless it asks for a worktree, and the supervisor
            # refuses `isolation` on a root. So the operator's default is stated, and its
            # "shared-cwd" is said by leaving the field out.
            if isolation is None:
                isolation = "worktree"
            elif isolation == "shared-cwd":
                isolation = None
        params: dict[str, Any] = {"agent_type": agent_type, "prompt": task}
        if model is not None:
            params["model"] = model
        if writable_scope is not None:
            params["writable_scope"] = list(writable_scope)
        if verification is not None:
            params["verification"] = list(verification)
        if acceptance_criteria is not None:
            params["acceptance_criteria"] = list(acceptance_criteria)
        if timeout_secs is not None:
            params["timeout_secs"] = timeout_secs
        if budget_tokens is not None:
            params["budget_tokens"] = budget_tokens
        if isolation is not None:
            params["isolation"] = isolation
        return await self._spawn(agent_type, params)

    async def _spawn(self, agent_type: str, params: dict[str, Any]) -> Handle:
        if self._place.identity.caller() is None:
            params["repo"] = str(self._place.repo)
        result = await self.wire.call("agent/spawn", self._with_caller(params))
        return Handle(
            agent_id=str(result["agent_id"]),
            agent_type=agent_type,
            task_id=result.get("task_id"),
            state=str(result.get("state")),
            note=result.get("note"),
        )

    async def agent(self, agent_type: str, task: str, **spawn_args: Any) -> Ended:
        """:meth:`spawn`, then :meth:`wait`."""
        return await self.wait(await self.spawn(agent_type, task, **spawn_args))

    async def review(
        self,
        target: Target,
        agent_type: str,
        *,
        model: Optional[str] = None,
        timeout_secs: Optional[int] = None,
    ) -> Ended:
        """Start a read-only reviewer of an ended node's work and wait for its findings.

        marion places the reviewer under the node it reviews, shows it that node's task, report,
        verification and diff, and writes its own prompt; the reviewer's ``findings`` are in its
        contract.
        """
        params: dict[str, Any] = {"agent_type": agent_type, "prompt": "", "review_of": _agent_id(target)}
        if model is not None:
            params["model"] = model
        if timeout_secs is not None:
            params["timeout_secs"] = timeout_secs
        return await self.wait(await self._spawn(agent_type, params))

    # -----------------------------------------------------------------------------------------
    # Waiting.
    # -----------------------------------------------------------------------------------------

    async def _attach(self, agent_id: str) -> asyncio.Future[tuple[str, Any]]:
        future = self._end_future(agent_id)
        if agent_id not in self._attached:
            self._attached.add(agent_id)
            try:
                await self.wire.call("node/attach", {"agent_id": agent_id})
            except BaseException:
                self._attached.discard(agent_id)
                raise
        return future

    async def _settle(self, handle: Handle, end: tuple[str, Any]) -> Ended:
        how, body = end
        if how == "Aborted":
            raise NodeAborted(f"node {handle.agent_id} was abandoned: {body.get('reason', '')}")
        if handle.task_id is None:
            return RootEnded(
                agent_id=handle.agent_id,
                status=str(body.get("status")),
                exit=ProcessExit.from_wire(body.get("exit") or {}),
            )
        result = await self.wire.call(
            "node/get", {"agent_id": handle.agent_id, "contract": handle.task_id}
        )
        return Contract.from_wire(handle.agent_id, result["contract"])

    async def wait(self, handle: Handle, *, timeout: Optional[float] = None) -> Ended:
        """Wait for ``handle``'s node to end, and return its contract (a root's end for a root).

        ``timeout`` bounds this wait only: on expiry :class:`asyncio.TimeoutError` is raised and
        the node keeps running under its own wall clock.
        """
        future = await self._attach(handle.agent_id)
        end = await asyncio.wait_for(asyncio.shield(future), timeout)
        return await self._settle(handle, end)

    async def wait_any(
        self, handles: Iterable[Handle], *, timeout: Optional[float] = None
    ) -> tuple[Handle, Ended]:
        """Wait for the first of ``handles`` to end; return it and its contract. Of several that
        had already ended, the one whose end this connection read first."""
        handles = builtins.list(handles)
        if not handles:
            raise ValueError("wait_any needs at least one handle")
        futures = await asyncio.gather(*(self._attach(h.agent_id) for h in handles))
        pending = {asyncio.shield(f) for f in futures if not f.done()}
        if len(pending) == len(handles):
            done, _ = await asyncio.wait(pending, timeout=timeout, return_when=asyncio.FIRST_COMPLETED)
            if not done:
                raise asyncio.TimeoutError(f"none of {len(handles)} nodes ended within {timeout} s")
        for p in pending:
            p.cancel()
        ended = [h for h, f in zip(handles, futures) if f.done()]
        first = min(ended, key=lambda h: self._end_order.get(h.agent_id, -1))
        return first, await self._settle(first, self._ends[first.agent_id].result())

    # -----------------------------------------------------------------------------------------
    # Acting on a running node, and reading the tree.
    # -----------------------------------------------------------------------------------------

    async def steer(self, target: Target, text: str) -> Delivery:
        """Send ``text`` to a running node, for its next turn boundary."""
        result = await self.wire.call(
            "node/steer", self._with_caller({"agent_id": _agent_id(target), "text": text})
        )
        return Delivery.from_wire(result)

    async def cancel(self, target: Target) -> builtins.list[Cancelled]:
        """Cancel a node and everything below it, keeping the work each committed."""
        result = await self.wire.call("node/cancel", self._with_caller({"agent_id": _agent_id(target)}))
        return [Cancelled(str(n["agent_id"]), bool(n.get("forced"))) for n in result.get("nodes", [])]

    async def status(self, target: Target) -> NodeStatus:
        """One node's current row."""
        result = await self.wire.call("node/get", {"agent_id": _agent_id(target)})
        return NodeStatus.from_wire(result["node"])

    async def list(self) -> builtins.list[NodeStatus]:
        """Every node the supervisor knows, now. Asked on a connection of its own, so this one's
        :meth:`events` stream is not subscribed twice."""
        wire = await _open_wire(self._place, lambda _m, _p: None, lambda _w: None)
        try:
            await _hello(wire, self._place.identity)
            wire.mark_ready()
            result = await wire.call("tree/subscribe", {})
        finally:
            await wire.close()
        return [NodeStatus.from_wire(n) for n in result.get("nodes", [])]

    async def events(self) -> AsyncIterator[Event]:
        """Every notification this connection receives from now on: the tree's changes
        (``tree/node-added``, ``node/state``) and the streams of the nodes it waits on
        (``node/event``). Ends when the connection closes."""
        queue: asyncio.Queue[Optional[Event]] = asyncio.Queue()
        self._queues.add(queue)
        try:
            if not self._subscribed:
                self._subscribed = True
                await self.wire.call("tree/subscribe", {})
            while True:
                event = await queue.get()
                if event is None:
                    return
                yield event
        finally:
            self._queues.discard(queue)


def _agent_id(target: Target) -> str:
    if isinstance(target, (Handle, Contract)):
        return target.agent_id
    return str(target)


async def _open_wire(place: _Place, on_notification: Any, on_closed: Any) -> Wire:
    wire = await Wire.open_unix(str(place.socket), on_notification, on_closed)
    # Before a byte of the key leaves: the socket must be served by this user's own process.
    uid = _peer_uid(wire.socket())
    if uid != os.getuid():
        await wire.close()
        who = "a process the kernel would not name" if uid is None else f"uid {uid}"
        raise Refused(f"the socket at {place.socket} is served by {who}, not by this user; marion sends its key to no one else")
    return wire


async def _hello(wire: Wire, identity: _Identity) -> Mapping[str, Any]:
    try:
        result = await wire.call("session/hello", identity.hello_params())
    except MarionError:
        await wire.close()
        raise
    if not isinstance(result, Mapping):
        await wire.close()
        raise InvalidFrame("the session/hello result is not an object")
    theirs = result.get("protocol")
    if isinstance(theirs, int) and theirs != PROTOCOL_VERSION:
        await wire.close()
        raise ProtocolMismatch(
            f"the supervisor speaks marion protocol {theirs} and this SDK speaks {PROTOCOL_VERSION}",
            kind="Unsupported",
            subject="protocol",
        )
    return result


@asynccontextmanager
async def connect(
    repo: Optional[Union[str, os.PathLike[str]]] = None,
    *,
    state_dir: Optional[Union[str, os.PathLike[str]]] = None,
    socket_path: Optional[Union[str, os.PathLike[str]]] = None,
    agent_id: Optional[str] = None,
    token_file: Optional[Union[str, os.PathLike[str]]] = None,
) -> AsyncIterator[Client]:
    """Connect to the supervisor serving ``repo`` and say who this connection speaks for.

    Inside a marion node (``MARION_AGENT_ID`` and ``MARION_NODE_TOKEN_FILE`` set, or ``agent_id``
    and ``token_file`` given) it speaks for that node, and its spawns are that node's children.
    Otherwise it speaks for the operator, with the key in ``<state>/operator.key``. ``repo``
    defaults to ``MARION_REPO``, then the current directory; ``state_dir`` to marion's own rule
    (``MARION_STATE_DIR``, ``XDG_STATE_HOME``, ``HOME``). The supervisor must already be running.
    """
    client = Client(_place(repo, state_dir, socket_path, agent_id, token_file))
    await client._open()
    try:
        yield client
    finally:
        await client.close()
