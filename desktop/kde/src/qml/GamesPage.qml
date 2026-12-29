import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

Kirigami.ScrollablePage {
    id: page

    title: i18nc("@title", "Games")

    actions: [
        Kirigami.Action {
            displayComponent: Kirigami.SearchField {
                implicitWidth: Kirigami.Units.gridUnit * 14
                text: Backend.games.text
                onTextChanged: Backend.games.text = text
            }
        },
        Kirigami.Action {
            displayComponent: Controls.ComboBox {
                model: [i18nc("@item:inlistbox Every console", "All consoles"), "PlayStation", "PlayStation 2"]
                currentIndex: ["", "ps1", "ps2"].indexOf(Backend.games.console)
                onActivated: index => Backend.games.console = ["", "ps1", "ps2"][index]
                Accessible.name: i18n("Console")
            }
        },
        Kirigami.Action {
            text: i18nc("@action:button", "Recently Played First")
            icon.name: "view-history-symbolic"
            displayHint: Kirigami.DisplayHint.IconOnly
            checkable: true
            checked: Backend.games.recent
            onToggled: Backend.games.recent = checked
        },
        Kirigami.Action {
            text: i18nc("@action:button", "Look for New Games")
            icon.name: "view-refresh-symbolic"
            displayHint: Kirigami.DisplayHint.IconOnly
            shortcut: StandardKey.Refresh
            enabled: !Backend.scanning
            onTriggered: Backend.call("rescan")
        }
    ]

    function refresh(): void {
        // When games were played changed.
        Backend.refreshGames();
    }

    FolderDialog {
        id: folder
        title: i18nc("@title:window", "Choose a Folder of Games")
        onAccepted: {
            const games = Backend.call("settings").games;
            games.push(Backend.path(selectedFolder));
            Backend.call("change", {settings: {games: games}});
        }
    }

    GridView {
        id: grid

        readonly property int columns: Math.max(2, Math.floor(width / (Kirigami.Units.gridUnit * 10)))

        model: Backend.games
        cellWidth: Math.floor(width / columns)
        cellHeight: cellWidth + Kirigami.Units.gridUnit * 3
        reuseItems: true
        cacheBuffer: cellHeight * 2
        activeFocusOnTab: true
        keyNavigationEnabled: true
        highlightMoveDuration: 0

        delegate: GameCard {
            width: grid.cellWidth
            height: grid.cellHeight
            onClicked: {
                grid.currentIndex = index;
                applicationWindow().pageStack.push(Qt.resolvedUrl("GamePage.qml"), {
                    gameId: gameId,
                    title: title,
                });
            }
        }

        Kirigami.LoadingPlaceholder {
            anchors.centerIn: parent
            visible: Backend.scanning && Backend.games.total === 0
            text: i18n("Looking through your folders…")
        }

        Kirigami.PlaceholderMessage {
            anchors.centerIn: parent
            width: parent.width - Kirigami.Units.gridUnit * 4
            visible: !Backend.scanning && Backend.games.count === 0
            icon.name: Backend.games.total > 0 ? "edit-find" : "applications-games"
            text: Backend.games.total > 0 ? i18n("No game matches") : i18n("No games yet")
            explanation: Backend.games.total > 0 ? "" : i18n("Choose a folder with your PlayStation and PlayStation 2 discs: CUE/BIN, ISO, CHD, PBP or zip files, or PlayStation programs (EXE).")
            helpfulAction: Kirigami.Action {
                enabled: Backend.games.total === 0
                text: i18nc("@action:button", "Add a Folder…")
                icon.name: "folder-add-symbolic"
                onTriggered: folder.open()
            }
        }
    }
}
