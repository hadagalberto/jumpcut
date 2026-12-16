#!/usr/bin/env bash
# Verifies that tests/fixtures/FCPXMLv1_10.dtd is Apple's FCPXML 1.10 DTD,
# byte for byte, using the SHA-256 of the CommandPost copy at
# e0698cbd6ac0bc13cd8279e115ff05dec296f5a9. This check runs offline.
set -euo pipefail

fixture="crates/jumpcut-core/tests/fixtures/FCPXMLv1_10.dtd"
expected=32cbad28022f9a2033acdc25d0583b16d2e12745dc5efe4fa8f16e27aa59ff53
echo "$expected  $fixture" | sha256sum --check
