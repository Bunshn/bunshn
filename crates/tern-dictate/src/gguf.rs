//! Minimal GGUF v3 reader: metadata and tensor descriptors over one in-memory file.

use std::collections::HashMap;

use crate::Error;

#[derive(Debug, Clone)]
pub enum Meta {
    Int(i64),
    Float,
    Bool(bool),
    Str(String),
    Arr(Vec<Meta>),
}

/// Tensor element types this model uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    F32,
    F16,
    /// Blocks of 32: an f16 scale and 32 i8 values (34 bytes).
    Q8_0,
}

#[derive(Debug, Clone)]
pub struct Tensor {
    pub kind: Kind,
    /// GGML order: `dims[0]` is the fastest-varying (a row's length).
    pub dims: Vec<usize>,
    /// Absolute byte range in the file.
    pub start: usize,
    pub end: usize,
}

impl Tensor {
    pub fn elems(&self) -> usize {
        self.dims.iter().product()
    }
}

pub struct Gguf {
    pub meta: HashMap<String, Meta>,
    pub tensors: HashMap<String, Tensor>,
}

struct Cur<'a> {
    b: &'a [u8],
    o: usize,
}

impl Cur<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], Error> {
        let s = self
            .b
            .get(self.o..self.o + n)
            .ok_or_else(|| Error::Format("truncated GGUF header".into()))?;
        self.o += n;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn str(&mut self) -> Result<String, Error> {
        let n = self.u64()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    fn val(&mut self, t: u32) -> Result<Meta, Error> {
        let n = |b: &[u8]| {
            let mut a = [0u8; 8];
            a[..b.len()].copy_from_slice(b);
            a
        };
        Ok(match t {
            0 => Meta::Int(self.take(1)?[0] as i64),
            1 => Meta::Int(self.take(1)?[0] as i8 as i64),
            2 => Meta::Int(u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as i64),
            3 => Meta::Int(i16::from_le_bytes(self.take(2)?.try_into().unwrap()) as i64),
            4 => Meta::Int(self.u32()? as i64),
            5 => Meta::Int(self.u32()? as i32 as i64),
            6 => {
                self.take(4)?;
                Meta::Float
            }
            7 => Meta::Bool(self.take(1)?[0] != 0),
            8 => Meta::Str(self.str()?),
            9 => {
                let at = self.u32()?;
                let len = self.u64()? as usize;
                let mut v = Vec::with_capacity(len.min(1 << 20));
                for _ in 0..len {
                    v.push(self.val(at)?);
                }
                Meta::Arr(v)
            }
            10 => Meta::Int(self.u64()? as i64),
            11 => Meta::Int(i64::from_le_bytes(n(self.take(8)?))),
            12 => {
                self.take(8)?;
                Meta::Float
            }
            _ => return Err(Error::Format(format!("unknown GGUF value type {t}"))),
        })
    }
}

impl Gguf {
    pub fn parse(b: &[u8]) -> Result<Self, Error> {
        if b.get(..4) != Some(b"GGUF") {
            return Err(Error::Format("not a GGUF file".into()));
        }
        let mut c = Cur { b, o: 4 };
        let version = c.u32()?;
        if version < 2 {
            return Err(Error::Format(format!("GGUF version {version} unsupported")));
        }
        let n_tensors = c.u64()? as usize;
        let n_kv = c.u64()? as usize;
        let mut meta = HashMap::new();
        for _ in 0..n_kv {
            let k = c.str()?;
            let t = c.u32()?;
            meta.insert(k, c.val(t)?);
        }
        let mut raw = Vec::with_capacity(n_tensors);
        for _ in 0..n_tensors {
            let name = c.str()?;
            let nd = c.u32()? as usize;
            let mut dims = Vec::with_capacity(nd);
            for _ in 0..nd {
                dims.push(c.u64()? as usize);
            }
            let t = c.u32()?;
            let off = c.u64()? as usize;
            raw.push((name, dims, t, off));
        }
        let align = match meta.get("general.alignment") {
            Some(Meta::Int(a)) if *a > 0 => *a as usize,
            _ => 32,
        };
        let data = c.o.div_ceil(align) * align;
        let mut tensors = HashMap::new();
        for (name, dims, t, off) in raw {
            let kind = match t {
                0 => Kind::F32,
                1 => Kind::F16,
                8 => Kind::Q8_0,
                _ => {
                    return Err(Error::Format(format!(
                        "tensor {name}: GGML type {t} unsupported"
                    )));
                }
            };
            let elems: usize = dims.iter().product();
            let bytes = match kind {
                Kind::F32 => elems * 4,
                Kind::F16 => elems * 2,
                Kind::Q8_0 => elems / 32 * 34,
            };
            let start = data + off;
            if start + bytes > b.len() {
                return Err(Error::Format(format!(
                    "tensor {name} runs past the file end"
                )));
            }
            tensors.insert(
                name,
                Tensor {
                    kind,
                    dims,
                    start,
                    end: start + bytes,
                },
            );
        }
        Ok(Self { meta, tensors })
    }

    pub fn tensor(&self, name: &str) -> Result<&Tensor, Error> {
        self.tensors
            .get(name)
            .ok_or_else(|| Error::Format(format!("missing tensor {name}")))
    }

    pub fn int(&self, key: &str) -> Result<i64, Error> {
        match self.meta.get(key) {
            Some(Meta::Int(v)) => Ok(*v),
            Some(Meta::Bool(v)) => Ok(*v as i64),
            _ => Err(Error::Format(format!("missing metadata {key}"))),
        }
    }

    pub fn strings(&self, key: &str) -> Result<Vec<String>, Error> {
        match self.meta.get(key) {
            Some(Meta::Arr(v)) => Ok(v
                .iter()
                .map(|m| match m {
                    Meta::Str(s) => s.clone(),
                    _ => String::new(),
                })
                .collect()),
            _ => Err(Error::Format(format!("missing metadata {key}"))),
        }
    }

    pub fn ints(&self, key: &str) -> Result<Vec<i64>, Error> {
        match self.meta.get(key) {
            Some(Meta::Arr(v)) => Ok(v
                .iter()
                .map(|m| match m {
                    Meta::Int(i) => *i,
                    _ => 0,
                })
                .collect()),
            _ => Err(Error::Format(format!("missing metadata {key}"))),
        }
    }
}

/// IEEE half to f32.
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) as u32) << 31;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = match (exp, man) {
        (0, 0) => sign,
        (0, m) => {
            // Subnormal: normalise.
            let mut e = 127 - 15 + 1;
            let mut m = m;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x3ff) << 13)
        }
        (0x1f, m) => sign | 0x7f80_0000 | (m << 13),
        (e, m) => sign | ((e + 127 - 15) << 23) | (m << 13),
    };
    f32::from_bits(bits)
}

/// Any supported tensor as f32 values.
pub fn to_f32(b: &[u8], t: &Tensor) -> Vec<f32> {
    let s = &b[t.start..t.end];
    match t.kind {
        Kind::F32 => s
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect(),
        Kind::F16 => s
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| f16_to_f32(u16::from_le_bytes(*c)))
            .collect(),
        Kind::Q8_0 => {
            let mut out = vec![0.; t.elems()];
            for (blk, o) in s
                .as_chunks::<34>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<32>().0)
            {
                dequant_block(blk, o);
            }
            out
        }
    }
}

#[inline(always)]
pub fn dequant_block(blk: &[u8], out: &mut [f32]) {
    let d = f16_to_f32(u16::from_le_bytes([blk[0], blk[1]]));
    for (o, &q) in out.iter_mut().zip(&blk[2..34]) {
        *o = d * (q as i8) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_floats() {
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert_eq!(f16_to_f32(0x7bff), 65504.0);
        assert_eq!(f16_to_f32(0x0001), 2f32.powi(-24));
        assert!(f16_to_f32(0x7c00).is_infinite());
    }
}
