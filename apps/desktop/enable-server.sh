#!/bin/sh
# Wire the real muster-server into the desktop shell once crates/muster-server exists:
# declares the path dependency and makes `with-server` pull it (and the default feature set).
set -eu
cd "$(dirname "$0")"
[ -f ../../crates/muster-server/Cargo.toml ] || { echo "crates/muster-server does not exist yet" >&2; exit 1; }
grep -q '^# muster-server = ' Cargo.toml || { echo "already enabled"; exit 0; }
sed -i.bak \
  -e 's|^# muster-server = |muster-server = |' \
  -e 's|^with-server = \["dep:tokio"\]|with-server = ["dep:muster-server", "dep:tokio"]|' \
  -e 's|^default = \[\]|default = ["with-server"]|' Cargo.toml
rm -f Cargo.toml.bak
echo "muster-server enabled: with-server is now the default feature"
