import QtQml
import org.kde.kirigamiaddons.formcard as FormCard

/// A list to choose from which shows `chosen` even when what it offers
/// changes (a ComboBox given another model goes back to the first).
FormCard.FormComboBoxDelegate {
    id: choice

    property int chosen: 0

    function showChosen(): void {
        currentIndex = chosen;
    }

    onChosenChanged: showChosen()
    onModelChanged: Qt.callLater(showChosen)
}
