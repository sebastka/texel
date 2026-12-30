// Checks the PS2's EE compiler: boots a PS2 BIOS in the WebAssembly module
// twice, with the EE's code compiled and interpreted, and compares the two
// consoles' state every second of console time (they must be the same), then
// prints their speeds and what the compiler did. Exits with 1 if they differ.
//
//   pnpm run wasm
//   node scripts/check-ps2-compiler.mjs PS2-BIOS [SECONDS] [DISC.iso STATE]
//
// With a disc and a state saved in a game (check-ps2-vu.mjs makes one), the
// two consoles run the game from there instead, the VUs' code compiled.
// The GS draws nothing (it would take most of the time); GFX=1 draws in
// software. COMPILED_ONLY=1 runs only the compiled console (to measure it).
// WASM_DIR: the wasm-bindgen output to test (default src/wasm).
import { fstatSync, openSync, readFileSync, readSync } from "node:fs";
import { fileURLToPath } from "node:url";

const [biosPath, secondsArg, discPath, statePath] = process.argv.slice(2);
if (!biosPath || (discPath && !statePath)) {
  console.error("usage: node scripts/check-ps2-compiler.mjs PS2-BIOS [SECONDS] [DISC.iso STATE]");
  process.exit(2);
}
const dir = process.env.WASM_DIR ? `${process.env.WASM_DIR}/` : fileURLToPath(new URL("../src/wasm/", import.meta.url));
const mod = await import(`${dir}texel_web_ps2.js`);
await mod.default({ module_or_path: readFileSync(`${dir}texel_web_ps2_bg.wasm`) });
// The code that runs most in larger functions, as in the app.
mod.setWarmer?.((bytes) => WebAssembly.compile(bytes));
const bios = readFileSync(biosPath);
const frames = 60 * Number(secondsArg ?? 10);

async function run(compiled) {
  const emu = new mod.Ps2Emulator(bios);
  if (!process.env.GFX) emu.disableGraphics();
  emu.setCompiler(compiled);
  if (discPath) {
    emu.setVuCompiler(true);
    const fd = openSync(discPath, "r");
    emu.insertDisc(undefined, ["disc.iso"], Float64Array.from([fstatSync(fd).size]), (_file, offset, length) => {
      const buf = new Uint8Array(length);
      readSync(fd, buf, 0, length, offset);
      return buf;
    });
    emu.loadState(readFileSync(statePath));
  }
  const hashes = [];
  const started = performance.now();
  // The second half's speed too: most blocks are compiled by then.
  let half = started;
  for (let f = 1; f <= frames; f++) {
    if (f === Math.floor(frames / 2) + 1) half = performance.now();
    emu.runFrame();
    // As the browser does, each frame (or the sound piles up).
    emu.takeAudio();
    if (f % 60 === 0) hashes.push(emu.stateHash());
    // Compiled modules come in the background: let them in.
    if (compiled) await new Promise((resolve) => setImmediate(resolve));
  }
  const now = performance.now();
  const fps = (frames * 1000) / (now - started);
  const warm = ((frames - Math.floor(frames / 2)) * 1000) / (now - half);
  console.log(
    `${compiled ? "compiled" : "interpreted"}: ${fps.toFixed(1)} frames per second (second half ${warm.toFixed(1)}); ${emu.compilerStats()}`,
  );
  return hashes;
}

const compiled = await run(true);
if (!process.env.COMPILED_ONLY) {
  const interpreted = await run(false);
  let same = true;
  interpreted.forEach((h, i) => {
    const ok = h === compiled[i];
    same &&= ok;
    console.log(`${i + 1} s: ${ok ? "same" : `DIFFERENT (interpreted ${h}, compiled ${compiled[i]})`}`);
  });
  process.exit(same ? 0 : 1);
}
