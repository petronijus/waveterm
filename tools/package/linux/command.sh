#!/bin/sh
# Runs when a package was installed or updated. Up to 0.14 the packages made
# /usr/bin/waveterm by a script, so it belongs to none of their files: they take
# it away when they go, which is after the new files came. And pacman does not
# install over a file that belongs to nobody, so its package has no link at all.
link=/usr/bin/waveterm
[ -e "$link" ] && [ ! -L "$link" ] && exit 0
[ -e "$link" ] && [ "$(readlink -f "$link")" = /usr/lib/waveterm/waveterm ] && exit 0
ln -sfn /usr/lib/waveterm/waveterm "$link"
