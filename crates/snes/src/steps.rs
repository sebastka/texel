//! Both processors, an instruction at a time, against what real ones were
//! seen to do: <https://github.com/SingleStepTests>, a few of each opcode
//! in `tests/steps/steps.zip` (made by `update.py` there), or all of them
//! with `TEXEL_SNES_STEPS`, a folder with the repositories `65816` and
//! `spc700`.

use std::collections::HashMap;
use std::io::Read as _;

use serde_json::Value;

use crate::apu::Apu;
use crate::cpu::{Bus, Cpu};

/// Name and content of the files of one processor.
fn files(of: &str) -> Vec<(String, Vec<u8>)> {
    if let Ok(root) = std::env::var("TEXEL_SNES_STEPS") {
        let folder = std::path::Path::new(&root).join(of).join("v1");
        let mut all: Vec<_> = std::fs::read_dir(folder).unwrap().flatten().map(|e| e.path()).collect();
        all.sort();
        let part = std::env::var("TEXEL_SNES_PART").unwrap_or_default();
        return all
            .into_iter()
            .map(|p| (p.file_name().unwrap().to_string_lossy().into_owned(), p))
            .filter(|(name, _)| name.starts_with(&part))
            .map(|(name, p)| (name, std::fs::read(p).unwrap()))
            .collect();
    }
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(include_bytes!("../tests/steps/steps.zip"))).unwrap();
    (0..zip.len())
        .filter_map(|i| {
            let mut file = zip.by_index(i).unwrap();
            let name = file.name().unwrap().strip_prefix(of)?.strip_prefix('/')?.to_owned();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            name.ends_with(".json").then_some((name, data))
        })
        .collect()
}

fn number(v: &Value, k: &str) -> u32 {
    v[k].as_u64().unwrap() as u32
}

fn memory(v: &Value) -> Vec<(u32, u8)> {
    let pair = |p: &Value| (p[0].as_u64().unwrap() as u32, p[1].as_u64().unwrap() as u8);
    v["ram"].as_array().unwrap().iter().map(pair).collect()
}

/// Every address is memory; each cycle is noted.
#[derive(Default)]
struct Ram {
    bytes: HashMap<u32, u8>,
    seen: Vec<Option<(u32, u8, bool)>>,
}

impl Bus for Ram {
    fn read(&mut self, at: u32) -> u8 {
        let v = self.bytes.get(&at).copied().unwrap_or(0);
        self.seen.push(Some((at, v, false)));
        v
    }
    fn write(&mut self, at: u32, v: u8) {
        self.bytes.insert(at, v);
        self.seen.push(Some((at, v, true)));
    }
    fn idle(&mut self) {
        self.seen.push(None);
    }
    fn asked(&self) -> u8 {
        0
    }
    fn take_nmi(&mut self) {}
}

fn main_processor(test: &Value) -> Result<(), String> {
    let set = |v: &Value| {
        let n = |k| number(v, k);
        (
            [n("pc"), n("s"), n("a"), n("x"), n("y"), n("d")].map(|v| v as u16),
            [n("p"), n("dbr"), n("pbr"), n("e")].map(|v| v as u8),
        )
    };
    let (words, bytes) = set(&test["initial"]);
    let mut cpu = Cpu::default();
    [cpu.pc, cpu.s, cpu.a, cpu.x, cpu.y, cpu.d] = words;
    [cpu.p, cpu.db, cpu.pb] = [bytes[0], bytes[1], bytes[2]];
    cpu.e = bytes[3] != 0;
    // (As a 6502 its stack is in page 1, whatever they started from.)
    if cpu.e {
        cpu.s = 0x100 | cpu.s & 0xFF;
    }
    let mut ram = Ram {
        bytes: memory(&test["initial"]).into_iter().collect(),
        seen: Vec::new(),
    };
    let cycles = test["cycles"].as_array().unwrap();
    // (Moves are recorded until their end, or the recording's.)
    let first = ram.bytes[&(u32::from(cpu.pb) << 16 | u32::from(cpu.pc))];
    // (As a 6502, a pointer at a page's last byte: a console has its other half
    // in the same page, says tests/roms' cputest-full; the recordings do not.)
    if cpu.e && first & 0x1F == 1 && cycles[5][0].as_u64().is_some_and(|at| at & 0xFF == 0) {
        return Ok(());
    }
    while ram.seen.len() < cycles.len() {
        cpu.step(&mut ram);
        if !matches!(first, 0x44 | 0x54) {
            break;
        }
    }
    let want: Vec<_> = cycles
        .iter()
        .map(|c| {
            let how = c[2].as_str().unwrap().as_bytes();
            let active = how[..3] != *b"---";
            active.then(|| {
                let v = c[1].as_u64().unwrap_or(0) as u8;
                (c[0].as_u64().unwrap() as u32, v, how[3] == b'w')
            })
        })
        .collect();
    if ram.seen != want {
        return Err(format!("cycles {:X?}, not {want:X?}", ram.seen));
    }
    let got = (
        [cpu.pc, cpu.s, cpu.a, cpu.x, cpu.y, cpu.d],
        [cpu.p, cpu.db, cpu.pb, u8::from(cpu.e)],
    );
    let want = set(&test["final"]);
    if got != want {
        return Err(format!("registers {got:X?}, not {want:X?}"));
    }
    for (at, v) in memory(&test["final"]) {
        if ram.bytes.get(&at) != Some(&v) {
            return Err(format!("{at:06X} is {:X?}, not {v:X}", ram.bytes.get(&at)));
        }
    }
    Ok(())
}

fn sound_processor(test: &Value) -> Result<(), String> {
    let set = |v: &Value| {
        let n = |k| number(v, k) as u8;
        (number(v, "pc") as u16, [n("a"), n("x"), n("y"), n("sp"), n("psw")])
    };
    let cycles = test["cycles"].as_array().unwrap();
    // (Every address is memory there: here some are registers.)
    let registers = |at: &Value| at.as_u64().is_some_and(|at| (0xF0..=0xFF).contains(&at));
    if cycles.iter().any(|c| registers(&c[0])) {
        return Ok(());
    }
    let (pc, bytes) = set(&test["initial"]);
    let mut apu = Apu::set_up(pc, bytes);
    for (at, v) in memory(&test["initial"]) {
        apu.memory()[at as usize] = v;
    }
    let longest = apu.longest();
    let (took, pc, bytes) = apu.one();
    if took > longest.into() {
        return Err(format!("{took} cycles, more than {longest}"));
    }
    if took as usize != cycles.len() {
        return Err(format!("{took} cycles, not {}", cycles.len()));
    }
    let want = set(&test["final"]);
    if (pc, bytes) != want {
        return Err(format!("registers {:X?}, not {want:X?}", (pc, bytes)));
    }
    for (at, v) in memory(&test["final"]) {
        let is = apu.memory()[at as usize];
        if is != v {
            return Err(format!("{at:04X} is {is:X}, not {v:X}"));
        }
    }
    Ok(())
}

fn all(of: &str, one: fn(&Value) -> Result<(), String>, skip: &[&str]) {
    let files = files(of);
    assert!(!files.is_empty());
    let mut wrong = Vec::new();
    for (name, data) in files {
        if skip.iter().any(|s| name.starts_with(s)) {
            continue;
        }
        let tests: Vec<Value> = serde_json::from_slice(&data).unwrap();
        let bad: Vec<String> = tests
            .iter()
            .filter_map(|t| one(t).err().map(|e| format!("{}: {e}", t["name"])))
            .collect();
        if let Some(first) = bad.first() {
            wrong.push(format!("{name}: {} of {}, {first}", bad.len(), tests.len()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_65c816() {
    // (WAI and STP are recorded while they wait.)
    all("65816", main_processor, &["cb", "db"]);
}

#[test]
fn the_spc700() {
    all("spc700", sound_processor, &["ef", "ff"]);
}
