// A table's rows, by the thousand: only those near the screen are on the
// page, the others are room as high as they were.

/** Rows that come and go together, in a `tbody`. */
const ROWS = 40;
/** How far from the screen they are made, in its heights: fast scrolling
 * should not outrun them. */
const AHEAD = "150%";
/** A row's height, until some were measured. */
const ROW_HEIGHT = 85;

export class LongList<T> {
  #watch: IntersectionObserver | null = null;
  /** Of a row, as measured last: what the others are taken to be. */
  #height = ROW_HEIGHT;

  constructor(
    readonly table: HTMLTableElement,
    readonly row: (item: T) => HTMLTableRowElement,
  ) {}

  /** Shows these, from the first. */
  show(items: T[]) {
    this.#watch?.disconnect();
    const parts: { body: HTMLTableSectionElement; items: T[]; height: number | null; filled: boolean }[] = [];
    for (let i = 0; i < items.length; i += ROWS) {
      parts.push({ body: document.createElement("tbody"), items: items.slice(i, i + ROWS), height: null, filled: false });
    }
    const of = new Map(parts.map((p) => [p.body as Element, p]));
    const fill = (p: (typeof parts)[number]) => {
      p.body.replaceChildren(...p.items.map(this.row));
      p.filled = true;
    };
    const empty = (p: (typeof parts)[number]) => {
      const room = document.createElement("tr");
      room.className = "room";
      // (One cell: any more would be columns, and take width.)
      const cell = document.createElement("td");
      cell.style.height = `${p.height ?? p.items.length * this.#height}px`;
      room.append(cell);
      p.body.replaceChildren(room);
      p.filled = false;
    };
    parts.forEach((p, i) => (i === 0 ? fill(p) : empty(p)));
    for (const old of [...this.table.tBodies]) old.remove();
    this.table.append(...parts.map((p) => p.body));
    const watch = new IntersectionObserver(
      (seen) => {
        // Measured together, before anything changes.
        for (const s of seen) {
          const p = of.get(s.target)!;
          if (!p.filled || s.isIntersecting) continue;
          p.height = s.boundingClientRect.height;
          this.#height = p.height / p.items.length;
        }
        for (const s of seen) {
          const p = of.get(s.target)!;
          if (s.isIntersecting && !p.filled) fill(p);
          // (Not from under the keyboard.)
          else if (!s.isIntersecting && p.filled && !p.body.contains(document.activeElement)) empty(p);
        }
      },
      { rootMargin: `${AHEAD} 0px` },
    );
    this.#watch = watch;
    for (const p of parts) watch.observe(p.body);
  }

  /** A line in place of the rows. */
  say(text: string) {
    this.#watch?.disconnect();
    for (const old of [...this.table.tBodies]) old.remove();
    const cell = document.createElement("td");
    cell.className = "empty";
    const columns = [...(this.table.tHead?.rows[0]?.cells ?? [])];
    cell.colSpan = columns.filter((c) => c.offsetParent || !this.table.isConnected).length || 1;
    cell.textContent = text;
    const body = this.table.createTBody();
    body.insertRow().append(cell);
  }
}
