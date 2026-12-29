import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// A game's own window: its picture, and the menu that pauses it.
Kirigami.AbstractApplicationWindow {
    id: root

    required property string gameId
    required property string gameTitle
    /// Its settings when it started, and the application's.
    property var info: ({})
    property var settings: ({})
    /// Save states: here, then the server's.
    property var states: []
    property bool running: false
    property bool menu: false
    property string failure: ""
    property string still: ""
    property int stills: 0
    property var speed: null
    /// Its disc is read before it starts.
    property bool preparing: false
    property bool starting: false
    /// The save state it starts from, or 0.
    property int first: 0
    property bool closed: false
    /// The slot of F5 and F9.
    property int slot: 1

    signal ended

    title: i18nc("@title:window %1: a game", "%1 — Texel", gameTitle)
    width: 960
    height: 720
    minimumWidth: 320
    minimumHeight: 240
    color: "black"

    function start(state: int): void {
        settings = Backend.call("settings");
        refresh();
        if (state > 0) {
            slot = state;
        }
        if (settings.fullScreen) {
            showFullScreen();
        } else {
            show();
        }
        first = state;
        preparing = Backend.call("prepare", {id: gameId}) === true;
        if (!preparing) {
            play();
        }
    }

    function play(): void {
        starting = true;
        Backend.ask("play", first > 0 ? {id: gameId, state: first} : {id: gameId}, (ok, error) => {
            root.starting = false;
            if (root.closed) {
                root.finish();
            } else if (error) {
                root.failure = error;
            } else {
                root.running = true;
                // The other discs, for when they are asked for.
                for (const disc of root.info.game?.discs ?? []) {
                    if (disc !== gameId) {
                        Backend.call("prepare", {id: disc});
                    }
                }
            }
        });
    }

    /// Reads the game's settings and save states again.
    function refresh(): void {
        info = Backend.call("game", {id: gameId}) ?? {};
        const here = info.states ?? [];
        states = here.concat(states.filter(s => s.slot > 100));
        if (info.game?.server) {
            Backend.ask("serverStates", {id: gameId}, (ok, error) => {
                if (ok) {
                    root.states = here.concat(ok);
                }
            });
        }
    }

    /// The window is closed, and nothing is starting any more.
    function finish(): void {
        Backend.call("stop");
        ended();
        destroy(1000);
    }

    /// Stops the game and closes.
    function leave(): void {
        close();
    }

    function load(slot: int): void {
        // (The server's take a moment.)
        Backend.ask("loadState", {slot: slot}, null);
    }

    function toggleFullScreen(): void {
        if (visibility === Window.FullScreen) {
            showNormal();
        } else {
            showFullScreen();
        }
    }

    function openMenu(): void {
        if (!running || menu) {
            return;
        }
        Backend.call("pause", {on: true});
        // The picture stays under the menu.
        still = Backend.temporary("still-" + ++stills + ".png");
        Backend.call("picture", {file: still});
    }

    function closeMenu(): void {
        menu = false;
        still = "";
        Backend.call("pause", {on: false});
    }

    function say(text: string): void {
        note.text = text;
        note.show();
    }

    onClosing: {
        view.playing = false;
        running = false;
        container.visible = false;
        closed = true;
        if (!starting) {
            finish();
        }
    }

    onActiveChanged: {
        if (!active && running && !menu && settings.pauseInBackground) {
            openMenu();
        }
    }

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            switch (name) {
            case "speed":
                root.speed = data;
                break;
            case "prepared":
                if (data.id === root.gameId && root.preparing) {
                    root.preparing = false;
                    if (data.error) {
                        root.failure = data.error;
                    } else if (!root.closed) {
                        root.play();
                    }
                }
                break;
            case "failed":
                root.running = false;
                root.menu = false;
                root.failure = data.error;
                break;
            case "picture":
                if (data.file === root.still) {
                    root.menu = true;
                }
                break;
            case "stateSaved":
                root.say(data.error ? i18n("The state could not be saved: %1", data.error) : i18nc("%1: Slot 1", "Saved: %1", Backend.slot(data.slot)));
                root.refresh();
                break;
            case "stateLoaded":
                root.say(data.error ? i18n("The state could not be loaded: %1", data.error) : i18nc("%1: Slot 1", "Loaded: %1", Backend.slot(data.slot)));
                break;
            case "discChanged":
                if (data.error) {
                    root.say(i18n("The disc could not be changed: %1", data.error));
                }
                break;
            case "codesRefused":
                root.say(i18np("A code could not be used", "%1 codes could not be used", data.codes.length));
                break;
            }
        }
    }

    WindowContainer {
        id: container
        anchors.fill: parent
        visible: root.running && !root.menu
        window: GameView {
            id: view
            playing: root.running && !root.menu
            onMenuWanted: root.openMenu()
            onFullScreenWanted: root.toggleFullScreen()
            onSaveWanted: Backend.call("saveState", {slot: root.slot})
            onLoadWanted: root.load(root.slot)
            onFastWanted: on => Backend.call("fast", {on: on})
        }
    }

    // What the game says while its picture covers this window: over it.
    Controls.Popup {
        id: note
        property alias text: said.text
        function show(): void {
            open();
            gone.restart();
        }
        parent: root.contentItem
        popupType: Controls.Popup.Window
        closePolicy: Controls.Popup.NoAutoClose
        focus: false
        x: Kirigami.Units.gridUnit
        y: Kirigami.Units.gridUnit
        padding: Kirigami.Units.largeSpacing
        contentItem: Controls.Label {
            id: said
            textFormat: Text.PlainText
        }
        Timer {
            id: gone
            interval: 2500
            onTriggered: note.close()
        }
    }

    Image {
        // In the game's shape: the pixels are not square.
        readonly property string shape: pauseMenu.own.shape ?? (pauseMenu.own.widescreen ? "16:9" : "4:3")
        readonly property real ratio: shape === "fill" ? parent.width / parent.height : shape === "16:9" ? 16 / 9 : 4 / 3
        anchors.centerIn: parent
        width: Math.min(parent.width, parent.height * ratio)
        height: width / ratio
        visible: root.menu
        source: root.menu ? Backend.url(root.still) : ""
        cache: false
    }

    PauseMenu {
        id: pauseMenu
        anchors.fill: parent
        visible: root.menu
        player: root
    }

    Controls.BusyIndicator {
        anchors.centerIn: parent
        visible: !root.running && !root.failure
        running: visible
    }

    Kirigami.PlaceholderMessage {
        anchors.centerIn: parent
        width: parent.width - Kirigami.Units.gridUnit * 4
        visible: root.failure.length > 0
        Kirigami.Theme.inherit: false
        Kirigami.Theme.colorSet: Kirigami.Theme.Complementary
        icon.name: "dialog-error"
        text: i18n("The game cannot be played")
        explanation: root.failure
        helpfulAction: Kirigami.Action {
            text: i18nc("@action:button", "Close")
            icon.name: "window-close-symbolic"
            onTriggered: root.leave()
        }
    }

    Kirigami.PlaceholderMessage {
        anchors.centerIn: parent
        width: parent.width - Kirigami.Units.gridUnit * 4
        visible: root.preparing
        Kirigami.Theme.inherit: false
        Kirigami.Theme.colorSet: Kirigami.Theme.Complementary
        text: i18n("Reading the disc…")
        explanation: i18n("A zipped disc is read whole once, the first time it is played.")
        Controls.ProgressBar {
            Layout.alignment: Qt.AlignHCenter
            indeterminate: true
        }
    }
}
