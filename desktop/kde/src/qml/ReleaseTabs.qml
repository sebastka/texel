import QtQuick
import QtQuick.Controls as Controls

import io.github.sebastka.texel

/// Under the PlayStation's tab, where the library has Net Yaroze games: the
/// games that were sold, or these.
Controls.TabBar {
    id: tabs

    /// How many games were sold, and how many are Net Yaroze games.
    property var counts: [0, 0]

    visible: Backend.games.console === "ps1" && counts[1] > 0

    // (As the bar changes it by itself too: no binding.)
    function follow(): void {
        currentIndex = Backend.games.netYaroze ? 1 : 0;
    }
    /// The bar is as it should be: a change is someone's choice (it also
    /// changes by itself, as its tabs are made).
    property bool settled: false
    Component.onCompleted: {
        follow();
        settled = true;
    }
    onCurrentIndexChanged: if (settled && currentIndex >= 0) {
        Backend.games.netYaroze = currentIndex === 1;
    }
    // The last of them left the library: no tab leads back.
    onCountsChanged: if (counts[0] > 0 && counts[1] === 0) {
        Backend.games.netYaroze = false;
    }

    Connections {
        target: Backend.games
        function onFilterChanged(): void {
            tabs.follow();
        }
    }

    Repeater {
        model: [i18nc("@title:tab PlayStation games that were sold", "Official Releases"), "Net Yaroze"]
        delegate: Controls.TabButton {
            required property int index
            required property string modelData
            text: i18nc("@title:tab %1: a kind of games, %2: how many there are", "%1 (%2)", modelData, tabs.counts[index])
            focusPolicy: Qt.StrongFocus
        }
    }
}
