// A cartridge's whole file from the server, in parts: it unpacks them in
// memory, and refuses more than 16 MB at once (a Nintendo 64's has up to 64).

const PART = 8 << 20;
const AT_ONCE = 4;

/** Null: there is no such file. */
export async function fetchRom(url: string, size: number): Promise<Uint8Array<ArrayBuffer> | null> {
  const rom = new Uint8Array(size);
  let next = 0;
  let missing = false;
  const reader = async () => {
    while (next < size && !missing) {
      const from = next;
      const to = (next = Math.min(from + PART, size));
      const resp = await fetch(url, { cache: "no-store", headers: { range: `bytes=${from}-${to - 1}` } });
      if (resp.status === 404) missing = true;
      if (missing) return;
      if (!resp.ok) throw new Error(`${url}: HTTP ${resp.status}`);
      const part = new Uint8Array(await resp.arrayBuffer());
      if (part.length !== to - from) throw new Error(`${url}: ${part.length} bytes came of ${to - from}`);
      rom.set(part, from);
    }
  };
  await Promise.all(Array.from({ length: AT_ONCE }, reader));
  return missing ? null : rom;
}
