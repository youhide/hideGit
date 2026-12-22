#!/bin/sh
# Writes the licence of hideGit and, below it, that of the fonts inside the binary,
# which has to travel with every copy of them.
#
#   ./packaging/linux/copyright.sh FILE

set -eu

file=${1:?usage: copyright.sh FILE}
root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)

mkdir -p "$(dirname -- "$file")"
{
	cat "$root/LICENSE"
	printf '\n\nThe fonts inside the hidegit binary are under a licence of their own:\n\n'
	cat "$root/assets/fonts/LICENSE-DejaVu.txt"
} > "$file"
chmod 644 "$file"
