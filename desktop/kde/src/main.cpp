// The Plasma application: Kirigami pages over the emulators' library.

#include <KAboutData>
#include <KCrash>
#include <KDBusService>
#include <KIconTheme>
#include <KLocalizedQmlContext>
#include <KLocalizedString>
#include <KWindowSystem>

#include <QApplication>
#include <QIcon>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QQuickWindow>

using namespace Qt::StringLiterals;

/// The version, and the commit it was built from.
static QString version()
{
    QString commit = QStringLiteral(TEXEL_COMMIT);
    if (commit.isEmpty()) {
        return QStringLiteral(TEXEL_VERSION);
    }
    const bool changed = commit.endsWith("-dirty"_L1);
    if (changed) {
        commit.chop(6);
        return i18nc("version (commit)", "%1 (%2, with local changes)", QStringLiteral(TEXEL_VERSION), commit);
    }
    return i18nc("version (commit)", "%1 (%2)", QStringLiteral(TEXEL_VERSION), commit);
}

int main(int argc, char *argv[])
{
    KIconTheme::initTheme();
    QApplication app(argc, argv);
    KLocalizedString::setApplicationDomain("texel");
    if (qEnvironmentVariableIsEmpty("QT_QUICK_CONTROLS_STYLE")) {
        QQuickStyle::setStyle(u"org.kde.desktop"_s);
    }

    KAboutData about(u"texel"_s,
                     u"Texel"_s,
                     version(),
                     i18n("Play your PlayStation and PlayStation 2 games"),
                     KAboutLicense::MIT,
                     i18n("© 2026 Sebastian Karlsen"));
    about.setDesktopFileName(u"io.github.sebastka.texel"_s);
    about.setOrganizationDomain("sebastka.github.io");
    about.setHomepage(u"https://github.com/sebastka/texel"_s);
    about.setBugAddress("https://github.com/sebastka/texel/issues");
    KAboutData::setApplicationData(about);
    KCrash::initialize();
    QGuiApplication::setWindowIcon(QIcon::fromTheme(u"io.github.sebastka.texel"_s,
                                                    QIcon(u":/qt/qml/io/github/sebastka/texel/io.github.sebastka.texel.svg"_s)));

    // Started again: the window already there comes forward.
    KDBusService service(KDBusService::Unique);

    QQmlApplicationEngine engine;
    KLocalization::setupLocalizedContext(&engine);
    QObject::connect(&engine, &QQmlApplicationEngine::objectCreationFailed, &app, [] {
        QCoreApplication::exit(1);
    }, Qt::QueuedConnection);
    engine.loadFromModule("io.github.sebastka.texel", "Main");
    QObject::connect(&service, &KDBusService::activateRequested, &engine, [&engine] {
        const auto roots = engine.rootObjects();
        if (auto *window = roots.isEmpty() ? nullptr : qobject_cast<QQuickWindow *>(roots.first())) {
            KWindowSystem::updateStartupId(window);
            window->show();
            window->raise();
            KWindowSystem::activateWindow(window);
        }
    });
    return app.exec();
}
