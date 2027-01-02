#include "backend.h"

#include <KFormat>
#include <KLocalizedString>

#include <QBuffer>
#include <QClipboard>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QGuiApplication>
#include <QImage>
#include <QJSEngine>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLocale>
#include <QLoggingCategory>
#include <QPointer>
#include <QStandardPaths>
#include <QTemporaryDir>

#include <texel.h>

using namespace Qt::StringLiterals;

Q_LOGGING_CATEGORY(BACKEND, "texel.backend", QtInfoMsg)

namespace
{
QPointer<Backend> s_self;

/// Values as JSON knows them: what a QML function was given arrives as a
/// script's own value inside the map, which JSON would write as null.
/// (In the script's thread only.)
QVariant plain(const QVariant &value)
{
    if (value.metaType() == QMetaType::fromType<QJSValue>()) {
        return plain(value.value<QJSValue>().toVariant());
    }
    if (value.metaType() == QMetaType::fromType<QVariantMap>()) {
        QVariantMap map = value.toMap();
        for (QVariant &v : map) {
            v = plain(v);
        }
        return map;
    }
    if (value.metaType() == QMetaType::fromType<QVariantList>()) {
        QVariantList list = value.toList();
        for (QVariant &v : list) {
            v = plain(v);
        }
        return list;
    }
    return value;
}
}

Backend::Backend()
    : m_games(this)
{
    s_self = this;
    m_asking.setMaxThreadCount(1);
    char *error = nullptr;
    m_app = texel_open(&Backend::heard, this, &error);
    if (!m_app) {
        m_failure = QString::fromUtf8(error);
        texel_free(error);
        return;
    }
    m_consoles = answer(u"consoles"_s, {})[u"ok"_s].toList();
    QStringList ids;
    for (const QVariant &c : std::as_const(m_consoles)) {
        ids.append(c.toMap()[u"id"_s].toString());
    }
    m_games.setConsoles(ids);
    // Each game's cover is looked for once it is seen.
    connect(&m_games, &GameModel::coverWanted, this, [this](const QString &id) {
        answer(u"cover"_s, {{u"id"_s, id}});
    });
    call(u"rescan"_s);
}

Backend::~Backend()
{
    m_asking.clear();
    m_asking.waitForDone();
    texel_close(m_app);
}

Backend *Backend::self()
{
    return s_self;
}

QVariantMap Backend::answer(const QString &name, const QVariantMap &arguments) const
{
    if (!m_app) {
        return {{u"error"_s, m_failure}};
    }
    QVariantMap request = arguments;
    request[u"call"_s] = name;
    const QByteArray json = QJsonDocument(QJsonObject::fromVariantMap(request)).toJson(QJsonDocument::Compact);
    char *text = texel_call(m_app, json.constData());
    const QVariantMap answer = QJsonDocument::fromJson(text).object().toVariantMap();
    texel_free(text);
    return answer;
}

QVariant Backend::call(const QString &name, const QVariantMap &arguments)
{
    const QVariantMap a = answer(name, plain(arguments).toMap());
    if (a.contains(u"error"_s)) {
        Q_EMIT problem(a[u"error"_s].toString());
        return {};
    }
    return a[u"ok"_s];
}

void Backend::ask(const QString &name, const QVariantMap &arguments, const QJSValue &done)
{
    // (`done` stays here: even a copy of it, made or dropped in another
    // thread, breaks the script's memory.)
    const quint64 id = ++m_asked;
    m_done.insert(id, done);
    m_asking.start([this, name, given = plain(arguments).toMap(), id] {
        const QVariantMap a = answer(name, given);
        // Back to this thread, where JavaScript runs.
        QMetaObject::invokeMethod(this, [this, a, id] {
            const QJSValue done = m_done.take(id);
            if (done.isCallable()) {
                QJSEngine *engine = qjsEngine(this);
                done.call({engine->toScriptValue(a[u"ok"_s]), engine->toScriptValue(a[u"error"_s])});
            }
        });
    });
}

void Backend::heard(void *self, const char *json)
{
    // From any of the library's threads.
    auto *backend = static_cast<Backend *>(self);
    const QVariantMap event = QJsonDocument::fromJson(json).object().toVariantMap();
    QMetaObject::invokeMethod(backend, [backend, event] {
        backend->handle(event);
    }, Qt::QueuedConnection);
}

void Backend::handle(const QVariantMap &data)
{
    const QString name = data[u"event"_s].toString();
    qCDebug(BACKEND) << name << data;
    if (name == "library"_L1) {
        refreshGames();
    } else if (name == "scanning"_L1) {
        m_scanning = data[u"on"_s].toBool();
        m_reading = data;
        Q_EMIT scanningChanged();
    } else if (name == "recorded"_L1) {
        m_recorded = data[u"on"_s].toBool();
        Q_EMIT recordedChanged();
    } else if (name == "room"_L1 || name == "roomEnded"_L1) {
        m_room = answer(u"room"_s, {})[u"ok"_s].toMap();
        Q_EMIT roomChanged();
    } else if (name == "cover"_L1) {
        m_games.setCover(data[u"id"_s].toString(), data[u"path"_s].toString());
    } else if (name == "game"_L1) {
        const QString id = data[u"id"_s].toString();
        m_games.setGame(answer(u"entry"_s, {{u"id"_s, id}})[u"ok"_s].toMap());
    } else if (name == "checking"_L1) {
        m_checking = data[u"now"_s].toMap();
        Q_EMIT checkingChanged();
    } else if (name == "problem"_L1) {
        Q_EMIT problem(data[u"text"_s].toString());
    }
    Q_EMIT event(name, data);
}

void Backend::refreshGames()
{
    m_games.set(answer(u"games"_s, {})[u"ok"_s].toList());
}

QString Backend::icon(const QString &rgba) const
{
    const QByteArray pixels = QByteArray::fromBase64(rgba.toLatin1());
    if (pixels.size() != 16 * 16 * 4) {
        return {};
    }
    const QImage image(reinterpret_cast<const uchar *>(pixels.constData()), 16, 16, QImage::Format_RGBA8888);
    QByteArray png;
    QBuffer buffer(&png);
    buffer.open(QIODevice::WriteOnly);
    image.save(&buffer, "PNG");
    return "data:image/png;base64,"_L1 + QString::fromLatin1(png.toBase64());
}

QString Backend::temporary(const QString &name) const
{
    static const QTemporaryDir dir;
    return dir.filePath(name);
}

QString Backend::cardFile(const QUrl &url) const
{
    QImage image(url.toLocalFile());
    if (image.isNull()) {
        return url.toLocalFile();
    }
    // (What is transparent is paper, and the reader's light red.)
    image = image.convertToFormat(QImage::Format_ARGB32);
    const QString to = temporary(u"card.pgm"_s);
    QFile file(to);
    if (!file.open(QIODevice::WriteOnly)) {
        return url.toLocalFile();
    }
    file.write("P5 " + QByteArray::number(image.width()) + ' ' + QByteArray::number(image.height()) + " 255\n");
    for (int y = 0; y < image.height(); ++y) {
        const auto *from = reinterpret_cast<const QRgb *>(image.constScanLine(y));
        QByteArray row(image.width(), Qt::Uninitialized);
        for (int x = 0; x < image.width(); ++x) {
            row[x] = char(255 - qAlpha(from[x]) * (255 - qRed(from[x])) / 255);
        }
        file.write(row);
    }
    return to;
}

QString Backend::slot(int slot) const
{
    // The server's come after those here.
    return slot > 100 ? i18nc("a save state's", "Server slot %1", slot - 100) : i18nc("a save state's", "Slot %1", slot);
}

void Backend::copy(const QString &text) const
{
    QGuiApplication::clipboard()->setText(text);
}

QString Backend::date(double seconds) const
{
    return KFormat().formatRelativeDateTime(QDateTime::fromSecsSinceEpoch(qint64(seconds)), QLocale::ShortFormat);
}

QString Backend::day(const QString &iso) const
{
    const QDate d = QDate::fromString(iso, Qt::ISODate);
    return d.isValid() ? QLocale().toString(d, QLocale::ShortFormat) : iso;
}

QString Backend::size(double bytes) const
{
    return KFormat().formatByteSize(bytes);
}

#include "moc_backend.cpp"
