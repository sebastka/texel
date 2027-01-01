#include "gamemodel.h"

#include <algorithm>

using namespace Qt::StringLiterals;

namespace
{
QStringList strings(const QVariantMap &in, const QString &key)
{
    return in[key].toStringList();
}
}

int GameList::rowCount(const QModelIndex &parent) const
{
    return parent.isValid() ? 0 : int(m_games.size());
}

QHash<int, QByteArray> GameList::roleNames() const
{
    return {{Id, "gameId"},          {Title, "title"},     {Console, "system"},      {Serial, "serial"},   {About, "about"},
            {Year, "year"},          {Genre, "genre"},     {Developer, "developer"}, {Publisher, "publisher"}, {Region, "region"},
            {Languages, "languages"}, {Marks, "marks"},     {Numbers, "numbers"},     {Missing, "missing"}, {Dump, "dump"},
            {Here, "here"},          {Error, "error"},     {Cover, "cover"},         {Played, "played"}};
}

QVariant GameList::data(const QModelIndex &index, int role) const
{
    if (!checkIndex(index, CheckIndexOption::IndexIsValid)) {
        return {};
    }
    const QVariantMap &g = m_games[index.row()];
    const auto details = [&g](const QString &key) {
        return strings(g[u"details"_s].toMap(), key).join(u", "_s);
    };
    switch (role) {
    case Id:
        return g[u"id"_s];
    case Title:
    case Qt::DisplayRole:
        return g[u"title"_s];
    case Console:
        return g[u"console"_s];
    case Serial:
        return g[u"serial"_s].toString();
    case About:
        return g[u"about"_s].toString();
    case Year:
        return values(index.row(), u"year"_s).value(0);
    case Genre:
        return details(u"genres"_s);
    case Developer:
        return values(index.row(), u"developer"_s).join(u", "_s);
    case Publisher:
        return details(u"publishers"_s);
    case Region:
        return strings(g, u"regions"_s).join(u", "_s);
    case Languages:
        return strings(g, u"languages"_s);
    case Marks:
        return g[u"marks"_s].toList();
    case Numbers:
        return g[u"numbers"_s].toList();
    case Missing:
        return g[u"missing"_s].toList();
    case Dump:
        return g[u"dump"_s];
    case Here:
        return g[u"here"_s];
    case Error:
        return g[u"error"_s].toString();
    case Played:
        return g[u"played"_s].toDouble();
    case Cover:
        return cover(g[u"id"_s].toString());
    default:
        return {};
    }
}

QStringList GameList::values(int row, const QString &filter) const
{
    const QVariantMap &g = m_games[row];
    const QVariantMap details = g[u"details"_s].toMap();
    if (filter == "year"_L1) {
        const QString date = details[u"releaseDate"_s].toString();
        return date.isEmpty() ? QStringList() : QStringList(date.left(4));
    }
    if (filter == "region"_L1) {
        return strings(g, u"regions"_s);
    }
    if (filter == "dump"_L1) {
        return {g[u"dump"_s].toString()};
    }
    // Net Yaroze games have an author instead, known from their file's name.
    if (filter == "developer"_L1 && !g[u"author"_s].toString().isEmpty()) {
        return {g[u"author"_s].toString()};
    }
    // "genre" → "genres"
    return strings(details, filter + u's');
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
    m_asked.clear();
    // The same games: only what is known of them may have changed, and the
    // list stays where it is.
    const bool same = std::ranges::equal(games, m_games, [](const QVariant &a, const QVariantMap &b) {
        return a.toMap()[u"id"_s] == b[u"id"_s];
    });
    if (same) {
        for (const QVariant &g : games) {
            setGame(g.toMap());
        }
        return;
    }
    beginResetModel();
    m_games.clear();
    m_games.reserve(games.size());
    for (const QVariant &g : games) {
        m_games.append(g.toMap());
    }
    endResetModel();
}

void GameList::setGame(const QVariantMap &game)
{
    const auto g = std::ranges::find_if(m_games, [&](const QVariantMap &g) {
        return g[u"id"_s] == game[u"id"_s];
    });
    if (g != m_games.end() && *g != game) {
        *g = game;
        const QModelIndex i = index(int(g - m_games.begin()));
        Q_EMIT dataChanged(i, i);
    }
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
    , m_console(u"ps1"_s)
    , m_order(u"title"_s)
{
    connect(&m_list, &GameList::coverWanted, this, &GameModel::coverWanted);
    connect(this, &GameModel::modelReset, this, &GameModel::countChanged);
    connect(this, &GameModel::rowsInserted, this, &GameModel::countChanged);
    connect(this, &GameModel::rowsRemoved, this, &GameModel::countChanged);
    // (A cover found changes no order, nor what passes.)
    setSortRole(GameList::Title);
    setFilterRole(GameList::Title);
    setSourceModel(&m_list);
    sort(0);
}

void GameModel::set(const QVariantList &games)
{
    const bool first = total() == 0;
    m_list.set(games);
    // The console there are games of.
    if (first && total() > 0 && countOf(m_console) == 0) {
        const auto one = std::ranges::find_if(m_consoles, [this](const QString &c) {
            return countOf(c) > 0;
        });
        if (one != m_consoles.cend()) {
            setConsole(*one);
        }
    }
    Q_EMIT totalChanged();
    Q_EMIT gamesChanged();
}

void GameModel::setGame(const QVariantMap &game)
{
    m_list.setGame(game);
    Q_EMIT gamesChanged();
}

int GameModel::countOf(const QString &console) const
{
    int n = 0;
    for (int row = 0; row < m_list.rowCount(); ++row) {
        const QVariantMap &g = m_list.game(row);
        n += g[u"console"_s] == console && !g[u"netYaroze"_s].toBool();
    }
    return n;
}

int GameModel::countOfNetYaroze() const
{
    int n = 0;
    for (int row = 0; row < m_list.rowCount(); ++row) {
        n += m_list.game(row)[u"netYaroze"_s].toBool();
    }
    return n;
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
        m_netYaroze = false;
        refilter();
        Q_EMIT consoleChanged();
    }
}

void GameModel::setNetYaroze(bool shown)
{
    if (m_netYaroze != shown) {
        m_netYaroze = shown;
        refilter();
    }
}

void GameModel::setOrder(const QString &order)
{
    if (m_order != order) {
        m_order = order;
        m_descending = false;
        invalidate();
        Q_EMIT orderChanged();
    }
}

void GameModel::setDescending(bool descending)
{
    if (m_descending != descending) {
        m_descending = descending;
        invalidate();
        Q_EMIT orderChanged();
    }
}

void GameModel::filter(const QString &key, const QVariant &value)
{
    QVariantMap &filters = m_filters[tab()];
    if (value.isValid()) {
        filters[key] = value.toString();
    } else {
        filters.remove(key);
    }
    refilter();
}

void GameModel::clearFilters()
{
    m_filters[tab()].clear();
    refilter();
}

QVariantList GameModel::choices(const QString &key) const
{
    QMap<QString, int> counts;
    for (int row = 0; row < m_list.rowCount(); ++row) {
        if (!passes(row, key)) {
            continue;
        }
        QStringList values = m_list.values(row, key);
        values.removeDuplicates();
        if (values.isEmpty()) {
            values.append(QString());
        }
        for (const QString &v : std::as_const(values)) {
            ++counts[v];
        }
    }
    // One chosen that no game has any more stays listed.
    if (const QVariantMap f = filters(); f.contains(key)) {
        counts[f[key].toString()] += 0;
    }
    QVariantList out;
    const auto add = [&](const QString &v) {
        out.append(QVariantMap{{u"value"_s, v}, {u"count"_s, counts[v]}});
    };
    QStringList values = counts.keys();
    const bool unknown = values.removeAll(QString()) > 0;
    values.sort(Qt::CaseInsensitive);
    // The newest years first.
    if (key == "year"_L1) {
        std::ranges::reverse(values);
    }
    std::ranges::for_each(values, add);
    if (unknown) {
        add(QString());
    }
    return out;
}

bool GameModel::passes(int row, const QString &but) const
{
    const QVariantMap &g = m_list.game(row);
    if (g[u"console"_s] != m_console || g[u"netYaroze"_s].toBool() != m_netYaroze) {
        return false;
    }
    const QVariantMap wanted = filters();
    for (const auto &[key, value] : wanted.asKeyValueRange()) {
        if (key == but) {
            continue;
        }
        const QStringList values = m_list.values(row, key);
        if (value.toString().isEmpty() ? !values.isEmpty() : !values.contains(value.toString())) {
            return false;
        }
    }
    // Every word, in any order: "gear metal".
    const auto words = QStringView(m_text).split(u' ', Qt::SkipEmptyParts);
    if (words.isEmpty()) {
        return true;
    }
    QStringList known{g[u"title"_s].toString(), g[u"serial"_s].toString()};
    known += strings(g, u"tags"_s);
    for (const QString &key : {u"genre"_s, u"developer"_s, u"publisher"_s, u"year"_s}) {
        known += m_list.values(row, key);
    }
    const QString all = known.join(u'\n');
    return std::ranges::all_of(words, [&](QStringView w) {
        return all.contains(w, Qt::CaseInsensitive);
    });
}

bool GameModel::filterAcceptsRow(int row, const QModelIndex &) const
{
    return passes(row, {});
}

bool GameModel::lessThan(const QModelIndex &a, const QModelIndex &b) const
{
    // As the library gives them: by title.
    const bool title = a.row() < b.row();
    if (m_order == "title"_L1) {
        return m_descending ? !title : title;
    }
    if (m_order == "played"_L1) {
        // The last first.
        const double x = m_list.data(a, GameList::Played).toDouble();
        const double y = m_list.data(b, GameList::Played).toDouble();
        return x == y ? title : (x > y) != m_descending;
    }
    const auto value = [this](const QModelIndex &i) {
        if (m_order == "year"_L1) {
            return m_list.game(i.row())[u"details"_s].toMap()[u"releaseDate"_s].toString();
        }
        return m_list.values(i.row(), m_order).value(0);
    };
    const QString x = value(a);
    const QString y = value(b);
    // Those without one come last, whichever way.
    if (x.isEmpty() != y.isEmpty()) {
        return y.isEmpty();
    }
    const int c = x.compare(y, Qt::CaseInsensitive);
    return c == 0 ? title : (c < 0) != m_descending;
}

#include "moc_gamemodel.cpp"
