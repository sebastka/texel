import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// The room: who is in it, who holds the controllers, its settings, what is
/// said.
ColumnLayout {
    id: panel

    readonly property var room: Backend.room
    /// The game takes four controllers.
    property bool four: false
    readonly property bool host: room.me === room.host
    readonly property var game: room.game ?? null
    readonly property var members: room.members ?? []
    readonly property var chat: room.chat ?? []

    spacing: Kirigami.Units.largeSpacing

    /// A member's direct connection, after their round trip.
    function direct(d: var): string {
        switch (d?.state) {
        case "direct":
            return i18nc("A connection to someone", "direct");
        case "relayed":
            return i18nc("A connection to someone", "direct, relayed");
        case "connecting":
            return d.why ? i18nc("%1: why", "no direct path: %1", d.why) : i18n("connecting directly…");
        case "failed":
            return d.why ? i18nc("%1: why", "no direct path: %1", d.why) : i18n("no direct path");
        }
        return "";
    }
    /// "ABCDEF", as people read it.
    function shown(code: string): string {
        return code.slice(0, 3) + "-" + code.slice(3);
    }
    function doing(): string {
        const names = game?.waitingFor ?? [];
        if (!room.title) {
            return host ? i18n("Start a game from the library: everyone plays it with you.") : i18n("The host is choosing a game.");
        }
        if (!game) {
            return i18nc("%1: a game", "The room plays %1.", room.title);
        }
        if (game.stage === "syncing") {
            return i18n("Getting the host's game…");
        }
        if (game.stage === "stalled" && names.length > 0) {
            return i18nc("%1: names", "Waiting for %1…", names.join(", "));
        }
        const parts = [i18nc("%1: a game", "Playing %1", room.title)];
        if (game.delay !== null) {
            parts.push(i18np("Input delay: one frame", "Input delay: %1 frames", game.delay));
        }
        if (game.replayed !== null) {
            parts.push(i18np("one frame corrected lately", "%1 frames corrected lately", game.replayed));
        }
        return parts.join(" · ");
    }

    RowLayout {
        spacing: Kirigami.Units.largeSpacing
        Kirigami.Heading {
            text: panel.shown(panel.room.code ?? "")
            font.family: Kirigami.Theme.fixedWidthFont.family
            Accessible.name: i18nc("%1: letters and digits", "The room's code: %1", text)
        }
        Controls.Button {
            id: copy
            text: i18nc("@action:button", "Copy Link")
            icon.name: "edit-copy-symbolic"
            onClicked: {
                Backend.copy(panel.room.link);
                text = i18nc("The link is in the clipboard", "Copied");
            }
        }
        Item {
            Layout.fillWidth: true
        }
        Controls.Button {
            readonly property bool closes: panel.host && !panel.members.some(m => m.registered && m.id !== panel.room.me)
            text: closes ? i18nc("@action:button", "Close the Room") : i18nc("@action:button", "Leave the Room")
            icon.name: "system-log-out-symbolic"
            onClicked: Backend.call("leaveRoom")
        }
    }
    Controls.Label {
        Layout.fillWidth: true
        wrapMode: Text.Wrap
        text: panel.doing()
    }
    Controls.Label {
        Layout.fillWidth: true
        visible: text.length > 0
        wrapMode: Text.Wrap
        font: Kirigami.Theme.smallFont
        opacity: 0.7
        text: panel.game?.note ?? ""
    }

    Repeater {
        // (By number: the buttons stay, with the focus, when it changes.)
        model: panel.members.length
        delegate: RowLayout {
            id: row
            required property int index
            readonly property var member: panel.members[index] ?? {}
            readonly property bool inGame: !panel.game || panel.game.playing.includes(member.id)
            Layout.fillWidth: true
            // (As high without buttons.)
            Layout.preferredHeight: copy.implicitHeight
            Controls.Label {
                Layout.fillWidth: true
                elide: Text.ElideRight
                textFormat: Text.PlainText
                text: [row.member.name, row.member.id === panel.room.me ? i18n("you") : "", row.member.id === panel.room.host ? i18n("host") : ""].filter(Boolean).join(" · ")
            }
            Controls.Label {
                readonly property var link: row.member.direct ?? null
                Layout.fillWidth: true
                Layout.maximumWidth: implicitWidth + 1
                elide: Text.ElideRight
                opacity: 0.7
                font: Kirigami.Theme.smallFont
                text: panel.direct(link)
                HoverHandler {
                    id: way
                    enabled: !!parent.link
                }
                Controls.ToolTip.text: link?.state === "direct" ? i18n("Your buttons go straight to them.") : link?.state === "relayed" ? i18n("Your buttons go to them through the server's relay.") : [text, i18n("Your buttons reach them through the server meanwhile. The direct connection is tried again now and then.")].join("\n")
                Controls.ToolTip.visible: way.hovered
            }
            Controls.Label {
                opacity: 0.7
                text: !row.inGame ? i18n("not in the game") : typeof row.member.rtt === "number" ? i18nc("milliseconds", "%1 ms", Math.round(row.member.rtt)) : ""
            }
            Repeater {
                // (One for each console linked; else as many as the game
                // takes.)
                model: Math.max(panel.four ? 4 : 2, 1 + (panel.room.linked ?? []).length)
                delegate: Controls.Button {
                    required property int index
                    readonly property var ports: panel.room.ports ?? [[], [], [], []]
                    readonly property bool holds: ports[index].includes(row.member.id)
                    text: index + 1
                    // (Four leave no room for it beside the names.)
                    readonly property bool narrow: panel.four || (panel.room.linked ?? []).length > 1
                    icon.name: narrow ? "" : "input-gamepad-symbolic"
                    Layout.preferredWidth: narrow ? Kirigami.Units.gridUnit * 2 : implicitWidth
                    // (Shown as it is, not as pressed: the session decides.
                    // A guest sees who holds what, without a say in it.)
                    down: pressed || holds
                    visible: panel.host || holds
                    enabled: panel.host ? row.inGame : true
                    focusPolicy: panel.host ? Qt.StrongFocus : Qt.NoFocus
                    Accessible.name: i18nc("%1: 1 to 4, %2: a name", "Controller %1 for %2", index + 1, row.member.name ?? "")
                    Accessible.checkable: true
                    Accessible.checked: holds
                    Controls.ToolTip.text: holds || !panel.host ? i18n("Holds controller %1", index + 1) : i18n("Give them controller %1", index + 1)
                    Controls.ToolTip.visible: hovered
                    onClicked: if (panel.host) Backend.call("ports", {ports: ports.map((ids, i) => i !== index ? ids : holds ? ids.filter(id => id !== row.member.id) : ids.concat([row.member.id]))})
                }
            }
        }
    }

    Kirigami.FormLayout {
        Layout.fillWidth: true
        Controls.ComboBox {
            readonly property var halves: [null, "top", "bottom", "left", "right"]
            Kirigami.FormData.label: i18nc("@label:listbox", "Split screen:")
            enabled: panel.host
            model: [i18n("Everyone sees all of it"), i18n("Controller 1 sees the top half"), i18n("Controller 1 sees the bottom half"), i18n("Controller 1 sees the left half"), i18n("Controller 1 sees the right half")]
            currentIndex: Math.max(0, halves.indexOf(panel.room.view ?? null))
            onActivated: i => Backend.call("view", {view: halves[i]})
        }
        Controls.CheckBox {
            text: panel.room.rollbackHeld ? i18nc("@option:check", "Rollback (not while three consoles or more are linked)") : i18nc("@option:check", "Rollback (not on PlayStation 2 and Nintendo 64)")
            enabled: panel.host && !panel.room.rollbackHeld
            checked: !!panel.room.rollback
            onToggled: Backend.call("roomSettings", {rollback: checked})
            Controls.ToolTip.text: i18n("Your own buttons answer at once; what the others did is corrected as it comes. It takes a faster computer.")
            Controls.ToolTip.visible: hovered
        }
        Controls.CheckBox {
            text: panel.room.datagramsWay === "failed" ? i18nc("@option:check", "Datagrams (none from here now: tried again now and then)") : i18nc("@option:check", "Datagrams")
            enabled: panel.host && !!panel.room.datagramsAvailable
            checked: !!panel.room.datagrams
            onToggled: Backend.call("roomSettings", {datagrams: checked})
            Controls.ToolTip.text: i18n("Buttons also go in packets of their own: a lost one does not hold the game back.")
            Controls.ToolTip.visible: hovered
        }
        Controls.CheckBox {
            text: panel.room.directAvailable === false ? i18nc("@option:check", "Direct connections (this server offers none)") : i18nc("@option:check", "Direct connections")
            enabled: panel.host && !!panel.room.directAvailable
            checked: !!panel.room.direct
            onToggled: Backend.call("roomSettings", {direct: checked})
            Controls.ToolTip.text: i18n("Buttons also go straight to the other players, through a relay when no direct path reaches them: quicker when they are nearer to each other than to the server. They see each other's addresses.")
            Controls.ToolTip.visible: hovered
        }
    }

    Controls.ScrollView {
        id: log
        Layout.fillWidth: true
        Layout.fillHeight: true
        Layout.minimumHeight: Kirigami.Units.gridUnit * 6
        Layout.preferredHeight: Kirigami.Units.gridUnit * 10
        background: Rectangle {
            Kirigami.Theme.inherit: false
            Kirigami.Theme.colorSet: Kirigami.Theme.View
            color: Kirigami.Theme.backgroundColor
            radius: Kirigami.Units.cornerRadius
        }
        ListView {
            id: lines
            clip: true
            model: panel.chat
            topMargin: Kirigami.Units.smallSpacing
            bottomMargin: Kirigami.Units.smallSpacing
            onCountChanged: positionViewAtEnd()
            delegate: Controls.Label {
                required property var modelData
                width: lines.width
                leftPadding: Kirigami.Units.largeSpacing
                rightPadding: Kirigami.Units.largeSpacing
                wrapMode: Text.Wrap
                textFormat: Text.PlainText
                opacity: modelData.from === null ? 0.7 : 1
                text: modelData.from === null ? modelData.text : i18nc("%1: who says %2", "%1: %2", modelData.name, modelData.text)
            }
        }
    }
    RowLayout {
        Controls.TextField {
            id: message
            Layout.fillWidth: true
            maximumLength: 500
            placeholderText: i18nc("@info:placeholder", "Say something…")
            onAccepted: send.clicked()
        }
        Controls.Button {
            id: send
            text: i18nc("@action:button Say it", "Send")
            icon.name: "document-send-symbolic"
            enabled: message.text.trim().length > 0
            onClicked: {
                if (enabled) {
                    Backend.call("say", {text: message.text.trim()});
                    message.clear();
                }
            }
        }
    }
}
