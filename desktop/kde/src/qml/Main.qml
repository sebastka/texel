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

    /// Said where it is seen.
    function tell(text: string): void {
        if (player?.visible) {
            player.say(text);
        } else {
            showPassiveNotification(text, "long");
        }
    }

    /// Starts a game, from a slot's state when one is given.
    function play(id: string, title: string, state: int): void {
        begin({gameId: id, gameTitle: title}, state);
    }

    /// Starts a console without a disc.
    function startConsole(biosId: string, console: string): void {
        begin({gameId: "", biosId: biosId, system: console, gameTitle: console === "ps2" ? "PlayStation 2" : "PlayStation"}, 0);
    }

    /// Plays the room's game, which its host started.
    function follow(title: string): void {
        begin({gameId: "", gameTitle: title, guest: true}, 0);
    }

    function begin(properties: var, state: int): void {
        if (player) {
            player.superseded = true;
            player.leave();
        }
        player = playWindow.createObject(null, properties);
        player.start(state);
    }

    /// The page before; from the first, the list of pages.
    function goBack(): void {
        if (pageStack.layers.depth > 1) {
            pageStack.layers.pop();
        } else if (pageStack.depth > 1) {
            pageStack.pop();
        } else {
            Pad.enter(drawer.contentItem);
        }
    }

    /// The next page of the list, or the one before.
    function turnPage(by: int): void {
        const pages = drawer.actions.filter(a => a.page).map(a => a.page);
        const now = pages.indexOf(pageStack.get(0)?.objectName);
        open(pages[(now + by + pages.length) % pages.length]);
        Qt.callLater(() => Pad.enter(pageStack.currentItem));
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
                page: "TogetherPage"
                text: i18nc("@action:button", "Play Together")
                icon.name: "system-users-symbolic"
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

    // Controllers, where the game does not have them.
    Binding {
        target: Pad
        property: "page"
        value: root.player?.active ? root.player.contentItem : root.pageStack.currentItem
    }
    Connections {
        target: Pad
        function onMenu(): void {
            const p = root.player;
            if (p?.menu) {
                p.closeMenu();
            } else {
                p?.openMenu();
            }
        }
        function onBack(): void {
            if (root.player?.active) {
                root.player.back();
            } else {
                root.goBack();
            }
        }
        function onTurn(by: int): void {
            if (root.player?.active) {
                root.player.turnTab(by);
            } else if (root.pageStack.layers.depth === 1) {
                root.turnPage(by);
            }
        }
    }

    /// When the last line of the room's was said.
    property double lastSaid: 0

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            switch (name) {
            case "pad":
                Pad.move(data.move);
                break;
            case "controller":
                // Whose it is matters while they play.
                if (root.player?.playing) {
                    const known = data.port !== null && !root.player.together;
                    root.player.say(data.here ? known ? i18n("%1 connected: player %2", data.name, data.port + 1) : i18n("%1 connected", data.name) : known ? i18n("%1 disconnected: it was player %2's", data.name, data.port + 1) : i18n("%1 disconnected", data.name));
                }
                break;
            case "roomGame":
                if (data.title) {
                    root.follow(data.title);
                } else if (root.player?.guest) {
                    root.player.leave();
                    root.showPassiveNotification(i18n("The host stopped the game."));
                }
                break;
            case "roomEnded":
                if (root.player?.guest) {
                    root.player.leave();
                }
                if (data.why) {
                    root.tell(data.why);
                }
                break;
            }
        }
        function onRoomChanged(): void {
            const chat = Backend.room.chat ?? [];
            const line = chat[chat.length - 1];
            if (!line || line.at <= root.lastSaid) {
                return;
            }
            const first = root.lastSaid === 0;
            root.lastSaid = line.at;
            // Over the game, where the room's lines are not seen.
            if (!first && root.player?.playing && line.from !== Backend.room.me) {
                root.player.say(line.from === null ? line.text : i18nc("%1: who says %2", "%1: %2", line.name, line.text));
            }
        }
        function onProblem(text: string): void {
            root.tell(text);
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
