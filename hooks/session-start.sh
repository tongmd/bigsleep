#!/bin/sh
[ "${SLOWMM_SESSION_HINT:-}" = 1 ] || exit 0
command -v slowmm >/dev/null 2>&1 || exit 0
if [ -f "${SLOWMM_WORKSPACE:-$HOME/.slowmm/workspace}/harness/AGENT.md" ]; then
    printf '%s\n' 'slowMM workspace detected. Use slowmm status or the active harness MCP resource when needed.'
fi
exit 0
