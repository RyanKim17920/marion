"""``output=``: the JSON Schema a typed report is held to, and how its ``data`` is read back.

A parent names what it wants back as a JSON Schema ``dict``, a dataclass, a ``TypedDict``, or (if
pydantic is importable) a pydantic model. marion sends the schema as ``report_schema`` on
``agent/spawn``; the supervisor refuses a report whose ``data`` does not match it, and the child
corrects it in the same turn. The contract's ``data`` is then read back as the type that was asked
for: a dataclass instance, the ``TypedDict``'s ``dict``, a model instance, or the plain JSON value.

The schema is derived with the standard library alone, in the subset marion checks: ``type``,
``properties``, ``required``, ``additionalProperties``, ``items``, ``enum``, ``anyOf`` and
annotations. A type with no faithful spelling there (a recursive dataclass, a tuple, a set) is
refused here, before anything is sent.
"""

from __future__ import annotations

import dataclasses
import enum
import types
import typing
from typing import Any, Callable, Mapping, Optional, Union

#: ``(schema, read)``: the JSON Schema to send, and the function that turns a contract's ``data``
#: into the value the caller asked for.
Output = tuple[dict[str, Any], Callable[[Any], Any]]

_SCALARS: dict[Any, str] = {str: "string", int: "integer", float: "number", bool: "boolean"}


def output_schema(output: Any) -> Output:
    """The schema for ``output`` and its reader. ``TypeError`` for something marion cannot spell."""
    if isinstance(output, Mapping):
        return dict(output), _same
    if _is_pydantic(output):
        return _pydantic(output)
    if isinstance(output, type) and (dataclasses.is_dataclass(output) or typing.is_typeddict(output)):
        return _schema(output, ()), lambda data: _read(output, data)
    raise TypeError(
        f"output= takes a JSON Schema dict, a dataclass, a TypedDict or a pydantic model, "
        f"not {output!r}"
    )


def _same(data: Any) -> Any:
    return data


def _is_pydantic(output: Any) -> bool:
    return isinstance(output, type) and callable(getattr(output, "model_json_schema", None)) and callable(
        getattr(output, "model_validate", None)
    )


def _pydantic(model: Any) -> Output:
    """A pydantic model's own schema, with its ``$defs`` written in place: marion checks no
    ``$ref``. A model that refers to itself has no finite spelling and is refused."""
    schema = model.model_json_schema()
    defs = schema.pop("$defs", {})

    def inline(node: Any, seen: tuple[str, ...]) -> Any:
        if isinstance(node, dict):
            ref = node.get("$ref")
            if isinstance(ref, str) and ref.startswith("#/$defs/"):
                name = ref[len("#/$defs/") :]
                if name in seen:
                    raise TypeError(f"output={model.__name__} refers to itself through {name}")
                rest = {k: v for k, v in node.items() if k != "$ref"}
                return {**inline(defs[name], seen + (name,)), **inline(rest, seen)}
            return {k: inline(v, seen) for k, v in node.items()}
        if isinstance(node, list):
            return [inline(v, seen) for v in node]
        return node

    return inline(schema, ()), model.model_validate


def _schema(tp: Any, seen: tuple[Any, ...]) -> dict[str, Any]:
    """The JSON Schema for one annotation."""
    if tp is Any or tp is object:
        return {}
    if tp is type(None) or tp is None:
        return {"type": "null"}
    if tp in _SCALARS:
        return {"type": _SCALARS[tp]}
    if isinstance(tp, type) and issubclass(tp, enum.Enum):
        return {"enum": [m.value for m in tp]}
    origin = typing.get_origin(tp)
    args = typing.get_args(tp)
    if origin is typing.Literal:
        return {"enum": list(args)}
    if origin is Union or origin is types.UnionType:
        return {"anyOf": [_schema(a, seen) for a in args]}
    if origin in (list, typing.List) or tp in (list, typing.List):  # noqa: UP006
        return {"type": "array", "items": _schema(args[0], seen)} if args else {"type": "array"}
    if origin in (dict, typing.Dict) or tp in (dict, typing.Dict):  # noqa: UP006
        if args and args[0] is not str:
            raise TypeError(f"a JSON object's keys are strings; {tp!r} names {args[0]!r}")
        return {"type": "object", "additionalProperties": _schema(args[1], seen)} if args else {"type": "object"}
    if isinstance(tp, type) and (dataclasses.is_dataclass(tp) or typing.is_typeddict(tp)):
        if tp in seen:
            raise TypeError(f"{tp.__name__} contains itself, which has no finite JSON Schema")
        return _record(tp, seen + (tp,))
    raise TypeError(f"marion cannot spell {tp!r} as a report schema")


def _record(tp: type, seen: tuple[Any, ...]) -> dict[str, Any]:
    """A dataclass or ``TypedDict`` as an object with its fields. A dataclass refuses undeclared
    properties, since its constructor would; a ``TypedDict`` is a ``dict`` and keeps them."""
    hints = typing.get_type_hints(tp)
    if typing.is_typeddict(tp):
        names = list(hints)
        required = [n for n in names if n in getattr(tp, "__required_keys__", frozenset(names))]
        extra: Optional[bool] = None
    else:
        fields = [f for f in dataclasses.fields(tp) if f.init]
        names = [f.name for f in fields]
        required = [
            f.name
            for f in fields
            if f.default is dataclasses.MISSING and f.default_factory is dataclasses.MISSING
        ]
        extra = False
    schema: dict[str, Any] = {
        "type": "object",
        "title": tp.__name__,
        "properties": {n: _schema(hints[n], seen) for n in names},
        "required": required,
    }
    if extra is not None:
        schema["additionalProperties"] = extra
    return schema


def _read(tp: Any, data: Any) -> Any:
    """``data``, validated by the supervisor against ``tp``'s schema, as a value of ``tp``."""
    if data is None:
        return None
    if isinstance(tp, type) and issubclass(tp, enum.Enum):
        return tp(data)
    origin = typing.get_origin(tp)
    args = typing.get_args(tp)
    if origin is Union or origin is types.UnionType:
        for a in args:
            if a is type(None):
                continue
            try:
                if _fits(a, data):
                    return _read(a, data)
            except (TypeError, ValueError):
                continue
        return data
    if origin in (list, typing.List) and args and isinstance(data, list):  # noqa: UP006
        return [_read(args[0], x) for x in data]
    if origin in (dict, typing.Dict) and args and isinstance(data, dict):  # noqa: UP006
        return {k: _read(args[1], v) for k, v in data.items()}
    if isinstance(tp, type) and dataclasses.is_dataclass(tp) and isinstance(data, dict):
        hints = typing.get_type_hints(tp)
        known = {f.name for f in dataclasses.fields(tp) if f.init}
        return tp(**{k: _read(hints[k], v) for k, v in data.items() if k in known})
    if isinstance(tp, type) and typing.is_typeddict(tp) and isinstance(data, dict):
        hints = typing.get_type_hints(tp)
        return {k: _read(hints[k], v) if k in hints else v for k, v in data.items()}
    return data


def _fits(tp: Any, data: Any) -> bool:
    """Whether ``data`` is the JSON shape ``tp`` is spelled as: which arm of a union to read it as."""
    if tp is Any or tp is object:
        return True
    if tp in _SCALARS:
        if tp is bool:
            return isinstance(data, bool)
        if tp is float:
            return isinstance(data, (int, float)) and not isinstance(data, bool)
        return isinstance(data, tp) and not isinstance(data, bool)
    if isinstance(tp, type) and issubclass(tp, enum.Enum):
        return data in {m.value for m in tp}
    origin = typing.get_origin(tp) or tp
    if origin is typing.Literal:
        return data in typing.get_args(tp)
    if origin in (list, typing.List):  # noqa: UP006
        return isinstance(data, list)
    if origin in (dict, typing.Dict) or (isinstance(tp, type) and (dataclasses.is_dataclass(tp) or typing.is_typeddict(tp))):  # noqa: UP006
        return isinstance(data, dict)
    if origin is Union or origin is types.UnionType:
        return any(_fits(a, data) for a in typing.get_args(tp))
    return False
