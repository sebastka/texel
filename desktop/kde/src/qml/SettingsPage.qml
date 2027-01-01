import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Dialogs
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

FormCard.FormCardPage {
    id: page

    property var settings: ({games: [], bioses: []})
    property var server: ({})
    property var downloads: []

    title: i18nc("@title", "Settings")

    function refresh(): void {
        settings = Backend.call("settings") ?? settings;
        server = Backend.call("server") ?? {};
        downloads = Backend.call("downloads") ?? [];
    }
    function removeDownloads(ids: var): void {
        for (const id of ids) {
            Backend.ask("removeDownload", {id: id}, (ok, error) => {
                if (error) {
                    applicationWindow().showPassiveNotification(error, "long");
                }
            });
        }
    }
    function change(settings: var): void {
        Backend.call("change", {settings: settings});
        refresh();
    }
    Component.onCompleted: refresh()

    FolderDialog {
        id: folder
        property string list
        title: list === "games" ? i18nc("@title:window", "Choose a Folder of Games") : i18nc("@title:window", "Choose a Folder of BIOSes")
        onAccepted: {
            const path = Backend.path(selectedFolder);
            if (!page.settings[list].includes(path)) {
                page.change({[list]: page.settings[list].concat([path])});
            }
        }
    }

    Connections {
        target: Backend
        function onEvent(name: string, data: var): void {
            if (name === "server") {
                page.server = Backend.call("server") ?? {};
            } else if (name === "download") {
                const now = page.downloads.findIndex(d => d.id === data.id);
                if (now >= 0 && data.now) {
                    page.downloads = page.downloads.map((d, i) => i === now ? data.now : d);
                } else {
                    page.downloads = Backend.call("downloads") ?? [];
                }
            }
        }
    }

    component Folders: ColumnLayout {
        id: folders
        required property string list
        required property string heading
        property string explanation
        Layout.fillWidth: true
        spacing: 0
        FormCard.FormHeader {
            title: folders.heading
        }
        FormCard.FormCard {
            Repeater {
                model: page.settings[folders.list]
                delegate: FormCard.FormTextDelegate {
                    id: row
                    required property string modelData
                    required property int index
                    text: modelData
                    icon.name: "folder-symbolic"
                    trailing: Controls.ToolButton {
                        icon.name: "list-remove-symbolic"
                        text: i18nc("@action:button The files stay", "Remove from the Library")
                        display: Controls.AbstractButton.IconOnly
                        Controls.ToolTip.text: text
                        Controls.ToolTip.visible: hovered
                        onClicked: page.change({[folders.list]: page.settings[folders.list].filter((f, i) => i !== row.index)})
                    }
                }
            }
            FormCard.FormButtonDelegate {
                text: i18nc("@action:button", "Add a Folder…")
                description: folders.explanation
                icon.name: "folder-add-symbolic"
                onClicked: {
                    folder.list = folders.list;
                    folder.open();
                }
            }
        }
    }

    Folders {
        list: "games"
        heading: i18nc("@title:group", "Game Folders")
        explanation: i18nc("%1: kinds of files", "Discs: CUE/BIN, ISO, CHD, PBP or zip files, or PlayStation programs (EXE). Cartridges: %1 files, zipped or not. In any subfolders", Backend.consoles.filter(c => c.cartridge).map(c => c.id.toUpperCase()).join(", "))
    }
    Folders {
        list: "bioses"
        heading: i18nc("@title:group", "BIOS Folders")
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Texel Server")
    }
    FormCard.FormCard {
        FormCard.FormTextFieldDelegate {
            id: address
            visible: !page.server.url
            enabled: !page.server.asking
            label: i18nc("@label:textbox", "Address")
            placeholderText: "texel.example.com"
            onAccepted: connect.clicked()
        }
        FormCard.FormButtonDelegate {
            id: connect
            visible: !page.server.url
            text: page.server.asking ? i18n("Waiting for your answer in the browser…") : i18nc("@action:button", "Sign In…")
            description: i18n("Play your server's games here too, with the memory cards and save states you have there. Your browser opens to let Texel in.")
            icon.name: "network-connect-symbolic"
            enabled: address.text.trim().length > 0
            onClicked: Backend.ask("connect", {url: address.text}, (ok, error) => {
                if (error) {
                    applicationWindow().showPassiveNotification(error, "long");
                } else {
                    Qt.openUrlExternally(ok);
                }
            })
        }
        FormCard.FormTextDelegate {
            visible: !!page.server.url
            icon.name: page.server.error ? "network-disconnect-symbolic" : "folder-cloud-symbolic"
            text: page.server.url ?? ""
            description: page.server.error ? page.server.error : page.server.user ? i18n("Signed in as %1", page.server.user) : i18n("Connecting…")
        }
        FormCard.FormButtonDelegate {
            visible: !!page.server.url
            text: i18nc("@action:button", "Sign Out")
            icon.name: "system-log-out-symbolic"
            onClicked: Backend.call("disconnect")
        }
    }

    FormCard.FormHeader {
        visible: downloaded.visible
        title: i18nc("@title:group", "Downloaded Games")
    }
    FormCard.FormCard {
        id: downloaded
        visible: page.downloads.length > 0
        Repeater {
            // (By number: the buttons stay, with the keyboard, as it goes on.)
            model: page.downloads.length
            delegate: DownloadCard {
                required property int index
                download: page.downloads[index] ?? null
                named: true
                onWanted: Backend.call("download", {id: download.id})
                onStopped: Backend.call("stopDownload", {id: download.id})
                onRemoved: page.removeDownloads([download.id])
            }
        }
        FormCard.FormButtonDelegate {
            text: i18nc("@action:button", "Remove All…")
            description: i18nc("%1: a size", "%1 on this computer", Backend.size(page.downloads.reduce((n, d) => n + d.have, 0)))
            icon.name: "edit-delete-symbolic"
            trailingLogo.visible: false
            onClicked: removeAll.open()
        }
    }
    Kirigami.PromptDialog {
        id: removeAll
        title: i18nc("@title:window", "Remove the Downloaded Games")
        subtitle: i18n("They stay on the server, and can be downloaded again. Your saves are not touched.")
        standardButtons: Kirigami.Dialog.Cancel
        customFooterActions: Kirigami.Action {
            text: i18nc("@action:button", "Remove All")
            icon.name: "edit-delete-symbolic"
            onTriggered: {
                removeAll.close();
                page.removeDownloads(page.downloads.map(d => d.id));
            }
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Picture and Sound")
    }
    FormCard.FormCard {
        Choice {
            text: i18n("PlayStation resolution")
            description: i18n("How sharp 3D games are. PlayStation 2 games keep the console's for now.")
            model: [1, 2, 3, 4].map(n => n === 1 ? i18n("The console's") : i18nc("@item:inlistbox times the console's resolution", "%1×", n))
            chosen: (page.settings.scale ?? 1) - 1
            onActivated: i => page.change({scale: i + 1})
        }
        FormCard.FormSwitchDelegate {
            text: i18n("Steady PlayStation polygons")
            description: i18n("Without the console's rounding, which makes 3D scenes tremble")
            checked: !!page.settings.precise
            onToggled: page.change({precise: checked})
        }
        FormCard.FormSwitchDelegate {
            text: i18n("Smooth the picture")
            checked: !!page.settings.smooth
            onToggled: page.change({smooth: checked})
        }
        FormCard.FormSwitchDelegate {
            text: i18n("Start games in full screen")
            checked: !!page.settings.fullScreen
            onToggled: page.change({fullScreen: checked})
        }
        FormCard.FormSwitchDelegate {
            text: i18n("Pause when another window is used")
            checked: !!page.settings.pauseInBackground
            onToggled: page.change({pauseInBackground: checked})
        }
        FormCard.AbstractFormDelegate {
            background: null
            contentItem: RowLayout {
                spacing: Kirigami.Units.gridUnit
                Controls.Label {
                    text: i18n("Volume")
                }
                Controls.Slider {
                    Layout.fillWidth: true
                    from: 0
                    to: 1
                    value: page.settings.volume ?? 1
                    Accessible.name: i18n("Volume")
                    onPressedChanged: {
                        if (!pressed) {
                            page.change({volume: value});
                        }
                    }
                }
            }
        }
    }

    FormCard.FormHeader {
        title: i18nc("@title:group", "Internet")
    }
    FormCard.FormCard {
        FormCard.FormSwitchDelegate {
            text: i18n("Get names, descriptions, covers, cheats and open-source BIOSes")
            description: i18n("From Redump, Wikipedia, Wikidata, libretro and the projects that make them. Your games are never sent; the sites see which titles and covers are asked for.")
            checked: !!page.settings.online
            onToggled: page.change({online: checked})
        }
    }
}
