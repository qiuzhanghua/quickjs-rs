//! `ArrayBuffer` and the typed-array views.
//!
//! # A view, not a copy
//!
//! A typed array is a *window* onto an `ArrayBuffer`'s bytes: `new Float32Array(buffer, 8, 1)`
//! shares storage with `new Uint8Array(buffer)`, so a write through one is visible through
//! the other. That is the whole point of the type — it is how a script reinterprets a byte
//! range as numbers — and it is why the bytes live in the buffer object rather than in each
//! view. The views hold a `Gc<JsObject>` of their buffer rather than an `Rc` of its storage,
//! so the collector can see the reference and the buffer cannot be freed while a view lives.
//!
//! # Coercion on write
//!
//! Every store runs `ToNumber` and then the type's own conversion. The interesting cases are
//! two:
//!
//! - an integer type *wraps*, so `new Int8Array(1)[0] = 255` reads back `-1`;
//! - `Uint8ClampedArray` *clamps* instead, so `-100` becomes `0` and `1233.5` becomes `255`,
//!   and it rounds to nearest-even rather than truncating (`0.5` becomes `0`, `1.5` becomes
//!   `2`).
//!
//! # `Float16`
//!
//! Rust has no half-precision type, so the encoding is done by hand. It only has to be exact
//! enough to round-trip the values a script stores; the code below is the standard
//! round-to-nearest-even conversion with subnormals, infinities and `NaN` handled.
//!
//! # Detached buffers
//!
//! `ArrayBuffer.prototype.transfer()` hands the bytes to a new buffer and leaves this one
//! detached. A view of a detached buffer reads `undefined` from every index and reports a
//! length of `0`, which is what the reference does; the storage stays behind the `Rc` so all
//! the views see the transition at once.

use crate::builtins::{arg, define_method, install_species_accessor, install_tag};
use crate::interp::{Interp, JsResult};
use crate::object::{BufferStorage, JsObject, Property, ViewLength};
use crate::value::Value;
use js_gc::Gc;
use std::cell::RefCell;
use std::rc::Rc;

/// Which element type a view reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementType {
    /// `Int8Array`
    Int8,
    /// `Uint8Array`
    Uint8,
    /// `Uint8ClampedArray`
    Uint8Clamped,
    /// `Int16Array`
    Int16,
    /// `Uint16Array`
    Uint16,
    /// `Int32Array`
    Int32,
    /// `Uint32Array`
    Uint32,
    /// `Float16Array`
    Float16,
    /// `Float32Array`
    Float32,
    /// `Float64Array`
    Float64,
    /// `BigInt64Array`
    BigInt64,
    /// `BigUint64Array`
    BigUint64,
}

/// The view types, in the order their prototypes are installed.
pub const ELEMENT_TYPES: [(ElementType, &str); 12] = [
    (ElementType::Int8, "Int8Array"),
    (ElementType::Uint8, "Uint8Array"),
    (ElementType::Uint8Clamped, "Uint8ClampedArray"),
    (ElementType::Int16, "Int16Array"),
    (ElementType::Uint16, "Uint16Array"),
    (ElementType::Int32, "Int32Array"),
    (ElementType::Uint32, "Uint32Array"),
    (ElementType::Float16, "Float16Array"),
    (ElementType::Float32, "Float32Array"),
    (ElementType::Float64, "Float64Array"),
    (ElementType::BigInt64, "BigInt64Array"),
    (ElementType::BigUint64, "BigUint64Array"),
];

impl ElementType {
    /// Bytes per element.
    pub fn size(self) -> usize {
        match self {
            ElementType::Int8 | ElementType::Uint8 | ElementType::Uint8Clamped => 1,
            ElementType::Int16 | ElementType::Uint16 | ElementType::Float16 => 2,
            ElementType::Int32 | ElementType::Uint32 | ElementType::Float32 => 4,
            ElementType::Float64 | ElementType::BigInt64 | ElementType::BigUint64 => 8,
        }
    }

    /// Whether elements are `BigInt`s rather than numbers.
    ///
    /// The two behave differently in ways that reach most methods: the sort order, what a
    /// literal element converts to, and whether a Number is a `TypeError`.
    pub fn is_bigint(self) -> bool {
        matches!(self, ElementType::BigInt64 | ElementType::BigUint64)
    }

    /// The name, as `Symbol.toStringTag` and the class tag report it.
    pub fn name(self) -> &'static str {
        ELEMENT_TYPES
            .into_iter()
            .find(|(kind, _)| *kind == self)
            .map(|(_, name)| name)
            .unwrap_or("TypedArray")
    }

    /// Read the element at `offset`.
    ///
    /// A short buffer — only reachable if a view was built over a truncated one — reads as
    /// `0` rather than panicking, because a script must not be able to make the engine abort.
    pub fn read(self, heap: &js_gc::Heap, bytes: &[u8], offset: usize) -> Value {
        let slice = bytes.get(offset..offset + self.size());
        let Some(slice) = slice else {
            // A short buffer reads as the type's zero, which for a BigInt type is `0n`.
            return match self {
                ElementType::BigInt64 | ElementType::BigUint64 => {
                    Value::BigInt(js_gc::Gc::new(heap, crate::bigint::BigInt::zero()))
                }
                _ => Value::Int(0),
            };
        };
        match self {
            ElementType::Int8 => Value::Int(slice[0] as i8 as i32),
            ElementType::Uint8 | ElementType::Uint8Clamped => Value::Int(slice[0] as i32),
            ElementType::Int16 => Value::Int(i16::from_le_bytes([slice[0], slice[1]]) as i32),
            ElementType::Uint16 => Value::Int(u16::from_le_bytes([slice[0], slice[1]]) as i32),
            ElementType::Int32 => {
                Value::Int(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
            }
            // An unsigned 32-bit value does not fit `i32`, so it becomes a float. The
            // reference keeps it a number too, and the value is exact in an `f64`.
            ElementType::Uint32 => {
                Value::Float(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]) as f64)
            }
            ElementType::Float16 => {
                Value::Float(f16_to_f64(u16::from_le_bytes([slice[0], slice[1]])))
            }
            ElementType::Float32 => {
                Value::Float(f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]) as f64)
            }
            ElementType::Float64 => Value::Float(f64::from_le_bytes([
                slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
            ])),
            // A BigInt element reads back as a `BigInt`, never as a number: `typeof
            // new BigInt64Array(1)[0]` is `"bigint"` and `0n`, not `0`.
            ElementType::BigInt64 => Value::BigInt(js_gc::Gc::new(
                heap,
                crate::bigint::BigInt::from_i64(i64::from_le_bytes([
                    slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
                ])),
            )),
            ElementType::BigUint64 => Value::BigInt(js_gc::Gc::new(
                heap,
                crate::bigint::BigInt::from_u64(u64::from_le_bytes([
                    slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
                ])),
            )),
        }
    }

    /// Store `value` into the element at `offset`.
    ///
    /// `value` must already be the primitive this element type stores — a number for the
    /// numeric types, a BigInt for the two `BigInt` ones. [`write_element`] is what
    /// applies `ToNumber`/`ToBigInt` beforehand, because both can run script (`valueOf`)
    /// and the storage borrow must not be held across that.
    ///
    /// The `Err` carries the reason, which the caller turns into a `TypeError`.
    pub fn write(self, bytes: &mut [u8], offset: usize, value: &Value) -> Result<(), &'static str> {
        let size = self.size();
        if offset + size > bytes.len() {
            return Ok(());
        }
        // A BigInt element type stores the BigInt itself, modulo `2^64`.
        if matches!(self, ElementType::BigInt64 | ElementType::BigUint64) {
            let Value::BigInt(big) = value else {
                return Err(NOT_A_BIGINT);
            };
            let slice = &mut bytes[offset..offset + size];
            let bits = match self {
                ElementType::BigInt64 => big.to_i64_wrapping() as u64,
                _ => big.to_u64_wrapping(),
            };
            slice.copy_from_slice(&bits.to_le_bytes());
            return Ok(());
        }
        // The numeric types: every primitive has a number form except a Symbol, which
        // `ToNumber` refuses. Answering `NaN` here would store a wrong element silently.
        if matches!(value, Value::Symbol(_)) {
            return Err(NOT_A_NUMBER);
        }
        let number = value.to_number();
        let slice = &mut bytes[offset..offset + size];
        match self {
            ElementType::Int8 => slice[0] = to_integer(number) as i8 as u8,
            ElementType::Uint8 => slice[0] = to_integer(number) as u8,
            ElementType::Uint8Clamped => slice[0] = clamp_to_uint8(number),
            ElementType::Int16 => slice.copy_from_slice(&(to_integer(number) as i16).to_le_bytes()),
            ElementType::Uint16 => {
                slice.copy_from_slice(&(to_integer(number) as u16).to_le_bytes())
            }
            ElementType::Int32 => slice.copy_from_slice(&(to_integer(number) as i32).to_le_bytes()),
            ElementType::Uint32 => {
                slice.copy_from_slice(&(to_integer(number) as u32).to_le_bytes())
            }
            ElementType::Float16 => slice.copy_from_slice(&f64_to_f16(number).to_le_bytes()),
            ElementType::Float32 => slice.copy_from_slice(&(number as f32).to_le_bytes()),
            ElementType::Float64 => slice.copy_from_slice(&number.to_le_bytes()),
            // Handled above; unreachable, but the match has to be exhaustive.
            ElementType::BigInt64 | ElementType::BigUint64 => {}
        }
        Ok(())
    }
}

/// Why an element write was refused: the target is a BigInt type and the value is not one.
pub const NOT_A_BIGINT: &str = "cannot convert a Number to a BigInt";

/// Why an element write was refused: the target is numeric and the value has no number form.
pub const NOT_A_NUMBER: &str = "cannot convert a Symbol or BigInt to a number";

/// `ToIntegerOrInfinity`, truncated toward zero, as the integer element types need it.
///
/// A cast through `i64` would be undefined for out-of-range floats in Rust (`as` saturates
/// since 1.45, which is the behaviour wanted here anyway), so the wrap happens at the target
/// width — `as i8` and friends keep the low bits, which is exactly the spec's modulo.
fn to_integer(number: f64) -> i64 {
    if number.is_nan() {
        return 0;
    }
    if number.is_infinite() {
        // The modulo of an infinity is 0 in every engine; the alternative is to wrap the
        // saturated value, which no script expects.
        return 0;
    }
    number.trunc() as i64
}

/// `ToUint8Clamp`: round half to even, then clamp into `0..=255`.
fn clamp_to_uint8(number: f64) -> u8 {
    if number.is_nan() || number <= 0.0 {
        return 0;
    }
    if number >= 255.0 {
        return 255;
    }
    // `round_ties_even` is what the spec asks for; `0.5` must land on `0`, not `1`.
    let rounded = number.round_ties_even();
    rounded as u8
}

/// Decode an IEEE-754 binary16 value.
///
/// `pub(crate)` because `Math.f16round` is defined in terms of exactly this pair — "round to
/// nearest binary16, then read back as a double". Sharing the two functions instead of
/// writing a second half-float conversion is the difference between one rounding rule and
/// two that can drift: `Math.f16round(x)` has to agree bit for bit with what
/// `new Float16Array([x])[0]` stores, and the only way to guarantee that is to call it.
pub(crate) fn f16_to_f64(bits: u16) -> f64 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = ((bits >> 10) & 0x1f) as i32;
    let mantissa = (bits & 0x3ff) as f64;
    if exponent == 0 {
        // Zero or subnormal: no implicit leading bit, and the scale is the smallest one.
        sign * mantissa * 2f64.powi(-24)
    } else if exponent == 0x1f {
        if mantissa == 0.0 {
            sign * f64::INFINITY
        } else {
            f64::NAN
        }
    } else {
        sign * (1.0 + mantissa / 1024.0) * 2f64.powi(exponent - 15)
    }
}

/// Encode a value as IEEE-754 binary16, rounding to nearest even.
pub(crate) fn f64_to_f16(value: f64) -> u16 {
    if value.is_nan() {
        return 0x7e00;
    }
    let sign = if value.is_sign_negative() {
        0x8000u16
    } else {
        0
    };
    let magnitude = value.abs();
    if magnitude == 0.0 {
        return sign;
    }
    // The overflow threshold is 65520, not 65504: 65504 is the largest finite binary16 and
    // the next representable value is infinity, so values in (65504, 65520) round *down* to
    // 65504 under round-half-to-even (65520 itself is the tie and rounds up). Comparing
    // against 65504 sent 65505..65519 to infinity, which the reference stores as 65504.
    if magnitude >= 65520.0 {
        return sign | 0x7c00; // infinity
    }
    if magnitude < 6.103_515_625e-5 {
        // Subnormal: the mantissa counts in units of 2^-24, rounded to nearest even.
        let scaled = magnitude / 2f64.powi(-24);
        let mantissa = scaled.round_ties_even();
        return sign | (mantissa as u16);
    }
    // Normal: 1.m × 2^(e-15), so the exponent field is e + 15 and the mantissa keeps 10 bits.
    let exponent = magnitude.log2().floor() as i32;
    let biased = exponent + 15;
    let mantissa = (magnitude / 2f64.powi(exponent) - 1.0) * 1024.0;
    let rounded = mantissa.round_ties_even();
    if rounded >= 1024.0 {
        // Rounding carried into the exponent.
        let biased = biased + 1;
        if biased >= 0x1f {
            return sign | 0x7c00;
        }
        return sign | ((biased as u16) << 10);
    }
    sign | ((biased as u16) << 10) | (rounded as u16)
}

/// Install `ArrayBuffer` and every typed-array view.
pub fn install(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) {
    install_array_buffer(interp, object_proto);
    install_views(interp, object_proto);
    install_data_view(interp, object_proto);
}

fn install_array_buffer(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));
    // `new_native_ctor`, not `new_native_constructor`: every refusal here (a bad length, a
    // `maxByteLength` below it, an allocation that cannot be made) has to happen before
    // `new.target.prototype` is read, and only the former leaves the instance to us.
    let constructor = interp.new_native_ctor("ArrayBuffer", 1, buffer_constructor);
    constructor.define(
        "prototype",
        Property::with_attributes(Value::Object(proto.clone()), false, false),
    );
    proto.define(
        "constructor",
        Property::with_attributes(Value::Object(constructor.clone()), true, false),
    );
    define_method(&proto, "transfer", 0, buffer_transfer_keep, interp);
    define_method(
        &proto,
        "transferToFixedLength",
        0,
        buffer_transfer_to_fixed_length,
        interp,
    );
    define_method(&proto, "slice", 2, buffer_slice, interp);
    define_method(
        &proto,
        "sliceToImmutable",
        2,
        buffer_slice_to_immutable,
        interp,
    );
    define_method(
        &proto,
        "transferToImmutable",
        0,
        buffer_transfer_to_immutable,
        interp,
    );
    define_method(&proto, "resize", 1, buffer_resize, interp);
    define_method(&constructor, "isView", 1, buffer_is_view, interp);
    // `immutable` is an accessor for the reason `byteLength` is: it answers a slot, and a
    // detached buffer still has the slot — `transferToImmutable` leaves its source detached
    // and reports `false` for it afterwards.
    let immutable_getter = interp.new_native("get immutable", 0, buffer_immutable);
    proto.define(
        "immutable",
        Property {
            getter: Some(Value::Object(immutable_getter)),
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );
    // `maxByteLength` and `resizable` are accessors for the same reason `byteLength` is: a
    // detached buffer answers `0`/`false` rather than a stale number.
    let max_getter = interp.new_native("get maxByteLength", 0, buffer_max_byte_length_getter);
    proto.define(
        "maxByteLength",
        Property {
            getter: Some(Value::Object(max_getter)),
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );
    let resizable_getter = interp.new_native("get resizable", 0, buffer_resizable);
    proto.define(
        "resizable",
        Property {
            getter: Some(Value::Object(resizable_getter)),
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );
    // `detached` (§25.1.5.1) answers the slot rather than the length: a buffer can be
    // zero-length and alive, and only `transfer`/`transferToFixedLength` detach. It is the
    // readable form of the state `transfer` leaves behind.
    let detached_getter = interp.new_native("get detached", 0, buffer_detached);
    proto.define(
        "detached",
        Property {
            getter: Some(Value::Object(detached_getter)),
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );
    // `byteLength` is an accessor so a detached buffer reports `0` instead of a stale size.
    let getter = interp.new_native("get byteLength", 0, buffer_byte_length);
    proto.define(
        "byteLength",
        Property {
            getter: Some(Value::Object(getter)),
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );
    install_tag(&proto, "ArrayBuffer", interp);
    install_species_accessor(&constructor, interp);
    interp.realm.array_buffer_proto = Some(proto);
    let global = interp.realm.global.clone();
    global.define(
        "ArrayBuffer",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
}

fn install_views(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) {
    // One shared prototype carries every method and every accessor; each element type gets a
    // prototype of its own on top of it, which is what lets `BYTES_PER_ELEMENT` and the
    // string tag differ per type while the behaviour is written once.
    let shared = interp.new_object(Some(object_proto.clone()));
    define_method(&shared, "set", 1, set_from, interp);
    define_method(&shared, "fill", 1, fill, interp);
    define_method(&shared, "join", 1, join, interp);
    // §23.2.3.31: `%TypedArray%.prototype.toString` **is** `Array.prototype.toString`, the
    // same function object — `TypedArray/prototype/toString` compares them with
    // `assert.sameValue`, so defining a wrapper over `join` is not enough.
    let array_to_string = interp.realm.array_proto.own_property("toString");
    if let Some(to_string) = array_to_string.and_then(|property| property.value)
        && matches!(&to_string, Value::Object(function) if function.is_callable())
    {
        shared.define(
            "toString",
            crate::object::Property::with_attributes(to_string, true, false),
        );
    }
    define_method(&shared, "toLocaleString", 0, to_locale_string, interp);
    define_method(&shared, "slice", 2, slice, interp);
    define_method(&shared, "subarray", 2, subarray, interp);
    // The whole `%TypedArray%.prototype` iteration family, which was absent: every
    // `[].map.call(typedArray, f)` reached `undefined is not a function`.
    define_method(&shared, "at", 1, at as crate::object::NativeFn, interp);
    define_method(&shared, "every", 1, every, interp);
    define_method(&shared, "some", 1, some, interp);
    define_method(&shared, "forEach", 1, for_each, interp);
    define_method(&shared, "map", 1, map, interp);
    define_method(&shared, "filter", 1, filter, interp);
    define_method(&shared, "reduce", 1, reduce, interp);
    define_method(&shared, "reduceRight", 1, reduce_right, interp);
    define_method(&shared, "find", 1, find, interp);
    define_method(&shared, "findIndex", 1, find_index, interp);
    define_method(&shared, "findLast", 1, find_last, interp);
    define_method(&shared, "findLastIndex", 1, find_last_index, interp);
    define_method(&shared, "indexOf", 1, index_of, interp);
    define_method(&shared, "lastIndexOf", 1, last_index_of, interp);
    define_method(&shared, "includes", 1, includes, interp);
    define_method(&shared, "reverse", 0, reverse, interp);
    define_method(&shared, "sort", 1, sort, interp);
    define_method(&shared, "copyWithin", 2, copy_within, interp);
    define_method(&shared, "with", 2, with, interp);
    define_method(&shared, "toReversed", 0, to_reversed, interp);
    define_method(&shared, "toSorted", 1, to_sorted, interp);
    define_method(&shared, "values", 0, values, interp);
    define_method(&shared, "keys", 0, keys, interp);
    define_method(&shared, "entries", 0, entries, interp);
    // `%TypedArray%.prototype[Symbol.iterator]` *is* `values`, not a wrapper around it.
    if let Some(values_fn) = shared.own_property("values").and_then(|p| p.value) {
        let key = interp
            .realm
            .well_known_key(crate::interp::WellKnown::Iterator);
        shared.define_key(&key, Property::with_attributes(values_fn, true, false));
    }
    for (name, getter) in [
        ("buffer", buffer_of as crate::object::NativeFn),
        ("byteOffset", byte_offset_of),
        ("byteLength", byte_length_of),
        ("length", length_of),
        ("[Symbol.toStringTag]", tag_of),
    ] {
        // An accessor's `name` is `get <key>` — `get buffer`, `get [Symbol.toStringTag]` —
        // not the bare key. `buffer/name.js` and `Symbol.toStringTag/name.js` both read
        // this back off the descriptor.
        let function = interp.new_native(format!("get {name}"), 0, getter);
        let key = if name == "[Symbol.toStringTag]" {
            interp
                .realm
                .well_known_key(crate::interp::WellKnown::ToStringTag)
        } else {
            crate::object::PropertyKey::from(name)
        };
        shared.define_key(
            &key,
            Property {
                getter: Some(Value::Object(function)),
                enumerable: false,
                configurable: true,
                ..Property::default()
            },
        );
    }
    interp.realm.typed_array_proto = Some(shared.clone());
    // Built after the shared prototype exists, because `%TypedArray%.prototype` *is* that
    // object and `constructor` has to point back at the intrinsic.
    let intrinsic = install_typed_array_intrinsic(interp, &shared);

    let global = interp.realm.global.clone();
    for (element, name) in ELEMENT_TYPES {
        let proto = interp.new_object(Some(shared.clone()));
        proto.define(
            "BYTES_PER_ELEMENT",
            Property::with_attributes(Value::Int(element.size() as i32), false, false),
        );
        let constructor = interp.new_native_ctor(name, 3, view_constructor);
        // `Object.getPrototypeOf(Int8Array)` is `%TypedArray%`, which is where `from` and
        // `of` live; without it the statics were unreachable from every constructor.
        constructor.set_proto(Some(intrinsic.clone()));
        // The element type is an internal slot, not a property: a real `_element` property
        // showed up in `Object.getOwnPropertyNames(Int8Array.prototype)` and
        // `Object.getOwnPropertyNames(Int8Array)`, which `prototype-constructor-identity`
        // compares against the spec's exact lists.
        interp.internal_set(&constructor, "_element", Value::Int(element as i32));
        constructor.define(
            "BYTES_PER_ELEMENT",
            Property::with_attributes(Value::Int(element.size() as i32), false, false),
        );
        constructor.define(
            "prototype",
            Property::with_attributes(Value::Object(proto.clone()), false, false),
        );
        proto.define(
            "constructor",
            Property::with_attributes(Value::Object(constructor.clone()), true, false),
        );
        // Remembered so a method that answers with a fresh view can give it the right
        // prototype; `new_view` looks the type up in this vector.
        interp.realm.typed_array_protos.push(proto.clone());
        // The `uint8array-base64` proposal puts six methods on `Uint8Array` alone, so they
        // cannot go on the shared `%TypedArray%` — `Uint16Array.fromHex` must not exist.
        if element == ElementType::Uint8 {
            crate::builtins::base64::install(interp, &constructor, &proto);
        }
        global.define(
            name,
            Property::with_attributes(Value::Object(constructor), true, false),
        );
    }
}

/// `ArrayBuffer.prototype[Symbol.toStringTag]`.
/// `new ArrayBuffer(length)`.
/// `ArrayBuffer(length [, options])`.
///
/// Everything that can be refused is refused before the instance exists: §25.1.3.1 runs
/// `ToIndex`, reads `options.maxByteLength`, compares the two and allocates the data block,
/// and only then `OrdinaryCreateFromConstructor`. The order is observable, and
/// `options-maxbytelength-compared-before-object-creation` observes it with a throwing
/// `new.target.prototype` getter — so this constructor is registered as
/// `new_native_ctor`, the one whose instance `new` does not build up front.
fn buffer_constructor(interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    // §25.1.3.1 step 1: `If NewTarget is undefined, throw a TypeError exception`. Every
    // other built-in constructor has a `[[Call]]` that either works or refuses for its own
    // reason; `ArrayBuffer()` is a plain `TypeError` (`undefined-newtarget-throws`).
    if !matches!(interp.current_new_target(), Value::Object(_)) {
        return Err(interp.type_error("Constructor ArrayBuffer requires 'new'"));
    }
    let length = to_index(interp, &arg(args, 0), "array buffer length")?;
    // The optional second argument is the options bag: `{maxByteLength}` makes the buffer
    // resizable. Absent means fixed-length, which is the case every other caller wants.
    let max_byte_length = buffer_max_byte_length(interp, &arg(args, 1))?;
    if max_byte_length.is_some_and(|max| max < length) {
        return Err(interp.range_error("invalid array buffer max length"));
    }
    // `OrdinaryCreateFromConstructor` before `CreateByteDataBlock`: a throwing
    // `new.target.prototype` getter wins over an allocation that could not be made. The two
    // orders are pinned by two tests pointing opposite ways —
    // `data-allocation-after-object-creation` wants the getter first, and
    // `options-maxbytelength-compared-before-object-creation` wants the `maxByteLength`
    // comparison before the getter — which is why only *this* one moves.
    let default_proto = interp
        .realm
        .array_buffer_proto
        .clone()
        .unwrap_or_else(|| interp.realm.object_proto.clone());
    let object = interp.new_ctor_instance(default_proto)?;
    // The reference checks both limits *after* `OrdinaryCreateFromConstructor`; that order
    // is observable through a throwing `new.target.prototype` getter
    // (`data-allocation-after-object-creation`), so the checks stay here rather than with
    // the argument validation above.
    if length > i32::MAX as usize {
        return Err(interp.range_error("invalid array buffer length"));
    }
    if max_byte_length.is_some_and(|max| max > i32::MAX as usize) {
        return Err(interp.range_error("invalid max array buffer length"));
    }
    // The allocation can fail, and the spec makes that a `RangeError`
    // (`CreateByteDataBlock`: "if it is impossible to create such a Data Block, throw a
    // RangeError"). Letting `vec![0; length]` abort the process made
    // `new ArrayBuffer(7 * 1024**5)` a crash instead of an exception — which is also what
    // `ArrayBuffer/allocation-limit.js` asserts, so it has to be caught here rather than
    // left to the allocator.
    let bytes = allocate_buffer_bytes(interp, length)?;
    object.set_array_buffer_accounted(
        interp.heap,
        Rc::new(RefCell::new(BufferStorage {
            bytes,
            detached: false,
            max_byte_length,
            immutable: false,
            release: None,
        })),
    );
    Ok(Value::Object(object))
}

/// A zeroed byte vector of `length` bytes, or `None` if the allocation would fail.
///
/// `try_reserve_exact` rather than `vec![0; length]`: the latter aborts on failure, and a
/// script must not be able to abort the engine by asking for a buffer the machine cannot
/// give it. The reserve is done in one step so that a huge length fails immediately instead
/// of zeroing page by page until the process dies.
fn allocate_zeroed(length: usize) -> Option<Vec<u8>> {
    let mut bytes: Vec<u8> = Vec::new();
    bytes.try_reserve_exact(length).ok()?;
    bytes.resize(length, 0);
    Some(bytes)
}

/// Allocate zeroed bytes for an `ArrayBuffer`, respecting the runtime's memory limit.
///
/// The length limit is the reference's 2 GB ceiling. The memory limit is checked *before*
/// asking the allocator so a host limit reports the catchable `InternalError: out of
/// memory` the reference reports, while an ordinary allocation failure remains the spec's
/// `RangeError`. The allocation itself is fallible, so a huge request cannot abort the
/// process.
fn allocate_buffer_bytes(interp: &mut Interp<'_>, length: usize) -> JsResult<Vec<u8>> {
    if length > i32::MAX as usize {
        return Err(interp.range_error("invalid array buffer length"));
    }
    interp.reserve(length)?;
    allocate_zeroed(length).ok_or_else(|| interp.range_error("invalid array buffer length"))
}

/// `maxByteLength` from the constructor's options bag, or `None` for a fixed-length buffer.
///
/// Read the way the spec reads an options object: only an *object* argument has properties to
/// read, and a non-number `maxByteLength` is a `RangeError` rather than being ignored — a
/// buffer silently not resizable would be the wrong answer for `assert(ab.resizable)`.
fn buffer_max_byte_length(interp: &mut Interp<'_>, options: &Value) -> JsResult<Option<usize>> {
    let Some(object) = options.as_object().cloned() else {
        return Ok(None);
    };
    let max = interp.get_property(&object, "maxByteLength")?;
    match max {
        None | Some(Value::Undefined) => Ok(None),
        Some(value) => {
            let number = to_integer_or_infinity(interp, &value)?;
            if !(0.0..=9_007_199_254_740_991.0).contains(&number) {
                return Err(interp.range_error("invalid max byte length"));
            }
            Ok(Some(number as usize))
        }
    }
}

/// `ArrayBuffer.prototype.maxByteLength`.
fn buffer_max_byte_length_getter(
    interp: &mut Interp<'_>,
    this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    let storage = storage.borrow();
    Ok(Value::Float(if storage.detached {
        0.0
    } else {
        storage.max_byte_length() as f64
    }))
}

/// `ArrayBuffer.prototype.resizable`.
fn buffer_resizable(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    // `IsResizableArrayBuffer` looks at the `[[ArrayBufferMaxByteLength]]` *slot*, so a
    // detached buffer keeps answering `true` — only `byteLength`/`maxByteLength` collapse to
    // zero. Adding the detached check here made
    // `ArrayBuffer/prototype/resizable/detached-buffer.js` fail on its second assertion.
    let resizable = storage.borrow().is_resizable();
    Ok(Value::Bool(resizable))
}

/// `ArrayBuffer.prototype.detached`.
fn buffer_detached(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    let detached = storage.borrow().detached;
    Ok(Value::Bool(detached))
}

/// `ArrayBuffer.prototype.resize(newLength)`.
///
/// Growing zero-fills and shrinking truncates, which is what `Vec::resize` does — the two
/// behaviours the spec asks for and the reason the old bytes are kept intact across a grow.
fn buffer_resize(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    // `resize`'s step order puts `IsImmutableBuffer` before **everything else**, including
    // `ToIndex(newLength)` — `this-is-immutable-arraybuffer-object` asserts that by
    // comparing the `newLength.valueOf` log against `[]`. Every other refusal in this
    // function comes *after* the conversion: `coerced-new-length-detach` needs the
    // `valueOf` of an already-detached buffer to run, and
    // `this-is-not-resizable-arraybuffer-object` only ever passes a primitive. So there is
    // exactly one check up here, and it is this one.
    if storage.borrow().immutable {
        return Err(interp.type_error("ArrayBuffer is immutable"));
    }
    let requested = to_integer_or_infinity(interp, &arg(args, 0))?;
    let (requested, capacity) = {
        let storage = storage.borrow();
        if storage.detached {
            return Err(interp.type_error("ArrayBuffer has already been detached"));
        }
        let Some(max) = storage.max_byte_length else {
            return Err(interp.type_error("ArrayBuffer is not resizable"));
        };
        if requested < 0.0
            || requested > max as f64
            || requested > i32::MAX as f64
            || requested > 9_007_199_254_740_991.0
        {
            return Err(interp.range_error("invalid array buffer length"));
        }
        (requested as usize, storage.bytes.capacity())
    };
    // The borrow ends before `reserve`: a collection there must be able to *measure* this
    // buffer, and `external_bytes` cannot borrow a `RefCell` that is still mutably borrowed.
    if requested > capacity {
        interp.reserve(requested - capacity)?;
    }
    let mut storage = storage.borrow_mut();
    let before = storage.bytes.capacity();
    let length = storage.bytes.len();
    if requested > length {
        if storage.bytes.try_reserve_exact(requested - length).is_err() {
            return Err(interp.out_of_memory());
        }
        storage.bytes.resize(requested, 0);
    } else {
        storage.bytes.resize(requested, 0);
    }
    let after = storage.bytes.capacity();
    interp.heap.adjust_payload(after as isize - before as isize);
    Ok(Value::Undefined)
}

/// The storage of `this`, which must be an `ArrayBuffer`.
fn buffer_storage_of(interp: &Interp<'_>, this: &Value) -> JsResult<Rc<RefCell<BufferStorage>>> {
    this.as_object()
        .and_then(|object| object.array_buffer_storage())
        .ok_or_else(|| interp.type_error("not an ArrayBuffer"))
}

/// `ArrayBuffer.isView(arg)`.
///
/// The one predicate here that must *not* accept a Proxy: §25.1.3.1 tests for the
/// `[[ViewedArrayBuffer]]` internal slot, and a Proxy over a typed array has none (it is
/// not a view, it merely forwards to one). `isArrayBufferView` in the reference behaves
/// the same way.
fn buffer_is_view(_interp: &mut Interp<'_>, _this: Value, args: &[Value]) -> JsResult<Value> {
    let view = matches!(arg(args, 0), Value::Object(object) if object.is_array_buffer_view());
    Ok(Value::Bool(view))
}

/// `ArrayBuffer.prototype.byteLength`.
fn buffer_byte_length(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    let storage = storage.borrow();
    Ok(Value::Int(if storage.detached {
        0
    } else {
        storage.bytes.len() as i32
    }))
}

/// What a `transfer`-family call does with the *destination* buffer, which is the only
/// thing the three of them disagree about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferMode {
    /// `transfer`: keep the source's `[[ArrayBufferMaxByteLength]]`.
    KeepResizable,
    /// `transferToFixedLength`: the destination cannot be resized, whatever the source could
    /// do.
    ToFixedLength,
    /// `transferToImmutable`: `~immutable~` in `ArrayBufferCopyAndDetach`'s third
    /// parameter. The destination is immutable, and an immutable buffer is not resizable, so
    /// this also drops `[[ArrayBufferMaxByteLength]]` — `preserveResizability` is a *mode*,
    /// not a boolean, precisely so these two cannot be confused.
    ToImmutable,
}

/// `ArrayBuffer.prototype.transfer(newLength?)`, `transferToFixedLength(newLength?)` and
/// `transferToImmutable(newLength?)`, which differ in one step of `ArrayBufferCopyAndDetach`:
/// what the destination buffer may do afterwards.
///
/// Two things are easy to get wrong and are pinned by test262 one case at a time:
///
/// * for `transfer`, the new buffer is **resizable if the source was**, with the same
///   `maxByteLength`, even when `newLength` is smaller — `transfer` is not "copy into a
///   fixed buffer";
/// * `newLength` above that maximum is a `RangeError`, because a resizable buffer whose
///   length exceeds its own maximum cannot exist.
///
/// Step order matters and is asserted: `ToIndex(newLength)` runs **before** the detached and
/// immutable checks (so a `valueOf` that detaches the source still runs, and
/// `transferToImmutable` on a detached buffer still reads its argument first),
/// which is what `transferToImmutable/this-is-not-detachable` compares against `calls`.
fn buffer_transfer(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    mode: TransferMode,
) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    // `ToIndex` runs before the detach check in the spec's step order, so a `valueOf` that
    // detaches is still called — and `transfer(2**53)` is a `RangeError` either way.
    let requested = if args.is_empty() || matches!(arg(args, 0), Value::Undefined) {
        None
    } else {
        Some(to_index(interp, &arg(args, 0), "new length")?)
    };
    let (length, max, immutable) = {
        let storage = storage.borrow();
        // §25.1.5.2 steps 5–6: detached first, then immutable — the opposite of what
        // `sliceToImmutable` does with the same two slots.
        if storage.detached {
            return Err(interp.type_error("ArrayBuffer has already been detached"));
        }
        if storage.immutable {
            return Err(interp.type_error("ArrayBuffer is immutable"));
        }
        let length = requested.unwrap_or(storage.bytes.len());
        if length > i32::MAX as usize {
            return Err(interp.range_error("invalid array buffer length"));
        }
        let max = match mode {
            TransferMode::KeepResizable => match storage.max_byte_length {
                Some(max) => {
                    if length > max {
                        return Err(interp.range_error("invalid array buffer length"));
                    }
                    Some(max)
                }
                None => None,
            },
            // A fixed-length destination: `transferToFixedLength`, and `transferToImmutable`
            // for the reason in `TransferMode::ToImmutable`.
            TransferMode::ToFixedLength | TransferMode::ToImmutable => None,
        };
        (length, max, mode == TransferMode::ToImmutable)
    };
    let capacity = storage.borrow().bytes.capacity();
    if length > capacity {
        interp.reserve(length - capacity)?;
    }
    // The destination object is created before the source is detached, so an object
    // allocation failure leaves the source untouched (the reference also creates the
    // destination before detaching).
    let proto = interp
        .realm
        .array_buffer_proto
        .clone()
        .unwrap_or_else(|| interp.realm.object_proto.clone());
    let object = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    // Reserve the destination capacity while the bytes still belong to the source: after
    // `take` there is no object holding them, and a failed resize must not lose them.
    {
        let mut storage = storage.borrow_mut();
        let before = storage.bytes.capacity();
        let current = storage.bytes.len();
        if length > current && storage.bytes.try_reserve_exact(length - current).is_err() {
            return Err(interp.out_of_memory());
        }
        let after = storage.bytes.capacity();
        interp.heap.adjust_payload(after as isize - before as isize);
        storage.detached = true;
        let mut bytes = std::mem::take(&mut storage.bytes);
        bytes.resize(length, 0);
        bytes.truncate(length);
        // The old buffer no longer owns the bytes; the new object is charged below.
        interp.heap.adjust_payload(-(after as isize));
        let fresh_storage = Rc::new(RefCell::new(match (immutable, max) {
            // `BufferStorage::immutable` implies `max_byte_length: None`, so the two arms
            // cannot both apply.
            (true, _) => BufferStorage::immutable(bytes),
            (false, Some(max)) => BufferStorage::resizable(bytes, max),
            (false, None) => BufferStorage::fixed(bytes),
        }));
        object.set_array_buffer_accounted(interp.heap, fresh_storage);
    }
    Ok(Value::Object(object))
}

/// `ArrayBuffer.prototype.transfer(newLength?)`: move the bytes, keeping resizability.
fn buffer_transfer_keep(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    buffer_transfer(interp, this, args, TransferMode::KeepResizable)
}

/// `ArrayBuffer.prototype.transferToFixedLength(newLength?)`: move the bytes into a buffer
/// that cannot be resized, whatever the source could do.
fn buffer_transfer_to_fixed_length(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    buffer_transfer(interp, this, args, TransferMode::ToFixedLength)
}

/// `ArrayBuffer.prototype.transferToImmutable(newLength?)`: move the bytes into a buffer
/// script cannot write through, and leave the source detached.
fn buffer_transfer_to_immutable(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    buffer_transfer(interp, this, args, TransferMode::ToImmutable)
}

/// `ArrayBuffer.prototype.sliceToImmutable(start, end)`.
///
/// Deliberately **not** `buffer_slice` with a flag. Two of the steps differ in ways a flag
/// could not express:
///
/// * there is no `SpeciesConstructor` here — §B? The destination is always the intrinsic
///   `%ArrayBuffer%`, which is why `not-a-constructor` can assert that no user code runs and
///   `species-returns-immutable-arraybuffer` has no analogue in this method. That also keeps
///   the copy from having to re-check a user-supplied buffer for being detached, identical
///   or too small;
/// * the length is read **twice**. `start`/`end` are converted against the length from
///   before the conversions (step 5), and then step 13 reads the length *again* and throws
///   `RangeError` if the buffer shrank past `final` during the conversions. A `start` whose
///   `valueOf` grows the buffer is therefore fine (`this-grows`), and one whose `valueOf`
///   shrinks it past `end` is a `RangeError` rather than a truncated copy. Reusing
///   `buffer_slice` would silently allow the first and silently copy short on the second —
///   and `set_regexp`-style, a `RangeError` is a different branch in the test.
fn buffer_slice_to_immutable(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    // §B steps 2–4: the receiver check runs *before* the arguments are read, which
    // `this-is-not-detached` asserts by comparing the `valueOf` log against `[]`.
    let length = {
        let storage = storage.borrow();
        if storage.detached {
            return Err(interp.type_error("ArrayBuffer has already been detached"));
        }
        if storage.immutable {
            return Err(interp.type_error("ArrayBuffer is immutable"));
        }
        storage.bytes.len()
    };
    let length_i = length as i64;
    // §B step 6: `ResolveBounds(len, start, end)`, against the *original* length.
    let first = clamp_index(to_integer_or_infinity(interp, &arg(args, 0))?, length_i, 0);
    let last = match args.get(1) {
        None | Some(Value::Undefined) => length_i,
        Some(value) => clamp_index(to_integer_or_infinity(interp, value)?, length_i, length_i),
    };
    let new_length = (last - first).max(0) as usize;
    // §B steps 13–16: re-read after the argument conversions, because a `valueOf` may have
    // resized or detached the receiver.
    let bytes = {
        let storage = storage.borrow();
        if storage.detached {
            return Err(interp.type_error("ArrayBuffer has already been detached"));
        }
        if (storage.bytes.len() as i64) < last {
            // Not `TypeError`: the *source* is fine, the range the caller asked for no
            // longer exists. This is the one branch `buffer_slice` has no equivalent for.
            return Err(interp.range_error("invalid array buffer length"));
        }
        interp.try_clone_slice(&storage.bytes[first as usize..first as usize + new_length])?
    };
    let proto = interp
        .realm
        .array_buffer_proto
        .clone()
        .unwrap_or_else(|| interp.realm.object_proto.clone());
    let object = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    object.set_array_buffer_accounted(
        interp.heap,
        Rc::new(RefCell::new(BufferStorage::immutable(bytes))),
    );
    Ok(Value::Object(object))
}

/// `ArrayBuffer.prototype.immutable`.
///
/// Answers the `[[ArrayBufferIsImmutable]]` slot, so a *detached* buffer still reports what
/// it was — `transferToImmutable` leaves its source detached and non-immutable, and the test
/// reads `.immutable` off that source after `$DETACHBUFFER`.
fn buffer_immutable(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    let immutable = storage.borrow().immutable;
    Ok(Value::Bool(immutable))
}

/// §25.1.5.3 `ArrayBuffer.prototype.slice ( start, end )`.
///
/// The result comes from **`SpeciesConstructor(O, %ArrayBuffer%)`**, not from a fresh
/// intrinsic buffer, and every one of the three things that can go wrong with the species'
/// answer is a `TypeError`: a non-`ArrayBuffer`, the *same* buffer, or one shorter than the
/// range being copied. Building the buffer directly made all six `species*` cases pass
/// vacuously with the wrong answer.
///
/// `begin`/`end` go through `ToIntegerOrInfinity`, in that order and before the species
/// lookup: `slice(0, NaN)` copies nothing (`ToIntegerOrInfinity(NaN)` is `0`), where a plain
/// `to_number` left the `NaN` in place and `clamp_index` read it as "to the end".
fn buffer_slice(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let storage = buffer_storage_of(interp, &this)?;
    let length = {
        let storage = storage.borrow();
        if storage.detached {
            return Err(interp.type_error("ArrayBuffer has already been detached"));
        }
        // `slice` itself works on an immutable source — the copy is writable, which is the
        // difference from `sliceToImmutable`. The check that matters is below, on the
        // *destination* the species constructor produced.
        storage.bytes.len()
    };
    let length_i = length as i64;
    // Steps 5–6.
    let first = clamp_index(to_integer_or_infinity(interp, &arg(args, 0))?, length_i, 0);
    // Steps 7–8: a missing `end` is the whole buffer; a present one is converted too.
    let last = match args.get(1) {
        None | Some(Value::Undefined) => length_i,
        Some(value) => clamp_index(to_integer_or_infinity(interp, value)?, length_i, length_i),
    };
    // Step 9.
    let new_length = (last - first).max(0) as usize;
    // Step 10.
    let Some(receiver) = this.as_object().cloned() else {
        return Err(interp.type_error("not an ArrayBuffer"));
    };
    // The default is the **intrinsic** `%ArrayBuffer%`, not `O.constructor`: a `constructor`
    // whose `@@species` is `null`/`undefined` falls back to the intrinsic, and reading the
    // default off the receiver answered the user's object instead
    // (`species-is-null`, `species-is-undefined`).
    let default = match interp.realm.array_buffer_proto.clone() {
        Some(proto) => interp
            .get_property(&proto, "constructor")?
            .unwrap_or(Value::Undefined),
        None => Value::Undefined,
    };
    let constructor = interp.species_constructor(&receiver, default)?;
    // Step 11: `Construct(ctor, « newLen »)` — the argument is observable, so it is a
    // Number that the constructor's own `ToIndex` will see.
    let produced = interp.construct(
        constructor.clone(),
        constructor,
        vec![Value::Float(new_length as f64)],
    )?;
    let Some(produced_object) = produced.as_object().cloned() else {
        return Err(interp.type_error("species constructor did not answer an ArrayBuffer"));
    };
    let Some(destination) = produced_object.array_buffer_storage() else {
        return Err(interp.type_error("species constructor did not answer an ArrayBuffer"));
    };
    // Step 12.a: a species constructor may answer an *immutable* buffer, and `slice` would
    // then have to write into it. `species-returns-immutable-arraybuffer` covers this one.
    if destination.borrow().immutable {
        return Err(interp.type_error("the new ArrayBuffer is immutable"));
    }
    if destination.borrow().detached {
        return Err(interp.type_error("the new ArrayBuffer is detached"));
    }
    if Rc::ptr_eq(&destination, &storage) {
        return Err(interp.type_error("species constructor answered the same ArrayBuffer"));
    }
    if destination.borrow().bytes.len() < new_length {
        return Err(interp.type_error("the new ArrayBuffer is too small"));
    }
    // Step 13: copy from a snapshot of the source, so a getter on the destination cannot
    // interfere with the read.
    let bytes = {
        let source = storage.borrow();
        if source.detached {
            return Err(interp.type_error("ArrayBuffer has already been detached"));
        }
        interp.try_clone_slice(&source.bytes[first as usize..first as usize + new_length])?
    };
    destination.borrow_mut().bytes[..new_length].copy_from_slice(&bytes);
    Ok(Value::Object(produced_object))
}

/// Resolve a `begin`/`end` argument the way every slice does: relative to the end when
/// negative, then clamped into range.
fn clamp_index(value: f64, length: i64, default: i64) -> i64 {
    if value.is_nan() {
        return default.min(length).max(0);
    }
    let value = if value.is_infinite() {
        if value > 0.0 { length } else { 0 }
    } else {
        value.trunc() as i64
    };
    (if value < 0 { length + value } else { value }).clamp(0, length)
}

/// `ToIndex`: `undefined` and `NaN` are `0`, a negative or infinite value is a
/// `RangeError`, and so is a fraction rather than being truncated.
///
/// This is what makes `new Uint8Array(buffer)` mean "from byte 0, to the end": the missing
/// second argument is `undefined`, which is `0`, and a `NaN` offset must not be a failure.
/// `ToIntegerOrInfinity(value)`, which refuses a Symbol and a BigInt.
///
/// `Value::to_number` answers `NaN` for both so that it stays total; that made
/// `copyWithin(0, Symbol())` a silent no-op instead of the `TypeError` the spec requires.
fn to_integer_or_infinity(interp: &mut Interp<'_>, value: &Value) -> JsResult<f64> {
    // `to_js_number` already refuses a Symbol and a BigInt, boxed ones included.
    let number = interp.to_js_number(value)?;
    Ok(if number.is_nan() { 0.0 } else { number.trunc() })
}

/// `ToIndex(value)`: `ToIntegerOrInfinity` and then a range check.
///
/// `ToIntegerOrInfinity` *truncates*, so `new Int32Array(2.7)` is two elements rather than
/// a `RangeError`; only a negative or infinite result is refused. `ToNumber` on a BigInt is
/// a `TypeError`, which is why the conversion goes through the interpreter.
fn to_index(interp: &mut Interp<'_>, value: &Value, what: &str) -> JsResult<usize> {
    // Through `ToIntegerOrInfinity`, so a Symbol or BigInt is a `TypeError` rather than the
    // `NaN` that `Value::to_number` answers to stay total.
    let number = to_integer_or_infinity(interp, value)?;
    // `2^53 - 1` is the largest index the spec allows.
    if number < 0.0 || number > 9_007_199_254_740_991.0 {
        return Err(interp.range_error(format!("invalid {what}")));
    }
    Ok(number as usize)
}

/// The element type a typed-array *constructor* stands for, read from its internal slot.
fn element_of_constructor(interp: &Interp<'_>, callee: &Gc<JsObject>) -> Option<ElementType> {
    let raw = interp.internal_get(callee, "_element")?;
    let raw = raw.to_number() as i32;
    let found = ELEMENT_TYPES
        .into_iter()
        .map(|(element, _)| element)
        .find(|element| *element as i32 == raw);
    let _ = interp;
    found
}

/// `new Uint8Array(...)`: from a length, from a buffer, or from an array-like.
fn view_constructor(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // A typed-array constructor cannot be called as a function: there is no receiver to
    // take an element type from, and the spec makes that a `TypeError`.
    // The element type comes from the *callee*, not from a receiver: a native constructor is
    // handed `this = undefined` and builds its own instance once its arguments are valid.
    let _ = &this;
    let callee = interp
        .current_native()
        .ok_or_else(|| interp.type_error("constructor requires 'new'"))?;
    let element = element_of_constructor(interp, &callee)
        .ok_or_else(|| interp.type_error("constructor requires 'new'"))?;
    if !interp.is_constructing() {
        return Err(interp.type_error("constructor requires 'new'"));
    }
    let first = arg(args, 0);
    let (buffer, offset, length) = match &first {
        // `new X(buffer, byteOffset, length)`: a window onto existing bytes.
        Value::Object(object) if object.array_buffer_storage().is_some() => {
            let storage = object
                .array_buffer_storage()
                .expect("checked by the guard above");
            let storage = storage.borrow();
            // §23.2.5.1 step 3: a detached buffer is a `TypeError` before the offset is
            // even read (`ctors/buffer-arg/detachedbuffer`).
            if storage.detached {
                return Err(interp.type_error("the ArrayBuffer is detached"));
            }
            let total = storage.bytes.len();
            let resizable = storage.is_resizable();
            drop(storage);
            let byte_offset = to_index(interp, &arg(args, 1), "byte offset")?;
            // Misalignment is always `invalid offset`, but the two bounds failures are not
            // the same error and do not even happen in the same branch. Reading
            // `js_typed_array_constructor` in the reference:
            //
            // * no length given  -> `offset > byte_length` is `invalid offset`;
            // * a length given    -> the *sum* `offset + len * size` is checked, and the
            //   failure is `invalid length`. There is no separate `offset > byte_length`
            //   test on that path, so `(buf16, 20, 1)` says `invalid length`.
            if byte_offset % element.size() != 0 {
                return Err(interp.range_error("invalid offset"));
            }
            // No third argument means "the rest of the buffer", which is different from
            // `undefined` meaning 0 — hence a length check rather than a nullish one.
            let length = if args.len() < 3 || matches!(arg(args, 2), Value::Undefined) {
                if byte_offset > total {
                    return Err(interp.range_error("invalid offset"));
                }
                if resizable {
                    // A view of a resizable buffer with no length **tracks** it: growing the
                    // buffer grows the view, and no divisibility is required because the
                    // length is not pinned to the current contents
                    // (`new Uint32Array(rabOf5)` is one element, not an error).
                    ViewLength::Tracking
                } else {
                    // The remainder of the buffer has to be a whole number of elements:
                    // `04 00 00 00 05` is not a `Uint32Array` and cannot be one.
                    if total % element.size() != 0 {
                        return Err(interp.range_error("invalid length"));
                    }
                    ViewLength::Fixed((total - byte_offset) / element.size())
                }
            } else {
                let requested = to_index(interp, &arg(args, 2), "length")?;
                let requested_bytes = requested
                    .checked_mul(element.size())
                    .and_then(|bytes| byte_offset.checked_add(bytes));
                if requested_bytes.is_none_or(|bytes| bytes > total) {
                    return Err(interp.range_error("invalid length"));
                }
                ViewLength::Fixed(requested)
            };
            // The offset and length conversions run script, so either could have detached
            // the buffer — and the detached `TypeError` is checked again before the view is
            // made (`ctors/buffer-arg/byteoffset-to-number-detachbuffer`, `…/length-…`).
            if object
                .array_buffer_storage()
                .is_some_and(|storage| storage.borrow().detached)
            {
                return Err(interp.type_error("the ArrayBuffer is detached"));
            }
            (object.clone(), byte_offset, length)
        }
        // `new X(length)` for any *primitive* argument: the spec goes to `ToIndex` before
        // it ever looks for `Symbol.iterator`, so `new Int32Array("3")` is three zeroes
        // rather than the three characters. Only an object is treated as a source.
        Value::Int(_)
        | Value::Float(_)
        | Value::String(_)
        | Value::Bool(_)
        | Value::BigInt(_)
        // A Symbol belongs here too: `ToIndex` is what refuses it, with a `TypeError`
        // (`ctors/length-arg/is-symbol-throws`). Falling into the iterable arm answered an
        // empty view instead.
        | Value::Symbol(_)
        | Value::Null
        | Value::Undefined => {
            let count = to_index(interp, &first, "typed array length")?;
            let proto = interp
                .realm
                .array_buffer_proto
                .clone()
                .unwrap_or_else(|| interp.realm.object_proto.clone());
            let buffer = interp.box_alloc(interp.try_new_object(Some(proto)))?;
            let byte_length = count
                .checked_mul(element.size())
                .ok_or_else(|| interp.range_error("invalid array buffer length"))?;
            let bytes = allocate_buffer_bytes(interp, byte_length)?;
            buffer.set_array_buffer_accounted(
                interp.heap,
                Rc::new(RefCell::new(BufferStorage::fixed(bytes))),
            );
            (buffer, 0, ViewLength::Fixed(count))
        }
        // `new X(iterable)`: a buffer sized by the source, filled from it.
        _ => {
            // `Symbol.iterator` wins over `length`: an object that is both iterable and
            // array-like is read through the iterator. That is what the harness's
            // `makeIterable` — a plain object carrying only `Symbol.iterator` — needs, and
            // without it every such source constructed an *empty* view.
            // The array-like branch takes its count with `ToIndex`, **not** `ToLength`:
            // `{length: Symbol()}` is a `TypeError` and `{length: 2**53}` a `RangeError`
            // (`ctors/object-arg/length-is-symbol-throws`, `…/length-excessive-throws`).
            // `GetMethod(source, @@iterator)` is read **once** here rather than through
            // `has_iterator` + `collect_iterable`, which looked the key up twice. §23.2.5.1
            // step 6.a reads it once, and `ctors/object-arg/iterator-throws` observes the
            // count.
            let iterator = interp.iterator_method(&first)?;
            // A real array whose `@@iterator` is still the intrinsic `Array.prototype.values`
            // — i.e. no own or inherited override — iterates its dense elements exactly.
            // Walking the generic iterator protocol instead costs ~0.5 µs per element
            // (~8 ms for 10 000), and `testTypedArray.js` builds 108 such sources per
            // test, which put two `copyWithin` tests over the 10 s deadline.
            //
            // Both halves of the intrinsic iteration have to be untouched: a script may
            // replace `Array.prototype.values` itself, or — as
            // `ctors/object-arg/iterated-array-with-modified-array-iterator` does — leave
            // `@@iterator` alone and patch `%ArrayIteratorPrototype%.next` instead, which
            // this shortcut would skip entirely.
            let intrinsic_values = interp
                .realm
                .array_proto
                .own_property("values")
                .and_then(|property| property.value);
            let iterator_next_is_intrinsic = interp
                .realm
                .iterator_protos
                .get(crate::builtins::array::ARRAY_ITERATOR_TAG)
                .and_then(|proto| proto.own_property("next"))
                .and_then(|property| property.value)
                .is_some_and(|next| {
                    matches!(&next, Value::Object(function) if function.is_native_function())
                });
            let dense = match (&iterator, first.as_object()) {
                (Some(Value::Object(method)), Some(object))
                    if iterator_next_is_intrinsic
                        && intrinsic_values
                            .as_ref()
                            .is_some_and(|values| matches!(values, Value::Object(values) if values.ptr_eq(method))) =>
                {
                    match interp.try_array_elements(object)? {
                        Some(elements)
                            if object.array_length() == Some(elements.len())
                                && !elements.iter().any(|v| matches!(v, Value::Hole)) =>
                        {
                            Some(elements)
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            let values = if let Some(items) = dense {
                items
            } else if let Some(method) = iterator {
                interp.collect_with_method(&first, method)?
            } else {
                match first.as_object().cloned() {
                    Some(object) => {
                        let raw_length = interp.get_property(&object, "length")?;
                        let count = match &raw_length {
                            Some(value) => interp.to_index(value)?,
                            None => 0,
                        };
                        // An array-like source — the harness's `makeArrayLike` builds
                        // `{length: 10000, 0: …, 1: …}` — lives in the ordinary property
                        // table, which is a `Vec` scanned linearly per lookup. Reading
                        // 10 000 indices one `get_property` at a time was therefore
                        // quadratic: ~6 s for one `new Float64Array(arrayLike)`, and
                        // `testTypedArray.js` builds 108 sources per test, which put two
                        // `copyWithin` tests past the 10 s deadline.
                        //
                        // One snapshot of the table turns it back into a single pass. The
                        // snapshot is only usable when every index is a plain data
                        // property: an accessor has to run through `get_property`, which
                        // is what invokes its getter, so a table carrying one falls back
                        // to the per-index loop below.
                        let dense = interp.prop_alloc(object.try_indexed_data_snapshot(count))?;
                        let mut items = interp.try_vec_with_capacity(count.min(1024))?;
                        match dense {
                            Some(values) => {
                                for value in values {
                                    interp.try_push(&mut items, value)?;
                                }
                            }
                            None => {
                                for index in 0..count {
                                    let value = interp
                                        .get_property(&object, &index.to_string())?
                                        .unwrap_or(Value::Undefined);
                                    interp.try_push(&mut items, value)?;
                                }
                            }
                        }
                        items
                    }
                    None => Vec::new(),
                }
            };
            let proto = interp
                .realm
                .array_buffer_proto
                .clone()
                .unwrap_or_else(|| interp.realm.object_proto.clone());
            let buffer = interp.box_alloc(interp.try_new_object(Some(proto)))?;
            let byte_length = values
                .len()
                .checked_mul(element.size())
                .ok_or_else(|| interp.range_error("invalid array buffer length"))?;
            let bytes = allocate_buffer_bytes(interp, byte_length)?;
            buffer.set_array_buffer_accounted(
                interp.heap,
                Rc::new(RefCell::new(BufferStorage::fixed(bytes))),
            );
            let count = values.len();
            for (index, value) in values.into_iter().enumerate() {
                // `new BigInt64Array([1])` is a TypeError: the initialiser runs
                // `ToBigInt` on each value, and a Number is not convertible.
                write_element(interp, &buffer, element, 0, index, value)?;
            }
            (buffer, 0, ViewLength::Fixed(count))
        }
    };
    let default_proto = interp
        .realm
        .typed_array_protos
        .get(element as usize)
        .cloned()
        .or_else(|| interp.realm.typed_array_proto.clone())
        .unwrap_or_else(|| interp.realm.object_proto.clone());
    let object = interp.new_ctor_instance(default_proto)?;
    object.set_typed_array(buffer, element, offset, length);
    Ok(Value::Object(object))
}

/// Write one element through a buffer, for the paths that do not have a view in hand.
/// Store `value` into the element at `index`, applying `ToNumber` or `ToBigInt` first.
///
/// Both conversions are fallible *and* can run script — `ToPrimitive` calls `valueOf` —
/// so they happen before the buffer's `RefCell` is borrowed. Doing it inside
/// [`ElementType::write`] would either need the borrow held across a script call (a
/// re-entrancy panic waiting to happen) or would silently store `NaN` for an object,
/// which is how `new Uint8Array([{valueOf(){return 5}}])` used to produce `0` instead of
/// `5`.
fn write_element(
    interp: &mut Interp<'_>,
    buffer: &Gc<JsObject>,
    element: ElementType,
    offset: usize,
    index: usize,
    value: Value,
) -> JsResult<()> {
    // The conversion first, and *outside* the storage borrow: `ToPrimitive` runs
    // `valueOf`, which is script and can reach back into this very buffer.
    let stored = interp.element_value(element, value)?;
    let Some(storage) = buffer.array_buffer_storage() else {
        return Ok(());
    };
    let mut storage = storage.borrow_mut();
    if storage.detached {
        return Ok(());
    }
    // The bounds check inside `write` answers `Ok`, so an out-of-range index stays a
    // no-op rather than an error.
    element
        .write(&mut storage.bytes, offset + index * element.size(), &stored)
        .map_err(|reason| match reason {
            NOT_A_BIGINT => interp.type_error("cannot convert a Number to a BigInt"),
            other => interp.type_error(other),
        })
}

/// A view's elements, read one at a time.
///
/// The length is fixed once, when the method starts (every one of these algorithms begins
/// `Let len be TypedArrayLength(taRecord)`), but each element is read *when the walk gets
/// there*, through the integer-indexed exotic `[[Get]]` — which answers `undefined` for an
/// index the buffer no longer covers. Snapshotting the elements up front is what
/// `every/callbackfn-resize` catches: a callback that shrinks the buffer has to make the
/// remaining elements `undefined` (`[0, 0, undefined]`), not replay the bytes that were
/// there when the method started.
///
/// No `Interp` is needed, because reading an element is a pure function of the object and
/// the index; only the callback calls go through the interpreter.
struct Elements {
    object: Gc<JsObject>,
    length: usize,
}

impl Elements {
    fn len(&self) -> usize {
        self.length
    }

    /// Element `index`, or `undefined` when it is no longer in bounds.
    fn get(&self, index: usize) -> Value {
        self.object
            .typed_array_element(index)
            .unwrap_or(Value::Undefined)
    }

    fn iter(&self) -> impl Iterator<Item = (usize, Value)> + '_ {
        (0..self.length).map(move |index| (index, self.get(index)))
    }

    /// Whether element `index` is still there, which is the `HasProperty` step
    /// `indexOf`/`lastIndexOf`/`includes` run before reading: a view that went out of bounds
    /// mid-call has no indices left, so those methods skip rather than compare against
    /// `undefined`. That difference is exactly what
    /// `indexOf/detached-buffer-during-fromIndex-returns-minus-one-for-undefined` pins.
    fn has(&self, index: usize) -> bool {
        index < self.object.typed_array_length().unwrap_or(0)
    }

    /// Every element as it stands right now, for the methods that permute their input.
    fn to_vec(&self, interp: &mut Interp<'_>) -> JsResult<Vec<Value>> {
        let mut out = interp.try_vec_with_capacity(self.length)?;
        for (_, value) in self.iter() {
            interp.try_push(&mut out, value)?;
        }
        Ok(out)
    }
}

/// Read the elements of a typed array, which `join`/`set`/`slice` all need.
fn elements_of(interp: &Interp<'_>, this: &Value) -> JsResult<Elements> {
    let object = this
        .as_object()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (_, _, _, length) = validate_view(interp, object, Access::Read)?;
    Ok(Elements {
        object: object.clone(),
        length,
    })
}

/// `a.join(separator)`; `toString` shares it, which is what `Array.prototype.toString` does.
fn join(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // §23.2.3.14: `len` comes from the record at validation, and `ToString(separator)`
    // runs *after* that — so a separator whose `toString` resizes the buffer still joins
    // the original count, with the elements that are no longer there reading as empty.
    // Reading the length afterwards made `join/coerced-separator-grow` answer six zeros
    // instead of four.
    let elements = elements_of(interp, &this)?;
    // `ToString(separator)`: a Symbol is a `TypeError`, which `to_js_string`'s total path
    // answered as `"Symbol()"` (`join/return-abrupt-from-separator-symbol`).
    let separator = match arg(args, 0) {
        Value::Undefined => ",".to_string(),
        _ => interp.to_string_strict(&arg(args, 0))?,
    };
    // Growth is checked but not reserved up front: the reference builds one growing
    // buffer, and a 500 000-element `join` under `--memory-limit 8M` fits there (the answer
    // is a megabyte) — a `Vec<String>` of that length is 12 MB and would refuse it.
    let mut parts: Vec<String> = interp.try_vec_with_capacity(elements.len().min(1024))?;
    for (_, element) in elements.iter() {
        interp.check_memory_limit()?;
        let part = match element {
            Value::Undefined | Value::Null => String::new(),
            other => interp.to_js_string(&other)?,
        };
        interp.try_push(&mut parts, part)?;
    }
    let joined = crate::value::try_join(&parts, &separator).map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string(joined))
}

/// `a.set(source, offset)` — §23.2.3.24.
///
/// The source comes in two shapes with **different** rules, and the whole directory turns
/// on telling them apart:
///
/// * a typed array is recognised by its internal slot, and its length is `[[ArrayLength]]`.
///   `length` is never read, so a getter planted on `TA.prototype` — or on the source —
///   must not run (`typedarray-arg-{src,target}-arraylength-internal`);
/// * anything else is `ToObject`'d and measured with `LengthOfArrayLike(src)`, i.e.
///   `ToLength(Get(src, "length"))`, which is script and runs `valueOf`.
///
/// The copy itself is one `Get` and one write per index, **interleaved**, not a
/// snapshot-and-write: `array-arg-set-values-in-order` records the target's contents inside
/// each source getter and requires the earlier writes to be visible, and
/// `target-shrink-mid-iteration` requires a write after a resize that pushed the view out
/// of bounds to be dropped rather than land on a stale geometry.
fn set_from(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // Steps 1–2: the receiver must be a typed array, checked before any conversion. The
    // length read *here* is the one the bounds check below uses — a source `length` getter
    // that resizes the buffer must not widen or narrow it
    // (`target-grow-source-length-getter` asserts the `RangeError` the original length
    // produces even though the buffer has since grown).
    let target = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    // Step 3 brand check, then the immutable-buffer refusal of step 5. Neither the detached
    // nor the out-of-bounds state is tested here: step 6 converts `offset` first, and that
    // conversion may detach the buffer while still raising its own error
    // (`staging/sm/TypedArray/set-detached`, "No detached check on function entry").
    let Some((buffer, _, _, target_length, _)) = target.typed_array_geometry() else {
        return Err(interp.type_error("not a typed array"));
    };
    if buffer
        .array_buffer_storage()
        .is_some_and(|storage| storage.borrow().immutable)
    {
        return Err(interp.type_error("ArrayBuffer is immutable"));
    }
    // Steps 3–4. `ToIntegerOrInfinity(offset)` runs script, and a `valueOf` may detach or
    // resize the target's buffer — hence the detachment check right after.
    let offset = match args.get(1) {
        None => 0.0,
        Some(value) => to_integer_or_infinity(interp, value)?,
    };
    if offset < 0.0 {
        return Err(interp.range_error("offset is out of range"));
    }
    let offset = if offset.is_finite() {
        offset as usize
    } else {
        usize::MAX
    };
    // The detached/bounds check is deliberately after `ToIntegerOrInfinity(offset)` and
    // before `ToObject(source)`/`Get(src, "length")`: a target detached during the length
    // getter must still finish the loop with no error
    // (`array-arg-targetbuffer-detached-on-get-src-value-no-throw`), while one already
    // detached at this point is a `TypeError` before the source getter runs.
    ensure_attached(interp, &target)?;
    let src = arg(args, 0);

    // Step 5: a typed-array source, decided by internal slot.
    if let Some(source) = src.as_object().cloned()
        && let Some(geometry) = source.typed_array_geometry()
    {
        let (source_buffer, source_element, source_base, source_length, source_oob) = geometry;
        // 5.a: the source's own buffer has to still be attached.
        if source_oob {
            return Err(
                interp.type_error("the source buffer was detached or resized out of bounds")
            );
        }
        // 5.b–c: the target's buffer was checked above, after the offset conversion ran.
        let Some((target_buffer, target_element, target_base, _, _)) =
            target.typed_array_geometry()
        else {
            return Err(interp.type_error("not a typed array"));
        };
        // 5.f–g.
        if offset.saturating_add(source_length) > target_length {
            return Err(interp.range_error("source is too large"));
        }
        // `SetTypedArrayFromTypedArray` asks for a **byte-wise** copy when both views share
        // one buffer and one element type, precisely so that overlap behaves like `memmove`.
        // Copying element by element instead overwrote the source as it went, which turned
        // `a.set(a, 1)` into `1,1,1,1` (`typedarray-arg-set-values-same-buffer-same-type`).
        if Gc::ptr_eq(&source_buffer, &target_buffer) && source_element == target_element {
            let size = source_element.size();
            let start = source_base;
            let end = source_base + source_length * size;
            let destination = target_base + offset * size;
            if let Some(storage) = target_buffer.array_buffer_storage() {
                let mut storage = storage.borrow_mut();
                if !storage.detached
                    && end <= storage.bytes.len()
                    && destination + source_length * size <= storage.bytes.len()
                {
                    storage.bytes.copy_within(start..end, destination);
                }
            }
            return Ok(Value::Undefined);
        }
        // 5.h: element by element, converting through each side's element type.
        for index in 0..source_length {
            // `%TypedArray%.prototype.set` copies element by element in one Rust loop, so
            // the per-instruction memory checkpoint never runs inside it.
            interp.check_memory_limit()?;
            let value = source
                .typed_array_element(index)
                .unwrap_or(Value::Undefined);
            set_element(interp, &target, offset + index, value)?;
        }
        return Ok(Value::Undefined);
    }

    // Step 6.a: `ToObject(src)`.
    let source = interp.object_from(&src)?;
    // 6.b: `LengthOfArrayLike(src)` — `Get(src, "length")` then `ToLength`.
    let source_length = match interp.get_property(&source, "length")? {
        None | Some(Value::Undefined) => 0,
        Some(value) => {
            let number = interp.to_js_number(&value)?;
            if number.is_nan() || number <= 0.0 {
                0
            } else {
                // `ToLength` clamps at 2^53 − 1; anything that large is refused by the
                // bounds check rather than allocated.
                number.min(9_007_199_254_740_991.0) as usize
            }
        }
    };
    // 6.f.
    if offset.saturating_add(source_length) > target_length {
        return Err(interp.range_error("source is too large"));
    }
    // 6.g: one `Get` and one write per index, in order.
    for index in 0..source_length {
        interp.check_memory_limit()?;
        let value = interp
            .get_property(&source, &index.to_string())?
            .unwrap_or(Value::Undefined);
        set_element(interp, &target, offset + index, value)?;
    }
    Ok(Value::Undefined)
}

/// `TypedArraySetElement(target, index, value)` — §10.4.5.16.
///
/// The number conversion runs **first** (it is `ToPrimitive` + `ToNumber`, so it can run
/// script), and only then does the *current* geometry decide whether anything is written.
/// Re-deriving the view here is what makes a resize during the loop drop the remaining
/// writes instead of landing on a stale byte offset (`target-shrink-mid-iteration`).
fn set_element(
    interp: &mut Interp<'_>,
    target: &Gc<JsObject>,
    index: usize,
    value: Value,
) -> JsResult<()> {
    let Some((buffer, element, base, length, out_of_bounds)) = target.typed_array_geometry() else {
        return Ok(());
    };
    let stored = interp.element_value(element, value)?;
    // `IsValidIntegerIndex`: false when the view no longer fits, or when the index is past
    // the length it has *now*.
    if out_of_bounds || index >= length {
        return Ok(());
    }
    let Some(storage) = buffer.array_buffer_storage() else {
        return Ok(());
    };
    let mut storage = storage.borrow_mut();
    // `set_element` reaches this point only from `set`, which already ran
    // `ValidateTypedArray(…, ~write~)`, so an immutable buffer is unreachable here. The guard
    // is a `debug_assert` rather than a `TypeError` for that reason: turning it into an
    // error would make `set_element` disagree with its callers about what it may return.
    debug_assert!(
        !storage.immutable,
        "set_element reached an immutable buffer, so a caller skipped Access::Write"
    );
    if storage.detached {
        return Ok(());
    }
    element
        .write(&mut storage.bytes, base + index * element.size(), &stored)
        .map_err(|reason| match reason {
            NOT_A_BIGINT => interp.type_error("cannot convert a Number to a BigInt"),
            other => interp.type_error(other),
        })
}

/// Refuse a view whose buffer is detached or whose bytes no longer fit.
///
/// `set` runs this *between* its conversions: the spec checks `IsDetachedBuffer` there, and
/// a view the buffer has shrunk away from is still a view — its writes are simply dropped.
fn ensure_attached(interp: &Interp<'_>, target: &Gc<JsObject>) -> JsResult<()> {
    let Some((buffer, _, _, _, out_of_bounds)) = target.typed_array_geometry() else {
        return Err(interp.type_error("not a typed array"));
    };
    if out_of_bounds {
        return Err(interp.type_error("the buffer was detached or resized out of bounds"));
    }
    let detached = buffer
        .array_buffer_storage()
        .is_some_and(|storage| storage.borrow().detached);
    if detached {
        return Err(interp.type_error("the buffer is detached"));
    }
    Ok(())
}

/// `a.fill(value, start, end)`.
fn fill(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .ok_or_else(|| interp.type_error("not a typed array"))?
        .clone();
    let (buffer, element, base, length) = validate_view(interp, &object, Access::Write)?;
    // §23.2.3.9 steps 2–4: the *value* is converted first, then `start`, then `end`, and
    // every one of the three can run script. All three used `Value::to_number`, which
    // answers `NaN` for an object without calling `valueOf` — so none of them ran, and
    // `fill/coerced-value-start-end-resize` saw a view that had never been resized.
    let stored = interp.element_value(element, arg(args, 0))?;
    let length_i = length as i64;
    let start = clamp_index(
        match args.get(1) {
            None => 0.0,
            Some(value) => to_integer_or_infinity(interp, value)?,
        },
        length_i,
        0,
    );
    let end = clamp_index(
        match args.get(2) {
            None | Some(Value::Undefined) => length as f64,
            Some(value) => to_integer_or_infinity(interp, value)?,
        },
        length_i,
        length_i,
    );
    // …and the view has to still fit afterwards. A length-tracking view does (the write
    // loop simply runs off the end, which `write_element` drops), but a fixed-length one
    // that no longer fits is a `TypeError` rather than a no-op.
    revalidate(interp, &object)?;
    for index in start as usize..end.max(start) as usize {
        interp.check_memory_limit()?;
        write_element(interp, &buffer, element, base, index, stored.clone())?;
    }
    Ok(Value::Object(object))
}

/// `%TypedArray%`: the intrinsic every view constructor inherits from.
///
/// Absent until now, which is why `Object.getPrototypeOf(Int8Array)` answered
/// `Function.prototype` and `Object.getPrototypeOf(Int8Array).from` was `undefined`. It is
/// not a constructor — calling or `new`-ing it is a `TypeError` — it exists to hold the
/// shared statics and `Symbol.species`.
fn install_typed_array_intrinsic(interp: &mut Interp<'_>, shared: &Gc<JsObject>) -> Gc<JsObject> {
    let intrinsic = interp.new_native("TypedArray", 0, typed_array_intrinsic_call);
    // `from` and `of` go on before `prototype`, because `Object.getOwnPropertyNames` reports
    // insertion order and the reference lists them in this order.
    define_method(
        &intrinsic,
        "from",
        1,
        from as crate::object::NativeFn,
        interp,
    );
    define_method(&intrinsic, "of", 0, of, interp);
    // `%TypedArray%.prototype` is the shared prototype, and it is read-only.
    intrinsic.define(
        "prototype",
        Property::prototype_of(Value::Object(shared.clone()), false),
    );
    // The constructor property points back, which is what `TA.prototype.constructor === TA`
    // and a species lookup both rely on.
    shared.define(
        "constructor",
        Property {
            value: Some(Value::Object(intrinsic.clone())),
            writable: true,
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );
    // `get %TypedArray%[Symbol.species]` answers `this`, so a subclass that does not
    // override it still produces instances of itself.
    install_species_accessor(&intrinsic, interp);
    intrinsic
}

/// `%TypedArray%` is abstract: both forms of construction are refused.
fn typed_array_intrinsic_call(
    interp: &mut Interp<'_>,
    _this: Value,
    _args: &[Value],
) -> JsResult<Value> {
    Err(interp.type_error("Abstract class TypedArray not directly constructable"))
}

/// `%TypedArray%.from(source, mapfn, thisArg)`.
///
/// The result is built by calling `this` as a constructor, which is what makes
/// `MyArray.from(...)` answer a `MyArray` rather than an `Int8Array`.
fn from(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let source = arg(args, 0);
    let mapper = match args.get(1) {
        None | Some(Value::Undefined) => None,
        Some(candidate) if matches!(candidate, Value::Object(o) if o.is_callable()) => {
            Some(candidate.clone())
        }
        Some(_) => return Err(interp.type_error("mapfn is not a function")),
    };
    let this_arg = arg(args, 2);
    // The source is read either through `Symbol.iterator` or as an array-like, the same
    // choice the constructor makes. The two differ in **when** the result is constructed,
    // and `from/custom-ctor-returns-immutable-arraybuffer` compares both logs against
    // exact arrays:
    //
    // * an iterable is drained first (steps 6.a–6.b) and the target built from the count, so
    //   every `next`/`done`/`value` read comes before `construct`;
    // * an array-like only has its `length` read first (steps 8–9). The target is then built
    //   *before* any element is fetched (step 10), and only afterwards does the loop `Get`
    //   each index (step 12). Reading the elements up front — which is what this used to do —
    //   made `source[0]` appear in the log ahead of `construct(1)`.
    let mut items = Vec::new();
    // `GetMethod(source, %Symbol.iterator%)` is read **once** and the same method is then
    // called: reading it again inside `collect_iterable` ran a getter twice, which
    // `from/custom-ctor-returns-immutable-arraybuffer` reports as a duplicate
    // `get source[Symbol.iterator]` in its log.
    let method = interp.iterator_method(&source)?;
    let mut arraylike: Option<(Gc<JsObject>, usize)> = None;
    if let Some(method) = method {
        items = interp.collect_with_method(&source, method)?;
    } else if let Value::String(text) = &source {
        // With `String.prototype[Symbol.iterator]` removed, a primitive string is still an
        // array-like: its `length` is the number of **code units**, and each index reads one
        // unit. A surrogate pair therefore becomes two lone surrogates
        // (`from/from-string`, and the mirror in `Array.from`).
        for unit in text.wtf8().to_units() {
            let element = interp
                .box_alloc(interp.try_string_wtf8(crate::value::Wtf8::from_units(&[unit])))?;
            interp.try_push(&mut items, element)?;
        }
    } else if let Some(object) = source.as_object().cloned() {
        // `ToIndex(Get(items, "length"))` — a throwing `valueOf` there must propagate
        // (`from/arylk-to-length-error`), and a Symbol is a `TypeError`. `ToLength` swallowed
        // both by answering `0`.
        let count = match interp.get_property(&object, "length")? {
            Some(value) => interp.to_index(&value)?,
            None => 0,
        };
        arraylike = Some((object, count));
    }
    let count = match &arraylike {
        Some((_, count)) => *count,
        None => items.len(),
    };
    // The result is created *before* the mapper runs, and each mapped value is written as
    // soon as it comes back (§23.2.1.2.1 steps 8–10). Both halves are observable: the
    // target's length is fixed at that point, so a mapper that resizes the buffer the target
    // is a view of makes the remaining writes land out of bounds and be dropped — not throw
    // (`from/from-array-mapper-makes-result-out-of-bounds`, which expects the result to keep
    // the one element that still fit).
    let (created, buffer, element, base) = typed_array_construct_target(interp, &this, count)?;
    let mut source_items = items.into_iter();
    for index in 0..count {
        let value = match &arraylike {
            // Step 12.b: the `Get` happens here, in the loop, not before the constructor.
            Some((object, _)) => interp
                .get_property(object, &index.to_string())?
                .unwrap_or(Value::Undefined),
            None => source_items.next().unwrap_or(Value::Undefined),
        };
        let mapped = match &mapper {
            Some(mapper) => interp.call_value(
                mapper.clone(),
                this_arg.clone(),
                vec![value, Value::Int(index as i32)],
            )?,
            None => value,
        };
        write_element(interp, &buffer, element, base, index, mapped)?;
    }
    Ok(created)
}

/// `%TypedArray%.of(...items)`.
fn of(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    typed_array_from_values(interp, &this, args)
}

/// Build a view by calling `constructor` with a length, then filling it.
fn typed_array_from_values(
    interp: &mut Interp<'_>,
    constructor: &Value,
    values: &[Value],
) -> JsResult<Value> {
    let (created, buffer, element, base) =
        typed_array_construct_target(interp, constructor, values.len())?;
    for (index, value) in values.iter().enumerate() {
        write_element(interp, &buffer, element, base, index, value.clone())?;
    }
    Ok(created)
}

/// `Construct(C, « len »)` plus the bounds check, as `%TypedArray%.from`/`of` need it.
///
/// Answers the view along with where to write: the caller interleaves its own per-element
/// work with the stores, and an out-of-bounds store must be dropped rather than refused.
fn typed_array_construct_target(
    interp: &mut Interp<'_>,
    constructor: &Value,
    len: usize,
) -> JsResult<(Value, Gc<JsObject>, ElementType, usize)> {
    if !matches!(constructor, Value::Object(o) if o.is_callable()) {
        return Err(interp.type_error("not a constructor"));
    }
    let created = interp.construct(
        constructor.clone(),
        constructor.clone(),
        vec![Value::Int(len as i32)],
    )?;
    let Some(object) = created.as_object().cloned() else {
        return Err(interp.type_error("constructor did not answer an object"));
    };
    let Some(element) = object.typed_array_element_type() else {
        return Err(interp.type_error("constructor did not answer a typed array"));
    };
    // `%TypedArray%.from`/`of` reach `TypedArrayCreateFromConstructor(C, « len », ~write~)`
    // too, so an immutable destination is refused **after** the constructor returns and
    // before any element is stored. Both `from/` and `of/`
    // `custom-ctor-returns-immutable-arraybuffer` assert that the constructor call is the
    // last thing in their log.
    if object.typed_array_is_immutable() {
        return Err(interp.type_error("ArrayBuffer is immutable"));
    }
    // The constructor is arbitrary script: it may answer a shorter view than asked for,
    // which the spec refuses rather than writing past the end.
    let available = object.typed_array_length().unwrap_or(0);
    if len > available {
        return Err(interp.type_error("derived typed array has an insufficient length"));
    }
    let Some((buffer, _, base, _)) = object.typed_array_parts() else {
        return Err(interp.type_error("constructor did not answer a typed array"));
    };
    Ok((created, buffer, element, base))
}

/// A new view of `element` type holding `values`, which is what `map`/`filter`/`slice`
/// and friends answer with.
///
/// `%TypedArray%.prototype.map` is *not* `Array.prototype.map`: the result is a typed array
/// of the same element type, not an ordinary array, which is why the spec goes through
/// `TypedArraySpeciesCreate` rather than `ArraySpeciesCreate`.
fn new_view(
    interp: &mut Interp<'_>,
    element: ElementType,
    values: &[Value],
) -> JsResult<Gc<JsObject>> {
    let fresh = blank_view(interp, element, values.len())?;
    write_back(interp, &fresh, element, values)?;
    Ok(fresh)
}

/// A fresh, zero-filled view of `count` elements of `element`, with the intrinsic prototype.
///
/// The zero fill is not a shortcut: `TypedArrayCreateFromConstructor` builds the block with
/// `CreateByteDataBlock`, which is zeroed, and the caller then decides what to store. Going
/// through `new_view` with a vector of `Value::Int(0)` instead is what broke every BigInt
/// species test — `0` is not convertible to a BigInt, so the *blank* result view threw
/// before the callback ever ran.
fn blank_view(
    interp: &mut Interp<'_>,
    element: ElementType,
    count: usize,
) -> JsResult<Gc<JsObject>> {
    let proto = interp
        .realm
        .array_buffer_proto
        .clone()
        .unwrap_or_else(|| interp.realm.object_proto.clone());
    let buffer = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    let byte_length = count
        .checked_mul(element.size())
        .ok_or_else(|| interp.range_error("invalid array buffer length"))?;
    let bytes = allocate_buffer_bytes(interp, byte_length)?;
    buffer.set_array_buffer_accounted(
        interp.heap,
        Rc::new(RefCell::new(BufferStorage::fixed(bytes))),
    );
    let proto = interp
        .realm
        .typed_array_protos
        .get(element as usize)
        .cloned()
        .or_else(|| interp.realm.typed_array_proto.clone())
        .unwrap_or_else(|| interp.realm.object_proto.clone());
    let fresh = interp.box_alloc(interp.try_new_object(Some(proto)))?;
    fresh.set_typed_array(buffer, element, 0, ViewLength::Fixed(count));
    Ok(fresh)
}

/// `TypedArraySpeciesCreate(receiver, len)`: the view a method answers with.
///
/// The spec does not simply build a view of the same type. It reads `receiver.constructor`,
/// then that function's `Symbol.species`, and calls it with the length — so a subclass can
/// redirect the result and a test can assert the override was honoured, or that a throwing
/// species propagates. Falling straight through to `new_view` made every `speciesctor` case
/// fail even though the elements were right.
fn species_create(
    interp: &mut Interp<'_>,
    receiver: &Gc<JsObject>,
    element: ElementType,
    values: &[Value],
) -> JsResult<Gc<JsObject>> {
    let (object, actual_element) = species_create_view(interp, receiver, element, values.len())?;
    write_back(interp, &object, actual_element, values)?;
    Ok(object)
}

/// `TypedArraySpeciesCreate(O, argumentsList)` for a caller that supplies the arguments.
///
/// `subarray` is the one that does: the spec passes `(buffer, byteOffset[, length])` straight
/// to `TypedArrayCreateFromConstructor`, and the constructor is then what rejects a length
/// that no longer fits.
fn species_construct(
    interp: &mut Interp<'_>,
    receiver: &Gc<JsObject>,
    arguments: Vec<Value>,
) -> JsResult<Value> {
    let constructor = interp.get_property(receiver, "constructor")?;
    let species = match &constructor {
        None | Some(Value::Undefined) => None,
        Some(Value::Object(constructor)) => {
            let key = interp
                .realm
                .well_known_key(crate::interp::WellKnown::Species);
            interp.get_property_key(constructor, &key)?
        }
        Some(_) => return Err(interp.type_error("constructor is not an object")),
    };
    let species = match species {
        // No `constructor`/`Symbol.species` override: `%TypedArray%` is the default, which
        // for a view means the intrinsic constructor of its own element type.
        Some(Value::Null) | None | Some(Value::Undefined) => {
            let Some((_, element, _, _)) = receiver.typed_array_stored() else {
                return Err(interp.type_error("not a typed array"));
            };
            let global = interp.realm.global.clone();
            match interp.get_property(&global, element.name())? {
                Some(constructor @ Value::Object(_)) => constructor,
                _ => return Err(interp.type_error("not a typed array")),
            }
        }
        Some(other) => other,
    };
    if !matches!(&species, Value::Object(o) if o.is_callable()) {
        return Err(interp.type_error("species is not a constructor"));
    }
    let created = interp.construct(species.clone(), species, arguments)?;
    if created
        .as_object()
        .and_then(|o| o.typed_array_element_type())
        .is_none()
    {
        return Err(interp.type_error("species constructor did not answer a typed array"));
    }
    Ok(created)
}

/// `TypedArraySpeciesCreate(O, « count »)`, without filling the result in.
///
/// Split out because the *creation* is observable and has to happen before the source is
/// read: a species constructor may resize the buffer the receiver is a view of, and
/// `slice`/`map` are asserted to see that (`slice/speciesctor-resize`,
/// `map/speciesctor-resizable-buffer-shrink`). Answering `(view, element type)` rather than
/// a filled view is what lets the caller interleave its own reads.
fn species_create_view(
    interp: &mut Interp<'_>,
    receiver: &Gc<JsObject>,
    element: ElementType,
    count: usize,
) -> JsResult<(Gc<JsObject>, ElementType)> {
    let constructor = interp.get_property(receiver, "constructor")?;
    let species = match &constructor {
        // `undefined` — or no `constructor` at all — means "use the default".
        None | Some(Value::Undefined) => None,
        Some(Value::Object(constructor)) => {
            let key = interp
                .realm
                .well_known_key(crate::interp::WellKnown::Species);
            interp.get_property_key(constructor, &key)?
        }
        // Anything else is neither absent nor an object, and `SpeciesConstructor` refuses
        // it outright: `sample.constructor = 42` makes `sample.map(f)` a `TypeError`.
        Some(_) => return Err(interp.type_error("constructor is not an object")),
    };
    let species = match species {
        Some(Value::Null) | None | Some(Value::Undefined) => {
            return Ok((blank_view(interp, element, count)?, element));
        }
        Some(other) => other,
    };
    if !matches!(&species, Value::Object(o) if o.is_callable()) {
        return Err(interp.type_error("species is not a constructor"));
    }
    let created = interp.construct(species.clone(), species, vec![Value::Int(count as i32)])?;
    let Some(object) = created.as_object().cloned() else {
        return Err(interp.type_error("species constructor did not answer an object"));
    };
    let Some(actual_element) = object.typed_array_element_type() else {
        return Err(interp.type_error("species constructor did not answer a typed array"));
    };
    // `TypedArrayCreateFromConstructor`'s last step is `ValidateTypedArray(newTypedArray,
    // seq-cst, ~write~)`, whose fourth step refuses an immutable buffer — so a species
    // constructor answering a view over one is a `TypeError`, not a destination to write
    // into. `filter`/`map`/`slice`'s `speciesctor-destination-backed-by-immutable-buffer`
    // each assert exactly this, and their call log pins the order: every element is visited,
    // the species constructor has run, and only then is the refusal reported.
    if object.typed_array_is_immutable() {
        return Err(interp.type_error("ArrayBuffer is immutable"));
    }
    // A species is allowed to answer a *longer* view but not a shorter one: the spec
    // checks `srcLength <= targetLength`.
    let available = object.typed_array_length().unwrap_or(0);
    if count > available {
        return Err(interp.type_error("derived typed array has an insufficient length"));
    }
    Ok((object, actual_element))
}

/// Which side of `ValidateTypedArray`'s optional `accessMode` a method is on.
///
/// The spec's third parameter is `~write~` for anything about to store, and the step it adds
/// is the immutable-buffer refusal — *before* any argument is converted, which is what
/// `TypedArray/prototype/set/immutable-buffer` asserts by comparing the `valueOf` log against
/// `[]`. Making it a parameter of the funnel rather than a check inside each method is the
/// difference between "nine methods each remember" and "the funnel enforces it": every write
/// path already calls `validate_view`, so a new one cannot forget.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    /// `IsImmutableBuffer` is not consulted; reading is always allowed.
    Read,
    /// A store is about to happen, so an immutable buffer is a `TypeError`.
    Write,
}

/// The receiver as `(buffer, element, byte offset, element count)` after
/// `ValidateTypedArray`.
///
/// §10.4.5.13 step 3 makes a view whose bytes no longer fit a `TypeError`, exactly like a
/// detached one — the two are the same "gone" state from the script's side, and the
/// difference from an *empty* view is observable: `new Uint8Array(rab, 40)` on a 40-byte
/// buffer is empty and legal, while the same view after `rab.resize(8)` is out of bounds
/// and must throw. One test per method pins that (`return-abrupt-from-this-out-of-bounds`),
/// so every method funnels through here rather than asking for its own length.
fn validate_view(
    interp: &Interp<'_>,
    object: &Gc<JsObject>,
    access: Access,
) -> JsResult<(Gc<JsObject>, ElementType, usize, usize)> {
    let Some((buffer, element, offset, length, out_of_bounds)) = object.typed_array_geometry()
    else {
        return Err(interp.type_error("not a typed array"));
    };
    if out_of_bounds {
        return Err(interp.type_error("the buffer was detached or resized out of bounds"));
    }
    // Step 4 of `ValidateTypedArray`: the immutable refusal. It comes *after* the
    // out-of-bounds test, so a view whose buffer is both reports the detached wording.
    if access == Access::Write
        && buffer
            .array_buffer_storage()
            .is_some_and(|storage| storage.borrow().immutable)
    {
        return Err(interp.type_error("ArrayBuffer is immutable"));
    }
    Ok((buffer, element, offset, length))
}

/// The receiver as `(elements, element type)`, the shape every method here starts from.
///
/// A typed array is never a plain object: unlike `Array.prototype`'s methods, these do not
/// run `ToObject` on anything, they refuse a receiver that is not a view.
fn view_parts(
    interp: &mut Interp<'_>,
    this: &Value,
    access: Access,
) -> JsResult<(Elements, ElementType)> {
    let Some(object) = this.as_object() else {
        return Err(interp.type_error("not a typed array"));
    };
    let (_, element, _, _) = validate_view(interp, object, access)?;
    Ok((elements_of(interp, this)?, element))
}

/// `ValidateTypedArray` again, after a coercion that may have run script.
///
/// `fill`, `copyWithin` and `slice` convert their own arguments *between* their first
/// validation and the copy, and those conversions are observable: a `valueOf` can resize
/// the buffer until the view no longer fits. The spec has these three run the check again
/// (it is what makes the answer a `TypeError` rather than a silent read of `undefined`),
/// and the split is per method, not a general rule — `map`, `join` and `at` do not, which
/// is why their out-of-bounds elements are `undefined` instead of an exception. Both halves
/// are pinned by test262, one directory at a time.
fn revalidate(interp: &Interp<'_>, object: &Gc<JsObject>) -> JsResult<()> {
    match object.typed_array_geometry() {
        Some((_, _, _, _, true)) => {
            Err(interp.type_error("the buffer was detached or resized out of bounds"))
        }
        Some(_) => Ok(()),
        None => Err(interp.type_error("not a typed array")),
    }
}

/// The callback a typed-array method requires, or a `TypeError`.
fn typed_callback(interp: &mut Interp<'_>, args: &[Value]) -> JsResult<Value> {
    let callback = arg(args, 0);
    if !matches!(&callback, Value::Object(object) if object.is_callable()) {
        return Err(interp.type_error("callback is not a function"));
    }
    Ok(callback)
}

/// Call `callback(element, index, receiver)` for every element.
fn call_typed(
    interp: &mut Interp<'_>,
    callback: &Value,
    value: Value,
    index: usize,
    receiver: &Gc<JsObject>,
    this_arg: Value,
) -> JsResult<Value> {
    interp.call_value(
        callback.clone(),
        this_arg,
        vec![
            value,
            Value::Int(index as i32),
            Value::Object(receiver.clone()),
        ],
    )
}

/// `a.at(index)`: negative counts from the end, out of range is `undefined`.
fn at(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (elements, _) = view_parts(interp, &this, Access::Read)?;
    // `len` is the one the record gave at validation; the *read* below happens after
    // `ToIntegerOrInfinity` has run, so a `valueOf` that shrinks the buffer makes this
    // answer `undefined` even though the index is inside the original length.
    // `to_number()` could not: it answers `NaN` for an object instead of calling `valueOf`,
    // which is how `at/coerced-index-resize` used to see the stale element.
    let length = elements.len() as f64;
    let raw = to_integer_or_infinity(interp, &arg(args, 0))?;
    let index = if raw < 0.0 { length + raw } else { raw };
    if index < 0.0 || index >= length {
        return Ok(Value::Undefined);
    }
    Ok(elements.get(index as usize))
}

/// `a.every(f)` / `a.some(f)`.
fn every(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    quantify(interp, this, args, false)
}

fn some(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    quantify(interp, this, args, true)
}

fn quantify(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    want_any: bool,
) -> JsResult<Value> {
    let receiver = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, _) = view_parts(interp, &this, Access::Read)?;
    let callback = typed_callback(interp, args)?;
    let this_arg = crate::builtins::array::callback_this(args);
    for (index, value) in elements.iter() {
        let answer = call_typed(interp, &callback, value, index, &receiver, this_arg.clone())?;
        // `every` stops on the first falsy answer, `some` on the first truthy one.
        if answer.to_boolean() == want_any {
            return Ok(Value::Bool(want_any));
        }
    }
    Ok(Value::Bool(!want_any))
}

fn for_each(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let receiver = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, _) = view_parts(interp, &this, Access::Read)?;
    let callback = typed_callback(interp, args)?;
    let this_arg = crate::builtins::array::callback_this(args);
    for (index, value) in elements.iter() {
        call_typed(interp, &callback, value, index, &receiver, this_arg.clone())?;
    }
    Ok(Value::Undefined)
}

fn map(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let receiver = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, element_type) = view_parts(interp, &this, Access::Read)?;
    let callback = typed_callback(interp, args)?;
    let this_arg = crate::builtins::array::callback_this(args);
    // §23.2.3.19 creates the result *before* the loop, so a species constructor that
    // resizes the buffer makes the remaining elements read as `undefined` — which is what
    // `map/speciesctor-resizable-buffer-shrink` asserts, callback by callback. And unlike
    // `slice`, `map` does not re-check the source afterwards: it walks elements, so an
    // out-of-bounds read is `undefined` rather than a `TypeError`.
    let (target, target_element) =
        species_create_view(interp, &receiver, element_type, elements.len())?;
    let Some((buffer, _, base, _)) = target.typed_array_parts() else {
        return Err(interp.type_error("not a typed array"));
    };
    for (index, value) in elements.iter() {
        interp.check_memory_limit()?;
        let mapped = call_typed(interp, &callback, value, index, &receiver, this_arg.clone())?;
        write_element(interp, &buffer, target_element, base, index, mapped)?;
    }
    Ok(Value::Object(target))
}

fn filter(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let receiver = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, element_type) = view_parts(interp, &this, Access::Read)?;
    let callback = typed_callback(interp, args)?;
    let this_arg = crate::builtins::array::callback_this(args);
    let mut out = Vec::new();
    for (index, value) in elements.iter() {
        let keep = call_typed(
            interp,
            &callback,
            value.clone(),
            index,
            &receiver,
            this_arg.clone(),
        )?;
        if keep.to_boolean() {
            interp.try_push(&mut out, value)?;
        }
    }
    Ok(Value::Object(species_create(
        interp,
        &receiver,
        element_type,
        &out,
    )?))
}

fn reduce(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    reduce_with(interp, this, args, false)
}

fn reduce_right(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    reduce_with(interp, this, args, true)
}

fn reduce_with(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    right_to_left: bool,
) -> JsResult<Value> {
    let receiver = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, _) = view_parts(interp, &this, Access::Read)?;
    let callback = typed_callback(interp, args)?;
    let mut indices: Vec<usize> = interp.try_vec_with_capacity(elements.len())?;
    for index in 0..elements.len() {
        interp.try_push(&mut indices, index)?;
    }
    if right_to_left {
        indices.reverse();
    }
    let mut ordered = indices.into_iter();
    // "`initialValue` is present" is `argCount > 1`, not "the value is not `undefined`":
    // `reduce(fn, undefined)` passes `undefined` as the accumulator and never calls the
    // callback, even on an empty view (`reduce/callbackfn-not-called-on-empty`).
    let mut accumulator = match args.get(1) {
        Some(value) if args.len() > 1 => value.clone(),
        _ => match ordered.next() {
            Some(index) => elements.get(index),
            None => {
                return Err(interp.type_error("Reduce of empty array with no initial value"));
            }
        },
    };
    for index in ordered {
        accumulator = interp.call_value(
            callback.clone(),
            Value::Undefined,
            vec![
                accumulator,
                elements.get(index),
                Value::Int(index as i32),
                Value::Object(receiver.clone()),
            ],
        )?;
    }
    Ok(accumulator)
}

fn find(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    find_with(interp, this, args, FindKind::Value, false)
}

fn find_index(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    find_with(interp, this, args, FindKind::Index, false)
}

fn find_last(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    find_with(interp, this, args, FindKind::Value, true)
}

fn find_last_index(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    find_with(interp, this, args, FindKind::Index, true)
}

#[derive(Clone, Copy)]
enum FindKind {
    Value,
    Index,
}

fn find_with(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    kind: FindKind,
    from_end: bool,
) -> JsResult<Value> {
    let receiver = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, _) = view_parts(interp, &this, Access::Read)?;
    let callback = typed_callback(interp, args)?;
    let this_arg = crate::builtins::array::callback_this(args);
    let mut indices: Vec<usize> = interp.try_vec_with_capacity(elements.len())?;
    for index in 0..elements.len() {
        interp.try_push(&mut indices, index)?;
    }
    if from_end {
        indices.reverse();
    }
    for index in indices {
        let value = elements.get(index);
        let answer = call_typed(
            interp,
            &callback,
            value.clone(),
            index,
            &receiver,
            this_arg.clone(),
        )?;
        if answer.to_boolean() {
            return Ok(match kind {
                FindKind::Value => value,
                FindKind::Index => Value::Int(index as i32),
            });
        }
    }
    Ok(match kind {
        FindKind::Value => Value::Undefined,
        FindKind::Index => Value::Int(-1),
    })
}

fn index_of(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    search(interp, this, args, SearchKind::IndexOf, false)
}

fn last_index_of(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    search(interp, this, args, SearchKind::IndexOf, true)
}

fn includes(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    search(interp, this, args, SearchKind::Includes, false)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchKind {
    /// `===`-style, so `NaN` is never found.
    IndexOf,
    /// `SameValueZero`, so `NaN` is found, and the answer is a boolean.
    Includes,
}

fn search(
    interp: &mut Interp<'_>,
    this: Value,
    args: &[Value],
    kind: SearchKind,
    from_end: bool,
) -> JsResult<Value> {
    let (elements, _) = view_parts(interp, &this, Access::Read)?;
    let needle = arg(args, 0);
    let length = elements.len();
    // §23.2.3.13 step 5 / §23.2.3.15 step 5 / §23.2.3.16 step 5: an empty view answers
    // "not found" **before** `fromIndex` is converted. Converting first ran
    // `fromIndex.valueOf` — or threw its error — where the spec has already returned
    // (`includes/length-zero-returns-false`, and the same file for `indexOf` and
    // `lastIndexOf`).
    if length == 0 {
        return Ok(match kind {
            SearchKind::Includes => Value::Bool(false),
            _ => Value::Int(-1),
        });
    }
    // `fromIndex` is `ToIntegerOrInfinity`, so a Symbol here is a `TypeError` — which is
    // why the conversion has to happen even when the answer is already decided. Ignoring
    // the argument made `includes(7, Symbol())` return cleanly instead of throwing.
    // "`fromIndex` was **not passed**" is `args.len() <= 1`. An explicit `undefined` is
    // converted like any other value — `ToIntegerOrInfinity(undefined)` is `0`, so
    // `lastIndexOf(43, undefined)` searches from index 0 and answers `-1`
    // (`lastIndexOf/tointeger-fromindex`).
    let missing = args.len() <= 1;
    let start = if from_end {
        // `lastIndexOf`: the default is the last index, and a negative offset counts back
        // from the end; anything below zero means "not found".
        let raw = if missing {
            length as f64
        } else {
            to_integer_or_infinity(interp, &arg(args, 1))?
        };
        if raw < 0.0 {
            match (length as f64 + raw) as i64 {
                n if n < 0 => None,
                n => Some(n as usize),
            }
        } else {
            Some((raw.min(length as f64) as usize).min(length.saturating_sub(1)))
        }
    } else {
        // `indexOf`/`includes`: the default is the first index, and a negative offset
        // counts back from the end but clamps to zero.
        let raw = if missing {
            0.0
        } else {
            to_integer_or_infinity(interp, &arg(args, 1))?
        };
        if raw >= 0.0 {
            Some(raw.min(length as f64) as usize)
        } else {
            Some(((length as f64 + raw).max(0.0)) as usize)
        }
    };
    let mut order: Vec<usize> = match start {
        None => Vec::new(),
        Some(_) if length == 0 => Vec::new(),
        Some(start) => {
            let last = start.min(length.saturating_sub(1));
            let mut order = interp.try_vec_with_capacity(last + 1)?;
            if from_end {
                for index in (0..=last).rev() {
                    interp.try_push(&mut order, index)?;
                }
            } else {
                for index in start..length {
                    interp.try_push(&mut order, index)?;
                }
            }
            order
        }
    };
    if length == 0 {
        order.clear();
    }
    for index in order {
        if !elements.has(index) {
            // §23.2.3.13 step 8.b: `includes` reads an **invalid** index as `undefined`,
            // where `indexOf`/`lastIndexOf` skip it. That is what makes a view the buffer
            // was detached or shrunk away from "include `undefined`"
            // (`includes/detached-buffer-during-fromIndex-returns-true-for-undefined`,
            // `…/search-undefined-after-shrinking-buffer`).
            if kind == SearchKind::Includes && needle.same_value_zero(&Value::Undefined) {
                return Ok(Value::Bool(true));
            }
            continue;
        }
        let value = elements.get(index);
        let found = match kind {
            SearchKind::IndexOf => value.strict_equals(&needle),
            // `includes` uses SameValueZero, which finds a `NaN` that `indexOf` cannot.
            SearchKind::Includes => value.same_value_zero(&needle),
        };
        if found {
            return Ok(match kind {
                SearchKind::IndexOf => Value::Int(index as i32),
                SearchKind::Includes => Value::Bool(true),
            });
        }
    }
    Ok(match kind {
        SearchKind::IndexOf => Value::Int(-1),
        SearchKind::Includes => Value::Bool(false),
    })
}

/// `a.reverse()`: in place, and it answers the receiver.
fn reverse(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, element_type) = view_parts(interp, &this, Access::Write)?;
    let mut items = elements.to_vec(interp)?;
    items.reverse();
    let elements = items;
    write_back(interp, &object, element_type, &elements)?;
    Ok(Value::Object(object))
}

fn sort(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, element_type) = view_parts(interp, &this, Access::Write)?;
    let mut elements = elements.to_vec(interp)?;
    // The buffer the comparator's run has to watch: §23.2.3.29 step 2.b checks it after
    // every `ToNumber`, so a `transfer()` inside the comparator is reported there.
    let Some((buffer, ..)) = object.typed_array_parts() else {
        return Err(interp.type_error("not a typed array"));
    };
    match args.first() {
        // The default order is numeric for a typed array, unlike `Array.prototype.sort`'s
        // string order — `new Int32Array([10, 9]).sort()` is `[9, 10]`.
        None | Some(Value::Undefined) => {
            if element_type.is_bigint() {
                elements.sort_by(compare_bigints);
            } else {
                elements.sort_by(typed_array_sort_compare);
            }
        }
        Some(comparator) if matches!(comparator, Value::Object(o) if o.is_callable()) => {
            // A comparator is arbitrary script, so Rust's sort cannot be told it is a
            // total order; this merge sort keeps the comparison count deterministic.
            merge_sort_typed(interp, &mut elements, comparator, &buffer)?;
        }
        Some(_) => return Err(interp.type_error("comparator is not a function")),
    }
    write_back(interp, &object, element_type, &elements)?;
    Ok(Value::Object(object))
}

fn compare_bigints(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a, b) {
        (Value::BigInt(a), Value::BigInt(b)) => a.cmp(b),
        _ => std::cmp::Ordering::Equal,
    }
}

fn merge_sort_typed(
    interp: &mut Interp<'_>,
    items: &mut Vec<Value>,
    comparator: &Value,
    buffer: &Gc<JsObject>,
) -> JsResult<()> {
    if items.len() <= 1 {
        return Ok(());
    }
    let mid = items.len() / 2;
    let mut right = items.split_off(mid);
    merge_sort_typed(interp, items, comparator, buffer)?;
    merge_sort_typed(interp, &mut right, comparator, buffer)?;
    let mut merged = interp.try_vec_with_capacity(items.len() + right.len())?;
    let mut left_iter = std::mem::take(items).into_iter().peekable();
    let mut right_iter = right.into_iter().peekable();
    loop {
        match (left_iter.peek(), right_iter.peek()) {
            (Some(left), Some(right_value)) => {
                let answer = interp.call_value(
                    comparator.clone(),
                    Value::Undefined,
                    vec![left.clone(), right_value.clone()],
                )?;
                // `SortCompare` ends with `ToNumber(Call(comparator, …))`, so a comparator
                // that answers an object has its `@@toPrimitive` run (`sort-tonumber`
                // counts that call).
                let answer = interp.to_js_number(&answer)?;
                // §23.2.3.29 step 2.b: `ToNumber` runs **first** — a `@@toPrimitive` on the
                // answer is observed even though the result is then discarded — and only
                // then is the buffer checked. Detaching inside the comparator is therefore
                // reported by this `TypeError`, not by whatever the next `transfer()` would
                // have said.
                if buffer
                    .array_buffer_storage()
                    .is_some_and(|storage| storage.borrow().detached)
                {
                    return Err(interp.type_error("ArrayBuffer has already been detached"));
                }
                if answer > 0.0 {
                    merged.push(right_iter.next().expect("peeked"));
                } else {
                    merged.push(left_iter.next().expect("peeked"));
                }
            }
            (Some(_), None) => merged.push(left_iter.next().expect("peeked")),
            (None, Some(_)) => merged.push(right_iter.next().expect("peeked")),
            (None, None) => break,
        }
    }
    *items = merged;
    Ok(())
}

/// Store `values` back into the receiver's view, which is how the in-place methods answer.
fn write_back(
    interp: &mut Interp<'_>,
    object: &Gc<JsObject>,
    element_type: ElementType,
    values: &[Value],
) -> JsResult<()> {
    let Some((buffer, _, base, _, _)) = object.typed_array_geometry() else {
        return Err(interp.type_error("not a typed array"));
    };
    for (index, value) in values.iter().enumerate() {
        // `Set(O, ! ToString(index), value, true)`: a view whose buffer shrank away underneath
        // it has *no* valid indices, so every store is dropped rather than clamped to whatever
        // still fits — a fixed-length view of four elements on a buffer shrunk to two keeps its
        // original contents, which is what `sort/comparefn-shrink` asserts. The geometry is
        // re-read per write because the conversion inside `write_element` runs script
        // (`valueOf`) that can resize the buffer again.
        match object.typed_array_geometry() {
            Some((_, _, _, length, out_of_bounds)) if !out_of_bounds && index < length => {}
            _ => continue,
        }
        write_element(interp, &buffer, element_type, base, index, value.clone())?;
    }
    Ok(())
}

/// `a.copyWithin(target, start, end)`: copies a run of elements over an earlier one.
fn copy_within(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (elements, element_type) = view_parts(interp, &this, Access::Write)?;
    // The conversions run one at a time and each may resize the buffer, so the length they
    // are clamped against is the one from *before* each of them — which is what
    // `copyWithin/coerced-target-start-end-shrink` pins: `copyWithin(0, evil)` on a
    // 4-element view the coercion shrinks to 3 copies **one** element, not two.
    let length_i = elements.len() as i64;
    let target = clamp_index(to_integer_or_infinity(interp, &arg(args, 0))?, length_i, 0);
    let start = clamp_index(to_integer_or_infinity(interp, &arg(args, 1))?, length_i, 0);
    let end = match args.get(2) {
        // The default is the length the record gave at validation, not the one the view has
        // after the conversions — that is what makes `copyWithin(evil, 2)` on a view the
        // coercion *grows* to 6 copy two elements (4 − 2) rather than four.
        None | Some(Value::Undefined) => length_i,
        Some(value) => clamp_index(to_integer_or_infinity(interp, value)?, length_i, length_i),
    };
    // `Set taRecord to MakeTypedArrayWithBufferWitnessRecord(O, seq-cst)` (the spec's
    // step 10). It does two things: a view that no longer fits — or a buffer the last
    // `valueOf` detached — is a `TypeError` rather than a copy from storage that is gone,
    // and `count` is then clamped by the length the view has *now*, so the same call on a
    // view the coercion *shrinks* to 3 copies one element instead of two.
    revalidate(interp, &object)?;
    let current_i = object.typed_array_length().unwrap_or(0) as i64;
    // Both halves of `count = min(final - from, len - to)` come from *different* records,
    // which the two halves of `copyWithin/coerced-target-start-grow` pin from opposite
    // directions: the source end is bounded by the length the view has **now** (a shrink
    // truncates the copy), while the destination end is bounded by the length it had **at
    // validation** (a grow does not extend a `copyWithin(2, 0)` past the original end).
    let source_end = end.min(current_i);
    let count = (source_end - start).min(length_i - target).max(0) as usize;
    // A temporary, because the ranges may overlap: `copyWithin(0, 1)` would otherwise read
    // values it had already overwritten.
    let mut source: Vec<Value> = interp.try_vec_with_capacity(count)?;
    for offset in 0..count {
        interp.try_push(&mut source, elements.get(start as usize + offset))?;
    }
    // Written straight into the buffer rather than through a value vector: the conversions
    // may have *grown* the buffer, so a destination index can legitimately be past the
    // length the method started with, and `write_element` is what knows to drop a write
    // that only became... impossible.
    let Some((buffer, _, base, _)) = object.typed_array_parts() else {
        return Err(interp.type_error("not a typed array"));
    };
    for (offset, value) in source.into_iter().enumerate() {
        interp.check_memory_limit()?;
        write_element(
            interp,
            &buffer,
            element_type,
            base,
            target as usize + offset,
            value,
        )?;
    }
    Ok(Value::Object(object))
}

/// `a.toLocaleString()`: each element through its own `toLocaleString`, joined by `,`.
fn to_locale_string(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // `len` once, from the record — then each element is read and converted as the walk
    // reaches it, so an element `toLocaleString` resizes away contributes an empty field
    // rather than aborting the call or replaying a value that is no longer there.
    let elements = elements_of(interp, &this)?;
    // §23.2.3.32 forwards `locales` and `options` to every element, the same two arguments
    // `Array.prototype.toLocaleString` passes (`invoke-element-tolocalestring.js`).
    // Forwarded only when `Intl` is installed: see `Array.prototype.toLocaleString`'s
    // comment — the base spec passes no arguments.
    let forwarded = if interp.realm.intl_enabled {
        vec![arg(args, 0), arg(args, 1)]
    } else {
        Vec::new()
    };
    let mut parts: Vec<String> = interp.try_vec_with_capacity(elements.len().min(1024))?;
    for (_, element) in elements.iter() {
        interp.check_memory_limit()?;
        // `undefined` and `null` contribute an empty field, exactly as `join` does.
        if matches!(element, Value::Undefined | Value::Null) {
            parts.push(String::new());
            continue;
        }
        // Read `toLocaleString` off the element's own chain, so a Number reaches
        // `Number.prototype.toLocaleString` and a BigInt reaches `BigInt.prototype`'s.
        let method = match &element {
            Value::Object(object) => interp.get_property(object, "toLocaleString")?,
            primitive => {
                let boxed = interp.object_from(primitive)?;
                interp.get_property(&boxed, "toLocaleString")?
            }
        };
        let text = match method {
            Some(method) => {
                let result = interp.call_value(method, element.clone(), forwarded.clone())?;
                interp.to_js_string(&result)?
            }
            None => interp.to_js_string(&element)?,
        };
        interp.try_push(&mut parts, text)?;
    }
    let joined = crate::value::try_join(&parts, ",").map_err(|_| interp.out_of_memory())?;
    interp.box_alloc(interp.try_string(joined))
}

/// `a.with(index, value)`: a copy with one element replaced.
fn with(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (_, element_type, _, len) = validate_view(interp, &object, Access::Read)?;
    // §23.2.3.35, in this order (§23.2.3.35 steps 3–9): the length from the record, then
    // the index conversion, then the value conversion, and only then the validity check —
    // so a `valueOf` that resizes decides whether `index` is legal *now*, while a negative
    // index is still counted back from the length it was when the call started.
    let relative = to_integer_or_infinity(interp, &arg(args, 0))?;
    let index = if relative >= 0.0 {
        relative
    } else {
        len as f64 + relative
    };
    let numeric = interp.element_value(element_type, arg(args, 1))?;
    if index < 0.0 || index >= object.typed_array_length().unwrap_or(0) as f64 {
        return Err(interp.range_error("index is out of range"));
    }
    let index = index as usize;
    // The result is a fresh view of the same element type, built without reading
    // `constructor` or `Symbol.species` — `with` is defined to ignore both
    // (`with/ignores-species` fails if either is even *read*).
    // The result has the *record's* length, and the substitution is `If k = actualIndex`
    // over `k < len` — so an index that only became valid because the buffer grew matches no
    // `k` at all and changes nothing (`with/index-validated-against-current-length`, where
    // `ta.with(4, …)` on a 2-element record answers a 2-element copy).
    let mut items: Vec<Value> = interp.try_vec_with_capacity(len)?;
    for k in 0..len {
        let value = object.typed_array_element(k).unwrap_or(Value::Undefined);
        interp.try_push(&mut items, value)?;
    }
    if index < len {
        items[index] = numeric;
    }
    Ok(Value::Object(new_view(interp, element_type, &items)?))
}

fn to_reversed(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (elements, element_type) = view_parts(interp, &this, Access::Read)?;
    let mut items = elements.to_vec(interp)?;
    items.reverse();
    // §23.2.3.29 step 3 is `TypedArrayCreateSameType`, **not** `TypedArraySpeciesCreate`: the
    // intrinsic constructor for the element type is used directly, so `constructor` and
    // `Symbol.species` are never read (`ignores-species` defines a throwing `constructor`
    // getter).
    Ok(Value::Object(new_view(interp, element_type, &items)?))
}

fn to_sorted(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let (elements, element_type) = view_parts(interp, &this, Access::Read)?;
    // Reuse `sort` by handing it a fresh view of the same contents.
    let contents = elements.to_vec(interp)?;
    let copy = new_view(interp, element_type, &contents)?;
    sort(interp, Value::Object(copy.clone()), args)?;
    Ok(Value::Object(copy))
}

/// `a.values()` / `a.keys()` / `a.entries()`.
///
/// The iterator machinery is shared with `Array.prototype`: `length_of` and `element_at`
/// reach a typed array through its exotic `length` and index properties, so the same
/// `next` walks it correctly and the laziness carries over.
fn values(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    // `%TypedArray%.prototype.values` runs `ValidateTypedArray` before building the
    // iterator, so a detached view throws here rather than on the first `next`.
    view_parts(interp, &this, Access::Read)?;
    crate::builtins::array::iterator(
        interp,
        this,
        crate::builtins::array::IteratorKind::Value,
        crate::builtins::array::ARRAY_ITERATOR_TAG,
    )
}

fn keys(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    view_parts(interp, &this, Access::Read)?;
    crate::builtins::array::iterator(
        interp,
        this,
        crate::builtins::array::IteratorKind::Key,
        crate::builtins::array::ARRAY_ITERATOR_TAG,
    )
}

fn entries(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    view_parts(interp, &this, Access::Read)?;
    crate::builtins::array::iterator(
        interp,
        this,
        crate::builtins::array::IteratorKind::Entry,
        crate::builtins::array::ARRAY_ITERATOR_TAG,
    )
}

/// `a.slice(begin, end)`: a new view with a buffer of its own.
fn slice(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let receiver = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let (_, element_type, _, src_len) = validate_view(interp, &receiver, Access::Read)?;
    // §23.2.3.27: `srcLength` comes from the record, so both bounds are clamped against the
    // length the view had *before* either conversion ran — which is what makes
    // `lengthTracking.slice(evil)` with a growing buffer answer 4 elements and not 6.
    let src_len_i = src_len as i64;
    let begin = clamp_index(to_integer_or_infinity(interp, &arg(args, 0))?, src_len_i, 0);
    let end = clamp_index(
        match args.get(1) {
            None | Some(Value::Undefined) => src_len_i as f64,
            Some(value) => to_integer_or_infinity(interp, value)?,
        },
        src_len_i,
        src_len_i,
    );
    let count = (end - begin).max(0) as usize;
    // The result view is created *before* the source is read, because the species
    // constructor is observable and may resize the buffer `receiver` is a view of.
    let (target, target_element) = species_create_view(interp, &receiver, element_type, count)?;
    // Then the source is checked again — but only when there is something to copy, which is
    // the spec's `If count > 0` guard: a zero-count `slice` of an already-detached view has
    // to return the empty species result rather than throw
    // (`detached-buffer-zero-count-custom-ctor-*`). `slice` is specified as a byte-range
    // copy, so a non-empty one that no longer fits *is* a `TypeError`; `map` deliberately
    // does not do this — its elements just read as `undefined`.
    if count > 0 {
        revalidate(interp, &receiver)?;
    }
    let Some((target_buffer, _, target_base, _)) = target.typed_array_parts() else {
        return Err(interp.type_error("not a typed array"));
    };
    // Each element is read now — not from a snapshot — and an element the buffer no longer
    // covers contributes the **target type's zero**, not the `undefined` a `[[Get]]` answers.
    // That distinction is the whole of `slice/resize-count-bytes-to-zero`: a float view
    // stores `ToNumber(undefined)` as `NaN`, while the spec leaves the freshly zeroed result
    // block alone. It is stated as a byte copy ("must preserve the bit-level encoding") in
    // §23.2.3.27, and this is that behaviour written element-wise so a species that answers
    // a *different* element type still converts instead of reinterpreting bytes.
    let present = receiver.typed_array_length().unwrap_or(0);
    for offset in 0..count {
        let index = begin as usize + offset;
        let value = if index < present {
            receiver
                .typed_array_element(index)
                .unwrap_or(Value::Undefined)
        } else {
            match target.typed_array_element_type() {
                Some(ElementType::BigInt64) | Some(ElementType::BigUint64) => Value::BigInt(
                    interp.box_alloc(Gc::try_new(interp.heap, crate::bigint::BigInt::zero()))?,
                ),
                _ => Value::Int(0),
            }
        };
        write_element(
            interp,
            &target_buffer,
            target_element,
            target_base,
            offset,
            value,
        )?;
    }
    Ok(Value::Object(target))
}

/// `a.subarray(begin, end)`: a view over the *same* buffer.
///
/// Built by **constructing** the species with `(buffer, byteOffset[, length])` rather than by
/// assembling a view here, because the constructor is where the bounds are checked: a
/// subarray whose length was computed from the pre-coercion length *can* be too long for a
/// buffer that shrank during the conversion, and that has to be a `RangeError`
/// (`subarray/coerced-begin-end-shrink`).
fn subarray(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .cloned()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    let Some((buffer, element, stored_offset, _)) = object.typed_array_stored() else {
        return Err(interp.type_error("not a typed array"));
    };
    // `[[ByteOffset]]` keeps its value even when the view is out of bounds, so the *stored*
    // offset is the base — a view the buffer shrank away from still starts where it did, and
    // an `auto`-length subarray of it therefore starts there too once the buffer grows back.
    // The witness is taken first — a resizable buffer's length at *entry* is what clamps
    // the bounds — but its **detached** check is deferred until after the two arguments
    // have been converted, because both `valueOf`s are still observable on a view whose
    // buffer is already gone (`subarray/detached-buffer` asserts `begin` *and* `end` ran).
    let witness = object.typed_array_geometry();
    let detached = witness.as_ref().is_some_and(|(buffer, ..)| {
        buffer
            .array_buffer_storage()
            .is_some_and(|storage| storage.borrow().detached)
    });
    let src_len = witness.as_ref().map_or(0, |(_, _, _, length, _)| *length);
    // §23.2.3.30: `srcLength` from the record clamps both bounds, so a `valueOf` that grows
    // the buffer cannot widen the window past the length the call started with — but the
    // byte offset is the clamped start index mapped onto the buffer as it is now, which is
    // why `tracking.subarray(evil)` after a grow reports `[4, 2]` and not `[4, 0]`.
    let src_len_i = src_len as i64;
    let element_size = element.size();
    let begin = clamp_index(to_integer_or_infinity(interp, &arg(args, 0))?, src_len_i, 0);
    let begin_byte = stored_offset + begin as usize * element_size;
    // `IsAutoLength(taRecord)` **and** an `undefined` `end`: an `auto` view with an explicit
    // end gets a fixed length, and a fixed-length view always does.
    let end_missing = args
        .get(1)
        .is_none_or(|end| matches!(end, Value::Undefined));
    let auto = object.typed_array_tracks_length() && end_missing;
    let mut arguments = vec![Value::Object(buffer), Value::Int(begin_byte as i32)];
    if !auto {
        let end = clamp_index(
            match args.get(1) {
                None | Some(Value::Undefined) => src_len_i as f64,
                Some(value) => to_integer_or_infinity(interp, value)?,
            },
            src_len_i,
            src_len_i,
        );
        let count = (end - begin).max(0);
        arguments.push(Value::Int(count as i32));
    }
    if detached {
        return Err(interp.type_error("the buffer is detached"));
    }
    species_construct(interp, &object, arguments)
}

/// The `buffer` accessor.
fn buffer_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    object
        .typed_array_parts()
        .map(|(buffer, _, _, _)| Value::Object(buffer))
        .ok_or_else(|| interp.type_error("not a typed array"))
}

/// The `byteOffset` accessor.
fn byte_offset_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    object
        .typed_array_parts()
        .map(|(_, _, base, _)| Value::Int(base as i32))
        .ok_or_else(|| interp.type_error("not a typed array"))
}

/// The `byteLength` accessor.
fn byte_length_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    object
        .typed_array_parts()
        .map(|(_, element, _, length)| Value::Int((length * element.size()) as i32))
        .ok_or_else(|| interp.type_error("not a typed array"))
}

/// The `length` accessor.
fn length_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let object = this
        .as_object()
        .ok_or_else(|| interp.type_error("not a typed array"))?;
    object
        .typed_array_length()
        .map(|length| Value::Int(length as i32))
        .ok_or_else(|| interp.type_error("not a typed array"))
}

/// The `Symbol.toStringTag` accessor, which names the element type.
/// §23.2.3.32 `get %TypedArray%.prototype[@@toStringTag]`.
///
/// The element type decides the name, and **anything that is not a view answers
/// `undefined`** — no `TypeError`, and no brand check on the receiver at all, which is why
/// the getter can be called with `undefined`, a number, a string, a boolean or a symbol
/// (`this-is-not-object`, `invoked-as-func`). Throwing here instead made all six of those
/// cases fail on the first line.
fn tag_of(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let Some(object) = this.as_object() else {
        return Ok(Value::Undefined);
    };
    Ok(match object.typed_array_element_type() {
        Some(element) => interp.box_alloc(interp.try_string(element.name()))?,
        None => Value::Undefined,
    })
}

// ---------------------------------------------------------------------------
// DataView
// ---------------------------------------------------------------------------

/// One `get`/`set` pair per width. `NativeFn` is a bare function pointer, so the width has
/// to be baked into the function rather than captured: the macro below writes one pair of
/// thin wrappers per row.
macro_rules! data_view_accessors {
    ($($get:ident, $set:ident => $element:expr, $width:literal);* $(;)?) => {
        $(
            fn $get(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
                data_view_get(interp, &this, args, $element)
            }
            fn $set(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
                data_view_set(interp, &this, args, $element)
            }
        )*

        /// Every accessor, as `(name, length, body)`.
        const DATA_VIEW_METHODS: &[(&str, u32, crate::object::NativeFn)] = &[
            $(
                (concat!("get", $width), 1, $get as crate::object::NativeFn),
                (concat!("set", $width), 2, $set as crate::object::NativeFn),
            )*
        ];
    };
}

data_view_accessors! {
    get_int8, set_int8 => ElementType::Int8, "Int8";
    get_uint8, set_uint8 => ElementType::Uint8, "Uint8";
    get_int16, set_int16 => ElementType::Int16, "Int16";
    get_uint16, set_uint16 => ElementType::Uint16, "Uint16";
    get_int32, set_int32 => ElementType::Int32, "Int32";
    get_uint32, set_uint32 => ElementType::Uint32, "Uint32";
    get_float16, set_float16 => ElementType::Float16, "Float16";
    get_float32, set_float32 => ElementType::Float32, "Float32";
    get_float64, set_float64 => ElementType::Float64, "Float64";
    get_bigint64, set_bigint64 => ElementType::BigInt64, "BigInt64";
    get_biguint64, set_biguint64 => ElementType::BigUint64, "BigUint64";
}

/// Install `DataView` and its prototype.
pub fn install_data_view(interp: &mut Interp<'_>, object_proto: &Gc<JsObject>) {
    let proto = interp.new_object(Some(object_proto.clone()));
    let constructor = interp.new_native_ctor("DataView", 1, data_view_constructor);
    constructor.define(
        "prototype",
        Property::prototype_of(Value::Object(proto.clone()), false),
    );
    proto.define(
        "constructor",
        Property {
            value: Some(Value::Object(constructor.clone())),
            writable: true,
            enumerable: false,
            configurable: true,
            ..Property::default()
        },
    );
    for (name, getter) in [
        ("buffer", data_view_buffer as crate::object::NativeFn),
        ("byteOffset", data_view_byte_offset),
        ("byteLength", data_view_byte_length),
    ] {
        let function = interp.new_native(format!("get {name}"), 0, getter);
        proto.define(
            name,
            Property {
                getter: Some(Value::Object(function)),
                enumerable: false,
                configurable: true,
                ..Property::default()
            },
        );
    }
    for (name, length, body) in DATA_VIEW_METHODS {
        define_method(&proto, name, *length, *body, interp);
    }
    interp.realm.data_view_proto = Some(proto.clone());
    let global = interp.realm.global.clone();
    global.define(
        "DataView",
        Property::with_attributes(Value::Object(constructor), true, false),
    );
    install_tag(&proto, "DataView", interp);
}

/// The receiver as `(buffer, offset, length)`, refusing anything that is not a live view.
///
/// A detached buffer is a `TypeError` from every accessor and every property read, which is
/// what `MakeDataViewWithBufferWitnessRecord`'s `IsDetachedBuffer` check amounts to.
fn data_view_parts(
    interp: &mut Interp<'_>,
    this: &Value,
) -> JsResult<(Gc<JsObject>, usize, usize)> {
    let Some(object) = this.as_object() else {
        return Err(interp.type_error("not a DataView"));
    };
    let Some(parts) = object.data_view_parts() else {
        return Err(interp.type_error("not a DataView"));
    };
    Ok(parts)
}

/// The receiver as `(buffer, offset, length)` **after** `MakeDataViewWithBufferWitnessRecord`,
/// which is what an accessor has to ask: the length is the one that holds now, and a view
/// whose bytes no longer fit is out of bounds, which is a `TypeError` rather than a short
/// view. `data_view_parts` answers the same numbers but cannot report that state, so this
/// is the one the accessors use.
fn data_view_witness(
    interp: &mut Interp<'_>,
    this: &Value,
) -> JsResult<(Gc<JsObject>, usize, usize)> {
    let Some(object) = this.as_object() else {
        return Err(interp.type_error("not a DataView"));
    };
    let Some((buffer, offset, length, out_of_bounds)) = object.data_view_geometry() else {
        return Err(interp.type_error("not a DataView"));
    };
    if out_of_bounds {
        return Err(interp.type_error("the buffer was detached or resized out of bounds"));
    }
    Ok((buffer, offset, length))
}

/// `SetViewValue` steps 1–3: the receiver has the slot, and its buffer is not immutable.
///
/// Steps 1–3 run **before** `ToIndex(requestIndex)`, unlike the bounds check, so this has to
/// be its own call at the top of `data_view_set` rather than part of `data_view_witness` —
/// `DataView/prototype/setInt8/immutable-buffer` asserts the argument log is `[]`.
fn data_view_writable(interp: &Interp<'_>, this: &Value) -> JsResult<()> {
    let Some(object) = this.as_object() else {
        return Err(interp.type_error("not a DataView"));
    };
    let Some((buffer, _, _, _)) = object.data_view_geometry() else {
        return Err(interp.type_error("not a DataView"));
    };
    if buffer
        .array_buffer_storage()
        .is_some_and(|storage| storage.borrow().immutable)
    {
        return Err(interp.type_error("ArrayBuffer is immutable"));
    }
    Ok(())
}

/// Whether this view's buffer has been detached.
fn data_view_is_detached(object: &Gc<JsObject>) -> bool {
    object
        .data_view_parts()
        .and_then(|(buffer, _, _)| buffer.array_buffer_storage())
        .is_some_and(|storage| storage.borrow().detached)
}

fn data_view_buffer(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (buffer, _, _) = data_view_parts(interp, &this)?;
    Ok(Value::Object(buffer))
}

fn data_view_byte_offset(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (_, offset, _) = data_view_parts(interp, &this)?;
    // A detached view is zero-length, so its offset is 0 as well.
    let detached = this.as_object().is_some_and(data_view_is_detached);
    Ok(Value::Int(if detached { 0 } else { offset as i32 }))
}

fn data_view_byte_length(interp: &mut Interp<'_>, this: Value, _args: &[Value]) -> JsResult<Value> {
    let (_, _, length) = data_view_parts(interp, &this)?;
    // A detached buffer has no bytes left, so the view reports 0 rather than throwing.
    let detached = this.as_object().is_some_and(data_view_is_detached);
    Ok(Value::Int(if detached { 0 } else { length as i32 }))
}

/// `dv.getInt32(byteOffset, littleEndian)` and siblings.
fn data_view_get(
    interp: &mut Interp<'_>,
    this: &Value,
    args: &[Value],
    element: ElementType,
) -> JsResult<Value> {
    // `ToIndex(byteOffset)` runs before anything else, so a `valueOf` that detaches still
    // runs and an `Infinity` offset is a `RangeError` either way.
    let byte_offset = to_index(interp, &arg(args, 0), "byte offset")?;
    let (buffer, offset, length) = data_view_witness(interp, this)?;
    let size = element.size();
    // Order matters and is observable: §25.3.1.1 step 6 makes an out-of-bounds *view* a
    // `TypeError`, and only then does step 9 make a bad *index* a `RangeError`. Answering
    // `RangeError` for both is what
    // `DataView/prototype/getUint8/resizable-buffer` catches, one accessor at a time.
    if byte_offset + size > length {
        return Err(interp.range_error("byte offset is out of range"));
    }
    let little_endian = arg(args, 1).to_boolean();
    let storage = buffer
        .array_buffer_storage()
        .ok_or_else(|| interp.type_error("not a DataView"))?;
    let storage = storage.borrow();
    let start = offset + byte_offset;
    // A `DataView` defaults to *big*-endian while the element types read little-endian, so
    // the bytes are reversed into a scratch buffer first. One-byte widths are unaffected.
    let mut scratch = [0u8; 8];
    let raw = &storage.bytes[start..start + size];
    if little_endian {
        scratch[..size].copy_from_slice(raw);
    } else {
        for (slot, byte) in scratch[..size].iter_mut().zip(raw.iter().rev()) {
            *slot = *byte;
        }
    }
    Ok(element.read(buffer.heap(), &scratch, 0))
}

/// `dv.setInt32(byteOffset, value, littleEndian)` and siblings.
fn data_view_set(
    interp: &mut Interp<'_>,
    this: &Value,
    args: &[Value],
    element: ElementType,
) -> JsResult<Value> {
    // §25.3.1.11 SetViewValue, step for step:
    //
    // 3. `? ToIndex(byteOffset)`
    // 4. the witness record, and the detached check
    // 5. **`? ToNumber(value)` / `? ToBigInt(value)`** — *before* the bounds check
    // 6. `GetViewByteLength`, then the range check (a `RangeError`)
    //
    // The order of 5 and 6 is observable both ways: a poisoned `valueOf` must be reached
    // even when the offset is out of range (`range-check-after-value-conversion`), and a
    // `valueOf` that detaches the buffer must make the *detached* `TypeError` win over the
    // `RangeError` (`detached-buffer-after-*-value`).
    // Steps 1–3 above all of the numbered steps below: the immutable refusal comes before
    // the offset conversion, so a `valueOf` in it never runs.
    data_view_writable(interp, this)?;
    let byte_offset = to_index(interp, &arg(args, 0), "byte offset")?;
    // The value is converted first, while the view may still be valid.
    let stored = interp.element_value(element, arg(args, 1))?;
    let (buffer, offset, length) = data_view_witness(interp, this)?;
    let size = element.size();
    if byte_offset + size > length {
        return Err(interp.range_error("byte offset is out of range"));
    }
    let little_endian = arg(args, 2).to_boolean();
    // Little-endian first, into scratch, so the conversion (wrap, clamp, or BigInt modulo)
    // runs before any byte is reversed.
    let mut scratch = [0u8; 8];
    element
        .write(&mut scratch, 0, &stored)
        .map_err(|reason| interp.type_error(reason))?;
    let storage = buffer
        .array_buffer_storage()
        .ok_or_else(|| interp.type_error("not a DataView"))?;
    let mut storage = storage.borrow_mut();
    let start = offset + byte_offset;
    let target = &mut storage.bytes[start..start + size];
    if little_endian {
        target.copy_from_slice(&scratch[..size]);
    } else {
        for (slot, byte) in target.iter_mut().zip(scratch[..size].iter().rev()) {
            *slot = *byte;
        }
    }
    Ok(Value::Undefined)
}

/// `new DataView(buffer, byteOffset, byteLength)`.
///
/// The step order is observable and follows 25.3.2.1 exactly: `ToIndex(byteOffset)` runs
/// *before* the detached-buffer check, so a `valueOf` that detaches is still called, and the
/// detached check is repeated after the prototype lookup because
/// `OrdinaryCreateFromConstructor` can run a getter that detaches.
fn data_view_constructor(interp: &mut Interp<'_>, this: Value, args: &[Value]) -> JsResult<Value> {
    // Called as a function rather than with `new`: there is no instance to build.
    let _ = &this;
    if !interp.is_constructing() {
        return Err(interp.type_error("Constructor DataView requires 'new'"));
    }
    let Some(buffer) = arg(args, 0).as_object().cloned() else {
        return Err(interp.type_error("first argument to DataView must be an ArrayBuffer"));
    };
    if buffer.array_buffer_storage().is_none() {
        return Err(interp.type_error("first argument to DataView must be an ArrayBuffer"));
    }
    // Step 5 before step 6.
    let offset = to_index(interp, &arg(args, 1), "byte offset")?;
    let detached = |buffer: &Gc<JsObject>| {
        buffer
            .array_buffer_storage()
            .is_some_and(|storage| storage.borrow().detached)
    };
    if detached(&buffer) {
        return Err(interp.type_error("the buffer is detached"));
    }
    let total = buffer
        .array_buffer_storage()
        .map(|storage| {
            let storage = storage.borrow();
            (storage.bytes.len(), storage.is_resizable())
        })
        .unwrap_or((0, false));
    let (total, resizable) = total;
    if offset > total {
        return Err(interp.range_error("byte offset is out of range"));
    }
    let length = match args.get(2) {
        // An absent or explicit `undefined` length means "the rest of the buffer" — and on a
        // resizable buffer that means "the rest, whatever it becomes": the view tracks the
        // buffer instead of pinning today's remainder.
        None | Some(Value::Undefined) => {
            if resizable {
                ViewLength::Tracking
            } else {
                ViewLength::Fixed(total - offset)
            }
        }
        Some(_) => {
            let requested = to_index(interp, &arg(args, 2), "byte length")?;
            if requested > total - offset {
                return Err(interp.range_error("byte length is out of range"));
            }
            ViewLength::Fixed(requested)
        }
    };
    // `OrdinaryCreateFromConstructor` is where `new.target.prototype` is read, and that
    // getter may resize or detach the buffer — so every check has to be repeated *after*
    // it, not before it. (`custom-proto-access-resizes-buffer-invalid-by-offset` and
    // `…-by-length` are the two halves: the resize can break either bound.)
    let proto = interp
        .realm
        .data_view_proto
        .clone()
        .unwrap_or_else(|| interp.realm.object_proto.clone());
    let instance = interp.new_ctor_instance(proto)?;
    if detached(&buffer) {
        return Err(interp.type_error("the buffer is detached"));
    }
    let total_now = buffer
        .array_buffer_storage()
        .map(|storage| storage.borrow().bytes.len())
        .unwrap_or(0);
    if offset > total_now {
        return Err(interp.range_error("byte offset is out of range"));
    }
    if let ViewLength::Fixed(requested) = length
        && requested > total_now - offset
    {
        return Err(interp.range_error("byte length is out of range"));
    }
    instance.set_data_view(buffer, offset, length);
    Ok(Value::Object(instance))
}

/// §23.2.4.13's default `SortCompare` for a typed array, whose order is **numeric** rather
/// than `Array.prototype.sort`'s string order.
///
/// The three special cases are each a test:
///
/// * a `NaN` sorts **after** every number (`sorted-values-nan`), which `partial_cmp`
///   answers as "equal" and so leaves wherever it started;
/// * `-0` sorts **before** `+0`;
/// * everything else is the plain numeric comparison.
fn typed_array_sort_compare(left: &Value, right: &Value) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (left, right) = (left.to_number(), right.to_number());
    // The spec spells these as "x is NaN" / "y is NaN" before the comparisons, so a NaN
    // pair still orders as equal but sits at the end.
    match (left.is_nan(), right.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            if left < right {
                Ordering::Less
            } else if left > right {
                Ordering::Greater
            } else if left == 0.0 && right == 0.0 {
                // `-0` before `+0`; `0 == -0` in Rust, so the bits decide.
                match (left.is_sign_negative(), right.is_sign_negative()) {
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    _ => Ordering::Equal,
                }
            } else {
                Ordering::Equal
            }
        }
    }
}
