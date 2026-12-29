// The library's games, filtered and sorted for the grid.
#pragma once

#include <QAbstractListModel>
#include <QHash>
#include <QSet>
#include <QSortFilterProxyModel>
#include <QUrl>
#include <QVariantList>
#include <qqmlregistration.h>

class GameList : public QAbstractListModel
{
    Q_OBJECT
public:
    enum Role { Id = Qt::UserRole + 1, Title, Console, Tags, Error, Cover, Played, Sort };
    using QAbstractListModel::QAbstractListModel;

    int rowCount(const QModelIndex &parent = {}) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    void set(const QVariantList &games);
    void setCover(const QString &id, const QString &path);
    QUrl cover(const QString &id) const;

Q_SIGNALS:
    void coverWanted(const QString &id) const;

private:
    QList<QVariantMap> m_games;
    QHash<QString, QString> m_covers;
    /// Those asked for since the last look through the library.
    mutable QSet<QString> m_asked;
};

class GameModel : public QSortFilterProxyModel
{
    Q_OBJECT
    QML_ELEMENT
    QML_UNCREATABLE("Backend.games")
    Q_PROPERTY(QString text MEMBER m_text WRITE setText NOTIFY filterChanged)
    /// "ps1", "ps2"; empty: both.
    Q_PROPERTY(QString console MEMBER m_console WRITE setConsole NOTIFY filterChanged)
    /// The last played first.
    Q_PROPERTY(bool recent MEMBER m_recent WRITE setRecent NOTIFY filterChanged)
    /// Games in the library, whatever the filter.
    Q_PROPERTY(int total READ total NOTIFY totalChanged)
    Q_PROPERTY(int count READ count NOTIFY countChanged)

public:
    explicit GameModel(QObject *parent = nullptr);

    void setText(const QString &text);
    void setConsole(const QString &console);
    void setRecent(bool recent);
    int total() const { return m_list.rowCount(); }
    int count() const { return rowCount(); }
    /// A game's cover; empty, and `coverWanted`, when it is not here yet.
    Q_INVOKABLE QUrl coverOf(const QString &id) const { return m_list.cover(id); }

    void set(const QVariantList &games);
    void setCover(const QString &id, const QString &path) { m_list.setCover(id, path); }

Q_SIGNALS:
    void filterChanged();
    void totalChanged();
    void countChanged();
    void coverWanted(const QString &id);

protected:
    bool filterAcceptsRow(int row, const QModelIndex &parent) const override;
    bool lessThan(const QModelIndex &a, const QModelIndex &b) const override;

private:
    void refilter();

    GameList m_list;
    QString m_text;
    QString m_console;
    bool m_recent = false;
};
