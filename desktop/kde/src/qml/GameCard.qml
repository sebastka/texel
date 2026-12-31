import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

/// A game in the grid: its cover, its name.
Controls.ItemDelegate {
    id: card

    required property int index
    required property string gameId
    required property string title
    required property string system
    required property string region
    required property string year
    required property string developer
    /// A Net Yaroze game: its author is told, its picture a television's.
    property bool yaroze: false
    readonly property string more: yaroze ? developer : [year, region].filter(Boolean).join(" · ")
    required property string about
    required property string error
    required property url cover

    padding: Kirigami.Units.largeSpacing
    highlighted: GridView.isCurrentItem && GridView.view.activeFocus
    opacity: error ? 0.6 : 1
    Accessible.name: title
    Keys.onReturnPressed: clicked()
    Keys.onEnterPressed: clicked()

    Controls.ToolTip.text: error ? i18nc("%1: a game, %2: why it cannot be played", "%1: %2", title, error) : [title, more, about].filter(Boolean).join("\n")
    Controls.ToolTip.visible: hovered
    Controls.ToolTip.delay: Kirigami.Units.toolTipDelay

    contentItem: ColumnLayout {
        spacing: Kirigami.Units.smallSpacing

        Item {
            Layout.fillWidth: true
            Layout.fillHeight: true

            Kirigami.ShadowedRectangle {
                visible: image.status === Image.Ready
                anchors.centerIn: image
                width: image.paintedWidth
                height: image.paintedHeight
                shadow.size: Kirigami.Units.gridUnit / 2
                shadow.color: Qt.rgba(0, 0, 0, 0.4)
                shadow.yOffset: 2
            }
            Image {
                id: image
                anchors.fill: parent
                source: card.cover
                asynchronous: true
                fillMode: card.yaroze ? Image.Stretch : Image.PreserveAspectFit
                verticalAlignment: Image.AlignBottom
                sourceSize.width: width * Screen.devicePixelRatio
                mipmap: true
            }
            Rectangle {
                anchors.fill: parent
                visible: image.status !== Image.Ready
                radius: Kirigami.Units.cornerRadius
                color: Kirigami.ColorUtils.linearInterpolation(Kirigami.Theme.backgroundColor, Kirigami.Theme.textColor, 0.08)
                Kirigami.Icon {
                    anchors.centerIn: parent
                    width: Kirigami.Units.iconSizes.huge
                    height: width
                    source: "media-optical"
                    opacity: 0.5
                }
            }
        }
        Controls.Label {
            Layout.fillWidth: true
            Layout.topMargin: Kirigami.Units.smallSpacing
            horizontalAlignment: Text.AlignHCenter
            text: card.title
            elide: Text.ElideRight
            maximumLineCount: 1
        }
        Controls.Label {
            Layout.fillWidth: true
            horizontalAlignment: Text.AlignHCenter
            text: card.more
            font: Kirigami.Theme.smallFont
            opacity: 0.7
            elide: Text.ElideRight
        }
    }
}
