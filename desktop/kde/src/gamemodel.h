// The library's games, filtered and sorted for the list.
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
    enum Role {
        Id = Qt::UserRole + 1,
        Title,
        Console,
        Serial,
        About,
        Year,
        Genre,
        Developer,
        Publisher,
        Region,
        Languages,
        Marks,
        Numbers,
        Missing,
        Dump,
        Here,
        Error,
        Cover,
        Played,
    };
    using QAbstractListModel::QAbstractListModel;

    int rowCount(const QModelIndex &parent = {}) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    void set(const QVariantList &games);
    /// The same game, more of it known.
    void setGame(const QVariantMap &game);
    void setCover(const QString &id, const QString &path);
    QUrl cover(const QString &id) const;
    const QVariantMap &game(int row) const { return m_games[row]; }
    /// Its values for a filter ("genre"...); none: unknown.
    QStringList values(int row, const QString &filter) const;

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
    /// The console shown, on every page with its tab: "ps1", "ps2",
    /// "gb"... (`Backend::consoles`).
    Q_PROPERTY(QString console MEMBER m_console WRITE setConsole NOTIFY consoleChanged)
    /// What the console's games must have: "year", "genre", "developer",
    /// "publisher", "region", "dump" → a value (empty: unknown).
    Q_PROPERTY(QVariantMap filters READ filters NOTIFY filterChanged)
    /// The PlayStation's games by hobbyists (Net Yaroze) are shown, not the
    /// others: a tab under the PlayStation's.
    Q_PROPERTY(bool netYaroze MEMBER m_netYaroze WRITE setNetYaroze NOTIFY filterChanged)
    /// "title", "year", "genre", "developer", "region", "dump", "played".
    Q_PROPERTY(QString order MEMBER m_order WRITE setOrder NOTIFY orderChanged)
    Q_PROPERTY(bool descending MEMBER m_descending WRITE setDescending NOTIFY orderChanged)
    /// Games in the library, whatever the filter.
    Q_PROPERTY(int total READ total NOTIFY totalChanged)
    Q_PROPERTY(int count READ count NOTIFY countChanged)

public:
    explicit GameModel(QObject *parent = nullptr);

    void setText(const QString &text);
    void setConsole(const QString &console);
    void setNetYaroze(bool shown);
    void setOrder(const QString &order);
    void setDescending(bool descending);
    QVariantMap filters() const { return m_filters[tab()]; }
    int total() const { return m_list.rowCount(); }
    int count() const { return rowCount(); }
    /// A console's games, but for those of the Net Yaroze.
    Q_INVOKABLE int countOf(const QString &console) const;
    Q_INVOKABLE int countOfNetYaroze() const;
    /// Has the games a value for a filter; undefined: any.
    Q_INVOKABLE void filter(const QString &key, const QVariant &value);
    Q_INVOKABLE void clearFilters();
    /// A filter's values among the games the others let through:
    /// {value, count}, in order.
    Q_INVOKABLE QVariantList choices(const QString &key) const;
    /// A game's cover; empty, and `coverWanted`, when it is not here yet.
    Q_INVOKABLE QUrl coverOf(const QString &id) const { return m_list.cover(id); }

    /// Their ids, in the order of the tabs.
    void setConsoles(const QStringList &consoles) { m_consoles = consoles; }
    void set(const QVariantList &games);
    void setGame(const QVariantMap &game);
    void setCover(const QString &id, const QString &path) { m_list.setCover(id, path); }

Q_SIGNALS:
    void filterChanged();
    void consoleChanged();
    void orderChanged();
    void totalChanged();
    void countChanged();
    void coverWanted(const QString &id);
    /// The games, or what is known of them.
    void gamesChanged();

protected:
    bool filterAcceptsRow(int row, const QModelIndex &parent) const override;
    bool lessThan(const QModelIndex &a, const QModelIndex &b) const override;

private:
    void refilter();
    /// `but`: a filter not applied.
    bool passes(int row, const QString &but) const;

    GameList m_list;
    QString m_text;
    QString m_console;
    QStringList m_consoles;
    bool m_netYaroze = false;
    QString tab() const { return m_netYaroze ? QStringLiteral("yaroze") : m_console; }
    /// By tab.
    QHash<QString, QVariantMap> m_filters;
    QString m_order;
    bool m_descending = false;
};
