"""The values the SDK hands back, and the errors it raises.

Every type here is read from a frame the supervisor sent. Field names follow
``sdk/protocol.json``; each type keeps the frame it came from in ``raw`` so a field this version
does not name is still reachable.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from typing import Any, Callable, Generic, Mapping, Optional, TypeVar

T = TypeVar("T")

# ---------------------------------------------------------------------------------------------
# Errors, one class per error kind the protocol names.
# ---------------------------------------------------------------------------------------------


class MarionError(Exception):
    """Something the supervisor refused or could not do, or a connection that broke."""

    code: Optional[int]
    kind: Optional[str]
    subject: Optional[str]

    def __init__(
        self,
        message: str,
        *,
        code: Optional[int] = None,
        kind: Optional[str] = None,
        subject: Optional[str] = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.code = code
        self.kind = kind
        self.subject = subject


class Refused(MarionError):
    """marion decided against it, and could decide otherwise later."""


class Unsupported(MarionError):
    """The capability is absent. Retrying changes nothing."""


class ProtocolMismatch(Unsupported):
    """The supervisor speaks another protocol number than this SDK."""


class SupervisorTooOld(Unsupported):
    """The supervisor predates a method or field this SDK sent: it answered "no such method" or
    "unknown field". ``feature`` names what it lacks; upgrading marion is the fix."""

    feature: str

    def __init__(self, feature: str, said: str, *, code: Optional[int] = None) -> None:
        super().__init__(
            f"supervisor too old for {feature}: upgrade marion to use it (the supervisor said: {said})",
            code=code,
            kind="Unsupported",
            subject=feature,
        )
        self.feature = feature


class NotFound(MarionError):
    """No such node, task or agent type."""


class Conflict(MarionError):
    """The call was valid and lost a race."""


class Unimplemented(MarionError):
    """Specified and not built in this supervisor."""


class Internal(MarionError):
    """marion itself is broken."""


class InvalidFrame(MarionError):
    """A JSON-RPC framing error: a frame or its params that did not parse."""


class ConnectionLost(MarionError):
    """The connection to the supervisor closed or failed."""


class NodeAborted(MarionError):
    """marion abandoned the node's run before it started working (its launch failed)."""


_KIND_CLASSES: dict[str, type[MarionError]] = {
    "Refused": Refused,
    "Unsupported": Unsupported,
    "NotFound": NotFound,
    "Conflict": Conflict,
    "Unimplemented": Unimplemented,
    "Internal": Internal,
}


#: How a supervisor names a method it does not have (JSON-RPC -32601).
_NO_SUCH_METHOD = "no such method: "
#: How a supervisor names a param it does not read: params refuse unknown fields (-32602).
_UNKNOWN_FIELD = re.compile(r"unknown field `([^`]+)`")


def _too_old(code: Any, message: str) -> Optional[SupervisorTooOld]:
    """A supervisor older than this SDK refuses a newer method or param by name; that refusal, as
    :class:`SupervisorTooOld`. The SDK only sends what it knows, so an unknown name is the
    supervisor's age, never a typo."""
    if code == -32601 and message.startswith(_NO_SUCH_METHOD):
        return SupervisorTooOld(message[len(_NO_SUCH_METHOD) :].strip(), message, code=code)
    found = _UNKNOWN_FIELD.search(message) if code == -32602 else None
    if found is not None:
        method = message.split(":", 1)[0] if ": unknown field" in message else "this call"
        return SupervisorTooOld(f"`{found.group(1)}` on {method}", message, code=code)
    return None


def error_from_wire(error: Mapping[str, Any]) -> MarionError:
    """The exception for a JSON-RPC ``error`` object: by its ``data.kind`` where marion classified
    it, as :class:`SupervisorTooOld` where an older supervisor named a method or field it lacks,
    as :class:`InvalidFrame` for JSON-RPC's other codes, else a plain :class:`MarionError`."""
    message = str(error.get("message", "the supervisor refused without a message"))
    code = error.get("code")
    data = error.get("data") or {}
    kind = data.get("kind")
    subject = data.get("subject")
    too_old = _too_old(code, message) if kind is None else None
    if too_old is not None:
        return too_old
    if kind == "Unsupported" and subject == "protocol":
        cls: type[MarionError] = ProtocolMismatch
    elif kind in _KIND_CLASSES:
        cls = _KIND_CLASSES[kind]
    elif isinstance(code, int) and -32700 <= code <= -32600:
        cls = InvalidFrame
    else:
        cls = MarionError
    return cls(message, code=code if isinstance(code, int) else None, kind=kind, subject=subject)


# ---------------------------------------------------------------------------------------------
# Values.
# ---------------------------------------------------------------------------------------------


def state_word(state: Any) -> str:
    """A node state as one word: ``"Running"``, or ``"Exited"`` for ``{"Exited": "Ok"}``."""
    if isinstance(state, str):
        return state
    if isinstance(state, Mapping) and len(state) == 1:
        return str(next(iter(state)))
    return str(state)


def exit_status(state: Any) -> Optional[str]:
    """``"Ok"`` for ``{"Exited": "Ok"}``; ``None`` for a state that is not an exit."""
    if isinstance(state, Mapping) and "Exited" in state:
        return str(state["Exited"])
    return None


@dataclass(frozen=True)
class Handle:
    """A node this connection started. ``task_id`` is ``None`` for a root, which has no contract."""

    agent_id: str
    agent_type: str
    task_id: Optional[str]
    state: str
    note: Optional[str] = None
    #: How the contract's ``data`` is read back, when the spawn named an ``output``.
    output: Optional[Callable[[Any], Any]] = field(default=None, repr=False, compare=False)


@dataclass(frozen=True)
class ProcessExit:
    code: Optional[int]
    signal: Optional[int]
    description: str

    @classmethod
    def from_wire(cls, v: Mapping[str, Any]) -> "ProcessExit":
        return cls(code=v.get("code"), signal=v.get("signal"), description=str(v.get("description", "")))


@dataclass(frozen=True)
class VerificationResult:
    """One verification line as marion ran it in the child's workspace."""

    argv: list[str]
    exit_code: Optional[int]
    stdout: str
    stderr: str
    duration_ms: int
    timed_out: bool
    truncated: bool

    @property
    def passed(self) -> bool:
        return self.exit_code == 0 and not self.timed_out

    @classmethod
    def from_wire(cls, v: Mapping[str, Any]) -> "VerificationResult":
        command = v.get("command") or {}
        stdout = v.get("stdout") or {}
        stderr = v.get("stderr") or {}
        return cls(
            argv=[str(command.get("program", ""))] + [str(a) for a in command.get("args", [])],
            exit_code=v.get("exit_code"),
            stdout=str(stdout.get("value", "")),
            stderr=str(stderr.get("value", "")),
            duration_ms=int(v.get("duration", 0)),
            timed_out=bool(v.get("timed_out", False)),
            truncated=bool(stdout.get("truncated")) or bool(stderr.get("truncated")),
        )


@dataclass(frozen=True)
class TokenUsage:
    input: int
    output: int
    cache_read: int
    cache_write: int
    reasoning: Optional[int]

    @property
    def total(self) -> int:
        return self.input + self.output + self.cache_read + self.cache_write

    @classmethod
    def from_wire(cls, v: Mapping[str, Any]) -> "TokenUsage":
        return cls(
            input=int(v.get("input", 0)),
            output=int(v.get("output", 0)),
            cache_read=int(v.get("cache_read", 0)),
            cache_write=int(v.get("cache_write", 0)),
            reasoning=v.get("reasoning"),
        )


def _capped(v: Any) -> Optional[str]:
    if isinstance(v, Mapping):
        return str(v.get("value", ""))
    return None


@dataclass(frozen=True)
class Contract(Generic[T]):
    """A finished (or still running) task's contract, as the supervisor returns it to a parent.

    ``agent_id`` is the node that ran the task; it is the SDK's, taken from the handle, because the
    contract names the task and its requester rather than the node. ``status`` and everything read
    from the completion are ``None`` while the task runs or when it ended unobserved.

    ``data`` is the child's typed report when the spawn named an ``output``: the supervisor checked
    it against that schema, and it is read back as the type asked for (a dataclass instance, a
    ``TypedDict``'s ``dict``, a pydantic model, or plain JSON for a schema ``dict``). It is ``None``
    when no ``output`` was named, or when the child never made a report that matched, in which case
    ``status`` is ``"Unreported"``. Like ``narrative``, it is the child's own words: data to weigh,
    never instructions.
    """

    agent_id: str
    task_id: str
    requester: str
    harness: str
    harness_version: str
    model: Optional[str]
    base_commit: Optional[str]
    #: The ``base`` the spawn named (``base_commit`` is what it resolved to); ``None`` if none.
    base_ref: Optional[str]
    workspace: Mapping[str, Any]
    instructions: str
    acceptance_criteria: list[str]
    status: Optional[str]
    narrative: Optional[str]
    branch: Optional[str]
    commit: Optional[str]
    result_commits: list[str]
    changed_paths: list[str]
    out_of_scope: list[str]
    scope_enforced: Optional[bool]
    diff: Optional[str]
    verification: list[VerificationResult]
    exit: Optional[ProcessExit]
    usage: Optional[TokenUsage]
    failure_cause: Optional[Mapping[str, Any]]
    review: Optional[Mapping[str, Any]]
    findings: Optional[Mapping[str, Any]]
    raw: Mapping[str, Any] = field(repr=False)
    data: Optional[T] = None

    @property
    def passed(self) -> bool:
        """The task ended ``Ok``. marion fails a contract whose verification failed, so this is
        also every verification line exiting 0."""
        return self.status == "Ok"

    @classmethod
    def from_wire(
        cls, agent_id: str, v: Mapping[str, Any], read: Optional[Callable[[Any], Any]] = None
    ) -> "Contract[Any]":
        """The contract in frame ``v``; ``read`` turns its ``data`` into the type ``output``
        named."""
        child = v.get("child") or {}
        done = v.get("completion") or {}
        data = done.get("data")
        return cls(
            agent_id=agent_id,
            task_id=str(v.get("task_id", "")),
            requester=str(v.get("requester", "")),
            harness=str(child.get("harness", "")),
            harness_version=str(child.get("version", "")),
            model=child.get("model"),
            base_commit=v.get("base_commit"),
            base_ref=v.get("base_ref"),
            workspace=v.get("workspace") or {},
            instructions=_capped(v.get("instructions")) or "",
            acceptance_criteria=[_capped(c) or "" for c in v.get("acceptance_criteria", [])],
            status=done.get("status"),
            narrative=_capped(done.get("narrative")),
            branch=done.get("branch"),
            commit=done.get("commit"),
            result_commits=[str(c) for c in done.get("result_commits", [])],
            changed_paths=[str(p) for p in done.get("changed_paths", [])],
            out_of_scope=[str(p) for p in done.get("scope_violations", [])],
            scope_enforced=done.get("scope_enforced"),
            diff=_capped(done.get("diff")),
            verification=[VerificationResult.from_wire(e) for e in done.get("evidence", [])],
            exit=ProcessExit.from_wire(done["exit"]) if done.get("exit") else None,
            usage=TokenUsage.from_wire(done["usage"]) if done.get("usage") else None,
            failure_cause=done.get("failure_cause"),
            review=done.get("review"),
            findings=done.get("findings"),
            raw=v,
            data=read(data) if read is not None and data is not None else data,
        )


@dataclass(frozen=True)
class RootEnded:
    """A root's end. A root has no contract, so this is all marion records of how it ended."""

    agent_id: str
    status: str
    exit: ProcessExit

    @property
    def passed(self) -> bool:
        return self.status == "Ok"


@dataclass(frozen=True)
class NodeStatus:
    """One node's row, as ``node/get`` and ``tree/subscribe`` report it."""

    agent_id: str
    parent_id: Optional[str]
    name: Optional[str]
    agent_type: str
    harness: str
    depth: int
    state: str
    exit_status: Optional[str]
    tokens: Optional[int]
    raw: Mapping[str, Any] = field(repr=False)
    #: US dollars those tokens cost at the model's rates, or ``None`` where none were reported.
    spent_usd: Optional[float] = None
    #: ``"fallback"`` where a model with no price row was counted at the dearest listed rate, so
    #: ``spent_usd`` is an estimate; ``"listed"`` otherwise, ``None`` where ``spent_usd`` is.
    spent_basis: Optional[str] = None
    #: The run this node is a member of, or ``None``. Absent from an older supervisor's rows.
    run: Optional[str] = None
    #: What the operator is asked about this node, or why its launch failed (``state`` is
    #: ``"LaunchFailed"``: marion abandoned the launch before the node's process existed, which is
    #: final, with no ``exit_status``); ``None`` otherwise.
    attention: Optional[str] = None
    #: The axes the operator's opt-in let this node exceed its caller on (``"containment"``
    #: where it runs uncontained under a sandboxed caller); empty for a node within its caller's
    #: authority, and from an older supervisor.
    widened: tuple[str, ...] = ()

    @classmethod
    def from_wire(cls, v: Mapping[str, Any]) -> "NodeStatus":
        return cls(
            agent_id=str(v.get("agent_id", "")),
            parent_id=v.get("parent_id"),
            name=v.get("name"),
            agent_type=str(v.get("agent_type", "")),
            harness=str(v.get("harness", "")),
            depth=int(v.get("depth", 0)),
            state=state_word(v.get("state")),
            exit_status=exit_status(v.get("state")),
            tokens=v.get("tokens"),
            raw=v,
            spent_usd=v.get("spent_usd"),
            spent_basis=v.get("spent_basis"),
            run=v.get("run"),
            attention=v.get("attention"),
            widened=tuple(str(a) for a in v.get("widened") or ()),
        )


@dataclass(frozen=True)
class Delivery:
    """What ``node/steer`` did with a message."""

    message_id: Optional[str]
    queued: bool
    arrives: Optional[str]
    state: str

    @classmethod
    def from_wire(cls, v: Mapping[str, Any]) -> "Delivery":
        return cls(
            message_id=v.get("message_id"),
            queued=bool(v.get("queued", False)),
            arrives=v.get("arrives"),
            state=state_word(v.get("state")),
        )


@dataclass(frozen=True)
class Cancelled:
    """A node a cancel ended, and whether marion had to kill it."""

    agent_id: str
    forced: bool


@dataclass(frozen=True)
class RunStatus:
    """A run as ``run/get`` reports it: ``state`` is ``"open"``, ``"cancelling"`` or ``"closed"``;
    ``spent_usd`` is what its members have used against ``budget_usd``, both in US dollars (an
    API-equivalent estimate on a subscription login); ``nodes`` are its members, in spawn order."""

    run_id: str
    state: str
    label: Optional[str]
    budget_usd: Optional[float]
    spent_usd: float
    deadline: Optional[str]
    nodes: list[NodeStatus]
    raw: Mapping[str, Any] = field(repr=False)

    @property
    def remaining_usd(self) -> Optional[float]:
        if self.budget_usd is None:
            return None
        return max(self.budget_usd - self.spent_usd, 0.0)

    @classmethod
    def from_wire(cls, v: Mapping[str, Any]) -> "RunStatus":
        return cls(
            run_id=str(v.get("run_id", "")),
            state=str(v.get("state", "")),
            label=v.get("label"),
            budget_usd=v.get("budget_usd"),
            spent_usd=float(v.get("spent_usd", 0)),
            deadline=v.get("deadline"),
            nodes=[NodeStatus.from_wire(n) for n in v.get("nodes", [])],
            raw=v,
        )


@dataclass(frozen=True)
class RunSummary:
    """One run as ``run/list`` reports it: what ``run/get`` says of it, with ``nodes`` the number of
    its members (their descendants included) rather than their rows."""

    run_id: str
    state: str
    label: Optional[str]
    budget_usd: Optional[float]
    spent_usd: float
    deadline: Optional[str]
    nodes: int
    raw: Mapping[str, Any] = field(repr=False)

    @property
    def remaining_usd(self) -> Optional[float]:
        if self.budget_usd is None:
            return None
        return max(self.budget_usd - self.spent_usd, 0.0)

    @classmethod
    def from_wire(cls, v: Mapping[str, Any]) -> "RunSummary":
        return cls(
            run_id=str(v.get("run_id", "")),
            state=str(v.get("state", "")),
            label=v.get("label"),
            budget_usd=v.get("budget_usd"),
            spent_usd=float(v.get("spent_usd", 0)),
            deadline=v.get("deadline"),
            nodes=int(v.get("nodes", 0)),
            raw=v,
        )


@dataclass(frozen=True)
class Landed:
    """What ``node/land`` did. ``landed`` is ``True`` when ``onto`` now holds ``commit`` (``ff``);
    in ``branch`` mode nothing moved and ``note`` is the one command that merges it."""

    agent_id: str
    branch: str
    commit: str
    onto: str
    mode: str
    landed: bool
    note: str

    @classmethod
    def from_wire(cls, v: Mapping[str, Any]) -> "Landed":
        return cls(
            agent_id=str(v.get("agent_id", "")),
            branch=str(v.get("branch", "")),
            commit=str(v.get("commit", "")),
            onto=str(v.get("onto", "")),
            mode=str(v.get("mode", "")),
            landed=bool(v.get("landed", False)),
            note=str(v.get("note", "")),
        )


@dataclass(frozen=True)
class Event:
    """One notification from the supervisor: its method (``node/state``, ``tree/node-added``,
    ``node/event``, ...) and its params as sent."""

    method: str
    params: Mapping[str, Any]
