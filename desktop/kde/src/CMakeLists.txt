add_executable(texel-desktop
    main.cpp
    backend.cpp backend.h
    gamemodel.cpp gamemodel.h
    gameview.cpp gameview.h
    mousecapture.cpp mousecapture.h
    padnavigator.cpp padnavigator.h)

ecm_add_qml_module(texel-desktop
    URI io.github.sebastka.texel
    GENERATE_PLUGIN_SOURCE
    DEPENDENCIES QtQuick org.kde.kirigami
    QML_FILES
        qml/AccessoriesList.qml
        qml/Main.qml
        qml/GamesPage.qml
        qml/GameCard.qml
        qml/GameRow.qml
        qml/ConsoleTabs.qml
        qml/ReleaseTabs.qml
        qml/Badge.qml
        qml/DumpBadge.qml
        qml/DownloadCard.qml
        qml/ReportDialog.qml
        qml/GamePage.qml
        qml/PlayWindow.qml
        qml/PauseMenu.qml
        qml/CodesList.qml
        qml/Choice.qml
        qml/ColoursChoice.qml
        qml/CardsPage.qml
        qml/BiosPage.qml
        qml/SettingsPage.qml
        qml/ControllersPage.qml
        qml/ControllerDiagram.qml
        qml/TogetherPage.qml
        qml/RoomPanel.qml
    RESOURCES
        ../io.github.sebastka.texel.svg)

# The mouse, given to a game.
qt_generate_wayland_protocol_client_sources(texel-desktop FILES
    ${WaylandProtocols_DATADIR}/unstable/pointer-constraints/pointer-constraints-unstable-v1.xml
    ${WaylandProtocols_DATADIR}/unstable/relative-pointer/relative-pointer-unstable-v1.xml)

target_link_libraries(texel-desktop PRIVATE
    texel_app
    Qt6::WaylandClient Wayland::Client
    Qt6::Core Qt6::Gui Qt6::GuiPrivate Qt6::Qml Qt6::Quick Qt6::QuickControls2 Qt6::Widgets
    KF6::CoreAddons KF6::Crash KF6::DBusAddons KF6::GuiAddons KF6::I18n KF6::I18nQml KF6::IconThemes KF6::Kirigami KF6::WindowSystem)
if(TARGET texel_cargo)
    add_dependencies(texel-desktop texel_cargo)
endif()

target_compile_definitions(texel-desktop PRIVATE TEXEL_VERSION="${PROJECT_VERSION}" TEXEL_COMMIT="${TEXEL_BUILD}")

install(TARGETS texel-desktop ${KDE_INSTALL_TARGETS_DEFAULT_ARGS})
