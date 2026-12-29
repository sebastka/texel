#include "mousecapture.h"

#include <QCursor>
#include <QGuiApplication>
#include <QLoggingCategory>
#include <QtWaylandClient/QWaylandClientExtension>

#include <functional>
#include <vector>
#include <qpa/qplatformwindow_p.h>

#include "qwayland-pointer-constraints-unstable-v1.h"
#include "qwayland-relative-pointer-unstable-v1.h"

Q_LOGGING_CATEGORY(MOUSE, "texel.mouse", QtInfoMsg)

using WaylandWindow = QNativeInterface::Private::QWaylandWindow;

namespace
{
/// The compositor's globals, there as long as the application.
class Constraints : public QWaylandClientExtensionTemplate<Constraints>, public QtWayland::zwp_pointer_constraints_v1
{
public:
    Constraints()
        : QWaylandClientExtensionTemplate(1)
    {
        initialize();
    }
};

class RelativePointers : public QWaylandClientExtensionTemplate<RelativePointers>, public QtWayland::zwp_relative_pointer_manager_v1
{
public:
    RelativePointers()
        : QWaylandClientExtensionTemplate(1)
    {
        initialize();
    }
};

class Lock : public QtWayland::zwp_locked_pointer_v1
{
public:
    Lock(::zwp_locked_pointer_v1 *lock, std::function<void(bool)> told)
        : zwp_locked_pointer_v1(lock)
        , m_told(std::move(told))
    {
    }
    ~Lock() override { destroy(); }

protected:
    void zwp_locked_pointer_v1_locked() override { m_told(true); }
    void zwp_locked_pointer_v1_unlocked() override { m_told(false); }

private:
    std::function<void(bool)> m_told;
};

class Moves : public QtWayland::zwp_relative_pointer_v1
{
public:
    Moves(::zwp_relative_pointer_v1 *pointer, std::function<void(qreal, qreal)> told)
        : zwp_relative_pointer_v1(pointer)
        , m_told(std::move(told))
    {
    }
    ~Moves() override { destroy(); }

protected:
    void zwp_relative_pointer_v1_relative_motion(uint32_t, uint32_t, wl_fixed_t dx, wl_fixed_t dy, wl_fixed_t, wl_fixed_t) override
    {
        m_told(wl_fixed_to_double(dx), wl_fixed_to_double(dy));
    }

private:
    std::function<void(qreal, qreal)> m_told;
};
}

struct MouseCapture::Wayland {
    /// The mouse these are for: another one plugged in needs its own.
    wl_pointer *pointer;
    std::vector<std::unique_ptr<Lock>> locks;
    std::unique_ptr<Moves> moves;
};

MouseCapture::MouseCapture(QWindow *window)
    : QObject(window)
    , m_window(window)
{
}

MouseCapture::~MouseCapture() = default;

QPoint MouseCapture::middle() const
{
    return m_window->mapToGlobal(QPoint(m_window->width() / 2, m_window->height() / 2));
}

void MouseCapture::give(bool on)
{
    if (m_has != on) {
        m_has = on;
        Q_EMIT changed();
    }
}

void MouseCapture::ask()
{
    auto *wayland = qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>();
    if (!wayland) {
        if (!m_has && m_window->setMouseGrabEnabled(true)) {
            m_fresh = true;
            m_warped = true;
            give(true);
            QCursor::setPos(middle());
        }
        return;
    }
    if (m_wayland) {
        if (m_wayland->pointer == wayland->pointer()) {
            return;
        }
        release();
    }
    static Constraints constraints;
    static RelativePointers pointers;
    auto *window = m_window->nativeInterface<WaylandWindow>();
    if (!constraints.isActive() || !pointers.isActive() || !window || !window->surface() || !wayland->pointer()) {
        qCDebug(MOUSE) << "not taken" << constraints.isActive() << pointers.isActive() << (window && window->surface()) << bool(wayland->pointer());
        return;
    }
    m_wayland = std::make_unique<Wayland>();
    m_wayland->pointer = wayland->pointer();
    // The picture is a surface inside the window's. KWin gives the mouse to
    // the window's, others to the one under the pointer: both ask.
    std::vector<wl_surface *> surfaces{window->surface()};
    QWindow *top = m_window;
    while (top->parent()) {
        top = top->parent();
    }
    if (auto *outer = top->nativeInterface<WaylandWindow>(); outer && outer->surface() && outer->surface() != window->surface()) {
        surfaces.push_back(outer->surface());
    }
    for (wl_surface *surface : surfaces) {
        m_wayland->locks.push_back(std::make_unique<Lock>(
            constraints.lock_pointer(surface, wayland->pointer(), nullptr, QtWayland::zwp_pointer_constraints_v1::lifetime_persistent),
            [this](bool on) { give(on); }));
    }
    m_wayland->moves = std::make_unique<Moves>(pointers.get_relative_pointer(wayland->pointer()), [this](qreal dx, qreal dy) {
        if (m_has) {
            Q_EMIT moved(dx, dy);
        }
    });
}

void MouseCapture::release()
{
    if (m_wayland) {
        m_wayland.reset();
    } else if (m_has) {
        m_window->setMouseGrabEnabled(false);
    }
    give(false);
}

void MouseCapture::pointerAt(const QPoint &global)
{
    if (!m_has || m_wayland) {
        return;
    }
    // Back to the middle at each move. At a fractional scale the pointer does
    // not land exactly there, which is no move.
    const QPoint from = middle();
    if (m_warped && (global - from).manhattanLength() <= 2) {
        m_warped = false;
        m_last = global;
        return;
    }
    // The first move can start from where the pointer was before.
    if (!m_fresh) {
        Q_EMIT moved(global.x() - m_last.x(), global.y() - m_last.y());
    }
    m_fresh = false;
    m_last = global;
    m_warped = true;
    QCursor::setPos(from);
}

#include "moc_mousecapture.cpp"
