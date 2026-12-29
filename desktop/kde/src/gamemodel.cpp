#include "gamemodel.h"

#include <algorithm>

using namespace Qt::StringLiterals;

int GameList::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : int(m_games.size());
}

QHash<int, QByteArray> GameList::roleNames() const
{
    return {{Id, "gameId"}, {Title, "title"}, {Console, "system"}, {Tags, "tags"}, {Error, "error"}, {Cover, "cover"}, {Played, "played"}};
}

QVariant GameList::data(const QModelIndex &index, int role) const
{
    if (!checkIndex(index, CheckIndexOption::IndexIsValid)) {
        return {};
    }
    const QVariantMap &g = m_games[index.row()];
    switch (role) {
    case Id:
        return g[u"id"_s];
    case Title:
    case Qt::DisplayRole:
        return g[u"title"_s];
    case Console:
        return g[u"console"_s];
    case Tags:
        return g[u"tags"_s].toStringList().join(u" · "_s);
    case Error:
        return g[u"error"_s].toString();
    case Played:
        return g[u"played"_s].toDouble();
    case Sort:
        return g[u"sort"_s];
    case Cover:
        return cover(g[u"id"_s].toString());
    default:
        return {};
    }
}

QUrl GameList::cover(const QString &id) const
{
    if (const auto c = m_covers.constFind(id); c != m_covers.cend()) {
        return QUrl::fromLocalFile(*c);
    }
    if (!m_asked.contains(id)) {
        m_asked.insert(id);
        Q_EMIT coverWanted(id);
    }
    return {};
}

void GameList::set(const QVariantList &games)
{
    beginResetModel();
    m_games.clear();
    m_games.reserve(games.size());
    for (const QVariant &g : games) {
        m_games.append(g.toMap());
    }
    m_asked.clear();
    endResetModel();
}

void GameList::setCover(const QString &id, const QString &path)
{
    m_covers[id] = path;
    for (int i = 0; i < m_games.size(); ++i) {
        if (m_games[i][u"id"_s] == id) {
            Q_EMIT dataChanged(index(i), index(i), {Cover});
        }
    }
}

GameModel::GameModel(QObject *parent)
    : QSortFilterProxyModel(parent)
{
    connect(&m_list, &GameList::coverWanted, this, &GameModel::coverWanted);
    connect(this, &GameModel::modelReset, this, &GameModel::countChanged);
    connect(this, &GameModel::rowsInserted, this, &GameModel::countChanged);
    connect(this, &GameModel::rowsRemoved, this, &GameModel::countChanged);
    setSourceModel(&m_list);
    // (A cover found changes no order.)
    setSortRole(GameList::Sort);
    sort(0);
}

void GameModel::set(const QVariantList &games)
{
    m_list.set(games);
    Q_EMIT totalChanged();
}

void GameModel::refilter()
{
    beginFilterChange();
    endFilterChange();
    Q_EMIT filterChanged();
}

void GameModel::setText(const QString &text)
{
    if (m_text != text) {
        m_text = text;
        refilter();
    }
}

void GameModel::setConsole(const QString &console)
{
    if (m_console != console) {
        m_console = console;
        refilter();
    }
}

void GameModel::setRecent(bool recent)
{
    if (m_recent != recent) {
        m_recent = recent;
        invalidate();
        Q_EMIT filterChanged();
    }
}

bool GameModel::filterAcceptsRow(int row, const QModelIndex &) const
{
    const QModelIndex i = m_list.index(row);
    if (!m_console.isEmpty() && m_list.data(i, GameList::Console) != m_console) {
        return false;
    }
    // Every word, in any order: "gear metal".
    const QString title = m_list.data(i, GameList::Title).toString();
    const auto words = QStringView(m_text).split(u' ', Qt::SkipEmptyParts);
    return std::ranges::all_of(words, [&](QStringView w) {
        return title.contains(w, Qt::CaseInsensitive);
    });
}

bool GameModel::lessThan(const QModelIndex &a, const QModelIndex &b) const
{
    if (m_recent) {
        const double x = m_list.data(a, GameList::Played).toDouble();
        const double y = m_list.data(b, GameList::Played).toDouble();
        if (x != y) {
            return x > y;
        }
    }
    // As the library gives them: by title.
    return a.row() < b.row();
}

#include "moc_gamemodel.cpp"
