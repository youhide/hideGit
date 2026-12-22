#!/bin/sh
# Cuts DejaVu down to the fonts the Linux build carries for a machine that has none.
#
#   pip install fonttools
#   ./scripts/subset-fonts.sh        # -> assets/fonts/*.ttf, which are committed
#
# Latin with its accents, punctuation, arrows, the keys a shortcut is written with
# and the lines tables are drawn with. The name table stays whole: it holds the
# licence, which has to travel with every copy.

set -eu

version=2.37
sha256=fa9ca4d13871dd122f61258a80d01751d603b4d3ee14095d65453b4e846e17d7
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

archive=$work/dejavu.tar.bz2
curl --fail --location --silent --show-error --output "$archive" \
	"https://github.com/dejavu-fonts/dejavu-fonts/releases/download/version_2_37/dejavu-fonts-ttf-$version.tar.bz2"
echo "$sha256  $archive" | sha256sum --check --quiet
tar -xjf "$archive" -C "$work"
from=$work/dejavu-fonts-ttf-$version

out=$root/assets/fonts
mkdir -p "$out"
cp "$from/LICENSE" "$out/LICENSE-DejaVu.txt"

common=U+0020-007E,U+00A0-017F,U+0300-0304,U+0306-0308,U+030A-030C,U+0327,U+0328
common=$common,U+2010-2015,U+2018-201E,U+2020-2022,U+2026,U+2030,U+2039,U+203A,U+20AC
common=$common,U+2122,U+2190-2199,U+21A9,U+21C4,U+21E5,U+21E7,U+2212,U+2248,U+2260
common=$common,U+2264,U+2265,U+22EF,U+2303,U+2318,U+2325,U+232B,U+240D,U+2713,U+FFFD

for font in DejaVuSans DejaVuSans-Bold DejaVuSansMono DejaVuSansMono-Bold; do
	characters=$common
	case $font in *Mono*) characters=$common,U+2500-259F ;; esac
	pyftsubset "$from/ttf/$font.ttf" --unicodes="$characters" --output-file="$out/$font.ttf" \
		--layout-features=ccmp,kern,locl,mark,mkmk --no-hinting --notdef-outline \
		--name-IDs='*' --name-languages='*'
done
ls -l "$out"
