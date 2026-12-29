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

    onVisibleChanged: {
        if (visible) {
            settings = Backend.call("settings");
            tabs.currentIndex = 0;
            resume.forceActiveFocus();
        }
    }
    Keys.onEscapePressed: player.closeMenu()

    Shortcut {
        enabled: menu.visible
        sequence: "F11"
        onActivated: menu.player.toggleFullScreen()
    }

    Rectangle {
        anchors.fill: parent
        color: "black"
        opacity: 0.6
    }

    Controls.Pane {
        anchors.centerIn: parent
        width: Math.min(parent.width - Kirigami.Units.gridUnit * 2, Kirigami.Units.gridUnit * 36)
        height: Math.min(parent.height - Kirigami.Units.gridUnit * 2, Kirigami.Units.gridUnit * 32)
        padding: Kirigami.Units.gridUnit
        background: Rectangle {
            color: Kirigami.Theme.backgroundColor
            radius: Kirigami.Units.cornerRadius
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
                    icon.name: "view-fullscreen-symbolic"
                    onClicked: menu.player.toggleFullScreen()
                }
                Item {
                    Layout.fillWidth: true
                }
                Controls.Button {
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
                Controls.TabButton {
                    text: i18nc("@title:tab", "Save States")
                }
                Controls.TabButton {
                    text: i18nc("@title:tab", "Cheats")
                }
                Controls.TabButton {
                    text: i18nc("@title:tab", "Settings")
                }
            }

            StackLayout {
                currentIndex: tabs.currentIndex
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
                                        onClicked: {
                                            menu.player.slot = state.modelData.slot;
                                            Backend.call("saveState", {slot: state.modelData.slot});
                                        }
                                    }
                                    Controls.Button {
                                        text: i18nc("@action:button Load this", "Load")
                                        enabled: !!state.modelData.saved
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
                    active: menu.visible && tabs.currentIndex === 1
                }

                Controls.ScrollView {
                    id: settingsView
                    contentWidth: availableWidth
                    Kirigami.FormLayout {
                        width: settingsView.availableWidth
                        Controls.ComboBox {
                            Kirigami.FormData.label: i18nc("@label:listbox", "Disc:")
                            visible: (menu.game.discs ?? []).length > 1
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
                            model: ["4:3", "16:9", i18nc("@item:inlistbox A picture's shape", "The whole window")]
                            currentIndex: Math.max(0, shapes.indexOf(menu.own.shape ?? (menu.own.widescreen ? "16:9" : "4:3")))
                            onActivated: i => menu.changeGame({shape: shapes[i]})
                        }
                        Controls.CheckBox {
                            text: i18nc("@option:check", "Smooth the picture")
                            checked: !!menu.settings.smooth
                            onToggled: menu.change({smooth: checked})
                        }
                        Controls.CheckBox {
                            visible: menu.game.console === "ps1"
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
                        Controls.Button {
                            text: i18nc("@action:button The PlayStation controller's", "Press the Analog Button")
                            visible: menu.game.console === "ps1"
                            onClicked: Backend.call("analog", {port: 0})
                        }
                    }
                }
            }
        }
    }

    Kirigami.PromptDialog {
        id: restart
        title: i18nc("@title:window", "Restart the Console")
        subtitle: i18n("What is not saved in the game will be lost.")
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
