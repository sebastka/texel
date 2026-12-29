import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// A memory card's saves.
Kirigami.ScrollablePage {
    id: page

    required property string system
    required property string cardId
    required property string name
    property var card: null
    property var others: []

    title: name

    function refresh(): void {
        Backend.ask("cards", {console: page.system}, (ok, error) => {
            page.card = (ok ?? []).find(c => c.id === page.cardId) ?? null;
            page.others = (ok ?? []).filter(c => c.id !== page.cardId);
        });
    }
    /// The list before this page is out of date.
    function changed(): void {
        refresh();
        const list = applicationWindow().pageStack.get(0);
        list.refresh?.();
    }
    Component.onCompleted: refresh()

    actions: [
        Kirigami.Action {
            text: i18nc("@action:button", "Rename…")
            icon.name: "edit-rename-symbolic"
            onTriggered: rename.open()
        },
        Kirigami.Action {
            text: i18nc("@action:button", "Export…")
            icon.name: "document-export-symbolic"
            onTriggered: exporter.open()
        },
        Kirigami.Action {
            text: i18nc("@action:button", "Delete Card…")
            icon.name: "edit-delete-symbolic"
            onTriggered: {
                remove.save = null;
                remove.open();
            }
        }
    ]

    ListView {
        id: list
        model: page.card?.saves ?? []
        delegate: Controls.ItemDelegate {
            id: save
            required property var modelData
            property int frame: 0
            readonly property var frames: (modelData.icon ?? []).map(i => Backend.icon(i))
            width: ListView.view.width
            hoverEnabled: true
            down: false
            Timer {
                running: save.frames.length > 1 && save.visible
                interval: 300
                repeat: true
                onTriggered: save.frame = (save.frame + 1) % save.frames.length
            }
            contentItem: RowLayout {
                spacing: Kirigami.Units.largeSpacing
                Image {
                    Layout.preferredWidth: Kirigami.Units.iconSizes.large
                    Layout.preferredHeight: Kirigami.Units.iconSizes.large
                    fillMode: Image.PreserveAspectFit
                    smooth: save.frames.length === 0
                    source: save.frames.length > 0 ? save.frames[save.frame] : save.modelData.picture ? "data:image/png;base64," + save.modelData.picture : ""
                }
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 0
                    Controls.Label {
                        Layout.fillWidth: true
                        text: save.modelData.title || save.modelData.id
                        textFormat: Text.PlainText
                        elide: Text.ElideRight
                    }
                    Controls.Label {
                        Layout.fillWidth: true
                        text: [save.modelData.id, Backend.size(save.modelData.size)].join(" · ")
                        textFormat: Text.PlainText
                        font: Kirigami.Theme.smallFont
                        opacity: 0.7
                        elide: Text.ElideRight
                    }
                }
                Controls.ToolButton {
                    icon.name: "edit-copy-symbolic"
                    text: i18nc("@action:button", "Copy to Another Card")
                    display: Controls.AbstractButton.IconOnly
                    enabled: page.others.length > 0
                    Controls.ToolTip.text: text
                    Controls.ToolTip.visible: hovered
                    onClicked: {
                        copies.save = save.modelData.id;
                        copies.popup();
                    }
                }
                Controls.ToolButton {
                    icon.name: "edit-delete-symbolic"
                    text: i18nc("@action:button", "Delete This Save")
                    display: Controls.AbstractButton.IconOnly
                    Controls.ToolTip.text: text
                    Controls.ToolTip.visible: hovered
                    onClicked: {
                        remove.save = save.modelData;
                        remove.open();
                    }
                }
            }
        }

        Kirigami.PlaceholderMessage {
            anchors.centerIn: parent
            width: parent.width - Kirigami.Units.gridUnit * 4
            visible: !!page.card && list.count === 0
            text: page.card?.error ?? (page.card?.formatted === false ? i18n("Not formatted yet") : i18n("No saves on this card"))
            explanation: page.card?.formatted === false ? i18n("The first game to save here formats it.") : ""
        }
    }

    Controls.Menu {
        id: copies
        property string save
        title: i18nc("@title:menu", "Copy to")
        Repeater {
            model: page.others
            delegate: Controls.MenuItem {
                required property var modelData
                text: modelData.name
                onTriggered: {
                    Backend.call("copySave", {console: page.system, name: page.cardId, save: copies.save, to: modelData.id});
                    page.changed();
                }
            }
        }
    }

    FileDialog {
        id: exporter
        title: i18nc("@title:window", "Export the Memory Card")
        fileMode: FileDialog.SaveFile
        defaultSuffix: page.system === "ps2" ? "ps2" : "mcd"
        onAccepted: Backend.call("exportCard", {console: page.system, name: page.cardId, file: Backend.path(selectedFile)})
    }

    Kirigami.PromptDialog {
        id: rename
        title: i18nc("@title:window", "Rename the Card")
        standardButtons: Kirigami.Dialog.Ok | Kirigami.Dialog.Cancel
        onOpened: {
            field.text = page.name;
            field.forceActiveFocus();
            field.selectAll();
        }
        onAccepted: {
            const done = Backend.call("renameCard", {console: page.system, name: page.cardId, new: field.text});
            if (done !== undefined) {
                page.name = field.text.trim();
                // A card here is known by its name.
                if (!page.cardId.startsWith("server:")) {
                    page.cardId = page.name;
                }
            }
            page.changed();
        }
        Controls.TextField {
            id: field
            maximumLength: 60
            onAccepted: rename.accept()
        }
    }

    Kirigami.PromptDialog {
        id: remove
        /// The save; null: the whole card.
        property var save: null
        title: save ? i18nc("@title:window", "Delete a Save") : i18nc("@title:window", "Delete the Card")
        subtitle: save ? i18n("%1 will be deleted from this card.", save.title || save.id) : i18n("%1 and every save on it will be deleted.", page.name)
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Delete")
            icon.name: "edit-delete-symbolic"
            onTriggered: {
                remove.close();
                if (remove.save) {
                    Backend.call("deleteSave", {console: page.system, name: page.cardId, save: remove.save.id});
                    page.changed();
                } else {
                    const gone = Backend.call("deleteCard", {console: page.system, name: page.cardId});
                    if (gone !== undefined) {
                        const stack = applicationWindow().pageStack;
                        stack.get(0).refresh?.();
                        stack.pop();
                    }
                }
            }
        }
    }
}
