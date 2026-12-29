// Controllers in the application's windows: what is done with them moves
// the keyboard's focus, and presses what has it. (In a game, the emulators
// read them.)
#pragma once

#include <QObject>
#include <QPointer>
#include <QQuickItem>
#include <qqmlregistration.h>

class QQuickWindow;

class PadNavigator : public QObject
{
    Q_OBJECT
    QML_NAMED_ELEMENT(Pad)
    QML_SINGLETON
    /// Off while a page reads the controllers itself.
    Q_PROPERTY(bool enabled MEMBER m_enabled NOTIFY enabledChanged)
    /// Where to start when nothing has the focus.
    Q_PROPERTY(QQuickItem *page MEMBER m_page NOTIFY pageChanged)

public:
    using QObject::QObject;

    /// "up", "accept"...: as the emulators' library tells them.
    Q_INVOKABLE void move(const QString &move);
    /// The first thing to choose in there has the focus, if there is one.
    Q_INVOKABLE bool enter(QQuickItem *place);

Q_SIGNALS:
    void enabledChanged();
    void pageChanged();
    /// The game's menu is wanted, or no longer.
    void menu();
    /// Nothing open to close: the page before.
    void back();
    /// Another page or tab: the one before (-1), after (1).
    void turn(int by);

private:
    void go(QQuickWindow *window, Qt::Key key);
    void accept(QQuickWindow *window);
    /// The first of the page's, or of the window's when it has none.
    void start(QQuickWindow *window);

    bool m_enabled = true;
    QPointer<QQuickItem> m_page;
};
