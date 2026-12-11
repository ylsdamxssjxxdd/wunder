#!/usr/bin/env bash

wunder_select_offline_rust_toolchain() {
  local offline_root="$1" target="$2"
  local requested="${WUNDER_RUST_TOOLCHAIN:-}"
  local minimum="${WUNDER_RUST_MIN_VERSION:-1.92.0}"
  local selected="" name version candidate selection

  if [[ -n "$requested" ]]; then
    if [[ "$requested" == /* ]]; then
      selected="$requested"
    elif [[ "$requested" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
      selected="$offline_root/rust/toolchains/$requested-$target"
    else
      selected="$offline_root/rust/toolchains/$requested"
    fi
    name="$(basename "$selected")"
    version="${name%-$target}"
    if [[ "$(printf '%s\n' "$minimum" "$version" | sort -V | head -n 1)" != "$minimum" ]]; then
      echo "Rust toolchain $version is below the required minimum $minimum: $selected" >&2
      return 2
    fi
  else
    selection="$(
      for candidate in "$offline_root"/rust/toolchains/*-"$target"; do
        [[ -d "$candidate" ]] || continue
        name="$(basename "$candidate")"
        version="${name%-$target}"
        [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || continue
        if [[ "$(printf '%s\n' "$minimum" "$version" | sort -V | head -n 1)" != "$minimum" ]]; then
          continue
        fi
        printf '%s|%s\n' "$version" "$candidate"
      done | sort -t'|' -k1,1V -k2,2 | tail -n 1
    )"
    selected="${selection#*|}"
    [[ -n "$selected" ]] || {
      echo "No stable Rust toolchain >= $minimum for $target in $offline_root/rust/toolchains" >&2
      return 2
    }
  fi

  [[ -x "$selected/bin/cargo" && -x "$selected/bin/rustc" ]] || {
    echo "Rust toolchain is incomplete: $selected" >&2
    return 2
  }
  printf '%s\n' "$selected"
}
