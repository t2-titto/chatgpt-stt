import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const ACCELERATOR = 'F13';
const XKB_OPTION = 'custom:caps_f13';
const SIGUSR1 = 10;
const SIGTERM = 15;
const MAX_GRAB_ATTEMPTS = 6;
const GRAB_RETRY_MS = 150;
const MIN_HOLD_US = 250_000;

export default class ChatGPTSttExtension extends Extension {
    enable() {
        this._proc = null;
        this._stopping = false;
        this._disabled = false;
        this._focusedWindow = null;
        this._pressStartedAt = 0;
        this._activatedId = 0;
        this._deactivatedId = 0;
        this._actionId = 0;
        this._grabTimerId = 0;
        this._releaseTimerId = 0;
        this._hud = null;
        this._hudDot = null;
        this._hudLabel = null;
        this._pulseTimerId = 0;
        this._pulseUp = false;

        this._inputSettings = new Gio.Settings({schema_id: 'org.gnome.desktop.input-sources'});
        this._oldXkbOptions = this._inputSettings.get_strv('xkb-options');
        this._newXkbOptions = this._oldXkbOptions.filter(opt => opt !== 'caps:none');
        if (!this._newXkbOptions.includes(XKB_OPTION))
            this._newXkbOptions.push(XKB_OPTION);

        const xkbChanged = this._newXkbOptions.join('\0') !== this._oldXkbOptions.join('\0');
        if (xkbChanged)
            this._inputSettings.set_strv('xkb-options', this._newXkbOptions);

        const releaseFlag = Meta.KeyBindingFlags.TRIGGER_RELEASE ?? 0;
        if (!releaseFlag) {
            this._restoreXkbOptions();
            logError(new Error('Meta.KeyBindingFlags.TRIGGER_RELEASE is undefined'), 'ChatGPT STT');
            return;
        }

        if (xkbChanged) {
            // Mutter applies XKB changes asynchronously; wait briefly before grabbing F13.
            this._grabTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, GRAB_RETRY_MS, () => {
                this._grabTimerId = 0;
                this._tryRegisterAccelerator(releaseFlag, 1);
                return GLib.SOURCE_REMOVE;
            });
        } else {
            this._tryRegisterAccelerator(releaseFlag, 1);
        }
    }

    _tryRegisterAccelerator(releaseFlag, attempt) {
        if (this._disabled)
            return;

        this._actionId = global.display.grab_accelerator(
            ACCELERATOR,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT | releaseFlag
        );
        if (!this._actionId) {
            if (attempt < MAX_GRAB_ATTEMPTS) {
                this._grabTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, GRAB_RETRY_MS, () => {
                    this._grabTimerId = 0;
                    this._tryRegisterAccelerator(releaseFlag, attempt + 1);
                    return GLib.SOURCE_REMOVE;
                });
                return;
            }
            this._restoreXkbOptions();
            logError(new Error(`Failed to register ${ACCELERATOR} after ${attempt} attempts`), 'ChatGPT STT');
            return;
        }

        const bindingName = Meta.external_binding_name_for_action(this._actionId);
        Main.wm.allowKeybinding(bindingName, Shell.ActionMode.NORMAL);

        this._activatedId = global.display.connect('accelerator-activated', (_display, action) => {
            if (action === this._actionId)
                this._onPress();
        });
        this._deactivatedId = global.display.connect('accelerator-deactivated', (_display, action) => {
            if (action === this._actionId)
                this._onRelease();
        });
    }

    disable() {
        this._disabled = true;
        if (this._grabTimerId) {
            GLib.source_remove(this._grabTimerId);
            this._grabTimerId = 0;
        }
        if (this._releaseTimerId) {
            GLib.source_remove(this._releaseTimerId);
            this._releaseTimerId = 0;
        }
        this._destroyHud();

        if (this._proc) {
            try {
                this._proc.send_signal(SIGTERM);
            } catch (error) {
                logError(error, 'ChatGPT STT: cancelling recorder');
            }
        }
        this._proc = null;
        this._stopping = false;
        this._focusedWindow = null;

        if (this._activatedId) {
            global.display.disconnect(this._activatedId);
            this._activatedId = 0;
        }
        if (this._deactivatedId) {
            global.display.disconnect(this._deactivatedId);
            this._deactivatedId = 0;
        }
        if (this._actionId) {
            const bindingName = Meta.external_binding_name_for_action(this._actionId);
            Main.wm.allowKeybinding(bindingName, Shell.ActionMode.NONE);
            global.display.ungrab_accelerator(this._actionId);
            this._actionId = 0;
        }
        this._restoreXkbOptions();
    }

    _restoreXkbOptions() {
        if (!this._inputSettings || !this._newXkbOptions || !this._oldXkbOptions)
            return;
        const current = this._inputSettings.get_strv('xkb-options');
        if (current.join('\0') === this._newXkbOptions.join('\0'))
            this._inputSettings.set_strv('xkb-options', this._oldXkbOptions);
        this._inputSettings = null;
    }

    _showHud(labelText, dotColor) {
        try {
            this._stopPulse();
            if (!this._hud) {
                this._hud = new St.BoxLayout({
                    reactive: false,
                    can_focus: false,
                    style: 'background-color: rgba(20, 22, 28, 0.92); border-radius: 999px; padding: 8px 16px; border: 1px solid rgba(255, 255, 255, 0.14); spacing: 10px;',
                    opacity: 0,
                });
            this._hudDot = new St.Widget({
                width: 10,
                height: 10,
                y_align: Clutter.ActorAlign.CENTER,
                style: `background-color: ${dotColor}; border-radius: 999px;`,
            });
            this._hudLabel = new St.Label({
                text: labelText,
                y_align: Clutter.ActorAlign.CENTER,
                style: 'color: #f4f4f5; font-size: 13px; font-weight: 600;',
            });
            this._hud.add_child(this._hudDot);
            this._hud.add_child(this._hudLabel);
            Main.layoutManager.addChrome(this._hud, {affectsStruts: false});

            const monitor = Main.layoutManager.primaryMonitor;
            if (monitor) {
                const x = monitor.x + Math.floor((monitor.width - this._hud.width) / 2);
                const y = monitor.y + monitor.height - 96;
                this._hud.set_position(x, y);
            }
            this._hud.set_pivot_point(0.5, 0.5);
            this._hud.set_scale(0.92, 0.92);
            this._hud.ease({
                opacity: 255,
                scale_x: 1.0,
                scale_y: 1.0,
                duration: 160,
                mode: Clutter.AnimationMode.EASE_OUT_QUAD,
            });
        } else {
            this._hudDot.set_style(`background-color: ${dotColor}; border-radius: 999px;`);
            this._hudLabel.set_text(labelText);
            const monitor = Main.layoutManager.primaryMonitor;
            if (monitor) {
                const x = monitor.x + Math.floor((monitor.width - this._hud.width) / 2);
                const y = monitor.y + monitor.height - 96;
                this._hud.set_position(x, y);
            }
        }

        this._pulseUp = false;
        this._hudDot.set_pivot_point(0.5, 0.5);
            this._pulseTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 420, () => {
                if (!this._hudDot)
                    return GLib.SOURCE_REMOVE;
                this._pulseUp = !this._pulseUp;
                this._hudDot.ease({
                    opacity: this._pulseUp ? 120 : 255,
                    scale_x: this._pulseUp ? 0.82 : 1.15,
                    scale_y: this._pulseUp ? 0.82 : 1.15,
                    duration: 380,
                    mode: Clutter.AnimationMode.EASE_IN_OUT_SINE,
                });
                return GLib.SOURCE_CONTINUE;
            });
        } catch (error) {
            logError(error, 'ChatGPT STT: HUD');
        }
    }

    _hideHud() {
        this._stopPulse();
        if (!this._hud)
            return;
        const hud = this._hud;
        this._hud = null;
        this._hudDot = null;
        this._hudLabel = null;
        hud.ease({
            opacity: 0,
            scale_x: 0.92,
            scale_y: 0.92,
            duration: 160,
            mode: Clutter.AnimationMode.EASE_IN_QUAD,
            onComplete: () => {
                Main.layoutManager.removeChrome(hud);
                hud.destroy();
            },
        });
    }

    _stopPulse() {
        if (this._pulseTimerId) {
            GLib.source_remove(this._pulseTimerId);
            this._pulseTimerId = 0;
        }
    }

    _destroyHud() {
        this._stopPulse();
        if (this._hud) {
            Main.layoutManager.removeChrome(this._hud);
            this._hud.destroy();
            this._hud = null;
            this._hudDot = null;
            this._hudLabel = null;
        }
    }

    _resolveRunnerPath() {
        const cfgFile = this.dir.get_child('config.json');
        if (cfgFile.query_exists(null)) {
            try {
                const [ok, bytes] = cfgFile.load_contents(null);
                if (ok) {
                    const cfg = JSON.parse(new TextDecoder().decode(bytes));
                    if (cfg && typeof cfg.runner === 'string' && cfg.runner.length > 0)
                        return cfg.runner;
                }
            } catch (error) {
                logError(error, 'ChatGPT STT: reading config.json');
            }
        }
        return GLib.build_filenamev([
            GLib.get_home_dir(), '.local', 'opt', 'chatgpt-stt', 'target', 'release', 'ptt-runner',
        ]);
    }

    _onPress() {
        if (this._disabled || this._stopping || this._proc)
            return;

        this._focusedWindow = global.display.get_focus_window();
        this._pressStartedAt = GLib.get_monotonic_time();
        const runner = this._resolveRunnerPath();
        const argv = runner.endsWith('.py') ? ['/usr/bin/python3', runner] : [runner];
        try {
            this._proc = Gio.Subprocess.new(
                argv,
                Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE
            );
        } catch (error) {
            logError(error, 'ChatGPT STT: starting dictation');
            this._finishWithError(`Could not start dictation: ${error.message}`);
            return;
        }

        this._showHud('Listening…', '#ef4444');
        const spawnedProc = this._proc;
        spawnedProc.communicate_utf8_async(null, null, (proc, result) => {
            let stdout = '';
            let stderr = '';
            try {
                const [ok, out, err] = proc.communicate_utf8_finish(result);
                if (this._disabled || this._proc !== proc)
                    return;
                if (!ok)
                    throw new Error('Unable to read the transcription result.');
                stdout = out ?? '';
                stderr = err ?? '';
            } catch (error) {
                if (!this._disabled && this._proc === proc)
                    this._finishWithError(error.message);
                return;
            }
            this._proc = null;
            this._stopping = false;
            this._handleResult(stdout, stderr);
        });
    }

    _onRelease() {
        if (this._disabled || !this._proc || this._stopping)
            return;

        this._stopping = true;
        this._showHud('Transcribing…', '#38bdf8');

        const targetProc = this._proc;
        const elapsedUs = GLib.get_monotonic_time() - this._pressStartedAt;
        const remainingMs = Math.max(0, Math.ceil((MIN_HOLD_US - elapsedUs) / 1000));
        if (remainingMs > 0) {
            this._releaseTimerId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, remainingMs, () => {
                this._releaseTimerId = 0;
                this._sendStopSignal(targetProc);
                return GLib.SOURCE_REMOVE;
            });
            return;
        }
        this._sendStopSignal(targetProc);
    }

    _sendStopSignal(targetProc) {
        if (this._disabled || !targetProc || this._proc !== targetProc)
            return;
        try {
            targetProc.send_signal(SIGUSR1);
        } catch (error) {
            logError(error, 'ChatGPT STT: stopping microphone');
            this._finishWithError('Could not stop microphone capture.');
        }
    }

    _finishWithError(message) {
        this._proc = null;
        this._stopping = false;
        this._focusedWindow = null;
        this._hideHud();
        logError(new Error(message), 'ChatGPT STT');
    }

    _handleResult(stdout, stderr) {
        this._hideHud();

        let result;
        try {
            result = JSON.parse(stdout.trim());
        } catch (_error) {
            const detail = stderr.trim().split('\n').pop();
            this._finishWithError(detail || 'Transcription returned no readable result.');
            return;
        }
        if (result.cancelled) {
            this._focusedWindow = null;
            return;
        }
        if (result.error) {
            this._finishWithError(String(result.error).slice(0, 240));
            return;
        }
        const text = String(result.text ?? '').trim();
        if (!text) {
            this._focusedWindow = null;
            return;
        }

        St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
        const currentWindow = global.display.get_focus_window();
        if (this._focusedWindow && currentWindow === this._focusedWindow) {
            try {
                this._pasteClipboard();
            } catch (error) {
                logError(error, 'ChatGPT STT: paste failed');
            }
        }
        this._focusedWindow = null;
    }

    _pasteClipboard() {
        const seat = Clutter.get_default_backend().get_default_seat();
        const keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        if (!keyboard)
            throw new Error('GNOME could not create a virtual keyboard for pasting.');
        const now = GLib.get_monotonic_time();
        keyboard.notify_keyval(now, Clutter.KEY_Control_L, Clutter.KeyState.PRESSED);
        keyboard.notify_keyval(now + 1, Clutter.KEY_v, Clutter.KeyState.PRESSED);
        keyboard.notify_keyval(now + 2, Clutter.KEY_v, Clutter.KeyState.RELEASED);
        keyboard.notify_keyval(now + 3, Clutter.KEY_Control_L, Clutter.KeyState.RELEASED);
    }
}
