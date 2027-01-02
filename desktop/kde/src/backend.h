// The emulators' library for the QML pages: requests and events (see
// texel.h) as JavaScript objects.
#pragma once

#include <QHash>
#include <QJSValue>
#include <QObject>
#include <QThreadPool>
#include <QUrl>
#include <QVariantMap>
#include <qqmlregistration.h>

#include "gamemodel.h"

struct texel_app;

class Backend : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON
    Q_PROPERTY(GameModel *games READ games CONSTANT)
    /// Those played: {id, name, cartridge, colours}.
    Q_PROPERTY(QVariantList consoles READ consoles CONSTANT)
    /// The library's directories are being looked through.
    Q_PROPERTY(bool scanning READ scanning NOTIFY scanningChanged)
    /// Discs read for the first time meanwhile: {read, all}.
    Q_PROPERTY(QVariantMap reading READ reading NOTIFY scanningChanged)
    /// How games run is told to the server's administrator.
    Q_PROPERTY(bool recorded READ recorded NOTIFY recordedChanged)
    /// The room this is in; empty when in none.
    Q_PROPERTY(QVariantMap room READ room NOTIFY roomChanged)
    /// The dumps being checked: {id, done, total, left}; empty: none.
    Q_PROPERTY(QVariantMap checking READ checking NOTIFY checkingChanged)
    /// Why the application cannot work at all; empty when it does.
    Q_PROPERTY(QString failure READ failure CONSTANT)

public:
    Backend();
    ~Backend() override;
    /// The one QML made.
    static Backend *self();

    GameModel *games() { return &m_games; }
    QVariantList consoles() const { return m_consoles; }
    bool scanning() const { return m_scanning; }
    QVariantMap reading() const { return m_reading; }
    bool recorded() const { return m_recorded; }
    QVariantMap room() const { return m_room; }
    QVariantMap checking() const { return m_checking; }
    QString failure() const { return m_failure; }
    texel_app *app() const { return m_app; }

    /// What a request answers; undefined, and `problem`, when it fails.
    Q_INVOKABLE QVariant call(const QString &name, const QVariantMap &arguments = {});
    /// The same without waiting: `done(answer, error)`.
    Q_INVOKABLE void ask(const QString &name, const QVariantMap &arguments, const QJSValue &done);

    /// Reads the games again (when they were played).
    Q_INVOKABLE void refreshGames();

    Q_INVOKABLE QString path(const QUrl &url) const { return url.toLocalFile(); }
    Q_INVOKABLE QUrl url(const QString &path) const { return path.isEmpty() ? QUrl() : QUrl::fromLocalFile(path); }
    /// A PlayStation save's icon (16×16 RGBA, base64), for an Image.
    Q_INVOKABLE QString icon(const QString &rgba) const;
    /// A file of the application's for this run only.
    /// A file of cards with dot codes, for "dotCodes": a picture as a .pgm.
    Q_INVOKABLE QString cardFile(const QUrl &url) const;
    Q_INVOKABLE QString temporary(const QString &name) const;
    /// A slot for a save state, in words.
    Q_INVOKABLE QString slot(int slot) const;
    /// To the clipboard.
    Q_INVOKABLE void copy(const QString &text) const;
    Q_INVOKABLE QString date(double seconds) const;
    /// A day ("1997-12-23"), as people here write it.
    Q_INVOKABLE QString day(const QString &iso) const;
    Q_INVOKABLE QString size(double bytes) const;

Q_SIGNALS:
    void event(const QString &name, const QVariantMap &data);
    void problem(const QString &text);
    void scanningChanged();
    void recordedChanged();
    void roomChanged();
    void checkingChanged();

private:
    static void heard(void *self, const char *json);
    void handle(const QVariantMap &event);
    QVariantMap answer(const QString &name, const QVariantMap &arguments) const;

    texel_app *m_app = nullptr;
    QString m_failure;
    GameModel m_games;
    QVariantList m_consoles;
    bool m_scanning = false;
    QVariantMap m_reading;
    bool m_recorded = false;
    QVariantMap m_room;
    QVariantMap m_checking;
    /// Those waiting for an answer, by number.
    QHash<quint64, QJSValue> m_done;
    quint64 m_asked = 0;
    /// One at a time, in order.
    QThreadPool m_asking;
};
