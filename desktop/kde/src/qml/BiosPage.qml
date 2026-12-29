import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

FormCard.FormCardPage {
    id: page

    property var bioses: []

    title: i18nc("@title", "BIOS")

    function refresh(): void {
        bioses = Backend.call("bioses") ?? [];
    }
    function region(r: string): string {
        return ({
                "NTSC-U": i18n("North America"),
                "PAL": i18n("Europe and Australia"),
                "NTSC-J": i18n("Japan and Asia"),
                "NTSC-Asia": i18n("Asia"),
                "NTSC-China": i18n("China"),
                "any": i18n("Every region"),
            })[r] ?? i18n("Unknown region");
    }
    Component.onCompleted: refresh()

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            if (name === "library") {
                page.refresh();
            }
        }
    }

    Controls.Label {
        Layout.fillWidth: true
        Layout.maximumWidth: Kirigami.Units.gridUnit * 30
        Layout.alignment: Qt.AlignHCenter
        Layout.margins: Kirigami.Units.gridUnit
        wrapMode: Text.Wrap
        text: i18n("The software of the console itself, which games start with. Each game takes the best one for its region, unless you choose another on its page. The open-source ones work with many games; the folders with the BIOSes of your own consoles are in the settings.")
    }

    Repeater {
        model: ["ps1", "ps2"]
        delegate: ColumnLayout {
            id: section
            required property string modelData
            readonly property var list: page.bioses.filter(b => b.console === modelData)
            Layout.fillWidth: true
            spacing: 0
            FormCard.FormHeader {
                title: section.modelData === "ps2" ? "PlayStation 2" : "PlayStation"
            }
            FormCard.FormCard {
                FormCard.FormPlaceholderMessageDelegate {
                    visible: section.list.length === 0
                    text: i18n("No BIOS")
                }
                Repeater {
                    model: section.list
                    delegate: FormCard.FormTextDelegate {
                        required property var modelData
                        text: modelData.name
                        description: [modelData.version, modelData.date, page.region(modelData.region), modelData.openSource ? i18n("Open source") : modelData.verified === true ? i18n("Known good copy") : modelData.verified === false ? i18n("Not a known good copy") : ""].filter(Boolean).join(" · ")
                        Controls.ToolTip.text: modelData.file
                        Controls.ToolTip.visible: hovered
                        Controls.ToolTip.delay: Kirigami.Units.toolTipDelay
                    }
                }
            }
        }
    }
}
