import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// What plugs into the console a cartridge is in, as the cartridge and the
/// console say (`PlayWindow.senses`).
Controls.ScrollView {
    id: root

    required property PlayWindow player
    property bool active: false
    /// Linked, as the room has it.
    readonly property var theirs: player.together ? Backend.room.second ?? null : null
    readonly property bool linked: player.together ? !!theirs : player.linked
    readonly property bool mine: !player.together || theirs?.by === Backend.room.me
    readonly property bool host: Backend.room.me === Backend.room.host
    property var choices: []
    property bool linking: false

    contentWidth: availableWidth

    function has(sense: string): bool {
        return player.senses.includes(sense);
    }
    function find(): void {
        choices = Backend.call("linkable", {id: player.playedId, search: search.text}) ?? [];
    }
    function plug(id: var): void {
        linking = true;
        const together = player.together;
        Backend.ask("link", id === null ? {} : {id: id}, (ok, error) => {
            root.linking = false;
            if (error) {
                root.player.say(error);
            } else if (id !== null && !together) {
                root.player.closeMenu();
            }
        });
    }
    function told(): string {
        if (!player.together) {
            return linked ? i18n("Two consoles side by side: player 1 plays on the left one, player 2 on the right one. Who is which is chosen in the settings.") : i18n("A second console beside this one, for two players here, or to trade with yourself. To play with someone elsewhere, open a room.");
        }
        if (linked) {
            const who = mine ? i18n("Your console is linked") : i18nc("%1: a name", "%1's console is linked", (Backend.room.members ?? []).find(m => m.id === theirs.by)?.name ?? "?");
            if (theirs.bare) {
                return i18nc("%1: Your console is linked", "%1, without a cartridge: choose the game's single-cartridge mode, and it is sent over the cable.", who);
            }
            return theirs.title ? i18nc("%1: Your console is linked; %2: a game", "%1, with %2.", who, theirs.title) : who + ".";
        }
        return host ? i18n("A player of the room can link their console to yours, from here on their own computer.") : i18n("Link your own console to the host's, with a cartridge of yours and what you saved in it: you then play on it, with controller 2.");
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
            Layout.topMargin: gun.visible || sun.visible ? Kirigami.Units.largeSpacing : 0
            visible: root.has("link")
            level: 4
            text: i18nc("@title:group", "Link Cable")
        }
        Controls.Label {
            Layout.fillWidth: true
            visible: root.has("link")
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
            text: root.told()
        }
        Controls.Button {
            visible: root.has("link") && root.linked && (root.mine || root.host)
            enabled: !root.linking
            text: i18nc("@action:button", "Unplug the Cable")
            icon.name: "network-disconnect-symbolic"
            onClicked: root.plug(null)
        }
        Kirigami.SearchField {
            id: search
            Layout.fillWidth: true
            visible: root.has("link") && !root.linked && (!root.player.together || !root.host)
            placeholderText: i18nc("@info:placeholder", "A cartridge for it")
            onTextChanged: root.find()
        }
        Controls.ItemDelegate {
            Layout.fillWidth: true
            visible: search.visible && root.has("bare")
            enabled: !root.linking
            icon.name: "network-connect-symbolic"
            text: i18nc("@action:button a second console with nothing in it", "No cartridge (for the game's Single-Pak mode)")
            onClicked: root.plug("")
        }
        Repeater {
            model: search.visible ? root.choices : []
            delegate: Controls.ItemDelegate {
                required property var modelData
                Layout.fillWidth: true
                enabled: !root.linking
                icon.name: "network-connect-symbolic"
                text: modelData.same ? i18nc("%1: a game", "%1 (the same game)", modelData.title) : [modelData.title].concat(modelData.tags.map(t => "(" + t + ")")).join(" ")
                onClicked: root.plug(modelData.id)
            }
        }
    }
}
