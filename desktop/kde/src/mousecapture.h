// The mouse given to the game: kept in its window and hidden, its moves told.
// Wayland has protocols for it, which Qt does not offer; on X11, the pointer
// is put back in the middle after each move.
#pragma once

#include <QObject>
#include <QPointer>
#include <QWindow>

#include <memory>

class MouseCapture : public QObject
{
    Q_OBJECT

public:
    explicit MouseCapture(QWindow *window);
    ~MouseCapture() override;

    /// Asks for the mouse; the system gives it once it is over the window,
    /// and takes it back while another window is in front.
    void ask();
    void release();
    /// The game has the mouse now.
    bool has() const { return m_has; }
    /// X11's pointer moved, while the game has it.
    void pointerAt(const QPoint &global);

Q_SIGNALS:
    void changed();
    void moved(qreal dx, qreal dy);

private:
    struct Wayland;

    void give(bool on);
    QPoint middle() const;

    QWindow *const m_window;
    std::unique_ptr<Wayland> m_wayland;
    bool m_has = false;
    /// (X11) Where the pointer was, whether it was sent to the middle since,
    /// and whether it was only just taken.
    QPoint m_last;
    bool m_fresh = false;
    bool m_warped = false;
};
