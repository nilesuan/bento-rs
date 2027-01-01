//! Reads a struct from a JSON object alone.
//!
//! serde reads one from an array too, whose items it gives to the fields in
//! the order in which the code declares them. So `POST /api/v1/orders` with
//! `[4200]` placed an order, though the OpenAPI document asks for an object,
//! as GraphQL does; an item too many was no unknown field; and a field that
//! moved in the code would have changed what such a body means.

use std::fmt;

use serde::de::{
    Deserialize, DeserializeSeed, Deserializer, EnumAccess, Error, MapAccess, SeqAccess,
    VariantAccess, Visitor,
};

/// A `T` whose structs come from objects alone, at any depth: in a list, in
/// an `Option`, in another struct or in an enum's variant. A tuple still
/// comes from an array.
///
/// What serde reads whole before it knows the type is as it was: an enum with
/// `#[serde(tag = "…")]` or `#[serde(untagged)]`, and what is flattened.
///
/// It also wraps each of serde's parts on the way down, so that every value
/// inside is read the same.
pub(crate) struct Objects<T>(pub(crate) T);

/// Reads a `T` from JSON as [`Json`](crate::Json) reads one from a body: for
/// what takes the API's own JSON from elsewhere, such as a command.
pub fn from_json<'de, T: Deserialize<'de>>(text: &'de str) -> serde_json::Result<T> {
    serde_json::from_str(text).map(|Objects(value)| value)
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Objects<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(Objects(deserializer)).map(Self)
    }
}

/// `Deserializer`'s methods that are passed on as they are.
macro_rules! ask_for {
    ($($method:ident($($name:ident: $kind:ty),*))*) => {$(
        fn $method<V: Visitor<'de>>(
            self,
            $($name: $kind,)*
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            self.0.$method($($name,)* Objects(visitor))
        }
    )*};
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for Objects<D> {
    type Error = D::Error;

    /// What asks for an object, and refuses an array.
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.deserialize_map(visitor)
    }

    ask_for! {
        deserialize_any()
        deserialize_bool()
        deserialize_i8()
        deserialize_i16()
        deserialize_i32()
        deserialize_i64()
        deserialize_i128()
        deserialize_u8()
        deserialize_u16()
        deserialize_u32()
        deserialize_u64()
        deserialize_u128()
        deserialize_f32()
        deserialize_f64()
        deserialize_char()
        deserialize_str()
        deserialize_string()
        deserialize_bytes()
        deserialize_byte_buf()
        deserialize_option()
        deserialize_unit()
        deserialize_unit_struct(name: &'static str)
        deserialize_newtype_struct(name: &'static str)
        deserialize_seq()
        deserialize_tuple(len: usize)
        deserialize_tuple_struct(name: &'static str, len: usize)
        deserialize_map()
        deserialize_enum(name: &'static str, variants: &'static [&'static str])
        deserialize_identifier()
        deserialize_ignored_any()
    }

    fn is_human_readable(&self) -> bool {
        self.0.is_human_readable()
    }
}

/// `Visitor`'s methods that take a value with nothing inside it.
macro_rules! take {
    ($($method:ident($kind:ty))*) => {$(
        fn $method<E: Error>(self, value: $kind) -> Result<Self::Value, E> {
            self.0.$method(value)
        }
    )*};
}

/// `Visitor`'s methods that take what holds more values.
macro_rules! take_inside {
    ($($method:ident: $part:ident)*) => {$(
        fn $method<P: $part<'de>>(self, part: P) -> Result<Self::Value, P::Error> {
            self.0.$method(Objects(part))
        }
    )*};
}

impl<'de, V: Visitor<'de>> Visitor<'de> for Objects<V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(formatter)
    }

    // serde makes of the narrower kinds, such as `i8` and `char`, a wider one.
    take! {
        visit_bool(bool)
        visit_i64(i64)
        visit_i128(i128)
        visit_u64(u64)
        visit_u128(u128)
        visit_f64(f64)
        visit_str(&str)
        visit_borrowed_str(&'de str)
        visit_string(String)
        visit_bytes(&[u8])
        visit_borrowed_bytes(&'de [u8])
        visit_byte_buf(Vec<u8>)
    }

    fn visit_none<E: Error>(self) -> Result<Self::Value, E> {
        self.0.visit_none()
    }

    fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
        self.0.visit_unit()
    }

    take_inside! {
        visit_some: Deserializer
        visit_newtype_struct: Deserializer
        visit_seq: SeqAccess
        visit_map: MapAccess
        visit_enum: EnumAccess
    }
}

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for Objects<S> {
    type Value = S::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<S::Value, D::Error> {
        self.0.deserialize(Objects(deserializer))
    }
}

impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for Objects<A> {
    type Error = A::Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Self::Error> {
        self.0.next_element_seed(Objects(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for Objects<A> {
    type Error = A::Error;

    fn next_key_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Self::Error> {
        self.0.next_key_seed(Objects(seed))
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<S::Value, Self::Error> {
        self.0.next_value_seed(Objects(seed))
    }

    fn size_hint(&self) -> Option<usize> {
        self.0.size_hint()
    }
}

impl<'de, A: EnumAccess<'de>> EnumAccess<'de> for Objects<A> {
    type Error = A::Error;
    type Variant = Objects<A::Variant>;

    fn variant_seed<S: DeserializeSeed<'de>>(
        self,
        seed: S,
    ) -> Result<(S::Value, Self::Variant), Self::Error> {
        let (name, variant) = self.0.variant_seed(Objects(seed))?;
        Ok((name, Objects(variant)))
    }
}

impl<'de, A: VariantAccess<'de>> VariantAccess<'de> for Objects<A> {
    type Error = A::Error;

    fn unit_variant(self) -> Result<(), Self::Error> {
        self.0.unit_variant()
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(
        self,
        seed: S,
    ) -> Result<S::Value, Self::Error> {
        self.0.newtype_variant_seed(Objects(seed))
    }

    fn tuple_variant<V: Visitor<'de>>(
        self,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.tuple_variant(len, Objects(visitor))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.struct_variant(fields, FromObject(visitor))
    }
}

/// Takes what a visitor takes from an object, and nothing else.
struct FromObject<V>(V);

impl<'de, V: Visitor<'de>> Visitor<'de> for FromObject<V> {
    type Value = V::Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.expecting(formatter)
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
        self.0.visit_map(Objects(map))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        ffi::CString,
        fmt::{Debug, Display},
    };

    use serde::Deserialize;
    use serde_json::Value;

    use super::*;

    #[derive(Debug, PartialEq, Deserialize)]
    struct Line {
        sku: String,
        #[serde(default)]
        count: u8,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Order {
        line: Line,
    }

    #[derive(Debug, PartialEq, Deserialize)]
    enum Payment {
        Cash,
        Card(Line),
        Two(u8, Line),
        Transfer { to: Line },
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Nothing;

    #[derive(Debug, PartialEq, Deserialize)]
    struct Wrapped(Line);

    #[derive(Debug, PartialEq, Deserialize)]
    struct Pair(u8, Line);

    /// What serde reads from `text`, and what [`from_json`] does.
    fn read<T: Deserialize<'static>>(text: &'static str) -> [Result<T, String>; 2] {
        let said = |err: &dyn Display| err.to_string();
        [
            serde_json::from_str(text).map_err(|err| said(&err)),
            from_json(text).map_err(|err| said(&err)),
        ]
    }

    fn read_from_an_object_alone<T>(object: &'static str, array: &'static str)
    where
        T: Deserialize<'static> + Debug + PartialEq,
    {
        let [by_serde, from_the_object] = read::<T>(object);
        assert!(by_serde.is_ok(), "{object}: {by_serde:?}");
        assert_eq!(from_the_object, by_serde, "{object}");

        let [by_serde, from_the_array] = read::<T>(array);
        assert!(by_serde.is_ok(), "serde refuses {array}: {by_serde:?}");
        let refused = from_the_array.expect_err(array);
        assert!(
            refused.starts_with("invalid type: sequence, expected struct "),
            "{array}: {refused}"
        );
    }

    #[test]
    fn a_struct_is_read_from_an_object_and_never_from_an_array() {
        read_from_an_object_alone::<Line>(r#"{"sku":"a","count":2}"#, r#"["a",2]"#);
        read_from_an_object_alone::<Order>(r#"{"line":{"sku":"a"}}"#, r#"{"line":["a",0]}"#);
        read_from_an_object_alone::<Vec<Line>>(r#"[{"sku":"a"}]"#, r#"[["a",0]]"#);
        read_from_an_object_alone::<Option<Line>>(r#"{"sku":"a"}"#, r#"["a",0]"#);
        read_from_an_object_alone::<(u8, Line)>(r#"[1,{"sku":"a"}]"#, r#"[1,["a",0]]"#);
        read_from_an_object_alone::<BTreeMap<String, Line>>(
            r#"{"a":{"sku":"a"}}"#,
            r#"{"a":["a",0]}"#,
        );
        read_from_an_object_alone::<Wrapped>(r#"{"sku":"a"}"#, r#"["a",0]"#);
        read_from_an_object_alone::<Pair>(r#"[1,{"sku":"a"}]"#, r#"[1,["a",0]]"#);
        read_from_an_object_alone::<Payment>(r#"{"Card":{"sku":"a"}}"#, r#"{"Card":["a",0]}"#);
        read_from_an_object_alone::<Payment>(
            r#"{"Two":[1,{"sku":"a"}]}"#,
            r#"{"Two":[1,["a",0]]}"#,
        );
        read_from_an_object_alone::<Payment>(
            r#"{"Transfer":{"to":{"sku":"a"}}}"#,
            r#"{"Transfer":{"to":["a",0]}}"#,
        );
        read_from_an_object_alone::<Payment>(
            r#"{"Transfer":{"to":{"sku":"a"}}}"#,
            r#"{"Transfer":[{"sku":"a"}]}"#,
        );
    }

    /// Each value here, wrong ones for the type included, gives what serde
    /// gives without [`Objects`]: the value, or the error's own words.
    fn read_as_by_serde<T: Deserialize<'static> + Debug + PartialEq>() {
        for text in [
            "",
            "null",
            "true",
            "0",
            "-1",
            "300",
            "-170141183460469231731687303715884105728",
            "340282366920938463463374607431768211455",
            "0.5",
            "1e999",
            r#""""#,
            r#""a""#,
            r#""a\u0062""#,
            r#""Cash""#,
            r#""Card""#,
            r#""Transfer""#,
            "[]",
            "[1]",
            "[97,98]",
            r#"[1,{"sku":"a"}]"#,
            r#"[1,{"sku":"a"},2]"#,
            "{}",
            r#"{"a":1}"#,
            r#"{"a":[1,{"b":[2]}]}"#,
            r#"{"sku":1}"#,
            r#"{"sku":"a","sku":"b"}"#,
            r#"{"sku":"a","count":300}"#,
            r#"{"sku":"a","more":[[1]]}"#,
            r#"{"sku":"a"} {}"#,
            r#"{"Cash":null}"#,
            r#"{"Two":[1]}"#,
            r#"{"Transfer":{}}"#,
            r#"{"Transfer":1}"#,
            r#"{"Transfer":null}"#,
            r#"{"Other":{}}"#,
        ] {
            let [by_serde, here] = read::<T>(text);
            assert_eq!(here, by_serde, "{text}");
        }
    }

    #[test]
    fn everything_else_is_read_as_by_serde() {
        read_as_by_serde::<bool>();
        read_as_by_serde::<i8>();
        read_as_by_serde::<i16>();
        read_as_by_serde::<i32>();
        read_as_by_serde::<i64>();
        read_as_by_serde::<i128>();
        read_as_by_serde::<u8>();
        read_as_by_serde::<u16>();
        read_as_by_serde::<u32>();
        read_as_by_serde::<u64>();
        read_as_by_serde::<u128>();
        read_as_by_serde::<f32>();
        read_as_by_serde::<f64>();
        read_as_by_serde::<char>();
        read_as_by_serde::<&str>();
        read_as_by_serde::<String>();
        read_as_by_serde::<&[u8]>();
        read_as_by_serde::<CString>();
        read_as_by_serde::<()>();
        read_as_by_serde::<Nothing>();
        read_as_by_serde::<Option<u8>>();
        read_as_by_serde::<Vec<u8>>();
        read_as_by_serde::<(u8, Line)>();
        read_as_by_serde::<Pair>();
        read_as_by_serde::<BTreeMap<String, Value>>();
        read_as_by_serde::<Value>();
        read_as_by_serde::<Payment>();
    }

    /// `[]` stood for every struct whose fields may all be left out.
    #[test]
    fn an_empty_array_is_no_empty_object() {
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(default)]
        struct Description {
            text: String,
        }
        impl Default for Description {
            fn default() -> Self {
                Self {
                    text: "none".to_owned(),
                }
            }
        }

        read_from_an_object_alone::<Description>("{}", "[]");
    }
}
