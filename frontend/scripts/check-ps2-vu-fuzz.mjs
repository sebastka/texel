// Checks the PS2's VU compiler against its interpreter on random
// microprograms and VU states (crates/ps2/src/vu_jit/fuzz.rs): each runs
// interpreted and compiled, and the two VUs must end the same, pipeline
// state included. Exits with 1 if any differ.
//
//   pnpm run wasm
//   node scripts/check-ps2-vu-fuzz.mjs [COUNT] [SEED]
//   node scripts/check-ps2-vu-fuzz.mjs min SEED K
//
// "min" shrinks case K of SEED: its instruction pairs made NOPs one by one
// while it still differs, then prints what is left (WARM=n: the n cases
// before it run first).
// WASM_DIR: the wasm-bindgen output to test (default src/wasm).
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const dir = process.env.WASM_DIR ? `${process.env.WASM_DIR}/` : fileURLToPath(new URL("../src/wasm/", import.meta.url));
const mod = await import(`${dir}texel_web_ps2.js`);
await mod.default({ module_or_path: readFileSync(`${dir}texel_web_ps2_bg.wasm`) });

if (process.argv[2] === "min") {
  const [seed, k] = [Number(process.argv[3]), Number(process.argv[4])];
  const warm = Number(process.env.WARM ?? 0);
  let nops = [];
  let found = mod.vuFuzzCase(seed, k, Uint32Array.from(nops), warm);
  if (!found) {
    console.log("the same");
    process.exit(0);
  }
  const len = found.split("program ")[1].split(" ").length;
  for (let pass = 0; pass < 2; pass++) {
    for (let i = 0; i < len; i++) {
      if (nops.includes(i)) continue;
      const tried = [...nops, i];
      const d = mod.vuFuzzCase(seed, k, Uint32Array.from(tried), warm);
      if (d) {
        nops = tried;
        found = d;
      }
    }
  }
  const [what, program] = found.split("\nprogram ");
  console.log(what);
  program.split(" ").forEach((w, i) => {
    if (!nops.includes(i)) console.log(`${i.toString().padStart(3)} ${w}`);
  });
  process.exit(1);
}

const count = Number(process.argv[2] ?? 2000);
const seed = Number(process.argv[3] ?? 1);
const report = mod.vuFuzz(seed, count);
console.log(report.trimEnd());
process.exit(report.startsWith("0 of") ? 0 : 1);
