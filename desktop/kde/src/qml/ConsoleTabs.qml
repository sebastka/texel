import QtQuick
import QtQuick.Controls as Controls

import io.github.sebastka.texel

/// The consoles, each with how many things a page has of it: the same one
/// on every page.
Controls.TabBar {
    id: tabs

    /// How many of "ps1", and of "ps2".
    property var counts: [0, 0]
    /// How many Net Yaroze games: a tab of their own, where there are any.
    property int netYaroze: 0
    readonly property var consoles: ["ps1", "ps2"]

    // (As the bar changes it by itself too: no binding.)
    function follow(): void {
        currentIndex = netYaroze > 0 && Backend.games.netYaroze ? 2 : consoles.indexOf(Backend.games.console);
    }
    /// The bar is as it should be: a change is someone's choice (it also
    /// changes by itself, as tabs come and go).
    property bool settled: false
    function settle(): void {
        follow();
        settled = true;
    }
    Component.onCompleted: settle()
    onNetYarozeChanged: {
        settled = false;
        Qt.callLater(settle);
    }
    onCurrentIndexChanged: {
        if (!settled || currentIndex < 0) {
            return;
        }
        Backend.games.console = consoles[currentIndex] ?? "ps1";
        if (netYaroze > 0) {
            Backend.games.netYaroze = currentIndex === 2;
        }
    }

    Connections {
        target: Backend.games
        function onConsoleChanged(): void {
            tabs.follow();
        }
    }

    Repeater {
        model: tabs.netYaroze > 0 ? ["PlayStation", "PlayStation 2", "Net Yaroze"] : ["PlayStation", "PlayStation 2"]
        delegate: Controls.TabButton {
            required property int index
            required property string modelData
            text: i18nc("@title:tab %1: a console, %2: how many of its games there are", "%1 (%2)", modelData, tabs.counts[index] ?? tabs.netYaroze)
            focusPolicy: Qt.StrongFocus
        }
    }
}
