#!/bin/sh
[ "${BIGSLEEP_SESSION_HINT:-}" = 1 ] || exit 0
command -v bigsleep >/dev/null 2>&1 || exit 0
if [ -f "${BIGSLEEP_WORKSPACE:-$HOME/.bigsleep/workspace}/harness/AGENT.md" ]; then
    printf '%s\n' 'BigSleep workspace detected. Use bigsleep status or the active harness MCP resource when needed.'
fi
exit 0
