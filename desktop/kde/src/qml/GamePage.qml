import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

FormCard.FormCardPage {
    id: gamePage

    required property string gameId
    property var info: ({})
    // What the lists offer: changed only when it is (a list given another
    // model, even the same, forgets what is chosen).
    property var bioses: []
    /// Memory cards: {id, name}; the first, none.
    property var choices: [{id: "", name: i18nc("@item:inlistbox No memory card", "None")}]
    /// Here, then the server's.
    property var states: []
    property url cover
    readonly property var game: info.game ?? {}
    readonly property var own: info.settings ?? {}

    function refresh(): void {
        const now = Backend.call("game", {id: gameId}) ?? {};
        set("bioses", (Backend.call("bioses") ?? []).filter(b => b.console === now.game?.console));
        info = now;
        const here = now.states ?? [];
        set("states", here.concat(gamePage.states.filter(s => s.slot > 100)));
        if (!now.game) {
            return;
        }
        Backend.ask("cardChoices", {console: now.game.console}, (ok, error) => {
            gamePage.set("choices", [gamePage.choices[0], ...(ok ?? [])]);
        });
        if (now.game.server) {
            Backend.ask("serverStates", {id: gameId}, (ok, error) => {
                gamePage.set("states", here.concat(ok ?? []));
            });
        }
        cover = Backend.games.coverOf(gameId);
    }

    function set(name: string, list: var): void {
        if (JSON.stringify(list) !== JSON.stringify(gamePage[name])) {
            gamePage[name] = list;
        }
    }

    /// Changes this game's own settings.
    function change(settings: var): void {
        Backend.call("changeGame", {id: gameId, settings: Object.assign({}, own, settings)});
        refresh();
    }

    function play(state: int): void {
        applicationWindow().play(gameId, title, state);
    }

    Component.onCompleted: {
        refresh();
        // A zipped disc is read once, ahead of Play.
        Backend.call("prepare", {id: gameId});
    }

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            if (name === "library" || (name === "cover" && data.id === gamePage.gameId)) {
                gamePage.refresh();
            }
        }
    }

    RowLayout {
        Layout.fillWidth: true
        Layout.maximumWidth: Kirigami.Units.gridUnit * 30
        Layout.alignment: Qt.AlignHCenter
        Layout.margins: Kirigami.Units.gridUnit
        spacing: Kirigami.Units.gridUnit

        Image {
            visible: status === Image.Ready
            source: gamePage.cover
            asynchronous: true
            fillMode: Image.PreserveAspectFit
            Layout.preferredWidth: Kirigami.Units.gridUnit * 9
            Layout.preferredHeight: Kirigami.Units.gridUnit * 9
            sourceSize.width: width * Screen.devicePixelRatio
        }
        ColumnLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing
            Kirigami.Heading {
                Layout.fillWidth: true
                text: gamePage.title
                wrapMode: Text.Wrap
            }
            Controls.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                opacity: 0.7
                text: [gamePage.game.console === "ps2" ? "PlayStation 2" : "PlayStation", gamePage.game.serial].concat(gamePage.game.tags ?? []).filter(Boolean).join(" · ")
            }
            Controls.Label {
                visible: !!gamePage.own.played
                opacity: 0.7
                text: gamePage.own.played ? i18n("Last played: %1", Backend.date(gamePage.own.played)) : ""
            }
            Controls.Button {
                Layout.topMargin: Kirigami.Units.largeSpacing
                text: i18nc("@action:button Start the game", "Play")
                icon.name: "media-playback-start-symbolic"
                highlighted: true
                enabled: !gamePage.game.error && !!gamePage.info.bios
                focus: true
                onClicked: gamePage.play(0)
            }
        }
    }

    Kirigami.InlineMessage {
        Layout.fillWidth: true
        Layout.maximumWidth: Kirigami.Units.gridUnit * 30
        Layout.alignment: Qt.AlignHCenter
        visible: text.length > 0
        type: Kirigami.MessageType.Warning
        text: gamePage.game.error ? gamePage.game.error : gamePage.info.game && !gamePage.info.bios ? i18n("This game needs a BIOS, and there is none for its console: choose a folder with one in the settings.") : ""
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Save States")
        visible: states.visible
    }
    FormCard.FormCard {
        id: states
        visible: gamePage.states.some(s => s.saved)
        GridLayout {
            columns: 2
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.largeSpacing
            columnSpacing: Kirigami.Units.largeSpacing
            rowSpacing: Kirigami.Units.largeSpacing
            uniformCellWidths: true
            Repeater {
                model: gamePage.states.filter(s => s.saved)
                delegate: Controls.ItemDelegate {
                    id: state
                    required property var modelData
                    Layout.fillWidth: true
                    focusPolicy: Qt.StrongFocus
                    Accessible.name: i18n("Continue from %1", Backend.slot(modelData.slot))
                    onClicked: gamePage.play(modelData.slot)
                    contentItem: ColumnLayout {
                        Image {
                            Layout.fillWidth: true
                            Layout.preferredHeight: width * 3 / 4
                            asynchronous: true
                            cache: false
                            source: state.modelData.picture ? Backend.url(state.modelData.picture) + "?" + state.modelData.saved : ""
                        }
                        RowLayout {
                            Controls.Label {
                                Layout.fillWidth: true
                                elide: Text.ElideRight
                                text: [Backend.slot(state.modelData.slot), Backend.date(state.modelData.saved)].join(" · ")
                            }
                            Controls.ToolButton {
                                icon.name: "edit-delete-symbolic"
                                text: i18nc("@action:button", "Delete This State")
                                display: Controls.AbstractButton.IconOnly
                                Controls.ToolTip.text: text
                                Controls.ToolTip.visible: hovered
                                onClicked: {
                                    remove.slot = state.modelData.slot;
                                    remove.open();
                                }
                            }
                        }
                    }
                }
            }
            // One alone takes half the card.
            Item {
                Layout.fillWidth: true
                visible: gamePage.states.filter(s => s.saved).length === 1
            }
        }
    }

    Kirigami.PromptDialog {
        id: remove
        property int slot
        title: i18nc("@title:window", "Delete a Save State")
        subtitle: i18nc("%1: Slot 1", "The state in %1 will be lost.", Backend.slot(slot))
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Delete")
            icon.name: "edit-delete-symbolic"
            onTriggered: {
                remove.close();
                Backend.call("deleteState", {id: gamePage.gameId, slot: remove.slot});
                gamePage.refresh();
            }
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Memory Cards")
    }
    FormCard.FormCard {
        Repeater {
            model: gamePage.info.cards ? 2 : 0
            delegate: Choice {
                required property int index
                readonly property var ids: (gamePage.choices ?? []).map(c => c.id)
                text: index === 0 ? i18n("Slot 1") : i18n("Slot 2")
                model: (gamePage.choices ?? []).map(c => c.id.startsWith("server:") ? i18nc("%1: a memory card", "%1 (on the server)", c.name) : c.name)
                chosen: (ids ?? []).indexOf(gamePage.info?.cards?.[index] ?? "")
                onActivated: i => {
                    const cards = [...gamePage.info.cards];
                    // A card is in one slot at a time.
                    if (ids[i] && cards[1 - index] === ids[i]) {
                        cards[1 - index] = "";
                    }
                    cards[index] = ids[i];
                    gamePage.change({cards: cards});
                }
            }
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "This Game's Settings")
    }
    FormCard.FormCard {
        Choice {
            text: i18n("Picture")
            readonly property var shapes: ["4:3", "16:9", "fill"]
            model: [i18nc("@item:inlistbox A picture's shape", "4:3, as on the console"), i18nc("@item:inlistbox A picture's shape", "16:9"), i18nc("@item:inlistbox A picture's shape", "The whole window")]
            chosen: Math.max(0, shapes.indexOf(gamePage.own.shape ?? (gamePage.own.widescreen ? "16:9" : "4:3")))
            onActivated: i => gamePage.change({shape: shapes[i]})
        }
        FormCard.FormSwitchDelegate {
            visible: gamePage.game.console === "ps1"
            text: i18n("Widescreen 3D")
            description: i18n("Shows more at the sides of 3D games instead of stretching them. Some games leave gaps there.")
            checked: !!gamePage.own.widescreen
            onToggled: gamePage.change({widescreen: checked, shape: checked ? "16:9" : "4:3"})
        }
        Choice {
            id: bios
            text: i18nc("@label:listbox", "BIOS")
            description: gamePage.info.bios ? i18nc("%1: a BIOS's name", "Now: %1", gamePage.info.bios.name) : ""
            readonly property var ids: [null].concat(gamePage.bioses.map(b => b.id))
            model: [i18nc("@item:inlistbox", "The best for this game")].concat(gamePage.bioses.map(b => [b.name, b.version, b.region].filter(Boolean).join(" · ")))
            chosen: Math.max(0, ids.indexOf(gamePage.own.bios ?? null))
            onActivated: i => gamePage.change({bios: ids[i]})
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Files")
    }
    FormCard.FormCard {
        FormCard.FormTextDelegate {
            text: i18np("One disc", "%1 discs", (gamePage.game.discs ?? []).length)
            description: [gamePage.game.size ? Backend.size(gamePage.game.size) : "", gamePage.game.here === false ? i18n("On the server: read as it is played, and kept here") : ""].filter(Boolean).join(" · ")
        }
        FormCard.FormButtonDelegate {
            visible: gamePage.game.here !== false
            text: i18nc("@action:button", "Open Its Folder")
            icon.name: "folder-open-symbolic"
            enabled: !!gamePage.info.directory
            onClicked: Qt.openUrlExternally(Backend.url(gamePage.info.directory))
        }
    }
}
