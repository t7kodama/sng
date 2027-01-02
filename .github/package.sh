#!/usr/bin/env bash
# Packs a built program into the file that a release offers: package.sh PROGRAM TARGET NAME
set -euo pipefail
program=$1 target=$2 name=$3
dir=target/dist/$name
rm -rf "$dir" && mkdir -p "$dir"
cp "$program" LICENSE "$dir/"
"$dir/$(basename "$program")" version

# The licences of everything that is linked into the program ask to be passed on with it.
cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" "$dir/LICENSE-RUST-LIBRARY.html"
cargo tree --locked -p sng -e normal,no-proc-macro --target "$target" --prefix none --no-dedupe -f '{p}|{l}|{r}' | sort -u |
  while IFS='|' read -r crate license repository; do
    read -r krate version _ <<<"$crate"
    [ "$krate" = sng ] && continue
    printf '\n======== %s %s (%s) %s\n\n' "$krate" "$version" "$license" "$repository"
    find "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"$krate-${version#v}" -maxdepth 1 -type f \
      \( -iname 'licen[sc]e*' -o -iname 'copying*' -o -iname 'notice*' -o -iname 'copyright*' -o -iname 'unlicense*' \) -exec cat {} +
  done >"$dir/LICENSE-THIRD-PARTY.txt"

case $target in
  *musl*) printf '\n======== musl (MIT) https://musl.libc.org\n\nCopyright © 2005-2020 Rich Felker, et al.\n' >>"$dir/LICENSE-THIRD-PARTY.txt" ;;
esac

cd target/dist
case $target in
  *windows*) "$SYSTEMROOT/System32/tar.exe" -acf "$name.zip" "$name" ;;
  *) tar -czf "$name.tar.gz" "$name" ;;
esac
rm -r "$name"
sha256sum "$name".* || shasum -a 256 "$name".*
