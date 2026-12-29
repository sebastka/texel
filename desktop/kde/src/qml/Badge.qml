import QtQuick
import QtQuick.Controls as Controls
import org.kde.kirigami as Kirigami

/// A word or two about a thing, and more about it when pointed at.
Controls.Label {
    id: badge

    /// "good", "warn", "bad", "accent"; else neither.
    property string kind
    property string more
    readonly property color tint: kind === "good" ? Kirigami.Theme.positiveTextColor : kind === "warn" ? Kirigami.Theme.neutralTextColor : kind === "bad" ? Kirigami.Theme.negativeTextColor : kind === "accent" ? Kirigami.Theme.highlightColor : Kirigami.Theme.disabledTextColor

    leftPadding: Kirigami.Units.smallSpacing * 1.5
    rightPadding: leftPadding
    topPadding: 1
    bottomPadding: 1
    font: Kirigami.Theme.smallFont
    color: kind ? tint : Kirigami.Theme.textColor
    elide: Text.ElideRight
    textFormat: Text.PlainText
    Accessible.description: more

    background: Rectangle {
        radius: Kirigami.Units.cornerRadius
        color: Qt.alpha(badge.tint, 0.12)
        border.color: Qt.alpha(badge.tint, 0.5)
    }

    HoverHandler {
        id: hover
        enabled: badge.more.length > 0
    }
    Controls.ToolTip.text: more
    Controls.ToolTip.visible: hover.hovered
    Controls.ToolTip.delay: Kirigami.Units.toolTipDelay
}
