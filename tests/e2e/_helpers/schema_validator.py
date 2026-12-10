"""Pure-Python 3.12 stdlib JSON Schema Draft 2020-12 subset validator.

Supports the full Draft 2020-12 keyword surface required by FableExt's locked
schemas (``manifest.schema.json``, ``patch.schema.json``,
``load_order.schema.json``) with strict ``bool`` vs ``int`` separation,
RFC 6901 JSON Pointer ``$ref`` resolution (including sibling keywords and
cycle guards), ``unevaluatedProperties``, ``prefixItems``/``items``,
combinators (``allOf``/``anyOf``/``oneOf``/``not``/``if``-``then``-``else``),
and strict RFC 3339 ``date-time`` + ``uri`` format checks.
"""

from __future__ import annotations

import functools
import json
import math
import re
from dataclasses import dataclass
from datetime import datetime
from decimal import Decimal, DivisionByZero, InvalidOperation, Overflow
from typing import Any

_RFC3339_RE = re.compile(
    r"\A\d{4}-\d{2}-\d{2}[Tt]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:[Zz]|[+-]\d{2}:\d{2})\Z"
)
_URI_RE = re.compile(r"\A[A-Za-z][A-Za-z0-9+.-]*:[^\s]+\Z")


@functools.lru_cache(maxsize=256)
def _compile_ecma_regex(pattern: str) -> re.Pattern[str]:
    """Compile an ECMA-262 regex pattern anchoring unescaped ``^``/``$`` strictly to string boundaries."""
    out: list[str] = []
    n = len(pattern)
    i = 0
    in_class = False

    while i < n:
        ch = pattern[i]
        if ch == "\\":
            if i + 1 < n:
                out.append(pattern[i : i + 2])
                i += 2
            else:
                out.append(ch)
                i += 1
            continue

        if in_class:
            if ch == "]":
                in_class = False
            out.append(ch)
            i += 1
            continue

        if ch == "[":
            in_class = True
            out.append(ch)
            i += 1
            if i < n and pattern[i] == "^":
                out.append("^")
                i += 1
            if i < n and pattern[i] == "]":
                out.append("]")
                i += 1
            continue

        if ch == "^":
            out.append(r"\A")
        elif ch == "$":
            out.append(r"\Z")
        else:
            out.append(ch)
        i += 1

    return re.compile("".join(out))


@dataclass(frozen=True)
class SchemaError:
    """Single structured validation error at a JSON Pointer-like instance path."""

    path: str
    message: str

    def __str__(self) -> str:
        return f"{self.path}: {self.message}"


class ValidationError(ValueError):
    """Exception raised when a single schema validation check fails."""

    def __init__(self, path: str, message: str) -> None:
        self.path = path
        self.message = message
        super().__init__(f"{path}: {message}")


def is_valid_rfc3339(value: str) -> bool:
    """Return True iff ``value`` is a strict RFC 3339 date-time with timezone."""
    if not _RFC3339_RE.match(value):
        return False
    # Check timezone offset bounds (±23:59) before parsing
    if value[-1] not in ("Z", "z"):
        tz_part = value[-6:]
        tz_h = int(tz_part[1:3])
        tz_m = int(tz_part[4:6])
        if tz_h > 23 or tz_m > 59:
            return False
    try:
        parsed = datetime.fromisoformat(value.upper())
    except ValueError:
        return False
    return parsed.tzinfo is not None


def is_valid_uri(value: str) -> bool:
    """Return True iff ``value`` looks like a valid URI with scheme and no whitespace."""
    return bool(_URI_RE.match(value))


def _is_integer(value: Any) -> bool:
    if isinstance(value, bool):
        return False
    if isinstance(value, int):
        return True
    return isinstance(value, float) and math.isfinite(value) and value.is_integer()


def _is_number(value: Any) -> bool:
    if isinstance(value, bool):
        return False
    if isinstance(value, int):
        return True
    return isinstance(value, float) and math.isfinite(value)


def _matches_type(value: Any, expected: str) -> bool:
    if expected == "null":
        return value is None
    if expected == "boolean":
        return isinstance(value, bool)
    if expected == "integer":
        return _is_integer(value)
    if expected == "number":
        return _is_number(value)
    if expected == "string":
        return isinstance(value, str)
    if expected == "array":
        return isinstance(value, list)
    if expected == "object":
        return isinstance(value, dict)
    return False


def _type_tagged_key(value: Any) -> Any:
    """Build a hashable, type-aware canonical representation (so True != 1, False != 0)."""
    if value is None:
        return ("null", None)
    if isinstance(value, bool):
        return ("bool", value)
    if isinstance(value, int):
        return ("num", value)
    if isinstance(value, float):
        if math.isfinite(value) and value.is_integer():
            return ("num", int(value))
        return ("num", value)
    if isinstance(value, str):
        return ("str", value)
    if isinstance(value, list):
        return ("arr", tuple(_type_tagged_key(item) for item in value))
    if isinstance(value, dict):
        return (
            "obj",
            tuple(sorted((str(k), _type_tagged_key(v)) for k, v in value.items())),
        )
    return ("other", repr(value))


def _json_equal(a: Any, b: Any) -> bool:
    return bool(_type_tagged_key(a) == _type_tagged_key(b))


def resolve_pointer(root: dict[str, Any], pointer: str) -> Any:
    """Resolve an RFC 6901 local JSON Pointer (``#/...``) inside ``root``."""
    if pointer in ("#", ""):
        return root
    if not pointer.startswith("#/"):
        msg = f"Unsupported non-local or malformed JSON Pointer: {pointer!r}"
        raise KeyError(msg)
    current: Any = root
    for raw_token in pointer[2:].split("/"):
        token = raw_token.replace("~1", "/").replace("~0", "~")
        if isinstance(current, dict):
            if token not in current:
                msg = f"JSON Pointer segment {token!r} not found in {pointer!r}"
                raise KeyError(msg)
            current = current[token]
        elif isinstance(current, list):
            try:
                idx = int(token)
            except ValueError as exc:
                msg = f"Non-integer array index {token!r} in {pointer!r}"
                raise KeyError(msg) from exc
            if idx < 0 or idx >= len(current):
                msg = f"Array index {idx} out of range in {pointer!r}"
                raise KeyError(msg)
            current = current[idx]
        else:
            msg = f"Cannot traverse into scalar at {token!r} in {pointer!r}"
            raise KeyError(msg)
    return current


def resolve_schema_property(
    schema: dict[str, Any],
    prop_name: str,
    *,
    root: dict[str, Any] | None = None,
    _visited_ids: frozenset[int] = frozenset(),
    _visited_refs: frozenset[str] = frozenset(),
    _depth: int = 0,
) -> dict[str, Any] | None:
    """Resolve a top-level property schema (following local ``$ref`` and ``allOf``)."""
    if _depth > 64 or id(schema) in _visited_ids:
        return None
    doc_root = root if root is not None else schema
    seen_ids = set(_visited_ids)
    seen_ids.add(id(schema))
    seen_refs = set(_visited_refs)

    def _deref(node: Any) -> dict[str, Any] | None:
        local_refs = set(seen_refs)
        while isinstance(node, dict) and "$ref" in node:
            ref = node["$ref"]
            if not isinstance(ref, str) or ref in local_refs:
                return None
            local_refs.add(ref)
            try:
                target = resolve_pointer(doc_root, ref)
            except KeyError:
                return None
            if not isinstance(target, dict) or id(target) in seen_ids:
                return None
            seen_ids.add(id(target))
            # Merge siblings over target
            merged = dict(target)
            for k, v in node.items():
                if k != "$ref":
                    merged[k] = v
            node = merged
        seen_refs.update(local_refs)
        return node if isinstance(node, dict) else None

    resolved = _deref(schema)
    if resolved is None:
        return None
    props = resolved.get("properties")
    if isinstance(props, dict) and prop_name in props:
        return _deref(props[prop_name])
    all_of = resolved.get("allOf")
    if isinstance(all_of, list):
        next_ids = frozenset(seen_ids)
        next_refs = frozenset(seen_refs)
        for branch in all_of:
            if isinstance(branch, dict):
                found = resolve_schema_property(
                    branch,
                    prop_name,
                    root=doc_root,
                    _visited_ids=next_ids,
                    _visited_refs=next_refs,
                    _depth=_depth + 1,
                )
                if found is not None:
                    return found
    return None


def _is_decimal_multiple(instance: float, divisor: float) -> bool:
    """Exact ``multipleOf`` check via ``Decimal`` mantissa/exponent arithmetic (overflow-safe)."""
    if isinstance(instance, bool) or isinstance(divisor, bool) or divisor <= 0:
        return False
    if isinstance(instance, int) and isinstance(divisor, int):
        return instance % divisor == 0
    try:
        dec_inst = Decimal(instance) if isinstance(instance, int) else Decimal(str(instance))
        dec_div = Decimal(divisor) if isinstance(divisor, int) else Decimal(str(divisor))
        if not dec_inst.is_finite() or not dec_div.is_finite() or dec_div <= 0:
            return False
        if dec_inst == 0:
            return True
        ta = dec_inst.as_tuple()
        tb = dec_div.as_tuple()
        if not isinstance(ta.exponent, int) or not isinstance(tb.exponent, int):
            return False
        int_a = int("".join(str(d) for d in ta.digits))
        int_b = int("".join(str(d) for d in tb.digits))
        if int_b == 0:
            return False
        exp_diff = ta.exponent - tb.exponent
        if exp_diff >= 0:
            return ((int_a % int_b) * pow(10, exp_diff, int_b)) % int_b == 0
        scale = -exp_diff
        # Quick bound: int_b * 10**scale has at least scale + 1 digits
        if len(ta.digits) <= scale:
            return False
        return int_a % (int_b * (10**scale)) == 0
    except (InvalidOperation, DivisionByZero, Overflow, ValueError):
        return False


def _validate_node(
    instance: Any,
    schema: dict[str, Any] | bool,
    root: dict[str, Any],
    path: str,
    *,
    check_formats: bool,
    active_refs: frozenset[tuple[str, str]],
    depth: int,
) -> tuple[list[SchemaError], set[str]]:
    """Validate ``instance`` against ``schema`` returning ``(errors, evaluated_obj_keys)``."""
    if depth > 64:
        return ([SchemaError(path, "Maximum schema recursion depth exceeded")], set())

    if isinstance(schema, bool):
        if schema:
            return ([], set())
        return ([SchemaError(path, "Schema is boolean false; no value is allowed")], set())

    errors: list[SchemaError] = []
    evaluated_keys: set[str] = set()

    # 1. $ref (Draft 2020-12: sibling keywords are ALSO evaluated!)
    ref = schema.get("$ref")
    if isinstance(ref, str):
        ref_key = (path, ref)
        if ref_key in active_refs:
            errors.append(SchemaError(path, f"Circular $ref cycle detected for {ref!r}"))
            return (errors, evaluated_keys)
        try:
            target = resolve_pointer(root, ref)
        except KeyError as exc:
            errors.append(SchemaError(path, f"Unresolved $ref {ref!r}: {exc}"))
            return (errors, evaluated_keys)
        if not isinstance(target, (dict, bool)):
            errors.append(SchemaError(path, f"$ref {ref!r} did not resolve to a schema"))
            return (errors, evaluated_keys)
        ref_errs, ref_eval = _validate_node(
            instance,
            target,
            root,
            path,
            check_formats=check_formats,
            active_refs=active_refs | {ref_key},
            depth=depth + 1,
        )
        errors.extend(ref_errs)
        evaluated_keys.update(ref_eval)

    # 2. type
    if "type" in schema:
        expected_types = schema["type"]
        if isinstance(expected_types, str):
            type_list = [expected_types]
        elif isinstance(expected_types, list):
            type_list = [t for t in expected_types if isinstance(t, str)]
        else:
            type_list = []
        if type_list and not any(_matches_type(instance, t) for t in type_list):
            errors.append(
                SchemaError(
                    path,
                    f"Expected type {type_list!r}, got {type(instance).__name__} ({instance!r})",
                )
            )

    # 3. const & enum (type-aware)
    if "const" in schema and not _json_equal(instance, schema["const"]):
        errors.append(
            SchemaError(path, f"Expected const {schema['const']!r}, got {instance!r}")
        )
    if (
        "enum" in schema
        and isinstance(schema["enum"], list)
        and not any(_json_equal(instance, opt) for opt in schema["enum"])
    ):
        errors.append(
            SchemaError(
                path, f"Value {instance!r} not in allowed enum {schema['enum']!r}"
            )
        )

    # 4. Combinators: allOf, anyOf, oneOf, not, if/then/else
    if "allOf" in schema and isinstance(schema["allOf"], list):
        for idx, sub in enumerate(schema["allOf"]):
            if isinstance(sub, (dict, bool)):
                sub_errs, sub_eval = _validate_node(
                    instance,
                    sub,
                    root,
                    path,
                    check_formats=check_formats,
                    active_refs=active_refs,
                    depth=depth + 1,
                )
                errors.extend(sub_errs)
                evaluated_keys.update(sub_eval)
            else:
                errors.append(SchemaError(path, f"allOf[{idx}] is not a valid schema"))

    if "anyOf" in schema and isinstance(schema["anyOf"], list):
        any_matched = False
        branch_details: list[str] = []
        for sub in schema["anyOf"]:
            if isinstance(sub, (dict, bool)):
                sub_errs, sub_eval = _validate_node(
                    instance,
                    sub,
                    root,
                    path,
                    check_formats=check_formats,
                    active_refs=active_refs,
                    depth=depth + 1,
                )
                if not sub_errs:
                    any_matched = True
                    evaluated_keys.update(sub_eval)
                else:
                    branch_details.append(str(sub_errs[0]))
        if not any_matched:
            errors.append(
                SchemaError(
                    path,
                    f"Value did not match any branch in anyOf ({'; '.join(branch_details[:3])})",
                )
            )

    if "oneOf" in schema and isinstance(schema["oneOf"], list):
        matched_branches = 0
        matched_eval: set[str] = set()
        for sub in schema["oneOf"]:
            if isinstance(sub, (dict, bool)):
                sub_errs, sub_eval = _validate_node(
                    instance,
                    sub,
                    root,
                    path,
                    check_formats=check_formats,
                    active_refs=active_refs,
                    depth=depth + 1,
                )
                if not sub_errs:
                    matched_branches += 1
                    matched_eval.update(sub_eval)
        if matched_branches == 1:
            evaluated_keys.update(matched_eval)
        else:
            errors.append(
                SchemaError(
                    path,
                    f"Value matched {matched_branches} branches in oneOf (expected exactly 1)",
                )
            )

    if "not" in schema and isinstance(schema["not"], (dict, bool)):
        not_errs, _ = _validate_node(
            instance,
            schema["not"],
            root,
            path,
            check_formats=check_formats,
            active_refs=active_refs,
            depth=depth + 1,
        )
        if not not_errs:
            errors.append(SchemaError(path, f"Value must NOT match negated schema: {instance!r}"))

    if "if" in schema and isinstance(schema["if"], (dict, bool)):
        if_errs, if_eval = _validate_node(
            instance,
            schema["if"],
            root,
            path,
            check_formats=check_formats,
            active_refs=active_refs,
            depth=depth + 1,
        )
        if not if_errs:
            evaluated_keys.update(if_eval)
            if "then" in schema and isinstance(schema["then"], (dict, bool)):
                then_errs, then_eval = _validate_node(
                    instance,
                    schema["then"],
                    root,
                    path,
                    check_formats=check_formats,
                    active_refs=active_refs,
                    depth=depth + 1,
                )
                errors.extend(then_errs)
                evaluated_keys.update(then_eval)
        elif "else" in schema and isinstance(schema["else"], (dict, bool)):
            else_errs, else_eval = _validate_node(
                instance,
                schema["else"],
                root,
                path,
                check_formats=check_formats,
                active_refs=active_refs,
                depth=depth + 1,
            )
            errors.extend(else_errs)
            evaluated_keys.update(else_eval)

    # 5. Numeric keywords (compare directly to avoid OverflowError on huge ints)
    if _is_number(instance):
        if "minimum" in schema and _is_number(schema["minimum"]) and instance < schema["minimum"]:
            errors.append(
                SchemaError(path, f"Value {instance!r} < minimum {schema['minimum']!r}")
            )
        if "maximum" in schema and _is_number(schema["maximum"]) and instance > schema["maximum"]:
            errors.append(
                SchemaError(path, f"Value {instance!r} > maximum {schema['maximum']!r}")
            )
        if (
            "exclusiveMinimum" in schema
            and _is_number(schema["exclusiveMinimum"])
            and instance <= schema["exclusiveMinimum"]
        ):
            errors.append(
                SchemaError(
                    path,
                    f"Value {instance!r} <= exclusiveMinimum {schema['exclusiveMinimum']!r}",
                )
            )
        if (
            "exclusiveMaximum" in schema
            and _is_number(schema["exclusiveMaximum"])
            and instance >= schema["exclusiveMaximum"]
        ):
            errors.append(
                SchemaError(
                    path,
                    f"Value {instance!r} >= exclusiveMaximum {schema['exclusiveMaximum']!r}",
                )
            )
        if "multipleOf" in schema and _is_number(schema["multipleOf"]):
            divisor = schema["multipleOf"]
            if divisor > 0 and not _is_decimal_multiple(instance, divisor):
                errors.append(
                    SchemaError(
                        path, f"Value {instance!r} is not a multiple of {divisor!r}"
                    )
                )

    # 6. String keywords & formats
    if isinstance(instance, str):
        if "minLength" in schema and _is_integer(schema["minLength"]) and len(instance) < schema["minLength"]:
            errors.append(
                SchemaError(
                    path,
                    f"String length {len(instance)} < minLength {schema['minLength']}",
                )
            )
        if "maxLength" in schema and _is_integer(schema["maxLength"]) and len(instance) > schema["maxLength"]:
            errors.append(
                SchemaError(
                    path,
                    f"String length {len(instance)} > maxLength {schema['maxLength']}",
                )
            )
        if "pattern" in schema and isinstance(schema["pattern"], str):
            try:
                compiled_pat = _compile_ecma_regex(schema["pattern"])
            except re.error as exc:
                errors.append(SchemaError(path, f"Invalid regex pattern {schema['pattern']!r}: {exc}"))
            else:
                if compiled_pat.search(instance) is None:
                    errors.append(
                        SchemaError(
                            path,
                            f"String {instance!r} does not match pattern {schema['pattern']!r}",
                        )
                    )
        if check_formats and "format" in schema and isinstance(schema["format"], str):
            fmt = schema["format"]
            if fmt == "date-time" and not is_valid_rfc3339(instance):
                errors.append(
                    SchemaError(path, f"String {instance!r} is not a valid RFC 3339 date-time")
                )
            elif fmt == "uri" and not is_valid_uri(instance):
                errors.append(
                    SchemaError(path, f"String {instance!r} is not a valid URI")
                )

    # 7. Array keywords
    if isinstance(instance, list):
        if "minItems" in schema and _is_integer(schema["minItems"]) and len(instance) < schema["minItems"]:
            errors.append(
                SchemaError(
                    path, f"Array length {len(instance)} < minItems {schema['minItems']}"
                )
            )
        if "maxItems" in schema and _is_integer(schema["maxItems"]) and len(instance) > schema["maxItems"]:
            errors.append(
                SchemaError(
                    path, f"Array length {len(instance)} > maxItems {schema['maxItems']}"
                )
            )
        if schema.get("uniqueItems") is True:
            seen_items: set[Any] = set()
            for idx, item in enumerate(instance):
                key = _type_tagged_key(item)
                if key in seen_items:
                    errors.append(
                        SchemaError(
                            f"{path}[{idx}]",
                            f"Duplicate item {item!r} violates uniqueItems",
                        )
                    )
                else:
                    seen_items.add(key)

        prefix_len = 0
        if "prefixItems" in schema and isinstance(schema["prefixItems"], list):
            prefix_schemas = schema["prefixItems"]
            prefix_len = len(prefix_schemas)
            for idx, sub in enumerate(prefix_schemas):
                if idx >= len(instance):
                    break
                if isinstance(sub, (dict, bool)):
                    sub_errs, _ = _validate_node(
                        instance[idx],
                        sub,
                        root,
                        f"{path}[{idx}]",
                        check_formats=check_formats,
                        active_refs=active_refs,
                        depth=depth + 1,
                    )
                    errors.extend(sub_errs)

        if "items" in schema and isinstance(schema["items"], (dict, bool)):
            item_schema = schema["items"]
            for idx in range(prefix_len, len(instance)):
                sub_errs, _ = _validate_node(
                    instance[idx],
                    item_schema,
                    root,
                    f"{path}[{idx}]",
                    check_formats=check_formats,
                    active_refs=active_refs,
                    depth=depth + 1,
                )
                errors.extend(sub_errs)

        if "contains" in schema and isinstance(schema["contains"], (dict, bool)):
            contains_schema = schema["contains"]
            matches = 0
            for idx, item in enumerate(instance):
                sub_errs, _ = _validate_node(
                    item,
                    contains_schema,
                    root,
                    f"{path}[{idx}]",
                    check_formats=check_formats,
                    active_refs=active_refs,
                    depth=depth + 1,
                )
                if not sub_errs:
                    matches += 1
            min_contains = schema.get("minContains", 1)
            if _is_integer(min_contains) and matches < min_contains:
                errors.append(
                    SchemaError(
                        path,
                        f"Array matched 'contains' {matches} time(s), expected >= {min_contains}",
                    )
                )
            max_contains = schema.get("maxContains")
            if max_contains is not None and _is_integer(max_contains) and matches > max_contains:
                errors.append(
                    SchemaError(
                        path,
                        f"Array matched 'contains' {matches} time(s), expected <= {max_contains}",
                    )
                )

    # 8. Object keywords
    if isinstance(instance, dict):
        if "minProperties" in schema and _is_integer(schema["minProperties"]) and len(instance) < schema["minProperties"]:
            errors.append(
                SchemaError(
                    path,
                    f"Object has {len(instance)} properties < minProperties {schema['minProperties']}",
                )
            )
        if "maxProperties" in schema and _is_integer(schema["maxProperties"]) and len(instance) > schema["maxProperties"]:
            errors.append(
                SchemaError(
                    path,
                    f"Object has {len(instance)} properties > maxProperties {schema['maxProperties']}",
                )
            )
        if "required" in schema and isinstance(schema["required"], list):
            for req_key in schema["required"]:
                if isinstance(req_key, str) and req_key not in instance:
                    errors.append(
                        SchemaError(path, f"Missing required property {req_key!r}")
                    )

        if "propertyNames" in schema and isinstance(schema["propertyNames"], (dict, bool)):
            pname_schema = schema["propertyNames"]
            for key in instance:
                sub_errs, _ = _validate_node(
                    key,
                    pname_schema,
                    root,
                    f"{path}.{key}",
                    check_formats=check_formats,
                    active_refs=active_refs,
                    depth=depth + 1,
                )
                errors.extend(sub_errs)

        local_matched: set[str] = set()
        props = schema.get("properties")
        if isinstance(props, dict):
            for key, prop_schema in props.items():
                if key in instance and isinstance(prop_schema, (dict, bool)):
                    local_matched.add(key)
                    evaluated_keys.add(key)
                    sub_errs, _ = _validate_node(
                        instance[key],
                        prop_schema,
                        root,
                        f"{path}.{key}",
                        check_formats=check_formats,
                        active_refs=active_refs,
                        depth=depth + 1,
                    )
                    errors.extend(sub_errs)

        pat_props = schema.get("patternProperties")
        if isinstance(pat_props, dict):
            for pattern_str, pat_schema in pat_props.items():
                if not isinstance(pat_schema, (dict, bool)):
                    continue
                try:
                    compiled_pp = _compile_ecma_regex(pattern_str)
                except re.error as exc:
                    errors.append(
                        SchemaError(
                            path, f"Invalid patternProperties regex {pattern_str!r}: {exc}"
                        )
                    )
                    continue
                for key, val in instance.items():
                    if compiled_pp.search(key) is not None:
                        local_matched.add(key)
                        evaluated_keys.add(key)
                        sub_errs, _ = _validate_node(
                            val,
                            pat_schema,
                            root,
                            f"{path}.{key}",
                            check_formats=check_formats,
                            active_refs=active_refs,
                            depth=depth + 1,
                        )
                        errors.extend(sub_errs)

        if "additionalProperties" in schema and isinstance(
            schema["additionalProperties"], (dict, bool)
        ):
            addl = schema["additionalProperties"]
            for key, val in instance.items():
                if key in local_matched:
                    continue
                if addl is False:
                    errors.append(
                        SchemaError(
                            f"{path}.{key}",
                            f"Additional property {key!r} is not allowed",
                        )
                    )
                elif addl is True:
                    evaluated_keys.add(key)
                else:
                    evaluated_keys.add(key)
                    sub_errs, _ = _validate_node(
                        val,
                        addl,
                        root,
                        f"{path}.{key}",
                        check_formats=check_formats,
                        active_refs=active_refs,
                        depth=depth + 1,
                    )
                    errors.extend(sub_errs)

        dep_req = schema.get("dependentRequired")
        if isinstance(dep_req, dict):
            for trigger_key, req_list in dep_req.items():
                if trigger_key in instance and isinstance(req_list, list):
                    for needed in req_list:
                        if isinstance(needed, str) and needed not in instance:
                            errors.append(
                                SchemaError(
                                    path,
                                    f"Property {trigger_key!r} requires {needed!r}",
                                )
                            )

        dep_schemas = schema.get("dependentSchemas")
        if isinstance(dep_schemas, dict):
            for trigger_key, dep_schema in dep_schemas.items():
                if trigger_key in instance and isinstance(dep_schema, (dict, bool)):
                    sub_errs, sub_eval = _validate_node(
                        instance,
                        dep_schema,
                        root,
                        path,
                        check_formats=check_formats,
                        active_refs=active_refs,
                        depth=depth + 1,
                    )
                    errors.extend(sub_errs)
                    evaluated_keys.update(sub_eval)

        if "unevaluatedProperties" in schema and isinstance(
            schema["unevaluatedProperties"], (dict, bool)
        ):
            uneval = schema["unevaluatedProperties"]
            for key, val in instance.items():
                if key in evaluated_keys:
                    continue
                if uneval is False:
                    errors.append(
                        SchemaError(
                            f"{path}.{key}",
                            f"Unevaluated property {key!r} is not allowed",
                        )
                    )
                elif uneval is True:
                    evaluated_keys.add(key)
                else:
                    evaluated_keys.add(key)
                    sub_errs, _ = _validate_node(
                        val,
                        uneval,
                        root,
                        f"{path}.{key}",
                        check_formats=check_formats,
                        active_refs=active_refs,
                        depth=depth + 1,
                    )
                    errors.extend(sub_errs)

    return (errors, evaluated_keys)


def validate(
    instance: Any,
    schema: dict[str, Any] | bool,
    *,
    check_formats: bool = True,
) -> list[SchemaError]:
    """Validate ``instance`` against Draft 2020-12 ``schema``; empty list means valid."""
    root = schema if isinstance(schema, dict) else {}
    errors, _ = _validate_node(
        instance,
        schema,
        root,
        "$",
        check_formats=check_formats,
        active_refs=frozenset(),
        depth=0,
    )
    return errors


def validate_schema(
    instance: Any,
    schema: dict[str, Any] | bool,
    *,
    check_formats: bool = True,
) -> list[str]:
    """Return formatted validation error strings (empty list means valid)."""
    return [str(err) for err in validate(instance, schema, check_formats=check_formats)]


def assert_valid(
    instance: Any,
    schema: dict[str, Any] | bool,
    context: str = "",
    *,
    check_formats: bool = True,
) -> None:
    """Assert ``instance`` satisfies ``schema``, raising ``AssertionError`` on failure."""
    errors = validate(instance, schema, check_formats=check_formats)
    if errors:
        prefix = f"[{context}] " if context else ""
        details = "\n  - ".join(str(err) for err in errors)
        payload = json.dumps(instance, indent=2, default=str)[:800]
        msg = f"{prefix}Schema validation failed ({len(errors)} error(s)):\n  - {details}\nPayload:\n{payload}"
        raise AssertionError(msg)


def assert_invalid(
    instance: Any,
    schema: dict[str, Any] | bool,
    context: str = "",
    *,
    check_formats: bool = True,
) -> list[SchemaError]:
    """Assert ``instance`` is rejected by ``schema`` and return the validation errors."""
    errors = validate(instance, schema, check_formats=check_formats)
    if not errors:
        prefix = f"[{context}] " if context else ""
        payload = json.dumps(instance, indent=2, default=str)[:800]
        msg = f"{prefix}Expected schema validation to FAIL, but payload was accepted:\n{payload}"
        raise AssertionError(msg)
    return errors


assert_valid_schema = assert_valid
assert_invalid_schema = assert_invalid


def collect_local_refs(schema: Any) -> list[str]:
    """Collect every local ``$ref`` string present anywhere inside a JSON Schema."""
    refs: list[str] = []
    if isinstance(schema, dict):
        ref = schema.get("$ref")
        if isinstance(ref, str) and ref.startswith("#"):
            refs.append(ref)
        for val in schema.values():
            refs.extend(collect_local_refs(val))
    elif isinstance(schema, list):
        for item in schema:
            refs.extend(collect_local_refs(item))
    return refs
