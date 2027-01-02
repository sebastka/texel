//! WebAssembly as the compilers write it: the encoder of `texel-ps1`, with
//! the instructions only used here, and locals given as they are needed.

pub use texel_ps1::jit::wasm::{Code, FuncType, I32, I64, module_of, op, uleb};

pub const F32: u8 = 0x7D;
pub const F64: u8 = 0x7C;

/// More opcodes.
pub mod op2 {
    pub const F32_LOAD: u8 = 0x2A;
    pub const F64_LOAD: u8 = 0x2B;
    pub const F32_STORE: u8 = 0x38;
    pub const F64_STORE: u8 = 0x39;
    pub const F32_CONST: u8 = 0x43;
    pub const F64_CONST: u8 = 0x44;
    pub const I64_GE_U: u8 = 0x5A;
    pub const F32_EQ: u8 = 0x5B;
    pub const F64_EQ: u8 = 0x61;
    pub const I64_DIV_S: u8 = 0x7F;
    pub const I64_DIV_U: u8 = 0x80;
    pub const I64_REM_S: u8 = 0x81;
    pub const I64_REM_U: u8 = 0x82;
    pub const I64_ROTL: u8 = 0x89;
    pub const F32_ABS: u8 = 0x8B;
    pub const F32_ADD: u8 = 0x92;
    pub const F64_ABS: u8 = 0x99;
    pub const F64_ADD: u8 = 0xA0;
    pub const F32_CONVERT_I32_S: u8 = 0xB2;
    pub const F32_DEMOTE_F64: u8 = 0xB6;
    pub const F64_CONVERT_I32_S: u8 = 0xB7;
    pub const F64_PROMOTE_F32: u8 = 0xBB;
    /// After `0xFC`.
    pub const I32_TRUNC_SAT_F32_S: u8 = 0;
    pub const I32_TRUNC_SAT_F64_S: u8 = 2;
}

/// A function being written, and its locals after its parameters.
pub struct Function {
    pub code: Code,
    pub locals: Vec<(u32, u8)>,
    params: u32,
}

impl Function {
    pub fn new(params: u32) -> Self {
        Self {
            code: Code::default(),
            locals: Vec::new(),
            params,
        }
    }

    pub fn local(&mut self, kind: u8) -> u32 {
        self.locals.push((1, kind));
        self.params + self.locals.len() as u32 - 1
    }
}

pub const V128: u8 = 0x7B;

/// Opcodes on eight lanes and the like, after `0xFD`.
pub mod simd {
    pub const LOAD: u32 = 0x00;
    pub const LOAD32_SPLAT: u32 = 0x09;
    pub const LOAD64_SPLAT: u32 = 0x0A;
    pub const STORE: u32 = 0x0B;
    pub const CONST: u32 = 0x0C;
    pub const SHUFFLE: u32 = 0x0D;
    pub const SPLAT8: u32 = 0x0F;
    pub const SPLAT: u32 = 0x10;
    pub const LANE_S: u32 = 0x18;
    pub const LANE_U: u32 = 0x19;
    pub const REPLACE: u32 = 0x1A;
    pub const LANE32: u32 = 0x1B;
    pub const LANE64: u32 = 0x1D;
    pub const EQ: u32 = 0x2D;
    pub const NE: u32 = 0x2E;
    pub const LT_S: u32 = 0x2F;
    pub const LT_U: u32 = 0x30;
    pub const GT_S: u32 = 0x31;
    pub const NOT: u32 = 0x4D;
    pub const AND: u32 = 0x4E;
    pub const AND_NOT: u32 = 0x4F;
    pub const OR: u32 = 0x50;
    pub const XOR: u32 = 0x51;
    pub const BITSELECT: u32 = 0x52;
    pub const BITMASK8: u32 = 0x64;
    pub const NARROW8: u32 = 0x65;
    pub const MUL_ROUND: u32 = 0x82;
    pub const NARROW: u32 = 0x85;
    pub const SHL: u32 = 0x8B;
    pub const SHR_S: u32 = 0x8C;
    pub const SHR_U: u32 = 0x8D;
    pub const ADD: u32 = 0x8E;
    pub const ADD_SAT: u32 = 0x8F;
    pub const SUB: u32 = 0x91;
    pub const SUB_SAT: u32 = 0x92;
    pub const MUL: u32 = 0x95;
    pub const MIN_S: u32 = 0x96;
    pub const MAX_S: u32 = 0x98;
    pub const SHL32: u32 = 0xAB;
    pub const SHR32_S: u32 = 0xAC;
    pub const ADD32: u32 = 0xAE;
    pub const MUL_LOW_S: u32 = 0xBC;
    pub const MUL_HIGH_S: u32 = 0xBD;
    pub const MUL_LOW_U: u32 = 0xBE;
    pub const MUL_HIGH_U: u32 = 0xBF;
}

/// What `Code` does not have.
pub trait More {
    fn f32_const(&mut self, v: f32) -> &mut Self;
    fn f64_const(&mut self, v: f64) -> &mut Self;
    fn trunc_sat(&mut self, which: u8) -> &mut Self;
    fn simd(&mut self, op: u32) -> &mut Self;
    fn simd_mem(&mut self, op: u32, align: u32, offset: u32) -> &mut Self;
    fn lane(&mut self, op: u32, lane: u8) -> &mut Self;
    fn shuffle(&mut self, from: [u8; 16]) -> &mut Self;
    fn v_const(&mut self, lanes: [u16; 8]) -> &mut Self;
}

impl More for Code {
    fn f32_const(&mut self, v: f32) -> &mut Self {
        self.op(op2::F32_CONST);
        self.bytes.extend(v.to_le_bytes());
        self
    }

    fn f64_const(&mut self, v: f64) -> &mut Self {
        self.op(op2::F64_CONST);
        self.bytes.extend(v.to_le_bytes());
        self
    }

    fn trunc_sat(&mut self, which: u8) -> &mut Self {
        self.op(0xFC).op(which)
    }

    fn simd(&mut self, op: u32) -> &mut Self {
        self.op(0xFD);
        uleb(&mut self.bytes, op.into());
        self
    }

    fn simd_mem(&mut self, op: u32, align: u32, offset: u32) -> &mut Self {
        self.simd(op);
        uleb(&mut self.bytes, align.into());
        uleb(&mut self.bytes, offset.into());
        self
    }

    fn lane(&mut self, op: u32, lane: u8) -> &mut Self {
        self.simd(op).op(lane)
    }

    fn shuffle(&mut self, from: [u8; 16]) -> &mut Self {
        self.simd(simd::SHUFFLE);
        self.bytes.extend(from);
        self
    }

    fn v_const(&mut self, lanes: [u16; 8]) -> &mut Self {
        self.simd(simd::CONST);
        lanes.iter().for_each(|l| self.bytes.extend(l.to_le_bytes()));
        self
    }
}
