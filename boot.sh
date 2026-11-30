#!/usr/bin/env bash
set -euo pipefail

# Enable tracing with DEBUG=1, silence package output with QUIET=1 (default)
[[ -n "${DEBUG:-}" ]] && set -x
QUIET=${QUIET:-1}

# Log file (override with LOG_FILE=/path)
LOG_FILE=${LOG_FILE:-/var/log/archinstall-iso-boot.log}
mkdir -p "$(dirname "$LOG_FILE")" || true
if ! touch "$LOG_FILE" 2>/dev/null; then
  LOG_FILE=/tmp/archinstall-iso-boot.log
  mkdir -p "$(dirname "$LOG_FILE")" || true
  : > "$LOG_FILE"
fi

warn() {
  log "WARN: $*"
  echo "Warning: $*" >&2
}

log() {
  if [[ "$QUIET" == "1" ]]; then
    printf '%s\n' "$*" >>"$LOG_FILE"
  else
    printf '%s\n' "$*" | tee -a "$LOG_FILE" >/dev/null
  fi
}

qrun() {
  if [[ "$QUIET" == "1" ]]; then
    "$@" >>"$LOG_FILE" 2>&1
  else
    "$@" 2>&1 | tee -a "$LOG_FILE"
  fi
}

log "==== archinstall-rs boot helper starting at $(date -Iseconds) ===="
log "ENV: TERM=${TERM:-} COLORTERM=${COLORTERM:-} DISPLAY=${DISPLAY:-} WAYLAND_DISPLAY=${WAYLAND_DISPLAY:-}"
echo "Starting archinstall-rs… see $LOG_FILE for details" >&2

# Installer flags come from INSTALLER_FLAGS (env) and/or positional args:
#   INSTALLER_FLAGS="--dry-run --debug" ./boot.sh
#   ./boot.sh --dry-run --debug
for arg in "$@"; do
  if [[ "$arg" == INSTALLER_FLAGS=* ]]; then
    # A trailing NAME=value is an argument, not an assignment, so it would be
    # forwarded verbatim and the installer would silently start in live mode.
    echo "Error: '$arg' was passed as an argument, not as an environment variable." >&2
    echo "Use one of:" >&2
    echo "  INSTALLER_FLAGS=\"${arg#*=}\" ./boot.sh" >&2
    echo "  ./boot.sh ${arg#*=}" >&2
    exit 2
  fi
done

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
WRAPPER="$SCRIPT_DIR/run-tui.sh"
INSTALLER_FLAGS=${INSTALLER_FLAGS:-}

# Optional sizing knobs (columns/rows) and font size; override when invoking boot.sh
AI_TERM_COLS=${AI_TERM_COLS:-160}
AI_TERM_ROWS=${AI_TERM_ROWS:-48}
AI_FONT_SIZE=${AI_FONT_SIZE:-12}

# Locate wrapper from common locations
for cand in \
  "$WRAPPER" \
  "$SCRIPT_DIR/bin/run-tui.sh" \
  "/usr/local/archinstall-rs/run-tui.sh" \
  "$SCRIPT_DIR/assets/iso/run-tui.sh" \
; do
  if [[ -f "$cand" ]]; then
    WRAPPER="$cand"
    break
  fi
done
log "Using installer wrapper: $WRAPPER"

# Every launcher runs this through `bash -lc`, so the wrapper path and positional
# args are %q-quoted. INSTALLER_FLAGS stays unquoted on purpose: it has always been
# parsed as shell words, and callers may rely on quoting inside it.
LAUNCH_CMD="$(printf '%q' "$WRAPPER")"
[[ -n "$INSTALLER_FLAGS" ]] && LAUNCH_CMD+=" $INSTALLER_FLAGS"
(( $# > 0 )) && LAUNCH_CMD+=" $(printf '%q ' "$@")"
log "Installer command: $LAUNCH_CMD"

# Download URL $1 to file $2 with curl or wget; fails on any HTTP or network error.
fetch() {
  if command -v curl >/dev/null 2>&1; then
    qrun curl -fsSL -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    qrun wget -q -O "$2" "$1"
  else
    echo "Error: neither curl nor wget is available to download the binary" >&2
    return 1
  fi
}

# Use a local binary if there is one. Otherwise download the latest release's binary and its
# SHA256SUMS, and install the binary only when its checksum matches; a partial or altered
# download is never left in place.
ensure_binary() {
  local -a CANDIDATES=(
    "/target/release/archinstall-rs"
    "$SCRIPT_DIR/archinstall-rs"
    "$SCRIPT_DIR/target/release/archinstall-rs"
    "$SCRIPT_DIR/../target/release/archinstall-rs"
    "/usr/local/archinstall-rs/target/release/archinstall-rs"
    "/usr/local/archinstall-rs/archinstall-rs"
  )
  for app in "${CANDIDATES[@]}"; do
    if [[ -x "$app" ]]; then
      log "Found archinstall binary: $app"
      return 0
    fi
  done
  local base="${ARCHINSTALL_RS_RELEASE_URL:-https://github.com/Firstp1ck/archinstall-rs/releases/latest/download}"
  local dst="$SCRIPT_DIR/archinstall-rs"
  local tmp
  echo "Binary not found locally. Downloading the latest release…" >&2
  if ! tmp=$(mktemp -d "$SCRIPT_DIR/.archinstall-rs-download.XXXXXX"); then
    echo "Error: cannot create a download directory in $SCRIPT_DIR" >&2
    return 1
  fi
  if ! fetch "$base/archinstall-rs" "$tmp/archinstall-rs" \
    || ! fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS"; then
    rm -rf "$tmp"
    echo "Error: downloading the installer from $base failed; see $LOG_FILE" >&2
    return 1
  fi
  if ! (cd "$tmp" && grep -E '^[0-9a-f]{64}  archinstall-rs$' SHA256SUMS | sha256sum -c --status -); then
    rm -rf "$tmp"
    echo "Error: the downloaded binary does not match the release's SHA256SUMS" >&2
    return 1
  fi
  chmod +x "$tmp/archinstall-rs"
  mv -f "$tmp/archinstall-rs" "$dst"
  rm -rf "$tmp"
  log "Downloaded and verified archinstall binary: $dst"
}

# Without a binary there is nothing to launch.
ensure_binary || exit 1

maybe_launch_graphical() {
  for term in foot kitty alacritty xterm; do
    if command -v "$term" >/dev/null 2>&1; then
      log "Launching $term for installer..."
      echo "Launching $term…" >&2
      case "$term" in
        kitty)
          ( kitty \
              --override font_family='JetBrains Mono' \
              --override initial_window_width="${AI_TERM_COLS}"c \
              --override initial_window_height="${AI_TERM_ROWS}"c \
              -e bash -lc "$LAUNCH_CMD" ) && exit 0 || true
          ;;
        alacritty)
          tmpcfg="/tmp/alacritty-archinstall.yml"
          printf '%s\n' \
"font:" \
"  normal:" \
"    family: JetBrains Mono" \
"  size: ${AI_FONT_SIZE}" \
"window:" \
"  dimensions:" \
"    columns: ${AI_TERM_COLS}" \
"    lines: ${AI_TERM_ROWS}" > "$tmpcfg"
          ( alacritty --config-file "$tmpcfg" -e bash -lc "$LAUNCH_CMD" ) && exit 0 || true
          ;;
        xterm)
          ( xterm -fa 'JetBrains Mono' -fs "${AI_FONT_SIZE}" -geometry "${AI_TERM_COLS}"x"${AI_TERM_ROWS}" -e bash -lc "$LAUNCH_CMD" ) && exit 0 || true
          ;;
        *)
          ( "$term" -e bash -lc "$LAUNCH_CMD" ) && exit 0 || true
          ;;
      esac
    fi
  done
  return 1
}

if [[ -n "${WAYLAND_DISPLAY:-}" || -n "${DISPLAY:-}" ]]; then
  maybe_launch_graphical || true
else
  log "No graphical session detected. Installing a minimal environment..."
  echo "No GUI session: preparing minimal environment (this may take ~10s)…" >&2
  if command -v pacman >/dev/null 2>&1; then
    echo "Syncing package database…" >&2
    qrun pacman -Sy --noconfirm || warn "pacman -Sy failed; using the current package database"
    # Install minimal terminal stacks and JetBrains Mono font
    echo "Installing cage, foot, seatd, JetBrains Mono…" >&2
    qrun pacman -S --needed --noconfirm cage foot seatd ttf-jetbrains-mono \
      || warn "installing cage, foot and seatd failed; trying Xorg next"
    if command -v seatd >/dev/null 2>&1; then
      echo "Starting seatd.service…" >&2
      qrun systemctl start seatd.service || log "WARN: seatd not started; continuing without it"
    else
      log "INFO: seatd not installed; continuing without it"
    fi
    if command -v cage >/dev/null 2>&1 && command -v foot >/dev/null 2>&1; then
      export TERM=${TERM:-xterm-256color}
      export COLORTERM=${COLORTERM:-truecolor}
      log "Starting Wayland (cage) with foot..."
      echo "Launching Wayland/foot…" >&2
      exec cage -s -- foot -e bash -lc "$LAUNCH_CMD"
    fi

    qrun pacman -S --needed --noconfirm xorg-server xorg-xinit xterm ttf-jetbrains-mono \
      || warn "installing Xorg and xterm failed"
    if command -v xinit >/dev/null 2>&1 && command -v xterm >/dev/null 2>&1; then
      export TERM=${TERM:-xterm-256color}
      export COLORTERM=${COLORTERM:-truecolor}
      log "Starting Xorg (xinit) with xterm (JetBrains Mono)..."
      echo "Launching Xorg/xterm…" >&2
      exec xinit /usr/bin/xterm -fa 'JetBrains Mono' -fs "${AI_FONT_SIZE}" -geometry "${AI_TERM_COLS}"x"${AI_TERM_ROWS}" -e bash -lc "$LAUNCH_CMD" -- :1
    fi
  fi
fi

log "ERROR: Unable to start a graphical terminal emulator for the installer."
log "Hint: Run with DEBUG=1 QUIET=0 for verbose output. Log: $LOG_FILE"
echo "Error: Unable to start a graphical terminal emulator. See log: $LOG_FILE" >&2
exit 1


