import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// The running game's patches and cheats: off until turned on.
Controls.ScrollView {
    id: root

    required property string gameId
    property bool active: false
    property var codes: null
    property var on: ({})

    // Read once wanted: it may take the disc.
    onActiveChanged: {
        if (active) {
            on = Backend.call("codesOn") ?? {};
            if (!codes) {
                Backend.ask("codes", {id: gameId}, (ok, error) => {
                    root.codes = ok ?? {patches: [], cheats: []};
                });
            }
        }
    }

    function turn(id: string, value: var): void {
        Backend.call("code", value === null ? {id: id} : {id: id, value: value});
        on = Backend.call("codesOn") ?? {};
    }

    ListView {
        id: list
        clip: true
        reuseItems: true
        model: root.codes ? root.codes.patches.map(c => Object.assign({section: i18nc("@title:group", "Patches")}, c)).concat(root.codes.cheats.map(c => Object.assign({section: c.group || i18nc("@title:group", "Cheats")}, c))) : []
        delegate: Column {
            id: row
            required property var modelData
            required property int index
            width: ListView.view.width
            Kirigami.ListSectionHeader {
                width: parent.width
                visible: row.index === 0 || list.model[row.index - 1]?.section !== row.modelData.section
                text: row.modelData.section
            }
            Controls.ItemDelegate {
                id: code
                readonly property var modelData: row.modelData
                readonly property bool isOn: root.on[modelData.id] !== undefined
                readonly property bool choice: modelData.options.length > 0 || !!modelData.range
                readonly property int first: modelData.options.length > 0 ? modelData.options[0][1] : modelData.range ? modelData.range[0] : 0
                width: parent.width
                enabled: !modelData.whyNot
                onClicked: root.turn(modelData.id, isOn ? null : first)
                Accessible.name: modelData.name
                contentItem: RowLayout {
                    spacing: Kirigami.Units.largeSpacing
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0
                        Controls.Label {
                            Layout.fillWidth: true
                            text: code.modelData.name
                            elide: Text.ElideRight
                        }
                        Controls.Label {
                            Layout.fillWidth: true
                            visible: text.length > 0
                            text: code.modelData.whyNot ?? code.modelData.description ?? ""
                            textFormat: Text.PlainText
                            wrapMode: Text.Wrap
                            font: Kirigami.Theme.smallFont
                            opacity: 0.7
                        }
                    }
                    Controls.ComboBox {
                        visible: code.isOn && code.modelData.options.length > 0
                        model: code.modelData.options.map(o => o[0])
                        currentIndex: code.modelData.options.findIndex(o => o[1] === root.on[code.modelData.id])
                        onActivated: i => root.turn(code.modelData.id, code.modelData.options[i][1])
                    }
                    Controls.SpinBox {
                        visible: code.isOn && !!code.modelData.range
                        from: code.modelData.range?.[0] ?? 0
                        to: code.modelData.range?.[1] ?? 0
                        value: root.on[code.modelData.id] ?? 0
                        onValueModified: root.turn(code.modelData.id, value)
                    }
                    Controls.Switch {
                        checked: code.isOn
                        onToggled: root.turn(code.modelData.id, checked ? code.first : null)
                    }
                }
            }
        }

        Kirigami.PlaceholderMessage {
            anchors.centerIn: parent
            width: parent.width - Kirigami.Units.gridUnit * 4
            visible: !!root.codes && list.count === 0
            text: i18n("No cheats are known for this game")
        }
        Controls.BusyIndicator {
            anchors.centerIn: parent
            visible: !root.codes
            running: visible
        }
    }
}
