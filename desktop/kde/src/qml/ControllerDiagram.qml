import QtQuick
import org.kde.kirigami as Kirigami

/// The keyboard and the mouse as a controller, drawn: each button with its
/// key. The website's drawing (frontend/src/controls.ts), in the theme's
/// colours; the keys are those of crates/desktop-ffi/src/keys.rs.
Item {
    id: diagram

    /// The Nintendo 64's controller, whose keys are others; else a
    /// PlayStation's.
    property bool n64: false
    /// The game reads the sticks.
    property bool analog: true
    /// The mouse plays too.
    property bool mouse: true

    readonly property var names: ({
            dpad: i18nc("A controller's directions", "D-pad"),
            left: i18nc("On a controller", "Left stick"),
            right: i18nc("On a controller", "Right stick"),
            l3: i18nc("A controller's button", "L3 (stick pressed)"),
            triangle: i18nc("A controller's button", "Triangle"),
            circle: i18nc("A controller's button", "Circle"),
            cross: i18nc("A controller's button", "Cross"),
            square: i18nc("A controller's button", "Square"),
            stick: i18nc("On a controller", "Stick"),
            c: i18nc("A controller's four buttons", "C buttons"),
            z: i18nc("A controller's button", "Z (behind)"),
        })
    readonly property var clicks: mouse ? [i18nc("Of the mouse", "Left click"), i18nc("Of the mouse", "Middle click"), i18nc("Of the mouse", "Right click")] : []
    readonly property var labels: {
        const arrows = ["↑", "←", "↓", "→"];
        const letters = ["W", "A", "S", "D"];
        const held = (key, click) => mouse ? [key, clicks[click]] : [key];
        if (n64) {
            return [
                {keys: held("Q", 2).reverse(), caption: "L", x: 150, y: 40, side: "left", path: [[150, 40], [232, 62]]},
                {keys: ["T", "F", "G", "H"], cluster: true, caption: names.dpad, x: 150, y: 120, side: "left", path: [[150, 120], [221, 130]]},
                {keys: letters, cluster: true, caption: names.stick, x: 150, y: 212, side: "left", path: [[150, 212], [160, 308], [300, 308], [338, 208]]},
                {keys: [i18nc("A key", "Enter")], caption: "Start", x: 360, y: 20, side: "right", path: [[360, 24], [360, 112]]},
                {keys: held("E", 0), caption: "R", x: 590, y: 50, side: "right", path: [[590, 50], [488, 62]]},
                {keys: arrows, cluster: true, caption: names.c, x: 590, y: 110, side: "right", path: [[590, 110], [519, 108]]},
                {keys: ["J"], caption: "B", x: 590, y: 176, side: "right", path: [[590, 176], [480, 170], [432, 143]]},
                {keys: ["K"], caption: "A", x: 590, y: 212, side: "right", path: [[590, 212], [470, 200], [455, 173]]},
                {keys: [i18nc("A key", "Space")], caption: names.z, x: 590, y: 285, side: "right", path: [[590, 285], [420, 285], [374, 262]]},
            ];
        }
        const list = [
            {keys: ["1"], caption: "L2", x: 150, y: 28, side: "left", path: [[150, 28], [190, 28], [212, 52]]},
            {keys: held("Q", 2).reverse(), caption: "L1", x: 150, y: 64, side: "left", path: [[150, 64], [180, 64], [205, 75]]},
            {keys: arrows, cluster: true, caption: names.dpad, x: 150, y: 122, side: "left", path: [[150, 122], [223, 128]]},
            {keys: letters, cluster: true, caption: analog ? names.left : names.dpad, x: 150, y: 188, side: "left", path: analog ? [[150, 188], [281, 186]] : [[150, 188], [190, 188], [223, 133]]},
            {keys: ["3"], caption: "R2", x: 590, y: 40, side: "right", path: [[590, 40], [530, 40], [508, 52]]},
            {keys: held("E", 0), caption: "R1", x: 590, y: 80, side: "right", path: [[590, 80], [515, 77]]},
            {keys: ["I"], caption: names.triangle, x: 590, y: 110, side: "right", path: [[590, 110], [520, 110], [486, 105]]},
            {keys: ["L"], caption: names.circle, x: 590, y: 140, side: "right", path: [[590, 140], [530, 140], [511, 132]]},
            {keys: ["K"], caption: names.cross, x: 590, y: 175, side: "right", path: [[590, 175], [520, 175], [484, 162]]},
            {keys: ["J"], caption: names.square, x: 590, y: 215, side: "right", path: [[590, 215], [450, 215], [450, 141]]},
            {keys: [i18nc("A key", "Right Shift"), i18nc("A key", "Backspace")], caption: "Select", x: 270, y: 288, side: "below", path: analog ? [[270, 276], [270, 258], [335, 242], [335, 136]] : [[270, 276], [270, 236], [335, 160], [335, 136]]},
            {keys: [i18nc("A key", "Enter")], caption: "Start", x: 430, y: 288, side: "below", path: analog ? [[430, 276], [430, 258], [385, 242], [385, 136]] : [[430, 276], [430, 236], [385, 160], [385, 136]]},
        ];
        if (analog) {
            list.push({keys: ["C"], caption: names.l3, x: 150, y: 240, side: "left", path: [[150, 240], [240, 240], [291, 199]]});
            list.push({keys: held("V", 1), caption: "R3", x: 590, y: 282, side: "right", path: [[590, 282], [500, 282], [425, 200]]});
            if (mouse) {
                list.push({keys: [i18nc("The computer's", "Mouse")], caption: names.right, x: 590, y: 249, side: "right", path: [[590, 249], [500, 249], [437, 191]]});
            }
        }
        return list;
    }

    function svg(): string {
        const theme = Kirigami.Theme;
        // (No transparency in its colours: SVG has it apart.)
        const colour = c => "#" + [c.r, c.g, c.b].map(v => Math.round(v * 255).toString(16).padStart(2, "0")).join("");
        const mix = (a, b, t) => colour(Qt.rgba(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t, 1));
        const surface = colour(theme.backgroundColor);
        const raised = mix(theme.backgroundColor, theme.textColor, 0.08);
        const line = mix(theme.backgroundColor, theme.textColor, 0.35);
        const muted = mix(theme.backgroundColor, theme.textColor, 0.7);
        const accent = colour(theme.highlightColor);
        const escape = t => t.replace(/&/g, "&amp;").replace(/</g, "&lt;");
        const out = [];
        const text = (x, y, size, fill, anchor, t, weight) => out.push(`<text x="${x}" y="${y}" font-family="${escape(theme.defaultFont.family)}" font-size="${size}" font-weight="${weight ?? 400}" fill="${fill}" text-anchor="${anchor}">${escape(t)}</text>`);
        const shape = (kind, attributes, fill, stroke, width) => out.push(`<${kind} ${attributes} fill="${fill}" stroke="${stroke}" stroke-width="${width ?? 1.5}"/>`);

        if (n64) {
            for (const d of ["M 206 84 Q 216 56 250 54 L 300 52 V 72 L 246 78 Z", "M 514 84 Q 504 56 470 54 L 420 52 V 72 L 474 78 Z"]) {
                shape("path", `d="${d}"`, surface, line);
            }
            shape("path", 'd="M 250 70 Q 360 58 470 70 Q 532 82 540 142 L 548 232 Q 548 262 524 262 Q 504 262 496 236 L 480 184 Q 444 196 404 186 L 392 262 Q 388 296 360 296 Q 332 296 328 262 L 316 186 Q 276 196 240 184 L 224 236 Q 216 262 196 262 Q 172 262 172 232 L 180 142 Q 188 82 250 70 Z"', raised, line);
            shape("path", 'd="M 237 108 h 16 v 16 h 16 v 16 h -16 v 16 h -16 v -16 h -16 v -16 h 16 Z"', surface, line);
            shape("circle", 'cx="360" cy="196" r="25"', surface, line);
            shape("circle", 'cx="360" cy="196" r="14"', raised, line);
            shape("circle", 'cx="360" cy="122" r="10"', surface, line);
            text(360, 146, 7, muted, "middle", "START", 600);
            for (const [x, y, t, r] of [[448, 162, "A", 13], [420, 136, "B", 13], [490, 88, "▲", 9], [490, 128, "▼", 9], [470, 108, "◀", 9], [510, 108, "▶", 9]]) {
                shape("circle", `cx="${x}" cy="${y}" r="${r}"`, surface, r < 10 ? "#c9a227" : line);
                text(x, y + 3.5, r < 10 ? 8 : 11, muted, "middle", t, 600);
            }
            text(262, 68, 9, muted, "middle", "L", 600);
            text(458, 68, 9, muted, "middle", "R", 600);
        } else {
            // Shoulder buttons, behind the body: L2 and R2 further back.
            for (const [x, t] of [[210, "L2"], [440, "R2"]]) {
                shape("rect", `x="${x}" y="48" width="70" height="20" rx="6"`, raised, line);
                text(x + 35, 61, 10, muted, "middle", t, 600);
            }
            for (const [x, t] of [[205, "L1"], [435, "R1"]]) {
                shape("rect", `x="${x}" y="64" width="80" height="22" rx="7"`, surface, line);
                text(x + 40, 77, 10, muted, "middle", t, 600);
            }
            // The body; lower between its grips with the sticks.
            shape("path", `d="${analog ? "M 250 80 H 470 C 530 80 552 112 557 152 C 566 205 560 252 522 258 C 492 262 474 244 464 230 C 454 218 424 220 360 220 C 296 220 266 218 256 230 C 246 244 228 262 198 258 C 160 252 154 205 163 152 C 168 112 190 80 250 80 Z" : "M 250 80 H 470 C 530 80 552 112 557 152 C 566 205 560 252 522 258 C 488 262 470 236 456 206 C 442 178 410 170 360 170 C 310 170 278 178 264 206 C 250 236 232 262 198 258 C 160 252 154 205 163 152 C 168 112 190 80 250 80 Z"}"`, raised, line);
            if (analog) {
                for (const [x, t] of [[303, "L3"], [417, "R3"]]) {
                    shape("circle", `cx="${x}" cy="186" r="22"`, surface, line);
                    shape("circle", `cx="${x}" cy="186" r="15"`, raised, line);
                    text(x, 189, 7, muted, "middle", t, 600);
                }
                shape("circle", 'cx="360" cy="176" r="7"', surface, line);
                shape("circle", 'cx="360" cy="162" r="2.5"', "#e0605b", "none");
                text(360, 196, 7, muted, "middle", "ANALOG", 600);
            }
            shape("path", 'd="M 238 108 h 14 v 15 h 15 v 14 h -15 v 15 h -14 v -15 h -15 v -14 h 15 Z"', surface, line);
            for (const [x, y, turned] of [[245, 115, 0], [260, 130, 90], [245, 145, 180], [230, 130, 270]]) {
                shape("path", `d="M 0 -3 L 3.5 2 H -3.5 Z" transform="translate(${x} ${y}) rotate(${turned})"`, muted, "none");
            }
            for (const [x, y] of [[475, 105], [500, 130], [475, 155], [450, 130]]) {
                shape("circle", `cx="${x}" cy="${y}" r="11"`, surface, line);
            }
            shape("path", 'd="M 475 99 L 481 109 H 469 Z"', "none", "#2fa58a", 2);
            shape("circle", 'cx="500" cy="130" r="5.5"', "none", "#e0605b", 2);
            shape("path", 'd="M 470 150 L 480 160 M 480 150 L 470 160"', "none", "#5b8de0", 2);
            shape("rect", 'x="445" y="125" width="10" height="10"', "none", "#d779b0", 2);
            for (const [x, t] of [[335, "SELECT"], [385, "START"]]) {
                shape("rect", `x="${x - 11}" y="127" width="22" height="9" rx="4.5"`, surface, line);
                text(x, 149, 7, muted, "middle", t, 600);
            }
        }

        const cap = (x, y, w, t) => {
            shape("rect", `x="${x}" y="${y - 12}" width="${w}" height="24" rx="5"`, surface, line, 1.2);
            text(x + w / 2, y + 4.5, 12, colour(theme.textColor), "middle", t, 600);
        };
        for (const l of labels) {
            const [ex, ey] = l.path[l.path.length - 1];
            shape("polyline", `points="${l.path.map(p => p.join(",")).join(" ")}" stroke-opacity="0.7"`, "none", accent, 1.2);
            shape("circle", `cx="${ex}" cy="${ey}" r="2.5"`, accent, "none");
            let width = 86;
            if (l.cluster) {
                // As on the keyboard: up above left, down, right.
                const x = l.side === "left" ? l.x - width : l.x;
                cap(x + 30, l.y - 13, 26, l.keys[0]);
                [1, 2, 3].forEach(i => cap(x + (i - 1) * 30, l.y + 13, 26, l.keys[i]));
            } else {
                const widths = l.keys.map(k => Math.max(26, k.length * 7.5 + 14));
                width = widths.reduce((a, w) => a + w, 0) + 4 * (widths.length - 1);
                let x = l.side === "left" ? l.x - width : l.side === "below" ? l.x - width / 2 : l.x;
                l.keys.forEach((k, i) => {
                    cap(x, l.y, widths[i], k);
                    x += widths[i] + 4;
                });
            }
            if (l.side === "left") {
                text(l.x - width - 8, l.y + 4, 12, muted, "end", l.caption);
            } else if (l.side === "right") {
                text(l.x + width + 8, l.y + 4, 12, muted, "start", l.caption);
            } else {
                text(l.x, l.y + 24, 12, muted, "middle", l.caption);
            }
        }
        // (The mouse's buttons have longer names.)
        return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="-22 0 790 322" width="790" height="322">${out.join("")}</svg>`;
    }

    implicitWidth: Kirigami.Units.gridUnit * 40
    implicitHeight: Math.round(width * 322 / 790)
    Accessible.role: Accessible.Graphic
    Accessible.name: i18n("The controls") + ": " + labels.map(l => l.caption + ": " + l.keys.join(", ")).join("; ")

    Image {
        anchors.fill: parent
        source: "data:image/svg+xml," + encodeURIComponent(diagram.svg())
        fillMode: Image.PreserveAspectFit
        sourceSize: Qt.size(Math.round(width * Screen.devicePixelRatio), Math.round(height * Screen.devicePixelRatio))
        // (The one before stays until the next is drawn.)
        retainWhileLoading: true
    }
}
