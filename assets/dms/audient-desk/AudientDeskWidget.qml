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
                        presetList.running = true;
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
        command: ["audient-desk", "preset", "list"]
        property var found: []
        stdout: SplitParser {
            onRead: line => presetList.found.push(line.replace(/ \(built in\)$/, ""))
        }
        onStarted: found = []
        onExited: root.presets = found
    }

    // One command at a time; a newer one replaces the one waiting, so a
    // dragged slider sends its latest value, not every step.
    property var pending: null

    Process {
        id: runner
        onExited: {
            if (root.pending) {
                command = root.pending;
                root.pending = null;
                running = true;
            }
        }
    }

    function run(cmd) {
        if (runner.running) {
            pending = ["audient-desk"].concat(cmd);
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
            onWheel: wheel => root.run(["volume", "speakers", wheel.angleDelta.y > 0 ? "+1" : "-1"])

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
        Column {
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
            width: parent.width
            minimum: -61
            maximum: 0
            showValue: false
            value: Math.max(-61, Math.round(parent.level))
            // The slider's bottom notch is −∞.
            onSliderValueChanged: v => root.run(["volume", parent.target, v <= -61 ? "-128dB" : v + "dB"])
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
                    label: "Headphones"
                    level: root.mon ? root.mon.phones : root.off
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
                    onClicked: root.run(["mixer"])
                }
            }
        }
    }
}
