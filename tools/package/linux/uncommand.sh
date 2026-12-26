#!/bin/sh
# For pacman, before the package goes: the link that command.sh made.
link=/usr/bin/waveterm
[ "$(readlink "$link")" = /usr/lib/waveterm/waveterm ] && rm -f "$link"
exit 0
