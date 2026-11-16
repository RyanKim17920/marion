"""Drive a marion supervisor from Python.

``connect()`` opens a connection and says who it speaks for; the client it yields spawns agents,
waits for their contracts, starts reviewers, steers, cancels and reads the tree. The supervisor
enforces depth, budgets, authority and timeouts underneath, whoever calls it.
"""

from ._wire import ConnectionState
from .client import PROTOCOL_VERSION, Client, Run, connect
from .types import (
    Cancelled,
    Conflict,
    ConnectionLost,
    Contract,
    Delivery,
    Event,
    Handle,
    Internal,
    InvalidFrame,
    Landed,
    MarionError,
    NodeAborted,
    NodeStatus,
    NotFound,
    ProcessExit,
    ProtocolMismatch,
    Refused,
    RootEnded,
    RunStatus,
    RunSummary,
    SupervisorTooOld,
    TokenUsage,
    Unimplemented,
    Unsupported,
    VerificationResult,
)

__all__ = [
    "PROTOCOL_VERSION",
    "Cancelled",
    "Client",
    "Conflict",
    "ConnectionLost",
    "ConnectionState",
    "Contract",
    "Delivery",
    "Event",
    "Handle",
    "Internal",
    "InvalidFrame",
    "Landed",
    "MarionError",
    "NodeAborted",
    "NodeStatus",
    "NotFound",
    "ProcessExit",
    "ProtocolMismatch",
    "Refused",
    "RootEnded",
    "Run",
    "RunStatus",
    "RunSummary",
    "SupervisorTooOld",
    "TokenUsage",
    "Unimplemented",
    "Unsupported",
    "VerificationResult",
    "connect",
]
