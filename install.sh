#!/usr/bin/env bash
# One-line installer & updater for chatgpt-stt:
#   curl -fsSL https://raw.githubusercontent.com/t2-titto/chatgpt-stt/main/install.sh | bash
set -euo pipefail

REPO_URL="${CHATGPT_STT_REPO_URL:-https://github.com/t2-titto/chatgpt-stt.git}"
BRANCH="${CHATGPT_STT_BRANCH:-main}"
INSTALL_DIR="${CHATGPT_STT_HOME:-$HOME/.local/opt/chatgpt-stt}"
BIN_DIR="${CHATGPT_STT_BIN_DIR:-$HOME/.local/bin}"
FORCE=false
CHECK_ONLY=false
UNINSTALL=false

if [ -t 1 ] && [ -z "${NO_COLOR:-}" ]; then
    C_RESET=$'\033[0m'
    C_BOLD=$'\033[1m'
    C_GREEN=$'\033[32m'
    C_YELLOW=$'\033[33m'
    C_RED=$'\033[31m'
    C_CYAN=$'\033[36m'
else
    C_RESET=""
    C_BOLD=""
    C_GREEN=""
    C_YELLOW=""
    C_RED=""
    C_CYAN=""
fi

info() { printf '%s[info]%s %s\n' "$C_CYAN" "$C_RESET" "$*"; }
ok()   { printf '%s[ok]%s   %s\n' "$C_GREEN" "$C_RESET" "$*"; }
warn() { printf '%s[warn]%s %s\n' "$C_YELLOW" "$C_RESET" "$*" >&2; }
err()  { printf '%s[err]%s  %s\n' "$C_RED" "$C_RESET" "$*" >&2; }
die()  { err "$*"; exit 1; }

usage() {
    cat <<'EOF'
chatgpt-stt installer & updater

Usage:
  install.sh [options]

Options:
  --dir <path>       Install directory (default: ~/.local/opt/chatgpt-stt)
  --bin-dir <path>   Launcher bin directory (default: ~/.local/bin)
  --branch <name>    Git branch to track (default: main)
  --force            Reinstall/reset if target directory is dirty or diverged
  --check, --status  Verify current installation and run selftest without modifying
  --uninstall        Remove installed files and launcher
  -h, --help         Show this help message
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
        --force)
            FORCE=true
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

have_cmd() { command -v "$1" >/dev/null 2>&1; }

sha256_file() {
    python3 - "$1" <<'PY'
import hashlib, sys
from pathlib import Path
print(hashlib.sha256(Path(sys.argv[1]).read_bytes()).hexdigest())
PY
}

do_uninstall() {
    local removed=false
    if [ -e "$BIN_DIR/chatgpt-stt" ] || [ -L "$BIN_DIR/chatgpt-stt" ]; then
        rm -f "$BIN_DIR/chatgpt-stt"
        ok "Removed launcher $BIN_DIR/chatgpt-stt"
        removed=true
    fi
    if [ -d "$INSTALL_DIR" ]; then
        rm -rf "$INSTALL_DIR"
        ok "Removed install directory $INSTALL_DIR"
        removed=true
    fi
    if [ "$removed" = false ]; then
        info "chatgpt-stt is not installed at $INSTALL_DIR or $BIN_DIR/chatgpt-stt"
    else
        ok "chatgpt-stt uninstalled."
    fi
}

check_prereqs() {
    local missing=()
    have_cmd git || missing+=("git")
    have_cmd python3 || missing+=("python3")
    if [ "${#missing[@]}" -gt 0 ]; then
        die "Missing required tool(s): ${missing[*]}. Install them with your package manager (e.g. apt install ${missing[*]}) and re-run."
    fi

    if ! python3 -c 'import sys; sys.exit(0 if sys.version_info >= (3, 10) else 1)'; then
        local pyver
        pyver="$(python3 --version 2>&1 || true)"
        die "Python 3.10+ is required (found: ${pyver})."
    fi
}

verify_install() {
    local launcher="$BIN_DIR/chatgpt-stt"
    local venv_py="$INSTALL_DIR/.venv/bin/python"

    [ -x "$launcher" ] || die "Launcher missing or not executable: $launcher"
    [ -x "$venv_py" ] || die "Virtualenv Python missing: $venv_py"

    info "Running verification checks..."
    local st_out
    st_out="$("$launcher" --selftest)" || die "chatgpt-stt --selftest failed"
    [ "$st_out" = "selftest ok" ] || die "Unexpected selftest output: $st_out"
    ok "chatgpt-stt --selftest passed"

    "$launcher" --help >/dev/null || die "chatgpt-stt --help failed"
    ok "chatgpt-stt --help passed"

    "$venv_py" -c '
import websockets
from websockets.asyncio.client import CONNECTING, ClientConnection
from websockets.datastructures import Headers
import curl_cffi.requests
' || die "Required Python dependencies failed to import inside $INSTALL_DIR/.venv"
    ok "Python dependencies verified (websockets, curl_cffi)"
}

check_runtime_env() {
    printf '\n'
    info "Runtime readiness:"

    case ":$PATH:" in
        *":$BIN_DIR:"*)
            ok "PATH includes $BIN_DIR"
            ;;
        *)
            warn "$BIN_DIR is not in your current PATH."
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
                    ok "Added $BIN_DIR to $rc_file (run: source $rc_file)"
                else
                    info "PATH entry already present in $rc_file (open a new shell or run: source $rc_file)"
                fi
            else
                info "Add to your shell config: $export_line"
            fi
            ;;
    esac

    if have_cmd ffmpeg; then
        ok "ffmpeg found ($(command -v ffmpeg))"
    else
        warn "ffmpeg not found — needed for file decoding and --mode batch (install via your package manager)"
    fi

    if have_cmd parec; then
        ok "parec found ($(command -v parec))"
    else
        warn "parec not found — needed for --live microphone capture (usually in pulseaudio-utils)"
    fi

    if [ -n "${CHATGPT_ACCESS_TOKEN:-}" ] && [ -n "${CHATGPT_ACCOUNT_ID:-}" ]; then
        ok "Auth configured via CHATGPT_ACCESS_TOKEN / CHATGPT_ACCOUNT_ID"
    elif [ -f "$HOME/.codex/auth.json" ]; then
        ok "Auth file found at ~/.codex/auth.json"
    else
        warn "No auth found at ~/.codex/auth.json (sign in with Codex CLI or ChatGPT desktop app, or set CHATGPT_ACCESS_TOKEN & CHATGPT_ACCOUNT_ID)"
    fi
}

sync_repo() {
    if [ ! -e "$INSTALL_DIR" ]; then
        info "Installing chatgpt-stt into $INSTALL_DIR..."
        mkdir -p "$(dirname "$INSTALL_DIR")"
        git clone --branch "$BRANCH" --single-branch "$REPO_URL" "$INSTALL_DIR"
        local sha
        sha="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
        ok "Downloaded chatgpt-stt ($sha)"
        return 0
    fi

    if [ ! -d "$INSTALL_DIR/.git" ]; then
        if [ "$FORCE" = true ]; then
            local backup="${INSTALL_DIR}.bak.$(date +%Y%m%d%H%M%S)"
            warn "$INSTALL_DIR is not a git repository; moving it to $backup"
            mv "$INSTALL_DIR" "$backup"
            git clone --branch "$BRANCH" --single-branch "$REPO_URL" "$INSTALL_DIR"
            local sha
            sha="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
            ok "Installed fresh copy of chatgpt-stt ($sha)"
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

    info "Checking for updates..."
    if ! git -C "$INSTALL_DIR" fetch --quiet origin "$BRANCH"; then
        warn "Could not reach $REPO_URL to check for updates; continuing with local checkout."
        return 0
    fi

    if [ -n "$dirty" ] && [ "$FORCE" = true ]; then
        warn "Resetting local modifications in $INSTALL_DIR (--force)..."
        git -C "$INSTALL_DIR" reset --hard "origin/$BRANCH"
        ok "Reset to origin/$BRANCH ($(git -C "$INSTALL_DIR" rev-parse --short HEAD))"
        return 0
    fi

    local local_sha remote_sha base_sha local_short remote_short
    local_sha="$(git -C "$INSTALL_DIR" rev-parse HEAD)"
    remote_sha="$(git -C "$INSTALL_DIR" rev-parse "origin/$BRANCH")"
    base_sha="$(git -C "$INSTALL_DIR" merge-base HEAD "origin/$BRANCH" 2>/dev/null || true)"
    local_short="$(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
    remote_short="$(git -C "$INSTALL_DIR" rev-parse --short "origin/$BRANCH")"

    if [ "$local_sha" = "$remote_sha" ]; then
        ok "chatgpt-stt is already installed and up to date ($local_short)."
    elif [ "$local_sha" = "$base_sha" ]; then
        info "Update available ($local_short -> $remote_short). Updating..."
        git -C "$INSTALL_DIR" checkout -q "$BRANCH" 2>/dev/null || true
        git -C "$INSTALL_DIR" pull --ff-only --quiet origin "$BRANCH"
        ok "Updated chatgpt-stt to $remote_short."
    elif [ "$remote_sha" = "$base_sha" ]; then
        warn "Local checkout ($local_short) is ahead of origin/$BRANCH ($remote_short). Skipping pull."
    else
        if [ "$FORCE" = true ]; then
            warn "Local checkout diverged from origin/$BRANCH; resetting (--force)..."
            git -C "$INSTALL_DIR" reset --hard "origin/$BRANCH"
            ok "Reset chatgpt-stt to $remote_short."
        else
            die "Local checkout ($local_short) has diverged from origin/$BRANCH ($remote_short). Re-run with --force to reset."
        fi
    fi
}

setup_venv() {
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

    info "Setting up Python virtual environment..."
    if have_cmd uv; then
        if [ ! -x "$venv_dir/bin/python" ] || [ "$FORCE" = true ]; then
            uv venv --clear --python python3 "$venv_dir" >/dev/null
        fi
        uv pip install --python "$venv_dir/bin/python" --quiet -r "$req_file"
    else
        if [ ! -x "$venv_dir/bin/python" ] || [ "$FORCE" = true ]; then
            python3 -m venv --clear "$venv_dir" || die "Failed to create venv. On Debian/Ubuntu, install python3-venv or uv."
        fi
        "$venv_dir/bin/pip" install --quiet --upgrade pip
        "$venv_dir/bin/pip" install --quiet -r "$req_file"
    fi

    printf '%s\n' "$req_hash" > "$stamp_file"
    ok "Installed Python dependencies into $venv_dir"
}

install_launcher() {
    mkdir -p "$BIN_DIR"
    local launcher="$BIN_DIR/chatgpt-stt"
    cat > "$launcher" <<EOF
#!/usr/bin/env sh
exec "$INSTALL_DIR/.venv/bin/python" "$INSTALL_DIR/chatgpt_stt.py" "\$@"
EOF
    chmod 0755 "$launcher"
    ok "Installed launcher $launcher"
}

main() {
    if [ "$UNINSTALL" = true ]; then
        do_uninstall
        exit 0
    fi

    check_prereqs

    if [ "$CHECK_ONLY" = true ]; then
        [ -d "$INSTALL_DIR" ] || die "chatgpt-stt is not installed at $INSTALL_DIR"
        if [ -d "$INSTALL_DIR/.git" ]; then
            info "Installed commit: $(git -C "$INSTALL_DIR" rev-parse --short HEAD)"
        fi
        verify_install
        check_runtime_env
        exit 0
    fi

    sync_repo
    setup_venv
    install_launcher
    verify_install
    check_runtime_env

    printf '\n%schatgpt-stt is ready!%s Run: chatgpt-stt --help\n' "$C_BOLD$C_GREEN" "$C_RESET"
}

main "$@"
