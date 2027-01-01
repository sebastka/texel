import QtQuick
import QtQuick.Controls as Controls

import io.github.sebastka.texel

/// The consoles, each with how many things a page has of it: the same one
/// on every page that has it.
Controls.TabBar {
    id: tabs

    /// How many, by the console's id.
    property var counts: ({})
    /// The consoles a page is about: {id, name}. The PlayStations always;
    /// one with cartridges when there is something of it.
    property var consoles: Backend.consoles.filter(c => !c.cartridge || counts[c.id] > 0)
    /// The one shown: the page's first when it has nothing to do with the
    /// one chosen elsewhere.
    readonly property string current: consoles.some(c => c.id === Backend.games.console) ? Backend.games.console : consoles[0]?.id ?? "ps1"
    readonly property string ids: consoles.map(c => c.id).join()

    // (As the bar changes it by itself too: no binding.)
    function follow(): void {
        currentIndex = consoles.findIndex(c => c.id === current);
        settled = true;
    }
    /// The bar is as it should be: a change is someone's choice (it also
    /// changes by itself, as its tabs are made).
    property bool settled: false
    Component.onCompleted: follow()
    onIdsChanged: {
        settled = false;
        Qt.callLater(follow);
    }
    onCurrentIndexChanged: if (settled && currentIndex >= 0 && consoles[currentIndex].id !== current) {
        Backend.games.console = consoles[currentIndex].id;
    }

    Connections {
        target: Backend.games
        function onConsoleChanged(): void {
            tabs.follow();
        }
    }

    Repeater {
        // (By their ids: a count changes no tab.)
        model: tabs.ids.split(",")
        delegate: Controls.TabButton {
            required property string modelData
            text: i18nc("@title:tab %1: a console, %2: how many of its games there are", "%1 (%2)", Backend.consoles.find(c => c.id === modelData)?.name ?? "", tabs.counts[modelData] ?? 0)
            focusPolicy: Qt.StrongFocus
        }
    }
}
