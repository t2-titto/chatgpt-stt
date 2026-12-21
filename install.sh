#!/usr/bin/env bash
# One-line installer & updater for f10-dictation (t2-titto/chatgpt-stt):
#   curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash
set -euo pipefail

REPO_URL="${F10_DICTATION_REPO_URL:-https://github.com/t2-titto/chatgpt-stt.git}"
BRANCH="${F10_DICTATION_BRANCH:-main}"
INSTALL_DIR="${F10_DICTATION_HOME:-$HOME/.local/opt/f10-dictation}"
BIN_DIR="${F10_DICTATION_BIN_DIR:-$HOME/.local/bin}"
EXT_UUID="dictation-capslock@t2"
EXT_DIR="$HOME/.local/share/gnome-shell/extensions/$EXT_UUID"
AUTOSTART_FILE="$HOME/.config/autostart/f10-dictation.desktop"

LEGACY_EXT_UUID="chatgpt-stt@abed.local"
LEGACY_EXT_DIR="$HOME/.local/share/gnome-shell/extensions/$LEGACY_EXT_UUID"

FORCE=false
CHECK_ONLY=false
UNINSTALL=false
INSTALL_EXTENSION=auto
INSTALL_RUST=false
VERBOSE=false

NEEDS_SHELL_RELOAD=false
SHELL_RC_UPDATED=""
NEEDS_LOGOUT=false
NEEDS_INPUT_GROUP=false
AUTH_OK=true
INSTALLED_SHA=""

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
    IS_TTY=true
    C_RESET=$'\033[0m'
    C_BOLD=$'\033[1m'
    C_GREEN=$'\033[32m'
    C_YELLOW=$'\033[33m'
    C_RED=$'\033[31m'
    C_CYAN=$'\033[36m'
    C_BLUE=$'\033[34m'
else
    IS_TTY=false
    C_RESET=""
    C_BOLD=""
    C_GREEN=""
    C_YELLOW=""
    C_RED=""
    C_CYAN=""
    C_BLUE=""
fi

banner() {
    printf '%s┌──────────────────────────────────────────────────────────┐%s\n' "$C_CYAN" "$C_RESET"
    printf '%s│%s  %sf10-dictation%s — Live Caps Lock Push-to-Talk Overlay     %s│%s\n' "$C_CYAN" "$C_RESET" "$C_BOLD" "$C_RESET" "$C_CYAN" "$C_RESET"
    printf '%s└──────────────────────────────────────────────────────────┘%s\n' "$C_CYAN" "$C_RESET"
}

step() { printf '\n%s[%s]%s %s%s%s\n' "$C_BLUE$C_BOLD" "$1" "$C_RESET" "$C_BOLD" "$2" "$C_RESET"; }
info() { printf '  %s•%s %s\n' "$C_CYAN" "$C_RESET" "$*"; }
ok()   { printf '  %s✓%s %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf '  %s!%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
err()  { printf '  %s✗%s %s\n' "$C_RED" "$C_RESET" "$*" >&2; }
die()  { err "$*"; exit 1; }

have_cmd() { command -v "$1" >/dev/null 2>&1; }

run_with_spinner() {
    local label="$1"
    shift
    local log_file
    log_file="$(mktemp "${TMPDIR:-/tmp}/f10-dictation-install.XXXXXX")"

    if [ "$VERBOSE" = true ]; then
        info "$label..."
        "$@"
        return $?
    fi

    if [ "$IS_TTY" = true ]; then
        "$@" >"$log_file" 2>&1 &
        local pid=$!
        local frames=('⠋' '⠙' '⠹' '⠸' '⠼' '⠴' '⠦' '⠧' '⠇' '⠏')
        local i=0
        while kill -0 "$pid" 2>/dev/null; do
            printf '\r  %s%s%s %s' "$C_CYAN" "${frames[$((i % ${#frames[@]}))]}" "$C_RESET" "$label"
            i=$((i + 1))
            sleep 0.08
        done
        local rc=0
        wait "$pid" || rc=$?
        printf '\r\033[2K'
        if [ "$rc" -ne 0 ]; then
            err "$label failed (exit $rc):"
            sed 's/^/    /' "$log_file" >&2 || true
            rm -f "$log_file"
            return "$rc"
        fi
    else
        info "$label..."
        local rc=0
        "$@" >"$log_file" 2>&1 || rc=$?
        if [ "$rc" -ne 0 ]; then
            err "$label failed (exit $rc):"
            sed 's/^/    /' "$log_file" >&2 || true
            rm -f "$log_file"
            return "$rc"
        fi
    fi

    rm -f "$log_file"
    return 0
}

usage() {
    cat <<'EOF'
f10-dictation installer & updater

Usage:
  install.sh [options]

Options:
  --dir <path>        Install directory (default: ~/.local/opt/f10-dictation)
  --bin-dir <path>    Launcher bin directory (default: ~/.local/bin)
  --branch <name>     Git branch to track (default: main)
  --with-extension    Force-install the dictation-capslock@t2 GNOME helper extension
  --no-extension      Skip installing the GNOME helper extension
  --install-rust      Install Rust via rustup if cargo is not present
  --force             Reinstall/reset if target directory is dirty or diverged
  --verbose           Stream full command output instead of spinner
  --no-color          Disable ANSI colors in output
  --check, --status   Verify current installation, auth, and run selftest without modifying
  --uninstall         Stop service and remove installed files, launcher, autostart, and extension
  -h, --help          Show this help message
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --dir|--bin-dir|--branch)
            [ $# -ge 2 ] && [ -n "${2:-}" ] || { err "$1 requires a value"; exit 2; }
            case "$1" in
                --dir)     INSTALL_DIR="$2" ;;
                --bin-dir) BIN_DIR="$2" ;;
                --branch)  BRANCH="$2" ;;
            esac
            shift 2
            ;;
        --with-extension)
            INSTALL_EXTENSION=true
            shift
            ;;
        --no-extension)
            INSTALL_EXTENSION=false
            shift
            ;;
        --install-rust)
            INSTALL_RUST=true
            shift
            ;;
        --force)
            FORCE=true
            shift
            ;;
        --verbose)
            VERBOSE=true
            shift
            ;;
        --no-color)
            NO_COLOR=1
            IS_TTY=false
            C_RESET="" C_BOLD="" C_DIM="" C_GREEN="" C_YELLOW="" C_RED="" C_CYAN="" C_BLUE=""
            shift
            ;;
        --check|--status)
            CHECK_ONLY=true
            shift
            ;;
        --uninstall)
            UNINSTALL=true
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            err "Unknown option: $1"
            usage >&2
            exit 2
            ;;
    esac
done

pkg_hint() {
    local pkg="$1"
    if have_cmd apt-get; then
        printf 'sudo apt install %s' "$pkg"
    elif have_cmd dnf; then
        printf 'sudo dnf install %s' "$pkg"
    elif have_cmd pacman; then
        printf 'sudo pacman -S %s' "$pkg"
    else
        printf 'install %s via your package manager' "$pkg"
    fi
}

do_uninstall() {
    banner
    step "1/1" "Uninstalling f10-dictation"
    local removed=false

    if pgrep -x f10-dictation >/dev/null 2>&1; then
        pkill -x f10-dictation >/dev/null 2>&1 || true
        ok "Stopped running f10-dictation process"
        removed=true
    fi

    if [ -f "$AUTOSTART_FILE" ]; then
        rm -f "$AUTOSTART_FILE"
        ok "Removed autostart entry $AUTOSTART_FILE"
        removed=true
    fi

    if [ -e "$BIN_DIR/f10-dictation" ] || [ -L "$BIN_DIR/f10-dictation" ]; then
        rm -f "$BIN_DIR/f10-dictation"
        ok "Removed launcher $BIN_DIR/f10-dictation"
        removed=true
    fi

    if [ -d "$EXT_DIR" ]; then
        if have_cmd gnome-extensions; then
            gnome-extensions disable "$EXT_UUID" >/dev/null 2>&1 || true
        fi
        rm -rf "$EXT_DIR"
        ok "Removed GNOME extension $EXT_DIR"
        removed=true
    fi

    if [ -d "$INSTALL_DIR" ]; then
        if [ -z "$INSTALL_DIR" ] || [ "$INSTALL_DIR" = "/" ] || [ "$INSTALL_DIR" = "$HOME" ] || [ ! -f "$INSTALL_DIR/Cargo.toml" ]; then
            die "Refusing to remove $INSTALL_DIR: does not look like an f10-dictation installation (missing Cargo.toml)."
        fi
        rm -rf "$INSTALL_DIR"
        ok "Removed install directory $INSTALL_DIR"
        removed=true
    fi

    if [ "$removed" = false ]; then
        info "f10-dictation is not installed at $INSTALL_DIR"
    else
        [ ! -e "$BIN_DIR/f10-dictation" ] || die "Verification failed: $BIN_DIR/f10-dictation still exists"
        [ ! -e "$INSTALL_DIR" ] || die "Verification failed: $INSTALL_DIR still exists"
        [ ! -e "$EXT_DIR" ] || die "Verification failed: $EXT_DIR still exists"
        ok "Verified all installed files removed"
        ok "f10-dictation uninstalled cleanly."
    fi
}

check_prereqs() {
    step "1/5" "Checking prerequisites"
    local missing=()
    have_cmd git || missing+=("git")
    have_cmd pkg-config || missing+=("pkg-config")
    if [ "${#missing[@]}" -gt 0 ]; then
        die "Missing required tool(s): ${missing[*]}. Run: $(pkg_hint "${missing[*]}")"
    fi

    if ! have_cmd cargo && [ -x "$HOME/.cargo/bin/cargo" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
    if ! have_cmd cargo; then
        if [ "$INSTALL_RUST" = true ] && have_cmd curl; then
            run_with_spinner "Installing Rust (rustup)" sh -c 'curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal'
            [ -x "$HOME/.cargo/bin/cargo" ] && export PATH="$HOME/.cargo/bin:$PATH"
        else
            die "Rust (cargo) is required to build f10-dictation. Install Rust or re-run with --install-rust."
        fi
    fi

    ok "git $(git --version | awk '{print $3}'), $(cargo --version)"
}

sync_repo() {
    step "2/5" "Syncing repository"
    if [ ! -e "$INSTALL_DIR" ]; then
        mkdir -p "$(dirname "$INSTALL_DIR")"
        run_with_spinner "Cloning $REPO_URL ($BRANCH)" git clone --branch "$BRANCH" --single-branch "$REPO_URL" "$INSTALL_DIR"
        INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
        ok "Downloaded f10-dictation ($INSTALLED_SHA)"
        return 0
    fi

    if [ ! -d "$INSTALL_DIR/.git" ]; then
        if [ "$FORCE" = true ]; then
            local backup="${INSTALL_DIR}.bak.$(date +%Y%m%d%H%M%S)"
            warn "$INSTALL_DIR is not a git repository; moving it to $backup"
            mv "$INSTALL_DIR" "$backup"
            run_with_spinner "Cloning $REPO_URL ($BRANCH)" git clone --branch "$BRANCH" --single-branch "$REPO_URL" "$INSTALL_DIR"
            INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
            ok "Installed fresh copy of f10-dictation ($INSTALLED_SHA)"
            return 0
        else
            die "$INSTALL_DIR exists but is not a git repository. Re-run with --force to replace it."
        fi
    fi

    local current_remote
    current_remote="$(git -C "$INSTALL_DIR" remote get-url origin 2>/dev/null || true)"
    if [ -n "$current_remote" ] && [ "$current_remote" != "$REPO_URL" ]; then
        warn "Existing origin ($current_remote) differs from $REPO_URL; updating remote URL."
        git -C "$INSTALL_DIR" remote set-url origin "$REPO_URL"
    fi

    local dirty
    dirty="$(git -C "$INSTALL_DIR" status --porcelain)"
    if [ -n "$dirty" ] && [ "$FORCE" = false ]; then
        die "$INSTALL_DIR has local modifications. Commit/stash them or re-run with --force to reset."
    fi

    if ! run_with_spinner "Checking for updates" git -C "$INSTALL_DIR" fetch --quiet origin "$BRANCH"; then
        warn "Could not reach $REPO_URL to check for updates; continuing with local checkout."
        INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
        return 0
    fi

    if [ -n "$dirty" ] && [ "$FORCE" = true ]; then
        warn "Resetting local modifications in $INSTALL_DIR (--force)..."
        git -C "$INSTALL_DIR" reset --hard "origin/$BRANCH" >/dev/null
        INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
        ok "Reset to origin/$BRANCH ($INSTALLED_SHA)"
        return 0
    fi

    local local_sha remote_sha base_sha local_short remote_short
    local_sha="$(git -C "$INSTALL_DIR" rev-parse HEAD)"
    remote_sha="$(git -C "$INSTALL_DIR" rev-parse "origin/$BRANCH")"
    base_sha="$(git -C "$INSTALL_DIR" merge-base HEAD "origin/$BRANCH" 2>/dev/null || true)"
    local_short="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
    remote_short="$(git -C "$INSTALL_DIR" rev-parse --short "origin/$BRANCH")"

    if [ "$local_sha" = "$remote_sha" ]; then
        INSTALLED_SHA="$local_short"
        ok "Already installed and up to date ($local_short)"
    elif [ "$local_sha" = "$base_sha" ]; then
        git -C "$INSTALL_DIR" checkout -q "$BRANCH" 2>/dev/null || true
        run_with_spinner "Updating ($local_short -> $remote_short)" git -C "$INSTALL_DIR" pull --ff-only --quiet origin "$BRANCH"
        INSTALLED_SHA="$remote_short"
        ok "Updated f10-dictation ($local_short -> $remote_short)"
    elif [ "$remote_sha" = "$base_sha" ]; then
        INSTALLED_SHA="$local_short"
        warn "Local checkout ($local_short) is ahead of origin/$BRANCH ($remote_short). Skipping pull."
    else
        if [ "$FORCE" = true ]; then
            warn "Local checkout diverged from origin/$BRANCH; resetting (--force)..."
            git -C "$INSTALL_DIR" reset --hard "origin/$BRANCH" >/dev/null
            INSTALLED_SHA="$remote_short"
            ok "Reset f10-dictation to $remote_short"
        else
            die "Local checkout ($local_short) has diverged from origin/$BRANCH ($remote_short). Re-run with --force to reset."
        fi
    fi
}

ensure_alsa_pkgconfig() {
    if pkg-config --exists alsa 2>/dev/null; then
        return 0
    fi

    local libasound=""
    local cand
    for cand in \
        /usr/lib/x86_64-linux-gnu/libasound.so.2 \
        /usr/lib/aarch64-linux-gnu/libasound.so.2 \
        /usr/lib64/libasound.so.2 \
        /usr/lib/libasound.so.2; do
        if [ -e "$cand" ]; then
            libasound="$cand"
            break
        fi
    done

    [ -n "$libasound" ] || die "ALSA development headers or libasound.so.2 not found. Run: $(pkg_hint libasound2-dev)"

    local alsa_dir="$INSTALL_DIR/.local-alsa"
    mkdir -p "$alsa_dir/lib" "$alsa_dir/pkgconfig"
    ln -sf "$libasound" "$alsa_dir/lib/libasound.so"
    cat > "$alsa_dir/pkgconfig/alsa.pc" <<'EOF'
prefix=/usr
libdir=${pcfiledir}/../lib
includedir=/usr/include

Name: alsa
Description: Advanced Linux Sound Architecture (ALSA) - Library
Version: 1.2.16
Libs: -L${libdir} -lasound
Cflags:
EOF
    export PKG_CONFIG_PATH="$alsa_dir/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
    ok "Configured local ALSA pkg-config shim ($libasound)"
}

build_binary() {
    step "3/5" "Building native Rust binary"
    ensure_alsa_pkgconfig

    local stamp_file="$INSTALL_DIR/target/.rust-build.sha256"
    local bin_path="$INSTALL_DIR/target/release/f10-dictation"
    local src_hash
    src_hash="$(python3 -B - "$INSTALL_DIR" <<'PY'
import hashlib, sys
from pathlib import Path
root = Path(sys.argv[1])
h = hashlib.sha256()
for p in sorted([root / "Cargo.toml", root / "Cargo.lock", *(root / "src").glob("*.rs")]):
    if p.exists():
        h.update(p.name.encode())
        h.update(p.read_bytes())
print(h.hexdigest())
PY
)"

    if [ "$FORCE" = false ] && [ -x "$bin_path" ] && [ -f "$stamp_file" ] && [ "$(cat "$stamp_file")" = "$src_hash" ]; then
        ok "Native Rust binary already up to date"
        return 0
    fi

    run_with_spinner "Compiling f10-dictation (cargo build --release --locked)" \
        cargo build --manifest-path "$INSTALL_DIR/Cargo.toml" --release --locked

    mkdir -p "$INSTALL_DIR/target"
    printf '%s\n' "$src_hash" > "$stamp_file"
    ok "Built native Rust binary ($bin_path)"
}

cleanup_legacy_chatgpt_stt() {
    if [ -d "$LEGACY_EXT_DIR" ] && have_cmd gnome-extensions; then
        gnome-extensions disable "$LEGACY_EXT_UUID" >/dev/null 2>&1 || true
    fi
    if have_cmd gsettings; then
        python3 -B - <<'PY' >/dev/null 2>&1 || true
import ast, subprocess
raw = subprocess.check_output(["gsettings", "get", "org.gnome.desktop.input-sources", "xkb-options"], text=True).strip()
if raw.startswith("@as "):
    raw = "[]"
opts = ast.literal_eval(raw)
cleaned = [o for o in opts if o != "custom:caps_f13"]
if cleaned != opts:
    subprocess.check_call(["gsettings", "set", "org.gnome.desktop.input-sources", "xkb-options", str(cleaned)])
PY
    fi
}

install_gnome_extension() {
    local src_ext="$INSTALL_DIR/gnome-extension"
    [ -d "$src_ext" ] || { warn "gnome-extension/ not found in $INSTALL_DIR; skipping extension install."; return 0; }

    local changed=false
    if [ ! -f "$EXT_DIR/extension.js" ] || ! cmp -s "$src_ext/extension.js" "$EXT_DIR/extension.js" || \
       [ ! -f "$EXT_DIR/metadata.json" ] || ! cmp -s "$src_ext/metadata.json" "$EXT_DIR/metadata.json"; then
        changed=true
    fi

    mkdir -p "$EXT_DIR"
    cp "$src_ext/extension.js" "$src_ext/metadata.json" "$EXT_DIR/"
    ok "Installed GNOME helper extension to $EXT_DIR"

    if [ "$changed" = true ] && pgrep -x gnome-shell >/dev/null 2>&1; then
        NEEDS_LOGOUT=true
        warn "GNOME Shell is running and may cache the previous extension until you log out and log back in."
    fi

    if have_cmd gnome-extensions && gnome-extensions list --user 2>/dev/null | grep -qx "$EXT_UUID"; then
        if gnome-extensions enable "$EXT_UUID" >/dev/null 2>&1; then
            local ext_state
            ext_state="$(gnome-extensions info "$EXT_UUID" 2>/dev/null | awk -F': ' '/^ *State:/{print $2; exit}' || true)"
            if [ "$ext_state" = "ACTIVE" ] || [ "$ext_state" = "ENABLED" ]; then
                ok "Enabled GNOME extension $EXT_UUID (State: $ext_state)"
            else
                NEEDS_LOGOUT=true
                warn "GNOME extension $EXT_UUID is not active yet (State: ${ext_state:-unknown}); log out and log back in to activate."
            fi
        else
            NEEDS_LOGOUT=true
            warn "gnome-extensions enable $EXT_UUID failed; log out and log back in to activate."
        fi
    else
        NEEDS_LOGOUT=true
        if have_cmd gsettings; then
            python3 -B - "$EXT_UUID" <<'PY' >/dev/null 2>&1 || true
import ast, subprocess, sys
uuid = sys.argv[1]
raw = subprocess.check_output(["gsettings", "get", "org.gnome.shell", "enabled-extensions"], text=True).strip()
if raw.startswith("@as "):
    raw = "[]"
exts = ast.literal_eval(raw)
if uuid not in exts:
    exts.append(uuid)
    subprocess.check_call(["gsettings", "set", "org.gnome.shell", "enabled-extensions", str(exts)])
PY
            ok "Queued $EXT_UUID in GNOME enabled-extensions for next login"
        fi
    fi
}

install_service_and_launcher() {
    step "4/5" "Installing launcher, extension, and autostart"
    cleanup_legacy_chatgpt_stt

    mkdir -p "$BIN_DIR"
    local launcher="$BIN_DIR/f10-dictation"
    cat > "$launcher" <<EOF
#!/usr/bin/env sh
export WINIT_UNIX_BACKEND=x11
exec "$INSTALL_DIR/target/release/f10-dictation" "\$@"
EOF
    chmod 0755 "$launcher"
    ok "Installed launcher $launcher"

    if [ "$INSTALL_EXTENSION" = true ] || { [ "$INSTALL_EXTENSION" = auto ] && { have_cmd gnome-shell || have_cmd gnome-extensions || [ -d "$EXT_DIR" ] || [[ "${XDG_CURRENT_DESKTOP:-}" == *GNOME* ]]; }; }; then
        install_gnome_extension
    fi

    mkdir -p "$(dirname "$AUTOSTART_FILE")"
    cat > "$AUTOSTART_FILE" <<EOF
[Desktop Entry]
Type=Application
Name=F10 Dictation
Comment=Hold Caps Lock to dictate
Exec=env WINIT_UNIX_BACKEND=x11 $INSTALL_DIR/target/release/f10-dictation
Terminal=false
X-GNOME-Autostart-enabled=true
EOF
    ok "Installed autostart entry $AUTOSTART_FILE"

    if [ -n "${DISPLAY:-}" ]; then
        if pgrep -x f10-dictation >/dev/null 2>&1; then
            pkill -x f10-dictation >/dev/null 2>&1 || true
            sleep 0.3
        fi
        nohup env WINIT_UNIX_BACKEND=x11 "$INSTALL_DIR/target/release/f10-dictation" >/tmp/f10-dictation.log 2>&1 &
        sleep 0.5
        if pgrep -x f10-dictation >/dev/null 2>&1; then
            ok "Started f10-dictation in background (log: /tmp/f10-dictation.log)"
        else
            warn "f10-dictation did not stay running; check /tmp/f10-dictation.log"
        fi
    else
        info "No DISPLAY set; skipping background daemon start (will autostart on desktop login)."
    fi
}

check_auth() {
    local auth_file="$HOME/.codex/auth.json"
    if [ ! -f "$auth_file" ]; then
        AUTH_OK=false
        warn "Auth: ~/.codex/auth.json not found — sign in with ChatGPT desktop app or run 'codex login'."
        return 0
    fi

    local auth_report
    auth_report="$(python3 -B - "$auth_file" <<'PY'
import base64, json, stat, sys, time
from pathlib import Path

p = Path(sys.argv[1])
mode = stat.S_IMODE(p.stat().st_mode)
perm_warn = " (warning: recommend chmod 600)" if (mode & 0o077) else ""

try:
    data = json.loads(p.read_text())
except Exception as exc:
    print(f"ERR:invalid JSON in ~/.codex/auth.json ({exc})")
    sys.exit(0)

tokens = data.get("tokens") or {}
token = tokens.get("access_token")
account = tokens.get("account_id")
if not token or not account:
    print("ERR:~/.codex/auth.json is missing tokens.access_token or tokens.account_id")
    sys.exit(0)

try:
    payload = token.split(".")[1]
    payload += "=" * (-len(payload) % 4)
    exp = float(json.loads(base64.urlsafe_b64decode(payload))["exp"])
except Exception:
    print(f"OK:Auth token present{perm_warn}")
    sys.exit(0)

remaining = int(exp - time.time())
if remaining <= 0:
    print(f"ERR:Access token in ~/.codex/auth.json is EXPIRED — open ChatGPT desktop app or run 'codex login'{perm_warn}")
else:
    hrs, rem = divmod(remaining, 3600)
    print(f"OK:Auth token valid (expires in {hrs}h {rem // 60}m){perm_warn}")
PY
)"
    case "$auth_report" in
        OK:*)  ok "${auth_report#OK:}" ;;
        ERR:*) AUTH_OK=false; warn "${auth_report#ERR:}" ;;
        *)     AUTH_OK=false; warn "$auth_report" ;;
    esac
}

verify_install() {
    step "5/5" "Verifying installation & runtime readiness"
    local launcher="$BIN_DIR/f10-dictation"
    local bin_path="$INSTALL_DIR/target/release/f10-dictation"

    [ -x "$launcher" ] || die "Launcher missing or not executable: $launcher"
    [ -x "$bin_path" ] || die "Binary missing or not executable: $bin_path"

    if "$launcher" --selftest >/dev/null 2>&1; then
        ok "f10-dictation --selftest passed"
    else
        warn "f10-dictation --selftest reported an issue (running verbose output):"
        "$launcher" --selftest || true
    fi

    if ! id -nG 2>/dev/null | tr ' ' '\n' | grep -qx "input"; then
        NEEDS_INPUT_GROUP=true
        warn "Current user is not in the 'input' group (needed to read /dev/input/event* for Caps Lock)."
    else
        ok "User is in 'input' group"
    fi

    if [ -d "$EXT_DIR" ] && have_cmd gnome-extensions; then
        local ext_state
        ext_state="$(gnome-extensions info "$EXT_UUID" 2>/dev/null | awk -F': ' '/^ *State:/{print $2; exit}' || true)"
        if [ "$ext_state" = "ACTIVE" ] || [ "$ext_state" = "ENABLED" ]; then
            ok "GNOME helper extension state: $ext_state ($EXT_UUID)"
        else
            NEEDS_LOGOUT=true
            warn "GNOME helper extension state: ${ext_state:-not loaded yet} (log out/in to activate)"
        fi
    fi

    case ":$PATH:" in
        *":$BIN_DIR:"*)
            ok "PATH includes $BIN_DIR"
            ;;
        *)
            NEEDS_SHELL_RELOAD=true
            warn "$BIN_DIR is not in your current PATH"
            local rc_file="$HOME/.profile"
            if [ -n "${ZSH_VERSION:-}" ] || [[ "${SHELL:-}" == */zsh ]]; then
                rc_file="$HOME/.zshrc"
            elif [ -n "${BASH_VERSION:-}" ] || [[ "${SHELL:-}" == */bash ]]; then
                rc_file="$HOME/.bashrc"
            fi
            if [ "$CHECK_ONLY" = false ] && { [ ! -f "$rc_file" ] || ! grep -Fq "$BIN_DIR" "$rc_file" 2>/dev/null; }; then
                printf '\n# Added by f10-dictation installer\nexport PATH="%s:$PATH"\n' "$BIN_DIR" >> "$rc_file"
                SHELL_RC_UPDATED="$rc_file"
                ok "Added $BIN_DIR to $rc_file"
            fi
            ;;
    esac

    check_auth
}

print_summary() {
    if [ "$AUTH_OK" = true ]; then
        printf '\n%s┌──────────────────────────────────────────────────────────┐%s\n' "$C_GREEN" "$C_RESET"
        printf '%s│%s  %sf10-dictation is ready%s                                  %s│%s\n' "$C_GREEN" "$C_RESET" "$C_BOLD" "$C_RESET" "$C_GREEN" "$C_RESET"
        printf '%s└──────────────────────────────────────────────────────────┘%s\n' "$C_GREEN" "$C_RESET"
    else
        printf '\n%s┌──────────────────────────────────────────────────────────┐%s\n' "$C_YELLOW" "$C_RESET"
        printf '%s│%s  %sf10-dictation installed (authentication required)%s       %s│%s\n' "$C_YELLOW" "$C_RESET" "$C_BOLD" "$C_RESET" "$C_YELLOW" "$C_RESET"
        printf '%s└──────────────────────────────────────────────────────────┘%s\n' "$C_YELLOW" "$C_RESET"
    fi
    [ -n "$INSTALLED_SHA" ] && printf '  Commit:   %s\n' "$INSTALLED_SHA"
    printf '  Install:  %s\n' "$INSTALL_DIR"
    printf '  Command:  %s\n' "$BIN_DIR/f10-dictation"

    if [ "$AUTH_OK" = false ] || [ "$NEEDS_LOGOUT" = true ] || [ "$NEEDS_SHELL_RELOAD" = true ] || [ "$NEEDS_INPUT_GROUP" = true ]; then
        printf '\n%sNext steps:%s\n' "$C_BOLD" "$C_RESET"
        if [ "$AUTH_OK" = false ]; then
            printf '  • Sign in with the ChatGPT/Codex desktop app or run `codex login`.\n'
        fi
        if [ "$NEEDS_INPUT_GROUP" = true ]; then
            printf '  • Grant input device access: sudo usermod -aG input %s (then log out/in)\n' "$USER"
        fi
        if [ "$NEEDS_SHELL_RELOAD" = true ] && [ -n "$SHELL_RC_UPDATED" ]; then
            printf '  • Reload your shell:  source %s\n' "$SHELL_RC_UPDATED"
        fi
        if [ "$NEEDS_LOGOUT" = true ]; then
            printf '  • Log out and log back in so GNOME Shell loads %s.\n' "$EXT_UUID"
        fi
    fi

    printf '\n  Hold Caps Lock (>0.5s) to dictate, release to paste.\n'
}

main() {
    if [ "$UNINSTALL" = true ]; then
        do_uninstall
        exit 0
    fi

    banner
    check_prereqs

    if [ "$CHECK_ONLY" = true ]; then
        step "2/5" "Checking existing installation"
        [ -d "$INSTALL_DIR" ] || die "f10-dictation is not installed at $INSTALL_DIR"
        if [ -d "$INSTALL_DIR/.git" ]; then
            INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
            ok "Installed at $INSTALL_DIR ($INSTALLED_SHA)"
        fi
        verify_install
        print_summary
        exit 0
    fi

    sync_repo
    build_binary
    install_service_and_launcher
    verify_install
    print_summary
}

main "$@"
