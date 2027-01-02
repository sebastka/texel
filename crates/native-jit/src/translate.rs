//! WebAssembly to machine code, for what the consoles' compilers make: one
//! memory (the window), functions of a few types, no traps to report. What
//! they do not use is refused, and its code stays interpreted.

use std::ops::Range;

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::Offset32;
use cranelift_codegen::ir::types::{F32, F32X4, F64, F64X2, I8X16, I16X8, I32, I32X4, I64, I64X2};
use cranelift_codegen::ir::{
    self, AbiParam, Block, BlockArg, Endianness, ExtFuncData, ExternalName, FuncRef, InstBuilder, JumpTableData,
    MemFlagsData, SigRef, Signature, Type, UserExternalName, UserFuncName, Value,
};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::Configurable;
use cranelift_codegen::{Context, binemit::Reloc};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use wasmparser::{BlockType, FuncType, FunctionBody, Operator, Parser, Payload, TypeRef, ValType};

use crate::code::{self, Place};
use crate::window;

/// Rust functions compiled code calls: the function-table index the
/// compilers were given for each, and its address.
pub type Helpers = Vec<(u32, usize)>;

/// A module's functions, in place.
#[derive(Debug, Default)]
pub struct Module {
    /// Those exported: "block" alone, or `b0`, `b1`...
    pub entries: Vec<Place>,
    /// Those they call.
    pub inner: Vec<Place>,
}

impl Module {
    pub fn release(self) {
        for p in self.entries.into_iter().chain(self.inner) {
            code::release(p);
        }
    }
}

/// The machine compiled for: this one.
pub fn host() -> Result<OwnedTargetIsa, String> {
    let mut flags = cranelift_codegen::settings::builder();
    for (name, value) in [
        // The consoles' compilers already did what it would: the code runs
        // as fast without, and takes a quarter less time to compile.
        ("opt_level", "none"),
        ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        ("enable_probestack", "false"),
        // Its tail calls need them.
        ("preserve_frame_pointers", "true"),
        // Holds the window's start (see `Translator::trampoline`).
        ("enable_pinned_reg", "true"),
        ("unwind_info", "false"),
    ] {
        flags.set(name, value).map_err(|e| e.to_string())?;
    }
    cranelift_native::builder()
        .map_err(str::to_owned)?
        .finish(cranelift_codegen::settings::Flags::new(flags))
        .map_err(|e| e.to_string())
}

/// Compiles functions, keeping its room from one to the next.
pub struct Translator {
    isa: OwnedTargetIsa,
    context: Context,
    builder: FunctionBuilderContext,
    helpers: Helpers,
}

impl Translator {
    pub fn new(helpers: Helpers) -> Result<Self, String> {
        Ok(Self {
            isa: host()?,
            context: Context::new(),
            builder: FunctionBuilderContext::new(),
            helpers,
        })
    }

    /// A function Rust calls, `fn(code: usize, args of `params` u32s) ->
    /// u32`, calling the compiled function at `code` with them.
    pub fn trampoline(&mut self, params: usize) -> Result<Place, String> {
        self.context.clear();
        let func = &mut self.context.func;
        func.signature = Signature::new(self.isa.default_call_conv());
        func.signature.params.push(AbiParam::new(I64));
        func.signature
            .params
            .extend(std::iter::repeat_n(AbiParam::new(I32), params));
        func.signature.returns.push(AbiParam::new(I32));
        let mut b = FunctionBuilder::new(func, &mut self.builder);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);
        let args = b.block_params(entry).to_vec();
        let mut inner = Signature::new(CallConv::Tail);
        inner.params.extend(std::iter::repeat_n(AbiParam::new(I32), params));
        inner.returns.push(AbiParam::new(I32));
        let inner = b.import_signature(inner);
        // The window's start in the register kept for it, whose value Rust
        // wants back; what compiled code calls in Rust keeps it too.
        let before = b.ins().get_pinned_reg(I64);
        let base = b.ins().iconst(I64, window::base() as i64);
        b.ins().set_pinned_reg(base);
        let call = b.ins().call_indirect(inner, args[0], &args[1..]);
        let results = b.inst_results(call).to_vec();
        b.ins().set_pinned_reg(before);
        b.ins().return_(&results);
        b.finalize(self.isa.frontend_config());
        let code = self.emit()?.code;
        let place = code::reserve(code.len()).ok_or("no room for code")?;
        code::write(place, &code);
        Ok(place)
    }

    fn emit(&mut self) -> Result<Function, String> {
        self.context
            .compile(&*self.isa, &mut ControlPlane::default())
            .map_err(|e| format!("{:?}", e.inner))?;
        let compiled = self.context.compiled_code().ok_or("no code")?;
        let code = compiled.code_buffer().to_vec();
        let names = &self.context.func.params;
        let mut links = Vec::new();
        for r in compiled.buffer.relocs() {
            let cranelift_codegen::RelocTarget::ExternalName(ExternalName::User(name)) = &r.target else {
                return Err(format!("an unknown target ({:?})", r.target));
            };
            links.push(Link {
                at: r.offset as usize,
                kind: r.kind,
                to: names.user_named_funcs()[*name].index as usize,
                addend: r.addend,
            });
        }
        Ok(Function { code, links })
    }

    /// Compiles functions `range` of a module.
    pub fn functions(&mut self, bytes: &[u8], range: Range<usize>) -> Result<Vec<Function>, String> {
        let wasm = Wasm::read(bytes)?;
        let mut done = Vec::with_capacity(range.len());
        for k in range {
            if let Err(e) = self.function(&wasm, k, &wasm.bodies[k]) {
                // It stopped within the function.
                self.builder = FunctionBuilderContext::new();
                return Err(e);
            }
            done.push(self.emit()?);
        }
        Ok(done)
    }

    fn function(&mut self, wasm: &Wasm, k: usize, body: &FunctionBody) -> Result<(), String> {
        let ty = &wasm.types[wasm.funcs[k] as usize];
        self.context.clear();
        let func = &mut self.context.func;
        func.name = UserFuncName::user(0, k as u32);
        func.signature = signature(ty, CallConv::Tail)?;
        let mut b = FunctionBuilder::new(func, &mut self.builder);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        b.seal_block(entry);
        let mut locals = Vec::new();
        for (i, &t) in ty.params().iter().enumerate() {
            let var = b.declare_var(clif(t)?);
            let v = b.block_params(entry)[i];
            b.def_var(var, v);
            locals.push(var);
        }
        for group in body.get_locals_reader().map_err(text)? {
            let (n, t) = group.map_err(text)?;
            let t = clif(t)?;
            let zero = zero(&mut b, t);
            for _ in 0..n {
                let var = b.declare_var(t);
                b.def_var(var, zero);
                locals.push(var);
            }
        }
        let base = b.ins().get_pinned_reg(I64);
        let end = b.create_block();
        if let Some(&t) = ty.results().first() {
            b.append_block_param(end, clif(t)?);
        }
        let host = self.isa.default_call_conv();
        let mut e = Emit {
            b,
            wasm,
            helpers: &self.helpers,
            host,
            base,
            locals,
            stack: Vec::with_capacity(32),
            frames: vec![Frame {
                kind: Kind::Block,
                end,
                results: ty.results().len(),
                height: 0,
                used: false,
            }],
            sigs: Vec::new(),
            called: Vec::new(),
            live: true,
            dead: 0,
        };
        let start = body.range().start;
        let hints = wasm.hints.iter().find(|h| h.0 == k as u32).map_or(&[][..], |h| &h.1);
        let mut ops = body.get_operators_reader().map_err(text)?;
        while !ops.eof() {
            let at = (ops.original_position() - start) as u32;
            let hint = hints.binary_search_by_key(&at, |h| h.0).ok().map(|i| hints[i].1);
            let op = ops.read().map_err(text)?;
            e.operator(&op, hint)?;
        }
        e.b.finalize(self.isa.frontend_config());
        Ok(())
    }
}

/// The size of each of a module's functions, as WebAssembly.
pub fn sizes(bytes: &[u8]) -> Result<Vec<usize>, String> {
    let size = |b: &FunctionBody| (b.range().end - b.range().start) as usize;
    Ok(Wasm::read(bytes)?.bodies.iter().map(size).collect())
}

/// Puts all of a module's functions, compiled, in place.
pub fn place(bytes: &[u8], functions: Vec<Function>) -> Result<Module, String> {
    let wasm = Wasm::read(bytes)?;
    let mut places = Vec::with_capacity(functions.len());
    for f in &functions {
        let Some(p) = code::reserve(f.code.len()) else {
            places.into_iter().for_each(code::release);
            return Err("no room for code".into());
        };
        places.push(p);
    }
    for (k, mut f) in functions.into_iter().enumerate() {
        let here = places[k].address();
        let linked = f
            .links
            .iter()
            .try_for_each(|l| l.set(&mut f.code, here, places[l.to].address()));
        if let Err(e) = linked {
            places.into_iter().for_each(code::release);
            return Err(e);
        }
        code::write(places[k], &f.code);
    }
    let mut module = Module::default();
    for &k in &wasm.entries {
        module.entries.push(places[k]);
    }
    for (k, p) in places.into_iter().enumerate() {
        if !wasm.entries.contains(&k) {
            module.inner.push(p);
        }
    }
    Ok(module)
}

/// A function compiled, to put in place.
pub struct Function {
    code: Vec<u8>,
    links: Vec<Link>,
}

/// A place in a function's code naming another function of its module.
struct Link {
    at: usize,
    kind: Reloc,
    to: usize,
    addend: i64,
}

impl Link {
    fn set(&self, code: &mut [u8], here: usize, to: usize) -> Result<(), String> {
        let to = (to as i64).wrapping_add(self.addend);
        match self.kind {
            Reloc::Abs8 => code[self.at..][..8].copy_from_slice(&to.to_le_bytes()),
            Reloc::X86PCRel4 | Reloc::X86CallPCRel4 => {
                let by = i32::try_from(to - (here + self.at) as i64).map_err(|e| e.to_string())?;
                code[self.at..][..4].copy_from_slice(&by.to_le_bytes());
            }
            k => return Err(format!("an unknown link ({k:?})")),
        }
        Ok(())
    }
}

/// What a module holds.
struct Wasm<'a> {
    types: Vec<FuncType>,
    /// Its functions' types and bodies.
    funcs: Vec<u32>,
    bodies: Vec<FunctionBody<'a>>,
    /// The functions exported for Rust, in order.
    entries: Vec<usize>,
    /// By function: which way branches are likely to go (from the start of
    /// its body).
    hints: Vec<(u32, Vec<(u32, bool)>)>,
}

impl<'a> Wasm<'a> {
    fn read(bytes: &'a [u8]) -> Result<Self, String> {
        let mut w = Wasm {
            types: Vec::new(),
            funcs: Vec::new(),
            bodies: Vec::new(),
            entries: Vec::new(),
            hints: Vec::new(),
        };
        let mut exports = Vec::new();
        for payload in Parser::new(0).parse_all(bytes) {
            match payload.map_err(text)? {
                Payload::TypeSection(s) => {
                    for t in s.into_iter_err_on_gc_types() {
                        w.types.push(t.map_err(text)?);
                    }
                }
                Payload::ImportSection(s) => {
                    for i in s.into_imports() {
                        if matches!(i.map_err(text)?.ty, TypeRef::Func(_)) {
                            return Err("an imported function".into());
                        }
                    }
                }
                Payload::FunctionSection(s) => {
                    for f in s {
                        w.funcs.push(f.map_err(text)?);
                    }
                }
                Payload::ExportSection(s) => {
                    for e in s {
                        let e = e.map_err(text)?;
                        if e.name == "block" {
                            exports.push((0, e.index as usize));
                        } else if let Some(n) = e.name.strip_prefix('b').and_then(|n| n.parse::<u32>().ok()) {
                            exports.push((n, e.index as usize));
                        }
                    }
                }
                Payload::CodeSectionEntry(b) => w.bodies.push(b),
                Payload::CustomSection(c) => {
                    if let wasmparser::KnownCustom::BranchHints(s) = c.as_known() {
                        for f in s {
                            let f = f.map_err(text)?;
                            let mut hints = Vec::new();
                            for h in f.hints {
                                let h = h.map_err(text)?;
                                hints.push((h.func_offset, h.taken));
                            }
                            w.hints.push((f.func, hints));
                        }
                    }
                }
                _ => {}
            }
        }
        exports.sort_unstable();
        w.entries = exports.into_iter().map(|(_, k)| k).collect();
        Ok(w)
    }
}

fn text(e: wasmparser::BinaryReaderError) -> String {
    e.to_string()
}

/// The type a WebAssembly value has here: vectors, bytes until an
/// instruction says what they are.
fn clif(t: ValType) -> Result<Type, String> {
    Ok(match t {
        ValType::I32 => I32,
        ValType::I64 => I64,
        ValType::F32 => F32,
        ValType::F64 => F64,
        ValType::V128 => I8X16,
        t => return Err(format!("a value of type {t}")),
    })
}

fn signature(ty: &FuncType, conv: CallConv) -> Result<Signature, String> {
    let mut s = Signature::new(conv);
    for &p in ty.params() {
        s.params.push(AbiParam::new(clif(p)?));
    }
    for &r in ty.results() {
        s.returns.push(AbiParam::new(clif(r)?));
    }
    if s.returns.len() > 1 {
        return Err("several results".into());
    }
    Ok(s)
}

fn zero(b: &mut FunctionBuilder, t: Type) -> Value {
    match t {
        F32 => b.ins().f32const(0.0),
        F64 => b.ins().f64const(0.0),
        I8X16 => {
            let c = b.func.dfg.constants.insert(vec![0; 16].into());
            b.ins().vconst(I8X16, c)
        }
        t => b.ins().iconst(t, 0),
    }
}

enum Kind {
    Block,
    Loop(Block),
    /// The `else` side, until it starts.
    If(Option<Block>),
}

struct Frame {
    kind: Kind,
    /// Where it goes on after its end.
    end: Block,
    results: usize,
    /// The stack's height under it.
    height: usize,
    /// Something jumps to `end`.
    used: bool,
}

struct Emit<'a, 'b> {
    b: FunctionBuilder<'b>,
    wasm: &'a Wasm<'a>,
    helpers: &'a Helpers,
    /// Rust's calling convention.
    host: CallConv,
    /// The window's start.
    base: Value,
    locals: Vec<Variable>,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    /// Signatures and functions already imported.
    sigs: Vec<((u32, bool), SigRef)>,
    called: Vec<(u32, FuncRef)>,
    /// Code comes here; else, how many frames deep in what never runs.
    live: bool,
    dead: usize,
}

type Done = Result<(), String>;

impl Emit<'_, '_> {
    fn pop(&mut self) -> Result<Value, String> {
        self.stack.pop().ok_or_else(|| "an empty stack".into())
    }

    fn pop2(&mut self) -> Result<(Value, Value), String> {
        let y = self.pop()?;
        Ok((self.pop()?, y))
    }

    fn push(&mut self, v: Value) {
        self.stack.push(v);
    }

    /// A vector off the stack, as `t`.
    fn popv(&mut self, t: Type) -> Result<Value, String> {
        let v = self.pop()?;
        Ok(self.cast(t, v))
    }

    fn pop2v(&mut self, t: Type) -> Result<(Value, Value), String> {
        let y = self.popv(t)?;
        Ok((self.popv(t)?, y))
    }

    fn pushv(&mut self, v: Value) {
        let v = self.cast(I8X16, v);
        self.stack.push(v);
    }

    fn cast(&mut self, t: Type, v: Value) -> Value {
        if self.b.func.dfg.value_type(v) == t {
            return v;
        }
        let flags = MemFlagsData::new().with_endianness(Endianness::Little);
        self.b.ins().bitcast(t, flags, v)
    }

    /// Where a load or store goes: a base and an offset.
    fn address(&mut self, offset: u64) -> Result<(Value, Offset32), String> {
        let at = self.pop()?;
        let at = self.b.ins().uextend(I64, at);
        let at = self.b.ins().iadd(self.base, at);
        Ok(match i32::try_from(offset) {
            Ok(o) => (at, Offset32::new(o)),
            Err(_) => {
                let o = self.b.ins().iconst(I64, offset as i64);
                (self.b.ins().iadd(at, o), Offset32::new(0))
            }
        })
    }

    /// The window's accesses never trap (or are bugs), and may be unaligned.
    const MEM: MemFlagsData = MemFlagsData::new().with_notrap().with_endianness(Endianness::Little);

    fn load(&mut self, t: Type, offset: u64) -> Done {
        let (at, o) = self.address(offset)?;
        let v = self.b.ins().load(t, Self::MEM, at, o);
        self.push(v);
        Ok(())
    }

    fn store(&mut self, offset: u64) -> Done {
        let v = self.pop()?;
        let (at, o) = self.address(offset)?;
        self.b.ins().store(Self::MEM, v, at, o);
        Ok(())
    }

    fn icmp(&mut self, cc: IntCC) -> Done {
        let (x, y) = self.pop2()?;
        let v = self.b.ins().icmp(cc, x, y);
        self.flag(v);
        Ok(())
    }

    fn fcmp(&mut self, cc: FloatCC) -> Done {
        let (x, y) = self.pop2()?;
        let v = self.b.ins().fcmp(cc, x, y);
        self.flag(v);
        Ok(())
    }

    fn flag(&mut self, v: Value) {
        let v = self.b.ins().uextend(I32, v);
        self.push(v);
    }

    fn vicmp(&mut self, t: Type, cc: IntCC) -> Done {
        let (x, y) = self.pop2v(t)?;
        let v = self.b.ins().icmp(cc, x, y);
        self.pushv(v);
        Ok(())
    }

    fn vfcmp(&mut self, t: Type, cc: FloatCC) -> Done {
        let (x, y) = self.pop2v(t)?;
        let v = self.b.ins().fcmp(cc, x, y);
        self.pushv(v);
        Ok(())
    }

    /// The frame `depth` out, and the values a jump there takes.
    fn target(&mut self, depth: u32) -> Result<(Block, Vec<BlockArg>), String> {
        let i = (self.frames.len() - 1)
            .checked_sub(depth as usize)
            .ok_or("a jump out of the function")?;
        let f = &mut self.frames[i];
        if let Kind::Loop(start) = f.kind {
            return Ok((start, Vec::new()));
        }
        f.used = true;
        let at = self.stack.len().checked_sub(f.results).ok_or("an empty stack")?;
        Ok((f.end, self.stack[at..].iter().map(|&v| v.into()).collect()))
    }

    fn block(&mut self, kind: Kind, ty: BlockType) -> Done {
        let end = self.b.create_block();
        let results = match ty {
            BlockType::Empty => 0,
            BlockType::Type(t) => {
                self.b.append_block_param(end, clif(t)?);
                1
            }
            BlockType::FuncType(_) => return Err("a block with parameters".into()),
        };
        self.frames.push(Frame {
            kind,
            end,
            results,
            height: self.stack.len(),
            used: false,
        });
        Ok(())
    }

    fn sig(&mut self, ty: u32, host: bool) -> Result<SigRef, String> {
        if let Some(s) = self.sigs.iter().find(|s| s.0 == (ty, host)) {
            return Ok(s.1);
        }
        let conv = if host { self.host } else { CallConv::Tail };
        let sig = signature(&self.wasm.types[ty as usize], conv)?;
        let sig = self.b.import_signature(sig);
        self.sigs.push(((ty, host), sig));
        Ok(sig)
    }

    /// The arguments of a call of type `ty`, off the stack.
    fn args(&mut self, ty: u32) -> Result<Vec<Value>, String> {
        let n = self.wasm.types[ty as usize].params().len();
        let at = self.stack.len().checked_sub(n).ok_or("an empty stack")?;
        Ok(self.stack.split_off(at))
    }

    /// The value, when a constant.
    fn constant(&self, v: Value) -> Option<u32> {
        let dfg = &self.b.func.dfg;
        let inst = dfg.value_def(v).inst()?;
        match dfg.insts[inst] {
            ir::InstructionData::UnaryImm {
                opcode: ir::Opcode::Iconst,
                imm,
            } => Some(imm.bits() as u32),
            _ => None,
        }
    }

    /// The code at the window address `func`.
    fn code(&mut self, func: Value) -> Value {
        let at = self.b.ins().uextend(I64, func);
        self.b.ins().iadd(self.base, at)
    }

    /// Nothing comes after a jump, until its frame ends.
    fn stop(&mut self) {
        self.live = false;
        self.dead = 0;
    }

    /// In code that never runs: only where it ends matters.
    fn skip(&mut self, op: &Operator) -> Done {
        match op {
            Operator::Block { .. } | Operator::Loop { .. } | Operator::If { .. } => self.dead += 1,
            Operator::Else if self.dead == 0 => return self.other_side(),
            Operator::End if self.dead == 0 => return self.end(),
            Operator::End => self.dead -= 1,
            _ => {}
        }
        Ok(())
    }

    fn jump_end(&mut self) -> Done {
        let (end, args) = self.target(0)?;
        self.b.ins().jump(end, &args);
        Ok(())
    }

    fn other_side(&mut self) -> Done {
        if self.live {
            self.jump_end()?;
        }
        let f = self.frames.last_mut().ok_or("else outside of an if")?;
        let Kind::If(other) = &mut f.kind else {
            return Err("else outside of an if".into());
        };
        let other = other.take().ok_or("a second else")?;
        self.stack.truncate(f.height);
        self.b.switch_to_block(other);
        self.live = true;
        Ok(())
    }

    fn end(&mut self) -> Done {
        if matches!(self.frames.last(), Some(f) if matches!(f.kind, Kind::If(Some(_)))) {
            // An if without an else: past it when its condition is false.
            self.other_side()?;
        }
        if self.live {
            self.jump_end_or_fall()?;
        }
        let f = self.frames.pop().ok_or("an end too many")?;
        if let Kind::Loop(start) = f.kind {
            self.b.seal_block(start);
        }
        self.stack.truncate(f.height);
        self.live = f.used;
        self.dead = 0;
        if f.used {
            self.b.switch_to_block(f.end);
            self.b.seal_block(f.end);
            let results = self.b.block_params(f.end).to_vec();
            if self.frames.is_empty() {
                self.b.ins().return_(&results);
            }
            self.stack.extend(results);
        }
        Ok(())
    }

    /// To the frame's end from its last instruction (a loop's too).
    fn jump_end_or_fall(&mut self) -> Done {
        let f = self.frames.last_mut().ok_or("an end too many")?;
        f.used = true;
        let at = self.stack.len().checked_sub(f.results).ok_or("an empty stack")?;
        let args: Vec<BlockArg> = self.stack[at..].iter().map(|&v| v.into()).collect();
        let end = f.end;
        self.b.ins().jump(end, &args);
        Ok(())
    }

    #[expect(clippy::too_many_lines, reason = "one arm an instruction")]
    fn operator(&mut self, op: &Operator, hint: Option<bool>) -> Done {
        use Operator as O;
        if !self.live {
            return self.skip(op);
        }
        macro_rules! un {
            ($f:ident) => {{
                let x = self.pop()?;
                let v = self.b.ins().$f(x);
                self.push(v);
            }};
        }
        macro_rules! to {
            ($f:ident, $t:expr) => {{
                let x = self.pop()?;
                let v = self.b.ins().$f($t, x);
                self.push(v);
            }};
        }
        macro_rules! bin {
            ($f:ident) => {{
                let (x, y) = self.pop2()?;
                let v = self.b.ins().$f(x, y);
                self.push(v);
            }};
        }
        // On vectors of a type.
        macro_rules! vun {
            ($t:expr, $f:ident) => {{
                let x = self.popv($t)?;
                let v = self.b.ins().$f(x);
                self.pushv(v);
            }};
        }
        macro_rules! vbin {
            ($t:expr, $f:ident) => {{
                let (x, y) = self.pop2v($t)?;
                let v = self.b.ins().$f(x, y);
                self.pushv(v);
            }};
        }
        macro_rules! vshift {
            ($t:expr, $f:ident) => {{
                let n = self.pop()?;
                let x = self.popv($t)?;
                let v = self.b.ins().$f(x, n);
                self.pushv(v);
            }};
        }
        macro_rules! splat {
            ($t:expr) => {{
                let x = self.pop()?;
                let v = self.b.ins().splat($t, x);
                self.pushv(v);
            }};
        }
        macro_rules! lane {
            ($t:expr, $l:expr) => {{
                let x = self.popv($t)?;
                let v = self.b.ins().extractlane(x, $l);
                self.push(v);
            }};
        }
        macro_rules! set_lane {
            ($t:expr, $l:expr) => {{
                let y = self.pop()?;
                let x = self.popv($t)?;
                let v = self.b.ins().insertlane(x, y, $l);
                self.pushv(v);
            }};
        }
        macro_rules! narrow_load {
            ($f:ident, $t:expr, $m:expr) => {{
                let (at, o) = self.address($m.offset)?;
                let v = self.b.ins().$f($t, Self::MEM, at, o);
                self.push(v);
            }};
        }
        macro_rules! wide_load {
            ($f:ident, $m:expr) => {{
                let (at, o) = self.address($m.offset)?;
                let v = self.b.ins().$f(Self::MEM, at, o);
                self.push(v);
            }};
        }
        macro_rules! narrow_store {
            ($f:ident, $m:expr) => {{
                let v = self.pop()?;
                let (at, o) = self.address($m.offset)?;
                self.b.ins().$f(Self::MEM, v, at, o);
            }};
        }
        match *op {
            O::Nop => {}
            O::Block { blockty } => self.block(Kind::Block, blockty)?,
            O::Loop { blockty } => {
                let start = self.b.create_block();
                self.b.ins().jump(start, &[]);
                self.block(Kind::Loop(start), blockty)?;
                self.b.switch_to_block(start);
            }
            O::If { blockty } => {
                let cond = self.pop()?;
                let (then, other) = (self.b.create_block(), self.b.create_block());
                self.b.ins().brif(cond, then, &[], other, &[]);
                match hint {
                    Some(false) => self.b.set_cold_block(then),
                    Some(true) => self.b.set_cold_block(other),
                    None => {}
                }
                self.b.seal_block(then);
                self.b.seal_block(other);
                self.block(Kind::If(Some(other)), blockty)?;
                self.b.switch_to_block(then);
            }
            O::Else => self.other_side()?,
            O::End => self.end()?,
            O::Br { relative_depth } => {
                let (to, args) = self.target(relative_depth)?;
                self.b.ins().jump(to, &args);
                self.stop();
            }
            O::BrIf { relative_depth } => {
                let cond = self.pop()?;
                let (to, args) = self.target(relative_depth)?;
                let next = self.b.create_block();
                self.b.ins().brif(cond, to, &args, next, &[]);
                self.b.seal_block(next);
                if hint == Some(true) {
                    self.b.set_cold_block(next);
                }
                self.b.switch_to_block(next);
            }
            O::BrTable { ref targets } => {
                let index = self.pop()?;
                let call = |e: &mut Self, depth: u32| {
                    let (to, args) = e.target(depth)?;
                    Ok::<_, String>(e.b.func.dfg.block_call(to, &args))
                };
                let default = call(self, targets.default())?;
                let mut table = Vec::new();
                for t in targets.targets() {
                    table.push(call(self, t.map_err(text)?)?);
                }
                let table = self.b.create_jump_table(JumpTableData::new(default, &table));
                self.b.ins().br_table(index, table);
                self.stop();
            }
            O::Return => {
                let n = self.frames[0].results;
                let at = self.stack.len().checked_sub(n).ok_or("an empty stack")?;
                let results = self.stack[at..].to_vec();
                self.b.ins().return_(&results);
                self.stop();
            }
            O::Call { function_index: f } => {
                let ty = self.wasm.funcs[f as usize];
                let args = self.args(ty)?;
                let func = match self.called.iter().find(|c| c.0 == f) {
                    Some(c) => c.1,
                    None => {
                        let signature = self.sig(ty, false)?;
                        let name = UserExternalName::new(0, f);
                        let name = self.b.func.declare_imported_user_function(name);
                        let func = self.b.import_function(ExtFuncData {
                            name: ExternalName::user(name),
                            signature,
                            // Near enough for x86's calls, not for ARM's.
                            colocated: cfg!(target_arch = "x86_64"),
                            patchable: false,
                        });
                        self.called.push((f, func));
                        func
                    }
                };
                let call = self.b.ins().call(func, &args);
                self.stack.extend_from_slice(self.b.inst_results(call));
            }
            O::CallIndirect { type_index, .. } => {
                let func = self.pop()?;
                let args = self.args(type_index)?;
                let helper = self.constant(func).and_then(|f| self.helpers.iter().find(|h| h.0 == f));
                let (sig, at) = match helper {
                    Some(&(_, at)) => {
                        let at = self.b.ins().iconst(I64, at as i64);
                        (self.sig(type_index, true)?, at)
                    }
                    None => (self.sig(type_index, false)?, self.code(func)),
                };
                let call = self.b.ins().call_indirect(sig, at, &args);
                self.stack.extend_from_slice(self.b.inst_results(call));
            }
            O::ReturnCallIndirect { type_index, .. } => {
                let func = self.pop()?;
                let args = self.args(type_index)?;
                let (sig, at) = (self.sig(type_index, false)?, self.code(func));
                self.b.ins().return_call_indirect(sig, at, &args);
                self.stop();
            }
            O::Drop => {
                self.pop()?;
            }
            O::Select | O::TypedSelect { .. } => {
                let cond = self.pop()?;
                let (x, y) = self.pop2()?;
                let v = self.b.ins().select(cond, x, y);
                self.push(v);
            }
            O::LocalGet { local_index: i } => {
                let v = self.b.use_var(self.locals[i as usize]);
                self.push(v);
            }
            O::LocalSet { local_index: i } => {
                let v = self.pop()?;
                self.b.def_var(self.locals[i as usize], v);
            }
            O::LocalTee { local_index: i } => {
                let v = *self.stack.last().ok_or("an empty stack")?;
                self.b.def_var(self.locals[i as usize], v);
            }

            O::I32Load { memarg } => self.load(I32, memarg.offset)?,
            O::I64Load { memarg } => self.load(I64, memarg.offset)?,
            O::F32Load { memarg } => self.load(F32, memarg.offset)?,
            O::F64Load { memarg } => self.load(F64, memarg.offset)?,
            O::V128Load { memarg } => self.load(I8X16, memarg.offset)?,
            O::I32Load8S { memarg } => narrow_load!(sload8, I32, memarg),
            O::I32Load8U { memarg } => narrow_load!(uload8, I32, memarg),
            O::I32Load16S { memarg } => narrow_load!(sload16, I32, memarg),
            O::I32Load16U { memarg } => narrow_load!(uload16, I32, memarg),
            O::I64Load8S { memarg } => narrow_load!(sload8, I64, memarg),
            O::I64Load8U { memarg } => narrow_load!(uload8, I64, memarg),
            O::I64Load16S { memarg } => narrow_load!(sload16, I64, memarg),
            O::I64Load16U { memarg } => narrow_load!(uload16, I64, memarg),
            O::I64Load32S { memarg } => wide_load!(sload32, memarg),
            O::I64Load32U { memarg } => wide_load!(uload32, memarg),
            O::I32Store { memarg }
            | O::I64Store { memarg }
            | O::F32Store { memarg }
            | O::F64Store { memarg }
            | O::V128Store { memarg } => self.store(memarg.offset)?,
            O::I32Store8 { memarg } | O::I64Store8 { memarg } => narrow_store!(istore8, memarg),
            O::I32Store16 { memarg } | O::I64Store16 { memarg } => narrow_store!(istore16, memarg),
            O::I64Store32 { memarg } => narrow_store!(istore32, memarg),
            O::V128Load32Splat { memarg } => {
                self.load(F32, memarg.offset)?;
                splat!(F32X4);
            }
            O::V128Load64Splat { memarg } => {
                self.load(I64, memarg.offset)?;
                splat!(I64X2);
            }

            O::I32Const { value } => {
                let v = self.b.ins().iconst(I32, i64::from(value));
                self.push(v);
            }
            O::I64Const { value } => {
                let v = self.b.ins().iconst(I64, value);
                self.push(v);
            }
            O::F32Const { value } => {
                let v = self.b.ins().f32const(f32::from_bits(value.bits()));
                self.push(v);
            }
            O::F64Const { value } => {
                let v = self.b.ins().f64const(f64::from_bits(value.bits()));
                self.push(v);
            }
            O::V128Const { value } => {
                let c = self.b.func.dfg.constants.insert(value.bytes().to_vec().into());
                let v = self.b.ins().vconst(I8X16, c);
                self.push(v);
            }

            O::I32Eqz | O::I64Eqz => {
                let x = self.pop()?;
                let t = self.b.func.dfg.value_type(x);
                let zero = self.b.ins().iconst(t, 0);
                self.push(x);
                self.push(zero);
                self.icmp(IntCC::Equal)?;
            }
            O::I32Eq | O::I64Eq => self.icmp(IntCC::Equal)?,
            O::I32Ne | O::I64Ne => self.icmp(IntCC::NotEqual)?,
            O::I32LtS | O::I64LtS => self.icmp(IntCC::SignedLessThan)?,
            O::I32LtU | O::I64LtU => self.icmp(IntCC::UnsignedLessThan)?,
            O::I32GtS | O::I64GtS => self.icmp(IntCC::SignedGreaterThan)?,
            O::I32GtU | O::I64GtU => self.icmp(IntCC::UnsignedGreaterThan)?,
            O::I32LeS | O::I64LeS => self.icmp(IntCC::SignedLessThanOrEqual)?,
            O::I32LeU | O::I64LeU => self.icmp(IntCC::UnsignedLessThanOrEqual)?,
            O::I32GeS | O::I64GeS => self.icmp(IntCC::SignedGreaterThanOrEqual)?,
            O::I32GeU | O::I64GeU => self.icmp(IntCC::UnsignedGreaterThanOrEqual)?,
            O::F32Eq | O::F64Eq => self.fcmp(FloatCC::Equal)?,
            O::F32Ne | O::F64Ne => self.fcmp(FloatCC::NotEqual)?,
            O::F32Lt | O::F64Lt => self.fcmp(FloatCC::LessThan)?,
            O::F32Gt | O::F64Gt => self.fcmp(FloatCC::GreaterThan)?,
            O::F32Le | O::F64Le => self.fcmp(FloatCC::LessThanOrEqual)?,
            O::F32Ge | O::F64Ge => self.fcmp(FloatCC::GreaterThanOrEqual)?,

            O::I32Add | O::I64Add => bin!(iadd),
            O::I32Sub | O::I64Sub => bin!(isub),
            O::I32Mul | O::I64Mul => bin!(imul),
            O::I32DivS | O::I64DivS => bin!(sdiv),
            O::I32DivU | O::I64DivU => bin!(udiv),
            O::I32RemS | O::I64RemS => bin!(srem),
            O::I32RemU | O::I64RemU => bin!(urem),
            O::I32And | O::I64And => bin!(band),
            O::I32Or | O::I64Or => bin!(bor),
            O::I32Xor | O::I64Xor => bin!(bxor),
            O::I32Shl | O::I64Shl => bin!(ishl),
            O::I32ShrS | O::I64ShrS => bin!(sshr),
            O::I32ShrU | O::I64ShrU => bin!(ushr),
            O::I32Rotl | O::I64Rotl => bin!(rotl),
            O::I32Rotr | O::I64Rotr => bin!(rotr),
            O::I32Clz | O::I64Clz => un!(clz),
            O::I32Ctz | O::I64Ctz => un!(ctz),
            O::I32Popcnt | O::I64Popcnt => un!(popcnt),
            O::I32WrapI64 => to!(ireduce, I32),
            O::I64ExtendI32S => to!(sextend, I64),
            O::I64ExtendI32U => to!(uextend, I64),
            O::I32Extend8S => {
                to!(ireduce, ir::types::I8);
                to!(sextend, I32);
            }
            O::I32Extend16S => {
                to!(ireduce, ir::types::I16);
                to!(sextend, I32);
            }
            O::I64Extend8S => {
                to!(ireduce, ir::types::I8);
                to!(sextend, I64);
            }
            O::I64Extend16S => {
                to!(ireduce, ir::types::I16);
                to!(sextend, I64);
            }
            O::I64Extend32S => {
                to!(ireduce, I32);
                to!(sextend, I64);
            }

            O::F32Abs | O::F64Abs => un!(fabs),
            O::F32Neg | O::F64Neg => un!(fneg),
            O::F32Sqrt | O::F64Sqrt => un!(sqrt),
            O::F32Trunc | O::F64Trunc => un!(trunc),
            O::F32Floor | O::F64Floor => un!(floor),
            O::F32Ceil | O::F64Ceil => un!(ceil),
            O::F32Nearest | O::F64Nearest => un!(nearest),
            O::F32Add | O::F64Add => bin!(fadd),
            O::F32Sub | O::F64Sub => bin!(fsub),
            O::F32Mul | O::F64Mul => bin!(fmul),
            O::F32Div | O::F64Div => bin!(fdiv),
            O::F32Min | O::F64Min => bin!(fmin),
            O::F32Max | O::F64Max => bin!(fmax),
            O::F32Copysign | O::F64Copysign => bin!(fcopysign),
            O::F32DemoteF64 => to!(fdemote, F32),
            O::F64PromoteF32 => to!(fpromote, F64),
            O::F32ConvertI32S | O::F32ConvertI64S => to!(fcvt_from_sint, F32),
            O::F64ConvertI32S | O::F64ConvertI64S => to!(fcvt_from_sint, F64),
            O::F32ConvertI32U | O::F32ConvertI64U => to!(fcvt_from_uint, F32),
            O::F64ConvertI32U | O::F64ConvertI64U => to!(fcvt_from_uint, F64),
            O::I32TruncSatF32S | O::I32TruncSatF64S => to!(fcvt_to_sint_sat, I32),
            O::I64TruncSatF32S | O::I64TruncSatF64S => to!(fcvt_to_sint_sat, I64),
            O::I32TruncSatF32U | O::I32TruncSatF64U => to!(fcvt_to_uint_sat, I32),
            O::I64TruncSatF32U | O::I64TruncSatF64U => to!(fcvt_to_uint_sat, I64),
            O::I32ReinterpretF32 => self.reinterpret(I32)?,
            O::F32ReinterpretI32 => self.reinterpret(F32)?,
            O::I64ReinterpretF64 => self.reinterpret(I64)?,
            O::F64ReinterpretI64 => self.reinterpret(F64)?,

            O::I8x16Shuffle { lanes } => {
                let (x, y) = self.pop2()?;
                let mask = self.b.func.dfg.immediates.push(lanes.to_vec().into());
                let v = self.b.ins().shuffle(x, y, mask);
                self.push(v);
            }
            O::I8x16Splat => {
                to!(ireduce, ir::types::I8);
                splat!(I8X16);
            }
            O::I16x8Splat => {
                to!(ireduce, ir::types::I16);
                splat!(I16X8);
            }
            O::I32x4Splat => splat!(I32X4),
            O::I64x2Splat => splat!(I64X2),
            O::F32x4Splat => splat!(F32X4),
            O::F64x2Splat => splat!(F64X2),
            O::I32x4ExtractLane { lane } => lane!(I32X4, lane),
            O::I64x2ExtractLane { lane } => lane!(I64X2, lane),
            O::F32x4ExtractLane { lane } => lane!(F32X4, lane),
            O::F64x2ExtractLane { lane } => lane!(F64X2, lane),
            O::I32x4ReplaceLane { lane } => set_lane!(I32X4, lane),
            O::I64x2ReplaceLane { lane } => set_lane!(I64X2, lane),
            O::F32x4ReplaceLane { lane } => set_lane!(F32X4, lane),
            O::F64x2ReplaceLane { lane } => set_lane!(F64X2, lane),

            O::V128And => bin!(band),
            O::V128Or => bin!(bor),
            O::V128Xor => bin!(bxor),
            O::V128AndNot => bin!(band_not),
            O::V128Not => un!(bnot),
            O::V128Bitselect => {
                let c = self.pop()?;
                let (x, y) = self.pop2()?;
                let v = self.b.ins().bitselect(c, x, y);
                self.push(v);
            }
            O::V128AnyTrue => {
                let x = self.pop()?;
                let v = self.b.ins().vany_true(x);
                self.flag(v);
            }
            O::I32x4AllTrue => {
                let x = self.popv(I32X4)?;
                let v = self.b.ins().vall_true(x);
                self.flag(v);
            }
            O::I8x16Bitmask => {
                let x = self.popv(I8X16)?;
                let v = self.b.ins().vhigh_bits(I32, x);
                self.push(v);
            }
            O::I32x4Bitmask => {
                let x = self.popv(I32X4)?;
                let v = self.b.ins().vhigh_bits(I32, x);
                self.push(v);
            }
            O::I32x4Eq => self.vicmp(I32X4, IntCC::Equal)?,
            O::I32x4Ne => self.vicmp(I32X4, IntCC::NotEqual)?,
            O::I32x4LtS => self.vicmp(I32X4, IntCC::SignedLessThan)?,
            O::I32x4GtS => self.vicmp(I32X4, IntCC::SignedGreaterThan)?,
            O::I32x4LeS => self.vicmp(I32X4, IntCC::SignedLessThanOrEqual)?,
            O::I32x4GeS => self.vicmp(I32X4, IntCC::SignedGreaterThanOrEqual)?,
            O::F32x4Eq => self.vfcmp(F32X4, FloatCC::Equal)?,
            O::F32x4Lt => self.vfcmp(F32X4, FloatCC::LessThan)?,
            O::F32x4Gt => self.vfcmp(F32X4, FloatCC::GreaterThan)?,
            O::F32x4Ge => self.vfcmp(F32X4, FloatCC::GreaterThanOrEqual)?,
            O::F64x2Eq => self.vfcmp(F64X2, FloatCC::Equal)?,
            O::F64x2Lt => self.vfcmp(F64X2, FloatCC::LessThan)?,
            O::F64x2Gt => self.vfcmp(F64X2, FloatCC::GreaterThan)?,
            O::F64x2Ge => self.vfcmp(F64X2, FloatCC::GreaterThanOrEqual)?,
            O::I8x16Swizzle => bin!(swizzle),
            O::I8x16Eq => self.vicmp(I8X16, IntCC::Equal)?,
            O::I8x16GtS => self.vicmp(I8X16, IntCC::SignedGreaterThan)?,
            O::I16x8Eq => self.vicmp(I16X8, IntCC::Equal)?,
            O::I16x8GtS => self.vicmp(I16X8, IntCC::SignedGreaterThan)?,
            O::I8x16Add => vbin!(I8X16, iadd),
            O::I8x16AddSatS => vbin!(I8X16, sadd_sat),
            O::I8x16AddSatU => vbin!(I8X16, uadd_sat),
            O::I8x16Sub => vbin!(I8X16, isub),
            O::I8x16SubSatS => vbin!(I8X16, ssub_sat),
            O::I8x16SubSatU => vbin!(I8X16, usub_sat),
            O::I16x8Add => vbin!(I16X8, iadd),
            O::I16x8AddSatS => vbin!(I16X8, sadd_sat),
            O::I16x8AddSatU => vbin!(I16X8, uadd_sat),
            O::I16x8Sub => vbin!(I16X8, isub),
            O::I16x8SubSatS => vbin!(I16X8, ssub_sat),
            O::I16x8SubSatU => vbin!(I16X8, usub_sat),
            O::I16x8MinS => vbin!(I16X8, smin),
            O::I16x8MaxS => vbin!(I16X8, smax),
            O::I16x8Mul => vbin!(I16X8, imul),
            O::I16x8Q15MulrSatS => vbin!(I16X8, sqmul_round_sat),
            O::I16x8Ne => self.vicmp(I16X8, IntCC::NotEqual)?,
            O::I16x8LtS => self.vicmp(I16X8, IntCC::SignedLessThan)?,
            O::I16x8LtU => self.vicmp(I16X8, IntCC::UnsignedLessThan)?,
            O::I16x8ExtractLaneU { lane } => {
                lane!(I16X8, lane);
                to!(uextend, I32);
            }
            O::I16x8ExtractLaneS { lane } => {
                lane!(I16X8, lane);
                to!(sextend, I32);
            }
            O::I16x8ReplaceLane { lane } => {
                to!(ireduce, ir::types::I16);
                set_lane!(I16X8, lane);
            }
            O::I32x4ExtMulLowI16x8U | O::I32x4ExtMulHighI16x8U => {
                let (x, y) = self.pop2v(I16X8)?;
                let (x, y) = if matches!(op, O::I32x4ExtMulLowI16x8U) {
                    (self.b.ins().uwiden_low(x), self.b.ins().uwiden_low(y))
                } else {
                    (self.b.ins().uwiden_high(x), self.b.ins().uwiden_high(y))
                };
                let v = self.b.ins().imul(x, y);
                self.pushv(v);
            }
            O::I16x8Shl => vshift!(I16X8, ishl),
            O::I16x8ShrS => vshift!(I16X8, sshr),
            O::I16x8ShrU => vshift!(I16X8, ushr),
            O::I16x8NarrowI32x4S => vbin!(I32X4, snarrow),
            O::I8x16NarrowI16x8S => vbin!(I16X8, snarrow),
            O::I32x4ExtMulLowI16x8S | O::I32x4ExtMulHighI16x8S => {
                let (x, y) = self.pop2v(I16X8)?;
                let (x, y) = if matches!(op, O::I32x4ExtMulLowI16x8S) {
                    (self.b.ins().swiden_low(x), self.b.ins().swiden_low(y))
                } else {
                    (self.b.ins().swiden_high(x), self.b.ins().swiden_high(y))
                };
                let v = self.b.ins().imul(x, y);
                self.pushv(v);
            }
            O::I32x4Add => vbin!(I32X4, iadd),
            O::I32x4Sub => vbin!(I32X4, isub),
            O::I32x4Mul => vbin!(I32X4, imul),
            O::I32x4MinS => vbin!(I32X4, smin),
            O::I32x4MinU => vbin!(I32X4, umin),
            O::I32x4MaxS => vbin!(I32X4, smax),
            O::I32x4MaxU => vbin!(I32X4, umax),
            O::I32x4Abs => vun!(I32X4, iabs),
            O::I32x4Neg => vun!(I32X4, ineg),
            O::I32x4Shl => vshift!(I32X4, ishl),
            O::I32x4ShrS => vshift!(I32X4, sshr),
            O::I32x4ShrU => vshift!(I32X4, ushr),
            O::I64x2Add => vbin!(I64X2, iadd),
            O::I64x2Sub => vbin!(I64X2, isub),
            O::I64x2Shl => vshift!(I64X2, ishl),
            O::I64x2ShrS => vshift!(I64X2, sshr),
            O::I64x2ShrU => vshift!(I64X2, ushr),
            O::I64x2ExtendLowI32x4S => vun!(I32X4, swiden_low),
            O::I64x2ExtendHighI32x4S => vun!(I32X4, swiden_high),
            O::I64x2ExtendLowI32x4U => vun!(I32X4, uwiden_low),
            O::I64x2ExtendHighI32x4U => vun!(I32X4, uwiden_high),
            O::F32x4Neg => vun!(F32X4, fneg),
            O::F32x4Abs => vun!(F32X4, fabs),
            O::F32x4Sqrt => vun!(F32X4, sqrt),
            O::F32x4Trunc => vun!(F32X4, trunc),
            O::F32x4Add => vbin!(F32X4, fadd),
            O::F32x4Sub => vbin!(F32X4, fsub),
            O::F32x4Mul => vbin!(F32X4, fmul),
            O::F32x4Div => vbin!(F32X4, fdiv),
            O::F32x4Min => vbin!(F32X4, fmin),
            O::F32x4Max => vbin!(F32X4, fmax),
            O::F64x2Neg => vun!(F64X2, fneg),
            O::F64x2Abs => vun!(F64X2, fabs),
            O::F64x2Sqrt => vun!(F64X2, sqrt),
            O::F64x2Add => vbin!(F64X2, fadd),
            O::F64x2Sub => vbin!(F64X2, fsub),
            O::F64x2Mul => vbin!(F64X2, fmul),
            O::F64x2Div => vbin!(F64X2, fdiv),
            O::F64x2Min => vbin!(F64X2, fmin),
            O::F64x2Max => vbin!(F64X2, fmax),
            O::F32x4DemoteF64x2Zero => vun!(F64X2, fvdemote),
            O::F64x2PromoteLowF32x4 => vun!(F32X4, fvpromote_low),
            O::F64x2ConvertLowI32x4S => {
                let x = self.popv(I32X4)?;
                let x = self.b.ins().swiden_low(x);
                let v = self.b.ins().fcvt_from_sint(F64X2, x);
                self.pushv(v);
            }
            O::F32x4ConvertI32x4S => {
                let x = self.popv(I32X4)?;
                let v = self.b.ins().fcvt_from_sint(F32X4, x);
                self.pushv(v);
            }
            O::I32x4TruncSatF32x4S => {
                let x = self.popv(F32X4)?;
                let v = self.b.ins().fcvt_to_sint_sat(I32X4, x);
                self.pushv(v);
            }
            ref op => return Err(format!("not translated: {op:?}")),
        }
        Ok(())
    }

    fn reinterpret(&mut self, t: Type) -> Done {
        let x = self.pop()?;
        let v = self.b.ins().bitcast(t, MemFlagsData::new(), x);
        self.push(v);
        Ok(())
    }
}
