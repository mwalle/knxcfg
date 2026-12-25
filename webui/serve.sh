#!/bin/sh
# Serve the knxcfg web UI for a project: websocketd serves www/ and starts
# one `knxcfg rpc` per browser connection (docs/webui.md).
#
#   webui/serve.sh [project-dir] [-- extra knxcfg rpc options]
#
# Environment: PORT (8080), ADDRESS (127.0.0.1; only this host can
# connect), KNXCFG (the knxcfg binary, default from PATH),
# KNXCFG_INTERFACE (default bus interface, e.g. 192.168.1.10).
set -eu

here=$(cd "$(dirname "$0")" && pwd)
project=$(cd "${1:-.}" && pwd)
[ $# -gt 0 ] && shift
[ "${1:-}" = "--" ] && shift

if [ ! -f "$project/knx.yaml" ]; then
	echo "serve.sh: $project is not a knxcfg project (no knx.yaml)" >&2
	exit 1
fi
if ! command -v websocketd >/dev/null 2>&1; then
	echo "serve.sh: websocketd not found (apt install websocketd)" >&2
	exit 1
fi
knxcfg=${KNXCFG:-knxcfg}
if ! command -v "$knxcfg" >/dev/null 2>&1; then
	echo "serve.sh: $knxcfg not found; set KNXCFG to the binary" >&2
	exit 1
fi

set -- "$knxcfg" -C "$project" rpc ${KNXCFG_INTERFACE:+--interface "$KNXCFG_INTERFACE"} "$@"
echo "knxcfg web UI for $project on http://${ADDRESS:-127.0.0.1}:${PORT:-8080}/" >&2
exec websocketd \
	--address="${ADDRESS:-127.0.0.1}" \
	--port="${PORT:-8080}" \
	--staticdir="$here/www" \
	--origin=same \
	--loglevel=error \
	"$@"
