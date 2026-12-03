//! JSON decoding with json.Unmarshal's tolerance.
//!
//! json.Unmarshal into a fresh value differs from serde_json in a few ways the plugin relies on:
//! a `null` anywhere leaves the target at its zero value instead of failing, an object key
//! matches a field case-insensitively when no field has the exact name, and a key that names a
//! field twice does not fail the decode. from_str gets these by wrapping serde_json's own
//! deserializer, so the text is read once and a `Box<RawValue>` field still keeps the exact text
//! it was sent.
//!
//! A key that names a struct field twice decodes as Go decodes it, every occurrence into the
//! same field in order: the last scalar wins, objects merge, a null resets a pointer or a map.
//! Only a text with such a key pays for that: from_str scans for one first, and then reads each
//! struct object whole before it decodes the fields (see Occurrences).
//!
//! What serde does not see stays as serde_json has it: the error texts are serde_json's.

use std::fmt;
use std::marker::PhantomData;

use serde::Deserialize;
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, IgnoredAny, MapAccess, SeqAccess,
    VariantAccess, Visitor,
};

use crate::*;

/// The name serde_json gives the newtype a `RawValue` deserializes through. It must reach
/// serde_json untouched, so the raw text is captured.
const RAW_VALUE_TOKEN: &str = "$serde_json::private::RawValue";

/// The name of the newtype a field deserializes through to get every occurrence of its key, in
/// order, as raw text. A key that occurs once reaches the visitor's visit_newtype_struct with a
/// serde_json deserializer; a repeated key reaches visit_seq with one RawValue per occurrence.
/// A field that skips an occurrence it can't read (Go's decoder with a dropped type error)
/// needs this, since the other requests give it only the last occurrence.
pub const OCCURRENCES_TOKEN: &str = "$go_json::Occurrences";

/// from_str decodes text into a fresh T the way json.Unmarshal does into a zero value: a null
/// (at the top or anywhere inside) leaves the zero value, an Option gets None, missing keys keep
/// the struct's default (`#[serde(default)]`), unknown keys are ignored and a key matches a
/// field case-insensitively. A top-level null goes through T's own decoder (see
/// top_level_null). A text that nests deeper than Go allows fails. A number with a fraction or an
/// exponent does not decode into an integer, as in Go.
pub fn from_str<T: DeserializeOwned + Default>(text: &str) -> Res<T> {
    if let Some(err) = depth_error(text) {
        return Err(err.into());
    }
    let prev = REPEATED_KEYS.replace(has_repeated_keys(text));
    let prev_go = GO_ERROR.take();
    let decoded = (|| -> Result<T, serde_json::Error> {
        let mut de = serde_json::Deserializer::from_str(text);
        let value = (&mut de).deserialize_option(TopLevel::<T>(PhantomData))?;
        de.end()?;
        Ok(value.unwrap_or_default())
    })();
    let go = GO_ERROR.replace(prev_go);
    REPEATED_KEYS.set(prev);
    decoded.map_err(|e| {
        // json.Unmarshal returns an UnmarshalJSON error as the method gave it, with no position.
        if let Some(text) = go {
            let full = e.to_string();
            let position = format!(" at line {} column {}", e.line(), e.column());
            if full.strip_suffix(&position).unwrap_or(&full) == text {
                return Box::new(GoError(text)) as AnyError;
            }
        }
        e.into()
    })
}

thread_local! {
    /// GO_ERROR is the text of the last go_error that from_str's decode gave.
    static GO_ERROR: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// GoError is an error a Go UnmarshalJSON method gave, as from_str returns it.
#[derive(Debug)]
pub struct GoError(pub String);

impl fmt::Display for GoError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GoError {}

/// go_error is the deserializer's error for an error a Go UnmarshalJSON method returns. from_str
/// returns its text unchanged, without the position serde_json adds.
pub fn go_error<E: de::Error>(text: impl Into<String>) -> E {
    let text = text.into();
    let err = E::custom(&text);
    GO_ERROR.set(Some(text));
    err
}

/// GO_MAX_DEPTH is encoding/json's maxNestingDepth: the most arrays and objects one value can
/// nest.
const GO_MAX_DEPTH: usize = 10000;

/// depth_error is the error json.Unmarshal's scanner gives a text that nests arrays and objects
/// deeper than GO_MAX_DEPTH, before it decodes anything. None for any other text.
fn depth_error(text: &str) -> Option<String> {
    let (mut depth, mut in_string, mut escaped) = (0usize, false, false);
    for &b in text.as_bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > GO_MAX_DEPTH {
                    return Some(format!("invalid character '{}' exceeded max depth", b as char));
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

thread_local! {
    /// REPEATED_KEYS is set while from_str decodes a text where an object repeats a key (under
    /// json_fold_eq). Struct objects are then read whole, so every occurrence of a field counts.
    static REPEATED_KEYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// has_repeated_keys reports whether any object in text names a key twice, case folded the way
/// keys match fields. False for text that is not JSON: the decode reports that.
fn has_repeated_keys(text: &str) -> bool {
    let mut de = serde_json::Deserializer::from_str(text);
    de::Deserializer::deserialize_any(&mut de, KeyScan).unwrap_or(false)
}

/// KeyScan walks a JSON value and reports whether an object in it repeats a key.
struct KeyScan;

impl<'de> DeserializeSeed<'de> for KeyScan {
    type Value = bool;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<bool, D::Error> {
        d.deserialize_any(KeyScan)
    }
}

impl<'de> Visitor<'de> for KeyScan {
    type Value = bool;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_str<E: de::Error>(self, _: &str) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_unit<E: de::Error>(self) -> Result<bool, E> {
        Ok(false)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
        let mut found = false;
        while let Some(f) = seq.next_element_seed(KeyScan)? {
            found |= f;
        }
        Ok(found)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
        let mut found = false;
        let mut keys: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
            found |= !keys.insert(json_fold_key(&key));
            found |= map.next_value_seed(KeyScan)?;
        }
        Ok(found)
    }
}

/// json_fold_key is key folded as json_fold_eq compares it.
fn json_fold_key(key: &str) -> String {
    key.chars().map(json_fold_char).collect()
}

/// TopLevel reads the whole text: None for a null, else the value through the Go wrapper.
struct TopLevel<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> Visitor<'de> for TopLevel<T> {
    type Value = Option<T>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_none<E: de::Error>(self) -> Result<Option<T>, E> {
        Ok(top_level_null())
    }

    fn visit_unit<E: de::Error>(self) -> Result<Option<T>, E> {
        Ok(top_level_null())
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Option<T>, D::Error> {
        T::deserialize(GoDe(d)).map(Some)
    }
}

/// top_level_null is what a whole text of `null` decodes to. json.Unmarshal still calls a
/// type's UnmarshalJSON with "null", and some of those start from values other than the zero
/// value, so T's own decoder runs on the null. None (T's Default) when that decoder refuses it:
/// a derived struct without `#[serde(default)]` does, where Go leaves the zero value.
fn top_level_null<'de, T: Deserialize<'de>>() -> Option<T> {
    let mut de = serde_json::Deserializer::from_str("null");
    T::deserialize(GoDe(&mut de)).ok()
}

/// Kind is what a Deserialize asked for: the deserializer method and its arguments.
#[derive(Clone, Copy)]
enum Kind {
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
    Char,
    Str,
    String,
    Bytes,
    ByteBuf,
    Unit,
    UnitStruct(&'static str),
    NewtypeStruct(&'static str),
    Seq,
    Tuple(usize),
    TupleStruct(&'static str, usize),
    Map,
    Struct(&'static str, &'static [&'static str]),
    Enum(&'static str, &'static [&'static str]),
    Option,
    Any,
    IgnoredAny,
    Identifier,
}

/// dispatch makes the request `kind` describes of d.
fn dispatch<'de, D: Deserializer<'de>, V: Visitor<'de>>(
    d: D,
    kind: Kind,
    v: V,
) -> Result<V::Value, D::Error> {
    match kind {
        Kind::Bool => d.deserialize_bool(v),
        Kind::I8 => d.deserialize_i8(v),
        Kind::I16 => d.deserialize_i16(v),
        Kind::I32 => d.deserialize_i32(v),
        Kind::I64 => d.deserialize_i64(v),
        Kind::I128 => d.deserialize_i128(v),
        Kind::U8 => d.deserialize_u8(v),
        Kind::U16 => d.deserialize_u16(v),
        Kind::U32 => d.deserialize_u32(v),
        Kind::U64 => d.deserialize_u64(v),
        Kind::U128 => d.deserialize_u128(v),
        Kind::F32 => d.deserialize_f32(v),
        Kind::F64 => d.deserialize_f64(v),
        Kind::Char => d.deserialize_char(v),
        Kind::Str => d.deserialize_str(v),
        Kind::String => d.deserialize_string(v),
        Kind::Bytes => d.deserialize_bytes(v),
        Kind::ByteBuf => d.deserialize_byte_buf(v),
        Kind::Unit => d.deserialize_unit(v),
        Kind::UnitStruct(name) => d.deserialize_unit_struct(name, v),
        Kind::NewtypeStruct(name) => d.deserialize_newtype_struct(name, v),
        Kind::Seq => d.deserialize_seq(v),
        Kind::Tuple(len) => d.deserialize_tuple(len, v),
        Kind::TupleStruct(name, len) => d.deserialize_tuple_struct(name, len, v),
        Kind::Map => d.deserialize_map(v),
        Kind::Struct(name, fields) => d.deserialize_struct(name, fields, v),
        Kind::Enum(name, variants) => d.deserialize_enum(name, variants, v),
        Kind::Option => d.deserialize_option(v),
        Kind::Any => d.deserialize_any(v),
        Kind::IgnoredAny => d.deserialize_ignored_any(v),
        Kind::Identifier => d.deserialize_identifier(v),
    }
}

/// GoDe wraps a serde_json deserializer (or one of its parts) with json.Unmarshal's handling of
/// nulls and keys.
struct GoDe<D>(D);

impl<'de, D: Deserializer<'de>> GoDe<D> {
    /// null_or peeks for a null (serde_json's deserialize_option does that without consuming
    /// anything else) and gives the zero value of `kind` for it.
    fn null_or<V: Visitor<'de>>(self, kind: Kind, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_option(NullOr { kind, v })
    }
}

macro_rules! null_or_methods {
    ($($method:ident => $kind:ident),* $(,)?) => {
        $(
            fn $method<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
                self.null_or(Kind::$kind, v)
            }
        )*
    };
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for GoDe<D> {
    type Error = D::Error;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        // An `any` (serde_json::Value, IgnoredAny) keeps a null as null, as Go's interface does.
        self.0.deserialize_any(Wrap::plain(v))
    }

    null_or_methods! {
        deserialize_bool => Bool,
        deserialize_i8 => I8,
        deserialize_i16 => I16,
        deserialize_i32 => I32,
        deserialize_i64 => I64,
        deserialize_i128 => I128,
        deserialize_u8 => U8,
        deserialize_u16 => U16,
        deserialize_u32 => U32,
        deserialize_u64 => U64,
        deserialize_u128 => U128,
        deserialize_f32 => F32,
        deserialize_f64 => F64,
        deserialize_char => Char,
        deserialize_str => Str,
        deserialize_string => String,
        deserialize_bytes => Bytes,
        deserialize_byte_buf => ByteBuf,
        deserialize_unit => Unit,
        deserialize_seq => Seq,
        deserialize_map => Map,
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_option(OptionWrap(v))
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        v: V,
    ) -> Result<V::Value, D::Error> {
        self.null_or(Kind::UnitStruct(name), v)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        v: V,
    ) -> Result<V::Value, D::Error> {
        if name == RAW_VALUE_TOKEN || name == OCCURRENCES_TOKEN {
            // A RawValue keeps the text as sent, "null" included (Go's RawMessage does too).
            return self.0.deserialize_newtype_struct(name, v);
        }
        self.null_or(Kind::NewtypeStruct(name), v)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, D::Error> {
        self.null_or(Kind::Tuple(len), v)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        len: usize,
        v: V,
    ) -> Result<V::Value, D::Error> {
        self.null_or(Kind::TupleStruct(name, len), v)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, D::Error> {
        self.null_or(Kind::Struct(name, fields), v)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, D::Error> {
        self.null_or(Kind::Enum(name, variants), v)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_identifier(v)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, D::Error> {
        self.0.deserialize_ignored_any(v)
    }

    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}

/// NullOr is what null_or hands serde_json's deserialize_option: the zero value of `kind` for a
/// null, else the request itself, with everything inside it wrapped again.
struct NullOr<V> {
    kind: Kind,
    v: V,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for NullOr<V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.v.expecting(f)
    }

    fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
        dispatch(Zero::<E>(PhantomData), self.kind, self.v)
    }

    fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
        dispatch(Zero::<E>(PhantomData), self.kind, self.v)
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        if matches!(self.kind, Kind::I8 | Kind::I16 | Kind::I32 | Kind::I64 | Kind::I128) {
            return signed_integer(d, self.kind, self.v);
        }
        let wrapped = match self.kind {
            Kind::Struct(_, fields) => Wrap::strukt(self.v, fields),
            _ => Wrap::plain(self.v),
        };
        dispatch(d, self.kind, wrapped)
    }
}

/// signed_integer decodes a value that is not null into a signed integer of `kind`. serde_json
/// reads the literal `-0` as the float -0.0, which an integer refuses; Go parses it with
/// ParseInt and gets 0. The text is read raw so `-0` can be told apart from `-0.0` and `-0e0`,
/// which Go refuses too. Any other text is decoded again as serde_json would, and an error keeps
/// serde_json's text (the outer deserializer adds the position).
fn signed_integer<'de, D: Deserializer<'de>, V: Visitor<'de>>(
    d: D,
    kind: Kind,
    v: V,
) -> Result<V::Value, D::Error> {
    let raw = <&'de serde_json::value::RawValue>::deserialize(d)?;
    let text: &'de str = raw.get();
    if text == "-0" {
        return v.visit_i64(0);
    }
    let mut inner = serde_json::Deserializer::from_str(text);
    dispatch(&mut inner, kind, Wrap::plain(v)).map_err(|e| {
        let full = e.to_string();
        let position = format!(" at line {} column {}", e.line(), e.column());
        de::Error::custom(full.strip_suffix(&position).unwrap_or(&full))
    })
}

/// OptionWrap is an Option's visitor: None for a null, else Some of the wrapped value.
struct OptionWrap<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for OptionWrap<V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.0.expecting(f)
    }

    fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_none()
    }

    fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
        self.0.visit_none()
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.0.visit_some(GoDe(d))
    }
}

/// Wrap passes what serde_json read on to the real visitor, wrapping whatever holds more values
/// (arrays, objects, enum contents) so they are decoded the Go way too.
struct Wrap<V> {
    v: V,
    /// Set for a struct: its field names, for matching keys, and arrays are refused (Go decodes a
    /// struct only from an object).
    fields: Option<&'static [&'static str]>,
}

impl<V> Wrap<V> {
    fn plain(v: V) -> Wrap<V> {
        Wrap { v, fields: None }
    }

    fn strukt(v: V, fields: &'static [&'static str]) -> Wrap<V> {
        Wrap { v, fields: Some(fields) }
    }
}

macro_rules! forward_visits {
    ($($method:ident($ty:ty)),* $(,)?) => {
        $(
            fn $method<E: de::Error>(self, x: $ty) -> Result<V::Value, E> {
                self.v.$method(x)
            }
        )*
    };
}

impl<'de, V: Visitor<'de>> Visitor<'de> for Wrap<V> {
    type Value = V::Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        self.v.expecting(f)
    }

    forward_visits! {
        visit_bool(bool),
        visit_i8(i8),
        visit_i16(i16),
        visit_i32(i32),
        visit_i64(i64),
        visit_i128(i128),
        visit_u8(u8),
        visit_u16(u16),
        visit_u32(u32),
        visit_u64(u64),
        visit_u128(u128),
        visit_f32(f32),
        visit_f64(f64),
        visit_char(char),
        visit_str(&str),
        visit_borrowed_str(&'de str),
        visit_string(String),
        visit_bytes(&[u8]),
        visit_borrowed_bytes(&'de [u8]),
        visit_byte_buf(Vec<u8>),
    }

    fn visit_none<E: de::Error>(self) -> Result<V::Value, E> {
        self.v.visit_none()
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.v.visit_some(GoDe(d))
    }

    fn visit_unit<E: de::Error>(self) -> Result<V::Value, E> {
        self.v.visit_unit()
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<V::Value, D::Error> {
        self.v.visit_newtype_struct(GoDe(d))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<V::Value, A::Error> {
        if self.fields.is_some() {
            return Err(de::Error::invalid_type(de::Unexpected::Seq, &self));
        }
        self.v.visit_seq(SeqWrap(seq))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<V::Value, A::Error> {
        if let Some(fields) = self.fields
            && REPEATED_KEYS.get()
        {
            let mut groups = Vec::new();
            read_fields(&mut map, fields, &mut groups)?;
            return self.v.visit_map(FieldGroups::new(groups));
        }
        self.v.visit_map(MapWrap { map, fields: self.fields, seen: Vec::new() })
    }

    fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<V::Value, A::Error> {
        self.v.visit_enum(EnumWrap(data))
    }
}

/// SeedWrap decodes a value inside an array, object or enum through the Go wrapper.
struct SeedWrap<S>(S);

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for SeedWrap<S> {
    type Value = S::Value;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<S::Value, D::Error> {
        self.0.deserialize(GoDe(d))
    }
}

struct SeqWrap<A>(A);

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for SeqWrap<A> {
    type Error = A::Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>, A::Error> {
        self.0.next_element_seed(SeedWrap(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

/// MapWrap is an object being decoded. For a struct, each key is matched to a field the way
/// json.Unmarshal does (the exact name, else one that differs only in case); a key that matches
/// no field is skipped with its value. A text that repeats a key goes through FieldGroups
/// instead, so `seen` only guards serde's derived visitor from a "duplicate field" error.
struct MapWrap<A> {
    map: A,
    fields: Option<&'static [&'static str]>,
    seen: Vec<&'static str>,
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for MapWrap<A> {
    type Error = A::Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, A::Error> {
        let Some(fields) = self.fields else {
            return self.map.next_key_seed(seed);
        };
        loop {
            let field = match self.map.next_key_seed(FieldMatch(fields))? {
                None => return Ok(None),
                Some(field) => field,
            };
            match field {
                Some(name) if !self.seen.contains(&name) => {
                    self.seen.push(name);
                    return seed.deserialize(de::value::BorrowedStrDeserializer::new(name)).map(Some);
                }
                _ => {
                    self.map.next_value::<IgnoredAny>()?;
                }
            }
        }
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, A::Error> {
        self.map.next_value_seed(SeedWrap(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.map.size_hint()
    }
}

/// FieldMatch reads an object key and finds the struct field it names, None when it names none.
struct FieldMatch(&'static [&'static str]);

impl<'de> DeserializeSeed<'de> for FieldMatch {
    type Value = Option<&'static str>;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Option<&'static str>, D::Error> {
        d.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for FieldMatch {
    type Value = Option<&'static str>;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an object key")
    }

    fn visit_str<E: de::Error>(self, key: &str) -> Result<Option<&'static str>, E> {
        if let Some(&exact) = self.0.iter().find(|f| **f == key) {
            return Ok(Some(exact));
        }
        Ok(self.0.iter().copied().find(|f| json_fold_eq(f, key)))
    }
}

/// json_fold_eq reports whether two keys are equal under encoding/json's foldName: ASCII letters
/// ignore case, and the Kelvin sign and the long s fold to K and S.
fn json_fold_eq(a: &str, b: &str) -> bool {
    let mut a = a.chars().map(json_fold_char);
    let mut b = b.chars().map(json_fold_char);
    loop {
        match (a.next(), b.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if x == y => {}
            _ => return false,
        }
    }
}

/// json_fold_char is one char as foldName folds it.
fn json_fold_char(c: char) -> char {
    match c {
        '\u{212A}' => 'K',
        '\u{017F}' => 'S',
        c => c.to_ascii_uppercase(),
    }
}

/// Every occurrence of one struct field in an object, in order, as the JSON text it was sent.
type FieldGroup<'de> = (&'static str, Vec<&'de serde_json::value::RawValue>);

/// read_fields reads the rest of a struct object, adding each value to the group of the field
/// its key names. A group keeps the place its field first appeared at; a key that names no
/// field is skipped.
fn read_fields<'de, A: MapAccess<'de>>(
    map: &mut A,
    fields: &'static [&'static str],
    groups: &mut Vec<FieldGroup<'de>>,
) -> Result<(), A::Error> {
    while let Some(field) = map.next_key_seed(FieldMatch(fields))? {
        let Some(name) = field else {
            map.next_value::<IgnoredAny>()?;
            continue;
        };
        let raw: &'de serde_json::value::RawValue = map.next_value()?;
        match groups.iter_mut().find(|(n, _)| *n == name) {
            Some((_, raws)) => raws.push(raw),
            None => groups.push((name, vec![raw])),
        }
    }
    Ok(())
}

/// FieldGroups is a struct object read whole: each field once, its value every occurrence.
struct FieldGroups<'de, E> {
    groups: std::vec::IntoIter<FieldGroup<'de>>,
    value: Vec<&'de serde_json::value::RawValue>,
    e: PhantomData<E>,
}

impl<'de, E> FieldGroups<'de, E> {
    fn new(groups: Vec<FieldGroup<'de>>) -> FieldGroups<'de, E> {
        FieldGroups { groups: groups.into_iter(), value: Vec::new(), e: PhantomData }
    }
}

impl<'de, E: de::Error> MapAccess<'de> for FieldGroups<'de, E> {
    type Error = E;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, E> {
        let Some((name, raws)) = self.groups.next() else { return Ok(None) };
        self.value = raws;
        seed.deserialize(de::value::BorrowedStrDeserializer::new(name)).map(Some)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, E> {
        seed.deserialize(Occurrences::<E> { raws: std::mem::take(&mut self.value), e: PhantomData })
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.groups.len())
    }
}

/// Occurrences decodes every value one struct field got, the way json.Unmarshal decodes each
/// into the same Go value in turn:
/// - a scalar (or an array, an enum, a newtype) takes the last value that is not null, and a
///   null leaves it, while each earlier value must still have the right type;
/// - a struct merges its objects, field by field, and a null leaves it;
/// - a pointer (Option) and a map restart at a null; after it, a map merges its objects key by
///   key and a pointer decodes the rest into what it points at;
/// - a slice decodes each array into the same elements (see seq_occurrences);
/// - an `any` and a RawValue take the last value, a null included.
struct Occurrences<'de, E> {
    raws: Vec<&'de serde_json::value::RawValue>,
    e: PhantomData<E>,
}

impl<'de, E: de::Error> Occurrences<'de, E> {
    fn pick<V: Visitor<'de>>(self, kind: Kind, v: V) -> Result<V::Value, E> {
        let raws = self.raws;
        let Some(&last) = raws.last() else { return dispatch(Zero::<E>::new(), kind, v) };
        if raws.len() == 1 {
            return decode_raw(last, kind, v);
        }
        if matches!(kind, Kind::NewtypeStruct(OCCURRENCES_TOKEN)) {
            return v.visit_seq(RawSeq::<E> { raws: raws.into_iter(), e: PhantomData });
        }
        let is_null = |r: &&serde_json::value::RawValue| r.get() == "null";
        let after_null =
            |raws: &[&'de serde_json::value::RawValue]| -> Vec<&'de serde_json::value::RawValue> {
                let start = raws.iter().rposition(is_null).map_or(0, |i| i + 1);
                raws.get(start..).unwrap_or_default().to_vec()
            };
        let not_null: Vec<_> = raws.iter().copied().filter(|r| !is_null(r)).collect();
        match kind {
            Kind::NewtypeStruct(RAW_VALUE_TOKEN) | Kind::Any | Kind::IgnoredAny | Kind::Identifier => {
                decode_raw(last, kind, v)
            }
            Kind::Seq => seq_occurrences(raws, v),
            Kind::Option => {
                if is_null(&last) {
                    return v.visit_none();
                }
                v.visit_some(Occurrences::<E> { raws: after_null(&raws), e: PhantomData })
            }
            Kind::Struct(_, fields) => {
                if let Some(&bad) = not_null.iter().find(|r| !r.get().starts_with('{')) {
                    return decode_raw(bad, kind, v);
                }
                match not_null.as_slice() {
                    [] => decode_raw(last, kind, v),
                    [one] => decode_raw(one, kind, v),
                    objects => {
                        let mut groups = Vec::new();
                        for raw in objects {
                            let mut de = serde_json::Deserializer::from_str(raw.get());
                            de::Deserializer::deserialize_map(
                                &mut de,
                                CollectFields { fields, groups: &mut groups },
                            )
                            .map_err(inner_error::<E>)?;
                        }
                        v.visit_map(FieldGroups::new(groups))
                    }
                }
            }
            Kind::Map => {
                if is_null(&last) {
                    return decode_raw(last, kind, v);
                }
                let rest = after_null(&raws);
                if let Some(&bad) = rest.iter().find(|r| !r.get().starts_with('{')) {
                    return decode_raw(bad, kind, v);
                }
                if let [one] = rest.as_slice() {
                    return decode_raw(one, kind, v);
                }
                let mut entries = Vec::new();
                for raw in &rest {
                    let mut de = serde_json::Deserializer::from_str(raw.get());
                    de::Deserializer::deserialize_map(&mut de, CollectEntries(&mut entries))
                        .map_err(inner_error::<E>)?;
                }
                v.visit_map(Entries::<E> { entries: entries.into_iter(), value: None, e: PhantomData })
            }
            _ => {
                let Some((&chosen, earlier)) = not_null.split_last() else {
                    return decode_raw(last, kind, v);
                };
                for &raw in earlier {
                    check_type::<E>(raw, kind)?;
                }
                decode_raw(chosen, kind, v)
            }
        }
    }
}

macro_rules! pick_methods {
    ($($method:ident => $kind:ident),* $(,)?) => {
        $(
            fn $method<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
                self.pick(Kind::$kind, v)
            }
        )*
    };
}

impl<'de, E: de::Error> Deserializer<'de> for Occurrences<'de, E> {
    type Error = E;

    pick_methods! {
        deserialize_any => Any,
        deserialize_bool => Bool,
        deserialize_i8 => I8,
        deserialize_i16 => I16,
        deserialize_i32 => I32,
        deserialize_i64 => I64,
        deserialize_i128 => I128,
        deserialize_u8 => U8,
        deserialize_u16 => U16,
        deserialize_u32 => U32,
        deserialize_u64 => U64,
        deserialize_u128 => U128,
        deserialize_f32 => F32,
        deserialize_f64 => F64,
        deserialize_char => Char,
        deserialize_str => Str,
        deserialize_string => String,
        deserialize_bytes => Bytes,
        deserialize_byte_buf => ByteBuf,
        deserialize_option => Option,
        deserialize_unit => Unit,
        deserialize_seq => Seq,
        deserialize_map => Map,
        deserialize_identifier => Identifier,
        deserialize_ignored_any => IgnoredAny,
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(self, name: &'static str, v: V) -> Result<V::Value, E> {
        self.pick(Kind::UnitStruct(name), v)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, name: &'static str, v: V) -> Result<V::Value, E> {
        self.pick(Kind::NewtypeStruct(name), v)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, E> {
        self.pick(Kind::Tuple(len), v)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        len: usize,
        v: V,
    ) -> Result<V::Value, E> {
        self.pick(Kind::TupleStruct(name, len), v)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, E> {
        self.pick(Kind::Struct(name, fields), v)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, E> {
        self.pick(Kind::Enum(name, variants), v)
    }
}

/// RawSeq hands a field every occurrence of its key as raw text (see OCCURRENCES_TOKEN).
struct RawSeq<'de, E> {
    raws: std::vec::IntoIter<&'de serde_json::value::RawValue>,
    e: PhantomData<E>,
}

impl<'de, E: de::Error> SeqAccess<'de> for RawSeq<'de, E> {
    type Error = E;

    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>, E> {
        let Some(raw) = self.raws.next() else { return Ok(None) };
        let mut de = serde_json::Deserializer::from_str(raw.get());
        seed.deserialize(&mut de).map(Some).map_err(inner_error::<E>)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.raws.len())
    }
}

/// seq_occurrences decodes every value one slice field got, the way Go's array() decodes each
/// into the same slice in turn:
/// - a null, and an empty array, make a new slice, so the elements before it are gone;
/// - an array decodes element i into the element at i, which keeps what earlier arrays put
///   there (a null element leaves it, an object merges into it), then the slice takes the
///   array's length;
/// - an element that an earlier, longer array left past the length comes back when a later
///   array reaches it again, since Go only shortens the slice and keeps its capacity;
/// - an element of any array that does not decode fails the decode.
fn seq_occurrences<'de, V: Visitor<'de>, E: de::Error>(
    raws: Vec<&'de serde_json::value::RawValue>,
    v: V,
) -> Result<V::Value, E> {
    let mut slots: Vec<Vec<&'de serde_json::value::RawValue>> = Vec::new();
    let mut len = 0;
    let mut elements = Vec::new();
    for raw in raws {
        if raw.get() == "null" {
            slots.clear();
            len = 0;
            continue;
        }
        if !raw.get().starts_with('[') {
            return decode_raw(raw, Kind::Seq, v);
        }
        let items: Vec<&'de serde_json::value::RawValue> =
            serde_json::from_str(raw.get()).map_err(inner_error::<E>)?;
        if items.is_empty() {
            slots.clear();
        }
        for (i, &item) in items.iter().enumerate() {
            match slots.get_mut(i) {
                Some(slot) => slot.push(item),
                None => slots.push(vec![item]),
            }
        }
        len = items.len();
        elements.extend(items);
    }
    slots.truncate(len);
    v.visit_seq(Slots::<E> { checks: elements, slots: slots.into_iter(), e: PhantomData })
}

/// Slots is a slice field decoded from several arrays: each element from every value it got
/// (see seq_occurrences).
struct Slots<'de, E> {
    /// Every element of every array, decoded once on their own for their errors before the
    /// first element.
    checks: Vec<&'de serde_json::value::RawValue>,
    slots: std::vec::IntoIter<Vec<&'de serde_json::value::RawValue>>,
    e: PhantomData<E>,
}

impl<'de, E: de::Error> SeqAccess<'de> for Slots<'de, E> {
    type Error = E;

    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>, E> {
        let checks = std::mem::take(&mut self.checks);
        // The checks need the element's decoder more than once. A Vec's seed is a PhantomData,
        // which holds nothing, so a copy of it is the same seed. A seed that holds data is not
        // copied, and its elements are not checked.
        if std::mem::size_of::<S>() == 0 && !std::mem::needs_drop::<S>() {
            for raw in checks {
                // SAFETY: S has no bytes and no drop glue, so reading it from a valid reference
                // reads nothing and leaves nothing to release twice.
                let copy: S = unsafe { std::ptr::read(&seed) };
                let mut de = serde_json::Deserializer::from_str(raw.get());
                copy.deserialize(GoDe(&mut de)).map_err(inner_error::<E>)?;
            }
        }
        let Some(raws) = self.slots.next() else { return Ok(None) };
        seed.deserialize(Occurrences::<E> { raws, e: PhantomData }).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.slots.len())
    }
}

/// decode_raw decodes one value's JSON text through the Go wrapper.
fn decode_raw<'de, V: Visitor<'de>, E: de::Error>(
    raw: &'de serde_json::value::RawValue,
    kind: Kind,
    v: V,
) -> Result<V::Value, E> {
    let mut de = serde_json::Deserializer::from_str(raw.get());
    dispatch(GoDe(&mut de), kind, v).map_err(inner_error::<E>)
}

/// check_type decodes an earlier value of a scalar field only for its type error: Go decodes
/// every occurrence, and an occurrence of the wrong type fails the Unmarshal.
fn check_type<E: de::Error>(raw: &serde_json::value::RawValue, kind: Kind) -> Result<(), E> {
    fn check<'a, T: Deserialize<'a>>(raw: &'a serde_json::value::RawValue) -> Result<(), serde_json::Error> {
        let mut de = serde_json::Deserializer::from_str(raw.get());
        T::deserialize(GoDe(&mut de)).map(drop)
    }
    match kind {
        Kind::Bool => check::<bool>(raw),
        Kind::I8 => check::<i8>(raw),
        Kind::I16 => check::<i16>(raw),
        Kind::I32 => check::<i32>(raw),
        Kind::I64 => check::<i64>(raw),
        Kind::U8 => check::<u8>(raw),
        Kind::U16 => check::<u16>(raw),
        Kind::U32 => check::<u32>(raw),
        Kind::U64 => check::<u64>(raw),
        Kind::F32 => check::<f32>(raw),
        Kind::F64 => check::<f64>(raw),
        Kind::Char => check::<char>(raw),
        Kind::Str | Kind::String => check::<String>(raw),
        _ => Ok(()),
    }
    .map_err(inner_error::<E>)
}

/// inner_error is an error of a value decoded on its own, without the position serde_json gave
/// it inside that value (the outer deserializer adds the position in the whole text).
fn inner_error<E: de::Error>(e: serde_json::Error) -> E {
    let full = e.to_string();
    let position = format!(" at line {} column {}", e.line(), e.column());
    E::custom(full.strip_suffix(&position).unwrap_or(&full))
}

/// CollectFields reads a struct object into field groups (see read_fields).
struct CollectFields<'g, 'de> {
    fields: &'static [&'static str],
    groups: &'g mut Vec<FieldGroup<'de>>,
}

impl<'de> Visitor<'de> for CollectFields<'_, 'de> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        read_fields(&mut map, self.fields, self.groups)
    }
}

/// CollectEntries reads a map object's keys and the JSON text of their values.
struct CollectEntries<'g, 'de>(&'g mut Vec<(String, &'de serde_json::value::RawValue)>);

impl<'de> Visitor<'de> for CollectEntries<'_, 'de> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(entry) = map.next_entry::<String, &'de serde_json::value::RawValue>()? {
            self.0.push(entry);
        }
        Ok(())
    }
}

/// Entries is the merged objects of a map field: every key in order, so a later one replaces an
/// earlier one as Go's map assignment does.
struct Entries<'de, E> {
    entries: std::vec::IntoIter<(String, &'de serde_json::value::RawValue)>,
    value: Option<&'de serde_json::value::RawValue>,
    e: PhantomData<E>,
}

impl<'de, E: de::Error> MapAccess<'de> for Entries<'de, E> {
    type Error = E;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, E> {
        let Some((key, raw)) = self.entries.next() else { return Ok(None) };
        self.value = Some(raw);
        seed.deserialize(KeyDe::<E>(key, PhantomData)).map(Some)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, E> {
        let raw = self.value.take().ok_or_else(|| E::custom("a value was read before its key"))?;
        let mut de = serde_json::Deserializer::from_str(raw.get());
        seed.deserialize(GoDe(&mut de)).map_err(inner_error::<E>)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.entries.len())
    }
}

/// KeyDe is a map key, read as serde_json reads an object key: a string, or an integer written
/// as a string (Go's map[int]T keys).
struct KeyDe<E>(String, PhantomData<E>);

macro_rules! key_integers {
    ($($method:ident => $ty:ty, $visit:ident),* $(,)?) => {
        $(
            fn $method<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
                match self.0.parse::<$ty>() {
                    Ok(n) => v.$visit(n),
                    Err(_) => Err(E::invalid_value(de::Unexpected::Str(&self.0), &v)),
                }
            }
        )*
    };
}

impl<'de, E: de::Error> Deserializer<'de> for KeyDe<E> {
    type Error = E;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_string(self.0)
    }

    key_integers! {
        deserialize_i8 => i8, visit_i8,
        deserialize_i16 => i16, visit_i16,
        deserialize_i32 => i32, visit_i32,
        deserialize_i64 => i64, visit_i64,
        deserialize_u8 => u8, visit_u8,
        deserialize_u16 => u16, visit_u16,
        deserialize_u32 => u32, visit_u32,
        deserialize_u64 => u64, visit_u64,
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_some(self)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, v: V) -> Result<V::Value, E> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, E> {
        v.visit_enum(de::value::StringDeserializer::<E>::new(self.0))
    }

    serde::forward_to_deserialize_any! {
        bool i128 u128 f32 f64 char str string bytes byte_buf unit unit_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

struct EnumWrap<A>(A);

impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for EnumWrap<A> {
    type Error = A::Error;
    type Variant = VariantWrap<A::Variant>;

    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Self::Variant), A::Error> {
        let (value, variant) = self.0.variant_seed(seed)?;
        Ok((value, VariantWrap(variant)))
    }
}

struct VariantWrap<A>(A);

impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for VariantWrap<A> {
    type Error = A::Error;

    fn unit_variant(self) -> Result<(), A::Error> {
        self.0.unit_variant()
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, A::Error> {
        self.0.newtype_variant_seed(SeedWrap(seed))
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, A::Error> {
        self.0.tuple_variant(len, Wrap::plain(v))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, A::Error> {
        self.0.struct_variant(fields, Wrap::strukt(v, fields))
    }
}

/// Zero deserializes the zero value of whatever is asked for: what a JSON null leaves in a Go
/// value. A struct is an empty object (so its fields keep their defaults), an array of fixed
/// length is that many zeros, and an enum is the variant named "" (Go's zero string), which only
/// an enum with such a variant, or a `#[serde(other)]` one, accepts.
struct Zero<E>(PhantomData<E>);

impl<E> Zero<E> {
    fn new() -> Zero<E> {
        Zero(PhantomData)
    }
}

impl<'de, E: de::Error> Deserializer<'de> for Zero<E> {
    type Error = E;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_unit()
    }

    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_bool(false)
    }

    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_i8(0)
    }

    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_i16(0)
    }

    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_i32(0)
    }

    fn deserialize_i64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_i64(0)
    }

    fn deserialize_i128<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_i128(0)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_u8(0)
    }

    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_u16(0)
    }

    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_u32(0)
    }

    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_u64(0)
    }

    fn deserialize_u128<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_u128(0)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_f32(0.0)
    }

    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_f64(0.0)
    }

    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_char('\0')
    }

    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_borrowed_str("")
    }

    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_borrowed_str("")
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_borrowed_bytes(&[])
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_byte_buf(Vec::new())
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_none()
    }

    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(self, _name: &'static str, v: V) -> Result<V::Value, E> {
        v.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, name: &'static str, v: V) -> Result<V::Value, E> {
        if name == RAW_VALUE_TOKEN {
            let null: &'de str = "null";
            let mut de = serde_json::Deserializer::new(serde_json::de::StrRead::new(null));
            return (&mut de).deserialize_newtype_struct(name, v).map_err(E::custom);
        }
        v.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_seq(ZeroSeq::<E> { left: 0, e: PhantomData })
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, E> {
        v.visit_seq(ZeroSeq::<E> { left: len, e: PhantomData })
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        len: usize,
        v: V,
    ) -> Result<V::Value, E> {
        v.visit_seq(ZeroSeq::<E> { left: len, e: PhantomData })
    }

    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_map(EmptyMap::<E>(PhantomData))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, E> {
        v.visit_map(EmptyMap::<E>(PhantomData))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, E> {
        v.visit_enum(self)
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_borrowed_str("")
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, E> {
        v.visit_unit()
    }
}

impl<'de, E: de::Error> EnumAccess<'de> for Zero<E> {
    type Error = E;
    type Variant = Zero<E>;

    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Zero<E>), E> {
        let name = seed.deserialize(de::value::BorrowedStrDeserializer::<E>::new(""))?;
        Ok((name, self))
    }
}

impl<'de, E: de::Error> VariantAccess<'de> for Zero<E> {
    type Error = E;

    fn unit_variant(self) -> Result<(), E> {
        Ok(())
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, E> {
        seed.deserialize(Zero::new())
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value, E> {
        Zero::new().deserialize_tuple(len, v)
    }

    fn struct_variant<V: Visitor<'de>>(self, _fields: &'static [&'static str], v: V) -> Result<V::Value, E> {
        v.visit_map(EmptyMap::<E>(PhantomData))
    }
}

/// ZeroSeq is an array of `left` zero values.
struct ZeroSeq<E> {
    left: usize,
    e: PhantomData<E>,
}

impl<'de, E: de::Error> SeqAccess<'de> for ZeroSeq<E> {
    type Error = E;

    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>, E> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(Zero::new()).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

/// EmptyMap is an object with no keys.
struct EmptyMap<E>(PhantomData<E>);

impl<'de, E: de::Error> MapAccess<'de> for EmptyMap<E> {
    type Error = E;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, _seed: K) -> Result<Option<K::Value>, E> {
        Ok(None)
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, _seed: S) -> Result<S::Value, E> {
        Err(E::custom("a value was read from an empty object"))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde::Deserialize;
    use serde_json::value::RawValue;

    use super::*;

    // json.Unmarshal returns an UnmarshalJSON error without a position, at any depth (Go 1.27).
    #[test]
    fn go_authored_errors_have_no_position() {
        use crate::cloudwire::{CloudEntry, CloudSessionInfo};
        for (text, want) in [
            (r#"{"id":"s","config":{"query":{"minSeverity":7}}}"#, "unknown severity 7"),
            (r#"{"id":"s","config":{"query":{"textConditions":[{"id":"bad"}]}}}"#, r#""bad" is not a UUID"#),
            (r#"{"id":"s","config":{"timeRange":{"x":1}}}"#, "time range is neither last nor between"),
        ] {
            let err = crate::support::unmarshal::<CloudSessionInfo>(text).unwrap_err();
            assert_eq!(err.to_string(), want, "{text}");
        }
        let err = crate::support::unmarshal::<Vec<CloudEntry>>("[{}]").unwrap_err();
        assert_eq!(err.to_string(), "cloud entry without a seq");
    }

    #[derive(Debug, Default, PartialEq, Deserialize)]
    #[serde(default)]
    struct Inner {
        #[serde(rename = "x")]
        x: i64,
        #[serde(rename = "y")]
        y: String,
    }

    #[derive(Debug, Default, PartialEq, Deserialize)]
    struct Id(String);

    #[derive(Debug, Default, PartialEq, Deserialize)]
    enum Mode {
        #[default]
        #[serde(rename = "off")]
        Off,
        #[serde(rename = "on")]
        On,
        #[serde(other)]
        Unknown,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    struct Outer {
        #[serde(rename = "a")]
        a: i64,
        #[serde(rename = "b")]
        b: String,
        #[serde(rename = "c")]
        c: bool,
        #[serde(rename = "d")]
        d: Vec<i64>,
        #[serde(rename = "e")]
        e: HashMap<String, i64>,
        #[serde(rename = "f")]
        f: Inner,
        #[serde(rename = "g")]
        g: Option<Inner>,
        #[serde(rename = "h")]
        h: f64,
        #[serde(rename = "r")]
        r: Option<Box<RawValue>>,
        #[serde(rename = "rr")]
        rr: Box<RawValue>,
        #[serde(rename = "p")]
        p: [String; 2],
        #[serde(rename = "m")]
        m: HashMap<String, Option<i64>>,
        #[serde(rename = "v")]
        v: Vec<Option<i64>>,
        #[serde(rename = "w")]
        w: Vec<i64>,
        #[serde(rename = "name")]
        name: String,
        #[serde(rename = "id")]
        id: Id,
        #[serde(rename = "mode")]
        mode: Mode,
        #[serde(rename = "u")]
        u: u8,
    }

    // The expectations are what json.Unmarshal gives for the same text (Go 1.27).

    #[test]
    fn nulls_decode_to_zero_values() {
        let text = r#"{"a":null,"b":null,"c":null,"d":null,"e":null,"f":null,"g":null,"h":null,"r":null,
            "rr":null,"p":null,"m":{"k":null},"v":[null,1],"w":[null,2],"name":null,"id":null,"mode":null,
            "u":null}"#;
        let o: Outer = from_str(text).unwrap();
        assert_eq!(o.a, 0);
        assert_eq!(o.b, "");
        assert!(!o.c);
        assert!(o.d.is_empty());
        assert!(o.e.is_empty());
        assert_eq!(o.f, Inner::default());
        assert_eq!(o.g, None);
        assert_eq!(o.h, 0.0);
        assert!(o.r.is_none());
        assert_eq!(o.rr.get(), "null");
        assert_eq!(o.p, [String::new(), String::new()]);
        assert_eq!(o.m, HashMap::from([("k".to_string(), None)]));
        assert_eq!(o.v, vec![None, Some(1)]);
        assert_eq!(o.w, vec![0, 2]);
        assert_eq!(o.name, "");
        assert_eq!(o.id, Id(String::new()));
        assert_eq!(o.mode, Mode::Unknown);
        assert_eq!(o.u, 0);
    }

    #[test]
    fn nested_nulls_inside_values() {
        let o: Outer =
            from_str(r#"{"f":{"x":null,"y":"k"},"g":{"x":3,"y":null},"e":{"a":null,"b":2}}"#).unwrap();
        assert_eq!(o.f, Inner { x: 0, y: "k".into() });
        assert_eq!(o.g, Some(Inner { x: 3, y: String::new() }));
        assert_eq!(o.e, HashMap::from([("a".to_string(), 0), ("b".to_string(), 2)]));
        let nested: Vec<Vec<Option<String>>> = from_str(r#"[[null,"a"],null,[]]"#).unwrap();
        assert_eq!(nested, vec![vec![None, Some("a".to_string())], vec![], vec![]]);
        let maps: Vec<HashMap<String, Vec<i64>>> = from_str(r#"[{"k":null},null]"#).unwrap();
        assert_eq!(maps, vec![HashMap::from([("k".to_string(), vec![])]), HashMap::new()]);
    }

    #[test]
    fn missing_and_unknown_keys() {
        let o: Outer =
            from_str(r#"{"a":7,"zzz":{"deep":[1,2,{"x":null}]},"f":{"x":1,"other":true}}"#).unwrap();
        assert_eq!(o.a, 7);
        assert_eq!(o.f, Inner { x: 1, y: String::new() });
        assert_eq!(o.rr.get(), "null");
        assert_eq!(o.mode, Mode::Off);
    }

    #[test]
    fn raw_values_keep_the_text_as_sent() {
        let o: Outer = from_str(r#"{"r": {"b":1, "a": [1, 2.50]}, "rr" : "x\ty" }"#).unwrap();
        assert_eq!(o.r.as_ref().map(|r| r.get()), Some(r#"{"b":1, "a": [1, 2.50]}"#));
        assert_eq!(o.rr.get(), r#""x\ty""#);
        let raw: Box<RawValue> = from_str(" [1,  2] ").unwrap();
        assert_eq!(raw.get(), "[1,  2]");
        let raw: Box<RawValue> = from_str("null").unwrap();
        assert_eq!(raw.get(), "null");
        let raws: Vec<Box<RawValue>> = from_str(r#"[null, {"a" :1}]"#).unwrap();
        assert_eq!(raws.iter().map(|r| r.get()).collect::<Vec<_>>(), vec!["null", r#"{"a" :1}"#]);
        let opt: Option<Box<RawValue>> = from_str("null").unwrap();
        assert!(opt.is_none());
        let map: HashMap<String, Box<RawValue>> = from_str(r#"{"format": "x", "n": null}"#).unwrap();
        assert_eq!(map["format"].get(), r#""x""#);
        assert_eq!(map["n"].get(), "null");
    }

    #[test]
    fn enums_decode_from_strings() {
        let o: Outer = from_str(r#"{"mode":"on"}"#).unwrap();
        assert_eq!(o.mode, Mode::On);
        let o: Outer = from_str(r#"{"mode":"sideways"}"#).unwrap();
        assert_eq!(o.mode, Mode::Unknown);
        let modes: Vec<Mode> = from_str(r#"["off",null,"on"]"#).unwrap();
        assert_eq!(modes, vec![Mode::Off, Mode::Unknown, Mode::On]);

        #[derive(Debug, PartialEq, Deserialize)]
        enum Strict {
            #[serde(rename = "a")]
            A,
        }
        assert!(from_str::<Vec<Strict>>(r#"["a"]"#).is_ok());
        assert!(from_str::<Vec<Strict>>(r#"["b"]"#).is_err());
        // No variant stands for Go's zero string.
        assert!(from_str::<Vec<Strict>>("[null]").is_err());
    }

    #[test]
    fn top_level_null_is_the_default() {
        assert_eq!(from_str::<Vec<i64>>(" null ").unwrap(), Vec::<i64>::new());
        assert_eq!(from_str::<i64>("null").unwrap(), 0);
        assert_eq!(from_str::<Option<i64>>("null").unwrap(), None);
        assert_eq!(from_str::<String>("null").unwrap(), "");
        let o: Outer = from_str("null").unwrap();
        assert_eq!(o.a, 0);
        let v: serde_json::Value = from_str("null").unwrap();
        assert_eq!(v, serde_json::Value::Null);
        from_str::<Ignore>("null").unwrap();
        from_str::<Ignore>(r#"{"a":[1,null]}"#).unwrap();
    }

    #[test]
    fn invalid_json_fails() {
        assert!(from_str::<Outer>(r#"{"a":"#).is_err());
        assert!(from_str::<Outer>(r#"{"a":1} x"#).is_err());
        assert!(from_str::<Outer>("").is_err());
        assert!(from_str::<i64>("nul").is_err());
        assert!(from_str::<Vec<i64>>("[1,]").is_err());
    }

    #[test]
    fn numbers_follow_go() {
        // A fraction or an exponent never decodes into an integer, even when the value is whole.
        for text in [r#"{"a":1.5}"#, r#"{"a":1e2}"#, r#"{"a":2.0}"#, r#"{"a":99999999999999999999}"#] {
            assert!(from_str::<Outer>(text).is_err(), "{text}");
        }
        assert!(from_str::<Outer>(r#"{"u":300}"#).is_err());
        assert!(from_str::<Outer>(r#"{"u":-1}"#).is_err());
        assert!(from_str::<Outer>(r#"{"b":1}"#).is_err());
        assert!(from_str::<Outer>(r#"{"a":"1"}"#).is_err());
        let o: Outer = from_str(r#"{"h":3,"a":-4}"#).unwrap();
        assert_eq!((o.h, o.a), (3.0, -4));
        let o: Outer = from_str(r#"{"h":1e2}"#).unwrap();
        assert_eq!(o.h, 100.0);
    }

    #[test]
    fn negative_zero_decodes_into_a_signed_integer() {
        // Go parses the literal -0 with ParseInt; "-0.0" and an unsigned target still fail.
        let o: Outer = from_str(r#"{"a":-0,"e":{"k":-0},"m":{"n":-0},"v":[-0]}"#).unwrap();
        assert_eq!(o.a, 0);
        assert_eq!(o.e, HashMap::from([("k".to_string(), 0)]));
        assert_eq!(o.m, HashMap::from([("n".to_string(), Some(0))]));
        assert_eq!(o.v, vec![Some(0)]);
        assert_eq!(from_str::<i32>("-0").unwrap(), 0);
        assert_eq!(from_str::<Option<i64>>(" -0 ").unwrap(), Some(0));
        assert!(from_str::<Outer>(r#"{"a":-0.0}"#).is_err());
        assert!(from_str::<Outer>(r#"{"a":-0e0}"#).is_err());
        assert!(from_str::<Outer>(r#"{"u":-0}"#).is_err());
        let o: Outer = from_str(r#"{"h":-0}"#).unwrap();
        assert!(o.h == 0.0 && o.h.is_sign_negative());
    }

    #[test]
    fn integer_errors_keep_serde_json_text() {
        let errs: Vec<String> = [r#"{"a":1.5}"#, r#"{"a": "x" }"#, r#"{"d":[1, 2.5]}"#, r#"{"a":{}}"#]
            .iter()
            .map(|t| from_str::<Outer>(t).unwrap_err().to_string())
            .chain(["1.5", "true"].iter().map(|t| from_str::<i64>(t).unwrap_err().to_string()))
            .collect();
        let want = [
            "invalid type: floating point `1.5`, expected i64 at line 1 column ",
            "invalid type: string \"x\", expected i64 at line 1 column ",
            "invalid type: floating point `2.5`, expected i64 at line 1 column ",
            "invalid type: map, expected i64 at line 1 column ",
            "invalid type: floating point `1.5`, expected i64",
            "invalid type: boolean `true`, expected i64",
        ];
        for (err, want) in errs.iter().zip(want) {
            assert!(err.starts_with(want), "{err}");
        }
    }

    #[test]
    fn keys_match_fields_ignoring_case() {
        let o: Outer = from_str(r#"{"NAME":"x","A":3}"#).unwrap();
        assert_eq!((o.name.as_str(), o.a), ("x", 3));
        let o: Outer = from_str("{\"nAMe\":\"k\",\"\u{212A}\":1,\"\u{017F}\":2}").unwrap();
        assert_eq!(o.name, "k");
        // Go keeps the last of two keys naming one field, and doesn't fail.
        let o: Outer = from_str(r#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(o.a, 2);
        // A map keeps its keys as sent.
        let m: HashMap<String, i64> = from_str(r#"{"A":1,"a":2}"#).unwrap();
        assert_eq!(m, HashMap::from([("A".to_string(), 1), ("a".to_string(), 2)]));
    }

    #[test]
    fn a_struct_only_decodes_from_an_object() {
        assert!(from_str::<Outer>("[1,2]").is_err());
        assert!(from_str::<Inner>(r#""x""#).is_err());
        assert!(from_str::<Vec<i64>>(r#"{"a":1}"#).is_err());
    }

    #[test]
    fn any_values_keep_nulls() {
        let v: serde_json::Value = from_str(r#"{"a":null,"b":[null,1.5]}"#).unwrap();
        assert_eq!(v, serde_json::json!({"a": null, "b": [null, 1.5]}));
        let m: serde_json::Map<String, serde_json::Value> = from_str("null").unwrap();
        assert!(m.is_empty());
    }

    #[test]
    fn tuples_and_newtypes() {
        let pairs: Vec<[String; 2]> = from_str(r#"[["a","b"],null,[null,"c"]]"#).unwrap();
        assert_eq!(
            pairs,
            vec![
                ["a".to_string(), "b".to_string()],
                [String::new(), String::new()],
                [String::new(), "c".to_string()]
            ]
        );
        let t: (i64, String, Option<bool>) = from_str(r#"[1,null,null]"#).unwrap();
        assert_eq!(t, (1, String::new(), None));
        let ids: Vec<Id> = from_str(r#"["x",null]"#).unwrap();
        assert_eq!(ids, vec![Id("x".into()), Id(String::new())]);
    }

    // A key that names a field twice: Go decodes every occurrence into the field in turn.
    // Expected values printed by Go 1.27's json.Unmarshal for the same struct.
    #[test]
    fn a_repeated_key_decodes_as_go() {
        #[derive(Debug, Default, Deserialize)]
        #[serde(default)]
        struct D {
            #[serde(rename = "template")]
            template: String,
            #[serde(rename = "seq")]
            seq: i64,
            #[serde(rename = "labels")]
            labels: Option<std::collections::BTreeMap<String, String>>,
            #[serde(rename = "minSeverity")]
            min: Option<i64>,
            #[serde(rename = "severitySet")]
            set: Vec<i64>,
            #[serde(rename = "in")]
            in_: Inner,
            #[serde(rename = "p")]
            p: Option<Inner>,
            #[serde(rename = "raw")]
            raw: Option<Box<RawValue>>,
            #[serde(rename = "any")]
            any: serde_json::Value,
        }
        let d = |text: &str| from_str::<D>(text).unwrap();
        let inner = |x: i64, y: &str| Inner { x, y: y.to_string() };
        assert_eq!(d(r#"{"template":"a","template":"b"}"#).template, "b");
        assert_eq!(d(r#"{"template":"a","Template":"b"}"#).template, "b");
        assert!(from_str::<D>(r#"{"template":"a","template":5}"#).is_err());
        assert!(from_str::<D>(r#"{"template":5,"template":"a"}"#).is_err());
        assert_eq!(d(r#"{"seq":1,"seq":2}"#).seq, 2);
        assert_eq!(d(r#"{"seq":1,"seq":null}"#).seq, 1);
        let labels = d(r#"{"labels":{"a":"x"},"labels":{"b":"y","a":"z"}}"#).labels.unwrap();
        assert_eq!(format!("{labels:?}"), r#"{"a": "z", "b": "y"}"#);
        let labels = d(r#"{"labels":{"a":"x"},"labels":null,"labels":{"b":"y"}}"#).labels.unwrap();
        assert_eq!(format!("{labels:?}"), r#"{"b": "y"}"#);
        assert_eq!(d(r#"{"minSeverity":100,"minSeverity":null}"#).min, None);
        assert_eq!(d(r#"{"severitySet":[100],"severitySet":[200,300]}"#).set, vec![200, 300]);
        assert_eq!(d(r#"{"in":{"x":1},"in":{"y":"s"}}"#).in_, inner(1, "s"));
        assert_eq!(d(r#"{"in":{"x":1},"in":null}"#).in_, inner(1, ""));
        assert_eq!(d(r#"{"p":{"x":1},"p":{"y":"s"}}"#).p, Some(inner(1, "s")));
        assert_eq!(d(r#"{"p":{"x":1},"p":null,"p":{"y":"s"}}"#).p, Some(inner(0, "s")));
        assert_eq!(d(r#"{"raw":{"a":1},"raw":[2]}"#).raw.unwrap().get(), "[2]");
        assert_eq!(d(r#"{"in":{"x":1,"X":2}}"#).in_, inner(2, ""));
        assert_eq!(d(r#"{"any":{"a":1},"any":{"b":2}}"#).any, serde_json::json!({"b": 2}));
    }

    // Go's array() decodes every occurrence of a slice key into the same slice. The cloud
    // expectations are what json.Unmarshal gave for cloudQuery and cloudProject (Go 1.27).
    #[test]
    fn a_repeated_slice_key_decodes_every_array() {
        let query = |text: &str| from_str::<crate::CloudQuery>(text).map_err(|e| e.to_string());
        let err = query(r#"{"textConditions":[{"mode":"bad"}],"textConditions":[{"value":"b"}]}"#);
        assert!(err.unwrap_err().starts_with(r#"unknown match mode "bad""#));
        let err = query(r#"{"labelConditions":[{"key":"k","scope":"bad"}],"labelConditions":null}"#);
        assert!(err.unwrap_err().starts_with(r#"unknown label scope "bad""#));
        assert!(query(r#"{"severitySet":["x"],"severitySet":[100]}"#).is_err());
        assert_eq!(query(r#"{"severitySet":[500],"severitySet":[null]}"#).unwrap().severity_set, vec![500]);
        let project =
            from_str::<crate::CloudProject>(r#"{"projectID":"p","logNames":["a","b"],"logNames":[null]}"#);
        assert_eq!(project.unwrap().log_names, vec!["a".to_string()]);

        #[derive(Debug, Default, Deserialize)]
        #[serde(default)]
        struct S {
            #[serde(rename = "s")]
            s: Vec<Inner>,
            #[serde(rename = "n")]
            n: Vec<i64>,
        }
        let d = |text: &str| from_str::<S>(text).unwrap();
        let inner = |x: i64, y: &str| Inner { x, y: y.to_string() };
        // Objects merge into the element at their index; the length is the last array's.
        assert_eq!(d(r#"{"s":[{"x":1},{"x":2}],"s":[{"y":"a"}]}"#).s, vec![inner(1, "a")]);
        // An element past a shorter array's length comes back (Go keeps the capacity)...
        assert_eq!(d(r#"{"n":[1,2],"n":[3],"n":[null,null]}"#).n, vec![3, 2]);
        // ...but not past a null or an empty array, which make a new slice.
        assert_eq!(d(r#"{"n":[1,2],"n":null,"n":[null,null]}"#).n, vec![0, 0]);
        assert_eq!(d(r#"{"n":[1,2],"n":[],"n":[null,null]}"#).n, vec![0, 0]);
        assert_eq!(d(r#"{"n":[1,2],"n":[3,4,5]}"#).n, vec![3, 4, 5]);
        assert!(from_str::<S>(r#"{"n":"x","n":[1]}"#).is_err());
    }

    // encoding/json's scanner refuses a text nested deeper than 10000 before it decodes. Go 1.27:
    // checkOverridesFile passes the object with 9999 nested arrays and refuses it with 10000.
    #[test]
    fn a_text_nested_past_go_max_depth_fails() {
        let file =
            |n: usize| format!(r#"{{"format":"jaca.overrides","x":{}1{}}}"#, "[".repeat(n), "]".repeat(n));
        assert!(crate::check_overrides_file(file(9999).as_bytes()).is_ok());
        for n in [10000, 10001] {
            let err = crate::check_overrides_file(file(n).as_bytes()).err().map(|e| e.to_string());
            assert_eq!(err.as_deref(), Some(crate::ERR_NOT_OVERRIDES), "depth {n}");
        }
        let err = from_str::<serde_json::Value>(&file(10000)).unwrap_err();
        assert_eq!(err.to_string(), "invalid character '[' exceeded max depth");
        // Brackets inside a string don't nest.
        let text = format!(r#"{{"x":"{}"}}"#, "[".repeat(20000));
        assert!(from_str::<HashMap<String, String>>(&text).is_ok());
    }

    // json.Unmarshal("null", &x) still calls x's UnmarshalJSON, which starts these types from
    // values other than the zero value (Go 1.27: MasterEnabled true, HasMoreOlder true).
    #[test]
    fn a_top_level_null_runs_the_type_decoder() {
        assert!(from_str::<crate::OverridesState>("null").unwrap().master_enabled);
        assert!(from_str::<crate::CloudStreamState>("null").unwrap().has_more_older);
        let info = from_str::<crate::CloudSessionInfo>("null").unwrap();
        assert!(info.state.has_more_older);
        assert_eq!(info.config, crate::new_cloud_stream_config(""));
        assert_eq!(from_str::<Inner>("null").unwrap(), Inner::default());
        assert_eq!(from_str::<Vec<i64>>("null").unwrap(), Vec::<i64>::new());
    }
}
