import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// What plugs into the console a cartridge is in, as the cartridge and the
/// console say (`PlayWindow.senses`).
Controls.ScrollView {
    id: root

    required property PlayWindow player
    property bool active: false
    /// Those linked: as the room has them, or here.
    readonly property var theirs: player.together ? Backend.room.linked ?? [] : player.others
    readonly property bool linked: theirs.length > 0
    readonly property bool mine: theirs.some(l => l.by === Backend.room.me)
    readonly property bool host: Backend.room.me === Backend.room.host
    readonly property int most: player.n64 ? 4 : has("four") ? 3 : 1
    /// This player may link one more.
    readonly property bool more: has("link") && theirs.length < most && (!player.together || !host && !mine)
    property var choices: []
    property bool linking: false

    contentWidth: availableWidth

    function has(sense: string): bool {
        return player.senses.includes(sense);
    }
    function find(): void {
        choices = Backend.call("linkable", {id: player.playedId, search: search.text}) ?? [];
    }
    function plug(id: string, title: string): void {
        linking = true;
        const together = player.together;
        Backend.ask("link", {id: id}, (ok, error) => {
            root.linking = false;
            if (error) {
                root.player.say(error);
            } else if (!together) {
                root.player.others = root.player.others.concat([{id: ok, title: title}]);
                // (Open for the next one, when there may be more.)
                if (!root.more) {
                    root.player.closeMenu();
                }
            }
        });
    }
    function unplug(id: int): void {
        Backend.call("unlink", {console: id});
        player.others = player.others.filter(o => o.id !== id);
    }
    function told(): string {
        if (player.n64) {
            return i18n("This game reads Game Boy cartridges: the first goes in player 1's controller, the next in player 2's. Some games only look for them as they start: restart the game once they are plugged in. What the game writes to them is kept as their saves.");
        }
        if (!player.together) {
            return linked ? i18n("This console is player 1's, each other one the next player's. Who is which is chosen in the settings.") : most > 1 ? i18n("Up to three other consoles beside this one, for several players here, or to trade with yourself. To play with someone elsewhere, open a room.") : i18n("A second console beside this one, for two players here, or to trade with yourself. To play with someone elsewhere, open a room.");
        }
        if (linked) {
            return i18n("Each plays on their own console, which they see and hear.");
        }
        return host ? i18n("A player of the room can link their console to yours, from here on their own computer.") : i18n("Link your own console to the host's, with a cartridge of yours and what you saved in it: you then play on it.");
    }
    function named(console: var): string {
        // (Known once it is linked, in a room.)
        const place = player.together ? player.consoles.indexOf(console.id) : player.others.findIndex(o => o.id === console.id);
        if (player.n64) {
            return place < 0 || player.together ? console.title : i18nc("Of a Transfer Pak: %1 a number, %2 a game", "Player %1: %2", place + 1, console.title);
        }
        const number = place < 0 ? "" : i18n("Player %1", place + 2);
        const who = !player.together ? "" : console.by === Backend.room.me ? i18n("your console") : (Backend.room.members ?? []).find(m => m.id === console.by)?.name ?? "?";
        const bare = player.together ? console.bare : !console.title;
        return [number, who, bare ? i18n("no cartridge: choose the game's single-cartridge mode, and it is sent over the cable") : console.title].filter(Boolean).join(" · ");
    }

    onActiveChanged: {
        if (active && has("link")) {
            find();
        }
    }

    ColumnLayout {
        width: root.availableWidth
        spacing: Kirigami.Units.smallSpacing

        Kirigami.Heading {
            visible: sun.visible
            level: 4
            text: i18nc("@title:group", "The Sun")
        }
        Controls.Label {
            Layout.fillWidth: true
            visible: sun.visible
            wrapMode: Text.Wrap
            text: i18n("The cartridge feels sunlight: from night, on the left, to the sun at noon.")
        }
        Controls.Slider {
            id: sun
            Layout.fillWidth: true
            visible: root.has("light") && !root.player.together
            from: 0
            to: 255
            value: root.player.sun
            Accessible.name: i18n("How strong the sun is")
            onMoved: {
                root.player.sun = Math.round(value);
                Backend.call("light", {level: root.player.sun});
            }
        }

        Kirigami.Heading {
            visible: cards.visible
            level: 4
            text: i18nc("@title:group", "Cards")
        }
        Controls.Label {
            Layout.fillWidth: true
            visible: cards.visible
            wrapMode: Text.Wrap
            text: i18n("Files of dot codes (.raw, .bin), or a picture of one strip alone, upright. They are pulled through one after the other when the e-Reader asks for a card.")
        }
        Controls.Button {
            id: cards
            visible: root.has("cards") || root.player.cards
            // (In a room, its host shows them.)
            enabled: !root.player.together || root.host
            text: i18nc("@action:button", "Choose Cards…")
            icon.name: "document-open-symbolic"
            onClicked: chooser.open()
        }
        FileDialog {
            id: chooser
            title: i18nc("@title:window", "Choose Cards")
            fileMode: FileDialog.OpenFiles
            nameFilters: [i18n("Cards (*.raw *.bin *.pgm *.png *.bmp *.jpg *.jpeg *.webp)"), i18n("All files (*)")]
            onAccepted: {
                for (const url of selectedFiles) {
                    Backend.call("dotCodes", {file: Backend.cardFile(url), name: decodeURIComponent(url.toString().split("/").pop())});
                }
            }
        }

        Kirigami.Heading {
            visible: gun.visible
            level: 4
            text: i18nc("@title:group", "Light Gun")
        }
        Controls.CheckBox {
            id: gun
            visible: root.has("zapper") && !root.player.together
            text: i18nc("@option:check", "The Zapper is plugged in, in the second controller's place")
            checked: root.player.gun
            onToggled: root.player.plugGun(checked)
        }
        Controls.Label {
            Layout.fillWidth: true
            visible: gun.visible
            wrapMode: Text.Wrap
            opacity: 0.7
            text: i18n("Aim with the mouse, click to shoot. The right button shoots away from the screen.")
        }

        Kirigami.Heading {
            visible: pointers.visible
            level: 4
            text: i18nc("@title:group", "Mouse and Light Guns")
        }
        Controls.ComboBox {
            id: pointers
            readonly property var kinds: ["", "mouse", "scope", "justifier"]
            visible: root.has("pointers") && !root.player.together
            model: [i18nc("@item:inlistbox", "Controllers only"), i18nc("@item:inlistbox", "Mouse"), "Super Scope", "Justifier"]
            currentIndex: Math.max(0, kinds.indexOf(root.player.pointer))
            Accessible.name: i18n("Plugged in")
            onActivated: i => root.player.pointWith(kinds[i])
        }
        Controls.Label {
            Layout.fillWidth: true
            visible: pointers.visible
            wrapMode: Text.Wrap
            opacity: 0.7
            text: [
                i18n("Some games are played with the console's mouse, or with a light gun."),
                i18n("The game has your mouse, until Escape. The first player's controller is then in the other port."),
                i18n("In the second controller's place: aim with the mouse, click to fire; the right button is the Cursor button. Start pauses, and Select switches Turbo."),
                i18n("In the second controller's place: aim with the mouse, click to shoot; the right button shoots away from the screen, to reload. Start is its own Start button."),
            ][pointers.currentIndex]
        }

        Kirigami.Heading {
            visible: paks.visible
            level: 4
            text: i18nc("@title:group", "In the Controllers")
        }
        Controls.Label {
            Layout.fillWidth: true
            visible: paks.visible
            wrapMode: Text.Wrap
            text: i18n("A Controller Pak keeps what some games save; a Rumble Pak shakes. A Rumble Pak can take its place once the game is saved, as on the console.")
        }
        GridLayout {
            id: paks
            readonly property var kinds: ["memory", "rumble", "none"]
            visible: root.player.n64 && !root.player.together
            columns: 2
            Repeater {
                model: paks.visible ? 8 : 0
                delegate: Loader {
                    id: cell
                    required property int index
                    readonly property int port: index >> 1
                    sourceComponent: index % 2 ? choice : label
                    Component {
                        id: label
                        Controls.Label {
                            text: i18n("Player %1", cell.port + 1)
                        }
                    }
                    Component {
                        id: choice
                        Controls.ComboBox {
                            model: [i18nc("@item:inlistbox", "Controller Pak"), i18nc("@item:inlistbox", "Rumble Pak"), i18nc("@item:inlistbox", "Nothing")]
                            currentIndex: paks.kinds.indexOf(root.player.paks[cell.port])
                            Accessible.name: i18n("Player %1's controller", cell.port + 1)
                            onActivated: i => root.player.plugPak(cell.port, paks.kinds[i])
                        }
                    }
                }
            }
        }

        Kirigami.Heading {
            Layout.topMargin: pointers.visible || gun.visible || sun.visible || paks.visible ? Kirigami.Units.largeSpacing : 0
            visible: root.has("link")
            level: 4
            text: root.player.n64 ? i18nc("@title:group", "Transfer Pak") : i18nc("@title:group", "Link Cable")
        }
        Controls.Label {
            Layout.fillWidth: true
            visible: root.has("link")
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
            text: root.told()
        }
        Repeater {
            model: root.has("link") ? root.theirs : []
            delegate: RowLayout {
                id: other
                required property var modelData
                Layout.fillWidth: true
                Controls.Label {
                    Layout.fillWidth: true
                    wrapMode: Text.Wrap
                    textFormat: Text.PlainText
                    text: root.named(other.modelData)
                }
                Controls.Button {
                    visible: !root.player.together || root.host || other.modelData.by === Backend.room.me
                    text: i18nc("@action:button", "Unplug")
                    icon.name: "network-disconnect-symbolic"
                    onClicked: root.unplug(other.modelData.id)
                }
            }
        }
        Controls.CheckBox {
            visible: root.has("wireless")
            // (In a room, its host chooses.)
            enabled: !root.player.together || root.host
            text: i18nc("@option:check", "Wireless adapters instead of the cable, for games that ask for them")
            checked: root.player.wireless
            onToggled: Backend.call("wireless", {on: checked})
        }
        Kirigami.SearchField {
            id: search
            Layout.fillWidth: true
            visible: root.more
            placeholderText: root.player.n64 ? i18nc("@info:placeholder", "A Game Boy cartridge") : i18nc("@info:placeholder", "A cartridge for it")
            onTextChanged: root.find()
        }
        Controls.ItemDelegate {
            Layout.fillWidth: true
            visible: search.visible && root.has("bare")
            enabled: !root.linking
            icon.name: "network-connect-symbolic"
            text: i18nc("@action:button a second console with nothing in it", "No cartridge (for the game's Single-Pak mode)")
            onClicked: root.plug("", "")
        }
        Repeater {
            model: search.visible ? root.choices : []
            delegate: Controls.ItemDelegate {
                required property var modelData
                Layout.fillWidth: true
                enabled: !root.linking
                icon.name: "network-connect-symbolic"
                text: modelData.same ? i18nc("%1: a game", "%1 (the same game)", modelData.title) : [modelData.title].concat(modelData.tags.map(t => "(" + t + ")")).join(" ")
                onClicked: root.plug(modelData.id, modelData.title)
            }
        }
    }
}
