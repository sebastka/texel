// The window a game's picture is drawn in, by the emulators themselves: a
// child of the player's window (QML's WindowContainer).
#pragma once

#include <QTimer>
#include <QWindow>
#include <qqmlregistration.h>

class GameView : public QWindow
{
    Q_OBJECT
    QML_ELEMENT
    /// Keys go to the game (and those below to the player).
    Q_PROPERTY(bool playing READ playing WRITE setPlaying NOTIFY playingChanged)

public:
    explicit GameView(QWindow *parent = nullptr);
    ~GameView() override;

    bool playing() const { return m_playing; }
    void setPlaying(bool on);

Q_SIGNALS:
    void playingChanged();
    void menuWanted();
    void fullScreenWanted();
    void saveWanted();
    void loadWanted();
    /// Held: faster.
    void fastWanted(bool on);

protected:
    bool event(QEvent *e) override;
    bool eventFilter(QObject *watched, QEvent *e) override;
    void resizeEvent(QResizeEvent *) override;
    void exposeEvent(QExposeEvent *) override;
    void mouseMoveEvent(QMouseEvent *) override;
    void mouseDoubleClickEvent(QMouseEvent *) override;

private:
    /// Gives the picture's place to the emulators, if there is one.
    void give();
    /// Takes it back, before it goes.
    void takeBack();
    bool key(QKeyEvent *e);
    QSize pixels() const;

    bool m_shown = false;
    bool m_playing = false;
    QTimer m_pointer;
};
