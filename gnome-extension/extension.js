import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const IFACE_XML = `
<node>
  <interface name="org.t2.DictationCapsLock">
    <method name="GetCapsLockState">
      <arg type="b" direction="out" name="active"/>
    </method>
    <method name="ToggleCapsLock">
      <arg type="b" direction="out" name="active"/>
    </method>
    <method name="TypeText">
      <arg type="s" direction="in" name="text"/>
      <arg type="b" direction="out" name="injected"/>
    </method>
  </interface>
</node>`;

const LEGACY_TERMINALS = new Set([
    'xterm',
    'uxterm',
    'urxvt',
    'rxvt',
    'rxvt-unicode',
    'st',
    'st-256color',
]);

const MODERN_TERMINALS = new Set([
    'gnome-terminal',
    'gnome-terminal-server',
    'kgx',
    'org.gnome.console',
    'ptyxis',
    'org.gnome.ptyxis',
    'kitty',
    'alacritty',
    'konsole',
    'wezterm',
    'org.wezfurlong.wezterm',
    'xfce4-terminal',
    'tilix',
    'terminator',
    'mate-terminal',
    'lxterminal',
    'foot',
    'ghostty',
    'com.mitchellh.ghostty',
    'rio',
    'sakura',
    'guake',
    'tilda',
    'qterminal',
    'hyper',
    'tabby',
    'warp',
]);

export default class DictationCapsLockExtension extends Extension {
    enable() {
        this._timeoutIds = new Set();
        const seat = global.stage.context.get_backend().get_default_seat();
        this._keymap = seat.get_keymap();
        this._virtualDevice = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);

        this._dbusImpl = Gio.DBusExportedObject.wrapJSObject(IFACE_XML, this);
        this._dbusImpl.export(Gio.DBus.session, '/org/t2/DictationCapsLock');
        this._busOwnerId = Gio.bus_own_name(
            Gio.BusType.SESSION,
            'org.t2.DictationCapsLock',
            Gio.BusNameOwnerFlags.NONE,
            null,
            null,
            null,
        );
    }

    disable() {
        if (this._timeoutIds) {
            for (const id of this._timeoutIds) {
                GLib.source_remove(id);
            }
            this._timeoutIds.clear();
            this._timeoutIds = null;
        }
        if (this._dbusImpl) {
            this._dbusImpl.unexport();
            this._dbusImpl = null;
        }
        if (this._busOwnerId) {
            Gio.bus_unown_name(this._busOwnerId);
            this._busOwnerId = 0;
        }
        this._virtualDevice = null;
        this._keymap = null;
    }

    GetCapsLockState() {
        return Boolean(this._keymap?.get_caps_lock_state());
    }

    ToggleCapsLock() {
        const wasOn = Boolean(this._keymap?.get_caps_lock_state());
        if (!this._virtualDevice) {
            return wasOn;
        }
        const keyval = Clutter.KEY_Caps_Lock ?? 0xffe5;
        this._sendChord([keyval], 15);
        return !wasOn;
    }

    TypeText(text) {
        if (!text) {
            return false;
        }
        if (Main.inputMethod && Main.inputMethod.currentFocus) {
            try {
                Main.inputMethod.commit(text);
                return true;
            } catch (e) {
                logError(e, 'dictation-capslock@t2: Main.inputMethod.commit failed');
            }
        }

        const focusWin = global.display.get_focus_window();
        if (!focusWin || !this._virtualDevice) {
            return false;
        }
        const wmClass = (focusWin.get_wm_class() ?? '').toLowerCase();
        if (wmClass === 'f10-dictation') {
            return false;
        }
        this._sendPasteChordForClass(wmClass);
        return true;
    }

    _sendPasteChordForClass(wmClass) {
        const ctrl = Clutter.KEY_Control_L ?? 0xffe3;
        const shift = Clutter.KEY_Shift_L ?? 0xffe1;
        const vKey = Clutter.KEY_v ?? 0x0076;
        const insertKey = Clutter.KEY_Insert ?? 0xff63;

        if (LEGACY_TERMINALS.has(wmClass)) {
            this._sendChord([shift, insertKey], 20);
        } else if (MODERN_TERMINALS.has(wmClass)) {
            this._sendChord([ctrl, shift, vKey], 20);
        } else {
            this._sendChord([ctrl, vKey], 20);
        }
    }

    _sendChord(keyvals, releaseDelayMs) {
        if (!this._virtualDevice || keyvals.length === 0) {
            return;
        }
        const baseUs = GLib.get_monotonic_time();
        for (let i = 0; i < keyvals.length; i++) {
            this._virtualDevice.notify_keyval(
                baseUs + i * 1000,
                keyvals[i],
                Clutter.KeyState.PRESSED,
            );
        }
        const timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, releaseDelayMs, () => {
            this._timeoutIds?.delete(timeoutId);
            if (this._virtualDevice) {
                const relBaseUs = GLib.get_monotonic_time();
                for (let j = keyvals.length - 1; j >= 0; j--) {
                    this._virtualDevice.notify_keyval(
                        relBaseUs + (keyvals.length - 1 - j) * 1000,
                        keyvals[j],
                        Clutter.KeyState.RELEASED,
                    );
                }
            }
            return GLib.SOURCE_REMOVE;
        });
        this._timeoutIds?.add(timeoutId);
    }
}
