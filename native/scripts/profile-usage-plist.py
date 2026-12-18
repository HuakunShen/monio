#!/usr/bin/env python3
"""Print the Info.plist usage-description entries a profile allows: every `usage_<Key> = "text"` line of profiles/<id>.toml.
The app build scripts splice this in, so a profile that does not list camera/microphone can never ship those strings."""
import re, sys, os, json
from xml.sax.saxutils import escape
p = os.path.join(os.path.dirname(__file__), "..", "profiles", sys.argv[1] + ".toml")
for line in open(p):
    m = re.match(r'^usage_(\w+)\s*=\s*(".*")\s*(#.*)?$', line.strip())
    if m: print(f"<key>{m.group(1)}</key><string>{escape(json.loads(m.group(2)))}</string>")
