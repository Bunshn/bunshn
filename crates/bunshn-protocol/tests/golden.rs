//! Golden bytes: one sample value per variant of every wire enum, encoded with postcard and
//! compared with `tests/golden.txt`. A reordered variant or field, or a field inserted
//! mid-struct, changes the bytes and fails here.
//!
//! The samples are built by a deserializer that fills every field with a distinct value, so
//! new variants are covered without writing them out. Appending a variant adds a line;
//! appending a field to the end of a struct changes the lines that carry it. After a deliberate
//! change, regenerate and review the diff:
//!
//! ```sh
//! BUNSHN_UPDATE_GOLDEN=1 cargo test -p bunshn-protocol --test golden
//! ```

use std::fmt::Write as _;

use bunshn_protocol::{ClientMsg, EphemeralEvent, Event, Request, Response, ServerMsg};
use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, Visitor};
use serde::{Deserialize, Serialize};

const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden.txt");

#[test]
fn wire_bytes_match_the_golden_file() {
    let mut out = String::new();
    lines::<ClientMsg>(&mut out);
    lines::<ServerMsg>(&mut out);
    lines::<Request>(&mut out);
    lines::<Response>(&mut out);
    lines::<Event>(&mut out);
    lines::<EphemeralEvent>(&mut out);
    if std::env::var_os("BUNSHN_UPDATE_GOLDEN").is_some() {
        std::fs::write(FILE, &out).unwrap();
        return;
    }
    let want = std::fs::read_to_string(FILE)
        .unwrap_or_default()
        .replace("\r\n", "\n");
    let want: Vec<&str> = want.lines().collect();
    let got: Vec<&str> = out.lines().collect();
    for line in &want {
        assert!(
            got.contains(line),
            "wire bytes changed (a reorder or mid-struct insert breaks old peers):\n  \
             was {line}\n  now {}\nIf deliberate, regenerate with BUNSHN_UPDATE_GOLDEN=1",
            got.iter()
                .find(|g| g.split(' ').next() == line.split(' ').next())
                .unwrap_or(&"(gone)")
        );
    }
    for line in &got {
        assert!(
            want.contains(line),
            "no golden bytes for {line}\nRegenerate with BUNSHN_UPDATE_GOLDEN=1"
        );
    }
}

/// `Enum::Variant hex` for each variant of `T`.
fn lines<T: DeserializeOwned + Serialize>(out: &mut String) {
    let mut i = 0;
    loop {
        let mut g = Gen {
            n: 0,
            depth: 0,
            top: Some(i),
            name: String::new(),
            count: 0,
        };
        let value = T::deserialize(&mut g).unwrap();
        let bytes = postcard::to_stdvec(&value).unwrap();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        writeln!(out, "{} {hex}", g.name).unwrap();
        i += 1;
        if i == g.count {
            return;
        }
    }
}

/// Builds a sample of any serde type: variant `top` of the outermost enum, variant 0 of the
/// rest, a distinct number or string for each leaf, one element per list.
struct Gen {
    n: u64,
    depth: u32,
    top: Option<u32>,
    /// `Enum::Variant` of the outermost enum.
    name: String,
    /// The outermost enum's number of variants.
    count: u32,
}

impl Gen {
    fn next(&mut self) -> u64 {
        self.n += 1;
        self.n
    }
}

type Error = de::value::Error;

macro_rules! num {
    ($($f:ident $v:ident $t:ty),*) => {$(
        fn $f<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
            let n = self.next();
            v.$v(n as $t)
        }
    )*};
}

impl<'de> de::Deserializer<'de> for &mut Gen {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(de::Error::custom(
            "self-describing types are not on the wire",
        ))
    }

    num!(
        deserialize_u8 visit_u8 u8, deserialize_u16 visit_u16 u16,
        deserialize_u32 visit_u32 u32, deserialize_u64 visit_u64 u64,
        deserialize_i8 visit_i8 i8, deserialize_i16 visit_i16 i16
    );

    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let n = self.next();
        v.visit_i32(-(n as i32))
    }

    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let n = self.next();
        v.visit_i64(-(n as i64))
    }

    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let n = self.next();
        v.visit_f32(n as f32 + 0.5)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let n = self.next();
        v.visit_f64(n as f64 + 0.25)
    }

    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let n = self.next();
        v.visit_bool(n % 2 == 1)
    }

    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        v.visit_char('c')
    }

    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_string(v)
    }

    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let n = self.next();
        v.visit_string(format!("s{n}"))
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_byte_buf(v)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let n = self.next();
        v.visit_byte_buf(vec![n as u8])
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        // Bounded, in case a type ever nests itself.
        if self.depth > 4 {
            return v.visit_none();
        }
        self.depth += 1;
        let r = v.visit_some(&mut *self);
        self.depth -= 1;
        r
    }

    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        v.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let left = usize::from(self.depth <= 4);
        self.depth += 1;
        let r = v.visit_seq(Seq {
            g: &mut *self,
            left,
        });
        self.depth -= 1;
        r
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, Error> {
        v.visit_seq(Seq { g: self, left: len })
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_seq(Seq { g: self, left: len })
    }

    fn deserialize_map<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(de::Error::custom(
            "no maps on the wire yet: teach Gen to make one",
        ))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_seq(Seq {
            g: self,
            left: fields.len(),
        })
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        let i = match self.top.take() {
            Some(i) => {
                self.name = format!("{name}::{}", variants[i as usize]);
                self.count = variants.len() as u32;
                i
            }
            None => 0,
        };
        v.visit_enum(Enum { g: self, i })
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(de::Error::custom(
            "identifiers only name enum variants here",
        ))
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        v.visit_unit()
    }

    fn is_human_readable(&self) -> bool {
        false
    }
}

struct Seq<'a> {
    g: &'a mut Gen,
    left: usize,
}

impl<'de> de::SeqAccess<'de> for Seq<'_> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Error> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(&mut *self.g).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

struct Enum<'a> {
    g: &'a mut Gen,
    i: u32,
}

impl<'de, 'a> de::EnumAccess<'de> for Enum<'a> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<(T::Value, Self), Error> {
        let d: de::value::U32Deserializer<Error> = self.i.into_deserializer();
        Ok((seed.deserialize(d)?, self))
    }
}

impl<'de> de::VariantAccess<'de> for Enum<'_> {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Error> {
        seed.deserialize(self.g)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, Error> {
        v.visit_seq(Seq {
            g: self.g,
            left: len,
        })
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_seq(Seq {
            g: self.g,
            left: fields.len(),
        })
    }
}

/// The generator itself must be stable, or every line would change at once.
#[test]
fn generator_is_deterministic() {
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    enum E {
        A,
        B {
            x: u32,
            s: String,
            o: Option<Vec<i64>>,
        },
    }
    let mut g = Gen {
        n: 0,
        depth: 0,
        top: Some(1),
        name: String::new(),
        count: 0,
    };
    let e = E::deserialize(&mut g).unwrap();
    assert_eq!(
        e,
        E::B {
            x: 1,
            s: "s2".into(),
            o: Some(vec![-3]),
        }
    );
    assert_eq!((g.name.as_str(), g.count), ("E::B", 2));
}
