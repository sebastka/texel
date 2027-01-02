import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// What pauses a game: continue, save states, codes, discs, settings.
FocusScope {
    id: menu

    required property PlayWindow player
    readonly property var game: player.info.game ?? {}
    readonly property var own: player.info.settings ?? {}
    property var settings: ({})
    /// Who plays with what, on this computer: the controllers, and the
    /// keyboard's player.
    property var controllers: []
    property int keyboard: 0
    /// Two, or one for each console linked.
    readonly property var players: Array.from({length: Math.max(player.senses.includes("pads") ? 4 : 2, 1 + player.consoles.length)}, (_, i) => i18n("Player %1", i + 1))

    function refreshPlayers(): void {
        const now = Backend.call("controllers") ?? [];
        // (Not drawn again for nothing: a list may be open.)
        if (JSON.stringify(now) !== JSON.stringify(controllers)) {
            controllers = now;
        }
        keyboard = Backend.call("keyboard") ?? 0;
    }
    function give(id: var, port: int): void {
        Backend.call("give", {id: id, port: port});
        refreshPlayers();
    }

    /// In a room: beside the game, which goes on.
    readonly property bool together: player.together
    /// The tabs there are. In a room, the others would not follow a state
    /// loaded or a cheat.
    readonly property var places: (player.biosId ? [2] : together ? [2, 3] : [0, 1, 2, 3]).concat(accessories ? [4] : [])
    /// Something can be plugged in (in a room: the cable, which everyone
    /// has).
    readonly property bool accessories: player.senses.some(s => s === "link" || (!together && (s === "light" || s === "zapper" || s === "pointers" || s.startsWith("pak-"))))
    readonly property int place: places[tabs.currentIndex] ?? places[0]

    Kirigami.Theme.inherit: false
    Kirigami.Theme.colorSet: Kirigami.Theme.Window

    function change(settings: var): void {
        Backend.call("change", {settings: settings});
        menu.settings = Backend.call("settings");
        player.settings = menu.settings;
    }
    function changeGame(settings: var): void {
        Backend.call("changeGame", {id: player.gameId, settings: Object.assign({}, own, settings)});
        player.refresh();
    }

    /// Another tab, of those that are there.
    function turnTab(by: int): void {
        tabs.currentIndex = (tabs.currentIndex + by + places.length) % places.length;
        tabs.currentItem.forceActiveFocus(Qt.TabFocusReason);
    }
    onTogetherChanged: {
        if (visible) {
            // (Once the tabs are those.)
            Qt.callLater(() => tabs.currentIndex = together ? 1 : 0);
        }
    }

    onVisibleChanged: {
        if (visible) {
            settings = Backend.call("settings");
            refreshPlayers();
            tabs.currentIndex = together ? 1 : 0;
            resume.forceActiveFocus();
        }
    }
    Keys.onEscapePressed: player.closeMenu()

    // Controllers come and go.
    Timer {
        interval: 1000
        repeat: true
        running: menu.visible && !menu.together
        onTriggered: menu.refreshPlayers()
    }

    Shortcut {
        enabled: menu.visible
        sequence: "F11"
        onActivated: menu.player.toggleFullScreen()
    }

    Rectangle {
        anchors.fill: parent
        visible: !menu.together
        color: "black"
        opacity: 0.6
    }

    Controls.Pane {
        anchors.centerIn: parent
        width: menu.together ? parent.width : Math.min(parent.width - Kirigami.Units.gridUnit * 2, Kirigami.Units.gridUnit * 36)
        height: menu.together ? parent.height : Math.min(parent.height - Kirigami.Units.gridUnit * 2, Kirigami.Units.gridUnit * 32)
        padding: Kirigami.Units.gridUnit
        background: Rectangle {
            color: Kirigami.Theme.backgroundColor
            radius: menu.together ? 0 : Kirigami.Units.cornerRadius
        }

        contentItem: ColumnLayout {
            spacing: Kirigami.Units.largeSpacing

            RowLayout {
                Kirigami.Heading {
                    Layout.fillWidth: true
                    text: menu.player.gameTitle
                    elide: Text.ElideRight
                }
                Controls.Label {
                    visible: !!menu.player.speed
                    opacity: 0.7
                    text: menu.player.speed ? i18nc("Pictures in a second, of how many there should be", "%1 of %2 fps", Math.round(menu.player.speed.fps), Math.round(menu.player.speed.full)) : ""
                }
            }
            RowLayout {
                Controls.Button {
                    id: resume
                    focus: true
                    highlighted: true
                    text: i18nc("@action:button Back to the game", "Continue")
                    icon.name: "media-playback-start-symbolic"
                    onClicked: menu.player.closeMenu()
                    Keys.onReturnPressed: clicked()
                }
                Controls.Button {
                    text: menu.player.visibility === Window.FullScreen ? i18nc("@action:button", "Leave Full Screen") : i18nc("@action:button", "Full Screen")
                    display: menu.together ? Controls.AbstractButton.IconOnly : Controls.AbstractButton.TextBesideIcon
                    icon.name: "view-fullscreen-symbolic"
                    onClicked: menu.player.toggleFullScreen()
                }
                Item {
                    Layout.fillWidth: true
                }
                Controls.Button {
                    visible: Backend.recorded
                    text: i18nc("@action:button", "Report a Problem…")
                    display: menu.together ? Controls.AbstractButton.IconOnly : Controls.AbstractButton.TextBesideIcon
                    icon.name: "tools-report-bug-symbolic"
                    Controls.ToolTip.text: text
                    Controls.ToolTip.visible: hovered && menu.together
                    onClicked: report.open()
                }
                Controls.Button {
                    // (In a room, the host's own console.)
                    visible: !menu.together || (menu.player.cartridge && Backend.room.me === Backend.room.host)
                    text: i18nc("@action:button Restart the console", "Restart")
                    icon.name: "system-reboot-symbolic"
                    onClicked: restart.open()
                }
                Controls.Button {
                    text: i18nc("@action:button Stop the game", "Quit Game")
                    icon.name: "application-exit-symbolic"
                    onClicked: menu.player.leave()
                }
            }

            Controls.TabBar {
                id: tabs
                Layout.fillWidth: true
                Repeater {
                    model: menu.places
                    delegate: Controls.TabButton {
                        required property int modelData
                        text: [i18nc("@title:tab", "Save States"), i18nc("@title:tab", "Cheats"), i18nc("@title:tab", "Settings"), i18nc("@title:tab", "Play Together"), i18nc("@title:tab", "Accessories")][modelData]
                    }
                }
            }

            StackLayout {
                currentIndex: menu.place
                Layout.fillWidth: true
                Layout.fillHeight: true

                Controls.ScrollView {
                    id: statesView
                    contentWidth: availableWidth
                    GridLayout {
                        width: statesView.availableWidth
                        columns: 2
                        uniformCellWidths: true
                        columnSpacing: Kirigami.Units.largeSpacing
                        rowSpacing: Kirigami.Units.largeSpacing
                        Repeater {
                            // (By number: the buttons stay, with the keyboard, when
                            // the list is read again.)
                            model: menu.player.states.length
                            delegate: ColumnLayout {
                                id: state
                                required property int index
                                readonly property var modelData: menu.player.states[index] ?? {}
                                Rectangle {
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: width * 9 / 16
                                    color: "black"
                                    radius: Kirigami.Units.cornerRadius
                                    Image {
                                        anchors.centerIn: parent
                                        height: parent.height
                                        width: height * 4 / 3
                                        fillMode: menu.player.cartridge ? Image.PreserveAspectFit : Image.Stretch
                                        asynchronous: true
                                        cache: false
                                        source: state.modelData.picture ? Backend.url(state.modelData.picture) + "?" + state.modelData.saved : ""
                                    }
                                    Controls.Label {
                                        anchors.centerIn: parent
                                        visible: !state.modelData.saved
                                        color: "white"
                                        opacity: 0.6
                                        text: i18nc("A slot without a save state", "Empty")
                                    }
                                }
                                RowLayout {
                                    ColumnLayout {
                                        spacing: 0
                                        Controls.Label {
                                            Layout.fillWidth: true
                                            elide: Text.ElideRight
                                            text: Backend.slot(state.modelData.slot ?? 0)
                                        }
                                        Controls.Label {
                                            Layout.fillWidth: true
                                            elide: Text.ElideRight
                                            font: Kirigami.Theme.smallFont
                                            opacity: 0.7
                                            text: state.modelData.saved ? Backend.date(state.modelData.saved) : " "
                                        }
                                    }
                                    Controls.Button {
                                        text: i18nc("@action:button Save here", "Save")
                                        // (States of two consoles are not kept.)
                                        enabled: !menu.player.linked
                                        onClicked: {
                                            menu.player.slot = state.modelData.slot;
                                            Backend.call("saveState", {slot: state.modelData.slot});
                                        }
                                    }
                                    Controls.Button {
                                        text: i18nc("@action:button Load this", "Load")
                                        enabled: !!state.modelData.saved && !menu.player.linked
                                        onClicked: {
                                            menu.player.slot = state.modelData.slot;
                                            menu.player.load(state.modelData.slot);
                                            menu.player.closeMenu();
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                CodesList {
                    gameId: menu.player.gameId
                    typed: menu.player.cartridge
                    kinds: menu.game.console === "n64" ? i18n("GameShark or Action Replay code") : menu.game.console === "gba" ? i18n("GameShark, Action Replay or CodeBreaker code") : ["nes", "snes"].includes(menu.game.console) ? i18n("Game Genie or Pro Action Replay code") : i18n("Game Genie or GameShark code")
                    own: menu.own
                    onChangeWanted: settings => menu.changeGame(settings)
                    active: menu.visible && menu.place === 1
                }

                Controls.ScrollView {
                    id: settingsView
                    contentWidth: availableWidth
                    Kirigami.FormLayout {
                        width: settingsView.availableWidth
                        Controls.ComboBox {
                            Kirigami.FormData.label: i18nc("@label:listbox", "Disc:")
                            visible: (menu.game.discs ?? []).length > 1 && !menu.together
                            model: (menu.game.discs ?? []).map((d, i) => i18n("Disc %1", i + 1))
                            onActivated: i => {
                                Backend.call("disc", {id: menu.game.discs[i]});
                                menu.player.closeMenu();
                            }
                        }
                        Controls.Slider {
                            Kirigami.FormData.label: i18nc("@label:slider", "Volume:")
                            from: 0
                            to: 1
                            value: menu.settings.volume ?? 1
                            onMoved: menu.change({volume: value})
                        }
                        Controls.ComboBox {
                            readonly property var shapes: ["4:3", "16:9", "fill"]
                            Kirigami.FormData.label: i18nc("@label:listbox", "Picture:")
                            // (Kept with a game.)
                            visible: !!menu.player.gameId
                            model: [menu.player.cartridge ? i18nc("@item:inlistbox A picture's shape", "As on the console") : "4:3", "16:9", i18nc("@item:inlistbox A picture's shape", "The whole window")]
                            currentIndex: Math.max(0, shapes.indexOf(menu.own.shape ?? (menu.own.widescreen ? "16:9" : "4:3")))
                            onActivated: i => menu.changeGame({shape: shapes[i]})
                        }
                        Controls.CheckBox {
                            text: i18nc("@option:check", "Smooth the picture")
                            checked: !!menu.settings.smooth
                            onToggled: menu.change({smooth: checked})
                        }
                        Controls.CheckBox {
                            visible: menu.game.console === "ps1" && !menu.together && !!menu.player.gameId
                            text: i18nc("@option:check", "Widescreen 3D")
                            checked: !!menu.own.widescreen
                            onToggled: menu.changeGame({widescreen: checked, shape: checked ? "16:9" : "4:3"})
                        }
                        Controls.ComboBox {
                            Kirigami.FormData.label: i18nc("@label:listbox", "Resolution:")
                            visible: menu.game.console === "ps1"
                            model: [1, 2, 3, 4].map(n => n === 1 ? i18n("The console's") : i18nc("@item:inlistbox times the console's resolution", "%1×", n))
                            currentIndex: (menu.settings.scale ?? 1) - 1
                            onActivated: i => menu.change({scale: i + 1})
                        }
                        Controls.Label {
                            visible: menu.player.cartridge && !menu.together && !menu.player.linked
                            Kirigami.FormData.label: i18nc("@label", "Back in time:")
                            text: menu.player.n64 ? i18n("Hold Select, or Backspace") : i18n("Hold L2, or the key 1")
                        }
                        Controls.CheckBox {
                            visible: !menu.player.cartridge || menu.player.n64
                            text: menu.player.n64 ? i18nc("@option:check", "The mouse is the C buttons") : i18nc("@option:check", "The mouse is the right stick")
                            checked: !!menu.settings.mouse
                            onToggled: menu.change({mouse: checked})
                        }
                        Controls.Slider {
                            Kirigami.FormData.label: i18nc("@label:slider", "Mouse speed:")
                            visible: !!menu.settings.mouse && (!menu.player.cartridge || menu.player.n64)
                            from: 0.2
                            to: 3
                            value: menu.settings.mouseSpeed ?? 1
                            onPressedChanged: {
                                if (!pressed) {
                                    menu.change({mouseSpeed: value});
                                }
                            }
                        }
                        Controls.Button {
                            text: menu.together ? i18nc("@action:button The PlayStation controller's", "Press the Analog Button") : i18nc("@action:button The PlayStation controller's", "Press Player 1's Analog Button")
                            visible: menu.game.console === "ps1"
                            onClicked: Backend.call("analog", {port: 0})
                        }
                        Controls.Button {
                            text: i18nc("@action:button The PlayStation controller's", "Press Player 2's Analog Button")
                            visible: menu.game.console === "ps1" && !menu.together
                            onClicked: Backend.call("analog", {port: 1})
                        }
                        Kirigami.Separator {
                            Kirigami.FormData.isSection: true
                            Kirigami.FormData.label: i18nc("@title:group", "Players")
                            // In a room, one player a computer.
                            visible: !menu.together
                        }
                        Controls.ComboBox {
                            Kirigami.FormData.label: i18nc("@label:listbox", "Keyboard and mouse:")
                            visible: !menu.together
                            model: menu.players
                            currentIndex: menu.keyboard
                            onActivated: i => menu.give(null, i)
                        }
                        // (Last: one plugged in now is added at the end.)
                        Repeater {
                            model: menu.together ? [] : menu.controllers
                            delegate: Controls.ComboBox {
                                required property var modelData
                                Kirigami.FormData.label: i18nc("@label:listbox %1: a controller's name", "%1:", modelData.name)
                                model: menu.players
                                currentIndex: modelData.port ?? -1
                                displayText: currentIndex < 0 ? i18nc("@item:inlistbox A controller", "Not playing") : currentText
                                onActivated: i => menu.give(modelData.id, i)
                            }
                        }
                    }
                }

                Controls.ScrollView {
                    id: roomView
                    contentWidth: availableWidth
                    ColumnLayout {
                        width: roomView.availableWidth
                        RoomPanel {
                            Layout.fillWidth: true
                            visible: !!Backend.room.code
                            four: menu.player.senses.includes("pads")
                        }
                        Controls.Label {
                            Layout.fillWidth: true
                            visible: !Backend.room.code
                            wrapMode: Text.Wrap
                            text: i18n("Open a room on your Texel server: this game becomes the room's, and your friends play it with you, in the application or in a browser.")
                        }
                        Controls.Button {
                            visible: !Backend.room.code
                            text: i18nc("@action:button", "Open a Room")
                            icon.name: "list-add-symbolic"
                            onClicked: {
                                enabled = false;
                                Backend.ask("openRoom", {}, (ok, error) => {
                                    enabled = true;
                                    if (error) {
                                        menu.player.say(error);
                                    }
                                });
                            }
                        }
                    }
                }

                AccessoriesList {
                    player: menu.player
                    active: menu.visible && menu.place === 4
                }
            }
        }
    }

    ReportDialog {
        id: report
        onSent: menu.player.say(i18n("Sent: thank you"))
    }

    Kirigami.PromptDialog {
        id: restart
        title: i18nc("@title:window", "Restart the Console")
        subtitle: menu.together && menu.player.linked ? i18n("What is not saved in the game will be lost. The others' consoles go on.") : i18n("What is not saved in the game will be lost.")
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Restart")
            icon.name: "system-reboot-symbolic"
            onTriggered: {
                restart.close();
                Backend.call("reset");
                menu.player.closeMenu();
            }
        }
    }
}
