# Scripts

## Building profiles

`profile-build.sh <id>` builds `monio-host` for a distribution profile in `native/profiles/<id>.toml`
(`--no-default-features --features <cargo_features>`, its own target dir per profile). It prints the
build dir, the size of the binary and the audio-symbol count.

Where artifacts go (first set wins):

1. `MONIO_BUILD_DIR=<dir>`: the user override. Profile target dir is `<dir>/monio-profile-<id>`.
2. `CARGO_TARGET_ROOT=<dir>`: used when `MONIO_BUILD_DIR` is unset.
3. Neither set: `native/.build-profiles/monio-profile-<id>` inside the repo. That path is git-ignored.

Put build output on the external disk (disk policy), for example:

    MONIO_BUILD_DIR=/Volumes/Portable2TB/build/monio-<lane> bash native/scripts/profile-build.sh cua

`profile-check.sh <id>` verifies built Swift products and bundles against the same profile file. It reads
`<root>/monio-swift` and the app bundle in `MONIO_APP_DIR` (default: the same build root), using the same
resolution as above.

R6 trim proof: `profile-check.sh cua` also scans the record, display and editor helpers and the cua release host for
forbidden markers, and `profile-check.sh studio` requires them present (`trim_*` keys in the profile files). Swift
products are read from `<root>/monio-swift/$MONIO_SWIFT_CONFIG` (default `debug`). `profile-check.sh cua --negative-control`
plants a marker in a copy and must fail. Details and limits: `native/EMBEDDING.md`, "Trim proof by artifact".

Evidence from one run (S01, 2026-12-18), recorded in `native/profile-evidence/build-results.txt`:
cua 1405744 bytes, 0 audio symbols; studio 1472528 bytes, 77 audio symbols. The dependency trees for
cua and studio are identical (`native/profile-evidence/*-deps.txt`): the `audio` feature only gates
in-tree code (`monio-native-core/audio = []`), so the audio-symbol count is the check that tells them apart.
