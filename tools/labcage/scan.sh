#!/bin/sh
# scan <host:port or URL> [nuclei args]: run Nuclei against one in-scope target through the egress proxy.
# The target must be listed in /etc/labcage/scope.txt (host:port per line). The proxy enforces the same list.
set -eu
[ $# -ge 1 ] || { echo "usage: scan <host:port|url> [nuclei args]" >&2; exit 2; }
target="$1"; shift
hp=$(printf '%s' "$target" | sed -E 's#^[a-zA-Z]+://##; s#/.*$##')
case "$hp" in *:*) ;; *) hp="$hp:80" ;; esac
if ! grep -qxF "$hp" /etc/labcage/scope.txt; then
  echo "scan: $hp is not in the scope file; ask the owner to add it" >&2
  exit 3
fi
case "$target" in *://*) url="$target" ;; *) url="http://$target" ;; esac
exec nuclei -duc -ni -t "$NUCLEI_TEMPLATES" -proxy "$HTTP_PROXY" -u "$url" -severity "${SEVERITY:-medium,high,critical}" -silent "$@"
