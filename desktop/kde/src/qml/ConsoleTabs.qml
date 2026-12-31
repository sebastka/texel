import QtQuick
import QtQuick.Controls as Controls

import io.github.sebastka.texel

/// The consoles, each with how many things a page has of it: the same one
/// on every page.
Controls.TabBar {
    id: tabs

    /// How many of "ps1", and of "ps2".
    property var counts: [0, 0]
    readonly property var consoles: ["ps1", "ps2"]

    // (As the bar changes it by itself too: no binding.)
    function follow(): void {
        currentIndex = consoles.indexOf(Backend.games.console);
    }
    /// The bar is as it should be: a change is someone's choice (it also
    /// changes by itself, as its tabs are made).
    property bool settled: false
    Component.onCompleted: {
        follow();
        settled = true;
    }
    onCurrentIndexChanged: if (settled && currentIndex >= 0) {
        Backend.games.console = consoles[currentIndex];
    }

    Connections {
        target: Backend.games
        function onConsoleChanged(): void {
            tabs.follow();
        }
    }

    Repeater {
        model: ["PlayStation", "PlayStation 2"]
        delegate: Controls.TabButton {
            required property int index
            required property string modelData
            text: i18nc("@title:tab %1: a console, %2: how many of its games there are", "%1 (%2)", modelData, tabs.counts[index])
            focusPolicy: Qt.StrongFocus
        }
    }
}
