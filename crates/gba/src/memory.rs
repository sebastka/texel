//! A memory of a fixed size, kept in save states as one run of bytes.

use serde::de::{Error, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Clone)]
pub struct Memory<const N: usize>(pub Box<[u8; N]>);

impl<const N: usize> Default for Memory<N> {
    fn default() -> Self {
        // (Made in place: the stack of a WebAssembly thread is small.)
        Self(vec![0; N].into_boxed_slice().try_into().expect("of that size"))
    }
}

/// `N` is a power of two, here and for the others below; for video memory,
/// see `Ppu::place`.
impl<const N: usize> Memory<N> {
    #[inline(always)]
    pub fn read8(&self, at: u32) -> u32 {
        u32::from(self.0[at as usize & (N - 1)])
    }

    #[inline(always)]
    pub fn read16(&self, at: u32) -> u32 {
        let at = at as usize & (N - 2);
        u32::from(u16::from_le_bytes([self.0[at], self.0[at + 1]]))
    }

    #[inline(always)]
    pub fn read32(&self, at: u32) -> u32 {
        let at = at as usize & (N - 4);
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    #[inline(always)]
    pub fn write8(&mut self, at: u32, v: u8) {
        self.0[at as usize & (N - 1)] = v;
    }

    #[inline(always)]
    pub fn write16(&mut self, at: u32, v: u16) {
        let at = at as usize & (N - 2);
        self.0[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }

    #[inline(always)]
    pub fn write32(&mut self, at: u32, v: u32) {
        let at = at as usize & (N - 4);
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
}

impl<const N: usize> Serialize for Memory<N> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_bytes(&self.0[..])
    }
}

impl<'de, const N: usize> Deserialize<'de> for Memory<N> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Bytes<const N: usize>;
        impl<const N: usize> Visitor<'_> for Bytes<N> {
            type Value = Memory<N>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{N} bytes")
            }

            fn visit_bytes<E: Error>(self, v: &[u8]) -> Result<Memory<N>, E> {
                let bytes: Box<[u8]> = v.into();
                bytes
                    .try_into()
                    .map(Memory)
                    .map_err(|_| E::invalid_length(v.len(), &self))
            }
        }
        from.deserialize_bytes(Bytes)
    }
}

/// As many bytes as there are, for what has no fixed size (`serde`'s `with`).
pub mod bytes {
    use super::{Deserializer, Error, Serializer, Visitor};

    pub fn serialize<S: Serializer>(v: &[u8], to: S) -> Result<S::Ok, S::Error> {
        to.serialize_bytes(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
        struct Bytes;
        impl Visitor<'_> for Bytes {
            type Value = Vec<u8>;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bytes")
            }

            fn visit_bytes<E: Error>(self, v: &[u8]) -> Result<Vec<u8>, E> {
                Ok(v.to_vec())
            }
        }
        from.deserialize_bytes(Bytes)
    }
}
