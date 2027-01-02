#include "gameview.h"

#include <KLocalizedString>

#include <QGuiApplication>
#include <QKeyEvent>
#include <QLoggingCategory>
#include <QPlatformSurfaceEvent>
#include <qpa/qplatformwindow_p.h>
#include <qpa/qwindowsysteminterface.h>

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
        if (!m_gun) {
            setCursor(Qt::BlankCursor);
        }
    });
    connect(this, &GameView::gunChanged, this, &GameView::showPointer);
    qGuiApp->installEventFilter(this);
    connect(this, &GameView::mouseChanged, this, &GameView::captureMouse);
    connect(this, &GameView::playingChanged, this, &GameView::captureMouse);
    connect(this, &QWindow::activeChanged, this, &GameView::captureMouse);
    connect(&m_capture, &MouseCapture::changed, this, [this] {
        qCDebug(VIEW) << "mouse" << m_capture.has();
        if (m_capture.has()) {
            m_pointer.stop();
            setCursor(Qt::BlankCursor);
        } else {
            showPointer();
            if (auto *backend = Backend::self()) {
                texel_keys_up(backend->app());
            }
        }
    });
    connect(&m_capture, &MouseCapture::moved, this, [this](qreal dx, qreal dy) {
        if (auto *backend = Backend::self()) {
            texel_mouse(backend->app(), float(dx * m_mouseSpeed), float(dy * m_mouseSpeed));
        }
    });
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
    captureMouse();
    qCDebug(VIEW) << "given" << size;
}

void GameView::takeBack()
{
    m_capture.release();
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

void GameView::captureMouse()
{
    if (m_mouse && m_playing && m_shown) {
        m_capture.ask();
    } else {
        m_capture.release();
    }
}

void GameView::mouseMoveEvent(QMouseEvent *e)
{
    if (m_capture.has()) {
        m_capture.pointerAt(e->globalPosition().toPoint());
        return;
    }
    // (A mouse plugged in since.)
    captureMouse();
    showPointer();
    aim(e);
}

void GameView::showPointer()
{
    if (m_gun) {
        setCursor(Qt::CrossCursor);
    } else {
        unsetCursor();
    }
    m_pointer.start();
}

void GameView::aim(QMouseEvent *e)
{
    if (!m_gun || !m_playing || !Backend::self()) {
        return;
    }
    const bool left = e->buttons() & Qt::LeftButton;
    const bool right = e->buttons() & Qt::RightButton;
    const bool away = right && !m_secondButton;
    const QPointF at = e->position();
    texel_aim(Backend::self()->app(), away ? -1 : float(at.x() / width()), float(at.y() / height()), left || away, right && m_secondButton);
}

void GameView::mouseButton(QMouseEvent *e, bool pressed)
{
    aim(e);
    if (!m_capture.has() || !Backend::self()) {
        return;
    }
    // Linux's codes, from BTN_LEFT on.
    const quint32 code = e->button() == Qt::LeftButton ? 0x110 : e->button() == Qt::RightButton ? 0x111 : e->button() == Qt::MiddleButton ? 0x112 : 0;
    texel_key(Backend::self()->app(), code, pressed);
}

void GameView::mousePressEvent(QMouseEvent *e)
{
    mouseButton(e, true);
}

void GameView::mouseReleaseEvent(QMouseEvent *e)
{
    mouseButton(e, false);
}

void GameView::mouseDoubleClickEvent(QMouseEvent *e)
{
    if (m_capture.has() || m_gun) {
        // The second press, to the game.
        mouseButton(e, true);
        return;
    }
    Q_EMIT fullScreenWanted();
}

void GameView::setPlaying(bool on)
{
    if (m_playing == on) {
        return;
    }
    m_playing = on;
    using Inhibit = KSystemInhibitor;
    m_awake = on ? std::make_unique<Inhibit>(i18n("Playing a game"), Inhibit::Types(Inhibit::Type::Idle) | Inhibit::Type::Suspend, parent()) : nullptr;
    if (!on && Backend::self()) {
        texel_keys_up(Backend::self()->app());
    }
    if (!on && qGuiApp->focusWindow() == this && parent()) {
        // A click on the picture gave it the keyboard, which is the menu's
        // now. (For the system, both are one window.)
        QWindowSystemInterface::handleFocusWindowChanged(parent());
    }
    Q_EMIT playingChanged();
}

bool GameView::eventFilter(QObject *watched, QEvent *e)
{
    const bool isKey = e->type() == QEvent::ShortcutOverride || e->type() == QEvent::KeyPress || e->type() == QEvent::KeyRelease;
    if (!m_playing && isKey && watched == this && parent()) {
        // Wayland still gives this one the keys, after a click on it (see
        // `setPlaying`).
        QCoreApplication::sendEvent(parent(), e);
        return true;
    }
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
        // (X11 does not take the mouse back by itself.)
        if (qGuiApp->applicationState() == Qt::ApplicationActive) {
            captureMouse();
        } else {
            m_capture.release();
        }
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
