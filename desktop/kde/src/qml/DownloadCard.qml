import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

/// How a game's download goes, and what can be done about it.
FormCard.AbstractFormDelegate {
    id: card

    /// As the library has it; none: not downloaded.
    property var download: null
    /// Its name is said, where there are several.
    property bool named: false
    readonly property string stage: download?.stage ?? ""

    signal wanted
    signal stopped
    signal removed

    background: null
    contentItem: RowLayout {
        spacing: Kirigami.Units.largeSpacing
        ColumnLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing
            Controls.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                textFormat: Text.PlainText
                text: card.named ? card.download?.title ?? "" : !card.download ? i18n("Play it without the server") : card.stage === "whole" ? i18n("Downloaded") : card.stage === "running" ? i18n("Downloading…") : card.stage === "waiting" ? i18n("Waits for its turn") : i18n("Not downloaded whole")
            }
            Controls.ProgressBar {
                Layout.fillWidth: true
                visible: !!card.download && card.stage !== "whole"
                indeterminate: card.stage === "running" && !(card.download?.size > 0)
                value: (card.download?.have ?? 0) / Math.max(1, card.download?.size ?? 1)
                Accessible.name: i18n("Downloaded")
            }
            Controls.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                textFormat: Text.PlainText
                font: Kirigami.Theme.smallFont
                opacity: 0.7
                text: {
                    const d = card.download;
                    if (!d) {
                        return i18n("Downloads the whole disc, with the BIOS and memory cards it is played with. It is then listed and played while the server is out of reach.");
                    }
                    if (d.stage === "whole") {
                        return i18nc("%1: a size", "%1 on this computer", Backend.size(d.size));
                    }
                    return [d.size > 0 ? i18nc("%1, %2: sizes", "%1 of %2", Backend.size(d.have), Backend.size(d.size)) : "", d.error && d.stage === "stopped" ? d.error : ""].filter(Boolean).join(" · ");
                }
            }
        }
        Controls.Button {
            visible: card.stage === "" || card.stage === "stopped"
            text: card.download ? i18nc("@action:button Go on with a download", "Resume") : i18nc("@action:button", "Download")
            icon.name: "download-symbolic"
            onClicked: card.wanted()
        }
        Controls.Button {
            visible: card.stage === "running" || card.stage === "waiting"
            text: i18nc("@action:button Stop a download", "Pause")
            icon.name: "media-playback-pause-symbolic"
            onClicked: card.stopped()
        }
        Controls.ToolButton {
            visible: !!card.download
            text: i18nc("@action:button", "Remove from This Computer")
            icon.name: "edit-delete-symbolic"
            display: Controls.AbstractButton.IconOnly
            Controls.ToolTip.text: text
            Controls.ToolTip.visible: hovered
            onClicked: card.removed()
        }
    }
}
