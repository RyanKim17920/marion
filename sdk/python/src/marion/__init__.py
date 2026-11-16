"""Drive a marion supervisor from Python.

``connect()`` opens a connection and says who it speaks for; the client it yields spawns agents,
waits for their contracts, starts reviewers, steers, cancels and reads the tree. The supervisor
enforces depth, budgets, authority and timeouts underneath, whoever calls it.
"""

from ._wire import ConnectionState
from .client import PROTOCOL_VERSION, Client, connect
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
    MarionError,
    NodeAborted,
    NodeStatus,
    NotFound,
    ProcessExit,
    ProtocolMismatch,
    Refused,
    RootEnded,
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
    "MarionError",
    "NodeAborted",
    "NodeStatus",
    "NotFound",
    "ProcessExit",
    "ProtocolMismatch",
    "Refused",
    "RootEnded",
    "TokenUsage",
    "Unimplemented",
    "Unsupported",
    "VerificationResult",
    "connect",
]
