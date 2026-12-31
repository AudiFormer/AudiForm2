# SPDX-License-Identifier: GPL-3.0-or-later
"""Names the functions in a crash report's stack.

    python scripts/crash_lookup.py audiform2.map report.txt

The .map must be the one made with that very build (target/release/
audiform2.map; kept beside each test build)."""
import bisect, re, sys

base, funcs = 0, []
for line in open(sys.argv[1], encoding="utf-8", errors="replace"):
    m = re.match(r"\s*Preferred load address is ([0-9a-f]+)", line)
    if m:
        base = int(m[1], 16)
    m = re.match(r"\s*[0-9a-f]{4}:[0-9a-f]{8}\s+(\S+)\s+([0-9a-f]{16})\s", line)
    if m:
        funcs.append((int(m[2], 16) - base, m[1]))
funcs.sort()
starts = [f[0] for f in funcs]
for line in open(sys.argv[2], encoding="utf-8", errors="replace"):
    line = line.rstrip("\n")
    m = re.search(r"audiform2[^+\s]*\.exe\+0x([0-9a-f]+)", line, re.I)
    if m and funcs:
        at = int(m[1], 16)
        k = bisect.bisect_right(starts, at) - 1
        if k >= 0:
            line += f"   {funcs[k][1]} +{at - starts[k]:#x}"
    print(line)
