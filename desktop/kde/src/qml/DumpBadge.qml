import io.github.sebastka.texel

/// Whether a game's image is what Redump lists.
Badge {
    id: badge

    property string dump
    property string gameId
    /// Of a cartridge: No-Intro lists those.
    property bool cartridge: false
    readonly property bool checking: Backend.checking.id === gameId && gameId !== ""

    function name(dump: string): string {
        return ({
                "verified": i18nc("@info a copy of a disc", "Verified"),
                "mismatch": i18nc("@info a copy of a disc", "Modified or bad dump"),
                "unidentified": cartridge ? i18nc("@info a copy of a cartridge", "Unknown to No-Intro") : i18nc("@info a copy of a disc", "Unknown to Redump"),
                "unchecked": i18nc("@info a copy of a disc", "Not checked"),
                "pending": i18nc("@info a copy of a disc", "Checking…"),
                "unreadable": i18nc("@info a copy of a disc", "Unreadable"),
            })[dump] ?? "";
    }

    text: checking ? i18nc("@info", "Checking: %1%", Math.floor(100 * Backend.checking.done / Math.max(1, Backend.checking.total))) : name(dump)
    kind: checking ? "" : ({
            "verified": "good",
            "mismatch": "warn",
            "unidentified": "warn",
            "unreadable": "bad",
        })[dump] ?? ""
    more: checking ? "" : cartridge ? ({
            "verified": i18n("Identical to the copy No-Intro lists: complete and unmodified."),
            "unidentified": i18n("No-Intro lists no cartridge with this checksum."),
        })[dump] ?? "" : ({
            "verified": i18n("Bit-for-bit identical to the Redump dump: a complete, unmodified image of the original disc."),
            "mismatch": i18n("Checksums differ from Redump: damaged, modified, or another dump layout."),
            "unidentified": i18n("No Redump entry matches this disc."),
            "unchecked": i18n("Its page can check it against Redump: that reads the whole disc once."),
            "pending": i18n("The server is computing its checksums."),
        })[dump] ?? ""
}
