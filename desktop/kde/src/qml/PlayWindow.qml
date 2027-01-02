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
    /// In a room, playing what its host started: nothing of it is kept.
    property bool guest: false
    /// A console without a disc: its BIOS, and which one it is.
    property string biosId
    property string system
    /// Run in step with a room: it does not stop for one of them.
    readonly property bool together: running && !!Backend.room.game
    /// The keyboard and the controllers are the game's.
    readonly property bool playing: running && !menu
    /// Another game takes its place.
    property bool superseded: false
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
    /// The picture's own shape.
    property real ratio: 4 / 3
    readonly property bool cartridge: !!info.game?.cartridge || senses.length > 0
    /// What its cartridge and console have: "tilt", "gyro", "light",
    /// "zapper", "link" ("four": three others can be), "bare", "pointers"
    /// ("for-mouse" and such: made for it), "pads" (four controllers),
    /// "pak-memory" and such (controllers take paks: the best one for it),
    /// "transfer" (what is linked are Game Boy cartridges).
    property var senses: []
    /// The consoles linked, by their ids, from the second on; and, but in a
    /// room, what is in them: `{id, title}`, an empty title for none.
    property var consoles: []
    property var others: []
    readonly property bool linked: consoles.length > 0
    /// By wireless adapters, not a cable.
    property bool wireless: false
    /// One of them reads cards with dot codes.
    property bool cards: false
    /// The light gun is plugged in; the sun on the cartridge's sensor.
    property bool gun: false
    /// In a controller's place, on a Super Nintendo: "mouse", "scope",
    /// "justifier", or nothing.
    property string pointer: ""
    property int sun: 0
    /// Of a Nintendo 64: what is in each controller.
    property var paks: []
    readonly property bool n64: senses.some(s => s.startsWith("pak-"))
    /// The game that runs (a room's too, which may not be listed here).
    property string playedId: gameId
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
        if (guest || biosId) {
            play();
            return;
        }
        preparing = Backend.call("prepare", {id: gameId}) === true;
        if (!preparing) {
            play();
        }
    }

    function play(): void {
        starting = true;
        const [call, args] = guest ? ["playRoom", {}] : biosId ? ["console", {bios: biosId}] : ["play", first > 0 ? {id: gameId, state: first} : {id: gameId}];
        Backend.ask(call, args, (ok, error) => {
            root.starting = false;
            if (root.closed) {
                // (The one that took its place stops it, if it did not.)
                root.finish(!root.superseded);
            } else if (error) {
                root.failure = error;
            } else {
                root.running = true;
                root.playedId = ok.id;
                if (root.guest) {
                    // Its own settings (the picture's shape), when it is
                    // in the library here too.
                    root.gameId = ok.listed ? ok.id : "";
                    root.refresh();
                    return;
                }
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
        if (!gameId) {
            info = biosId ? {game: {console: system}} : info;
            return;
        }
        info = Backend.call("game", {id: gameId}) ?? {};
        const here = info.states ?? [];
        states = here.concat(states.filter(s => s.slot > 100));
        if (info.game?.server && !guest) {
            Backend.ask("serverStates", {id: gameId}, (ok, error) => {
                if (ok) {
                    root.states = here.concat(ok);
                }
            });
        }
    }

    /// The window is closed, and nothing is starting any more.
    function finish(stop: bool): void {
        if (stop) {
            Backend.call("stop");
        }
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

    /// What the game is made for, when it is not a controller.
    function madeFor(): string {
        return ["mouse", "scope", "justifier"].find(p => senses.includes(`for-${p}`)) ?? "";
    }

    /// Something in a controller's place, the next time too.
    function pointWith(what: string): void {
        pointer = what;
        Backend.call("point", {pointer: what});
        Backend.call("changeGame", {id: gameId, settings: Object.assign({}, info.settings, {pointer: what === madeFor() ? null : what || "none"})});
        refresh();
        if (what === "mouse") {
            say(i18n("The game has the mouse; Escape lets it go"));
        }
    }

    /// What is in a controller, the next time too: "memory", "rumble" or
    /// "none".
    function plugPak(port: int, pak: string): void {
        paks = paks.map((p, i) => i === port ? pak : p);
        Backend.call("pak", {port: port, pak: pak});
        Backend.call("changeGame", {id: gameId, settings: Object.assign({}, info.settings, {paks: paks})});
        refresh();
    }

    /// The light gun, as it will be the next time too.
    function plugGun(on: bool): void {
        gun = on;
        Backend.call("gun", {on: on});
        Backend.call("changeGame", {id: gameId, settings: Object.assign({}, info.settings, {gun: on})});
        refresh();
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
        if (together) {
            // The game goes on, beside it.
            menu = true;
            requestActivate();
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

    /// A controller's way back.
    function back(): void {
        if (menu) {
            closeMenu();
        } else if (failure) {
            leave();
        }
    }
    function turnTab(by: int): void {
        if (menu) {
            pauseMenu.turnTab(by);
        }
    }

    /// Whether this can be done; not when it would leave the others behind.
    function alone(): bool {
        if (together) {
            say(i18n("Not while playing in a room"));
        }
        if (biosId) {
            say(i18n("A console without a disc has no save states"));
        }
        return !together && !biosId;
    }

    function say(text: string): void {
        note.text = text;
        note.show();
    }

    onClosing: {
        note.visible = false;
        view.playing = false;
        running = false;
        container.visible = false;
        closed = true;
        if (!starting) {
            finish(true);
        }
    }

    onPlayingChanged: Backend.call("inGame", {on: playing})

    onActiveChanged: {
        if (!active && running && !menu && !together && settings.pauseInBackground) {
            openMenu();
        }
    }

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            switch (name) {
            case "started":
                root.senses = data.senses;
                if (data.senses.includes("tilt")) {
                    root.say(i18n("Tilt it with the left stick, or W, A, S and D"));
                } else if (data.senses.includes("gyro")) {
                    root.say(i18n("Turn it with the left stick, or A and D"));
                } else if (data.senses.includes("light")) {
                    root.say(i18n("The sun shines from the menu (Esc), in Accessories"));
                }
                root.gun = !root.guest && data.senses.includes("zapper") && !!root.info.settings?.gun;
                if (root.gun) {
                    Backend.call("gun", {on: true});
                }
                if (root.n64) {
                    // (Only the first has a Controller Pak by itself, as in the core.)
                    const usual = data.senses.find(s => s.startsWith("pak-")).slice(4);
                    const kept = root.guest ? null : root.info.settings?.paks;
                    root.paks = [0, 1, 2, 3].map(port => kept?.[port] || (usual === "memory" && port > 0 ? "none" : usual));
                    if (kept) {
                        root.paks.forEach((pak, port) => Backend.call("pak", {port: port, pak: pak}));
                    }
                }
                if (!root.guest && data.senses.includes("pointers")) {
                    const kept = root.info.settings?.pointer ?? root.madeFor();
                    root.pointer = kept === "none" ? "" : kept;
                    Backend.call("point", {pointer: root.pointer});
                    if (root.pointer === "mouse") {
                        root.say(i18n("The mouse is the console's; Escape lets it go"));
                    } else if (root.pointer) {
                        root.say(i18n("Aim the light gun with the mouse, click to shoot"));
                    }
                }
                break;
            case "ratio":
                root.ratio = data.ratio;
                break;
            case "dotCodes":
                root.say(data.error ? i18nc("%1: a file, %2: why", "%1: %2", data.name, data.error) : i18nc("%1: a file", "%1: the e-Reader reads it when it asks for a card", data.name));
                break;
            case "linked":
                root.consoles = data.consoles;
                root.wireless = data.wireless;
                root.cards = data.cards;
                if (root.together || data.error) {
                    root.others = root.others.filter(o => data.consoles.includes(o.id));
                }
                if (data.error) {
                    root.say(i18n("The console could not be linked: %1", data.error));
                }
                break;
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
        anchors.rightMargin: root.menu && root.together ? pauseMenu.width : 0
        visible: root.running && (!root.menu || root.together)
        window: GameView {
            id: view
            playing: root.playing
            mouse: root.cartridge && !root.n64 ? root.pointer === "mouse" && !root.together : !!root.settings.mouse
            gun: (root.gun || root.pointer === "scope" || root.pointer === "justifier") && !root.together
            secondButton: root.pointer === "scope"
            mouseSpeed: root.settings.mouseSpeed ?? 1
            onMenuWanted: root.openMenu()
            onFullScreenWanted: root.toggleFullScreen()
            onSaveWanted: {
                if (root.alone()) {
                    Backend.call("saveState", {slot: root.slot});
                }
            }
            onLoadWanted: {
                if (root.alone()) {
                    root.load(root.slot);
                }
            }
            onFastWanted: on => {
                if (!root.together) {
                    Backend.call("fast", {on: on});
                }
            }
        }
    }

    // What the game says while its picture covers this window: over it. (Not
    // a popup, which would take the keys and the clicks.)
    Window {
        id: note
        property alias text: said.text
        readonly property int padding: Kirigami.Units.largeSpacing
        function show(): void {
            visible = true;
            gone.restart();
        }
        flags: Qt.ToolTip | Qt.FramelessWindowHint | Qt.WindowDoesNotAcceptFocus | Qt.WindowTransparentForInput
        transientParent: root
        x: root.x + Kirigami.Units.gridUnit
        y: root.y + Kirigami.Units.gridUnit
        width: said.implicitWidth + 2 * padding
        height: said.implicitHeight + 2 * padding
        color: Kirigami.Theme.backgroundColor
        Controls.Label {
            id: said
            anchors.centerIn: parent
            textFormat: Text.PlainText
        }
        Timer {
            id: gone
            interval: 2500
            onTriggered: note.visible = false
        }
    }

    Image {
        // In the game's shape: the pixels are not square.
        readonly property string shape: pauseMenu.own.shape ?? (pauseMenu.own.widescreen ? "16:9" : "4:3")
        readonly property real ratio: shape === "fill" ? parent.width / parent.height : shape === "16:9" ? 16 / 9 : root.ratio
        anchors.centerIn: parent
        width: Math.min(parent.width, parent.height * ratio)
        height: width / ratio
        visible: root.menu && !root.together
        smooth: !!root.settings.smooth
        source: root.menu ? Backend.url(root.still) : ""
        cache: false
    }

    PauseMenu {
        id: pauseMenu
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.right: parent.right
        width: root.together ? Math.min(parent.width, Kirigami.Units.gridUnit * 26) : parent.width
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
