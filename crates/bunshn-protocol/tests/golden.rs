//! Golden bytes: one sample value per variant of every wire enum, encoded with postcard and
//! compared with `tests/golden.txt`. A reordered variant or field, or a field inserted
//! mid-struct, changes the bytes and fails here.
//!
//! The samples are built by a deserializer that derives each leaf from its field name, so
//! swapping two fields of the same type changes the bytes too. Nested enums are sampled once
//! per variant (`Outer::Variant>Nested::Variant` lines). New variants are covered without
//! writing them out. Appending a variant adds a line; appending a field to the end of a struct
//! changes the lines that carry it. After a deliberate change, regenerate and review the diff:
//!
//! ```sh
//! BUNSHN_UPDATE_GOLDEN=1 cargo test -p bunshn-protocol --test golden
//! ```

use std::collections::VecDeque;
use std::fmt::Write as _;

use bunshn_protocol::{ClientMsg, EphemeralEvent, Event, Request, Response, ServerMsg};
use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, Visitor};
use serde::{Deserialize, Serialize};

const FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden.txt");

#[test]
fn wire_bytes_match_the_golden_file() {
    let mut out = String::new();
    // Top-level enums get their own lines, so they are not resampled where they nest.
    let mut seen = vec![
        "ClientMsg",
        "ServerMsg",
        "Request",
        "Response",
        "Event",
        "EphemeralEvent",
    ];
    lines::<ClientMsg>(&mut out, &mut seen);
    lines::<ServerMsg>(&mut out, &mut seen);
    lines::<Request>(&mut out, &mut seen);
    lines::<Response>(&mut out, &mut seen);
    lines::<Event>(&mut out, &mut seen);
    lines::<EphemeralEvent>(&mut out, &mut seen);
    // The --stdio version refusal is a `Response` carrying `Err(ProtoError)`: pin it.
    assert!(out.contains("ServerMsg::Response>Result::Err "), "{out}");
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

/// A nested enum forced to one variant: (enum, index, variant).
type Pick = (&'static str, u32, &'static str);

/// `Enum::Variant hex` for each variant of `T`, then `Enum::Variant>Nested::Variant hex` for
/// each other variant of every nested enum not yet in `seen`. Breadth first, so enums reachable
/// only through a later variant of another nested enum are covered too.
fn lines<T: DeserializeOwned + Serialize>(out: &mut String, seen: &mut Vec<&'static str>) {
    let mut queue: VecDeque<(u32, Vec<Pick>)> = VecDeque::from([(0, Vec::new())]);
    let mut first = true;
    while let Some((top, picks)) = queue.pop_front() {
        let mut g = Gen::new(top, picks.clone());
        let value = T::deserialize(&mut g).unwrap();
        let bytes = postcard::to_stdvec(&value).unwrap();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut label = g.name.clone();
        for (e, _, v) in &picks {
            write!(label, ">{e}::{v}").unwrap();
        }
        writeln!(out, "{label} {hex}").unwrap();
        if first {
            first = false;
            queue.extend((1..g.count).map(|i| (i, Vec::new())));
        }
        for (e, variants) in g.met {
            if seen.contains(&e) {
                continue;
            }
            seen.push(e);
            for (v, name) in variants.iter().enumerate().skip(1) {
                let mut p = picks.clone();
                p.push((e, v as u32, name));
                queue.push_back((top, p));
            }
        }
    }
}

/// Builds a sample of any serde type: variant `top` of the outermost enum, the picked variant
/// (else 0) of nested enums, one element per list, and each leaf derived from its field name.
struct Gen {
    depth: u32,
    top: Option<u32>,
    /// `Enum::Variant` of the outermost enum.
    name: String,
    /// The outermost enum's number of variants.
    count: u32,
    /// The field (or variant) the next leaf belongs to.
    field: &'static str,
    picks: Vec<Pick>,
    /// Nested enums met, in order.
    met: Vec<(&'static str, &'static [&'static str])>,
}

impl Gen {
    fn new(top: u32, picks: Vec<Pick>) -> Self {
        Gen {
            depth: 0,
            top: Some(top),
            name: String::new(),
            count: 0,
            field: "",
            picks,
            met: Vec::new(),
        }
    }

    /// FNV-1a of the field name, kept to 20 bits so the varints stay short.
    fn next(&mut self) -> u64 {
        let h = self.field.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        h & 0xf_ffff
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
        v.visit_f32((n % 1000) as f32 + 0.5)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        let n = self.next();
        v.visit_f64((n % 1000) as f64 + 0.25)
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
        v.visit_string(self.field.to_owned())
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
        let r = v.visit_seq(Seq::new(&mut *self, left, &[]));
        self.depth -= 1;
        r
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, Error> {
        v.visit_seq(Seq::new(self, len, &[]))
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_seq(Seq::new(self, len, &[]))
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
        v.visit_seq(Seq::new(self, fields.len(), fields))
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
            None => {
                if !self.met.iter().any(|(n, _)| *n == name) {
                    self.met.push((name, variants));
                }
                self.picks.iter().find(|p| p.0 == name).map_or(0, |p| p.1)
            }
        };
        self.field = variants[i as usize];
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
    /// Struct field names, so each element knows its field; empty for lists and tuples.
    fields: &'static [&'static str],
    i: usize,
}

impl<'a> Seq<'a> {
    fn new(g: &'a mut Gen, left: usize, fields: &'static [&'static str]) -> Self {
        Seq {
            g,
            left,
            fields,
            i: 0,
        }
    }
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
        if let Some(f) = self.fields.get(self.i) {
            self.g.field = f;
        }
        self.i += 1;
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
        v.visit_seq(Seq::new(self.g, len, &[]))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_seq(Seq::new(self.g, fields.len(), fields))
    }
}

fn sample<T: DeserializeOwned + Serialize>(picks: Vec<Pick>) -> Vec<u8> {
    postcard::to_stdvec(&T::deserialize(&mut Gen::new(0, picks)).unwrap()).unwrap()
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
    let mut g = Gen::new(1, Vec::new());
    let e = E::deserialize(&mut g).unwrap();
    assert_eq!(e, E::deserialize(&mut Gen::new(1, Vec::new())).unwrap());
    let E::B { s, o, .. } = &e else {
        panic!("{e:?}")
    };
    assert_eq!((s.as_str(), o.as_ref().map(Vec::len)), ("s", Some(1)));
    assert_eq!((g.name.as_str(), g.count), ("E::B", 2));
}

/// Swapping two adjacent fields of the same type must change the bytes.
#[test]
fn same_type_field_swap_changes_bytes() {
    #[derive(Serialize, Deserialize)]
    enum A {
        V {
            a: String,
            b: String,
            x: u64,
            y: u64,
        },
    }
    #[derive(Serialize, Deserialize)]
    enum B {
        V {
            b: String,
            a: String,
            x: u64,
            y: u64,
        },
    }
    #[derive(Serialize, Deserialize)]
    enum C {
        V {
            a: String,
            b: String,
            y: u64,
            x: u64,
        },
    }
    assert_ne!(sample::<A>(vec![]), sample::<B>(vec![]));
    assert_ne!(sample::<A>(vec![]), sample::<C>(vec![]));
}

/// Every variant of a nested enum gets a line, so reordering it changes the bytes.
#[test]
fn nested_enum_reorder_changes_bytes() {
    #[derive(Serialize, Deserialize)]
    enum P {
        X,
        Y,
    }
    #[derive(Serialize, Deserialize)]
    enum Q {
        Y,
        X,
    }
    #[derive(Serialize, Deserialize)]
    enum A {
        V(P),
    }
    #[derive(Serialize, Deserialize)]
    enum B {
        V(Q),
    }
    let mut out = String::new();
    lines::<A>(&mut out, &mut vec![]);
    assert!(out.contains("A::V>P::Y "), "{out}");
    assert_ne!(
        sample::<A>(vec![("P", 1, "Y")]),
        sample::<B>(vec![("Q", 0, "Y")])
    );
}
