#!/usr/bin/env python3
"""Generates scenario 20_json_editing (script.txt, spec.json, session.json, fixture).

Run from anywhere: python3 scripts/e2e/make_json_editing.py
"""
import json
from pathlib import Path

root = Path(__file__).resolve().parent
scenario = root / "scenarios" / "20_json_editing"
scenario.mkdir(parents=True, exist_ok=True)

fixture = """{
  "name": "Zyplus",
  "tags": ["a", "b", "c"],
  "items": [
    {"id": 3, "label": "three", "ok": true},
    {"id": 1, "label": "one", "ok": false},
    {"id": 2, "label": "two", "ok": true}
  ],
  "big": 12345678901234567890
}
"""
(root / "fixtures" / "json_editing.json").write_text(fixture)

# (script lines, checks). The tree works on paths of entry/item positions.
script = []
checks = []


def step(lines, name, substr=None, absent=None, state=None):
    """Runs `lines`, then dumps the text and the state under `name`."""
    script.extend(lines)
    script.append("wait 150")
    script.append("dump {out}/%s.json" % name)
    script.append("state {out}/%s.txt" % name)
    if substr is not None:
        for s in [substr] if isinstance(substr, str) else substr:
            checks.append({"type": "file_contains", "path": "{out}/%s.json" % name, "substr": s})
    if absent is not None:
        for s in [absent] if isinstance(absent, str) else absent:
            checks.append({"type": "file_not_contains", "path": "{out}/%s.json" % name, "substr": s})
    if state:
        checks.append({"type": "state_equals", "file": "%s.txt" % name, "expected": state})


step(["json focus", "json expand-all"], "s00_open",
     state={"json_mode": "tree", "json_valid": "true", "json_can_undo": "false"})
step(["json toggle 2/0/2"], "s01_toggle_bool",
     substr='"label": "three",\n      "ok": false', state={"json_can_undo": "true"})
# Undo returns to the file exactly as it was opened (not re-formatted).
step(["json undo"], "s02_undo_toggle", substr='{"id": 3, "label": "three", "ok": true}',
     state={"json_can_redo": "true"})
step(["json select 1/0", "json delete"], "s03_delete_item",
     substr='"tags": [\n    "b",\n    "c"\n  ]', absent='"a"',
     state={"json_selection": ""})
step(["json undo"], "s04_undo_delete", substr='"tags": ["a", "b", "c"]')
step(["json redo"], "s05_redo_delete", substr='"tags": [\n    "b",\n    "c"\n  ]', absent='"a"')
step(["json select 0", "json copy", "json select 1", "json paste"], "s06_paste_into_list",
     substr='"c",\n    "Zyplus"\n  ]')
step(["json undo"], "s07_undo_paste", substr='"b",\n    "c"\n  ]', absent='"Zyplus"\n  ]')
step(["json select 2", "json insert object"], "s08_insert_object", substr='{}\n  ]')
step(["json undo"], "s09_undo_insert", absent='{}')
step(["json drop 0 3 after"], "s10_move_name_last",
     substr='"big": 12345678901234567890,\n  "name": "Zyplus"\n}')
step(["json sort 1 id asc"], "s11_sort_items",
     substr='{\n      "id": 1,\n      "label": "one",\n      "ok": false\n    },\n    {\n      "id": 2,')
step(["json select 0", "json convert object"], "s12_convert_list_to_object",
     substr='"tags": {\n    "0": "b",\n    "1": "c"\n  }')
step(["json select 1/2", "json duplicate"], "s13_duplicate",
     substr='"label": "three",\n      "ok": true\n    },\n    {\n      "id": 3,')
step(["json undo", "json select 1", "json extract"], "s14_extract",
     substr='[\n  {\n    "id": 1,', state={"json_valid": "true"})
step(["json undo"], "s15_undo_extract", substr='"name": "Zyplus"')
step(['json transform 1 jsonquery filter(.ok == true) | sort(.id, "desc") | pick(.id)',
      "json transform-apply"], "s16_transform",
     substr='"items": [\n    {\n      "id": 3\n    },\n    {\n      "id": 2\n    }\n  ]')
step(["json search zyplus"], "s17_search", state={"json_hits": "1"})
step(["json replace-all Zyx"], "s18_replace_all", substr='"name": "Zyx"', absent='"Zyplus"')
step(["json undo", "json undo"], "s19_undo_replace_and_transform",
     substr='"name": "Zyplus"')
step(["json sort-all-keys"], "s20_sort_keys", substr='{\n  "big": 12345678901234567890,\n  "items"')
step(["json undo", "json select 1", "json extract", "key cmd-e", "json sort-column 0"], "s22_table_sort",
     substr='[\n  {\n    "id": 1,',
     state={"json_mode": "table", "json_table_sort": "id:asc"})
step(["json sort-column 0"], "s23_table_sort_desc",
     substr='[\n  {\n    "id": 3,', state={"json_table_sort": "id:desc"})
script.append("quit")

(scenario / "script.txt").write_text("\n".join(script) + "\n")
spec = {
    "description": "JSON editor: undo/redo, copy/paste, insert, convert, move, sort, extract, transform, replace, table sort",
    "fixtures": [{"src": "json_editing.json", "dst": "json_editing.json"}],
    "checks": checks,
}
(scenario / "spec.json").write_text(json.dumps(spec, indent=2) + "\n")
session = {
    "roots": ["{ws}"],
    "default_folder": "{ws}",
    "tabs": [{"file_path": "{ws}/json_editing.json", "mode": "tree"}],
    "active_file_path": "{ws}/json_editing.json",
    "open_folders": ["{ws}"],
    "theme": "dark",
    "disabled_extensions": [],
}
(scenario / "session.json").write_text(json.dumps(session, indent=2) + "\n")
print("wrote", scenario)
