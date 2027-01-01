import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

Kirigami.ScrollablePage {
    id: page

    /// Covers side by side, not the table (Net Yaroze games always are).
    property bool wantsCovers: false
    readonly property bool yaroze: games.netYaroze
    readonly property bool covers: wantsCovers || yaroze
    readonly property GameModel games: Backend.games
    readonly property bool cartridges: !!Backend.consoles.find(c => c.id === games.console)?.cartridge
    /// The table's columns, those there is room for.
    readonly property var columns: {
        const u = Kirigami.Units.gridUnit;
        const w = grid.width / u;
        return {
            cover: u * 3,
            year: w > 34 ? u * 3.5 : 0,
            genre: w > 44 ? u * 7 : 0,
            developer: w > 54 ? u * 8 : 0,
            region: w > 38 ? u * 6 : 0,
            dump: w > 28 ? u * 7.5 : 0,
        };
    }
    readonly property var orders: yaroze ? [
        {id: "title", name: i18nc("@title:column", "Game")},
        {id: "developer", name: i18nc("@title:column Who made a game", "Author")},
        {id: "played", name: i18nc("@title:column", "Last Played")}
    ] : [
        {id: "title", name: i18nc("@title:column", "Game")},
        {id: "year", name: i18nc("@title:column", "Released")},
        {id: "genre", name: i18nc("@title:column", "Genre")},
        {id: "developer", name: i18nc("@title:column", "Developer")},
        {id: "region", name: i18nc("@title:column", "Region")},
        {id: "dump", name: i18nc("@title:column A copy of a disc", "Dump")},
        {id: "played", name: i18nc("@title:column", "Last Played")}
    ]
    /// "GB, GBC": as the consoles are called.
    readonly property string cartridgeFiles: Backend.consoles.filter(c => c.cartridge).map(c => c.id.toUpperCase()).join(", ")
    readonly property bool filtered: Object.keys(games.filters).length > 0

    onOrdersChanged: if (!orders.some(o => o.id === games.order)) {
        games.order = "title";
    }

    title: i18nc("@title", "Games")

    actions: [
        Kirigami.Action {
            displayComponent: Kirigami.SearchField {
                implicitWidth: Kirigami.Units.gridUnit * 14
                placeholderText: page.yaroze ? i18nc("@info:placeholder", "Title, author…") : i18nc("@info:placeholder", "Title, genre, developer, serial…")
                text: page.games.text
                onTextChanged: page.games.text = text
            }
        },
        Kirigami.Action {
            visible: !page.yaroze
            text: page.covers ? i18nc("@action:button", "Show as a Table") : i18nc("@action:button", "Show the Covers")
            icon.name: page.covers ? "view-list-details-symbolic" : "view-list-icons-symbolic"
            displayHint: Kirigami.DisplayHint.IconOnly
            onTriggered: {
                page.wantsCovers = !page.wantsCovers;
                Backend.call("change", {settings: {covers: page.wantsCovers}});
            }
        },
        Kirigami.Action {
            text: i18nc("@action:button", "Look for New Games")
            icon.name: "view-refresh-symbolic"
            displayHint: Kirigami.DisplayHint.IconOnly
            shortcut: StandardKey.Refresh
            enabled: !Backend.scanning
            onTriggered: Backend.call("rescan")
        },
        Kirigami.Action {
            visible: !Backend.checking.id
            text: i18nc("@action:inmenu", "Check Every Dump…")
            icon.name: "document-edit-verify-symbolic"
            displayHint: Kirigami.DisplayHint.AlwaysHide
            onTriggered: checkAll.open()
        },
        Kirigami.Action {
            visible: !!Backend.checking.id
            text: i18nc("@action:inmenu", "Stop Checking Dumps")
            icon.name: "process-stop-symbolic"
            displayHint: Kirigami.DisplayHint.AlwaysHide
            onTriggered: Backend.call("stopChecks")
        }
    ]

    function refresh(): void {
        // When games were played changed.
        Backend.refreshGames();
    }
    Component.onCompleted: {
        const settings = Backend.call("settings");
        wantsCovers = !!settings?.covers;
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

    Kirigami.PromptDialog {
        id: checkAll
        title: i18nc("@title:window", "Check Every Dump")
        subtitle: i18n("Compares the discs on this computer with Redump's list, to find damaged or modified copies. Each is read whole, once: a large library takes hours. You can play meanwhile, and stop whenever you like.")
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Check")
            icon.name: "document-edit-verify-symbolic"
            onTriggered: {
                checkAll.close();
                Backend.call("checkDumps");
            }
        }
    }

    // (Not a ToolButton: the style draws its text itself.)
    component Head: Controls.AbstractButton {
        id: head
        property string order
        property real wide: 0
        readonly property bool mine: page.games.order === order
        visible: wide > 0
        Layout.minimumWidth: wide
        Layout.preferredWidth: wide
        Layout.maximumWidth: wide
        hoverEnabled: true
        text: page.orders.find(o => o.id === order)?.name ?? ""
        font: Kirigami.Theme.smallFont
        topPadding: Kirigami.Units.smallSpacing
        bottomPadding: Kirigami.Units.smallSpacing
        focusPolicy: Qt.NoFocus
        Accessible.description: mine ? page.games.descending ? i18n("Sorted, last first") : i18n("Sorted") : ""
        contentItem: RowLayout {
            spacing: Kirigami.Units.smallSpacing
            Controls.Label {
                text: head.text
                font.family: head.font.family
                font.pointSize: head.font.pointSize
                font.bold: head.mine
                font.underline: head.hovered
                elide: Text.ElideRight
            }
            Kirigami.Icon {
                visible: head.mine
                source: page.games.descending ? "arrow-down-symbolic" : "arrow-up-symbolic"
                Layout.preferredWidth: Kirigami.Units.iconSizes.small
                Layout.preferredHeight: Kirigami.Units.iconSizes.small
            }
            Item {
                Layout.fillWidth: true
            }
        }
        onClicked: {
            if (mine) {
                page.games.descending = !page.games.descending;
            } else {
                page.games.order = order;
            }
        }
    }

    header: ColumnLayout {
        spacing: 0
        ConsoleTabs {
            Layout.fillWidth: true
            counts: {
                page.games.total;
                const counts = {};
                for (const c of Backend.consoles) {
                    counts[c.id] = page.games.countOf(c.id) + (c.id === "ps1" ? page.games.countOfNetYaroze() : 0);
                }
                return counts;
            }
        }
        ReleaseTabs {
            Layout.fillWidth: true
            Layout.topMargin: Kirigami.Units.largeSpacing
            Layout.leftMargin: Kirigami.Units.largeSpacing
            counts: {
                page.games.total;
                return [page.games.countOf("ps1"), page.games.countOfNetYaroze()];
            }
        }
        Flow {
            id: filters
            // All six on a line, where they fit.
            readonly property real wide: Math.max(Kirigami.Units.gridUnit * 6, Math.min(Kirigami.Units.gridUnit * 8, Math.floor((width - 5 * spacing) / 6)))
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.smallSpacing
            spacing: Kirigami.Units.smallSpacing
            Repeater {
                model: page.yaroze ? [
                    {key: "developer", name: i18nc("@label:listbox Who made a game", "Author")}
                ] : [
                    {key: "year", name: i18nc("@label:listbox", "Released")},
                    {key: "genre", name: i18nc("@label:listbox", "Genre")},
                    {key: "developer", name: i18nc("@label:listbox", "Developer")},
                    {key: "publisher", name: i18nc("@label:listbox", "Publisher")},
                    {key: "region", name: i18nc("@label:listbox", "Region")},
                    {key: "dump", name: i18nc("@label:listbox", "Dump")}
                ]
                delegate: Controls.ComboBox {
                    id: filter
                    required property var modelData
                    property var choices: []
                    readonly property var chosen: page.games.filters[modelData.key]

                    /// Made when it opens: the others change with each letter
                    /// searched for.
                    function list(): void {
                        choices = page.games.choices(modelData.key);
                    }
                    function shown(value: string): string {
                        return value === "" ? i18nc("@item:inlistbox", "Unknown") : modelData.key === "dump" ? names.name(value) : value;
                    }

                    DumpBadge {
                        id: names
                        visible: false
                        cartridge: page.cartridges
                    }
                    width: filters.wide
                    popup.width: Math.max(width, Kirigami.Units.gridUnit * 14)
                    displayText: chosen === undefined ? modelData.name : shown(chosen)
                    font.bold: chosen !== undefined
                    Accessible.name: modelData.name
                    model: [i18nc("@item:inlistbox", "Any")].concat(choices.map(c => i18nc("%1: a value, %2: how many games have it", "%1 (%2)", shown(c.value), c.count)))
                    onPressedChanged: if (pressed) list()
                    Keys.onPressed: list()
                    popup.onAboutToShow: {
                        list();
                        currentIndex = chosen === undefined ? 0 : choices.findIndex(c => c.value === chosen) + 1;
                    }
                    onActivated: i => page.games.filter(modelData.key, i > 0 ? choices[i - 1].value : undefined)
                }
            }
            Controls.ComboBox {
                // (The table has its columns' heads.)
                visible: page.covers || page.games.order === "played" || page.columns.genre === 0
                width: Kirigami.Units.gridUnit * 10
                model: page.orders.map(o => i18nc("@item:inlistbox %1: what the list is sorted by", "By: %1", o.name))
                currentIndex: page.orders.findIndex(o => o.id === page.games.order)
                Accessible.name: i18n("Sort by")
                onActivated: i => page.games.order = page.orders[i].id
            }
            Controls.ToolButton {
                visible: page.filtered
                text: i18nc("@action:button", "Clear Filters")
                icon.name: "edit-clear-all-symbolic"
                onClicked: page.games.clearFilters()
            }
            Controls.Label {
                height: Kirigami.Units.gridUnit * 1.8
                verticalAlignment: Text.AlignVCenter
                leftPadding: Kirigami.Units.smallSpacing
                opacity: 0.7
                visible: page.filtered || page.games.text.length > 0
                text: i18np("One game", "%1 games", page.games.count)
            }
        }
        RowLayout {
            visible: !page.covers && page.games.count > 0
            Layout.fillWidth: true
            Layout.leftMargin: Kirigami.Units.largeSpacing
            Layout.rightMargin: Kirigami.Units.largeSpacing + page.width - grid.width
            spacing: Kirigami.Units.largeSpacing
            Item {
                Layout.preferredWidth: page.columns.cover
            }
            Head {
                order: "title"
                wide: 1
                Layout.fillWidth: true
                Layout.maximumWidth: Infinity
            }
            Head {
                order: "year"
                wide: page.columns.year
            }
            Head {
                order: "genre"
                wide: page.columns.genre
            }
            Head {
                order: "developer"
                wide: page.columns.developer
            }
            Head {
                order: "region"
                wide: page.columns.region
            }
            Head {
                order: "dump"
                wide: page.columns.dump
            }
        }
        Kirigami.Separator {
            Layout.fillWidth: true
        }
    }

    function openGame(index: int, id: string, title: string): void {
        grid.currentIndex = index;
        applicationWindow().pageStack.push(Qt.resolvedUrl("GamePage.qml"), {
            gameId: id,
            title: title,
        });
    }

    GridView {
        id: grid

        readonly property int columns: page.covers ? Math.max(2, Math.floor(width / (Kirigami.Units.gridUnit * 10))) : 1

        model: page.games
        cellWidth: Math.floor(width / columns)
        cellHeight: page.covers ? Math.round(cellWidth * (page.yaroze ? 0.75 : 1)) + Kirigami.Units.gridUnit * 3 : Kirigami.Units.gridUnit * 4.4
        reuseItems: true
        cacheBuffer: cellHeight * 2
        activeFocusOnTab: true
        keyNavigationEnabled: true
        highlightMoveDuration: 0
        delegate: page.covers ? card : row

        Component {
            id: card
            GameCard {
                yaroze: page.yaroze
                width: grid.cellWidth
                height: grid.cellHeight
                onClicked: page.openGame(index, gameId, title)
            }
        }
        Component {
            id: row
            GameRow {
                width: grid.cellWidth
                height: grid.cellHeight
                columns: page.columns
                onClicked: page.openGame(index, gameId, title)
            }
        }

        Kirigami.LoadingPlaceholder {
            anchors.centerIn: parent
            visible: Backend.scanning && page.games.total === 0
            text: i18n("Looking through your folders…")
            explanation: Backend.reading.all > 0 ? i18nc("%1, %2: numbers", "%1 of %2 discs read. This takes a while the first time only: what they are is remembered.", Backend.reading.read, Backend.reading.all) : ""
        }

        Kirigami.PlaceholderMessage {
            anchors.centerIn: parent
            width: parent.width - Kirigami.Units.gridUnit * 4
            readonly property bool none: page.games.total === 0
            readonly property bool narrowed: page.filtered || page.games.text.length > 0
            visible: !(Backend.scanning && none) && page.games.count === 0
            icon.name: narrowed && !none ? "edit-find" : "applications-games"
            text: none ? i18n("No games yet") : narrowed ? i18n("No game matches") : i18n("No games of this console")
            explanation: none ? i18nc("%1: kinds of files", "Choose a folder with your PlayStation and PlayStation 2 discs (CUE/BIN, ISO, CHD, PBP or zip files, or PlayStation programs, EXE), or with cartridges (%1 files, zipped or not).", cartridgeFiles) : ""
            helpfulAction: Kirigami.Action {
                enabled: page.games.total === 0
                text: i18nc("@action:button", "Add a Folder…")
                icon.name: "folder-add-symbolic"
                onTriggered: folder.open()
            }
        }
    }
}
