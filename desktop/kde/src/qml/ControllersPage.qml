import QtQuick
import QtQuick.Controls as Controls
import QtQuick.Layouts
import org.kde.kirigami as Kirigami
import org.kde.kirigamiaddons.formcard as FormCard

import io.github.sebastka.texel

FormCard.FormCardPage {
    id: page

    property var controllers: []
    property var settings: ({})
    /// The controller, and its button, waiting for a press.
    property string waitingKind
    property int waitingButton: -1
    /// What chose it was let go of: the next press is the answer.
    property bool released: false

    /// The drawing's, which has small print.
    readonly property real wide: Kirigami.Units.gridUnit * 42

    title: i18nc("@title", "Controllers")

    function refresh(): void {
        const now = Backend.call("controllers") ?? [];
        if (JSON.stringify(now) !== JSON.stringify(controllers)) {
            controllers = now;
        }
    }
    function change(settings: var): void {
        Backend.call("change", {settings: settings});
        page.settings = Backend.call("settings");
    }
    function map(kind: string, controls: var): void {
        const mappings = Object.assign({}, Backend.call("settings").mappings);
        if (controls) {
            mappings[kind] = controls;
        } else {
            delete mappings[kind];
        }
        Backend.call("change", {settings: {mappings: mappings}});
        refresh();
    }
    onWaitingButtonChanged: {
        released = false;
        Pad.enabled = waitingButton < 0;
    }
    Component.onDestruction: Pad.enabled = true
    Component.onCompleted: {
        settings = Backend.call("settings");
        refresh();
    }

    // Controllers come and go.
    Timer {
        interval: 1000
        repeat: true
        running: page.waitingButton < 0
        onTriggered: page.refresh()
    }
    Timer {
        interval: 30
        repeat: true
        running: page.waitingButton >= 0
        onTriggered: {
            const pressed = Backend.call("pressed", {kind: page.waitingKind});
            if (!pressed || !page.released) {
                page.released = page.released || !pressed;
                return;
            }
            const c = page.controllers.find(c => c.kind === page.waitingKind);
            const controls = c.buttons.map(b => b.control);
            // The button that had it gets this one's.
            const other = controls.indexOf(pressed.control);
            if (other >= 0) {
                controls[other] = controls[page.waitingButton];
            }
            controls[page.waitingButton] = pressed.control;
            page.waitingButton = -1;
            page.map(page.waitingKind, controls);
        }
    }

    FormCard.FormHeader {
        maximumWidth: page.wide
        title: i18nc("@title:group", "Keyboard and Mouse")
    }
    FormCard.FormCard {
        maximumWidth: page.wide
        FormCard.FormSwitchDelegate {
            text: i18n("The mouse is the right stick")
            description: i18n("It turns the camera in most 3D games. The menu (Esc) gives it back.")
            checked: !!page.settings.mouse
            onToggled: page.change({mouse: checked})
        }
        FormCard.AbstractFormDelegate {
            visible: !!page.settings.mouse
            background: null
            contentItem: RowLayout {
                spacing: Kirigami.Units.gridUnit
                Controls.Label {
                    text: i18n("Mouse speed")
                }
                Controls.Slider {
                    Layout.fillWidth: true
                    from: 0.2
                    to: 3
                    value: page.settings.mouseSpeed ?? 1
                    Accessible.name: i18n("Mouse speed")
                    onPressedChanged: {
                        if (!pressed) {
                            page.change({mouseSpeed: value});
                        }
                    }
                }
            }
        }
        FormCard.FormDelegateSeparator {}
        ControllerDiagram {
            Layout.fillWidth: true
            Layout.margins: Kirigami.Units.largeSpacing
            n64: n64.checked
            analog: !digital.checked
            mouse: !!page.settings.mouse
        }
        FormCard.FormCheckDelegate {
            id: n64
            text: i18n("For the Nintendo 64")
        }
        FormCard.FormCheckDelegate {
            id: digital
            visible: !n64.checked
            text: i18n("As in games that do not use the sticks")
        }
        FormCard.FormDelegateSeparator {}
        Repeater {
            model: [
                [i18n("Menu (pauses the game)"), "Esc"],
                [i18n("Full screen"), "F11"],
                [i18n("Save state, load it"), "F5, F9"],
                [i18n("Faster, while held"), "Tab"],
                [i18n("Back in time, while held (cartridges)"), i18n("1, or L2 on a controller; Nintendo 64: Backspace, or Select")]
            ]
            delegate: FormCard.FormTextDelegate {
                required property var modelData
                text: modelData[0]
                description: modelData[1]
            }
        }
    }

    Kirigami.PlaceholderMessage {
        Layout.fillWidth: true
        Layout.margins: Kirigami.Units.gridUnit * 2
        visible: page.controllers.length === 0
        icon.name: "input-gamepad"
        text: i18n("No controller")
        explanation: i18n("Plug one in or pair it: it plays at once, by its buttons' places. Several play as many players.")
    }

    Repeater {
        model: page.controllers
        delegate: ColumnLayout {
            id: controller
            required property var modelData
            Layout.fillWidth: true
            spacing: 0
            FormCard.FormHeader {
                maximumWidth: page.wide
                title: controller.modelData.name
            }
            FormCard.FormCard {
                maximumWidth: page.wide
                FormCard.FormTextDelegate {
                    text: controller.modelData.port === null ? i18n("Not playing: every player has a controller") : i18n("Plays as player %1", controller.modelData.port + 1)
                    description: i18n("The game's menu, in its settings, gives it to another player")
                }
                FormCard.FormButtonDelegate {
                    id: buttons
                    property bool open: false
                    text: i18nc("@action:button", "Change the Buttons")
                    description: i18n("Each is played by the one in its place, unless you say otherwise")
                    icon.name: open ? "arrow-up-symbolic" : "arrow-down-symbolic"
                    trailingLogo.visible: false
                    onClicked: {
                        open = !open;
                        page.waitingButton = -1;
                    }
                }
                FormCard.FormDelegateSeparator {}
                Repeater {
                    model: buttons.open ? controller.modelData.buttons : []
                    delegate: FormCard.FormButtonDelegate {
                        required property var modelData
                        required property int index
                        readonly property bool waiting: page.waitingButton === index && page.waitingKind === controller.modelData.kind
                        text: modelData.button
                        description: waiting ? i18n("Press a button on the controller…") : modelData.name
                        onClicked: {
                            page.waitingKind = controller.modelData.kind;
                            page.waitingButton = waiting ? -1 : index;
                        }
                    }
                }
                FormCard.FormDelegateSeparator {}
                FormCard.FormButtonDelegate {
                    visible: buttons.open
                    text: i18nc("@action:button", "Back to the Usual Buttons")
                    icon.name: "edit-undo-symbolic"
                    onClicked: page.map(controller.modelData.kind, null)
                }
            }
        }
    }

    FormCard.FormHeader {
        maximumWidth: page.wide
        title: i18nc("@title:group", "Controllers in Menus")
    }
    FormCard.FormCard {
        maximumWidth: page.wide
        FormCard.FormTextDelegate {
            text: i18n("The game's menu")
            description: i18n("The Guide button (PS, Xbox, Home), or Select and Start held for a second")
        }
        FormCard.FormTextDelegate {
            text: i18n("Move, choose, go back")
            description: i18n("Directions or the left stick, the bottom button, the right one")
        }
        FormCard.FormTextDelegate {
            text: i18n("Another page or tab")
            description: "L1, R1"
        }
    }
}
