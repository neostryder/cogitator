"""Check the figure descriptions the read endpoint returns against rubric.json.

Each figure in figures/ goes to /v1/cogitator/read as a figure region with the caption as context. The description passes
when every group of words in the rubric has at least one word in it (case-insensitive), so a description that names the
kind of figure, its subject, and some value or label from it passes and one that talks about something else does not.

Usage: python check_descriptions.py --key-file path/to/infer.key [--url http://127.0.0.1:8470] [--effort balanced]
The key file holds a bearer key for the gateway. COGITATOR_KEY_FILE supplies its path when --key-file is omitted.
"""

import argparse
import base64
import json
import os
import pathlib
import urllib.request

here = pathlib.Path(__file__).parent
ap = argparse.ArgumentParser()
ap.add_argument("--url", default="http://127.0.0.1:8470")
key_file = os.environ.get("COGITATOR_KEY_FILE") or None
ap.add_argument("--key-file", default=key_file, required=key_file is None, help="Path to the gateway key file. The default comes from COGITATOR_KEY_FILE.")
ap.add_argument("--effort", default="balanced")
args = ap.parse_args()

key = pathlib.Path(args.key_file).read_text(encoding="utf-8").strip()
rubric = json.loads((here / "rubric.json").read_text(encoding="utf-8"))
regions = []
for name, spec in rubric.items():
    data = base64.b64encode((here / "figures" / name).read_bytes()).decode()
    regions.append({"id": name, "kind": "figure", "image": f"data:image/png;base64,{data}", "context": spec["context"]})
req = urllib.request.Request(
    args.url + "/v1/cogitator/read",
    data=json.dumps({"effort": args.effort, "regions": regions}).encode(),
    headers={"Content-Type": "application/json"},
)
req.add_unredirected_header("Authorization", f"Bearer {key}")
with urllib.request.urlopen(req, timeout=1800) as resp:
    reply = json.load(resp)

passed = 0
for region in reply["regions"]:
    description = (region.get("description") or "").lower()
    groups = rubric[region["id"]]["any_of"]
    hits = [any(w in description for w in group) for group in groups]
    ok = all(hits)
    passed += ok
    print(f"{region['id']}: {'PASS' if ok else 'FAIL'} groups {sum(hits)}/{len(groups)}, confidence {region['confidence']}")
    print(f"  text: {region['text'][:160]!r}")
    print(f"  description: {description[:300]!r}")
    for note in region.get("notes", []):
        print(f"  note: {note}")
print(f"{passed}/{len(reply['regions'])} figures described well")
