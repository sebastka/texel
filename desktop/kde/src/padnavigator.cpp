#include "padnavigator.h"

#include <QGuiApplication>
#include <QKeyEvent>
#include <QList>
#include <QQuickWindow>

#include <algorithm>
#include <limits>

using namespace Qt::StringLiterals;

namespace
{
/// Whether the window took the key.
bool press(QWindow *window, Qt::Key key)
{
    const QString text = key == Qt::Key_Space ? u" "_s : key == Qt::Key_Return ? u"\r"_s : QString();
    QKeyEvent down(QEvent::KeyPress, key, Qt::NoModifier, text);
    down.ignore();
    QCoreApplication::sendEvent(window, &down);
    // (It may be gone: a button that closes it.)
    if (const QPointer<QWindow> still = QGuiApplication::focusWindow()) {
        QKeyEvent up(QEvent::KeyRelease, key, Qt::NoModifier, text);
        QCoreApplication::sendEvent(still, &up);
    }
    return down.isAccepted();
}

/// The item itself, or what it is in, of a kind.
QQuickItem *within(QQuickItem *item, const char *kind)
{
    while (item && !item->inherits(kind)) {
        item = item->parentItem();
    }
    return item;
}

QRectF place(const QQuickItem *item)
{
    return item->mapRectToScene({0, 0, item->width(), item->height()});
}

/// A list dropped down has the arrows.
bool listOpen(const QQuickItem *in)
{
    const auto items = in->childItems();
    return std::ranges::any_of(items, [](const QQuickItem *i) {
        if (!i->isVisible()) {
            return false;
        }
        if (i->inherits("QQuickComboBox")) {
            const auto *popup = i->property("popup").value<QObject *>();
            return popup && popup->property("visible").toBool();
        }
        return listOpen(i);
    });
}

/// Views and pages hold what is chosen: they are not.
bool holds(const QQuickItem *i)
{
    return i->inherits("QQuickFlickable") || i->inherits("QQuickPane") || i->inherits("QQuickScrollView");
}

/// What can have the focus in there, shown or scrolled away.
void collect(const QQuickItem *in, QList<QQuickItem *> &found)
{
    // A view's own content: with what it keeps to use again, out of sight.
    QQuickItem *view = in->parentItem();
    if (view && (!view->inherits("QQuickItemView") || view->property("contentItem").value<QQuickItem *>() != in)) {
        view = nullptr;
    }
    const auto kept = [view](const QQuickItem *i) {
        const QVariant index = view ? i->property("index") : QVariant();
        QQuickItem *there = nullptr;
        return index.isValid() && QMetaObject::invokeMethod(view, "itemAtIndex", Q_RETURN_ARG(QQuickItem *, there), Q_ARG(int, index.toInt()))
            && there != i;
    };
    const auto items = in->childItems();
    for (QQuickItem *i : items) {
        if (!i->isVisible() || !i->isEnabled() || i->opacity() == 0 || kept(i)) {
            continue;
        }
        // (A grid's are not in Tab's way, which goes to the grid.)
        const bool card = i->inherits("QQuickItemDelegate") && within(i, "QQuickGridView");
        if ((i->activeFocusOnTab() || card) && !holds(i) && i->width() > 0 && i->height() > 0) {
            found.append(i);
        }
        const qsizetype before = found.size();
        collect(i, found);
        // A form's row around a control (a slider's) shows nothing when
        // it has the focus: the control has it.
        const QVariant background = i->property("background");
        if (found.size() > before && before > 0 && found[before - 1] == i && background.isValid() && !background.value<QQuickItem *>()) {
            found.removeAt(before - 1);
        }
    }
}

/// Whether it can be seen, but for what the flickable `mine` has scrolled
/// away: moving there scrolls back.
bool reachable(QQuickItem *item, const QQuickItem *mine)
{
    const QPointF centre = place(item).center();
    for (const QQuickItem *p = item->parentItem(); p; p = p->parentItem()) {
        if (p == mine) {
            return true;
        }
        if ((p->clip() || p->inherits("QQuickFlickable")) && !place(p).contains(centre)) {
            return false;
        }
    }
    return QRectF({0, 0}, item->window()->size()).contains(centre);
}

/// The dialog in front, or the whole window.
QQuickItem *scope(const QQuickWindow *window)
{
    for (auto *i = window->activeFocusItem(); i; i = i->parentItem()) {
        if (i->inherits("QQuickPopupItem") && i->parent() && i->parent()->property("modal").toBool()) {
            return i;
        }
    }
    return window->contentItem();
}

/// Scrolls there, within what there is.
void scroll(QQuickItem *f, qreal to)
{
    const qreal top = f->property("originY").toReal() - f->property("topMargin").toReal();
    const qreal end = f->property("originY").toReal() + f->property("contentHeight").toReal() + f->property("bottomMargin").toReal();
    to = std::max(top, std::min(to, end - f->height()));
    if (to != f->property("contentY").toReal()) {
        f->setProperty("contentY", to);
    }
}

/// Scrolls the item into view, with some of what is around it.
void show(QQuickItem *item)
{
    for (auto *f = within(item->parentItem(), "QQuickFlickable"); f; f = within(f->parentItem(), "QQuickFlickable")) {
        const QRectF r = item->mapRectToItem(f, {0, 0, item->width(), item->height()});
        const qreal around = std::min(60.0, std::max(0.0, (f->height() - r.height()) / 2));
        qreal to = f->property("contentY").toReal();
        if (r.top() < around) {
            to += r.top() - around;
        } else if (r.bottom() > f->height() - around) {
            to += r.bottom() - f->height() + around;
        }
        scroll(f, to);
    }
}

void choose(QQuickItem *item)
{
    // A view follows its own current item.
    if (auto *grid = within(item, "QQuickGridView")) {
        if (const QVariant index = item->property("index"); index.isValid()) {
            grid->setProperty("currentIndex", index);
        }
    }
    item->forceActiveFocus(Qt::TabFocusReason);
    show(item);
}

/// The nearest that way: ahead first, then in line.
QQuickItem *nearest(const QList<QQuickItem *> &among, const QQuickItem *from, const QRectF &r, Qt::Key key)
{
    QQuickItem *best = nullptr;
    qreal least = std::numeric_limits<qreal>::max();
    for (QQuickItem *i : among) {
        QRectF o = place(i);
        const bool upright = key == Qt::Key_Up || key == Qt::Key_Down;
        // Tabs are a line across the page, which has one of them open.
        if (const QQuickItem *bar = upright ? within(i, "QQuickTabBar") : nullptr) {
            if (bar->isAncestorOf(from) || bar->property("currentItem").value<QQuickItem *>() != i) {
                continue;
            }
            o = place(bar);
        }
        // One inside the other: neither is beside it.
        if (i == from || i->isAncestorOf(from) || from->isAncestorOf(i)) {
            continue;
        }
        qreal ahead = 0;
        switch (key) {
        case Qt::Key_Up:
            ahead = r.top() - o.bottom();
            break;
        case Qt::Key_Down:
            ahead = o.top() - r.bottom();
            break;
        case Qt::Key_Left:
            ahead = r.left() - o.right();
            break;
        default:
            ahead = o.left() - r.right();
        }
        if (ahead < -4) {
            continue;
        }
        const qreal aside = upright ? std::max({0.0, o.left() - r.right(), r.left() - o.right()})
                                    : std::max({0.0, o.top() - r.bottom(), r.top() - o.bottom()});
        const qreal off = upright ? std::abs(o.center().x() - r.center().x()) : std::abs(o.center().y() - r.center().y());
        qreal far = std::max(0.0, ahead) + (upright ? 0.5 : 3) * aside + off / 10;
        // Above or below, even somewhat further, before what is beside: the
        // list of pages is beside everything.
        if (upright && aside > 0) {
            far += 200;
        }
        if (far < least) {
            least = far;
            best = i;
        }
    }
    return best;
}
}

bool PadNavigator::enter(QQuickItem *in)
{
    if (!in || !in->window()) {
        return false;
    }
    QList<QQuickItem *> found;
    collect(in, found);
    erase_if(found, [](QQuickItem *i) {
        return !reachable(i, nullptr);
    });
    const auto first = std::ranges::min_element(found, {}, [](const QQuickItem *i) {
        const QPointF p = place(i).topLeft();
        return std::pair(qRound(p.y() / 8), p.x());
    });
    if (first == found.end()) {
        return false;
    }
    choose(*first);
    return true;
}

void PadNavigator::start(QQuickWindow *window)
{
    QQuickItem *in = scope(window);
    if (in != window->contentItem() || !m_page || m_page->window() != window || !enter(m_page)) {
        enter(in);
    }
}

void PadNavigator::go(QQuickWindow *window, Qt::Key key)
{
    QQuickItem *item = window->activeFocusItem();
    if (window->inherits("QQuickPopupWindow") || within(item, "QQuickMenu") || within(item, "QQuickMenuItem") || listOpen(window->contentItem())) {
        press(window, key);
        return;
    }
    QQuickItem *in = scope(window);
    // Nothing chosen yet, or it went with its page.
    if (!item || item == window->contentItem() || item == in || !item->isVisible() || holds(item)
        || !reachable(item, within(item, "QQuickFlickable"))) {
        start(window);
        return;
    }
    const bool aside = key == Qt::Key_Left || key == Qt::Key_Right;
    if (aside && (within(item, "QQuickSlider") || item->inherits("QQuickTextInput"))) {
        press(window, key);
        return;
    }
    if (aside && within(item, "QQuickSpinBox")) {
        press(window, key == Qt::Key_Left ? Qt::Key_Down : Qt::Key_Up);
        return;
    }
    // Its view knows of games not made yet; out of it at its edges.
    if (auto *grid = within(item, "QQuickGridView"); grid && !(key == Qt::Key_Left && item->x() < 1)) {
        const QVariant before = grid->property("currentIndex");
        press(window, key);
        if (grid->property("currentIndex") != before) {
            return;
        }
    }
    QList<QQuickItem *> found;
    collect(in, found);
    const QRectF r = place(item);
    // What scrolls with it first: the bars around do not.
    const QQuickItem *mine = within(item->parentItem(), "QQuickFlickable");
    QList<QQuickItem *> near;
    std::ranges::copy_if(found, std::back_inserter(near), [&](QQuickItem *i) {
        const QRectF o = place(i);
        return mine && mine->isAncestorOf(i) && reachable(i, mine) && (!aside || (o.top() < r.bottom() && o.bottom() > r.top()));
    });
    QQuickItem *to = nearest(near, item, r, key);
    if (!to) {
        // Up and down stay with the page: what is beside it is not below.
        const QRectF page = mine && !aside ? place(mine) : QRectF();
        erase_if(found, [page](QQuickItem *i) {
            const QRectF o = place(i);
            return !reachable(i, nullptr) || (page.isValid() && (o.right() <= page.left() || o.left() >= page.right()));
        });
        to = nearest(found, item, r, key);
    }
    if (to) {
        choose(to);
    } else if (mine && !aside) {
        // Nothing more to choose: there may be more to read.
        auto *f = const_cast<QQuickItem *>(mine);
        scroll(f, f->property("contentY").toReal() + (key == Qt::Key_Up ? -1 : 1) * f->height() / 3);
    }
}

void PadNavigator::accept(QQuickWindow *window)
{
    QQuickItem *item = window->activeFocusItem();
    if (!window->inherits("QQuickPopupWindow") && (!item || item == window->contentItem() || !item->isVisible())) {
        start(window);
        return;
    }
    // (A space would be typed.)
    const bool typed = item && (item->inherits("QQuickTextInput") || item->inherits("QQuickTextEdit"));
    press(window, typed ? Qt::Key_Return : Qt::Key_Space);
}

void PadNavigator::move(const QString &move)
{
    if (!m_enabled || qGuiApp->applicationState() != Qt::ApplicationActive) {
        return;
    }
    if (move == "menu"_L1) {
        Q_EMIT menu();
        return;
    }
    // The picture's window has the focus at times: the one it is in.
    QWindow *w = QGuiApplication::focusWindow();
    while (w && !qobject_cast<QQuickWindow *>(w)) {
        w = w->parent(QWindow::IncludeTransients);
    }
    auto *window = static_cast<QQuickWindow *>(w);
    if (!window) {
        return;
    }
    if (move == "up"_L1) {
        go(window, Qt::Key_Up);
    } else if (move == "down"_L1) {
        go(window, Qt::Key_Down);
    } else if (move == "left"_L1) {
        go(window, Qt::Key_Left);
    } else if (move == "right"_L1) {
        go(window, Qt::Key_Right);
    } else if (move == "accept"_L1) {
        accept(window);
    } else if (move == "back"_L1) {
        // A dialog or a list closes; a menu has its own way.
        if (!press(window, Qt::Key_Escape)) {
            Q_EMIT back();
        }
    } else if (scope(window) == window->contentItem()) {
        Q_EMIT turn(move == "previous"_L1 ? -1 : 1);
    }
}

#include "moc_padnavigator.cpp"
