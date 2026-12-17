#!/usr/bin/env bash
# One-line installer & updater for chatgpt-stt:
#   curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash
set -euo pipefail

REPO_URL="${CHATGPT_STT_REPO_URL:-https://github.com/t2-titto/chatgpt-stt.git}"
BRANCH="${CHATGPT_STT_BRANCH:-main}"
INSTALL_DIR="${CHATGPT_STT_HOME:-$HOME/.local/opt/chatgpt-stt}"
BIN_DIR="${CHATGPT_STT_BIN_DIR:-$HOME/.local/bin}"
EXT_UUID="chatgpt-stt@abed.local"
EXT_DIR="$HOME/.local/share/gnome-shell/extensions/$EXT_UUID"

FORCE=false
CHECK_ONLY=false
UNINSTALL=false
INSTALL_EXTENSION=auto
VERBOSE=false
RUNTIME_MODE=auto
ACTIVE_RUNTIME=rust
INSTALL_RUST=false

NEEDS_SHELL_RELOAD=false
SHELL_RC_UPDATED=""
NEEDS_LOGOUT=false
EXT_CACHED_OLD=false
AUTH_OK=true
INSTALL_ACTION=""
INSTALLED_SHA=""

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
    IS_TTY=true
    C_RESET=$'\033[0m'
    C_BOLD=$'\033[1m'
    C_DIM=$'\033[2m'
    C_GREEN=$'\033[32m'
    C_YELLOW=$'\033[33m'
    C_RED=$'\033[31m'
    C_CYAN=$'\033[36m'
    C_BLUE=$'\033[34m'
else
    IS_TTY=false
    C_RESET=""
    C_BOLD=""
    C_DIM=""
    C_GREEN=""
    C_YELLOW=""
    C_RED=""
    C_CYAN=""
    C_BLUE=""
fi

banner() {
    printf '%s┌──────────────────────────────────────────────────────────┐%s\n' "$C_CYAN" "$C_RESET"
    printf '%s│%s  %schatgpt-stt%s — ChatGPT Desktop Speech-to-Text CLI       %s│%s\n' "$C_CYAN" "$C_RESET" "$C_BOLD" "$C_RESET" "$C_CYAN" "$C_RESET"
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
    log_file="$(mktemp "${TMPDIR:-/tmp}/chatgpt-stt-install.XXXXXX")"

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
chatgpt-stt installer & updater

Usage:
  install.sh [options]

Options:
  --dir <path>        Install directory (default: ~/.local/opt/chatgpt-stt)
  --bin-dir <path>    Launcher bin directory (default: ~/.local/bin)
  --branch <name>     Git branch to track (default: main)
  --with-extension    Force-install the GNOME Caps Lock dictation extension
  --no-extension      Skip installing the GNOME Caps Lock dictation extension
  --python            Use Python runtime instead of building native Rust binaries
  --install-rust      Install Rust via rustup if cargo is not present
  --force             Reinstall/reset if target directory is dirty or diverged
  --verbose           Stream full command output instead of spinner
  --no-color          Disable ANSI colors in output
  --check, --status   Verify current installation, auth, and run selftest without modifying
  --uninstall         Remove installed files, launcher, and GNOME extension (if present)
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
        --python)
            RUNTIME_MODE=python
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

sha256_file() {
    python3 - "$1" <<'PY'
import hashlib, sys
from pathlib import Path
print(hashlib.sha256(Path(sys.argv[1]).read_bytes()).hexdigest())
PY
}

pkg_hint() {
    local pkg="$1"
    if have_cmd apt-get; then
        printf 'sudo apt install %s' "$pkg"
    elif have_cmd dnf; then
        printf 'sudo dnf install %s' "$pkg"
    elif have_cmd pacman; then
        printf 'sudo pacman -S %s' "$pkg"
    elif have_cmd brew; then
        printf 'brew install %s' "$pkg"
    else
        printf 'install %s via your package manager' "$pkg"
    fi
}

do_uninstall() {
    banner
    step "1/1" "Uninstalling chatgpt-stt"
    local removed=false
    if [ -e "$BIN_DIR/chatgpt-stt" ] || [ -L "$BIN_DIR/chatgpt-stt" ]; then
        rm -f "$BIN_DIR/chatgpt-stt"
        ok "Removed launcher $BIN_DIR/chatgpt-stt"
        removed=true
    fi
    if [ -d "$EXT_DIR" ]; then
        if have_cmd gnome-extensions; then
            gnome-extensions disable "$EXT_UUID" >/dev/null 2>&1 || true
        fi
        if have_cmd gsettings; then
            python3 - "$EXT_UUID" <<'PY' >/dev/null 2>&1 || true
import ast, subprocess, sys
uuid = sys.argv[1]
raw = subprocess.check_output(["gsettings", "get", "org.gnome.shell", "enabled-extensions"], text=True).strip()
if raw.startswith("@as "):
    raw = "[]"
exts = ast.literal_eval(raw)
if uuid in exts:
    exts = [e for e in exts if e != uuid]
    subprocess.check_call(["gsettings", "set", "org.gnome.shell", "enabled-extensions", str(exts)])
PY
        fi
        rm -rf "$EXT_DIR"
        ok "Removed GNOME extension $EXT_DIR"
        removed=true
    fi
    if [ -d "$INSTALL_DIR" ]; then
        if [ -z "$INSTALL_DIR" ] || [ "$INSTALL_DIR" = "/" ] || [ "$INSTALL_DIR" = "$HOME" ] || [ ! -f "$INSTALL_DIR/chatgpt_stt.py" ]; then
            die "Refusing to remove $INSTALL_DIR: does not look like a chatgpt-stt installation (missing chatgpt_stt.py)."
        fi
        rm -rf "$INSTALL_DIR"
        ok "Removed install directory $INSTALL_DIR"
        removed=true
    fi

    remove_xkb_caps_f13

    local rc
    for rc in "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.profile"; do
        if [ -f "$rc" ] && grep -Fq "# Added by chatgpt-stt installer" "$rc" 2>/dev/null; then
            python3 - "$rc" "$BIN_DIR" <<'PY' >/dev/null 2>&1 || true
import sys
from pathlib import Path
p = Path(sys.argv[1])
bin_dir = sys.argv[2]
lines = p.read_text().splitlines(keepends=True)
out = []
skip_next = False
for line in lines:
    if skip_next:
        skip_next = False
        if bin_dir in line:
            continue
    if line.strip() == "# Added by chatgpt-stt installer":
        skip_next = True
        continue
    out.append(line)
p.write_text("".join(out))
PY
            ok "Cleaned PATH entry from $rc"
        fi
    done

    if [ "$removed" = false ]; then
        info "chatgpt-stt is not installed at $INSTALL_DIR or $BIN_DIR/chatgpt-stt"
    else
        [ ! -e "$BIN_DIR/chatgpt-stt" ] || die "Verification failed: $BIN_DIR/chatgpt-stt still exists"
        [ ! -e "$INSTALL_DIR" ] || die "Verification failed: $INSTALL_DIR still exists"
        [ ! -e "$EXT_DIR" ] || die "Verification failed: $EXT_DIR still exists"
        ok "Verified all installed files removed"
        ok "chatgpt-stt uninstalled cleanly."
    fi
}

check_prereqs() {
    step "1/5" "Checking prerequisites"
    local missing=()
    have_cmd git || missing+=("git")
    have_cmd python3 || missing+=("python3")
    if [ "${#missing[@]}" -gt 0 ]; then
        die "Missing required tool(s): ${missing[*]}. Run: $(pkg_hint "${missing[*]}")"
    fi

    local pyver
    pyver="$(python3 -c 'import sys; print(f"{sys.version_info.major}.{sys.version_info.minor}.{sys.version_info.micro}")')"
    if ! python3 -c 'import sys; sys.exit(0 if sys.version_info >= (3, 10) else 1)'; then
        die "Python 3.10+ is required (found Python $pyver)."
    fi
    ok "git $(git --version | awk '{print $3}'), Python $pyver"
}

sync_repo() {
    step "2/5" "Syncing repository"
    if [ ! -e "$INSTALL_DIR" ]; then
        mkdir -p "$(dirname "$INSTALL_DIR")"
        run_with_spinner "Cloning $REPO_URL ($BRANCH)" git clone --branch "$BRANCH" --single-branch "$REPO_URL" "$INSTALL_DIR"
        INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
        INSTALL_ACTION="fresh"
        ok "Downloaded chatgpt-stt ($INSTALLED_SHA)"
        return 0
    fi

    if [ ! -d "$INSTALL_DIR/.git" ]; then
        if [ "$FORCE" = true ]; then
            local backup="${INSTALL_DIR}.bak.$(date +%Y%m%d%H%M%S)"
            warn "$INSTALL_DIR is not a git repository; moving it to $backup"
            mv "$INSTALL_DIR" "$backup"
            run_with_spinner "Cloning $REPO_URL ($BRANCH)" git clone --branch "$BRANCH" --single-branch "$REPO_URL" "$INSTALL_DIR"
            INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
            INSTALL_ACTION="fresh"
            ok "Installed fresh copy of chatgpt-stt ($INSTALLED_SHA)"
            return 0
        else
            die "$INSTALL_DIR exists but is not a git repository. Re-run with --force to replace it (a backup will be kept)."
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
        INSTALL_ACTION="offline"
        return 0
    fi

    if [ -n "$dirty" ] && [ "$FORCE" = true ]; then
        warn "Resetting local modifications in $INSTALL_DIR (--force)..."
        git -C "$INSTALL_DIR" reset --hard "origin/$BRANCH" >/dev/null
        INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
        INSTALL_ACTION="reset"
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
        INSTALL_ACTION="uptodate"
        ok "Already installed and up to date ($local_short)"
    elif [ "$local_sha" = "$base_sha" ]; then
        git -C "$INSTALL_DIR" checkout -q "$BRANCH" 2>/dev/null || true
        run_with_spinner "Updating ($local_short -> $remote_short)" git -C "$INSTALL_DIR" pull --ff-only --quiet origin "$BRANCH"
        INSTALLED_SHA="$remote_short"
        INSTALL_ACTION="updated"
        ok "Updated chatgpt-stt ($local_short -> $remote_short)"
    elif [ "$remote_sha" = "$base_sha" ]; then
        INSTALLED_SHA="$local_short"
        INSTALL_ACTION="ahead"
        warn "Local checkout ($local_short) is ahead of origin/$BRANCH ($remote_short). Skipping pull."
    else
        if [ "$FORCE" = true ]; then
            warn "Local checkout diverged from origin/$BRANCH; resetting (--force)..."
            git -C "$INSTALL_DIR" reset --hard "origin/$BRANCH" >/dev/null
            INSTALLED_SHA="$remote_short"
            INSTALL_ACTION="reset"
            ok "Reset chatgpt-stt to $remote_short"
        else
            die "Local checkout ($local_short) has diverged from origin/$BRANCH ($remote_short). Re-run with --force to reset."
        fi
    fi
}

setup_runtime() {
    if [ "$RUNTIME_MODE" != "python" ] && [ -f "$INSTALL_DIR/Cargo.toml" ]; then
        if ! have_cmd cargo && [ -x "$HOME/.cargo/bin/cargo" ]; then
            export PATH="$HOME/.cargo/bin:$PATH"
        fi
        if ! have_cmd cargo && [ "$INSTALL_RUST" = true ] && have_cmd curl; then
            info "Rust toolchain not found; installing minimal rustup toolchain (--install-rust)..."
            if run_with_spinner "Installing Rust (rustup)" sh -c 'curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal'; then
                [ -x "$HOME/.cargo/bin/cargo" ] && export PATH="$HOME/.cargo/bin:$PATH"
            else
                warn "Rustup installation failed; falling back to Python runtime."
            fi
        elif ! have_cmd cargo; then
            info "Rust (cargo) not found; using Python runtime (pass --install-rust to install Rust)."
        fi

        if have_cmd cargo; then
            ACTIVE_RUNTIME=rust
            step "3/5" "Building native Rust binaries"
            local stamp_file="$INSTALL_DIR/target/.rust-build.sha256"
            local src_hash
            src_hash="$(python3 -B - "$INSTALL_DIR" <<'PY'
import hashlib, sys
from pathlib import Path
root = Path(sys.argv[1])
h = hashlib.sha256()
for rel in ("Cargo.toml", "Cargo.lock", "src/main.rs", "src/ptt_runner.rs"):
    p = root / rel
    if p.exists():
        h.update(rel.encode())
        h.update(p.read_bytes())
print(h.hexdigest())
PY
)"
            local stt_bin="$INSTALL_DIR/target/release/chatgpt-stt"
            local ptt_bin="$INSTALL_DIR/target/release/ptt-runner"
            if [ "$FORCE" = false ] && [ -x "$stt_bin" ] && [ -x "$ptt_bin" ] && [ -f "$stamp_file" ] && [ "$(cat "$stamp_file")" = "$src_hash" ]; then
                ok "Native Rust binaries already up to date"
                return 0
            fi

            local build_ok=false
            if [ -f "$INSTALL_DIR/Cargo.lock" ]; then
                if run_with_spinner "Compiling chatgpt-stt & ptt-runner (cargo build --release --locked)" \
                    cargo build --manifest-path "$INSTALL_DIR/Cargo.toml" --release --locked; then
                    build_ok=true
                fi
            else
                if run_with_spinner "Compiling chatgpt-stt & ptt-runner (cargo build --release)" \
                    cargo build --manifest-path "$INSTALL_DIR/Cargo.toml" --release; then
                    build_ok=true
                fi
            fi

            if [ "$build_ok" = true ]; then
                mkdir -p "$INSTALL_DIR/target"
                printf '%s\n' "$src_hash" > "$stamp_file"
                ok "Built native Rust binaries (chatgpt-stt, ptt-runner)"
                return 0
            else
                warn "Rust build failed; falling back to Python runtime."
            fi
        fi
    fi

    ACTIVE_RUNTIME=python
    step "3/5" "Setting up Python environment"
    local venv_dir="$INSTALL_DIR/.venv"
    local req_file="$INSTALL_DIR/requirements.txt"
    local stamp_file="$venv_dir/.requirements.sha256"

    [ -f "$req_file" ] || die "Missing requirements.txt in $INSTALL_DIR"
    local req_hash
    req_hash="$(sha256_file "$req_file")"

    if [ "$FORCE" = false ] && [ -x "$venv_dir/bin/python" ] && [ -f "$stamp_file" ] && [ "$(cat "$stamp_file")" = "$req_hash" ]; then
        ok "Python environment already up to date"
        return 0
    fi

    if have_cmd uv; then
        if [ ! -x "$venv_dir/bin/python" ] || [ ! -f "$stamp_file" ] || [ "$FORCE" = true ]; then
            run_with_spinner "Creating virtual environment (uv)" uv venv --clear --python python3 "$venv_dir"
        fi
        run_with_spinner "Installing Python dependencies (uv)" uv pip install --python "$venv_dir/bin/python" --quiet -r "$req_file"
    else
        if [ ! -x "$venv_dir/bin/python" ] || [ ! -f "$stamp_file" ] || [ "$FORCE" = true ]; then
            if ! run_with_spinner "Creating virtual environment (venv)" python3 -m venv --clear "$venv_dir"; then
                die "Failed to create venv. Run: $(pkg_hint "python3-venv") (or install uv)"
            fi
        fi
        run_with_spinner "Upgrading pip" "$venv_dir/bin/pip" install --quiet --upgrade pip
        run_with_spinner "Installing Python dependencies (pip)" "$venv_dir/bin/pip" install --quiet -r "$req_file"
    fi

    printf '%s\n' "$req_hash" > "$stamp_file"
    ok "Installed Python dependencies (websockets, curl_cffi)"
}

install_launcher() {
    step "4/5" "Installing CLI launcher"
    mkdir -p "$BIN_DIR"
    local launcher="$BIN_DIR/chatgpt-stt"
    if [ "$ACTIVE_RUNTIME" = "rust" ]; then
        cat > "$launcher" <<EOF
#!/usr/bin/env sh
exec "$INSTALL_DIR/target/release/chatgpt-stt" "\$@"
EOF
    else
        cat > "$launcher" <<EOF
#!/usr/bin/env sh
exec "$INSTALL_DIR/.venv/bin/python" "$INSTALL_DIR/chatgpt_stt.py" "\$@"
EOF
    fi
    chmod 0755 "$launcher"
    ok "Installed launcher $launcher ($ACTIVE_RUNTIME)"

    if [ "$INSTALL_EXTENSION" = true ]; then
        install_gnome_extension
    elif [ "$INSTALL_EXTENSION" = auto ]; then
        if have_cmd gnome-shell || have_cmd gnome-extensions || [ -d "$EXT_DIR" ] || [[ "${XDG_CURRENT_DESKTOP:-}" == *GNOME* ]]; then
            install_gnome_extension
        else
            info "GNOME Shell not detected; skipping Caps Lock extension (pass --with-extension to force)"
        fi
    fi
}

install_xkb_caps_f13() {
    local xkb_dir="$HOME/.config/xkb"
    local sym_dir="$xkb_dir/symbols"
    local rules_dir="$xkb_dir/rules"
    mkdir -p "$sym_dir" "$rules_dir"

    cat > "$sym_dir/chatgpt_stt" <<'EOF'
partial modifier_keys
xkb_symbols "caps_f13" {
    replace key <CAPS> { [ F13 ] };
    modifier_map none { <CAPS> };
};
EOF

    python3 -B - "$rules_dir/evdev" <<'PY'
import sys
from pathlib import Path

evdev_path = Path(sys.argv[1])
begin = "// BEGIN chatgpt-stt caps_f13"
end = "// END chatgpt-stt caps_f13"
block = f"{begin}\n! option = symbols\n  custom:caps_f13 = +chatgpt_stt(caps_f13)\n{end}\n"

if evdev_path.exists():
    text = evdev_path.read_text()
    if begin in text and end in text:
        pre = text.split(begin, 1)[0]
        post = text.split(end, 1)[1].lstrip("\n")
        new_text = pre + block + post
    else:
        new_text = block + "\n" + text
        if "! include %S/evdev" not in new_text:
            new_text = new_text.rstrip("\n") + "\n\n! include %S/evdev\n"
else:
    new_text = block + "\n! include %S/evdev\n"

evdev_path.write_text(new_text)
PY
    ok "Configured user-local XKB Caps Lock -> F13 mapping in $xkb_dir"
}

remove_xkb_caps_f13() {
    local xkb_dir="$HOME/.config/xkb"
    local sym_file="$xkb_dir/symbols/chatgpt_stt"
    local evdev_file="$xkb_dir/rules/evdev"

    if [ -f "$sym_file" ]; then
        rm -f "$sym_file"
        ok "Removed XKB symbol file $sym_file"
    fi
    if [ -f "$evdev_file" ]; then
        python3 -B - "$evdev_file" <<'PY'
import sys
from pathlib import Path

evdev_path = Path(sys.argv[1])
begin = "// BEGIN chatgpt-stt caps_f13"
end = "// END chatgpt-stt caps_f13"
text = evdev_path.read_text()
if begin in text and end in text:
    pre = text.split(begin, 1)[0]
    post = text.split(end, 1)[1].lstrip("\n")
    remaining = (pre + post).strip()
    if not remaining or remaining == "! include %S/evdev":
        evdev_path.unlink()
    else:
        evdev_path.write_text(remaining + "\n")
PY
        ok "Cleaned XKB rules in $xkb_dir/rules"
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
        ok "Restored GNOME xkb-options"
    fi
}

install_gnome_extension() {
    local src_ext="$INSTALL_DIR/gnome-extension"
    [ -d "$src_ext" ] || { warn "gnome-extension/ not found in $INSTALL_DIR; skipping extension install."; return 0; }

    install_xkb_caps_f13
    rm -f "$INSTALL_DIR/ptt_runner.py"

    local changed=false
    if [ ! -f "$EXT_DIR/extension.js" ] || ! cmp -s "$src_ext/extension.js" "$EXT_DIR/extension.js" || \
       [ ! -f "$EXT_DIR/metadata.json" ] || ! cmp -s "$src_ext/metadata.json" "$EXT_DIR/metadata.json"; then
        changed=true
    fi

    mkdir -p "$EXT_DIR"
    cp "$src_ext/extension.js" "$src_ext/metadata.json" "$EXT_DIR/"

    local runner_path
    if [ "$ACTIVE_RUNTIME" = "rust" ]; then
        runner_path="$INSTALL_DIR/target/release/ptt-runner"
    else
        runner_path="$INSTALL_DIR/gnome-extension/ptt_runner.py"
    fi

    python3 -B - "$EXT_DIR/config.json" "$runner_path" <<'PY'
import json, sys
from pathlib import Path
Path(sys.argv[1]).write_text(json.dumps({"runner": sys.argv[2]}, indent=2) + "\n")
PY
    ok "Installed GNOME Caps Lock (F13 push-to-talk) extension to $EXT_DIR"

    if [ "$changed" = true ] && pgrep -x gnome-shell >/dev/null 2>&1; then
        EXT_CACHED_OLD=true
        NEEDS_LOGOUT=true
        warn "GNOME Shell is running and may still cache the previous extension until you log out and log back in."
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

check_auth_and_chatgpt() {
    if [ -n "${CHATGPT_ACCESS_TOKEN:-}" ] && [ -n "${CHATGPT_ACCOUNT_ID:-}" ]; then
        ok "Auth: configured via CHATGPT_ACCESS_TOKEN / CHATGPT_ACCOUNT_ID"
        return 0
    fi

    local auth_file="$HOME/.codex/auth.json"
    if [ ! -f "$auth_file" ]; then
        AUTH_OK=false
        warn "Auth: ~/.codex/auth.json not found"
        if have_cmd codex; then
            info "  Run 'codex login' (or sign in via the ChatGPT desktop app) to create it."
        else
            info "  Sign in with the ChatGPT/Codex desktop app or Codex CLI to create ~/.codex/auth.json."
        fi
        return 0
    fi

    local auth_report
    auth_report="$(python3 -B - "$auth_file" <<'PY'
import base64, json, os, stat, sys, time
from pathlib import Path

p = Path(sys.argv[1])
mode = stat.S_IMODE(p.stat().st_mode)
perm_warn = " (warning: file is group/world-readable, recommend chmod 600)" if (mode & 0o077) else ""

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
    print(f"OK:Auth token present (expiry unreadable){perm_warn}")
    sys.exit(0)

remaining = int(exp - time.time())
if remaining <= 0:
    print(f"ERR:Access token in ~/.codex/auth.json is EXPIRED — open the ChatGPT desktop app or run 'codex login' to refresh{perm_warn}")
else:
    hrs, rem = divmod(remaining, 3600)
    mins = rem // 60
    print(f"OK:Auth token valid (expires in {hrs}h {mins}m){perm_warn}")
PY
)"
    case "$auth_report" in
        OK:*)  ok "${auth_report#OK:}" ;;
        ERR:*) AUTH_OK=false; warn "${auth_report#ERR:}" ;;
        *)     AUTH_OK=false; warn "$auth_report" ;;
    esac

    if have_cmd codex; then
        ok "Codex CLI found ($(command -v codex))"
    elif [ -d "/Applications/ChatGPT.app" ] || have_cmd chatgpt || [ -d "$HOME/.config/ChatGPT" ]; then
        ok "ChatGPT desktop app detected"
    fi
}

verify_install() {
    step "5/5" "Verifying installation & runtime readiness"
    export PYTHONDONTWRITEBYTECODE=1
    local launcher="$BIN_DIR/chatgpt-stt"

    [ -x "$launcher" ] || die "Launcher missing or not executable: $launcher"

    if [ "$ACTIVE_RUNTIME" = "rust" ] && [ -x "$INSTALL_DIR/target/release/chatgpt-stt" ]; then
        ok "Native Rust binaries verified ($INSTALL_DIR/target/release/chatgpt-stt, ptt-runner)"
    else
        local venv_py="$INSTALL_DIR/.venv/bin/python"
        [ -x "$venv_py" ] || die "Virtualenv Python missing: $venv_py"
        "$venv_py" -B -c '
import websockets
from websockets.asyncio.client import CONNECTING, ClientConnection
from websockets.datastructures import Headers
import curl_cffi.requests
' || die "Required Python dependencies failed to import inside $INSTALL_DIR/.venv"
        ok "Python dependencies verified (websockets, curl_cffi)"
    fi

    local st_out
    st_out="$(PYTHONDONTWRITEBYTECODE=1 "$launcher" --selftest)" || die "chatgpt-stt --selftest failed"
    [ "$st_out" = "selftest ok" ] || die "Unexpected selftest output: $st_out"
    ok "chatgpt-stt --selftest passed"

    PYTHONDONTWRITEBYTECODE=1 "$launcher" --help >/dev/null || die "chatgpt-stt --help failed"
    ok "chatgpt-stt --help passed"

    if [ "$INSTALL_EXTENSION" != false ] && [ -d "$EXT_DIR" ]; then
        [ -f "$EXT_DIR/extension.js" ] || die "Missing $EXT_DIR/extension.js"
        [ -f "$EXT_DIR/metadata.json" ] || die "Missing $EXT_DIR/metadata.json"
        [ -f "$EXT_DIR/config.json" ] || die "Missing $EXT_DIR/config.json"
        [ -f "$HOME/.config/xkb/symbols/chatgpt_stt" ] || die "Missing ~/.config/xkb/symbols/chatgpt_stt"
        [ -f "$HOME/.config/xkb/rules/evdev" ] || die "Missing ~/.config/xkb/rules/evdev"
        local expected_runner
        if [ -x "$INSTALL_DIR/target/release/ptt-runner" ] && [ "$ACTIVE_RUNTIME" = "rust" ]; then
            expected_runner="$INSTALL_DIR/target/release/ptt-runner"
        else
            expected_runner="$INSTALL_DIR/gnome-extension/ptt_runner.py"
            python3 -B -c "import ast, sys; ast.parse(open(sys.argv[1]).read())" "$expected_runner" || die "ptt_runner.py syntax check failed"
        fi
        [ -x "$expected_runner" ] || die "Runner missing or not executable: $expected_runner"
        python3 -B -c "import json, sys; json.loads(open(sys.argv[1]).read())" "$EXT_DIR/metadata.json" || die "Invalid extension metadata.json"
        python3 -B -c "import json, sys; cfg = json.loads(open(sys.argv[1]).read()); assert cfg.get('runner') == sys.argv[2]" "$EXT_DIR/config.json" "$expected_runner" || die "Invalid extension config.json"
        if have_cmd node; then
            node --check "$EXT_DIR/extension.js" >/dev/null 2>&1 || die "extension.js syntax check failed"
        fi
        ok "Extension files & XKB F13 mapping verified ($EXT_UUID -> $(basename "$expected_runner"))"

        if have_cmd gnome-extensions; then
            local ext_state
            ext_state="$(gnome-extensions info "$EXT_UUID" 2>/dev/null | awk -F': ' '/^ *State:/{print $2; exit}' || true)"
            if [ "$ext_state" = "ACTIVE" ] || [ "$ext_state" = "ENABLED" ]; then
                if have_cmd journalctl && journalctl --user -n 50 --no-pager 2>/dev/null | grep -E "ChatGPT STT.*(Failed to register|TRIGGER_RELEASE is undefined)" >/dev/null 2>&1; then
                    warn "GNOME extension is $ext_state, but recent logs show F13 accelerator registration failed; check journalctl --user -n 50"
                else
                    ok "GNOME extension runtime state: $ext_state"
                fi
            else
                NEEDS_LOGOUT=true
                warn "GNOME extension runtime state: ${ext_state:-not loaded in current session} (log out/in to activate)"
            fi
        fi
        if have_cmd gsettings; then
            local xkb_opts
            xkb_opts="$(gsettings get org.gnome.desktop.input-sources xkb-options 2>/dev/null || true)"
            if [[ "$xkb_opts" == *"custom:caps_f13"* ]]; then
                ok "GNOME xkb-options includes custom:caps_f13"
            else
                info "GNOME xkb-options will apply custom:caps_f13 when the extension activates"
            fi
        fi
    fi

    case ":$PATH:" in
        *":$BIN_DIR:"*)
            ok "PATH includes $BIN_DIR"
            ;;
        *)
            NEEDS_SHELL_RELOAD=true
            warn "$BIN_DIR is not in your current PATH"
            local rc_file=""
            if [ -n "${ZSH_VERSION:-}" ] || [[ "${SHELL:-}" == */zsh ]]; then
                rc_file="$HOME/.zshrc"
            elif [ -n "${BASH_VERSION:-}" ] || [[ "${SHELL:-}" == */bash ]]; then
                rc_file="$HOME/.bashrc"
            else
                rc_file="$HOME/.profile"
            fi
            local export_line="export PATH=\"$BIN_DIR:\$PATH\""
            if [ "$CHECK_ONLY" = false ] && [ -n "$rc_file" ]; then
                if [ ! -f "$rc_file" ] || ! grep -Fq "$BIN_DIR" "$rc_file" 2>/dev/null; then
                    printf '\n# Added by chatgpt-stt installer\n%s\n' "$export_line" >> "$rc_file"
                    SHELL_RC_UPDATED="$rc_file"
                    ok "Added $BIN_DIR to $rc_file"
                else
                    SHELL_RC_UPDATED="$rc_file"
                    info "PATH entry already in $rc_file"
                fi
            fi
            ;;
    esac

    if have_cmd ffmpeg; then
        ok "ffmpeg found ($(command -v ffmpeg))"
    else
        warn "ffmpeg not found — needed for audio file decoding & --mode batch ($(pkg_hint ffmpeg))"
    fi

    if have_cmd parec; then
        ok "parec found ($(command -v parec))"
    else
        warn "parec not found — needed for --live microphone capture ($(pkg_hint pulseaudio-utils))"
    fi

    check_auth_and_chatgpt
}

print_summary() {
    if [ "$AUTH_OK" = true ]; then
        printf '\n%s┌──────────────────────────────────────────────────────────┐%s\n' "$C_GREEN" "$C_RESET"
        printf '%s│%s  %schatgpt-stt is ready%s                                    %s│%s\n' "$C_GREEN" "$C_RESET" "$C_BOLD" "$C_RESET" "$C_GREEN" "$C_RESET"
        printf '%s└──────────────────────────────────────────────────────────┘%s\n' "$C_GREEN" "$C_RESET"
    else
        printf '\n%s┌──────────────────────────────────────────────────────────┐%s\n' "$C_YELLOW" "$C_RESET"
        printf '%s│%s  %schatgpt-stt installed (authentication required)%s         %s│%s\n' "$C_YELLOW" "$C_RESET" "$C_BOLD" "$C_RESET" "$C_YELLOW" "$C_RESET"
        printf '%s└──────────────────────────────────────────────────────────┘%s\n' "$C_YELLOW" "$C_RESET"
    fi
    [ -n "$INSTALLED_SHA" ] && printf '  Commit:   %s\n' "$INSTALLED_SHA"
    printf '  Install:  %s\n' "$INSTALL_DIR"
    printf '  Command:  %s\n' "$BIN_DIR/chatgpt-stt"

    if [ "$AUTH_OK" = false ] || [ "$NEEDS_LOGOUT" = true ] || [ "$NEEDS_SHELL_RELOAD" = true ]; then
        printf '\n%sNext steps:%s\n' "$C_BOLD" "$C_RESET"
        if [ "$AUTH_OK" = false ]; then
            printf '  • Sign in with the ChatGPT/Codex desktop app or run `codex login` to refresh ~/.codex/auth.json.\n'
        fi
        if [ "$NEEDS_SHELL_RELOAD" = true ]; then
            if [ -n "$SHELL_RC_UPDATED" ]; then
                printf '  • Reload your shell:  source %s\n' "$SHELL_RC_UPDATED"
            else
                printf '  • Add to PATH:        export PATH="%s:$PATH"\n' "$BIN_DIR"
            fi
        fi
        if [ "$NEEDS_LOGOUT" = true ]; then
            printf '  • Log out and log back in so GNOME Shell loads the Caps Lock extension (%s).\n' "$EXT_UUID"
        fi
    fi

    printf '\n  Try: %schatgpt-stt --help%s\n' "$C_CYAN" "$C_RESET"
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
        [ -d "$INSTALL_DIR" ] || die "chatgpt-stt is not installed at $INSTALL_DIR"
        if [ -d "$INSTALL_DIR/.git" ]; then
            INSTALLED_SHA="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
            ok "Installed at $INSTALL_DIR ($INSTALLED_SHA)"
        else
            ok "Installed at $INSTALL_DIR"
        fi
        if [ -x "$INSTALL_DIR/target/release/chatgpt-stt" ] && [ "$RUNTIME_MODE" != "python" ]; then
            ACTIVE_RUNTIME=rust
        else
            ACTIVE_RUNTIME=python
        fi
        verify_install
        print_summary
        exit 0
    fi

    sync_repo
    setup_runtime
    install_launcher
    verify_install
    print_summary
}

main "$@"
