// Checks a PS2 "Play together" room: three members run the game in the
// WebAssembly module, each with its netplay session (src/netplay.ts), their
// messages relayed as the server does. The host starts from a save state,
// the second member gets the host's state as it joins, the third halfway
// (the host saving a state while the others run on). The first two hold
// the controllers and sing (SingStar's microphones: a tone each, left and
// right); the third only watches (its tone is not used). Every 120 frames
// the members compare their machines' checksums: exits with 1 if they ever
// differ, or if a member asked for the host's state again.
//
//   pnpm run wasm
//   node scripts/check-ps2-netplay.mjs PS2-BIOS SECONDS DISC.iso STATE [CARD]
//
// The EE's and VUs' code is compiled; the GS draws nothing. DEBUG=1 prints
// the members' progress and every check; BREAK=1 has the second member run
// a frame twice (exits with 0 if the room puts it right); SILENT=1 sings
// nothing; THIRD=n has the third member join at frame n (halfway if not;
// away from the checks' frames, where all members have finished VU1's queued
// work, is the harder case); NOPADS=1 presses nothing (two runs then compare).
import { closeSync, fstatSync, openSync, readFileSync, readSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { transformWithOxc } from "vite";

const [biosPath, secondsArg, discPath, statePath, cardPath] = process.argv.slice(2);
if (!statePath) {
  console.error("usage: node scripts/check-ps2-netplay.mjs PS2-BIOS SECONDS DISC.iso STATE [CARD]");
  process.exit(2);
}
const src = fileURLToPath(new URL("../src/", import.meta.url));
// The session as the page's bundle has it (its imports are types only).
// (With the modules it imports: `load` gives each as a data URL.)
async function load(name) {
  let { code } = await transformWithOxc(readFileSync(`${src}${name}.ts`, "utf8"), `${name}.ts`, { lang: "ts" });
  for (const [, from] of [...code.matchAll(/from "\.\/([\w-]+)"/g)]) code = code.replace(`from "./${from}"`, `from "${await load(from)}"`);
  return `data:text/javascript;base64,${Buffer.from(code).toString("base64")}`;
}
const { Session, SOUND_RATE } = await import(await load("netplay"));
const mod = await import(`${src}wasm/texel_web_ps2.js`);
await mod.default({ module_or_path: readFileSync(`${src}wasm/texel_web_ps2_bg.wasm`) });
const bios = readFileSync(biosPath);
const frames = 60 * Number(secondsArg);
const fd = openSync(discPath, "r");
const discSize = fstatSync(fd).size;

function console2() {
  const emu = new mod.Ps2Emulator(bios);
  emu.disableGraphics();
  emu.setCompiler(true);
  emu.setVuCompiler(true);
  emu.insertDisc(undefined, ["disc.iso"], Float64Array.from([discSize]), (_file, offset, length) => {
    const buf = new Uint8Array(length);
    readSync(fd, buf, 0, length, offset);
    return buf;
  });
  emu.plugMicrophones(true);
  return emu;
}

/** As the page's worker does: the PS2 module's, at once. */
const gzip = async (data, decompress = false) => (decompress ? mod.gunzip(data) : mod.gzip(data));

/** A tone of `hz` hertz, `frames` frames of it from sample `at`. */
function tone(hz, at, frames, side) {
  const out = new Int16Array(frames * 2);
  for (let i = 0; i < frames; i++) out[2 * i + side] = Math.round(8000 * Math.sin((2 * Math.PI * hz * (at + i)) / SOUND_RATE));
  return out;
}

const members = new Map();
/** The room's members, `id` with them (as the server's welcome has it). */
const roster = (id) => [...members.keys(), id].map((k) => ({ id: k, name: `M${k}`, registered: true, rtt: 20 }));
let resyncs = 0;
let snapshots = 0;
const sums = new Map();
const differing = new Set();
const queue = [];

/** The server: text gets `from`, binary its sender in byte 1; to one
 * member (`to`) or to all the others. */
function relay(from, data, datagram = false) {
  const targets = (to) => [...members.keys()].filter((id) => id !== from && (to === undefined || to === 255 || id === to));
  if (typeof data === "string") {
    const msg = JSON.parse(data);
    if (msg.type === "resync") resyncs++;
    if (process.env.DEBUG && (msg.type === "resync" || msg.type === "hello"))
      console.log(`${msg.type} from M${from} to ${msg.to ?? "all"} (${msg.reason ?? ""}), host at ${members.get(1)?.ran}`);
    for (const id of targets(msg.to)) queue.push([id, JSON.stringify({ ...msg, from })]);
    return;
  }
  const out = data.slice();
  out[1] = from;
  if (out[2] === 2) {
    snapshots++;
    if (process.env.DEBUG) console.log(`state from M${from} to M${out[0]}: ${out.length} bytes, host at ${members.get(1)?.ran}`);
  }
  if (out[2] === 3) {
    const v = new DataView(out.buffer);
    const f = v.getUint32(4);
    const sum = v.getUint32(8);
    const seen = sums.get(f) ?? new Map();
    seen.set(from, sum);
    sums.set(f, seen);
    if (new Set(seen.values()).size > 1 && !differing.has(f)) {
      differing.add(f);
      console.log(`frame ${f}: DIFFERENT checksums ${JSON.stringify([...seen])}`);
    }
  }
  // Datagrams may be lost: half of them are.
  if (datagram && Math.random() < 0.5) return;
  for (const id of targets(out[0])) queue.push([id, out.buffer.slice(0)]);
}

function join(id, emu, hz, side) {
  const room = {
    me: id,
    host: 1,
    epoch: 1,
    members: roster(id),
    ports: [[1], [2]],
    assigned: true,
    view: null,
    // Asked for, and refused: the PS2's rooms run in lockstep.
    rollback: true,
  };
  let sung = 0;
  const m = { emu, ran: 0, session: null };
  m.session = new Session(
    room,
    {
      emu: () => emu,
      runFrame: () => {
        // BREAK=1: the second member runs a frame more, once (the checks
        // must see it, and the host's state put it right).
        if (process.env.BREAK && id === 2 && m.ran === 300) emu.runFrame();
        emu.runFrame();
        emu.takeAudio();
        m.ran++;
      },
      status: (st) => {
        if (process.env.DEBUG && st.state !== m.state) console.log(`M${id}: ${st.state} ${st.note ?? ""}`);
        m.state = st.state;
      },
      send: (data) => relay(id, data),
      sendDatagram: (data) => relay(id, data, true),
      gzip,
      onStarted: () => process.env.DEBUG && console.log(`M${id} started (host at ${a?.ran})`),
      takeSound: (n) => {
        // SILENT=1: microphones plugged in, nobody singing.
        if (process.env.SILENT) return null;
        const out = tone(hz, sung, n, side);
        sung += n;
        return out;
      },
    },
    true,
  );
  // The pads: each member presses something now and then.
  m.session.input = { buttons: 0, axes: [128, 128, 128, 128] };
  for (const [other, o] of members) {
    if (other !== id) o.session.receive(JSON.stringify({ type: "joined", id, name: `M${id}`, registered: true }));
  }
  members.set(id, m);
  return m;
}

process.on("unhandledRejection", (e) => {
  console.log("unhandled:", e);
  process.exit(1);
});
const host = console2();
host.loadState(readFileSync(statePath));
if (cardPath) host.insertMemoryCard(0, readFileSync(cardPath));
const started = performance.now();
let a = null;
a = join(1, host, 440, 0);
join(2, console2(), 660, 1);
if (a.session.lockstep !== true) throw new Error("the host did not start");
let third = false;
const thirdAt = Number(process.env.THIRD ?? frames / 2);
let turns = 0;
while (a.ran < frames) {
  if (!third && a.ran >= thirdAt) {
    third = true;
    join(3, console2(), 880, 0);
    console.log(`frame ${a.ran}: the third member joins`);
  }
  for (const [id, data] of queue.splice(0)) members.get(id)?.session.receive(data);
  for (const [id, m] of members) {
    // NOPADS=1: nothing pressed (runs then compare: the pads' timing
    // follows the loop's).
    const press = !process.env.NOPADS && (turns >> 6) % 7 === id;
    m.session.input = { buttons: press ? 1 << (turns % 16) : 0, axes: [128, 128, 128, 128] };
    m.session.step();
  }
  turns++;
  // Gzip and the compiled modules come in the background: let them in.
  await new Promise((resolve) => setImmediate(resolve));
}
if (process.env.DEBUG) {
  for (const [id, m] of members) {
    const s = m.session;
    const f = s.frame - 1;
    console.log(
      `M${id} at ${f}: members ${JSON.stringify([...s.members].map(([k, v]) => [k, v.playing]))}, host packet ports ${JSON.stringify(s.history.get(f)?.get(s.host)?.ports)}, authority ${s.authority(f)}`,
    );
  }
}
for (const m of members.values()) m.session.close();
closeSync(fd);
const compared = [...sums.values()].filter((s) => s.size > 1).length;
const differ = differing.size;
if (process.env.DEBUG) for (const [f, seen] of sums) console.log(`check ${f}: ${[...seen].map(([id, sum]) => `M${id} ${sum.toString(16)}`).join(" ")}`);
const seconds = (performance.now() - started) / 1000;
console.log(
  `${a.ran} frames in ${seconds.toFixed(0)} s; frames run: ${[...members].map(([id, m]) => `M${id} ${m.ran}`).join(", ")}; ` +
    `${compared} checks compared, ${differ} different; ${snapshots} states sent, ${resyncs} asked for again`,
);
// Broken on purpose: one difference, one state sent again, then the same.
const healed = differ === 1 && resyncs === 1 && snapshots === 3;
process.exit((process.env.BREAK ? healed : !differ && !resyncs && snapshots === 2) ? 0 : 1);
