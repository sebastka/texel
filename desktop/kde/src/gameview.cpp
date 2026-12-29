#include "gameview.h"

#include <QGuiApplication>
#include <QKeyEvent>
#include <QLoggingCategory>
#include <QPlatformSurfaceEvent>
#include <qpa/qplatformwindow_p.h>

#include <texel.h>

#include "backend.h"

Q_LOGGING_CATEGORY(VIEW, "texel.view", QtInfoMsg)

using WaylandWindow = QNativeInterface::Private::QWaylandWindow;

GameView::GameView(QWindow *parent)
    : QWindow(parent)
{
    // Drawn by the emulators, with Vulkan: nothing of Qt's.
    setSurfaceType(QSurface::VulkanSurface);
    m_pointer.setSingleShot(true);
    m_pointer.setInterval(2500);
    connect(&m_pointer, &QTimer::timeout, this, [this] {
        setCursor(Qt::BlankCursor);
    });
    qGuiApp->installEventFilter(this);
}

GameView::~GameView()
{
    takeBack();
}

QSize GameView::pixels() const
{
    return {qRound(width() * devicePixelRatio()), qRound(height() * devicePixelRatio())};
}

void GameView::give()
{
    auto *backend = Backend::self();
    if (m_shown || !backend || !backend->app() || !handle()) {
        return;
    }
    const QSize size = pixels();
    if (auto *wayland = qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>()) {
        auto *window = nativeInterface<WaylandWindow>();
        if (!window || !window->surface()) {
            return;
        }
        texel_show(backend->app(), TEXEL_WAYLAND, wayland->display(), quintptr(window->surface()), size.width(), size.height());
    } else if (auto *x11 = qGuiApp->nativeInterface<QNativeInterface::QX11Application>()) {
        texel_show(backend->app(), TEXEL_X11, x11->connection(), quintptr(winId()), size.width(), size.height());
    } else {
        return;
    }
    m_shown = true;
    qCDebug(VIEW) << "given" << size;
}

void GameView::takeBack()
{
    if (m_shown) {
        m_shown = false;
        qCDebug(VIEW) << "taken back";
        if (auto *backend = Backend::self()) {
            texel_hide(backend->app());
        }
    }
}

bool GameView::event(QEvent *e)
{
    if (e->type() == QEvent::PlatformSurface) {
        const auto type = static_cast<QPlatformSurfaceEvent *>(e)->surfaceEventType();
        if (type == QPlatformSurfaceEvent::SurfaceAboutToBeDestroyed) {
            takeBack();
        } else if (auto *window = nativeInterface<WaylandWindow>()) {
            // Wayland's own surface goes when the window is hidden, and
            // comes back another.
            connect(window, &WaylandWindow::surfaceDestroyed, this, &GameView::takeBack, Qt::DirectConnection);
        }
    } else if (e->type() == QEvent::DevicePixelRatioChange) {
        resizeEvent(nullptr);
    }
    return QWindow::event(e);
}

void GameView::exposeEvent(QExposeEvent *)
{
    qCDebug(VIEW) << "exposed" << isExposed() << geometry() << parent();
    if (isExposed()) {
        give();
    }
}

void GameView::resizeEvent(QResizeEvent *)
{
    if (m_shown) {
        const QSize size = pixels();
        texel_resize(Backend::self()->app(), size.width(), size.height());
    }
}

void GameView::mouseMoveEvent(QMouseEvent *)
{
    unsetCursor();
    m_pointer.start();
}

void GameView::mouseDoubleClickEvent(QMouseEvent *)
{
    Q_EMIT fullScreenWanted();
}

void GameView::setPlaying(bool on)
{
    if (m_playing == on) {
        return;
    }
    m_playing = on;
    if (!on && Backend::self()) {
        texel_keys_up(Backend::self()->app());
    }
    Q_EMIT playingChanged();
}

bool GameView::eventFilter(QObject *watched, QEvent *e)
{
    if (!m_playing || !Backend::self()) {
        return false;
    }
    // The player's window has the keyboard, or one in it (this one, a
    // note's).
    const auto ours = [&] {
        for (auto *w = qobject_cast<QWindow *>(watched); w; w = w->parent(IncludeTransients)) {
            if (w == this || w == parent()) {
                return true;
            }
        }
        return false;
    };
    switch (e->type()) {
    case QEvent::ShortcutOverride:
    case QEvent::KeyPress:
    case QEvent::KeyRelease:
        return ours() && key(static_cast<QKeyEvent *>(e));
    case QEvent::ApplicationStateChange:
        texel_keys_up(Backend::self()->app());
        return false;
    default:
        return false;
    }
}

bool GameView::key(QKeyEvent *e)
{
    if (e->type() == QEvent::ShortcutOverride) {
        // Every key is the game's: none a shortcut.
        e->accept();
        return true;
    }
    const bool pressed = e->type() == QEvent::KeyPress;
    if (e->isAutoRepeat()) {
        return true;
    }
    switch (e->key()) {
    case Qt::Key_Escape:
        if (pressed) {
            Q_EMIT menuWanted();
        }
        return true;
    case Qt::Key_F11:
        if (pressed) {
            Q_EMIT fullScreenWanted();
        }
        return true;
    case Qt::Key_F5:
        if (pressed) {
            Q_EMIT saveWanted();
        }
        return true;
    case Qt::Key_F9:
        if (pressed) {
            Q_EMIT loadWanted();
        }
        return true;
    case Qt::Key_Tab:
        Q_EMIT fastWanted(pressed);
        return true;
    default:
        break;
    }
    if (e->modifiers() & (Qt::ControlModifier | Qt::AltModifier | Qt::MetaModifier) && pressed) {
        return false;
    }
    // XKB's codes are evdev's, plus 8.
    const quint32 code = e->nativeScanCode();
    return code > 8 && texel_key(Backend::self()->app(), code - 8, pressed);
}

#include "moc_gameview.cpp"
