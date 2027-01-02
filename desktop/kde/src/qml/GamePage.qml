import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

FormCard.FormCardPage {
    id: gamePage

    required property string gameId
    readonly property var system: Backend.consoles.find(c => c.id === game.console) ?? {}
    readonly property bool cartridge: !!game.cartridge
    /// When it last saved in its cartridge (Unix seconds); null: never.
    property var saved: null
    property var info: ({})
    // What the lists offer: changed only when it is (a list given another
    // model, even the same, forgets what is chosen).
    property var bioses: []
    /// Memory cards: {id, name}; the first, none.
    property var choices: [{id: "", name: i18nc("@item:inlistbox No memory card", "None")}]
    /// Here, then the server's.
    property var states: []
    property url cover
    /// All that is known of it (null: not read yet), and its pictures.
    property var about: null
    property var shots: ({})
    /// Its download, of the server's (null: none).
    property var download: null
    readonly property var details: about?.details ?? game.details ?? null
    readonly property var game: info.game ?? {}
    readonly property var own: info.settings ?? {}
    /// Redump lists what was sold: nothing to say of a hobbyist's game.
    readonly property bool byHobbyist: !!game.netYaroze && !game.name

    function refresh(): void {
        const now = Backend.call("game", {id: gameId}) ?? {};
        set("bioses", (Backend.call("bioses") ?? []).filter(b => b.console === now.game?.console));
        info = now;
        download = now.download ?? null;
        const here = now.states ?? [];
        set("states", here.concat(gamePage.states.filter(s => s.slot > 100)));
        if (!now.game) {
            return;
        }
        if (now.game.cartridge) {
            const id = gameId;
            Backend.ask("saved", {id: id}, (ok, error) => {
                if (id === gamePage.gameId) {
                    gamePage.saved = ok?.saved ?? null;
                }
            });
        } else {
            Backend.ask("cardChoices", {console: now.game.console}, (ok, error) => {
                gamePage.set("choices", [gamePage.choices[0], ...(ok ?? [])]);
            });
        }
        if (now.game.server) {
            Backend.ask("serverStates", {id: gameId}, (ok, error) => {
                gamePage.set("states", here.concat(ok ?? []));
            });
        }
        cover = Backend.games.coverOf(gameId);
        Backend.ask("about", {id: gameId}, (ok, error) => {
            if (ok) {
                set("about", ok);
            }
        });
    }

    function set(name: string, list: var): void {
        if (JSON.stringify(list) !== JSON.stringify(gamePage[name])) {
            gamePage[name] = list;
        }
    }

    /// Changes this game's own settings.
    function change(settings: var): void {
        Backend.call("changeGame", {id: gameId, settings: Object.assign({}, own, settings)});
        refresh();
    }

    function takeSave(): void {
        Backend.call("importCartridge", {id: gameId, file: Backend.path(importSave.selectedFile)});
        refresh();
    }

    function removeDownload(): void {
        // (Its last blocks may be coming.)
        Backend.ask("removeDownload", {id: gameId}, (ok, error) => {
            if (error) {
                applicationWindow().showPassiveNotification(error, "long");
            }
        });
    }

    /// Another version of the game takes this one's place.
    function turnTo(id: string): void {
        if (id === gameId) {
            return;
        }
        Backend.ask("version", {id: id}, (ok, error) => {
            if (error) {
                applicationWindow().showPassiveNotification(error, "long");
                return;
            }
            saved = null;
            states = [];
            shots = {};
            about = null;
            gameId = id;
            refresh();
            Backend.call("shots", {id: id});
        });
    }

    function play(state: int): void {
        applicationWindow().play(gameId, title, state);
    }

    Component.onCompleted: {
        refresh();
        // A zipped disc is read once, ahead of Play.
        Backend.call("prepare", {id: gameId});
        Backend.call("shots", {id: gameId});
    }

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            if (name === "library" || ((name === "cover" || name === "game") && data.id === gamePage.gameId)) {
                gamePage.refresh();
            } else if (name === "download" && data.id === gamePage.gameId) {
                gamePage.download = data.now ?? null;
            } else if (name === "shot" && data.id === gamePage.gameId) {
                gamePage.shots = Object.assign({}, gamePage.shots, {[data.kind]: Backend.url(data.path)});
            }
        }
    }

    RowLayout {
        Layout.fillWidth: true
        Layout.maximumWidth: Kirigami.Units.gridUnit * 30
        Layout.alignment: Qt.AlignHCenter
        Layout.margins: Kirigami.Units.gridUnit
        spacing: Kirigami.Units.gridUnit

        Image {
            visible: status === Image.Ready
            source: gamePage.cover
            asynchronous: true
            fillMode: gamePage.byHobbyist ? Image.Stretch : Image.PreserveAspectFit
            Layout.preferredWidth: Kirigami.Units.gridUnit * (gamePage.byHobbyist ? 12 : 9)
            Layout.preferredHeight: Kirigami.Units.gridUnit * 9
            sourceSize.width: width * Screen.devicePixelRatio
        }
        ColumnLayout {
            Layout.fillWidth: true
            spacing: Kirigami.Units.smallSpacing
            Kirigami.Heading {
                Layout.fillWidth: true
                text: gamePage.title
                wrapMode: Text.Wrap
            }
            Controls.Label {
                Layout.fillWidth: true
                wrapMode: Text.Wrap
                opacity: 0.7
                text: [gamePage.system.name, gamePage.game.serial].filter(Boolean).join(" · ")
            }
            Controls.Label {
                Layout.fillWidth: true
                visible: text.length > 0
                wrapMode: Text.Wrap
                textFormat: Text.PlainText
                readonly property string line: gamePage.details?.tagline ?? ""
                text: line.charAt(0).toUpperCase() + line.slice(1)
            }
            Flow {
                Layout.fillWidth: true
                spacing: Kirigami.Units.smallSpacing
                Repeater {
                    model: (gamePage.game.regions ?? []).map(r => ({tag: r, note: ""})).concat(gamePage.game.marks ?? [])
                    delegate: Badge {
                        required property var modelData
                        text: modelData.tag
                        more: modelData.note ?? ""
                    }
                }
                DumpBadge {
                    visible: !!gamePage.game.dump && !gamePage.byHobbyist
                    gameId: gamePage.gameId
                    dump: gamePage.game.dump ?? ""
                    cartridge: gamePage.cartridge
                }
            }
            Controls.Label {
                visible: !!gamePage.own.played
                opacity: 0.7
                text: gamePage.own.played ? i18n("Last played: %1", Backend.date(gamePage.own.played)) : ""
            }
            Controls.Button {
                Layout.topMargin: Kirigami.Units.largeSpacing
                text: i18nc("@action:button Start the game", "Play")
                icon.name: "media-playback-start-symbolic"
                highlighted: true
                enabled: !gamePage.game.error && (gamePage.cartridge || !!gamePage.info.bios)
                focus: true
                onClicked: gamePage.play(0)
            }
        }
    }

    Kirigami.InlineMessage {
        Layout.fillWidth: true
        Layout.maximumWidth: Kirigami.Units.gridUnit * 30
        Layout.alignment: Qt.AlignHCenter
        visible: text.length > 0
        type: Kirigami.MessageType.Warning
        text: gamePage.game.error ? gamePage.game.error : gamePage.info.game && !gamePage.cartridge && !gamePage.info.bios ? i18n("This game needs a BIOS, and there is none for its console: choose a folder with one in the settings.") : ""
    }

    ColumnLayout {
        Layout.fillWidth: true
        Layout.maximumWidth: Kirigami.Units.gridUnit * 30
        Layout.alignment: Qt.AlignHCenter
        Layout.leftMargin: Kirigami.Units.gridUnit
        Layout.rightMargin: Kirigami.Units.gridUnit
        spacing: Kirigami.Units.smallSpacing
        visible: !!gamePage.game.id

        Controls.Label {
            Layout.fillWidth: true
            wrapMode: Text.Wrap
            textFormat: Text.PlainText
            opacity: gamePage.details?.summary ? 1 : 0.7
            text: gamePage.details?.summary ? gamePage.details.summary.split(/\n+/).join("\n\n") : (gamePage.byHobbyist ? i18n("Made with the Net Yaroze, Sony's PlayStation kit for hobbyists (1997).") : i18n("No description found for this game."))
        }
        Controls.Label {
            visible: !!gamePage.details?.summary
            font: Kirigami.Theme.smallFont
            opacity: 0.7
            text: gamePage.details?.summarySource === "Wikipedia" ? i18n("From Wikipedia (CC BY-SA)") : i18nc("%1: a website", "From %1", gamePage.details?.summarySource ?? "")
        }
        RowLayout {
            Layout.topMargin: Kirigami.Units.largeSpacing
            spacing: Kirigami.Units.largeSpacing
            visible: !!(gamePage.shots.title || gamePage.shots.snap)
            Repeater {
                model: ["title", "snap"]
                delegate: Image {
                    required property string modelData
                    visible: status === Image.Ready
                    source: gamePage.shots[modelData] ?? ""
                    asynchronous: true
                    fillMode: Image.PreserveAspectFit
                    Layout.preferredWidth: Kirigami.Units.gridUnit * 13
                    Layout.preferredHeight: width * 3 / 4
                    sourceSize.width: width * Screen.devicePixelRatio
                    Accessible.role: Accessible.Graphic
                    Accessible.name: modelData === "title" ? i18n("Its title screen") : i18n("The game running")
                }
            }
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Save States")
        visible: states.visible
    }
    FormCard.FormCard {
        id: states
        visible: gamePage.states.some(s => s.saved)
        GridLayout {
            columns: 2
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.largeSpacing
            columnSpacing: Kirigami.Units.largeSpacing
            rowSpacing: Kirigami.Units.largeSpacing
            uniformCellWidths: true
            Repeater {
                model: gamePage.states.filter(s => s.saved)
                delegate: Controls.ItemDelegate {
                    id: state
                    required property var modelData
                    Layout.fillWidth: true
                    focusPolicy: Qt.StrongFocus
                    Accessible.name: i18n("Continue from %1", Backend.slot(modelData.slot))
                    onClicked: gamePage.play(modelData.slot)
                    contentItem: ColumnLayout {
                        Image {
                            Layout.fillWidth: true
                            Layout.preferredHeight: width * 3 / 4
                            fillMode: gamePage.cartridge ? Image.PreserveAspectFit : Image.Stretch
                            smooth: !gamePage.cartridge
                            asynchronous: true
                            cache: false
                            source: state.modelData.picture ? Backend.url(state.modelData.picture) + "?" + state.modelData.saved : ""
                        }
                        RowLayout {
                            Controls.Label {
                                Layout.fillWidth: true
                                elide: Text.ElideRight
                                text: [Backend.slot(state.modelData.slot), Backend.date(state.modelData.saved)].join(" · ")
                            }
                            Controls.ToolButton {
                                icon.name: "edit-delete-symbolic"
                                text: i18nc("@action:button", "Delete This State")
                                display: Controls.AbstractButton.IconOnly
                                Controls.ToolTip.text: text
                                Controls.ToolTip.visible: hovered
                                onClicked: {
                                    remove.slot = state.modelData.slot;
                                    remove.open();
                                }
                            }
                        }
                    }
                }
            }
            // One alone takes half the card.
            Item {
                Layout.fillWidth: true
                visible: gamePage.states.filter(s => s.saved).length === 1
            }
        }
    }

    Kirigami.PromptDialog {
        id: remove
        property int slot
        title: i18nc("@title:window", "Delete a Save State")
        subtitle: i18nc("%1: Slot 1", "The state in %1 will be lost.", Backend.slot(slot))
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Delete")
            icon.name: "edit-delete-symbolic"
            onTriggered: {
                remove.close();
                Backend.call("deleteState", {id: gamePage.gameId, slot: remove.slot});
                gamePage.refresh();
            }
        }
    }

    FormCard.FormHeader {
        visible: offline.visible
        title: i18nc("@title:group", "On This Computer")
    }
    FormCard.FormCard {
        id: offline
        visible: gamePage.game.here === false && !gamePage.game.error && !gamePage.cartridge
        DownloadCard {
            download: gamePage.download
            onWanted: Backend.call("download", {id: gamePage.gameId})
            onStopped: Backend.call("stopDownload", {id: gamePage.gameId})
            onRemoved: gamePage.removeDownload()
        }
    }

    FormCard.FormHeader {
        visible: gamePage.cartridge
        title: i18nc("@title:group", "Saved in the Cartridge")
    }
    FormCard.FormCard {
        visible: gamePage.cartridge
        FormCard.FormTextDelegate {
            text: gamePage.saved ? i18nc("%1: when", "Saved: %1", Backend.date(gamePage.saved)) : i18n("Nothing saved yet")
            description: gamePage.game.server ? i18n("Kept on this computer and in your account: the website plays with the same one.") : i18n("Kept on this computer.")
        }
        FormCard.FormButtonDelegate {
            text: i18nc("@action:button", "Import a Save…")
            description: i18n("From another emulator: a .sav or .srm file")
            icon.name: "document-import-symbolic"
            onClicked: importSave.open()
        }
        FormCard.FormButtonDelegate {
            visible: !!gamePage.saved
            text: i18nc("@action:button", "Export the Save…")
            icon.name: "document-export-symbolic"
            onClicked: exportSave.open()
        }
        FormCard.FormButtonDelegate {
            visible: !!gamePage.saved
            text: i18nc("@action:button", "Delete the Save…")
            icon.name: "edit-delete-symbolic"
            onClicked: deleteSave.open()
        }
    }

    FileDialog {
        id: importSave
        title: i18nc("@title:window", "Import a Save")
        nameFilters: [i18n("Saves (*.sav *.srm)"), i18n("All files (*)")]
        onAccepted: {
            if (gamePage.saved) {
                replaceSave.open();
            } else {
                gamePage.takeSave();
            }
        }
    }
    FileDialog {
        id: exportSave
        title: i18nc("@title:window", "Export the Save")
        fileMode: FileDialog.SaveFile
        defaultSuffix: "sav"
        onAccepted: Backend.call("exportCartridge", {id: gamePage.gameId, file: Backend.path(selectedFile)})
    }
    Kirigami.PromptDialog {
        id: replaceSave
        title: i18nc("@title:window", "Replace the Save")
        subtitle: i18n("What the game saved will be replaced by the file chosen.")
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Replace")
            icon.name: "document-import-symbolic"
            onTriggered: {
                replaceSave.close();
                gamePage.takeSave();
            }
        }
    }
    Kirigami.PromptDialog {
        id: deleteSave
        title: i18nc("@title:window", "Delete the Save")
        subtitle: gamePage.game.server ? i18n("What the game saved will be lost, on this computer and in your account.") : i18n("What the game saved will be lost.")
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Delete")
            icon.name: "edit-delete-symbolic"
            onTriggered: {
                deleteSave.close();
                Backend.call("deleteCartridge", {id: gamePage.gameId});
                gamePage.refresh();
            }
        }
    }

    FormCard.FormHeader {
        visible: !gamePage.cartridge
        title: i18nc("@title:group", "Memory Cards")
    }
    FormCard.FormCard {
        visible: !gamePage.cartridge
        Repeater {
            model: gamePage.info.cards ? 2 : 0
            delegate: Choice {
                required property int index
                readonly property var ids: (gamePage.choices ?? []).map(c => c.id)
                text: index === 0 ? i18n("Slot 1") : i18n("Slot 2")
                model: (gamePage.choices ?? []).map(c => c.id.startsWith("server:") ? i18nc("%1: a memory card", "%1 (on the server)", c.name) : c.name)
                chosen: (ids ?? []).indexOf(gamePage.info?.cards?.[index] ?? "")
                onActivated: i => {
                    const cards = [...gamePage.info.cards];
                    // A card is in one slot at a time.
                    if (ids[i] && cards[1 - index] === ids[i]) {
                        cards[1 - index] = "";
                    }
                    cards[index] = ids[i];
                    gamePage.change({cards: cards});
                }
            }
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "This Game's Settings")
    }
    FormCard.FormCard {
        Choice {
            id: versions
            readonly property var list: gamePage.about?.versions ?? []
            visible: list.length > 1
            text: i18nc("@label:listbox Another region's, a revision…", "Version")
            model: list.map(v => v.name)
            chosen: Math.max(0, list.findIndex(v => v.id === gamePage.gameId))
            onActivated: i => gamePage.turnTo(list[i].id)
        }
        ColoursChoice {
            system: gamePage.system
        }
        FormCard.FormSwitchDelegate {
            visible: !!gamePage.info.advanceBios
            text: i18n("Start with the console's own BIOS")
            description: i18n("For every Game Boy Advance game: its logo and chime, and the music of the few games that take their music player from it.")
            checked: !!(Backend.call("settings") ?? {}).advanceBios
            onToggled: Backend.call("change", {settings: {advanceBios: checked}})
        }
        Choice {
            text: i18n("Picture")
            readonly property var shapes: ["4:3", "16:9", "fill"]
            model: [gamePage.cartridge ? i18nc("@item:inlistbox A picture's shape", "As on the console") : i18nc("@item:inlistbox A picture's shape", "4:3, as on the console"), i18nc("@item:inlistbox A picture's shape", "16:9"), i18nc("@item:inlistbox A picture's shape", "The whole window")]
            chosen: Math.max(0, shapes.indexOf(gamePage.own.shape ?? (gamePage.own.widescreen ? "16:9" : "4:3")))
            onActivated: i => gamePage.change({shape: shapes[i]})
        }
        FormCard.FormSwitchDelegate {
            visible: gamePage.game.console === "ps1"
            text: i18n("Widescreen 3D")
            description: i18n("Shows more at the sides of 3D games instead of stretching them. Some games leave gaps there.")
            checked: !!gamePage.own.widescreen
            onToggled: gamePage.change({widescreen: checked, shape: checked ? "16:9" : "4:3"})
        }
        Choice {
            id: bios
            visible: !gamePage.cartridge
            text: i18nc("@label:listbox", "BIOS")
            description: gamePage.info.bios ? i18nc("%1: a BIOS's name", "Now: %1", gamePage.info.bios.name) : ""
            readonly property var ids: [null].concat(gamePage.bioses.map(b => b.id))
            model: [i18nc("@item:inlistbox", "The best for this game")].concat(gamePage.bioses.map(b => [b.name, b.version, b.region].filter(Boolean).join(" · ")))
            chosen: Math.max(0, ids.indexOf(gamePage.own.bios ?? null))
            onActivated: i => gamePage.change({bios: ids[i]})
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "About")
    }
    FormCard.FormCard {
        Repeater {
            model: {
                const g = gamePage.game;
                const d = gamePage.details;
                const list = v => (v ?? []).join(", ");
                const missing = g.missing ?? [];
                const numbers = (g.numbers ?? []).map(n => [n, i18nc("%1: a number", "Disc %1", n)]).concat(missing.map(n => [n, i18nc("%1: a number", "Disc %1 (not in the library)", n)])).sort((a, b) => a[0] - b[0]);
                return [
                    [i18n("Author"), g.author ?? ""],
                    [i18n("Released"), d?.releaseDate ? Backend.day(d.releaseDate) : ""],
                    [i18n("Genre"), list(d?.genres)],
                    [i18n("Modes"), list(d?.modes)],
                    [i18n("Developer"), list(d?.developers)],
                    [i18n("Publisher"), list(d?.publishers)],
                    [i18n("Rating"), d?.rating ? i18nc("%1: a number", "%1/100 (IGDB)", Math.round(d.rating)) : ""],
                    [i18n("Languages"), list(g.languages)],
                    [i18n("Discs"), numbers.length > 1 ? numbers.map(n => n[1]).join(" · ") : ""],
                    [i18nc("A disc's label", "Volume"), gamePage.about?.volumeId ?? ""],
                    [gamePage.cartridge ? i18n("No-Intro name") : i18n("Redump name"), g.name ?? ""]
                ].filter(f => f[1]);
            }
            delegate: FormCard.FormTextDelegate {
                required property var modelData
                text: modelData[0]
                description: modelData[1]
            }
        }
        Repeater {
            model: gamePage.about?.sources ?? []
            delegate: FormCard.FormButtonDelegate {
                required property var modelData
                text: modelData.name
                icon.name: "internet-web-browser-symbolic"
                onClicked: Qt.openUrlExternally(modelData.url)
            }
        }
    }

    FormCard.FormHeader {
        visible: !gamePage.byHobbyist
        title: gamePage.cartridge ? i18nc("@title:group A copy of a cartridge", "ROM Verification") : i18nc("@title:group A copy of a disc", "Dump Verification")
    }
    FormCard.FormCard {
        visible: !gamePage.byHobbyist
        FormCard.AbstractFormDelegate {
            background: null
            contentItem: ColumnLayout {
                spacing: Kirigami.Units.smallSpacing
                DumpBadge {
                    cartridge: gamePage.cartridge
                    gameId: gamePage.gameId
                    dump: gamePage.game.dump ?? ""
                }
                Repeater {
                    model: [gamePage.about?.explained, gamePage.about?.countNote, gamePage.about?.sbi ? i18n("LibCrypt: this disc's copy protection checks subchannel data that disc images do not keep. Its SBI file, from Redump, provides it: the game runs as from the original disc.") : "", gamePage.about?.overridesError ? i18nc("%1: why", "The game's YAML file is not used: %1", gamePage.about.overridesError) : "", gamePage.about?.redump].filter(Boolean)
                    delegate: Controls.Label {
                        required property string modelData
                        Layout.fillWidth: true
                        wrapMode: Text.Wrap
                        textFormat: Text.PlainText
                        text: modelData
                        opacity: modelData === gamePage.about?.redump ? 0.7 : 1
                    }
                }
            }
        }
        FormCard.FormButtonDelegate {
            readonly property bool checking: Backend.checking.id === gamePage.gameId
            visible: checking || (!gamePage.cartridge && gamePage.game.here !== false && gamePage.game.dump !== "unreadable" && (gamePage.about?.files ?? []).some(f => !f.sha1))
            text: checking ? i18nc("@action:button", "Stop") : i18nc("@action:button", "Check Now")
            description: checking ? i18nc("%1, %2: sizes", "%1 of %2 read", Backend.size(Backend.checking.done), Backend.size(Backend.checking.total)) : i18n("Reads the whole disc once, and compares it with Redump's checksums")
            trailingLogo.visible: false
            icon.name: checking ? "process-stop-symbolic" : "document-edit-verify-symbolic"
            onClicked: checking ? Backend.call("stopChecks") : Backend.call("checkDumps", {ids: [gamePage.gameId]})
        }
        FormCard.FormButtonDelegate {
            id: tracks
            property bool open: gamePage.game.dump === "mismatch"
            visible: (gamePage.about?.files ?? []).length > 0
            text: i18np("One file", "%1 files", (gamePage.about?.files ?? []).length)
            icon.name: open ? "arrow-up-symbolic" : "arrow-down-symbolic"
            trailingLogo.visible: false
            onClicked: open = !open
        }
        Repeater {
            model: tracks.open ? gamePage.about?.files ?? [] : []
            delegate: FormCard.FormTextDelegate {
                id: track
                required property var modelData
                text: modelData.name
                description: [Backend.size(modelData.size), modelData.sha1 ? "SHA-1 " + modelData.sha1 : modelData.crc ? "CRC-32 " + modelData.crc : "", modelData.redumpName && modelData.redumpName !== modelData.name ? gamePage.cartridge ? i18nc("%1: a file's name", "No-Intro: %1", modelData.redumpName) : i18nc("%1: a track's name", "Redump: %1", modelData.redumpName) : "", modelData.matches === false && modelData.redumpSha1 ? i18nc("%1: a checksum", "Redump's SHA-1: %1", modelData.redumpSha1) : ""].filter(Boolean).join("\n")
                trailing: Kirigami.Icon {
                    visible: typeof track.modelData.matches === "boolean"
                    source: track.modelData.matches ? "emblem-ok-symbolic" : "emblem-error"
                    implicitWidth: Kirigami.Units.iconSizes.smallMedium
                    implicitHeight: Kirigami.Units.iconSizes.smallMedium
                    Accessible.name: track.modelData.matches ? i18n("Matches") : i18n("Differs")
                }
            }
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Files")
    }
    FormCard.FormCard {
        FormCard.FormTextDelegate {
            text: gamePage.cartridge ? i18n("One cartridge") : i18np("One disc", "%1 discs", (gamePage.game.discs ?? []).length)
            description: [gamePage.about ? Backend.size(gamePage.about.files.reduce((n, f) => n + f.size, 0)) : "", gamePage.about?.path ?? "", gamePage.game.here === false && gamePage.cartridge ? i18n("On the server: kept here once played") : gamePage.game.here === false ? gamePage.download?.stage === "whole" ? i18n("On the server, and downloaded") : i18n("On the server: read as it is played, and kept here for a while") : ""].filter(Boolean).join(" · ")
        }
        FormCard.FormButtonDelegate {
            visible: gamePage.game.here !== false
            text: i18nc("@action:button", "Open Its Folder")
            icon.name: "folder-open-symbolic"
            enabled: !!gamePage.info.directory
            onClicked: Qt.openUrlExternally(Backend.url(gamePage.info.directory))
        }
    }
}
