import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

Kirigami.ApplicationWindow {
    id: root

    /// The player's window, while a game runs.
    property PlayWindow player: null

    title: i18nc("@title:window", "Texel")
    width: Kirigami.Units.gridUnit * 60
    height: Kirigami.Units.gridUnit * 40
    minimumWidth: Kirigami.Units.gridUnit * 20
    minimumHeight: Kirigami.Units.gridUnit * 20
    // The library closes with its window; a game stops first.
    onClosing: {
        player?.close();
        Qt.quit();
    }

    function open(page: string): void {
        pageStack.layers.clear();
        if (pageStack.depth > 0 && pageStack.get(0).objectName === page && pageStack.depth === 1) {
            return;
        }
        pageStack.clear();
        pageStack.push(Qt.resolvedUrl(page + ".qml"));
        pageStack.get(0).objectName = page;
    }

    /// Starts a game, from a slot's state when one is given.
    function play(id: string, title: string, state: int): void {
        if (player) {
            player.leave();
        }
        player = playWindow.createObject(null, {
            gameId: id,
            gameTitle: title,
        });
        player.start(state);
    }

    pageStack.globalToolBar.style: Kirigami.ApplicationHeaderStyle.ToolBar
    pageStack.columnView.columnResizeMode: Kirigami.ColumnView.SingleColumn

    globalDrawer: Kirigami.GlobalDrawer {
        id: drawer

        modal: !root.wideScreen
        collapsible: true
        collapsed: false
        width: Kirigami.Units.gridUnit * 12
        isMenu: false

        component Place: Kirigami.Action {
            required property string page
            checkable: true
            checked: root.pageStack.depth > 0 && root.pageStack.get(0)?.objectName === page
            onTriggered: root.open(page)
        }

        actions: [
            Place {
                page: "GamesPage"
                text: i18nc("@action:button", "Games")
                icon.name: "applications-games-symbolic"
            },
            Place {
                page: "CardsPage"
                text: i18nc("@action:button", "Memory Cards")
                icon.name: "media-flash-symbolic"
            },
            Place {
                page: "BiosPage"
                text: i18nc("@action:button", "BIOS")
                icon.name: "code-context-symbolic"
            },
            Place {
                page: "ControllersPage"
                text: i18nc("@action:button", "Controllers")
                icon.name: "input-gamepad-symbolic"
            },
            Place {
                page: "SettingsPage"
                text: i18nc("@action:button", "Settings")
                icon.name: "settings-configure-symbolic"
            },
            Kirigami.Action {
                text: i18nc("@action:button", "About Texel")
                icon.name: "help-about-symbolic"
                onTriggered: root.pageStack.layers.push(about)
            }
        ]
    }

    Component {
        id: about
        FormCard.AboutPage {}
    }

    Component {
        id: playWindow
        PlayWindow {
            onEnded: {
                if (root.player === this) {
                    root.player = null;
                }
                root.pageStack.get(root.pageStack.depth - 1)?.refresh?.();
            }
        }
    }

    Connections {
        target: Backend
        function onProblem(text: string): void {
            if (root.player?.visible) {
                root.player.say(text);
            } else {
                root.showPassiveNotification(text, "long");
            }
        }
    }

    Component.onCompleted: {
        if (Backend.failure) {
            pageStack.push(failed);
        } else {
            open("GamesPage");
        }
    }

    Component {
        id: failed
        Kirigami.Page {
            Kirigami.PlaceholderMessage {
                anchors.centerIn: parent
                width: parent.width - Kirigami.Units.gridUnit * 4
                icon.name: "dialog-error"
                text: i18n("Texel cannot start")
                explanation: Backend.failure
            }
        }
    }
}
