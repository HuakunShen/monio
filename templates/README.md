# Templates

Starting points a third-party app copies. A template links monio products and copies only small glue
files (start, permission status, flow, ownership, consumers). It never copies capture, permission, protocol
or codec source: those stay in the monio products. Each template has its own `Package.swift` and is proven
from an empty directory by a script.

| Template | What it is | Proof |
|---|---|---|
| [`screenshot/`](screenshot/README.md) | Private host, region pick, cropped image to the app, then an annotation view and a headless digest | `screenshot/scripts/empty-dir-run.sh`, evidence in `screenshot/EVIDENCE.md` |
