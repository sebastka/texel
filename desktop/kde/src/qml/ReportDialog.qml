import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

/// Tells the server's administrator what went wrong, with what was recorded.
Kirigami.Dialog {
    id: dialog

    signal sent

    title: i18nc("@title:window", "Report a Problem")
    preferredWidth: Kirigami.Units.gridUnit * 24
    maximumWidth: Kirigami.Units.gridUnit * 26
    padding: Kirigami.Units.largeSpacing
    standardButtons: Kirigami.Dialog.Cancel
    customFooterActions: Kirigami.Action {
        text: i18nc("@action:button", "Send")
        icon.name: "document-send-symbolic"
        enabled: words.text.trim().length > 0
        onTriggered: {
            Backend.call("report", {text: words.text.trim()});
            words.clear();
            dialog.close();
            dialog.sent();
        }
    }
    onOpened: words.forceActiveFocus()

    ColumnLayout {
        spacing: Kirigami.Units.largeSpacing
        Controls.Label {
            Layout.fillWidth: true
            wrapMode: Text.Wrap
            opacity: 0.7
            text: i18n("The server's administrator has it record how well games run: speed, connections (addresses shortened), this computer's system and graphics card, and errors. Not the chat, nor any login. Kept 14 days.")
        }
        Controls.TextArea {
            id: words
            Layout.fillWidth: true
            Layout.preferredHeight: Kirigami.Units.gridUnit * 6
            wrapMode: TextEdit.Wrap
            placeholderText: i18nc("@info:placeholder", "What went wrong, and when")
            Accessible.name: i18n("What went wrong")
        }
    }
}
