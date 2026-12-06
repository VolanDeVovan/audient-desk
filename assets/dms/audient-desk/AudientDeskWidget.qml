import QtQuick
import Quickshell
import Quickshell.Io
import qs.Common
import qs.Services
import qs.Widgets
import qs.Modules.Plugins
import qs.DCommon.Widgets

// The DMS bar widget of audient-desk (spec §8.7). `audient-desk watch --json`
// prints the driver's state as one JSON line now and on every change; every
// action is one CLI call, so the widget holds no state of its own.
PluginComponent {
    id: root

    popoutWidth: 380
    popoutHeight: 0

    property var dev: null
    property var presets: []
    property string listedFor: "\u0000"
    readonly property var mon: dev ? dev.desk.monitor : null
    readonly property real off: -128

    function db(v) {
        if (v === null || v === undefined || v <= -127.5)
            return "−∞";
        return (v > 0 ? "+" : v < 0 ? "−" : "") + Math.abs(v).toFixed(1);
    }

    function icon() {
        if (!dev)
            return "speaker_group";
        if (mon.cut)
            return "volume_off";
        if (mon.dim || mon.listen !== "stereo")
            return "volume_down";
        return "volume_up";
    }

    // The headphone level is known only when this program set it or the card
    // reported it; after a knob turn a step starts from −∞ (spec §6.3).
    function phonesKnown() {
        return mon && (mon.phones_origin === "app" || mon.phones_origin === "hardware");
    }

    // The wheel steps the volume the knob changed last, as the tray does.
    function knobTarget() {
        return mon && mon.knob_last === "phones" ? "phones" : "speakers";
    }

    // Wheel deltas come in eighths of a degree, 120 to a notch; a touchpad
    // sends many small ones. Whole notches become 1 dB steps.
    property real wheelRest: 0
    function wheel(dy) {
        wheelOn(knobTarget(), dy);
    }
    // The daemon resolves a step from the level it knows then; this
    // widget's copy may be behind the knob.
    function wheelOn(target, dy) {
        wheelRest += dy;
        const steps = wheelRest > 0 ? Math.floor(wheelRest / 120) : Math.ceil(wheelRest / 120);
        if (steps === 0)
            return;
        wheelRest -= steps * 120;
        run(["volume", target, (steps > 0 ? "+" : "") + steps]);
    }

    function phonesKey() {
        if (!dev)
            return "";
        for (const o of dev.desk.outputs)
            if (o.key === "phones")
                return o.source.mix !== undefined ? o.source.mix : "";
        return "";
    }

    // ---- driver -----------------------------------------------------------

    Process {
        id: watcher
        command: ["audient-desk", "watch", "--json"]
        running: true
        stdout: SplitParser {
            onRead: line => {
                try {
                    const e = JSON.parse(line);
                    if (e.status) {
                        root.dev = e.status.devices.length > 0 ? e.status.devices[0] : null;
                        // The list changes with a save or a load, not with
                        // every fader move.
                        const p = root.dev ? String(root.dev.preset) : "";
                        if (p !== root.listedFor) {
                            root.listedFor = p;
                            presetList.running = true;
                        }
                    }
                } catch (err) {}
            }
        }
        onExited: {
            root.dev = null;
            retry.restart();
        }
    }

    Timer {
        id: retry
        interval: 5000
        onTriggered: watcher.running = true
    }

    Process {
        id: presetList
        command: root.dev ? ["audient-desk", "--device", root.dev.id, "preset", "list", "--json"] : ["audient-desk", "preset", "list", "--json"]
        property var found: []
        stdout: SplitParser {
            onRead: line => {
                try {
                    presetList.found = JSON.parse(line).map(p => p.name);
                } catch (err) {}
            }
        }
        onStarted: found = []
        onExited: root.presets = found
    }

    // One command at a time, in order. A newer level for the same target
    // replaces the one waiting, so a dragged slider sends its latest value;
    // anything else (a toggle, a wheel step) keeps its place.
    property var pending: []

    Process {
        id: runner
        onExited: {
            if (root.pending.length > 0) {
                command = root.pending[0];
                root.pending = root.pending.slice(1);
                running = true;
            }
        }
    }

    function run(cmd) {
        // The card shown, by name: with two connected a command without
        // one is refused as ambiguous.
        if (dev)
            cmd = ["--device", dev.id].concat(cmd);
        if (runner.running) {
            const c = ["audient-desk"].concat(cmd);
            const at = c[1] === "--device" ? 3 : 1;
            const absolute = c[at] === "volume" && /dB$/.test(c[at + 2]);
            const rest = absolute ? pending.filter(p => !(p[at] === "volume" && p[at + 1] === c[at + 1] && /dB$/.test(p[at + 2]))) : pending;
            pending = rest.concat([c]);
            return;
        }
        runner.command = ["audient-desk"].concat(cmd);
        runner.running = true;
    }

    // ---- bar --------------------------------------------------------------

    horizontalBarPill: Component {
        MouseArea {
            implicitWidth: pill.implicitWidth
            implicitHeight: pill.implicitHeight
            acceptedButtons: Qt.MiddleButton
            onClicked: root.run(["cut", "toggle"])
            onWheel: wheel => root.wheel(wheel.angleDelta.y)

            Row {
                id: pill
                spacing: Theme.spacingXS

                DIcon {
                    name: root.icon()
                    size: root.iconSize
                    color: root.dev && root.mon.cut ? Theme.error : Theme.surfaceText
                    opacity: root.dev ? 1 : 0.5
                    anchors.verticalCenter: parent.verticalCenter
                }

                StyledText {
                    text: root.dev ? root.db(root.mon.level) : "—"
                    font.pixelSize: root.textSize
                    font.features: {
                        "tnum": 1
                    }
                    color: Theme.surfaceText
                    anchors.verticalCenter: parent.verticalCenter
                }
            }
        }
    }

    verticalBarPill: Component {
        MouseArea {
            implicitWidth: vpill.implicitWidth
            implicitHeight: vpill.implicitHeight
            acceptedButtons: Qt.MiddleButton
            onClicked: root.run(["cut", "toggle"])
            onWheel: wheel => root.wheel(wheel.angleDelta.y)

            Column {
                id: vpill

                DIcon {
                    name: root.icon()
                    size: root.iconSize
                    color: root.dev && root.mon.cut ? Theme.error : Theme.surfaceText
                    anchors.horizontalCenter: parent.horizontalCenter
                }

                StyledText {
                    text: root.dev ? Math.round(Math.max(root.mon.level, -99)) : "—"
                    font.pixelSize: Theme.fontSizeSmall
                    anchors.horizontalCenter: parent.horizontalCenter
                }
            }
        }
    }

    // ---- popout -----------------------------------------------------------

    component Level: Column {
        property string label
        property real level
        property string target
        spacing: Theme.spacingXS
        width: parent.width

        Row {
            width: parent.width

            StyledText {
                text: parent.parent.label
                font.pixelSize: Theme.fontSizeMedium
                color: Theme.surfaceText
                width: parent.width - value.width
            }

            StyledText {
                id: value
                text: root.db(parent.parent.level) + " dB"
                font.pixelSize: Theme.fontSizeMedium
                font.features: {
                    "tnum": 1
                }
                color: Theme.surfaceVariantText
            }
        }

        DSlider {
            id: slider
            width: parent.width
            minimum: -61
            maximum: 0
            showValue: false
            // A drag assigns `value` and would end a plain binding; this one
            // brings the slider back to the card's level on every change.
            Binding on value {
                value: Math.max(-61, Math.round(slider.parent.level))
            }
            // The slider's bottom notch is −∞.
            onSliderValueChanged: v => root.run(["volume", parent.target, v <= -61 ? "-128dB" : v + "dB"])

            // The wheel steps through the daemon instead of setting the
            // slider's value; clicks and drags pass through.
            MouseArea {
                anchors.fill: parent
                acceptedButtons: Qt.NoButton
                onWheel: wheel => {
                    root.wheelOn(slider.parent.target, wheel.angleDelta.y);
                    wheel.accepted = true;
                }
            }
        }
    }

    popoutContent: Component {
        PopoutComponent {
            headerText: root.dev ? root.dev.name : "audient-desk"
            detailsText: !root.dev ? "No interface, or the driver is not running." : root.dev.preset ? "Preset " + root.dev.preset + (root.dev.preset_changed ? " · changed" : "") : ""
            showCloseButton: true

            Column {
                width: parent.width
                spacing: Theme.spacingL
                visible: root.dev !== null

                Level {
                    label: "Speakers"
                    level: root.mon ? root.mon.level : root.off
                    target: "speakers"
                }

                Level {
                    label: root.phonesKnown() ? "Headphones" : "Headphones · set on the interface"
                    level: root.phonesKnown() ? root.mon.phones : root.off
                    target: "phones"
                }

                Row {
                    spacing: Theme.spacingM

                    DToggle {
                        text: "Quieter"
                        checked: root.mon ? root.mon.dim : false
                        onClicked: root.run(["dim", "toggle"])
                    }

                    DToggle {
                        text: "Mute speakers"
                        checked: root.mon ? root.mon.cut : false
                        onClicked: root.run(["cut", "toggle"])
                    }
                }

                Column {
                    width: parent.width
                    spacing: Theme.spacingXS

                    StyledText {
                        text: "Headphones play"
                        font.pixelSize: Theme.fontSizeMedium
                        color: Theme.surfaceVariantText
                    }

                    DButtonGroup {
                        readonly property var mixes: root.dev ? root.dev.desk.mixes : []
                        model: mixes.map(m => m.key === "main" ? "M" : m.key.toUpperCase())
                        currentIndex: mixes.findIndex(m => m.key === root.phonesKey())
                        onSelectionChanged: (index, selected) => {
                            if (selected && mixes[index])
                                root.run(["set", "output.phones.source", mixes[index].key]);
                        }
                    }
                }

                DDropdown {
                    width: parent.width
                    text: "Preset"
                    options: root.presets
                    currentValue: root.dev && root.dev.preset ? root.dev.preset : ""
                    onValueChanged: v => root.run(["preset", "load", v])
                }

                DButton {
                    text: "Open mixer"
                    // Not through the runner: the window's process lives
                    // as long as the window, and would hold every command
                    // behind it.
                    onClicked: Quickshell.execDetached(["audient-desk", "mixer"])
                }
            }
        }
    }
}
