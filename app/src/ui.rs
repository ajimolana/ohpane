//! The overlay drawn above the video: capsule, nav pill, status card and the
//! Settings sheet stand-in. Icons are the stroke paths from
//! docs/design-reference/shell.html.

slint::slint! {
    #[edition = "1.19"]
    component Icon inherits Path {
        stroke: white;
        stroke-width: 1.8px;
        viewbox-width: 24;
        viewbox-height: 24;
        width: 18px;
        height: 18px;
    }

    component CapBtn inherits Rectangle {
        in property <string> d;
        in property <string> d2;
        in property <string> d3;
        // Fire on press instead of release: phone buttons should feel instant.
        in property <bool> on-press;
        callback clicked;
        width: 30px; height: 30px; border-radius: 15px;
        background: ta.pressed ? #ffffff40 : ta.has-hover ? #ffffff26 : transparent;
        animate background { duration: 120ms; }
        Icon { commands: root.d; }
        if root.d2 != "": Icon { commands: root.d2; }
        if root.d3 != "": Icon { commands: root.d3; }
        ta := TouchArea {
            clicked => { if (!root.on-press) { root.clicked(); } }
            pointer-event(e) => {
                if (root.on-press && e.kind == PointerEventKind.down && e.button == PointerEventButton.left) { root.clicked(); }
            }
        }
    }

    component GuideStep inherits HorizontalLayout {
        in property <int> number;
        in property <string> title;
        in property <string> body;
        spacing: 12px;
        Rectangle {
            width: 24px; height: 24px; border-radius: 12px; y: 0;
            background: #0a84ff;
            Text { text: root.number; color: white; font-size: 13px; font-weight: 600; }
        }
        VerticalLayout {
            spacing: 6px;
            Text { text: root.title; color: white; font-size: 14px; font-weight: 600; wrap: word-wrap; }
            Text { text: root.body; color: #aeaeb2; font-size: 12.5px; wrap: word-wrap; }
        }
    }

    export component Overlay inherits Window {
        in property <length> phone-x;
        in property <length> phone-w;
        in property <length> pic-y;
        in property <length> pic-h;
        in property <bool> capsule-shown: true;
        in property <bool> status-shown: true;
        in property <string> status-title: "iPhone not connected";
        in property <string> status-detail: "";
        in-out property <bool> sheet-open: false;
        // Locked: the capsule offers Unlock in place of Power.
        in property <bool> phone-locked: false;
        // Nothing arriving from the iPhone: the picture is frozen.
        in property <bool> stalled: false;
        // The unlock sequence is running (it takes a few seconds).
        in property <bool> unlocking: false;
        // ohpane settings (this app, not the iPhone).
        in property <bool> pin-saved: false;
        in property <bool> sound-available: false;
        in property <bool> pc-sound: false;
        callback pin-change;
        callback pin-remove;
        callback sound-toggle;
        // Step-by-step connection guide, opened from the status card.
        in-out property <bool> guide-open: false;
        in property <bool> guide-offered: true;
        // Notch or Dynamic Island, in window coordinates.
        in property <bool> cutout-shown: false;
        in property <bool> cutout-island: false;
        in property <length> cutout-x;
        in property <length> cutout-y;
        in property <length> cutout-w;
        in property <length> cutout-h;
        in property <length> cutout-r;
        callback start-drag;
        callback close-app;
        callback minimize;
        callback vol-down;
        callback vol-up;
        callback power;
        callback unlock;
        callback swipe-left;
        callback swipe-right;
        callback home;
        callback recent;
        // Temporary PIN prompt (Stage 3); Stage 4's Settings sheet replaces it.
        in-out property <bool> pin-open: false;
        in-out property <string> pin-text;
        in property <string> pin-error;
        callback pin-submit(string);
        callback pin-cancel;
        // PC volume bar, shown for a moment when the volume buttons change it.
        in property <bool> volume-shown: false;
        in property <float> volume-level: 1;
        background: transparent;

        // Capsule above the phone.
        Rectangle {
            x: (root.width - self.width) / 2; y: 6px;
            width: 245px; height: 36px; border-radius: 18px;
            background: #1c1c1ee6;
            opacity: root.capsule-shown ? 1 : 0;
            animate opacity { duration: 180ms; }
            // The capsule's empty space moves the window (no separate grip).
            TouchArea {
                mouse-cursor: move;
                pointer-event(e) => { if (e.kind == PointerEventKind.down && e.button == PointerEventButton.left) { root.start-drag(); } }
            }
            HorizontalLayout {
                padding-left: 8px; padding-right: 8px; padding-top: 3px; padding-bottom: 3px; spacing: 8px; alignment: center;
                CapBtn { d: "M4 10v4h3.5L12 18V6L7.5 10H4z"; d2: "M16 12h5"; on-press: true; clicked => { root.vol-down(); } }
                CapBtn { d: "M4 10v4h3.5L12 18V6L7.5 10H4z"; d2: "M15.5 12h5M18 9.5v5"; on-press: true; clicked => { root.vol-up(); } }
                if !root.phone-locked: CapBtn { d: "M12 3v8"; d2: "M7 6.5a8 8 0 1 0 10 0"; on-press: true; clicked => { root.power(); } }
                // Unlock with the saved PIN (asks for it the first time).
                if root.phone-locked: CapBtn { d: "M5 13a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2z"; d2: "M8 11V7a4 4 0 0 1 7.8-1.2"; clicked => { root.unlock(); } }
                Rectangle {
                    width: 1px;
                    Rectangle { y: (parent.height - self.height) / 2; width: 1px; height: 20px; background: #ffffff33; }
                }
                CapBtn {
                    d: "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z";
                    d2: "M9 12a3 3 0 1 0 6 0a3 3 0 1 0 -6 0";
                    clicked => { root.sheet-open = !root.sheet-open; }
                }
                CapBtn { d: "M6 12h12"; clicked => { root.minimize(); } }
                CapBtn { d: "M6 6l12 12M18 6L6 18"; clicked => { root.close-app(); } }
            }
        }

        // Notch (flush with the top, rounded bottom) or island (floating pill).
        if root.cutout-shown: Rectangle {
            x: root.cutout-x; y: root.cutout-y; width: root.cutout-w; height: root.cutout-h;
            background: black;
            border-top-left-radius: root.cutout-island ? root.cutout-r : 0;
            border-top-right-radius: root.cutout-island ? root.cutout-r : 0;
            border-bottom-left-radius: root.cutout-r;
            border-bottom-right-radius: root.cutout-r;
        }

        // PC volume, just below the notch.
        Rectangle {
            x: root.phone-x + (root.phone-w - self.width) / 2; y: root.pic-y + 44px;
            width: 180px; height: 32px; border-radius: 16px;
            background: #1c1c1ee6;
            opacity: root.volume-shown ? 1 : 0;
            animate opacity { duration: 160ms; }
            HorizontalLayout {
                padding-left: 10px; padding-right: 14px; spacing: 8px; alignment: stretch;
                Rectangle {
                    width: 18px;
                    Icon { commands: "M4 10v4h3.5L12 18V6L7.5 10H4z"; }
                }
                Rectangle {
                    y: (parent.height - 6px) / 2; height: 6px; border-radius: 3px;
                    background: #ffffff40;
                    Rectangle {
                        x: 0; width: parent.width * root.volume-level; height: parent.height;
                        border-radius: 3px; background: white;
                        animate width { duration: 90ms; }
                    }
                }
            }
        }

        // Frozen picture (Wi-Fi dropped): dim it and say so, so it is not
        // mistaken for a live screen. Clears by itself when data flows again.
        Rectangle {
            x: root.phone-x; width: root.phone-w;
            y: root.pic-y; height: root.pic-h;
            border-radius: root.phone-w * 0.11;
            background: #00000099;
            opacity: root.stalled && !root.status-shown ? 1 : 0;
            visible: self.opacity > 0;
            animate opacity { duration: 200ms; }
            Rectangle {
                width: stall-text.preferred-width + 32px; height: 36px;
                border-radius: 18px;
                background: #1c1c1ef2;
                stall-text := Text { text: "Connection lost · Reconnecting…"; color: white; font-size: 13px; font-weight: 600; }
            }
        }

        // "Unlocking…" while the saved PIN is being entered, so the wait for
        // the screen and Face ID does not look like nothing happened.
        Rectangle {
            x: root.phone-x + (root.phone-w - self.width) / 2;
            y: root.pic-y + (root.pic-h - self.height) / 2;
            width: unlock-text.preferred-width + 32px; height: 36px;
            border-radius: 18px;
            background: #1c1c1ef2;
            opacity: root.unlocking && !root.stalled && !root.status-shown ? 1 : 0;
            visible: self.opacity > 0;
            animate opacity { duration: 200ms; }
            unlock-text := Text { text: "Unlocking…"; color: white; font-size: 13px; font-weight: 600; }
        }

        // Status text, straight on the black picture while there is no video.
        if root.status-shown && !root.guide-open: VerticalLayout {
            x: root.phone-x + 30px; width: root.phone-w - 60px;
            y: root.pic-y + (root.pic-h - self.preferred-height) / 2;
            height: self.preferred-height;
            spacing: 8px;
            Text { text: root.status-title; color: white; font-size: 17px; font-weight: 600; horizontal-alignment: center; wrap: word-wrap; }
            if root.status-detail != "": Text { text: root.status-detail; color: #aeaeb2; font-size: 13px; horizontal-alignment: center; wrap: word-wrap; }
        }

        // "How to connect", at the bottom of the picture.
        if root.status-shown && root.guide-offered && !root.guide-open: Rectangle {
            x: root.phone-x + 30px; width: root.phone-w - 60px;
            y: root.pic-y + root.pic-h - 36px - self.height; height: 40px;
            border-radius: 12px;
            background: how.pressed ? #0a6fd6 : how.has-hover ? #0a7cf0 : #0a84ff;
            Text { text: "How to connect"; color: white; font-size: 14px; font-weight: 600; }
            how := TouchArea { mouse-cursor: pointer; clicked => { root.guide-open = true; } }
        }

        // Connection guide: slides up from the bottom of the picture.
        Rectangle {
            x: root.phone-x; width: root.phone-w;
            y: root.pic-y; height: root.pic-h;
            clip: true;
            border-radius: root.phone-w * 0.11;
            // Only the open/close progress animates; the position follows a
            // resize at once, so a closed sheet never shows while resizing.
            property <float> guide-t: root.guide-open ? 1 : 0;
            animate guide-t { duration: 320ms; easing: ease-out; }
            guide := Rectangle {
                x: 10px; width: parent.width - 20px;
                y: parent.height - (parent.height - 44px) * parent.guide-t;
                height: parent.height - 54px;
                visible: parent.guide-t > 0;
                border-radius: 28px;
                background: #1c1c1ef7;
                TouchArea { }
                VerticalLayout {
                    padding: 18px; padding-bottom: 14px; spacing: 10px;
                    Text { text: "Connect your iPhone"; color: white; font-size: 18px; font-weight: 600; }
                    Flickable {
                        content-height: steps.preferred-height;
                        steps := VerticalLayout {
                            width: parent.width;
                            spacing: 14px;
                            Text { text: "With a cable"; color: #0a84ff; font-size: 13px; font-weight: 600; }
                            for step[i] in [
                                { title: "Install Apple Devices (one time)", body: "Open the Microsoft Store on this PC, search for Apple Devices and install it (free). It adds the driver Windows needs to talk to an iPhone. You never have to open Apple Devices: it can stay closed. iTunes works too." },
                                { title: "Plug in and trust (one time)", body: "Connect the iPhone with a USB cable and unlock it. When it asks \"Trust This Computer?\", tap Trust and enter your passcode." },
                                { title: "Turn on Developer Mode (one time)", body: "On the iPhone open Settings > Privacy & Security > Developer Mode, switch it on and restart. After the restart, unlock and tap Turn On. ohpane makes this switch appear: if it is missing, check that the iPhone is plugged in and unlocked, then look again." },
                                { title: "Wait a moment", body: "ohpane connects by itself and the screen appears here. From now on, just open ohpane and plug in, or use Wi-Fi below." },
                            ]: GuideStep { number: i + 1; title: step.title; body: step.body; }
                            Rectangle { height: 1px; background: #ffffff1f; }
                            Text { text: "Without a cable (Wi-Fi)"; color: #0a84ff; font-size: 13px; font-weight: 600; }
                            for step[i] in [
                                { title: "Connect once with a cable", body: "Follow the steps above one time. ohpane then remembers the iPhone for Wi-Fi." },
                                { title: "Same Wi-Fi network", body: "Put the iPhone and this PC on the same Wi-Fi network." },
                                { title: "Keep the iPhone awake", body: "Unplug the cable and unlock the iPhone. ohpane finds it over Wi-Fi. A locked iPhone cannot be found; plugging in always works." },
                            ]: GuideStep { number: i + 1; title: step.title; body: step.body; }
                        }
                    }
                    Rectangle {
                        height: 40px; border-radius: 12px;
                        background: gdone.has-hover ? #3a3a3c : #2c2c2e;
                        Text { text: "Done"; color: white; font-size: 14px; }
                        gdone := TouchArea { clicked => { root.guide-open = false; } }
                    }
                }
            }
        }

        // ohpane settings: a sheet over a dimmed iPhone picture, titled as
        // this app's, so it is not mistaken for something on the iPhone.
        Rectangle {
            x: root.phone-x; width: root.phone-w;
            y: root.pic-y; height: root.pic-h;
            border-radius: root.phone-w * 0.11;
            background: #000000b8;
            opacity: root.sheet-open ? 1 : 0;
            visible: self.opacity > 0;
            animate opacity { duration: 160ms; }
            TouchArea { clicked => { root.sheet-open = false; } }
        }
        // The sheet slides up from the bottom of the picture, like the guide.
        Rectangle {
            x: root.phone-x; width: root.phone-w;
            y: root.pic-y; height: root.pic-h;
            clip: true;
            border-radius: root.phone-w * 0.11;
            property <float> sheet-t: root.sheet-open ? 1 : 0;
            animate sheet-t { duration: 320ms; easing: ease-out; }
            Rectangle {
                x: 10px; width: parent.width - 20px;
                height: panel.preferred-height;
                y: parent.height - (self.height + 10px) * parent.sheet-t;
                visible: parent.sheet-t > 0;
                border-radius: 28px;
                background: #2c2c2e;
                TouchArea { }
                panel := VerticalLayout {
                    padding: 20px; padding-bottom: 22px; spacing: 12px;
                    VerticalLayout {
                        spacing: 2px;
                        Text { text: "ohpane settings"; color: white; font-size: 16px; font-weight: 600; }
                        Text { text: "For this app on your PC, not your iPhone."; color: #8e8e93; font-size: 12px; wrap: word-wrap; }
                    }
                    Rectangle { height: 1px; background: #ffffff1a; }
                    // Unlock PIN.
                    VerticalLayout {
                        spacing: 8px;
                        VerticalLayout {
                            spacing: 2px;
                            Text { text: "Unlock PIN"; color: white; font-size: 14px; }
                            Text { text: root.pin-saved ? "Saved on this PC, encrypted for your Windows account." : "Not set. The unlock button asks for it."; color: #8e8e93; font-size: 12px; wrap: word-wrap; }
                        }
                        HorizontalLayout {
                            spacing: 8px; alignment: start;
                            Rectangle {
                                width: 76px; height: 30px; border-radius: 8px;
                                background: ch.has-hover ? #48484a : #3a3a3c;
                                Text { text: root.pin-saved ? "Change" : "Set PIN"; color: #0a84ff; font-size: 13px; }
                                ch := TouchArea { clicked => { root.pin-change(); } }
                            }
                            if root.pin-saved: Rectangle {
                                width: 76px; height: 30px; border-radius: 8px;
                                background: rm.has-hover ? #48484a : #3a3a3c;
                                Text { text: "Remove"; color: #ff453a; font-size: 13px; }
                                rm := TouchArea { clicked => { root.pin-remove(); } }
                            }
                        }
                    }
                    Rectangle { height: 1px; background: #ffffff1a; }
                    // iPhone sound on this PC.
                    if root.sound-available: HorizontalLayout {
                        spacing: 10px;
                        VerticalLayout {
                            alignment: center; spacing: 2px; horizontal-stretch: 1;
                            Text { text: "iPhone sound on this PC"; color: white; font-size: 14px; wrap: word-wrap; }
                            Text { text: "When something plays, the iPhone's own volume goes to 0. Alt+A switches this."; color: #8e8e93; font-size: 12px; wrap: word-wrap; }
                        }
                        Rectangle {
                            width: 46px; height: 28px; border-radius: 14px; y: (parent.height - self.height) / 2;
                            background: root.pc-sound ? #30d158 : #48484a;
                            animate background { duration: 150ms; }
                            Rectangle {
                                width: 24px; height: 24px; border-radius: 12px; y: 2px;
                                x: root.pc-sound ? parent.width - self.width - 2px : 2px;
                                animate x { duration: 150ms; easing: ease-out; }
                                background: white;
                            }
                            TouchArea { clicked => { root.sound-toggle(); } }
                        }
                    }
                    Rectangle {
                        height: 40px; border-radius: 12px;
                        background: sdone.has-hover ? #48484a : #3a3a3c;
                        Text { text: "Done"; color: white; font-size: 14px; }
                        sdone := TouchArea { clicked => { root.sheet-open = false; } }
                    }
                }
            }
        }

        // Temporary PIN prompt, inside the picture.
        if root.pin-open: Rectangle {
            x: root.phone-x + 24px; width: root.phone-w - 48px;
            y: root.pic-y + root.pic-h * 0.30; height: 214px;
            border-radius: 24px;
            background: #1c1c1ef7;
            TouchArea { }
            VerticalLayout {
                padding: 20px; spacing: 10px;
                Text { text: "Unlock PIN"; color: white; font-size: 17px; font-weight: 600; }
                Text {
                    text: "Your iPhone passcode, saved on this PC encrypted for your Windows account only. The unlock button uses it.";
                    color: #aeaeb2; font-size: 12px; wrap: word-wrap;
                }
                Rectangle {
                    height: 38px; border-radius: 10px; background: #2c2c2e;
                    border-width: 1px; border-color: input.has-focus ? #0a84ff : #3a3a3c;
                    input := TextInput {
                        x: 12px; width: parent.width - 24px;
                        input-type: password;
                        text <=> root.pin-text;
                        color: white; font-size: 16px;
                        vertical-alignment: center;
                        accepted => { root.pin-submit(self.text); }
                        init => { self.focus(); }
                    }
                }
                Text { text: root.pin-error; color: #ff453a; font-size: 12px; height: root.pin-error == "" ? 0px : self.preferred-height; }
                HorizontalLayout {
                    spacing: 10px;
                    Rectangle {
                        height: 36px; border-radius: 10px;
                        background: cancel.has-hover ? #3a3a3c : #2c2c2e;
                        Text { text: "Cancel"; color: white; font-size: 14px; }
                        cancel := TouchArea { clicked => { root.pin-cancel(); } }
                    }
                    Rectangle {
                        height: 36px; border-radius: 10px;
                        background: save.has-hover ? #0a7cf0 : #0a84ff;
                        Text { text: "Save and unlock"; color: white; font-size: 14px; }
                        save := TouchArea { clicked => { root.pin-submit(root.pin-text); } }
                    }
                }
            }
        }

        // Nav pill below the phone.
        Rectangle {
            x: (root.width - self.width) / 2; y: root.height - 42px;
            width: 160px; height: 36px; border-radius: 18px;
            background: #1c1c1ee6;
            HorizontalLayout {
                padding-top: 3px; padding-bottom: 3px; spacing: 8px; alignment: center;
                CapBtn { d: "M14 6l-6 6 6 6"; on-press: true; clicked => { root.swipe-left(); } }
                CapBtn { d: "M10 6l6 6-6 6"; on-press: true; clicked => { root.swipe-right(); } }
                CapBtn { d: "M4 11l8-7 8 7"; d2: "M6 10v9h12v-9"; d3: "M10 19v-5h4v5"; on-press: true; clicked => { root.home(); } }
                CapBtn { d: "M7 10a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2z"; d2: "M4 15V7a2 2 0 0 1 2-2h9"; on-press: true; clicked => { root.recent(); } }
            }
        }
    }
}
