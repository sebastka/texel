import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

/// Playing together: a room of the server's, opened here or joined.
FormCard.FormCardPage {
    id: page

    property var server: ({})
    property bool entering: false

    title: i18nc("@title", "Play Together")

    function enter(call: string, args: var): void {
        entering = true;
        Backend.ask(call, args, (ok, error) => {
            page.entering = false;
            if (error) {
                applicationWindow().showPassiveNotification(error, "long");
            }
        });
    }
    Component.onCompleted: server = Backend.call("server") ?? {}

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            if (name === "server") {
                page.server = Backend.call("server") ?? {};
            }
        }
    }

    Kirigami.PlaceholderMessage {
        Layout.fillWidth: true
        Layout.margins: Kirigami.Units.gridUnit * 2
        visible: !page.server.user && !Backend.room.code
        icon.name: "network-connect"
        text: i18n("Rooms are on a Texel server")
        explanation: page.server.error ? page.server.error : i18n("Sign in to yours to open a room or join one. Your friends can play in the application or in a browser.")
        helpfulAction: Kirigami.Action {
            text: i18nc("@action:button", "Open the Settings")
            icon.name: "settings-configure-symbolic"
            onTriggered: applicationWindow().open("SettingsPage")
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Your Own Room")
        visible: mine.visible
    }
    FormCard.FormCard {
        id: mine
        visible: !!page.server.user && !Backend.room.code
        FormCard.FormButtonDelegate {
            text: i18nc("@action:button", "Open a Room")
            description: i18n("Then give its code to your friends, and start a game: it opens for everyone. A game already running becomes the room's.")
            icon.name: "list-add-symbolic"
            enabled: !page.entering
            onClicked: page.enter("openRoom", {})
        }
    }
    FormCard.FormHeader {
        title: i18nc("@title:group", "A Friend's")
        visible: mine.visible
    }
    FormCard.FormCard {
        visible: mine.visible
        FormCard.FormTextFieldDelegate {
            id: code
            label: i18n("The room's code, or its link")
            placeholderText: "ABC-DEF"
            onAccepted: join.clicked()
        }
        FormCard.FormButtonDelegate {
            id: join
            text: i18nc("@action:button", "Join")
            icon.name: "go-next-symbolic"
            enabled: !page.entering && code.text.trim().length > 0
            onClicked: {
                if (enabled) {
                    page.enter("joinRoom", {code: code.text});
                }
            }
        }
    }

    Controls.Button {
        // Left the game, but not the room.
        Layout.alignment: Qt.AlignHCenter
        Layout.topMargin: Kirigami.Units.gridUnit
        visible: !!Backend.room.title && !Backend.room.game && Backend.room.me !== Backend.room.host && !applicationWindow().player
        highlighted: true
        text: i18nc("@action:button %1: a game", "Play %1 with Them", Backend.room.title ?? "")
        icon.name: "media-playback-start-symbolic"
        onClicked: applicationWindow().follow(Backend.room.title)
    }
    FormCard.FormCard {
        Layout.topMargin: Kirigami.Units.gridUnit
        visible: !!Backend.room.code
        RoomPanel {
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.gridUnit
        }
    }
}
