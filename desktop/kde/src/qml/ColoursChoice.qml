import QtQuick

import io.github.sebastka.texel

/// The console a cartridge is played in, where several took it: for all of
/// its console's games.
Choice {
    id: choice

    /// The games' console (`Backend.consoles`).
    property var system: ({})
    readonly property var all: system.colours ?? []
    property var settings: Backend.call("settings") ?? {}
    readonly property var names: ({
            "greens": i18nc("@item:inlistbox", "Greens, as on the first Game Boy"),
            "greys": i18nc("@item:inlistbox", "Greys, as on the Game Boy Pocket"),
            "color": i18nc("@item:inlistbox", "In a Game Boy Color"),
            "super": i18nc("@item:inlistbox", "In a Super Nintendo's Super Game Boy"),
        })

    visible: all.length > 1
    text: i18nc("@label:listbox", "Colours")
    description: i18nc("%1: a console", "For every %1 game", system.name ?? "")
    model: all.map(c => names[c] ?? c)
    chosen: Math.max(0, all.indexOf(settings.colours?.[system.id] ?? ""))
    onActivated: i => {
        const colours = Object.assign({}, settings.colours, {[system.id]: all[i]});
        Backend.call("change", {settings: {colours: colours}});
        settings = Backend.call("settings") ?? {};
    }
}
