import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// The memory cards, with the saves on them, and what games saved in their
/// cartridges.
Kirigami.ScrollablePage {
    id: page

    property var found: ({ps1: [], ps2: []})
    /// Read once at least: none is none.
    property bool ready: false
    property var server: ({})
    readonly property string system: tabs.current
    readonly property bool cartridge: !!Backend.consoles.find(c => c.id === system)?.cartridge
    readonly property var cards: found[system] ?? []
    /// What games saved in their cartridges, those nobody lists last.
    property var inCartridges: []
    readonly property var kept: cartridge ? inCartridges.filter(s => s.console === system).concat(inCartridges.filter(s => !s.console)) : []

    title: i18nc("@title", "Saves")

    function refresh(): void {
        server = Backend.call("server") ?? {};
        Backend.ask("cartridgeSaves", {}, (ok, error) => {
            if (JSON.stringify(ok ?? []) !== JSON.stringify(page.inCartridges)) {
                page.inCartridges = ok ?? [];
            }
        });
        for (const s of ["ps1", "ps2"]) {
            Backend.ask("cards", {console: s}, (ok, error) => {
                // (The same: what is chosen stays.)
                if (JSON.stringify(ok ?? []) !== JSON.stringify(page.found[s])) {
                    page.found = Object.assign({}, page.found, {[s]: ok ?? []});
                }
                page.ready = true;
            });
        }
    }
    /// Does it to a card, then shows what became of it.
    function act(what: string, card: string, more: var): void {
        Backend.call(what, Object.assign({console: system, name: card}, more ?? {}));
        refresh();
    }
    Component.onCompleted: refresh()

    actions: [
        Kirigami.Action {
            visible: !page.cartridge
            text: i18nc("@action:button", "New Card…")
            icon.name: "list-add-symbolic"
            onTriggered: create.open()
        },
        Kirigami.Action {
            visible: !page.cartridge
            text: i18nc("@action:button", "Import a Card File…")
            icon.name: "document-import-symbolic"
            onTriggered: {
                importer.into = null;
                importer.open();
            }
        }
    ]

    header: ColumnLayout {
        spacing: 0
        ConsoleTabs {
            id: tabs
            Layout.fillWidth: true
            counts: Backend.consoles.reduce((all, c) => Object.assign(all, {[c.id]: c.cartridge ? page.inCartridges.filter(s => s.console === c.id).length : page.found[c.id].length}), {})
        }
        Kirigami.Separator {
            Layout.fillWidth: true
        }
    }

    component Tool: Controls.ToolButton {
        display: Controls.AbstractButton.IconOnly
        Controls.ToolTip.text: text
        Controls.ToolTip.visible: hovered
        Controls.ToolTip.delay: Kirigami.Units.toolTipDelay
    }

    ColumnLayout {
        spacing: Kirigami.Units.largeSpacing

        Controls.Label {
            Layout.fillWidth: true
            wrapMode: Text.Wrap
            opacity: 0.7
            text: page.cartridge ? (page.server.user ? i18n("What each game saved in its cartridge, here and in your account: the website plays with the same ones. A game's page takes another emulator's.") : i18n("What each game saved in its cartridge. A game's page takes another emulator's.")) : page.server.user ? i18n("Games save on these, as on the console's. Those on the server are the ones you have on its website. A game's page says which cards are in its slots.") : i18n("Games save on these, as on the console's. A game's page says which cards are in its slots.")
        }

        Kirigami.PlaceholderMessage {
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.gridUnit * 2
            visible: page.ready && !page.cartridge && page.cards.length === 0
            icon.name: "media-flash"
            text: i18n("No memory cards yet")
            explanation: i18n("The first game played makes one.")
        }

        Repeater {
            model: page.kept
            delegate: Kirigami.AbstractCard {
                id: inCartridge
                required property var modelData
                Layout.fillWidth: true
                contentItem: RowLayout {
                    spacing: Kirigami.Units.smallSpacing
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 0
                        RowLayout {
                            spacing: Kirigami.Units.smallSpacing
                            Kirigami.Heading {
                                Layout.fillWidth: true
                                Layout.maximumWidth: implicitWidth + 1
                                level: 3
                                text: inCartridge.modelData.title ?? i18n("A game not in the library")
                                textFormat: Text.PlainText
                                elide: Text.ElideRight
                            }
                            Repeater {
                                model: inCartridge.modelData.tags
                                delegate: Badge {
                                    required property string modelData
                                    text: modelData
                                }
                            }
                            Badge {
                                visible: inCartridge.modelData.server
                                text: i18nc("@info a save", "On the server")
                            }
                        }
                        Controls.Label {
                            Layout.fillWidth: true
                            opacity: 0.7
                            font: Kirigami.Theme.smallFont
                            text: [Backend.size(inCartridge.modelData.size), i18nc("%1: when", "saved: %1", Backend.date(inCartridge.modelData.saved))].join(" · ")
                        }
                    }
                    Tool {
                        visible: !!inCartridge.modelData.game
                        text: i18nc("@action:button", "Open the Game's Page")
                        icon.name: "go-next-symbolic"
                        onClicked: applicationWindow().pageStack.push(Qt.resolvedUrl("GamePage.qml"), {
                            gameId: inCartridge.modelData.game,
                            title: inCartridge.modelData.title,
                        })
                    }
                    Tool {
                        text: i18nc("@action:button", "Export…")
                        icon.name: "document-export-symbolic"
                        onClicked: {
                            exportSave.save = inCartridge.modelData.key;
                            exportSave.open();
                        }
                    }
                    Tool {
                        text: i18nc("@action:button", "Delete This Save…")
                        icon.name: "edit-delete-symbolic"
                        onClicked: {
                            deleteSave.save = inCartridge.modelData;
                            deleteSave.open();
                        }
                    }
                }
            }
        }

        Repeater {
            model: page.cards
            delegate: Kirigami.AbstractCard {
                id: card
                required property var modelData
                readonly property bool remote: modelData.id.startsWith("server:")
                readonly property var saves: modelData.saves ?? []

                Layout.fillWidth: true
                contentItem: ColumnLayout {
                    spacing: Kirigami.Units.smallSpacing
                    RowLayout {
                        spacing: Kirigami.Units.smallSpacing
                        Kirigami.Icon {
                            source: card.remote ? "folder-cloud-symbolic" : "media-flash-symbolic"
                            Layout.preferredWidth: Kirigami.Units.iconSizes.smallMedium
                            Layout.preferredHeight: Kirigami.Units.iconSizes.smallMedium
                        }
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 0
                            RowLayout {
                                spacing: Kirigami.Units.smallSpacing
                                Kirigami.Heading {
                                    Layout.fillWidth: true
                                    Layout.maximumWidth: implicitWidth + 1
                                    level: 3
                                    text: card.modelData.name
                                    textFormat: Text.PlainText
                                    elide: Text.ElideRight
                                }
                                Badge {
                                    visible: card.remote
                                    text: i18nc("@info a memory card", "On the server")
                                }
                            }
                            Controls.Label {
                                Layout.fillWidth: true
                                wrapMode: Text.Wrap
                                opacity: 0.7
                                font: Kirigami.Theme.smallFont
                                text: [card.modelData.error ? "" : !card.modelData.formatted ? i18n("Not formatted: a game does it the first time") : i18nc("%1: saves, %2, %3: sizes", "%1, %2 free of %3", i18np("One save", "%1 saves", card.saves.length), Backend.size(card.modelData.free), Backend.size(card.modelData.capacity)), card.modelData.changed ? i18nc("%1: when", "written: %1", Backend.date(card.modelData.changed)) : ""].filter(Boolean).join(" · ")
                            }
                        }
                        Tool {
                            text: i18nc("@action:button", "Rename…")
                            icon.name: "edit-rename-symbolic"
                            onClicked: {
                                rename.card = card.modelData;
                                rename.open();
                            }
                        }
                        Tool {
                            text: i18nc("@action:button", "Export…")
                            icon.name: "document-export-symbolic"
                            onClicked: {
                                exporter.card = card.modelData.id;
                                exporter.open();
                            }
                        }
                        Tool {
                            text: i18nc("@action:button", "Replace with a Card File…")
                            icon.name: "document-import-symbolic"
                            onClicked: {
                                importer.into = card.modelData;
                                importer.open();
                            }
                        }
                        Tool {
                            text: i18nc("@action:button", "Delete Card…")
                            icon.name: "edit-delete-symbolic"
                            onClicked: remove.ask(card.modelData, null)
                        }
                    }
                    Kirigami.InlineMessage {
                        Layout.fillWidth: true
                        visible: !!card.modelData.error
                        type: Kirigami.MessageType.Warning
                        text: card.modelData.error ?? ""
                    }
                    Kirigami.Separator {
                        Layout.fillWidth: true
                        visible: card.saves.length > 0
                    }
                    GridLayout {
                        Layout.fillWidth: true
                        visible: card.saves.length > 0
                        columns: Math.max(1, Math.floor(card.width / (Kirigami.Units.gridUnit * 24)))
                        uniformCellWidths: true
                        columnSpacing: Kirigami.Units.gridUnit
                        rowSpacing: Kirigami.Units.smallSpacing
                        Repeater {
                            model: card.saves
                            delegate: RowLayout {
                                id: save
                                required property var modelData
                                property int frame: 0
                                readonly property var frames: (modelData.icon ?? []).map(i => Backend.icon(i))
                                Layout.fillWidth: true
                                spacing: Kirigami.Units.largeSpacing
                                Timer {
                                    running: save.frames.length > 1 && page.visible
                                    interval: 300
                                    repeat: true
                                    onTriggered: save.frame = (save.frame + 1) % save.frames.length
                                }
                                Image {
                                    Layout.preferredWidth: Kirigami.Units.iconSizes.large
                                    Layout.preferredHeight: Kirigami.Units.iconSizes.large
                                    fillMode: Image.PreserveAspectFit
                                    // Pixels, or a picture of the save's figure.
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
                                Tool {
                                    text: i18nc("@action:button", "Copy or Move…")
                                    icon.name: "edit-copy-symbolic"
                                    enabled: page.cards.length > 1
                                    onClicked: {
                                        transfer.from = card.modelData.id;
                                        transfer.save = save.modelData;
                                        transfer.open();
                                    }
                                }
                                Tool {
                                    text: i18nc("@action:button", "Delete This Save")
                                    icon.name: "edit-delete-symbolic"
                                    onClicked: remove.ask(card.modelData, save.modelData)
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    Kirigami.PromptDialog {
        id: transfer
        property string from
        property var save: ({})
        readonly property var others: page.cards.filter(c => c.id !== from)
        title: i18nc("@title:window", "Copy or Move a Save")
        subtitle: i18nc("%1: a save's title", "%1, to the card:", save.title || save.id || "")
        standardButtons: Kirigami.Dialog.Cancel

        function send(away: bool): void {
            close();
            page.act("copySave", from, {save: save.id, to: others[target.currentIndex].id, away: away});
        }
        customFooterActions: [
            Kirigami.Action {
                text: i18nc("@action:button", "Copy")
                icon.name: "edit-copy-symbolic"
                enabled: target.currentIndex >= 0
                onTriggered: transfer.send(false)
            },
            Kirigami.Action {
                text: i18nc("@action:button", "Move")
                icon.name: "edit-move-symbolic"
                enabled: target.currentIndex >= 0
                onTriggered: transfer.send(true)
            }
        ]
        Controls.ComboBox {
            id: target
            Accessible.name: i18n("Card")
            model: transfer.others.map(c => c.id.startsWith("server:") ? i18nc("%1: a memory card", "%1 (on the server)", c.name) : c.name)
        }
    }

    FileDialog {
        id: importer
        /// The card it replaces; null: a new one.
        property var into: null
        title: into ? i18nc("@title:window", "Replace the Memory Card") : i18nc("@title:window", "Import a Memory Card")
        nameFilters: page.system === "ps2" ? [i18n("PlayStation 2 memory cards (*.ps2 *.mc2 *.bin)"), i18n("All files (*)")] : [i18n("PlayStation memory cards (*.mcd *.mcr *.mc *.srm *.bin)"), i18n("All files (*)")]
        onAccepted: {
            if (into) {
                replace.file = Backend.path(selectedFile);
                replace.open();
            } else {
                Backend.call("importCard", {console: page.system, file: Backend.path(selectedFile)});
                page.refresh();
            }
        }
    }

    Kirigami.PromptDialog {
        id: replace
        property string file
        title: i18nc("@title:window", "Replace the Memory Card")
        subtitle: i18nc("%1: a card, %2: a file", "Every save on %1 will be replaced by those in %2.", importer.into?.name ?? "", file.slice(file.lastIndexOf("/") + 1))
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Replace")
            icon.name: "document-import-symbolic"
            onTriggered: {
                replace.close();
                page.act("replaceCard", importer.into.id, {file: replace.file});
            }
        }
    }

    FileDialog {
        id: exportSave
        property string save
        title: i18nc("@title:window", "Export the Save")
        fileMode: FileDialog.SaveFile
        defaultSuffix: "sav"
        onAccepted: Backend.call("exportCartridge", {id: save, file: Backend.path(selectedFile)})
    }

    Kirigami.PromptDialog {
        id: deleteSave
        property var save: ({})
        title: i18nc("@title:window", "Delete a Save")
        subtitle: save.server ? i18nc("%1: a game", "What %1 saved will be lost, on this computer and in your account.", save.title ?? i18n("the game")) : i18nc("%1: a game", "What %1 saved will be lost.", save.title ?? i18n("the game"))
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Delete")
            icon.name: "edit-delete-symbolic"
            onTriggered: {
                deleteSave.close();
                Backend.call("deleteCartridge", {id: deleteSave.save.key});
                page.refresh();
            }
        }
    }

    FileDialog {
        id: exporter
        property string card
        title: i18nc("@title:window", "Export the Memory Card")
        fileMode: FileDialog.SaveFile
        defaultSuffix: page.system === "ps2" ? "ps2" : "mcd"
        onAccepted: Backend.call("exportCard", {console: page.system, name: card, file: Backend.path(selectedFile)})
    }

    Kirigami.PromptDialog {
        id: create
        title: i18nc("@title:window", "New Memory Card")
        standardButtons: Kirigami.Dialog.Ok | Kirigami.Dialog.Cancel
        onOpened: {
            name.text = "";
            name.forceActiveFocus();
        }
        onAccepted: {
            Backend.call("newCard", {console: page.system, name: name.text, server: onServer.visible && onServer.checked});
            page.refresh();
        }
        ColumnLayout {
            Controls.TextField {
                id: name
                Layout.fillWidth: true
                placeholderText: i18nc("@info:placeholder", "Name")
                maximumLength: 60
                onAccepted: create.accept()
            }
            Controls.CheckBox {
                id: onServer
                visible: !!page.server.user
                text: i18nc("@option:check", "On the server, for your browsers too")
            }
        }
    }

    Kirigami.PromptDialog {
        id: rename
        property var card: ({})
        title: i18nc("@title:window", "Rename the Card")
        standardButtons: Kirigami.Dialog.Ok | Kirigami.Dialog.Cancel
        onOpened: {
            field.text = card.name;
            field.forceActiveFocus();
            field.selectAll();
        }
        onAccepted: page.act("renameCard", card.id, {new: field.text})
        Controls.TextField {
            id: field
            maximumLength: 60
            onAccepted: rename.accept()
        }
    }

    Kirigami.PromptDialog {
        id: remove
        property var card: ({})
        /// The save; null: the whole card.
        property var save: null

        function ask(card: var, save: var): void {
            remove.card = card;
            remove.save = save;
            open();
        }
        title: save ? i18nc("@title:window", "Delete a Save") : i18nc("@title:window", "Delete the Card")
        subtitle: save ? i18nc("%1: a save, %2: a card", "%1 will be deleted from %2.", save.title || save.id, card.name ?? "") : i18n("%1 and every save on it will be deleted.", card.name ?? "")
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Delete")
            icon.name: "edit-delete-symbolic"
            onTriggered: {
                remove.close();
                if (remove.save) {
                    page.act("deleteSave", remove.card.id, {save: remove.save.id});
                } else {
                    page.act("deleteCard", remove.card.id);
                }
            }
        }
    }
}
