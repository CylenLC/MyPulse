#!/usr/bin/env python3
"""Cross-language validation of the MyPulse Work Event Protocol v1 fixtures.

Standard library only: reads schemas/v1/activity-event.schema.json and every
fixture in schemas/v1/examples/*.json, then checks the fixtures against the
JSON Schema subset used by the exported schemas (required fields, const,
basic types, enum membership, additionalProperties).

Usage: python3 tests/cross_language/validate_samples.py [schemas_dir]
Exit code 0 = all fixtures valid.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

TYPES = {
    "string": str,
    "integer": int,
    "number": (int, float),
    "boolean": bool,
    "array": list,
    "object": dict,
    "null": type(None),
}


def type_ok(value, schema_type) -> bool:
    if isinstance(schema_type, list):
        return any(type_ok(value, t) for t in schema_type)
    py = TYPES.get(schema_type)
    if py is None:
        return True
    if schema_type == "integer" and isinstance(value, bool):
        return False
    if schema_type == "number" and isinstance(value, bool):
        return False
    return isinstance(value, py)


def resolve(node, root):
    while isinstance(node, dict) and "$ref" in node:
        ref = node["$ref"]
        if not ref.startswith("#/definitions/"):
            raise ValueError(f"unsupported ref {ref}")
        node = root["definitions"][ref[len("#/definitions/"):]]
    return node


def validate(value, schema, root, path="$"):
    """Validate using the subset of draft-07 emitted by export-schemas."""
    errors = []
    schema = resolve(schema, root)
    if "const" in schema and value != schema["const"]:
        errors.append(f"{path}: expected const {schema['const']!r}, got {value!r}")
    if "enum" in schema and value not in schema["enum"]:
        errors.append(f"{path}: {value!r} not in enum {schema['enum']}")
    if "type" in schema and not type_ok(value, schema["type"]):
        errors.append(f"{path}: expected type {schema['type']}, got {type(value).__name__}")
        return errors
    if isinstance(value, dict):
        props = schema.get("properties", {})
        for req in schema.get("required", []):
            if req not in value:
                errors.append(f"{path}: missing required property {req!r}")
        if schema.get("additionalProperties") is False:
            for key in value:
                if key not in props:
                    errors.append(f"{path}: unexpected property {key!r}")
        for key, sub in value.items():
            if key in props:
                errors.extend(validate(sub, props[key], root, f"{path}.{key}"))
    elif isinstance(value, list) and "items" in schema:
        for i, item in enumerate(value):
            errors.extend(validate(item, schema["items"], root, f"{path}[{i}]"))
    if "oneOf" in schema:
        matches = [branch for branch in schema["oneOf"] if not validate(value, branch, root, path)]
        if len(matches) != 1:
            errors.append(f"{path}: value must match exactly one oneOf branch (matched {len(matches)})")
    return errors


def main() -> int:
    root_dir = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parents[2] / "schemas" / "v1"
    combined = json.loads((root_dir / "activity-event.schema.json").read_text())
    examples = sorted((root_dir / "examples").glob("*.json"))
    if not examples:
        print(f"no example fixtures found under {root_dir / 'examples'}")
        return 1
    failures = 0
    event_types = set()
    for path in examples:
        data = json.loads(path.read_text())
        event_types.add(data.get("event_type"))
        errors = validate(data, combined, combined)
        # Also validate against the dedicated per-event schema.
        per_event = json.loads((root_dir / "events" / f"{path.stem}.schema.json").read_text())
        errors.extend(validate(data, per_event, per_event))
        if errors:
            failures += 1
            print(f"FAIL {path.name}")
            for err in errors:
                print(f"  - {err}")
        else:
            print(f"ok   {path.name} ({data.get('event_type')})")
    branch_types = {
        b["properties"]["event_type"]["const"]
        for b in combined["oneOf"]
    }
    if event_types != branch_types:
        print(f"missing fixtures for: {sorted(branch_types - event_types)}")
        failures += 1
    print(f"\n{len(examples)} fixtures, {len(branch_types)} schema branches, {failures} failure(s)")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
