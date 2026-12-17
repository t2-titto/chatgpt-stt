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
            Main.notify('ChatGPT STT', 'Mutter TRIGGER_RELEASE is unavailable in this GNOME Shell version.');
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
            Main.notify('ChatGPT STT', `Could not register ${ACCELERATOR} push-to-talk shortcut.`);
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

        Main.notify('ChatGPT STT', 'Ready. Hold Caps Lock to speak, release to transcribe.');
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

        Main.notify('ChatGPT STT', 'Recording… release Caps Lock to transcribe.');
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
        Main.notify('ChatGPT STT', 'Transcribing…');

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
        if (!this._disabled)
            Main.notify('ChatGPT STT', message);
    }

    _handleResult(stdout, stderr) {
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
            this._finishWithError('No speech was detected.');
            return;
        }

        St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text);
        const currentWindow = global.display.get_focus_window();
        if (this._focusedWindow && currentWindow === this._focusedWindow) {
            try {
                this._pasteClipboard();
                Main.notify('ChatGPT STT', result.recording_limit_reached
                    ? 'Recording limit reached. Transcript inserted.'
                    : 'Transcript inserted.');
            } catch (error) {
                logError(error, 'ChatGPT STT: paste failed');
                Main.notify('ChatGPT STT', 'Transcript copied, but automatic paste failed. Press Ctrl+V.');
            }
        } else {
            Main.notify('ChatGPT STT', 'Transcript copied. Focus changed; paste it with Ctrl+V.');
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
