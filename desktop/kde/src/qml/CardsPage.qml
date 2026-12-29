import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

FormCard.FormCardPage {
    id: page

    property var found: ({ps1: [], ps2: []})
    property var server: ({})

    title: i18nc("@title", "Memory Cards")

    function refresh(): void {
        server = Backend.call("server") ?? {};
        for (const s of ["ps1", "ps2"]) {
            Backend.ask("cards", {console: s}, (ok, error) => {
                page.found = Object.assign({}, page.found, {[s]: ok ?? []});
            });
        }
    }
    Component.onCompleted: refresh()

    Repeater {
        model: ["ps1", "ps2"]
        delegate: ColumnLayout {
            id: section
            required property string modelData
            Layout.fillWidth: true
            spacing: 0
            FormCard.FormHeader {
                title: section.modelData === "ps2" ? "PlayStation 2" : "PlayStation"
            }
            FormCard.FormCard {
                Repeater {
                    model: page.found[section.modelData]
                    delegate: FormCard.FormButtonDelegate {
                        id: card
                        required property var modelData
                        text: modelData.name
                        icon.name: modelData.id.startsWith("server:") ? "folder-cloud-symbolic" : "media-flash-symbolic"
                        description: modelData.error ? modelData.error : !modelData.formatted ? i18n("Not formatted: a game does it the first time") : i18nc("%1: saves, %2: free space", "%1, %2 free", i18np("%1 save", "%1 saves", modelData.saves.length), Backend.size(modelData.free))
                        onClicked: applicationWindow().pageStack.push(Qt.resolvedUrl("CardPage.qml"), {
                            system: section.modelData,
                            cardId: modelData.id,
                            name: modelData.name,
                        })
                    }
                }
                FormCard.FormDelegateSeparator {}
                FormCard.FormButtonDelegate {
                    text: i18nc("@action:button", "New Card…")
                    icon.name: "list-add-symbolic"
                    onClicked: {
                        create.system = section.modelData;
                        create.server = false;
                        create.open();
                    }
                }
                FormCard.FormButtonDelegate {
                    visible: !!page.server.user
                    text: i18nc("@action:button", "New Card on the Server…")
                    icon.name: "folder-cloud-symbolic"
                    onClicked: {
                        create.system = section.modelData;
                        create.server = true;
                        create.open();
                    }
                }
                FormCard.FormButtonDelegate {
                    text: i18nc("@action:button", "Import a Card File…")
                    icon.name: "document-import-symbolic"
                    onClicked: {
                        importer.system = section.modelData;
                        importer.open();
                    }
                }
            }
        }
    }

    FileDialog {
        id: importer
        property string system
        title: i18nc("@title:window", "Import a Memory Card")
        nameFilters: system === "ps2" ? [i18n("PlayStation 2 memory cards (*.ps2 *.mc2 *.bin)"), i18n("All files (*)")] : [i18n("PlayStation memory cards (*.mcd *.mcr *.mc *.srm *.bin)"), i18n("All files (*)")]
        onAccepted: {
            Backend.call("importCard", {console: system, file: Backend.path(selectedFile)});
            page.refresh();
        }
    }

    Kirigami.PromptDialog {
        id: create
        property string system
        property bool server: false
        title: i18nc("@title:window", "New Memory Card")
        standardButtons: Kirigami.Dialog.Ok | Kirigami.Dialog.Cancel
        onOpened: {
            name.text = "";
            name.forceActiveFocus();
        }
        onAccepted: {
            Backend.call("newCard", {console: system, name: name.text, server: server});
            page.refresh();
        }
        Controls.TextField {
            id: name
            placeholderText: i18nc("@info:placeholder", "Name")
            maximumLength: 60
            onAccepted: create.accept()
        }
    }
}
