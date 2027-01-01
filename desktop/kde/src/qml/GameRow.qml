import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

/// A game in the table.
Controls.ItemDelegate {
    id: row

    required property int index
    required property string gameId
    required property string title
    required property string system
    required property string serial
    required property string about
    required property string year
    required property string genre
    required property string developer
    required property string publisher
    required property string region
    required property var languages
    required property var marks
    required property var numbers
    required property var missing
    required property string dump
    required property bool here
    required property string error
    required property url cover
    /// The columns' widths, by name (0: not shown).
    required property var columns
    readonly property bool cartridge: !["ps1", "ps2"].includes(system)

    readonly property var notes: {
        const list = marks.filter(m => !m.tag.startsWith("Disc ")).map(m => ({text: m.tag, more: m.note ?? ""}));
        if (missing.length > 0) {
            list.push({
                text: i18ncp("%2: numbers, %3: how many there are", "Disc %2 of %3", "Discs %2 of %3", numbers.length, numbers.join(", "), numbers.length + missing.length),
                more: i18nc("%1: numbers", "Not in the library: %1", missing.join(", ")),
            });
        } else if (numbers.length > 1) {
            list.push({text: i18np("One disc", "%1 discs", numbers.length), more: ""});
        }
        return list;
    }

    topPadding: Kirigami.Units.smallSpacing
    bottomPadding: Kirigami.Units.smallSpacing
    leftPadding: Kirigami.Units.largeSpacing
    rightPadding: Kirigami.Units.largeSpacing
    highlighted: GridView.isCurrentItem && GridView.view.activeFocus
    opacity: error ? 0.6 : 1
    Accessible.name: title
    Accessible.description: [year, genre, region, about].filter(Boolean).join(". ")
    Keys.onReturnPressed: clicked()
    Keys.onEnterPressed: clicked()

    component Cell: Controls.Label {
        required property string column
        visible: row.columns[column] > 0
        Layout.minimumWidth: row.columns[column]
        Layout.preferredWidth: row.columns[column]
        Layout.maximumWidth: row.columns[column]
        Layout.alignment: Qt.AlignTop
        wrapMode: Text.Wrap
        maximumLineCount: 3
        elide: Text.ElideRight
        textFormat: Text.PlainText
    }

    contentItem: RowLayout {
        spacing: Kirigami.Units.largeSpacing

        // A PlayStation 2 game's box is taller than wide.
        Item {
            Layout.minimumWidth: row.columns.cover
            Layout.preferredWidth: row.columns.cover
            Layout.fillHeight: true
            Image {
                id: image
                anchors.fill: parent
                source: row.cover
                asynchronous: true
                fillMode: Image.PreserveAspectFit
                sourceSize.width: width * Screen.devicePixelRatio
                mipmap: true
            }
            Kirigami.Icon {
                anchors.centerIn: parent
                visible: image.status !== Image.Ready
                width: Kirigami.Units.iconSizes.medium
                height: width
                source: row.cartridge ? "media-flash" : "media-optical"
                opacity: 0.5
            }
        }
        ColumnLayout {
            // (What is left by the others, however long the text.)
            Layout.fillWidth: true
            Layout.minimumWidth: 0
            Layout.preferredWidth: 0
            // (A title alone would be as wide as it is only.)
            Layout.maximumWidth: Infinity
            Layout.alignment: Qt.AlignTop
            spacing: 0
            RowLayout {
                spacing: Kirigami.Units.smallSpacing
                Controls.Label {
                    Layout.fillWidth: true
                    Layout.maximumWidth: implicitWidth + 1
                    text: row.title
                    font.weight: Font.DemiBold
                    elide: Text.ElideRight
                    textFormat: Text.PlainText
                }
                Repeater {
                    model: row.notes
                    delegate: Badge {
                        required property var modelData
                        text: modelData.text
                        more: modelData.more
                    }
                }
                Kirigami.Icon {
                    visible: !row.here
                    Layout.preferredWidth: Kirigami.Units.iconSizes.small
                    Layout.preferredHeight: Kirigami.Units.iconSizes.small
                    source: "folder-cloud-symbolic"
                    opacity: 0.7
                    HoverHandler {
                        id: cloud
                    }
                    Controls.ToolTip.text: i18n("On the server: read as it is played, and kept here")
                    Controls.ToolTip.visible: cloud.hovered
                }
            }
            Controls.Label {
                Layout.fillWidth: true
                visible: text.length > 0
                text: row.serial
                font: Kirigami.Theme.smallFont
                opacity: 0.7
                elide: Text.ElideRight
            }
            Controls.Label {
                Layout.fillWidth: true
                visible: text.length > 0
                text: row.error || row.about
                font: Kirigami.Theme.smallFont
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
                textFormat: Text.PlainText
            }
        }
        Cell {
            column: "year"
            text: row.year
        }
        Cell {
            column: "genre"
            text: row.genre
        }
        Cell {
            column: "developer"
            text: row.developer
            HoverHandler {
                id: made
                enabled: row.publisher.length > 0
            }
            Controls.ToolTip.text: i18nc("%1: companies", "Published by %1", row.publisher)
            Controls.ToolTip.visible: made.hovered
            Controls.ToolTip.delay: Kirigami.Units.toolTipDelay
        }
        ColumnLayout {
            visible: row.columns.region > 0
            Layout.minimumWidth: row.columns.region
            Layout.preferredWidth: row.columns.region
            Layout.maximumWidth: row.columns.region
            Layout.alignment: Qt.AlignTop
            spacing: 0
            Controls.Label {
                Layout.fillWidth: true
                text: row.region || "—"
                wrapMode: Text.Wrap
                maximumLineCount: 2
                elide: Text.ElideRight
            }
            Controls.Label {
                visible: row.languages.length > 0
                text: i18np("One language", "%1 languages", row.languages.length)
                font: Kirigami.Theme.smallFont
                opacity: 0.7
                HoverHandler {
                    id: spoken
                }
                Controls.ToolTip.text: row.languages.join(", ")
                Controls.ToolTip.visible: spoken.hovered
                Controls.ToolTip.delay: Kirigami.Units.toolTipDelay
            }
        }
        Item {
            visible: row.columns.dump > 0
            Layout.minimumWidth: row.columns.dump
            Layout.preferredWidth: row.columns.dump
            Layout.fillHeight: true
            DumpBadge {
                width: Math.min(implicitWidth, parent.width)
                gameId: row.gameId
                dump: row.dump
                cartridge: row.cartridge
            }
        }
    }
}
