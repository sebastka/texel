import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

import io.github.sebastka.texel

Kirigami.ScrollablePage {
    id: page

    property var bioses: []
    property var firmware: []
    readonly property string system: tabs.current
    readonly property var shown: bioses.filter(b => b.console === system)
    readonly property var kinds: [
        {id: "Console", title: i18nc("@title:group", "Console BIOSes, dumped from Sony hardware")},
        {id: "PSP", title: "PSP"},
        {id: "OpenBIOS", title: "OpenBIOS"},
        {id: "OpenPS2BIOS", title: "OpenPS2BIOS"},
        {id: "Other", title: i18nc("@title:group BIOSes", "Other")}
    ]
    readonly property bool wide: width > Kirigami.Units.gridUnit * 50
    /// The website's words.
    readonly property var cards: system === "ps2" ? [
        [i18nc("@title", "What it is"), i18n("The PlayStation 2's firmware: 4 MiB, with the console's kernel, its menus and browser, the I/O processor's drivers, and what runs PlayStation discs."), i18n("The emulator boots a real one, dumped from a console, then starts the game directly.")],
        [i18nc("@title", "Regions"), i18n("As for the PlayStation, each region has its own BIOS:"), {region: "NTSC-U", text: i18n("North America. SLUS and SCUS discs.")}, {region: "PAL", text: i18n("Europe, Australia and other PAL countries. SLES and SCES discs.")}, {region: "NTSC-J", text: i18n("Japan. SLPS, SLPM and SCPS discs.")}, {region: "NTSC-Asia, NTSC-China", text: i18n("Other Asian models, with their own menus.")}, i18n("Games take a BIOS of their region, the newest one unless their page says otherwise.")],
        [i18nc("@title", "Versions"), i18n("Sony revised the BIOS for each hardware revision, from v1.00 (the Japanese launch model, 2000) to v2.30 (the last slim models, 2008). The models are listed by name: one image serves several."), i18n("Games start directly, without the browser, so any version of the game's region should do; the newer, the more consoles' worth of fixes.")],
        [i18nc("@title", "Verified dumps"), i18n("A verified BIOS matches a dump listed in Redump's PlayStation 2 BIOS DAT: an unmodified copy of the original ROM."), i18n("Unknown dumps may be patched or damaged. OpenPS2BIOS, an open-source replacement, is built from source: no list of checksums exists for it.")]
    ] : [
        [i18nc("@title", "What it is"), i18n("The console's firmware: it starts the console, shows the Sony logo, checks the disc and boots it. Games also use it for memory cards, controllers and CD access."), i18n("The emulator needs a real one, dumped from a console, or the open-source OpenBIOS, which runs many games.")],
        [i18nc("@title", "Regions"), i18n("Each region has its own BIOS, and a console only boots discs of its region:"), {region: "NTSC-U", text: i18n("North America (USA, Canada). 60 Hz; SLUS and SCUS discs.")}, {region: "PAL", text: i18n("Europe, Australia and other PAL countries. 50 Hz; SLES and SCES discs.")}, {region: "NTSC-J", text: i18n("Japan and Asia. 60 Hz; SLPS, SLPM and SCPS discs.")}, i18n("Games take a BIOS of their region, the newest one unless their page says otherwise. The PSP's emulator BIOS and OpenBIOS are region-free.")],
        [i18nc("@title", "Versions"), i18n("Sony revised the BIOS over the console's life. What matters most is its kernel, the code games call into: the 1994 one (v1.0 and v2.0) has bugs and lacks functions later games use; the 1995 one (v2.2 onwards) is the most compatible."), i18n("For playing, any BIOS from v2.2 on of the game's region works. Later versions mostly changed the menu, and v4.0 added Sound Scope, the CD player's music visualiser.")],
        [i18nc("@title", "Verified dumps"), i18n("A verified BIOS matches a dump listed by Redump (or libretro, for the PSP's): an unmodified copy of the original ROM."), i18n("Unknown dumps may be patched, to skip the logo or region checks, or damaged. OpenBIOS is built from source: no list of checksums exists for it.")]
    ]

    title: i18nc("@title", "BIOS")

    function refresh(): void {
        bioses = Backend.call("bioses") ?? [];
        firmware = Backend.call("firmware") ?? [];
    }
    Component.onCompleted: refresh()

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            if (name === "library") {
                page.refresh();
            }
        }
    }

    header: ColumnLayout {
        spacing: 0
        ConsoleTabs {
            id: tabs
            Layout.fillWidth: true
            consoles: Backend.consoles.filter(c => !c.cartridge)
            counts: consoles.reduce((all, c) => Object.assign(all, {[c.id]: page.bioses.filter(b => b.console === c.id).length}), {})
        }
        Kirigami.Separator {
            Layout.fillWidth: true
        }
    }

    /// The memory cards a console is started with.
    Kirigami.Dialog {
        id: start

        property string biosId
        property string biosName
        /// Memory cards: {id, name}; the first, none.
        property var choices: []
        property var cards: ["", ""]

        function ask(id: string, name: string): void {
            biosId = id;
            biosName = name;
            cards = Backend.call("consoleCards", {console: page.system}) ?? ["", ""];
            const none = {id: "", name: i18nc("@item:inlistbox No memory card", "None")};
            choices = [none];
            Backend.ask("cardChoices", {console: page.system}, (ok, error) => {
                start.choices = [none, ...(ok ?? [])];
            });
            open();
        }

        title: i18nc("@title:window", "Start the Console")
        preferredWidth: Kirigami.Units.gridUnit * 24
        maximumWidth: Kirigami.Units.gridUnit * 26
        padding: Kirigami.Units.largeSpacing
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button Start the console", "Start")
            icon.name: "media-playback-start-symbolic"
            onTriggered: {
                start.close();
                applicationWindow().startConsole(start.biosId, page.system);
            }
        }

        ColumnLayout {
            spacing: Kirigami.Units.largeSpacing
            Controls.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                textFormat: Text.PlainText
                text: page.system === "ps2" ? i18nc("%1: a BIOS's name", "Starts %1 without a disc, to its browser: it shows and manages the saves on the memory cards.", start.biosName) : i18nc("%1: a BIOS's name", "Starts %1 without a disc, to its menu: its memory card manager and CD player.", start.biosName)
            }
            Kirigami.FormLayout {
                Layout.fillWidth: true
                Repeater {
                    model: 2
                    delegate: Controls.ComboBox {
                        required property int index
                        Kirigami.FormData.label: index === 0 ? i18n("Slot 1:") : i18n("Slot 2:")
                        model: start.choices.map(c => c.id.startsWith("server:") ? i18nc("%1: a memory card", "%1 (on the server)", c.name) : c.name)
                        currentIndex: Math.max(0, start.choices.findIndex(c => c.id === start.cards[index]))
                        onActivated: i => {
                            const cards = [...start.cards];
                            const id = start.choices[i].id;
                            // A card is in one slot at a time.
                            if (id && cards[1 - index] === id) {
                                cards[1 - index] = "";
                            }
                            cards[index] = id;
                            start.cards = Backend.call("consoleCards", {console: page.system, cards: cards}) ?? cards;
                        }
                    }
                }
            }
        }
    }

    /// A BIOS, or other firmware.
    component Firmware: Kirigami.AbstractCard {
        id: item

        property string name
        property string file
        property string more
        property string version
        property string date
        property string region
        property string regionName
        property string sha1
        property string note
        property var verified: null
        property string verifiedBy
        property bool openSource: false
        property bool preferred: false
        property int games: -1
        property string commit
        property string commitUrl
        /// It can start a console by itself.
        property string starts

        Layout.fillWidth: true
        contentItem: GridLayout {
            columns: page.wide ? 2 : 1
            columnSpacing: Kirigami.Units.gridUnit
            rowSpacing: Kirigami.Units.smallSpacing
            ColumnLayout {
                Layout.fillWidth: true
                Layout.preferredWidth: 2
                Layout.alignment: Qt.AlignTop
                spacing: Kirigami.Units.smallSpacing
                Flow {
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.smallSpacing
                    Controls.Label {
                        width: Math.min(implicitWidth, parent.width)
                        text: item.name
                        font.weight: Font.DemiBold
                        wrapMode: Text.Wrap
                        textFormat: Text.PlainText
                    }
                    Badge {
                        visible: item.preferred
                        kind: "accent"
                        text: i18nc("@info a BIOS", "Default")
                        more: item.region === "any" ? i18n("Games of regions without a BIOS of their own take it") : i18n("Games of this region take it")
                    }
                    Badge {
                        visible: item.openSource || item.verified !== null
                        kind: item.openSource ? "accent" : item.verified ? "good" : "warn"
                        text: item.openSource ? i18nc("@info a BIOS", "Open source") : item.verified ? i18nc("@info a BIOS", "Verified") : i18nc("@info a BIOS", "Unknown dump")
                        more: item.openSource ? i18n("Built from source: no list of checksums can vouch for it.") : item.verified ? i18nc("%1: Redump", "Matches a dump listed by %1.", item.verifiedBy || "Redump") : i18n("Matches no known dump: patched, or damaged.")
                    }
                }
                Controls.Label {
                    Layout.fillWidth: true
                    wrapMode: Text.Wrap
                    text: [item.version ? i18nc("%1: a BIOS's version", "Version %1", item.version) : "", item.date ? Backend.day(item.date) : "", item.region === "any" ? i18n("Region-free") : item.regionName, item.games > 0 ? i18np("Boots one game of yours", "Boots %1 games of yours", item.games) : ""].filter(Boolean).join(" · ")
                }
                Controls.Label {
                    Layout.fillWidth: true
                    wrapMode: Text.Wrap
                    textFormat: Text.PlainText
                    font: Kirigami.Theme.smallFont
                    opacity: 0.7
                    text: [item.file.slice(item.file.lastIndexOf("/") + 1), item.more].filter(Boolean).join(" · ")
                    HoverHandler {
                        id: place
                        enabled: item.file.includes("/")
                    }
                    Controls.ToolTip.text: item.file
                    Controls.ToolTip.visible: place.hovered
                    Controls.ToolTip.delay: Kirigami.Units.toolTipDelay
                }
            }
            ColumnLayout {
                Layout.fillWidth: true
                Layout.preferredWidth: 3
                Layout.alignment: Qt.AlignTop
                spacing: Kirigami.Units.smallSpacing
                Controls.Label {
                    Layout.fillWidth: true
                    visible: text.length > 0
                    text: item.note
                    wrapMode: Text.Wrap
                    textFormat: Text.PlainText
                }
                Flow {
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.smallSpacing
                    Controls.ToolButton {
                        visible: item.starts.length > 0
                        text: i18nc("@action:button", "Start the Console…")
                        icon.name: "media-playback-start-symbolic"
                        font: Kirigami.Theme.smallFont
                        onClicked: start.ask(item.starts, item.name)
                    }
                    Controls.ToolButton {
                        visible: item.sha1.length > 0
                        text: "SHA-1 " + item.sha1.slice(0, 12) + "…"
                        icon.name: "edit-copy-symbolic"
                        font: Kirigami.Theme.smallFont
                        Accessible.name: i18nc("@action:button", "Copy the SHA-1")
                        Controls.ToolTip.text: i18nc("%1: a checksum", "%1 (copies it)", item.sha1)
                        Controls.ToolTip.visible: hovered
                        onClicked: {
                            Backend.copy(item.sha1);
                            applicationWindow().showPassiveNotification(i18n("Copied"));
                        }
                    }
                    Controls.ToolButton {
                        visible: item.commitUrl.length > 0
                        text: i18nc("%1: a commit", "Built from commit %1", item.commit.slice(0, 7))
                        icon.name: "internet-web-browser-symbolic"
                        font: Kirigami.Theme.smallFont
                        onClicked: Qt.openUrlExternally(item.commitUrl)
                    }
                }
            }
        }
    }

    ColumnLayout {
        spacing: Kirigami.Units.largeSpacing

        GridLayout {
            Layout.fillWidth: true
            columns: page.width > Kirigami.Units.gridUnit * 64 ? 4 : page.width > Kirigami.Units.gridUnit * 34 ? 2 : 1
            uniformCellWidths: true
            rowSpacing: Kirigami.Units.largeSpacing
            columnSpacing: Kirigami.Units.largeSpacing
            Repeater {
                model: page.cards
                delegate: Kirigami.AbstractCard {
                    id: card
                    required property var modelData
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    contentItem: ColumnLayout {
                        spacing: Kirigami.Units.smallSpacing
                        Kirigami.Heading {
                            level: 3
                            text: card.modelData[0]
                        }
                        Repeater {
                            model: card.modelData.slice(1)
                            delegate: Controls.Label {
                                required property var modelData
                                Layout.fillWidth: true
                                wrapMode: Text.Wrap
                                textFormat: Text.StyledText
                                text: modelData.region ? "<b>" + modelData.region + "</b> " + modelData.text : modelData
                            }
                        }
                        Item {
                            Layout.fillHeight: true
                        }
                    }
                }
            }
        }

        Controls.Label {
            Layout.fillWidth: true
            wrapMode: Text.Wrap
            opacity: 0.7
            text: i18n("The folders with the BIOSes of your own consoles are in the settings.")
        }

        Kirigami.PlaceholderMessage {
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.gridUnit * 2
            visible: page.shown.length === 0
            icon.name: "code-context"
            text: i18n("No BIOS for this console")
            explanation: page.system === "ps2" ? i18n("Choose a folder with 4 MiB PlayStation 2 BIOS images in the settings.") : i18n("Choose a folder with 512 KiB BIOS images in the settings.")
        }

        Repeater {
            model: page.kinds
            delegate: ColumnLayout {
                id: group
                required property var modelData
                readonly property var list: page.shown.filter(b => b.kind === modelData.id)
                visible: list.length > 0
                Layout.fillWidth: true
                spacing: Kirigami.Units.smallSpacing
                Kirigami.Heading {
                    Layout.topMargin: Kirigami.Units.largeSpacing
                    level: 2
                    text: group.modelData.title
                }
                Repeater {
                    model: group.list
                    delegate: Firmware {
                        required property var modelData
                        name: modelData.name
                        file: modelData.here ? modelData.file : i18nc("%1: a file", "%1, on the server", modelData.file)
                        more: modelData.debug.length > 0 ? i18nc("%1: console models", "also %1", modelData.debug.join(", ")) : ""
                        version: modelData.version ?? ""
                        date: modelData.date ?? ""
                        region: modelData.region
                        regionName: modelData.regionName
                        sha1: modelData.sha1
                        note: modelData.description
                        verified: modelData.verified ?? null
                        verifiedBy: modelData.verifiedBy ?? ""
                        openSource: modelData.openSource
                        preferred: modelData.preferred
                        games: modelData.games
                        commit: modelData.commit ?? ""
                        commitUrl: modelData.commitUrl ?? ""
                        starts: modelData.kind === "Console" ? modelData.id : ""
                    }
                }
            }
        }

        ColumnLayout {
            visible: page.system === "ps2" && page.firmware.length > 0
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing
            Kirigami.Heading {
                Layout.topMargin: Kirigami.Units.largeSpacing
                level: 2
                text: i18nc("@title:group", "Other Firmware")
            }
            Controls.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                text: i18n("Found with the BIOSes. Games do not use it.")
            }
            Repeater {
                model: page.firmware
                delegate: Firmware {
                    required property var modelData
                    name: modelData.name
                    file: modelData.file
                    more: modelData.kind
                    version: modelData.version
                    date: modelData.date ?? ""
                    sha1: modelData.sha1
                    note: modelData.note
                    verified: modelData.verified ?? null
                }
            }
        }
    }
}
