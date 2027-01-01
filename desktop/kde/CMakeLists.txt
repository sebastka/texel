cmake_minimum_required(VERSION 3.29)
set(TEXEL_ROOT ${CMAKE_CURRENT_SOURCE_DIR}/../..)
set(TEXEL_VERSION "" CACHE STRING "The version, when Cargo.toml is not there (packages)")
if(NOT TEXEL_VERSION)
    file(STRINGS ${TEXEL_ROOT}/Cargo.toml TEXEL_VERSION REGEX "^version = " LIMIT_COUNT 1)
    string(REGEX REPLACE "^version = \"(.*)\"$" "\\1" TEXEL_VERSION "${TEXEL_VERSION}")
endif()
project(texel-desktop VERSION ${TEXEL_VERSION} LANGUAGES C CXX)

# The commit built, for the About page: given (packages), or git's, looked
# at again after each commit.
set(TEXEL_COMMIT "" CACHE STRING "The commit built, when git cannot tell (packages)")
set(TEXEL_BUILD "${TEXEL_COMMIT}")
if(NOT TEXEL_BUILD)
    execute_process(COMMAND git describe --always --dirty --abbrev=7 --exclude=*
        WORKING_DIRECTORY ${TEXEL_ROOT} OUTPUT_VARIABLE TEXEL_BUILD OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
    if(EXISTS ${TEXEL_ROOT}/.git/logs/HEAD)
        set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS ${TEXEL_ROOT}/.git/logs/HEAD)
    endif()
endif()

# (C: the Wayland protocols, as generated.)
set(CMAKE_CXX_STANDARD 23)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(QT_MIN_VERSION 6.10)
set(KF_MIN_VERSION 6.23)

find_package(ECM ${KF_MIN_VERSION} REQUIRED NO_MODULE)
set(CMAKE_MODULE_PATH ${ECM_MODULE_PATH})
include(KDEInstallDirs)
include(KDECMakeSettings)
include(KDECompilerSettings NO_POLICY_SCOPE)
include(ECMQmlModule)
include(FeatureSummary)

find_package(Qt6 ${QT_MIN_VERSION} REQUIRED COMPONENTS Core Gui GuiPrivate Qml Quick QuickControls2 WaylandClient Widgets)
find_package(KF6 ${KF_MIN_VERSION} REQUIRED COMPONENTS CoreAddons Crash DBusAddons GuiAddons I18n IconThemes Kirigami WindowSystem)
find_package(KF6KirigamiAddons 1.8 REQUIRED)
find_package(Wayland REQUIRED Client)
find_package(WaylandProtocols REQUIRED)
find_package(PkgConfig REQUIRED)
# What the emulators' library (Rust) links to.
pkg_check_modules(SDL3 REQUIRED IMPORTED_TARGET sdl3)

# The emulators and the library, built by Cargo: here, or before (packages).
set(TEXEL_LIBRARY "" CACHE FILEPATH "libtexel_app.a, when Cargo built it already")
if(NOT TEXEL_LIBRARY)
    set(TEXEL_TARGET ${CMAKE_CURRENT_BINARY_DIR}/cargo)
    set(TEXEL_LIBRARY ${TEXEL_TARGET}/profiling/libtexel_app.a)
    add_custom_target(texel_cargo
        COMMAND cargo build --locked --profile profiling -p texel-desktop-ffi --target-dir ${TEXEL_TARGET}
        WORKING_DIRECTORY ${TEXEL_ROOT}
        BYPRODUCTS ${TEXEL_LIBRARY}
        USES_TERMINAL)
endif()
add_library(texel_app STATIC IMPORTED)
set_target_properties(texel_app PROPERTIES
    IMPORTED_LOCATION ${TEXEL_LIBRARY}
    INTERFACE_INCLUDE_DIRECTORIES ${TEXEL_ROOT}/crates/desktop-ffi/include)
target_link_libraries(texel_app INTERFACE PkgConfig::SDL3 ${CMAKE_DL_LIBS} m)

add_subdirectory(src)

install(PROGRAMS io.github.sebastka.texel.desktop DESTINATION ${KDE_INSTALL_APPDIR})
install(FILES io.github.sebastka.texel.metainfo.xml DESTINATION ${KDE_INSTALL_METAINFODIR})
install(FILES io.github.sebastka.texel.svg DESTINATION ${KDE_INSTALL_FULL_ICONDIR}/hicolor/scalable/apps)

feature_summary(WHAT ALL FATAL_ON_MISSING_REQUIRED_PACKAGES)
